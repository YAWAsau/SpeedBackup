package io.github.yawasau.speedbackup.webview

import android.graphics.BitmapFactory
import android.util.Base64
import androidx.compose.animation.core.*
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Apps
import androidx.compose.material.icons.filled.Checklist
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.Sms
import androidx.compose.material.icons.filled.Wifi
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONObject

// Stable numeric cells shared by packaging/compression and extraction. The
// event stream and progress animation retain their original update cadence.
private val transferProgress=Regex("^(.+?)\\s+已[處处]理[約约]([0-9]+(?:\\.[0-9]+)?\\s+\\S+)\\s+([0-9]+(?:\\.[0-9]+)?\\s+\\S+/s)$")
private val transferPercentage=Regex("^(.*?)([0-9]+(?:\\.[0-9]+)?%)$")
@Composable private fun NativeProgressLabel(label:String,s:NativeDocumentStyle) {
    val match=remember(label){transferProgress.matchEntire(label.trim())}
    if(match==null){BasicText(label,style=s.text().copy(fontFeatureSettings="tnum"));return}
    val phase=match.groupValues[1]
    val phaseMatch=transferPercentage.matchEntire(phase)
    val numeric=s.text().copy(fontFamily=androidx.compose.ui.text.font.FontFamily.Monospace,fontFeatureSettings="tnum")
    val measurer=rememberTextMeasurer()
    val density=LocalDensity.current
    val metricWidth=with(density){measurer.measure("1023.99 GB/s",numeric).size.width.toDp()}
    val tileBg=if(LocalNativeMaterial.current)androidx.compose.material3.MaterialTheme.colorScheme.surfaceContainerHighest.copy(alpha=.55f) else s.text.copy(alpha=.05f)
    Column(Modifier.fillMaxWidth(),verticalArrangement=Arrangement.spacedBy(8.dp)) {
        Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.SpaceBetween,verticalAlignment=Alignment.CenterVertically){
            BasicText(phaseMatch?.groupValues?.get(1)?.trim()?:phase,Modifier.weight(1f),style=s.text(16,true))
            phaseMatch?.let{BasicText(it.groupValues[2],style=numeric.copy(color=s.accent,fontWeight=FontWeight.Bold,fontSize=s.text(18).fontSize))}
        }
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val wide=maxWidth>=metricWidth*2+36.dp
            @Composable fun metric(title:String,value:String,valueColor:Color=s.text,modifier:Modifier=Modifier){
                Column(modifier.clip(RoundedCornerShape(14.dp)).background(tileBg).padding(horizontal=12.dp,vertical=8.dp),verticalArrangement=Arrangement.spacedBy(2.dp)){
                    BasicText(title,style=s.text().copy(color=s.muted,fontSize=s.text().fontSize*.78f))
                    BasicText(value,style=numeric.copy(color=valueColor,fontWeight=FontWeight.SemiBold),maxLines=1)
                }
            }
            val speedColor=if(LocalNativeMaterial.current)androidx.compose.material3.MaterialTheme.colorScheme.tertiary else Color(0xFF10B981)
            if(wide)Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(10.dp)){
                metric(if(label.contains("已处理"))"已处理约" else "已處理約",match.groupValues[2],s.text,Modifier.weight(1f))
                metric("速度",match.groupValues[3],speedColor,Modifier.weight(1f))
            }else Column(verticalArrangement=Arrangement.spacedBy(8.dp)){
                metric(if(label.contains("已处理"))"已处理约" else "已處理約",match.groupValues[2],s.text,Modifier.fillMaxWidth())
                metric("速度",match.groupValues[3],speedColor,Modifier.fillMaxWidth())
            }
        }
    }
}

