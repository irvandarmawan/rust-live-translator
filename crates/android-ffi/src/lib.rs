//! # android-ffi — Jembatan UniFFI untuk engine penerjemah offline.
//!
//! Crate ini mengekspor API minimal yang dipanggil dari Kotlin (lewat UniFFI +
//! JNA) di Android:
//!
//! ```kotlin
//! initEngine(modelDir, targetLang, cpuThreads)
//! pushAudioPcm(samples /* ShortArray, 16 kHz mono */, 16000u, 1u)
//! val sub = pollSubtitle()   // null bila belum ada
//! shutdownEngine()
//! ```
//!
//! ## Desain threading
//!
//! * `PipelineHandle::shutdown(self)` memakan kepemilikan → handle disimpan di
//!   `OnceLock<Mutex<Option<..>>>` agar bisa di-*take* saat shutdown.
//! * `push_audio_pcm` dipanggil dari thread `AudioRecord` Android (~real-time);
//!   `Mutex` hanya dikunci singkat (push ke ring buffer lock-free di dalamnya).
//! * `poll_subtitle` non-blocking — aman dipanggil dari loop UI tiap frame.
//!
//! Tidak ada jaringan/HTTP: semua konversi & inferensi lokal.

use std::sync::{Mutex, OnceLock};

use core_engine::{EngineConfig, PipelineHandle, SubtitleEvent};

uniffi::setup_scaffolding!();

/// Subtitle yang siap ditampilkan (padanan UniFFI dari `SubtitleEvent`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiSubtitle {
    /// ID monotonik (urut per segmen).
    pub id: u64,
    /// Bahasa sumber hasil deteksi otomatis (mis. `"en"`).
    pub detected_lang: String,
    /// Bahasa tujuan yang diminta (mis. `"id"`).
    pub target_lang: String,
    /// Teks asli (bahasa sumber).
    pub original_text: String,
    /// Teks terjemahan (sama dengan asli bila terjemahan di-skip).
    pub translated_text: String,
    /// Waktu segmen (epoch ms).
    pub timestamp_ms: u64,
    /// `true` bila bahasa sumber == tujuan sehingga terjemahan dilewati.
    pub is_skipped_translation: bool,
}

impl From<SubtitleEvent> for FfiSubtitle {
    fn from(ev: SubtitleEvent) -> Self {
        Self {
            id: ev.id,
            detected_lang: ev.detected_lang,
            target_lang: ev.target_lang,
            original_text: ev.original_text,
            translated_text: ev.translated_text,
            timestamp_ms: ev.timestamp_ms,
            is_skipped_translation: ev.is_skipped_translation,
        }
    }
}

/// Error yang dilempar ke Kotlin (UniFFI `Error`).
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FfiError {
    /// Gagal membuat pipeline (mis. thread OS tidak bisa dibuat).
    #[error("{msg}")]
    InitFailed { msg: String },
    /// Operasi membutuhkan engine yang sudah diinisialisasi.
    #[error("{msg}")]
    NotInitialized { msg: String },
}

/// Slot global handle pipeline. `None` = belum init / sudah shutdown.
static ENGINE: OnceLock<Mutex<Option<PipelineHandle>>> = OnceLock::new();

/// Akses singleton (dibuat sekali, tidak pernah di-*reset*).
fn engine_slot() -> &'static Mutex<Option<PipelineHandle>> {
    ENGINE.get_or_init(|| Mutex::new(None))
}

/// Rentang PCM 16-bit — dipakai untuk validasi & konversi.
const I16_FULL_SCALE: f32 = 32_768.0;

/// Inisialisasi engine.
///
/// * `model_dir` — folder model lokal (mis. `/data/data/<pkg>/files/models`).
/// * `target_lang` — kode bahasa tujuan (`"id"`, `"en"`, …).
/// * `source_lang` — kode bahasa audio sumber (`"zh"`, `"ja"`, `"ko"`, `"en"`),
///   atau `"auto"` / kosong untuk deteksi otomatis.
/// * `cpu_threads` — `0` = pakai default profil `balanced`.
///
/// Idempoten: bila sudah ada engine aktif, engine lama di-*shutdown* dulu.
#[uniffi::export]
pub fn init_engine(
    model_dir: String,
    target_lang: String,
    source_lang: String,
    cpu_threads: u32,
) -> Result<(), FfiError> {
    if target_lang.trim().is_empty() {
        return Err(FfiError::InitFailed {
            msg: "target_lang tidak boleh kosong".to_string(),
        });
    }

    let src_trimmed = source_lang.trim().to_ascii_lowercase();
    let parsed_source_lang = if src_trimmed.is_empty() || src_trimmed == "auto" {
        None
    } else {
        Some(src_trimmed)
    };

    let mut cfg = EngineConfig {
        model_dir: model_dir.into(),
        source_lang: parsed_source_lang,
        target_lang: target_lang.trim().to_ascii_lowercase(),
        // Tuning latensi rendah untuk mobile: potong segmen lebih cepat.
        silence_duration_ms: 280,
        max_segment_ms: 2200,
        pre_roll_ms: 180,
        ..Default::default()
    };
    cfg.apply_profile_defaults();
    if cpu_threads > 0 {
        cfg.cpu_threads = cpu_threads as usize;
    }

    let pipeline = PipelineHandle::spawn(cfg).map_err(|e| FfiError::InitFailed {
        msg: format!("gagal spawn pipeline: {e}"),
    })?;

    let mut slot = engine_slot().lock().map_err(|_| FfiError::InitFailed {
        msg: "mutex engine poisoned".to_string(),
    })?;
    // Ganti engine lama (bila ada) setelah engine baru siap.
    if let Some(old) = slot.take() {
        old.shutdown();
    }
    *slot = Some(pipeline);
    Ok(())
}

