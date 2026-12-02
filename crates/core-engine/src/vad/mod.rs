//! Voice Activity Detection (VAD) + *smart endpointing*.
//!
//! Modul ini memecah stream audio 16 kHz mono menjadi [`AudioSegment`] yang siap
//! ditranskripsi. Alurnya:
//!
//! 1. Audio masuk diakumulasi menjadi **frame 512 sampel (32 ms)**.
//! 2. Setiap frame diberi skor "ucapan" oleh backend VAD:
//!    - **Silero VAD v5** via ONNX Runtime (`ort`) — akurat, tahan bising.
//!    - **Energy-based** — fallback ringan saat model `.onnx` belum ada atau
//!      fitur `mock-ai` aktif. Berguna untuk unit test & pipeline awal.
//! 3. **Pre-roll buffer** 250 ms menyimpan audio sebelum ucapan terdeteksi agar
//!    suku kata pertama tidak terpotong.
//! 4. **Endpointing pintar:** segmen dikirim ketika
//!    - keheningan berlanjut ≥ `silence_duration_ms`, **atau**
//!    - durasi segmen ≥ `max_segment_ms` (paksa *cut* untuk latensi).

use crate::audio::{ms_to_samples_16k, samples_16k_to_ms, VAD_FRAME_SAMPLES};
use crate::config::EngineConfig;
use crate::types::{AudioSegment, EngineError};

/// Status internal VAD terhadap satu stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadState {
    /// Belum ada ucapan aktif — hanya mengisi pre-roll buffer.
    Silence,
    /// Ucapan sedang berlangsung — audio diakumulasi ke segmen.
    Speech,
}

/// Backend yang dipilih saat inisialisasi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadBackend {
    /// Silero VAD v5 (ONNX) — aktif hanya jika model tersedia & fitur aktif.
    Silero,
    /// Fallback berbasis energi (RMS) — selalu tersedia.
    Energy,
}

/// Hasil satu frame dari backend VAD.
#[derive(Debug, Clone, Copy)]
struct FrameScore {
    /// `true` bila frame dianggap ucapan (di atas threshold).
    is_speech: bool,
    /// Raw probability / level `[0.0, 1.0]` untuk estimasi bahasa & debugging.
    score: f32,
}

/// Detektor aktivitas suara + endpointing untuk stream audio 16 kHz mono.
#[derive(Debug)]
pub struct SileroVadProcessor {
    backend_kind: VadBackend,
    /// ONNX session opsional (hanya ada bila backend Silero aktif).
    #[cfg(feature = "onnx-vad")]
    session: Option<OrtSilero>,
    /// Ambang skor untuk memutuskan "ucapan".
    threshold: f32,

    // --- State streaming -----------------------------------------------------
    state: VadState,
    /// Sampel mentah yang menunggu diproses per-frame (antrean input).
    pending: Vec<f32>,
    /// Segmen yang sedang diakumulasi (None saat Silence).
    segment: Vec<f32>,
    /// Pre-roll ring buffer berukuran `pre_roll_ms`.
    preroll: Vec<f32>,
    /// Jumlah frame hening berturut-turut saat sedang Speech.
    silent_frames: u32,
    /// Jumlah frame total pada segmen saat ini.
    total_frames: u32,
    /// ID segmen berikutnya.
    next_id: u64,
    /// Timestamp (ms) saat ucapan pada segmen aktif pertama kali terdeteksi.
    segment_start_ms: u64,
    /// Uptime total (sampel) yang sudah diproses — sumber timestamp.
    consumed_samples: u64,
    /// Skor VAD frame terbaru `[0,1]` (untuk monitoring/debug).
    last_score: f32,

    // --- Konfigurasi (disalin dari EngineConfig) -----------------------------
    pre_roll_samples: usize,
    silence_frames_to_end: u32,
    max_segment_frames: u32,
}

