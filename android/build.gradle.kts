// =============================================================================
// Live Translator — Root Build Script
// -----------------------------------------------------------------------------
// Mendeklarasikan plugin di level root dengan `apply false`: versi plugin
// dipin di sini, lalu modul `:app` yang menerapkannya. Dengan cara ini proyek
// tidak butuh file `libs.versions.toml` tambahan.
// =============================================================================

plugins {
    id("com.android.application") version "8.5.2" apply false
    id("org.jetbrains.kotlin.android") version "1.9.24" apply false
}
