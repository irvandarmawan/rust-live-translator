package com.livetranslator

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File

/**
 * Foreground service penangkap audio sistem (playback capture) dan penggerak
 * pipeline terjemahan offline.
 *
 * Alur:
 *  1. `MediaProjection` (dari Activity) → `AudioPlaybackCaptureConfiguration`
 *     (hanya audio aplikasi lain yang *mengizinkan* capture).
 *  2. `AudioRecord` 16 kHz mono PCM 16-bit → buffer dibaca berulang.
 *  3. Tiap buffer → [NativeBridge.pushPcm] (thread audio, non-blocking).
 *  4. Coroutine terpisah mem-*poll* [NativeBridge.poll] lalu mengirim subtitle
 *     ke [SubtitleOverlayService] lewat broadcast.
 *
 * Catatan: `AudioRecord` diletakkan di thread I/O-nya sendiri (coroutine
 * `Dispatchers.IO`) agar tidak memblokir main thread maupun poller.
 */
class AudioCaptureService : Service() {

    private val serviceScope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

    private var audioRecord: AudioRecord? = null
    private var mediaProjection: MediaProjection? = null
    private var captureJob: Job? = null
    private var pollJob: Job? = null

    /** Guard agar `stopEverything` idempoten. */
    @Volatile
    private var running = false

    override fun onBind(intent: Intent?): IBinder? = null

