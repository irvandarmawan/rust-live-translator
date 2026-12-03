//! Overlay subtitle transparan berbasis [`eframe`] (egui).
//!
//! Jendela dibuat tanpa dekorasi, transparan, dan *always-on-top* sehingga bisa
//! menimpa jendela lain (mis. video/meeting). Latar panel memakai warna gelap
//! semi-transparan (`#0a0a0a` + alpha) agar teks tetap terbaca di atas apa pun.
//!
//! ## Elemen UI
//!
//! ```text
//! ┌──────────────────────────────────────────────┐
//! │ original text (kecil, abu-abu)              │
//! │ TERJEMAHAN (besar, putih, tebal)            │
//! │ [tgt id|en|ja|ko|zh|ar] [src Loop|Mic]      │
//! │ [Click-Through] [Pause/Resume]              │
//! └──────────────────────────────────────────────┘
//! ```
//!
//! ## Click-through
//!
//! Saat aktif, `ViewportCommand::MousePassthrough(true)` membuat klik lolos ke
//! jendela di bawah overlay (mirip `WS_EX_TRANSPARENT` di Windows). Karena bar
//! kontrol tidak bisa diklik saat mode ini aktif, ada **hotkey `F8`** untuk
//! mematikannya kembali (klik ulang jendela overlay untuk memunculkan kontrol).
//!
//! ## Menggeser posisi & mengubah ukuran panel
//!
//! Jendela tanpa dekorasi tidak punya title bar bawaan OS, jadi **seluruh
//! permukaan panel** berperan sebagai pegangan geser: klik-kiri-tahan di mana
//! pun (termasuk di atas tombol — tombol hanya merasakan klik, bukan seret)
//! lalu seret memicu `ViewportCommand::StartDrag` dan OS yang memindahkan
//! jendela mengikuti kursor.
//!
//! Di pojok kanan bawah ada **grip resize** (tiga garis diagonal): seret grip
//! untuk mengubah ukuran panel, dibatasi minimum 360×96 pt agar kontrol tetap
//! muat. Ukuran diubah lewat `ViewportCommand::InnerSize`.
//!
//! Saat click-through aktif panel tidak menerima klik sama sekali — matikan
//! dulu dengan `F8` untuk menggeser atau mengubah ukuran.
//!
//! ## Repaint reaktif
//!
//! egui hanya menggambar ulang saat ada input/kirim repaint eksplisit. Selama
//! sesi aktif kita meminta repaint tiap ~33 ms (≈ 30 fps) agar subtitle baru
//! cepat muncul; saat pause, repaint diturunkan ke 250 ms (hemat CPU).

use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui::{self, Color32, RichText, Rounding, Vec2};
use core_engine::{AudioSourceMode, PipelineHandle, SubtitleEvent};

/// Interval repaint saat pipeline aktif (≈ 30 fps).
const REPAINT_ACTIVE: Duration = Duration::from_millis(33);
/// Interval repaint saat pause (hemat CPU, UI tetap responsif).
const REPAINT_IDLE: Duration = Duration::from_millis(250);
/// Lama subtitle bertahan di layar sebelum dibersihkan (ms).
const SUBTITLE_MAX_AGE_MS: u64 = 6_000;

/// Warna latar panel: `#0a0a0a` dengan alpha (semi-transparan gelap).
const BG_RGBA: [u8; 4] = [0x0a, 0x0a, 0x0a, 0xd0]; // alpha 208/255
/// Warna teks terjemahan (putih).
const TEXT_MAIN: Color32 = Color32::WHITE;
/// Warna teks asli (abu-abu terang).
const TEXT_SUB: Color32 = Color32::from_rgb(0xb0, 0xb4, 0xba);
/// Warna aksen (status aktif).
const ACCENT: Color32 = Color32::from_rgb(0x5c, 0xd6, 0x7a);
/// Warna peringatan (terjemahan gagal / backend mock).
const WARN: Color32 = Color32::from_rgb(0xf5, 0xc2, 0x42);

/// Bahasa audio sumber yang bisa dipilih (selain deteksi otomatis).
pub const AUDIO_LANGS: &[(&str, &str)] = &[
    ("auto", "Auto"),
    ("en", "EN"),
    ("zh", "ZH"),
    ("ja", "JA"),
    ("ko", "KO"),
];

/// Bahasa tujuan yang didukung bar kontrol.
pub const TARGET_LANGS: &[(&str, &str)] = &[
    ("id", "ID"),
    ("en", "EN"),
    ("ja", "JA"),
    ("ko", "KO"),
    ("zh", "ZH"),
    ("ar", "AR"),
];

