@file:OptIn(androidx.compose.material3.ExperimentalMaterial3ExpressiveApi::class)
package io.github.yawasau.speedbackup.webview

import android.content.Context
import androidx.compose.runtime.*
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.spring
import androidx.compose.material3.*
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalContext
import com.materialkolor.material3.dynamicColorScheme
import com.materialkolor.PaletteStyle
import com.materialkolor.dynamiccolor.ColorSpec
import org.json.JSONObject

internal val LocalNativeMaterial = staticCompositionLocalOf { false }
internal val LocalNativeReducedMotion = staticCompositionLocalOf { false }

@androidx.annotation.RequiresApi(31)
private fun systemPrimaryColor(context: Context, dark: Boolean): Color {
    val resource = if (android.os.Build.VERSION.SDK_INT >= 34) {
        if (dark) android.R.color.system_primary_dark else android.R.color.system_primary_light
    } else {
        if (dark) android.R.color.system_accent1_200 else android.R.color.system_accent1_600
    }
    return Color(context.getColor(resource))
}
internal object NativeMaterialColors {
    // Explicit KernelSU palette choice; shared by light and dark.
    internal val FIXED_MATERIAL_SEED = Color(0xFF2196F3)
    private data class Key(val seed:Int,val dark:Boolean,val amoled:Boolean,val style:String,val spec:String,val contrast:Double)
    private val cache=object:android.util.LruCache<Key,ColorScheme>(12){}
    val styles=listOf("TonalSpot","Neutral","Vibrant","Expressive","Rainbow","FruitSalad","Monochrome","Fidelity","Content","Cmf")
    fun specs(style:String)=when(style){
        "Cmf"->listOf("SPEC_2026")
        "TonalSpot","Neutral","Vibrant","Expressive"->listOf("SPEC_2021","SPEC_2025")
        else->listOf("SPEC_2021")
    }
    fun effectiveSpec(style:String,spec:String)=spec.takeIf{it in specs(style)}?:specs(style).last()
    fun parseSeedColor(hex:String?):Color? {
        val raw=hex?.trim().orEmpty()
        if(raw.length!=7||raw[0]!='#')return null
        val rgb=raw.substring(1).toIntOrNull(16)?:return null
        return Color(0xFF000000.toInt() or rgb)
    }
    fun formatSeedColor(color:Color):String = String.format(java.util.Locale.US,"#%06X",color.toArgb() and 0xFFFFFF)
    fun contrastValue(level:String?):Double = when(level) {
        "medium" -> 0.5
        "high" -> 1.0
        else -> 0.0
    }
    fun make(context:Context,dark:Boolean,dynamic:Boolean,styleName:String="TonalSpot",specName:String="SPEC_2025",
             amoled:Boolean=false,customSeed:Int?=null,contrastLevel:Double=0.0):ColorScheme {
        val seed=if(dynamic&&android.os.Build.VERSION.SDK_INT>=31) {
            systemPrimaryColor(context, dark)
        } else customSeed?.let{Color(it)}?:FIXED_MATERIAL_SEED
        val style=PaletteStyle.fromName(styleName.takeIf{it in styles}?:"TonalSpot")
        val spec=ColorSpec.SpecVersion.valueOf(effectiveSpec(style.name,specName))
        val effectiveAmoled=amoled&&dark
        val key=Key(seed.toArgb(),dark,effectiveAmoled,style.name,spec.name,contrastLevel)
        cache.get(key)?.let{return it}
        val scheme=dynamicColorScheme(seedColor=seed,isDark=dark,isAmoled=effectiveAmoled,
            style=style,contrastLevel=contrastLevel,specVersion=spec)
        cache.put(key,scheme);return scheme
    }
}

