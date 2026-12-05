//! Speech-to-Text (STT) — trait [`SttEngine`] beserta beberapa implementasi.
//!
//! Kontrak input: audio **mono 16 kHz** `f32` dalam `[-1.0, 1.0]`. Backend
//! dipilih saat kompilasi (feature) dan/atau saat runtime:
//!
//! | Implementasi             | Feature         | Keterangan                         |
//! | ------------------------ | --------------- | ---------------------------------- |
//! | [`MockSttEngine`]        | (selalu)        | Dummy untuk uji pipeline, tanpa model |
//! | [`WhisperSttEngine`]     | `whisper`       | whisper.cpp via `whisper-rs`       |
//! | [`SenseVoiceSttEngine`]  | `sensevoice`    | sherpa-rs (SenseVoice / offline)   |
//!
//! Semua implementasi mengembalikan bahasa hasil deteksi pada
//! [`SttResult::detected_lang`].

use crate::types::EngineError;

/// Hasil transkripsi satu segmen.
#[derive(Debug, Clone, PartialEq)]
pub struct SttResult {
    /// Teks hasil transkripsi (sudah di-trim).
    pub text: String,
    /// Kode bahasa hasil deteksi otomatis (ISO-639-1), mis. `"en"`, `"id"`.
    /// Bila backend tidak bisa mendeteksi, kembalikan `"auto"` atau `"und"`.
    pub detected_lang: String,
}

impl SttResult {
    /// `true` bila tidak ada teks (segmen kosong/hanya bising).
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }
}

/// Trait utama STT. Semua implementasi `Send` agar bisa dipindah ke worker.
pub trait SttEngine: Send {
    /// Transkripsi satu segmen audio mono 16 kHz.
    ///
    /// Implementasi **tidak boleh** memblokir selamanya; pemanggil (worker STT)
    /// berjalan di thread khusus.
    fn transcribe(&mut self, samples_16k: &[f32]) -> Result<SttResult, EngineError>;

    /// Nama backend (untuk log/debug).
    fn backend_name(&self) -> &'static str;
}

// =========================================================================
// Mock
// =========================================================================

/// STT dummy — tidak memuat model, mengembalikan teks placeholder.
///
/// Berguna untuk menguji alur end-to-end (VAD → STT → translate → UI) tanpa
/// mengunduh/mengompilasi model apa pun.
#[derive(Debug)]
pub struct MockSttEngine {
    /// Teks yang dikembalikan (default: deskripsi durasi audio).
    canned_text: Option<String>,
    /// Bahasa sumber yang dilaporkan.
    detected_lang: String,
}

impl MockSttEngine {
    /// Mock dengan teks & bahasa tetap.
    pub fn new(canned_text: impl Into<String>, detected_lang: impl Into<String>) -> Self {
        Self {
            canned_text: Some(canned_text.into()),
            detected_lang: detected_lang.into(),
        }
    }

    /// Mock yang teksnya mengikuti durasi audio (default `"auto"`).
    pub fn dynamic() -> Self {
        Self {
            canned_text: None,
            detected_lang: "auto".to_string(),
        }
    }
}

impl Default for MockSttEngine {
    fn default() -> Self {
        Self::dynamic()
    }
}

impl SttEngine for MockSttEngine {
    fn transcribe(&mut self, samples_16k: &[f32]) -> Result<SttResult, EngineError> {
        let text = match &self.canned_text {
            Some(t) => t.clone(),
            None => {
                let ms = samples_16k.len() as u64 * 1000 / 16_000;
                format!("[mock stt] {ms} ms audio")
            }
        };
        Ok(SttResult {
            text,
            detected_lang: self.detected_lang.clone(),
        })
    }

    fn backend_name(&self) -> &'static str {
        "mock"
    }
}

// =========================================================================
// Whisper (whisper-rs)
// =========================================================================

/// STT Whisper via `whisper-rs` (whisper.cpp).
///
/// Fitur `whisper` (CPU) atau `whisper-vulkan` (GPU); yang terakhir mengaktifkan
/// backend Vulkan pada library C-nya.
#[cfg(feature = "whisper")]
pub struct WhisperSttEngine {
    _ctx: whisper_rs::WhisperContext,
    state: whisper_rs::WhisperState,
    /// `None` → deteksi bahasa otomatis.
    language: Option<String>,
    n_threads: usize,
}

