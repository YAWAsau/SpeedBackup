package io.github.yawasau.speedbackup.webview

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.interaction.collectIsDraggedAsState
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.graphics.*
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.layout.SubcomposeLayout
import com.kyant.backdrop.backdrops.layerBackdrop
import com.kyant.backdrop.backdrops.rememberLayerBackdrop
import com.kyant.backdrop.backdrops.rememberCombinedBackdrop
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.unit.Velocity
import com.kyant.backdrop.Backdrop
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

internal val nativeControlId=Regex("control-[0-9]{1,12}")
private val nativeEditRevision=java.util.concurrent.atomic.AtomicLong()
private fun fullWidthCompletion(key:String, count:Int) =
    count == 1 && (key == "console" || key.startsWith("tool:"))

internal fun JSONArray.nodes()=List(length()){getJSONObject(it)}
private val nativeKinds=setOf("range","button","toggle","input","select","text","heading","link","log","progress","app","group","license","loading","contributor","brand")
private val nativeLayouts=setOf("","setting","settings-section","toggle","row","edit-row","toolbar","controls","log-actions","log-content","card","quick-chips")
private val nativeTextKeys=listOf("label","value","detail","description","caption","placeholder")
internal fun validateNativeDocument(screen:JSONObject?) {
    if(screen==null)return
    require(screen.optString("unset").length<=256)
    var count=0;var logCount=0;var logCharacters=0
    val ids=HashSet<String>()
    fun validate(a:JSONArray,depth:Int) {
        require(depth<=8&&a.length()<=2200)
        for(index in 0 until a.length()) {
            val n=a.getJSONObject(index)
            require(++count<=6000)
            require(n.getString("kind") in nativeKinds)
            require(n.getString("id").matches(nativeControlId)&&ids.add(n.getString("id")))
            for(k in nativeTextKeys)require(n.optString(k).length<=262144)
            require(n.optString("icon").length<=131072)
            if(n.getString("kind")=="loading")require(n.optString("indicator") in setOf("","orbit","circular"))
            val kind=n.getString("kind")
            if(kind=="license"){val uri=android.net.Uri.parse(n.getString("url"));require(n.getString("url").length<=4096&&uri.scheme=="https"&&!uri.host.isNullOrBlank()&&uri.userInfo==null)}
            if(kind=="log"){require(++logCount<=NativeLogCache.MAX_ROWS);val length=n.getString("label").length;val spans=n.optJSONArray("spans");require((spans?.length()?:0)<=25);val rendered=if(spans==null)length else (0 until spans.length()).sumOf{spans.getJSONObject(it).getString("text").length};logCharacters+=maxOf(length,rendered);require(length<=8193&&rendered<=8193&&logCharacters<=170000)}
            require(n.optString("layout") in nativeLayouts)
            if(kind!="group"&&kind!="progress")require(n.getString("label").length<=262144)
            if(kind=="range") {
                val min=n.getInt("min");val max=n.getInt("max");val value=n.getString("value").toInt()
                require(min>=0&&max<=256&&max>min&&value in min..max)
                require(n.optString("preserved").length<=262144&&n.optString("zeroLabel").length<=256)
            }
            if(kind in setOf("input","select"))require(n.getString("value").length<=262144)
            if(kind=="app"||kind=="license"||(kind=="group"&&n.optString("layout")=="setting"))require(n.getString("detail").trim().length<=262144)
            if(kind=="group" || kind=="app")require(n.getJSONArray("children").length()<=2200)
            if(kind=="select") {
                val options=n.getJSONArray("options");require(options.length()<=1000)
                val values=HashSet<String>()
                for(i in 0 until options.length()){
                    val o=options.getJSONObject(i)
                    val value=o.getString("value")
                    require(value.length<=262144 && o.getString("label").length<=262144 && values.add(value))
                }
            }
            if(kind=="progress") {
                val rows=n.getJSONArray("rows");require(rows.length()<=8)
                for(i in 0 until rows.length()){val r=rows.getJSONObject(i);require(r.getString("label").length<=262144);require(r.getDouble("value").let{it.isFinite()&&it in 0.0..1.0})}
            }
            n.optJSONArray("spans")?.let { spans ->
                require(spans.length()<=8192)
                for(i in 0 until spans.length())require(spans.getJSONObject(i).getString("text").length<=262144)
            }
            n.optJSONArray("children")?.let{validate(it,depth+1)}
        }
    }
    for(k in listOf("key","title","eyebrow","subtitle","hint","cancel"))require(screen.getString(k).length<=262144)
    validate(screen.getJSONArray("nodes"),0);validate(screen.getJSONArray("footer"),0)
    screen.optJSONObject("dialog")?.let { require(it.getString("id").matches(nativeControlId));validate(it.getJSONArray("nodes"),0) }
}

internal data class NativeDocumentStyle(val text:Color,val accent:Color,val backdrop:Backdrop,val scale:Float,val resumed:Boolean,val uiStyle:String,val card:Color,val field:Color,val muted:Color,val line:Color,val compact:Boolean=false,val grouped:Boolean=false,val inDialog:Boolean=false,val unset:String="未設定",val reducedMotion:Boolean=false,val controlText:Color=text,val controlMuted:Color=muted) {
    fun surfaceStyle()=copy(text=controlText,muted=controlMuted)
    @Composable fun text(size:Int=16,bold:Boolean=false)=nativeTextStyle(color=text,fontSize=size.sp,fontWeight=if(bold)FontWeight.Medium else FontWeight.Normal,scale=scale)

}

