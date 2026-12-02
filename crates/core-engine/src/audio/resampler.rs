//! Resampler audio → **16 kHz mono** memakai `rubato::FftFixedInOut`.
//!
//! FFT resampler dipilih karena cepat untuk blok besar, deterministik latensinya,
//! dan tersedia dalam mode `FftFixedInOut` yang memetakan *N* input ke *M* output
//! tetap — cocok untuk streaming audio realtime.
//!
//! Konvensi: input ke [`AudioResampler::process`] adalah **mono** (gunakan
//! `downmix_to_mono` di `ring_pipe` lebih dulu bila perlu).

use rubato::{FftFixedInOut, Resampler, ResamplerConstructionError};

use crate::audio::TARGET_SAMPLE_RATE;
use crate::types::EngineError;

/// Jumlah frame minimum per proses (dikali rasio input) agar FFT efisien.
/// 480 frame @ 48 kHz = 10 ms — cukup kecil untuk latensi rendah.
const PROCESS_FRAMES_HINT: usize = 480;

/// Resampler streaming: mengubah audio dari `input_rate` ke 16 kHz.
pub struct AudioResampler {
    inner: FftFixedInOut<f32>,
    /// Jumlah frame input yang diharapkan tiap panggilan `process`.
    chunk_in: usize,
    /// Jumlah frame output yang dihasilkan tiap panggilan `process`.
    chunk_out: usize,
    /// Akumulator sampel input yang belum mencapai `chunk_in`.
    pending_in: Vec<f32>,
}

impl std::fmt::Debug for AudioResampler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `FftFixedInOut` (rubato) tidak `Debug`; ringkas konfigurasinya.
        f.debug_struct("AudioResampler")
            .field("chunk_in", &self.chunk_in)
            .field("chunk_out", &self.chunk_out)
            .field("pending", &self.pending_in.len())
            .finish()
    }
}

impl AudioResampler {
    /// Buat resampler untuk `input_rate` → 16 kHz.
    ///
    /// Mengembalikan `Ok(None)` bila `input_rate == 16_000` (tidak perlu resampling).
    pub fn new(input_rate: u32, channels: u16) -> Result<Option<Self>, EngineError> {
        if input_rate == TARGET_SAMPLE_RATE {
            return Ok(None);
        }
        // `FftFixedInOut::new` menghitung rasio, lalu menurunkan jumlah chunk.
        let resampler = FftFixedInOut::<f32>::new(
            input_rate as usize,
            TARGET_SAMPLE_RATE as usize,
            PROCESS_FRAMES_HINT,
            channels.max(1) as usize,
        )
        .map_err(map_construction_error)?;

        let chunk_in = resampler.input_frames_next();
        let chunk_out = resampler.output_frames_next();

        Ok(Some(Self {
            inner: resampler,
            chunk_in,
            chunk_out,
            pending_in: Vec::with_capacity(chunk_in * 2),
        }))
    }

    /// Masukkan sampel mono ke resampler, kembalikan semua output 16 kHz yang
    /// sudah lengkap. Sisa yang belum membentuk satu chunk disimpan sebagai
    /// *state* internal sampai panggilan berikutnya.
    pub fn process(&mut self, mono: &[f32]) -> Result<Vec<f32>, EngineError> {
        self.pending_in.extend_from_slice(mono);

        let mut out = Vec::with_capacity((self.pending_in.len() / 4).max(1));
        let mut scratch_out = vec![0.0f32; self.chunk_out];

        while self.pending_in.len() >= self.chunk_in {
            // Ambil satu chunk input (drain dari depan).
            let input_chunk: Vec<f32> = self.pending_in.drain(..self.chunk_in).collect();

            // `process_into_buffer` mengembalikan `(input_frames, output_frames)`.
            let (_n_in, produced) = self
                .inner
                .process_into_buffer(&[input_chunk.as_slice()], &mut [scratch_out.as_mut_slice()], None)
                .map_err(|e| {
                    EngineError::Resample(format!("process_into_buffer gagal: {e}"))
                })?;

            // Salin hanya frame output yang benar-benar ditulis.
            out.extend_from_slice(&scratch_out[..produced]);
        }

        Ok(out)
    }

    /// Flush sisa sampel setelah stream selesai (opsional).
    ///
    /// Memakai `process_partial_into_buffer` yang otomatis mem-*pad* input dengan
    /// nol, sehingga hanya sisa sampel nyata yang dicampur ke output.
    pub fn flush(&mut self) -> Result<Vec<f32>, EngineError> {
        let tail = std::mem::take(&mut self.pending_in);
        if tail.is_empty() {
            return Ok(Vec::new());
        }

        // Output maksimum untuk satu chunk input tambahan.
        let mut scratch_out = vec![0.0f32; self.inner.output_frames_max()];
        let (_n_in, produced) = self
            .inner
            .process_partial_into_buffer(
                Some(&[tail.as_slice()]),
                &mut [scratch_out.as_mut_slice()],
                None,
            )
            .map_err(|e| EngineError::Resample(format!("flush gagal: {e}")))?;

        Ok(scratch_out[..produced].to_vec())
    }

    /// Jumlah frame input per proses (dipakai untuk buffer sizing di caller).
    pub fn chunk_in(&self) -> usize {
        self.chunk_in
    }

    /// Jumlah frame output per proses.
    pub fn chunk_out(&self) -> usize {
        self.chunk_out
    }
}

/// Peta error konstruksi rubato ke [`EngineError`].
fn map_construction_error(e: ResamplerConstructionError) -> EngineError {
    EngineError::Resample(format!("inisialisasi FftFixedInOut gagal: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_rate_returns_none() {
        let r = AudioResampler::new(16_000, 1).expect("ok");
        assert!(r.is_none());
    }

    #[test]
    fn downsample_48k_produces_output() {
        let mut r = AudioResampler::new(48_000, 1)
            .expect("ok")
            .expect("harus ada resampler");

        // 48k → 16k: 1 detik input harus ≈ 16000 sampel output.
        let input = vec![0.0f32; 48_000];
        let mut out = Vec::new();
        // Beri sedikit ekstra agar chunk terakhir terisi.
        for chunk in input.chunks(1_000) {
            out.extend(r.process(chunk).expect("process ok"));
        }
        // Toleransi: FFT resampler memiliki latensi kecil; output mendekati 16000.
        let diff = (out.len() as i64 - 16_000).unsigned_abs();
        assert!(diff < 2_000, "output {} tidak mendekati 16000", out.len());
    }
}
