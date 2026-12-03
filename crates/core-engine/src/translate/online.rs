//! Penerjemah daring tanpa kunci API — cadangan ketika model lokal belum ada.
//!
//! Windows build default tidak menyertakan model CT2, sehingga tanpa modul ini
//! `create_translator` selalu jatuh ke [`super::MockTranslatorEngine`] yang
//! hanya menambahkan prefix `[id]` — teks asli tampil seolah-olah terjemahan.
//! Modul ini memakai tiga titik akhir publik yang sama dengan versi Android:
//!
//! | Urutan | Penyedia   | Titik akhir                                   |
//! | ------ | ---------- | --------------------------------------------- |
//! | 1      | `gtx`      | `translate.googleapis.com/translate_a/single` |
//! | 2      | `clients5` | `clients5.google.com/translate_a/t`           |
//! | 3      | `mymemory` | `api.mymemory.translated.net/get`             |
//!
//! Semua kegagalan dikumpulkan dan dilaporkan sekaligus agar UI bisa
//! menampilkan status jujur (bukan menyamarkan teks asli sebagai terjemahan).

use std::collections::HashMap;
use std::time::Duration;

use serde_json::Value;

use super::TranslatorEngine;
use crate::types::EngineError;

/// Batas entri cache (teks berulang dari VAD sering identik).
const CACHE_CAP: usize = 512;
/// MyMemory membatasi panjang teks per permintaan (≈500 byte).
const MYMEMORY_MAX_CHARS: usize = 450;

/// Urutan penyedia yang dicoba.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Provider {
    Gtx,
    Clients5,
    MyMemory,
}

impl Provider {
    fn name(self) -> &'static str {
        match self {
            Provider::Gtx => "gtx",
            Provider::Clients5 => "clients5",
            Provider::MyMemory => "mymemory",
        }
    }
}

/// Penerjemah HTTP sinkron dengan cache LRU sederhana.
///
/// `ureq` dipakai (bukan `reqwest`) supaya tidak menyeret runtime async ke
/// worker thread yang memang sinkron.
pub struct OnlineTranslator {
    agent: ureq::Agent,
    /// Kunci: `"<src>|<tgt>|<teks>"`.
    cache: HashMap<String, String>,
}

impl OnlineTranslator {
    /// Bangun translator dengan timeout konservatif (audio realtime tidak boleh
    /// menumpuk permintaan).
    pub fn new() -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(4))
            .timeout(Duration::from_secs(8))
            .user_agent(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36",
            )
            .build();
        Self {
            agent,
            cache: HashMap::new(),
        }
    }

    /// Panggil satu penyedia. `Err` berisi alasan singkat untuk log.
    fn call(&self, provider: Provider, text: &str, src: &str, tgt: &str) -> Result<String, String> {
        match provider {
            Provider::Gtx => {
                let body = self
                    .agent
                    .get("https://translate.googleapis.com/translate_a/single")
                    .query("client", "gtx")
                    .query("sl", src)
                    .query("tl", tgt)
                    .query("dt", "t")
                    .query("q", text)
                    .call()
                    .map_err(http_err)?
                    .into_string()
                    .map_err(|e| e.to_string())?;
                let v: Value = serde_json::from_str(&body).map_err(|e| format!("json: {e}"))?;
                join_segments(&v).ok_or_else(|| "format respons tak dikenal".to_string())
            }
            Provider::Clients5 => {
                let body = self
                    .agent
                    .get("https://clients5.google.com/translate_a/t")
                    .query("client", "dict-chrome-ex")
                    .query("sl", src)
                    .query("tl", tgt)
                    .query("q", text)
                    .call()
                    .map_err(http_err)?
                    .into_string()
                    .map_err(|e| e.to_string())?;
                let v: Value = serde_json::from_str(&body).map_err(|e| format!("json: {e}"))?;
                join_segments(&v).ok_or_else(|| "format respons tak dikenal".to_string())
            }
            Provider::MyMemory => {
                // MyMemory tidak mendukung bahasa sumber "auto".
                if src == "auto" || src == "und" {
                    return Err("butuh bahasa sumber eksplisit".to_string());
                }
                let body = self
                    .agent
                    .get("https://api.mymemory.translated.net/get")
                    .query("q", text)
                    .query("langpair", &format!("{src}|{tgt}"))
                    .call()
                    .map_err(http_err)?
                    .into_string()
                    .map_err(|e| e.to_string())?;
                let v: Value = serde_json::from_str(&body).map_err(|e| format!("json: {e}"))?;
                let out = v["responseData"]["translatedText"]
                    .as_str()
                    .ok_or_else(|| "respons tanpa translatedText".to_string())?;
                let out = unescape_basic(out);
                if out.to_ascii_uppercase().contains("MYMEMORY WARNING") {
                    return Err("kuota MyMemory habis".to_string());
                }
                Ok(out)
            }
        }
    }
}

impl Default for OnlineTranslator {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for OnlineTranslator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnlineTranslator")
            .field("cache_len", &self.cache.len())
            .finish()
    }
}

