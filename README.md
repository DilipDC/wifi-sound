# WiFi Sound V6

<p align="center">
  <img src="assets/wifi-sound-banner.svg" alt="WiFi Sound" width="100%">
</p>

<p align="center">
  <strong>Use your phone as a microphone and speaker for a Windows PC.</strong><br>
  Native Windows app · Android browser · Two-way audio over local Wi-Fi
</p>

## V6 features

- **PC sound → phone speaker:** Windows system audio streams to the phone browser.
- **Phone microphone → PC programs:** the phone browser captures its microphone and streams 48 kHz PCM to a selected Windows playback device.
- **Both directions together:** run PC-audio playback and phone-microphone streaming at the same time.
- **Secure browser microphone access:** the app creates a persistent local CA and a per-session HTTPS certificate. Android must trust the CA before the phone browser can request microphone permission.
- **Virtual-audio-cable routing:** select the cable's playback endpoint (usually CABLE Input); Windows programs then select its recording endpoint (usually CABLE Output) as their microphone.
- **QR setup:** one QR downloads the local CA certificate; the second opens the secure receiver page.
- **Live diagnostics:** connected phone count, PC audio packet count, phone microphone packet count, and level meters.
- **No cloud relay:** audio remains on your local Wi-Fi network.

## One-time Windows setup for phone microphone → PC

A PC with no physical microphone needs a Windows virtual audio device so desktop programs can see the incoming phone audio as a recording device.

1. Install a virtual audio cable from the publisher's official site: [VB-CABLE by VB-Audio](https://vb-audio.com/Cable/). Its Windows driver installation requires administrator permission and a restart; install only software you trust.
2. After installation, open WiFi Sound and press the refresh button beside the Windows playback-device list.
3. Choose **CABLE Input** as the Windows playback destination. WiFi Sound plays the incoming phone microphone audio into this endpoint.
4. In each Windows program that needs a microphone, choose **CABLE Output** as its recording/input device.

VB-Audio describes CABLE Input as the playback endpoint and CABLE Output as the recording endpoint; audio sent to the former is forwarded to the latter.

## Run on Windows

1. Download the latest **wifi-sound-windows-x64** artifact from [GitHub Actions](https://github.com/DilipDC/wifi-sound/actions).
2. Extract the ZIP and run `wifi-sound.exe`.
3. In Windows Firewall, allow it on **Private networks only** if prompted.
4. Select **PC sound → phone**, **Phone mic → PC**, or **Both directions**. For phone microphone routing, choose **CABLE Input**.
5. Press **Start**. Both devices must be on the same trusted private Wi-Fi network.

## First-time Android HTTPS setup

Mobile browsers only expose `getUserMedia()` microphone capture to secure pages. WiFi Sound therefore serves the receiver over HTTPS with a local certificate.

1. On the desktop window, scan the **Install CA** QR code with your phone. It opens the local certificate page.
2. Download `wifi-sound-ca.crt`.
3. Compare the SHA-256 fingerprint shown on the phone page with the fingerprint shown in the desktop app. **Do not install the certificate unless they match.**
4. In Android Settings, search for **Install a certificate** or **CA certificate**. Choose the downloaded WiFi Sound certificate and confirm. Menu names differ between Android versions.
5. Return to the desktop app and scan the **Open WiFi Sound** QR code. Open it in a browser that trusts the installed certificate.
6. Tap **Enable sound** to play PC audio on the phone. Tap **Start phone microphone** and allow microphone access to send the phone microphone to the PC.

The microphone permission prompt appears on the **phone**, not Windows. If the browser does not show a prompt, check that the receiver URL begins with `https://` and that the local CA certificate is installed and trusted.

## Audio routing

| Direction | Route |
|---|---|
| PC sound to phone | Windows system audio → WiFi Sound → HTTPS/WebSocket → phone browser speaker |
| Phone mic to PC | Phone microphone → HTTPS/WebSocket → WiFi Sound → CABLE Input → CABLE Output recording endpoint → PC programs |

The phone-microphone route uses 48 kHz mono float PCM from the browser and writes to a 48 kHz stereo float playback format. The selected Windows output device must support that format.

## Troubleshooting

- **No CABLE Input in the desktop list:** install the virtual cable driver, restart Windows if requested, then press refresh.
- **Phone mic starts but PC programs receive silence:** choose CABLE Input in WiFi Sound and CABLE Output in the target PC program's microphone settings.
- **No microphone permission prompt on the phone:** confirm you opened the HTTPS receiver URL, installed the CA certificate, and tapped Start phone microphone.
- **PC audio meter remains at 0%:** play sound on the PC and check its Windows output device.
- **Phone connects but playback is silent:** tap Enable sound and check the phone's media volume.
- **Phone does not connect:** confirm both devices use the same Wi-Fi and Windows Firewall allows WiFi Sound on Private networks.

## Build from source

Requirements: Rust stable, Windows MSVC C++ Build Tools, and a Windows x64 target.

```powershell
git clone https://github.com/DilipDC/wifi-sound
cd wifi-sound\server
cargo build --release
.\target\release\wifi-sound.exe
```

## Privacy and safety

- Audio is intended for a trusted private local network. Do not port-forward ports **8765** or **8766** from your router and do not expose the app to the public internet.
- The HTTPS receiver uses a local CA saved under the current Windows user's application-data folder. The CA private key stays on the PC; the phone receives only the public CA certificate.
- The first certificate download uses local HTTP for bootstrap. Compare the certificate's SHA-256 fingerprint with the value shown in the desktop app before installing it.
- Stop sharing when finished. The per-session pairing token changes whenever you start a new session.

## License

MIT. See [LICENSE](LICENSE).
