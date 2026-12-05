//! Orkestrasi pipeline realtime: **Resampler+VAD → STT → Translator**.
//!
//! ## Alur
//!
//! Tiga *worker thread* berjalan berurutan, dihubungkan oleh bounded channel
//! `crossbeam` berkapasitas kecil ([`CHANNEL_CAPACITY`] = 4):
//!
//! ```text
//! push_samples()
//!     │  (downmix → ring buffer lock-free)
//!     ▼
//! [Worker 1: Resampler → 16 kHz + VAD + endpointing]
//!     │  AudioSegment
//!     ▼
//! [Worker 2: STT] ── SttResult ──▶ [Worker 3: Translator] ── SubtitleEvent ──▶ poll_subtitle()
//! ```
//!
//! ## Drop-oldest, bukan *block*
//!
//! Bila consumer lebih lambat dari producer (mis. STT melambat), antrean **tidak**
//! ditahan — item **terlama** dibuang agar item terbaru tetap diproses. Ini
//! menjaga latensi konstan: lebih baik melewatkan satu kalimat lama daripada
//! menampilkan subtitle yang tertinggal beberapa detik. Lihat [`send_drop_oldest`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender, TrySendError};

use crate::audio::resampler::AudioResampler;
use crate::audio::ring_pipe::{downmix::downmix_to_mono, AudioProducer};
use crate::audio::ring_pipe::SpscRingPipe;
use crate::config::EngineConfig;
use crate::stt::{create_stt_engine, SttEngine, SttResult};
use crate::translate::{create_translator, translate_if_needed, TranslatorEngine};
use crate::types::{AudioSegment, EngineError, SubtitleEvent};
use crate::vad::SileroVadProcessor;

/// Kapasitas channel antar-worker. Kecil → latensi rendah; drop-oldest aktif saat penuh.
pub const CHANNEL_CAPACITY: usize = 4;

/// Interval polling saat ring buffer audio kosong.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Interval timeout `recv` agar worker tetap mengecek flag shutdown.
const RECV_TIMEOUT: Duration = Duration::from_millis(50);

/// Segmen lebih pendek dari ini dianggap noise dan dibuang (ms).
const MIN_SEGMENT_MS: u32 = 200;

// =========================================================================
// Channel helper: drop-oldest
// =========================================================================

/// Kirim `value` ke `tx`; jika penuh, buang item **terlama** lewat `rx` lalu
/// coba lagi.
///
/// `Sender` tidak punya `try_recv`, jadi receiver yang sama (boleh klon dari
/// channel yang sama) diberikan ke helper ini agar bisa menguras item tertua.
/// Reset `try_send` hanya melihat status antrean saat itu; dengan kapasitas
/// kecil loop ini praktis berjalan ≤ 1–2 iterasi. Jika channel terputus
/// (shutdown), nilai dibuang dan fungsi kembali diam-diam.
fn send_drop_oldest<T>(tx: &Sender<T>, rx: &Receiver<T>, mut value: T) {
    loop {
        match tx.try_send(value) {
            Ok(()) => return,
            Err(TrySendError::Full(v)) => {
                let _ = rx.try_recv(); // buang item tertua
                value = v; // coba masukkan yang terbaru
            }
            Err(TrySendError::Disconnected(_)) => return,
        }
    }
}

// =========================================================================
// PipelineHandle
// =========================================================================

/// Handle publik pipeline. Hanya satu per pipeline; `shutdown` memakan `self`
/// agar thread worker dijamin di-*join*.
pub struct PipelineHandle {
    /// Producer ring buffer (di-wrap `Mutex` agar API `push_samples(&self)`).
    /// Hanya menyentuh `memcpy` kecil, tidak ada I/O, jadi tidak memicu glitch.
    audio_tx: Mutex<AudioProducer>,
    /// Rate input terakhir (Hz) dikirim ke Worker 1 lewat atomic agar sinkron
    /// dengan data audio (audio tetap di ring buffer lock-free).
    input_rate: Arc<std::sync::atomic::AtomicU32>,
    /// Receiver hasil akhir untuk `poll_subtitle`.
    subtitle_rx: Receiver<SubtitleEvent>,
    /// Ringkasan backend aktif, mis. `"whisper+online"` (untuk status UI).
    backends: String,
    /// Flag shutdown bersama.
    running: Arc<AtomicBool>,
    /// Handle thread worker (dijoin saat shutdown).
    workers: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for PipelineHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Field seperti channel/ring buffer tidak `Debug`; tampilkan ringkasan.
        f.debug_struct("PipelineHandle")
            .field("input_rate_hz", &self.input_rate.load(Ordering::Relaxed))
            .field("running", &self.running.load(Ordering::Relaxed))
            .field("workers", &self.workers.len())
            .finish()
    }
}

