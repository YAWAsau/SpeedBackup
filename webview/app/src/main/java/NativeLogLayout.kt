package io.github.yawasau.speedbackup.webview

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.*
import androidx.compose.ui.text.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.flow.first
import org.json.JSONObject

/** Confined to the model worker. No mutable JSON escapes into the UI. */
class NativeLogCache {
    // The live and historical windows contain up to 800 rows. Cap the cache
    // at the same bound as document validation, including any extra controls.
    internal companion object { const val MAX_ROWS=850 }

    private class Span(n:JSONObject) {
        val text=n.getString("text")
        val color=n.optLong("color")
        val weight=n.optInt("weight",400)
        fun matches(n:JSONObject)=text==n.getString("text") && color==n.optLong("color") &&
            weight==n.optInt("weight",400)
    }

    private class Cached(n:JSONObject,val row:NativeLogRow,var frame:Long) {
        private val label=n.getString("label")
        private val error=n.optBoolean("error")
        private val spans=n.optJSONArray("spans")?.let { a->List(a.length()){Span(a.getJSONObject(it))} }.orEmpty()
        fun matches(n:JSONObject):Boolean {
            if(label!=n.getString("label") || error!=n.optBoolean("error") ||
                row.divider!=n.optBoolean("divider") || row.from!=n.optLong("from",-1L) ||
                row.anomalyLevel!=n.optInt("anomalyLevel",-1).takeIf{it in 0..2})return false
            val runs=n.optJSONArray("spans") ?: return spans.isEmpty()
            if(spans.size!=runs.length())return false
            for(i in spans.indices)if(!spans[i].matches(runs.getJSONObject(i)))return false
            return true
        }
    }

    private var epoch=""
    private val rows=HashMap<String,Cached>()
    private var frame=0L
    private var previous=emptyList<NativeLogChunk>()
    private var foreground=Color.White
    private var width=1
    private var textSize=1f
    internal fun begin(epoch:String,color:Color,width:Int,textSize:Float){
        frame++
        if(rows.size>MAX_ROWS || this.epoch!=epoch || foreground!=color || this.width!=width || this.textSize!=textSize){
            rows.clear()
            previous=emptyList()
        }
        this.epoch=epoch
        foreground=color
        this.width=width
        this.textSize=textSize
    }
    internal fun row(node:JSONObject):NativeLogRow {
        val id=node.getString("id")
        val hit=rows[id]
        if(hit!=null && hit.matches(node)){
            hit.frame=frame
            return hit.row
        }
        val row=prepareNativeLog(node,foreground,width,textSize)
        // Keep the previous window until all incoming ids have been seen.
        // In particular, inserting older rows at the head must not evict
        // the still-visible rows that will follow them.
        if(hit!=null || rows.size<2*MAX_ROWS)rows[id]=Cached(node,row,frame)
        return row
    }
    internal fun finish(visible:List<NativeLogRow>,gap:Int):List<NativeLogChunk> {
        val iterator=rows.values.iterator()
        while(iterator.hasNext())if(iterator.next().frame!=frame)iterator.remove()
        val chunks=chunkNativeLogs(visible,gap,previous)
        previous=if(visible.size<=MAX_ROWS)chunks else emptyList()
        return chunks
    }
}

@Immutable data class NativeLogChunk(val id:String,val rows:List<NativeLogRow>,val height:Int,val gap:Int,val text:AnnotatedString)
internal fun chunkNativeLogs(
    rows:List<NativeLogRow>,gap:Int,previous:List<NativeLogChunk> = emptyList()
):List<NativeLogChunk> {
    if(rows.isEmpty())return emptyList()
    // An unchanged window needs no grouping, text assembly or ID parsing.
    var index=0
    if(previous.all { chunk ->
        chunk.gap==gap && chunk.rows.all { row -> index<rows.size && rows[index++]===row }
    } && index==rows.size)return previous

    val chunks=ArrayList<NativeLogChunk>(previous.size)
    var shifted:Map<String,NativeLogChunk>?=null
    var start=0
    fun flush(end:Int) {
        val head=rows[start].id
        var old=previous.getOrNull(chunks.size)
        if(old!=null && old.id!=head || old==null && shifted!=null){
            // A whole bucket can leave at either end while scrolling.
            val byId=shifted ?: previous.associateBy { it.id }.also { shifted=it }
            old=byId[head]
        }
        // Keep a composed block only if every measured row is the exact same
        // object, in the original order, with the same spacing.
        if(old!=null && old.id==head && old.gap==gap && old.rows.size==end-start &&
            old.rows.indices.all { old.rows[it] === rows[start+it] }) {
            chunks.add(old)
        } else {
            val copy=rows.subList(start,end).toList()
            chunks.add(NativeLogChunk(head,copy,copy.sumOf{it.advance(gap)},gap,
                buildAnnotatedString{copy.forEachIndexed{i,row->if(i>0)append("\n");append(row.text)}}))
        }
        start=end
    }
    var bucket=rows.first().id.substringAfter("control-").toLong()/8
    for(i in 1 until rows.size){
        val next=rows[i].id.substringAfter("control-").toLong()/8
        if(next!=bucket){flush(i);bucket=next}
    }
    flush(rows.size)
    return chunks
}