/// Kirim PCM `i16` interleaved (jalur `AudioRecord`) ke pipeline.
///
/// `samples` dikonversi ke `f32` dengan skala `1/32768` lalu diteruskan ke
/// [`PipelineHandle::push_samples`] (non-blocking; downmix & resampling di
/// pipeline). Bila engine belum init, sampel **dibuang diam-diam** agar callback
/// audio Android tidak pernah crash.
#[uniffi::export]
pub fn push_audio_pcm(samples: Vec<i16>, sample_rate: u32, channels: u16) {
    if samples.is_empty() || sample_rate == 0 || channels == 0 {
        return;
    }
    let Ok(slot) = engine_slot().lock() else {
        return;
    };
    let Some(pipeline) = slot.as_ref() else {
        return;
    };
    let f32_samples: Vec<f32> = samples
        .iter()
        .map(|&s| s as f32 * (1.0 / I16_FULL_SCALE))
        .collect();
    pipeline.push_samples(&f32_samples, sample_rate, channels);
}

/// Ambil satu subtitle siap tampil, atau `None`.
///
/// Non-blocking; aman dipanggil dari loop UI (mis. tiap 50–100 ms).
#[uniffi::export]
pub fn poll_subtitle() -> Option<FfiSubtitle> {
    let Ok(slot) = engine_slot().lock() else {
        return None;
    };
    let pipeline = slot.as_ref()?;
    pipeline.poll_subtitle().map(FfiSubtitle::from)
}

/// Matikan engine & `join` semua worker. Aman dipanggil berulang.
#[uniffi::export]
pub fn shutdown_engine() {
    let Ok(mut slot) = engine_slot().lock() else {
        return;
    };
    if let Some(pipeline) = slot.take() {
        pipeline.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    // Catatan: engine & audio digit test memakai Mock STT + Mock translator
    // (fitur default `mock-ai` di core-engine), jadi tidak butuh model/GPU.
    //
    // Karena state engine bersifat global, semua test di modul ini memakai
    // `TEST_LOCK` agar tidak saling menimpa.

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    /// Feed ~700 ms "ucapan" PCM16 (amplitudo tinggi) + 600 ms hening untuk
    /// memicu endpointing VAD. 48 kHz mono.
    fn feed_speech() {
        let speech: Vec<i16> = vec![13_000; 48_000 * 700 / 1000];
        push_audio_pcm(speech, 48_000, 1);
        let silence: Vec<i16> = vec![0; 48_000 * 600 / 1000];
        push_audio_pcm(silence, 48_000, 1);
    }

    /// Ambil subtitle dengan polling sampai batas `timeout`.
    fn wait_subtitle(timeout: Duration) -> Option<FfiSubtitle> {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if let Some(s) = poll_subtitle() {
                return Some(s);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        None
    }

    #[test]
    fn init_push_shutdown_cycle() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        // Pastikan mulai dari keadaan bersih.
        shutdown_engine();

        init_engine("models".to_string(), "id".to_string(), 0).expect("init engine");

        // Sebelum ada audio: tidak ada subtitle, tidak panic.
        assert!(poll_subtitle().is_none());

        feed_speech();

        let sub = wait_subtitle(Duration::from_secs(5)).expect("harus ada subtitle");
        assert_eq!(sub.detected_lang, "auto");
        assert_eq!(sub.target_lang, "id");
        assert!(!sub.original_text.is_empty());
        assert!(!sub.translated_text.is_empty());
        assert!(!sub.is_skipped_translation);

        shutdown_engine();
    }

    #[test]
    fn push_without_init_is_safe() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        shutdown_engine();
        // Tanpa init: tidak panic, tidak ada subtitle.
        feed_speech();
        assert!(poll_subtitle().is_none());

        // Input tidak valid juga aman.
        push_audio_pcm(vec![], 48_000, 1);
        push_audio_pcm(vec![1, 2, 3], 0, 1);
        push_audio_pcm(vec![1, 2, 3], 48_000, 0);
    }

    #[test]
    fn init_rejects_empty_target() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let err = init_engine("models".to_string(), "  ".to_string(), 2).unwrap_err();
        matches!(err, FfiError::InitFailed { .. });
    }

    #[test]
    fn shutdown_is_idempotent() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        shutdown_engine();
        shutdown_engine();
        // Masih bisa init lagi setelah shutdown.
        init_engine("models".to_string(), "en".to_string(), 2).expect("re-init");
        shutdown_engine();
        shutdown_engine();
    }

    #[test]
    fn subtitle_record_conversion() {
        let ev = SubtitleEvent {
            id: 42,
            detected_lang: "ja".into(),
            target_lang: "id".into(),
            original_text: "こんにちは".into(),
            translated_text: "halo".into(),
            timestamp_ms: 1234,
            is_skipped_translation: false,
            translation_engine: "online".into(),
        };
        let ffi = FfiSubtitle::from(ev.clone());
        assert_eq!(ffi.id, 42);
        assert_eq!(ffi.detected_lang, "ja");
        assert_eq!(ffi.translated_text, "halo");
        assert_eq!(ffi.timestamp_ms, 1234);
        assert!(!ffi.is_skipped_translation);
    }

    #[test]
    fn pcm16_scaling() {
        // i16::MIN → -1.0, 0 → 0.0, i16::MAX → ~1.0.
        assert_eq!((i16::MIN as f32) * (1.0 / I16_FULL_SCALE), -1.0);
        assert_eq!(0i16 as f32 * (1.0 / I16_FULL_SCALE), 0.0);
        assert!((i16::MAX as f32 * (1.0 / I16_FULL_SCALE) - 1.0).abs() < 1e-3);
    }
}
