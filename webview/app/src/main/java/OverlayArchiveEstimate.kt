package io.github.yawasau.speedbackup.webview

/** Authoritative terminal/running state mapping for console progress and overlay pill. */
internal enum class OverlayJobState(val label: String) {
    RUNNING(""), FINALISING("正在收尾"), STOPPING("正在停止"), WAITING("等待操作"),
    SUCCESS("任務已完成"), PARTIAL("部分完成"), CANCELLED("工作已停止"), FAILED("工作未完成"), ENDED("工作已結束");

    // The fraction belongs to the current phase, never to the job result.
    fun progressCount(raw: String): String = if (this == RUNNING) raw else ""

    companion object {
        fun resolve(outcome: String, stop: String, ended: Boolean, rc: Int?, pending: Boolean): OverlayJobState {
            val terminal = ended || pending
            return when {
                outcome == "cancelled" || ended && (stop == "forced" || stop == "graceful") -> CANCELLED
                outcome == "partial" -> PARTIAL
                outcome == "failed" || ended && rc != null && rc != 0 -> FAILED
                stop == "stopping" -> STOPPING
                outcome == "success" -> if (terminal) SUCCESS else FINALISING
                ended -> ENDED
                pending -> WAITING
                else -> RUNNING
            }
        }
    }
}

/** The log index is independent of the job receipt. Replays may have no index at all. */
internal enum class ConsoleHealth(val label: String) {
    CLEAR("無異常"), ISSUES("%d 項異常"), FAILED("未完成"), PARTIAL("部分完成"),
    CANCELLED("已取消"), DEFERRED("已延後"), SKIPPED("已略過"), SCANNING("檢查中"), UNKNOWN("無法確認");

    companion object {
        fun resolve(outcome: String, count: Int, scanning: Boolean, incomplete: Boolean): ConsoleHealth = when {
            count > 0 -> ISSUES
            outcome == "failed" -> FAILED
            outcome == "partial" -> PARTIAL
            outcome == "cancelled" -> CANCELLED
            outcome == "deferred" -> DEFERRED
            outcome == "skipped" -> SKIPPED
            scanning -> SCANNING
            outcome == "success" && count == 0 && !incomplete -> CLEAR
            else -> UNKNOWN
        }
    }
}

/** Honest per-run success rate derived strictly from backend item counts. */
internal data class RunSuccessRate(
    val succeeded: Int,
    val failed: Int,
    val skipped: Int,
    val total: Int,
    val percentText: String,
    val tone: Tone
) {
    enum class Tone { FULL, PARTIAL, FAILED }
    // The card labels runs with skips as processed, all others as successful.
    val fractionText: String get() {
        val count = if (skipped > 0) succeeded + failed + skipped else succeeded
        return "$count/$total"
    }

    companion object {
        fun resolve(succeeded: Int, failed: Int, skipped: Int, total: Int): RunSuccessRate? {
            if (succeeded < 0 || failed < 0 || skipped < 0 || total <= 0) return null
            val attempted = succeeded.toLong() + failed
            val accounted = attempted + skipped
            if (accounted > total) return null
            // Retain the real count across reconnects, even for a cancelled run.
            // No percentage for an unfinished plan or a run with no attempts.
            val percent = when {
                attempted == 0L || accounted < total -> ""
                failed == 0 && skipped > 0 -> ""
                failed == 0 -> "100%"
                succeeded == 0 -> "0%"
                else -> {
                    val tenths = ((succeeded.toLong() * 1000L) / attempted).coerceIn(0L, 999L)
                    String.format(java.util.Locale.ROOT, "%.1f%%", tenths / 10.0)
                }
            }
            val tone = when {
                percent.isEmpty() -> Tone.PARTIAL
                failed == 0 -> Tone.FULL
                succeeded == 0 -> Tone.FAILED
                else -> Tone.PARTIAL
            }
            return RunSuccessRate(succeeded, failed, skipped, total, percent, tone)
        }

        fun parseEvent(line: String): IntArray? {
            if (!line.startsWith("WEBUI_EVENT RUN_SUMMARY ")) return null
            var s = -1; var f = -1; var k = 0; var t = -1
            for (token in line.removePrefix("WEBUI_EVENT RUN_SUMMARY ").trim().split(' ')) {
                val idx = token.indexOf('=')
                if (idx <= 0) continue
                val key = token.substring(0, idx)
                val v = token.substring(idx + 1).toIntOrNull() ?: return null
                when (key) {
                    "succeeded" -> s = v
                    "failed" -> f = v
                    "skipped" -> k = v
                    "total" -> t = v
                }
            }
            if (t < 0 && s >= 0 && f >= 0 && k >= 0) t = s + f + k
            return if (resolve(s, f, k, t) != null) intArrayOf(s, f, k, t) else null
        }
    }
}