internal fun nativeLogPosition(chunks:List<NativeLogChunk>, rowId:String):Pair<Int,Int>? {
    for((index,chunk) in chunks.withIndex()){
        var offset=0
        for(row in chunk.rows){
            if(row.id==rowId)return index to offset
            offset+=row.advance(chunk.gap)
        }
    }
    return null
}

internal fun nativeLogPositionByOffset(chunks:List<NativeLogChunk>, from:Long):Pair<Int,Int>? {
    if(from<0L)return null
    for((index,chunk) in chunks.withIndex()){
        var offset=0
        for(row in chunk.rows){
            if(row.from==from)return index to offset
            offset+=row.advance(chunk.gap)
        }
    }
    return null
}

private val logNormalSkipRegex = Regex("""(?:無變化|无变化|無更新|无更新|跳過備份|跳过备份|已是最新)""")
private val logBenignZeroRegex = Regex("""(\b(?:0|no)\s+(?:errors?|failures?|warnings?|failed)\b|(?:失敗|失败|錯誤|错误|異常|异常|未完成|警告|略過|跳过|跳過)\s*[:：=]?\s*0\b|\b0\s*(?:個|个|項|项|次)?\s*(?:失敗|失败|錯誤|错误|異常|异常|未完成|警告|略過|跳过|跳過)|\b(?:error|errors|err|failed|fail|failures?|warnings?|warn|errorRows|lastError|skipped|rc|exit|errno)\s*[:=]\s*(?:0|none|false|null|-)\b|跳過\s*[:：=]\s*\d+|跳过\s*[:：=]\s*\d+|無錯誤|无错误|無異常|无异常|沒有失敗|没有失败|沒有錯誤|没有错误|零失敗|零錯誤)""", RegexOption.IGNORE_CASE)
private val logHardErrorRegex = Regex("""(\b(?:FATAL|ERRORS?|FAILURES?|FAILED|CANNOT (?:BACKUP|BACK UP|RESTORE|READ|WRITE)|EXCEPTION|PANIC|SEGFAULT|ABORTED|PERMISSION[\s_]+DENIED|TIMED[\s_]+OUT|BROKEN[\s_]+PIPE|OOM)\b(?!\.[a-z0-9])|\b(?:rc|exit|errno)\s*[:=]\s*[1-9]\d*\b|(?:失敗|失败|錯誤|错误|未完成|損毀|损坏)\s*[:：=]\s*[1-9]\d*|備份失敗|备份失败|恢復失敗|恢复失败|上傳失敗|上传失败|下載失敗|下载失败|壓縮失敗|压缩失败|解壓失敗|解压失败|校驗失敗|校验失败|校驗不符|校验不符|連線失敗|连接失败|認證失敗|认证失败|讀取失敗|读取失败|寫入失敗|写入失败|操作失敗|操作失败|執行失敗|执行失败|失敗原因|失败原因|發生錯誤|发生错误|權限不足|权限不足|空間不足|空间不足|無法讀取|无法读取|無法寫入|无法写入|檔案損毀|文件损坏|連線逾時|连接超时|讀取逾時|读取超时|崩潰|崩溃|✕|❌)""", RegexOption.IGNORE_CASE)
private val logSoftWarnRegex = Regex("""(\b(?:WARN|WARNINGS?|RETRYING)\b(?!\.[a-z0-9])|包含\s*keystore|keystore.*(?:閃退|闪退|失敗|失败|遺失|遗失|失效|不完整)|可能閃退|可能闪退|警告|重試中|重试中|重試第|重试第|降級|降级|部分成功|部分失敗|部分失败|略過執行中|跳过运行中|已中斷|已中断|⚠)""", RegexOption.IGNORE_CASE)