#[cfg(feature = "whisper")]
impl std::fmt::Debug for WhisperSttEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WhisperSttEngine")
            .field("language", &self.language)
            .field("n_threads", &self.n_threads)
            .finish()
    }
}

#[cfg(feature = "whisper")]
impl WhisperSttEngine {
    /// Muat model `.bin` (ggml) dari `model_path`.
    pub fn new(
        model_path: &std::path::Path,
        language: Option<String>,
        n_threads: usize,
    ) -> Result<Self, EngineError> {
        use whisper_rs::WhisperContextParameters;

        let ctx = whisper_rs::WhisperContext::new_with_params(
            model_path
                .to_str()
                .ok_or_else(|| EngineError::InvalidAudio("path model bukan UTF-8".into()))?,
            WhisperContextParameters::default(),
        )
        .map_err(|e| EngineError::Inference {
            engine: "whisper",
            message: format!("{e}"),
        })?;

        let state = ctx.create_state().map_err(|e| EngineError::Inference {
            engine: "whisper",
            message: format!("create_state: {e}"),
        })?;

        Ok(Self {
            _ctx: ctx,
            state,
            language,
            n_threads: n_threads.max(1),
        })
    }
}

#[cfg(feature = "whisper")]
impl SttEngine for WhisperSttEngine {
    fn transcribe(&mut self, samples_16k: &[f32]) -> Result<SttResult, EngineError> {
        use whisper_rs::{FullParams, SamplingStrategy};

        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(self.n_threads as i32);
        params.set_translate(false);
        params.set_single_segment(true);
        params.set_no_timestamps(true);
        params.set_no_context(true);
        params.set_suppress_blank(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        // Batasi konteks audio encoder ke ~5 detik (256 frames, vs default 1500 = 30 detik)
        // agar CPU mobile tidak membuang waktu memproses silence padding 27 detik.
        params.set_audio_ctx(256);
        if let Some(lang) = &self.language {
            params.set_language(Some(lang));
            // Bahasa sudah diketahui → lewati deteksi bahasa (hemat waktu).
            params.set_detect_language(false);
        } else {
            params.set_detect_language(true);
        }

        self.state
            .full(params, samples_16k)
            .map_err(|e| EngineError::Inference {
                engine: "whisper",
                message: format!("full: {e}"),
            })?;

        // Gabungkan semua segmen menjadi satu teks.
        let n = self.state.full_n_segments();
        let mut text = String::new();
        for i in 0..n {
            if let Some(seg) = self.state.get_segment(i) {
                if let Ok(s) = seg.to_str() {
                    text.push_str(s);
                }
            }
        }

        let cleaned = clean_whisper_text(&text);
        let detected_lang = match &self.language {
            Some(lang) => lang.clone(),
            None => {
                let lang_id = self.state.full_lang_id_from_state();
                whisper_rs::get_lang_str(lang_id)
                    .unwrap_or("auto")
                    .to_string()
            }
        };
        Ok(SttResult {
            text: cleaned,
            detected_lang,
        })
    }

    fn backend_name(&self) -> &'static str {
        "whisper"
    }
}

/// Buang token artefak non-ucapan umum dari Whisper (mis. `[BLANK_AUDIO]`, `(Music)`).
#[cfg(feature = "whisper")]
fn clean_whisper_text(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "[blank_audio]"
            | "(blank audio)"
            | "[music]"
            | "(music)"
            | "[applause]"
            | "(applause)"
            | "[laughter]"
            | "(laughter)"
            | "[silence]"
            | "(silence)"
            | "..."
            | ".."
    ) {
        return String::new();
    }
    if (trimmed.starts_with('[') && trimmed.ends_with(']'))
        || (trimmed.starts_with('(') && trimmed.ends_with(')'))
    {
        if trimmed.len() <= 32 {
            return String::new();
        }
    }
    trimmed.to_string()
}

// =========================================================================
// SenseVoice (sherpa-rs)
// =========================================================================