impl PipelineHandle {
    /// Spawn pipeline dengan backend sesuai fitur & model yang tersedia.
    ///
    /// Jika model tidak ditemukan, STT/translator otomatis jatuh ke implementasi
    /// Mock sehingga pipeline selalu bisa dijalankan.
    pub fn spawn(cfg: EngineConfig) -> Result<Self, EngineError> {
        let stt = create_stt_engine(&cfg)?;
        let translator = create_translator(&cfg)?;
        Self::spawn_with(cfg, stt, translator)
    }

    /// Spawn pipeline dengan implementasi STT & translator kustom (untuk test/DI).
    pub fn spawn_with(
        cfg: EngineConfig,
        stt: Box<dyn SttEngine>,
        translator: Box<dyn TranslatorEngine>,
    ) -> Result<Self, EngineError> {
        let running = Arc::new(AtomicBool::new(true));

        // Nama backend diambil sebelum trait object dipindah ke worker.
        let backends = format!("{}+{}", stt.backend_name(), translator.backend_name());

        // Buffer audio ~2 detik pada sample rate input (min 48 kHz): cukup tahan jitter, tetap responsif.
        let ring_cap = cfg.input_sample_rate.max(48_000) as usize * 2;
        let (audio_tx, audio_rx) = SpscRingPipe::new(ring_cap);

        // Rate input (default 48 kHz) dibagi ke Worker 1.
        let input_rate = Arc::new(std::sync::atomic::AtomicU32::new(
            cfg.input_sample_rate,
        ));

        // Channel antar-worker: bounded, drop-oldest.
        let (seg_tx, seg_rx) = bounded::<AudioSegment>(CHANNEL_CAPACITY);
        let (res_tx, res_rx) = bounded::<SttResult>(CHANNEL_CAPACITY);
        let (sub_tx, sub_rx) = bounded::<SubtitleEvent>(CHANNEL_CAPACITY);

        // Klon receiver untuk helper `send_drop_oldest` milik worker pengirim.
        // `Receiver` crossbeam murah di-clone; klon dipakai hanya untuk
        // `try_recv` guna menguras item tertua saat channel penuh.
        let seg_drain = seg_rx.clone();
        let res_drain = res_rx.clone();
        let sub_drain = sub_rx.clone();

        // --- Worker 1: Resampler + VAD ---
        let w1 = {
            let running = Arc::clone(&running);
            let rate = Arc::clone(&input_rate);
            let cfg = cfg.clone();
            spawn_named("lt-worker-vad", move || {
                worker_vad(audio_rx, seg_tx, seg_drain, cfg, rate, running)
            })?
        };

        // --- Worker 2: STT ---
        let w2 = {
            let running = Arc::clone(&running);
            let mut stt = stt;
            spawn_named("lt-worker-stt", move || {
                worker_stt(&mut *stt, seg_rx, res_tx, res_drain, running)
            })?
        };

        // --- Worker 3: Translator ---
        let w3 = {
            let running = Arc::clone(&running);
            let cfg = cfg.clone();
            let mut translator = translator;
            spawn_named("lt-worker-translate", move || {
                worker_translate(&mut *translator, res_rx, sub_tx, sub_drain, cfg, running)
            })?
        };

        Ok(Self {
            audio_tx: Mutex::new(audio_tx),
            input_rate,
            subtitle_rx: sub_rx,
            backends,
            running,
            workers: vec![w1, w2, w3],
        })
    }