private val guardError = Regex(
    """凍結守護失去資料一致性|冻结守护失去(?:数据|资料)一致性|Freeze guard cannot guarantee data consistency|""" +
        """Не удалось (?:включить блокировку сети|подтвердить, что приложение оставалось замороженным|проверить состояние ContentProvider и защиту от заморозки)|""" +
        """сбой очистки данных или проверки остановки/заморозки|Служба заморозки потеряла гарантию целостности данных|""" +
        """網路阻斷啟動失敗|网络阻断启动失败|凍結確認失敗|冻结确认失败|凍結失敗|冻结失败|無法確認.*(?:凍結保護|維持凍結)|无法确认.*(?:冻结保护|维持冻结)|""" +
        """(?i:failed to enable network block|freeze check failed|cannot confirm (?:that )?the app stayed frozen|could not verify ContentProvider status and freeze protection)|RESTORE_UID_FROZEN_FAILED|NET_GUARD_FAILED"""
)
private val guardWarning = Regex(
    """凍結守衛不可用|冻结守卫不可用|Freeze guard unavailable|Защита заморозкой недоступна|RESTORE_FREEZE_UNAVAILABLE|""" +
        """上次守護狀態未完全復原|上次守护状态未完全复原|Previous daemon state not fully recovered|Предыдущее состояние службы восстановлено не полностью"""
)
private val operationOutcomeError = Regex(
    // Package Manager, archive validation, and metadata.
    """(?<![\p{L}\p{N}_])Успешно:\s*\d+,\s*пропущено:\s*\d+,\s*ошибок:\s*[1-9]\d*\b|""" +
        """(?:安裝|安装)(?:失敗|失败|提交結果不明|提交结果不明)|APK更新(?:失敗|失败)|沒有安裝無法恢復|没有安装无法恢复|""" +
        """(?:恢復|恢复|還原)(?:未完成|路徑.*無效|路径.*无效|路徑不安全|路径不安全)|(?:封存|归档)成[員员]路[徑径]被拒[絕绝]|""" +
        """(?:壓縮資料|压缩数据|tar)\s*格式(?:不完整|無效|无效)|解包(?:失敗|失败)|(?:壓縮包|压缩包)不支持解[壓压](?:縮|缩)?|""" +
        """(?:缺少|遺失|遗失)(?:遠端|远端)?(?:檔案|文件)|(?:來源檔案|来源文件)不可用|格式(?:錯誤|错误)|""" +
        """(?:封裝|封装|打包|校驗|校验|驗證|验证|解析|目錄建立|目录建立|查詢|查询|獲取|获取|初始化|讀回|读回|設置|设置|回滾|回滚|格式檢查|格式检查|路徑檢查|路径检查)[^\n]{0,24}(?:失敗|失败)|""" +
        """(?:無法|无法)(?:建立|创建|保存|套用|復原|复原|確認媒體|确认媒体)|(?:媒體清單|媒体清单|資料夾|文件夹|壓縮包|压缩包)(?:遺失|遗失)|""" +
        // SMB / WebDAV and local filesystem failures.
        """(?:遠端|远端)\s*(?:下載中斷|下载中断|檔案長度與清單不符|文件长度与清单不符|串流(?:還原|还原)停止|[連连][線接]／LAN 路由／(?:伺服器|服务器)[狀状][態态]已[變变]更|(?:檔案讀取|文件读取)(?:失敗|失败)|""" +
        """串流(?:恢復|恢复)已因 LAN.*中止|LAN 路由／(?:位址|地址)已[變变]更)|""" +
        """(?:(?i:SMB|WebDAV|WiFi)|通訊|通讯)\s*(?:(?i:managed)\s*)?(?:串流|恢復|恢复|備份|备份)\s*(?:失敗|失败|逾時|超时|中斷|中断)|""" +
        """(?:權限|权限)(?:拒[絕绝]|[處处]理(?:失敗|失败))|""" +
        """(?i:\b(?:NT_STATUS_(?:ACCESS_DENIED|LOGON_FAILURE|IO_TIMEOUT|CONNECTION_(?:DISCONNECTED|RESET)|NETWORK_NAME_DELETED|DISK_FULL)|EACCES|EPERM|ENOSPC|EROFS|ECONNRESET|ETIMEDOUT|SecurityException|SSLHandshakeException)\b|""" +
        """\bHTTP\s*(?:401|403|408|429|5\d\d)\b|connection (?:reset|refused)|no route to host|no space left on device|no such file or directory|read-only file system|input/output error)|""" +
        // Restore guard, app state, and batch completion.
        """(?:無法|无法)安全停止|(?:批量[備备]份|批量(?:恢復|恢复))(?:中止|部分完成|因[^\n]{0,60}停止)|""" +
        """AppState\s*(?:還原失敗|还原失败|驗證不一致|验证不一致|驗證失敗|验证失败|整輪摘要產生失敗|整轮摘要产生失败|快照[^\n]{0,20}(?:失敗|失败))|不一致\s*[:：=]\s*[1-9]\d*|""" +
        """(?:(?:工作)?退出[碼码]|Exit code)(?:\s*[:：=]\s*|\s+)(?!(?:75|130|143)(?!\d))[1-9]\d*|APK(?:安裝|安装)/[驗验][證证][異异]常\s*[:：]\s*[1-9]\d*|\b(?:install_failed_not_installed|upgrade_install_failed_existing_package_used|upgrade_android_sdk_incompatible)\b"""
)
private val operationOutcomeWarning = Regex(
    """AppState.*(?:部分|疑似(?:系統|系统)限制)\s*[:：=]\s*[1-9]\d*|AppState\s*(?:套用時未能確認|套用时未能确认|疑似(?:系統|系统)限制[:：])|""" +
        """(?:恢復|恢复|還原).*(?:(?:不支援|不支持)(?!\s*[:：=]\s*0\b)|結果不確定|结果不确定)|""" +
        """(?:上傳|上传|下載|下载)中[斷断].*(?:等待|重[試试])|(?:從頭重傳|从头重传)|缺少清[冊册]，已略[過过]|停止後又被喚醒|停止后又被唤醒|(?:Media\s*未(?:恢復|恢复))"""
)

