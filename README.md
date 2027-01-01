# WiFi Sound

Stream all Windows PC audio to an Android phone's browser over your private Wi-Fi network. No Android app and no internet connection are required after both devices join the same LAN.

**Status: early alpha.** The first build is a small native Rust server with Windows system-loopback capture and a browser receiver. Please report device-specific problems through GitHub Issues.

## Features

- Captures the default Windows playback mix using system loopback.
- Streams 48 kHz stereo float PCM to a browser over WebSocket.
- Android receiver runs in Chrome; no APK or app installation.
- Local-network only: the server listens on port 8765.
- No account, cloud service, telemetry, or external audio upload.
- GitHub Actions builds a Windows x64 executable.

## Quick start

1. Download `wifi-sound.exe` from the latest GitHub Actions artifact or Releases page.
2. Connect the Windows PC and Android phone to the same private Wi-Fi network.
3. Run `wifi-sound.exe` on Windows. Allow it on **Private networks only** if Windows Firewall asks.
4. The console prints a local address such as `http://192.168.1.20:8765`.
5. Open that address in Chrome on Android.
6. Tap **Connect & play** and keep the browser tab open.

If the address does not load, check that both devices are on the same Wi-Fi (not a guest network), and that the router does not have client/AP isolation enabled.

## Build from source

Requirements: Rust 1.85+ and the MSVC C++ Build Tools on Windows.

```powershell
git clone https://github.com/DilipDC/wifi-sound
cd wifi-sound
cargo build --release
.	arget\release\wifi-sound.exe
```

## Network and privacy

Audio stays on your local network. The server binds to all network interfaces so your phone can reach it, and currently has no pairing password. Use it only on a trusted private network, do not forward port 8765 from your router, and choose **Private networks only** in Windows Firewall. Stop the server when you are finished.

## Performance

The project is designed to stay small and efficient, but RAM and CPU use vary by Windows audio driver, Rust build, number of connected receivers, and browser. The 10–20 MB RAM figure is a target to measure and optimize, not a verified guarantee. This first version sends uncompressed PCM; Opus compression is planned to reduce Wi-Fi bandwidth.

## Roadmap

- [x] Windows system-audio loopback capture
- [x] Local HTTP receiver page
- [x] WebSocket audio transport
- [x] Android browser playback and volume control
- [x] Windows x64 CI build
- [ ] Opus low-bitrate mode
- [ ] QR-code pairing
- [ ] Connection authentication / pairing PIN
- [ ] Installer and signed releases
- [ ] Measure RAM, CPU, latency, and audio quality on real hardware

## License

MIT. See [LICENSE](LICENSE).
