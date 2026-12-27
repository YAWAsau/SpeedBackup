package io.github.yawasau.speedbackup.webview;
import android.content.Context;
import java.util.Locale;
/** Follow the device language by default. Unsupported locales fall back to English. */
public final class NativeLanguage {
    public static String systemDefault(){
        Locale loc=Locale.getDefault();
        if(loc==null)return "en";
        String lang=loc.getLanguage();
        if(!"zh".equalsIgnoreCase(lang)){
            String choice=preference(lang);
            return "auto".equals(choice)?"en":choice;
        }
        String script=loc.getScript();
        String country=loc.getCountry();
        if("Hant".equalsIgnoreCase(script)||"TW".equalsIgnoreCase(country)||"HK".equalsIgnoreCase(country)||"MO".equalsIgnoreCase(country))return "zh-Hant";
        return "zh-Hans";
    }
    private static volatile String current=systemDefault();
    public static String normalize(String value){
        String choice=preference(value);
        return "auto".equals(choice)?systemDefault():choice;
    }
    // Keep the preference separate from the currently resolved locale.
    public static String preference(String value){
        if(value==null)return "auto";
        switch(value){
            case "auto":case "zh-Hant":case "zh-Hans":case "en":case "ru":
            case "id":case "pt-BR":case "es":case "ja":return value;
            case "0":return "zh-Hant";
            case "1":return "zh-Hans";
            case "2":return "en";
            case "3":return "ru";
        }
        String tag=value.trim().replace('_','-').toLowerCase(Locale.ROOT);
        if(tag.equals("zh-hans")||tag.equals("zh-cn"))return "zh-Hans";
        if(tag.equals("zh-hant")||tag.equals("zh-tw"))return "zh-Hant";
        int split=tag.indexOf('-');
        String lang=split<0?tag:tag.substring(0,split);
        switch(lang){
            case "en":case "ru":case "es":case "ja":return lang;
            // Android and Java versions differ on the legacy Indonesian code.
            case "in":case "id":return "id";
            case "pt":return "pt-BR";
            default:return "auto";
        }
    }
    public static boolean isChinese(String locale){return "zh-Hans".equals(locale)||"zh-Hant".equals(locale);}
    public static boolean fullWidth(String locale){return isChinese(locale)||"ja".equals(locale);}
    // Startup and :guardian read the same selection as the UI. A previously
    // resolved locale cannot distinguish a manual choice from Follow system.
    public static String saved(Context context){
        NativeAppearance appearance=new NativeAppearance(context);
        appearance.loadLocal();
        return normalize(appearance.getValues().get("language"));
    }
    public static void set(String value){current=normalize(value);}
    public static String get(){return current;}
    // The first Activity frame can draw before the model worker loads i18n/OpenCC.
    public static String openingText(){
        switch(current){
            case "zh-Hans":return "正在打开…";
            case "zh-Hant":return "正在開啟…";
            case "ru":return "Открытие…";
            case "id":return "Membuka…";
            case "pt-BR":return "Abrindo…";
            case "es":return "Abriendo…";
            case "ja":return "開いています…";
            default:return "Opening…";
        }
    }
    public static String text(Context context,String value){return NativeCatalog.Companion.get(context).text(value,current);}
}
