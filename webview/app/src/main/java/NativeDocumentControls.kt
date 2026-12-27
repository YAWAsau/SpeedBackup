package io.github.yawasau.speedbackup.webview

import android.graphics.BitmapFactory
import android.util.Base64
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Search
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.*
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.text.input.*
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import org.json.JSONObject

@Composable internal fun NativeNode(n:JSONObject,s:NativeDocumentStyle,send:(String,String,String)->Long) = NativeNode(n,s,send,Modifier)

@Composable internal fun NativeNode(n:JSONObject,incoming:NativeDocumentStyle,send:(String,String,String)->Long,modifier:Modifier,
        centerLabel:Boolean=n.optBoolean("centerLabel")) {
    // Cards follow the selected appearance; wallpaper labels retain adaptive ink.
    val ownsSurface=n.optString("kind") in setOf("progress","app","license","contributor") ||
        (n.optString("kind")=="group" && n.optString("layout") in setOf("settings-section","setting","controls","log-content","card"))
    val s=if(ownsSurface&&!incoming.inDialog)incoming.surfaceStyle() else incoming
    val id=n.getString("id")
    val enabled=!n.optBoolean("disabled")
    when(n.getString("kind")) {
        "button","link" -> if(n.optBoolean("navigation") && n.optBoolean("literalDescription") && n.optString("description").isNotBlank()){
            NativePreferenceRow(n.getString("label"),"",n.getString("description"),false,s.text,s.text(17),enabled){send("click",id,"")}
        }else NativeDialogButton(n.getString("label"),s.uiStyle,s.text,
            if(n.optBoolean("primary")||n.optBoolean("selected"))s.accent.copy(alpha=.28f) else s.field,s.text(17),enabled,
            modifier.fillMaxWidth().semantics{if(n.optString("description").isNotEmpty())contentDescription=n.getString("description");selected=n.optBoolean("selected")},
            centered=s.inDialog||n.optBoolean("standard")||s.compact||centerLabel,dropdown=n.optBoolean("dropdown"),navigation=n.optBoolean("navigation"),primary=n.optBoolean("primary")||n.optBoolean("selected")||n.optBoolean("materialPrimary"),destructive=n.optBoolean("destructive")){send("click",id,"")}
        "log" -> androidx.compose.foundation.text.selection.SelectionContainer {
            NativeSelectableLogText(n.getString("label"),s.text(14).copy(fontFamily=androidx.compose.ui.text.font.FontFamily.Monospace))
        }
        "heading" -> if(n.has("trailingNumber")) {
            Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(16.dp)) {
                BasicText(n.getString("label"),Modifier.weight(1f).semantics{heading()},style=s.text(20,true))
                BasicText(n.getString("trailingNumber"),style=s.text(28,true))
            }
        } else if(n.optBoolean("settingCategory")) {
            NativeSectionHeading(n.getString("label"),s.text,s.scale)
        } else BasicText(n.getString("label"),Modifier.semantics{heading()},style=s.text(if(n.optString("level")=="H3")14 else 20,n.optString("level")!="H3").copy(color=if(n.optString("level")=="H3")s.accent else s.text))
        "text" -> {
            val labelText=n.getString("label")
            val pillState=n.optString("statusPill")
            if(pillState.isNotEmpty()){
                val material=LocalNativeMaterial.current
                val isDark=s.text.luminance()>.5f
                val (badgeBg,badgeFg,dotColor)=when(pillState){
                    "ready" -> Triple(if(material)androidx.compose.material3.MaterialTheme.colorScheme.tertiaryContainer else Color(0xFF10B981).copy(alpha=.15f),if(material)androidx.compose.material3.MaterialTheme.colorScheme.onTertiaryContainer else if(isDark)Color(0xFF34D399) else Color(0xFF059669),Color(0xFF10B981))
                    "running" -> Triple(if(material)androidx.compose.material3.MaterialTheme.colorScheme.primaryContainer else Color(0xFF2563EB).copy(alpha=.15f),if(material)androidx.compose.material3.MaterialTheme.colorScheme.onPrimaryContainer else if(isDark)Color(0xFF60A5FA) else Color(0xFF2563EB),Color(0xFF2563EB))
                    "checking","warning" -> Triple(Color(0xFFF59E0B).copy(alpha=.18f),if(isDark)Color(0xFFFBBF24) else Color(0xFFB45309),Color(0xFFF59E0B))
                    "offline" -> Triple(if(material)androidx.compose.material3.MaterialTheme.colorScheme.errorContainer else Color(0xFFEF4444).copy(alpha=.15f),if(material)androidx.compose.material3.MaterialTheme.colorScheme.onErrorContainer else if(isDark)Color(0xFFF87171) else Color(0xFFDC2626),Color(0xFFEF4444))
                    else -> Triple(s.text.copy(alpha=.08f),s.muted,null)
                }
                Row(Modifier.clip(RoundedCornerShape(999.dp)).background(badgeBg).padding(horizontal=10.dp,vertical=4.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(5.dp)){
                    if(dotColor!=null)Box(Modifier.size(6.dp).clip(androidx.compose.foundation.shape.CircleShape).background(dotColor))
                    BasicText(labelText,style=s.text(12,true).copy(color=badgeFg),maxLines=if(s.compact) Int.MAX_VALUE else 1,overflow=androidx.compose.ui.text.style.TextOverflow.Ellipsis)
                }
            }else if(!s.grouped&&!s.inDialog&&!s.compact&&!centerLabel){
                val cs=s.surfaceStyle()
                NativeComponentCard(s.uiStyle,s.card,cs.text,backdrop=s.backdrop){
                    BasicText(labelText,Modifier.fillMaxWidth().padding(horizontal=16.dp,vertical=12.dp),
                        style=cs.text(if(n.optBoolean("muted"))14 else 15).copy(color=if(n.optBoolean("muted"))cs.muted else cs.text))
                }
            }else{
                val wallpaperNote=n.optBoolean("muted")&&!s.grouped
                BasicText(labelText,style=s.text(if(n.optBoolean("muted"))14 else 16).copy(
                    color=if(wallpaperNote)s.text else if(n.optBoolean("muted"))s.muted else s.text,
                    shadow=if(wallpaperNote)androidx.compose.ui.graphics.Shadow(if(s.text.luminance()>.5f)Color.Black.copy(alpha=.8f) else Color.White.copy(alpha=.85f),androidx.compose.ui.geometry.Offset(0f,1f),3f) else null,
                    textAlign=if(centerLabel)androidx.compose.ui.text.style.TextAlign.Center else androidx.compose.ui.text.style.TextAlign.Start),modifier=if(centerLabel)Modifier.fillMaxWidth() else Modifier)
            }
        }
        "toggle" -> Row(Modifier.fillMaxWidth().heightIn(min=48.dp).toggleable(n.optBoolean("checked"),enabled=enabled,role=if(n.optBoolean("radio"))Role.RadioButton else Role.Checkbox,onValueChange={send("click",id,"")}),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)) {
            if(n.optBoolean("radio"))NativeChoiceMark(n.optBoolean("checked"),s.uiStyle,s.accent,enabled) else NativeCheck(n,s)
            BasicText(n.getString("label"),Modifier.weight(1f),style=s.text(17))
        }
        "range" -> {
            val min=n.getInt("min");val max=n.getInt("max")
            var value by remember(id){mutableFloatStateOf(n.getString("value").toFloat())}
            var pending by remember(id){mutableLongStateOf(0)}
            var dragging by remember(id){mutableStateOf(false)}
            var touched by remember(id){mutableStateOf(false)}
            LaunchedEffect(n.optLong("revision"),n.getString("value")) {if(!dragging&&n.optLong("revision")>=pending)value=n.getString("value").toFloat()}
            Column(Modifier.fillMaxWidth()) {
                NativeSliderLabel(n.getString("label"),if(!touched&&n.optString("preserved").isNotEmpty())n.getString("preserved") else if(value.toInt()==0&&n.optString("zeroLabel").isNotEmpty())n.getString("zeroLabel") else value.toInt().toString(),style=s.text(17),summary=n.optString("description"))
                NativeSettingSlider(s.uiStyle,n.getString("label"),value,min,max,enabled,s.accent,{value=kotlin.math.round(it);touched=true},{dragging=it}){pending=send("value",id,value.toInt().toString())}
            }
        }
        "input" -> if(n.optBoolean("terminalPalette")) {
            NativeTerminalPalette(n,s,enabled){send("value",id,it.toString())}
        } else {
            var value by remember(id){mutableStateOf(TextFieldValue(n.getString("value")))}
            var pending by remember(id){mutableLongStateOf(0)}
            LaunchedEffect(n.optLong("revision"),n.getString("value")) {
                if(n.optLong("revision")>=pending&&value.text!=n.getString("value"))value=TextFieldValue(n.getString("value"),selection=TextRange(value.selection.start.coerceIn(0,n.getString("value").length),value.selection.end.coerceIn(0,n.getString("value").length)))
            }
            Column(verticalArrangement=Arrangement.spacedBy(6.dp)) {
                if(!n.optBoolean("inGroup")&&n.getString("label").isNotBlank())BasicText(n.getString("label"),style=s.text(14))
                val change:(TextFieldValue)->Unit={v->if(v.text.length<=n.optInt("maxLength",262144).coerceIn(0,262144)||v.text.length<value.text.length){val changed=v.text!=value.text;value=v;if(changed)pending=send("value",id,v.text)}}
                // Miuix owns the field background and focus border; no mismatched outer glass contour.
                val isSearch=n.optBoolean("search")
                val fieldStyle=s.surfaceStyle()
                val boxBg=if(!s.grouped&&!s.inDialog)s.card else s.field
                val clearSearch:(@Composable ()->Unit)?=if(isSearch&&enabled&&value.text.isNotEmpty())({
                    val ctx=androidx.compose.ui.platform.LocalContext.current
                    Box(Modifier.size(36.dp).clip(androidx.compose.foundation.shape.CircleShape).clickable(role=Role.Button){change(TextFieldValue(""))}.semantics{contentDescription=NativeLanguage.text(ctx,"清除搜尋")},contentAlignment=Alignment.Center){
                        BasicText("✕",style=fieldStyle.text(13,true).copy(color=fieldStyle.muted))
                    }
                }) else null
                if(LocalNativeMaterial.current)androidx.compose.material3.OutlinedTextField(
                    value=value,onValueChange=change,enabled=enabled,readOnly=n.optBoolean("readOnly"),singleLine=!n.optBoolean("multi"),
                    shape=RoundedCornerShape(14.dp),
                    leadingIcon=if(isSearch)({androidx.compose.material3.Icon(Icons.Rounded.Search,null,modifier=Modifier.size(18.dp),tint=fieldStyle.muted)}) else null,
                    trailingIcon=clearSearch,
                    colors=androidx.compose.material3.OutlinedTextFieldDefaults.colors(
                        focusedContainerColor=boxBg,unfocusedContainerColor=boxBg,disabledContainerColor=boxBg,
                        focusedBorderColor=s.accent,unfocusedBorderColor=fieldStyle.text.copy(alpha=if(!s.grouped&&!s.inDialog).10f else .22f),
                        cursorColor=s.accent
                    ),
                    textStyle=materialScaled(androidx.compose.material3.MaterialTheme.typography.bodyLarge).copy(color=fieldStyle.text),
                    placeholder={androidx.compose.material3.Text(n.optString("placeholder"),style=materialScaled(androidx.compose.material3.MaterialTheme.typography.bodyLarge).copy(color=fieldStyle.muted))},
                    keyboardOptions=KeyboardOptions(autoCorrectEnabled=false,keyboardType=if(n.optBoolean("password"))KeyboardType.Password else KeyboardType.Text),
                    visualTransformation=if(n.optBoolean("password"))PasswordVisualTransformation() else VisualTransformation.None,
                    modifier=Modifier.fillMaxWidth().semantics {
                        contentDescription=n.getString("label")
                        when(n.optString("credentialType")) {
                            "username" -> contentType=androidx.compose.ui.autofill.ContentType.Username
                            "password" -> contentType=androidx.compose.ui.autofill.ContentType.Password
                        }
                    })
                else top.yukonga.miuix.kmp.basic.TextField(
                    value=value,onValueChange=change,enabled=enabled,readOnly=n.optBoolean("readOnly"),singleLine=!n.optBoolean("multi"),minLines=1,
                    leadingIcon=if(isSearch)({androidx.compose.material3.Icon(Icons.Rounded.Search,null,modifier=Modifier.padding(start=12.dp,end=2.dp).size(18.dp),tint=fieldStyle.muted)}) else null,
                    trailingIcon=if(clearSearch!=null)({Box(Modifier.padding(end=6.dp)){clearSearch()}}) else null,
                    label=n.optString("placeholder"),useLabelAsPlaceholder=true,textStyle=fieldStyle.text(17),
                    insideMargin=androidx.compose.ui.unit.DpSize(if(isSearch)8.dp else 16.dp,10.dp),
                    colors=top.yukonga.miuix.kmp.basic.TextFieldColors(boxBg,fieldStyle.muted,s.accent),cursorBrush=SolidColor(s.accent),
                    keyboardOptions=KeyboardOptions(autoCorrectEnabled=false,keyboardType=if(n.optBoolean("password"))KeyboardType.Password else KeyboardType.Text),
                    visualTransformation=if(n.optBoolean("password"))PasswordVisualTransformation() else VisualTransformation.None,
                    modifier=Modifier.fillMaxWidth().semantics{contentDescription=n.getString("label")})

            }
        }
        "select" -> {
            var open by remember(id){mutableStateOf(false)}
            val options=remember(n){n.getJSONArray("options").nodes()}
            val selected=options.find{it.getString("value")==n.getString("value")}
            if(!LocalNativeMaterial.current) NativeMiuixDropdownPreference(n.getString("label"),"",options,n.getString("value"),enabled){value->send("value",id,value)}
            else Box(Modifier.fillMaxWidth()) {
                val popup:@Composable ()->Unit={NativeSelectionPopup(open,s.uiStyle,options,n.getString("value"),s.text,s.card,s.accent,{open=false}) { value ->send("value",id,value);open=false}}
                if(s.compact){
                    Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically) {
                        androidx.compose.material3.Text(n.getString("label"),Modifier.weight(1f),style=materialScaled(androidx.compose.material3.MaterialTheme.typography.bodyMedium))
                        Box {
                            androidx.compose.material3.TextButton(onClick={open=true},enabled=enabled) {
                                androidx.compose.material3.Text(selected?.getString("label")?:n.getString("value"),style=materialScaled(androidx.compose.material3.MaterialTheme.typography.labelLarge))
                                MaterialArrow(true)
                            }
                            Box(Modifier.align(Alignment.BottomEnd)){popup()}
                        }
                    }
                }else MaterialPreference(n.getString("label"),selected?.getString("label")?:n.getString("value"),"",true,enabled,popupContent=popup){open=true}
            }
        }
        "brand" -> NativeBrandHeader(n,s)
        "contributor" -> NativeComponentCard(s.uiStyle,s.card,s.text) {
            Row(Modifier.fillMaxWidth().padding(horizontal=16.dp,vertical=12.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(14.dp)) {
                Image(androidx.compose.ui.res.painterResource(when(n.optString("avatar")){"xayah"->R.drawable.xayah;"skkk"->R.drawable.skkk;"rainy"->R.drawable.rainy;else->R.drawable.h1acker}),n.getString("label")+NativeLanguage.text(androidx.compose.ui.platform.LocalContext.current," 頭像"),Modifier.size(56.dp).clip(androidx.compose.foundation.shape.CircleShape),contentScale=androidx.compose.ui.layout.ContentScale.Crop)
                Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(6.dp)) {
                    BasicText(n.getString("label"),style=s.text(17,true))
                    BasicText(n.getString("detail").trim(),style=s.text(14).copy(color=s.muted))
                }
            }
        }
        "license" -> NativeComponentCard(s.uiStyle,s.card,s.text) {
            CompositionLocalProvider(LocalNativeSettingIcon provides "licenses") {
                Box(Modifier.padding(horizontal=if(LocalNativeMaterial.current)0.dp else 16.dp)) {
                    NativePreferenceRow(n.getString("label"),"",n.getString("detail").trim(),false,s.text,s.text(17)) {send("license",id,"")}
                }
            }
        }
        "group" -> NativeGroup(n,s,send)
        "app" -> NativeAppRow(n,s,send)
        "loading" -> if(!s.grouped&&!s.inDialog&&!s.compact){
            val cs=s.surfaceStyle()
            NativeComponentCard(s.uiStyle,s.card,cs.text,backdrop=s.backdrop){
                Box(Modifier.fillMaxWidth().padding(horizontal=16.dp,vertical=14.dp)){
                    NativeLoadingStatus(n.getString("label"),s.uiStyle,cs.text,s.accent,cs.text(14),s.resumed&&!s.reducedMotion,n.optString("indicator")=="orbit")
                }
            }
        } else NativeLoadingStatus(n.getString("label"),s.uiStyle,s.text,s.accent,s.text(14),s.resumed&&!s.reducedMotion,n.optString("indicator")=="orbit")
        "progress" -> NativeFlowProgress(n,s)
    }
}

