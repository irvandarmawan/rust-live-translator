@echo off
REM ============================================================
REM  Overlay penerjemah subtitle - Windows
REM  Jalankan dari mana saja (dobel-klik juga bisa).
REM  Argumen tambahan diteruskan, mis:
REM    run-windows.bat --selftest
REM    run-windows.bat --target en --source mic
REM
REM  Konfigurasi cepat (latensi rendah):
REM    --profile ultrafast        -> 8 thread CPU (sweet spot Whisper ~4.4s/segmen)
REM    --cpu-threads 8            -> override default profil (penting: profil lebih dulu)
REM    --source-lang zh           -> skip deteksi bahasa Whisper (untuk audio China)
REM    --translator online        -> terjemahan daring (lokal tokenizer rusak)
REM    --silence-duration-ms 200  -> potong segmen lebih awal
REM    --max-segment-ms 1200      -> paksa cut di 1.2 detik
REM    --pre-roll-ms 150          -> kurang audio di depannya
REM ============================================================
setlocal
cd /d "%~dp0"

set MODEL_DIR="C:\Users\i2v4n\Documents\rust-live-translator\Models"

if exist "target\release\desktop-win.exe" (
  "target\release\desktop-win.exe" ^
    --profile ultrafast ^
    --cpu-threads 8 ^
    --source-lang zh ^
    --translator online ^
    --model-dir %MODEL_DIR% ^
    --silence-duration-ms 200 ^
    --max-segment-ms 1200 ^
    --pre-roll-ms 150 ^
    %*
) else (
  echo Binary release belum ada - membangun dulu, mohon tunggu...
  cargo run -p desktop-win --release -- ^
    --profile ultrafast ^
    --cpu-threads 8 ^
    --source-lang zh ^
    --translator online ^
    --model-dir %MODEL_DIR% ^
    --silence-duration-ms 200 ^
    --max-segment-ms 1200 ^
    --pre-roll-ms 150 ^
    %*
)