/// Perintah dari UI ke pemilik pipeline (thread utama).
///
/// UI **tidak** memegang `PipelineHandle`; ia hanya mengirim perintah, sehingga
/// penggantian sumber audio / perubahan bahasa tujuan bisa dilakukan tanpa
/// memblokir render frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiCommand {
    /// Ganti bahasa tujuan terjemahan (kode ISO-639-1).
    SetTargetLang(String),
    /// Ganti bahasa audio sumber (`None` = deteksi otomatis). STT membaca
    /// bahasa saat spawn → pipeline di-respawn.
    SetSourceLang(Option<String>),
    /// Ganti sumber audio (`SystemLoopback` ↔ `Microphone`).
    SetAudioSource(AudioSourceMode),
    /// Pause / resume konsumsi audio (pipeline tetap hidup).
    SetPaused(bool),
    /// Tutup aplikasi.
    Quit,
}

/// Nama pendek mode sumber audio untuk UI.
pub fn audio_source_label(mode: AudioSourceMode) -> &'static str {
    match mode {
        AudioSourceMode::SystemLoopback => "Loopback",
        AudioSourceMode::Microphone => "Mic",
    }
}

/// Aplikasi `eframe::App` overlay subtitle.
pub struct SubtitleOverlayApp {
    /// Perintah ke pemilik pipeline.
    cmd_tx: Sender<UiCommand>,
    /// Event yang dikirim balik oleh pemilik pipeline (subtitle baru).
    subtitle_rx: Receiver<SubtitleEvent>,
    /// Status sesi untuk ditampilkan.
    live_status: Receiver<String>,

    target_lang: String,
    /// Bahasa audio sumber; `None` = deteksi otomatis.
    source_lang: Option<String>,
    audio_source: AudioSourceMode,
    click_through: bool,
    paused: bool,

    subtitle: Option<SubtitleEvent>,
    subtitle_received_at: Instant,
    status_text: String,
}

impl SubtitleOverlayApp {
    /// Buat app + kanal perintah/status. Pemilik thread utama menyimpan ujung
    /// `Receiver<UiCommand>` & `Sender<SubtitleEvent>`/`Sender<String>`.
    pub fn new(
        target_lang: impl Into<String>,
        source_lang: Option<String>,
        audio_source: AudioSourceMode,
    ) -> (Self, Receiver<UiCommand>, Sender<SubtitleEvent>, Sender<String>) {
        let (cmd_tx, cmd_rx) = unbounded();
        let (sub_tx, sub_rx) = unbounded();
        let (status_tx, status_rx) = unbounded();
        let app = Self {
            cmd_tx,
            subtitle_rx: sub_rx,
            live_status: status_rx,
            target_lang: target_lang.into(),
            source_lang,
            audio_source,
            click_through: false,
            paused: false,
            subtitle: None,
            subtitle_received_at: Instant::now() - Duration::from_secs(60),
            status_text: "menunggu audio…".to_string(),
        };
        (app, cmd_rx, sub_tx, status_tx)
    }

    /// Overlay builder viewport: transparan, always-on-top, tanpa dekorasi.
    pub fn viewport_builder() -> egui::ViewportBuilder {
        egui::ViewportBuilder::default()
            .with_title("Live Translator — Subtitle Overlay")
            .with_app_id("live-translator-overlay")
            .with_inner_size(Vec2::new(760.0, 220.0))
            .with_min_inner_size(Vec2::new(420.0, 120.0))
            .with_position(egui::pos2(320.0, 640.0))
            .with_transparent(true)
            .with_decorations(false)
            .with_resizable(true)
            .with_always_on_top()
            // Kontrol tetap bisa diklik (click-through diatur runtime).
            .with_mouse_passthrough(false)
    }

