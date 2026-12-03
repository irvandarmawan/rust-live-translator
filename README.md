# Rust Live Translator 🎙️➜📝

Penerjemah **audio-ke-subtitle realtime**: menangkap audio dari aplikasi lain (loopback),
mentranskripsi dengan **Whisper lokal**, lalu menerjemahkan ke bahasa tujuan dan
menampilkannya sebagai **subtitle melayang di atas aplikasi apa pun**.

- **STT 100% offline** — Whisper (`ggml-small-q5_1`) jalan di CPU perangkat, model ikut di dalam APK.
- **Terjemahan hybrid** — ML Kit on-device (offline) sebagai jalur utama, dengan cadangan HTTP
  bila model offline belum siap. Mesin yang dipakai **selalu ditampilkan di UI**, tidak pernah
  diam-diam menampilkan teks asli seolah sudah diterjemahkan.
- **Gratis & tanpa API key** — tidak ada Cloud Translation berbayar.

```
Audio sistem (loopback MediaProjection)
        │  push_samples()
        ▼
┌─────────────────┐   bounded chan (4)   ┌───────┐   bounded chan (4)   ┌──────────────────┐
│ Worker 1        │ ───────────────────▶ │ STT   │ ───────────────────▶ │ Worker 3         │
│ Resample + VAD  │   AudioSegment       │ Worker│   SttResult          │ Terjemahan       │
└─────────────────┘                      └───────┘                      └──────────────────┘
                                                                              │
                            poll_subtitle() ◀─────────────────────────────────┘
                                    │
                     SubtitleOverlayService (teks terjemahan + baris asli)
```

## Fitur Aplikasi Android

| Fitur | Status |
| --- | --- |
| Tangkap audio aplikasi lain (loopback, bukan mikrofon) | ✅ `AudioPlaybackCaptureConfiguration` |
| STT Whisper offline, model 182 MB terbundel di APK | ✅ ekstrak otomatis ke `filesDir/models` |
| Pilihan bahasa audio: `auto`, `zh`, `ja`, `ko`, `en` | ✅ |
| Bahasa tujuan: `id`, `en`, `ja`, `ko`, `zh`, `ar` | ✅ |
| Terjemahan offline ML Kit + cadangan online | ✅ rantai 5 mesin |
| Overlay subtitle di atas aplikasi lain | ✅ `SYSTEM_ALERT_WINDOW` |
| Status loading / siap pakai yang jujur | ✅ termasuk mesin terjemahan aktif |
| Tombol **Tes Terjemahan** (en/zh/ja/ko → target) | ✅ diagnosa tanpa perlu audio |
| Foreground service (tetap jalan saat app di background) | ✅ `mediaProjection` |

## Struktur Workspace

```
rust-live-translator/
├── Cargo.toml                  # workspace root (resolver = "2")
├── android/                    # aplikasi Android (Kotlin, Gradle Kotlin DSL)
│   └── app/src/main/
│       ├── assets/models/      # ggml-small-q5_1.bin (182 MB, ikut ke APK)
│       ├── jniLibs/{arm64-v8a,x86_64}/libandroid_ffi.so
│       └── java/com/livetranslator/
│           ├── MainActivity.kt          # izin, pilih bahasa, start/stop, tes terjemahan
│           ├── AudioCaptureService.kt   # foreground service: MediaProjection + FFI + poller
│           ├── SubtitleOverlayService.kt# jendela subtitle melayang
│           ├── TranslatorHelper.kt      # ML Kit + rantai fallback online
│           └── NativeBridge.kt          # pembungkus binding UniFFI
├── models/                     # model lokal desktop (.bin/.onnx) — tidak di-commit
└── crates/
    ├── core-engine/            # audio, VAD, STT, translate, pipeline
    ├── android-ffi/            # jembatan UniFFI (cdylib libandroid_ffi.so)
    └── desktop-win/            # target desktop Windows (WASAPI loopback)
```

