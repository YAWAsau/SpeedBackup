package io.github.yawasau.speedbackup.webview

import androidx.compose.animation.core.*
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.unit.dp
import org.json.JSONObject

// The same value can be skipped by Compose when only the live log changed.
// Never retain the incoming mutable document in the completion card.
@Immutable
internal data class NativeCompletionState(
    val ended:Boolean,
    val pending:Boolean,
    val finalising:Boolean,
    val outcome:String,
    val title:String,
    val detail:String,
    val count:String,
    val size:String,
    val elapsed:String,
    val speed:String,
    val anomalies:Int,
    val scanning:Boolean,
    val incomplete:Boolean,
    val succeeded:Int,
    val failed:Int,
    val skipped:Int,
    val total:Int,
    val overall:Int
)

internal fun nativeCompletionState(n:JSONObject,ended:Boolean,sizeVal:String):NativeCompletionState? {
    val outcome=n.optString("outcome")
    val pending=n.optBoolean("pendingComplete")
    val finalising=n.optBoolean("finalising") && !ended && !pending
    if(!ended && !pending && !(finalising && outcome.isEmpty()))return null
    return NativeCompletionState(
        ended=ended,
        pending=pending,
        finalising=finalising,
        outcome=outcome,
        title=n.optString("outcomeTitle"),
        detail=n.optString("outcomeDetail"),
        count=n.optString("countText"),
        size=sizeVal,
        elapsed=n.optString("elapsedText"),
        speed=n.optString("summarySpeedText"),
        anomalies=n.optInt("anomalyCount",-1),
        scanning=n.optBoolean("anomalyScanning"),
        incomplete=n.optBoolean("anomalyIncomplete",true),
        succeeded=n.optInt("runSucceeded",-1),
        failed=n.optInt("runFailed",-1),
        skipped=n.optInt("runSkipped",0),
        total=n.optInt("runTotal",-1),
        overall=n.optInt("overallPct",0)
    )
}

