"""Exercise the production service model without Android or a live daemon."""
import json
from pathlib import Path
import re
import unittest

from kotlin_fixture import run_kotlin_fixture

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "webview/app/src/main/java"
STATUS = (SRC / "NativeDaemonStatus.kt").read_text(encoding="utf8")


class StatusPageTest(unittest.TestCase):
    def test_service_names_have_translations(self):
        titles = dict(re.findall(r'^    "([^"]+)" -> "([^"]+)"', STATUS, re.M))
        expected = {name for group in re.findall(r'Triple\("[^"]+","[^"]+",listOf\(([^)]+)\)', STATUS)
                    for name in re.findall(r'"([^"]+)"', group)}
        self.assertTrue(expected)
        self.assertEqual(set(titles), expected)
        for locale in ("zh-TW", "zh-CN", "en"):
            table = json.loads((ROOT / f"i18n/{locale}.json").read_text(encoding="utf8"))
            for key in [*titles.values(), "背景服務狀態", "Rust 服務", "Dex 服務", "查看監測說明", "收合監測說明"]:
                self.assertTrue(table[key].strip())
                if locale == "en":
                    self.assertNotRegex(table[key], r"[\u4e00-\u9fff]")

    def test_health_values_and_actions_survive_help_toggle(self):
        models = (SRC / "NativeModels.kt").read_text(encoding="utf8")
        controls = models[models.index("internal fun obj("):models.index("/** No evaluation:")]
        run_kotlin_fixture("""
class JSONObject {
    companion object { val NULL=Any() }
    val data=mutableMapOf<String,Any?>()
    fun put(k:String,v:Any?)=apply { data[k]=v }
    fun optJSONObject(k:String)=data[k] as? JSONObject
    fun optJSONArray(k:String)=data[k] as? JSONArray
    fun optString(k:String,d:String="")=data[k] as? String ?: d
    fun optBoolean(k:String)=data[k]==true
    fun optInt(k:String,d:Int)=data[k] as? Int ?: d
    fun optDouble(k:String,d:Double)=data[k] as? Double ?: d
    fun length()=data.size
}
class JSONArray {
    val values=mutableListOf<Any?>()
    fun put(v:Any?)=apply { values.add(v) }
    fun length()=values.size
    fun optJSONObject(i:Int)=values[i] as? JSONObject
    fun getJSONObject(i:Int)=values[i] as JSONObject
    fun getString(i:Int)=values[i] as String
}
""" + controls + STATUS[STATUS.index("/** Read"):] + """
fun main(){
    val c=NativeControls()
    var help=false
    var calls=0
    val known=obj("name" to "cgfreezer","status" to "ready","verification" to "handshake","pid" to 17452,"handshakeRttMs" to 0.239)
    val extra=obj("name" to "new-service","status" to "offline","reason" to "timeout")
    val rust=obj("components" to arr(listOf(known,extra)))
    val health=obj("daemons" to obj("rust" to rust))
    val schedule=obj("enabled" to true,"daemonRunning" to true,"time" to "19:10")
    fun render():List<JSONObject>{
        c.begin()
        return nativeDaemonStatusNodes(c,health,true,schedule,help,{help=!help}){calls++}
    }
    fun rows(nodes:List<JSONObject>)=nodes.flatMap{it.optJSONArray("children")?.modelObjects().orEmpty()}
    fun pill(row:JSONObject)=row.optJSONArray("children")!!.getJSONObject(0).optString("statusPill")
    val nodes=render()
    check(nodes.count{it.optBoolean("settingCategory")}==3)
    val first=rows(nodes).first()
    check(first.optString("id")==c.id("daemon:rust:cgfreezer"))
    check(pill(first)=="ready" && first.optString("detail")=="PID 17452 · RTT 0.239 ms")
    check(pill(rows(nodes).single{it.optString("label")=="new-service"})=="offline")
    check(rows(nodes).single{it.optString("label")=="排程監聽服務"}.optString("detail").contains("19:10"))
    c.action(c.id("daemon:help"),"click","",0L)
    val expanded=render()
    check(help && calls==0 && expanded.any{it.optString("id")==c.id("daemon:note")})
    check(rows(expanded).first().optString("detail").startsWith("cgfreezer · "))
    c.action(c.id("daemon:refresh"),"click","",0L)
    c.action(c.id("daemon:help"),"click","",0L)
    check(!help && calls==1 && render().none{it.optString("id")==c.id("daemon:note")})
    rust.put("reason","monitor_stopped")
    check(pill(rows(render()).first())=="unknown")
}
""")
