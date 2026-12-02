# 03. Panduan Implementasi Windows

Di Windows (`x86_64-pc-windows-msvc`), seluruh aplikasi—mulai dari tangkap audio sistem, AI offline, hingga overlay transparan—berjalan dalam satu aplikasi Rust native yang sangat ringan.

---

## 1. Menangkap Audio Sistem (WASAPI Loopback)

Dengan crate `cpal`, Windows mendukung perekaman suara internal (YouTube, film, meeting, game) tanpa driver virtual tambahan seperti VB-Cable:

1. Ambil `host = cpal::default_host()`.
2. Untuk suara sistem:
   - Panggil `host.default_output_device()`.
   - Buka stream menggunakan `device.build_input_stream(...)` — pada backend WASAPI Windows, membuka *input stream* dari *output device* otomatis mengaktifkan **WASAPI Loopback**.
3. Untuk mikrofon:
   - Gunakan `host.default_input_device()`.
4. Di dalam callback audio:
   - Konversi sampel ke `f32` dan *downmix* stereo ke mono (`(L + R) * 0.5`).
   - Kirim ke `ringbuf` (bebas alokasi memori dan bebas lock).
5. Thread *resampler* (`rubato`) mengubah audio `48kHz` / `44.1kHz` menjadi **`16kHz` mono** sebelum masuk ke Silero VAD.

---

## 2. Akselerasi GPU Offline di Windows

Untuk menjaga beban CPU tetap rendah dan kecepatan tinggi:
- **Gunakan backend Vulkan (`whisper-rs` fitur `vulkan`):**
  - Bekerja otomatis di GPU **NVIDIA**, **AMD**, maupun **iGPU Intel** tanpa wajib menginstal CUDA Toolkit.
- **CPU Threading (`ct2rs` & `ort`):**
  - Atur jumlah thread inferensi CPU secukupnya (misal `4` thread untuk NLLB-200 dan `1` thread untuk Silero VAD) agar tidak mengganggu performa aplikasi/game yang sedang berjalan di latar belakang.

---

## 3. Floating Overlay Transparan (`eframe` / `egui`)

Gunakan `eframe` untuk merender kotak subtitle mengambang dengan penggunaan CPU/GPU sangat kecil (hanya *repaint* saat teks berubah):

```rust
let options = eframe::NativeOptions {
    viewport: egui::ViewportBuilder::default()
        .with_decorations(false)        // Tanpa titlebar & border
        .with_transparent(true)         // Latar belakang transparan penuh
        .with_always_on_top()           // Selalu di atas video/game
        .with_inner_size([920.0, 150.0]),
    ..Default::default()
};
```

### Fitur Kenyamanan Pengguna:
1. **Click-Through Mode (`MousePassthrough`):**
   - Panggil `ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(is_locked))`.
   - Saat terkunci, klik mouse tembus ke aplikasi di bawah subtitle.
   - Sediakan **Global Hotkey** (crate `global-hotkey`, misal `Ctrl + Shift + L`) untuk mengunci/membuka kunci posisi kotak subtitle.
2. **Reactive Repaint:**
   - Jangan me-render 60 FPS terus-menerus jika teks tidak berubah! Panggil `ctx.request_repaint()` hanya ketika channel menerima teks terjemahan baru atau saat timer *auto-fade* berjalan. Ini menjaga pemakaian GPU overlay mendekati `0%`.

---

## 4. Build & Struktur Distribusi Portable

```bash
# Build dengan dukungan GPU Vulkan
cargo build --release -p desktop-win --features core-engine/whisper-vulkan
```

Hasil akhirnya dapat dikemas menjadi folder portable (tanpa installer):
```text
RustLiveTranslator-Win/
├── desktop-win.exe
├── onnxruntime.dll
└── models/
    ├── silero_vad.onnx         (~1.8 MB)
    ├── ggml-small-q5_1.bin     (~190 MB)
    └── nllb-200-600m-int8/     (~600 MB)
```
