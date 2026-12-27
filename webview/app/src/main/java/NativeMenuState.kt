package io.github.yawasau.speedbackup.webview

import org.json.JSONArray
import org.json.JSONObject

/** Deduplicates committed remote LAN IP changes across page switches, resume and stream reconnects. */
internal object RemoteAddressChangeTracker {
    private const val MAX_SEEN = 64
    private val seen = LinkedHashSet<String>()

    @Synchronized fun consume(health: JSONObject?): JSONObject? {
        if (health == null || health.optString("status") != "ready") return null
        val change = health.optJSONObject("addressChange") ?: return null
        val id = change.optString("id").trim().takeIf { it.isNotEmpty() } ?: return null
        val protocol = when (change.optString("protocol").trim().lowercase(java.util.Locale.ROOT)) {
            "webdav" -> "WebDAV"
            "smb" -> "SMB"
            else -> return null
        }
        val oldIp = change.optString("oldIp").trim().takeIf { it.isNotEmpty() } ?: return null
        val newIp = change.optString("newIp").trim().takeIf { it.isNotEmpty() } ?: return null
        if (oldIp == newIp) return null
        if (!seen.add(id)) return null
        while (seen.size > MAX_SEEN) {
            val iter = seen.iterator()
            if (iter.hasNext()) { iter.next(); iter.remove() }
        }
        return obj("id" to id, "protocol" to protocol, "oldIp" to oldIp, "newIp" to newIp)
    }
}

/**
 * End-exclusive record ranges. Records remain intact and in original order.
 * String.length is UTF-16 length, matching the native document validator.
 */
internal fun nativeMenuLogChunks(texts:List<String>):List<IntRange> {
    val chunks=ArrayList<IntRange>()
    var start=0
    while(start<texts.size){
        var end=start
        var characters=0L
        while(end<texts.size&&end-start<16){
            val length=texts[end].length.toLong()
            // Always admit the first row, even when it exceeds the budget.
            if(end>start&&characters+length>8192L)break
            characters+=length
            end++
            if(characters>=8192L)break
        }
        chunks.add(start until end)
        start=end
    }
    return chunks
}

internal fun nativeMenuGroupKey(item:JSONObject):String {
    val label=item.optString("group")
    if(label.isEmpty())return ""
    return item.optString("groupId").takeIf{it.isNotEmpty()}?.let{"id:$it"}?:"label:$label"
}
internal fun nativeMenuBackChoice(item:JSONObject):Boolean = item.getString("id")=="0"&&
    (if(item.has("role"))item.optString("role")=="back" else isBackLabel(item.getString("label")))
internal fun nativeMenuRestoreGroup(choices:List<JSONObject>,saved:String):String? =
    choices.firstOrNull{nativeMenuGroupKey(it)==saved||it.optString("group")==saved}?.let(::nativeMenuGroupKey)
internal class NativeMenuOptionGroup(val key:String,val label:String,val rank:Int) {
    val items=ArrayList<JSONObject>()
}
internal class NativeMenuOptionIndex(choices:List<JSONObject>,hidden:(JSONObject)->Boolean,legacyRank:(String)->Int) {
    val options=ArrayList<JSONObject>()
    val ungrouped=ArrayList<JSONObject>()
    val byKey=LinkedHashMap<String,NativeMenuOptionGroup>()
    val groups:List<NativeMenuOptionGroup>
    init {
        for(item in choices){
            if(item.optBoolean("setting")||hidden(item))continue
            options.add(item)
            val key=nativeMenuGroupKey(item)
            if(key.isEmpty()){ungrouped.add(item);continue}
            byKey.getOrPut(key){
                val label=item.optString("group")
                NativeMenuOptionGroup(key,label,when(item.optString("groupId")){"backup"->0;"restore"->1;"network","tools"->2;else->legacyRank(label)})
            }.items.add(item)
        }
        groups=byKey.values.sortedBy{it.rank}
    }
}
// Choices are immutable for this page. Only local/remote mode changes visibility;
// disabled state is evaluated from live health on every render, never cached here.
internal class NativeMenuOptionCache(private val choices:List<JSONObject>,private val legacyRank:(String)->Int) {
    private var localMode:Boolean?=null
    private var index:NativeMenuOptionIndex?=null
    fun get(local:Boolean,hidden:(JSONObject)->Boolean):NativeMenuOptionIndex {
        if(index==null||localMode!=local){index=NativeMenuOptionIndex(choices,hidden,legacyRank);localMode=local}
        return index!!
    }
}

/**
 * Pure state machine for the menu backup-stats card.
 * Retains last good stats across same-target foreground re-verification and
 * transient offline states, while immediately clearing on target changes and
 * rejecting stale responses from superseded epochs or targets.
 */
internal class NativeBackupStatsState {
    companion object {
        @Volatile private var lastGood:Triple<String,String,String>?=null
    }
    private val seeded=lastGood
    private var verificationId=seeded?.third.orEmpty()
    fun syncVerification(id:String):Boolean {
        if(verificationId==id)return false
        verificationId=id
        clearAll()
        return true
    }
    var stats:JSONObject?=seeded?.second?.let{runCatching{JSONObject(it)}.getOrNull()}
        private set
    var statusNotice:JSONObject?=null
        private set
    var targetKey:String=if(stats!=null) seeded?.first.orEmpty() else ""
        private set
    var loading:Boolean=false
        private set
    var epoch:Long=0L
        private set
    var requestTargetKey:String=""
        private set
    var needsRefresh:Boolean=false

