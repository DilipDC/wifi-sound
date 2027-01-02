#![windows_subsystem = "windows"]

use axum::{
    extract::{ws::{Message, WebSocket, WebSocketUpgrade}, Query},
    response::{Html, IntoResponse},
    routing::get,
    Router,
};
use axum::http::header;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SampleRate, Stream};
use flexaudio::{open, SourceKind, StreamConfig};
use futures_util::{SinkExt, StreamExt};
use rcgen::{BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose};
use std::{
    collections::{HashMap, VecDeque},
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use tokio::sync::broadcast;
use std::sync::atomic::{AtomicBool, Ordering};
mod desktop;

const HTTP_PORT: u16 = 8765;
const HTTPS_PORT: u16 = 8766;
const RECEIVER_HTML: &str = include_str!("../../receiver/index.html");
type MicQueue = Arc<Mutex<VecDeque<f32>>>;

#[derive(Clone)]
struct AppState {
    audio_tx: broadcast::Sender<Vec<u8>>,
    mic_queue: MicQueue,
    certificate_pem: Arc<Vec<u8>>,
    camera_tx: broadcast::Sender<Vec<u8>>,
    audio_enabled: Arc<AtomicBool>,
    mic_enabled: Arc<AtomicBool>,
    camera_enabled: Arc<AtomicBool>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().any(|arg| arg == "--uninstall") { desktop::uninstall_app().map_err(std::io::Error::other)?; return Ok(()); }
    let ip = local_ip_address::local_ip()
        .unwrap_or(IpAddr::from([127, 0, 0, 1]));
    let (certificate_pem, private_key_pem) = load_or_create_certificate(ip)?;
    let tls_config = axum_server::tls_rustls::RustlsConfig::from_pem(
        certificate_pem.clone(),
        private_key_pem,
    ).await?;

    let (audio_tx, _) = broadcast::channel::<Vec<u8>>(12);
    let mic_queue = Arc::new(Mutex::new(VecDeque::<f32>::with_capacity(96_000)));
    let (camera_tx, _) = broadcast::channel::<Vec<u8>>(4);

    let audio_enabled = Arc::new(AtomicBool::new(false));
    let mic_enabled = Arc::new(AtomicBool::new(false));
    let camera_enabled = Arc::new(AtomicBool::new(false));
    start_capture(audio_tx.clone(), audio_enabled.clone());
    let _mic_stream = start_virtual_microphone(mic_queue.clone(), mic_enabled.clone());

    // Select VB-CABLE as the Windows default recording endpoint so applications
    // that use the system default microphone receive the phone audio.

    let state = AppState {
        audio_tx,
        mic_queue,
        certificate_pem: Arc::new(certificate_pem.clone()),
        camera_tx,
        audio_enabled: audio_enabled.clone(),
        mic_enabled: mic_enabled.clone(),
        camera_enabled: camera_enabled.clone(),
    };
    let app = Router::new()
        .route("/", get(receiver_page))
        .route("/ws", get(websocket_handler))
        .route("/mic-ws", get(microphone_websocket_handler))
        .route("/camera-ws", get(camera_websocket_handler))
        .route("/wifi-sound-cert.crt", get(certificate_download))
        .with_state(state);

    let http_addr = SocketAddr::from(([0, 0, 0, 0], HTTP_PORT));
    let https_addr = SocketAddr::from(([0, 0, 0, 0], HTTPS_PORT));
    let http_listener = tokio::net::TcpListener::bind(http_addr).await?;
    let https_url = format!("https://{ip}:{HTTPS_PORT}");

    println!();
    println!("  WiFi Sound is running");
    println!("  HTTPS website (microphone): {https_url}");
    println!("  First install the phone trust certificate (repeat if the PC Wi-Fi IP changes):");
    println!("  http://{ip}:{HTTP_PORT}/wifi-sound-cert.crt");
    println!("  On Android: Settings > Security > Encryption & credentials > Install a certificate > CA certificate.");
    println!("  Then open the HTTPS website and allow microphone access.");
    println!("  HTTP fallback (PC audio only): http://{ip}:{HTTP_PORT}");
    println!("  Phone microphone output: VB-CABLE (CABLE Input)");
    println!("  Camera preview on PC: http://{ip}:{HTTP_PORT}/?camera=viewer");
    println!("  Camera stream: open the same HTTPS address on Android and tap Start camera.");
    println!("  Note: camera preview is available in a browser; a signed Windows virtual-camera driver is not included.");
    println!("  Keep both devices on the same private Wi-Fi network.");
    println!("  Use the WiFi Sound desktop app to control sharing.");
    println!();

    let http_app = app.clone();
    tokio::spawn(async move { if let Err(error) = axum::serve(http_listener, http_app).await { eprintln!("HTTP server stopped: {error}"); } });
    tokio::spawn(async move { if let Err(error) = axum_server::bind_rustls(https_addr, tls_config).serve(app.into_make_service()).await { eprintln!("HTTPS server stopped: {error}"); } });
    let installed = std::env::current_exe().ok().map(|p| p.to_string_lossy().to_lowercase().contains("\\programs\\wifi sound")).unwrap_or(false);
    let options = eframe::NativeOptions { viewport: eframe::egui::ViewportBuilder::default().with_inner_size([660.0, 560.0]).with_min_inner_size([600.0, 520.0]).with_title("WiFi Sound"), ..Default::default() };
    eframe::run_native("WiFi Sound", options, Box::new(move |_cc| Ok(Box::new(desktop::DesktopApp::new(ip.to_string(), https_url, audio_enabled, mic_enabled, camera_enabled, installed)))))?;
    Ok(())
}

fn load_or_create_certificate(ip: IpAddr) -> Result<(Vec<u8>, Vec<u8>), Box<dyn std::error::Error>> {
    let base = std::env::current_exe()?
        .parent()
        .map(PathBuf::from)
        .unwrap_or(std::env::current_dir()?);
    let cert_path = base.join("wifi-sound-cert.crt");
    let key_path = base.join("wifi-sound-key.pem");
    let ip_path = base.join("wifi-sound-ip.txt");
    let saved_ip = std::fs::read_to_string(&ip_path).unwrap_or_default();

    if cert_path.exists() && key_path.exists() && saved_ip.trim() == ip.to_string() {
        return Ok((std::fs::read(cert_path)?, std::fs::read(key_path)?));
    }

    let mut params = CertificateParams::new(vec![
        ip.to_string(),
        "localhost".to_string(),
        "127.0.0.1".to_string(),
    ])?;
    // The same certificate is installed as a user CA on Android, allowing Chrome
    // to trust the local HTTPS origin and expose getUserMedia microphone access.
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    // This certificate is both the locally trusted root and the HTTPS endpoint.
    // Include digitalSignature so TLS 1.3 can use the key for the server handshake.
    params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
    ];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let key_pair = KeyPair::generate()?;
    let certificate = params.self_signed(&key_pair)?;
    let certificate_pem = certificate.pem().into_bytes();
    let private_key_pem = key_pair.serialize_pem().into_bytes();

    std::fs::write(&cert_path, &certificate_pem)?;
    std::fs::write(&key_path, &private_key_pem)?;
    std::fs::write(&ip_path, ip.to_string())?;
    Ok((certificate_pem, private_key_pem))
}

