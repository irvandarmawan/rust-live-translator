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
    /** Action broadcast menandakan engine/penangkapan berhenti → sembunyikan overlay. */
    const val ACTION_CAPTURE_STOPPED = "com.livetranslator.action.CAPTURE_STOPPED"

    /** Extra: teks asli (bahasa sumber). */
    const val EXTRA_ORIGINAL = "extra_original"
    /** Extra: teks terjemahan (bahasa tujuan). */
    const val EXTRA_TRANSLATED = "extra_translated"
    /** Extra: kode bahasa sumber hasil deteksi otomatis. */
    const val EXTRA_DETECTED_LANG = "extra_detected_lang"
    /** Extra: kode bahasa tujuan. */
    const val EXTRA_DISPLAY_TARGET = "extra_display_target"
}
