//! # core-engine
//!
//! Mesin inti penerjemah **audio-ke-teks realtime 100% offline & gratis**.
//!
//! Modul ini mengorkestrasi jalur data berikut, semuanya tanpa network/HTTP:
//!
//! ```text
//! Audio mentah (loopback / mic)
//!   └─▶ audio::ring_pipe  (ring buffer SPSC lock-free)
//!         └─▶ audio::resampler (rubato → 16 kHz mono)
//!               └─▶ vad  (Silero VAD v5 / energy-based + endpointing)
//!                     └─▶ stt  (Whisper / SenseVoice / Mock)
//!                           └─▶ translate (CTranslate2 / Mock)
//!                                 └─▶ SubtitleEvent  → UI
//! ```
//!
//! ## Contoh cepat
//!
//! ```no_run
//! use core_engine::{EngineConfig, PipelineHandle};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let cfg = EngineConfig::default();
//! let pipeline = PipelineHandle::spawn(cfg)?;
//!
//! // Feed audio 48 kHz stereo dari loopback sistem (non-blocking):
//! // pipeline.push_samples(&samples, 48_000, 2);
//!
//! while let Some(ev) = pipeline.poll_subtitle() {
//!     println!("{}", ev.display_text());
//! }
//!
//! pipeline.shutdown();
//! # Ok(()) }
//! ```

#![forbid(unsafe_code)]
#![warn(missing_debug_implementations)]

pub mod audio;
pub mod config;
pub mod pipeline;
pub mod stt;
pub mod translate;
pub mod types;
pub mod vad;

// --- Re-export tipe & trait utama untuk kenyamanan pemanggil ----------------
pub use config::{AudioSourceMode, EngineConfig, PerfProfile, TranslatorMode};
pub use pipeline::{PipelineHandle, CHANNEL_CAPACITY};
pub use stt::{SttEngine, SttResult};
pub use translate::{create_translator, translate_if_needed, TranslatorEngine};
#[cfg(feature = "online-translate")]
pub use translate::OnlineTranslator;
pub use types::{AudioSegment, EngineError, SubtitleEvent};
pub use vad::{SileroVadProcessor, VadBackend, VadState};

/// Versi crate, berguna untuk log/telemetri lokal.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod integration_tests {
    //! Test integrasi lintas modul: downmix, ring buffer, endpointing VAD,
    //! dan bypass translator. (Test unit per-modul ada di masing-masing file.)

    use crate::audio::ring_pipe::downmix::downmix_to_mono;
    use crate::audio::ring_pipe::SpscRingPipe;
    use crate::audio::{VAD_FRAME_SAMPLES};
    use crate::config::EngineConfig;
    use crate::translate::{translate_if_needed, MockTranslatorEngine};
    use crate::vad::{SileroVadProcessor, VadState};

    /// Downmix stereo → mono: rata-rata kanal.
    #[test]
    fn integration_downmix_stereo_to_mono() {
        let stereo = [1.0, -1.0, 0.5, 0.5, 0.0, 1.0];
        let mono = downmix_to_mono(&stereo, 2);
        assert_eq!(mono, vec![0.0, 0.5, 0.5]);
    }

    /// Ring buffer SPSC: urutan terjaga dan kelebihan data baru dibuang saat penuh.
    #[test]
    fn integration_ring_buffer_roundtrip() {
        let (mut prod, mut cons) = SpscRingPipe::new(4);
        assert_eq!(prod.push(&[10.0, 20.0]), 2);
        assert_eq!(cons.read_all(), vec![10.0, 20.0]);

        // Buffer kosong kapasitas 4: masukan > kapasitas menyisakan 4 sampel terbaru.
        assert_eq!(prod.push(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]), 4);
        assert_eq!(cons.read_all(), vec![3.0, 4.0, 5.0, 6.0]);
    }

    /// Endpointing VAD: segmen muncul setelah jeda ≥ silence_duration_ms.
    #[test]
    fn integration_vad_endpointing() {
        let cfg = EngineConfig {
            silence_duration_ms: 96, // 3 frame
            max_segment_ms: 5_000,
            ..Default::default()
        };
        let mut vad = SileroVadProcessor::from_config(&cfg).unwrap();

        let speech = vec![0.5f32; VAD_FRAME_SAMPLES];
        let silence = vec![0.0f32; VAD_FRAME_SAMPLES];

        let mut emitted = Vec::new();
        for _ in 0..3 {
            emitted.extend(vad.push_samples(&speech));
        }
        assert!(emitted.is_empty(), "belum ada endpoint");
        assert_eq!(vad.state(), VadState::Speech);

        for _ in 0..3 {
            emitted.extend(vad.push_samples(&silence));
        }
        assert_eq!(emitted.len(), 1, "harus ada satu segmen");
        assert_eq!(vad.state(), VadState::Silence);
        assert!(!emitted[0].samples_16k.is_empty());
    }

    /// Translator di-bypass saat bahasa sumber == bahasa tujuan.
    #[test]
    fn integration_translator_bypass_same_language() {
        let mut translator = MockTranslatorEngine::default();

        // en → en: di-skip.
        let (text, skipped) =
            translate_if_needed(&mut translator, "hello", "en", "en").unwrap();
        assert_eq!(text, "hello");
        assert!(skipped);

        // en → id: diterjemahkan.
        let (text, skipped) =
            translate_if_needed(&mut translator, "hello", "en", "id").unwrap();
        assert_eq!(text, "[id] hello");
        assert!(!skipped);
    }
}
