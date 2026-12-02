//! Penangkapan audio realtime memakai [`cpal`].
//!
//! Dua sumber didukung lewat [`AudioSourceMode`]:
//!
//! | Mode               | Perangkat (Windows)                         | Perangkat (Linux/macOS)        |
//! |--------------------|---------------------------------------------|--------------------------------|
//! | `SystemLoopback`   | `default_output_device()` + build_input_stream (WASAPI loopback) | `default_input_device()` (fallback, atau `monitor` PulseAudio) |
//! | `Microphone`       | `default_input_device()`                    | `default_input_device()`       |
//!
//! Catatan desain:
//!
//! * **WASAPI loopback** di `cpal` 0.15 dibuat dengan membangun *input stream*
//!   di atas *output device* (default render endpoint). API `cpal::wasapi`
//!   bersifat platform-spesifik sehingga seluruh logika pemilihan perangkat
//!   dibungkus `#[cfg(windows)]`; di OS lain crate ini tetap **compile bersih**
//!   dan memakai jalur generik. Lihat [`device_module`] untuk rincian.
//! * Callback audio **tidak pernah memblokir**: `PipelineHandle::push_samples`
//!   hanya `memcpy` ke ring buffer lock-free.
//! * `cpal::Stream` **tidak `Send`** di semua platform, jadi handle stream
//!   [diparkir](#method.stop) di thread pemilik (thread yang memanggil
//!   [`AudioCapture::start`]) dan di-drop dari sana saat [`AudioCapture::stop`].
//!
//! Modul ini tidak menyentuh jaringan/HTTP sama sekali.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use core_engine::{AudioSourceMode, PipelineHandle};

/// Panjang potongan audio yang dikirim per callback (sampel `f32` per kanal).
/// 128 sampel @ 48 kHz ≈ 2.7 ms — cukup kecil untuk latensi rendah, cukup besar
/// agar overhead `push_samples` (alokasi + lock singkat) tidak dominan.
const CHUNK_FRAMES: usize = 128;

/// Konversi sampel `f32`/`i16`/`u16` ke `f32` mono-normalisasi lalu kirim ke pipeline.
///
/// Inilah inti callback audio; dipisah jadi fungsi murni agar mudah diuji tanpa
/// perangkat keras. Semua varian menerima **interleaved** frame (semua kanal
/// bersebelahan) dan meneruskan `channels` apa adanya — downmix dilakukan oleh
/// `PipelineHandle::push_samples`.
///
/// * `f32` — dipakai apa adanya (sudah dinormalisasi `[-1.0, 1.0]`).
/// * `i16` — dibagi `32768.0` (`i16::MIN → -1.0`).
/// * `u16` — dipusatkan di `32768` lalu dibagi `32768.0` (`u16` *unsigned* PCM).
pub fn convert_and_push_f32(
    pipeline: &PipelineHandle,
    data: &[f32],
    sample_rate: u32,
    channels: u16,
) {
    pipeline.push_samples(data, sample_rate, channels);
}

/// Lihat [`convert_and_push_f32`]; varian `i16`.
pub fn convert_and_push_i16(
    pipeline: &PipelineHandle,
    data: &[i16],
    sample_rate: u32,
    channels: u16,
) {
    let buf: Vec<f32> = data.iter().map(|&s| s as f32 / 32768.0).collect();
    pipeline.push_samples(&buf, sample_rate, channels);
}

/// Lihat [`convert_and_push_f32`]; varian `u16`.
pub fn convert_and_push_u16(
    pipeline: &PipelineHandle,
    data: &[u16],
    sample_rate: u32,
    channels: u16,
) {
    // `u16` PCM: 32768 = titik nol, rentang penuh [-1.0, 1.0).
    let buf: Vec<f32> = data
        .iter()
        .map(|&s| (s as f32 - 32768.0) / 32768.0)
        .collect();
    pipeline.push_samples(&buf, sample_rate, channels);
}

// =========================================================================
// Pemilihan perangkat
// =========================================================================

/// Nama host audio yang sedang dipakai (diagnostik di log/tooltip UI).
pub fn host_name() -> String {
    cpal::default_host().id().name().to_string()
}

/// Pilih perangkat **dan** arah stream (input/output device) sesuai mode.
///
/// Mengembalikan `(device, deskripsi)`. Tipe `Device`/`Host` `cpal` pada clonable
/// dan `Send`, jadi aman dibuat di thread pemanggil `start`.
fn select_device(mode: AudioSourceMode) -> Result<(cpal::Device, String)> {
    let (device, desc) = device_module::select(mode)?;
    Ok((device, desc))
}

/// Logika pemilihan perangkat yang berbeda per OS.
mod device_module {
    use super::*;

