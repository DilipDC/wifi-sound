use eframe::egui;
use qrcode::{Color, QrCode};
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};


#[cfg(windows)]
pub fn is_installed() -> bool {
    use std::process::Command;
    Command::new("reg").args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\WiFiSound"]).output().map(|o| o.status.success()).unwrap_or(false)
}
#[cfg(not(windows))]
pub fn is_installed() -> bool { false }

pub struct DesktopApp {
    ip: String,
    https_url: String,
    audio: bool,
    microphone: bool,
    camera: bool,
    running: bool,
    audio_flag: Arc<AtomicBool>,
    microphone_flag: Arc<AtomicBool>,
    camera_flag: Arc<AtomicBool>,
    notice: String,
    installed: bool,
}

impl DesktopApp {
    pub fn new(ip: String, https_url: String, audio_flag: Arc<AtomicBool>, microphone_flag: Arc<AtomicBool>, camera_flag: Arc<AtomicBool>, installed: bool) -> Self {
        Self { ip, https_url, audio: true, microphone: false, camera: false, running: false, audio_flag, microphone_flag, camera_flag, notice: "Choose what to share, then press Start.".into(), installed }
    }
    fn apply(&self) {
        self.audio_flag.store(self.running && self.audio, Ordering::Relaxed);
        self.microphone_flag.store(self.running && self.microphone, Ordering::Relaxed);
        self.camera_flag.store(self.running && self.camera, Ordering::Relaxed);
    }
    fn install(&mut self) {
        #[cfg(windows)] {
            if let Err(e) = install_current_exe() { self.notice = format!("Install failed: {e}"); }
            else { self.notice = "Installed. A WiFi Sound desktop shortcut was created.".into(); self.installed = true; }
        }
        #[cfg(not(windows))] { self.notice = "Installer is available in the Windows build.".into(); }
    }
    fn uninstall(&mut self) {
        #[cfg(windows)] {
            if let Err(e) = uninstall_app() { self.notice = format!("Uninstall failed: {e}"); }
            else { self.notice = "WiFi Sound has been uninstalled.".into(); }
        }
    }
}
impl eframe::App for DesktopApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().frame(egui::Frame::default().inner_margin(egui::Margin::same(22))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(egui::RichText::new("◉ WiFi Sound").size(25.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new("LOCAL • PRIVATE WI-FI").small().color(egui::Color32::from_rgb(120, 150, 180)));
                });
            });
            ui.add_space(8.0);
            ui.label("Share your PC audio or use your phone as a wireless camera and microphone.");
            ui.add_space(14.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(egui::RichText::new("WHAT DO YOU WANT TO SHARE?").strong().size(12.0));
                ui.add_space(8.0);
                ui.checkbox(&mut self.audio, "PC audio → phone");
                ui.checkbox(&mut self.microphone, "Phone microphone → PC");
                ui.checkbox(&mut self.camera, "Phone camera → PC");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add_sized([120.0, 36.0], egui::Button::new(if self.running { "Stop sharing" } else { "Start sharing" })).clicked() {
                        self.running = !self.running;
                        self.apply();
                        self.notice = if self.running { "Sharing is ready. Scan the QR code with your phone.".into() } else { "Sharing stopped.".into() };
                    }
                    ui.label(if self.running { egui::RichText::new("● RUNNING").color(egui::Color32::GREEN) } else { egui::RichText::new("○ STOPPED").color(egui::Color32::GRAY) });
                });
            });
            ui.add_space(12.0);
            ui.columns(2, |cols| {
                cols[0].label(egui::RichText::new("PAIR YOUR PHONE").strong());
                cols[0].label("Connect both devices to the same Wi-Fi, then scan:");
                draw_qr(&mut cols[0], &self.https_url);
                cols[0].hyperlink_to("Open phone page", &self.https_url);
                cols[1].label(egui::RichText::new("CONNECTION").strong());
                cols[1].add_space(8.0);
                cols[1].label("PC address");
                cols[1].label(egui::RichText::new(format!("{}:8766", self.ip)).monospace().strong());
                cols[1].label("Phone page");
                cols[1].hyperlink_to("Download Android trust certificate", format!("http://{}:8765/wifi-sound-cert.crt", self.ip));
                cols[1].label(egui::RichText::new(&self.https_url).small());
                cols[1].add_space(10.0);
                cols[1].label("Camera preview on this PC:");
                cols[1].hyperlink_to("Open camera preview", format!("http://{}:8765/?camera=viewer", self.ip));
                cols[1].add_space(8.0);
                cols[1].label(egui::RichText::new("First use: install the local certificate on Android when prompted, then allow camera/microphone access in Chrome.").small().color(egui::Color32::GRAY));
            });
            ui.add_space(12.0);
            ui.label(egui::RichText::new(&self.notice).small().color(egui::Color32::from_rgb(120, 170, 220)));
            ui.separator();
            ui.horizontal(|ui| {
                if !self.installed && ui.button("Install app").clicked() { self.install(); }
                if self.installed {
                    if ui.button("Modify").clicked() { self.notice = "Modify: choose the sharing features above; settings apply when you press Start.".into(); }
                    if ui.button("Uninstall").clicked() { self.uninstall(); }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ui.label(egui::RichText::new("WiFi Sound • MIT").small().color(egui::Color32::GRAY)); });
            });
        });
    }
}
fn draw_qr(ui: &mut egui::Ui, value: &str) {
    if let Ok(code) = QrCode::new(value.as_bytes()) {
        let width = code.width();
        let cell = (140.0 / width as f32).max(1.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(cell * width as f32, cell * width as f32), egui::Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(rect, 0.0, egui::Color32::WHITE);
        for y in 0..width { for x in 0..width {
            if code[(x, y)] == Color::Dark {
                let p = egui::Rect::from_min_size(rect.min + egui::vec2(x as f32 * cell, y as f32 * cell), egui::vec2(cell, cell));
                painter.rect_filled(p, 0.0, egui::Color32::BLACK);
            }
        }}
    }
}
#[cfg(windows)]
fn install_current_exe() -> Result<(), String> {
    use std::{env, fs, process::Command};
    let source = env::current_exe().map_err(|e| e.to_string())?;
    let root = env::var("LOCALAPPDATA").map_err(|e| e.to_string())? + r"\Programs\WiFi Sound";
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let target = format!(r"{}\WiFi Sound.exe", root);
    if source.to_string_lossy().to_lowercase() != target.to_lowercase() { fs::copy(&source, &target).map_err(|e| e.to_string())?; }
    let script = format!(r#"$s=(New-Object -ComObject WScript.Shell).CreateShortcut("$env:USERPROFILE\Desktop\WiFi Sound.lnk");$s.TargetPath='{}';$s.Save();$k='HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\WiFiSound';New-Item $k -Force|Out-Null;New-ItemProperty $k DisplayName 'WiFi Sound' -PropertyType String -Force|Out-Null;New-ItemProperty $k DisplayVersion '0.2.0' -PropertyType String -Force|Out-Null;New-ItemProperty $k UninstallString ('""'+'{}'+'"" --uninstall') -PropertyType String -Force|Out-Null;New-ItemProperty $k ModifyPath ('""'+'{}'+'"" --modify') -PropertyType String -Force|Out-Null"#, target, target, target);
    let out=Command::new("powershell.exe").args(["-NoProfile","-ExecutionPolicy","Bypass","-Command",&script]).output().map_err(|e|e.to_string())?;
    if !out.status.success() { return Err(String::from_utf8_lossy(&out.stderr).to_string()); }
    Ok(())
}
#[cfg(windows)]
pub fn uninstall_app() -> Result<(), String> {
    use std::{env, process::Command, thread, time::Duration};
    let exe=env::current_exe().map_err(|e|e.to_string())?;
    let root=exe.parent().ok_or("Invalid install path")?.to_string_lossy().to_string();
    let script=format!(r#"Remove-Item "$env:USERPROFILE\Desktop\WiFi Sound.lnk" -Force -ErrorAction SilentlyContinue;Remove-Item 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\WiFiSound' -Recurse -Force -ErrorAction SilentlyContinue;Start-Sleep -Seconds 2;Remove-Item '{}' -Recurse -Force -ErrorAction SilentlyContinue"#,root);
    Command::new("powershell.exe").args(["-NoProfile","-WindowStyle","Hidden","-ExecutionPolicy","Bypass","-Command",&script]).spawn().map_err(|e|e.to_string())?;
    thread::sleep(Duration::from_millis(300));
    std::process::exit(0)
}
