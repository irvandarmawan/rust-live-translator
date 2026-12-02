package com.livetranslator

import android.Manifest
import android.app.Activity
import android.content.Intent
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

    private lateinit var languageSpinner: Spinner
    private lateinit var startButton: Button
    private lateinit var permissionStatus: TextView

    private var capturing = false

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

        if (!NativeBridge.isAvailable) {
            // Binding UniFFI belum di-generate — beri tahu developer, jangan crash.
            permissionStatus.text =
                "⚠️ Binding UniFFI belum tersedia. Jalankan uniffi-bindgen (lihat NativeBridge.kt)."
        }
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
                text = "Terjemahan subtitle realtime — 100% offline."
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
                setPadding(0, dp(4), 0, dp(24))
            },
        )

        root.addView(TextView(this).apply { text = "Bahasa tujuan:" })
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

        startButton = Button(this).apply {
            text = "Start"
            setOnClickListener {
                if (capturing) stopCapture() else requestMediaProjection()
            }
        }
        root.addView(startButton)

        return ScrollView(this).apply { addView(root) }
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

        // 1. Tampilkan overlay lebih dulu agar subtitle langsung terlihat.
        SubtitleOverlayService.start(this)

        // 2. Jalankan foreground service penangkap audio + pipeline.
        val startIntent = AudioCaptureService.newStartIntent(
            this,
            resultCode,
            projectionData,
            targetLang,
        )
        ContextCompat.startForegroundService(this, startIntent)

        capturing = true
        startButton.text = "Stop"
    }

    private fun stopCapture() {
        // Kirim action STOP agar `stopEverything()` (lepas AudioRecord/MediaProjection/
        // engine) benar-benar berjalan; `stopService` biasa akan melewatinya.
        val stopIntent = Intent(this, AudioCaptureService::class.java)
            .setAction(IntentKeys.ACTION_STOP)
        runCatching { startService(stopIntent) }
            .onFailure { stopService(Intent(this, AudioCaptureService::class.java)) }
        SubtitleOverlayService.stop(this)
        capturing = false
        startButton.text = "Start"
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