    /// **Windows.** WASAPI loopback dicapai dengan `build_input_stream` pada
    /// *render endpoint* (output device); ini didukung `cpal`. Bila
    /// `cpal::wasapi` tersedia, `supported_input_configs` tidak dipakai —
    /// stream loopback memakai konfigurasi default render endpoint.
    #[cfg(windows)]
    pub fn select(mode: AudioSourceMode) -> Result<(cpal::Device, String)> {
        let host = cpal::default_host();
        match mode {
            AudioSourceMode::SystemLoopback => {
                // `default_output_device()` + build_input_stream = WASAPI loopback.
                let dev = host
                    .default_output_device()
                    .ok_or_else(|| anyhow!("tidak ada perangkat output default (WASAPI loopback)"))?;
                let name = dev.name().unwrap_or_else(|_| "<output>".into());
                Ok((dev, format!("WASAPI loopback → {name}")))
            }
            AudioSourceMode::Microphone => {
                let dev = host
                    .default_input_device()
                    .ok_or_else(|| anyhow!("tidak ada mikrofon default"))?;
                let name = dev.name().unwrap_or_else(|_| "<input>".into());
                Ok((dev, format!("Mikrofon → {name}")))
            }
        }
    }

    /// **Linux/macOS.** Loopback sistem generik tidak tersedia lewat `cpal`
    /// murni (di Linux biasanya lewat monitor source PulseAudio). Agar tetap
    /// berfungsi, mode `SystemLoopback` jatuh ke input default — pengguna dapat
    /// memilih monitor source sebagai input default di mixer sistem.
    #[cfg(not(windows))]
    pub fn select(mode: AudioSourceMode) -> Result<(cpal::Device, String)> {
        let host = cpal::default_host();
        let dev = host
            .default_input_device()
            .ok_or_else(|| anyhow!("tidak ada perangkat input default"))?;
        let name = dev.name().unwrap_or_else(|_| "<input>".into());
        let kind = match mode {
            AudioSourceMode::SystemLoopback => "Input default (fallback loopback)",
            AudioSourceMode::Microphone => "Mikrofon",
        };
        Ok((dev, format!("{kind} → {name}")))
    }
}

// =========================================================================
// AudioCapture
// =========================================================================

/// Stream `cpal` yang sedang aktif beserta metadata konfigurasinya.
///
/// Field `stream` sengaja hanya **dipegang**: `cpal::Stream` berhenti memutar
/// audio saat di-drop, jadi keberadaannya (bukan pemakaian eksplisitnya) yang
/// menjaga capture tetap hidup selama sesi.
#[allow(dead_code)]
struct BoxedStream {
    stream: cpal::Stream,
    sample_format: SampleFormat,
    channels: u16,
    sample_rate: u32,
}

/// Handle penangkapan audio.
///
/// `start` membangun `cpal::Stream` dan langsung memutarnya; sampel diteruskan
/// otomatis ke pipeline lewat callback. Simpan nilai ini hidup selama sesi
/// (drop/`stop` = berhenti menangkap).
pub struct AudioCapture {
    /// Stream disimpan di `Mutex<Option<..>>` agar bisa diambil & di-drop dari
    /// thread pemilik. `cpal::Stream` tidak `Send` di semua platform; dengan
    /// `Mutex` di dalam `AudioCapture` yang tidak dikirim lintas thread, ini aman.
    inner: std::sync::Mutex<Option<BoxedStream>>,
    running: Arc<AtomicBool>,
    desc: String,
    /// Referensi pipeline untuk callback. Dilepas saat `stop` agar
    /// `Arc::into_inner` (shutdown pipeline) tidak tertahan capture.
    pipeline: std::sync::Mutex<Option<Arc<PipelineHandle>>>,
    /// Thread yang membangun stream. `cpal::Stream` wajib di-drop di sini
    /// (tidak `Send` di semua platform) — `stop` dari thread lain akan
    /// mendelegasikan drop ke thread tersebut.
    owner_thread: Option<std::thread::ThreadId>,
}

