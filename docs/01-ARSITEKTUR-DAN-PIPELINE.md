# 01. Arsitektur Sistem & Pipeline Offline Berlatensi Rendah

Karena seluruh proses berjalan **100% di perangkat lokal**, arsitektur dirancang agar **hemat RAM, minim alokasi memori, dan zero-network** (tidak ada HTTP client, WebSocket, atau TLS).

---

## 1. Struktur Cargo Workspace

```text
rust-live-translator/
├── Cargo.toml                  # Workspace root
├── crates/
│   ├── core-engine/            # Pipeline lokal: Resampler -> Silero VAD -> STT -> Translator
│   ├── desktop-win/            # Binary Windows (.exe): WASAPI loopback + egui overlay
│   └── android-ffi/            # Library cdylib (.so) + UniFFI binding untuk Kotlin
├── android/                    # Proyek Android Studio (Kotlin + ForegroundService + Overlay)
├── models/                     # Model lokal terkuantisasi (.onnx, .bin, ctranslate2 int8)
└── docs/                       # Dokumentasi proyek
```

---

## 2. Alur Pipeline Realtime (100% Lokal)

Semua tahap berjalan di *thread* terpisah yang dihubungkan *bounded channel* (`crossbeam_channel`):

```text
[1. Audio Source] (48kHz Stereo)
        │  (Lock-free Ring Buffer - zero allocation)
        ▼
[2. Resampler] (rubato -> 16kHz Mono f32)
        │  (Frame 32ms / 512 samples)
        ▼
[3. Silero VAD v5] (ort ONNX, < 1ms/frame)
        │
        ├── Hening ──► Simpan ke pre-roll 250ms, STT & Translator TIDUR (CPU ~1%)
        │
        └── Ada Suara ──► Kumpulkan segmen (maks 3.5 detik atau hingga jeda 400ms)
                                │
                                ▼
                    [4. Local STT] (SenseVoice / Whisper q5)
                                │  (Hasil: { text, detected_lang })
                                ▼
                    [5. Local Translator] (Skip jika detected_lang == target_lang)
                                │  (NLLB-200 int8 / OPUS-MT int8)
                                ▼
                    [6. Subtitle Overlay] (Tampil instan di layar)
```

---

## 3. Teknik Kunci Agar Ringan & Sangat Cepat

1. **Lock-Free Audio Ring Buffer (`ringbuf`):**
   - Thread penangkap audio OS tidak pernah melakukan alokasi heap atau menunggu *mutex* AI. Sampel langsung ditulis ke `ringbuf` statis.
2. **Thread Tidur Saat Hening (Zero Idle Waste):**
   - Model STT dan penerjemah **tidak pernah dipanggil** selama Silero VAD mendeteksi keheningan. Pemakaian CPU saat video diam atau jeda bicara hanya **1–2%**.
3. **Aggressive Smart Endpointing:**
   - Untuk subtitle realtime, jangan menunggu kalimat panjang.
   - Potong segmen saat ada jeda bicara **350–450 ms**, atau paksa potong pada batas **3.5 detik** bicara terus-menerus agar teks cepat muncul di layar.
4. **Memory Mapping (`mmap`) & Kuantisasi (`int8` / `q5`):**
   - `whisper.cpp` dan CTranslate2 mendukung pembacaan bobot model terkuantisasi (`q5_0` / `int8`), memangkas pemakaian RAM hingga **50–70%** dibanding model FP32/FP16 standar tanpa penurunan kualitas yang terasa.
5. **Bypass Penerjemah Otomatis:**
   - Jika `detected_lang == target_lang`, teks langsung dikirim ke UI tanpa melewati model penerjemah (`0 ms` overhead terjemahan).
6. **Backpressure Drop-Oldest:**
   - Channel antara VAD → STT → Translator dibatasi kapasitasnya (`2–4` item). Jika perangkat melambat sementara, segmen lama dibuang agar subtitle selalu sinkron dengan suara terkini.