impl SileroVadProcessor {
    /// Buat processor dari [`EngineConfig`].
    ///
    /// Memilih backend Silero jika model `silero_vad_v5.onnx` ada **dan** fitur
    /// ONNX aktif; selain itu jatuh ke energy-based.
    pub fn from_config(cfg: &EngineConfig) -> Result<Self, EngineError> {
        let pre_roll_samples = ms_to_samples_16k(cfg.pre_roll_ms);
        let silence_frames_to_end = (ms_to_samples_16k(cfg.silence_duration_ms)
            / VAD_FRAME_SAMPLES)
            .max(1) as u32;
        let max_segment_frames =
            (ms_to_samples_16k(cfg.max_segment_ms) / VAD_FRAME_SAMPLES).max(1) as u32;

        // `mut` hanya diperlukan saat fitur onnx-vad aktif (blok di bawah
        // memutakhirkan `session` & `backend_kind`).
        #[allow(unused_mut)]
        let mut this = Self {
            backend_kind: VadBackend::Energy,
            #[cfg(feature = "onnx-vad")]
            session: None,
            threshold: cfg.vad_threshold.clamp(0.0, 1.0),
            state: VadState::Silence,
            pending: Vec::new(),
            segment: Vec::new(),
            preroll: Vec::with_capacity(pre_roll_samples + VAD_FRAME_SAMPLES),
            silent_frames: 0,
            total_frames: 0,
            next_id: 0,
            segment_start_ms: 0,
            consumed_samples: 0,
            last_score: 0.0,
            pre_roll_samples,
            silence_frames_to_end,
            max_segment_frames,
        };

        // Coba aktifkan Silero bila fitur dikompilasi & model tersedia.
        #[cfg(feature = "onnx-vad")]
        {
            let model_path = cfg.model_dir.join(MODEL_FILE_NAME);
            if model_path.exists() {
                match OrtSilero::new(&model_path, cfg.cpu_threads) {
                    Ok(sess) => {
                        this.session = Some(sess);
                        this.backend_kind = VadBackend::Silero;
                    }
                    Err(e) => {
                        // Jangan gagalkan pipeline — cukup pakai fallback.
                        eprintln!("[vad] gagal memuat Silero ({e}); fallback ke energy-based VAD");
                    }
                }
            } else {
                eprintln!(
                    "[vad] model tidak ditemukan di {}; memakai energy-based VAD",
                    model_path.display()
                );
            }
        }

        Ok(this)
    }

    /// Nama file model Silero VAD v5 yang dicari di `model_dir`.
    pub const MODEL_FILE_NAME: &'static str = "silero_vad_v5.onnx";

    /// Backend yang sedang aktif.
    pub fn backend(&self) -> VadBackend {
        self.backend_kind
    }

    /// State VAD saat ini.
    pub fn state(&self) -> VadState {
        self.state
    }

    /// Skor VAD frame terbaru `[0,1]` (berguna untuk indikator level di UI).
    pub fn last_score(&self) -> f32 {
        self.last_score
    }

    /// Masukkan sampel 16 kHz mono. Mengembalikan segmen yang **selesai** pada
    /// pemanggilan ini (bisa nol, satu, atau lebih untuk input panjang).
    pub fn push_samples(&mut self, samples_16k: &[f32]) -> Vec<AudioSegment> {
        self.pending.extend_from_slice(samples_16k);
        let mut done = Vec::new();

        // Proses selama ada frame penuh.
        while self.pending.len() >= VAD_FRAME_SAMPLES {
            let frame: Vec<f32> = self.pending.drain(..VAD_FRAME_SAMPLES).collect();
            let frame_start_ms = samples_16k_to_ms(self.consumed_samples as usize) as u64;
            self.consumed_samples += VAD_FRAME_SAMPLES as u64;

            let score = self.score_frame(&frame);
            self.last_score = score.score;
            self.advance_state(frame, score, frame_start_ms, &mut done);
        }
        done
    }

    /// Paksa tutup segmen aktif (mis. saat stream berhenti). Mengembalikan
    /// segmen terakhir bila ada ucapan yang belum dikirim.
    pub fn finalize(&mut self) -> Option<AudioSegment> {
        if self.state == VadState::Speech && !self.segment.is_empty() {
            let seg = self.take_segment();
            self.state = VadState::Silence;
            return Some(seg);
        }
        None
    }

    /// Reset seluruh state (mis. saat ganti sumber audio).
    pub fn reset(&mut self) {
        self.state = VadState::Silence;
        self.pending.clear();
        self.segment.clear();
        self.preroll.clear();
        self.silent_frames = 0;
        self.total_frames = 0;
        self.segment_start_ms = 0;
        self.consumed_samples = 0;
        self.last_score = 0.0;
    }

    // ---------------------------------------------------------------------
    // Inti state machine
    // ---------------------------------------------------------------------

