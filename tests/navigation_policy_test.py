from pathlib import Path
import re
import unittest

from kotlin_fixture import run_kotlin_fixture


ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "webview/app/src/main/java"


class NavigationPolicyTest(unittest.TestCase):
    def test_prompt_backdrop_preserves_the_active_page_and_skips_handoffs(self):
        chrome = (SOURCE / "NativeChrome.kt").read_text(encoding="utf8")
        accepts = chrome[chrome.index("internal fun NativeChrome.Prepared.canBackPrompt"):]
        accepts = accepts[:accepts.index("\n}") + 2]
        apply = chrome[chrome.index("    fun applyPrepared("):]
        apply = apply[:apply.index("\n    }") + 6]
        # Exercise the same transitions as the Binder model worker. Log-only
        # pages have no nodes left after extraction, but still have log chunks.
        fixture = r'''
class Doc(val kind:String, val epoch:String=kind, val controls:List<String> = emptyList()){
    fun optBoolean(k:String)=when(k){
        "prompt"->kind=="prompt"
        "menuHandoff"->kind=="handoff"
        "dialogOnly"->kind=="dialogOnly"
        else->false
    }
    fun has(k:String)=when(k){
        "menu"->kind=="menu"||kind=="handoff"
        "screen"->kind in listOf("console","loading","dialog","dialogOnly","prompt")
        else->k==kind
    }
    fun optJSONObject(k:String)=if(has(k))this else null
    fun optString(k:String)=if(k=="epoch")epoch else kind
    fun getJSONArray(k:String)=this
    fun length()=controls.size
    fun getJSONObject(i:Int)=Doc(controls[i])
}
fun nativeDocumentRoute(d:Doc)=d.epoch
class NativeChrome{
    data class Prepared(val data:Doc,val signature:String=data.kind,val logs:List<Int> = emptyList())
    var restoredParent:Prepared?=null
    var currentPrepared:Prepared?=null
    var handoffTerminal:Prepared?=null
    var promptBackground:Prepared?=null
    var lastMenuBackground:Prepared?=null
    var menuReturnRoute=""
    var state:Doc?=null
    var menuHandoff=false
    var contentSignature=""
''' + apply + "\n}\n" + accepts + r'''
fun main() {
    val menu=NativeChrome.Prepared(Doc("menu"))
    val disabled=NativeChrome.Prepared(Doc("handoff","menu"))
    val prompt=NativeChrome.Prepared(Doc("prompt"))
    val rows=NativeChrome.Prepared(Doc("console"),logs=listOf(1))
    val loading=NativeChrome.Prepared(Doc("loading",controls=listOf("loading")))
    with(NativeChrome()){
        fun show(p:Prepared,parent:Prepared?=null){check(applyPrepared(p,parent))}
        show(menu);show(disabled)
        check(menuHandoff && lastMenuBackground===menu && currentPrepared===menu)
        for(page in listOf(rows,Prepared(Doc("console",controls=listOf("text"))),Prepared(Doc("picker")))){
            show(page);show(prompt)
            check(promptBackground===page)
            show(prompt.copy(signature="second"))
            check(promptBackground===page)
        }
        for(page in listOf(loading,Prepared(Doc("dialogOnly")),Prepared(Doc("dialog")),Prepared(Doc("overlay")))){
            show(page);show(prompt);check(promptBackground===menu)
        }
        show(loading);show(prompt,rows);check(promptBackground===rows)
    }
}
'''
        run_kotlin_fixture("import NativeChrome.Prepared\n" + fixture)

    def test_sheet_epoch_survives_exit_and_stale_completion(self):
        document = (SOURCE / "NativeDocument.kt").read_text(encoding="utf8")
        start = document.index("@Composable internal fun NativePromptOverlay(")
        host = document[start:document.index("\n}", start) + 2]
        # Run the real host with one persistent remember slot. Deliver the first
        # completion late, after a replacement and a second dismissal.
        fixture = r'''
annotation class Composable
class JSONObject(val id:String, val sheet:Boolean=false){
    fun getString(k:String)=id
    fun optJSONObject(k:String)=this
    fun optBoolean(k:String)=sheet
}
object Backdrop
object NativeChrome { object Action }
var slot:Any?=null
class State<T>(var value:T){
    operator fun getValue(owner:Any?,property:kotlin.reflect.KProperty<*>):T=value
    operator fun setValue(owner:Any?,property:kotlin.reflect.KProperty<*>,v:T){value=v}
}
fun <T> mutableStateOf(x:T)=State(x)
@Suppress("UNCHECKED_CAST")
fun <T> remember(body:()->State<T>):State<T> {
    if(slot==null)slot=body()
    return slot as State<T>
}
fun <T> remember(a:Any?,b:Any?,body:()->T)=body()
fun SideEffect(body:()->Unit)=body()
fun key(a:String,b:String,body:()->Unit)=body()
var finish:()->Unit={}
var frame=""
fun NativeDocument(page:JSONObject,model:JSONObject,logs:List<Any>,backdrop:Backdrop,
    resumed:Boolean,dispatch:NativeChrome.Action,closingSheet:Boolean,
    onSheetHidden:()->Unit,onMotion:(Boolean)->Unit){
    frame=page.id+":"+model.id+":"+closingSheet
    finish=onSheetHidden
}
fun render(page:JSONObject?,epoch:String,expected:String){
    frame=""
    NativePromptOverlay(page,JSONObject(epoch),Backdrop,true,NativeChrome.Action){}
    check(frame==expected){frame}
}
fun main(){
    render(null,"base","")
    render(JSONObject("prompt",true),"1","prompt:1:false")
    render(null,"2","prompt:1:true")
    val stale=finish
    render(JSONObject("prompt",true),"3","prompt:3:false")
    render(null,"4","prompt:3:true")
    stale()
    render(null,"5","prompt:3:true")
    finish()
    render(null,"6","")
    render(JSONObject("ordinary"),"7","ordinary:7:false")
    render(null,"8","")
}
'''
        run_kotlin_fixture(fixture + host)

    def test_settings_back_loads_statistics_once_for_the_current_target(self):
        source = (SOURCE / "NativeMenuPage.kt").read_text(encoding="utf8")
        state = (SOURCE / "NativeMenuState.kt").read_text(encoding="utf8")
        back = source[source.index("    private fun backPanel()"):source.index("    override fun tick()")]
        load = source[source.index("    private fun backupStatsAllowed()"):source.index("        val api=session.api.fork()", source.index("    private fun loadBackupStats("))]
        stats = state[state.index("internal class NativeBackupStatsState"):state.index("    /** Builds the rendered backupStats")]
        fixture = r'''
class JSONObject(val status:String="ready",val target:String="smb"){
    fun optBoolean(k:String)=k=="idleMain"||k=="ok"
    fun optString(k:String)=when(k){"targetKey"->target;"status"->status;else->""}
    fun getJSONArray(k:String)=this
    fun length()=1
}
interface Page {fun back()}
internal class Menu:Page{
    var health=JSONObject()
    val menu=JSONObject()
    val session=this
    val connectionPrompt=this
    val otg=this
    fun keep(){}
    val backupStatsState=NativeBackupStatsState()
    var backupStatsTransport:Menu?=null
    val destinationPicker:Menu?=null
    val finished=false;val visible=true;val submissionBlocked=false;val showing=false
    var scheduleOpen=false;var scheduleHistory="";var scheduleError="";var scheduleStatus=""
    var legal="";var wallpaper=false;var theme=false;var group="";var locationChoice:String?=null
    var panel=2
    fun remember(){};fun emit(){};fun exit(){};fun close(){};fun cancel(){};fun choose(id:String){}
    fun localRestoreParent()=false;fun footerReturn()=false;fun localMode()=false
    fun stopBackupStats(){backupStatsState.cancelInFlight()}
    var requests=0
''' + back + load + r'''
        requests++
    }
}
fun main(){
    val page=Menu()
    page.back()
    check(page.panel==1 && page.requests==1)
    page.panel=2;page.back()
    check(page.requests==1)
    val state=page.backupStatsState
    check(state.finishLoad(state.epoch,"smb",JSONObject(),"smb"))
    page.panel=2;page.back()
    check(page.requests==1)
    page.health=JSONObject("offline","webdav")
    page.panel=2;page.back()
    check(page.requests==1 && !state.loading && state.stats==null)
    page.health=JSONObject("ready","webdav")
    page.panel=2;page.back()
    check(page.requests==2 && state.requestTargetKey=="webdav")
    page.back()
    check(page.panel==0 && page.requests==2)
    val oldWebDav=state.epoch
    page.health=JSONObject("ready","smb")
    page.panel=2;page.back()
    check(page.requests==3 && state.requestTargetKey=="smb")
    check(!state.finishLoad(oldWebDav,"webdav",JSONObject(target="webdav"),"smb"))
    check(state.loading && state.requestTargetKey=="smb")
    page.health=JSONObject("ready","webdav")
    page.panel=2;page.back()
    check(page.requests==4 && state.requestTargetKey=="webdav")
    check(state.finishLoad(state.epoch,"webdav",JSONObject(target="webdav"),"webdav"))
    page.panel=2;page.back()
    check(page.requests==4 && state.hasValidStatsFor("webdav"))
}
'''
        run_kotlin_fixture(stats + "}\n" + fixture)

    def test_shared_history_and_motion(self):
        policy = (SOURCE / "NativeNavigationPolicy.kt").read_text(encoding="utf8")
        checks = (ROOT / "tests/NavigationPolicyCheck.kt").read_text(encoding="utf8")
        run_kotlin_fixture(policy.partition("\n")[2] + checks.partition("\n")[2])

    def test_document_hosts_use_shared_policy(self):
        for name in ("NativeNavigation.kt", "NativeMaterialNavigation.kt"):
            self.assertIn(".acceptNativeRoute(", (SOURCE / name).read_text(encoding="utf8"))

    def test_new_pages_use_the_window_navigation_host(self):
        # Local transitions (e.g. counters) and modal dialog handlers remain valid.
        direct = re.compile(r"\b(?:NavDisplay|NavHost|PredictiveBackHandler|BackHandler)\s*\(")
        for path in SOURCE.rglob("*.kt"):
            if path != SOURCE / "NativeNavigation.kt":
                self.assertNotRegex(path.read_text(encoding="utf8"), direct,
                                    f"{path.name} must use NativeNavHost or NativePredictiveBackHandler")

    def test_page_lists_participate_in_resume(self):
        for path in SOURCE.glob("Native*.kt"):
            code = path.read_text(encoding="utf8")
            if path.name != "NativeDocument.kt":
                self.assertNotRegex(code, r"\brememberLazyListState\s*\(", path.name)
            for match in re.finditer(r"\bLazyColumn\s*\(", code):
                depth = 1
                end = match.end()
                while depth and end < len(code):
                    depth += (code[end] == "(") - (code[end] == ")")
                    end += 1
                self.assertEqual(depth, 0, path.name)
                self.assertRegex(code[match.end():end], r"\bstate\s*=", path.name)

    def test_previews_are_checked_and_inert(self):
        history = (SOURCE / "NativeBackHistory.kt").read_text(encoding="utf8")
        self.assertIn("nativePreviewParentAllowed(", history)
        self.assertLess(history.index("require(allowed(saved,restored))"),
                        history.index('saved.put("sectionRoute",restored)'))
        self.assertNotIn('saved.put("sectionRoute",explicit)', history)
        self.assertIn("lastParent?.takeIf{allowed(it.data)}", history)
        chrome = (SOURCE / "NativeChrome.kt").read_text(encoding="utf8")
        self.assertIn("pageDispatch=if(interactive)dispatch else Action{_,_->}", chrome)

    def test_return_keeps_parent_stationary(self):
        material = (SOURCE / "NativeMaterialNavigation.kt").read_text(encoding="utf8")
        self.assertIn("EnterTransition.None togetherWith slideOutHorizontally", material)
        miuix = (SOURCE / "NativeNavigation.kt").read_text(encoding="utf8")
        self.assertIn("nativeSlideFraction(scope.relativeDepth)", miuix)
