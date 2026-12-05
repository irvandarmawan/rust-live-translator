//! # desktop-win — Overlay subtitle realtime (Windows-first, tetap compile di Linux).
//!
//! Menjalankan tiga bagian dalam satu proses:
//!
//! ```text
//! cpal (loopback/mic) ──push_samples──▶ PipelineHandle (3 worker) ──poll_subtitle──▶ overlay egui
//! ```
//!
//! ## Model kepemilikan
//!
//! * `PipelineHandle::shutdown(self)` memakan kepemilikan dan `cpal::Stream`
//!   tidak `Send` di semua platform. Karena itu **satu thread "engine owner"**
//!   memegang `PipelineHandle` + `AudioCapture` selama sesi berlangsung.
//! * Overlay (`eframe::App`, thread utama) hanya mengirim [`UiCommand`] dan
//!   menerima `SubtitleEvent`/status lewat kanal — render frame tidak pernah
//!   memblokir pipeline.
//! * Mengganti target bahasa = respawn pipeline (worker translator membaca
//!   `target_lang` sekali saat spawn). Mengganti sumber audio = build ulang
//!   capture dengan `Arc` pipeline yang sama.
//!
//! ## CLI
//!
//! ```text
//! desktop-win [--target id|en|ja|ko|zh|ar] [--model-dir ./models]
//!             [--profile ultrafast|balanced|high] [--source loopback|mic]
//! ```

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use core_engine::{
    create_translator, translate_if_needed, AudioSourceMode, EngineConfig, PerfProfile,
    PipelineHandle, SubtitleEvent, TranslatorMode,
};

pub mod audio_capture;
pub mod overlay;

use audio_capture::AudioCapture;
use overlay::{SubtitleOverlayApp, UiCommand};

/// Interval polling subtitle di thread engine (≈ 100 Hz).
const ENGINE_POLL: Duration = Duration::from_millis(10);

// =========================================================================
// Parsing argumen
// =========================================================================

/// Argumen CLI yang sudah diparse; default diambil dari [`EngineConfig::default`].
#[derive(Debug, Clone)]
pub struct CliArgs {
    pub target: String,
    /// Bahasa audio sumber (`"auto"` = deteksi otomatis).
    pub source_lang: String,
    /// Backend terjemahan pilihan.
    pub translator: TranslatorMode,
    pub model_dir: String,
    pub profile: PerfProfile,
    pub source: AudioSourceMode,
    /// Lama keheningan sebelum segmen dianggap selesai (ms).
    pub silence_duration_ms: u32,
    /// Durasi maksimum satu segmen sebelum paksa cut (ms).
    pub max_segment_ms: u32,
    /// Pre-roll sebelum ucapan terdeteksi (ms).
    pub pre_roll_ms: u32,
    /// Jumlah thread CPU untuk inferensi (`None` → ikuti profil).
    pub cpu_threads: Option<usize>,
    /// `--dry-run` → cetak konfigurasi efektif lalu keluar (tanpa jendela/audio).
    pub dry_run: bool,
    /// `--selftest` → uji terjemahan 4 bahasa lalu keluar (tanpa jendela/audio).
    pub selftest: bool,
}

impl Default for CliArgs {
    fn default() -> Self {
        let cfg = EngineConfig::default();
        Self {
            target: cfg.target_lang,
            source_lang: "auto".to_string(),
            translator: cfg.translator,
            model_dir: cfg.model_dir.to_string_lossy().into_owned(),
            profile: cfg.profile,
            source: cfg.audio_source,
            silence_duration_ms: cfg.silence_duration_ms,
            max_segment_ms: cfg.max_segment_ms,
            pre_roll_ms: cfg.pre_roll_ms,
            cpu_threads: None,
            dry_run: false,
            selftest: false,
        }
    }
}