    /// Aktif/nonaktifkan klik-tembus.
    pub fn set_mouse_passthrough(&mut self, ctx: &egui::Context, enabled: bool) {
        self.click_through = enabled;
        ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(enabled));
    }

    /// Terima subtitle baru dari thread pipeline (dipanggil tiap frame).
    fn drain_subtitles(&mut self) {
        while let Ok(ev) = self.subtitle_rx.try_recv() {
            self.subtitle = Some(ev);
            self.subtitle_received_at = Instant::now();
        }
        while let Ok(s) = self.live_status.try_recv() {
            self.status_text = s;
        }
        // Bersihkan subtitle lama.
        if self.subtitle.is_some()
            && self.subtitle_received_at.elapsed() > Duration::from_millis(SUBTITLE_MAX_AGE_MS)
        {
            self.subtitle = None;
        }
    }

    /// Render bar kontrol ringkas.
    fn controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;

            // --- Pilih bahasa tujuan ---
            ui.label(RichText::new("→").color(TEXT_SUB).small());
            for (code, label) in TARGET_LANGS {
                let selected = self.target_lang == *code;
                let btn = egui::Button::new(
                    RichText::new(*label)
                        .small()
                        .color(if selected { Color32::BLACK } else { TEXT_SUB }),
                )
                .fill(if selected {
                    ACCENT
                } else {
                    Color32::from_rgb(0x1e, 0x1e, 0x1e)
                })
                .rounding(Rounding::same(4.0));
                if ui.add(btn).on_hover_text(format!("Terjemahkan ke {code}")).clicked() {
                    if !selected {
                        self.target_lang = (*code).to_string();
                        let _ = self.cmd_tx.send(UiCommand::SetTargetLang(self.target_lang.clone()));
                    }
                }
            }

            ui.separator();

            // --- Pilih bahasa audio sumber (auto/EN/ZH/JA/KO) ---
            ui.label(RichText::new("Audio").color(TEXT_SUB).small());
            let current_src = self.source_lang.clone().unwrap_or_else(|| "auto".to_string());
            for (code, label) in AUDIO_LANGS {
                let selected = current_src == *code;
                let btn = egui::Button::new(
                    RichText::new(*label)
                        .small()
                        .color(if selected { Color32::BLACK } else { TEXT_SUB }),
                )
                .fill(if selected {
                    ACCENT
                } else {
                    Color32::from_rgb(0x1e, 0x1e, 0x1e)
                })
                .rounding(Rounding::same(4.0));
                if ui
                    .add(btn)
                    .on_hover_text(if *code == "auto" {
                        "Deteksi bahasa otomatis"
                    } else {
                        "Paksa bahasa audio (lebih akurat & cepat)"
                    })
                    .clicked()
                    && !selected
                {
                    self.source_lang = if *code == "auto" {
                        None
                    } else {
                        Some((*code).to_string())
                    };
                    let _ = self
                        .cmd_tx
                        .send(UiCommand::SetSourceLang(self.source_lang.clone()));
                }
            }

            ui.separator();

            // --- Pilih sumber audio ---
            ui.label(RichText::new("Src").color(TEXT_SUB).small());
            for mode in [AudioSourceMode::SystemLoopback, AudioSourceMode::Microphone] {
                let selected = self.audio_source == mode;
                let label = audio_source_label(mode);
                let btn = egui::Button::new(
                    RichText::new(label)
                        .small()
                        .color(if selected { Color32::BLACK } else { TEXT_SUB }),
                )
                .fill(if selected {
                    ACCENT
                } else {
                    Color32::from_rgb(0x1e, 0x1e, 0x1e)
                })
                .rounding(Rounding::same(4.0));
                if ui.add(btn).clicked() && !selected {
                    self.audio_source = mode;
                    let _ = self.cmd_tx.send(UiCommand::SetAudioSource(mode));
                }
            }

            ui.separator();

            // --- Click-through toggle ---
            let ct_label = if self.click_through {
                "Click-Through ✓"
            } else {
                "Click-Through"
            };
            if ui
                .add(
                    egui::Button::new(RichText::new(ct_label).small().color(TEXT_SUB))
                        .fill(Color32::from_rgb(0x1e, 0x1e, 0x1e))
                        .rounding(Rounding::same(4.0)),
                )
                .on_hover_text("Klik diteruskan ke jendela di bawah (F8 untuk kembali)")
                .clicked()
            {
                let ctx = ui.ctx().clone();
                self.set_mouse_passthrough(&ctx, !self.click_through);
            }

            // --- Pause / Resume ---
            let pr_label = if self.paused { "▶ Resume" } else { "⏸ Pause" };
            if ui
                .add(
                    egui::Button::new(RichText::new(pr_label).small().color(TEXT_SUB))
                        .fill(Color32::from_rgb(0x1e, 0x1e, 0x1e))
                        .rounding(Rounding::same(4.0)),
                )
                .clicked()
            {
                self.paused = !self.paused;
                let _ = self.cmd_tx.send(UiCommand::SetPaused(self.paused));
            }

            // Status kecil di kanan.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(format!(
                        "● {} · {}{}",
                        self.status_text,
                        self.target_lang,
                        if self.paused { " · paused" } else { "" }
                    ))
                    .color(if self.paused { TEXT_SUB } else { ACCENT })
                    .small(),
                );
            });
        });
    }
}

