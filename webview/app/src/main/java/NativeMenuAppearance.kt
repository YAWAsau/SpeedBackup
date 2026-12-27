package io.github.yawasau.speedbackup.webview

import org.json.JSONObject

private val descriptions=mapOf(
    "style" to "選擇 Miuix 或 Material 介面風格。",
    "glass-content" to "讓內容延伸至底部導覽列背後；關閉可減少文字與玻璃重疊。",
    "backup-settings" to "調整備份範圍、恢復方式、儲存位置與遠端連線。",
    "restore-settings" to "調整備份範圍、恢復方式、儲存位置與遠端連線。",
    "logs" to "查看日誌等級，匯出完整工作階段的除錯包。",
    "log-export" to "匯出目前 JSON 設定，或從檔案管理器匯入 JSON／舊版 .conf 並自動轉換。",
    "wallpaper" to "選擇程式背景，調整透明度、模糊與壓暗。",
    "language" to "切換介面語言（預設跟隨系統語言），儲存後立即更新介面。",
    "appearance" to "選擇淺色、深色、跟隨系統或動態背景。",
    "amoled" to "深色模式下使用純黑背景與深沉卡片，降低 OLED 螢幕功耗。",
    "seed-color" to "關閉莫奈動態配色後，可透過官方調色盤或滑桿自訂主題色。",
    "contrast-level" to "調整文字、卡片與按鈕的色彩對比強度。",
    "scale" to "調整文字與介面控制項的顯示比例。",
    "font-adaptive" to "依壁紙明暗調整壁紙上的文字；卡片、彈窗與按鈕維持所選外觀的字色。",
    "glass-blur" to "讓介面卡片與玻璃元件後方的背景柔化。",
    "monet" to "使用系統壁紙衍生的主題配色。",
    "glass-adaptive" to "依背景亮度調整玻璃顏色與文字對比。",
    "glass-blur-strength" to "調整背景柔化強度，需先開啟高斯模糊。",
    "glass-light" to "調整背景光線穿透玻璃的程度。",
    "glass-transparency" to "調整玻璃元件的透明程度。",
    "glass-refraction" to "調整液態玻璃對背景的折射效果。",
    "reset" to "將模糊、透明與折射還原為預設值。",
    "about" to "查看鳴謝、開源許可與專案資訊。")

internal enum class AppearanceDestination { WALLPAPER, ABOUT, ONBOARDING, THEME }