@Composable internal fun NativeFlowProgress(n:JSONObject,s:NativeDocumentStyle) {
    val rows=remember(n){n.getJSONArray("rows").nodes()}
    val animate=s.resumed&&!s.reducedMotion&&n.optBoolean("animate",true)
    val consoleFixed=n.optBoolean("consoleFixed")
    val ended=n.optBoolean("ended")
    val surface=remember(s){s.surfaceStyle()}
    val positions=rows.mapIndexed { index,r -> key(r.optString("key",index.toString())) {
                val target=r.optDouble("value").toFloat().coerceIn(0f,1f)
                val position=remember { Animatable(target) }
                val waiting=r.optBoolean("indeterminate")
                LaunchedEffect(animate,waiting,target,r.optBoolean("visible"),s.uiStyle) {
                    if(!animate||!r.optBoolean("visible"))position.snapTo(target)
                    else if(waiting)position.snapTo(0f)
                    else if(target<position.value)position.snapTo(target) // A new phase must not sweep backwards.
                    else position.animateTo(target,tween(160,easing=LinearEasing))
                }
                position
    } }
    if(consoleFixed && rows.size>=2) {
        val context=androidx.compose.ui.platform.LocalContext.current
        val dark=surface.text.luminance()>.5f
        val workers=remember(n){n.optJSONArray("workers")?.nodes().orEmpty()}
        val phaseRow=rows[1]
        val rawPhase=n.optString("sourcePhase",phaseRow.optString("label")).trim()
        val match=remember(rawPhase){transferProgress.matchEntire(rawPhase)}
        // A blank backend sample ends a transfer. Legacy rows only use the current frame.
        val speedVal=n.optString("speedText",match?.groupValues?.get(3).orEmpty())
        val sizeVal=n.optString("sizeText",match?.groupValues?.get(2).orEmpty())
        val hasTransferMetrics=speedVal.isNotBlank()||sizeVal.isNotBlank()
        val phaseCore=match?.groupValues?.get(1)?:rawPhase
        val pctMatch=remember(phaseCore){transferPercentage.matchEntire(phaseCore)}
        val cleanPhase=(pctMatch?.groupValues?.get(1)?.trim()?.takeIf{it.isNotEmpty()}?:phaseCore)
        val pctText=pctMatch?.groupValues?.get(2)?:(if(ended)NativeLanguage.text(context,"完成") else if(phaseRow.optBoolean("indeterminate"))NativeLanguage.text(context,"準備中") else "")

        val blueC=if(dark)Color(0xFF60A5FA) else Color(0xFF2563EB)
        val cyanC=if(dark)Color(0xFF38BDF8) else Color(0xFF0284C7)
        val violetC=if(dark)Color(0xFFA78BFA) else Color(0xFF7C3AED)
        val greenC=if(dark)Color(0xFF34D399) else Color(0xFF059669)
        val amberC=if(dark)Color(0xFFFBBF24) else Color(0xFFD97706)
        val roseC=if(dark)Color(0xFFFB7185) else Color(0xFFE11D48)
        val completion=nativeCompletionState(n,ended,sizeVal)
        if(completion!=null) {
            NativeCompletionCard(completion,s)
            return
        }

        val jobTitle=n.optString("jobTitle")
        val sourceJob=n.optString("sourceJob",jobTitle)
        val phaseHint="$sourceJob $rawPhase"
        val slateC=if(dark)Color(0xFF94A3B8) else Color(0xFF64748B)
        val (targetColor,stageBadge)=when{
            ended -> greenC to NativeLanguage.text(context,"工作已完成")
            rawPhase.contains("失敗")||rawPhase.contains("failed",ignoreCase=true)||rawPhase.contains("error",ignoreCase=true)||rawPhase.contains("interrupted",ignoreCase=true)||rawPhase.contains("失败")||rawPhase.contains("錯誤")||rawPhase.contains("错误")||rawPhase.contains("中斷")||rawPhase.contains("中断") -> roseC to NativeLanguage.text(context,"狀態異常／中止")
            rawPhase.contains("停止")||rawPhase.contains("stopping",ignoreCase=true)||rawPhase.contains("cancel",ignoreCase=true)||rawPhase.contains("取消") -> slateC to NativeLanguage.text(context,"正在停止／取消")
            sourceJob=="備份管理"||sourceJob=="备份管理"||sourceJob=="Backup Manager" -> violetC to NativeLanguage.text(context,"備份管理")
            phaseHint.contains("串流")||phaseHint.contains("stream",ignoreCase=true)||phaseHint.contains("upload",ignoreCase=true)||phaseHint.contains("上傳")||phaseHint.contains("上传")||phaseHint.contains("發送")||phaseHint.contains("发送") -> cyanC to NativeLanguage.text(context,"遠端串流傳輸")
            phaseHint.contains("解壓")||phaseHint.contains("extract",ignoreCase=true)||phaseHint.contains("restore",ignoreCase=true)||phaseHint.contains("download",ignoreCase=true)||phaseHint.contains("install",ignoreCase=true)||phaseHint.contains("解压")||phaseHint.contains("還原")||phaseHint.contains("还原")||phaseHint.contains("恢復")||phaseHint.contains("恢复")||phaseHint.contains("下載")||phaseHint.contains("下载")||phaseHint.contains("安裝")||phaseHint.contains("安装") -> greenC to NativeLanguage.text(context,"正在解壓還原")
            phaseHint.contains("守護")||phaseHint.contains("guard",ignoreCase=true)||phaseHint.contains("freeze",ignoreCase=true)||phaseHint.contains("snapshot",ignoreCase=true)||phaseHint.contains("守护")||phaseHint.contains("cgroup",ignoreCase=true)||phaseHint.contains("凍結")||phaseHint.contains("冻结")||phaseHint.contains("快照") -> violetC to NativeLanguage.text(context,"備份守護與快照")
            phaseHint.contains("檢查")||phaseHint.contains("check",ignoreCase=true)||phaseHint.contains("verify",ignoreCase=true)||phaseHint.contains("scan",ignoreCase=true)||phaseHint.contains("检查")||phaseHint.contains("驗證")||phaseHint.contains("验证")||phaseHint.contains("校驗")||phaseHint.contains("校验")||phaseHint.contains("掃描")||phaseHint.contains("扫描")||phaseHint.contains("JSON",ignoreCase=true) -> amberC to NativeLanguage.text(context,"正在校驗檢查")
            phaseHint.contains("統計")||phaseHint.contains("statistics",ignoreCase=true)||phaseHint.contains("统计") -> cyanC to NativeLanguage.text(context,"正在統計分析")
            phaseHint.contains("重生")||phaseHint.contains("轉換")||phaseHint.contains("转换")||phaseHint.contains("刪除")||phaseHint.contains("删除")||phaseHint.contains("清理") -> violetC to NativeLanguage.text(context,"正在維護處理")
            hasTransferMetrics||phaseHint.contains("備份")||phaseHint.contains("backup",ignoreCase=true)||phaseHint.contains("compress",ignoreCase=true)||phaseHint.contains("pack",ignoreCase=true)||phaseHint.contains("备份")||phaseHint.contains("壓縮")||phaseHint.contains("压缩")||phaseHint.contains("封裝")||phaseHint.contains("封装") -> blueC to NativeLanguage.text(context,"正在封裝處理")
            else -> blueC to NativeLanguage.text(context,"作業執行中")
        }
        val phaseColor by androidx.compose.animation.animateColorAsState(targetColor,tween(320),label="consolePhaseColor")
        val wash=Brush.linearGradient(listOf(phaseColor.copy(alpha=if(dark).21f else .13f),phaseColor.copy(alpha=if(dark).04f else .02f),Color.Transparent))
        val tileBg=if(LocalNativeMaterial.current)androidx.compose.material3.MaterialTheme.colorScheme.surfaceContainerHighest.copy(alpha=.55f) else surface.text.copy(alpha=if(dark).06f else .045f)

        val itemKind=n.optString("itemKind","app")
        val progressLabel=if(itemKind=="archive_check" || itemKind=="json_check")"階段進度" else "整體進度"
        val pkgName=n.optString("packageName")
        val rawAppName=n.optString("appName")
        val countText=n.optString("countText")
        val stepTextRaw=n.optString("sourceStep",n.optString("stepText")).ifBlank{cleanPhase}
        val etaVal=n.optString("etaText").ifBlank{"—"}
        val iconB64=n.optString("iconBase64")
        val outcomeStr=n.optString("outcome")
        val outcomeTitleStr=n.optString("outcomeTitle")
        val outcomeDetailStr=n.optString("outcomeDetail")
        val isErrorState=outcomeStr=="failed"||outcomeStr=="cancelled"
        val isDoneState=ended||n.optBoolean("pendingComplete")||outcomeStr=="success"
        val displayPct=if(isDoneState&&!isErrorState)100 else n.optInt("overallPct",((positions.getOrNull(0)?.value?:0f)*100f).toInt()).coerceIn(0,100)
        val overallFraction by androidx.compose.animation.core.animateFloatAsState(
            targetValue=if(isDoneState&&!isErrorState)1f else (displayPct/100f).coerceIn(0f,1f),
            animationSpec=tween(if(animate)180 else 0,easing=LinearEasing),
            label="consoleOverallFraction"
        )
        val phaseIndeterminate=!isDoneState && phaseRow.optBoolean("indeterminate")
        val phaseFraction=(if(isDoneState&&!isErrorState)1f else (positions.getOrNull(1)?.value?:0f)).coerceIn(0f,1f)
        val phasePctBadge=when{
            isDoneState&&!isErrorState->"100%"
            pctText.isNotEmpty()->pctText
            phaseIndeterminate->NativeLanguage.text(context,"進行中")
            else->""
        }
        val cleanStepText=run{
            val stripped=progressLabelText(stepTextRaw,pctText.isNotEmpty())
            when(stripped){
                "封裝","封装","封存"->NativeLanguage.text(context,"即時封裝")
                "解壓","解压","解包"->NativeLanguage.text(context,"即時解壓")
                "壓縮","压缩"->NativeLanguage.text(context,"即時壓縮")
                "傳輸","传输"->NativeLanguage.text(context,"即時傳輸")
                ""->if(pctText.isNotEmpty())NativeLanguage.text(context,"即時進度") else NativeLanguage.text(context,stepTextRaw)
                else->NativeLanguage.text(context,stripped)
            }
        }
        val displayApp=when{
            outcomeTitleStr.isNotEmpty()->outcomeTitleStr
            rawAppName.isNotEmpty() && itemKind in setOf("wifi","comms","tail","verify","archive_check","json_check")->{
                val suffix=systemSuffix.find(rawAppName)?.value.orEmpty()
                NativeLanguage.text(context,rawAppName.removeSuffix(suffix))+suffix
            }
            rawAppName.isNotEmpty()->rawAppName
            jobTitle.isNotEmpty()->jobTitle
            else->NativeLanguage.text(context,cleanPhase)
        }
        val displayStep=when{
            outcomeDetailStr.isNotEmpty()->outcomeDetailStr.lines().firstOrNull().orEmpty()
            countText.isNotEmpty()&&cleanStepText.isNotEmpty()&&!progressCount.containsMatchIn(cleanStepText)&&!cleanStepText.contains(countText)->"$cleanStepText · $countText"
            else->cleanStepText
        }
        val iconUser=n.optInt("iconUser",-1)
        val singleAppIcon=workers.isEmpty() && itemKind in setOf("app","restore_app")
        val (appBitmap,iconPending)=if(singleAppIcon) progressIcon(iconUser,pkgName,
            if(itemKind=="restore_app")iconB64 else "") else null to false
        val barGradient=remember(isErrorState) {
            if(isErrorState) Brush.horizontalGradient(listOf(Color(0xFFF59E0B),Color(0xFFFB7185)))
            else Brush.horizontalGradient(listOf(Color(0xFFF59E0B),Color(0xFF34D399),Color(0xFF38BDF8)))
        }
        val workerSpeedTotal=if(workers.isNotEmpty())workers.sumOf{it.optLong("bytesPerSec",0L).coerceAtLeast(0L)} else 0L
        val effectiveSpeedVal=speedVal.ifEmpty{if(workerSpeedTotal>0L)"${formatBytesShort(workerSpeedTotal)}/s" else ""}
        // Samples clear between archives. Keep the remote job's metrics row in
        // the layout so the log viewport stays in place during these gaps.
        val showMetrics=sourceJob.contains("串流")||hasTransferMetrics||effectiveSpeedVal.isNotEmpty()||sizeVal.isNotEmpty()||(workers.isNotEmpty()&&etaVal!="—")

        NativeComponentCard(s.uiStyle,s.card,surface.text,backdrop=s.backdrop,miuixRadius=22.dp) {
            Column(Modifier.fillMaxWidth().background(wash).padding(14.dp),verticalArrangement=Arrangement.spacedBy(8.dp)) {
                // Row 1: Mode pill + clearly labeled overall progress
                Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.SpaceBetween){
                    Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
                        Row(
                            Modifier.clip(RoundedCornerShape(999.dp))
                                .background(phaseColor.copy(alpha=if(dark).18f else .12f))
                                .padding(horizontal=10.dp,vertical=4.dp),
                            verticalAlignment=Alignment.CenterVertically,
                            horizontalArrangement=Arrangement.spacedBy(6.dp)
                        ){
                            Box(Modifier.size(6.dp).clip(androidx.compose.foundation.shape.CircleShape).background(phaseColor))
                            BasicText(stageBadge,style=surface.text(11,true).copy(color=phaseColor),maxLines=1)
                        }
                        if(workers.isNotEmpty()){
                            Box(Modifier.clip(RoundedCornerShape(999.dp)).background(tileBg).padding(horizontal=8.dp,vertical=4.dp)){
                                BasicText("${NativeLanguage.text(context,"並發")} ×${workers.size}",style=surface.text(10,true).copy(color=surface.muted,fontFeatureSettings="tnum"),maxLines=1)
                            }
                        }
                    }
                    Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(5.dp)){
                        BasicText(NativeLanguage.text(context,progressLabel),style=surface.text(11).copy(color=surface.muted),maxLines=1)
                        BasicText("$displayPct%",style=surface.text(15,true).copy(fontFeatureSettings="tnum"),maxLines=1)
                    }
                }
                // Overall job progress bar (Material 3 Expressive 120fps wavy bar; Miuix clean 4dp bar)
                if(LocalNativeMaterial.current){
                    NativeMiuixProgress(NativeLanguage.text(context,progressLabel),{overallFraction},phaseColor,surface.text.copy(alpha=.12f))
                }else{
                    Box(Modifier.fillMaxWidth().height(4.dp).clip(RoundedCornerShape(999.dp)).background(surface.text.copy(alpha=.10f))){
                        if(overallFraction>0f){
                            Box(Modifier.fillMaxWidth(overallFraction.coerceAtLeast(.03f)).fillMaxHeight().clip(RoundedCornerShape(999.dp)).background(phaseColor))
                        }
                    }
                }
                if(workers.isNotEmpty()) {
                    Column(Modifier.fillMaxWidth(),verticalArrangement=Arrangement.spacedBy(6.dp)){
                        for(worker in workers) key(iconUser,worker.optString("op"),worker.optInt("index"),worker.optString("pkg")) {
                            NativeWorkerProgress(worker,iconUser,surface,phaseColor,tileBg,animate)
                        }
                    }
                } else {
                    // Row 2: Real App Icon + App Name & live step + right-aligned current tar/phase percentage
                    Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(10.dp)){
                        val bitmap = appBitmap
                        if(bitmap!=null){
                            androidx.compose.foundation.Image(
                                bitmap=bitmap,
                                contentDescription=displayApp,
                                modifier=Modifier.size(36.dp).clip(RoundedCornerShape(10.dp))
                            )
                        }else if(iconPending){
                            Spacer(Modifier.size(36.dp))
                        }else{
                            val badgeGrad=when{
                                isErrorState->Brush.linearGradient(listOf(Color(0xFFF59E0B),Color(0xFFFB7185)))
                                isDoneState->Brush.linearGradient(listOf(Color(0xFF22C55E),Color(0xFF10B981)))
                                itemKind=="media"->Brush.linearGradient(listOf(Color(0xFFF59E0B),Color(0xFFD97706)))
                                itemKind=="wifi"->Brush.linearGradient(listOf(Color(0xFF38BDF8),Color(0xFF0284C7)))
                                itemKind=="comms"->Brush.linearGradient(listOf(Color(0xFF34D399),Color(0xFF059669)))
                                itemKind=="verify"||itemKind=="archive_check"||itemKind=="json_check"->Brush.linearGradient(listOf(Color(0xFF818CF8),Color(0xFF4F46E5)))
                                else->Brush.linearGradient(listOf(Color(0xFF38BDF8),Color(0xFF6366F1)))
                            }
                            val fallbackIcon=when(itemKind){
                                "media"->Icons.Filled.Folder
                                "wifi"->Icons.Filled.Wifi
                                "comms"->Icons.Filled.Sms
                                "verify","archive_check","json_check"->Icons.Filled.Checklist
                                else->Icons.Default.Apps
                            }
                            Box(Modifier.size(36.dp).clip(RoundedCornerShape(10.dp)).background(badgeGrad),contentAlignment=Alignment.Center){
                                when {
                                    isErrorState -> BasicText("!",style=surface.text(14,true).copy(color=Color.White),maxLines=1)
                                    isDoneState -> BasicText("✓",style=surface.text(14,true).copy(color=Color.White),maxLines=1)
                                    else -> Image(fallbackIcon,contentDescription=null,Modifier.size(20.dp),colorFilter=ColorFilter.tint(Color.White))
                                }
                            }
                        }
                        Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(2.dp)){
                            BasicText(displayApp,style=surface.text(14,true),maxLines=1,overflow=TextOverflow.Ellipsis)
                            BasicText(displayStep.ifEmpty{" "},style=surface.text(12).copy(color=surface.muted),maxLines=1,overflow=TextOverflow.Ellipsis)
                        }
                        if(phasePctBadge.isNotEmpty()){
                            BasicText(phasePctBadge,Modifier.widthIn(max=108.dp),overflow=TextOverflow.Ellipsis,style=surface.text(13,true).copy(color=phaseColor,fontFeatureSettings="tnum"),maxLines=1)
                        }
                    }
                    // Row 3: Live current tar/phase progress bar (Material 3 120fps wavy bar; Miuix 3-stop gradient bar)
                    if(phaseIndeterminate){
                        NativeMiuixWaitingBar(cleanPhase,animate,phaseColor,surface.text.copy(alpha=.12f))
                    }else if(LocalNativeMaterial.current){
                        NativeMiuixProgress(cleanPhase,{phaseFraction},phaseColor,surface.text.copy(alpha=.12f))
                    }else{
                        Box(Modifier.fillMaxWidth().height(6.dp).clip(RoundedCornerShape(999.dp)).background(surface.text.copy(alpha=.10f))){
                            if(phaseFraction>0f){
                                Box(Modifier.fillMaxWidth(phaseFraction.coerceAtLeast(.04f)).fillMaxHeight().clip(RoundedCornerShape(999.dp)).background(barGradient))
                            }
                        }
                    }
                }
                // Row 4: 3-column stat cells (Speed | Processed | ETA)
                if(showMetrics){
                    Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(7.dp)){
                        Column(Modifier.weight(1f).clip(RoundedCornerShape(11.dp)).background(tileBg).padding(horizontal=9.dp,vertical=7.dp),verticalArrangement=Arrangement.spacedBy(2.dp)){
                            BasicText(NativeLanguage.text(context,if(workers.isNotEmpty())"總速率" else "即時速率"),style=surface.text(10).copy(color=surface.muted),maxLines=1)
                            BasicText(effectiveSpeedVal.ifEmpty{"—"},style=surface.text(12,true).copy(color=if(effectiveSpeedVal.isEmpty())surface.muted else greenC,fontFeatureSettings="tnum"),maxLines=1,overflow=TextOverflow.Ellipsis)
                        }
                        Column(Modifier.weight(1f).clip(RoundedCornerShape(11.dp)).background(tileBg).padding(horizontal=9.dp,vertical=7.dp),verticalArrangement=Arrangement.spacedBy(2.dp)){
                            BasicText(NativeLanguage.text(context,"已處理"),style=surface.text(10).copy(color=surface.muted),maxLines=1)
                            BasicText(sizeVal.ifEmpty{"—"},style=surface.text(12,true).copy(fontFeatureSettings="tnum"),maxLines=1,overflow=TextOverflow.Ellipsis)
                        }
                        Column(Modifier.weight(1f).clip(RoundedCornerShape(11.dp)).background(tileBg).padding(horizontal=9.dp,vertical=7.dp),verticalArrangement=Arrangement.spacedBy(2.dp)){
                            BasicText(NativeLanguage.text(context,"預估剩餘"),style=surface.text(10).copy(color=surface.muted),maxLines=1)
                            BasicText(etaVal,style=surface.text(12,true).copy(fontFeatureSettings="tnum"),maxLines=1,overflow=TextOverflow.Ellipsis)
                        }
                    }
                }
            }
        }
        return
    }
    NativeComponentCard(s.uiStyle,s.card,surface.text,backdrop=s.backdrop) {
        Column(Modifier.padding(18.dp),verticalArrangement=Arrangement.spacedBy(12.dp)) {
            for((index,r) in rows.withIndex())key(r.optString("key",index.toString())) {
                val position=positions[index]
                val waiting=r.optBoolean("indeterminate")
                if(r.getString("label").isNotEmpty())NativeProgressLabel(r.getString("label"),surface)
                if(r.optBoolean("visible")) {
                    if(waiting)NativeMiuixWaitingBar(r.getString("label"),animate,s.accent,surface.text.copy(alpha=.16f))
                    else NativeMiuixProgress(r.getString("label"),{position.value},s.accent,surface.text.copy(alpha=.16f))
                }

            }
        }
    }
}

