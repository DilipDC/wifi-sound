# WiFi Sound

<p align="center">
  <img src="assets/wifi-sound-banner.svg" alt="Animated WiFi Sound banner" width="100%">
</p>

<p align="center">
  <strong>Stream Windows PC audio to Android, and stream an Android camera preview back to Windows over your own Wi-Fi.</strong><br>
  No Android APK. No cloud audio upload. Just your local network.
</p>

<p align="center">
  <a href="https://github.com/DilipDC/wifi-sound/actions/runs/53136619338"><strong>⬇ Download Windows x64 build</strong></a>
  ·
  <a href="https://github.com/DilipDC/wifi-sound/issues">Report a problem</a>
</p>

> **Early alpha:** this is the first working command-line build. The compact desktop interface, QR pairing, tray controls and background mode are planned next. Please expect bugs and test only on a trusted private Wi-Fi network.

## ✨ Current features

- Captures the Windows default playback mix with system loopback.
- Streams 48 kHz stereo PCM to a browser over WebSocket.
- Android receiver works in Chrome; no phone app installation.
- Local-network streaming on port 8765.
- No account, telemetry, cloud service or external audio upload.
- Windows x64 executable built automatically by GitHub Actions.
- Android front/rear camera streaming to a live Windows browser preview (480p/720p/1080p target, 15/24/30 FPS target).

## 📷 Use the phone as a camera preview

1. Start `wifi-sound.exe` on the Windows PC.
2. Open the printed HTTPS address on Android and install/trust the local certificate if Chrome requests it.
3. Scroll to **Use phone as a wireless camera**, choose front/back camera, resolution and frame rate, then tap **Start phone camera**.
4. On the PC, open the printed `https://PC-IP:8766/?camera=viewer` address to see the live stream.

**Important:** this release provides a live browser preview, not a Windows system webcam device. Zoom, Google Meet and other apps cannot select it as a camera yet. A proper Windows virtual-camera driver needs a signed and tested driver package; this build does not silently install an unsigned driver. Camera streaming is currently JPEG over WebSocket, so actual frame rate and latency depend on the phone and Wi-Fi.

## ⬇ Download and run

1. Open the **[Windows x64 build](https://github.com/DilipDC/wifi-sound/actions/runs/53136619338)**.
2. Under **Artifacts**, download `wifi-sound-windows-x64` and extract the ZIP.
3. Run `wifi-sound.exe` on your Windows PC.
4. If Windows Firewall asks, allow it on **Private networks only**.
5. Open the local address printed in the console on your Android phone (both devices must use the same Wi-Fi).
6. Tap **Connect & play** in the phone browser.

**Note:** GitHub Actions artifacts require a GitHub sign-in and expire after 30 days. A permanent one-click release download will be added after the desktop build is ready.

## 🛠 Build from source

Requirements: Rust 1.85+ and the MSVC C++ Build Tools on Windows.

```powershell
git clone https://github.com/DilipDC/wifi-sound
cd wifi-sound
cd server
cargo build --release
.\target\release\wifi-sound.exe
```

## 🔒 Network and privacy

Audio stays on your local network. The server currently listens on all network interfaces and does not yet have QR/PIN authentication. Use it only on a trusted private network, do not forward port 8765 from your router, and select **Private networks only** in Windows Firewall. Stop the program when you are finished.

## ⚡ Performance

The release binary is built with size optimization, link-time optimization and symbol stripping. Actual RAM, CPU and latency depend on Windows, audio drivers and connected receivers. The 10–20 MB RAM goal is not yet measured or guaranteed. This version uses uncompressed PCM; Opus compression is planned to reduce network bandwidth.

## 🗺 Roadmap

- [x] Windows system-audio loopback capture
- [x] Local web receiver
- [x] WebSocket audio transport
- [x] Android browser playback and volume control
- [x] Windows x64 CI executable
- [ ] Small native Windows desktop app instead of a terminal window
- [ ] Start / stop controls and visible permission / firewall guidance
- [ ] QR code for phone pairing
- [ ] Connected-device list and disconnect controls
- [ ] Optional run-in-background mode and Windows notification-area (tray) menu
- [x] Android front/rear camera stream to Windows browser preview
- [ ] Signed Windows virtual-camera driver for Zoom / Meet / OBS integration
- [ ] Opus low-bitrate streaming
- [ ] Pairing PIN / authentication
- [ ] Measure RAM, CPU, latency and audio quality on real hardware
- [ ] Permanent release download and installer

## 🤝 Contributing

Bug reports, feature requests and pull requests are welcome. Please include Windows version, audio device and a short description of the issue.

## License

MIT. See [LICENSE](LICENSE).