internal fun nativeAppearanceNodes(
    session:NativeSession,
    choices:List<JSONObject>,
    idleMain:Boolean,
    theme:Boolean,
    blocked:(JSONObject)->Boolean,
    choose:(String)->Unit,
    open:(AppearanceDestination)->Unit,
):List<JSONObject>{
    val controls=session.controls
    val settings=choices.filter{it.optBoolean("setting")}
    val (logChoices,regular)=settings.partition{it.optString("iconKey").ifEmpty{session.catalog.settingIconKey(it.getString("label"))}=="logs"}
    val nodes=regular.map{item->controls.button("choice:${item.getString("id")}",item.getString("label"),blocked(item)){choose(item.getString("id"))}.put("navigation",true).put("iconKey",item.optString("iconKey"))}.toMutableList()
    fun postPreference(key:String,value:String){
        if(session.status.isNotEmpty()){session.status="";session.emit()}
        val wire=if(key=="appearance")value+"\tfull" else value
        try {
            session.api.post(key,wire)
            session.appearance.values[key]=value
            session.appearance.saveLocalExt(key,value)
            session.status=""
        } catch(e:NativeApi.ApiFailure) {
            if(key in setOf("seed-color","amoled","contrast-level") && (e.status==400||e.status==404)) {
                session.appearance.values[key]=value
                session.appearance.saveLocalExt(key,value)
                session.status=""
            } else session.status="儲存失敗：${e.message}"
        } catch(e:Exception){session.status="儲存失敗：${e.message}"}
        session.emit()
    }
    fun setting(key:String,label:String,options:List<Pair<String,String>>){nodes+=controls.select("appearance:$key",label,session.appearance.values[key]?:"",options){value->
        postPreference(key,value)
    }.put("iconKey",if(key=="miuix-monet")"monet" else key)}
    nodes+=controls.button("wallpaper:settings","壁紙"){open(AppearanceDestination.WALLPAPER)}.put("navigation",true).put("iconKey","wallpaper")
    setting("style","介面風格",listOf("miuix" to "Miuix","material" to "Material"))
    setting("language","介面語言",nativeLanguageOptions)
    setting("appearance","外觀",listOf("system" to "跟隨系統","light" to "淺色","dark" to "深色","space" to "星空","night" to "夜空","crimson" to "Crimson ASCII Eye"))
    val isMaterial=session.appearance.values["style"]=="material"
    val animatedBackdrop=session.appearance.values["appearance"] in setOf("night","space","crimson")
    if(!animatedBackdrop && session.appearance.dark()) {
        setting("amoled","純黑 OLED",listOf("on" to "開啟","off" to "關閉"))
    }
    val monetEnabled=if(isMaterial) session.appearance.values["monet"]=="on" else session.appearance.values["miuix-monet"]=="on"
    val hasCustomSeed=!session.appearance.values["seed-color"].isNullOrEmpty()
    val paletteActive=isMaterial || (!animatedBackdrop && (monetEnabled || hasCustomSeed))
    if(!animatedBackdrop) {
        nodes+=controls.node("appearance:seed-color","color","自訂主題色"){kind,value,_->
            if(kind=="value") {
                val normalized=if(value.isBlank())"" else NativeMaterialColors.parseSeedColor(value)?.let{NativeMaterialColors.formatSeedColor(it)}?:""
                postPreference("seed-color",normalized)
            }
        }.put("iconKey","seed-color")
            .put("value",session.appearance.values["seed-color"]?:"")
            .put("disabled",monetEnabled)
    }
    if(paletteActive) {
        setting("material-palette","調色盤風格",NativeMaterialColors.styles.map{it to it})
        val palette=session.appearance.values["material-palette"]?:"TonalSpot"
        val specs=NativeMaterialColors.specs(palette)
        val effective=NativeMaterialColors.effectiveSpec(palette,session.appearance.values["material-spec"]?:"SPEC_2025")
        nodes+=controls.select("appearance:material-spec","色彩規格",effective,specs.map{it to it.removePrefix("SPEC_")}){value->
            postPreference("material-spec",value)
        }.put("iconKey","material-spec")
        setting("contrast-level","介面對比度",listOf("default" to "標準","medium" to "中對比","high" to "高對比"))
    }
    setting("scale","顯示大小",listOf(80,90,100,110,120,130).map{it.toString() to "$it%"})
    setting("font-adaptive","字體自適應",listOf("on" to "開啟","off" to "關閉"))
    nodes+=controls.select("foreground-keep-screen-on","前景不息屏",if(session.foregroundKeepScreenOnEnabled())"on" else "off",listOf("on" to "開啟","off" to "關閉")){
        session.setForegroundKeepScreenOn(it=="on")
    }.put("iconKey","setDisplayPowerMode").put("description","備份或恢復執行時，若 SpeedBackup 在前景，防止螢幕自動關閉。可與亮屏偽裝同時開啟。")
    nodes+=controls.select("process-monitor","懸浮監控",if(session.processMonitorEnabled())"on" else "off",listOf("on" to "開啟","off" to "關閉")){
        session.setProcessMonitor(it=="on")
    }.put("iconKey","processor")
    nodes+=controls.select("task-overlay","任務懸浮藥丸",if(session.taskOverlayEnabled())"on" else "off",listOf("on" to "開啟","off" to "關閉")){
        session.setTaskOverlay(it=="on")
    }.put("iconKey","task-overlay").put("description","備份或恢復切到背景時，以靈動藥丸懸浮顯示即時進度與速率。")
    if(session.liveUpdatesSupported()){
        nodes+=controls.select("live-updates","系統即時進度 (Live Updates)",if(session.liveUpdatesEnabled())"on" else "off",listOf("on" to "開啟","off" to "關閉")){
            session.setLiveUpdates(it=="on")
        }.put("iconKey","live-updates").put("description","Android 16+ 原生狀態列與鎖屏即時進度膠囊，無需懸浮窗權限。")
    }
    nodes+=controls.node("monitor-transparency","range","懸浮監控卡片背景透明度"){kind,value,_->
        if(kind=="value")session.setProcessMonitorTransparency(value.toInt())
    }.put("iconKey","monitor-transparency").put("key","monitor-transparency")
        .put("value",session.processMonitorTransparency().toString())
        .put("min",0).put("max",100).put("step",1)
        .put("description","僅調整懸浮監控卡片背景：0% 不透明，100% 透明；文字保持清晰。關閉監控時也可儲存。")
    for((key,label) in listOf("glass-blur" to "高斯模糊","monet" to "莫奈動態配色","glass-adaptive" to "自適應玻璃亮度","glass-content" to "玻璃透視內容")) {
        if(key!="monet"||session.appearance.values["style"]=="material"||(session.appearance.values["appearance"]!="night"&&session.appearance.values["appearance"]!="space"&&session.appearance.values["appearance"]!="crimson")) {
            val preferenceKey=if(key=="monet"&&session.appearance.values["style"]!="material")"miuix-monet" else key
            setting(preferenceKey,label,listOf("on" to "開啟","off" to "關閉"))
        }
    }
    for((key,label) in listOf("glass-blur-strength" to "模糊程度","glass-transparency" to "透明度","glass-refraction" to "折射強度"))nodes+=controls.node("appearance:$key","range",label){kind,value,_->
        if(kind=="value"&&(key!="glass-blur-strength"||session.appearance.values["glass-blur"]!="off")){require(value.toInt() in 0..100);session.api.post(key,if(key=="appearance")value+"\tfull" else value);session.appearance.values[key]=value;session.emit()}
    }.put("iconKey",key).put("disabled",key=="glass-blur-strength"&&session.appearance.values["glass-blur"]=="off").put("key",key).put("value",session.appearance.values[key]).put("min",0).put("max",100).put("step",1)
    nodes+=controls.button("appearance:reset","恢復玻璃預設"){
        val changes=mapOf("glass-blur" to "on","glass-blur-strength" to "100","glass-light" to "100","glass-transparency" to "100","glass-refraction" to "100","glass-adaptive" to "off","glass-content" to "off")
        session.api.post("preferences",JSONObject(changes).toString())
        session.appearance.values.putAll(changes)
        session.emit()
    }.put("navigation",true).put("iconKey","reset")
    nodes+=controls.button("about","關於"){open(AppearanceDestination.ABOUT)}.put("navigation",true).put("iconKey","about")
    if(idleMain){
        nodes+=controls.button("onboarding:open","新手引導"){open(AppearanceDestination.ONBOARDING)}.put("navigation",true).put("iconKey","onboarding").put("description","檢視備份位置、偽裝息屏電源鍵切換與預設建議。")
    }
    if(idleMain){
        nodes+=controls.select("settings:transfer","匯出／匯入設定","export",listOf("export" to "匯出 JSON 設定","import" to "匯入設定（支援 JSON／舊版 conf）")){action->
            if(action=="export")session.exportSettings() else session.importSettings()
        }.put("value","").put("iconKey","log-export")
    }
    nodes+=logChoices.map{item->controls.button("choice:${item.getString("id")}",item.getString("label"),blocked(item)){choose(item.getString("id"))}.put("navigation",true).put("iconKey",item.optString("iconKey"))}
    for(node in nodes){
        val key=node.optString("iconKey").ifEmpty{session.catalog.settingIconKey(node.getString("label"))}
        if(!node.has("description"))descriptions[key]?.let{node.put("description",it)}
        if(key.isNotEmpty())node.put("iconKey",key)
    }
    val settingIds=settings.mapTo(HashSet()){controls.id("choice:${it.getString("id")}")}
    fun category(node:JSONObject):String {
        val key=node.optString("iconKey")
        return when {
            key=="style"->"style"
            key=="language"->"language"
            node.optString("id")==controls.id("foreground-keep-screen-on")->"screen"
            key=="processor" || node.optString("id")==controls.id("task-overlay") || node.optString("id")==controls.id("live-updates") -> "monitor"
            key in setOf("about","onboarding","logs")->"about"
            key=="log-export"->"backup"
            node.optString("id") in settingIds->"backup"
            else->"theme"
        }
    }
    val selected=nodes.filter{(category(it)=="theme")==theme}.toMutableList()
    if(!theme){
        val entry=controls.button("theme:open","主題"){open(AppearanceDestination.THEME)}
            .put("navigation",true).put("iconKey","appearance").put("cardGroup","style")
            .put("description","調整外觀、配色與液態玻璃效果。")
        val index=selected.indexOfFirst{it.optString("iconKey")=="style"}
        selected.add(if(index<0)0 else index+1,entry)
    }
    for(node in selected)if(!node.has("cardGroup")){
        val category=category(node)
        val key=node.optString("iconKey")
        node.put("cardGroup",if(category!="theme")category else when {
            key=="wallpaper"->"wallpaper"
            key.startsWith("glass")||key=="reset"->"glass"
            key in setOf("scale","font-adaptive")->"scale"
            else->"colors"
        })
    }
    return selected
}
