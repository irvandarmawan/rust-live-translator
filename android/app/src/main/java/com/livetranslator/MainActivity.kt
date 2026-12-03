package com.livetranslator

import android.Manifest
import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.util.TypedValue
import android.view.View
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.Spinner
import android.widget.TextView
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat

/**
 * Activity utama:
 *  - minta izin `SYSTEM_ALERT_WINDOW`, `RECORD_AUDIO`, `POST_NOTIFICATIONS`;
 *  - minta izin `MediaProjection` (dialog sistem) saat Start ditekan;
 *  - pilih bahasa target (`id`/`en`/`ja`/`ko`/`zh`/`ar`);
 *  - tombol Start/Stop yang mengendalikan [AudioCaptureService]
 *    (+ [SubtitleOverlayService]).
 *
 * UI dibuat secara programatik (tanpa layout XML) agar kerangka proyek ringkas.
 */
class MainActivity : AppCompatActivity() {

    // Kode bahasa target — HARUS cocok dengan kode ISO-639-1 yang dipahami engine.
    private val languages = listOf("id", "en", "ja", "ko", "zh", "ar")

    // Pilihan bahasa audio sumber: pasangan (label tombol, kode Whisper ISO-639-1 / "auto").
    private val sourceLanguageOptions = listOf(
        "Auto Detect" to "auto",
        "China" to "zh",
        "Jepang" to "ja",
        "Korea" to "ko",
        "Bahasa Inggris" to "en",
    )

    private var selectedSourceLang = "auto"
    private val sourceLangButtons = mutableListOf<Pair<String, Button>>()

    private lateinit var languageSpinner: Spinner
    private lateinit var startButton: Button
    private lateinit var permissionStatus: TextView
    private lateinit var loadingRow: LinearLayout
    private lateinit var loadingSpinner: android.widget.ProgressBar
    private lateinit var systemStatusText: TextView

    /** Baris kecil: mesin terjemahan yang sedang dipakai / pesan gagal. */
    private lateinit var translationStatusText: TextView

    private var starting = false
    private var capturing = false
    private var lastError: String? = null