private fun miuixPaletteStyle(name:String):top.yukonga.miuix.kmp.theme.ThemePaletteStyle = when(name) {
    "Neutral" -> top.yukonga.miuix.kmp.theme.ThemePaletteStyle.Neutral
    "Vibrant" -> top.yukonga.miuix.kmp.theme.ThemePaletteStyle.Vibrant
    "Expressive" -> top.yukonga.miuix.kmp.theme.ThemePaletteStyle.Expressive
    "Rainbow" -> top.yukonga.miuix.kmp.theme.ThemePaletteStyle.Rainbow
    "FruitSalad" -> top.yukonga.miuix.kmp.theme.ThemePaletteStyle.FruitSalad
    "Monochrome" -> top.yukonga.miuix.kmp.theme.ThemePaletteStyle.Monochrome
    "Fidelity" -> top.yukonga.miuix.kmp.theme.ThemePaletteStyle.Fidelity
    "Content" -> top.yukonga.miuix.kmp.theme.ThemePaletteStyle.Content
    "Cmf" -> top.yukonga.miuix.kmp.theme.ThemePaletteStyle.Cmf
    else -> top.yukonga.miuix.kmp.theme.ThemePaletteStyle.TonalSpot
}

private fun miuixColorSpec(name:String):top.yukonga.miuix.kmp.theme.ThemeColorSpec = when(name) {
    "SPEC_2021" -> top.yukonga.miuix.kmp.theme.ThemeColorSpec.Spec2021
    else -> top.yukonga.miuix.kmp.theme.ThemeColorSpec.Spec2025
}

