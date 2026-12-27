package io.github.yawasau.speedbackup.webview

import android.app.Activity
import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.topjohnwu.superuser.Shell
import java.lang.ref.WeakReference

/** App su authority only. Never inferred from the Rust connection or Dex health. */
object AppRootAuthorization {
    var state by mutableStateOf("checking")
        private set
    private val main = Handler(Looper.getMainLooper())
    private var running = false
    private var prompted = false
    private var owner = WeakReference<Activity>(null)
    private var explicitRetry = false

    // Return catalog keys so the home card and the toast share the selected language.
    fun value(): String = when (state) {
        "granted" -> "已授權"
        "denied" -> "未授權（點按重試）"
        "unavailable" -> "無法確認（點按重試）"
        else -> "檢查中…"
    }
    @JvmStatic fun resume(activity: Activity) = check(activity, false)
    fun retry(activity: Activity) = check(activity, true)
    private fun check(activity: Activity, retry: Boolean) {
        owner = WeakReference(activity)
        explicitRetry = explicitRetry || retry
        if (running) return // Resume while the su dialog is open joins the same check.
        running = true
        state = "checking" // Never present a previous grant as current on return.
        Thread({
            var result = "unavailable"
            var failure: String? = null
            var shell: Shell? = null
            try {
                // A fresh, uncached libsu shell validates current manager policy. It cannot
                // close or disrupt the cached shell used by a running job.
                shell = Shell.Builder.create().setFlags(Shell.FLAG_MOUNT_MASTER).setTimeout(30).build()
                validateRootShell(shell)
                result = "granted"
            } catch (e: Exception) {
                result = if (e is RootAccessFailure && e.denied) "denied" else "unavailable"
                failure = if (shell == null) rootAccessFailure(cause = e).message else e.message
            } finally {
                runCatching { shell?.close() }
            }
            val checked = result
            main.post {
                running = false
                state = checked
                val target = owner.get()
                if (checked != "granted" && (!prompted || explicitRetry) && target != null && !target.isFinishing && !target.isDestroyed) {
                    prompted = true
                    NativeToastBus.show(target, NativeLanguage.text(target, failure ?: value()), long = true, warning = true)
                }
                explicitRetry = false
            }
        }, "app-root-check").start()
    }
}
