//! Konfigurasi engine (`EngineConfig`) dan enum pendukungnya.
//!
//! Semua knob tuning performa/akurasi dilewatkan lewat satu struct ini agar
//! pipeline, VAD, STT, dan UI cukup berbagi satu nilai konfigurasi.

use std::path::PathBuf;

/// Profil performa yang menyeimbangkan latensi vs. akurasi.
///
/// Nilai ini dipakai untuk memilih ukuran model & jumlah thread default di
/// backend AI (lihat [`EngineConfig::apply_profile_defaults`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerfProfile {
    /// Latensi minimum — model kecil, thread sedikit.
    UltraFast,
    /// Keseimbangan latensi/akurasi (default).
    Balanced,
    /// Akurasi maksimum — model lebih besar/lebih banyak thread.
    HighAccuracy,
}

impl Default for PerfProfile {
    fn default() -> Self {
        Self::Balanced
    }
}

/// Sumber audio yang ditangkap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSourceMode {
    /// Loopback audio sistem (menangkap suara aplikasi/pemutar, mis. WASAPI loopback).
    SystemLoopback,
    /// Mikrofon.
    Microphone,
}

impl Default for AudioSourceMode {
    fn default() -> Self {
        Self::SystemLoopback
    }
}

/// Backend terjemahan yang dipilih.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranslatorMode {
    /// Otomatis: model lokal bila ada → daring (fitur `online-translate`) → mock.
    Auto,
    /// Paksa model CTranslate2 lokal (gagal bila model tidak lengkap).
    Local,
    /// Paksa penerjemah daring (gtx → clients5 → MyMemory).
    Online,
    /// Dummy untuk uji pipeline — tidak menerjemahkan sungguhan.
    Mock,
}

impl Default for TranslatorMode {
    fn default() -> Self {
        Self::Auto
    }
}

impl TranslatorMode {
    /// Parse nilai CLI (`auto|local|online|mock`).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "otomatis" => Some(Self::Auto),
            "local" | "offline" | "ct2" | "ct2rs" => Some(Self::Local),
            "online" | "daring" | "http" => Some(Self::Online),
            "mock" | "dummy" => Some(Self::Mock),
            _ => None,
        }
    }
}

/// Konfigurasi lengkap engine.
///
/// Gunakan `..Default::default()` untuk nilai default yang sudah dituning:
/// target `"id"`, VAD threshold `0.5`, jeda hening `400 ms`, segmen maks `3500 ms`,
/// pre-roll `250 ms`, dan `4` thread CPU.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineConfig {
    /// Folder berisi model lokal (mis. `models/`). Default: `"models"`.
    pub model_dir: PathBuf,
    /// Kode bahasa sumber audio (ISO-639-1, mis. `"en"`, `"ja"`, `"ko"`, `"zh"`),
    /// atau `None` untuk deteksi otomatis. Default: `None`.
    pub source_lang: Option<String>,
    /// Kode bahasa tujuan terjemahan (ISO-639-1), default `"id"`.
    pub target_lang: String,
    /// Backend terjemahan: `Auto` (lokal → daring → mock), `Local`, `Online`,
    /// atau `Mock`. Default: `Auto`.
    pub translator: TranslatorMode,
    /// Profil performa.
    pub profile: PerfProfile,
    /// Sumber audio.
    pub audio_source: AudioSourceMode,
    /// Ambang probabilitas VAD `[0.0, 1.0]`; di atas nilai ini dianggap ucapan.
    pub vad_threshold: f32,
    /// Lama keheningan (ms) sebelum satu segmen dianggap selesai (*endpointing*).
    pub silence_duration_ms: u32,
    /// Durasi maksimum satu segmen (ms) — memaksa *cut* walau belum hening.
    pub max_segment_ms: u32,
    /// Audio sebelum ucapan terdeteksi yang tetap disertakan (ms), agar awal kata tidak terpotong.
    pub pre_roll_ms: u32,
    /// Jumlah thread CPU untuk inferensi.
    pub cpu_threads: usize,
    /// Sample rate default dari sumber audio (Hz); mis. 48_000 untuk WASAPI
    /// loopback. Dapat diubah per panggilan lewat `push_samples`.
    pub input_sample_rate: u32,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            model_dir: PathBuf::from("models"),
            source_lang: None,
            target_lang: "id".to_string(),
            translator: TranslatorMode::Auto,
            profile: PerfProfile::Balanced,
            audio_source: AudioSourceMode::SystemLoopback,
            vad_threshold: 0.5,
            silence_duration_ms: 400,
            max_segment_ms: 3500,
            pre_roll_ms: 250,
            cpu_threads: 4,
            input_sample_rate: 48_000,
        }
    }
}

impl EngineConfig {
    /// Terapkan nilai default yang bergantung pada [`PerfProfile`].
    ///
    /// Pemanggil (UI/FFI) sebaiknya memanggil ini setelah mengubah `profile`
    /// agar `cpu_threads` menyesuaikan. Nilai lain (VAD, timing) sengaja tidak
    /// ditimpa supaya tetap bisa dikontrol eksplisit.
    pub fn apply_profile_defaults(&mut self) {
        self.cpu_threads = match self.profile {
            PerfProfile::UltraFast => 8, // 20-core: 8 thread = sweet spot Whisper (~4.4s/segmen vs 12.7s @2 thread)
            PerfProfile::Balanced => 4,
            // Pakai semua core logis yang tersedia, minimal 4.
            PerfProfile::HighAccuracy => {
                std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(4)
                    .max(4)
            }
        };
    }

    /// `true` bila target adalah bahasa Indonesia (shortcut umum).
    pub fn target_is_indonesian(&self) -> bool {
        self.target_lang.eq_ignore_ascii_case("id")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_matches_spec() {
        let cfg = EngineConfig::default();
        assert_eq!(cfg.target_lang, "id");
        assert_eq!(cfg.profile, PerfProfile::Balanced);
        assert_eq!(cfg.audio_source, AudioSourceMode::SystemLoopback);
        assert_eq!(cfg.vad_threshold, 0.5);
        assert_eq!(cfg.silence_duration_ms, 400);
        assert_eq!(cfg.max_segment_ms, 3500);
        assert_eq!(cfg.pre_roll_ms, 250);
        assert_eq!(cfg.cpu_threads, 4);
    }

    #[test]
    fn profile_defaults_adjust_threads() {
        let mut cfg = EngineConfig {
            profile: PerfProfile::UltraFast,
            ..Default::default()
        };
        cfg.apply_profile_defaults();
        assert_eq!(cfg.cpu_threads, 2);
    }
}
