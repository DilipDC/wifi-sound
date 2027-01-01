#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio_output;
mod local_tls;

use axum::{
    extract::{ws::{Message, WebSocket, WebSocketUpgrade}, Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse},
    routing::get,
    Router,
};
use eframe::egui;
use flexaudio::{open, Event, OutputFormat, SourceKind, StreamConfig};
use futures_util::StreamExt;
use qrcode::{Color as QrColor, QrCode};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender},
        Arc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::sync::broadcast;

const APP_VERSION: &str = "6.0";
const PORT: u16 = 8765;
const TLS_PORT: u16 = 8766;
const RECEIVER_HTML: &str = include_str!("../../receiver/index.html");

#[derive(Clone)]
struct ServerState {
    audio: broadcast::Sender<Vec<u8>>,
    clients: Arc<AtomicUsize>,
    phone_mic_clients: Arc<AtomicUsize>,
    phone_mic_packets: Arc<AtomicU64>,
    phone_mic_peak_bits: Arc<AtomicU32>,
    phone_mic_audio: SyncSender<Vec<f32>>,
    phone_mic_ready: Arc<AtomicBool>,
    token: Arc<String>,
}

#[derive(Clone)]
struct BootstrapState {
    ca_pem: Arc<Vec<u8>>,
    ca_fingerprint: Arc<String>,
}