async fn certificate_download(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/x-x509-ca-cert"),
            (header::CONTENT_DISPOSITION, "attachment; filename=wifi-sound-cert.crt"),
        ],
        state.certificate_pem.as_ref().clone(),
    )
}


#[cfg(windows)]
fn set_default_windows_microphone() {
    use std::process::Command;
    let script = include_str!("../set-default-microphone.ps1");
    let path = std::env::temp_dir().join(format!(
        "wifi-sound-set-default-mic-{}.ps1",
        std::process::id()
    ));
    if let Err(error) = std::fs::write(&path, script) {
        eprintln!("Could not prepare automatic microphone selection: {error}");
        return;
    }
    let result = Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&path)
        .output();
    let _ = std::fs::remove_file(&path);
    match result {
        Ok(output) if output.status.success() => {
            println!("{}", String::from_utf8_lossy(&output.stdout).trim());
        }
        Ok(output) => {
            eprintln!("Automatic Windows microphone selection failed.");
            eprintln!("{}", String::from_utf8_lossy(&output.stderr).trim());
            eprintln!("Phone audio still routes to VB-CABLE; select CABLE Output manually if needed.");
        }
        Err(error) => eprintln!("Could not start PowerShell for microphone selection: {error}"),
    }
}

#[cfg(not(windows))]
fn set_default_windows_microphone() {
    eprintln!("Automatic default-microphone selection is supported on Windows only.");
}