## Prasyarat

- **Rust** stable 1.80+ — <https://rustup.rs>
- Windows: **Visual Studio Build Tools** (MSVC) + **Vulkan SDK** (opsional, untuk Whisper GPU)
- Android: **JDK 17**, **Android SDK** (platform 34 + build-tools), **NDK 26.1.10909125**,
  **CMake 3.22.1 + Ninja**, **Gradle 8.9**
- Android device: **Android 10+ (API 29)**, `arm64-v8a` atau `x86_64`

## Setup Cepat (Rust, tanpa model)

```bash
git clone <repo> rust-live-translator
cd rust-live-translator
cargo build          # default feature `mock-ai`
cargo test
```

### Pilih Feature

| Feature | Backend | Dependensi |
| --- | --- | --- |
| `mock-ai` (default) | STT/terjemahan palsu (uji pipeline) | — |
| `whisper` | Whisper CPU via `whisper-rs` | `whisper-rs` |
| `whisper-vulkan` | Whisper GPU Vulkan | `whisper-rs/vulkan` |
| `sensevoice` | SenseVoice + Silero VAD ONNX | `sherpa-rs`, `ort` |
| `local-translate` | Terjemahan lokal CTranslate2 | `ct2rs` |
| `online-translate` | Terjemahan daring gtx → clients5 → MyMemory | `ureq`, `serde_json` |

```bash
cargo build --features whisper                      # Whisper CPU
cargo build --release --features whisper-vulkan     # Whisper GPU (Windows)
cargo build --release --features sensevoice,local-translate
cargo build --release --features online-translate   # terjemahan daring saja
```

`crates/desktop-win` mengaktifkan `whisper` + `online-translate` sebagai **default**, jadi
`cargo run -p desktop-win --release` langsung menghasilkan aplikasi yang menerjemahkan.

> **Windows + `local-translate`:** `ct2rs` memaksa CRT statis (`/MT`) sementara
> `whisper-rs-sys` memakai CRT dinamis (`/MD`). Bangun fitur itu dengan
> `RUSTFLAGS="-C target-feature=+crt-static"`; build default tidak memakai flag tersebut.

## Model Lokal (desktop, folder `models/`)

