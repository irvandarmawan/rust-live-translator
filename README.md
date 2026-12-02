# Rust Live Translator 🎙️➜📝

Aplikasi **penerjemah audio-ke-teks realtime** yang berjalan **100% offline** dan **gratis**.
Semua proses — pengambilan audio, resampling, VAD (deteksi aktivitas suara), speech-to-text,
dan terjemahan — berjalan lokal di perangkat. **Tidak ada network / HTTP** (tanpa `reqwest`/`tokio`).

```
Audio (loopback/mic)
        │  push_samples()
        ▼
┌─────────────────┐   bounded chan (4)   ┌───────┐   bounded chan (4)   ┌────────────┐
│ Worker 1        │ ───────────────────▶ │ STT   │ ───────────────────▶ │ Translator │
│ Resample + VAD  │   AudioSegment       │ Worker│   SttResult          │ Worker     │
└─────────────────┘                      └───────┘                      └────────────┘
                                                                              │
                                                       poll_subtitle() ◀──────┘ SubtitleEvent
```

## Struktur Workspace

```
rust-live-translator/
├── Cargo.toml                 # workspace root (resolver = "2")
├── models/                    # model lokal (.bin/.onnx) — tidak di-commit
└── crates/
    └── core-engine/           # mesin inti: audio, VAD, STT, translate, pipeline
        └── src/
            ├── audio/         # ring buffer lock-free + resampler (rubato)
            ├── vad/           # Silero VAD v5 (ort) + fallback energy-based
            ├── stt/           # trait SttEngine + Mock/Whisper/SenseVoice
            ├── translate/     # trait TranslatorEngine + Mock/CTranslate2
            ├── pipeline.rs    # orkestrasi 3 worker thread
            ├── config.rs      # EngineConfig, PerfProfile, AudioSourceMode
            └── types.rs       # SubtitleEvent, AudioSegment, EngineError
```

> `crates/desktop-win` dan `crates/android-ffi` akan ditambahkan pada langkah berikutnya.

## Prasyarat

- **Rust** stable (disarankan 1.80+): <https://rustup.rs>
- Windows: **Visual Studio Build Tools** (MSVC) + **Vulkan SDK** (untuk Whisper GPU)
- Linux (dev inti): `alsa`/`pulseaudio` dev headers bila menangkap audio sistem
- Android (opsional): Android NDK + `cargo-ndk`

## Setup Cepat

```bash
git clone <repo> rust-live-translator
cd rust-live-translator

# Build & test default (mock-ai, tanpa model — pipeline bisa dites langsung)
cargo build
cargo test
```

### Pilih Feature

Semua backend AI bersifat **opsional**. Default hanya `mock-ai` (untuk uji pipeline).

| Feature            | Backend                         | Dependensi |
| ------------------ | ------------------------------- | ---------- |
| `mock-ai` (default) | STT/terjemahan palsu (dummy)   | —          |
| `whisper`          | Whisper (CPU) via `whisper-rs`   | `whisper-rs` |
| `whisper-vulkan`   | Whisper (GPU Vulkan)             | `whisper-rs/vulkan` |
| `sensevoice`       | SenseVoice STT via `sherpa-rs` (juga Silero VAD ONNX) | `sherpa-rs`, `ort` |
| `local-translate`  | Terjemahan lokal via CTranslate2 | `ct2rs`    |

```bash
# STT Whisper di CPU
cargo build --features whisper

# STT Whisper + GPU Vulkan (Windows)
cargo build --release --features whisper-vulkan

# STT SenseVoice + VAD Silero + terjemahan CTranslate2
cargo build --release --features sensevoice,local-translate
```

## Model Lokal (folder `models/`)

Letakkan file model di `models/`. Nama file di bawah adalah **rekomendasi**; sesuaikan
path di `EngineConfig::model_dir` / kode inisialisasi engine. Model **tidak di-commit**
(di-.gitignore via `models/*.bin` dan `models/*.onnx`).

