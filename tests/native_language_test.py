"""Check terminal rendering and Android language selection without an emulator."""
import base64
import json
import re
from pathlib import Path
import subprocess
import tempfile
import unittest

if __package__:
    from .kotlin_fixture import run_kotlin_fixture
else:
    from kotlin_fixture import run_kotlin_fixture

ROOT = Path(__file__).resolve().parents[1] / "rust/src"
WEB = ROOT.parents[1] / "webview/app/src/main/java"
LANGUAGES = ROOT.parents[1] / "i18n"
ASSETS = WEB.parent / "assets/i18n"
# Two pre-existing notices are frozen with the install-verification module.
LEGACY = {
    'eprintln!("舊版工作仍在執行，請先結束後重試")',
    'eprintln!("其他工作仍有待復原的安裝設定，請先停止該工作")',
}
SINK = re.compile(r'\b(?:(?:e?print(?:ln)?|write(?:ln)?)\s*!|ui_raw|fail_raw|send_frame)\s*\(')
TOKENS = re.compile(r'//[^\n]*|/\*.*?\*/|r(?P<h>#{0,16})".*?"(?P=h)|"(?:\\.|[^"\\])*"|[()]', re.S)
HAN = re.compile(r'[\u3400-\u9fff]')
LOCALIZED = re.compile(r'\b(?:terminal_text|tr)\s*\(\s*("(?:\\.|[^"\\])*")\s*,?\s*\)')


BIND = re.compile(r'\blet\s+(?:mut\s+)?(\w+)\s*=\s*([^;]+);')


# These existing records consist entirely of data. A new dynamic message
# must use ui() or explicitly translate the human part of its template.
DATA_ONLY = {
    # Audio skip rows contain the original application label and package only.
    # The heading goes through ui() before these identifiers are displayed.
    'tasks/ledger.rs': {'ui_raw("2",row)'},
    # Both archive_receipts summaries translate labels before inserting archive names.
    'tasks/pack.rs': {'ui_raw("1",&message)'},
    # classify translates fixed wording before handing the formatted row to the emitter.
    'ui/list_session.rs': {'ui_raw(level,line)'},
    'android/appstate_run.rs': {'ui_raw("2",line)'},
    'storage/metadata_index.rs': {'ui_raw("0",&path)', 'ui_raw("3",&format!("[{}/{}]{label}",i+1,files.len()))'},
    'storage/payload_report.rs': {'ui_raw("0",file)'},
    'storage/prescan_ops.rs': {'ui_raw("",&format!("{display}{brand}"))', 'ui_raw("",name)',
                       'ui_raw("",&format!("{index}:{name}{pkg}"))'},
    # The heading is translated separately. Never convert a URL or directory name.
    'remote/remote_ops_session.rs': {'ui_raw("3",name)', 'ui_raw("0",message)',
                              'ui_raw("2",&format!("{}({})",base_url()?,self.dir))'},
    # backup_storage renders labels with terminal_text before interpolating raw paths.
    'remote/remote_transfer.rs': {'ui_raw("1",&format!("✓{item}"))', 'ui_raw("1",storage_line)', 'ui_raw("2",&self.note)' },
}


def translated_endpoint_loop(source, file, match):
    if file != 'remote/remote_ops_session.rs' or match[0] != 'ui_raw(':
        return False
    if not re.search(r'for line in endpoint_lines\([^;{}]+\)\s*\{\s*$',source[:match.start()]):
        return False
    helper = re.search(r'(?ms)^fn endpoint_lines\(.*?^\}',source)
    if not helper or re.search(r'(?m)^\s*let\s+.*\btr\s*=',helper[0]):
        return False
    return not HAN.search(LOCALIZED.sub('""',helper[0]))


def violations(source, file):
    for match in SINK.finditer(source):
        depth = 1
        for token in TOKENS.finditer(source, match.end()):
            if token[0] == '(':
                depth += 1
            elif token[0] == ')':
                depth -= 1
            if depth:
                continue
            expr = source[match.start():token.end()]
            if expr.startswith(('ui_raw', 'fail_raw')) and not source[:match.start()].endswith('fn '):
                if not re.search(r'\btr\s*\(', expr) and ''.join(expr.split()) not in DATA_ONLY.get(file, ()):
                    if ''.join(expr.split()) == 'ui_raw("",&line)' and translated_endpoint_loop(source,file,match):
                        break
                    yield f'{file}: unlocalized dynamic UI message {expr[:80]}'
            if file == 'guard/install_verification.rs' and expr in LEGACY:
                break
            if expr.startswith('write') and not re.search(r'\bstd(?:out|err)\s*\(', expr):
                if not HAN.search(expr):
                    break
                # Resolve simple stdout/stderr bindings within the current function.
                start = source.rfind('fn ', 0, match.start())
                scope = source[max(start, 0):match.start()]
                bindings = dict(BIND.findall(scope))
                writer = re.match(r'\s*(?:&\s*(?:mut\s+)?)?(\w+)', source[match.end():token.start()])
                if not writer or not re.search(r'\bstd(?:out|err)\s*\(', bindings.get(writer[1], '')):
                    break  # Structured records and buffers are rendered by consumers.
            raw = LOCALIZED.sub('""', expr)
            if any(HAN.search(t[0]) for t in TOKENS.finditer(raw) if '"' in t[0] and not t[0].startswith('/')):
                yield f'{file}:{source.count(chr(10), 0, match.start()) + 1} use ui(), tr() or terminal_text()'
            break