#[derive(Deserialize)]
struct PairQuery {
    token: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptureSource {
    System,
    PhoneMicrophone,
    Both,
}

struct WifiSoundApp {
    runtime: tokio::runtime::Runtime,
    running: bool,
    source: CaptureSource,
    playback_devices: Vec<audio_output::PlaybackDevice>,
    playback_device_name: Option<String>,
    playback_devices_error: Option<String>,
    phone_url: String,
    ca_url: String,
    ca_fingerprint: String,
    qr_texture: Option<egui::TextureHandle>,
    ca_qr_texture: Option<egui::TextureHandle>,
    clients: Arc<AtomicUsize>,
    audio_chunks: Arc<AtomicU64>,
    audio_peak_bits: Arc<AtomicU32>,
    phone_mic_clients: Arc<AtomicUsize>,
    phone_mic_packets: Arc<AtomicU64>,
    phone_mic_peak_bits: Arc<AtomicU32>,
    phone_mic_ready: Arc<AtomicBool>,
    capture_failed: Arc<AtomicBool>,
    show_qr: bool,
    last_clients: usize,
    shutdown: Option<broadcast::Sender<()>>,
    capture_stop: Option<Arc<AtomicBool>>,
    phone_mic_stop: Option<Arc<AtomicBool>>,
    phone_mic_thread: Option<JoinHandle<()>>,
    errors: Receiver<String>,
    error_tx: Sender<String>,
    status: String,
}

fn qr_texture(ctx: &egui::Context, url: &str, name: &str) -> Result<egui::TextureHandle, String> {
    let code = QrCode::new(url.as_bytes())
        .map_err(|error| format!("Could not create QR code: {error}"))?;
    let side = code.width() + 8;
    let mut pixels = vec![egui::Color32::WHITE; side * side];
    for y in 0..code.width() {
        for x in 0..code.width() {
            if code[(x, y)] == QrColor::Dark {
                pixels[(y + 4) * side + (x + 4)] = egui::Color32::BLACK;
            }
        }
    }
    let rgba: Vec<u8> = pixels.iter().flat_map(|pixel| pixel.to_array()).collect();
    let image = egui::ColorImage::from_rgba_unmultiplied([side, side], &rgba);
    Ok(ctx.load_texture(name.to_string(), image, egui::TextureOptions::NEAREST))
}

fn certificate_fingerprint(pem: &str) -> String {
    Sha256::digest(pem.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

impl WifiSoundApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let (error_tx, errors) = mpsc::channel();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("Could not create background runtime");

        // flexaudio initializes its Windows WASAPI COM keeper here. The same
        // CPAL host is then safe to use for the output-device list.
        let _ = flexaudio::devices();
        let (playback_devices, playback_device_name, playback_devices_error) =
            match audio_output::list_playback_devices() {
                Ok(devices) => {
                    let selected = devices
                        .iter()
                        .find(|device| device.name.contains("CABLE Input"))
                        .or_else(|| devices.iter().find(|device| device.is_default))
                        .or_else(|| devices.first())
                        .map(|device| device.name.clone());
                    (devices, selected, None)
                }
                Err(error) => (Vec::new(), None, Some(error)),
            };

        Self {
            runtime,
            running: false,
            source: CaptureSource::System,
            playback_devices,
            playback_device_name,
            playback_devices_error,
            phone_url: String::new(),
            ca_url: String::new(),
            ca_fingerprint: String::new(),
            qr_texture: None,
            ca_qr_texture: None,
            clients: Arc::new(AtomicUsize::new(0)),
            audio_chunks: Arc::new(AtomicU64::new(0)),
            audio_peak_bits: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            phone_mic_clients: Arc::new(AtomicUsize::new(0)),
            phone_mic_packets: Arc::new(AtomicU64::new(0)),
            phone_mic_peak_bits: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            phone_mic_ready: Arc::new(AtomicBool::new(false)),
            capture_failed: Arc::new(AtomicBool::new(false)),
            show_qr: false,
            last_clients: 0,
            shutdown: None,
            capture_stop: None,
            phone_mic_stop: None,
            phone_mic_thread: None,
            errors,
            error_tx,
            status: "Ready. Choose PC audio, phone microphone, or both.".into(),
        }
    }

    fn refresh_playback_devices(&mut self) {
        let previous = self.playback_device_name.clone();
        match audio_output::list_playback_devices() {
            Ok(devices) => {
                self.playback_devices = devices;
                self.playback_device_name = previous
                    .filter(|name| self.playback_devices.iter().any(|device| &device.name == name))
                    .or_else(|| self.playback_devices
                        .iter()
                        .find(|device| device.name.contains("CABLE Input"))
                        .or_else(|| self.playback_devices.iter().find(|device| device.is_default))
                        .or_else(|| self.playback_devices.first())
                        .map(|device| device.name.clone()));
                self.playback_devices_error = None;
            }
            Err(error) => {
                self.playback_devices_error = Some(error);
            }
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        if self.running {
            return;
        }

        let include_system = matches!(self.source, CaptureSource::System | CaptureSource::Both);
        let include_phone_mic = matches!(
            self.source,
            CaptureSource::PhoneMicrophone | CaptureSource::Both
        );

        let ip = match local_ip_address::local_ip() {
            Ok(ip) => ip,
            Err(error) => {
                self.status = format!("Could not find your Wi-Fi address: {error}");
                return;
            }
        };
        let host = if ip.to_string().contains(':') {
            format!("[{ip}]")
        } else {
            ip.to_string()
        };

        let tls = match local_tls::create_server_certificate(ip) {
            Ok(material) => material,
            Err(error) => {
                self.status = format!("Could not prepare secure phone connection: {error}");
                return;
            }
        };
        let ca_fingerprint = certificate_fingerprint(&tls.ca_pem);
        let token = uuid::Uuid::new_v4().simple().to_string();
        let url = format!("https://{host}:{TLS_PORT}/?token={token}");
        let ca_url = format!("http://{host}:{PORT}/ca.crt");

        let main_qr = match qr_texture(ctx, &url, "wifi-sound-receiver-qr") {
            Ok(texture) => texture,
            Err(error) => {
                self.status = error;
                return;
            }
        };
        let cert_qr = match qr_texture(ctx, &ca_url, "wifi-sound-certificate-qr") {
            Ok(texture) => texture,
            Err(error) => {
                self.status = error;
                return;
            }
        };

        let tls_config = match self.runtime.block_on(
            axum_server::tls_rustls::RustlsConfig::from_pem(
                tls.server_cert_pem.into_bytes(),
                tls.server_key_pem.into_bytes(),
            ),
        ) {
            Ok(config) => config,
            Err(error) => {
                self.status = format!("Could not prepare HTTPS: {error}");
                return;
            }
        };

        let http_listener = match self.runtime.block_on(
            tokio::net::TcpListener::bind(("0.0.0.0", PORT)),
        ) {
            Ok(listener) => listener,
            Err(error) => {
                self.status = format!("Could not open certificate port {PORT}: {error}");
                return;
            }
        };
        let tls_listener = match std::net::TcpListener::bind(("0.0.0.0", TLS_PORT)) {
            Ok(listener) => listener,
            Err(error) => {
                self.status = format!("Could not open secure audio port {TLS_PORT}: {error}");
                return;
            }
        };
        if let Err(error) = tls_listener.set_nonblocking(true) {
            self.status = format!("Could not prepare secure audio port: {error}");
            return;
        }
        let tls_server = match axum_server::from_tcp_rustls(tls_listener, tls_config) {
            Ok(server) => server,
            Err(error) => {
                self.status = format!("Could not prepare HTTPS listener: {error}");
                return;
            }
        };

        let (audio_tx, _) = broadcast::channel::<Vec<u8>>(64);
        let (phone_mic_audio_tx, phone_mic_audio_rx) = mpsc::sync_channel::<Vec<f32>>(24);
        let phone_mic_ready = Arc::new(AtomicBool::new(false));
        let phone_mic_clients = self.phone_mic_clients.clone();
        let phone_mic_packets = self.phone_mic_packets.clone();
        let phone_mic_peak_bits = self.phone_mic_peak_bits.clone();

        let state = ServerState {
            audio: audio_tx.clone(),
            clients: self.clients.clone(),
            phone_mic_clients,
            phone_mic_packets,
            phone_mic_peak_bits,
            phone_mic_audio: phone_mic_audio_tx,
            phone_mic_ready: phone_mic_ready.clone(),
            token: Arc::new(token),
        };
        let tls_app = Router::new()
            .route("/", get(receiver_page))
            .route("/ws", get(websocket_handler))
            .route("/mic", get(phone_mic_websocket_handler))
            .with_state(state);
        let bootstrap_state = BootstrapState {
            ca_pem: Arc::new(tls.ca_pem.into_bytes()),
            ca_fingerprint: Arc::new(ca_fingerprint.clone()),
        };
        let bootstrap_app = Router::new()
            .route("/", get(bootstrap_page))
            .route("/ca.crt", get(ca_certificate))
            .with_state(bootstrap_state);

        let (shutdown_tx, _) = broadcast::channel::<()>(2);
        let mut http_shutdown = shutdown_tx.subscribe();
        let http_error_tx = self.error_tx.clone();
        self.runtime.spawn(async move {
            let graceful = async move {
                let _ = http_shutdown.recv().await;
            };
            if let Err(error) = axum::serve(http_listener, bootstrap_app)
                .with_graceful_shutdown(graceful)
                .await
            {
                let _ = http_error_tx.send(format!("Certificate service stopped: {error}"));
            }
        });

        let tls_handle = axum_server::Handle::new();
        let server_handle = tls_handle.clone();
        let mut tls_shutdown = shutdown_tx.subscribe();
        let tls_error_tx = self.error_tx.clone();
        let tls_future = tls_server
            .handle(server_handle.clone())
            .serve(tls_app.into_make_service());
        self.runtime.spawn(async move {
            let mut server = Box::pin(tls_future);
            tokio::select! {
                result = &mut server => {
                    if let Err(error) = result {
                        let _ = tls_error_tx.send(format!("Secure audio server stopped: {error}"));
                    }
                }
                _ = tls_shutdown.recv() => {
                    server_handle.graceful_shutdown(Some(Duration::from_secs(2)));
                    if let Err(error) = server.await {
                        let _ = tls_error_tx.send(format!("Secure audio server stopped: {error}"));
                    }
                }
            }
        });

        self.audio_chunks.store(0, Ordering::Relaxed);
        self.audio_peak_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.phone_mic_packets.store(0, Ordering::Relaxed);
        self.phone_mic_peak_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.phone_mic_ready.store(false, Ordering::Relaxed);
        self.capture_failed.store(false, Ordering::Relaxed);
        self.show_qr = true;
        self.last_clients = 0;

        let mut mic_status = "Phone microphone route is off.".to_string();
        let mut mic_output_stop = None;
        let mut mic_output_thread = None;

        if include_phone_mic {
            if let Some(device_name) = self.playback_device_name.clone() {
                let stop = Arc::new(AtomicBool::new(false));
                let worker_stop = stop.clone();
                let error_tx = self.error_tx.clone();
                let (ready_tx, ready_rx) = mpsc::sync_channel(1);
                let output_thread = thread::Builder::new()
                    .name("wifi-sound-phone-mic-output".into())
                    .spawn(move || {
                        audio_output::run_phone_mic_output(
                            device_name,
                            phone_mic_audio_rx,
                            worker_stop,
                            error_tx,
                            ready_tx,
                        );
                    });

                match output_thread {
                    Ok(handle) => match ready_rx.recv_timeout(Duration::from_secs(10)) {
                        Ok(Ok(())) => {
                            self.phone_mic_ready.store(true, Ordering::Relaxed);
                            mic_status = "Phone microphone output is ready.".into();
                            mic_output_stop = Some(stop);
                            mic_output_thread = Some(handle);
                        }
                        Ok(Err(error)) => {
                            stop.store(true, Ordering::Relaxed);
                            let _ = handle.join();
                            mic_status = format!("Phone microphone route failed: {error}");
                        }
                        Err(error) => {
                            stop.store(true, Ordering::Relaxed);
                            let _ = handle.join();
                            mic_status = format!("Phone microphone route did not start: {error}");
                        }
                    },
                    Err(error) => {
                        mic_status = format!("Could not start phone microphone output: {error}");
                    }
                }
            } else {
                drop(phone_mic_audio_rx);
                mic_status = "No Windows playback device found. Install a virtual audio cable, refresh devices, and select CABLE Input.".into();
            }
        } else {
            drop(phone_mic_audio_rx);
        }

        let mut capture_stop = None;
        if include_system {
            let stop = Arc::new(AtomicBool::new(false));
            let worker_stop = stop.clone();
            let capture_sender = audio_tx;
            let error_tx = self.error_tx.clone();
            let chunks_counter = self.audio_chunks.clone();
            let peak_bits = self.audio_peak_bits.clone();
            let capture_failed = self.capture_failed.clone();

            let spawn_result = thread::Builder::new()
                .name("wifi-sound-system-capture".into())
                .spawn(move || {
                    let config = StreamConfig {
                        kind: SourceKind::SystemLoopback,
                        output: OutputFormat { sample_rate: 48_000, channels: 2 },
                        ..Default::default()
                    };
                    let mut stream = match open(config) {
                        Ok(stream) => stream,
                        Err(error) => {
                            capture_failed.store(true, Ordering::Relaxed);
                            let _ = error_tx.send(format!("FATAL: PC audio capture could not open: {error}"));
                            return;
                        }
                    };
                    if let Err(error) = stream.start() {
                        capture_failed.store(true, Ordering::Relaxed);
                        let _ = error_tx.send(format!("FATAL: PC audio capture could not start: {error}"));
                        return;
                    }
                    let _ = error_tx.send("PC audio capture is running.".into());

                    while !worker_stop.load(Ordering::Relaxed) {
                        let mut received_chunk = false;
                        while let Some(chunk) = stream.poll_chunk() {
                            received_chunk = true;
                            peak_bits.store(chunk.peak.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                            chunks_counter.fetch_add(1, Ordering::Relaxed);

                            let mut bytes = Vec::with_capacity(chunk.data.len() * 4);
                            for sample in chunk.data {
                                bytes.extend_from_slice(&sample.clamp(-1.0, 1.0).to_le_bytes());
                            }
                            let _ = capture_sender.send(bytes);
                        }

                        while let Some(event) = stream.poll_event() {
                            match event {
                                Event::PermissionDenied { permission, detail } => {
                                    capture_failed.store(true, Ordering::Relaxed);
                                    let _ = error_tx.send(format!("FATAL: {permission} permission denied: {detail}"));
                                    break;
                                }
                                Event::TerminalError { error } => {
                                    capture_failed.store(true, Ordering::Relaxed);
                                    let _ = error_tx.send(format!("FATAL: PC audio capture stopped: {error}"));
                                    break;
                                }
                                Event::Error(detail) => {
                                    capture_failed.store(true, Ordering::Relaxed);
                                    let _ = error_tx.send(format!("FATAL: PC audio capture error: {detail}"));
                                    break;
                                }
                                Event::DeviceLost => {
                                    let _ = error_tx.send("PC audio output device was disconnected.".into());
                                }
                                Event::StreamStalled => {
                                    let _ = error_tx.send("PC audio stream is waiting for output.".into());
                                }
                                Event::SilenceWhileSourceActive { detail } => {
                                    let _ = error_tx.send(format!("PC audio diagnostic: {detail}"));
                                }
                                Event::RecoverableError { error } => {
                                    let _ = error_tx.send(format!("PC audio warning: {error}"));
                                }
                                Event::PermissionPending { permission, detail } => {
                                    let _ = error_tx.send(format!("PC audio permission pending: {permission}: {detail}"));
                                }
                                _ => {}
                            }
                        }

                        if !received_chunk {
                            thread::sleep(Duration::from_millis(2));
                        }
                    }
                    stream.stop();
                });

            match spawn_result {
                Ok(_) => capture_stop = Some(stop),
                Err(error) => {
                    let _ = shutdown_tx.send(());
                    if let Some(flag) = mic_output_stop.as_ref() {
                        flag.store(true, Ordering::Relaxed);
                    }
                    self.status = format!("Could not start PC audio capture: {error}");
                    return;
                }
            }
        }

        self.shutdown = Some(shutdown_tx);
        self.capture_stop = capture_stop;
        self.phone_mic_stop = mic_output_stop;
        self.phone_mic_thread = mic_output_thread;
        self.phone_url = url;
        self.ca_url = ca_url;
        self.ca_fingerprint = ca_fingerprint;
        self.qr_texture = Some(main_qr);
        self.ca_qr_texture = Some(cert_qr);
        self.running = true;

        self.status = if include_phone_mic {
            mic_status
        } else if include_system {
            "PC sound is being shared with your phone.".into()
        } else {
            "Secure phone connection is ready. Start the phone microphone on your phone.".into()
        };
    }

    fn stop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(flag) = self.capture_stop.take() {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(flag) = self.phone_mic_stop.take() {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(worker) = self.phone_mic_thread.take() {
            let _ = worker.join();
        }
        self.phone_mic_ready.store(false, Ordering::Relaxed);
        self.running = false;
        self.phone_url.clear();
        self.ca_url.clear();
        self.ca_fingerprint.clear();
        self.qr_texture = None;
        self.ca_qr_texture = None;
        self.show_qr = false;
        self.last_clients = 0;
        self.clients.store(0, Ordering::Relaxed);
        self.phone_mic_clients.store(0, Ordering::Relaxed);
        self.audio_peak_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.phone_mic_peak_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.status = "Stopped. Phone connections have been closed.".into();
    }
}

impl eframe::App for WifiSoundApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(250));

        while let Ok(message) = self.errors.try_recv() {
            if let Some(detail) = message.strip_prefix("FATAL: ") {
                self.status = detail.to_string();
                self.capture_failed.store(true, Ordering::Relaxed);
            } else {
                self.status = message;
            }
        }
        if self.capture_failed.swap(false, Ordering::Relaxed) && self.running {
            let failure = self.status.clone();
            self.stop();
            self.status = failure;
        }

        let connected = self.clients.load(Ordering::Relaxed);
        if connected > 0 && self.last_clients == 0 {
            self.show_qr = false;
        } else if connected == 0 && self.last_clients > 0 {
            self.show_qr = true;
        }
        self.last_clients = connected;

        let chunks = self.audio_chunks.load(Ordering::Relaxed);
        let peak = f32::from_bits(self.audio_peak_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0);
        let mic_clients = self.phone_mic_clients.load(Ordering::Relaxed);
        let mic_packets = self.phone_mic_packets.load(Ordering::Relaxed);
        let mic_peak = f32::from_bits(self.phone_mic_peak_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0);
        let mic_ready = self.phone_mic_ready.load(Ordering::Relaxed);

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.heading("♫  WiFi Sound");
                    ui.label(egui::RichText::new(format!("DESKTOP • VERSION {APP_VERSION}"))
                        .small().color(egui::Color32::from_rgb(115, 171, 255)));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (label, color) = if self.running {
                        ("● LIVE", egui::Color32::from_rgb(65, 210, 145))
                    } else {
                        ("○ STOPPED", egui::Color32::from_rgb(160, 170, 190))
                    };
                    ui.label(egui::RichText::new(label).strong().color(color));
                });
            });
            ui.label("Use your phone as the PC microphone and speaker.");
            ui.add_space(6.0);

            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.heading("01  Audio directions");
                ui.add_space(4.0);
                ui.add_enabled_ui(!self.running, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.radio_value(&mut self.source, CaptureSource::System, "PC sound → phone");
                        ui.radio_value(&mut self.source, CaptureSource::PhoneMicrophone, "Phone mic → PC");
                        ui.radio_value(&mut self.source, CaptureSource::Both, "Both directions");
                    });
                });

                if matches!(self.source, CaptureSource::PhoneMicrophone | CaptureSource::Both) {
                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        ui.label("Windows playback destination");
                        let selected = self.playback_device_name.as_deref().unwrap_or("No output device");
                        egui::ComboBox::from_id_salt("wifi-sound-phone-mic-output")
                            .selected_text(selected)
                            .show_ui(ui, |ui| {
                                for device in &self.playback_devices {
                                    let label = if device.is_default {
                                        format!("{} (default)", device.name)
                                    } else {
                                        device.name.clone()
                                    };
                                    ui.selectable_value(
                                        &mut self.playback_device_name,
                                        Some(device.name.clone()),
                                        label,
                                    );
                                }
                            });
                        if ui.small_button("↻").on_hover_text("Refresh Windows playback devices").clicked() {
                            self.refresh_playback_devices();
                        }
                    });

                    if let Some(error) = &self.playback_devices_error {
                        ui.label(egui::RichText::new(format!("Playback device list: {error}"))
                            .small().color(egui::Color32::YELLOW));
                    }
                    let cable_found = self.playback_devices.iter()
                        .any(|device| device.name.contains("CABLE Input"));
                    if !cable_found {
                        ui.label(egui::RichText::new("No CABLE Input found. Install a virtual audio cable to expose the phone mic to Windows programs.")
                            .small().color(egui::Color32::YELLOW));
                        ui.hyperlink_to("VB-CABLE official site", "https://vb-audio.com/Cable/");
                    } else {
                        ui.label(egui::RichText::new("Select CABLE Input here. In PC apps, choose CABLE Output as the microphone.")
                            .small().color(egui::Color32::GRAY));
                    }
                }
            });

            ui.add_space(5.0);
            ui.horizontal(|ui| {
                if !self.running {
                    if ui.add_sized([135.0, 32.0], egui::Button::new("▶ Start")).clicked() {
                        self.start(ctx);
                    }
                } else if ui.add_sized([135.0, 32.0], egui::Button::new("■ Stop")).clicked() {
                    self.stop();
                }
                ui.label(&self.status);
            });

            if self.running {
                ui.add_space(8.0);
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.heading("02  Live audio");
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("Phone pages: {connected}"));
                        ui.separator();
                        ui.label(format!("Phone mic streams: {mic_clients}"));
                        ui.separator();
                        ui.label(format!("PC audio packets: {chunks}"));
                        ui.separator();
                        ui.label(format!("Phone mic packets: {mic_packets}"));
                    });
                    if matches!(self.source, CaptureSource::System | CaptureSource::Both) {
                        ui.add(egui::ProgressBar::new(peak).desired_width(320.0)
                            .text(format!("PC audio level  {:.0}%", peak * 100.0)));
                    }
                    if matches!(self.source, CaptureSource::PhoneMicrophone | CaptureSource::Both) {
                        ui.add(egui::ProgressBar::new(mic_peak).desired_width(320.0)
                            .text(format!("Phone microphone level  {:.0}%", mic_peak * 100.0)));
                        ui.label(if mic_ready {
                            egui::RichText::new("Windows audio output is ready for the phone microphone.")
                                .small().color(egui::Color32::from_rgb(65, 210, 145))
                        } else {
                            egui::RichText::new("Phone microphone output is not ready. Choose CABLE Input and restart.")
                                .small().color(egui::Color32::YELLOW)
                        });
                    }
                });

                ui.add_space(8.0);
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong("Phone pairing");
                        ui.separator();
                        ui.label(format!("{connected} connected"));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let label = if self.show_qr { "Hide QR" } else { "Show pairing QR" };
                            if ui.button(label).clicked() {
                                self.show_qr = !self.show_qr;
                            }
                        });
                    });
                    if self.show_qr {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if let Some(texture) = &self.ca_qr_texture {
                                ui.vertical(|ui| {
                                    ui.image((texture.id(), egui::vec2(96.0, 96.0)));
                                    ui.label(egui::RichText::new("1. Install CA").small().strong());
                                });
                            }
                            if let Some(texture) = &self.qr_texture {
                                ui.vertical(|ui| {
                                    ui.image((texture.id(), egui::vec2(96.0, 96.0)));
                                    ui.label(egui::RichText::new("2. Open WiFi Sound").small().strong());
                                });
                            }
                            ui.vertical(|ui| {
                                ui.label("First-time setup on Android:");
                                ui.label("Scan the certificate QR, install the CA certificate, then scan the receiver QR.");
                                ui.label("On the phone page, tap Enable sound and Start phone microphone.");
                                ui.add_space(3.0);
                                ui.hyperlink_to("Open secure receiver", &self.phone_url);
                                ui.hyperlink_to("Download phone certificate", &self.ca_url);
                            });
                        });
                        ui.collapsing("Certificate fingerprint — compare before installing", |ui| {
                            ui.label(egui::RichText::new(&self.ca_fingerprint).monospace().small());
                        });
                    }
                });
            }

            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                ui.separator();
                ui.small("WiFi Sound V6 • Local Wi-Fi only • Do not port-forward either audio port.");
            });
        });
    }
}

