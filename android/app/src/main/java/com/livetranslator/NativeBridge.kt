package com.livetranslator

import android.util.Log
import uniffi.android_ffi.FfiException
import uniffi.android_ffi.FfiSubtitle
import uniffi.android_ffi.initEngine
import uniffi.android_ffi.pollSubtitle
import uniffi.android_ffi.pushAudioPcm
import uniffi.android_ffi.shutdownEngine

/**
 * Wrapper tipis di atas binding UniFFI dari crate `crates/android-ffi`.
 *
 * ===========================================================================
 * CARA MEN-GENERATE BINDING (sekali saja, sebelum build pertama)
 * ===========================================================================
 *
 * Binding Kotlin **tidak** ikut di-commit; ia di-generate oleh `uniffi-bindgen`
 * dari `.so`/library hasil build Rust. Ikuti langkah berikut:
 *
 * 1. Build library native untuk tiap ABI ke folder `jniLibs`:
 *
 *    ```bash
 *    export ANDROID_NDK_HOME=$HOME/Android/Sdk/ndk/26.1.10909125
 *    cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 \
 *      -o android/app/src/main/jniLibs \
 *      build --release -p android-ffi
 *    ```
 *
 * 2. Generate binding Kotlin dari `.so` (UniFFI 0.28):
 *
 *    ```bash
 *    cargo install uniffi-bindgen --version 0.28.3
 *    uniffi-bindgen generate \
 *      --library android/app/src/main/jniLibs/arm64-v8a/libandroid_ffi.so \
 *      --language kotlin \
 *      --out-dir android/app/src/main/java
 *    ```
 *
 *    Hasilnya: `android/app/src/main/java/uniffi/android_ffi/android_ffi.kt`
 *    yang berisi paket `uniffi.android_ffi` (fungsi `initEngine`, `pushAudioPcm`,
 *    `pollSubtitle`, `shutdownEngine`, record `FfiSubtitle`, error `FfiException`).
 *
 * 3. (Opsional) salin `.so` juga ke `src/main/jniLibs/x86_64` untuk emulator.
 *
 * Setelah langkah 2, file ini langsung bisa di-compile di Android Studio.
 * Selama binding belum ada, proyek tetap "terbaca": cukup komentari `import`
 * di atas dan aktifkan fallback [NativeBridge.isAvailable] = `false`.
 */
object NativeBridge {

    private const val TAG = "NativeBridge"

    /**
     * `true` bila binding UniFFI berhasil dimuat.
     *
     * Saat binding belum di-generate, `NoClassDefFoundError` akan dilempar pada
     * pemanggilan pertama; kita tangkap agar UI tetap bisa tampil (tombol
     * ditonjolkan sebagai "tidak tersedia").
     */
    var loadError: String? = null
        private set

    val isAvailable: Boolean by lazy {
        try {
            runCatching { System.loadLibrary("c++_shared") }
            // Memicu pemuatan library + simbol UniFFI secara lazy.
            pollSubtitle()
            true
        } catch (t: Throwable) {
            loadError = "${t.javaClass.simpleName}: ${t.message}"
            Log.w(TAG, "Binding UniFFI belum tersedia: $loadError", t)
            false
        }
    }

    /**
     * Inisialisasi engine offline.
     *
     * @param modelDir folder model lokal (mis. `context.filesDir/models`).
     * @param targetLang kode bahasa tujuan ISO-639-1 (`"id"`, `"en"`, …).
     * @param sourceLang kode bahasa audio sumber (`"zh"`, `"ja"`, `"ko"`, `"en"`, atau `"auto"`).
     * @param cpuThreads `0` = pakai default profil `balanced` dari engine.
     * @throws FfiException bila engine gagal dibuat.
     */
    fun init(
        modelDir: String,
        targetLang: String,
        sourceLang: String = "auto",
        cpuThreads: Int = 0,
    ) {
        try {
            initEngine(modelDir, targetLang, sourceLang, cpuThreads.toUInt())
        } catch (e: FfiException) {
            Log.e(TAG, "initEngine gagal: ${e.message}", e)
            throw e
        }
    }

    /**
     * Kirim PCM 16-bit interleaved ke pipeline.
     *
     * Non-blocking; bila engine belum siap sampel dibuang diam-diam (aman untuk
     * callback audio real-time).
     *
     * Catatan: UniFFI memetakan `Vec<i16>` Rust menjadi `List<Short>` Kotlin,
     * jadi `ShortArray` di sini dikonversi ke `List<Short>` sebelum dipanggil.
     *
     * @param pcm `ShortArray` sampel `i16` interleaved.
     * @param sampleRate laju sampel sumber (Hz), mis. `16000`.
     * @param channels jumlah kanal (1 = mono).
     */
    fun pushPcm(pcm: ShortArray, sampleRate: Int = 16_000, channels: Int = 1) {
        // `push_audio_pcm` tidak pernah melempar; tetap dibungkus untuk keamanan
        // agar satu error tak mematikan thread audio.
        runCatching {
            pushAudioPcm(pcm.toList(), sampleRate.toUInt(), channels.toUShort())
        }.onFailure { Log.w(TAG, "pushAudioPcm error: ${it.message}") }
    }

    /** Ambil satu subtitle siap tampil, atau `null` bila belum ada. Non-blocking. */
    fun poll(): FfiSubtitle? =
        runCatching { pollSubtitle() }
            .onFailure { Log.w(TAG, "pollSubtitle error: ${it.message}") }
            .getOrNull()

    /** Matikan engine & join worker. Aman dipanggil berulang. */
    fun shutdown() {
        runCatching { shutdownEngine() }
            .onFailure { Log.w(TAG, "shutdownEngine error: ${it.message}") }
    }
}