fn start_virtual_microphone(queue: MicQueue, enabled: Arc<AtomicBool>) -> Option<Stream> {
    let host = cpal::default_host();
    let devices = match host.output_devices() {
        Ok(devices) => devices,
        Err(error) => {
            eprintln!("Could not enumerate Windows audio output devices: {error}");
            return None;
        }
    };

    let device = match devices.into_iter().find(|device| {
        device.name()
            .map(|name| name.to_ascii_lowercase().contains("cable input"))
            .unwrap_or(false)
    }) {
        Some(device) => device,
        None => {
            eprintln!("Phone microphone is not active: VB-CABLE was not found.");
            eprintln!("Install VB-Audio Virtual Cable, then restart WiFi Sound.");
            return None;
        }
    };

    let supported = match device.supported_output_configs() {
        Ok(configs) => configs
            .filter(|config| {
                config.sample_format() == SampleFormat::F32
                    && config.channels() >= 1
                    && config.min_sample_rate().0 <= 48_000
                    && config.max_sample_rate().0 >= 48_000
            })
            .next(),
        Err(error) => {
            eprintln!("Could not inspect VB-CABLE audio formats: {error}");
            return None;
        }
    };

    let Some(supported) = supported else {
        eprintln!("VB-CABLE does not expose a 48 kHz float output format.");
        return None;
    };

    let config = supported.with_sample_rate(SampleRate(48_000)).config();
    let channels = usize::from(config.channels);
    let stream = match device.build_output_stream(
        &config,
        move |output: &mut [f32], _| {
            if !enabled.load(Ordering::Relaxed) { output.fill(0.0); return; }
            let mut samples = match queue.lock() {
                Ok(samples) => samples,
                Err(_) => {
                    output.fill(0.0);
                    return;
                }
            };
            for frame in output.chunks_mut(channels) {
                let sample = samples.pop_front().unwrap_or(0.0);
                for channel in frame {
                    *channel = sample;
                }
            }
        },
        |error| eprintln!("VB-CABLE output error: {error}"),
        None,
    ) {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("Could not open VB-CABLE output: {error}");
            return None;
        }
    };

    if let Err(error) = stream.play() {
        eprintln!("Could not start VB-CABLE output: {error}");
        return None;
    }

    println!("Virtual microphone ready: VB-CABLE (48 kHz).");
    Some(stream)
}

fn start_capture(sender: broadcast::Sender<Vec<u8>>, enabled: Arc<AtomicBool>) {
    thread::Builder::new()
        .name("wifi-sound-capture".into())
        .spawn(move || {
            let config = StreamConfig {
                kind: SourceKind::SystemLoopback,
                ..Default::default()
            };

            let mut stream = match open(config) {
                Ok(stream) => stream,
                Err(error) => {
                    eprintln!("Could not open Windows system-audio capture: {error}");
                    eprintln!("Check Windows audio output and audio privacy settings.");
                    return;
                }
            };

            if let Err(error) = stream.start() {
                eprintln!("Could not start system-audio capture: {error}");
                return;
            }

            println!("System audio capture started (48 kHz stereo).");

            loop {
                if !enabled.load(Ordering::Relaxed) { thread::sleep(Duration::from_millis(20)); continue; }
                if let Some(chunk) = stream.poll_chunk() {
                    let mut bytes = Vec::with_capacity(chunk.data.len() * 4);
                    for sample in chunk.data {
                        bytes.extend_from_slice(&sample.to_le_bytes());
                    }
                    // Keep the existing PC-audio-to-phone stream unchanged.
                    let _ = sender.send(bytes);
                } else {
                    thread::sleep(Duration::from_millis(2));
                }
            }
        })
        .expect("failed to start audio capture thread");
}

