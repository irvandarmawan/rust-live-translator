package com.livetranslator

/**
 * Kontrak intent/broadcast antar komponen (Activity ↔ Service).
 *
 * Dikumpulkan di satu tempat agar tidak ada string key yang "salah ketik".
 */
object IntentKeys {

    // -------------------------------------------------------------------------
    // AudioCaptureService
    // -------------------------------------------------------------------------
    /** Extra: kode bahasa sumber audio (`"auto"`, `"zh"`, `"ja"`, `"ko"`, `"en"`). */
    const val EXTRA_SOURCE_LANG = "extra_source_lang"

    /** Extra: kode bahasa tujuan (`"id"`, `"en"`, …). */
    const val EXTRA_TARGET_LANG = "extra_target_lang"

    /** Action untuk menghentikan service dari Activity. */
    const val ACTION_STOP = "com.livetranslator.action.STOP"

    // -------------------------------------------------------------------------
    // Notifikasi foreground
    // -------------------------------------------------------------------------
    const val NOTIF_CHANNEL_ID = "live_translator_capture"
    const val NOTIF_ID_CAPTURE = 1001

    // -------------------------------------------------------------------------
    // Broadcast (from AudioCaptureService → SubtitleOverlayService)
    // -------------------------------------------------------------------------
    /** Action broadcast membawa subtitle terbaru. */
    const val ACTION_SUBTITLE = "com.livetranslator.action.SUBTITLE"
    /** Action broadcast menandakan capture dimulai & sedang menyiapkan model/engine. */
    const val ACTION_CAPTURE_STARTING = "com.livetranslator.action.CAPTURE_STARTING"
    /** Action broadcast menandakan engine + AudioRecord aktif dan siap digunakan. */
    const val ACTION_CAPTURE_READY = "com.livetranslator.action.CAPTURE_READY"
    /** Action broadcast menandakan engine/penangkapan berhenti → sembunyikan overlay. */
    const val ACTION_CAPTURE_STOPPED = "com.livetranslator.action.CAPTURE_STOPPED"
    /** Extra: pesan status/progress startup. */
    const val EXTRA_STATUS_MESSAGE = "extra_status_message"

    /** Extra: nama mesin terjemahan yang dipakai (`mlkit`, `online`, `none`, …). */
    const val EXTRA_TRANSLATION_ENGINE = "extra_translation_engine"

    /** Extra: alasan kegagalan terjemahan (bila ada). */
    const val EXTRA_TRANSLATION_ERROR = "extra_translation_error"
    /** Action broadcast membawa pesan error agar Activity bisa menampilkannya. */
    const val ACTION_ERROR = "com.livetranslator.action.ERROR"
    /** Extra: pesan error yang bisa dibaca pengguna. */
    const val EXTRA_ERROR = "extra_error"

    /** Extra: teks asli (bahasa sumber). */
    const val EXTRA_ORIGINAL = "extra_original"
    /** Extra: teks terjemahan (bahasa tujuan). */
    const val EXTRA_TRANSLATED = "extra_translated"
    /** Extra: kode bahasa sumber hasil deteksi otomatis. */
    const val EXTRA_DETECTED_LANG = "extra_detected_lang"
    /** Extra: kode bahasa tujuan. */
    const val EXTRA_DISPLAY_TARGET = "extra_display_target"
}
