package com.livetranslator

import android.util.Log
import com.google.mlkit.common.model.DownloadConditions
import com.google.mlkit.common.model.RemoteModelManager
import com.google.mlkit.nl.translate.TranslateLanguage
import com.google.mlkit.nl.translate.TranslateRemoteModel
import com.google.mlkit.nl.translate.Translation
import com.google.mlkit.nl.translate.Translator
import com.google.mlkit.nl.translate.TranslatorOptions
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.tasks.await
import org.json.JSONArray
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import java.net.URLEncoder
import java.util.concurrent.ConcurrentHashMap

/**
 * Helper terjemahan teks untuk Android.
 *
 * Urutan upaya (agar hampir selalu berhasil):
 * 1. **Cache in-memory** frasa yang sudah diterjemahkan.
 * 2. **Google ML Kit On-Device** (offline, tanpa kuota).
 * 3. **Endpoint online berantai**: `translate.googleapis.com` → `clients5.google.com`
 *    → `api.mymemory.translated.net` → `lingva.ml`.
 *
 * Setiap hasil membawa nama mesin yang dipakai ([Result.engine]) sehingga UI bisa
 * memberi tahu pengguna ketika terjemahan gagal, bukan diam-diam menampilkan teks asli.
 */
class TranslatorHelper(private val scope: CoroutineScope? = null) {

    /** Hasil terjemahan beserta mesin yang dipakai. */
    data class Result(
        val text: String,
        val engine: String,
        val error: String? = null,
    )

    private val translators = ConcurrentHashMap<String, Translator>()
    private val readyModels = ConcurrentHashMap<String, Boolean>()
    private val translationCache = ConcurrentHashMap<String, String>()
    private val downloading = ConcurrentHashMap.newKeySet<String>()

    /**
     * Mengunduh model ML Kit yang dibutuhkan agar siap offline.
     * Jika `sourceLang` adalah `"auto"`, unduh `en -> target` sebagai titik awal.
     *
     * @return `true` bila model offline benar-benar siap dipakai.
     */
    suspend fun prepare(sourceLang: String, targetLang: String): Boolean {
        val mlDst = toMlKitLang(targetLang) ?: return false
        val effectiveSrc = if (sourceLang.isBlank() || sourceLang == "auto") "en" else sourceLang
        val mlSrc = toMlKitLang(effectiveSrc) ?: return false
        if (mlSrc == mlDst) return false

        val key = "$mlSrc->$mlDst"
        return try {
            getOrCreateTranslator(key, mlSrc, mlDst)
                .downloadModelIfNeeded(DownloadConditions.Builder().build())
                .await()
            readyModels[key] = true
            Log.i(TAG, "Model ML Kit siap offline: $key")
            true
        } catch (t: Throwable) {
            Log.w(TAG, "Unduh model ML Kit $key ditunda/gagal: ${t.message}")
            false
        }
    }

    /** Terjemahkan `text`; hanya teksnya (kompatibel dengan pemanggil lama). */
    suspend fun translate(
        text: String,
        detectedLang: String,
        preferredSourceLang: String,
        targetLang: String,
    ): String = translateDetailed(text, detectedLang, preferredSourceLang, targetLang).text

