use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    response::Html,
    routing::get,
    Router,
};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SampleRate, Stream};
use flexaudio::{open, SourceKind, StreamConfig};
use futures_util::{SinkExt, StreamExt};
use std::{
    collections::VecDeque,
    net::SocketAddr,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use tokio::sync::broadcast;

const PORT: u16 = 8765;
const RECEIVER_HTML: &str = include_str!("../../receiver/index.html");
type MicQueue = Arc<Mutex<VecDeque<f32>>>;

#[derive(Clone)]
struct AppState {
    audio_tx: broadcast::Sender<Vec<u8>>,
    mic_queue: MicQueue,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (audio_tx, _) = broadcast::channel::<Vec<u8>>(12);
    let mic_queue = Arc::new(Mutex::new(VecDeque::<f32>::with_capacity(96_000)));

    start_capture(audio_tx.clone());
    let _mic_stream = start_virtual_microphone(mic_queue.clone());

    let state = AppState { audio_tx, mic_queue };
    let app = Router::new()
        .route("/", get(receiver_page))
        .route("/ws", get(websocket_handler))
        .route("/mic-ws", get(microphone_websocket_handler))
        .with_state(state);

    let address = SocketAddr::from(([0, 0, 0, 0], PORT));
    let listener = tokio::net::TcpListener::bind(address).await?;
    let ip = local_ip_address::local_ip()
        .map(|ip| ip.to_string())
        .unwrap_or_else(|_| "YOUR-PC-IP".to_string());

    println!();
    println!("  WiFi Sound is running");
    println!("  Open on your Android phone: http://{ip}:{PORT}");
    println!("  Phone microphone output: VB-CABLE (CABLE Input)");
    println!("  Keep both devices on the same private Wi-Fi network.");
    println!("  Press Ctrl+C to stop.");
    println!();

    axum::serve(listener, app).await?;
    Ok(())
}

fn start_virtual_microphone(queue: MicQueue) -> Option<Stream> {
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

fn start_capture(sender: broadcast::Sender<Vec<u8>>) {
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