    fun resolveTargetKey(health:JSONObject,localMode:Boolean):String {
        val explicit=health.optString("targetKey")
        if(explicit.isNotEmpty())return explicit
        return if(localMode)"local" else "remote:${health.optString("protocol")}"
    }

    fun hasValidStatsFor(currentTargetKey:String):Boolean {
        val s=stats?:return false
        return s.optBoolean("ok") && targetKey.isNotEmpty() && targetKey==currentTargetKey
    }

    fun hasTerminalNoticeFor(currentTargetKey:String):Boolean {
        return statusNotice!=null && targetKey.isNotEmpty() && targetKey==currentTargetKey
    }

    /** Clears stats and bumps epoch so any in-flight fetch is ignored. */
    fun clearAll():Long {
        stats=null
        statusNotice=null
        targetKey=""
        loading=false
        requestTargetKey=""
        needsRefresh=false
        return ++epoch
    }

    /** Cancels in-flight loading without discarding cached stats for the same target. */
    fun cancelInFlight():Long {
        loading=false
        requestTargetKey=""
        return ++epoch
    }

    /**
     * Reconciles a health update against the cached target.
     * Returns true if the backup target changed (old stats were cleared).
     */
    fun syncTarget(newTargetKey:String):Boolean {
        val hadOtherTarget=(targetKey.isNotEmpty()&&targetKey!=newTargetKey)||
            (requestTargetKey.isNotEmpty()&&requestTargetKey!=newTargetKey)
        if(hadOtherTarget){
            clearAll()
            return true
        }
        return false
    }

    /** Begins a stats fetch for [currentTargetKey]; returns the assigned epoch. */
    fun beginLoad(currentTargetKey:String):Long {
        syncTarget(currentTargetKey)
        val assigned=++epoch
        loading=true
        requestTargetKey=currentTargetKey
        needsRefresh=false
        return assigned
    }

    /**
     * Applies a completed stats response only if it matches both [responseEpoch]
     * and [currentTargetKey]. Accepts either ok=true stats or explicit terminal
     * status notices (needsSelection / errorKind), while ignoring waitingHealth
     * and late/mismatched responses.
     */
    fun finishLoad(responseEpoch:Long,reqTargetKey:String,parsed:JSONObject?,currentTargetKey:String):Boolean {
        if(responseEpoch!=epoch)return false
        loading=false
        requestTargetKey=""
        if(parsed==null)return false
        if(reqTargetKey!=currentTargetKey)return false
        val parsedTarget=parsed.optString("targetKey")
        if(parsedTarget.isNotEmpty()&&parsedTarget!=currentTargetKey)return false
        if(parsed.optBoolean("ok")){
            stats=parsed
            statusNotice=null
            targetKey=currentTargetKey
            lastGood=Triple(currentTargetKey,parsed.toString(),verificationId)
            return true
        }
        if(parsed.optBoolean("waitingHealth"))return false
        val isTerminalNotice=parsed.optBoolean("needsSelection")||parsed.optString("errorKind").isNotEmpty()
        if(!isTerminalNotice)return false
        stats=null
        statusNotice=parsed
        targetKey=currentTargetKey
        return true
    }

    /** Builds the rendered backupStats JSON object for the UI card. */
    fun renderCard(health:JSONObject,localMode:Boolean,allowed:Boolean,refreshId:String,selectId:String=""):JSONObject {
        val currentTarget=resolveTargetKey(health,localMode)
        val hasCached=hasValidStatsFor(currentTarget)
        val hasNotice=hasTerminalNoticeFor(currentTarget)
        val base=when{
            hasCached->stats!!.copyForRender()
            hasNotice->statusNotice!!.copyForRender()
            else->JSONObject()
        }
        // A single target label contains the on-disk directory name. Keep its spelling in either locale.
        if(hasCached && base.optInt("setCount")<=1)base.put("literalLabel",true)
        if(!hasCached && !hasNotice){
            base.put("location",if(localMode)"local" else "remote")
            val source=if(localMode)"本地備份" else when(health.optString("protocol")){
                "webdav"->"WebDAV"; "smb"->"SMB"; else->"遠端備份"
            }
            base.put("label",source)
        }
        if(!allowed){
            val hStatus=health.optString("status","offline")
            val hReason=health.optString("reason")
            if(hasCached){
                // Preserve last good numbers & card height on same target.
                base.put("ok",true)
                base.put("loading",hStatus=="checking")
                base.put("statsState",if(hStatus=="checking")"updating" else "stale")
                base.put("refreshId","")
            }else{
                base.put("ok",false)
                base.put("loading",false)
                base.put("blockedHint",when{
                    hStatus=="checking"->"等待遠端連線驗證完成…"
                    hReason in setOf("no_lan","no_lan_cellular")->"未連接區域網路，暫停遠端統計"
                    else->"遠端未連線，暫停目錄統計"
                })
                base.put("refreshId","")
            }
            base.put("selectId","")
        }else if(hasNotice){
            val needsSelection=base.optBoolean("needsSelection")
            base.put("ok",false)
            base.put("loading",loading)
            base.put("statsState","fresh")
            base.put("selectId",if(needsSelection)selectId else "")
            base.put("refreshId",if(needsSelection&&selectId.isNotEmpty())"" else refreshId)
        }else{
            base.put("loading",loading)
            base.put("statsState",if(loading&&hasCached)"updating" else "fresh")
            base.put("refreshId",refreshId)
            base.put("selectId","")
        }
        return base
    }
}