@Composable
internal fun NativeCompletionCard(state:NativeCompletionState,s:NativeDocumentStyle) {
    val ended=state.ended
    val outcome=state.outcome
    val finalising=state.finalising
    val context=androidx.compose.ui.platform.LocalContext.current
    val surface=remember(s){s.surfaceStyle()}
    val dark=surface.text.luminance()>.5f
    val greenC=if(dark)Color(0xFF34D399) else Color(0xFF059669)
    val amberC=if(dark)Color(0xFFFBBF24) else Color(0xFFD97706)
    val roseC=if(dark)Color(0xFFFB7185) else Color(0xFFE11D48)
    if((ended || state.pending || finalising) && outcome.isEmpty()) {
        val label=when {
            finalising -> "正在收尾"
            ended -> "工作已結束"
            else -> "等待操作"
        }
        val detail=if(finalising)"資料已處理，正在確認背景服務與選單狀態，請稍候。" else "可捲動查看執行日誌。"
        NativeComponentCard(s.uiStyle,s.card,surface.text,backdrop=s.backdrop,miuixRadius=22.dp) {
            Column(
                Modifier.fillMaxWidth().padding(18.dp),
                verticalArrangement=Arrangement.spacedBy(4.dp)
            ) {
                BasicText(NativeLanguage.text(context,label),style=surface.text(18,true))
                BasicText(NativeLanguage.text(context,detail),style=surface.text(13).copy(color=surface.muted))
            }
        }
        return
    }
    if((ended || state.pending) && outcome.isNotEmpty()) {
        val isSuccess=outcome=="success"
        val isPartial=outcome=="partial"
        val isCancelled=outcome=="cancelled"
        val resultColor=when{
            isSuccess->greenC
            isPartial||outcome=="deferred"||outcome=="skipped"->amberC
            isCancelled->surface.muted
            else->roseC
        }
        val headline=state.title.ifBlank{NativeLanguage.text(context,when{
            isSuccess->"工作已完成"
            isPartial->"作業部分完成"
            isCancelled->"作業已中止"
            else->"工作未完成"
        })}
        val detail=state.detail.ifBlank{NativeLanguage.text(context,if(isSuccess)"全部流程已順利完成，詳細結果請查看下方日誌。" else "請查看下方日誌中的錯誤與處理結果。")}
        val summaryCount=state.count.trim()
        val summarySize=state.size.trim()
        val summaryElapsed=state.elapsed.trim()
        val summarySpeed=state.speed.trim()
        val summaryAnomalies=state.anomalies
        val health=ConsoleHealth.resolve(outcome,summaryAnomalies,state.scanning,state.incomplete)
        val runRate=RunSuccessRate.resolve(state.succeeded,state.failed,state.skipped,state.total)
        val summaryTileBg=if(LocalNativeMaterial.current)androidx.compose.material3.MaterialTheme.colorScheme.surfaceContainerHighest.copy(alpha=.55f) else surface.text.copy(alpha=if(dark).06f else .045f)
        val drawProgress=remember(outcome) { Animatable(if(s.reducedMotion)1f else 0f) }
        val badgeScale=remember(outcome) { Animatable(if(s.reducedMotion)1f else 0.72f) }
        LaunchedEffect(outcome,s.reducedMotion) {
            if(s.reducedMotion){drawProgress.snapTo(1f);badgeScale.snapTo(1f)}
            else{
                badgeScale.animateTo(1f,spring(dampingRatio=0.58f,stiffness=380f))
                drawProgress.animateTo(1f,tween(380,easing=FastOutSlowInEasing))
            }
        }
        val resultWash=Brush.linearGradient(listOf(resultColor.copy(alpha=if(dark).24f else .15f),resultColor.copy(alpha=if(dark).06f else .03f),Color.Transparent))
        NativeComponentCard(s.uiStyle,s.card,surface.text,backdrop=s.backdrop,miuixRadius=24.dp) {
            Column(Modifier.fillMaxWidth().background(resultWash)) {
                Row(
                    Modifier.fillMaxWidth().padding(horizontal=18.dp,vertical=18.dp),
                    verticalAlignment=Alignment.CenterVertically,
                    horizontalArrangement=Arrangement.spacedBy(16.dp)
                ) {
                    Box(
                        Modifier.size(56.dp)
                            .graphicsLayer{scaleX=badgeScale.value;scaleY=badgeScale.value}
                            .clip(androidx.compose.foundation.shape.CircleShape)
                            .background(resultColor.copy(alpha=if(dark).22f else .14f)),
                        contentAlignment=Alignment.Center
                    ) {
                        Canvas(Modifier.size(28.dp)) {
                            val p=drawProgress.value
                            val stroke=Stroke(width=3.2.dp.toPx(),cap=StrokeCap.Round,join=StrokeJoin.Round)
                            if(isSuccess) {
                                val p1=(p/0.42f).coerceIn(0f,1f)
                                val p2=((p-0.42f)/0.58f).coerceIn(0f,1f)
                                val x0=size.width*0.16f; val y0=size.height*0.54f
                                val x1=size.width*0.42f; val y1=size.height*0.78f
                                val x2=size.width*0.86f; val y2=size.height*0.24f
                                val path=Path().apply {
                                    moveTo(x0,y0)
                                    lineTo(x0+(x1-x0)*p1,y0+(y1-y0)*p1)
                                    if(p2>0f) lineTo(x1+(x2-x1)*p2,y1+(y2-y1)*p2)
                                }
                                drawPath(path,color=resultColor,style=stroke)
                            } else if(isPartial||outcome=="deferred"||outcome=="skipped") {
                                val p1=(p/0.65f).coerceIn(0f,1f)
                                val cx=size.width*0.5f
                                if(p1>0f) drawLine(resultColor,Offset(cx,size.height*0.18f),Offset(cx,size.height*(0.18f+0.42f*p1)),strokeWidth=3.4.dp.toPx(),cap=StrokeCap.Round)
                                if(p>0.65f) drawCircle(resultColor,radius=2.2.dp.toPx()*((p-0.65f)/0.35f).coerceIn(0f,1f),center=Offset(cx,size.height*0.78f))
                            } else if(isCancelled) {
                                val inset=size.width*0.24f
                                val side=(size.width-inset*2f)*p.coerceIn(0f,1f)
                                if(side>0f) drawRoundRect(resultColor,topLeft=Offset((size.width-side)/2f,(size.height-side)/2f),size=Size(side,side),cornerRadius=CornerRadius(4.dp.toPx()))
                            } else {
                                val p1=(p/0.5f).coerceIn(0f,1f)
                                val p2=((p-0.5f)/0.5f).coerceIn(0f,1f)
                                val a=size.width*0.22f; val b=size.width*0.78f
                                if(p1>0f) drawLine(resultColor,Offset(a,a),Offset(a+(b-a)*p1,a+(b-a)*p1),strokeWidth=3.2.dp.toPx(),cap=StrokeCap.Round)
                                if(p2>0f) drawLine(resultColor,Offset(b,a),Offset(b-(b-a)*p2,a+(b-a)*p2),strokeWidth=3.2.dp.toPx(),cap=StrokeCap.Round)
                            }
                        }
                    }
                    Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(4.dp)) {
                        Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)) {
                            BasicText(headline,Modifier.weight(1f,fill=false),style=surface.text(18,true).copy(fontWeight=FontWeight.Bold),maxLines=1,overflow=TextOverflow.Ellipsis)
                            if(runRate!=null && runRate.failed>0){
                                val failColor=if(runRate.succeeded>0) amberC else roseC
                                Box(Modifier.clip(RoundedCornerShape(999.dp)).background(failColor.copy(alpha=if(dark).20f else .12f)).padding(horizontal=9.dp,vertical=3.dp)) {
                                    BasicText("${NativeLanguage.text(context,"失敗")} ${runRate.failed}",style=surface.text(11,true).copy(color=failColor,fontFeatureSettings="tnum"),maxLines=1)
                                }
                            }
                        }
                        BasicText(detail,style=surface.text(13).copy(color=surface.muted))
                    }
                }
                Box(Modifier.fillMaxWidth().padding(horizontal=16.dp).height(1.dp).background(surface.text.copy(alpha=.07f)))
                Row(
                    Modifier.fillMaxWidth().padding(horizontal=14.dp,vertical=12.dp),
                    horizontalArrangement=Arrangement.spacedBy(8.dp)
                ) {
                    Column(Modifier.weight(1f).clip(RoundedCornerShape(12.dp)).background(summaryTileBg).padding(horizontal=10.dp,vertical=9.dp),verticalArrangement=Arrangement.spacedBy(3.dp)) {
                        BasicText(NativeLanguage.text(context,"總耗時"),style=surface.text(10).copy(color=surface.muted),maxLines=1)
                        BasicText(summaryElapsed.ifEmpty{"—"},style=surface.text(13,true).copy(fontFeatureSettings="tnum"),maxLines=1,overflow=TextOverflow.Ellipsis)
                    }
                    Column(Modifier.weight(1f).clip(RoundedCornerShape(12.dp)).background(summaryTileBg).padding(horizontal=10.dp,vertical=9.dp),verticalArrangement=Arrangement.spacedBy(3.dp)) {
                        val processedLabel=if(runRate!=null && runRate.skipped>0) NativeLanguage.text(context,"已處理 · 略過 %d").format(runRate.skipped) else if(runRate!=null) NativeLanguage.text(context,"成功") else NativeLanguage.text(context,"已處理")
                        val processedVal=if(runRate!=null) listOf(runRate.fractionText,summarySize).filter{it.isNotEmpty()}.joinToString(" · ") else listOf(summarySize,summaryCount).filter{it.isNotEmpty()}.joinToString(" · ").ifEmpty{summarySpeed.ifEmpty{"—"}}
                        BasicText(processedLabel,style=surface.text(10).copy(color=surface.muted),maxLines=1,overflow=TextOverflow.Ellipsis)
                        BasicText(processedVal,style=surface.text(13,true).copy(fontFeatureSettings="tnum"),maxLines=1,overflow=TextOverflow.Ellipsis)
                    }
                    val rateLabel=if(runRate!=null && runRate.skipped==0) NativeLanguage.text(context,"成功率") else NativeLanguage.text(context,"完成率")
                    val rateText=when{
                        runRate!=null && runRate.failed==0 && (runRate.succeeded+runRate.skipped)>=runRate.total -> "100%"
                        runRate!=null && runRate.percentText.isNotEmpty() -> runRate.percentText
                        runRate!=null -> "${(((runRate.succeeded+runRate.failed+runRate.skipped).toLong()*100L)/runRate.total).coerceIn(0L,100L)}%"
                        isSuccess -> "100%"
                        else -> "${state.overall.coerceIn(0,100)}%"
                    }
                    val rateIsClean=isSuccess && (runRate==null || runRate.failed==0) && health!=ConsoleHealth.FAILED
                    val rateColor=when{
                        outcome=="failed" || (runRate!=null && runRate.failed>0 && runRate.succeeded==0) -> roseC
                        isPartial || (runRate!=null && runRate.failed>0) || outcome=="deferred" || outcome=="skipped" -> amberC
                        rateIsClean -> greenC
                        else -> surface.muted
                    }
                    val rateBg=if(rateColor==greenC || rateColor==surface.muted) summaryTileBg else rateColor.copy(alpha=if(dark).16f else .10f)
                    Column(Modifier.weight(1f).clip(RoundedCornerShape(12.dp)).background(rateBg).padding(horizontal=10.dp,vertical=9.dp),verticalArrangement=Arrangement.spacedBy(3.dp)) {
                        BasicText(rateLabel,style=surface.text(10).copy(color=if(rateColor==greenC || rateColor==surface.muted) surface.muted else rateColor),maxLines=1)
                        BasicText(rateText,style=surface.text(13,true).copy(color=rateColor,fontFeatureSettings="tnum"),maxLines=1,overflow=TextOverflow.Ellipsis)
                    }
                }
            }
        }
        return
    }
}
