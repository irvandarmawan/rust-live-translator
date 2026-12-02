//! Jalur audio lock-free: ring buffer SPSC di atas `ringbuf::HeapRb<f32>`.
//!
//! **Masalah:** callback audio sistem/mic berjalan di thread berprioritas tinggi
//! dan tidak boleh memblokir (bahkan mutex singkat bisa memicu *glitch* audio).
//!
//! **Solusi:** satu producer (thread audio) menulis sampel ke ring buffer dan
//! satu consumer (worker pipeline) membacanya, tanpa lock sama sekali.
//!
//! Producer SPSC hanya boleh menyentuh `write_index`; ia tidak pernah memajukan
//! `read_index` milik consumer. Karena itu, bila buffer penuh, sampel **baru**
//! yang tidak muat dibuang (drop-newest) sementara data yang sudah ada tetap
//! utuh dan dibaca consumer sesuai urutan. Dengan kapasitas ~2 detik audio,
//! kehilangan ini praktis tidak terasa dan latensi tidak menumpuk.

use std::sync::Arc;

use ringbuf::traits::{Consumer, Observer, Producer};
use ringbuf::{Cons, HeapRb, Prod};

use super::ring_pipe::downmix::{downmix_to_mono, validate_frame_format};

/// Wrapper ergonomis di atas ring buffer SPSC lock-free.
///
/// Dibuat lewat [`SpscRingPipe::new`] yang mengembalikan `(producer, consumer)`.
/// Producer disimpan di thread audio, consumer di thread worker pipeline.
#[derive(Debug, Clone, Copy, Default)]
pub struct SpscRingPipe;

impl SpscRingPipe {
    /// Buat ring buffer berkapasitas `capacity` sampel `f32` dan pisahkan menjadi
    /// `(producer, consumer)`.
    ///
    /// Kapasitas praktis yang disarankan: `sample_rate * 2` (≈ 2 detik audio)
    /// agar aman terhadap jitter scheduling namun tetap responsif.
    pub fn new(capacity: usize) -> (AudioProducer, AudioConsumer) {
        // `HeapRb::new` mengalokasikan `capacity` slot; memastikan ≥ 1.
        let rb = Arc::new(HeapRb::<f32>::new(capacity.max(1)));
        // `Prod`/`Cons` adalah wrapper non-caching yang selalu membaca index
        // live, sehingga perilaku `push_slice` akurat (tidak menimpa data).
        let prod = Prod::new(Arc::clone(&rb));
        let cons = Cons::new(rb);
        (AudioProducer { inner: prod }, AudioConsumer { inner: cons })
    }
}

/// Sisi producer: dipakai oleh thread audio.
///
/// SPSC murni: hanya menyentuh `write_index`, tidak pernah memajukan
/// `read_index` milik consumer.
pub struct AudioProducer {
    inner: Prod<Arc<HeapRb<f32>>>,
}

impl std::fmt::Debug for AudioProducer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `ringbuf` internal tidak `Debug`; tampilkan kapasitas & sisa ruang.
        f.debug_struct("AudioProducer")
            .field("capacity", &self.inner.capacity().get())
            .field("free", &self.inner.vacant_len())
            .finish()
    }
}

impl AudioProducer {
    /// Tulis sampel ke ring buffer tanpa memblokir.
    ///
    /// Menulis sebanyak ruang kosong yang tersedia (`push_slice`); sisanya
    /// dibuang (drop-newest) karena producer tidak boleh menggeser `read_index`.
    /// Jika masukan lebih besar dari kapasitas, hanya bagian terakhir (paling
    /// baru) yang dicoba ditulis, karena data paling lama sudah tidak relevan.
    ///
    /// Mengembalikan jumlah sampel yang benar-benar tertulis.
    pub fn push(&mut self, samples: &[f32]) -> usize {
        let capacity = self.inner.capacity().get();
        let samples = if samples.len() > capacity {
            &samples[samples.len() - capacity..]
        } else {
            samples
        };

        // `push_slice` menulis sebanyak ruang kosong lalu mengembalikan jumlah
        // yang tertulis; sisanya gugur di sini (drop-newest).
        self.inner.push_slice(samples)
    }

