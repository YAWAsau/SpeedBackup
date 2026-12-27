"""Validate the native menu protocol allowlist."""
from pathlib import Path
import re
import unittest


class WebMenuModeTest(unittest.TestCase):
    def test_otg_offers_do_not_depend_on_connection(self):
        try:
            from .kotlin_fixture import run_kotlin_fixture
        except ImportError:
            from kotlin_fixture import run_kotlin_fixture
        root = Path(__file__).resolve().parents[1]
        src = (root / "webview/app/src/main/java/NativeOtg.kt").read_text(encoding="utf8")
        policy = src[src.index("internal class OtgOffers"):src.index("internal class NativeOtg")]
        run_kotlin_fixture(policy + """
fun main(){
    check(otgSourceLabel("本地 · Backup_zstd_0")=="OTG · Backup_zstd_0")
    check(otgSourceLabel("Local · folder · test")=="OTG · folder · test")
    check(otgSourceLabel("本地備份")=="OTG")
    val offers=OtgOffers()
    for(protocol in listOf("local","smb","webdav")){
        val key="mount1"
        val second="mount2"
        check(offers.update(setOf(key),"")==listOf(key)) { protocol }
        offers.answer(key)
        check(offers.update(setOf(key),"").isEmpty())
        check(offers.update(linkedSetOf(key,second),"")==listOf(second))
        check(offers.update(setOf(key,second),second).isEmpty())
        check(offers.update(setOf(key,second),"").isEmpty())
        check(offers.update(emptySet(),second).isEmpty())
        check(offers.update(setOf(key),"")==listOf(key))
        offers.update(emptySet(),"")
    }
}
""")
        self.assertIn('val fat=fs=="vfat"',src)
        self.assertIn('else nodes+=controls.button("otg:select:',src)
        self.assertIn('active !in keys',src)
        self.assertNotIn('backup-location',src)
        menu=(root/"rust/src/ui/web_menu.rs").read_text(encoding="utf8")
        self.assertIn('drive.is_none() && location == "remote"',menu)
        self.assertIn('drive.as_ref().map_or(output,',menu)
        self.assertIn('drive.as_ref().map_or(path,',menu)
        page=(root/"webview/app/src/main/java/NativeMenuPage.kt").read_text(encoding="utf8")
        load=page[page.index("override fun load()"):page.index("private fun choose(id:")]
        self.assertLess(load.index('health=menu.optJSONObject("health")'),load.index("backupStatsState.needsRefresh=true"))
        self.assertLess(load.index("backupStatsState.needsRefresh=true"),load.index("loadBackupStats()"))
        controller=(root/"rust/src/runtime/controller.rs").read_text(encoding="utf8")
        override = controller.split("fn apply_otg(", 1)[1].split("fn settings(", 1)[0]
        assigned = re.sub(r"\s+", "", override.split("Ok(drive)", 1)[1].split("Err(error)", 1)[0])
        self.assertIn('("Output_path",&drive.path)', assigned)
        self.assertIn('("backup_location","local")', assigned)
        self.assertIn('("remote_keep_local","0")', assigned)
        self.assertIn('otg::picker_volume(&destination)', menu)
        self.assertIn('drive.kind == "vfat"', menu)

    def test_only_supported_modes_reach_menu_setup(self):
        src = Path(__file__).resolve().parents[1] / "rust/src/ui/menu_session.rs"
        body = src.read_text(encoding="utf8")
        gate = body[body.index("if !matches!", body.index("fn manifest(")):]
        self.assertEqual(set(re.findall(r'"([a-z0-9-]+)"', gate.split("||", 1)[0])),
                         {"0", "1", "page", "local-sets", "multi", "input", "confirm"})
        self.assertLess(gate.index("invalid menu options"), gate.index("CHOICE"))

    def test_live_remote_buttons_never_queue_a_click(self):
        try:
            from .kotlin_fixture import run_kotlin_fixture
        except ImportError:
            from kotlin_fixture import run_kotlin_fixture
        root = Path(__file__).resolve().parents[1] / "webview/app/src/main/java"
        page = (root / "NativeMenuPage.kt").read_text(encoding="utf8")
        session = (root / "NativeSession.kt").read_text(encoding="utf8")
        controls = (root / "NativeModels.kt").read_text(encoding="utf8")
        for old in ("PendingBackupTap", "cancelBackupTap", "consumeBackupTap", "mayWait", "checkingRemote"):
            self.assertNotIn(old, page + session)
        self.assertIn('g.label,groupBlocked(g)', page)
        self.assertIn('if(!groupBlocked(g))', page)
        self.assertNotIn('groupBlocked(current)', page)  # readiness gates actions, not a resumed category
        self.assertIn('item.getString("label"),blocked(item)', page)
        self.assertIn('hidden(action) || blocked(action)', page)
        self.assertIn('hidden(it)||blocked(it)', page)
        policy = page[page.index("    private fun localMode()"):page.index("    private var locationChoice")]
        history = page[page.index("internal class RemoteFailureHint"):page.index("internal class NativeMenuPage") ]
        buttons = controls[controls.index("internal class NativeControls"):controls.index("    fun input(")]
        run_kotlin_fixture("""
class JSONObject {
    val data = mutableMapOf<String,Any>()
    fun put(k:String,v:Any) = apply { data[k]=v }
    fun optBoolean(k:String) = data[k] == true
    fun optString(k:String) = data[k] as? String ?: ""
}
fun obj(vararg pairs:Pair<String,Any>) = JSONObject().apply { data.putAll(pairs) }
class NativeMenuOptionGroup(val items:List<JSONObject>)
""" + history + buttons + """
}
class Menu {
    val session = this
    var finished = false
    var choices = emptyList<JSONObject>()
    val menu = obj("healthEnabled" to true)
    val health = JSONObject()
    fun localRestoreParent() = false
""" + policy + """
    fun verify() {
        val ui = NativeControls()
        val hint = RemoteFailureHint()
        menu.put("idleMain",true)
        val stats = obj("groupId" to "tools","label" to "目前備份統計","remote" to "backup")
        check(hiddenInList(stats) && !hidden(stats))
        choices=listOf(stats)
        check(resumeFromStats(stats) && statsEntry()===stats)
        check(!resumeFromStats(null) && !resumeFromStats(obj("label" to "速度測試")))
        menu.put("idleMain",false)
        check(!resumeFromStats(stats))
        menu.put("idleMain",true)
        val backup = obj("remote" to "backup")
        val upload = obj("remote" to "only")
        val local = obj("remote" to "local")
        val setup = obj("remote" to "setup")
        val group = NativeMenuOptionGroup(listOf(backup,upload))
        var clicks = 0
        for (protocol in listOf("smb","webdav")) {
            health.put("protocol",protocol)
            hint.update(protocol,"a","checking","","r1")
            check(hint.reason=="")
            for (cause in listOf("auth_failed","timeout","smb_identity_changed","access_denied","path_missing")) {
                hint.update(protocol,"a","offline",cause,"r1")
                hint.update(protocol,"a","offline","monitor_stopped","r1")
                repeat(3){hint.update(protocol,"a","checking","","r1")}
                check(hint.reason==cause)
            }
            hint.update(protocol,"a","ready","","r1")
            check(hint.reason=="")
            hint.update(protocol,"a","offline","auth_failed","r1")
            hint.update(protocol,"a","checking","","r2")
            check(hint.reason=="")
            hint.update(protocol,"a","offline","timeout","r2")
            hint.update(protocol,"b","checking","","r2")
            check(hint.reason=="")
            hint.update(protocol,"b","offline","timeout","r2")
            hint.update("local","b","local","","r2")
            check(hint.reason=="")
            for (status in listOf("checking","offline","","checking")) {
                health.put("status",status)
                check(groupBlocked(group) && blocked(backup) && blocked(upload) && blocked(stats))
                check(!blocked(setup) && hidden(local))
                ui.begin()
                val id = ui.button("backup","Backup",blocked(backup)){clicks++}.optString("id")
                ui.action(id,"click","",0)
                health.put("status","ready")
                ui.begin()
                ui.button("backup","Backup",blocked(backup)){clicks++}
                check(clicks == 0 && !groupBlocked(group) && !blocked(stats))
            }
        }
        ui.action(ui.id("backup"),"click","",0)
        check(clicks == 1)
        health.put("protocol","local").put("status","offline")
        check(!blocked(backup) && !blocked(local) && !groupBlocked(group) && hidden(upload))
        health.put("protocol","smb")
        menu.put("healthLocal",true)
        check(!blocked(backup) && !blocked(local))
    }
}
fun main() = Menu().verify()
""")