private val progressSuffix=Regex("""[約约]?\s*\d+(?:\.\d+)?\s*%$""")
private val progressCount=Regex("""\b\d+/\d+\b""")
private val systemSuffix=Regex("""\s*\(\d+/\d+\)$""")
private fun progressLabelText(raw:String,hasBadge:Boolean):String {
    val text=raw.trim().trimEnd('·','・',' ')
    return if(hasBadge) text.replace(progressSuffix,"").trimEnd('·','・',' ') else text
}

@Composable
private fun progressIcon(iconUser:Int,pkg:String,iconB64:String):Pair<ImageBitmap?,Boolean> {
    val context=androidx.compose.ui.platform.LocalContext.current
    return key(iconUser,pkg,iconB64) {
        val cached=remember { if(iconB64.isEmpty()) InstalledIcons.cachedBitmap(iconUser,pkg)?.asImageBitmap() else null }
        val pending=cached==null && (iconB64.isNotEmpty() || (pkg.isNotEmpty() && iconUser>=0))
        val state by produceState(cached to pending) {
            if(pending) {
                val loaded=withContext(Dispatchers.IO) {
                    if(iconB64.isNotEmpty()){
                        try{
                            val raw=Base64.decode(iconB64,Base64.DEFAULT)
                            val opts=BitmapFactory.Options().apply{inJustDecodeBounds=true}
                            BitmapFactory.decodeByteArray(raw,0,raw.size,opts)
                            if(opts.outWidth in 1..512&&opts.outHeight in 1..512){
                                BitmapFactory.decodeByteArray(raw,0,raw.size)?.asImageBitmap()?.let{return@withContext it}
                            }
                        }catch(_:Exception){}
                    }
                    if(pkg.isNotEmpty()) InstalledIcons.bitmap(context,iconUser,pkg)?.asImageBitmap() else null
                }
                if(loaded==null) kotlinx.coroutines.delay(100)
                value=loaded to false
            }
        }
        state
    }
}

