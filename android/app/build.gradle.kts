// =============================================================================
// Live Translator — Module :app
// -----------------------------------------------------------------------------
// Aplikasi pembungkus untuk engine offline di `crates/android-ffi`.
//
// Library native `libandroid_ffi.so` (dibangun via `cargo ndk`, lihat README)
// harus tersedia di `src/main/jniLibs/<abi>/`. JNA memuatnya secara otomatis
// lewat kode yang di-generate UniFFI.
// =============================================================================

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "com.livetranslator"
    compileSdk = 34

    signingConfigs {
        create("release") {
            storeFile = file("my-release-key.jks")
            storePassword = "mystorepass"
            keyAlias = "live_translator"
            keyPassword = "mystorepass"
        }
    }

    defaultConfig {
        // Keep only English resources to avoid missing locale files.
        resConfigs("en")
        applicationId = "com.livetranslator"
        minSdk = 29
        targetSdk = 34
        versionCode = 1
        versionName = "0.1.0"

        // Hanya ABI yang di-build oleh `cargo ndk` yang ikut terpaket.
        ndk {
            abiFilters += listOf("arm64-v8a", "x86_64")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.getByName("release")
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    // Jangan kompres library native (.so) — dibutuhkan JNA saat runtime.
    // Jangan kompres model Whisper (.bin) — agar cepat diekstrak & build cepat.
    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }

    androidResources {
        noCompress += listOf("bin")
    }
}

dependencies {
    val coroutinesVersion = "1.8.1"

    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.appcompat:appcompat:1.7.0")
    implementation("com.google.android.material:material:1.12.0")

    // JNA: dibutuhkan oleh binding UniFFI (mode `aar` agar .so JNA ikut terpaket).
    implementation("net.java.dev.jna:jna:5.14.0@aar")

    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:$coroutinesVersion")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-play-services:$coroutinesVersion")
    implementation("com.google.mlkit:translate:17.0.3")
}
