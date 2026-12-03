@echo off
REM ============================================================
REM  Overlay penerjemah subtitle - Windows
REM  Jalankan dari mana saja (dobel-klik juga bisa).
REM  Argumen tambahan diteruskan, mis:
REM    run-windows.bat --selftest
REM    run-windows.bat --target en --source mic
REM ============================================================
setlocal
cd /d "%~dp0"

if exist "target\release\desktop-win.exe" (
  "target\release\desktop-win.exe" %*
) else (
  echo Binary release belum ada - membangun dulu, mohon tunggu...
  cargo run -p desktop-win --release -- %*
)