    /// Update state berdasarkan hasil skor satu frame.
    fn advance_state(
        &mut self,
        frame: Vec<f32>,
        score: FrameScore,
        frame_start_ms: u64,
        done: &mut Vec<AudioSegment>,
    ) {
        match self.state {
            VadState::Silence => {
                // Selalu masukkan ke pre-roll (mempertahankan ekor terakhir).
                push_preroll(&mut self.preroll, &frame, self.pre_roll_samples);

                if score.is_speech {
                    // Mulai segmen: awali dengan isi pre-roll, lalu frame ini.
                    self.state = VadState::Speech;
                    self.segment.clear();
                    // Pre-roll berisi audio sebelum frame ini → timestamp segmen
                    // mundur sepanjang durasi pre-roll.
                    let preroll_ms = samples_16k_to_ms(self.preroll.len()) as u64;
                    self.segment_start_ms = frame_start_ms.saturating_sub(preroll_ms);
                    self.segment.extend_from_slice(&self.preroll);
                    self.segment.extend_from_slice(&frame);
                    self.preroll.clear();
                    self.silent_frames = 0;
                    // Hitung berapa frame (32 ms) yang sudah ada di segmen.
                    self.total_frames = samples_16k_to_ms(self.segment.len()) / 32;
                }
            }
            VadState::Speech => {
                self.segment.extend_from_slice(&frame);
                self.total_frames += 1;

                if score.is_speech {
                    self.silent_frames = 0;
                } else {
                    self.silent_frames += 1;
                }

                let silence_end = self.silent_frames >= self.silence_frames_to_end;
                let too_long = self.total_frames >= self.max_segment_frames;

                if silence_end || too_long {
                    // Potong saat jeda: buang ekor hening agar STT tidak
                    // menerima "dead air" berlebih.
                    if silence_end {
                        let trim = (self.silent_frames as usize) * VAD_FRAME_SAMPLES;
                        let keep = self.segment.len().saturating_sub(trim);
                        self.segment.truncate(keep);
                    }
                    done.push(self.take_segment());
                    self.state = VadState::Silence;
                    // Seed pre-roll berikutnya dengan frame saat ini agar segmen
                    // baru yang langsung menyusul tetap punya pre-roll.
                    self.preroll.clear();
                    push_preroll(&mut self.preroll, &frame, self.pre_roll_samples);
                    self.silent_frames = 0;
                    self.total_frames = 0;
                }
            }
        }
    }

    /// Ambil isi segmen, reset akumulator, dan bangun [`AudioSegment`].
    fn take_segment(&mut self) -> AudioSegment {
        let id = self.next_id;
        self.next_id += 1;
        let samples = std::mem::take(&mut self.segment);
        AudioSegment {
            id,
            samples_16k: samples,
            timestamp_ms: self.segment_start_ms,
        }
    }

    /// Skor satu frame dengan backend aktif.
    fn score_frame(&mut self, frame: &[f32]) -> FrameScore {
        #[cfg(feature = "onnx-vad")]
        if let Some(sess) = self.session.as_mut() {
            match sess.score(frame) {
                Ok(p) => {
                    return FrameScore {
                        is_speech: p >= self.threshold,
                        score: p,
                    }
                }
                Err(e) => {
                    // Jika inferensi gagal saat runtime, turunkan ke energy.
                    eprintln!("[vad] silero inference gagal ({e}); beralih ke energy");
                    self.session = None;
                    self.backend_kind = VadBackend::Energy;
                }
            }
        }

        let p = energy_speech_probability(frame);
        FrameScore {
            is_speech: p >= self.threshold,
            score: p,
        }
    }
}

/// Ring buffer pre-roll sederhana: pertahankan `max` sampel terakhir.
fn push_preroll(preroll: &mut Vec<f32>, frame: &[f32], max: usize) {
    if max == 0 {
        return;
    }
    preroll.extend_from_slice(frame);
    if preroll.len() > max {
        let excess = preroll.len() - max;
        preroll.drain(..excess);
    }
}

/// Energy-based "probability" ucapan `[0, 1]`.
///
/// Menghitung RMS frame lalu memetakannya ke `[0, 1]` secara monoton. Nilai
/// absolut RMS sangat bergantung pada gain perangkat, jadi ambang `0.5`
/// berkorespondensi dengan RMS ≈ 0.0125 (≈ -38 dBFS) — cukup untuk ucapan
/// manusia normal dan menolak noise latar rendah. Ini hanya fallback; Silero
/// jauh lebih andal dan disarankan untuk produksi.
pub fn energy_speech_probability(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = frame.iter().map(|s| s * s).sum();
    let rms = (sum_sq / frame.len() as f32).sqrt();
    // Skala: RMS 0.0125 → 0.5; RMS 0.05 ke atas → ~1.0.
    (rms / 0.025).clamp(0.0, 1.0)
}

// =========================================================================
// Backend Silero VAD v5 (ONNX Runtime) — hanya jika fitur ONNX aktif.
// =========================================================================
#[cfg(feature = "onnx-vad")]
mod silero {
    use std::path::Path;