private fun rowShape(n:JSONObject,s:NativeDocumentStyle,normal:Int)=if(n.optString("layout")=="setting")
    RoundedCornerShape(topStart=if(n.optBoolean("first"))normal.dp else 0.dp,topEnd=if(n.optBoolean("first"))normal.dp else 0.dp,bottomStart=if(n.optBoolean("last"))normal.dp else 0.dp,bottomEnd=if(n.optBoolean("last"))normal.dp else 0.dp)
    else RoundedCornerShape(normal.dp)

@Composable internal fun NativeMiuixSwitch(checked:Boolean,accent:Color,track:Color,enabled:Boolean=true,label:String="",unset:Boolean=false,unsetLabel:String="未設定",visualEnabled:Boolean=enabled,onChange:((Boolean)->Unit)?=null) {
        if(LocalNativeMaterial.current){
            MaterialSwitch(checked=checked,onCheckedChange=onChange,enabled=enabled,
                modifier=Modifier.semantics{contentDescription=label;if(unset)stateDescription=unsetLabel});return
        }
        top.yukonga.miuix.kmp.basic.Switch(checked=checked,onCheckedChange=onChange,enabled=enabled,modifier=Modifier.semantics{contentDescription=label;if(unset)stateDescription=unsetLabel},
            colors=top.yukonga.miuix.kmp.basic.SwitchColors(Color.White,Color.White,Color.White.copy(alpha=if(visualEnabled)1f else .4f),Color.White.copy(alpha=if(visualEnabled)1f else .4f),accent,track,if(visualEnabled)accent else accent.copy(alpha=.4f),if(visualEnabled)track else track.copy(alpha=.4f)))
}

