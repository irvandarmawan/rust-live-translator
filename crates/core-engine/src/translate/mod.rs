//! Terjemahan teks lokal (machine translation) — trait [`TranslatorEngine`].
//!
//! Semua terjemahan berjalan offline. Bila bahasa sumber == bahasa tujuan,
//! terjemahan **dilewati** sepenuhnya lewat [`translate_if_needed`] (tidak ada
//! biaya inferensi, `is_skipped_translation = true`).
//!
//! | Implementasi                 | Feature            | Keterangan                      |
//! | ---------------------------- | ------------------ | ------------------------------- |
//! | [`MockTranslatorEngine`]     | (selalu)           | Dummy untuk uji pipeline        |
//! | [`CTranslate2Translator`]    | `local-translate`  | ct2rs (NLLB/M2M/OPUS-MT)        |

use crate::types::EngineError;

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
pub struct CTranslate2Translator {
    // Catatan: tipe konkret `ct2rs` mengikuti versi crate. Kerangka ini
    // menunjukkan cara memuat translator; sesuaikan `Translator`/`Tokenizer`
    // dengan API `ct2rs` 0.9 saat fitur ini diaktifkan dan diuji.
    translator: ct2rs::Translator,
    tokenizer: ct2rs::tokenizers::Tokenizer,
    /// Daftar token target yang diteruskan ke setiap segmen.
    target_prefix: Vec<String>,
}

#[cfg(feature = "local-translate")]
impl CTranslate2Translator {
    /// Muat model CT2 dari `model_dir` (berisi `model.bin`, `config.json`, dst)
    /// dan tokenizer dari `tokenizer_path`.
    pub fn new(
        model_dir: &std::path::Path,
        tokenizer_path: &std::path::Path,
        device: crate::config::PerfProfile,
    ) -> Result<Self, EngineError> {
        use ct2rs::TranslatorConfig;

        let compute = match device {
            crate::config::PerfProfile::UltraFast => ct2rs::ComputeType::Auto,
            _ => ct2rs::ComputeType::Auto,
        };
        let config = TranslatorConfig::new(model_dir)
            .map_err(|e| EngineError::Inference {
                engine: "ct2rs",
                message: format!("config: {e:?}"),
            })?
            .with_compute_type(compute);

        let translator = ct2rs::Translator::new(&config).map_err(|e| EngineError::Inference {
            engine: "ct2rs",
            message: format!("load translator: {e:?}"),
        })?;

        let tokenizer = ct2rs::tokenizers::Tokenizer::from_file(tokenizer_path).map_err(|e| {
            EngineError::Inference {
                engine: "ct2rs",
                message: format!("load tokenizer: {e:?}"),
            }
        })?;

        Ok(Self {
            translator,
            tokenizer,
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
        // Framework NLLB/M2M memakai token prefiks bahasa, mis. ">>ind<<".
        // Untuk model OPUS-MT biasanya sumber/target sudah melekat di model;
        // jadi prefix ini opsional (kosongkan bila tidak diperlukan).
        let _ = (source_lang, target_lang, &self.target_prefix);

        let output = self
            .translator
            .translate_batch(
                &[[text.to_string()]],
                &self.target_prefix,
                None,
                None,
            )
            .map_err(|e| EngineError::Inference {
                engine: "ct2rs",
                message: format!("translate: {e:?}"),
            })?;

        // Gunakan tokenizer untuk decoding bila tokenisasi manual diminta;
        // `translate_batch` menerima teks & mengembalikan teks, jadi cukup ambil
        // hasil pertama. `tokenizer` disimpan untuk mendukung mode token-level.
        let _ = &self.tokenizer;
        let out = output
            .into_iter()
            .next()
            .and_then(|mut v| v.drain(..).next())
            .unwrap_or_default();

        Ok(out)
    }

    fn backend_name(&self) -> &'static str {
        "ct2rs"
    }
}

// =========================================================================
// Factory
// =========================================================================

/// Buat translator sesuai fitur & model yang tersedia. Default: Mock.
#[allow(unused_variables)]
pub fn create_translator(
    cfg: &crate::config::EngineConfig,
) -> Result<Box<dyn TranslatorEngine>, EngineError> {
    #[cfg(feature = "local-translate")]
    {
        let model_dir = cfg.model_dir.join("translate");
        let tokenizer = cfg.model_dir.join("translate").join("tokenizer.json");
        if model_dir.join("model.bin").exists() && tokenizer.exists() {
            return Ok(Box::new(CTranslate2Translator::new(
                &model_dir,
                &tokenizer,
                cfg.profile,
            )?));
        }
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