// The diagnostic viewer and its filters consume the same backend record.
internal fun diagnosticHighlight(level:String):Int = when(level) {
    "ERROR", "FATAL", "E", "F" -> 2
    "WARN", "WARNING", "W" -> 1
    else -> 0
}

// Raw console history can contain Android threadtime records and tagged
// records. A declared level wins even when a warning mentions "failed".
private val declaredLogLevel = Regex(
    """^(?:(?:\d{4}-)?\d{2}-\d{2}[ T]\d{2}:\d{2}:\d{2}(?:\.\d+)?\s+\d+\s+\d+\s+([VDIWEF])\s+[^:\r\n]{1,160}:|""" +
        """\[(ERROR|FATAL|WARN|WARNING|INFO|DEBUG|VERBOSE|TRACE|[VDIWEF])\](?:\s|$))"""
)

// Old logs may predate the current language selection. Compare complete
// catalog messages and typed fields, without opening every full UI catalog.
private object LegacyEventLevel {
    private val messages = buildMap {
        for(message in LegacyLogStrings.errors)put(message,2)
        for(message in LegacyLogStrings.warnings)put(message,1)
        for(message in LegacyLogStrings.qq)put(message,1)
    }.entries.groupBy { it.key.last() }
    private val exits = Regex(
        "(?:" + LegacyLogStrings.exitCodes.joinToString("|") { Regex.escape(it) } +
            """)(?:\s*[:：=]\s*|\s+)(-?[0-9]+)"""
    )
    private val results = LegacyLogStrings.counters.groupBy { it.first() }.mapValues { (_,templates) ->
        templates.map { template ->
            val parts=template.split("{0}","{1}","{2}").map { Regex.escape(it) }
            Regex(parts[0]+"[0-9]+"+parts[1]+"[0-9]+"+parts[2]+"([0-9]+)"+parts[3])
        }
    }
    fun parse(line:String):Int? {
        // Some restore records prepend the package and archive entry.
        for((message,level) in messages[line.last()].orEmpty()){
            val start=line.length-message.length
            if((start==0 || start>0 && line[start-1].isWhitespace()) && line.endsWith(message))return level
        }
        val body=line.substringAfterLast(" · ").trimStart().let { if(it.startsWith('['))it.substringAfter("] ") else it }
        if(body.isEmpty())return null
        if(body.last().isDigit()){
            val code=exits.matchEntire(body)?.groupValues?.get(1)?.toIntOrNull()
            if(code!=null)return when(code){0,75,130,143->0;else->2}
        }
        for(pattern in results[body.first()].orEmpty()){
            val failed=pattern.matchEntire(body)?.groupValues?.get(1)?:continue
            return if(failed.any { it!='0' })2 else 0
        }
        return null
    }
}