@Composable private fun NativeCheck(n:JSONObject,s:NativeDocumentStyle) {
    val checked=n.optBoolean("checked");val mixed=n.optBoolean("indeterminate")
    if(LocalNativeMaterial.current){
        androidx.compose.material3.TriStateCheckbox(state=if(mixed)androidx.compose.ui.state.ToggleableState.Indeterminate else if(checked)androidx.compose.ui.state.ToggleableState.On else androidx.compose.ui.state.ToggleableState.Off,
            onClick=null,enabled=!n.optBoolean("disabled"),modifier=Modifier.clearAndSetSemantics{});return
    }

        top.yukonga.miuix.kmp.basic.Checkbox(
            state=if(mixed)androidx.compose.ui.state.ToggleableState.Indeterminate else if(checked)androidx.compose.ui.state.ToggleableState.On else androidx.compose.ui.state.ToggleableState.Off,
            onClick=null,enabled=!n.optBoolean("disabled"),modifier=Modifier.drawBehind { if(!checked&&!mixed)drawCircle(s.muted.copy(alpha=if(n.optBoolean("disabled")) .4f else 1f),radius=(size.minDimension/2-1.dp.toPx()).coerceAtLeast(0f),style=Stroke(2.dp.toPx())) }.clearAndSetSemantics{},
            colors=top.yukonga.miuix.kmp.basic.CheckboxColors(
                checkedForegroundColor=if(s.accent.luminance()>.45f)Color.Black else Color.White,
                uncheckedForegroundColor=s.muted,
                disabledCheckedForegroundColor=(if(s.accent.luminance()>.45f)Color.Black else Color.White).copy(alpha=.5f),
                disabledUncheckedForegroundColor=s.muted.copy(alpha=.4f),
                checkedBackgroundColor=s.accent,uncheckedBackgroundColor=Color.Transparent,
                disabledCheckedBackgroundColor=s.accent.copy(alpha=.4f),disabledUncheckedBackgroundColor=Color.Transparent))
}

