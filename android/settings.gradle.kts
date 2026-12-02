// =============================================================================
// Live Translator — Gradle Settings
// -----------------------------------------------------------------------------
// Proyek Android untuk membungkus crate `crates/android-ffi` (UniFFI/Kotlin).
// 100% offline: tidak ada dependency jaringan — hanya library lokal.
// =============================================================================

pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "LiveTranslator"
include(":app")