    @Suppress("DEPRECATION")
    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == IntentKeys.ACTION_STOP) {
            stopEverything()
            return START_NOT_STICKY
        }

        val projectionData: Intent? = intent?.getParcelableExtra(EXTRA_PROJECTION_DATA)
        val resultCode = intent?.getIntExtra(EXTRA_RESULT_CODE, RESULT_CANCELED) ?: RESULT_CANCELED
        if (projectionData == null || resultCode != android.app.Activity.RESULT_OK) {
            android.util.Log.e(TAG, "Data proyeksi kosong/invalid")
            stopSelf()
            return START_NOT_STICKY
        }

        val projectionManager =
            getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        val projection = projectionManager.getMediaProjection(resultCode, projectionData)
        if (projection == null) {
            android.util.Log.e(TAG, "MediaProjection tidak tersedia")
            stopSelf()
            return START_NOT_STICKY
        }

        val targetLang = intent.getStringExtra(IntentKeys.EXTRA_TARGET_LANG) ?: DEFAULT_LANG

        startForegroundCompat()
        startCapture(projection, targetLang)
        return START_NOT_STICKY
    }

    // =========================================================================
    // Penangkapan audio
    // =========================================================================

    private fun startCapture(projection: MediaProjection, targetLang: String) {
        if (running) return
        running = true
        mediaProjection = projection

        // Hentikan bila sistem mencabut izin proyeksi (mis. user menekan "Stop").
        projection.registerCallback(
            object : MediaProjection.Callback() {
                override fun onStop() {
                    stopEverything()
                }
            },
            null,
        )

        // --- 1. Inisialisasi engine (I/O berat) lalu mainkan audio. ---
        captureJob = serviceScope.launch {
            try {
                val modelDir = File(filesDir, "models").apply { mkdirs() }
                withContext(Dispatchers.IO) {
                    NativeBridge.init(modelDir.absolutePath, targetLang, cpuThreads = 0)
                }
                runCaptureLoop(projection)
            } catch (t: Throwable) {
                stopWithError("Gagal memulai pipeline: ${t.message}")
            }
        }

        // --- 2. Poller subtitle → overlay. ---
        pollJob = serviceScope.launch(Dispatchers.IO) {
            while (isActive) {
                val sub = NativeBridge.poll()
                if (sub != null) {
                    broadcastSubtitle(sub)
                }
                delay(POLL_INTERVAL_MS)
            }
        }
    }

    /** Membuat `AudioRecord`, lalu membaca buffer secara kontinu. */
    private suspend fun runCaptureLoop(projection: MediaProjection) {
        val config = AudioPlaybackCaptureConfiguration.Builder(projection)
            // tangkap semua audio aplikasi yang mengizinkan capture.
            .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
            .addMatchingUsage(AudioAttributes.USAGE_GAME)
            .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
            .build()

        val minBuffer = AudioRecord.getMinBufferSize(SAMPLE_RATE, CHANNEL_CONFIG, AUDIO_FORMAT)
        if (minBuffer <= 0) {
            stopWithError("Min buffer AudioRecord tidak valid: $minBuffer")
            return
        }
        // Buffer baca ~100 ms, tapi tak lebih kecil dari minimum sistem.
        val readBufferBytes = maxOf(MIN_BUFFER_BYTES, minBuffer)
        val shortBuffer = ShortArray(readBufferBytes / 2)

        val record = AudioRecord.Builder()
            .setAudioFormat(
                AudioFormat.Builder()
                    .setEncoding(AUDIO_FORMAT)
                    .setSampleRate(SAMPLE_RATE)
                    .setChannelMask(CHANNEL_CONFIG)
                    .build(),
            )
            .setBufferSizeInBytes(readBufferBytes * 2)
            .setAudioPlaybackCaptureConfig(config)
            .build()

        audioRecord = record

        try {
            if (record.state != AudioRecord.STATE_INITIALIZED) {
                stopWithError("AudioRecord gagal init (state=${record.state})")
                return
            }
            record.startRecording()

            // Loop baca berjalan di thread I/O agar tidak menahan poller/main.
            withContext(Dispatchers.IO) {
                while (running) {
                    val read = record.read(shortBuffer, 0, shortBuffer.size)
                    if (read > 0) {
                        // `copyOf(read)` menyusutkan buffer agar FFI hanya
                        // menerima sampel valid (sisa array = 0 dibuang).
                        val chunk = shortBuffer.copyOf(read)
                        NativeBridge.pushPcm(chunk, SAMPLE_RATE, CHANNELS)
                    } else if (read < 0) {
                        stopWithError("AudioRecord.read error: $read")
                        break
                    }
                }
            }
        } finally {
            safeReleaseRecord()
        }
    }

    // =========================================================================
    // Broadcast → overlay
    // =========================================================================

    private fun broadcastSubtitle(sub: uniffi.android_ffi.FfiSubtitle) {
        // Saat terjemahan dilewati, `translated_text` == asli; tetap kirim apa
        // adanya agar overlay menampilkan satu teks saja.
        val intent = Intent(IntentKeys.ACTION_SUBTITLE).apply {
            setPackage(packageName)
            putExtra(IntentKeys.EXTRA_ORIGINAL, sub.originalText)
            putExtra(IntentKeys.EXTRA_TRANSLATED, sub.translatedText)
            putExtra(IntentKeys.EXTRA_DETECTED_LANG, sub.detectedLang)
            putExtra(IntentKeys.EXTRA_DISPLAY_TARGET, sub.targetLang)
        }
        sendBroadcast(intent)
    }

    // =========================================================================
    // Foreground notification
    // =========================================================================

    private fun startForegroundCompat() {
        createChannel()
        val notification = buildNotification()

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(
                IntentKeys.NOTIF_ID_CAPTURE,
                notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION,
            )
        } else {
            startForeground(IntentKeys.NOTIF_ID_CAPTURE, notification)
        }
    }

    private fun buildNotification(): Notification {
        val openApp = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val stopIntent = PendingIntent.getService(
            this,
            1,
            Intent(this, AudioCaptureService::class.java).setAction(IntentKeys.ACTION_STOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        return NotificationCompat.Builder(this, IntentKeys.NOTIF_CHANNEL_ID)
            .setContentTitle("Live Translator")
            .setContentText("Menangkap audio & menerjemahkan…")
            .setSmallIcon(android.R.drawable.ic_btn_speak_now)
            .setOngoing(true)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setContentIntent(openApp)
            .addAction(android.R.drawable.ic_menu_close_clear_cancel, "Stop", stopIntent)
            .build()
    }

    private fun createChannel() {
        val manager = getSystemService(NotificationManager::class.java)
        val channel = NotificationChannel(
            IntentKeys.NOTIF_CHANNEL_ID,
            "Penangkapan Audio",
            NotificationManager.IMPORTANCE_LOW,
        ).apply { description = "Status penerjemah realtime" }
        manager.createNotificationChannel(channel)
    }

    // =========================================================================
    // Lifecycle / cleanup
    // =========================================================================

    private fun stopWithError(message: String) {
        android.util.Log.e(TAG, message)
        stopEverything()
    }

    /** Hentikan semuanya secara idempoten. */
    private fun stopEverything() {
        if (!running) return
        running = false

        pollJob?.cancel()
        pollJob = null
        captureJob?.cancel()
        captureJob = null

        safeReleaseRecord()

        runCatching { mediaProjection?.stop() }
        mediaProjection = null

        runCatching { NativeBridge.shutdown() }

        sendBroadcast(
            Intent(IntentKeys.ACTION_CAPTURE_STOPPED).setPackage(packageName),
        )

        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    @Synchronized
    private fun safeReleaseRecord() {
        val record = audioRecord ?: return
        audioRecord = null
        runCatching { record.stop() }
        runCatching { record.release() }
    }

    override fun onDestroy() {
        // Pastikan resource dilepas walau sistem mematikan service.
        running = false
        pollJob?.cancel()
        captureJob?.cancel()
        safeReleaseRecord()
        runCatching { mediaProjection?.stop() }
        runCatching { NativeBridge.shutdown() }
        serviceScope.cancel()
        super.onDestroy()
    }

    companion object {
        private const val TAG = "AudioCaptureService"

        /** Sample rate target pipeline (16 kHz mono). */
        const val SAMPLE_RATE = 16_000
        const val CHANNELS = 1
        const val AUDIO_FORMAT = AudioFormat.ENCODING_PCM_16BIT
        const val CHANNEL_CONFIG = AudioFormat.CHANNEL_IN_MONO

        /** Ukuran buffer baca minimal (~100 ms @ 16 kHz mono 16-bit = 3200 byte). */
        private const val MIN_BUFFER_BYTES = SAMPLE_RATE / 10 * 2

        /** Interval poll subtitle. */
        private const val POLL_INTERVAL_MS = 60L

        private const val DEFAULT_LANG = "id"

        /** Extra: `Intent` data dari `MediaProjectionManager.createScreenCaptureIntent()`. */
        const val EXTRA_PROJECTION_DATA = "extra_projection_data"

        /** Extra: `resultCode` hasil dialog izin MediaProjection (harus `RESULT_OK`). */
        const val EXTRA_RESULT_CODE = "extra_result_code"

        /** Request code dipakai Activity untuk `startActivityForResult`. */
        const val REQ_MEDIA_PROJECTION = 1001

        /** Helper membuat Intent untuk memulai service dari Activity. */
        fun newStartIntent(
            context: Context,
            resultCode: Int,
            projectionData: Intent,
            targetLang: String,
        ): Intent =
            Intent(context, AudioCaptureService::class.java).apply {
                putExtra(EXTRA_RESULT_CODE, resultCode)
                putExtra(EXTRA_PROJECTION_DATA, projectionData)
                putExtra(IntentKeys.EXTRA_TARGET_LANG, targetLang)
            }
    }
}