    /** Terjemahkan `text` dan laporkan mesin yang dipakai / penyebab kegagalan. */
    suspend fun translateDetailed(
        text: String,
        detectedLang: String,
        preferredSourceLang: String,
        targetLang: String,
    ): Result {
        val clean = text.trim()
        if (clean.isEmpty()) return Result("", "empty")

        var effectiveSrc = normalizeLang(
            if (preferredSourceLang.isNotBlank() && preferredSourceLang != "auto") {
                preferredSourceLang
            } else {
                detectedLang
            },
        )
        val effectiveDst = normalizeLang(targetLang)

        if (effectiveSrc == "auto" || effectiveSrc == "und") {
            inferScriptLang(clean)?.let { effectiveSrc = it }
        }

        if (effectiveSrc == effectiveDst) {
            // Whisper sering salah mendeteksi bahasa pada segmen pendek. Bila teksnya
            // jelas memakai aksara asing (CJK/Hangul/Arab) sedangkan target beraksara
            // Latin, jangan lewati terjemahan.
            val scriptLang = inferScriptLang(clean)
            val targetIsLatin = effectiveDst == "id" || effectiveDst == "en"
            if (scriptLang != null && scriptLang != effectiveDst && targetIsLatin) {
                effectiveSrc = scriptLang
            } else {
                return Result(clean, "skip")
            }
        }

        val cacheKey = "$effectiveSrc|$effectiveDst|$clean"
        translationCache[cacheKey]?.let { return Result(it, "cache") }

        val mlSrc = toMlKitLang(effectiveSrc)
        val mlDst = toMlKitLang(effectiveDst)

        // 1. ML Kit on-device.
        if (mlSrc != null && mlDst != null && mlSrc != mlDst) {
            val out = tryMlKitTranslate(mlSrc, mlDst, clean)
            if (!out.isNullOrBlank() && !out.equals(clean, ignoreCase = true)) {
                cacheResult(cacheKey, out)
                return Result(out, "mlkit")
            }
            // Belum terunduh → siapkan di latar belakang agar segmen berikutnya offline.
            ensureModelAsync(mlSrc, mlDst)
        }

        // 2. Rantai endpoint online.
        val onlineSrc = if (effectiveSrc.isBlank() || effectiveSrc == "und") "auto" else effectiveSrc
        val errors = mutableListOf<String>()

        translateOnlineGtx(clean, onlineSrc, effectiveDst)?.let {
            cacheResult(cacheKey, it)
            return Result(it, "online")
        } ?: errors.add("gtx")

        translateOnlineClients5(clean, onlineSrc, effectiveDst)?.let {
            cacheResult(cacheKey, it)
            return Result(it, "online2")
        } ?: errors.add("clients5")

        translateOnlineMyMemory(clean, onlineSrc, effectiveDst)?.let {
            cacheResult(cacheKey, it)
            return Result(it, "mymemory")
        } ?: errors.add("mymemory")

        translateOnlineLingva(clean, onlineSrc, effectiveDst)?.let {
            cacheResult(cacheKey, it)
            return Result(it, "lingva")
        } ?: errors.add("lingva")

        // 3. Upaya terakhir mode "auto" huruf Latin: anggap sumber English via ML Kit.
        if ((effectiveSrc == "auto" || effectiveSrc == "und") &&
            mlDst != null && mlDst != TranslateLanguage.ENGLISH
        ) {
            val out = tryMlKitTranslate(TranslateLanguage.ENGLISH, mlDst, clean)
            if (!out.isNullOrBlank()) {
                cacheResult(cacheKey, out)
                return Result(out, "mlkit-en")
            }
        }

        return Result(
            clean,
            "none",
            "Semua mesin terjemahan gagal (${errors.joinToString("/")}). " +
                "Periksa koneksi internet atau tunggu model offline selesai diunduh.",
        )
    }

    fun close() {
        translators.values.forEach { runCatching { it.close() } }
        translators.clear()
        readyModels.clear()
        translationCache.clear()
        downloading.clear()
    }

    // =====================================================================
    // ML Kit
    // =====================================================================

    private suspend fun tryMlKitTranslate(mlSrc: String, mlDst: String, text: String): String? {
        val key = "$mlSrc->$mlDst"
        val isReady = readyModels[key] == true ||
            (isModelDownloaded(mlSrc) && isModelDownloaded(mlDst))
        if (!isReady) return null

        readyModels[key] = true
        return try {
            getOrCreateTranslator(key, mlSrc, mlDst)
                .translate(text)
                .await()
                .trim()
                .takeIf { it.isNotEmpty() }
        } catch (t: Throwable) {
            Log.w(TAG, "ML Kit translate gagal ($key): ${t.message}")
            null
        }
    }

