package com.livetranslator

import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Color
import android.graphics.PixelFormat
import android.graphics.Typeface
import android.os.IBinder
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.WindowManager
import android.widget.LinearLayout
import android.widget.TextView
import androidx.core.content.ContextCompat

/**
 * Service yang menampilkan subtitle mengapung (floating) selalu di atas aplikasi
 * lain menggunakan `WindowManager` + `TYPE_APPLICATION_OVERLAY`.
 *
 * Subtitle diterima dari [AudioCaptureService] lewat broadcast
 * (`IntentKeys.ACTION_SUBTITLE`). Overlay bersifat *non-interaktif*
 * (`FLAG_NOT_FOCUSABLE | FLAG_NOT_TOUCHABLE`) sehingga tidak mencuri sentuhan.
 */
class SubtitleOverlayService : Service() {

    private lateinit var windowManager: WindowManager
    private var overlayView: View? = null
    private var originalView: TextView? = null
    private var translatedView: TextView? = null
    private var statusView: TextView? = null

    private var receiverRegistered = false

    private val subtitleReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            when (intent?.action) {
                IntentKeys.ACTION_SUBTITLE -> {
                    val original = intent.getStringExtra(IntentKeys.EXTRA_ORIGINAL).orEmpty()
                    val translated = intent.getStringExtra(IntentKeys.EXTRA_TRANSLATED).orEmpty()
                    val engine = intent.getStringExtra(IntentKeys.EXTRA_TRANSLATION_ENGINE).orEmpty()
                    showSubtitle(original, translated, engine)
                }
                IntentKeys.ACTION_CAPTURE_STOPPED -> hideOverlay()
            }
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        windowManager = getSystemService(Context.WINDOW_SERVICE) as WindowManager
        addOverlayView()

        val filter = IntentFilter().apply {
            addAction(IntentKeys.ACTION_SUBTITLE)
            addAction(IntentKeys.ACTION_CAPTURE_STOPPED)
        }
        ContextCompat.registerReceiver(
            this,
            subtitleReceiver,
            filter,
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        receiverRegistered = true
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int = START_STICKY

    // =========================================================================
    // View overlay
    // =========================================================================

    private fun addOverlayView() {
        if (overlayView != null) return

        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(dp(16), dp(10), dp(16), dp(10))
            // Latar hitam transparan agar teks terbaca di atas video apa pun.
            setBackgroundColor(Color.argb(150, 0, 0, 0))
        }

        val translated = TextView(this).apply {
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 18f)
            typeface = Typeface.DEFAULT_BOLD
            gravity = Gravity.CENTER
            setShadowLayer(4f, 0f, 2f, Color.BLACK)
        }

        val original = TextView(this).apply {
            setTextColor(Color.parseColor("#CCDDDDDD"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
            gravity = Gravity.CENTER
            setShadowLayer(3f, 0f, 1f, Color.BLACK)
            setPadding(0, dp(2), 0, 0)
        }

        val status = TextView(this).apply {
            setTextColor(Color.parseColor("#FFFFC107"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            gravity = Gravity.CENTER
            setShadowLayer(3f, 0f, 1f, Color.BLACK)
            setPadding(0, dp(3), 0, 0)
            visibility = View.GONE
        }

        container.addView(translated)
        container.addView(original)
        container.addView(status)

        // minSdk 29 → TYPE_APPLICATION_OVERLAY selalu tersedia.
        val params = WindowManager.LayoutParams(
            WindowManager.LayoutParams.MATCH_PARENT,
            WindowManager.LayoutParams.WRAP_CONTENT,
            WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
            // Non-fokus & non-touch: sentuhan tembus ke aplikasi di bawahnya.
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or
                WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL
            // Beri jarak dari tepi bawah layar.
            y = dp(72)
        }

        try {
            windowManager.addView(container, params)
            overlayView = container
            translatedView = translated
            originalView = original
            statusView = status
            container.visibility = View.GONE
        } catch (t: Throwable) {
            // Umumnya `BadTokenException` bila izin overlay belum diberikan.
            android.util.Log.e(TAG, "Gagal menambah overlay: ${t.message}")
            stopSelf()
        }
    }

    private fun showSubtitle(original: String, translated: String, engine: String) {
        val container = overlayView ?: return
        val primary = translatedView ?: return
        val secondary = originalView ?: return
        val status = statusView

        val failed = engine == "none"
        when {
            // Terjemahan gagal: tampilkan teks asli + peringatan jujur ke pengguna.
            failed -> {
                primary.text = original
                secondary.visibility = View.GONE
                status?.apply {
                    text = "⚠ Terjemahan gagal — periksa internet"
                    visibility = View.VISIBLE
                }
            }
            // Terjemahan dilewati (bahasa sumber == tujuan) atau kosong.
            translated.isBlank() || translated == original -> {
                primary.text = original
                secondary.visibility = View.GONE
                status?.visibility = View.GONE
            }
            else -> {
                primary.text = translated
                secondary.text = original
                secondary.visibility = View.VISIBLE
                status?.visibility = View.GONE
            }
        }
        container.visibility = View.VISIBLE
    }

    private fun hideOverlay() {
        overlayView?.visibility = View.GONE
    }

    private fun dp(value: Int): Int =
        TypedValue.applyDimension(
            TypedValue.COMPLEX_UNIT_DIP,
            value.toFloat(),
            resources.displayMetrics,
        ).toInt()

    // =========================================================================
    // Lifecycle
    // =========================================================================

    override fun onDestroy() {
        if (receiverRegistered) {
            runCatching { unregisterReceiver(subtitleReceiver) }
            receiverRegistered = false
        }
        overlayView?.let { view ->
            runCatching { windowManager.removeView(view) }
        }
        overlayView = null
        translatedView = null
        originalView = null
        statusView = null
        super.onDestroy()
    }

    companion object {
        private const val TAG = "SubtitleOverlayService"

        /** Mulai menampilkan overlay (service biasa, bukan foreground). */
        fun start(context: Context) {
            context.startService(Intent(context, SubtitleOverlayService::class.java))
        }

        /** Hentikan overlay & lepas tampilan. */
        fun stop(context: Context) {
            context.stopService(Intent(context, SubtitleOverlayService::class.java))
        }
    }
}
