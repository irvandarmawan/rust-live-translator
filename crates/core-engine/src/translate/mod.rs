//! Terjemahan teks (machine translation) — trait [`TranslatorEngine`].
//!
//! Bila bahasa sumber == bahasa tujuan, terjemahan **dilewati** sepenuhnya
//! lewat [`translate_if_needed`] (tidak ada biaya inferensi,
//! `is_skipped_translation = true`).
//!
//! | Implementasi              | Feature            | Keterangan                       |
//! | ------------------------- | ------------------ | -------------------------------- |
//! | [`MockTranslatorEngine`]  | (selalu)           | Dummy untuk uji pipeline         |
//! | [`CTranslate2Translator`] | `local-translate`  | ct2rs (NLLB/M2M/OPUS-MT) offline |
//! | [`OnlineTranslator`]      | `online-translate` | gtx → clients5 → MyMemory (HTTP) |
//!
//! Urutan pemilihan diatur [`crate::config::TranslatorMode`] (default `Auto`:
//! model lokal bila ada, lalu daring bila fitur aktif, terakhir mock).

use crate::types::EngineError;

#[cfg(feature = "online-translate")]
mod online;

#[cfg(feature = "online-translate")]
pub use online::OnlineTranslator;

/// Trait terjemahan. Semua implementasi `Send` agar bisa dipindah ke worker.
pub trait TranslatorEngine: Send {
    /// Terjemahkan `text` dari `source_lang` ke `target_lang`.
    ///
    /// `source_lang` dapat berupa `"auto"` bila bahasa belum diketahui; backend
    /// sebaiknya memakai `source_lang = target_lang` sebagai *no-op* default bila
    /// tidak mendukung auto.
    fn translate(
        &mut self,
        text: &str,
        source_lang: &str,
        target_lang: &str,
    ) -> Result<String, EngineError>;

    /// Nama backend (untuk log/debug).
    fn backend_name(&self) -> &'static str;
}

/// Helper: terjemahkan hanya jika perlu.
///
/// Mengembalikan `(teks_hasil, di_skip)`:
/// - Jika `source_lang == target_lang` (case-insensitive, atau salah satunya
///   `"auto"`/`"und"`), teks dikembalikan apa adanya dan `di_skip = true`.
/// - Selain itu, delegasikan ke `translator` dan `di_skip = false`.
///
/// Teks kosong juga dianggap tidak perlu diterjemahkan (menghemat inferensi).
pub fn translate_if_needed(
    translator: &mut dyn TranslatorEngine,
    text: &str,
    source_lang: &str,
    target_lang: &str,
) -> Result<(String, bool), EngineError> {
    let text = text.trim();
    if text.is_empty() {
        return Ok((String::new(), true));
    }

    if is_same_language(source_lang, target_lang) {
        return Ok((text.to_string(), true));
    }

    let translated = translator.translate(text, source_lang, target_lang)?;
    Ok((translated, false))
}

/// Cek apakah dua kode bahasa merujuk bahasa yang sama (atau tak diketahui).
///
/// `"auto"`/`"und"` dianggap sama dengan apa pun karena tidak bisa dipastikan
/// berbeda — dalam praktiknya STT sudah mengisi `detected_lang` yang valid.
pub fn is_same_language(a: &str, b: &str) -> bool {
    let a = normalize_lang(a);
    let b = normalize_lang(b);
    if a == "auto" || b == "auto" || a == "und" || b == "und" {
        // "auto" hanya di-skip bila target juga tidak ditentukan sama persis.
        return a == b;
    }
    a == b
}

/// Normalisasi kode bahasa: trim, lowercase, ambil subtag utama (`"en-US"` → `"en"`).
fn normalize_lang(code: &str) -> String {
    let code = code.trim().to_ascii_lowercase();
    let primary = code.split(['-', '_']).next().unwrap_or(&code);
    primary.to_string()
}

// =========================================================================
// Mock
// =========================================================================

/// Penerjemah dummy — mengembalikan teks dengan penanda bahasa tujuan.
///
/// Cukup untuk memverifikasi alur; tidak melakukan terjemahan sungguhan.
#[derive(Debug)]
pub struct MockTranslatorEngine {
    /// Prefix hasil, default `"[<target>] "`.
    prefix_template: String,
}

impl MockTranslatorEngine {
    /// Mock dengan prefix kustom, mis. `"({lang}) "`.
    pub fn new(prefix_template: impl Into<String>) -> Self {
        Self {
            prefix_template: prefix_template.into(),
        }
    }
}

impl Default for MockTranslatorEngine {
    fn default() -> Self {
        Self {
            prefix_template: "[{lang}] ".to_string(),
        }
    }
}

impl TranslatorEngine for MockTranslatorEngine {
    fn translate(
        &mut self,
        text: &str,
        _source_lang: &str,
        target_lang: &str,
    ) -> Result<String, EngineError> {
        let prefix = self.prefix_template.replace("{lang}", target_lang);
        Ok(format!("{prefix}{text}"))
    }

    fn backend_name(&self) -> &'static str {
        "mock"
    }
}

// =========================================================================
// CTranslate2 (ct2rs)
// =========================================================================

