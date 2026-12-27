"""Terminal status and isolated authorization window checks, without device access."""
from pathlib import Path
import unittest

if __package__:
    from .kotlin_fixture import run_kotlin_fixture
else:
    from kotlin_fixture import run_kotlin_fixture


SOURCE = Path(__file__).resolve().parents[1] / "webview/app/src/main/java"


def source(name):
    return (SOURCE / (name + ".kt")).read_text(encoding="utf8")


class ConsoleSummaryTest(unittest.TestCase):
    def test_startup_recovery_warning_follows_current_ui_language(self):
        import json
        page = source("NativeConsolePage")
        renderer = page[page.index("internal class RecoveryWarningText"):page.index("internal class NativeConsolePage")]
        key = "上次守護狀態未完全復原，已保留復原紀錄"
        tables = Path(__file__).resolve().parents[1] / "i18n"
        forms = [json.loads((tables / (lang + ".json")).read_text("utf8"))[key]
                 for lang in "zh-TW zh-CN en ru id pt-BR es ja".split()]
        self.assertEqual(len(set(forms)), 8)
        run_kotlin_fixture(renderer + """
fun main(){
    val forms=listOf(""" + ", ".join(json.dumps(s, ensure_ascii=False) for s in forms) + """)
    val locales=forms.indices.map{it.toString()}
    for(target in locales){
        val warning=RecoveryWarningText(locales,{key,locale->check(key==forms.first());forms[locale.toInt()]},target)
        for(line in forms){
            check(warning.render(" "+line)==" "+forms[target.toInt()])
            check(warning.render("/"+line)=="/"+line)
        }
    }
}
""")


    def test_console_job_change_discards_queued_anomaly_batch(self):
        page = source("NativeConsolePage")
        reset = page[page.index("    @Volatile private var logBase"):page.index("    private var direction=")]
        flush = page[page.index("            fun flush()"):page.index("            var incompleteHistory=false")]
        run_kotlin_fixture("""
class JSONObject(val base:Long) {
    fun optLong(key:String, fallback:Long)=if(key=="logBase")base else fallback
}
fun obj(vararg fields:Pair<String,Any>)=JSONObject(0)
class Console {
    val closed=java.util.concurrent.atomic.AtomicBoolean(false)
    val session=this
    val queue=mutableListOf<()->Unit>()
    fun execute(block:()->Unit){queue.add(block)}
    fun emit(){}
    var history:JSONObject?=JSONObject(0)
    val historic=mutableListOf("old")
    val live=mutableListOf("old")
    var historyRevision=0L
    var archiveEnd=0L
    var liveCharacters=3
    var direction="read"
    var streamProgress="old"
    var progress="old"
    var anomalyScanStarted=true
    var anomalyScanning=true
    var anomalyIncomplete=true
    var failures=63
    fun resetRunSnapshot(){failures=-1}
    fun resetOverlayTelemetry(){}
    val anomalyMap=mutableMapOf(1L to JSONObject(0))
""" + reset + """
    fun enqueue(offset:Long){
        val base=logBase
        val batch=arrayListOf(Triple(offset,"failure",2))
""" + flush + """
        flush()
    }
    fun verify(){
        enqueue(4L)
        check(switchLog(JSONObject(100)))
        check(history==null && historic.isEmpty() && live.isEmpty() && liveCharacters==0)
        check(!anomalyScanning && !anomalyScanStarted && !anomalyIncomplete && failures==-1)
        check(archiveEnd==100L && direction=="live" && streamProgress.isEmpty())
        enqueue(105L)
        queue.reversed().forEach{it()}
        check(!switchLog(JSONObject(100)))
        check(anomalyMap.keys==setOf(105L))
    }
}
fun main(){Console().verify()}
""")


    def test_console_footer_and_log_labels(self):
        menu = source("NativeMenuPage")
        body = menu[menu.index("    private fun logOptions("):menu.index("    private fun selectLogFiles()")]
        self.assertIn('logOptions(logFiles.drop(logFilePage*256).take(256))', menu)
        doc = source("NativeDocument")
        self.assertIn('fullWidthCompletion(screen.optString("key"),footer.size))Modifier.fillMaxWidth()', doc)
        rule = doc[doc.index("private fun fullWidthCompletion("):doc.index("internal fun JSONArray.nodes()")]
        run_kotlin_fixture(rule + body + """
fun main() {
    check(fullWidthCompletion("console",1))
    check(fullWidthCompletion("tool:Stats_Dispatch:0",1))
    check(fullWidthCompletion("tool:Check_json:1",1))
    check(!fullWidthCompletion("tool:Stats_Dispatch:0",2))
    check(!fullWidthCompletion("console",2))
    check(!fullWidthCompletion("menu:logs",1))
    val files = listOf("run_a/main.log","run_a/sub/main.log","run_a/sub/one.log")
    check(logOptions(files).map{it.first} == files)
    check(logOptions(files).map{it.second} == listOf("main.log","sub/main.log","sub/one.log"))
    val mixed = listOf("run_a/main.log","run_b/main.log")
    check(logOptions(mixed).map{it.second} == mixed)
    check(logOptions(listOf("run/a.log")).single().second == "a.log")
    check(logOptions(emptyList()).isEmpty())
}
""")

    def test_only_verified_clean_success_is_green(self):
        run_kotlin_fixture(source("OverlayArchiveEstimate").partition("\n")[2] + """
fun main() {
    val outcomes = mapOf(
        "failed" to ConsoleHealth.FAILED, "partial" to ConsoleHealth.PARTIAL,
        "cancelled" to ConsoleHealth.CANCELLED, "deferred" to ConsoleHealth.DEFERRED,
        "skipped" to ConsoleHealth.SKIPPED, "" to ConsoleHealth.UNKNOWN,
        "unknown" to ConsoleHealth.UNKNOWN, "success" to ConsoleHealth.CLEAR
    )
    for ((outcome, expected) in outcomes) {
        check(ConsoleHealth.resolve(outcome, 0, false, false) == expected)
        check(ConsoleHealth.resolve(outcome, 4, false, false) == ConsoleHealth.ISSUES)
        for (count in listOf(-1, 0, 1)) for (scanning in listOf(false, true)) for (incomplete in listOf(false, true)) {
            val status = ConsoleHealth.resolve(outcome, count, scanning, incomplete)
            check((status == ConsoleHealth.CLEAR) == (outcome == "success" && count == 0 && !scanning && !incomplete))
        }
    }
    check(ConsoleHealth.resolve("failed", -1, false, true) == ConsoleHealth.FAILED)
    check(ConsoleHealth.resolve("success", -1, false, true) == ConsoleHealth.UNKNOWN)
    check(ConsoleHealth.resolve("success", 0, true, false) == ConsoleHealth.SCANNING)
    check(OverlayJobState.resolve("", "", true, 0, false) == OverlayJobState.ENDED)
    check(OverlayJobState.resolve("", "", false, null, true) == OverlayJobState.WAITING)
    val full = RunSuccessRate.resolve(109, 0, 0, 109)!!
    check(full.percentText == "100%" && full.tone == RunSuccessRate.Tone.FULL && full.fractionText == "109/109")
    val partial = RunSuccessRate.resolve(999, 1, 0, 1000)!!
    check(partial.percentText == "99.9%" && partial.tone == RunSuccessRate.Tone.PARTIAL)
    val zero = RunSuccessRate.resolve(0, 3, 1, 4)!!
    check(zero.percentText == "0%" && zero.tone == RunSuccessRate.Tone.FAILED && zero.skipped == 1)
    check(RunSuccessRate.resolve(0, 0, 2, 2)!!.percentText.isEmpty())
    check(RunSuccessRate.resolve(2,0,1,3)!!.percentText.isEmpty())
    check(RunSuccessRate.resolve(5,0,95,100)!!.fractionText=="100/100")
    check(RunSuccessRate.resolve(0,0,100,100)!!.fractionText=="100/100")
    check(RunSuccessRate.resolve(3,1,5,100)!!.fractionText=="9/100")
    check(partial.fractionText=="999/1000")
    val interrupted = RunSuccessRate.resolve(5,0,0,100)!!
    check(interrupted.percentText.isEmpty() && interrupted.fractionText=="5/100")
    check(RunSuccessRate.resolve(0,0,0,100)!!.percentText.isEmpty())
    check(RunSuccessRate.resolve(1,Int.MAX_VALUE,0,100)==null)
    check(RunSuccessRate.resolve(1,1,1,3)!!.percentText=="50.0%")
    check(RunSuccessRate.resolve(-1, 0, 0, 1) == null)
    val parsed = RunSuccessRate.parseEvent("WEBUI_EVENT RUN_SUMMARY succeeded=108 failed=1 skipped=2 total=111")!!
    check(parsed.contentEquals(intArrayOf(108, 1, 2, 111)))
    check(RunSuccessRate.parseEvent("WEBUI_EVENT RUN_SUMMARY succeeded=0 failed=0 skipped=0 total=0") == null)
}
""")

    def test_console_and_replay_use_the_same_status_rules(self):
        page = source("NativeConsolePage")
        node = page[page.index('.put("anomalyCount"'):page.index('c.node("console:heading"')]
        for key in ("anomalyScanning", "anomalyIncomplete"):
            self.assertIn(f'.put("{key}",{key})', node)
        doc = source("NativeCompletionCard")
        self.assertIn('n.optInt("anomalyCount",-1)', doc)
        self.assertIn("ConsoleHealth.resolve(outcome,summaryAnomalies", doc)
        self.assertNotIn('if(pendingComplete)"作業已完成"', page)
        missing = doc[doc.index("&& outcome.isEmpty()"):doc.index("&& outcome.isNotEmpty()")]
        self.assertIn('"工作已結束"', missing)
        self.assertIn('"等待操作"', missing)
        self.assertNotIn('"作業已完成"', missing)

    def test_console_window_is_frozen_ordered_and_bounded(self):
        # Use the real transport and count object construction, including spans.
        window = source("NativeConsoleWindow").split("import java.util.IdentityHashMap", 1)[1]
        run_kotlin_fixture("""
import java.util.IdentityHashMap
object NativeLogCache { const val MAX_ROWS=850 }
object NativeLogDecoder { class Run(var text:String,val color:Long,val weight:Int) }
class JSONObject {
    companion object { var count=0 }
    init { count++ }
    private val data=linkedMapOf<String,Any>()
    fun get(k:String)=data.getValue(k)
    fun getString(k:String)=get(k) as String
    fun getJSONObject(k:String)=get(k) as JSONObject
    fun getJSONArray(k:String)=get(k) as JSONArray
    fun has(k:String)=k in data
    fun put(k:String,v:Any)=apply{data[k]=v}
    override fun toString():String=error("unexpected serialization")
}
class JSONArray {
    companion object { var count=0 }
    init { count++ }
    val data=mutableListOf<JSONObject>()
    fun length()=data.size
    fun put(x:JSONObject)=apply{data.add(x)}
    fun getJSONObject(i:Int)=data[i]
}
""" + window + """
fun main(){
    val incoming=NativeLogDecoder.Run("成功 / Éxito",0xFFAABBCCL,700)
    val source=mutableListOf(incoming)
    val offset=9_000_000_000L
    val lines=(0..807).map{ NativeConsoleLine("control-"+it,"成功 / Éxito",it%3,offset+it,offset+it+1,source) }
    val current=ArrayDeque(lines.take(800))
    val initial=NativeLogWindow(1,current)
    incoming.text="unexpected";source.clear();current.clear()
    val heading=JSONObject().put("kind","heading")
    val status=JSONObject().put("kind","loading")
    val controls=JSONArray().put(heading).put(status)
    val screen=JSONObject().put("key","console")
    val model=JSONObject().put("screen",screen)
    val worker=NativeLogNodes()
    fun attach(frame:NativeLogWindow?):JSONArray {
        screen.put("nodes",controls)
        worker.attach(model,frame)
        check(controls.length()==2 && controls.getJSONObject(1)===status)
        val rows=screen.getJSONArray("nodes")
        check(rows.getJSONObject(0)===heading && rows.getJSONObject(rows.length()-1)===status)
        return rows
    }
    val first=attach(initial)
    check(first.length()==802)
    for(i in 0 until 800){
        val row=first.getJSONObject(i+1)
        check(row.getString("id")=="control-"+i && row.getString("kind")=="log")
        check(row.get("from")==offset+i && row.get("next")==offset+i+1)
        check(row.get("anomalyLevel")==i%3 && row.has("error")==(i%3==2))
        if(row.has("error"))check(row.get("error")==true)
        val span=row.getJSONArray("spans").getJSONObject(0)
        check(span.getString("text")==row.getString("label") && span.getString("text")=="成功 / Éxito")
        check(span.get("weight")==700 && span.get("color")==0xFFAABBCCL)
    }
    val count=JSONObject.count
    val lists=JSONArray.count
    repeat(10) {
        val other=attach(NativeLogWindow(1,lines.take(800)))
        check((1..800).all{other.getJSONObject(it)===first.getJSONObject(it)})
    }
    check(JSONObject.count==count && JSONArray.count==lists+10)
    val shifted=attach(NativeLogWindow(1,lines.drop(8)))
    check(JSONObject.count==count+16 && JSONArray.count==lists+19)
    check(shifted.getJSONObject(1)===first.getJSONObject(9))
    val replacement=NativeConsoleLine("control-8","changed",1,0,1,emptyList())
    val replaced=attach(NativeLogWindow(1,listOf(replacement)))
    check(replaced.getJSONObject(1).getString("label")=="changed")
    check(attach(null)===controls)
    check(attach(initial).getJSONObject(1)!==first.getJSONObject(1))
    check(runCatching{attach(NativeLogWindow(3,lines))}.isFailure)
    check(runCatching{attach(NativeLogWindow(1,lines+lines))}.isFailure)
    screen.put("key","transition")
    check(runCatching{attach(initial)}.isFailure)
    check(attach(null)===controls)
}
""")
        session = source("NativeSession")
        self.assertIn("logs==null && replay", session)
        self.assertIn("logs==null && it.length<=65536", session)
        page = source("NativeConsolePage")
        self.assertIn("if(history!=null)historic else live", page)
        self.assertNotIn("historic.toList() else live.toList()", page)
        activity = (SOURCE.parents[3] / "MainActivity.java").read_text(encoding="utf8")
        self.assertLess(activity.index("NativeModelSnapshot.layoutCopy(source)"), activity.index("logNodes.attach(value,logs)"))
        self.assertLess(activity.index("logNodes.attach(value,logs)"), activity.index("NativeChrome.prepare(value,"))

    def test_log_cache_and_completion_inputs_use_exact_fields(self):
        logs = source("NativeLogLayout")
        cache = logs[logs.index("class NativeLogCache"):logs.index("internal fun nativeLogPosition(")]
        done = source("NativeCompletionCard")
        snapshot = done[done.index("@Immutable"):done.index("@Composable")]
        overlay = source("NativeRenderJson").split("internal fun ", 1)[1]
        run_kotlin_fixture("""
annotation class Immutable
typealias AnnotatedString=String
fun buildAnnotatedString(body:StringBuilder.()->Unit)=buildString(body)
enum class Color { White, Black }
class JSONObject {
    private val data=linkedMapOf<String,Any>()
    fun keys()=data.keys.iterator()
    fun get(k:String)=data.getValue(k)
    fun getString(k:String)=get(k) as String
    fun put(k:String,v:Any)=apply{data[k]=v}
    fun optLong(k:String,d:Long=0L)=data[k] as? Long ?: d
    fun optBoolean(k:String,d:Boolean=false)=data[k] as? Boolean ?: d
    fun optString(k:String)=data[k] as? String ?: ""
    fun optInt(k:String,d:Int)=data[k] as? Int ?: d
    fun optJSONArray(k:String)=data[k] as? JSONArray
    override fun toString():String=error("render path serialized input")
}
class JSONArray(val values:List<JSONObject>) {
    fun length()=values.size
    fun getJSONObject(i:Int)=values[i]
}
class NativeLogRow(val id:String,val text:String,val divider:Boolean,val from:Long,val anomalyLevel:Int?){
    fun advance(gap:Int)=12+gap
}
var layouts=0
fun prepareNativeLog(n:JSONObject,foreground:Color,width:Int,textSize:Float):NativeLogRow {
    layouts++
    return NativeLogRow(n.getString("id"),n.getString("label"),n.optBoolean("divider"),
        n.optLong("from",-1L),n.optInt("anomalyLevel",-1).takeIf{it in 0..2})
}
""" + cache + snapshot + "internal fun " + overlay + """
fun main(){
    val cache=NativeLogCache()
    val span=JSONObject().put("text","text").put("weight",400).put("color",1L)
    val input=(0..15).map{JSONObject().put("id","control-"+it).put("label","line"+it)}
    input[8].put("spans",JSONArray(listOf(span)))
    fun render(epoch:String="a",ink:Color=Color.White,width:Int=300,size:Float=12f,gap:Int=2,
               rows:List<JSONObject> = input):List<NativeLogChunk>{
        cache.begin(epoch,ink,width,size)
        return cache.finish(rows.map{cache.row(it.copyForRender())},gap)
    }
    val initial=render()
    check(layouts==16 && initial.size==2)
    repeat(100){check(render()===initial)}
    check(layouts==16)
    fun changed(edit:()->Unit){
        val old=render()
        val before=layouts
        edit()
        val new=render()
        check(layouts==before+1 && old[0]===new[0] && old[1]!==new[1])
        check(render()===new)
    }
    changed{span.put("color",2L)}
    changed{span.put("weight",700)}
    changed{span.put("text","changed")}
    changed{input[8].put("spans",JSONArray(emptyList()))}
    changed{input[8].put("anomalyLevel",2)}
    changed{input[8].put("error",true)}
    changed{input[8].put("divider",true)}
    changed{input[8].put("from",42L)}
    changed{input[8].put("label","edited")}
    check(render()[1].rows.first().anomalyLevel==2 && initial[1].rows.first().anomalyLevel==null)
    val beforeGap=layouts
    check(render(gap=3).first().height==120 && layouts==beforeGap)
    val previous=render()
    check(render(ink=Color.Black)[0]!==previous[0])
    check(render(width=301)[0]!==previous[0])
    check(render(size=14f)[0]!==previous[0])
    check(render(epoch="b")[0]!==previous[0])
    check(render(rows=emptyList()).isEmpty())
    check(render()[0]!==previous[0])
    check(render(rows=input.reversed())[0].id=="control-15")
    // The console keeps 800 rows. A smaller FIFO churns every row on every frame.
    val longLog=(8000 until 8808).map{JSONObject().put("id","control-"+it).put("label","long"+it)}
    val window=longLog.take(800)
    val whole=render(rows=window)
    val firstPass=layouts
    val staticFrames=List(10){render(rows=window)}
    check(layouts==firstPass){"Repeated layouts on unchanged 800-row window: "+(layouts-firstPass)}
    check(staticFrames.all{it===whole})
    val shifted=render(rows=longLog.drop(8))
    check(layouts==firstPass+8 && shifted.size==100)
    check((0 until 99).all{shifted[it]===whole[it+1]})
    val back=render(rows=window)
    check(layouts==firstPass+16 && back[1]===shifted[0])
    check(back.last()===shifted[98])
    check(render(rows=emptyList()).isEmpty())
    render(rows=window)
    check(layouts==firstPass+816)
    val raw=JSONObject().put("outcome","success").put("runSucceeded",2).put("runTotal",3)
    check(nativeCompletionState(raw,false,"0")==null)
    val state=nativeCompletionState(raw,true,"0")!!
    check(state.incomplete && state.anomalies == -1 && state.total==3 && state.succeeded==2)
    val overlay=raw.copyForRender().put("runSucceeded",3)
    check(nativeCompletionState(overlay,true,"0")!=state)
    check(nativeCompletionState(raw,true,"0")==state)
    check(nativeCompletionState(raw,true,"1")!=state)
    raw.put("anomalyCount",1)
    check(nativeCompletionState(raw,true,"0")!=state)
    raw.put("outcome","").put("finalising",true)
    check(nativeCompletionState(raw,false,"")!!.finalising)
    raw.put("pendingComplete",true)
    check(!nativeCompletionState(raw,false,"")!!.finalising)
}
""")

    def test_authorization_notices_stay_in_the_active_window(self):
        auth = source("AuthorizationPage")
        picker, page = auth[auth.index("Dialog(onDismissRequest"):].split("val managerName =", 1)
        self.assertIn("NativeToastHost(model, notice", picker)
        self.assertIn("if (!(showManualPicker && picking)) NativeToastHost(model, notice", page)
        self.assertNotIn("NativeToastBus.show(", auth)
        self.assertIn("if (notice?.id == id)", auth)
        self.assertIn("warning = true", auth)
        self.assertIn("warning = true", source("AppRootAuthorization"))
        self.assertIn("ev.warning ||", source("NativeChrome"))


if __name__ == "__main__":
    unittest.main()