class NativeLanguage(unittest.TestCase):
    def test_native_output(self):
        errors = []
        for file in sorted(ROOT.rglob('*.rs')):
            source = file.read_text(encoding='utf-8')
            errors.extend(violations(source, file.relative_to(ROOT).as_posix()))
        self.assertFalse(errors, '\n'.join(errors))

    def test_endpoint_labels_must_be_translated_before_composition(self):
        file = 'remote/remote_ops_session.rs'
        source = (ROOT / file).read_text(encoding='utf-8')
        broken = source.replace('tr("遠端位址:")', '"遠端位址:"')
        self.assertTrue(list(violations(broken, file)))
        self.assertTrue(list(violations('ui_raw("",&line)',file)))

    def test_gate(self):
        for code in ('ui_raw("2", message)', 'fail_raw(&msg)', 'let mut e = io::stderr().lock(); writeln!(e, "失敗")', 'println!("備份")', 'ui_raw("2", &format!("檔案{path}"))',
                     'eprintln!("{}失敗", terminal_text("備份"))',
                     'writeln!(io::stderr().lock(),\n r#"資料夾"#)',
                     'send_frame("ui", &["0".into(), "失敗".into()])'):
            self.assertTrue(list(violations(code, 'new.rs')), code)
        for code in ('ui("1", "完成")', 'writeln!(writer, "測試")',
                     'ui_raw("0", &format!("{}{path}", tr("失敗")))'):
            self.assertFalse(list(violations(code, 'new.rs')), code)