impl TranslatorEngine for OnlineTranslator {
    fn translate(
        &mut self,
        text: &str,
        source_lang: &str,
        target_lang: &str,
    ) -> Result<String, EngineError> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(String::new());
        }
        let src = normalize_lang(source_lang);
        let tgt = normalize_lang(target_lang);
        let key = format!("{src}|{tgt}|{text}");
        if let Some(hit) = self.cache.get(&key) {
            return Ok(hit.clone());
        }

        let mut errors: Vec<String> = Vec::new();
        for provider in [Provider::Gtx, Provider::Clients5, Provider::MyMemory] {
            if provider == Provider::MyMemory && text.chars().count() > MYMEMORY_MAX_CHARS {
                continue;
            }
            match self.call(provider, text, &src, &tgt) {
                Ok(out) => {
                    let out = out.trim().to_string();
                    if out.is_empty() {
                        errors.push(format!("{}: hasil kosong", provider.name()));
                        continue;
                    }
                    if self.cache.len() >= CACHE_CAP {
                        self.cache.clear();
                    }
                    self.cache.insert(key, out.clone());
                    return Ok(out);
                }
                Err(e) => errors.push(format!("{}: {e}", provider.name())),
            }
        }

        Err(EngineError::Other(format!(
            "semua penyedia terjemahan gagal ({})",
            errors.join("; ")
        )))
    }

    fn backend_name(&self) -> &'static str {
        "online"
    }
}

/// Normalisasi kode bahasa: lowercase, ambil subtag utama (`en-US` → `en`).
fn normalize_lang(code: &str) -> String {
    let code = code.trim().to_ascii_lowercase();
    if code.is_empty() {
        return "auto".to_string();
    }
    code.split(['-', '_']).next().unwrap_or(&code).to_string()
}

/// Ubah error `ureq` menjadi pesan singkat (kode status / alasan jaringan).
fn http_err(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("HTTP {code}"),
        ureq::Error::Transport(t) => format!("jaringan: {t}"),
    }
}

/// Gabungkan hasil JSON dari `gtx` / `clients5`.
///
/// Bentuk yang ditangani:
/// - `gtx`: `[[["Halo","Hello",…],[" dunia"," world",…]],null,"en"]`
/// - `clients5`: `[["Halo","Hello"]]` atau `["Halo"]`
fn join_segments(v: &Value) -> Option<String> {
    let arr = v.as_array()?;
    let first = arr.first()?;
    if first.is_array() {
        // Dua bentuk:
        // - gtx:      [[["Halo",…],[" dunia",…]], null, "en"] → segmen di arr[0]
        // - clients5: [["Halo","Hello"], …]                   → segmen = arr
        let nested = first
            .as_array()
            .and_then(|a| a.first())
            .is_some_and(Value::is_array);
        let segments: &[Value] = if nested {
            first.as_array().map(Vec::as_slice).unwrap_or(&[])
        } else {
            arr.as_slice()
        };
        let mut out = String::new();
        for seg in segments {
            if let Some(t) = seg.as_array().and_then(|a| a.first()).and_then(Value::as_str) {
                out.push_str(t);
            }
        }
        return (!out.trim().is_empty()).then_some(out);
    }
    let parts: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Unescape entitas HTML umum yang dikembalikan MyMemory.
fn unescape_basic(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_language_tags() {
        assert_eq!(normalize_lang("EN-us"), "en");
        assert_eq!(normalize_lang(" zh_CN "), "zh");
        assert_eq!(normalize_lang(""), "auto");
    }

    #[test]
    fn parses_gtx_segments() {
        let v: Value = serde_json::from_str(
            r#"[[["Halo","Hello",null,null,10],[" dunia"," world",null,null,3]],null,"en"]"#,
        )
        .unwrap();
        assert_eq!(join_segments(&v).as_deref(), Some("Halo dunia"));
    }

    #[test]
    fn parses_clients5_pairs() {
        let v: Value = serde_json::from_str(r#"[["Halo","Hello"]]"#).unwrap();
        assert_eq!(join_segments(&v).as_deref(), Some("Halo"));
        let v2: Value = serde_json::from_str(r#"["Halo"]"#).unwrap();
        assert_eq!(join_segments(&v2).as_deref(), Some("Halo"));
        assert_eq!(join_segments(&Value::Null), None);
    }

    #[test]
    fn unescapes_html_entities() {
        assert_eq!(unescape_basic("it&#39;s &quot;ok&quot;"), "it's \"ok\"");
    }

    /// Uji jaringan sungguhan — jalankan manual: `cargo test -p core-engine
    /// --features online-translate -- --ignored`.
    #[test]
    #[ignore]
    fn live_translation_works() {
        let mut t = OnlineTranslator::new();
        let out = t.translate("Hello, how are you today?", "en", "id").unwrap();
        assert!(!out.is_empty());
        assert!(!out.contains("Hello, how are you today?"));
    }
}