@Composable internal fun NativeAppTheme(data:JSONObject,content:@Composable ()->Unit) {
    val material=data.optString("uiStyle")=="material"
    val reduced=data.optBoolean("reducedMotion")
    CompositionLocalProvider(LocalNativeMaterial provides material,LocalNativeReducedMotion provides reduced) {
        if(material) {
            val context=LocalContext.current
            val configuration=androidx.compose.ui.platform.LocalConfiguration.current
            // A new model/configuration rechecks the system seed. Animation frames reuse
            // the same target palette while every color role keeps its spring below.
            val colors=remember(context,configuration,data){NativeMaterialColors.make(context,data.optBoolean("controlDark"),
                data.optBoolean("materialDynamic"),
                data.optString("materialPalette","TonalSpot"),data.optString("materialSpec","SPEC_2025"),
                amoled=data.optBoolean("amoled"),
                customSeed=NativeMaterialColors.parseSeedColor(data.optString("seedColor"))?.toArgb(),
                contrastLevel=NativeMaterialColors.contrastValue(data.optString("contrastLevel","default")))}
            val motion=MotionScheme.expressive()
            @Composable fun animated(color:Color)=animateColorAsState(color,
                animationSpec=if(reduced)snap() else spring(),label="materialPalette").value
            val animatedColors=colors.copy(
                background=animated(colors.background),
                error=animated(colors.error),
                errorContainer=animated(colors.errorContainer),
                inverseOnSurface=animated(colors.inverseOnSurface),
                inversePrimary=animated(colors.inversePrimary),
                inverseSurface=animated(colors.inverseSurface),
                onBackground=animated(colors.onBackground),
                onError=animated(colors.onError),
                onErrorContainer=animated(colors.onErrorContainer),
                onPrimary=animated(colors.onPrimary),
                onPrimaryContainer=animated(colors.onPrimaryContainer),
                onSecondary=animated(colors.onSecondary),
                onSecondaryContainer=animated(colors.onSecondaryContainer),
                onSurface=animated(colors.onSurface),
                onSurfaceVariant=animated(colors.onSurfaceVariant),
                onTertiary=animated(colors.onTertiary),
                onTertiaryContainer=animated(colors.onTertiaryContainer),
                outline=animated(colors.outline),
                outlineVariant=animated(colors.outlineVariant),
                primary=animated(colors.primary),
                primaryContainer=animated(colors.primaryContainer),
                scrim=animated(colors.scrim),
                secondary=animated(colors.secondary),
                secondaryContainer=animated(colors.secondaryContainer),
                surface=animated(colors.surface),
                surfaceTint=animated(colors.surfaceTint),
                surfaceBright=animated(colors.surfaceBright),
                surfaceDim=animated(colors.surfaceDim),
                surfaceContainer=animated(colors.surfaceContainer),
                surfaceContainerHigh=animated(colors.surfaceContainerHigh),
                surfaceContainerHighest=animated(colors.surfaceContainerHighest),
                surfaceContainerLow=animated(colors.surfaceContainerLow),
                surfaceContainerLowest=animated(colors.surfaceContainerLowest),
                surfaceVariant=animated(colors.surfaceVariant),
                tertiary=animated(colors.tertiary),
                tertiaryContainer=animated(colors.tertiaryContainer),
                primaryFixed=animated(colors.primaryFixed),
                primaryFixedDim=animated(colors.primaryFixedDim),
                onPrimaryFixed=animated(colors.onPrimaryFixed),
                onPrimaryFixedVariant=animated(colors.onPrimaryFixedVariant),
                secondaryFixed=animated(colors.secondaryFixed),
                secondaryFixedDim=animated(colors.secondaryFixedDim),
                onSecondaryFixed=animated(colors.onSecondaryFixed),
                onSecondaryFixedVariant=animated(colors.onSecondaryFixedVariant),
                tertiaryFixed=animated(colors.tertiaryFixed),
                tertiaryFixedDim=animated(colors.tertiaryFixedDim),
                onTertiaryFixed=animated(colors.onTertiaryFixed),
                onTertiaryFixedVariant=animated(colors.onTertiaryFixedVariant)
            )
            MaterialExpressiveTheme(colorScheme=animatedColors,motionScheme=motion,content=content)
        } else {
            val dark=data.optBoolean("controlDark")
            val dynamic=data.optBoolean("miuixDynamic")
            val seed=data.optInt("miuixSeed",0xff6750a4.toInt())
            val paletteName=data.optString("materialPalette","TonalSpot")
            val specName=data.optString("materialSpec","SPEC_2025")
            val amoled=data.optBoolean("amoled")&&dark
            val contrast=NativeMaterialColors.contrastValue(data.optString("contrastLevel","default"))
            if(amoled||contrast!=0.0) {
                val colors=remember(seed,dark,dynamic,paletteName,specName,amoled,contrast) {
                    NativeMiuixColors.make(seed,dark,dynamic,paletteName,specName,amoled,contrast)
                }
                top.yukonga.miuix.kmp.theme.MiuixTheme(colors=colors,content=content)
            } else {
                // Use the model's exact Android seed snapshot and resolved dark flag.
                // NativeMiuixColors remains the worker-side model cache. The public
                // controller remembers its matching Monet palette in composition.
                val controller=remember(seed,dark,dynamic,paletteName,specName) {
                    top.yukonga.miuix.kmp.theme.ThemeController(
                        colorSchemeMode=when {
                            dynamic && dark -> top.yukonga.miuix.kmp.theme.ColorSchemeMode.MonetDark
                            dynamic -> top.yukonga.miuix.kmp.theme.ColorSchemeMode.MonetLight
                            dark -> top.yukonga.miuix.kmp.theme.ColorSchemeMode.Dark
                            else -> top.yukonga.miuix.kmp.theme.ColorSchemeMode.Light
                        },
                        keyColor=Color(seed),
                        isDark=dark,
                        paletteStyle=miuixPaletteStyle(paletteName),
                        colorSpec=miuixColorSpec(NativeMaterialColors.effectiveSpec(paletteName,specName))
                    )
                }
                // This overload also provides the mode used by isDynamicColor.
                top.yukonga.miuix.kmp.theme.MiuixTheme(controller=controller,content=content)
            }
        }
    }
}

// Mapping and scheme selection adapted from compose-miuix-ui ThemeController.kt
// and MonetMapping.kt.
// Copyright 2025, compose-miuix-ui contributors
// SPDX-License-Identifier: Apache-2.0
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy at https://www.apache.org/licenses/LICENSE-2.0
// Unless required by applicable law or agreed to in writing, software distributed
// under the License is distributed on an "AS IS" BASIS, WITHOUT WARRANTIES OR
// CONDITIONS OF ANY KIND, either express or implied. See the License for the
// specific language governing permissions and limitations under the License.

