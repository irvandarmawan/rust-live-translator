# 02. Tech Stack & Pilihan Model AI (Ringan, Cepat, Gratis)

Seluruh komponen di bawah bersifat **open-source, 100% offline, dan gratis tanpa langganan**. Karena tidak memakai Cloud API, pemilihan model difokuskan pada **kuantisasi `int8` / `q5`** untuk kecepatan maksimal.

---

## 1. Voice Activity Detection (VAD)
- **Model:** **Silero VAD v5** (`silero_vad.onnx`)
- **Ukuran:** **~1.8 MB**
- **Kecepatan:** `< 1 ms` per frame audio (32ms) di CPU.
- **Crate:** `ort` (ONNX Runtime).

---

## 2. Speech-to-Text (STT) Multibahasa

Ada 2 pilihan engine yang bisa diganti lewat *trait* di `core-engine`:

### Opsi A: `sherpa-rs` + **SenseVoice-Small (int8)** — *Tercepat untuk CPU & Android*
- **Ukuran Model:** ~230 MB (`int8` ONNX).
- **Kecepatan:** **5x – 15x lebih cepat dari Whisper** di CPU (bisa memproses 3 detik audio dalam **~70–150 ms** di HP modern / CPU PC).
- **Bahasa:** Mendukung deteksi bahasa otomatis untuk Inggris, Mandarin, Jepang, Korea, Kanton, serta pengenalan emosi/event audio.
- **Cocok untuk:** Android dan laptop tanpa GPU dedicated.

### Opsi B: `whisper-rs` (`whisper.cpp`) — *Cakupan ~99 Bahasa (Termasuk Indonesia, Arab, Eropa)*
- **Windows (dengan GPU Vulkan/CUDA):**
  - `ggml-large-v3-turbo-q5_0.bin` (~570 MB) → sangat cepat di GPU (~150–300 ms per segmen) dengan akurasi mendekati model `large`.
  - atau `ggml-small-q5_1.bin` (~190 MB) → jauh lebih ringan jika VRAM terbatas.
- **Android / CPU Saja:**
  - `ggml-base-q5_1.bin` (~60 MB) atau `ggml-tiny-q5_1.bin` (~31 MB) → sangat ringan dan cepat di CPU ARM64 HP.

---

## 3. Terjemahan Multibahasa (Teks → Teks)

Semua dijalankan lewat **`ct2rs` (CTranslate2)** dengan kuantisasi **`int8`** (sangat cepat di CPU):

### Opsi A: **NLLB-200 Distilled 600M (`int8`)** — *Semua Bahasa Sekaligus*
- **Ukuran:** ~600 MB RAM.
- **Kecepatan:** **~50–150 ms per kalimat** di CPU modern.
- **Cakupan:** **200 bahasa** (*many-to-many*: Inggris, Jepang, Korea, Mandarin, Arab, Indonesia, Jawa, Sunda, dll.) dalam 1 file model.

### Opsi B: **OPUS-MT / Bergamot (`int8`)** — *Ultra-Ringan untuk Android*
- **Ukuran:** **~40 – 80 MB** per pasang bahasa (misal `en-id`, `ja-en`).
- **Kecepatan:** **~10 – 30 ms per kalimat** (hampir instan di HP!).
- **Strategi Cerdas:** Di Android, muat model OPUS-MT secara dinamis sesuai bahasa yang sedang dipakai pengguna (bisa pakai bahasa Inggris sebagai jembatan jika pasangan langsung tidak tersedia), sehingga total RAM aplikasi tetap di bawah **300–450 MB**.

---

## 4. Ringkasan Estimasi Resource (Profil Rekomendasi)

| Target Perangkat | Kombinasi Model | Total RAM | Estimasi Latensi |
|---|---|---|---|
| **Android (Ultra-Light)** | Silero VAD + Whisper `base-q5` / SenseVoice + OPUS-MT `int8` | **~250 – 450 MB** | **~350 – 750 ms** |
| **Windows (CPU Only)** | Silero VAD + SenseVoice / Whisper `small-q5` + NLLB-600M `int8` | **~850 MB** | **~500 – 900 ms** |
| **Windows (GPU Vulkan)** | Silero VAD + Whisper `large-v3-turbo-q5` + NLLB-600M `int8` | **~1.2 GB** | **~400 – 700 ms** |

---

## 5. Template `crates/core-engine/Cargo.toml` (Zero Network)

```toml
[package]
name = "core-engine"
version = "0.1.0"
edition = "2021"

[dependencies]
crossbeam-channel = "0.5"
ringbuf = "0.4"
anyhow = "1"
thiserror = "2"

# Resampling & VAD Lokal
rubato = "0.15"
ort = "2.0.0-rc.9"

# STT Lokal (pilih salah satu atau aktifkan keduanya via feature flag)
whisper-rs = { version = "0.13", optional = true }
sherpa-rs = { version = "0.6", optional = true }

# Translator Lokal (CTranslate2 int8)
ct2rs = "0.9"

[features]
default = ["whisper"]
whisper = ["dep:whisper-rs"]
whisper-vulkan = ["whisper", "whisper-rs/vulkan"]
sensevoice = ["dep:sherpa-rs"]
```
*(Perhatikan: tidak ada `tokio`, `reqwest`, atau `openssl` di `core-engine`, membuat ukuran binary jauh lebih kecil dan waktu compile jauh lebih cepat).*