impl eframe::App for SubtitleOverlayApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // Latar jendela transparan; panel di `update` yang memberi warna.
        [0.0, 0.0, 0.0, 0.0]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_subtitles();

        // Hotkey global di dalam jendela: F8 mematikan click-through.
        if ctx.input(|i| i.key_pressed(egui::Key::F8)) && self.click_through {
            self.set_mouse_passthrough(ctx, false);
        }

        let bg = Color32::from_rgba_unmultiplied(BG_RGBA[0], BG_RGBA[1], BG_RGBA[2], BG_RGBA[3]);
        let panel = egui::Frame::none()
            .fill(bg)
            .inner_margin(egui::Margin::same(12.0))
            .rounding(Rounding::same(10.0));

        // Siapkan teks sebelum closure agar pinjaman `self` tetap sederhana.
        let original = self
            .subtitle
            .as_ref()
            .map(|s| s.original_text.clone())
            .unwrap_or_default();
        // Status jujur: jangan tampilkan teks asli seolah-olah terjemahan.
        let engine = self
            .subtitle
            .as_ref()
            .map(|s| s.translation_engine.as_str())
            .unwrap_or("");
        let failed = engine == "error";
        let is_mock = engine == "mock";
        let skipped = engine == "skip";
        let translated = match self.subtitle.as_ref() {
            Some(_) if failed => String::new(),
            Some(s) => s.display_text().to_string(),
            None if self.paused => "⏸ dijeda".to_string(),
            None => "…".to_string(),
        };

        egui::CentralPanel::default()
            .frame(egui::Frame::none())
            .show(ctx, |ui| {
                let full_rect = ui.max_rect();

                // --- (1) Pegangan geser: SELURUH permukaan jendela ---
                // Didaftarkan SEBELUM widget lain supaya tombol/kombo (ditambah
                // belakangan = di atas dalam hit-test) tetap menerima kliknya.
                // Tombol hanya merasakan klik, bukan seret, jadi seret dari
                // mana pun di panel memindahkan jendela.
                let window_drag = ui
                    .interact(full_rect, ui.id().with("window_drag"), egui::Sense::drag())
                    .on_hover_cursor(egui::CursorIcon::Grab)
                    .on_hover_text("Seret untuk memindahkan panel");
                if window_drag.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }

                panel.show(ui, |ui| {
                    ui.set_width(ui.available_width());

                    // --- Teks asli (kecil, abu-abu) ---
                    if !original.is_empty() {
                        ui.label(RichText::new(&original).size(14.0).color(TEXT_SUB));
                        ui.add_space(2.0);
                    }

                    // --- Teks terjemahan (besar, putih, tebal) ---
                    if !translated.is_empty() {
                        ui.label(
                            RichText::new(&translated)
                                .size(28.0)
                                .strong()
                                .color(TEXT_MAIN),
                        );
                    }

                    // --- Peringatan jujur saat terjemahan tidak benar-benar jalan ---
                    if failed {
                        ui.label(
                            RichText::new("⚠ Terjemahan gagal — periksa koneksi internet")
                                .size(16.0)
                                .color(WARN),
                        );
                    } else if is_mock {
                        ui.label(
                            RichText::new(
                                "⚠ Backend mock aktif — teks di atas belum diterjemahkan \
                                 (pakai --features online-translate atau model lokal)",
                            )
                            .size(12.0)
                            .color(WARN),
                        );
                    } else if skipped {
                        ui.label(
                            RichText::new("· bahasa sumber sama dengan tujuan")
                                .size(12.0)
                                .color(TEXT_SUB),
                        );
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    self.controls(ui);
                });

                // --- (2) Grip resize di pojok kanan bawah ---
                // Didaftarkan TERAKHIR supaya memenangkan hit-test di pojok.
                let grip = 14.0_f32;
                let grip_rect = egui::Rect::from_min_size(
                    full_rect.max - egui::Vec2::splat(grip),
                    egui::Vec2::splat(grip),
                );
                let grip_resp = ui
                    .interact(
                        grip_rect,
                        ui.id().with("resize_grip"),
                        egui::Sense::click_and_drag(),
                    )
                    .on_hover_cursor(egui::CursorIcon::ResizeNwSe)
                    .on_hover_text("Seret untuk mengubah ukuran panel");
                if grip_resp.dragged() {
                    if let Some(p) = ctx.pointer_interact_pos() {
                        // Posisi pointer = sudut kiri-atas jendela + ukuran baru.
                        let w = (p.x - full_rect.min.x + grip * 0.5).clamp(360.0, 1920.0);
                        let h = (p.y - full_rect.min.y + grip * 0.5).clamp(96.0, 1080.0);
                        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w, h)));
                    }
                }
                // Penanda visual: tiga garis diagonal (menyala saat hover/seret).
                let grip_color = if grip_resp.hovered() || grip_resp.dragged() {
                    ACCENT
                } else {
                    TEXT_SUB
                };
                for i in 0..3 {
                    let o = i as f32 * 4.0 + 4.0;
                    ui.painter().line_segment(
                        [
                            grip_rect.max - egui::vec2(o, 2.0),
                            grip_rect.max - egui::vec2(2.0, o),
                        ],
                        egui::Stroke::new(1.5_f32, grip_color),
                    );
                }
            });

        // Repaint reaktif agar subtitle baru segera tampil.
        ctx.request_repaint_after(if self.paused {
            REPAINT_IDLE
        } else {
            REPAINT_ACTIVE
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = self.cmd_tx.send(UiCommand::Quit);
    }
}