    /** Terima status dari AudioCaptureService (starting / ready / error / berhenti). */
    private val serviceReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            when (intent?.action) {
                IntentKeys.ACTION_CAPTURE_STARTING -> {
                    val msg = intent.getStringExtra(IntentKeys.EXTRA_STATUS_MESSAGE)
                        ?: "Memuat sistem..."
                    showLoadingState(msg)
                }
                IntentKeys.ACTION_CAPTURE_READY -> {
                    val msg = intent.getStringExtra(IntentKeys.EXTRA_STATUS_MESSAGE)
                        ?: "Sistem sudah jalan semua & siap digunakan!"
                    showReadyState(msg)
                }
                IntentKeys.ACTION_ERROR -> {
                    lastError = intent.getStringExtra(IntentKeys.EXTRA_ERROR)
                    showIdleState()
                    refreshPermissionStatus()
                }
                IntentKeys.ACTION_CAPTURE_STOPPED -> {
                    showIdleState()
                    refreshPermissionStatus()
                }
                IntentKeys.ACTION_SUBTITLE -> {
                    val engine = intent.getStringExtra(IntentKeys.EXTRA_TRANSLATION_ENGINE).orEmpty()
                    val error = intent.getStringExtra(IntentKeys.EXTRA_TRANSLATION_ERROR)
                    updateTranslationStatus(engine, error)
                }
            }
        }
    }

    // --- MediaProjection consent -------------------------------------------------
    private val projectionLauncher =
        registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
            val data = result.data
            if (result.resultCode == Activity.RESULT_OK && data != null) {
                launchServices(result.resultCode, data)
            }
        }

    // --- Runtime permission (RECORD_AUDIO / POST_NOTIFICATIONS) --------------------
    private val permissionLauncher =
        registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
            refreshPermissionStatus()
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(buildContentView())
        refreshPermissionStatus()

        val filter = IntentFilter().apply {
            addAction(IntentKeys.ACTION_CAPTURE_STARTING)
            addAction(IntentKeys.ACTION_CAPTURE_READY)
            addAction(IntentKeys.ACTION_ERROR)
            addAction(IntentKeys.ACTION_CAPTURE_STOPPED)
            addAction(IntentKeys.ACTION_SUBTITLE)
        }
        ContextCompat.registerReceiver(
            this,
            serviceReceiver,
            filter,
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )

        if (!NativeBridge.isAvailable) {
            // Binding UniFFI belum di-generate — beri tahu developer, jangan crash.
            permissionStatus.text =
                "⚠️ Binding UniFFI belum tersedia. Jalankan uniffi-bindgen (lihat NativeBridge.kt)."
        }
    }

    override fun onDestroy() {
        runCatching { unregisterReceiver(serviceReceiver) }
        super.onDestroy()
    }

    // =========================================================================
    // UI programatik
    // =========================================================================

    private fun buildContentView(): View {
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(24), dp(32), dp(24), dp(24))
        }

        root.addView(
            TextView(this).apply {
                text = "Live Translator"
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 24f)
            },
        )
        root.addView(
            TextView(this).apply {
                text = "Terjemahan subtitle realtime — offline (ML Kit) + cadangan online."
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
                setPadding(0, dp(4), 0, dp(24))
            },
        )

        root.addView(TextView(this).apply { text = "Bahasa audio:" })
        root.addView(buildSourceLanguageButtons())

        root.addView(TextView(this).apply {
            text = "Bahasa tujuan:"
            setPadding(0, dp(12), 0, 0)
        })
        languageSpinner = Spinner(this).apply {
            adapter = ArrayAdapter(
                this@MainActivity,
                android.R.layout.simple_spinner_dropdown_item,
                languages,
            )
            setPadding(0, dp(8), 0, dp(16))
        }
        root.addView(languageSpinner, LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT,
            LinearLayout.LayoutParams.WRAP_CONTENT,
        ))

        permissionStatus = TextView(this).apply {
            setPadding(0, dp(12), 0, dp(12))
        }
        root.addView(permissionStatus)

        root.addView(Button(this).apply {
            text = "Beri Izin Overlay"
            setOnClickListener { requestOverlayPermission() }
        })
        root.addView(Button(this).apply {
            text = "Beri Izin Audio & Notifikasi"
            setOnClickListener { requestRuntimePermissions() }
        })
        root.addView(Button(this).apply {
            text = "Tes Terjemahan"
            setOnClickListener { runTranslationSelfTest() }
        })

        startButton = Button(this).apply {
            text = "Start"
            setOnClickListener {
                if (starting) return@setOnClickListener
                if (capturing) stopCapture() else requestMediaProjection()
            }
        }
        root.addView(startButton)

        loadingSpinner = android.widget.ProgressBar(this).apply {
            isIndeterminate = true
        }
        systemStatusText = TextView(this).apply {
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
            setPadding(dp(10), 0, 0, 0)
        }
        translationStatusText = TextView(this).apply {
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            setTextColor(0xFF9AA4B2.toInt())
            setPadding(dp(32), dp(4), 0, 0)
            visibility = View.GONE
        }
        val statusRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = android.view.Gravity.CENTER_VERTICAL
            addView(loadingSpinner, LinearLayout.LayoutParams(dp(22), dp(22)))
            addView(systemStatusText, LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ))
        }
        loadingRow = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = android.view.Gravity.CENTER_VERTICAL
            setPadding(dp(12), dp(10), dp(12), dp(10))
            setBackgroundColor(0xFF1E1E1E.toInt())
            visibility = View.GONE
            addView(statusRow, LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ))
            addView(translationStatusText, LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ))
        }
        root.addView(loadingRow, LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT,
            LinearLayout.LayoutParams.WRAP_CONTENT,
        ).apply {
            topMargin = dp(12)
        })

        return ScrollView(this).apply { addView(root) }
    }

    private fun buildSourceLanguageButtons(): View {
        sourceLangButtons.clear()
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(0, dp(8), 0, dp(4))
        }

        // Susun 2 tombol per baris (baris terakhir bisa 1 tombol penuh) agar rapi di layar HP.
        sourceLanguageOptions.chunked(2).forEach { rowItems ->
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                setPadding(0, 0, 0, dp(6))
            }
            rowItems.forEachIndexed { idx, (label, code) ->
                val btn = Button(this).apply {
                    text = label
                    textSize = 12f
                    isAllCaps = false
                    setOnClickListener {
                        selectedSourceLang = code
                        updateSourceLanguageButtons()
                    }
                }
                val lp = LinearLayout.LayoutParams(
                    0,
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    1f,
                ).apply {
                    if (idx > 0) marginStart = dp(8)
                }
                sourceLangButtons += code to btn
                row.addView(btn, lp)
            }
            container.addView(row)
        }

        updateSourceLanguageButtons()
        return container
    }

    private fun updateSourceLanguageButtons() {
        sourceLangButtons.forEach { (code, btn) ->
            val active = code == selectedSourceLang
            btn.setBackgroundColor(if (active) 0xFFE60000.toInt() else 0xFF2B2B2B.toInt())
            btn.setTextColor(if (active) 0xFFFFFFFF.toInt() else 0xFFD0D0D0.toInt())
        }
    }

    // =========================================================================
    // Izin
    // =========================================================================

    private fun requestOverlayPermission() {
        if (canDrawOverlay()) {
            refreshPermissionStatus()
            return
        }
        // Membuka layar setelan "Draw over other apps" untuk paket ini.
        startActivity(
            Intent(
                Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                Uri.parse("package:$packageName"),
            ),
        )
    }

    private fun requestRuntimePermissions() {
        val perms = mutableListOf(Manifest.permission.RECORD_AUDIO)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            perms += Manifest.permission.POST_NOTIFICATIONS
        }
        permissionLauncher.launch(perms.toTypedArray())
    }

    private fun canDrawOverlay(): Boolean = Settings.canDrawOverlays(this)

    private fun hasPermission(permission: String): Boolean =
        ContextCompat.checkSelfPermission(this, permission) == PackageManager.PERMISSION_GRANTED

    private fun refreshPermissionStatus() {
        val overlay = canDrawOverlay()
        val mic = hasPermission(Manifest.permission.RECORD_AUDIO)
        val notifOk =
            Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
                hasPermission(Manifest.permission.POST_NOTIFICATIONS)

        permissionStatus.text = buildString {
            append(if (overlay) "✅" else "❌").append(" Overlay\n")
            append(if (mic) "✅" else "❌").append(" Mikrofon (RECORD_AUDIO)\n")
            append(if (notifOk) "✅" else "❌").append(" Notifikasi")
            lastError?.let { append("\n\n⚠️ ").append(it) }
        }
    }

    // =========================================================================
    // Start / Stop
    // =========================================================================

    private fun requestMediaProjection() {
        // Prasyarat: izin overlay + mik. Bila kurang, arahkan user dulu.
        if (!canDrawOverlay() || !hasPermission(Manifest.permission.RECORD_AUDIO)) {
            refreshPermissionStatus()
            requestOverlayPermission()
            requestRuntimePermissions()
            return
        }

        val manager = getSystemService(MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        projectionLauncher.launch(manager.createScreenCaptureIntent())
    }

    private fun launchServices(resultCode: Int, projectionData: Intent) {
        val targetLang = languageSpinner.selectedItem as String
        lastError = null
        showLoadingState("Memulai layanan & menyiapkan model...")

        // 1. Tampilkan overlay lebih dulu agar subtitle langsung terlihat.
        SubtitleOverlayService.start(this)

        // 2. Jalankan foreground service penangkap audio + pipeline.
        val startIntent = AudioCaptureService.newStartIntent(
            this,
            resultCode,
            projectionData,
            targetLang,
            selectedSourceLang,
        )
        try {
            ContextCompat.startForegroundService(this, startIntent)
        } catch (t: Throwable) {
            lastError = "Gagal memulai service: ${t.message}"
            showIdleState()
            refreshPermissionStatus()
            SubtitleOverlayService.stop(this)
            return
        }
    }

    private fun runTranslationSelfTest() {
        val target = if (::languageSpinner.isInitialized) {
            (languageSpinner.selectedItem as? String) ?: "id"
        } else {
            "id"
        }
        if (::permissionStatus.isInitialized) {
            permissionStatus.text = "⏳ Menguji terjemahan ke '$target'..."
        }
        Thread {
            val helper = TranslatorHelper()
            val samples = listOf(
                "en" to "Hello, how are you today?",
                "zh" to "你好，今天过得怎么样？",
                "ja" to "こんにちは、今日は元気ですか？",
                "ko" to "안녕하세요, 오늘 기분이 어떠세요?",
            )
            val lines = samples.map { (src, text) ->
                val r = try {
                    kotlinx.coroutines.runBlocking {
                        helper.translateDetailed(text, src, src, target)
                    }
                } catch (t: Throwable) {
                    TranslatorHelper.Result(text, "none", t.message)
                }
                val mark = if (r.engine == "none") "❌" else "✅"
                "$mark $src → $target [${TranslatorHelper.engineLabel(r.engine)}]\n    ${r.text}"
            }
            helper.close()
            runOnUiThread {
                if (!::permissionStatus.isInitialized) return@runOnUiThread
                permissionStatus.text = "Tes terjemahan ke '$target':\n" + lines.joinToString("\n")
            }
        }.start()
    }

    private fun updateTranslationStatus(engine: String, error: String?) {
        if (!::translationStatusText.isInitialized) return
        if (engine.isEmpty()) return
        when (engine) {
            "none" -> {
                translationStatusText.visibility = View.VISIBLE
                translationStatusText.setTextColor(0xFFFFB74D.toInt())
                translationStatusText.text = "⚠ Terjemahan gagal — periksa internet / tunggu model offline"
            }
            "skip" -> {
                translationStatusText.visibility = View.VISIBLE
                translationStatusText.setTextColor(0xFF9AA4B2.toInt())
                translationStatusText.text = "Bahasa sumber sama dengan tujuan — tidak perlu diterjemahkan"
            }
            else -> {
                translationStatusText.visibility = View.VISIBLE
                translationStatusText.setTextColor(0xFF9AA4B2.toInt())
                translationStatusText.text =
                    "Mesin terjemahan: ${TranslatorHelper.engineLabel(engine)}"
            }
        }
        if (engine == "none" && !error.isNullOrBlank()) {
            android.util.Log.w("MainActivity", "Terjemahan gagal: $error")
        }
    }

    private fun showLoadingState(message: String) {
        starting = true
        capturing = false
        if (::startButton.isInitialized) {
            startButton.isEnabled = false
            startButton.text = "Memuat..."
        }
        if (::loadingRow.isInitialized) {
            loadingRow.visibility = View.VISIBLE
            loadingRow.setBackgroundColor(0xFF1F2430.toInt())
            loadingSpinner.visibility = View.VISIBLE
            systemStatusText.setTextColor(0xFFE0E0E0.toInt())
            systemStatusText.text = message
            if (::translationStatusText.isInitialized) translationStatusText.visibility = View.GONE
        }
    }

    private fun showReadyState(message: String) {
        starting = false
        capturing = true
        if (::startButton.isInitialized) {
            startButton.isEnabled = true
            startButton.text = "Stop"
        }
        if (::loadingRow.isInitialized) {
            loadingRow.visibility = View.VISIBLE
            loadingRow.setBackgroundColor(0xFF163020.toInt())
            loadingSpinner.visibility = View.GONE
            systemStatusText.setTextColor(0xFF81C784.toInt())
            systemStatusText.text = "✅ $message"
        }
    }

    private fun showIdleState() {
        starting = false
        capturing = false
        if (::startButton.isInitialized) {
            startButton.isEnabled = true
            startButton.text = "Start"
        }
        if (::loadingRow.isInitialized) {
            loadingSpinner.visibility = View.GONE
            loadingRow.visibility = View.GONE
            if (::translationStatusText.isInitialized) translationStatusText.visibility = View.GONE
        }
    }

    private fun stopCapture() {
        // Kirim action STOP agar `stopEverything()` (lepas AudioRecord/MediaProjection/
        // engine) benar-benar berjalan; `stopService` biasa akan melewatinya.
        val stopIntent = Intent(this, AudioCaptureService::class.java)
            .setAction(IntentKeys.ACTION_STOP)
        runCatching { startService(stopIntent) }
            .onFailure { stopService(Intent(this, AudioCaptureService::class.java)) }
        SubtitleOverlayService.stop(this)
        showIdleState()
        refreshPermissionStatus()
    }

    override fun onResume() {
        super.onResume()
        // Status overlay bisa berubah setelah kembali dari layar setelan.
        if (::permissionStatus.isInitialized) refreshPermissionStatus()
    }

    private fun dp(value: Int): Int =
        TypedValue.applyDimension(
            TypedValue.COMPLEX_UNIT_DIP,
            value.toFloat(),
            resources.displayMetrics,
        ).toInt()
}
