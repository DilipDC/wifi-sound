# WiFi Sound V5

<p align="center">
  <img src="assets/wifi-sound-banner.svg" alt="WiFi Sound" width="100%">
</p>

<p align="center">
  <strong>Share Windows PC audio with your phone using one QR scan.</strong><br>
  Native Windows window · Android browser receiver · Local Wi-Fi audio
</p>

## V5 highlights

- **One-scan pairing:** open the phone page by scanning the QR code.
- **Automatic phone connection:** the browser connects to the PC as soon as the page opens.
- **One-tap playback:** tap Enable sound once to satisfy the mobile browser audio-gesture requirement.
- **QR hides after connection:** the PC window changes to a connected-phone view; use Pair another phone to show the QR again.
- **PC system audio, microphone, or both:** select the sources before sharing.
- **Live diagnostics:** connected-phone count, audio packet count, and input-level meter.
- **Private-LAN pairing token:** a random token is generated for each sharing session.
- **No phone app or cloud audio service:** the receiver runs in the phone browser.

## Run on Windows

1. Download the latest **wifi-sound-windows-x64** artifact from [GitHub Actions](https://github.com/DilipDC/wifi-sound/actions).
2. Extract the ZIP and run `wifi-sound.exe`.
3. In Windows Firewall, allow it on **Private networks only** if prompted.
4. Select PC audio, microphone, or both, then press **Start sharing**.
5. Scan the QR code using the phone camera. Wait for the PC window to show **Phone connected**.
6. On the phone page, tap **Enable sound** once and adjust the volume.

Both devices must be connected to the same trusted private Wi-Fi network. Keep the phone browser page open while listening.

## Audio troubleshooting

- If the PC input meter stays at 0%, play audio on the PC and check the selected Windows output device.
- For microphone streaming, enable microphone access in **Windows Settings → Privacy & security → Microphone** and allow desktop apps.
- If the phone connects but stays silent, check the phone's media volume and tap **Enable sound** on the receiver page.
- If the phone never appears in the PC window, check that both devices are on the same Wi-Fi and that Windows Firewall allows the app on Private networks.

## Build from source

Requirements: Rust 1.85+ and the MSVC C++ Build Tools.

```powershell
git clone https://github.com/DilipDC/wifi-sound
cd wifi-sound\server
cargo build --release
.\target\release\wifi-sound.exe
```

## Privacy and safety

Audio is sent over your local network. Use only a trusted private Wi-Fi network, do not forward port 8765 from your router, and do not expose this app directly to the public internet. The temporary pairing token protects the WebSocket audio endpoint but does not encrypt local Wi-Fi traffic. Stop sharing when finished.

## Performance status

The release build uses size optimization, link-time optimization and symbol stripping. Actual RAM use, CPU use, latency and audio quality still need measurement on real Windows hardware. Audio is currently uncompressed 48 kHz stereo PCM; Opus compression and tray mode are future improvements.

## License

MIT. See [LICENSE](LICENSE).
