//! Tipe data bersama untuk seluruh pipeline.
//!
//! Di sini didefinisikan kontrak antar-worker: potongan audio yang dihasilkan
//! VAD ([`AudioSegment`]), hasil STT (di modul `stt`), dan output akhir yang
//! dikonsumsi UI ([`SubtitleEvent`]).

use thiserror::Error;

/// Peristiwa subtitle yang siap ditampilkan oleh UI.
///
/// Satu event mewakili satu segmen ucapan yang sudah ditranskripsi (dan bila
/// perlu diterjemahkan). Semua field bersifat *value type* agar aman dikirim
/// lintas thread tanpa borrow.
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleEvent {
    /// ID monotonik (unik per segmen) — berguna untuk pengurutan di UI.
    pub id: u64,
    /// Bahasa hasil deteksi otomatis (kode ISO-639-1, mis. `"en"`).
    pub detected_lang: String,
    /// Bahasa tujuan yang diminta (mis. `"id"`).
    pub target_lang: String,
    /// Teks asli hasil STT (bahasa sumber).
    pub original_text: String,
    /// Teks terjemahan. Bila terjemahan di-skip, isinya sama dengan `original_text`.
    pub translated_text: String,
    /// Waktu (epoch/relatif) saat segmen mulai, dalam milidetik.
    pub timestamp_ms: u64,
    /// `true` jika terjemahan dilewati karena bahasa sumber == bahasa tujuan.
    pub is_skipped_translation: bool,
    /// Backend yang menghasilkan terjemahan: `"ct2rs"`, `"online"`, `"mock"`,
    /// `"skip"` (tidak perlu diterjemahkan), atau `"error"` (gagal — UI wajib
    /// memberi peringatan, jangan menampilkan teks asli seolah terjemahan).
    pub translation_engine: String,
}

impl SubtitleEvent {
    /// Teks yang sebaiknya ditampilkan pengguna.
    ///
    /// Jika terjemahan di-skip, teks asli sudah dalam bahasa tujuan, jadi
    /// keduanya identik — cukup kembalikan `translated_text`.
    pub fn display_text(&self) -> &str {
        &self.translated_text
    }
}

/// Segmen audio yang sudah siap ditranskripsi.
///
/// Selalu berformat **mono, 16 kHz, `f32`** dalam rentang `[-1.0, 1.0]`
/// (sesuai kontrak [`crate::stt::SttEngine`]).
#[derive(Debug, Clone, PartialEq)]
pub struct AudioSegment {
    /// ID segmen (lanjut ke [`SubtitleEvent::id`]).
    pub id: u64,
    /// Sampel audio mono 16 kHz.
    pub samples_16k: Vec<f32>,
    /// Waktu mulai segmen dalam milidetik.
    pub timestamp_ms: u64,
}

impl AudioSegment {
    /// Durasi segmen dalam milidetik (16 kHz → 16 sampel per ms).
    pub fn duration_ms(&self) -> u32 {
        (self.samples_16k.len() as u64 * 1000 / crate::audio::TARGET_SAMPLE_RATE as u64) as u32
    }
}

/// Error terpadu untuk seluruh engine.
///
/// Semua worker memetakan error internalnya ke varian di sini agar antarmuka
/// ke UI/FFI tetap sederhana dan stabil.
#[derive(Debug, Error)]
pub enum EngineError {
    /// Resampling gagal (konfigurasi/ukuran buffer tidak valid).
    #[error("resampling gagal: {0}")]
    Resample(String),

    /// Input audio tidak valid (format/panjang/rentang).
    #[error("audio tidak valid: {0}")]
    InvalidAudio(String),

    /// Model inferensi (VAD/STT/MT) gagal memproses data.
    #[error("kesalahan model {engine}: {message}")]
    Inference { engine: &'static str, message: String },

    /// File model tidak ditemukan di `models/`.
    #[error("model tidak ditemukan: {0}")]
    ModelNotFound(String),

    /// Backend AI belum dikompilasi / fitur tidak aktif.
    #[error("fitur '{0}' tidak aktif; bangun ulang dengan --features <nama>")]
    FeatureDisabled(&'static str),

    /// Channel tertutup (pipeline sedang shutdown).
    #[error("pipeline sudah berhenti (channel tertutup)")]
    Shutdown,

    /// Error I/O (baca file model, dsb).
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Error lainnya yang sudah dikemas sebagai pesan.
    #[error("{0}")]
    Other(String),
}