    /// Konversi frame interleaved multichannel → mono lalu tulis ke buffer.
    ///
    /// `channels == 1` diperlakukan sebagai pass-through. Mengembalikan `false`
    /// bila `channels == 0` atau panjang sampel bukan kelipatan `channels`.
    pub fn push_interleaved(&mut self, samples: &[f32], channels: u16) -> bool {
        if !validate_frame_format(samples.len(), channels) {
            return false;
        }
        if channels <= 1 {
            self.push(samples);
            return true;
        }
        let mono = downmix_to_mono(samples, channels);
        self.push(&mono);
        true
    }

    /// Jumlah sampel yang saat ini menunggu dibaca.
    pub fn available(&self) -> usize {
        self.inner.occupied_len()
    }
}

/// Sisi consumer: dipakai oleh worker pipeline.
pub struct AudioConsumer {
    inner: Cons<Arc<HeapRb<f32>>>,
}

impl std::fmt::Debug for AudioConsumer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioConsumer")
            .field("capacity", &self.inner.capacity().get())
            .field("len", &self.inner.occupied_len())
            .finish()
    }
}

impl AudioConsumer {
    /// Isi `out` dengan sampel yang tersedia. Mengembalikan jumlah sampel yang dibaca.
    ///
    /// Tidak pernah memblokir; jika buffer kosong, `out` dibiarkan dan hasil `0`.
    pub fn read_into(&mut self, out: &mut [f32]) -> usize {
        self.inner.pop_slice(out)
    }

    /// Baca sampai `max` sampel ke `Vec` baru.
    pub fn read_vec(&mut self, max: usize) -> Vec<f32> {
        let mut buf = vec![0.0; max.min(self.available())];
        let n = self.inner.pop_slice(&mut buf);
        buf.truncate(n);
        buf
    }

    /// Baca seluruh sampel yang tersedia.
    pub fn read_all(&mut self) -> Vec<f32> {
        let available = self.available();
        self.read_vec(available)
    }

    /// Jumlah sampel yang siap dibaca.
    pub fn available(&self) -> usize {
        self.inner.occupied_len()
    }

    /// `true` bila belum ada sampel untuk dibaca.
    pub fn is_empty(&self) -> bool {
        self.inner.occupied_len() == 0
    }
}

/// Helper downmix & validasi format frame.
pub mod downmix {
    /// Downmix audio interleaved multichannel menjadi **mono** dengan rata-rata kanal.
    ///
    /// Rata-rata (bukan penjumlahan) mencegah clipping saat kanal berkorelasi.
    /// Jika panjang `samples` bukan kelipatan `channels`, sisa sampel yang tidak
    /// membentuk frame lengkap diabaikan.
    pub fn downmix_to_mono(samples: &[f32], channels: u16) -> Vec<f32> {
        debug_assert!(channels > 0, "channels harus >= 1");
        let ch = channels.max(1) as usize;
        let frames = samples.len() / ch;
        let inv = 1.0 / ch as f32;

        let mut mono = Vec::with_capacity(frames);
        for frame in samples.chunks_exact(ch).take(frames) {
            // `sum` dihitung di f32; jumlah kanal biasanya kecil (1-8).
            let sum: f32 = frame.iter().copied().sum();
            mono.push(sum * inv);
        }
        mono
    }