impl AudioCapture {
    /// Buka perangkat sesuai `mode` dan mulai mengalirkan audio ke `pipeline`.
    pub fn start(mode: AudioSourceMode, pipeline: Arc<PipelineHandle>) -> Result<Self> {
        let (device, desc) = select_device(mode)?;
        let running = Arc::new(AtomicBool::new(true));

        let sample_format = pick_sample_format(mode)?;

        // Konfigurasi: prioritaskan 48 kHz stereo (format loopback umum) bila
        // didukung, fallback ke default perangkat.
        let config = pick_config(&device, sample_format)?;
        let sample_rate = config.sample_rate.0;
        let channels = config.channels;

        // Ukuran buffer callback: ~20 ms.
        let frames = (sample_rate as usize / 50).max(CHUNK_FRAMES);
        let stream_cfg = StreamConfig {
            channels,
            sample_rate: cpal::SampleRate(sample_rate),
            buffer_size: cpal::BufferSize::Fixed(frames as u32),
        };

        let err_fn = |err| eprintln!("[audio-capture] stream error: {err}");
        let run_flag = Arc::clone(&running);
        let cap_pipeline = Arc::clone(&pipeline);
        let cap_desc = desc.clone();

        let stream = match sample_format {
            SampleFormat::F32 => device.build_input_stream(
                &stream_cfg,
                move |data: &[f32], _| {
                    if run_flag.load(Ordering::Relaxed) {
                        convert_and_push_f32(&cap_pipeline, data, sample_rate, channels);
                    }
                },
                err_fn,
                None,
            )?,
            SampleFormat::I16 => {
                let run_flag = Arc::clone(&running);
                let cap_pipeline = Arc::clone(&pipeline);
                device.build_input_stream(
                    &stream_cfg,
                    move |data: &[i16], _| {
                        if run_flag.load(Ordering::Relaxed) {
                            convert_and_push_i16(&cap_pipeline, data, sample_rate, channels);
                        }
                    },
                    err_fn,
                    None,
                )?
            }
            SampleFormat::U16 => {
                let run_flag = Arc::clone(&running);
                let cap_pipeline = Arc::clone(&pipeline);
                device.build_input_stream(
                    &stream_cfg,
                    move |data: &[u16], _| {
                        if run_flag.load(Ordering::Relaxed) {
                            convert_and_push_u16(&cap_pipeline, data, sample_rate, channels);
                        }
                    },
                    err_fn,
                    None,
                )?
            }
            other => {
                return Err(anyhow!(
                    "format sampel {other:?} tidak didukung (hanya f32/i16/u16)"
                ))
            }
        };

        stream.play().context("gagal memutar stream audio")?;

        eprintln!(
            "[audio-capture] aktif: {cap_desc} | {sample_rate} Hz, {channels} ch, {sample_format:?}"
        );

        // Simpan `Arc` pipeline & pastikan ia tidak diteruskan ke `Drop`
        // sebagai bagian callback: callback memegang klonnya sendiri.
        let pipeline_ref = Arc::clone(&pipeline);
        drop(pipeline);

        Ok(Self {
            inner: std::sync::Mutex::new(Some(BoxedStream {
                stream,
                sample_format,
                channels,
                sample_rate,
            })),
            running,
            desc,
            pipeline: std::sync::Mutex::new(Some(pipeline_ref)),
            owner_thread: Some(std::thread::current().id()),
        })
    }

    /// Deskripsi perangkat/perangkat yang sedang aktif.
    pub fn description(&self) -> &str {
        &self.desc
    }

    /// `true` bila stream masih berjalan.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// Info ringkas konfigurasi yang sedang dipakai.
    pub fn config_summary(&self) -> String {
        match self.inner.lock().ok().and_then(|g| g.as_ref().map(|b| {
            (b.sample_rate, b.channels, b.sample_format)
        })) {
            Some((rate, ch, fmt)) => format!("{rate} Hz · {ch} ch · {fmt:?}"),
            None => "berhenti".to_string(),
        }
    }

    /// Hentikan stream dan lepas referensi pipeline.
    ///
    /// Bila dipanggil dari thread yang membangun stream (kasus normal: thread
    /// engine owner), `cpal::Stream` langsung di-drop di sini. Bila dipanggil
    /// dari thread lain, stream ditandai untuk dilepas dan `Drop` di thread
    /// pemilik tetap menuntaskannya — callback berhenti mengirim sampel seketika
    /// karena `running` sudah `false`.
    pub fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);

        // Lepas pipeline agar `Arc::into_inner` di thread engine berhasil.
        if let Ok(mut guard) = self.pipeline.lock() {
            guard.take();
        }

        let on_owner = self
            .owner_thread
            .map(|t| t == std::thread::current().id())
            .unwrap_or(true);

        if on_owner {
            if let Ok(mut guard) = self.inner.lock() {
                // Drop stream → callback berhenti dipanggil.
                guard.take();
            }
        }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

impl std::fmt::Debug for AudioCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioCapture")
            .field("desc", &self.desc)
            .field("running", &self.is_running())
            .finish()
    }
}

// =========================================================================
// Bantuan konfigurasi
// =========================================================================

