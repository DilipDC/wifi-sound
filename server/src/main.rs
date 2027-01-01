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

        let (mic_devices, mic_device_id, mic_devices_error) = match devices() {
            Ok(all_devices) => {
                let microphones = usable_microphones(all_devices);
                let selected = microphones
                    .iter()
                    .find(|device| device.is_default)
                    .or_else(|| microphones.first())
                    .map(|device| device.id.clone());
                (microphones, selected, None)
            }
            Err(error) => (Vec::new(), None, Some(error.to_string())),
        };

        Self {
            runtime,
            running: false,
            source: CaptureSource::System,
            mic_devices,
            mic_device_id,
            mic_devices_error,
            phone_url: String::new(),
            qr_texture: None,
            clients: Arc::new(AtomicUsize::new(0)),
            audio_chunks: Arc::new(AtomicU64::new(0)),
            audio_peak_bits: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            capture_failed: Arc::new(AtomicBool::new(false)),
            show_qr: false,
            last_clients: 0,
            shutdown: None,
            capture_stop: None,
            errors,
            error_tx,
            status: "Ready. Select audio sources, then press Start.".into(),
        }
    }

    fn refresh_microphones(&mut self) {
        let previous = self.mic_device_id.clone();
        match devices() {
            Ok(all_devices) => {
                self.mic_devices = usable_microphones(all_devices);
                self.mic_device_id = previous
                    .filter(|id| self.mic_devices.iter().any(|device| &device.id == id))
                    .or_else(|| self.mic_devices.iter()
                        .find(|device| device.is_default)
                        .or_else(|| self.mic_devices.first())
                        .map(|device| device.id.clone()));
                self.mic_devices_error = None;
            }
            Err(error) => {
                self.mic_devices_error = Some(error.to_string());
            }
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        if self.running {
            return;
        }
        let microphone_missing = self.mic_device_id.is_none();
        let waiting_for_mic = self.source == CaptureSource::Microphone && microphone_missing;
        let fallback_to_system = self.source == CaptureSource::Both && microphone_missing;

        // Both means "use both when available". If no microphone exists, keep
        // system audio alive so the QR and PC audio still work.
        let (include_system, include_mic) = match self.source {
            CaptureSource::System => (true, false),
            CaptureSource::Microphone => (false, !microphone_missing),
            CaptureSource::Both => (true, !microphone_missing),
        };

        let ip = match local_ip_address::local_ip() {
            Ok(ip) => ip.to_string(),
            Err(error) => {
                self.status = format!("Could not find your Wi-Fi address: {error}");
                return;
            }
        };
        let host = if ip.contains(':') { format!("[{ip}]") } else { ip };
        let token = uuid::Uuid::new_v4().simple().to_string();
        let url = format!("http://{host}:{PORT}/?token={token}");

        let code = match QrCode::new(url.as_bytes()) {
            Ok(code) => code,
            Err(error) => {
                self.status = format!("Could not create pairing QR: {error}");
                return;
            }
        };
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
        self.qr_texture = Some(ctx.load_texture(
            "wifi-sound-pairing",
            image,
            egui::TextureOptions::NEAREST,
        ));

        let (audio_tx, _) = broadcast::channel::<Vec<u8>>(64);
        let state = ServerState {
            audio: audio_tx.clone(),
            clients: self.clients.clone(),
            token: Arc::new(token),
        };
        let app = Router::new()
            .route("/", get(receiver_page))
            .route("/ws", get(websocket_handler))
            .with_state(state);

        let listener = match self.runtime.block_on(
            tokio::net::TcpListener::bind(("0.0.0.0", PORT))
        ) {
            Ok(listener) => listener,
            Err(error) => {
                self.status = format!("Could not open local port {PORT}: {error}");
                self.qr_texture = None;
                return;
            }
        };

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        self.runtime.spawn(async move {
            let server = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            );
            let _ = server.with_graceful_shutdown(async {
                let _ = shutdown_rx.await;
            }).await;
        });

        self.audio_chunks.store(0, Ordering::Relaxed);
        self.audio_peak_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.capture_failed.store(false, Ordering::Relaxed);
        self.show_qr = true;
        self.last_clients = 0;

        let stop = Arc::new(AtomicBool::new(false));
        let capture_stop = stop.clone();
        let capture_sender = audio_tx;
        let error_tx = self.error_tx.clone();
        // The default device is selected in the UI like any other microphone, but
        // is opened through CPAL's native default-input path. This avoids ambiguous
        // name-based IDs on Windows and never adds a separate "Default microphone" option.
        let mic_device_id = self.mic_device_id.as_ref().and_then(|selected_id| {
            self.mic_devices
                .iter()
                .find(|device| &device.id == selected_id && !device.is_default)
                .map(|device| device.id.clone())
        });
        let chunks_counter = self.audio_chunks.clone();
        let peak_bits = self.audio_peak_bits.clone();
        let capture_failed = self.capture_failed.clone();

        let spawn_result = thread::Builder::new()
            .name("wifi-sound-capture".into())
            .spawn(move || {
                let kind = match (include_system, include_mic) {
                    (true, true) => SourceKind::Mix,
                    (true, false) => SourceKind::SystemLoopback,
                    (false, true) => SourceKind::Mic,
                    (false, false) => {
                        let _ = error_tx.send(
                            "QR ready, but no microphone was detected. Connect a microphone, stop, refresh the device list, and start again.".into()
                        );
                        while !capture_stop.load(Ordering::Relaxed) {
                            thread::sleep(Duration::from_millis(50));
                        }
                        return;
                    }
                };
                let mut config = StreamConfig {
                    kind,
                    output: OutputFormat { sample_rate: 48_000, channels: 2 },
                    ..Default::default()
                };
                match kind {
                    SourceKind::Mic => config.device_id = mic_device_id,
                    SourceKind::Mix => config.mix_mic_device_id = mic_device_id,
                    _ => {}
                }

                let mut stream = match open(config) {
                    Ok(stream) => stream,
                    Err(error) => {
                        capture_failed.store(true, Ordering::Relaxed);
                        let _ = error_tx.send(format!("FATAL: Audio capture could not open: {error}"));
                        return;
                    }
                };
                if let Err(error) = stream.start() {
                    capture_failed.store(true, Ordering::Relaxed);
                    let _ = error_tx.send(format!("FATAL: Audio capture could not start: {error}"));
                    return;
                }
                let startup_message = if fallback_to_system {
                    "No microphone detected. Streaming PC audio only; connect a microphone and restart to use Both."
                } else if waiting_for_mic {
                    "QR ready. No microphone detected; connect one, stop, refresh, and start again."
                } else {
                    "Audio capture is running. Play a sound to test the level."
                };
                let _ = error_tx.send(startup_message.into());

                while !capture_stop.load(Ordering::Relaxed) {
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
                                let _ = error_tx.send(format!(
                                    "FATAL: {permission} permission denied: {detail}"
                                ));
                                break;
                            }
                            Event::TerminalError { error } => {
                                capture_failed.store(true, Ordering::Relaxed);
                                let _ = error_tx.send(format!(
                                    "FATAL: Audio capture stopped: {error}"
                                ));
                                break;
                            }
                            Event::Error(detail) => {
                                capture_failed.store(true, Ordering::Relaxed);
                                let _ = error_tx.send(format!(
                                    "FATAL: Audio capture error: {detail}"
                                ));
                                break;
                            }
                            Event::DeviceLost => {
                                let _ = error_tx.send(
                                    "Audio diagnostic: The selected input device was disconnected. Reconnect it and restart capture.".into()
                                );
                            }
                            Event::StreamStalled => {
                                let _ = error_tx.send(
                                    "Audio diagnostic: No audio is arriving from the selected input. Check the microphone and Windows input settings.".into()
                                );
                            }
                            Event::SilenceWhileSourceActive { detail } => {
                                let _ = error_tx.send(format!("Audio diagnostic: {detail}"));
                            }
                            Event::RecoverableError { error } => {
                                let _ = error_tx.send(format!("Audio warning: {error}"));
                            }
                            Event::PermissionPending { permission, detail } => {
                                let _ = error_tx.send(format!(
                                    "Audio warning: {permission} permission pending: {detail}"
                                ));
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

        if let Err(error) = spawn_result {
            let _ = shutdown_tx.send(());
            self.status = format!("Could not start audio worker: {error}");
            self.qr_texture = None;
            return;
        }

        self.shutdown = Some(shutdown_tx);
        self.capture_stop = Some(stop);
        self.phone_url = url;
        self.running = true;
        self.status = "Starting audio. Scan the QR code with your phone.".into();
    }

    fn stop(&mut self) {
        if let Some(flag) = self.capture_stop.take() {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        self.running = false;
        self.phone_url.clear();
        self.qr_texture = None;
        self.show_qr = false;
        self.last_clients = 0;
        self.clients.store(0, Ordering::Relaxed);
        self.audio_peak_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.status = "Stopped. Your phone has been disconnected.".into();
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
            ui.label("Send your PC sound to your phone over the same Wi-Fi.");
            ui.add_space(6.0);

            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.heading("01  Audio sources");
                ui.add_space(4.0);
                ui.add_enabled_ui(!self.running, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.radio_value(&mut self.source, CaptureSource::System, "PC audio");
                        ui.radio_value(&mut self.source, CaptureSource::Microphone, "Microphone");
                        ui.radio_value(&mut self.source, CaptureSource::Both, "Both");
                    });
                });
                if matches!(self.source, CaptureSource::Microphone | CaptureSource::Both) {
                    ui.horizontal(|ui| {
                        ui.label("Microphone input");
                        let selected_name = self.mic_device_id.as_ref()
                            .and_then(|id| self.mic_devices.iter().find(|device| &device.id == id))
                            .map(|device| if device.name.is_empty() { "Microphone device".to_string() } else { device.name.clone() })
                            .unwrap_or_else(|| "No microphone found".to_string());
                        egui::ComboBox::from_id_salt("wifi-sound-microphone")
                            .selected_text(selected_name)
                            .show_ui(ui, |ui| {
                                for device in &self.mic_devices {
                                    let label = if device.is_default {
                                        format!("{} (default)", device.name)
                                    } else {
                                        device.name.clone()
                                    };
                                    ui.selectable_value(&mut self.mic_device_id, Some(device.id.clone()), label);
                                }
                            });
                        if ui.small_button("↻").on_hover_text("Refresh microphone list").clicked() {
                            self.refresh_microphones();
                        }
                    });
                    if self.mic_devices.is_empty() {
                        ui.label(egui::RichText::new("No input devices detected. Connect a microphone and press refresh.")
                            .small().color(egui::Color32::YELLOW));
                    }
                    if let Some(error) = &self.mic_devices_error {
                        ui.label(egui::RichText::new(format!("Microphone list unavailable: {error}"))
                            .small().color(egui::Color32::YELLOW));
                    }
                    ui.label(egui::RichText::new("Windows: allow desktop apps to access your microphone in Privacy settings.")
                        .small().color(egui::Color32::GRAY));
                } else {
                    ui.label(egui::RichText::new("Choose PC audio, microphone, or both.")
                        .small().color(egui::Color32::GRAY));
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
                ui.add_space(10.0);
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.heading("02  Live connection");
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label("CONNECTED PHONES");
                            ui.heading(egui::RichText::new(connected.to_string())
                                .size(30.0)
                                .color(if connected > 0 { egui::Color32::from_rgb(65, 210, 145) } else { egui::Color32::WHITE }));
                        });
                        ui.separator();
                        ui.vertical(|ui| {
                            ui.label("AUDIO PACKETS");
                            ui.heading(egui::RichText::new(chunks.to_string()).size(25.0));
                        });
                    });
                    ui.add_space(4.0);
                    ui.add(egui::ProgressBar::new(peak).desired_width(320.0)
                        .text(format!("Input level  {:.0}%", peak * 100.0)));
                    if chunks == 0 {
                        ui.label(egui::RichText::new("Waiting for the audio device…").small().color(egui::Color32::GRAY));
                    } else if peak < 0.002 {
                        ui.label(egui::RichText::new("Capture is active. Play audio on the PC to see the meter move.")
                            .small().color(egui::Color32::GRAY));
                    } else {
                        ui.label(egui::RichText::new("Audio signal detected.")
                            .small().color(egui::Color32::from_rgb(65, 210, 145)));
                    }
                });

                ui.add_space(10.0);
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong("Phone connection");
                        ui.separator();
                        ui.label(format!("{connected} connected"));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let label = if self.show_qr { "Hide QR" } else { "Pair another phone" };
                            if ui.button(label).clicked() {
                                self.show_qr = !self.show_qr;
                            }
                        });
                    });
                    if self.show_qr {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if let Some(texture) = &self.qr_texture {
                                ui.image((texture.id(), egui::vec2(112.0, 112.0)));
                            }
                            ui.vertical(|ui| {
                                ui.label("Scan with your phone camera.");
                                ui.label("Use the same private Wi-Fi.");
                                ui.label("Tap Enable sound on your phone.");
                                ui.add_space(4.0);
                                ui.hyperlink_to("Open receiver link", &self.phone_url);
                            });
                        });
                    }
                });
            }

            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                ui.separator();
                ui.small("WiFi Sound V5 • Audio stays on your local network • Use a trusted private Wi-Fi network.");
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
            .with_title("WiFi Sound V5")
            .with_inner_size([500.0, 430.0])
            .with_min_inner_size([420.0, 360.0]),
        ..Default::default()
    };
    eframe::run_native(
        "WiFi Sound V5",
        options,
        Box::new(|cc| Ok(Box::new(WifiSoundApp::new(cc)))),
    )
}

async fn receiver_page() -> Html<&'static str> {
    Html(RECEIVER_HTML)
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