    /// Kirim sampel audio mentah interleaved (non-blocking).
    ///
    /// - `sample_rate` Hz (mis. 48_000, 44_100) — Worker 1 meresample ke 16 kHz.
    /// - `channels` jumlah kanal (1 = mono, 2 = stereo). Multichannel di-downmix
    ///   ke mono sebelum masuk ring buffer.
    ///
    /// Aman dipanggil dari callback audio: tidak pernah memblokir I/O dan bila
    /// buffer penuh, sampel terlama ditimpa (drop-oldest).
    pub fn push_samples(&self, samples: &[f32], sample_rate: u32, channels: u16) {
        if samples.is_empty() || channels == 0 || sample_rate == 0 {
            return;
        }
        if !self.running.load(Ordering::Relaxed) {
            return;
        }

        // Downmix ke mono di sisi producer (dari thread audio).
        let mono: Vec<f32> = if channels == 1 {
            samples.to_vec()
        } else {
            downmix_to_mono(samples, channels)
        };

        if let Ok(mut prod) = self.audio_tx.lock() {
            let _ = prod.push(&mono);
        }
        // Selalu perbarui rate input terbaru untuk Worker 1.
        self.input_rate.store(sample_rate, Ordering::Relaxed);
    }

    /// Ambil satu subtitle yang siap, atau `None` bila belum ada (non-blocking).
    ///
    /// Cocok dipanggil dari loop UI (mis. 60 Hz).
    pub fn poll_subtitle(&self) -> Option<SubtitleEvent> {
        self.subtitle_rx.try_recv().ok()
    }

    /// Matikan pipeline: set flag, lepas channel, join semua worker.
    ///
    /// `self` dikonsumsi sehingga `push_samples`/`poll_subtitle` tidak bisa
    /// dipanggil setelah shutdown.
    pub fn shutdown(self) {
        self.running.store(false, Ordering::Relaxed);
        // Lepas producer sehingga Worker 1 melihat buffer kosong & flag false.
        drop(self.audio_tx);
        // Lepas receiver subtitle agar Worker 3 tidak memblokir siapa pun.
        drop(self.subtitle_rx);
        for h in self.workers {
            let _ = h.join();
        }
    }

    /// `true` bila pipeline masih berjalan.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// Ringkasan backend aktif, mis. `"whisper+online"` atau `"mock+mock"`.
    ///
    /// UI memakainya untuk status jujur — pengguna tahu apakah suara benar-benar
    /// ditranskripsi dan diterjemahkan, bukan sekadar demo.
    pub fn backends(&self) -> &str {
        &self.backends
    }
}

/// Helper: spawn thread bernama, ubah error I/O ke [`EngineError`].
fn spawn_named<F>(name: &str, f: F) -> Result<JoinHandle<()>, EngineError>
where
    F: FnOnce() + Send + 'static,
{
    thread::Builder::new()
        .name(name.to_string())
        .spawn(f)
        .map_err(EngineError::Io)
}

// =========================================================================
// Worker 1: Resampler + VAD
// =========================================================================

/// Loop Worker 1: baca audio lock-free, resample ke 16 kHz, jalankan VAD,
/// kirim segmen yang selesai ke Worker 2.
fn worker_vad(
    mut audio_rx: crate::audio::ring_pipe::AudioConsumer,
    seg_tx: Sender<AudioSegment>,
    seg_rx: Receiver<AudioSegment>,
    cfg: EngineConfig,
    input_rate: Arc<std::sync::atomic::AtomicU32>,
    running: Arc<AtomicBool>,
) {    let mut vad = match SileroVadProcessor::from_config(&cfg) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[worker-vad] gagal init VAD: {e}");
            return;
        }
    };

    // Resampler dibuat lazily dan di-cache per sample-rate input.
    let mut resampler_state: Option<(u32, Option<AudioResampler>)> = None;
    let mut read_buf = vec![0.0f32; 4096];

    while running.load(Ordering::Relaxed) {
        let n = audio_rx.read_into(&mut read_buf);
        if n == 0 {
            thread::sleep(POLL_INTERVAL);
            continue;
        }
        let mono = read_buf[..n].to_vec();

        // Ambil sample rate input terbaru dari producer.
        let rate_hz = input_rate.load(Ordering::Relaxed).max(1);

        if resampler_state.as_ref().map(|(r, _)| *r) != Some(rate_hz) {
            match AudioResampler::new(rate_hz, 1) {
                Ok(r) => resampler_state = Some((rate_hz, r)),
                Err(e) => {
                    eprintln!("[worker-vad] resampler error: {e}");
                    continue;
                }
            }
        }

        let resampled: Vec<f32> = match resampler_state.as_mut().and_then(|(_, r)| r.as_mut()) {
            Some(r) => match r.process(&mono) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("[worker-vad] resample gagal: {e}");
                    continue;
                }
            },
            None => mono, // input sudah 16 kHz
        };

        if resampled.is_empty() {
            continue;
        }

        for seg in vad.push_samples(&resampled) {
            if seg.duration_ms() >= MIN_SEGMENT_MS {
                send_drop_oldest(&seg_tx, &seg_rx, seg);
            }
        }
    }

    // Flush segmen terakhir saat shutdown.
    if let Some(seg) = vad.finalize() {
        if seg.duration_ms() >= MIN_SEGMENT_MS {
            send_drop_oldest(&seg_tx, &seg_rx, seg);
        }
    }
}