impl CliArgs {
    /// Parse `--flag value` sederhana (tanpa `clap`; tetap ringan/offline).
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Self> {
        let mut out = Self::default();
        let mut it = args.into_iter();
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--target" => out.target = take_value(&mut it, "--target")?,
                "--source-lang" => {
                    out.source_lang = take_value(&mut it, "--source-lang")?.to_ascii_lowercase()
                }
                "--translator" => {
                    let raw = take_value(&mut it, "--translator")?;
                    out.translator = TranslatorMode::parse(&raw).ok_or_else(|| {
                        anyhow::anyhow!(
                            "backend terjemahan tidak dikenal: {raw} (auto|local|online|mock)"
                        )
                    })?;
                }
                "--model-dir" => out.model_dir = take_value(&mut it, "--model-dir")?,
                "--profile" => out.profile = parse_profile(&take_value(&mut it, "--profile")?)?,
                "--source" => out.source = parse_source(&take_value(&mut it, "--source")?)?,
                "--silence-duration-ms" => {
                    out.silence_duration_ms = take_value(&mut it, "--silence-duration-ms")?
                        .parse()
                        .context("silence-duration-ms butuh integer")?;
                }
                "--max-segment-ms" => {
                    out.max_segment_ms = take_value(&mut it, "--max-segment-ms")?
                        .parse()
                        .context("max-segment-ms butuh integer")?;
                }
                "--pre-roll-ms" => {
                    out.pre_roll_ms = take_value(&mut it, "--pre-roll-ms")?
                        .parse()
                        .context("pre-roll-ms butuh integer")?;
                }
                "--cpu-threads" => {
                    let val: usize = take_value(&mut it, "--cpu-threads")?
                        .parse()
                        .context("cpu-threads butuh integer")?;
                    out.cpu_threads = Some(val);
                }
                "--dry-run" | "--list" => out.dry_run = true,
                "--selftest" | "--self-test" => out.selftest = true,
                "-h" | "--help" => {
                    print_help();
                    std::process::exit(0);
                }
                other => anyhow::bail!("argumen tidak dikenal: {other} (lihat --help)"),
            }
        }
        Ok(out)
    }

    /// Terapkan ke [`EngineConfig`] (profil → jumlah thread default).
    pub fn to_engine_config(&self) -> EngineConfig {
        let src = self.source_lang.trim().to_ascii_lowercase();
        let mut cfg = EngineConfig {
            model_dir: self.model_dir.clone().into(),
            source_lang: if src.is_empty() || src == "auto" {
                None
            } else {
                Some(src)
            },
            target_lang: self.target.clone(),
            translator: self.translator,
            profile: self.profile,
            audio_source: self.source,
            silence_duration_ms: self.silence_duration_ms,
            max_segment_ms: self.max_segment_ms,
            pre_roll_ms: self.pre_roll_ms,
            ..Default::default()
        };
        cfg.apply_profile_defaults();
        // CLI --cpu-threads menimpa default profil.
        if let Some(threads) = self.cpu_threads {
            cfg.cpu_threads = threads;
        }
        cfg
    }
}

fn take_value<I: Iterator<Item = String>>(it: &mut I, flag: &str) -> Result<String> {
    it.next().with_context(|| format!("{flag} butuh nilai"))
}

fn parse_profile(s: &str) -> Result<PerfProfile> {
    match s.to_ascii_lowercase().as_str() {
        "ultrafast" | "ultra-fast" | "ultra" => Ok(PerfProfile::UltraFast),
        "balanced" | "default" => Ok(PerfProfile::Balanced),
        "high" | "highaccuracy" | "high-accuracy" | "accurate" => Ok(PerfProfile::HighAccuracy),
        other => anyhow::bail!("profil tidak dikenal: {other} (ultrafast|balanced|high)"),
    }
}

fn parse_source(s: &str) -> Result<AudioSourceMode> {
    match s.to_ascii_lowercase().as_str() {
        "loopback" | "system" | "system-loopback" => Ok(AudioSourceMode::SystemLoopback),
        "mic" | "microphone" => Ok(AudioSourceMode::Microphone),
        other => anyhow::bail!("sumber tidak dikenal: {other} (loopback|mic)"),
    }
}

