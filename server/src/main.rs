use axum::{
    extract::{ws::{Message, WebSocket, WebSocketUpgrade}, ConnectInfo, Query, State},
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::get,
    Router,
};
use eframe::egui;
use flexaudio::{open, SourceKind, StreamConfig};
use futures_util::StreamExt;
use qrcode::{Color as QrColor, QrCode};
use serde::Deserialize;
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread,
    time::Duration,
};
use tokio::sync::{broadcast, oneshot};

const PORT: u16 = 8765;
const RECEIVER_HTML: &str = include_str!("../../receiver/index.html");

#[derive(Clone)]
struct ServerState {
    audio: broadcast::Sender<Vec<u8>>,
    clients: Arc<AtomicUsize>,
    token: Arc<String>,
}

#[derive(Deserialize)]
struct PairQuery {
    token: String,
}

struct WifiSoundApp {
    runtime: tokio::runtime::Runtime,
    running: bool,
    include_system: bool,
    include_mic: bool,
    phone_url: String,
    qr_texture: Option<egui::TextureHandle>,
    clients: Arc<AtomicUsize>,
    shutdown: Option<oneshot::Sender<()>>,
    capture_stop: Option<Arc<AtomicBool>>,
    errors: Receiver<String>,
    error_tx: Sender<String>,
    status: String,
}

impl WifiSoundApp {
    fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let (error_tx, errors) = mpsc::channel();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("Could not create background runtime");
        Self {
            runtime,
            running: false,
            include_system: true,
            include_mic: false,
            phone_url: String::new(),
            qr_texture: None,
            clients: Arc::new(AtomicUsize::new(0)),
            shutdown: None,
            capture_stop: None,
            errors,
            error_tx,
            status: "Ready. Choose audio sources and press Start.".into(),
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        if !self.include_system && !self.include_mic {
            self.status = "Select PC audio, microphone, or both first.".into();
            return;
        }

        let ip = match local_ip_address::local_ip() {
            Ok(ip) => ip.to_string(),
            Err(error) => {
                self.status = format!("Could not detect your Wi-Fi IP: {error}");
                return;
            }
        };

        let token = uuid::Uuid::new_v4().simple().to_string();
        let url = format!("http://{ip}:{PORT}/?token={token}");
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
        self.qr_texture = Some(ctx.load_texture("pairing-qr", image, egui::TextureOptions::NEAREST));

        let (audio_tx, _) = broadcast::channel::<Vec<u8>>(32);
        let clients = self.clients.clone();
        let state = ServerState {
            audio: audio_tx.clone(),
            clients,
            token: Arc::new(token),
        };
        let app = Router::new()
            .route("/", get(receiver_page))
            .route("/ws", get(websocket_handler))
            .with_state(state);

        let listener = match self.runtime.block_on(tokio::net::TcpListener::bind(("0.0.0.0", PORT))) {
            Ok(listener) => listener,
            Err(error) => {
                self.status = format!("Could not start server on port {PORT}: {error}");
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

        let stop = Arc::new(AtomicBool::new(false));
        let capture_stop = stop.clone();
        let capture_sender = audio_tx;
        let error_tx = self.error_tx.clone();
        let include_system = self.include_system;
        let include_mic = self.include_mic;
        thread::Builder::new()
            .name("wifi-sound-audio".into())
            .spawn(move || {
                let kind = match (include_system, include_mic) {
                    (true, true) => SourceKind::Mix,
                    (true, false) => SourceKind::SystemLoopback,
                    (false, true) => SourceKind::Mic,
                    (false, false) => return,
                };
                let config = StreamConfig { kind, ..Default::default() };
                let mut stream = match open(config) {
                    Ok(stream) => stream,
                    Err(error) => {
                        let _ = error_tx.send(format!("Audio capture could not open: {error}"));
                        return;
                    }
                };
                if let Err(error) = stream.start() {
                    let _ = error_tx.send(format!("Audio capture could not start: {error}"));
                    return;
                }
                while !capture_stop.load(Ordering::Relaxed) {
                    if let Some(chunk) = stream.poll_chunk() {
                        let mut bytes = Vec::with_capacity(chunk.data.len() * 4);
                        for sample in chunk.data {
                            bytes.extend_from_slice(&sample.to_le_bytes());
                        }
                        let _ = capture_sender.send(bytes);
                    } else {
                        thread::sleep(Duration::from_millis(2));
                    }
                }
                stream.stop();
            })
            .expect("Could not create audio capture thread");

        self.shutdown = Some(shutdown_tx);
        self.capture_stop = Some(stop);
        self.phone_url = url;
        self.running = true;
        self.status = "Running. Scan the QR code with your phone camera.".into();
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
        self.clients.store(0, Ordering::Relaxed);
        self.status = "Stopped.".into();
    }
}

impl eframe::App for WifiSoundApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(500));
        if let Ok(error) = self.errors.try_recv() {
            self.status = error;
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("WiFi Sound");
            ui.label("Stream your PC audio to your phone over your private Wi-Fi.");
            ui.add_space(12.0);

            ui.group(|ui| {
                ui.label("Audio sources");
                ui.add_enabled(!self.running, egui::Checkbox::new(&mut self.include_system, "PC system audio"));
                ui.add_enabled(!self.running, egui::Checkbox::new(&mut self.include_mic, "Microphone input"));
                ui.label("Choose either source or both together.");
            });

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if !self.running {
                    if ui.button("▶  Start streaming").clicked() {
                        self.start(ctx);
                    }
                } else if ui.button("■  Stop streaming").clicked() {
                    self.stop();
                }
                ui.label(if self.running { "● LIVE" } else { "○ STOPPED" });
            });

            ui.add_space(8.0);
            ui.label(&self.status);
            if self.running {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if let Some(texture) = &self.qr_texture {
                        ui.image((texture.id(), egui::vec2(190.0, 190.0)));
                    }
                    ui.vertical(|ui| {
                        ui.strong("Scan to connect");
                        ui.label("Open your phone camera and scan this QR code.");
                        ui.add_space(8.0);
                        ui.label("Connected phones");
                        ui.heading(self.clients.load(Ordering::Relaxed).to_string());
                        ui.add_space(8.0);
                        ui.hyperlink_to("Open receiver link", &self.phone_url);
                    });
                });
                ui.add_space(6.0);
                ui.label("Pairing link is temporary and protected by a random token.");
            }
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                ui.separator();
                ui.small("WiFi Sound • Keep both devices on the same trusted private Wi-Fi. Microphone access follows Windows privacy settings.");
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
            .with_inner_size([620.0, 470.0])
            .with_min_inner_size([520.0, 420.0]),
        ..Default::default()
    };
    eframe::run_native(
        "WiFi Sound",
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
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    State(state): State<ServerState>,
) -> impl IntoResponse {
    if query.token != *state.token {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ws.on_upgrade(move |socket| handle_socket(socket, state, address))
        .into_response()
}

async fn handle_socket(mut socket: WebSocket, state: ServerState, _address: SocketAddr) {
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
