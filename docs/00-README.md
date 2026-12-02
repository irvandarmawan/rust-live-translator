# Rust Live Translator — 100% Offline, Gratis, Ringan & Cepat

Dokumentasi arsitektur proyek **penerjemah audio ke teks secara realtime** berbasis **Rust** dengan *subtitle overlay* mengambang di layar untuk **Windows** dan **Android** — berjalan **100% lokal (offline)** tanpa internet, tanpa API key, dan tanpa biaya langganan.

---

## Ringkasan Proyek

| Aspek | Detail |
|---|---|
| **Tujuan** | Menangkap audio sistem (video/meeting/game) atau mikrofon, mengubah suara menjadi teks (*STT*), menerjemahkan secara multibahasa, dan menampilkannya sebagai *live subtitle* transparan di layar. |
| **Biaya & Privasi** | **100% Gratis & Offline.** Semua model AI berjalan lokal di perangkat; audio tidak pernah dikirim ke server mana pun. |
| **Bahasa Utama** | **Rust** (Core Engine & Windows App) + **Kotlin** (Wrapper Audio/Overlay Android via UniFFI). |
| **Target Platform** | Windows 10/11 (`x86_64`) & Android 10+ (`aarch64-linux-android`). |
| **Fokus Performa** | Model AI terkuantisasi (`int8` / `q5`), *zero-copy ring buffer*, VAD ringan (< 2 MB), dan latensi rendah. |

---

## Fitur Utama

1. **100% Offline & Tanpa Batas Kuota:**
   - Tidak butuh koneksi internet, tidak ada *rate limit*, dan tidak ada biaya langganan.
2. **Dual Audio Source:**
   - **System Audio Loopback:** Menangkap suara langsung dari aplikasi lain (YouTube, film/anime, Zoom, game).
   - **Microphone Input:** Menangkap suara percakapan langsung.
3. **Multibahasa Otomatis (*Auto-Detect*):**
   - Mendeteksi bahasa pembicara otomatis dan menerjemahkan ke bahasa target pilihan pengguna.
4. **Profil Performa Adaptif (Ringan & Cepat):**
   - **Profil Ultra-Fast (HP Android / PC tanpa GPU):** Memakai model terkuantisasi kecil (`SenseVoice` / `Whisper tiny/base q5_1` + `OPUS-MT` atau `NLLB int8`).
   - **Profil High-Accuracy (PC dengan GPU Vulkan):** Memakai `Whisper large-v3-turbo q5_0` + `NLLB-200 600M int8`.
5. **Realtime Floating Overlay:**
   - Jendela transparan *always-on-top*, mendukung mode *click-through* agar klik mouse tembus ke video/game di bawahnya.

---

## Daftar Isi Dokumentasi

1. **[01-ARSITEKTUR-DAN-PIPELINE.md](./01-ARSITEKTUR-DAN-PIPELINE.md)**
   Struktur Cargo Workspace, pipeline paralel 100% lokal, *lock-free ring buffer*, *memory mapping*, dan strategi menekan latensi.
2. **[02-TECH-STACK-DAN-MODEL-AI.md](./02-TECH-STACK-DAN-MODEL-AI.md)**
   Kombinasi model AI paling ringan dan cepat (Silero VAD, SenseVoice, Whisper `q5`, NLLB-200 `int8`, OPUS-MT), perbandingan RAM/kecepatan, dan `Cargo.toml` bebas library jaringan.
3. **[03-IMPLEMENTASI-WINDOWS.md](./03-IMPLEMENTASI-WINDOWS.md)**
   WASAPI Loopback (`cpal`), akselerasi GPU Vulkan, dan *transparent click-through overlay* dengan `eframe`/`egui`.
4. **[04-IMPLEMENTASI-ANDROID.md](./04-IMPLEMENTASI-ANDROID.md)**
   Integrasi Kotlin ↔ Rust (`uniffi` + `cargo-ndk`), `AudioPlaybackCapture`, overlay `SYSTEM_ALERT_WINDOW`, serta trik hemat RAM & baterai untuk AI lokal di HP.
5. **[05-ROADMAP-DAN-SETUP-DEV.md](./05-ROADMAP-DAN-SETUP-DEV.md)**
   Setup *toolchain* offline, cara menyiapkan/mengunduh model terkuantisasi, dan roadmap kerja bertahap.