internal object NativeMiuixColors {
    private data class Key(val seed:Int,val dark:Boolean,val amoled:Boolean,val style:String,val spec:String,val contrast:Double)
    private val cache=object:android.util.LruCache<Key,top.yukonga.miuix.kmp.theme.Colors>(16){}
    private val light by lazy { top.yukonga.miuix.kmp.theme.lightColorScheme() }
    private val darkColors by lazy { top.yukonga.miuix.kmp.theme.darkColorScheme() }
    private val amoledDarkColors by lazy { applyAmoled(darkColors) }

    private fun applyAmoled(c:top.yukonga.miuix.kmp.theme.Colors):top.yukonga.miuix.kmp.theme.Colors = c.copy(
        background=Color.Black,
        surface=Color.Black,
        surfaceVariant=Color(0xFF121212),
        surfaceContainer=Color(0xFF0E0E0E),
        surfaceContainerHigh=Color(0xFF161616),
        surfaceContainerHighest=Color(0xFF1F1F1F),
        secondaryVariant=Color(0xFF161616),
        secondaryContainerVariant=Color(0xFF1F1F1F),
        sliderKeyPointForeground=Color(0xFF161616)
    )

    // KSU's Miuix ThemeController keyColor source, not shell resource guesses.
    // Called at model boundaries, never from an animation or drawing loop.
    fun systemSeed(context:Context,dark:Boolean):Int =
        if(android.os.Build.VERSION.SDK_INT>=31)
            systemPrimaryColor(context, dark).toArgb()
        else 0xff6750a4.toInt()

    @Synchronized
    fun make(seed:Int,dark:Boolean,dynamic:Boolean,styleName:String,specName:String,
             amoled:Boolean=false,contrastLevel:Double=0.0):top.yukonga.miuix.kmp.theme.Colors {
        val effectiveAmoled=amoled&&dark
        if(!dynamic)return if(dark) (if(effectiveAmoled) amoledDarkColors else darkColors) else light
        val style=styleName.takeIf{it in NativeMaterialColors.styles}?:"TonalSpot"
        val specNameEffective=NativeMaterialColors.effectiveSpec(style,specName)
        val key=Key(seed,dark,effectiveAmoled,style,specNameEffective,contrastLevel)
        cache.get(key)?.let{return it}
        val base=generate(seed,dark,style,ColorSpec.SpecVersion.valueOf(specNameEffective),contrastLevel)
        val result=if(effectiveAmoled) applyAmoled(base) else base
        cache.put(key,result)
        return result
    }