// =========================================================================
// Worker 2: STT
// =========================================================================

/// Loop Worker 2: transkripsi tiap segmen, kirim hasil ke Worker 3.
fn worker_stt(
    stt: &mut dyn SttEngine,
    seg_rx: Receiver<AudioSegment>,
    res_tx: Sender<SttResult>,
    res_rx: Receiver<SttResult>,
    running: Arc<AtomicBool>,
) {
    while running.load(Ordering::Relaxed) {
        match seg_rx.recv_timeout(RECV_TIMEOUT) {
            Ok(seg) => {
                let audio_ms = seg.duration_ms();
                let t = std::time::Instant::now();
                match stt.transcribe(&seg.samples_16k) {
                    Ok(res) if !res.is_empty() => {
                        let stt_ms = t.elapsed().as_millis();
                        eprintln!(
                            "[stt] {audio_ms}ms audio → {stt_ms}ms inferensi ({} char)",
                            res.text.chars().count()
                        );
                        send_drop_oldest(&res_tx, &res_rx, res)
                    }
                    Ok(_) => {
                        eprintln!(
                            "[stt] {audio_ms}ms audio → {}ms (kosong/bising)",
                            t.elapsed().as_millis()
                        );
                    }
                    Err(e) => eprintln!("[worker-stt] transkripsi gagal: {e}"),
                }
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

// =========================================================================
// Worker 3: Translator
// =========================================================================

/// Loop Worker 3: terjemahkan (bila perlu) dan bangun [`SubtitleEvent`].
fn worker_translate(
    translator: &mut dyn TranslatorEngine,
    res_rx: Receiver<SttResult>,
    sub_tx: Sender<SubtitleEvent>,
    sub_rx: Receiver<SubtitleEvent>,
    cfg: EngineConfig,
    running: Arc<AtomicBool>,
) {
    let mut next_id: u64 = 0;

    while running.load(Ordering::Relaxed) {
        let stt = match res_rx.recv_timeout(RECV_TIMEOUT) {
            Ok(r) => r,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };

        let t_tr = std::time::Instant::now();
        match translate_if_needed(
            translator,
            &stt.text,
            &stt.detected_lang,
            &cfg.target_lang,
        ) {
            Ok((translated, skipped)) => {
                if !skipped {
                    eprintln!(
                        "[tr] {} char '{}' → '{}' dalam {}ms",
                        stt.text.chars().count(),
                        truncate_for_log(&stt.text, 24),
                        truncate_for_log(&translated, 24),
                        t_tr.elapsed().as_millis()
                    );
                }
                let engine = if skipped {
                    "skip".to_string()
                } else {
                    translator.backend_name().to_string()
                };
                let event = SubtitleEvent {
                    id: next_id,
                    detected_lang: stt.detected_lang.clone(),
                    target_lang: cfg.target_lang.clone(),
                    original_text: stt.text,
                    translated_text: translated,
                    timestamp_ms: now_ms(),
                    is_skipped_translation: skipped,
                    translation_engine: engine,
                };
                next_id += 1;
                send_drop_oldest(&sub_tx, &sub_rx, event);
            }
            Err(e) => {
                // Jangan pernah menyamarkan teks asli sebagai terjemahan:
                // kirim event dengan teks kosong + penanda "error" agar UI
                // menampilkan peringatan yang jujur.
                eprintln!("[worker-tr] terjemahan gagal: {e}");
                let event = SubtitleEvent {
                    id: next_id,
                    detected_lang: stt.detected_lang.clone(),
                    target_lang: cfg.target_lang.clone(),
                    original_text: stt.text,
                    translated_text: String::new(),
                    timestamp_ms: now_ms(),
                    is_skipped_translation: false,
                    translation_engine: "error".to_string(),
                };
                next_id += 1;
                send_drop_oldest(&sub_tx, &sub_rx, event);
            }
        }
    }
}

/// Waktu sekarang dalam milidetik sejak UNIX epoch (fallback `0`).
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Potong teks panjang untuk log (per `char`, aman multi-byte).
fn truncate_for_log(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stt::MockSttEngine;
    use crate::translate::MockTranslatorEngine;

    /// Feed 1 detik audio "ucapan" sintetis (amplitudo tinggi) + hening, berulang.
    fn feed_speech(handle: &PipelineHandle, rounds: usize) {
        for _ in 0..rounds {
            // 700 ms ucapan (amplitudo konstan tinggi).
            let speech = vec![0.4f32; 48_000 * 700 / 1000];
            handle.push_samples(&speech, 48_000, 1);
            // 600 ms hening → memicu endpointing.
            let silence = vec![0.0f32; 48_000 * 600 / 1000];
            handle.push_samples(&silence, 48_000, 1);
        }
    }

    #[test]
    fn pipeline_end_to_end_with_mock() {
        let cfg = EngineConfig {
            target_lang: "id".into(),
            ..Default::default()
        };
        let handle = PipelineHandle::spawn_with(
            cfg,
            Box::new(MockSttEngine::new("hello world", "en")),
            Box::new(MockTranslatorEngine::default()),
        )
        .expect("spawn");

        feed_speech(&handle, 1);

        // Tunggu sampai ada subtitle (maks 3 detik).
        let mut got = None;
        for _ in 0..60 {
            if let Some(ev) = handle.poll_subtitle() {
                got = Some(ev);
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let ev = got.expect("harus ada subtitle");
        assert_eq!(ev.original_text, "hello world");
        assert!(ev.translated_text.contains("hello world"));
        assert_eq!(ev.detected_lang, "en");
        assert_eq!(ev.target_lang, "id");
        assert!(!ev.is_skipped_translation);
        assert_eq!(ev.translation_engine, "mock");
        assert_eq!(handle.backends(), "mock+mock");

        handle.shutdown();
    }

    #[test]
    fn pipeline_skips_translation_when_same_lang() {
        let cfg = EngineConfig {
            target_lang: "id".into(),
            ..Default::default()
        };
        let handle = PipelineHandle::spawn_with(
            cfg,
            Box::new(MockSttEngine::new("halo dunia", "id")),
            Box::new(MockTranslatorEngine::default()),
        )
        .expect("spawn");

        feed_speech(&handle, 1);

        let mut got = None;
        for _ in 0..60 {
            if let Some(ev) = handle.poll_subtitle() {
                got = Some(ev);
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let ev = got.expect("harus ada subtitle");
        assert!(ev.is_skipped_translation);
        assert_eq!(ev.translated_text, "halo dunia");
        assert_eq!(ev.translation_engine, "skip");

        handle.shutdown();
    }

    /// Translator yang selalu gagal — pipeline harus mengirim event bertanda
    /// `error` dengan teks kosong (bukan teks asli yang menyamar).
    struct FailingTranslator;

    impl TranslatorEngine for FailingTranslator {
        fn translate(
            &mut self,
            _text: &str,
            _source_lang: &str,
            _target_lang: &str,
        ) -> Result<String, EngineError> {
            Err(EngineError::Other("jaringan mati".into()))
        }

        fn backend_name(&self) -> &'static str {
            "online"
        }
    }

    #[test]
    fn pipeline_marks_translation_error_honestly() {
        let cfg = EngineConfig {
            target_lang: "id".into(),
            ..Default::default()
        };
        let handle = PipelineHandle::spawn_with(
            cfg,
            Box::new(MockSttEngine::new("hello", "en")),
            Box::new(FailingTranslator),
        )
        .expect("spawn");

        feed_speech(&handle, 1);

        let mut got = None;
        for _ in 0..60 {
            if let Some(ev) = handle.poll_subtitle() {
                got = Some(ev);
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let ev = got.expect("event error tetap dikirim");
        assert_eq!(ev.translation_engine, "error");
        assert!(ev.translated_text.is_empty(), "teks asli tidak boleh menyamar");
        assert_eq!(ev.original_text, "hello");

        handle.shutdown();
    }

    #[test]
    fn send_drop_oldest_keeps_newest() {
        let (tx, rx) = bounded::<u32>(2);
        send_drop_oldest(&tx, &rx, 1);
        send_drop_oldest(&tx, &rx, 2);
        send_drop_oldest(&tx, &rx, 3); // penuh → buang 1
        let items: Vec<u32> = rx.try_iter().collect();
        assert_eq!(items, vec![2, 3]);
    }
}