@Composable private fun NativeWorkerProgress(worker:JSONObject,iconUser:Int,style:NativeDocumentStyle,accent:Color,tileBg:Color,animate:Boolean) {
    val context=androidx.compose.ui.platform.LocalContext.current
    val pkg=worker.optString("pkg")
    val name=worker.optString("app").ifBlank{pkg}
    val entry=worker.optString("entry").takeUnless{it.isBlank()||it=="-"}
    val phase=when {
        worker.optString("stage")=="start" -> "準備中"
        worker.optString("op")=="restore" -> "還原中"
        else -> "備份中"
    }
    val stage=NativeLanguage.text(context,phase)
    val bytes=worker.optLong("bytes",-1)
    val total=worker.optLong("totalBytes",-1)
    val speed=worker.optLong("bytesPerSec",-1)
    val fraction=if(bytes>=0 && total>0)(bytes.toDouble()/total).coerceIn(0.0,0.999) else null
    val animatedFraction by animateFloatAsState(
        targetValue=(fraction?.toFloat() ?: 0f),
        animationSpec=tween(if(animate)160 else 0,easing=LinearEasing),
        label="workerFraction"
    )
    val completed=worker.optInt("itemsDone",-1)
    val items=worker.optInt("itemsTotal",-1)
    val transferred=when {
        bytes<0 -> null
        total>0 -> "${formatBytesShort(bytes)} / ${formatBytesShort(total)}"
        else -> formatBytesShort(bytes)
    }
    val speedText=if(speed>0)"${formatBytesShort(speed)}/s" else null
    val detail=listOfNotNull(entry,stage,transferred).joinToString(" · ")
    val count=when {
        fraction!=null -> "${(fraction*100).toInt()}%"
        items>0 && completed in 0..items -> "$completed/$items"
        else -> ""
    }
    val (iconBitmap,iconPending)=progressIcon(iconUser,pkg,"")
    Column(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(tileBg).padding(horizontal=10.dp,vertical=8.dp),
        verticalArrangement=Arrangement.spacedBy(5.dp)
    ) {
        Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)) {
            val bmp=iconBitmap
            if(bmp!=null) {
                Image(bitmap=bmp,contentDescription=name,modifier=Modifier.size(26.dp).clip(RoundedCornerShape(7.dp)))
            } else if(iconPending) {
                Spacer(Modifier.size(26.dp))
            } else {
                val workerFallback=if(pkg.isEmpty()) Icons.Filled.Folder else Icons.Default.Apps
                Box(Modifier.size(26.dp).clip(RoundedCornerShape(7.dp)).background(accent.copy(alpha=.16f)),contentAlignment=Alignment.Center) {
                    Image(workerFallback,contentDescription=null,Modifier.size(16.dp),colorFilter=ColorFilter.tint(accent))
                }
            }
            Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(1.dp)) {
                Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)) {
                    BasicText(name,Modifier.weight(1f),style=style.text(13,true),maxLines=1,overflow=TextOverflow.Ellipsis)
                    if(count.isNotEmpty())BasicText(count,style=style.text(12,true).copy(color=accent,fontFeatureSettings="tnum"))
                }
                Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)) {
                    BasicText(detail,Modifier.weight(1f),style=style.text(11).copy(color=style.muted),maxLines=1,overflow=TextOverflow.Ellipsis)
                    if(speedText!=null)BasicText(speedText,style=style.text(10,true).copy(color=style.muted,fontFeatureSettings="tnum"),maxLines=1)
                }
            }
        }
        val label="$name · $detail"
        if(fraction==null) NativeMiuixWaitingBar(label,animate,accent,style.text.copy(alpha=.12f))
        else NativeMiuixProgress(label,{animatedFraction},accent,style.text.copy(alpha=.12f))
    }
}
