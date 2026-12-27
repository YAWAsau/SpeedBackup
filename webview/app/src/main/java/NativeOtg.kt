package io.github.yawasau.speedbackup.webview

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbManager
import android.widget.Toast
import org.json.JSONObject

// Session state only. A new mount ID makes even a quick reinsert a new offer.
internal class OtgOffers {
    private val answered=mutableSetOf<String>()
    @Synchronized fun update(keys:Set<String>,active:String):List<String> {
        answered.retainAll(keys)
        if(active in keys)answered.add(active)
        return keys.filterNot { it in answered }
    }
    @Synchronized fun answer(id:String){answered.add(id)}
}

internal fun otgSourceLabel(label:String):String =
    if(" · " in label)"OTG · "+label.substringAfter(" · ") else "OTG"

internal class NativeOtg(private val session:NativeSession,private val change:(String)->Unit) {
    companion object { private val offers=OtgOffers() }
    @Volatile private var stream:NativeApi?=null
    private var listening=false
    private var enabled=false
    private var lost=false
    private var active=""
    private var drives=emptyList<JSONObject>()
    private var pending=emptyList<JSONObject>()
    private val ctx get()=session.appContext
    val activeKey get()=active
    val destinations get()=drives.filter { it.optString("kind")!="vfat" }
    val selected get()=active.isNotEmpty()
    val free get()=drives.firstOrNull{it.optString("key")==active}?.let{formatBytesShort(it.getLong("free"))}.orEmpty()
    val showing get()=listening&&pending.isNotEmpty()
    fun load(menu:JSONObject){
        enabled=menu.optBoolean("idleMain")&&menu.optBoolean("healthEnabled")
        active=menu.optString("otgKey")
        lost=menu.optBoolean("otgLost")
    }
    private val receiver=object:BroadcastReceiver(){
        override fun onReceive(context:Context,intent:Intent){
            session.execute{refresh()}
        }
    }
    @Synchronized fun listen(foreground:Boolean){
        if(!enabled||listening==foreground)return
        if(!foreground){
            listening=false
            stream?.close();stream=null
            ctx.unregisterReceiver(receiver)
            return
        }
        val media=IntentFilter().apply {
            addDataScheme("file")
            addAction(Intent.ACTION_MEDIA_MOUNTED)
            addAction(Intent.ACTION_MEDIA_UNMOUNTED)
            addAction(Intent.ACTION_MEDIA_REMOVED)
            addAction(Intent.ACTION_MEDIA_BAD_REMOVAL)
            addAction(Intent.ACTION_MEDIA_EJECT)
        }
        val usb=IntentFilter().apply {
            addAction(UsbManager.ACTION_USB_DEVICE_ATTACHED)
            addAction(UsbManager.ACTION_USB_DEVICE_DETACHED)
        }
        // System broadcasts are hints only. Always re-read the root mount table.
        ctx.registerReceiver(receiver,media)
        listening=true
        ctx.registerReceiver(receiver,usb)
        val api=session.api.fork()
        stream=api
        Thread({
            try{api.otgEvents{session.execute{if(stream===api)refresh()}}}
            catch(_:java.io.IOException){ /* Media broadcasts remain available. */ }
            finally{api.close()}
        },"otg-mount-events").start()
        refresh()
    }
    private fun removed(){
        android.os.Handler(android.os.Looper.getMainLooper()).post {
            Toast.makeText(ctx,NativeLanguage.text(ctx,"隨身碟已拔除，已切回原位置"),Toast.LENGTH_SHORT).show()
        }
    }
    fun refresh(){
        if(!listening||session.finished)return
        val rows=try{JSONObject(session.api.get("otg")).getJSONArray("drives").modelObjects()}catch(_:Exception){return}
        drives=rows
        val keys=rows.mapTo(linkedSetOf()){it.getString("key")}
        val outstanding=offers.update(keys,active)
        pending=rows.filter{it.getString("key") in outstanding}
        if(selected&&active !in keys){
            change("off")
            removed()
            return
        }
        if(lost){lost=false;removed()}
        session.emit()
    }
    fun keep(){
        pending.firstOrNull()?.let{offers.answer(it.getString("key"))}
        pending=pending.drop(1)
        session.emit()
    }
    fun dialog(controls:NativeControls):JSONObject?{
        if(!showing)return null
        val drive=pending.first()
        val id=drive.getString("key")
        val fs=drive.getString("kind")
        val fat=fs=="vfat"
        val info=drive.getString("name")+" · "+(if(fs=="exfat")"exFAT" else fs)
        val capacity=formatBytesShort(drive.getLong("free"))+" / "+formatBytesShort(drive.getLong("total"))
        val nodes=mutableListOf(controls.node("otg:title","heading","OTG 隨身碟"),
            controls.node("otg:name","text",info).put("literalLabel",true),
            controls.node("otg:size","text",NativeLanguage.text(ctx,"可用空間／總容量")+"  "+capacity).put("literalLabel",true))
        if(fat)nodes+=controls.node("otg:limit","text","隨身碟檔案系統 vfat 不支援單檔超過 4 GB，請格式化為 exFAT")
        else nodes+=controls.button("otg:select:"+id,"切換至隨身碟（備份／恢復）"){
            if(listening&&pending.firstOrNull()===drive)change(id)
        }.put("primary",true)
        nodes+=controls.button("otg:keep:"+id,if(fat)"關閉" else "維持目前位置"){if(pending.firstOrNull()===drive)keep()}
        return obj("id" to controls.bind("otg:dialog:"+id){_,_,_->if(pending.firstOrNull()===drive)keep()},"nodes" to arr(nodes))
    }
}