class WebViewLanguage(unittest.TestCase):
    def test_system_preference_and_first_frame(self):
        # Compile the actual Java class. A catalog call before the first frame
        # must fail this fixture, even on a locale with a valid dictionary.
        probe = r"""
package io.github.yawasau.speedbackup.webview;
import android.content.Context;
import java.util.*;
class NativeAppearance {
    static String saved;
    NativeAppearance(Context c) {}
    void loadLocal() {}
    Map<String,String> getValues() { return Collections.singletonMap("language", saved); }
}
class NativeCatalog {
    static NativeCatalog Companion;
    NativeCatalog get(Context c) { throw new AssertionError(); }
    String text(String value, String locale) { throw new AssertionError(); }
}
class Probe {
    static void expect(String want, String got) {
        if (!want.equals(got)) throw new AssertionError(want+" != "+got);
    }
    static void system(String tag, String expected) {
        Locale.setDefault(Locale.forLanguageTag(tag));
        expect(expected, NativeLanguage.systemDefault());
        expect(expected, NativeLanguage.normalize("auto"));
        expect(expected, NativeLanguage.normalize(null));
        expect(expected, NativeLanguage.normalize("unknown"));
    }
    static void manual(String code, String... inputs) {
        for (String input : inputs) {
            expect(code, NativeLanguage.preference(input));
            expect(code, NativeLanguage.normalize(input));
            NativeAppearance.saved = input;
            expect(code, NativeLanguage.saved(new Context()));
        }
    }
    static void opening(String locale, String display) {
        NativeLanguage.set(locale);
        expect(locale, NativeLanguage.get());
        expect(display, NativeLanguage.openingText());
        boolean wide = Set.of("zh-Hant","zh-Hans","ja").contains(locale);
        if (wide != NativeLanguage.fullWidth(locale)) throw new AssertionError(locale);
    }
    public static void main(String[] args) {
        for (String tag : List.of("zh-TW","zh-HK","zh-MO","zh-Hant-SG")) system(tag,"zh-Hant");
        for (String tag : List.of("zh-CN","zh-Hans","zh-SG")) system(tag,"zh-Hans");
        system("ru-RU","ru"); system("fr-FR","en"); system("en-US","en");
        system("id-ID","id"); system("in-ID","id");
        system("pt-BR","pt-BR"); system("pt-PT","pt-BR");
        system("es-ES","es"); system("es-419","es"); system("ja-JP","ja");
        manual("zh-Hant","0","zh-Hant","zh_TW","zh-TW"); manual("zh-Hans","1","zh-Hans","zh-CN","zh_CN");
        manual("en","2","en"); manual("ru","3","ru");
        manual("id","in","id","id_ID","in-ID","ID-id"); manual("pt-BR","pt","pt_BR","PT-pt");
        manual("es","es","ES_mx","es-419"); manual("ja","ja","JA_jp","ja-JP");
        for (String bad : List.of("auto","","4","7","ind","ptx","java","español","../ru"))
            expect("auto",NativeLanguage.preference(bad));
        NativeAppearance.saved="auto";
        expect("ja",NativeLanguage.saved(new Context()));
        system("pt-PT","pt-BR");
        expect("pt-BR",NativeLanguage.saved(new Context()));
"""
        for code in ("zh-Hant", "zh-Hans", "en", "ru", "id", "pt-BR", "es", "ja"):
            file = {"zh-Hant": "zh-TW", "zh-Hans": "zh-CN"}.get(code, code)
            labels = json.loads((LANGUAGES / f"{file}.json").read_bytes())
            label = json.dumps(labels["正在開啟…"], ensure_ascii=False)
            probe += f'        opening("{code}", {label});\n'
        with tempfile.TemporaryDirectory() as tmp:
            ctx = Path(tmp) / "Context.java"
            ctx.write_text("package android.content; public class Context {}", encoding="utf8")
            src = Path(tmp) / "Probe.java"
            src.write_text(probe + "    }\n}\n", encoding="utf8")
            subprocess.run(["javac", "-encoding", "UTF-8", "-d", tmp, str(ctx), str(src),
                            str(WEB / "NativeLanguage.java")], check=True)
            subprocess.run(["java", "-cp", tmp, "io.github.yawasau.speedbackup.webview.Probe"], check=True)

    def test_simplified_asset_covers_java_opencc_differences(self):
        # Java and the backend use different phrase rules. In particular,
        # the Java fallback can turn 排程備份 into 调度备份 rather than 定时备份.
        # Include multiline keys without interpreting their control characters.
        helper = WEB / "com/xayah/dex"
        expected = json.loads((LANGUAGES / "zh-CN.json").read_bytes())
        asset = json.loads((ASSETS / "zh-CN.json").read_bytes())
        probe = """
import com.xayah.dex.CCHelper;
import java.io.*;
import java.util.Base64;
import static java.nio.charset.StandardCharsets.UTF_8;
class Convert {
    public static void main(String[] args) throws IOException {
        CCHelper cc = new CCHelper();
        BufferedReader reader = new BufferedReader(new InputStreamReader(System.in, UTF_8));
        for (String line; (line = reader.readLine()) != null;) {
            String key = new String(Base64.getDecoder().decode(line), UTF_8);
            System.out.println(Base64.getEncoder().encodeToString(cc.t2s(key).getBytes(UTF_8)));
        }
    }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "Convert.java"
            src.write_text(probe, encoding="utf8")
            dependencies = ["CCHelper.java", "OpenCcPhrases.java", "OpenCcPhraseData.java"]
            subprocess.run(["javac", "-encoding", "UTF-8", "-d", tmp, str(src),
                            *(str(helper / name) for name in dependencies)], check=True)
            data = b"\n".join(base64.b64encode(key.encode()) for key in expected)
            output = subprocess.check_output(["java", "-cp", tmp, "Convert"], input=data)
        actual = output.splitlines()
        self.assertEqual(len(expected), len(actual))
        for key, encoded in zip(expected, actual):
            fallback = base64.b64decode(encoded).decode()
            if fallback != expected[key]:
                with self.subTest(key=key):
                    self.assertEqual(asset.get(key), expected[key])

    def test_language_menu_and_catalog_switches(self):
        # Exercise the production catalog, replacing only platform services
        # and asset I/O. Deferring asset reads matters for cold UI startup.
        src = (WEB / "NativeCatalog.kt").read_text(encoding="utf8")
        options = src[src.index("internal val nativeLanguageOptions"):src.index("/** Static data")]
        catalog = src[src.index("    private inner class LocaleTable"):src.index("    fun localize(")]
        auth = (WEB / "AppRootAuthorization.kt").read_text(encoding="utf8")
        value = auth[auth.index("    fun value()"):auth.index("    @JvmStatic fun resume")]
        keys = ("語言", "記憶體", "備份", "未知", "跟隨系統", "系統可用實體容量 {0} GiB",
                "找不到符合「{0}」的設定項目。", "沒有符合「{0}」的項目",
                "此設定不包含 {0} 地址欄位，請返回手動設定。", "清單過長，另有 {0} 筆未顯示",
                "排程備份", "任務即時進度 (Live Updates)", "App Root 授權", "已授權",
                "未授權（點按重試）", "無法確認（點按重試）", "檢查中…")

        def literal(value):
            return json.dumps(value, ensure_ascii=False).replace("$", r"\$")

        assets = []
        for locale in ("zh-CN", "en", "ru", "id", "pt-BR", "es", "ja"):
            table = json.loads((ASSETS / f"{locale}.json").read_bytes())
            expected = json.loads((LANGUAGES / f"{locale}.json").read_bytes())
            for key in keys:
                self.assertEqual(table[key], expected[key], (locale, key))
            rows = ", ".join(literal(k) + " to " + literal(table[k]) for k in keys)
            assets.append(f'"i18n/{locale}.json" to mapOf({rows})')
        root_status = 'object RootStatus { var state="checking"\n' + value + '}\n'
        fixture = options + root_status + "val assets=mapOf(" + ",\n".join(assets) + ")\n" + r"""
