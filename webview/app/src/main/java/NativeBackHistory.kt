package io.github.yawasau.speedbackup.webview

import android.content.Context
import android.util.AtomicFile
import org.json.JSONObject
import java.io.File

/** Worker-owned presentation history. The live controller always decides what Back does. */
internal class NativeBackHistory(context:Context) {
    companion object {
        // Preview files are best effort. Keep disk sync and Android Keystore off
        // the first-frame path and serialize writers across Activity instances.
        private val diskLock=Any()
        private val writer=java.util.concurrent.ThreadPoolExecutor(0,1,30,java.util.concurrent.TimeUnit.SECONDS,
            java.util.concurrent.ArrayBlockingQueue<Runnable>(8),
            java.util.concurrent.ThreadFactory { task -> Thread(task,"native-preview-cache").apply{isDaemon=true} },
            java.util.concurrent.ThreadPoolExecutor.DiscardOldestPolicy())
    }
    private val directory=File(context.cacheDir,"back-previews")
    private val visited=linkedMapOf<String,NativeChrome.Prepared>()
    private var menu:NativeChrome.Prepared?=null
    private var branch:NativeChrome.Prepared?=null
    private var lastKey=""
    private var lastParent:NativeChrome.Prepared?=null

    private fun stable(route:String,epoch:String)=route.removePrefix("submenu:$epoch:").let {
        if(it==route)route else "submenu:$it"
    }

    private fun persist(file:AtomicFile,json:String) {
        runCatching {
            synchronized(diskLock) {
                if(json.toByteArray().size>262144) { file.delete();return }
                directory.mkdirs()
                val bytes=NativeStateCipher.seal(json).toByteArray()
                val out=file.startWrite()
                try {out.write(bytes);file.finishWrite(out)}catch(e:Exception){file.failWrite(out);throw e}
                directory.listFiles()?.filter{it.isFile&&it.name.length==64}?.sortedByDescending{it.lastModified()}?.drop(24)?.forEach{it.delete()}
            }
        }
    }

    fun parent(address:String,current:NativeChrome.Prepared):NativeChrome.Prepared? {
        val data=current.data
        val route=nativeDocumentRoute(data)
        val explicit=data.optString("backRoute")
        val managed=data.optBoolean("returnToMenu")
        fun allowed(parent:JSONObject,parentRoute:String=nativeDocumentRoute(parent)):Boolean {
            val screen=parent.optJSONObject("screen")
            if(parent.optBoolean("prompt") || parent.optBoolean("menuHandoff") || parent.optBoolean("finished") ||
                parent.has("overlay") || parent.has("picker") || screen?.has("dialog")==true)return false
            return nativePreviewParentAllowed(route,parentRoute,explicit,managed,
                parent.has("menu"),parent.has("schedule"),screen?.optString("key").orEmpty(),
                data.has("speedtest"),data.optBoolean("remoteManagementPicker"))
        }
        // Only live, controller-declared submenus are valid parents across
        // document addresses. Never treat a progress console as a destination.
        if(data.has("menu"))branch=null
        // Cache a nested branch just once per child, independently of the
        // last ordinary menu. Repeated frames never rewrite a live snapshot.
        val branchParent=if(managed&&explicit.isEmpty()){
            val nested=branch
            if(nested!=null&&when(nativeDocumentRoute(nested.data)){
                "branch:diagnostics"->data.has("speedtest")
                "branch:manage"->data.optBoolean("remoteManagementPicker")
                else->false
            })nested else null
        }else null
        val key=address+"\n"+stable(route,data.optString("epoch"))+"\n"+stable(explicit,data.optString("epoch"))+"\n"+managed
        if(branchParent!=null && lastKey==key && lastParent===branchParent && allowed(branchParent.data))return branchParent
        val candidate=if(explicit.isNotEmpty())visited[address+"\n"+explicit] ?: (if(route.startsWith("local-restore:") && explicit in setOf("menu::","local-restore:sets")) visited.values.lastOrNull{nativeDocumentRoute(it.data)==explicit} else null) else if(managed)branchParent ?: menu else null
        val live=candidate?.takeIf{allowed(it.data)}
        // Revisiting the same child can have a different live parent after
        // a tab change. Prefer that exact snapshot over disk.
        if(key!=lastKey || (live!=null && live!==lastParent)){
            lastKey=key
            lastParent=if(explicit.isEmpty()&&!managed)null else {
                val file=AtomicFile(File(directory,resumeKey(address,key)))
                runCatching {
                    if(live!=null){
                        val json=live.signature
                        writer.execute { persist(file,json) }
                        live
                    }else{
                        val saved=JSONObject(NativeStateCipher.open(synchronized(diskLock){file.readFully()}.decodeToString()))
                        val previous=nativeDocumentRoute(saved)
                        val restored=if(explicit.isEmpty())previous else requireNotNull(
                            nativeSavedParentRoute(previous,saved.getString("epoch"),data.getString("epoch")))
                        require(allowed(saved,restored))
                        if(restored!=previous)saved.put("sectionRoute",restored)
                        NativeChrome.Prepared(saved,saved.toString(),emptyList(),0)
                    }
                }.getOrElse{live}
            }
        }
        if(!data.optBoolean("prompt")&&!data.optBoolean("menuHandoff")&&!data.has("overlay")&&
            data.optJSONObject("screen")?.has("dialog")!=true&&!data.has("picker")&&
            current.logs.isEmpty()&&!route.contains("console")&&!route.contains("loading")&&
            !data.optBoolean("finished")&&current.signature.length<=262144){
            val id=address+"\n"+route
            visited.remove(id);visited[id]=current
            if(visited.size>24)visited.remove(visited.keys.first())
            if(data.has("menu"))menu=current
            if(route=="branch:diagnostics"||route=="branch:manage")branch=current
        }
        if(lastParent==null && explicit=="menu::" && !data.optBoolean("prompt") && !data.has("overlay")){
            val projection=data.optJSONObject("functionsPreview") ?: return null
            if(!data.has("menu"))return null
            val parent=JSONObject(current.signature)
            parent.remove("functionsPreview")
            parent.put("sectionRoute",explicit).put("backRoute","").put("selected",1)
                .put("backPanel",0).put("navigationRoot",true).put("returnToMenu",false)
            parent.getJSONObject("menu").apply {
                remove("actionGroup")
                put("choices",projection.getJSONArray("choices"))
                put("backupStats",projection.getJSONObject("backupStats"))
            }
            if(!allowed(parent))return null
            return NativeChrome.Prepared(parent,parent.toString(),emptyList(),0)
        }
        return lastParent?.takeIf{allowed(it.data)}
    }
}