/// STT SenseVoice via `sherpa-rs` (sherpa-onnx offline recognizer).
///
/// SenseVoice mendukung multi-bahasa (Mandarin/Inggris/Jepang/Korea + bahasa
/// lain) dengan latensi rendah, cocok untuk *real-time*.
#[cfg(feature = "sensevoice")]
pub struct SenseVoiceSttEngine {
    recognizer: sherpa_rs::sense_voice::SenseVoiceRecognizer,
}

#[cfg(feature = "sensevoice")]
impl SenseVoiceSttEngine {
    /// Inisialisasi recognizer dari folder model sherpa-onnx.
    pub fn new(model_dir: &std::path::Path, num_threads: usize) -> Result<Self, EngineError> {
        let config = sherpa_rs::sense_voice::SenseVoiceConfig {
            model: model_dir.join("model.onnx").to_string_lossy().to_string(),
            tokens: model_dir.join("tokens.txt").to_string_lossy().to_string(),
            num_threads: num_threads.max(1) as i32,
            ..Default::default()
        };

        let recognizer =
            sherpa_rs::sense_voice::SenseVoiceRecognizer::new(config).map_err(|e| {
                EngineError::Inference {
                    engine: "sensevoice",
                    message: format!("{e}"),
                }
            })?;

        Ok(Self { recognizer })
    }
}

#[cfg(feature = "sensevoice")]
impl SttEngine for SenseVoiceSttEngine {
    fn transcribe(&mut self, samples_16k: &[f32]) -> Result<SttResult, EngineError> {
        let result = self
            .recognizer
            .transcribe(16_000, samples_16k)
            .map_err(|e| EngineError::Inference {
                engine: "sensevoice",
                message: format!("{e}"),
            })?;

        Ok(SttResult {
            // SenseVoice mengembalikan teks + tag bahasa; ambil teksnya saja.
            text: result.text.trim().to_string(),
            detected_lang: if result.lang.is_empty() {
                "auto".to_string()
            } else {
                result.lang
            },
        })
    }

    fn backend_name(&self) -> &'static str {
        "sensevoice"
    }
}

// =========================================================================
// Factory
// =========================================================================

/// Buat STT engine sesuai fitur yang aktif dan ketersediaan model.
///
/// Urutan prioritas: Whisper → SenseVoice → Mock. Tanpa model, selalu Mock
/// (fitur `mock-ai` aktif secara default).
#[allow(unused_variables)]
pub fn create_stt_engine(cfg: &crate::config::EngineConfig) -> Result<Box<dyn SttEngine>, EngineError> {
    #[cfg(feature = "whisper")]
    {
        // Cari model ggml-*.bin di model_dir.
        if let Some(model) = find_whisper_model(&cfg.model_dir) {
            return Ok(Box::new(WhisperSttEngine::new(
                &model,
                cfg.source_lang.clone(),
                cfg.cpu_threads,
            )?));
        }
    }

    #[cfg(feature = "sensevoice")]
    {
        let sv_dir = cfg.model_dir.join("sensevoice");
        if sv_dir.join("model.onnx").exists() {
            return Ok(Box::new(SenseVoiceSttEngine::new(&sv_dir, cfg.cpu_threads)?));
        }
    }

    Ok(Box::new(MockSttEngine::default()))
}

/// Cari file model Whisper (`*.bin`) pertama di folder.
#[cfg(feature = "whisper")]
fn find_whisper_model(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|ext| ext == "bin"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_returns_dynamic_text() {
        let mut stt = MockSttEngine::default();
        let samples = vec![0.0f32; 16_000]; // 1 detik
        let res = stt.transcribe(&samples).unwrap();
        assert!(res.text.contains("1000 ms"));
        assert_eq!(res.detected_lang, "auto");
        assert_eq!(stt.backend_name(), "mock");
    }

    #[test]
    fn mock_canned_text() {
        let mut stt = MockSttEngine::new("halo dunia", "id");
        let res = stt.transcribe(&[]).unwrap();
        assert_eq!(res.text, "halo dunia");
        assert_eq!(res.detected_lang, "id");
        assert!(!res.is_empty());
    }

    #[test]
    fn empty_result_detected() {
        let res = SttResult {
            text: "   ".into(),
            detected_lang: "id".into(),
        };
        assert!(res.is_empty());
    }
}