object NativeLanguage {
    var current="en"
    fun get()=current
    fun normalize(s:String)=s
    fun isChinese(s:String)=s=="zh-Hans" || s=="zh-Hant"
}
class Catalog {
    val opened=mutableListOf<String>()
    private val language=object {
        fun t2s(s:String)="S:$s"
        fun s2t(s:String)="T:$s"
    }
    private val nativeSettingIconLabels=mapOf("語言" to "language")
    private val nativeHomeIconLabels=mapOf("記憶體" to "memory")
    private fun loadI18nMap(path:String):Map<String,String> {
        opened.add(path)
        return assets.getValue(path)
    }
""" + catalog + r"""
}
fun main() {
    check(nativeLanguageOptions.map { it.first } ==
        listOf("auto","zh-Hant","zh-Hans","en","ru","id","pt-BR","es","ja"))
    val names=listOf("繁體中文","简体中文","English","Русский","Bahasa Indonesia","Português (Brasil)","Español","日本語")
    check(nativeLanguageOptions.drop(1).map { it.second } == names)
    val c=Catalog()
    for ((locale,_) in nativeLanguageOptions) {
        for (name in names) check(c.text(name,locale)==name)
    }
    val fields=listOf("找不到符合「{0}」的設定項目。","沒有符合「{0}」的項目",
                      "此設定不包含 {0} 地址欄位，請返回手動設定。","清單過長，另有 {0} 筆未顯示")
    val raw="使用者 · {0} / 備份:  name"
    for (key in fields) {
        val query=key.replace("{0}",raw)
        check(c.text(query,"zh-Hant")==query)
    }
    check(c.opened.isEmpty())
    val loaded=linkedSetOf<String>()
    for (id in listOf("id","ja","en","es","pt-BR","ru","zh-Hans","ja","id")) {
        NativeLanguage.current=id
        val asset=if(id=="zh-Hans") "i18n/zh-CN.json" else "i18n/$id.json"
        val table=assets.getValue(asset)
        fun label(s:String)=table.getValue(s)
        for ((key,value) in table) check(c.text(key,id)==value)
        check(c.text(nativeLanguageOptions.first().second,id)==label("跟隨系統"))
        for ((state,key) in listOf("granted" to "已授權", "denied" to "未授權（點按重試）",
                                   "unavailable" to "無法確認（點按重試）", "checking" to "檢查中…")) {
            RootStatus.state=state
            check(c.text(RootStatus.value(),id)==label(key))
        }
        for (key in fields) check(c.text(key.replace("{0}",raw),id)==label(key).replace("{0}",raw))
        loaded.add(asset)
        check(c.opened==loaded.toList())
        if(id=="zh-Hans") continue
        check(c.settingIconKey(label("語言"))=="language")
        check(c.homeIconKey(label("記憶體"))=="memory")
        check(c.groupOrder(label("備份"))==0)
        val memory=label("系統可用實體容量 {0} GiB").replace("{0}","7.59")
        check(c.text("未知 · 系統可用實體容量 7.59 GiB\n語言",id)==label("未知")+" · "+memory+"\n"+label("語言"))
        check(c.text("語言：data:  name",id)==label("語言")+(if(id=="ja") "：" else ": ")+"data:  name")
    }
}
"""
        run_kotlin_fixture(fixture)


if __name__ == '__main__':
    unittest.main()