| File                                     | Kegunaan                    | Sumber (gratis) |
| ---------------------------------------- | --------------------------- | --------------- |
| `models/silero_vad_v5.onnx`              | VAD (deteksi ucapan)        | [Silero VAD](https://github.com/snakers4/silero-vad) |
| `models/ggml-base.bin` (atau `small`, `medium`) | STT Whisper          | [whisper.cpp models](https://huggingface.co/ggerganov/whisper.cpp) |
| `models/sensevoice/`                     | STT SenseVoice + Silero     | [sherpa-onnx models](https://github.com/k2-fsa/sherpa-onnx/releases) |
| `models/translate-id-en/`                | Terjemahan CTranslate2 (NLLB/M2M/OPUS-MT) | [OPUS-MT](https://huggingface.co/Helsinki-NLP), [ct2 converters](https://opennmt.net/CTranslate2/guides/transformers.html) |

Jika `silero_vad_v5.onnx` belum ada **atau** fitur `mock-ai` aktif, VAD otomatis
memakai **fallback energy-based** sehingga pipeline tetap jalan tanpa model.

## Build untuk Windows (Vulkan)

```powershell
# 1. Pastikan Vulkan SDK terpasang & env VULKAN_SDK tersedia
$env:VULKAN_SDK = "C:\VulkanSDK\1.x.x.x"

# 2. Build dengan Whisper + Vulkan
cargo build --release --features whisper-vulkan

# 3. (Opsional) ukur thread & profil
#    EngineConfig { profile: PerfProfile::UltraFast, cpu_threads: 4, .. }
```

> Catatan: `whisper-rs/vulkan` memerlukan `cmake` dan shader compiler Vulkan
> (`glslc`) dari Vulkan SDK di `PATH`.

## Build untuk Android (cargo-ndk + UniFFI)

```bash
# 1. Pasang target & tool
cargo install cargo-ndk
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android

# 2. Set NDK
export ANDROID_NDK_HOME=$HOME/Android/Sdk/ndk/26.1.10909125

# 3. Build library android-ffi (menghasilkan libandroid_ffi.so per ABI)
cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 \
  -o android/app/src/main/jniLibs \
  build --release -p android-ffi

# .so hasil build otomatis di-ignore oleh .gitignore

# 4. Generate binding Kotlin dari .so (UniFFI 0.28)
cargo install uniffi-bindgen --version 0.28.3
uniffi-bindgen generate \
  --library android/app/src/main/jniLibs/arm64-v8a/libandroid_ffi.so \
  --language kotlin \
  --out-dir android/app/src/main/java
# → menghasilkan paket `uniffi.android_ffi` yang dipakai NativeBridge.kt
```

Proyek Android (Gradle Kotlin DSL) ada di `android/` — buka folder tersebut di
Android Studio lalu jalankan modul `:app`.

## Penggunaan (Rust)

```rust
use core_engine::{EngineConfig, PipelineHandle, PerfProfile};

fn main() -> anyhow::Result<()> {
    let cfg = EngineConfig {
        profile: PerfProfile::Balanced,
        target_lang: "id".into(),
        ..Default::default()
    };

    let pipeline = PipelineHandle::spawn(cfg)?;

    // Kirim audio 48 kHz stereo (mis. dari WASAPI loopback) — non-blocking.
    // pipeline.push_samples(&samples, 48_000, 2);

    // Ambil hasil subtitle yang sudah siap (polling dari UI thread).
    while let Some(ev) = pipeline.poll_subtitle() {
        println!("[{}] {} → {}", ev.detected_lang, ev.original_text, ev.translated_text);
    }

    pipeline.shutdown();
    Ok(())
}
```

## Arsitektur Singkat

- **Lock-free audio path** — `ring_pipe.rs` membungkus `ringbuf::HeapRb<f32>` (SPSC),
  sehingga callback audio tidak pernah memblokir.
- **Resampling** — `rubato::FftFixedInOut` mengubah audio apa pun ke **16 kHz mono**.
- **VAD & endpointing** — frame 512 sampel (32 ms @ 16 kHz), pre-roll 250 ms, segmen
  dikirim ketika jeda ≥ `silence_duration_ms` **atau** durasi ≥ `max_segment_ms`.
- **Bounded channel (kapasitas 4) dengan *drop-oldest*** — bila UI/engine lambat,
  segmen lama dibuang agar hasil selalu *near-realtime* (tidak ada delay menumpuk).
- **Bypass terjemahan** — jika `source_lang == target_lang`, terjemahan dilewati
  (`is_skipped_translation = true`).

## Lisensi

MIT / Apache-2.0 (pilih sesuai kebutuhan). Semua model yang dipakai berlisensi
terbuka dan gratis untuk penggunaan lokal.
