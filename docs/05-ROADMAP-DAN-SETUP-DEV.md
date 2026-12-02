# 05. Setup Environment & Roadmap Pengembangan

Panduan menyiapkan *toolchain* dan langkah pengerjaan bertahap agar prototipe cepat jalan dan terukur kecepatannya.

---

## 1. Persiapan Toolchain

### A. Windows Host
1. **Rustup (MSVC):**
   - Pasang Rust dengan target default `x86_64-pc-windows-msvc`.
2. **Visual Studio Build Tools:**
   - Pilih workload **"Desktop development with C++"** (wajib untuk meng-compile `whisper-rs`, `ct2rs`, dan `ort`).
3. **CMake & LLVM/Clang:**
   - Dibutuhkan oleh `bindgen` dan build sistem C++. Pastikan `cmake` dan `LIBCLANG_PATH` ada di Path/Env Windows.
4. **Vulkan SDK (untuk akselerasi GPU Windows):**
   - Pasang LunarG Vulkan SDK agar `whisper-rs` bisa jalan di GPU NVIDIA/AMD/Intel.

### B. Target Android (dari Windows atau Linux)
1. **Android Studio + Android NDK (r26 / r27):**
   - Set environment variable `ANDROID_NDK_HOME`.
2. **Target & CLI Build:**
   ```bash
   rustup target add aarch64-linux-android
   cargo install cargo-ndk
   ```

---

## 2. Menyiapkan Model Lokal (100% Gratis & Open-Source)

Siapkan folder `models/` di root proyek:
1. **VAD:** Unduh `silero_vad.onnx` (~1.8 MB) dari repositori resmi Silero VAD.
2. **STT:**
   - Untuk Windows (GPU): `ggml-large-v3-turbo-q5_0.bin` atau `ggml-small-q5_1.bin` dari Hugging Face (`ggerganov/whisper.cpp`).
   - Untuk Android / CPU ringan: `ggml-base-q5_1.bin` (~60 MB) atau model `SenseVoice-Small int8` dari repositori `sherpa-onnx`.
3. **Translator:**
   - Unduh model `NLLB-200-distilled-600M` versi CTranslate2 `int8` (~600 MB), atau model `OPUS-MT` yang sudah dikonversi ke CTranslate2 `int8` (~50 MB/bahasa).

---

## 3. Roadmap Pengerjaan Bertahap

### Fase 1: Prototype Audio + VAD + STT di Windows CLI (2 Hari)
- Buat Cargo Workspace (`core-engine` + `desktop-win`).
- Implementasi tangkap audio sistem (`cpal` WASAPI Loopback) + `rubato` (16kHz mono).
- Pasang Silero VAD (`ort`) dengan *pre-roll* 250ms & *endpointing* 400ms.
- Hubungkan ke `whisper-rs` / `sherpa-rs` dan cetak hasil transkrip ke terminal.
- **Target uji:** Putar video YouTube bahasa Inggris/Jepang; teks muncul di terminal dalam `< 1 detik` setelah kalimat selesai.

### Fase 2: Mesin Terjemahan Multibahasa Lokal (2 Hari)
- Integrasikan `ct2rs` (NLLB-200 `int8` / OPUS-MT `int8`) di `core-engine`.
- Tambahkan deteksi bahasa otomatis dari hasil STT → lewati penerjemah jika bahasa sumber == bahasa target.
- **Target uji:** Total waktu dari suara berakhir hingga terjemahan muncul di terminal `< 1.2 detik`.

### Fase 3: Floating Overlay Windows (`egui`) (2 Hari)
- Buat jendela transparan `eframe` (*always-on-top*, *reactive repaint*).
- Tambahkan tombol/hotkey *click-through* (`Ctrl + Shift + L`), pengatur ukuran font, dan pemilih bahasa target.
- **Target uji:** Nyaman dipakai menonton film/video dengan pemakaian CPU idle `< 2%`.

### Fase 4: Porting ke Android (`uniffi` + `cargo-ndk`) (4–5 Hari)
- Bungkus `core-engine` ke crate `android-ffi` memakai `uniffi`.
- Compile `libandroid_ffi.so` untuk `arm64-v8a`.
- Buat aplikasi Kotlin minimal: izin `MediaProjection` + `AudioPlaybackCapture` + overlay `SYSTEM_ALERT_WINDOW`.
- **Target uji:** Uji di HP Android dengan profil model ringan (`base-q5` / `SenseVoice` + `OPUS-MT int8`), pantau suhu & RAM (`< 500 MB`).

### Fase 5: Optimasi Akhir
- Tambahkan *transcript history* dan ekspor ke `.srt` / `.txt`.
- Tambahkan preset konfigurasi otomatis berdasarkan hardware (Deteksi GPU Vulkan di Windows, atau kapasitas RAM di Android).