    /** Unduh model pasangan bahasa di latar belakang (sekali per pasangan). */
    private fun ensureModelAsync(mlSrc: String, mlDst: String) {
        val key = "$mlSrc->$mlDst"
        if (readyModels[key] == true) return
        val s = scope ?: return
        if (!downloading.add(key)) return
        s.launch(Dispatchers.IO) {
            try {
                getOrCreateTranslator(key, mlSrc, mlDst)
                    .downloadModelIfNeeded(DownloadConditions.Builder().build())
                    .await()
                readyModels[key] = true
                Log.i(TAG, "Model ML Kit siap (latar belakang): $key")
            } catch (t: Throwable) {
                Log.w(TAG, "Unduh model ML Kit $key gagal: ${t.message}")
            } finally {
                downloading.remove(key)
            }
        }
    }

    private fun getOrCreateTranslator(key: String, mlSrc: String, mlDst: String): Translator =
        translators.getOrPut(key) {
            val options = TranslatorOptions.Builder()
                .setSourceLanguage(mlSrc)
                .setTargetLanguage(mlDst)
                .build()
            Translation.getClient(options)
        }

    private suspend fun isModelDownloaded(mlLang: String): Boolean =
        try {
            val model = TranslateRemoteModel.Builder(mlLang).build()
            RemoteModelManager.getInstance().isModelDownloaded(model).await()
        } catch (_: Throwable) {
            false
        }

    // =====================================================================
    // Endpoint online
    // =====================================================================

    private fun translateOnlineGtx(text: String, src: String, dst: String): String? {
        return try {
            val urlStr = "https://translate.googleapis.com/translate_a/single" +
                "?client=gtx&sl=$src&tl=$dst&dt=t&q=${encode(text)}"
            val body = httpGet(urlStr) ?: return null
            val outer = JSONArray(body)
            val segments = outer.getJSONArray(0)
            val sb = StringBuilder()
            for (i in 0 until segments.length()) {
                sb.append(segments.getJSONArray(i).optString(0, ""))
            }
            sb.toString().trim().takeIf { it.isNotEmpty() }
        } catch (t: Throwable) {
            Log.w(TAG, "gtx gagal: ${t.message}")
            null
        }
    }

    private fun translateOnlineClients5(text: String, src: String, dst: String): String? {
        return try {
            val urlStr = "https://clients5.google.com/translate_a/t" +
                "?client=dict-chrome-ex&sl=$src&tl=$dst&q=${encode(text)}"
            val body = httpGet(urlStr)?.trim() ?: return null
            val arr = JSONArray(body)
            val first = arr.opt(0)
            val translated = when (first) {
                is String -> first
                is JSONArray -> first.optString(0, "")
                else -> ""
            }
            translated.trim().takeIf { it.isNotEmpty() }
        } catch (t: Throwable) {
            Log.w(TAG, "clients5 gagal: ${t.message}")
            null
        }
    }

    private fun translateOnlineMyMemory(text: String, src: String, dst: String): String? {
        return try {
            val pair = "${if (src == "auto") "en" else src}|$dst"
            val urlStr = "https://api.mymemory.translated.net/get" +
                "?q=${encode(text)}&langpair=${encode(pair)}"
            val body = httpGet(urlStr) ?: return null
            val json = JSONObject(body)
            if (json.optInt("responseStatus", 200) != 200) return null
            val translated = json.optJSONObject("responseData")?.optString("translatedText").orEmpty()
            translated.trim().takeIf {
                it.isNotEmpty() && !it.contains("MYMEMORY WARNING", ignoreCase = true)
            }
        } catch (t: Throwable) {
            Log.w(TAG, "mymemory gagal: ${t.message}")
            null
        }
    }