| File | Kegunaan | Sumber |
| --- | --- | --- |
| `models/silero_vad_v5.onnx` | VAD (deteksi ucapan) | [Silero VAD](https://github.com/snakers4/silero-vad) |
| `models/ggml-small-q5_1.bin` | STT Whisper | [whisper.cpp models](https://huggingface.co/ggerganov/whisper.cpp) |
| `models/translate-id-en/` | CTranslate2 (NLLB/M2M/OPUS-MT) | [OPUS-MT](https://huggingface.co/Helsinki-NLP) |

Tanpa `silero_vad_v5.onnx` (atau saat `mock-ai`), VAD memakai **fallback energy-based**
sehingga pipeline tetap jalan.

## Build Android (APK lengkap, model terbundel)

Semua perintah dijalankan dari root repo. `CARGO_TARGET_DIR` dipakai agar artefak
`cargo ndk` tidak mencampur target host.

```bash
# 1. Toolchain
rustup target add aarch64-linux-android x86_64-linux-android
cargo install cargo-ndk
export ANDROID_NDK_HOME="$LOCALAPPDATA/Android/Sdk/ndk/26.1.10909125"

# 2. Library native (Whisper aktif) untuk dua ABI
export CARGO_TARGET_DIR=C:/b/rlt
cargo ndk -t arm64-v8a -t x86_64 \
  -o android/app/src/main/jniLibs \
  build --release -p android-ffi --features whisper \
  --config 'patch.crates-io.whisper-rs-sys.path="C:/b/whisper-rs-sys-0.15.0"'
```

> **Pitfall:** `whisper-rs-sys` upstream gagal dikompilasi untuk Android (skrip CMake-nya
> mengasumsikan toolchain host). Patch lokal `whisper-rs-sys` yang menyetel
> `CMAKE_TOOLCHAIN_FILE=$ANDROID_NDK_HOME/build/cmake/android.toolchain.cmake`,
> `ANDROID_ABI`, dan `-DGGML_OPENMP=OFF` dipasang lewat `--config patch.crates-io...`
> sehingga `Cargo.toml` repo tidak perlu diubah.

```bash
# 3. Binding Kotlin (UniFFI, versi harus sama dengan crate uniffi 0.28)
cargo run -p android-ffi --features cli --bin uniffi-bindgen -- generate \
  --library android/app/src/main/jniLibs/arm64-v8a/libandroid_ffi.so \
  --language kotlin \
  --out-dir android/app/src/main/java

# 4. Model Whisper ke assets (sekali saja; 182 MB ikut ke APK)
mkdir -p android/app/src/main/assets/models
curl -L -o android/app/src/main/assets/models/ggml-small-q5_1.bin \
  https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin

# 5. APK release (signed)
cd android
export JAVA_HOME=C:/b/tools/jdk17
C:/b/tools/gradle-8.9/bin/gradle.bat assembleRelease --no-daemon
# → app/build/outputs/apk/release/app-release.apk  (~243 MB)

# 6. Verifikasi tanda tangan
"$LOCALAPPDATA/Android/Sdk/build-tools/36.0.0/apksigner.bat" verify \
  app/build/outputs/apk/release/app-release.apk && echo SIGN_OK
```

Catatan build:
- `assets/models/*.bin` **tidak boleh dikompres** (`androidResources { noCompress += listOf("bin") }`)
  agar ekstraksi ke `filesDir/models` cepat dan tidak memakan RAM.
- `abiFilters` = `arm64-v8a`, `x86_64` — harus sama dengan ABI hasil `cargo ndk`.
- Keystore release: `android/app/my-release-key.jks` (kredensial ada di `app/build.gradle.kts`;
  **ganti sebelum rilis publik**).
- `libc++_shared.so` harus ada di setiap folder ABI (dipakai `whisper-rs`).

## Pemakaian di Perangkat

1. Install `app-release.apk` (aktifkan "Install unknown apps").
2. Buka app → **Beri Izin Audio & Notifikasi** (RECORD_AUDIO + POST_NOTIFICATIONS).
3. **Beri Izin Overlay** (SYSTEM_ALERT_WINDOW).
4. Pilih **bahasa audio** (`Auto Detect` untuk campuran) dan **bahasa tujuan**.
5. (Opsional) tekan **Tes Terjemahan** — hasilnya menampilkan mesin yang dipakai per baris
   (`ML Kit`, `Online`, atau ❌ gagal). Ini cara tercepat memastikan jalur terjemahan hidup.
6. Tekan **Start** → pilih **seluruh layar / satu aplikasi** di dialog MediaProjection.
7. Subtitle muncul melayang: baris besar = terjemahan, baris kecil abu-abu = teks asli.

### Batasan loopback Android

- Audio **DRM** (Netflix, Spotify premium, sebagian YouTube berlisensi) tidak bisa ditangkap.
- Panggilan suara (WhatsApp/Telegram call) umumnya diblokir sistem.
- Beberapa OEM mematikan `AudioPlaybackCapture` — jika subtitle kosong tapi status READY,
  coba pilih "Entire screen" dan pastikan volume media tidak mute.

## Aplikasi Desktop (Windows)

Overlay subtitle transparan yang menempel di atas jendela lain (game, Zoom, browser),
menangkap **audio sistem** (WASAPI loopback) atau mikrofon.

```bash
cargo run -p desktop-win --release
```

Build default sudah memuat `whisper` (STT nyata) + `online-translate` (terjemahan
daring), jadi aplikasi langsung menerjemahkan tanpa model CTranslate2.

### Opsi CLI

| Opsi | Nilai | Default | Keterangan |
| --- | --- | --- | --- |
| `--target` | `id\|en\|ja\|ko\|zh\|ar` | `id` | bahasa tujuan |
| `--source-lang` | `auto\|en\|zh\|ja\|ko` | `auto` | paksa bahasa audio (lebih akurat & cepat) |
| `--translator` | `auto\|local\|online\|mock` | `auto` | `auto` = model lokal bila ada → daring |
| `--model-dir` | path | `./models` | folder `ggml-*.bin`, `silero_vad_v5.onnx` |
| `--profile` | `ultrafast\|balanced\|high` | `balanced` | jumlah thread CPU |
| `--source` | `loopback\|mic` | `loopback` | sumber audio |
| `--selftest` | — | — | uji terjemahan 4 bahasa lalu keluar |
| `--dry-run` | — | — | cetak konfigurasi efektif lalu keluar |

### Kontrol overlay

- Tombol `ID EN JA KO ZH AR` → ganti bahasa tujuan (pipeline di-respawn).
- Tombol `Audio` (`Auto/EN/ZH/JA/KO`) → paksa bahasa audio; `Auto` untuk campuran.
- `Src Loopback|Mic`, `Click-through` (atau **F8**), `Pause` (audio tetap jalan, subtitle dibekukan).
- Baris besar = terjemahan, baris kecil abu-abu = teks asli.
- Status kanan bawah = backend nyata yang dipakai, mis. `loopback 48000 Hz · whisper+online`.
- `⚠ Terjemahan gagal` muncul bila semua penyedia gagal — teks asli **tidak pernah**
  ditampilkan seolah-olah terjemahan. `⚠ Backend mock aktif` muncul bila build tanpa
  `whisper`/`online-translate`.

### Verifikasi tanpa jendela

```bash
cargo run -p desktop-win --release -- --dry-run    # target/source/translator/backend audio
cargo run -p desktop-win --release -- --selftest   # cetak backend + terjemahkan 4 bahasa
```

`--selftest` keluar dengan kode error bila **tidak ada** terjemahan yang berhasil.

## Mesin Terjemahan

`TranslatorHelper` mencoba berurutan sampai ada yang berhasil, lalu meng-cache hasilnya
(maks 400 entri) agar segmen berulang instan.

| Urutan | Mesin | Offline | Catatan |
| --- | --- | --- | --- |
| 1 | **ML Kit on-device** (`com.google.mlkit:translate`) | ✅ | model per bahasa diunduh sekali via Play Services |
| 2 | `translate.googleapis.com` (`client=gtx`) | ❌ | hasil terbaik, kadang dibatasi per-IP |
| 3 | `clients5.google.com` (`dict-chrome-ex`) | ❌ | cadangan ringan, stabil |
| 4 | `api.mymemory.translated.net` | ❌ | kuota harian per IP |
| 5 | `lingva.ml` | ❌ | sering diblokir Cloudflare → ditaruh paling akhir |

Label yang muncul di UI/overlay: `mlkit`, `online`, `cache`, `skip` (bahasa sumber = tujuan),
`none` (semua gagal → overlay menampilkan peringatan `⚠ Terjemahan gagal`).

**Desktop (Rust)** memakai rantai yang sama tanpa ML Kit: `create_translator` memilih
CTranslate2 lokal bila `models/translate/` lengkap (`tokenizer.json` valid), lalu
`OnlineTranslator` (gtx → clients5 → MyMemory), lalu mock. Label di `SubtitleEvent.translation_engine`:
`ct2rs`, `online`, `skip`, `error`, `mock`. Mode dipilih lewat `--translator`.

> Status uji endpoint (dari jaringan dev, zh/ja/ko/en → id): gtx ✅, clients5 ✅, MyMemory ✅,
> lingva ❌ (403 Cloudflare).

## Tuning Latensi

| Parameter | Nilai | Lokasi | Alasan |
| --- | --- | --- | --- |
| `silence_duration_ms` | 280 | `EngineConfig` | jeda lebih pendek → segmen cepat dikirim |
| `max_segment_ms` | 2200 | `EngineConfig` | batas atas bila pembicara tidak berhenti |
| `pre_roll_ms` | 180 | `EngineConfig` | konteks awal tanpa menambah delay |
| `set_audio_ctx(256)` | — | `stt/mod.rs` | encoder Whisper default mem-pad 30 detik |
| reuse `WhisperState` | — | `stt/mod.rs` | hindari `create_state` tiap segmen |
| `POLL_INTERVAL_MS` | 60 | `AudioCaptureService` | poller subtitle |

## Troubleshooting

| Gejala | Penyebab & solusi |
| --- | --- |
| Subtitle menampilkan bahasa asli | Lihat label mesin di halaman utama. `none` = semua mesin gagal (internet/Play Services); tekan **Tes Terjemahan**. |
| Label `skip` | Whisper mendeteksi bahasa sumber = bahasa tujuan. Pilih bahasa audio manual; teks beraksara CJK/Hangul/Arab tetap dipaksa diterjemahkan. |
| Status siap tapi tidak ada subtitle | Audio tidak tertangkap (DRM/panggilan) atau volume 0. Coba "Entire screen". |
| "Terjemahan offline" tidak muncul | Model ML Kit belum terunduh; butuh Play Services + internet sekali saja. |
| Build Gradle gagal di `stripDebugSymbols` | Pastikan `.so` hasil `cargo ndk` ada untuk **semua** ABI di `abiFilters`. |
| APK 240 MB | Normal: 182 MB model Whisper + dua ABI `.so`. Pakai `ggml-base-q5_1` (~57 MB) bila ingin jauh lebih kecil & cepat. |
| Overlay Windows `⚠ Backend mock aktif` | Build tanpa fitur: pakai `cargo run -p desktop-win --release` (default `whisper` + `online-translate`). |
| Overlay Windows `⚠ Terjemahan gagal` | Semua penyedia daring gagal (offline/blokir) dan model lokal tidak ada. Jalankan `--selftest` untuk melihat penyebab per penyedia. |
| Overlay Windows tidak ada audio | `loopback` butuh perangkat output aktif; coba `--source mic` atau cek volume sistem. |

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

    // Kirim audio 48 kHz stereo (mis. WASAPI loopback) — non-blocking.
    // pipeline.push_samples(&samples, 48_000, 2);

    while let Some(ev) = pipeline.poll_subtitle() {
        println!("[{}] {} → {}", ev.detected_lang, ev.original_text, ev.translated_text);
    }

    pipeline.shutdown();
    Ok(())
}
```

## Arsitektur Singkat

- **Lock-free audio path** — `ring_pipe.rs` membungkus `ringbuf::HeapRb<f32>` (SPSC), callback
  audio tidak pernah memblokir.
- **Resampling** — `rubato::FftFixedInOut` → **16 kHz mono**.
- **VAD & endpointing** — frame 512 sampel (32 ms @ 16 kHz); segmen dikirim saat jeda
  ≥ `silence_duration_ms` atau durasi ≥ `max_segment_ms`.
- **Bounded channel (4) dengan drop-oldest** — hasil selalu near-realtime, tidak menumpuk.
- **Bypass terjemahan** — `source_lang == target_lang` → `is_skipped_translation = true`
  (kecuali aksara teks jelas bukan Latin saat target `id`/`en`).
- **Terjemahan** — di Android dilakukan `TranslatorHelper` (Kotlin, ML Kit on-device);
  di desktop dilakukan worker Rust (`core-engine::translate`) memakai CTranslate2 lokal
  atau `OnlineTranslator`. Keduanya melaporkan mesin yang benar-benar dipakai.

## Lisensi

MIT / Apache-2.0. Model yang dipakai berlisensi terbuka (Whisper MIT, ML Kit model gratis
untuk penggunaan on-device).