fn print_help() {
    println!(
        "desktop-win — overlay subtitle realtime (terjemahan otomatis)\n\
         \n\
         USAGE:\n  desktop-win [OPTIONS]\n\
         \n\
         OPTIONS:\n\
           --target <id|en|ja|ko|zh|ar>          Bahasa tujuan terjemahan (default: id)\n\
           --source-lang <auto|en|zh|ja|ko>      Bahasa audio sumber (default: auto)\n\
           --translator <auto|local|online|mock> Backend terjemahan (default: auto)\n\
                                                 auto   = model lokal bila ada, jika tidak daring\n\
                                                 local  = wajib model CTranslate2 (offline)\n\
                                                 online = paksa gtx/clients5/MyMemory\n\
                                                 mock   = teks asli apa adanya (uji UI saja)\n\
           --model-dir <dir>                     Folder model lokal (default: ./models)\n\
           --profile <ultrafast|balanced|high>   Profil performa (default: balanced)\n\
           --source <loopback|mic>               Sumber audio (default: loopback)\n\
           --selftest                            Uji terjemahan 4 bahasa lalu keluar\n\
           --dry-run                             Cetak konfigurasi efektif lalu keluar\n\
           -h, --help                            Tampilkan bantuan"
    );
}

/// Mode penangkapan aktif (capture bisa gagal dibuka; overlay tetap tampil).
type Capture = Option<AudioCapture>;

// =========================================================================
// Thread engine owner
// =========================================================================

/// Thread yang memiliki `PipelineHandle` + `AudioCapture` selama sesi.
struct EngineThread {
    join: Option<std::thread::JoinHandle<()>>,
}

impl EngineThread {
    fn spawn(
        cfg: EngineConfig,
        cmd_rx: Receiver<UiCommand>,
        sub_tx: Sender<SubtitleEvent>,
        status_tx: Sender<String>,
    ) -> Result<Self> {
        let join = std::thread::Builder::new()
            .name("lt-engine-owner".into())
            .spawn(move || engine_loop(cfg, cmd_rx, sub_tx, status_tx))
            .context("gagal spawn thread engine")?;
        Ok(Self { join: Some(join) })
    }

    /// Tunggu thread engine selesai (dipicu `UiCommand::Quit` / kanal tertutup).
    fn stop(mut self) {
        if let Some(h) = self.join.take() {
            let _ = h.join();
        }
    }
}

/// Bangun pipeline baru + capture untuk `source`.
fn spawn_session(
    cfg: &EngineConfig,
    source: AudioSourceMode,
    status_tx: &Sender<String>,
) -> Option<(Arc<PipelineHandle>, Capture)> {
    let pipeline = match PipelineHandle::spawn(cfg.clone()) {
        Ok(p) => Arc::new(p),
        Err(e) => {
            let _ = status_tx.send(format!("init gagal: {e}"));
            eprintln!("[engine] spawn pipeline gagal: {e}");
            return None;
        }
    };
    let capture = start_capture(Arc::clone(&pipeline), source, status_tx);
    Some((pipeline, capture))
}

/// Buka capture untuk `source`; kegagalan tidak fatal (overlay tetap berjalan).
fn start_capture(
    pipeline: Arc<PipelineHandle>,
    source: AudioSourceMode,
    status_tx: &Sender<String>,
) -> Capture {
    let backends = pipeline.backends().to_string();
    match AudioCapture::start(source, pipeline) {
        Ok(cap) => {
            eprintln!("[engine] capture aktif: {}", cap.description());
            let _ = status_tx.send(format!(
                "{} {} · {}",
                overlay::audio_source_label(source),
                short_rate(&cap.config_summary()),
                backends
            ));
            Some(cap)
        }
        Err(e) => {
            eprintln!("[engine] capture gagal: {e:#} — overlay jalan tanpa audio");
            let _ = status_tx.send(format!("audio tidak tersedia · {backends}"));
            None
        }
    }
}

