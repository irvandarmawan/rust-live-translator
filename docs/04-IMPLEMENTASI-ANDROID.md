# 04. Panduan Implementasi Android

Karena berjalan **100% offline di HP**, tantangan utama di Android bukan sekadar fitur, melainkan **menjaga pemakaian RAM tetap rendah, menghindari thermal throttling (HP panas), dan tidak boros baterai**.

---

## 1. Integrasi Rust ↔ Kotlin (`uniffi` + `cargo-ndk`)

Kotlin bertugas menangani izin OS, `AudioPlaybackCapture`, dan jendela overlay; sedangkan seluruh pemrosesan audio, VAD, STT, dan terjemahan berjalan di library Rust (`libandroid_ffi.so`).

### Interface Sederhana via UniFFI:
```rust
#[uniffi::export]
pub fn init_engine(model_dir: String, target_lang: String, profile: PerfProfile) -> Result<(), EngineError>;

#[uniffi::export]
pub fn push_audio_pcm(samples: Vec<i16>, sample_rate: u32, channels: u16);

#[uniffi::export]
pub fn poll_subtitle() -> Option<SubtitleEvent>;

#[uniffi::export]
pub fn release_engine();
```

### Build `.so` untuk Android ARM64:
```bash
rustup target add aarch64-linux-android
cargo ndk -t arm64-v8a -o ./android/app/src/main/jniLibs build --release -p android-ffi
```

---

## 2. Menangkap Audio Internal Aplikasi (`AudioPlaybackCapture`)

- **Syarat Minimal:** Android 10 (API 29).
- **Alur di Kotlin:**
  1. Minta izin pengguna lewat `MediaProjectionManager.createScreenCaptureIntent()`.
  2. Jalankan `ForegroundService` (`foregroundServiceType="mediaProjection"`).
  3. Buat `AudioRecord` dengan `AudioPlaybackCaptureConfiguration` (`ENCODING_PCM_16BIT`, `16000 Hz` mono jika didukung hardware agar Rust tidak perlu resampling berat).
  4. Kirim potongan buffer audio (per 32ms) ke fungsi Rust `pushAudioPcm(...)`.
- **Fallback Mikrofon:** Jika ada aplikasi yang memblokir perekaman audio internal (`ALLOW_CAPTURE_BY_NONE`), pengguna bisa beralih ke mode input mikrofon (`RECORD_AUDIO`).

---

## 3. Floating Overlay (`SYSTEM_ALERT_WINDOW`)

- Tambahkan izin `SYSTEM_ALERT_WINDOW` di `AndroidManifest.xml`.
- Gunakan `WindowManager` dengan `TYPE_APPLICATION_OVERLAY` dan `FLAG_NOT_FOCUSABLE`.
- Tambahkan tombol kecil mengambang untuk:
  - **Pause/Resume** (menghentikan inferensi AI sejenak saat tidak menonton).
  - **Lock/Unlock** (`FLAG_NOT_TOUCHABLE` agar sentuhan tembus ke video/game di bawahnya).

---

## 4. Strategi Wajib Agar HP Tetap Ringan, Dingin & Cepat

1. **Gunakan Profil Model Ultra-Ringan di Android:**
   - **STT:** Pilih **SenseVoice-Small (`int8`)** (~230 MB) atau **Whisper `base-q5_1`** (~60 MB). Hindari `Whisper small/large` di CPU HP karena latensinya bisa > 3 detik dan membuat HP panas.
   - **Translator:** Gunakan **OPUS-MT `int8`** (~40–80 MB per bahasa) sebagai default di Android, atau **NLLB-200 600M `int8`** khusus untuk HP dengan RAM ≥ 8 GB.
2. **Batasi Jumlah Thread CPU (`2–4` thread):**
   - Jangan biarkan ONNX Runtime / `whisper.cpp` memakai semua 8 core CPU HP sekaligus. Membatasi ke **4 thread** mencegah CPU *throttling* dan membuat kecepatan lebih stabil dalam jangka panjang.
3. **Sleep Otomatis saat Hening:**
   - Karena Silero VAD berjalan hanya ~1–2% CPU, selama video/suara hening, thread STT dan Translator benar-benar tidur (0% beban).
4. **Simpan Model di Penyimpanan Internal (`filesDir`), Bukan di APK:**
   - APK tetap kecil (~15–25 MB). Model diunduh satu kali saat setup awal (atau disalin langsung via kabel/storage lokal oleh pengguna).