// View-only state: scoped to the live HTTP session and route, never backup choices.
internal fun resumeKey(session:String,route:String):String = java.security.MessageDigest.getInstance("SHA-256").digest((session+"\n"+route).toByteArray()).joinToString(""){"%02x".format(it)}
// Only non-sensitive presentation flags and coordinates. No actions, paths or input text.
@Composable internal fun rememberResumeInt(session:String,route:String,default:Int=0):androidx.compose.runtime.MutableState<Int>{
    val ctx=androidx.compose.ui.platform.LocalContext.current.applicationContext
    val prefs=remember{ctx.getSharedPreferences("native_viewport_v1",android.content.Context.MODE_PRIVATE)}
    val id=remember(session,route){resumeKey(session,"ui:"+route)}
    val state=remember(id){
        val saved=runCatching{org.json.JSONObject(prefs.getString(id,null)?:"{}")}.getOrNull()
        mutableStateOf(if(saved!=null && System.currentTimeMillis()-saved.optLong("time") in 0L..604800000L)
            saved.optInt("value",default) else default)
    }
    if(session.isNotEmpty() && LocalNativeNavigationActive.current){
        LaunchedEffect(id,state){
            var previous=state.value
            snapshotFlow{state.value}.collect{value->
                if(value!=previous){
                    previous=value
                    prefs.edit().putString(id,org.json.JSONObject().put("time",System.currentTimeMillis()).put("value",value).toString()).apply()
                }
            }
        }
    }
    return state
}
@Composable internal fun rememberResumeList(session:String,route:String,requestedEnabled:Boolean=true):androidx.compose.foundation.lazy.LazyListState {
    val enabled=requestedEnabled&&LocalNativeNavigationActive.current
    val context=androidx.compose.ui.platform.LocalContext.current.applicationContext
    val prefs=remember{context.getSharedPreferences("native_viewport_v1",android.content.Context.MODE_PRIVATE)}
    val id=remember(session,route){resumeKey(session,route)}
    LaunchedEffect(id){withContext(Dispatchers.IO){val entries=prefs.all;if(entries.size>256){val edit=prefs.edit();entries.entries.filter{it.key!=id}.sortedBy{try{org.json.JSONObject(it.value.toString()).optLong("time")}catch(_:Exception){0L}}.take(entries.size-256).forEach{edit.remove(it.key)};edit.apply()}}}
    val initial=remember(id){try{org.json.JSONObject(prefs.getString(id,null)?:"{}")}catch(_:Exception){org.json.JSONObject()}}
    val fresh=System.currentTimeMillis()-initial.optLong("time",0)<7L*24*3600*1000
    val list=key(id){rememberLazyListState(if(fresh)initial.optInt("index",0).coerceIn(0,100000)else 0,if(fresh)initial.optInt("offset",0).coerceIn(0,100000)else 0)}
    var restored by remember(id){mutableStateOf(!fresh)}
    LaunchedEffect(list,id,enabled){
        if(!enabled||restored)return@LaunchedEffect
        val target=initial.optInt("index",0).coerceIn(0,100000)
        val loaded=kotlinx.coroutines.withTimeoutOrNull(3000){snapshotFlow{Pair(list.layoutInfo.totalItemsCount,list.isScrollInProgress)}.first{it.first>target||it.second}}
        if(list.layoutInfo.totalItemsCount==0)snapshotFlow{list.layoutInfo.totalItemsCount}.first{it>0}
        if(loaded?.second!=true&&!list.isScrollInProgress&&list.layoutInfo.totalItemsCount>0)list.scrollToItem(target.coerceAtMost(list.layoutInfo.totalItemsCount-1),initial.optInt("offset",0).coerceIn(0,100000))
        restored=true
    }
    fun save(){
        if(!restored||!enabled||session.isEmpty()||list.layoutInfo.totalItemsCount==0)return
        val value=org.json.JSONObject().put("index",list.firstVisibleItemIndex).put("offset",list.firstVisibleItemScrollOffset).put("time",System.currentTimeMillis()).toString()
        val edit=prefs.edit().putString(id,value)
        edit.apply()
    }
    LaunchedEffect(list,id,enabled){
        if(!enabled)return@LaunchedEffect
        snapshotFlow{list.layoutInfo.totalItemsCount}.first{it>0}
        // While moving, observe only the motion boundary. Reading pixel offsets in
        // snapshotFlow wakes its collector every frame even though checkpoints are
        // only needed every 250 ms. Idle positions remain observed for jumps/layout.
        var checkpoint:Pair<Int,Int>?=null
        snapshotFlow {
            if(list.isScrollInProgress)null
            else Pair(list.firstVisibleItemIndex,list.firstVisibleItemScrollOffset)
        }.collectLatest { idlePosition ->
            if(idlePosition!=null){
                save()
                checkpoint=idlePosition
            }else while(true){
                kotlinx.coroutines.delay(250)
                val position=Pair(list.firstVisibleItemIndex,list.firstVisibleItemScrollOffset)
                // A fling can remain active after reaching an edge; do not rewrite it.
                if(restored&&position!=checkpoint){save();checkpoint=position}
            }
        }
    }
    DisposableEffect(list,id,enabled){onDispose{save()}}
    return list
}

// Preload while there is still room for the current fling; reaching an edge
// first consumes its velocity. Returning to live output requires the real bottom.
internal fun consolePrefetchEdge(direction:Int,before:Long,after:Long,viewport:Int,canOlder:Boolean,canNewer:Boolean,historyActive:Boolean,atBottom:Boolean):String {
    if(viewport<=0)return ""
    val margin=viewport.toLong()*3
    return when {
        direction<0&&before<=margin&&canOlder->"olderId"
        direction>0&&after<=margin&&canNewer->"newerId"
        direction>0&&atBottom&&historyActive&&!canNewer->"latestId"
        else->""
    }
}

@Composable private fun documentStyle(screen:JSONObject,data:JSONObject,backdrop:Backdrop,resumed:Boolean):NativeDocumentStyle{
    val rawStyle=NativeDocumentStyle(Color(data.optLong("foreground",0xffeeeeeeL).toInt()),Color(data.optLong("accent",0xff96bdffL).toInt()),backdrop,data.optDouble("scale",1.0).coerceIn(.7,1.5).toFloat(),resumed,data.optString("uiStyle","miuix"),Color(data.optLong("cardColor",0xff242424L).toInt()),Color(data.optLong("fieldColor",0xff2d2d2dL).toInt()),Color(data.optLong("mutedColor",0xffaaaaaaL).toInt()),Color(data.optLong("lineColor",0xff404040L).toInt()),unset=NativeLanguage.text(androidx.compose.ui.platform.LocalContext.current,screen.optString("unset","未設定")),reducedMotion=data.optBoolean("reducedMotion"),controlText=Color(data.optLong("controlForeground",data.optLong("foreground")).toInt()),controlMuted=Color(data.optLong("controlMuted",data.optLong("mutedColor")).toInt()))
    val style=if(LocalNativeMaterial.current){
        val c=androidx.compose.material3.MaterialTheme.colorScheme
        rawStyle.copy(text=if(data.optBoolean("fontAdaptive"))rawStyle.text else c.onBackground,
            accent=c.primary,card=c.surfaceBright,field=c.surfaceContainerHighest,
            muted=if(data.optBoolean("fontAdaptive"))rawStyle.muted else c.onSurfaceVariant,
            line=c.outline,controlText=c.onSurface,controlMuted=c.onSurfaceVariant)
    }else rawStyle
    return remember(style){style}
}
@Composable internal fun NativeReplayProgress(node:JSONObject,data:JSONObject,backdrop:Backdrop,active:Boolean){
    NativeFlowProgress(node,documentStyle(node,data,backdrop,active))
}

// A menu return replaces the prompt and its epoch in one publication. Keep the
// outgoing sheet in its original composition until its own window finishes.
@Composable internal fun NativePromptOverlay(screen:JSONObject?,data:JSONObject,backdrop:Backdrop,resumed:Boolean,dispatch:NativeChrome.Action,onMotion:(Boolean)->Unit) {
    var outgoing by remember { mutableStateOf<Pair<JSONObject,JSONObject>?>(null) }
    val current=remember(screen,data){screen?.let{it to data}}
    if(current!=null) {
        val sheet=screen?.optJSONObject("dialog")?.optBoolean("bottomSheet")==true
        SideEffect { outgoing=if(sheet)current else null }
    }
    val frame=current?:outgoing?:return
    val (page,model)=frame
    key(model.getString("epoch"),page.getString("key")) {
        NativeDocument(page,model,emptyList(),backdrop,resumed,dispatch,
            closingSheet=current==null,onSheetHidden={if(outgoing===frame)outgoing=null},onMotion=onMotion)
    }
}