impl Drop for WifiSoundApp {
    fn drop(&mut self) {
        self.stop();
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("WiFi Sound V6")
            .with_inner_size([620.0, 600.0])
            .with_min_inner_size([520.0, 500.0]),
        ..Default::default()
    };
    eframe::run_native(
        "WiFi Sound V6",
        options,
        Box::new(|cc| Ok(Box::new(WifiSoundApp::new(cc)))),
    )
}

async fn receiver_page() -> Html<&'static str> {
    Html(RECEIVER_HTML)
}

async fn bootstrap_page(State(state): State<BootstrapState>) -> Html<String> {
    Html(format!(
        r#"<!doctype html>
<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>WiFi Sound certificate setup</title>
<style>
body{{font-family:system-ui,sans-serif;background:#101827;color:#eef4ff;margin:0;padding:24px;line-height:1.5}}
main{{max-width:620px;margin:30px auto;background:#1b2942;padding:24px;border-radius:18px}}
a{{color:#8cbaff}}code{{word-break:break-all;color:#9fddb9}}li{{margin:12px 0}}
</style>
<main>
<h1>WiFi Sound — first-time phone setup</h1>
<p>To use your phone microphone, Android needs to trust the local HTTPS certificate used by this PC.</p>
<p><a href="/ca.crt" download="wifi-sound-ca.crt">Download WiFi Sound CA certificate</a></p>
<h2>Verify this fingerprint on the PC window before installing</h2>
<code>{}</code>
<ol>
<li>Download the certificate above.</li>
<li>Open Android Settings and search for <b>Install a certificate</b> or <b>CA certificate</b>.</li>
<li>Choose the downloaded WiFi Sound certificate and confirm installation. Android menu names vary by version.</li>
<li>Return to the PC app and scan the separate <b>Open WiFi Sound</b> QR code.</li>
</ol>
<p>Only install this certificate when its SHA-256 fingerprint matches the one displayed in the WiFi Sound desktop app. Use a trusted private Wi-Fi network.</p>
</main></html>"#,
        state.ca_fingerprint
    ))
}

async fn ca_certificate(State(state): State<BootstrapState>) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/x-x509-ca-cert"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"wifi-sound-ca.crt\""),
        ],
        state.ca_pem.as_ref().clone(),
    )
}

async fn websocket_handler(
    ws: WebSocketUpgrade,
    Query(query): Query<PairQuery>,
    State(state): State<ServerState>,
) -> impl IntoResponse {
    if query.token != *state.token {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ws.on_upgrade(move |socket| handle_socket(socket, state))
        .into_response()
}

async fn handle_socket(mut socket: WebSocket, state: ServerState) {
    state.clients.fetch_add(1, Ordering::Relaxed);
    let mut audio_rx = state.audio.subscribe();
    loop {
        tokio::select! {
            packet = audio_rx.recv() => {
                match packet {
                    Ok(bytes) => {
                        if socket.send(Message::Binary(bytes.into())).await.is_err() { break; }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.next() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(Message::Ping(data))) => {
                        if socket.send(Message::Pong(data)).await.is_err() { break; }
                    }
                    _ => {}
                }
            }
        }
    }
    state.clients.fetch_sub(1, Ordering::Relaxed);
}

async fn phone_mic_websocket_handler(
    ws: WebSocketUpgrade,
    Query(query): Query<PairQuery>,
    State(state): State<ServerState>,
) -> impl IntoResponse {
    if query.token != *state.token {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ws.on_upgrade(move |socket| handle_phone_mic_socket(socket, state))
        .into_response()
}

async fn handle_phone_mic_socket(mut socket: WebSocket, state: ServerState) {
    if !state.phone_mic_ready.load(Ordering::Relaxed) {
        let _ = socket.send(Message::Text(
            "MIC_ERROR: Select a Windows playback device in WiFi Sound and start the Phone mic or Both mode. For PC programs, use CABLE Input.".into()
        )).await;
        let _ = socket.send(Message::Close(None)).await;
        return;
    }

    state.phone_mic_clients.fetch_add(1, Ordering::Relaxed);
    if socket.send(Message::Text("MIC_READY".into())).await.is_err() {
        state.phone_mic_clients.fetch_sub(1, Ordering::Relaxed);
        return;
    }

    loop {
        match socket.next().await {
            Some(Ok(Message::Binary(bytes))) => {
                let raw = bytes.as_ref();
                if raw.is_empty() || raw.len() % 4 != 0 || raw.len() > 256 * 1024 {
                    continue;
                }
                let samples: Vec<f32> = raw.chunks_exact(4).map(|chunk| {
                    let value = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    if value.is_finite() { value.clamp(-1.0, 1.0) } else { 0.0 }
                }).collect();
                if samples.is_empty() {
                    continue;
                }
                let peak = samples.iter().fold(0.0f32, |current, sample| current.max(sample.abs()));
                state.phone_mic_peak_bits.store(peak.to_bits(), Ordering::Relaxed);
                state.phone_mic_packets.fetch_add(1, Ordering::Relaxed);

                // A full bounded queue drops the newest frame rather than allowing
                // latency to grow without limit on the audio callback.
                match state.phone_mic_audio.try_send(samples) {
                    Ok(()) => {}
                    Err(std::sync::mpsc::TrySendError::Full(_)) => {}
                    Err(std::sync::mpsc::TrySendError::Disconnected(_)) => break,
                }
            }
            Some(Ok(Message::Ping(data))) => {
                if socket.send(Message::Pong(data)).await.is_err() { break; }
            }
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
            _ => {}
        }
    }
    state.phone_mic_clients.fetch_sub(1, Ordering::Relaxed);
}
