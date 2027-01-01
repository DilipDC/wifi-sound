use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    response::Html,
    routing::get,
    Router,
};
use flexaudio::{open, SourceKind, StreamConfig};
use futures_util::{SinkExt, StreamExt};
use std::{net::SocketAddr, thread, time::Duration};
use tokio::sync::broadcast;

const PORT: u16 = 8765;
const RECEIVER_HTML: &str = include_str!("../../receiver/index.html");

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (audio_tx, _) = broadcast::channel::<Vec<u8>>(12);

    start_capture(audio_tx.clone());

    let app = Router::new()
        .route("/", get(receiver_page))
        .route("/ws", get(websocket_handler))
        .with_state(audio_tx);

    let address = SocketAddr::from(([0, 0, 0, 0], PORT));
    let listener = tokio::net::TcpListener::bind(address).await?;
    let ip = local_ip_address::local_ip()
        .map(|ip| ip.to_string())
        .unwrap_or_else(|_| "YOUR-PC-IP".to_string());

    println!();
    println!("  WiFi Sound is running");
    println!("  Open on your Android phone: http://{ip}:{PORT}");
    println!("  Keep both devices on the same private Wi-Fi network.");
    println!("  Press Ctrl+C to stop.");
    println!();

    axum::serve(listener, app).await?;
    Ok(())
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
                    // No receiver connected? Keep capturing without buffering old audio.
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
    axum::extract::State(sender): axum::extract::State<broadcast::Sender<Vec<u8>>>,
) -> impl axum::response::IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, sender.subscribe()))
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