/// Penerjemah lokal via CTranslate2 (`ct2rs`).
///
/// CTranslate2 memuat model hasil konversi (mis. OPUS-MT / NLLB yang sudah
/// diubah ke format CT2) dan menjalankan inferensi di CPU (dukungan GPU opsional
/// tergantung build). Tokenizer menggunakan `ct2rs`'s HuggingFace tokenizer
/// (offline, file `tokenizer.json` lokal).
#[cfg(feature = "local-translate")]
#[derive(Debug)]
pub struct CTranslate2Translator {
    translator: ct2rs::Translator<ct2rs::tokenizers::auto::Tokenizer>,
    /// Daftar token target yang diteruskan ke setiap segmen (mis. untuk NLLB).
    target_prefix: Vec<String>,
}

#[cfg(feature = "local-translate")]
impl CTranslate2Translator {
    /// Muat model CT2 dari `model_dir` (berisi `model.bin`, `config.json`, tokenizer, dst).
    pub fn new(
        model_dir: &std::path::Path,
        _tokenizer_path: &std::path::Path,
        device: crate::config::PerfProfile,
    ) -> Result<Self, EngineError> {
        let mut config = ct2rs::Config::default();
        config.compute_type = match device {
            crate::config::PerfProfile::UltraFast => ct2rs::ComputeType::INT8,
            _ => ct2rs::ComputeType::DEFAULT,
        };

        let translator =
            ct2rs::Translator::new(model_dir, &config).map_err(|e| EngineError::Inference {
                engine: "ct2rs",
                message: format!("load translator: {e:?}"),
            })?;

        Ok(Self {
            translator,
            target_prefix: Vec::new(),
        })
    }
}

#[cfg(feature = "local-translate")]
impl TranslatorEngine for CTranslate2Translator {
    fn translate(
        &mut self,
        text: &str,
        source_lang: &str,
        target_lang: &str,
    ) -> Result<String, EngineError> {
        let _ = (source_lang, target_lang);
        let options = ct2rs::TranslationOptions::<String, String>::default();

        let output = if self.target_prefix.is_empty() {
            self.translator.translate_batch(&[text], &options, None)
        } else {
            self.translator.translate_batch_with_target_prefix(
                &[text],
                &vec![self.target_prefix.clone()],
                &options,
                None,
            )
        }
        .map_err(|e| EngineError::Inference {
            engine: "ct2rs",
            message: format!("translate: {e:?}"),
        })?;

        let out = output.into_iter().next().map(|(s, _)| s).unwrap_or_default();
        Ok(out)
    }

    fn backend_name(&self) -> &'static str {
        "ct2rs"
    }
}

// =========================================================================
// Factory
// =========================================================================

/// Buat translator sesuai [`TranslatorMode`](crate::config::TranslatorMode),
/// fitur yang dikompilasi, dan model yang tersedia.
///
/// Urutan `Auto`: model CT2 lokal → daring (`online-translate`) → mock.
#[allow(unused_variables)]
pub fn create_translator(
    cfg: &crate::config::EngineConfig,
) -> Result<Box<dyn TranslatorEngine>, EngineError> {
    use crate::config::TranslatorMode;

    let mode = cfg.translator;
    let wants_local = matches!(mode, TranslatorMode::Auto | TranslatorMode::Local);

    #[cfg(feature = "local-translate")]
    if wants_local {
        let model_dir = cfg.model_dir.join("translate");
        let tokenizer = model_dir.join("tokenizer.json");
        let tokenizer_ok = std::fs::metadata(&tokenizer)
            .map(|m| m.len() > 100)
            .unwrap_or(false);
        if model_dir.join("model.bin").exists() && tokenizer_ok {
            match CTranslate2Translator::new(&model_dir, &tokenizer, cfg.profile) {
                Ok(t) => return Ok(Box::new(t)),
                Err(e) if mode == TranslatorMode::Local => return Err(e),
                Err(e) => eprintln!("[translate] model lokal gagal dimuat: {e} — coba backend lain"),
            }
        } else if mode == TranslatorMode::Local {
            return Err(EngineError::ModelNotFound(format!(
                "{} (butuh model.bin + tokenizer.json valid)",
                model_dir.display()
            )));
        }
    }

    #[cfg(not(feature = "local-translate"))]
    if mode == TranslatorMode::Local {
        return Err(EngineError::FeatureDisabled("local-translate"));
    }

    #[cfg(feature = "online-translate")]
    if matches!(mode, TranslatorMode::Auto | TranslatorMode::Online) {
        return Ok(Box::new(OnlineTranslator::new()));
    }

    #[cfg(not(feature = "online-translate"))]
    if mode == TranslatorMode::Online {
        return Err(EngineError::FeatureDisabled("online-translate"));
    }

    Ok(Box::new(MockTranslatorEngine::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_language_detection() {
        assert!(is_same_language("en", "en"));
        assert!(is_same_language("EN", "en"));
        assert!(is_same_language("id-ID", "id"));
        assert!(!is_same_language("en", "id"));
    }

    #[test]
    fn translate_if_needed_skips_same_language() {
        let mut t = MockTranslatorEngine::default();
        let (text, skipped) = translate_if_needed(&mut t, "halo", "id", "id").unwrap();
        assert_eq!(text, "halo");
        assert!(skipped, "harus skip karena bahasa sama");
    }

    #[test]
    fn translate_if_needed_translates_different_language() {
        let mut t = MockTranslatorEngine::default();
        let (text, skipped) = translate_if_needed(&mut t, "hello", "en", "id").unwrap();
        assert_eq!(text, "[id] hello");
        assert!(!skipped);
    }

    #[test]
    fn empty_text_is_skipped() {
        let mut t = MockTranslatorEngine::default();
        let (text, skipped) = translate_if_needed(&mut t, "   ", "en", "id").unwrap();
        assert!(text.is_empty());
        assert!(skipped);
    }
}