    private fun generate(seed:Int,dark:Boolean,style:String,spec:ColorSpec.SpecVersion,contrastLevel:Double):top.yukonga.miuix.kmp.theme.Colors {
        val hct=com.materialkolor.hct.Hct.fromInt(seed)
        val platform=com.materialkolor.dynamiccolor.DynamicScheme.Platform.PHONE
        val s:com.materialkolor.dynamiccolor.DynamicScheme=when(style) {
            "Neutral"->com.materialkolor.scheme.SchemeNeutral(hct,dark,contrastLevel,spec,platform)
            "Vibrant"->com.materialkolor.scheme.SchemeVibrant(hct,dark,contrastLevel,spec,platform)
            "Expressive"->com.materialkolor.scheme.SchemeExpressive(hct,dark,contrastLevel,spec,platform)
            "Rainbow"->com.materialkolor.scheme.SchemeRainbow(hct,dark,contrastLevel,spec,platform)
            "FruitSalad"->com.materialkolor.scheme.SchemeFruitSalad(hct,dark,contrastLevel,spec,platform)
            "Monochrome"->com.materialkolor.scheme.SchemeMonochrome(hct,dark,contrastLevel,spec,platform)
            "Fidelity"->com.materialkolor.scheme.SchemeFidelity(hct,dark,contrastLevel,spec,platform)
            "Content"->com.materialkolor.scheme.SchemeContent(hct,dark,contrastLevel,spec,platform)
            "Cmf"->com.materialkolor.scheme.SchemeCmf(hct,dark,contrastLevel,spec,platform)
            else->com.materialkolor.scheme.SchemeTonalSpot(hct,dark,contrastLevel,spec,platform)
        }
        // Exact upstream alpha compositing, including opaque disabled roles.
        fun opaque(color:Color,alpha:Float,bg:Color):Color {
            val fg=color.copy(alpha=alpha)
            val fa=fg.alpha
            val ba=bg.alpha
            val outA=fa+ba*(1f-fa)
            if(outA==0f)return Color(0f,0f,0f,1f)
            return Color(
                (fg.red*fa+bg.red*ba*(1f-fa))/outA,
                (fg.green*fa+bg.green*ba*(1f-fa))/outA,
                (fg.blue*fa+bg.blue*ba*(1f-fa))/outA,1f)
        }
        val surface=Color(s.surface)
        val disabledPrimary=opaque(Color(s.primary),.38f,surface)
        val disabledSecondary=opaque(Color(s.outlineVariant),.5f,surface)
        val disabledSecondaryVariant=opaque(Color(s.surfaceContainerHigh),.6f,surface)
        return top.yukonga.miuix.kmp.theme.Colors(
            primary=Color(s.primary),
            onPrimary=Color(s.onPrimary),
            primaryVariant=Color(s.primaryFixed),
            onPrimaryVariant=Color(s.onPrimaryFixed),
            error=Color(s.error),
            onError=Color(s.onError),
            errorContainer=Color(s.errorContainer),
            onErrorContainer=Color(s.onErrorContainer),
            primaryContainer=Color(s.primaryContainer),
            onPrimaryContainer=Color(s.onPrimaryContainer),
            secondary=Color(s.outlineVariant),
            onSecondary=Color(s.outline),
            secondaryVariant=Color(s.surfaceContainerHigh),
            onSecondaryVariant=Color(s.onSurface),
            secondaryContainer=Color(s.secondaryContainer),
            onSecondaryContainer=Color(s.onSecondaryContainer),
            secondaryContainerVariant=Color(s.surfaceContainerHighest),
            onSecondaryContainerVariant=Color(s.onSurfaceVariant),
            tertiaryContainer=Color(s.tertiaryContainer),
            onTertiaryContainer=Color(s.onTertiaryContainer),
            tertiaryContainerVariant=Color(s.onTertiaryContainer),
            background=Color(s.background),
            onBackground=Color(s.onBackground),
            onBackgroundVariant=Color(s.primary),
            surface=Color(s.surface),
            onSurface=Color(s.onSurface),
            surfaceVariant=Color(s.surfaceVariant),
            onSurfaceVariantSummary=Color(s.onSurfaceVariant),
            onSurfaceVariantActions=Color(s.onSurfaceVariant),
            disabledOnSurface=Color(s.onSurface),
            surfaceContainer=Color(s.surfaceContainer),
            onSurfaceContainer=Color(s.onSurface),
            onSurfaceContainerVariant=Color(s.onSurfaceVariant),
            surfaceContainerHigh=Color(s.surfaceContainerHigh),
            surfaceContainerHighest=Color(s.surfaceContainerHighest),
            onSurfaceContainerHighest=Color(s.onSurface),
            outline=Color(s.outline),
            dividerLine=Color(s.outlineVariant),
            sliderKeyPoint=Color(s.primary),
            sliderKeyPointForeground=Color(s.surfaceContainerHigh),
            onSurfaceSecondary=opaque(Color(s.onSurface),.8f,surface),
            onSurfaceContainerHigh=opaque(Color(s.onSurface),.8f,Color(s.surfaceContainerHigh)),
            sliderBackground=opaque(Color(s.primary),.2f,surface),
            disabledPrimary=disabledPrimary,
            disabledOnPrimary=opaque(Color(s.onPrimary),.38f,disabledPrimary),
            disabledPrimaryButton=disabledPrimary,
            disabledOnPrimaryButton=opaque(Color(s.onPrimary),.6f,disabledPrimary),
            disabledPrimarySlider=disabledPrimary,
            disabledSecondary=disabledSecondary,
            disabledOnSecondary=opaque(Color(s.onSurface),.38f,disabledSecondary),
            disabledSecondaryVariant=disabledSecondaryVariant,
            disabledOnSecondaryVariant=opaque(Color(s.onSurface),.38f,disabledSecondaryVariant),
            windowDimming=Color.Black.copy(alpha=if(dark).6f else .3f)
        )
    }
}
