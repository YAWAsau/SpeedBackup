package io.github.yawasau.speedbackup.webview

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.util.Locale

internal object NativeBinaryInfo {
    data class Entry(
        val id: String,
        val name: String,
        val role: String,
        val iconKey: String,
        val version: String,
        val sha8: String,
        val bytes: Long,
    )

    private val roles = mapOf(
        "speednative" to ("Rust 原生核心與 Guard 引擎" to "processor"),
        "dex" to ("Android Binder 系統橋接層" to "android"),
        "zstd" to ("高效能多執行緒壓縮引擎" to "Compression_method"),
        "tar" to ("GNU tar 歸檔與權限／SELinux 封裝" to "components"),
        "smbclient" to ("Samba 遠端 SMB2/3 串流傳輸" to "remote_type"),
    )

    @Volatile
    private var cached: List<Entry>? = null

    fun inspect(context: Context): List<Entry> {
        cached?.let { return it }
        val loaded = runCatching {
            val raw = context.assets.open("backend/components.json").bufferedReader(Charsets.UTF_8).use { it.readText() }
            val arr = JSONArray(raw)
            (0 until arr.length()).mapNotNull { i ->
                val o = arr.optJSONObject(i) ?: return@mapNotNull null
                val id = o.optString("id").ifBlank { return@mapNotNull null }
                val (role, iconKey) = roles[id] ?: ("" to "components")
                Entry(
                    id = id,
                    name = o.optString("name", id),
                    role = role,
                    iconKey = iconKey,
                    version = o.optString("version", "—"),
                    sha8 = o.optString("sha8"),
                    bytes = o.optLong("bytes", 0L),
                )
            }
        }.getOrNull()?.takeIf { it.isNotEmpty() }
        val result = loaded ?: listOf(
            Entry(
                id = "speednative",
                name = "speednative",
                role = roles["speednative"]!!.first,
                iconKey = "processor",
                version = "v${BuildConfig.PROJECT_BUILD}",
                sha8 = BuildConfig.NATIVE_SHA256.take(8),
                bytes = BuildConfig.NATIVE_BYTES,
            )
        )
        cached = result
        return result
    }

    fun formatSize(bytes: Long): String = when {
        bytes <= 0L -> ""
        bytes >= 1024L * 1024L -> String.format(Locale.US, "%.2f MB", bytes / (1024.0 * 1024.0))
        else -> String.format(Locale.US, "%.0f KB", bytes / 1024.0)
    }

    fun summaryText(context: Context): String = buildString {
        appendLine("SpeedBackup v${BuildConfig.PROJECT_BUILD}")
        for (e in inspect(context)) {
            val size = formatSize(e.bytes)
            val meta = listOfNotNull(
                e.sha8.takeIf { it.isNotEmpty() }?.let { "SHA-256:$it" },
                size.takeIf { it.isNotEmpty() }
            ).joinToString(" · ")
            appendLine("${e.name}: ${e.version}" + if (meta.isNotEmpty()) " ($meta)" else "")
        }
    }.trimEnd()
}

internal fun nativeBinaryComponentsNodes(
    context: Context,
    controls: NativeControls,
    onCopied: () -> Unit,
): List<JSONObject> {
    val entries = NativeBinaryInfo.inspect(context)
    val children = entries.map { e ->
        val size = NativeBinaryInfo.formatSize(e.bytes)
        val meta = listOfNotNull(
            e.sha8.takeIf { it.isNotEmpty() }?.let { "SHA-256: $it" },
            size.takeIf { it.isNotEmpty() },
        ).joinToString(" · ")
        val detail = if (meta.isNotEmpty()) "${NativeLanguage.text(context, e.role)}\n$meta" else NativeLanguage.text(context, e.role)
        controls.group(
            "comp:${e.id}",
            "setting",
            listOf(controls.node("comp:ver:${e.id}", "text", e.version).put("statusPill", "info")),
            e.name,
        ).put("literalLabel", true)
            .put("detail", detail)
            .put("iconKey", e.iconKey)
    }
    val nodes = mutableListOf<JSONObject>()
    nodes += controls.group("comp:group", "settings-section", children)
    nodes += controls.button("comp:copy", "複製組件版本摘要") {
        val cm = context.getSystemService(android.content.ClipboardManager::class.java)
        cm?.setPrimaryClip(android.content.ClipData.newPlainText("SpeedBackup Components", NativeBinaryInfo.summaryText(context)))
        onCopied()
    }.put("iconKey", "components")
    return nodes
}