/// Konfigurasi `eframe::NativeOptions` untuk overlay.
pub fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: SubtitleOverlayApp::viewport_builder(),
        ..Default::default()
    }
}

/// Jalankan overlay di thread pemanggil (blocking sampai jendela ditutup).
///
/// Menerima `handle` agar overlay bisa langsung mengambil subtitle — namun
/// desain kanonik memakai `PipelineHandle` di thread pemilik yang meneruskan
/// event lewat kanal. Parameter ini disediakan untuk pemakaian sederhana.
pub fn run(
    target_lang: impl Into<String>,
    audio_source: AudioSourceMode,
    _handle: Option<Arc<PipelineHandle>>,
) -> eframe::Result<()> {
    let (app, _cmd_rx, _sub_tx, _status_tx) = SubtitleOverlayApp::new(target_lang, None, audio_source);
    eframe::run_native(
        "live-translator-overlay",
        native_options(),
        Box::new(|_cc| Ok(Box::new(app))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_event(id: u64) -> SubtitleEvent {
        SubtitleEvent {
            id,
            detected_lang: "en".into(),
            target_lang: "id".into(),
            original_text: "hello world".into(),
            translated_text: "halo dunia".into(),
            timestamp_ms: 1_000,
            is_skipped_translation: false,
            translation_engine: "online".into(),
        }
    }

    #[test]
    fn target_langs_cover_spec() {
        let codes: Vec<&str> = TARGET_LANGS.iter().map(|(c, _)| *c).collect();
        assert_eq!(codes, vec!["id", "en", "ja", "ko", "zh", "ar"]);
    }

    #[test]
    fn audio_langs_cover_spec() {
        let codes: Vec<&str> = AUDIO_LANGS.iter().map(|(c, _)| *c).collect();
        assert_eq!(codes, vec!["auto", "en", "zh", "ja", "ko"]);
    }

    #[test]
    fn audio_source_labels() {
        assert_eq!(audio_source_label(AudioSourceMode::SystemLoopback), "Loopback");
        assert_eq!(audio_source_label(AudioSourceMode::Microphone), "Mic");
    }

    #[test]
    fn app_receives_subtitle_and_defaults() {
        let (mut app, _cmd_rx, sub_tx, status_tx) =
            SubtitleOverlayApp::new("id", None, AudioSourceMode::SystemLoopback);
        assert_eq!(app.target_lang, "id");
        assert!(app.source_lang.is_none());
        assert!(!app.click_through);
        assert!(!app.paused);

        sub_tx.send(sample_event(7)).unwrap();
        status_tx.send("Loopback 48k".to_string()).unwrap();
        app.drain_subtitles();

        let ev = app.subtitle.as_ref().expect("subtitle diterima");
        assert_eq!(ev.display_text(), "halo dunia");
        assert_eq!(app.status_text, "Loopback 48k");
    }

    #[test]
    fn viewport_is_transparent_and_undecorated() {
        let vb = SubtitleOverlayApp::viewport_builder();
        assert_eq!(vb.transparent, Some(true));
        assert_eq!(vb.decorations, Some(false));
        assert_eq!(vb.window_level, Some(egui::WindowLevel::AlwaysOnTop));
    }

    #[test]
    fn bg_color_is_dark_and_semi_transparent() {
        assert_eq!(&BG_RGBA[..3], &[0x0a, 0x0a, 0x0a]);
        assert!(BG_RGBA[3] > 0 && BG_RGBA[3] < 255);
    }
}