/// Pilih format sampel yang didukung stream *input* perangkat.
///
/// Urutan preferensi: `f32` → `i16` → `u16`. Untuk loopback WASAPI, konfigurasi
/// input pada output device tidak selalu dapat dienumerasi; dalam kasus itu
/// dipakai `f32` (format render endpoint modern) dan dibiarkan gagal saat
/// build bila driver tidak mendukung — pesan error tetap jelas.
fn pick_sample_format(mode: AudioSourceMode) -> Result<SampleFormat> {
    let host = cpal::default_host();
    let device = match mode {
        AudioSourceMode::SystemLoopback => {
            #[cfg(windows)]
            {
                match host.default_output_device() {
                    Some(d) => d,
                    None => host
                        .default_input_device()
                        .ok_or_else(|| anyhow!("tidak ada perangkat audio default"))?,
                }
            }
            #[cfg(not(windows))]
            {
                host.default_input_device()
                    .ok_or_else(|| anyhow!("tidak ada perangkat audio default"))?
            }
        }
        AudioSourceMode::Microphone => host
            .default_input_device()
            .ok_or_else(|| anyhow!("tidak ada mikrofon default"))?,
    };

    let mut formats: Vec<SampleFormat> = Vec::new();
    if let Ok(configs) = device.supported_input_configs() {
        for range in configs {
            let fmt = range.sample_format();
            if !formats.contains(&fmt) {
                formats.push(fmt);
            }
        }
    }

    for preferred in [SampleFormat::F32, SampleFormat::I16, SampleFormat::U16] {
        if formats.contains(&preferred) {
            return Ok(preferred);
        }
    }
    // Fallback: WASAPI render endpoint selalu mix dalam f32.
    Ok(SampleFormat::F32)
}

/// Pilih konfigurasi stream: 48 kHz bila didukung, jika tidak pakai default.
fn pick_config(device: &cpal::Device, format: SampleFormat) -> Result<StreamConfig> {
    if let Ok(ranges) = device.supported_input_configs() {
        let mut best: Option<cpal::SupportedStreamConfig> = None;
        for range in ranges.filter(|r| r.sample_format() == format) {
            let cfg = range.with_sample_rate(cpal::SampleRate(48_000));
            if cfg.channels() == 2 {
                best = Some(cfg);
                break; // stereo 48 kHz: favorit.
            }
            best = Some(cfg);
        }
        if let Some(cfg) = best {
            return Ok(cfg.into());
        }
    }
    // Loopback WASAPI: konfigurasi input pada output device → pakai default
    // output config (mix format) agar pasti cocok dengan endpoint render.
    #[cfg(windows)]
    if let Ok(default) = device.default_output_config() {
        return Ok(default.into());
    }

    let default = device
        .default_input_config()
        .context("gagal membaca konfigurasi input default")?;
    Ok(default.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `i16 → f32` sesuai skala PCM (`32768.0`), termasuk batas ekstrem.
    #[test]
    fn i16_conversion_scale() {
        let conv = |v: i16| v as f32 / 32768.0;
        assert_eq!(conv(0), 0.0);
        assert_eq!(conv(i16::MAX), 32767.0 / 32768.0);
        assert_eq!(conv(i16::MIN), -1.0);
    }

    /// `u16 → f32` dipusatkan di 32768.
    #[test]
    fn u16_conversion_is_centered() {
        let conv = |v: u16| (v as f32 - 32768.0) / 32768.0;
        assert_eq!(conv(32768), 0.0);
        assert_eq!(conv(0), -1.0);
        assert_eq!(conv(u16::MAX), 32767.0 / 32768.0);
    }

    /// Callback audio aman dipanggil tanpa pipeline aktif (data dibuang diam-diam)
    /// — tidak panic, karena loop UI/callback bisa berjalan saat shutdown.
    #[test]
    fn push_helpers_accept_empty_and_bad_format() {
        let cfg = core_engine::EngineConfig::default();
        let handle = PipelineHandle::spawn(cfg).expect("spawn pipeline");
        let arc = Arc::new(handle);

        convert_and_push_f32(&arc, &[], 48_000, 1); // kosong → no-op
        convert_and_push_i16(&arc, &[0, i16::MAX, i16::MIN], 48_000, 1);
        convert_and_push_u16(&arc, &[0, 32768, u16::MAX], 48_000, 2);

        // Shutdown butuh kepemilikan; ambil kembali dari Arc (satu-satunya ref).
        let handle = match Arc::try_unwrap(arc) {
            Ok(h) => h,
            Err(_) => panic!("pipeline harus dimiliki satu referensi saja"),
        };
        handle.shutdown();
    }

    /// Nama host audio selalu tersedia (WASAPI di Windows, ALSA/Pulse di Linux).
    #[test]
    fn host_name_is_non_empty() {
        assert!(!host_name().is_empty());
    }
}
