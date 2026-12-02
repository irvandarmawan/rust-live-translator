//! Modul audio: jalur data lock-free dan resampling ke 16 kHz.
//!
//! - [`ring_pipe`] — ring buffer SPSC lock-free (`ringbuf`) beserta helper downmix.
//! - [`resampler`] — konversi audio sampel apa pun ke **mono 16 kHz** memakai `rubato`.

pub mod resampler;
pub mod ring_pipe;

/// Sample rate target yang diwajibkan oleh semua backend STT.
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// Ukuran frame analisis VAD dalam sampel @ 16 kHz (512 sampel = 32 ms).
pub const VAD_FRAME_SAMPLES: usize = 512;

/// Helper: konversi milidetik ke jumlah sampel @ 16 kHz.
#[inline]
pub fn ms_to_samples_16k(ms: u32) -> usize {
    (ms as u64 * TARGET_SAMPLE_RATE as u64 / 1000) as usize
}

/// Helper: konversi jumlah sampel @ 16 kHz ke milidetik.
#[inline]
pub fn samples_16k_to_ms(samples: usize) -> u32 {
    (samples as u64 * 1000 / TARGET_SAMPLE_RATE as u64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ms_conversion_roundtrip() {
        assert_eq!(ms_to_samples_16k(1000), 16_000);
        assert_eq!(ms_to_samples_16k(250), 4_000); // pre-roll 250 ms
        assert_eq!(samples_16k_to_ms(16_000), 1000);
        // 512 sampel ≈ 32 ms.
        assert_eq!(samples_16k_to_ms(VAD_FRAME_SAMPLES), 32);
    }
}