@Composable internal fun NativeDocument(screen:JSONObject,data:JSONObject,logs:List<NativeLogChunk>,backdrop:Backdrop,resumed:Boolean,dispatch:NativeChrome.Action,powerSave:Boolean=false,closingSheet:Boolean=false,onSheetHidden:()->Unit={},onMotion:(Boolean)->Unit) {
    val style=documentStyle(screen,data,backdrop,resumed)
    val epoch=data.getString("epoch")
    val navigationActive by rememberUpdatedState(LocalNativeNavigationActive.current)
    val dialog=screen.optJSONObject("dialog")
    fun send(kind:String,id:String,value:String=""):Long {
        if(!navigationActive)return -1L
        val r=nativeEditRevision.incrementAndGet()
        if(kind=="license"){dispatch.invoke("license:"+id,epoch);return r}
        dispatch.invoke("screen:"+JSONObject().put("kind",kind).put("id",id).put("value",value).put("revision",r),epoch)
        return r
    }
    NativeDocumentDialog(screen,data,dialog,style,closingSheet,onSheetHidden,::send){send("dismiss",it)}
    if(screen.optBoolean("dialogOnly"))return
    val importWallpaper=rememberWallpaperImport()
    // Result pages share one navigation entry but retain independent scroll positions.
    val logScope=if(screen.getString("key")=="console")screen.optLong("logBase") else 0L
    val scrollKey=if(logScope>0L)"console:$logScope" else screen.getString("key").takeIf{it.startsWith("tool:")}
        ?:data.optString("sectionRoute").ifEmpty{screen.getString("key")}
    val list=rememberResumeList(data.optString("resumeSession"),scrollKey,(screen.optInt("appPage",-1)>=0||screen.getString("key")!="editor:apps")&&(screen.getString("key")!="console"||screen.optJSONObject("history")?.optBoolean("loading")!=true))
    val appPage=screen.optInt("appPage",-1)
    val previousAppPage=remember {intArrayOf(appPage)}
    SideEffect {
        if(appPage>=0 && previousAppPage[0]!=appPage)list.requestScrollToItem(0)
        previousAppPage[0]=appPage
    }
    LaunchedEffect(list.isScrollInProgress){onMotion(list.isScrollInProgress)}
    DisposableEffect(Unit){onDispose{onMotion(false)}}
    val viewPrefs=androidx.compose.ui.platform.LocalContext.current.getSharedPreferences("native_viewport_v1",android.content.Context.MODE_PRIVATE)
    val followKey=remember(data.optString("resumeSession"),logScope){resumeKey(data.optString("resumeSession"),"console:following:$logScope")}
    var following by remember(followKey) { mutableStateOf(try{JSONObject(viewPrefs.getString(followKey,null)?:"{}").optBoolean("following",true)}catch(_:Exception){true}) }
    var scrollGesture by remember(followKey){mutableIntStateOf(0)}
    var historyRequestPending by remember(followKey){mutableStateOf(false)}
    var scrollDirection by remember(followKey){mutableIntStateOf(0)}
    var inputGestureActive by remember(followKey){mutableStateOf(false)}
    val logScrollConnection=remember(followKey){object:NestedScrollConnection{
        override fun onPreScroll(available:Offset,source:NestedScrollSource):Offset{
            if(source==NestedScrollSource.UserInput&&available.y!=0f){
                scrollDirection=if(available.y>0f)-1 else 1
                if(!inputGestureActive){inputGestureActive=true;scrollGesture++}
            }
            return Offset.Zero
        }
        override suspend fun onPreFling(available:Velocity):Velocity{inputGestureActive=false;return Velocity.Zero}
    }}
    fun saveFollowing(value:Boolean){if(navigationActive&&screen.getString("key")=="console")viewPrefs.edit().putString(followKey,JSONObject().put("following",value).put("time",System.currentTimeMillis()).toString()).apply()}
    var followRequest by remember { mutableIntStateOf(0) }
    val console=screen.getString("key")=="console"
    val history=screen.optJSONObject("history")
    val historyActive=history?.optBoolean("active")==true
    val licensePage=screen.getString("key")=="menu:licenses"
    val nodes=remember(screen){screen.getJSONArray("nodes").nodes()}
    val footer=remember(screen){screen.getJSONArray("footer").nodes()}
    // A tall clipped card can lose hit testing far below its origin. Keep the
    // original document and control IDs, but give each setting a lazy item.
    val sections=remember(nodes,console){
        if(console) emptyMap() else nodes.mapNotNull { section ->
            if(section.optString("layout")!="settings-section") return@mapNotNull null
            val children=section.getJSONArray("children").nodes()
            if(children.size<2 || children.any{it.optString("layout")!="setting"}) null
            else section.getString("id") to children
        }.toMap()
    }
    val lazyCount=nodes.size+sections.values.sumOf{it.size-1}
    val brandPage=nodes.any{it.optString("kind")=="brand"}
    val viewportHeight by remember(list){derivedStateOf{list.layoutInfo.viewportSize.height}}
    val density=LocalDensity.current.density
    val dividerPaint=remember(density,style.scale,style.muted,style.controlMuted,console) {
        val unit=density*style.scale
        val lineColor=(if(console)style.controlMuted.copy(alpha=.38f) else style.muted.copy(alpha=.65f)).toArgb()
        android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply {
            color=lineColor;strokeWidth=unit
            this.style=android.graphics.Paint.Style.STROKE
            pathEffect=android.graphics.DashPathEffect(floatArrayOf(4f*unit,4f*unit),0f)
        }
    }
    val userDragging by list.interactionSource.collectIsDraggedAsState()
    // Queue the tail position for the same measure pass as the new rows. A
    // post-layout coroutine briefly displays the old position before correcting it.
    val tailTarget=listOf(lazyCount,logs.size,logs.lastOrNull()?.rows?.lastOrNull()?.id,
        logs.lastOrNull()?.height,viewportHeight,followRequest,following,historyActive,dialog!=null,userDragging,list.isScrollInProgress)
    val appliedTail=remember { arrayOf<List<Any?>?>(null) }
    SideEffect {
        if(appliedTail[0]!=tailTarget){
            appliedTail[0]=tailTarget
            if(console&&following&&!historyActive&&history?.optBoolean("loading")!=true&&dialog==null&&!userDragging&&!list.isScrollInProgress&&logs.isNotEmpty()){
                val logViewport=list.layoutInfo.viewportSize.height.takeIf{it>0}?:viewportHeight
                list.requestScrollToItem((logs.size-1).coerceAtLeast(0),((logs.lastOrNull()?.height?:0)-logViewport+(28*density).toInt()).coerceAtLeast(0))
            }
        }
    }
    LaunchedEffect(followRequest) {
        if(followRequest>0&&console&&!historyActive&&logs.isNotEmpty()){
            val logViewport=list.layoutInfo.viewportSize.height.takeIf{it>0}?:viewportHeight
            list.scrollToItem((logs.size-1).coerceAtLeast(0),((logs.lastOrNull()?.height?:0)-logViewport+(28*density).toInt()).coerceAtLeast(0))
        }
    }
    LaunchedEffect(userDragging) { if(console&&userDragging){following=false;saveFollowing(false);history?.optString("readId")?.takeIf{it.isNotEmpty()}?.let{send("click",it)}} }
    LaunchedEffect(history?.optLong("revision",0)) {
        historyRequestPending=false
        if(historyActive){following=false}
        else if(history?.optString("direction")=="live"){following=true;saveFollowing(true);followRequest++}
    }
    // History extends the same keyed list. LazyColumn retains the visible anchor;
    // no scrollToItem is issued when older/newer records arrive.
    val logOffsets=remember(logs){LongArray(logs.size+1).also{offsets->logs.forEachIndexed{i,chunk->offsets[i+1]=offsets[i]+chunk.height}}}
    val pagingHistory by rememberUpdatedState(history)
    val pagingLogs by rememberUpdatedState(logs)
    val pagingOffsets by rememberUpdatedState(logOffsets)
    val pagingStart by rememberUpdatedState(if(console)0 else lazyCount+1)
    LaunchedEffect(scrollGesture,history?.optLong("revision",0),console,dialog!=null,navigationActive,list) {
        if(navigationActive&&scrollGesture>0&&console&&dialog==null&&!historyRequestPending&&history?.optBoolean("loading")==false){
            val edge=snapshotFlow{
                val h=pagingHistory ?: return@snapshotFlow ""
                val chunks=pagingLogs
                val offsets=pagingOffsets
                val firstLog=pagingStart // header, then non-log nodes
                val index=list.firstVisibleItemIndex-firstLog
                val first=list.layoutInfo.visibleItemsInfo.firstOrNull{it.index==list.firstVisibleItemIndex}
                // Wait for the matching measure pass after prepending/trimming rows.
                if(index in chunks.indices&&first?.key!=chunks[index].id) ""
                else {
                    val before=offsets[index.coerceIn(0,chunks.size)]+if(index>=0)list.firstVisibleItemScrollOffset else 0
                    val viewport=list.layoutInfo.viewportSize.height
                    val after=(offsets.last()-before-viewport).coerceAtLeast(0)
                    val edge=consolePrefetchEdge(scrollDirection,before,after,viewport,h.optBoolean("canLoadOlder"),h.optBoolean("canLoadNewer"),h.optBoolean("active"),!list.canScrollForward)
                    if(edge=="latestId"&&h.optString(edge).isEmpty()) "" else edge
                }
            }.first{it.isNotEmpty()}
            val h=pagingHistory?:return@LaunchedEffect
            val actionId=h.optString(edge).takeIf{it.isNotEmpty()}?:return@LaunchedEffect
            historyRequestPending=send("click",actionId,h.optLong("revision",0).toString())>=0
        }
    }
    val headerInset=nativeHeaderInset(LocalNativeMaterial.current)
    val underlay=data.optBoolean("glassContent")&&!console
    val scrollBackdrop=rememberLayerBackdrop()
    val footerBackdrop=rememberCombinedBackdrop(backdrop,scrollBackdrop)
    val brandBackground=if(brandPage) nativeBrandBackground(style) else Modifier
    NativeDocumentViewport(underlay&&!LocalNativeMaterial.current,Modifier.fillMaxSize().then(brandBackground).windowInsetsPadding(WindowInsets.statusBars.only(WindowInsetsSides.Top).union(WindowInsets.displayCutout.only(WindowInsetsSides.Horizontal))),content={ bottomInset ->
        if(console){
            val surfaceStyle=style.surfaceStyle()
            val context=androidx.compose.ui.platform.LocalContext.current
            Column(Modifier.fillMaxSize().padding(start=nativeListSideMargin,top=8.dp,end=nativeListSideMargin,bottom=12.dp+bottomInset),verticalArrangement=Arrangement.spacedBy(10.dp)){
                for(n in nodes)if(n.getString("kind")!="heading")key(n.getString("id")){
                    NativeNode(n,style,::send)
                }
                val consoleStatusNode=nodes.firstOrNull{it.optBoolean("consoleFixed")}
                val consoleDone=consoleStatusNode?.optBoolean("ended")==true||consoleStatusNode?.optBoolean("pendingComplete")==true
                var logsExpanded by remember(scrollKey){mutableStateOf(true)}
                var userToggledLogs by remember(scrollKey){mutableStateOf(false)}
                val screenAnomalies=screen.optJSONArray("anomalies")
                val hasConsoleAnomalies=if(screenAnomalies!=null)screenAnomalies.length()>0 else remember(logs){logs.any{c->c.rows.any{!it.divider && (it.anomalyLevel ?: classifyLogAnomaly(it.text.text))>0}}}
                LaunchedEffect(consoleDone,hasConsoleAnomalies){
                    if(!userToggledLogs && consoleDone){
                        logsExpanded=hasConsoleAnomalies
                    }
                }
                NativeComponentCard(style.uiStyle,style.card,surfaceStyle.text,modifier=if(logsExpanded)Modifier.weight(1f) else Modifier.fillMaxWidth(),backdrop=style.backdrop,miuixRadius=22.dp){
                    var anomalyMode by rememberResumeInt(data.optString("resumeSession"),"$scrollKey:anomalies")
                    var onlyAnomalies by remember(scrollKey){mutableStateOf(anomalyMode==1)}
                    LaunchedEffect(onlyAnomalies){anomalyMode=if(onlyAnomalies)1 else 0}
                    var highlightedRow by remember(followKey){mutableStateOf<String?>(null)}
                    val anomalyScanning=screen.optBoolean("anomalyScanning")
                    val anomalyIncomplete=screen.optBoolean("anomalyIncomplete")
                    val jumpAnomalyId=screen.optString("jumpAnomalyId")
                    data class AnomalyItem(val key:String,val text:String,val level:Int,val from:Long,val rowId:String?)
                    val anomalyEntries=remember(logs,screenAnomalies){
                        if(screenAnomalies!=null){
                            List(screenAnomalies.length()){idx->
                                val a=screenAnomalies.getJSONObject(idx)
                                val off=a.optLong("from",-1L)
                                AnomalyItem("off:$off:$idx",a.optString("text"),a.optInt("level",1),off,null)
                            }
                        }else{
                            logs.flatMap{it.rows}.mapNotNull{row->
                                if(row.divider)return@mapNotNull null
                                val level=row.anomalyLevel ?: classifyLogAnomaly(row.text.text)
                                if(level>0) AnomalyItem("row:${row.id}",row.text.text.trim(),level,row.from,row.id) else null
                            }
                        }
                    }
                    val totalLogRows=remember(logs){logs.sumOf{it.rows.size}}
                    val isDarkSurface=surfaceStyle.text.luminance()>.5f
                    val errTint=if(isDarkSurface)Color(0xFFF87171) else Color(0xFFDC2626)
                    val warnTint=if(isDarkSurface)Color(0xFFFBBF24) else Color(0xFFD97706)
                    val ambientMode=LocalConsoleHoliday.current?.let{ConsoleAmbientMode.Holiday(it)} ?: ConsoleAmbientMode.ProgressWeather
                    val consoleProgressPct=if(ambientMode is ConsoleAmbientMode.Holiday) 0f else remember(nodes){
                        val statusNode=nodes.firstOrNull{it.optBoolean("consoleFixed")}
                        val pct=statusNode?.optInt("overallPct",-1)?:-1
                        if(pct>=0) pct.toFloat().coerceIn(0f,100f)
                        else if(statusNode?.optBoolean("ended")==true||statusNode?.optBoolean("pendingComplete")==true) 100f
                        else 0f
                    }
                    val hasWallpaper=LocalWallpaperVisible.current
                    val ambientAnimate=resumed&&!screen.optBoolean("displayDark")&&navigationActive&&!powerSave&&!style.reducedMotion&&dialog==null&&!userDragging&&!historyActive
                    Box(if(logsExpanded)Modifier.fillMaxSize() else Modifier.fillMaxWidth()){
                        if(logsExpanded)NativeConsoleAmbientCanvas(ambientMode,consoleProgressPct,isDarkSurface,hasWallpaper,ambientAnimate,Modifier.matchParentSize())
                        Column(if(logsExpanded)Modifier.fillMaxSize() else Modifier.fillMaxWidth()){
                            FlowRow(
                                Modifier.fillMaxWidth().padding(start=16.dp,end=10.dp,top=6.dp,bottom=if(logsExpanded)4.dp else 6.dp),
                                itemVerticalAlignment=Alignment.CenterVertically,
                                horizontalArrangement=Arrangement.SpaceBetween
                            ){
                                val logHeadingText=if(consoleDone)"${NativeLanguage.text(context,"原始執行日誌")} ($totalLogRows)" else NativeLanguage.text(context,"即時執行日誌")
                                BasicText(logHeadingText,style=surfaceStyle.text(12,true).copy(color=surfaceStyle.muted,fontFeatureSettings="tnum"))
                            FlowRow(itemVerticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(4.dp)){
                                Box(
                                    Modifier.heightIn(min=36.dp)
                                        .clickable(role=Role.Button){userToggledLogs=true;logsExpanded=!logsExpanded}
                                        .padding(horizontal=2.dp,vertical=4.dp),
                                    contentAlignment=Alignment.Center
                                ){
                                    Box(Modifier.clip(RoundedCornerShape(999.dp)).background(surfaceStyle.text.copy(alpha=.07f)).padding(horizontal=10.dp,vertical=5.dp)){
                                        BasicText(NativeLanguage.text(context,if(logsExpanded)"收起 ▴" else "展開 ▾"),style=surfaceStyle.text(11,true).copy(color=surfaceStyle.muted))
                                    }
                                }
                                if(logsExpanded&&logs.isNotEmpty()&&(anomalyEntries.isNotEmpty()||onlyAnomalies||anomalyScanning||anomalyIncomplete)){
                                    Box(
                                        Modifier.heightIn(min=36.dp)
                                            .clickable(role=Role.Button){onlyAnomalies=!onlyAnomalies}
                                            .padding(horizontal=2.dp,vertical=4.dp),
                                        contentAlignment=Alignment.Center
                                    ){
                                        Box(Modifier.clip(RoundedCornerShape(999.dp)).background(if(onlyAnomalies)Color(0xFFEF4444).copy(alpha=.16f) else surfaceStyle.text.copy(alpha=.07f)).padding(horizontal=10.dp,vertical=5.dp)){
                                            val suffix=when{
                                                anomalyScanning->"…"
                                                anomalyIncomplete->"+"
                                                else->""
                                            }
                                            val label=if(onlyAnomalies)"${NativeLanguage.text(context,"顯示全部")} ($totalLogRows)" else "${NativeLanguage.text(context,"僅異常")} (${anomalyEntries.size}$suffix)"
                                            BasicText(label,style=surfaceStyle.text(11,true).copy(color=if(onlyAnomalies)errTint else surfaceStyle.muted,fontFeatureSettings="tnum"))
                                        }
                                    }
                                }
                                if(logsExpanded&&logs.isNotEmpty()){
                                    Box(
                                        Modifier.heightIn(min=36.dp)
                                            .clickable(role=Role.Button){
                                                val allText=(if(onlyAnomalies)anomalyEntries.joinToString("\n"){it.text} else logs.joinToString("\n"){it.text}).takeLast(200_000)
                                                val cm=context.getSystemService(android.content.Context.CLIPBOARD_SERVICE) as? android.content.ClipboardManager
                                                cm?.setPrimaryClip(android.content.ClipData.newPlainText("SpeedBackup Log",allText))
                                                NativeToastBus.show(context,NativeLanguage.text(context,"已複製目前日誌"))
                                            }
                                            .padding(horizontal=2.dp,vertical=4.dp),
                                        contentAlignment=Alignment.Center
                                    ){
                                        Box(Modifier.clip(RoundedCornerShape(999.dp)).background(surfaceStyle.text.copy(alpha=.07f)).padding(horizontal=10.dp,vertical=5.dp)){
                                            BasicText(NativeLanguage.text(context,"複製"),style=surfaceStyle.text(11,true).copy(color=surfaceStyle.muted))
                                        }
                                    }
                                }
                                if(!logsExpanded){
                                }else if(following&&!historyActive){
                                    Box(Modifier.heightIn(min=36.dp).padding(horizontal=4.dp),contentAlignment=Alignment.Center){
                                        BasicText(NativeLanguage.text(context,"自動捲動中"),style=surfaceStyle.text(11,true).copy(color=style.accent))
                                    }
                                }else{
                                    Box(
                                        Modifier.heightIn(min=36.dp)
                                            .clickable(role=Role.Button){
                                                scrollGesture=0
                                                scrollDirection=0
                                                inputGestureActive=false
                                                if(!historyActive){following=true;saveFollowing(true);followRequest++}
                                                history?.optString("followLiveId")?.takeIf{it.isNotEmpty()}?.let{send("click",it)}
                                            }
                                            .padding(horizontal=2.dp,vertical=4.dp),
                                        contentAlignment=Alignment.Center
                                    ){
                                        Box(Modifier.clip(RoundedCornerShape(999.dp)).background(style.accent.copy(alpha=.15f)).padding(horizontal=11.dp,vertical=5.dp)){
                                            BasicText("↓ ${NativeLanguage.text(context,"回到底部")}",style=surfaceStyle.text(11,true).copy(color=style.accent))
                                        }
                                    }
                                }
                            }
                        }
                        if(logsExpanded){
                        Box(Modifier.fillMaxWidth().height(1.dp).background(surfaceStyle.text.copy(alpha=.07f)))
                        (ambientMode as? ConsoleAmbientMode.Holiday)?.holiday?.let{hol->
                            BasicText(
                                NativeLanguage.text(context,hol.greeting),
                                modifier=Modifier.fillMaxWidth().padding(start=16.dp,end=16.dp,top=8.dp,bottom=2.dp),
                                style=surfaceStyle.text(12,true).copy(color=if(isDarkSurface)Color(0xFFF59E0B) else Color(0xFFD97706))
                            )
                        }
                        if(logs.isEmpty()){
                            Box(Modifier.weight(1f).fillMaxWidth(),contentAlignment=Alignment.Center){
                                BasicText(NativeLanguage.text(context,"尚無執行日誌"),style=surfaceStyle.text(13).copy(color=surfaceStyle.muted))
                            }
                        }else if(onlyAnomalies){
                            if(anomalyEntries.isEmpty()){
                                Box(Modifier.weight(1f).fillMaxWidth(),contentAlignment=Alignment.Center){
                                    val message=when{
                                        anomalyScanning->"正在掃描較早的執行日誌…"
                                        anomalyIncomplete->"較早的執行日誌未能完整掃描"
                                        else->"目前沒有警告或錯誤紀錄"
                                    }
                                    BasicText(NativeLanguage.text(context,message),style=surfaceStyle.text(13).copy(color=surfaceStyle.muted))
                                }
                            }else LazyColumn(state=rememberResumeList(data.optString("resumeSession"),"$scrollKey:errors"),modifier=Modifier.weight(1f).fillMaxWidth(),contentPadding=PaddingValues(horizontal=12.dp,vertical=10.dp),verticalArrangement=Arrangement.spacedBy(6.dp)){
                                items(anomalyEntries.size,key={anomalyEntries[it].key}){idx->
                                    val item=anomalyEntries[idx]
                                    val isErr=item.level>=2
                                    val tint=if(isErr)errTint else warnTint
                                    val bg=(if(isErr)Color(0xFFEF4444) else Color(0xFFF59E0B)).copy(alpha=if(isDarkSurface).15f else .11f)
                                    Box(Modifier.fillMaxWidth().clip(RoundedCornerShape(8.dp)).background(bg).clickable(role=Role.Button){
                                        val localPos=item.rowId?.let{nativeLogPosition(logs,it)} ?: nativeLogPositionByOffset(logs,item.from)
                                        following=false
                                        saveFollowing(false)
                                        scrollGesture=0
                                        scrollDirection=0
                                        inputGestureActive=false
                                        onlyAnomalies=false
                                        if(localPos!=null){
                                            highlightedRow=item.rowId
                                            list.requestScrollToItem(localPos.first,localPos.second)
                                            if(!historyActive)history?.optString("readId")?.takeIf{it.isNotEmpty()}?.let{send("click",it)}
                                        }else if(item.from>=0L && jumpAnomalyId.isNotEmpty()){
                                            send("click",jumpAnomalyId,item.from.toString())
                                        }
                                    }.padding(horizontal=10.dp,vertical=6.dp)){
                                        BasicText(item.text,style=surfaceStyle.text(12).copy(color=tint,fontFamily=androidx.compose.ui.text.font.FontFamily.Monospace))
                                    }
                                }
                            }
                        }else LazyColumn(state=list,modifier=Modifier.weight(1f).fillMaxWidth().nestedScroll(logScrollConnection),
                            contentPadding=PaddingValues(horizontal=16.dp,vertical=12.dp),verticalArrangement=Arrangement.spacedBy(0.dp)){
                            for(chunk in logs)item(chunk.id){
                                val localDensity=LocalDensity.current
                                val height=with(localDensity){chunk.height.toDp()}
                                Canvas(Modifier.fillMaxWidth().height(height).semantics{text=chunk.text}){
                                    drawIntoCanvas{canvas->
                                        val native=canvas.nativeCanvas;native.save()
                                        for(row in chunk.rows){
                                            if(row.id==highlightedRow)drawRect(style.accent.copy(alpha=.20f),Offset.Zero,androidx.compose.ui.geometry.Size(size.width,row.layout.height.toFloat()))
                                            if(row.divider)native.drawLine(0f,row.layout.height*.5f,size.width,row.layout.height*.5f,dividerPaint)
                                            else row.layout.draw(native)
                                            native.translate(0f,row.advance(chunk.gap).toFloat())
                                        }
                                        native.restore()
                                    }
                                }
                            }
                        }
                        val consoleHint=screen.optString("hint")
                        if(consoleHint.isNotEmpty()){
                            Box(Modifier.fillMaxWidth().height(1.dp).background(surfaceStyle.text.copy(alpha=.07f)))
                            Row(
                                Modifier.fillMaxWidth().padding(start=16.dp,end=16.dp,top=9.dp,bottom=12.dp),
                                verticalAlignment=Alignment.CenterVertically
                            ){
                                BasicText(consoleHint,style=surfaceStyle.text(12).copy(color=surfaceStyle.muted))
                            }
                        }
                        }
                    }
                    }
                }
                if(!logsExpanded)Spacer(Modifier.weight(1f))
            }
        } else LazyColumn(state=list,modifier=Modifier.fillMaxSize().then(if(underlay)Modifier.layerBackdrop(scrollBackdrop) else Modifier),contentPadding=PaddingValues(start=nativeListSideMargin,top=8.dp,end=nativeListSideMargin,bottom=24.dp+bottomInset),verticalArrangement=Arrangement.spacedBy(0.dp)) {
            item("header") { Column(Modifier.padding(start=headerInset,end=headerInset,bottom=16.dp),verticalArrangement=Arrangement.spacedBy(4.dp)) {
                if(licensePage||brandPage) {
                    val back=footer.firstOrNull()
                    if(back!=null)NativeBackButton(back.getString("label"),style.text,Modifier.offset(x=nativeBackButtonOffset(LocalNativeMaterial.current))){send("click",back.getString("id"))}
                }
                NativePageHeading(screen.getString("title"),style.text,style.scale,subtitle=screen.optString("subtitle"))
            } }
            if(screen.has("wallpaperSystem"))item("wallpaper-preview"){
                NativeWallpaperPreview(Color(data.optLong("background",0xff151c30L).toInt()),style.text,style.text(14))
            }
            if(screen.has("wallpaperSystem"))item("wallpaper-settings"){
                val surfaceStyle=style.surfaceStyle()
                NativeComponentCard("miuix",style.card,surfaceStyle.text,backdrop=style.backdrop) {
                    Box(Modifier.padding(if(LocalNativeMaterial.current)0.dp else 16.dp)) {NativeWallpaperSettings(surfaceStyle.text,style.field,style.accent,surfaceStyle.text(17),!list.isScrollInProgress,importWallpaper,wallpaperText=style.text,animate=resumed&&!style.reducedMotion){send("click",screen.getString("wallpaperSystem"))}}
                }
            }
            for(n in nodes) {
                val section=sections[n.getString("id")]
                if(section!=null) {
                    section.forEachIndexed { index,row ->
                        item(row.getString("id")) {
                            val material=LocalNativeMaterial.current
                            val gap=if(index==section.lastIndex)12.dp else if(material)2.dp else 0.dp
                            Box(Modifier.fillMaxWidth().padding(bottom=gap)){
                                val grouped=style.surfaceStyle().copy(grouped=true)
                                if(material) NativeSettingSegment(index,section.size){
                                    NativeNode(row,grouped,::send)
                                }else{
                                    val top=if(index==0)24.dp else 0.dp
                                    val bottom=if(index==section.lastIndex)24.dp else 0.dp
                                    val shape=RoundedCornerShape(top,top,bottom,bottom)
                                    val surface=nativeSurface(style.card,shape)
                                    Box(Modifier.fillMaxWidth().then(surface.modifier).background(surface.color,shape)){
                                        CompositionLocalProvider(LocalNativeSurfaceBacked provides surface.frosted){
                                            NativeNode(row,grouped,::send)
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                else if(n.getString("kind")=="progress")stickyHeader(key=n.getString("id")) { NativeNode(n,style,::send) }
                else item(n.getString("id")) { Box(Modifier.padding(bottom=if(n.optString("kind")=="app"){9.dp}else if(n.optString("layout")=="setting"){if(n.optBoolean("last"))12.dp else 0.dp}else 12.dp)) { NativeNode(n,style) { kind,id,value ->
                    send(kind,id,value)
                } } }
            }
            for(chunk in logs)item(chunk.id){
                val density=LocalDensity.current
                val height=with(density){chunk.height.toDp()}
                Canvas(Modifier.fillMaxWidth().height(height).semantics{text=chunk.text}){
                    drawIntoCanvas{canvas->
                        val native=canvas.nativeCanvas;native.save()
                        for(row in chunk.rows){
                            if(row.divider)native.drawLine(0f,row.layout.height*.5f,size.width,row.layout.height*.5f,dividerPaint)
                            else row.layout.draw(native)
                            native.translate(0f,row.advance(chunk.gap).toFloat())
                        }
                        native.restore()
                    }
                }
            }
        }
    },footer={
        CompositionLocalProvider(LocalNativeFooterAction provides true,LocalNativeBackdrop provides if(underlay)footerBackdrop else backdrop) {
        val footerStyle=style
        val footerGap=if(LocalNativeMaterial.current)4.dp else 8.dp
        val isAppPickerDock=!licensePage&&!brandPage&&screen.optString("key")=="editor:apps"&&footer.size in 1..2
        val footerScrimBg=Color(data.optLong("background",if(style.text.luminance()>.5f)0xff08090cL else 0xfff5f6f9L).toInt())
        val hasWallpaper=LocalWallpaperVisible.current
        val footerScrim=if(underlay&&!LocalNativeMaterial.current&&!hasWallpaper)Modifier.background(Brush.verticalGradient(listOf(Color.Transparent,footerScrimBg.copy(alpha=.95f),footerScrimBg))) else Modifier
        if(isAppPickerDock){
            val material=LocalNativeMaterial.current
            val surfaceFooter=footerStyle.surfaceStyle()
            val isDark=surfaceFooter.text.luminance()>.5f
            val dockBg=if(material)androidx.compose.material3.MaterialTheme.colorScheme.surfaceBright else style.card
            val dockBorder=if(isDark)Color.White.copy(alpha=.12f) else Color.Black.copy(alpha=.06f)
            val primaryBtn=footer.last()
            val cancelBtn=if(footer.size==2)footer.first() else null
            val hintLines=screen.optString("hint").lines().filter{it.isNotBlank()}
            val titleLine=if(hintLines.size>=2)hintLines.first() else hintLines.firstOrNull().orEmpty().substringBefore(" · ")
            val subLine=if(hintLines.size>=2)hintLines.drop(1).joinToString(" · ") else hintLines.firstOrNull().orEmpty().substringAfter(" · ","")
            val primaryBg=if(material)androidx.compose.material3.MaterialTheme.colorScheme.primary else style.accent
            val primaryFg=if(material)androidx.compose.material3.MaterialTheme.colorScheme.onPrimary else top.yukonga.miuix.kmp.theme.MiuixTheme.colorScheme.onPrimary
            val primaryEnabled=!primaryBtn.optBoolean("disabled")
            val primaryLabel=primaryBtn.getString("label").substringAfter(" · ")
            val dockCtx=androidx.compose.ui.platform.LocalContext.current
            val appFilterNode=remember(nodes){
                fun findFilter(list:List<JSONObject>):JSONObject?{
                    for(item in list){
                        if(item.optBoolean("appFilter"))return item
                        item.optJSONArray("children")?.nodes()?.let{findFilter(it)}?.let{return it}
                    }
                    return null
                }
                findFilter(nodes)
            }
            val appFilterId=appFilterNode?.optString("id").orEmpty()
            val onlySelectedApps=appFilterNode?.optString("value")=="yes"
            val dockSubDisplay=if(appFilterNode!=null&&onlySelectedApps){
                NativeLanguage.text(dockCtx,"正在只顯示已選 · 點此顯示全部")
            }else if(subLine.isNotEmpty()) subLine else if(appFilterNode!=null){
                NativeLanguage.text(dockCtx,"點此單手只看已選")
            }else ""
            val dockHaptic=androidx.compose.ui.platform.LocalHapticFeedback.current
            val dockShape=RoundedCornerShape(22.dp)
            Box(Modifier.fillMaxWidth().then(footerScrim).padding(start=12.dp,end=12.dp,bottom=data.optDouble("bottom",20.0).coerceIn(0.0,160.0).dp,top=10.dp)){
                Column(Modifier.fillMaxWidth().clip(dockShape).background(dockBg)
                    .border(1.dp,dockBorder,dockShape)
                    .padding(horizontal=12.dp,vertical=10.dp),
                    verticalArrangement=Arrangement.spacedBy(8.dp)){
                    if(titleLine.isNotEmpty()||dockSubDisplay.isNotEmpty()||appFilterNode!=null){
                        Row(
                            Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                                .then(if(appFilterId.isNotEmpty())Modifier.clickable(role=Role.Button){
                                    dockHaptic.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
                                    send("value",appFilterId,if(onlySelectedApps)"all" else "yes")
                                } else Modifier)
                                .padding(horizontal=4.dp,vertical=2.dp),
                            verticalAlignment=Alignment.CenterVertically,
                            horizontalArrangement=Arrangement.spacedBy(8.dp)
                        ){
                            Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(2.dp)){
                                if(titleLine.isNotEmpty())BasicText(titleLine,style=surfaceFooter.text(13,true).copy(color=if(onlySelectedApps)style.accent else surfaceFooter.text,fontFeatureSettings="tnum"),maxLines=1,overflow=TextOverflow.Ellipsis)
                                if(dockSubDisplay.isNotEmpty())BasicText(dockSubDisplay,style=surfaceFooter.text(11).copy(color=if(onlySelectedApps)style.accent else surfaceFooter.muted,fontFeatureSettings="tnum"),maxLines=2,overflow=TextOverflow.Ellipsis)
                            }
                            if(appFilterNode!=null){
                                Box(Modifier.clip(RoundedCornerShape(999.dp)).background(if(onlySelectedApps)primaryBg else style.accent.copy(alpha=.14f)).padding(horizontal=8.dp,vertical=4.dp)){
                                    BasicText(NativeLanguage.text(dockCtx,if(onlySelectedApps)"已選 ▴" else "已選 ▾"),style=surfaceFooter.text(11,true).copy(color=if(onlySelectedApps)primaryFg else style.accent),maxLines=1)
                                }
                            }
                        }
                    }
                    Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
                        if(cancelBtn!=null){
                            val cancelEnabled=!cancelBtn.optBoolean("disabled")
                            Box(Modifier.weight(1f).clip(RoundedCornerShape(999.dp))
                                .background(surfaceFooter.text.copy(alpha=.08f))
                                .clickable(enabled=cancelEnabled,role=Role.Button){
                                    dockHaptic.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
                                    send("click",cancelBtn.getString("id"),"")
                                }
                                .heightIn(min=42.dp)
                                .padding(horizontal=12.dp,vertical=10.dp),contentAlignment=Alignment.Center){
                                BasicText(cancelBtn.getString("label"),style=surfaceFooter.text(13,true).copy(color=surfaceFooter.text.copy(alpha=if(cancelEnabled).85f else .4f)),maxLines=1,overflow=TextOverflow.Ellipsis)
                            }
                        }
                        Box(Modifier.weight(if(cancelBtn!=null)1.35f else 1f).clip(RoundedCornerShape(999.dp))
                            .background(primaryBg.copy(alpha=if(primaryEnabled)1f else .4f))
                            .clickable(enabled=primaryEnabled,role=Role.Button){
                                dockHaptic.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
                                send("click",primaryBtn.getString("id"),"")
                            }
                            .heightIn(min=42.dp)
                            .padding(horizontal=16.dp,vertical=10.dp),contentAlignment=Alignment.Center){
                            BasicText(primaryLabel,style=surfaceFooter.text(13,true).copy(color=primaryFg.copy(alpha=if(primaryEnabled)1f else .7f)),maxLines=1,overflow=TextOverflow.Ellipsis)
                        }
                    }
                }
            }
        } else if(!licensePage&&!brandPage)Column(Modifier.fillMaxWidth().then(footerScrim).padding(start=16.dp,end=16.dp,bottom=data.optDouble("bottom",20.0).coerceIn(0.0,160.0).dp,top=if(underlay&&!LocalNativeMaterial.current)12.dp else footerGap),verticalArrangement=Arrangement.spacedBy(footerGap)) {
            val footerHint=if(screen.optString("key")=="console")"" else screen.optString("hint")
            if(footerHint.isNotEmpty()){
                val material=LocalNativeMaterial.current
                val surfaceFooter=footerStyle.surfaceStyle()
                val isDark=surfaceFooter.text.luminance()>.5f
                val hintBg=if(material)androidx.compose.material3.MaterialTheme.colorScheme.surfaceBright else style.card
                val hintBorder=if(isDark)Color.White.copy(alpha=.12f) else Color.Black.copy(alpha=.06f)
                val hintFg=if(material)androidx.compose.material3.MaterialTheme.colorScheme.onSurfaceVariant else surfaceFooter.muted
                Box(Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(hintBg).border(1.dp,hintBorder,RoundedCornerShape(14.dp)).padding(horizontal=14.dp,vertical=8.dp)){
                    BasicText(footerHint,style=surfaceFooter.text(12).copy(color=hintFg))
                }
            }
            val footerMeasurer=rememberTextMeasurer()
            val footerDensity=LocalDensity.current
            val actionText=if(LocalNativeMaterial.current)materialScaled(androidx.compose.material3.MaterialTheme.typography.labelLarge) else style.text(17)
            val actionPadding=if(LocalNativeMaterial.current)48.dp else 32.dp
            BoxWithConstraints(Modifier.fillMaxWidth()) {
                val available=maxWidth-12.dp*(footer.size-1).coerceAtLeast(0)
                val cellWidth=available/footer.size.coerceAtLeast(1)
                val widths=footer.map { n ->
                    val label=n.getString("label")
                    val textWidth=with(footerDensity){footerMeasurer.measure(AnnotatedString(label),actionText,softWrap=false).size.width.toDp()}
                    // Reserve a full touch target even for a one-character action.
                    (textWidth+actionPadding+if(isBackLabel(label))24.dp else 0.dp).coerceAtLeast(48.dp)
                }
                val needed=widths.fold(0.dp){sum,width->sum+width}
                val stack=footer.size>1&&needed>available
                val equalWidths=widths.all{it<=cellWidth}
                if(stack)Column(verticalArrangement=Arrangement.spacedBy(10.dp)){
                    for(n in footer)NativeNode(n,footerStyle,::send,Modifier,centerLabel=true)
                }else Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min),horizontalArrangement=Arrangement.spacedBy(12.dp,Alignment.End)) {
                    for((index,n) in footer.withIndex())Box(if(fullWidthCompletion(screen.optString("key"),footer.size))Modifier.fillMaxWidth() else if(footer.size==1)Modifier.widthIn(max=200.dp) else Modifier.weight(if(equalWidths)1f else widths[index]/needed)){NativeNode(n,footerStyle,::send,Modifier.fillMaxHeight(),centerLabel=true)}
                }
            }
        }
        }
    })

}


@Composable private fun NativeDocumentDialog(screen:JSONObject,data:JSONObject,dialog:JSONObject?,style:NativeDocumentStyle,
    closingSheet:Boolean,onSheetHidden:()->Unit,send:(String,String,String)->Long,dismiss:(String)->Unit){
    // Retain the body until the library finishes its exit animation.
    var retainedDialog by remember(screen.optString("key"),data.optString("epoch")) { mutableStateOf<JSONObject?>(null) }
    SideEffect { if(dialog!=null)retainedDialog=dialog }
    val displayedDialog=dialog?:retainedDialog
    if(displayedDialog!=null)key(displayedDialog.getString("id"),style.uiStyle) {
        val active by rememberUpdatedState(!closingSheet&&dialog!=null&&dialog.optString("id")==displayedDialog.optString("id"))
        val dialogSend:(String,String,String)->Long={kind,id,value -> if(active)send(kind,id,value) else -1L}
        NativeComponentDialog(active,style.uiStyle,style.card,style.text,
            onDismissRequest={if(active&&!displayedDialog.optBoolean("buttonOnly"))dismiss(displayedDialog.getString("id"))},
            onDismissFinished={if(closingSheet)onSheetHidden() else if(dialog==null)retainedDialog=null},dismissible=!displayedDialog.optBoolean("buttonOnly"),
            bottomSheet=displayedDialog.optBoolean("bottomSheet")) {
            // Preserve sheet colors and layout on exit. The window still consumes
            // input, but the dispatch gate and semantics retire immediately.
            val keepBody=active||closingSheet
            val items=remember(displayedDialog,keepBody) {
                if(keepBody)displayedDialog.getJSONArray("nodes").nodes()
                else {
                    // Retained exit content must not advertise actions already rejected by dialogSend.
                    // Copy once on dismissal: never mutate the controller's live model.
                    val retained=JSONArray(displayedDialog.getJSONArray("nodes").toString())
                    fun disable(nodes:JSONArray) {
                        for(node in nodes.nodes()) {
                            node.put("disabled",true)
                            node.optJSONArray("children")?.let(::disable)
                            node.optJSONArray("options")?.let(::disable)
                        }
                    }
                    disable(retained)
                    retained.nodes()
                }
            }
            val dialogStyle=if(LocalNativeMaterial.current){
                val palette=androidx.compose.material3.MaterialTheme.colorScheme
                style.copy(inDialog=true,text=palette.onSurface,card=palette.surfaceContainerHigh,
                    field=palette.surfaceContainerHighest,muted=palette.onSurfaceVariant)
            } else {
                val palette=top.yukonga.miuix.kmp.theme.MiuixTheme.colorScheme
                style.copy(inDialog=true,text=palette.onBackground,card=palette.background,
                    field=palette.secondaryVariant,muted=palette.onSurfaceSecondary)
            }
            Column(Modifier.fillMaxWidth().heightIn(max=(LocalConfiguration.current.screenHeightDp*.85f).dp)
                .padding(20.dp)) {
                // Do not persist deletion targets in scroll keys or reuse the end
                // position of an earlier list for a new confirmation.
                val dialogScroll=if(displayedDialog.optBoolean("deletePreview")){
                    key(data.getString("epoch")){rememberLazyListState()}
                }else rememberResumeList(data.optString("resumeSession"),data.optString("sectionRoute")+":dialog:"+items.take(3).joinToString("|"){it.optString("kind")+":"+it.optString("label")+":"+it.optString("text")})
                LazyColumn(state=dialogScroll,modifier=Modifier.fillMaxWidth().weight(1f,fill=false),verticalArrangement=Arrangement.spacedBy(8.dp)) {
                    for(n in items.filterNot{it.optBoolean("dialogAction")})item(n.getString("id")){NativeNode(n,dialogStyle,dialogSend)}
                }
                for(n in items.filter{it.optBoolean("dialogAction")})key(n.getString("id")) {
                    CompositionLocalProvider(LocalNativeFooterAction provides true) {
                        Box(Modifier.padding(top=12.dp)){NativeNode(n,dialogStyle,dialogSend)}
                    }
                }
            }
        }
    }
}

/** Measure the footer before the viewport: no first-frame inset jump or hidden last row. */
@Composable private fun NativeDocumentViewport(overlay:Boolean,modifier:Modifier,content:@Composable (Dp)->Unit,footer:@Composable ()->Unit) {
    SubcomposeLayout(modifier) { constraints ->
        val footerNodes=subcompose("footer"){Box(Modifier.fillMaxWidth()){footer()}}
            .map{it.measure(constraints.copy(minHeight=0))}
        val footerHeight=footerNodes.maxOfOrNull{it.height}?:0
        val bodyHeight=(constraints.maxHeight-if(overlay)0 else footerHeight).coerceAtLeast(0)
        val body=subcompose("body"){content(if(overlay)footerHeight.toDp() else 0.dp)}
            .map{it.measure(constraints.copy(minHeight=bodyHeight,maxHeight=bodyHeight))}
        layout(constraints.maxWidth,constraints.maxHeight) {
            body.forEach{it.placeRelative(0,0)}
            footerNodes.forEach{it.placeRelative(0,constraints.maxHeight-it.height)}
        }
    }
}

@Composable private fun nativeBrandBackground(s:NativeDocumentStyle):Modifier {
    // Miuix uses HyperOS-inspired flowing AGSL aurora glow; MD3E stays on clean Material surface.
    // Brand ink/logo motion and glass/navigation effects remain independent.
    if(LocalNativeMaterial.current) {
        return Modifier.background(androidx.compose.material3.MaterialTheme.colorScheme.background)
    }
    val playing=s.resumed&&!s.reducedMotion&&LocalNativeNavigationActive.current
    return Modifier.brandAuroraBackground(s.card, playing, s.card.luminance()<.5f)
}

@Composable internal fun NativeBrandHeader(n:JSONObject,s:NativeDocumentStyle) {
    val context=androidx.compose.ui.platform.LocalContext.current
    val appVersion=remember(context){runCatching{context.packageManager.getPackageInfo(context.packageName,0).versionName.orEmpty()}.getOrDefault("")}
    val runtimeVersion=n.optString("detail").trim()
    val version=listOf(runtimeVersion,appVersion.takeIf{it.isNotBlank()}?.let{"App $it"}.orEmpty()).filter{it.isNotBlank()}.joinToString(" · ")
    val compact=LocalConfiguration.current.screenHeightDp<520
    val playing=s.resumed&&!s.reducedMotion&&LocalNativeNavigationActive.current
    Column(Modifier.fillMaxWidth().padding(horizontal=16.dp,vertical=if(compact)20.dp else 44.dp),horizontalAlignment=Alignment.CenterHorizontally) {
        NativeBrandLogo3D(Modifier.size(if(compact)108.dp else 136.dp), playing)
        Spacer(Modifier.height(10.dp))
        BasicText(n.optString("label","SpeedBackup"),Modifier.fillMaxWidth(),style=s.text(22,true).copy(color=s.text,textAlign=androidx.compose.ui.text.style.TextAlign.Center))
        if(version.isNotBlank()) {
            Spacer(Modifier.height(6.dp))
            BasicText(version,Modifier.fillMaxWidth(),style=s.text(14).copy(color=s.muted,textAlign=androidx.compose.ui.text.style.TextAlign.Center))
        }
        Spacer(Modifier.height(if(compact)8.dp else 20.dp))
    }
}