/// Ambil bagian "48000 Hz" dari ringkasan konfigurasi untuk label status.
fn short_rate(summary: &str) -> String {
    summary
        .split('·')
        .next()
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Hentikan pipeline lama lalu ganti dengan sesi baru (target bahasa berubah).
fn rebuild(
    cfg: &EngineConfig,
    source: AudioSourceMode,
    old: &mut Option<(Arc<PipelineHandle>, Capture)>,
    status_tx: &Sender<String>,
) {
    if let Some((_, cap)) = old.as_ref() {
        if let Some(cap) = cap {
            cap.stop();
        }
    }
    // Pipeline lama di-shutdown setelah capture berhenti.
    if let Some((arc, _)) = old.take() {
        if let Some(handle) = Arc::into_inner(arc) {
            handle.shutdown();
        }
    }
    *old = spawn_session(cfg, source, status_tx);
}

/// Loop utama thread engine: kelola perintah UI & teruskan subtitle ke overlay.
fn engine_loop(
    mut cfg: EngineConfig,
    cmd_rx: Receiver<UiCommand>,
    sub_tx: Sender<SubtitleEvent>,
    status_tx: Sender<String>,
) {
    let mut source = cfg.audio_source;
    let mut paused = false;

    let mut session = spawn_session(&cfg, source, &status_tx);
    // Status awal jujur: sebutkan backend yang benar-benar dipakai pipeline.
    if session.is_none() {
        let _ = status_tx.send("engine gagal start".to_string());
    }

    loop {
        // --- Perintah dari overlay ---
        match cmd_rx.try_recv() {
            Ok(UiCommand::Quit) | Err(TryRecvError::Disconnected) => break,
            Ok(UiCommand::SetPaused(p)) => {
                paused = p;
                let _ = status_tx.send(if p { "dijeda" } else { "aktif" }.to_string());
            }
            Ok(UiCommand::SetTargetLang(lang)) => {
                if lang != cfg.target_lang {
                    cfg.target_lang = lang;
                    // Worker translator membaca target sekali saat spawn → respawn.
                    rebuild(&cfg, source, &mut session, &status_tx);
                }
            }
            Ok(UiCommand::SetSourceLang(lang)) => {
                if lang != cfg.source_lang {
                    cfg.source_lang = lang;
                    // Bahasa audio dibaca STT saat spawn → respawn.
                    rebuild(&cfg, source, &mut session, &status_tx);
                }
            }
            Ok(UiCommand::SetAudioSource(mode)) => {
                if mode != source {
                    source = mode;
                    if let Some((_, stored)) = session.as_mut() {
                        if let Some(cap) = stored.take() {
                            cap.stop();
                        }
                    }
                    let arc = session.as_ref().map(|(a, _)| Arc::clone(a));
                    if let (Some(arc), Some((_, stored))) = (arc, session.as_mut()) {
                        *stored = start_capture(arc, source, &status_tx);
                    }
                }
            }
            Err(TryRecvError::Empty) => {}
        }

        // --- Teruskan subtitle ke overlay ---
        if !paused {
            if let Some((pipeline, _)) = session.as_ref() {
                while let Some(ev) = pipeline.poll_subtitle() {
                    let _ = sub_tx.send(ev);
                }
            }
        }

        std::thread::sleep(ENGINE_POLL);
    }

    // Shutdown rapi: capture dulu (hentikan callback), lalu pipeline (join worker).
    if let Some((arc, cap)) = session.take() {
        if let Some(ref cap) = cap {
            cap.stop();
        }
        drop(cap);
        if let Some(handle) = Arc::into_inner(arc) {
            handle.shutdown();
        }
    }
    let _ = status_tx.send("berhenti".to_string());
}

// =========================================================================
// Self-test terjemahan (tanpa jendela & tanpa audio)
// =========================================================================

/// Uji nyata rantai terjemahan: cetak backend STT & penerjemah yang dipilih,
/// lalu terjemahkan satu kalimat dari 4 bahasa. Keluar dengan error bila
/// tidak ada satu pun yang berhasil — supaya tidak pernah "terlihat jalan"
/// padahal hanya mock.
fn run_selftest(cfg: &EngineConfig) -> Result<()> {
    let stt = core_engine::stt::create_stt_engine(cfg);
    match stt {
        Ok(engine) => println!("STT       : {}", engine.backend_name()),
        Err(e) => println!("STT       : gagal ({e})"),
    }

    let mut translator = create_translator(cfg).map_err(|e| anyhow::anyhow!("{e}"))?;
    println!("Terjemahan: {}", translator.backend_name());
    println!("Tujuan    : {}\n", cfg.target_lang);

    let samples: [(&str, &str); 4] = [
        ("en", "Hello, how are you today?"),
        ("zh", "你好，今天过得怎么样？"),
        ("ja", "こんにちは、今日は元気ですか？"),
        ("ko", "안녕하세요, 오늘 기분이 어떠세요?"),
    ];

    let mut ok = 0usize;
    for (src, text) in samples {
        match translate_if_needed(&mut *translator, text, src, &cfg.target_lang) {
            Ok((out, _)) => {
                ok += 1;
                println!("✅ {src} → {}  {text}\n   {out}", cfg.target_lang);
            }
            Err(e) => println!("❌ {src} → {}  {e}", cfg.target_lang),
        }
    }

    println!("\n{ok}/{} berhasil", samples.len());
    if ok == 0 {
        anyhow::bail!("tidak ada terjemahan yang berhasil (periksa internet / model lokal)");
    }
    Ok(())
}

// =========================================================================
// main
// =========================================================================

fn main() -> Result<()> {
    let args = CliArgs::parse(std::env::args().skip(1))?;
    let cfg = args.to_engine_config();

    if args.dry_run {
        println!("target        = {}", cfg.target_lang);
        println!(
            "source_lang   = {}",
            cfg.source_lang.as_deref().unwrap_or("auto")
        );
        println!("translator    = {:?}", cfg.translator);
        println!("model_dir     = {}", cfg.model_dir.display());
        println!("profile       = {:?}", cfg.profile);
        println!("cpu_threads   = {}", cfg.cpu_threads);
        println!("silence_ms    = {}", cfg.silence_duration_ms);
        println!("max_seg_ms    = {}", cfg.max_segment_ms);
        println!("pre_roll_ms   = {}", cfg.pre_roll_ms);
        println!("audio_source  = {:?}", cfg.audio_source);
        println!("audio_host    = {}", audio_capture::host_name());
        return Ok(());
    }

    if args.selftest {
        return run_selftest(&cfg);
    }

    eprintln!(
        "[main] host audio: {} | target={} source={} translator={:?} profile={:?} model_dir={}",
        audio_capture::host_name(),
        cfg.target_lang,
        cfg.source_lang.as_deref().unwrap_or("auto"),
        cfg.translator,
        cfg.profile,
        cfg.model_dir.display()
    );

    let (app, cmd_rx, sub_tx, status_tx) = SubtitleOverlayApp::new(
        cfg.target_lang.clone(),
        cfg.source_lang.clone(),
        cfg.audio_source,
    );

    // Thread pemilik pipeline (PipelineHandle tidak lintas-frame UI).
    let engine = EngineThread::spawn(cfg, cmd_rx, sub_tx, status_tx)?;

    // Overlay di thread utama (memblokir sampai jendela ditutup).
    let result = eframe::run_native(
        "live-translator-overlay",
        overlay::native_options(),
        Box::new(|_cc| Ok(Box::new(app))),
    );

    // Jendela ditutup → hentikan sesi dengan rapi.
    engine.stop();

    result.map_err(|e| anyhow::anyhow!("eframe gagal dijalankan: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_source_lang_and_translator() {
        let args = CliArgs::parse(argv(&[
            "--source-lang", "JA", "--translator", "online",
        ]))
        .unwrap();
        assert_eq!(args.source_lang, "ja");
        assert_eq!(args.translator, TranslatorMode::Online);
        let cfg = args.to_engine_config();
        assert_eq!(cfg.source_lang.as_deref(), Some("ja"));
        assert_eq!(cfg.translator, TranslatorMode::Online);

        // "auto" → None (deteksi otomatis), bukan string "auto".
        let args = CliArgs::parse(argv(&["--source-lang", "auto"])).unwrap();
        assert!(args.to_engine_config().source_lang.is_none());

        assert!(CliArgs::parse(argv(&["--translator", "google"])).is_err());
    }

    #[test]
    fn selftest_flag_is_parsed() {
        assert!(CliArgs::parse(argv(&["--selftest"])).unwrap().selftest);
        assert!(CliArgs::parse(argv(&["--self-test"])).unwrap().selftest);
        assert!(!CliArgs::parse(argv(&[])).unwrap().selftest);
    }

    #[test]
    fn defaults_match_engine_config() {
        let args = CliArgs::parse(argv(&[])).unwrap();
        assert_eq!(args.target, "id");
        assert_eq!(args.source_lang, "auto");
        assert_eq!(args.translator, TranslatorMode::Auto);
        assert_eq!(args.model_dir, "models");
        assert_eq!(args.profile, PerfProfile::Balanced);
        assert_eq!(args.source, AudioSourceMode::SystemLoopback);
    }

    #[test]
    fn parses_all_flags() {
        let args = CliArgs::parse(argv(&[
            "--target",
            "ja",
            "--model-dir",
            "./m",
            "--profile",
            "high",
            "--source",
            "mic",
        ]))
        .unwrap();
        assert_eq!(args.target, "ja");
        assert_eq!(args.model_dir, "./m");
        assert_eq!(args.profile, PerfProfile::HighAccuracy);
        assert_eq!(args.source, AudioSourceMode::Microphone);

        let cfg = args.to_engine_config();
        assert_eq!(cfg.target_lang, "ja");
        assert_eq!(cfg.model_dir, std::path::PathBuf::from("./m"));
        assert!(cfg.cpu_threads >= 4, "profil high memakai ≥ 4 thread");
    }

    #[test]
    fn rejects_unknown_and_missing_values() {
        assert!(CliArgs::parse(argv(&["--nope"])).is_err());
        assert!(CliArgs::parse(argv(&["--target"])).is_err());
        assert!(CliArgs::parse(argv(&["--profile", "turbo"])).is_err());
    }

    #[test]
    fn profile_and_source_aliases() {
        assert_eq!(parse_profile("UltraFast").unwrap(), PerfProfile::UltraFast);
        assert_eq!(parse_profile("high-accuracy").unwrap(), PerfProfile::HighAccuracy);
        assert_eq!(parse_source("loopback").unwrap(), AudioSourceMode::SystemLoopback);
        assert_eq!(parse_source("MIC").unwrap(), AudioSourceMode::Microphone);
    }

    #[test]
    fn short_rate_extracts_first_segment() {
        assert_eq!(short_rate("48000 Hz · 2 ch · F32"), "48000 Hz");
        assert_eq!(short_rate("berhenti"), "berhenti");
    }

    #[test]
    fn engine_loop_quits_when_command_channel_closes() {
        // Kanal perintah langsung ditutup → loop harus keluar (bukan hang),
        // dan sesi + pipeline di-shutdown dengan bersih.
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<UiCommand>();
        drop(cmd_tx);
        let (sub_tx, _sub_rx) = crossbeam_channel::unbounded();
        let (status_tx, status_rx) = crossbeam_channel::unbounded();

        let cfg = EngineConfig::default();
        let join = std::thread::Builder::new()
            .name("engine-loop-test".into())
            .spawn(move || engine_loop(cfg, cmd_rx, sub_tx, status_tx))
            .unwrap();
        join.join().expect("engine loop selesai tanpa panic");

        let statuses: Vec<String> = status_rx.try_iter().collect();
        assert!(statuses.iter().any(|s| s == "berhenti"));
    }
}
