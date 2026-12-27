package io.github.yawasau.speedbackup.webview

import kotlin.math.roundToInt
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.*
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import top.yukonga.miuix.kmp.basic.HsvHueSlider
import top.yukonga.miuix.kmp.basic.HsvSaturationSlider
import top.yukonga.miuix.kmp.basic.HsvValueSlider

// Seed colors are opaque #RRGGBB. Keep the seven Miuix shade rows and
// use its individual HSV controls, since both complete pickers include alpha.
private const val columns=13
private const val rows=7
private val shades=List(columns*rows){ index ->
    val row=index/columns
    val col=index%columns
    val base=Color.hsv(col*30f,1f,187f/255f)
    fun channel(v:Float)=if(row<3)v+(1f-v)*(.25f*(3-row)) else v*(1f-.2f*(row-3))
    if(col==12)Color.hsv(0f,0f,1f-row/6f)
    else Color(channel(base.red),channel(base.green),channel(base.blue))
}

// The upstream gradient sliders expose pointer input only.
@Composable private fun SeedChannel(label:String,value:Float,change:(Float)->Unit,content:@Composable ()->Unit){
    Box(Modifier.fillMaxWidth().semantics {
        contentDescription=label
        progressBarRangeInfo=ProgressBarRangeInfo(value,0f..1f)
        setProgress { change(it.coerceIn(0f,1f));true }
    }){content()}
}

@Composable internal fun NativeSeedPicker(color:Color,sliders:Boolean,onColor:(Color)->Unit){
    val send by rememberUpdatedState(onColor)
    if(sliders){
        // Preserve hue at zero saturation, and saturation at zero value.
        val initial=remember { FloatArray(3).also{android.graphics.Color.colorToHSV(color.toArgb(),it)} }
        var hue by remember { mutableFloatStateOf(initial[0]) }
        var saturation by remember { mutableFloatStateOf(initial[1]) }
        var value by remember { mutableFloatStateOf(initial[2]) }
        fun emit(){send(Color.hsv(hue,saturation,value))}
        val ctx=androidx.compose.ui.platform.LocalContext.current
        val setHue:(Float)->Unit={hue=it*360f;emit()}
        val setSaturation:(Float)->Unit={saturation=it;emit()}
        val setValue:(Float)->Unit={value=it;emit()}
        Column(Modifier.fillMaxWidth().semantics{stateDescription=NativeMaterialColors.formatSeedColor(color)},
            verticalArrangement=Arrangement.spacedBy(12.dp)){
            SeedChannel(NativeLanguage.text(ctx,"色相"),hue/360f,setHue){HsvHueSlider(hue,setHue)}
            SeedChannel(NativeLanguage.text(ctx,"飽和度"),saturation,setSaturation){HsvSaturationSlider(hue,saturation,setSaturation)}
            SeedChannel(NativeLanguage.text(ctx,"明暗"),value,setValue){HsvValueSlider(hue,saturation,value,setValue)}
        }
        return
    }
    val rtl=LocalLayoutDirection.current==LayoutDirection.Rtl
    val selected=remember(color){
        fun square(x:Float)=x*x
        shades.indices.minBy { i ->
            val c=shades[i]
            square(c.red-color.red)+square(c.green-color.green)+square(c.blue-color.blue)
        }
    }
    Canvas(Modifier.fillMaxWidth().heightIn(max=180.dp).aspectRatio(columns.toFloat()/rows)
        .clip(RoundedCornerShape(16.dp))
        .semantics{
            stateDescription=NativeMaterialColors.formatSeedColor(color)
            progressBarRangeInfo=ProgressBarRangeInfo(selected.toFloat(),0f..shades.lastIndex.toFloat(),shades.size-2)
            setProgress { send(shades[it.roundToInt().coerceIn(shades.indices)]);true }
        }
        .pointerInput(rtl){
            awaitEachGesture {
                var change=awaitFirstDown()
                var last=-1
                while(change.pressed && size.width>0 && size.height>0){
                    val x=(change.position.x*columns/size.width).toInt().coerceIn(0,columns-1)
                    val y=(change.position.y*rows/size.height).toInt().coerceIn(0,rows-1)
                    val index=y*columns+(if(rtl)columns-1-x else x)
                    if(index!=last){send(shades[index]);last=index}
                    change.consume()
                    change=awaitPointerEvent().changes.firstOrNull{it.id==change.id}?:break
                }
            }
        }){
        val w=size.width/columns
        val h=size.height/rows
        fun origin(i:Int)=Offset((if(rtl)columns-1-i%columns else i%columns)*w,i/columns*h)
        shades.forEachIndexed { i,c -> drawRect(c,origin(i),Size(w,h)) }
        val center=origin(selected)+Offset(w/2,h/2)
        val radius=minOf(w,h)*.3f
        drawCircle(Color.Black.copy(alpha=.25f),radius,center,style=Stroke(5.dp.toPx()))
        drawCircle(Color.White,radius,center,style=Stroke(3.dp.toPx()))
    }
}