internal fun classifyLogAnomaly(raw:String):Int {
    val trimmed=raw.trim()
    if(trimmed.isEmpty())return 0
    if(trimmed[0]=='[' || trimmed[0].isDigit())declaredLogLevel.find(trimmed)?.let {
        return diagnosticHighlight(it.groups[1]?.value ?: it.groupValues[2])
    }
    LegacyEventLevel.parse(trimmed)?.let { return it }
    if(trimmed.startsWith("QQ backup/restore may fail or lose chat history") ||
        trimmed.startsWith("Бэкап/восстановление QQ может завершиться ошибкой") ||
        trimmed.startsWith("QQ可能恢復備份失敗或是丟失聊天記錄") ||
        trimmed.startsWith("QQ可能恢复备份失败或是丢失聊天记录"))return 1
    val cleaned=logBenignZeroRegex.replace(trimmed," ")
    return when {
        guardError.containsMatchIn(cleaned) || logHardErrorRegex.containsMatchIn(cleaned) || operationOutcomeError.containsMatchIn(cleaned) -> 2
        guardWarning.containsMatchIn(cleaned) -> 1
        operationOutcomeWarning.containsMatchIn(cleaned) -> 1
        logNormalSkipRegex.containsMatchIn(trimmed) -> 0
        logSoftWarnRegex.containsMatchIn(cleaned) -> 1
        else -> 0
    }
}

@Immutable data class NativeLogRow(val id:String,val text:AnnotatedString,val layout:android.text.StaticLayout,val divider:Boolean=false,val from:Long=-1L,val anomalyLevel:Int?=null) {
    fun advance(gap:Int):Int=layout.height+if(divider)gap*3 else gap
}

private const val logDividerPrefix = """[ \t]*(?:\[?(?:\d{4}-\d{2}-\d{2}[ T])?\d{2}:\d{2}:\d{2}(?:\.\d+)?\]?[ \t]*)?"""
private val elapsedLogPattern = Regex(logDividerPrefix +
    """(_{3,})[ \t]*已[經经]用[時时][：:][ \t]*(?:不到 1 秒|(?:-?\d+天)?(?:-?\d{1,2}[時时])?(?:-?\d{1,2}分)?-?\d{1,2}秒)[ \t]*(_{3,})[ \t]*""")
private val englishElapsedLogPattern = Regex(logDividerPrefix +
    """(_{3,})[ \t]*(?:Already *)?Elapsed: *(?:< *)?(?:\d+d *)?(?:\d+h *)?(?:\d+m *)?\d+s *(_{3,})[ \t]*""")
private val plainLogDivider = Regex(logDividerPrefix + """(_{36}|_{39})[ \t]*""")

private class LogDividerRules(val ranges: List<IntRange>)

private fun logDividerRules(line: String): LogDividerRules? {
    if ("___" !in line) return null
    val match = (when {
        '已' in line -> elapsedLogPattern
        "Elapsed:" in line -> englishElapsedLogPattern
        else -> plainLogDivider
    }).matchEntire(line) ?: return null
    return LogDividerRules((1 until match.groups.size).map { match.groups[it]!!.range })
}

// Measure with the actual renderer: fallback fonts, bold spans and device font scale affect the width.
private inline fun elapsedRuleScale(fits: (Float) -> Boolean): Float {
    if (fits(1f)) return 1f
    if (!fits(0f)) return 0f
    var low = 0f
    var high = 1f
    repeat(7) {
        val middle = (low + high) / 2
        if (fits(middle)) low = middle else high = middle
    }
    return low
}

