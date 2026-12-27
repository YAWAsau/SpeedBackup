package io.github.yawasau.speedbackup.webview

import android.content.Context
import android.content.res.Configuration
import android.graphics.Color
import org.json.JSONObject
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.graphics.compositeOver

internal class NativeAppearance(private val context:Context) {
    private val defaults=linkedMapOf("style" to "miuix","material-palette" to "TonalSpot","material-spec" to "SPEC_2025","appearance" to "system","scale" to "100","monet" to "on","miuix-monet" to "off","seed-color" to "","amoled" to "off","contrast-level" to "default","glass-blur" to "on","glass-blur-strength" to "100","glass-light" to "100","glass-transparency" to "100","glass-refraction" to "100","glass-adaptive" to "off","glass-content" to "off","font-adaptive" to "off","language" to "auto","monitor-transparency" to "65")
    val values=LinkedHashMap(defaults)
    private val file=java.io.File(context.filesDir,".speedbackup/appearance/preferences.json")
    private val legacy=context.getSharedPreferences("native-appearance",Context.MODE_PRIVATE)
    private val localExt=context.getSharedPreferences("native-appearance-ext",Context.MODE_PRIVATE)
    private val extKeys=setOf("seed-color","amoled","contrast-level")
    fun saveLocalExt(key:String,value:String){
        if(key in extKeys)localExt.edit().putString(key,value).apply()
    }
    fun legacyValues(importedOnly:Boolean):JSONObject {
        val result=JSONObject()
        val all=legacy.all
        for(key in defaults.keys){
            if(importedOnly && all["imported-$key"]!=true)continue
            val value=all[key]?:continue
            if(value is String || key=="monitor-transparency" && value is Int)result.put(key,value.toString())
        }
        return result
    }
    fun finishImport(){
        if(!file.isFile)return
        val saved=JSONObject(file.readText())
        val all=legacy.all
        if(all.isEmpty())return
        val edit=legacy.edit()
        var changed=false
        for(key in defaults.keys){
            val value=all[key]?.toString()?:continue
            if(saved.optString(key)==value || key=="appearance" && saved.optString(key)==value+"\tfull"){
                edit.remove(key).remove("imported-$key")
                changed=true
            }
        }
        if(changed && edit.commit() && legacy.all.isEmpty())context.deleteSharedPreferences("native-appearance")
    }
    private fun normalizeAppearance() {
        values["language"]=NativeLanguage.preference(values["language"])
        values["appearance"]=when(values["appearance"]?.trim()?.substringBefore('\t')) {
            "amoled","rainbow"->"dark"
            "space"->"space"
            "crimson"->"crimson"
            "light"->"light"
            "dark"->"dark"
            "night"->"night"
            else->"system"
        }
        values["amoled"]=if(values["amoled"]=="on")"on" else "off"
        values["contrast-level"]=when(values["contrast-level"]){"medium"->"medium";"high"->"high";else->"default"}
        values["seed-color"]=NativeMaterialColors.parseSeedColor(values["seed-color"])?.let{NativeMaterialColors.formatSeedColor(it)}?:""
    }
    fun loadLocal(){
        val data=if(file.isFile)runCatching{JSONObject(file.readText())}.getOrNull() else null
        val source=data?:legacyValues(false)
        for((key,default) in defaults){
            values[key]=if(key in extKeys && !source.has(key)) localExt.getString(key,default)?:default else source.optString(key,default)
        }
        normalizeAppearance()
    }
    fun load(api:NativeApi){
        val preferences=try{JSONObject(api.get("preferences"))}catch(e:NativeApi.ApiFailure){if(e.status==400||e.status==404)null else throw e}
        val optionalKeys=setOf("monitor-transparency","font-adaptive","glass-content","material-palette","material-spec","miuix-monet","seed-color","amoled","contrast-level")
        for((key,default) in defaults){
            val raw=when {
                preferences!=null && preferences.has(key) -> preferences.optString(key,default)
                key in extKeys -> localExt.getString(key,default)?:default
                key in optionalKeys -> default
                else -> api.get(key)
            }
            values[key]=raw.trim().substringBefore('\t').ifEmpty{default}
        }
        normalizeAppearance()
        for(key in listOf("glass-blur-strength","glass-light","glass-transparency","glass-refraction"))values[key]=(values[key]?.toIntOrNull()?:100).coerceIn(0,100).toString()
    }
    fun dark():Boolean=when(values["appearance"]){"dark","night","space","crimson"->true;"light"->false;else->(context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK)==Configuration.UI_MODE_NIGHT_YES}
    fun apply(model:JSONObject):JSONObject {
        normalizeAppearance()
        val material=values["style"]=="material"
        val dark=dark()
        val night=values["appearance"]=="night"
        val space=values["appearance"]=="space"
        val crimson=values["appearance"]=="crimson"
        // Animated backdrops use standard Miuix controls, independently of Material Monet.
        val animatedBackdrop=night||space||crimson
        val amoled=values["amoled"]=="on"&&dark&&!animatedBackdrop
        val contrast=NativeMaterialColors.contrastValue(values["contrast-level"])
        val customSeedColor=NativeMaterialColors.parseSeedColor(values["seed-color"])
        val paletteName=values["material-palette"]?:"TonalSpot"
        val specName=values["material-spec"]?:"SPEC_2025"
        val miuixSysMonet=values["miuix-monet"]=="on"&&!animatedBackdrop&&android.os.Build.VERSION.SDK_INT>=31
        val miuixCustom=values["miuix-monet"]!="on"&&customSeedColor!=null&&!animatedBackdrop
        val miuixDynamic=miuixSysMonet||miuixCustom
        val seed=if(miuixCustom)customSeedColor!!.toArgb() else NativeMiuixColors.systemSeed(context,dark)
        model.put("miuixSeed",seed).put("miuixDynamic",miuixDynamic)
            .put("amoled",amoled).put("seedColor",values["seed-color"]?:"").put("contrastLevel",values["contrast-level"]?:"default")
        if(!material){
            val base=NativeMiuixColors.make(seed,dark,miuixDynamic,paletteName,specName,amoled,contrast)
            for((key,color) in mapOf(
                "background" to base.surface,
                "cardColor" to base.surfaceContainer,
                "fieldColor" to base.secondaryContainer,
                "foreground" to base.onSurface,
                "mutedColor" to base.onSurfaceVariantSummary.compositeOver(base.surfaceContainer),
                "lineColor" to base.outline,
                "accent" to base.primary
            ))model.put(key,color.toArgb().toLong() and 0xffffffffL)
        }
        model.put("materialDynamic",values["monet"]=="on")
        model.put("materialPalette",paletteName).put("materialSpec",specName)
        if(material){
            val m=NativeMaterialColors.make(context,dark,values["monet"]=="on",paletteName,specName,
                amoled=amoled,customSeed=customSeedColor?.toArgb(),contrastLevel=contrast)
            for((key,color) in mapOf("background" to if(amoled) m.background else m.surfaceContainer,
                "cardColor" to if(amoled) m.surfaceContainerLow else m.surfaceBright,
                "fieldColor" to m.surfaceContainerHighest,"foreground" to m.onSurface,
                "mutedColor" to m.onSurfaceVariant,"lineColor" to m.outline,"accent" to m.primary))
                model.put(key,color.toArgb().toLong() and 0xffffffffL)
        }
        if(crimson) {
            model.put("background",0xff070306L).put("cardColor",0xff221119L)
                .put("fieldColor",0xff371723L).put("lineColor",0xff925363L)
                .put("foreground",0xffffeff0L).put("mutedColor",0xffe2b8c2L)
                .put("accent",0xffff7587L)
        }
        model.put("controlForeground",model.getLong("foreground"))
        model.put("controlMuted",model.getLong("mutedColor"))
        model.put("controlDark",dark)
        val fontAdaptive=values["font-adaptive"]=="on"
        if(fontAdaptive){
            val ink=if(NativeUserWallpaper.backgroundLuminance(model.getLong("background").toInt())>=.82f)Color.BLACK else Color.WHITE
            model.put("foreground",ink.toLong() and 0xffffffffL)
            model.put("mutedColor",(ink and 0x00ffffff or 0xaa000000.toInt()).toLong() and 0xffffffffL)

        }
        model.put("fontAdaptive",fontAdaptive)
        return model.put("theme",values["appearance"]).put("nativeNightSky",night).put("nativeSky",space).put("uiStyle",values["style"]?:"miuix")
            .put("scale",((values["scale"]?.toIntOrNull()?:100)/100.0).coerceIn(.7,1.5)).put("uiLanguage",NativeLanguage.normalize(values["language"]))
            .put("glassBlurStrength",values["glass-blur-strength"]?.toIntOrNull()?:100).put("glassBlur",values["glass-blur"]!="off").put("glassLight",values["glass-light"]?.toIntOrNull()?:100)
            .put("glassContent",values["glass-content"]=="on")
            .put("glassTransparency",values["glass-transparency"]?.toIntOrNull()?:100)
            .put("glassRefraction",values["glass-refraction"]?.toIntOrNull()?:100).put("glassAdaptive",values["glass-adaptive"]=="on")
            .put("reducedMotion",android.provider.Settings.Global.getFloat(context.contentResolver,android.provider.Settings.Global.ANIMATOR_DURATION_SCALE,1f)==0f)
    }
}