    private fun translateOnlineLingva(text: String, src: String, dst: String): String? {
        return try {
            val urlStr = "https://lingva.ml/api/v1/$src/$dst/${encode(text)}"
            val body = httpGet(urlStr) ?: return null
            val translated = JSONObject(body).optString("translation").orEmpty()
            translated.trim().takeIf { it.isNotEmpty() }
        } catch (t: Throwable) {
            Log.w(TAG, "lingva gagal: ${t.message}")
            null
        }
    }

    private fun encode(value: String): String = URLEncoder.encode(value, "UTF-8")

    private fun httpGet(urlStr: String): String? {
        val conn = (URL(urlStr).openConnection() as HttpURLConnection).apply {
            requestMethod = "GET"
            connectTimeout = 4000
            readTimeout = 4000
            setRequestProperty(
                "User-Agent",
                "Mozilla/5.0 (Linux; Android 14) AppleWebKit/537.36 " +
                    "(KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36",
            )
        }
        return try {
            val code = conn.responseCode
            if (code !in 200..299) {
                Log.w(TAG, "HTTP $code untuk ${urlStr.substringBefore('?')}")
                null
            } else {
                conn.inputStream.bufferedReader(Charsets.UTF_8).use { it.readText() }
            }
        } catch (t: Throwable) {
            Log.w(TAG, "HTTP gagal ${urlStr.substringBefore('?')}: ${t.message}")
            null
        } finally {
            conn.disconnect()
        }
    }

    // =====================================================================
    // Utilitas
    // =====================================================================

    private fun cacheResult(key: String, value: String) {
        if (translationCache.size > 400) translationCache.clear()
        translationCache[key] = value
    }

    /** Tebak bahasa dari aksara teks (dipakai saat mode `auto`). */
    private fun inferScriptLang(text: String): String? {
        var ja = false
        var ko = false
        var zh = false
        var ar = false

        for (ch in text) {
            when (Character.UnicodeBlock.of(ch)) {
                Character.UnicodeBlock.HIRAGANA,
                Character.UnicodeBlock.KATAKANA,
                Character.UnicodeBlock.KATAKANA_PHONETIC_EXTENSIONS -> ja = true
                Character.UnicodeBlock.HANGUL_SYLLABLES,
                Character.UnicodeBlock.HANGUL_JAMO,
                Character.UnicodeBlock.HANGUL_COMPATIBILITY_JAMO -> ko = true
                Character.UnicodeBlock.CJK_UNIFIED_IDEOGRAPHS,
                Character.UnicodeBlock.CJK_UNIFIED_IDEOGRAPHS_EXTENSION_A -> zh = true
                Character.UnicodeBlock.ARABIC -> ar = true
            }
        }

        return when {
            ja -> "ja"
            ko -> "ko"
            zh -> "zh"
            ar -> "ar"
            else -> null
        }
    }

    private fun normalizeLang(code: String): String {
        val c = code.trim().lowercase()
        return c.substringBefore('-').substringBefore('_').ifEmpty { "auto" }
    }

    private fun toMlKitLang(code: String): String? =
        when (normalizeLang(code)) {
            "id" -> TranslateLanguage.INDONESIAN
            "en" -> TranslateLanguage.ENGLISH
            "zh" -> TranslateLanguage.CHINESE
            "ja" -> TranslateLanguage.JAPANESE
            "ko" -> TranslateLanguage.KOREAN
            "ar" -> TranslateLanguage.ARABIC
            else -> null
        }

    companion object {
        private const val TAG = "TranslatorHelper"

        /** Label ramah pengguna untuk nama mesin. */
        fun engineLabel(engine: String): String = when (engine) {
            "mlkit" -> "ML Kit (offline)"
            "mlkit-en" -> "ML Kit EN (offline)"
            "online", "online2" -> "Online (Google)"
            "mymemory" -> "Online (MyMemory)"
            "lingva" -> "Online (Lingva)"
            "cache" -> "Cache"
            "skip" -> "Tanpa terjemahan"
            "empty" -> "Kosong"
            else -> "Gagal diterjemahkan"
        }
    }
}