async fn receiver_page() -> Html<&'static str> {
    Html(RECEIVER_HTML)
}

async fn websocket_handler(
    ws: WebSocketUpgrade,
    axum::extract::State(state): axum::extract::State<AppState>,
) -> impl axum::response::IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, state.audio_tx.subscribe()))
}

async fn microphone_websocket_handler(
    ws: WebSocketUpgrade,
    axum::extract::State(state): axum::extract::State<AppState>,
) -> impl axum::response::IntoResponse {
    if !state.mic_enabled.load(Ordering::Relaxed) { return (axum::http::StatusCode::FORBIDDEN, "Microphone sharing is disabled in WiFi Sound.").into_response(); }
    ws.on_upgrade(move |socket| handle_microphone_socket(socket, state.mic_queue))
}

async fn handle_socket(mut socket: WebSocket, mut audio_rx: broadcast::Receiver<Vec<u8>>) {
    loop {
        tokio::select! {
            packet = audio_rx.recv() => {
                match packet {
                    Ok(bytes) => {
                        if socket.send(Message::Binary(bytes.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.next() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(Message::Ping(data))) => {
                        if socket.send(Message::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

async fn handle_microphone_socket(mut socket: WebSocket, queue: MicQueue) {
    while let Some(message) = socket.next().await {
        match message {
            Ok(Message::Binary(bytes)) => {
                let mut samples = match queue.lock() {
                    Ok(samples) => samples,
                    Err(_) => break,
                };
                for chunk in bytes.chunks_exact(4) {
                    let sample = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    if sample.is_finite() {
                        samples.push_back(sample.clamp(-1.0, 1.0));
                    }
                }
                // Bound buffering to about two seconds to avoid growing memory on a slow PC.
                while samples.len() > 96_000 {
                    samples.pop_front();
                }
            }
            Ok(Message::Ping(data)) => {
                if socket.send(Message::Pong(data)).await.is_err() {
                    break;
                }
            }
            Ok(Message::Close(_)) | Err(_) => break,
            _ => {}
        }
    }
}


async fn camera_websocket_handler(
    ws: WebSocketUpgrade,
    Query(params): Query<HashMap<String, String>>,
    axum::extract::State(state): axum::extract::State<AppState>,
) -> impl axum::response::IntoResponse {
    let viewer = params.get("view").map(String::as_str) == Some("1");
    if !viewer && !state.camera_enabled.load(Ordering::Relaxed) { return (axum::http::StatusCode::FORBIDDEN, "Camera sharing is disabled in WiFi Sound.").into_response(); }
    if viewer {
        ws.on_upgrade(move |socket| handle_camera_viewer(socket, state.camera_tx.subscribe()))
    } else {
        ws.on_upgrade(move |socket| handle_camera_sender(socket, state.camera_tx))
    }
}

async fn handle_camera_sender(mut socket: WebSocket, camera_tx: broadcast::Sender<Vec<u8>>) {
    while let Some(message) = socket.next().await {
        match message {
            Ok(Message::Binary(bytes)) => {
                // Accept JPEG frames only; reject oversized payloads.
                if bytes.len() <= 1_500_000 && bytes.starts_with(&[0xff, 0xd8]) {
                    let _ = camera_tx.send(bytes.to_vec());
                }
            }
            Ok(Message::Ping(data)) => {
                if socket.send(Message::Pong(data)).await.is_err() { break; }
            }
            Ok(Message::Close(_)) | Err(_) => break,
            _ => {}
        }
    }
}

async fn handle_camera_viewer(mut socket: WebSocket, mut camera_rx: broadcast::Receiver<Vec<u8>>) {
    loop {
        match camera_rx.recv().await {
            Ok(bytes) => {
                if socket.send(Message::Binary(bytes.into())).await.is_err() { break; }
            }
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
}