    /// Validasi sederhana format frame audio.
    ///
    /// Mengembalikan `false` bila jumlah kanal nol atau panjang sampel bukan
    /// kelipatan jumlah kanal (frame tidak utuh).
    pub fn validate_frame_format(len: usize, channels: u16) -> bool {
        channels > 0 && len % channels as usize == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::ring_pipe::downmix::{downmix_to_mono, validate_frame_format};

    #[test]
    fn downmix_stereo_matches_average() {
        // Kiri = 1.0, Kanan = 0.0 → mono 0.5 per frame.
        let stereo = [1.0, 0.0, -1.0, 1.0, 0.25, 0.75];
        let mono = downmix_to_mono(&stereo, 2);
        assert_eq!(mono, vec![0.5, 0.0, 0.5]);
    }

    #[test]
    fn downmix_keeps_identical_channels() {
        let st = [0.3, 0.3, -0.6, -0.6];
        assert_eq!(downmix_to_mono(&st, 2), vec![0.3, -0.6]);
    }

    #[test]
    fn downmix_ignores_partial_frame() {
        // 5 sampel, 2 kanal → 2 frame lengkap, 1 sisa diabaikan.
        let data = [1.0, 1.0, 2.0, 2.0, 9.9];
        assert_eq!(downmix_to_mono(&data, 2), vec![1.0, 2.0]);
    }

    #[test]
    fn validate_frame_format_rules() {
        assert!(validate_frame_format(4, 2));
        assert!(!validate_frame_format(5, 2));
        assert!(!validate_frame_format(0, 0));
        assert!(validate_frame_format(3, 1));
    }

    #[test]
    fn ring_buffer_preserves_order() {
        let (mut prod, mut cons) = SpscRingPipe::new(8);
        assert_eq!(prod.push(&[1.0, 2.0, 3.0]), 3);
        assert_eq!(cons.available(), 3);
        assert_eq!(cons.read_all(), vec![1.0, 2.0, 3.0]);
        assert!(cons.is_empty());
    }

    #[test]
    fn ring_buffer_oversized_push_keeps_newest_capacity() {
        let (mut prod, mut cons) = SpscRingPipe::new(4);
        // Masukan > kapasitas: hanya `capacity` sampel terakhir yang dipertimbangkan.
        assert_eq!(prod.push(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]), 4);
        assert_eq!(cons.read_all(), vec![3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn ring_buffer_drops_newest_when_buffer_full() {
        let (mut prod, mut cons) = SpscRingPipe::new(4);
        // Isi penuh 4 slot, lalu push lebih banyak: sampel baru (5, 6) tidak
        // muat dan dibuang (drop-newest); data lama utuh.
        assert_eq!(prod.push(&[1.0, 2.0, 3.0, 4.0]), 4);
        assert_eq!(prod.push(&[5.0, 6.0]), 0);
        assert_eq!(cons.read_all(), vec![1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn ring_buffer_partial_write_when_room_insufficient() {
        let (mut prod, mut cons) = SpscRingPipe::new(4);
        assert_eq!(prod.push(&[1.0, 2.0]), 2);
        // Hanya 2 slot tersisa → 2 sampel pertama tertulis, 3,4 dibuang.
        assert_eq!(prod.push(&[3.0, 4.0, 5.0, 6.0]), 2);
        assert_eq!(cons.read_all(), vec![1.0, 2.0, 3.0, 4.0]);
        // Setelah dikosongkan, ruang penuh tersedia lagi.
        assert_eq!(prod.push(&[7.0, 8.0, 9.0]), 3);
        assert_eq!(cons.read_all(), vec![7.0, 8.0, 9.0]);
    }

    #[test]
    fn push_interleaved_stereo_downmixes() {
        let (mut prod, mut cons) = SpscRingPipe::new(16);
        assert!(prod.push_interleaved(&[1.0, 0.0, 0.5, 0.5], 2));
        assert_eq!(cons.read_all(), vec![0.5, 0.5]);
    }

    #[test]
    fn push_interleaved_rejects_bad_frame() {
        let (mut prod, _cons) = SpscRingPipe::new(16);
        assert!(!prod.push_interleaved(&[1.0, 2.0, 3.0], 2));
    }
}