internal object NativeIconCache {
    // Content keys prevent cross-user/package collisions and naturally invalidate changed icons.
    private val images=object:android.util.LruCache<String,ImageBitmap>(32*1024*1024){
        override fun sizeOf(key:String,value:ImageBitmap)=key.length*2+value.width*value.height*4
    }
    fun get(icon:String):ImageBitmap?=images.get(icon)
    fun decode(icon:String):ImageBitmap? {
        if(icon.isEmpty()||icon.length>131072)return null
        images.get(icon)?.let{return it}
        return try{
            val bytes=Base64.decode(icon,Base64.DEFAULT)
            val bounds=BitmapFactory.Options().apply{inJustDecodeBounds=true}
            BitmapFactory.decodeByteArray(bytes,0,bytes.size,bounds)
            if(bounds.outWidth !in 1..256||bounds.outHeight !in 1..256)null
            else BitmapFactory.decodeByteArray(bytes,0,bytes.size)?.asImageBitmap()?.also{images.put(icon,it)}
        }catch(_:Exception){null}
    }
}

internal fun formatBytesShort(bytes:Long):String {
    val v=bytes.coerceAtLeast(0L).toDouble()
    return when {
        v>=1024.0*1024.0*1024.0 -> String.format(java.util.Locale.ROOT,"%.2f GB",v/(1024.0*1024.0*1024.0))
        v>=1024.0*1024.0 -> String.format(java.util.Locale.ROOT,"%.1f MB",v/(1024.0*1024.0))
        v>=1024.0 -> String.format(java.util.Locale.ROOT,"%.0f KB",v/1024.0)
        else -> "${bytes.coerceAtLeast(0L)} B"
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable private fun NativeAppRow(n:JSONObject,s:NativeDocumentStyle,send:(String,String,String)->Long) {
    val allChildren=remember(n){n.getJSONArray("children").nodes()}
    val (toggles,content)=remember(allChildren){
        allChildren.partition{it.optString("kind")=="toggle"&&!it.optBoolean("inlineControl")}
    }
    val isSelected=toggles.any{it.optBoolean("checked")}
    val primaryToggle=toggles.lastOrNull()
    val removed=n.optBoolean("removed")
    val isDark=s.text.luminance()>.5f
    val rowTapModifier=if(!removed&&primaryToggle!=null&&!primaryToggle.optBoolean("disabled")){
        Modifier.clickable(role=Role.Checkbox){send("click",primaryToggle.getString("id"),"")}
    } else Modifier
    NativeComponentCard(s.uiStyle,s.card,s.text) { Row(Modifier.fillMaxWidth().background(if(isSelected&&!removed)s.accent.copy(alpha=if(isDark).10f else .07f) else Color.Transparent).then(rowTapModifier).heightIn(min=70.dp).padding(horizontal=14.dp,vertical=11.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(10.dp)) {
        val icon=n.optString("icon")
        val cached=NativeIconCache.get(icon)
        val bitmap by key(icon){produceState<ImageBitmap?>(cached,icon) {
            if(value==null)value=withContext(Dispatchers.Default){NativeIconCache.decode(icon)}
        }}
        val hasIconKey=n.optString("iconKey").isNotEmpty()
        val iconShape=RoundedCornerShape(if(hasIconKey && LocalNativeMaterial.current) 999.dp else 12.dp)
        Box(Modifier.size(42.dp).clip(iconShape).background(if(!hasIconKey && bitmap==null)s.field else Color.Transparent).then(if(n.has("iconAction"))Modifier.clickable{send("click",n.getString("iconAction"),"")} else Modifier),contentAlignment=Alignment.Center) {
            if(hasIconKey)CompositionLocalProvider(LocalNativeSettingIcon provides n.getString("iconKey")){NativeSettingIcon(tint=if(removed)s.muted else s.accent,badgeSize=42.dp,iconSize=22.dp)}
            else if(bitmap!=null)Image(bitmap!!,null,Modifier.fillMaxSize())
            else Canvas(Modifier.size(28.dp)){drawRoundRect(if(removed)s.muted else s.accent,Offset(size.width*.22f,size.height*.07f),Size(size.width*.56f,size.height*.86f),CornerRadius(2.dp.toPx()),style=Stroke(2.dp.toPx()));drawCircle(if(removed)s.muted else s.accent,1.5.dp.toPx(),Offset(size.width*.5f,size.height*.8f))}
        }
        Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(4.dp)) {
            val badgeStr=n.optString("badge")
            Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
                BasicText(n.getString("label"),Modifier.weight(1f,fill=false),style=s.text(16,true),maxLines=1,overflow=TextOverflow.Ellipsis)
                if(badgeStr.isNotEmpty()){
                    val badgeFg=if(removed)s.muted else if(badgeStr.contains("Xposed"))(if(isDark)Color(0xff60a5fa) else Color(0xff2563eb)) else s.accent
                    val badgeBg=if(removed)s.text.copy(alpha=.08f) else badgeFg.copy(alpha=.14f)
                    Box(Modifier.clip(RoundedCornerShape(999.dp)).background(badgeBg).padding(horizontal=6.dp,vertical=2.dp)){
                        BasicText(badgeStr,style=s.text(10,true).copy(color=badgeFg),maxLines=1,overflow=TextOverflow.Ellipsis)
                    }
                }
            }
            val apkBytes=n.optLong("apkBytes",-1L)
            val dataBytes=n.optLong("dataBytes",-1L)
            val sizesPending=n.optBoolean("sizesPending")
            if(apkBytes>=0L||dataBytes>=0L||sizesPending){
                FlowRow(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(4.dp),verticalArrangement=Arrangement.spacedBy(4.dp)){
                    if(apkBytes<0L&&dataBytes<0L&&sizesPending){
                        Box(Modifier.clip(RoundedCornerShape(6.dp)).background(s.text.copy(alpha=.08f)).padding(horizontal=5.dp,vertical=2.dp)){
                            BasicText(NativeLanguage.text(androidx.compose.ui.platform.LocalContext.current,"計算中…"),style=s.text(10,true).copy(color=s.muted),maxLines=1,softWrap=false)
                        }
                    }
                    if(apkBytes>=0L){
                        val material=LocalNativeMaterial.current
                        val fg=if(material)androidx.compose.material3.MaterialTheme.colorScheme.onPrimaryContainer else if(isDark)Color(0xff60a5fa) else Color(0xff2563eb)
                        val bg=if(material)androidx.compose.material3.MaterialTheme.colorScheme.primaryContainer else Color(0xff2563eb).copy(alpha=.14f)
                        Box(Modifier.clip(RoundedCornerShape(6.dp)).background(bg).padding(horizontal=5.dp,vertical=2.dp)){
                            BasicText("APK ${formatBytesShort(apkBytes)}",style=s.text(10,true).copy(color=fg,fontFeatureSettings="tnum"),maxLines=1,softWrap=false,overflow=TextOverflow.Ellipsis)
                        }
                    }
                    if(dataBytes>=0L){
                        val material=LocalNativeMaterial.current
                        val fg=if(material)androidx.compose.material3.MaterialTheme.colorScheme.onTertiaryContainer else if(isDark)Color(0xff34d399) else Color(0xff059669)
                        val bg=if(material)androidx.compose.material3.MaterialTheme.colorScheme.tertiaryContainer else Color(0xff10b981).copy(alpha=.14f)
                        Box(Modifier.clip(RoundedCornerShape(6.dp)).background(bg).padding(horizontal=5.dp,vertical=2.dp)){
                            BasicText("${NativeLanguage.text(androidx.compose.ui.platform.LocalContext.current,"資料")} ${formatBytesShort(dataBytes)}",style=s.text(10,true).copy(color=fg,fontFeatureSettings="tnum"),maxLines=1,softWrap=false,overflow=TextOverflow.Ellipsis)
                        }
                    }
                }
            }
            if(n.getString("detail").trim().isNotEmpty())BasicText(n.getString("detail").trim(),style=s.text(12).copy(color=s.muted,fontFeatureSettings="tnum"),maxLines=if(n.has("iconAction"))Int.MAX_VALUE else 1,overflow=TextOverflow.Ellipsis)
            for(c in content)key(c.getString("id")) {
                NativeNode(c,s.copy(compact=true),send)
            }
        }
        Row(horizontalArrangement=Arrangement.spacedBy(4.dp)) {
            for(c in toggles)key(c.getString("id")) {
                Column(Modifier.widthIn(min=44.dp).heightIn(min=50.dp).toggleable(c.optBoolean("checked"),enabled=!c.optBoolean("disabled"),role=Role.Checkbox,onValueChange={send("click",c.getString("id"),"")}).semantics{contentDescription=c.getString("label")},horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(4.dp,Alignment.CenterVertically)) {
                    NativeCheck(c,s)
                    BasicText(c.optString("caption").ifEmpty{c.getString("label").substringBefore('：')},Modifier.clearAndSetSemantics{},style=s.text(11).copy(color=if(c.optBoolean("checked"))s.accent else s.muted))
                }
            }
        }
    }
}
}

@Composable private fun NativeGroup(n:JSONObject,s:NativeDocumentStyle,send:(String,String,String)->Long) {
    CompositionLocalProvider(LocalNativeSettingIcon provides n.optString("iconKey",LocalNativeSettingIcon.current)) {
        NativeGroupContent(n,s,send)
    }
}
@Composable private fun NativeGroupContent(n:JSONObject,s:NativeDocumentStyle,send:(String,String,String)->Long) {
    val children=remember(n){n.getJSONArray("children").nodes()}
    when(n.optString("layout")) {
        "edit-row" -> Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)) {
            for(c in children)key(c.getString("id")){Box(if(c.optString("kind")=="input")Modifier.weight(1f) else Modifier.width(48.dp)){NativeNode(c,s.copy(compact=true),send)}}
        }
        "settings-section" -> {
            val content:@Composable ColumnScope.()->Unit={children.forEach { c->key(c.getString("id")){NativeNode(c,s.copy(grouped=true),send)}}}
            if(LocalNativeMaterial.current)Column(verticalArrangement=Arrangement.spacedBy(2.dp)){
                children.forEachIndexed { index,child -> key(child.getString("id")){
                    NativeSettingSegment(index,children.size){NativeNode(child,s.copy(grouped=true),send)}
                }}
            }else NativeComponentCard(s.uiStyle,s.card,s.text,content=content)
        }
        "setting" -> {
            val single=children.singleOrNull()
            if(s.grouped && single!=null && single.optString("kind")=="text" && single.optString("statusPill").isNotEmpty()){
                val badgeStyle=s.copy(compact=true)
                NativeStatusPreference(n.getString("label"),n.optString("detail").trim()){
                    NativeNode(single,badgeStyle,send)
                }
                return
            }
            if(single!=null&&(single.optString("kind")=="select"||single.optBoolean("navigation"))){
                val dropdown=single.optString("kind")=="select"
                var open by remember(single.getString("id")){mutableStateOf(false)}
                val options=remember(single){single.optJSONArray("options")?.nodes().orEmpty()}
                val value=if(dropdown)options.find{it.getString("value")==single.optString("value")}?.getString("label")?:single.optString("value") else ""
                val spacious=n.optBoolean("spacious")
                Box(Modifier.fillMaxWidth().padding(horizontal=if(LocalNativeMaterial.current)0.dp else 16.dp,vertical=0.dp)){
                    if(dropdown&&!LocalNativeMaterial.current) NativeMiuixDropdownPreference(n.getString("label"),n.getString("detail").trim(),options,single.getString("value"),!single.optBoolean("disabled")){value->send("value",single.getString("id"),value)}
                    else {
                    NativePreferenceRow(n.getString("label"),value,n.getString("detail").trim(),dropdown,s.text,s.text(17),!single.optBoolean("disabled"),spacious=spacious,popupContent={
                        if(dropdown)NativeSelectionPopup(open,s.uiStyle,options,single.getString("value"),s.text,s.card,s.accent,{open=false}){value->send("value",single.getString("id"),value);open=false}
                    }){
                        if(dropdown)open=true else send("click",single.getString("id"),"")
                    }
                    }
                }
                return
            }
            if(single?.optString("layout")=="toggle"){
                val toggle=single.getJSONArray("children").takeIf{it.length()==1}?.getJSONObject(0)
                if(toggle!=null&&toggle.optString("kind")=="toggle"&&!toggle.optBoolean("indeterminate")){
                    Box(Modifier.padding(horizontal=if(LocalNativeMaterial.current)0.dp else 16.dp,vertical=0.dp)){
                        NativeSwitchPreference(n.getString("label"),n.getString("detail").trim(),toggle.optBoolean("checked"),s.text,s.accent,s.text(17),!toggle.optBoolean("disabled")){value->if(value!=toggle.optBoolean("checked"))send("click",toggle.getString("id"),"")}
                    }
                    return
                }
            }
            if(single?.optString("kind")=="range"){
                val slider=remember(n){single.copyForRender().put("description",n.optString("detail").trim())}
                Box(Modifier.fillMaxWidth().padding(horizontal=16.dp,vertical=12.dp)){NativeNode(slider,s,send)}
                return
            }
            val wide=children.filter{it.optString("kind") in setOf("input","range")}
            val right=children.filter{it.optString("kind") !in setOf("input","range")}
            val stacked=right.size>1
            val wideValue=n.optBoolean("wideValue") && single?.optString("kind")=="text"
            val toggleOnly=right.size==1&&right[0].optString("layout")=="toggle"
            val rowSurface=nativeSurface(s.card,rowShape(n,s,18))
            Column(Modifier.fillMaxWidth().then(if(s.grouped)Modifier else rowSurface.modifier.background(rowSurface.color,rowShape(n,s,18))).padding(start=16.dp,end=16.dp,top=10.dp,bottom=10.dp),verticalArrangement=Arrangement.spacedBy(6.dp)) {
                Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(if(LocalNativeMaterial.current)16.dp else 8.dp)) {
                    NativeSettingIcon(tint=s.text)
                    Column(Modifier.weight(if(toggleOnly)1f else if(wideValue).45f else .65f),verticalArrangement=Arrangement.spacedBy(3.dp)) {
                        if(single?.optString("kind")!="range")BasicText(n.getString("label"),style=s.text(17,true))
                        if(n.getString("detail").trim().isNotBlank())BasicText(n.getString("detail").trim(),style=s.text(14).copy(color=s.muted))
                    }
                    if(wideValue && single!=null) {
                        BasicText(single.getString("label"),Modifier.weight(.55f),
                            style=s.text(14).copy(color=s.muted,textAlign=androidx.compose.ui.text.style.TextAlign.End))
                    } else if(right.isNotEmpty()&&!stacked)Column(if(toggleOnly)Modifier.wrapContentWidth(Alignment.End) else Modifier.weight(.35f),horizontalAlignment=Alignment.End,verticalArrangement=Arrangement.spacedBy(6.dp)){for(c in right)key(c.getString("id")){NativeNode(c,s.copy(compact=true),send)}}
                }
                if(stacked)Column(Modifier.fillMaxWidth(),verticalArrangement=Arrangement.spacedBy(6.dp)){
                    for(c in right)key(c.getString("id")){NativeNode(c,s.copy(compact=true),send)}
                }
                for(c in wide)key(c.getString("id")){NativeNode(c,s,send)}
            }
        }
        "toggle" -> FlowRow(horizontalArrangement=Arrangement.spacedBy(6.dp),verticalArrangement=Arrangement.spacedBy(4.dp)) {
            for(c in children) {
                if(c.getString("kind")=="toggle")Row(Modifier.heightIn(min=48.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)) {if(c.optBoolean("indeterminate"))BasicText(s.unset,style=s.text(11).copy(color=s.muted));NativeMiuixSwitch(c.optBoolean("checked"),s.accent,s.line,!c.optBoolean("disabled"),label=c.getString("label"),unset=c.optBoolean("indeterminate"),unsetLabel=s.unset){value->if(value!=c.optBoolean("checked"))send("click",c.getString("id"),"")}}
                else Box(Modifier.widthIn(max=64.dp)){NativeNode(c,s.copy(compact=true),send)}
            }
        }
        "log-actions" -> BoxWithConstraints(Modifier.fillMaxWidth()) {
            val columns=if(maxWidth<240.dp)1 else if(maxWidth>=600.dp)4 else 2
            Column(verticalArrangement=Arrangement.spacedBy(8.dp)) {
                for(row in children.chunked(columns))Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min),horizontalArrangement=Arrangement.spacedBy(8.dp)) {
                    for(c in row)key(c.getString("id")){Box(Modifier.weight(1f)){NativeNode(c,s.copy(compact=true),send,Modifier.fillMaxHeight())}}
                    repeat(columns-row.size){Spacer(Modifier.weight(1f))}
                }
            }
        }
        "toolbar" -> Column(Modifier.fillMaxWidth(),verticalArrangement=Arrangement.spacedBy(10.dp)) {
            val selectors=children.filter{it.optString("kind")=="select"||it.optBoolean("dropdown")}
            val actions=children.filterNot{it.optString("kind")=="select"||it.optBoolean("dropdown")}
            val material=LocalNativeMaterial.current
            for(c in selectors)key(c.getString("id")){
                val opts=remember(c){c.optJSONArray("options")?.nodes().orEmpty()}
                if(c.optString("kind")=="select" && opts.size in 2..3){
                    val current=c.optString("value")
                    val trackBg=if(material)androidx.compose.material3.MaterialTheme.colorScheme.surfaceContainerHigh else s.field
                    val activeBg=if(material)androidx.compose.material3.MaterialTheme.colorScheme.surfaceBright else s.card
                    Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(trackBg).padding(3.dp),horizontalArrangement=Arrangement.spacedBy(4.dp)){
                        for(opt in opts){
                            val v=opt.getString("value")
                            val active=v==current
                            Box(Modifier.weight(1f).clip(RoundedCornerShape(9.dp))
                                .background(if(active)activeBg else Color.Transparent)
                                .clickable(role=Role.Tab){if(!active)send("value",c.getString("id"),v)}
                                .padding(vertical=7.dp,horizontal=4.dp),contentAlignment=Alignment.Center){
                                BasicText(opt.getString("label"),style=s.text(12,active).copy(color=if(active)s.text else s.muted,fontFeatureSettings="tnum"),maxLines=1,overflow=TextOverflow.Ellipsis)
                            }
                        }
                    }
                } else NativeNode(c,s.copy(compact=true),send)
            }
            if(actions.isNotEmpty()){
                val divColor=s.text.copy(alpha=.08f)
                val actFg=if(material)androidx.compose.material3.MaterialTheme.colorScheme.primary else s.accent
                Box(Modifier.fillMaxWidth().height(1.dp).background(divColor))
                Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min),verticalAlignment=Alignment.CenterVertically) {
                    actions.forEachIndexed { idx, c ->
                        if(idx>0)Box(Modifier.width(1.dp).fillMaxHeight().padding(vertical=4.dp).background(divColor))
                        val enabled=!c.optBoolean("disabled")
                        Box(Modifier.weight(1f).clip(RoundedCornerShape(8.dp))
                            .clickable(enabled=enabled,role=Role.Button){send("click",c.getString("id"),"")}
                            .padding(vertical=6.dp),contentAlignment=Alignment.Center){
                            BasicText(c.getString("label"),style=s.text(13,true).copy(color=actFg.copy(alpha=if(enabled)1f else .4f)),maxLines=1)
                        }
                    }
                }
            }
        }
        "row" -> {
            val actionsOnly=children.all{it.optString("kind") in setOf("button","link")}
            if(!actionsOnly||!s.inDialog)Row(Modifier.fillMaxWidth().then(if(actionsOnly)Modifier.height(IntrinsicSize.Min)else Modifier),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)) {
                for(c in children)key(c.getString("id")){Box(Modifier.weight(1f)){NativeNode(c,s.copy(compact=true),send,if(actionsOnly)Modifier.fillMaxHeight()else Modifier)}}
            } else BoxWithConstraints(Modifier.fillMaxWidth()) {
            val measurer=rememberTextMeasurer()
            val density=LocalDensity.current
            val actionText=if(LocalNativeMaterial.current)materialScaled(androidx.compose.material3.MaterialTheme.typography.labelLarge) else s.text(17)
            val available=maxWidth-6.dp*(children.size-1).coerceAtLeast(0)
            val widths=children.map { node ->
                val labelWidth=with(density){measurer.measure(node.getString("label"),actionText,softWrap=false).size.width.toDp()}
                labelWidth+48.dp
            }
            val needed=widths.fold(0.dp){sum,width->sum+width}
            val stack=children.size>1&&needed>available
            val equalWidths=widths.all{it<=available/children.size.coerceAtLeast(1)}
            if(stack)Column(verticalArrangement=Arrangement.spacedBy(6.dp)) {
                for(c in children)key(c.getString("id")){NativeNode(c,s.copy(compact=true),send)}
            } else Row(Modifier.fillMaxWidth().then(if(actionsOnly)Modifier.height(IntrinsicSize.Min)else Modifier),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)) {
                for((index,c) in children.withIndex())key(c.getString("id")){Box(Modifier.weight(if(equalWidths)1f else widths[index]/needed)){NativeNode(c,s.copy(compact=true),send,if(actionsOnly)Modifier.fillMaxHeight()else Modifier)}}
            }
            }
        }
        "log-content" -> NativeComponentCard(s.uiStyle,s.card,s.text,backdrop=s.backdrop) {
            val childStyle = s.copy(grouped = true)
            val isDarkLog = childStyle.text.luminance() > .5f
            val errBg = if(isDarkLog) Color(0xFFEF4444).copy(alpha=.12f) else Color(0xFFDC2626).copy(alpha=.08f)
            val errBar = if(isDarkLog) Color(0xFFF87171) else Color(0xFFDC2626)
            val warnBg = if(isDarkLog) Color(0xFFF59E0B).copy(alpha=.11f) else Color(0xFFD97706).copy(alpha=.08f)
            val warnBar = if(isDarkLog) Color(0xFFFBBF24) else Color(0xFFD97706)
            androidx.compose.foundation.text.selection.SelectionContainer {
                Column(
                    Modifier.fillMaxWidth().padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp)
                ) {
                    for (c in children) key(c.getString("id")) {
                        if (c.getString("kind") == "log") {
                            val rawText = c.getString("label")
                            val severity = diagnosticHighlight(c.optString("logLevel","OTHER"))
                            if (severity > 0) {
                                val bg = if (severity >= 2) errBg else warnBg
                                val bar = if (severity >= 2) errBar else warnBar
                                Row(
                                    Modifier.fillMaxWidth().clip(RoundedCornerShape(8.dp)).background(bg).padding(horizontal=8.dp,vertical=5.dp),
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                    verticalAlignment = Alignment.Top
                                ) {
                                    Box(Modifier.padding(top=4.dp).width(3.dp).height(14.dp).clip(RoundedCornerShape(99.dp)).background(bar))
                                    NativeSelectableLogText(
                                        rawText,
                                        style = childStyle.text(13).copy(
                                            color = bar,
                                            fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace
                                        )
                                    )
                                }
                            } else {
                                NativeSelectableLogText(
                                    rawText,
                                    style = childStyle.text(13).copy(
                                        fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace
                                    )
                                )
                            }
                        } else {
                            NativeNode(c, childStyle, send)
                        }
                    }
                }
            }
        }
        "controls" -> NativeComponentCard(s.uiStyle,s.card,s.text,backdrop=s.backdrop) {
            val searchNode=children.firstOrNull{it.optString("kind")=="input"}
            val countNode=children.lastOrNull{it.optString("kind")=="text"&&it.optBoolean("muted")}
            val rest=children.filter{it!==searchNode&&it!==countNode}
            val material=LocalNativeMaterial.current
            val isDark=s.text.luminance()>.5f
            val badgeBg=if(material)androidx.compose.material3.MaterialTheme.colorScheme.primaryContainer else Color(0xff2563eb).copy(alpha=.16f)
            val badgeFg=if(material)androidx.compose.material3.MaterialTheme.colorScheme.onPrimaryContainer else if(isDark)Color(0xff60a5fa) else Color(0xff2563eb)
            Column(Modifier.fillMaxWidth().padding(horizontal=12.dp,vertical=8.dp),verticalArrangement=Arrangement.spacedBy(8.dp)) {
                val innerStyle=s.copy(compact=true,grouped=true)
                if(searchNode!=null){
                    Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
                        Box(Modifier.weight(1f)){NativeNode(searchNode,innerStyle,send)}
                        if(countNode!=null){
                            Box(Modifier.clip(RoundedCornerShape(999.dp)).background(badgeBg).padding(horizontal=10.dp,vertical=6.dp)){
                                BasicText(countNode.getString("label"),style=s.text(12,true).copy(color=badgeFg,fontFeatureSettings="tnum"),maxLines=1)
                            }
                        }
                    }
                } else if(countNode!=null){
                    NativeNode(countNode,innerStyle,send)
                }
                for(c in rest)key(c.getString("id")){NativeNode(c,innerStyle,send)}
            }
        }
        "card" -> NativeComponentCard(s.uiStyle,s.card,s.text,backdrop=s.backdrop) {
            Column(Modifier.fillMaxWidth().padding(16.dp),verticalArrangement=Arrangement.spacedBy(10.dp)) {
                for(c in children)key(c.getString("id")){NativeNode(c,s.copy(grouped=true),send)}
            }
        }
        "quick-chips" -> {
            val chipStyle=s.surfaceStyle()
            val chipButtons=children.filter{it.optString("kind")=="button"}
            val countNode=children.firstOrNull{it.optString("kind")=="text"}
            val textShadow=if(s.text.luminance()>.5f)androidx.compose.ui.graphics.Shadow(Color.Black.copy(alpha=.7f),blurRadius=4f) else null
            Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
                Row(Modifier.weight(1f).horizontalScroll(androidx.compose.foundation.rememberScrollState()),horizontalArrangement=Arrangement.spacedBy(6.dp),verticalAlignment=Alignment.CenterVertically){
                    for(btn in chipButtons)key(btn.getString("id")){
                        val active=btn.optBoolean("selected")
                        val chipBg=if(active)s.accent.copy(alpha=.18f) else s.card
                        val chipFg=if(active)s.accent else chipStyle.text.copy(alpha=.82f)
                        Box(
                            Modifier.clip(RoundedCornerShape(999.dp))
                                .background(chipBg)
                                .then(if(active)Modifier.border(1.dp,s.accent.copy(alpha=.4f),RoundedCornerShape(999.dp)) else Modifier)
                                .clickable(role=Role.Button){send("click",btn.getString("id"),"")}
                                .padding(horizontal=12.dp,vertical=6.dp),
                            contentAlignment=Alignment.Center
                        ){
                            BasicText(btn.getString("label"),style=chipStyle.text(12,active).copy(color=chipFg),maxLines=1)
                        }
                    }
                }
                if(countNode!=null){
                    BasicText(countNode.getString("label"),style=s.text(12,true).copy(color=s.text,shadow=textShadow,fontFeatureSettings="tnum"),maxLines=1)
                }
            }
        }
        else -> Column(Modifier.fillMaxWidth(),verticalArrangement=Arrangement.spacedBy(10.dp)){for(c in children)key(c.getString("id")){NativeNode(c,s,send)}}
    }
}