private fun LogDividerRules.scaleNative(source: android.text.SpannableString, scale: Float): android.text.SpannableString {
    if (scale == 1f) return source
    val result = android.text.SpannableString(source)
    for (range in ranges) {
        result.setSpan(android.text.style.ScaleXSpan(scale), range.first, range.last + 1, android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
    }
    return result
}

private fun LogDividerRules.scaleCompose(line: AnnotatedString, scale: Float): AnnotatedString = buildAnnotatedString {
    append(line)
    if (scale != 1f) {
        val style = SpanStyle(
            textGeometricTransform = androidx.compose.ui.text.style.TextGeometricTransform(scaleX = scale),
            letterSpacing = 0.sp
        )
        for (range in ranges) addStyle(style, range.first, range.last + 1)
    }
}

@Composable internal fun NativeSelectableLogText(line: String, style: TextStyle) {
    NativeSelectableLogText(remember(line) { AnnotatedString(line) }, style)
}

@Composable internal fun NativeSelectableLogText(line: AnnotatedString, style: TextStyle) {
    val rules = remember(line.text) { logDividerRules(line.text) }
    if (rules == null) {
        BasicText(line, Modifier.fillMaxWidth(), style = style)
        return
    }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val width = constraints.maxWidth
        val measurer = rememberTextMeasurer()
        val display = remember(line, style, width, measurer) {
            val scale = elapsedRuleScale { candidate ->
                val measured = measurer.measure(rules.scaleCompose(line, candidate), style = style, softWrap = false)
                measured.multiParagraph.maxIntrinsicWidth <= width - 1
            }
            rules.scaleCompose(line, scale)
        }
        BasicText(display, Modifier.fillMaxWidth(), style = style)
    }
}

internal fun prepareNativeLog(n:JSONObject,foreground:Color,width:Int,textSize:Float):NativeLogRow {
    val lightSurface=foreground.luminance()<.45f
    val errorColor=if(lightSurface)Color(0xFFDC2626) else Color(0xFFF87171)
    val isError=n.optBoolean("error")
    fun adaptSpanColor(raw:Long):Color {
        if(raw==0L)return foreground
        val base=Color(raw.toInt())
        return if(lightSurface && base.luminance()>.46f) androidx.compose.ui.graphics.lerp(base,Color(0xFF0F172A),.48f) else base
    }
    val text=buildAnnotatedString {
        val spans=n.optJSONArray("spans")
        if(spans==null||spans.length()==0)append(n.getString("label"))
        else for(i in 0 until spans.length()) {
            val run=spans.getJSONObject(i)
            withStyle(SpanStyle(color=if(isError)errorColor else adaptSpanColor(run.optLong("color")),fontWeight=FontWeight(run.optInt("weight",400).coerceIn(100,900)))){append(run.getString("text"))}
        }
    }
    val layout=terminalLayout(text,if(isError)errorColor else foreground,width,textSize)
    return NativeLogRow(n.getString("id"),text,layout,n.optBoolean("divider"),n.optLong("from",-1L),
        n.optInt("anomalyLevel",-1).takeIf{it in 0..2})
}

// Align all terminal messages, including old replay rows with nested padding.
// Only the rendered slice changes. Copy, search and the recording use source.
internal fun terminalLayout(source:AnnotatedString,foreground:Color,width:Int,textSize:Float):android.text.StaticLayout {
    val first=source.text.indexOfFirst { it!=' ' && it!='\t' && it!='\u3000' }
    val text=if(first==0)source else source.subSequence(if(first<0)source.length else first,source.length)
    val styled=android.text.SpannableString(text.text)
    for(span in text.spanStyles){
        styled.setSpan(android.text.style.ForegroundColorSpan(span.item.color.toArgb()),span.start,span.end,android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        if((span.item.fontWeight?.weight?:400)>=600)styled.setSpan(android.text.style.StyleSpan(android.graphics.Typeface.BOLD),span.start,span.end,android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
    }
    val paint=android.text.TextPaint(android.graphics.Paint.ANTI_ALIAS_FLAG or android.graphics.Paint.SUBPIXEL_TEXT_FLAG).apply{this.textSize=textSize;color=foreground.toArgb();typeface=android.graphics.Typeface.DEFAULT}
    val rules = logDividerRules(text.text)
    val display = if (rules == null) styled else {
        val scale = elapsedRuleScale { candidate ->
            android.text.Layout.getDesiredWidth(rules.scaleNative(styled, candidate), paint) <= width
        }
        rules.scaleNative(styled, scale)
    }
    return android.text.StaticLayout.Builder.obtain(display,0,display.length,paint,width.coerceAtLeast(1)).setIncludePad(false).setBreakStrategy(android.text.Layout.BREAK_STRATEGY_HIGH_QUALITY).build()
}