    use super::*;
    use ort::session::Session;
    use ort::value::Tensor;

    /// Wrapper inference Silero VAD v5 (ONNX).
    ///
    /// Model v5 menerima input `[1, 512]` f32 @ 16 kHz dengan state berulang
    /// `state [2, 1, 128]` dan `sr` (int64). Output: `prob [1,1]` dan `state`
    /// baru yang harus diumpan balik ke frame berikutnya.
    pub(super) struct OrtSilero {
        session: Session,
        /// State berulang `[2, 1, 128]` (2 layer × 1 batch × 128 hidden).
        state: Vec<f32>,
    }

    impl OrtSilero {
        pub(super) fn new(path: &Path, cpu_threads: usize) -> Result<Self, EngineError> {
            let session = Session::builder()
                .and_then(|b| b.with_intra_threads(cpu_threads.max(1)))
                .and_then(|b| b.commit_from_file(path))
                .map_err(|e| EngineError::Inference {
                    engine: "silero-vad",
                    message: format!("{e}"),
                })?;
            Ok(Self {
                session,
                state: vec![0.0; 2 * 1 * 128],
            })
        }

        /// Skor satu frame 512 sampel → probabilitas ucapan `[0,1]`.
        pub(super) fn score(&mut self, frame: &[f32]) -> Result<f32, EngineError> {
            debug_assert_eq!(frame.len(), VAD_FRAME_SAMPLES);

            // Input audio [1, 512].
            let audio = Tensor::from_array(([1_i64, VAD_FRAME_SAMPLES as i64], frame.to_vec()))
                .map_err(|e| EngineError::Inference {
                    engine: "silero-vad",
                    message: format!("{e}"),
                })?;
            // State recurrent [2, 1, 128].
            let mut state = Tensor::from_array((
                [2_i64, 1, 128],
                std::mem::take(&mut self.state),
            ))
            .map_err(|e| EngineError::Inference {
                engine: "silero-vad",
                message: format!("{e}"),
            })?;
            let sr = Tensor::from_array(([1_i64], vec![16_000_i64])).map_err(|e| {
                EngineError::Inference {
                    engine: "silero-vad",
                    message: format!("{e}"),
                }
            })?;

            let outputs = self
                .session
                .run(ort::inputs! {
                    "input" => audio,
                    "state" => state,
                    "sr" => sr,
                })
                .map_err(|e| EngineError::Inference {
                    engine: "silero-vad",
                    message: format!("{e}"),
                })?;

            // Probabilitas ucapan.
            let prob_t = &outputs["prob"];
            let probs: Vec<f32> = prob_t
                .try_extract_tensor::<f32>()
                .map(|(_, d)| d.to_vec())
                .map_err(|e| EngineError::Inference {
                    engine: "silero-vad",
                    message: format!("ekstrak prob: {e}"),
                })?;
            let prob = probs.first().copied().unwrap_or(0.0);

            // Simpan state baru untuk frame berikutnya.
            let state_t = &outputs["state"];
            let new_state: Vec<f32> = state_t
                .try_extract_tensor::<f32>()
                .map(|(_, d)| d.to_vec())
                .map_err(|e| EngineError::Inference {
                    engine: "silero-vad",
                    message: format!("ekstrak state: {e}"),
                })?;
            if new_state.len() == self.state.capacity() || new_state.len() == 2 * 128 {
                self.state = new_state;
            } else {
                // Fallback: reset jika bentuk tak terduga.
                self.state = vec![0.0; 2 * 128];
            }

            Ok(prob.clamp(0.0, 1.0))
        }
    }
}

#[cfg(feature = "onnx-vad")]
use silero::OrtSilero;

#[cfg(test)]
mod tests {
    use super::*;

    /// Bangun config uji dengan timing kecil agar test cepat.
    fn test_config() -> EngineConfig {
        EngineConfig {
            vad_threshold: 0.5,
            silence_duration_ms: 128,  // 4 frame
            max_segment_ms: 1_000,     // 32 frame
            pre_roll_ms: 250,          // 16k * 0.25 = 4000 sampel
            ..Default::default()
        }
    }

    fn speech_frame() -> Vec<f32> {
        // Sine/konstan amplitudo tinggi → energy tinggi.
        vec![0.5; VAD_FRAME_SAMPLES]
    }

    fn silence_frame() -> Vec<f32> {
        vec![0.0; VAD_FRAME_SAMPLES]
    }