/** Miuix HSV controls; only confirmed ANSI colors enter the settings draft. */
@Composable private fun NativeTerminalPalette(n:JSONObject,s:NativeDocumentStyle,enabled:Boolean,onSelect:(Int)->Unit) {
    var expanded by remember(n.getString("id")){mutableStateOf(false)}
    val current=n.getString("value").toIntOrNull()?.takeIf{it in 0..255}
    var hue by remember(n.getString("id")){mutableFloatStateOf(0f)}
    var saturation by remember(n.getString("id")){mutableFloatStateOf(0f)}
    var brightness by remember(n.getString("id")){mutableFloatStateOf(1f)}
    val context=androidx.compose.ui.platform.LocalContext.current
    fun label(text:String)=NativeLanguage.text(context,text)
    fun nearest():Int {
        val rgb=android.graphics.Color.HSVToColor(floatArrayOf(hue,saturation,brightness))
        val r=android.graphics.Color.red(rgb);val g=android.graphics.Color.green(rgb);val b=android.graphics.Color.blue(rgb)
        return (0..255).minBy { index ->
            val c=terminalAnsiColor(index).toInt()
            val dr=r-android.graphics.Color.red(c);val dg=g-android.graphics.Color.green(c);val db=b-android.graphics.Color.blue(c)
            dr*dr+dg*dg+db*db
        }
    }
    Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)) {
        Box(Modifier.size(32.dp).clip(RoundedCornerShape(8.dp)).background(current?.let{Color(terminalAnsiColor(it))}?:s.field).border(1.dp,s.muted,RoundedCornerShape(8.dp)))
        NativeDialogButton(if(current==null)label("選擇顏色") else "ANSI $current",s.uiStyle,s.text,s.field,s.text(17),enabled,Modifier.weight(1f),dropdown=true){
            val hsv=FloatArray(3)
            android.graphics.Color.colorToHSV((current?.let{terminalAnsiColor(it)}?:0xffffffffL).toInt(),hsv)
            hue=hsv[0];saturation=hsv[1];brightness=hsv[2];expanded=true
        }
    }
    NativeComponentDialog(expanded,s.uiStyle,s.card,s.text,onDismissRequest={expanded=false},onDismissFinished={}) {
        val preview=nearest()
        val maxHeight=(LocalConfiguration.current.screenHeightDp.dp-64.dp).coerceAtLeast(200.dp)
        Column(Modifier.fillMaxWidth().heightIn(max=maxHeight).padding(20.dp),verticalArrangement=Arrangement.spacedBy(12.dp)) {
            BasicText(label("選擇顏色"),style=s.text(20).copy(fontWeight=FontWeight.Medium))
            Column(Modifier.weight(1f,fill=false).verticalScroll(rememberScrollState()),verticalArrangement=Arrangement.spacedBy(12.dp)) {
                BasicText(label("色相"),style=s.text(16))
                if(LocalNativeMaterial.current)androidx.compose.material3.Slider(value=hue,onValueChange={hue=it},valueRange=0f..360f) else top.yukonga.miuix.kmp.basic.HsvHueSlider(currentHue=hue,onHueChanged={hue=it*360f})
                BasicText(label("飽和度"),style=s.text(16))
                if(LocalNativeMaterial.current)androidx.compose.material3.Slider(value=saturation,onValueChange={saturation=it}) else top.yukonga.miuix.kmp.basic.HsvSaturationSlider(currentHue=hue,currentSaturation=saturation,onSaturationChanged={saturation=it})
                BasicText(label("明暗"),style=s.text(16))
                if(LocalNativeMaterial.current)androidx.compose.material3.Slider(value=brightness,onValueChange={brightness=it}) else top.yukonga.miuix.kmp.basic.HsvValueSlider(currentHue=hue,currentSaturation=saturation,currentValue=brightness,onValueChanged={brightness=it})
                BasicText(label("執行日誌文字預覽")+" · ANSI $preview",Modifier.fillMaxWidth().background(s.field,RoundedCornerShape(8.dp)).padding(12.dp),style=s.text(17).copy(color=Color(terminalAnsiColor(preview))))
                BasicText(label("預覽為最接近的 ANSI 256 色"),style=s.text(14).copy(color=s.muted))
            }
            Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(12.dp)) {
                NativeDialogButton(label("取消"),s.uiStyle,s.text,s.field,s.text(17),modifier=Modifier.weight(1f)){expanded=false}
                NativeDialogButton(label("確定"),s.uiStyle,s.text,s.field,s.text(17),enabled,Modifier.weight(1f)){onSelect(preview);expanded=false}
            }
        }
    }
}