    #[test]
    fn energy_probability_monotonic() {
        assert!(energy_speech_probability(&silence_frame()) < 0.1);
        assert!(energy_speech_probability(&speech_frame()) > 0.9);
        let quiet = vec![0.05; VAD_FRAME_SAMPLES];
        assert!(energy_speech_probability(&quiet) > energy_speech_probability(&[0.0; VAD_FRAME_SAMPLES]));
    }

    #[test]
    fn endpointing_emits_segment_after_silence() {
        let mut vad = SileroVadProcessor::from_config(&test_config()).unwrap();
        assert_eq!(vad.backend(), VadBackend::Energy);

        // 4 frame ucapan (≈128 ms).
        let mut emitted = Vec::new();
        for _ in 0..4 {
            emitted.extend(vad.push_samples(&speech_frame()));
        }
        assert!(emitted.is_empty(), "segmen belum boleh dikirim saat ucapan berjalan");
        assert_eq!(vad.state(), VadState::Speech);

        // 4 frame hening (silence_duration_ms = 128 ms → 4 frame) → endpoint.
        for _ in 0..4 {
            emitted.extend(vad.push_samples(&silence_frame()));
        }
        assert_eq!(emitted.len(), 1, "satu segmen harus dikirim setelah jeda");
        assert_eq!(vad.state(), VadState::Silence);

        let seg = &emitted[0];
        assert_eq!(seg.id, 0);
        // Segmen = 4 frame ucapan + trim ekor hening; sekitar 4 * 512 sampel.
        assert!(
            seg.samples_16k.len() >= 4 * VAD_FRAME_SAMPLES,
            "segmen harus memuat seluruh ucapan, dapat {}",
            seg.samples_16k.len()
        );
    }

    #[test]
    fn max_segment_forces_cut() {
        // Batasi max_segment_ms ke 3 frame.
        let cfg = EngineConfig {
            max_segment_ms: 96, // 3 * 32ms
            silence_duration_ms: 10_000, // jangan pernah trigger via silence
            ..test_config()
        };
        let mut vad = SileroVadProcessor::from_config(&cfg).unwrap();

        let mut emitted = Vec::new();
        for _ in 0..3 {
            emitted.extend(vad.push_samples(&speech_frame()));
        }
        assert_eq!(emitted.len(), 1, "durasi maksimum memaksa endpoint");
    }

    #[test]
    fn preroll_included_at_segment_start() {
        let mut vad = SileroVadProcessor::from_config(&test_config()).unwrap();

        // Isi pre-roll dengan hening (10 frame = 320 ms > pre_roll 250 ms).
        for _ in 0..10 {
            let _ = vad.push_samples(&silence_frame());
        }
        // Lalu ucapan 1 frame dan hening sampai endpoint.
        let mut emitted = Vec::new();
        for _ in 0..1 {
            emitted.extend(vad.push_samples(&speech_frame()));
        }
        for _ in 0..4 {
            emitted.extend(vad.push_samples(&silence_frame()));
        }

        assert_eq!(emitted.len(), 1);
        let seg = &emitted[0];
        // Harus ada ≥ pre-roll (4000) + 1 frame ucapan.
        assert!(
            seg.samples_16k.len() >= 4000,
            "pre-roll harus disertakan, dapat {}",
            seg.samples_16k.len()
        );
        // Timestamp mulai lebih awal dari frame ucapan (karena pre-roll).
        assert!(seg.timestamp_ms < 320, "timestamp {}", seg.timestamp_ms);
    }

    #[test]
    fn finalize_flushes_active_segment() {
        let mut vad = SileroVadProcessor::from_config(&test_config()).unwrap();
        for _ in 0..2 {
            let _ = vad.push_samples(&speech_frame());
        }
        assert_eq!(vad.state(), VadState::Speech);
        let seg = vad.finalize().expect("harus ada segmen");
        assert!(!seg.samples_16k.is_empty());
        assert_eq!(vad.state(), VadState::Silence);
    }

    #[test]
    fn ids_are_monotonic() {
        let cfg = EngineConfig {
            silence_duration_ms: 64, // 2 frame
            ..test_config()
        };
        let mut vad = SileroVadProcessor::from_config(&cfg).unwrap();
        let mut ids = Vec::new();
        for _round in 0..3 {
            for _ in 0..2 {
                let _ = vad.push_samples(&speech_frame());
            }
            for _ in 0..2 {
                for seg in vad.push_samples(&silence_frame()) {
                    ids.push(seg.id);
                }
            }
        }
        assert_eq!(ids, vec![0, 1, 2]);
    }
}
