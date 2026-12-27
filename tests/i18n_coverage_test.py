"""Host localization regressions. No APK or Android SDK required."""
import importlib.util
import json
import re
import subprocess
import tempfile
import zlib
from pathlib import Path
import unittest

if __package__:
    from .kotlin_fixture import run_kotlin_fixture
else:
    from kotlin_fixture import run_kotlin_fixture

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("sync_i18n", ROOT / "ci/sync_i18n.py")
sync = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(sync)


def rust_section(module, start, stop):
    text = (ROOT / "rust/src" / (module + ".rs")).read_text(encoding="utf8")
    at = text.index(start)
    return text[at:text.index(stop, at)]


def run_rust_fixture(fixture, tmp):
    binary = Path(tmp) / "i18n.exe"
    subprocess.run(["rustc", "--edition=2021", "--test", "-", "-o", str(binary)],
                   input=fixture.encode(), check=True)
    subprocess.run([str(binary)], check=True)


def guard_cases():
    for locale in sync.LOCALES:
        strings = sync.load_locale(locale)
        cases = [
            (strings["備份失敗"], 2),
            (strings["網路阻斷啟動失敗，已復原"], 2),
            (strings["網路阻斷啟動失敗，保留復原記錄"], 2),
            (strings[" 資料清理或靜止/凍結確認失敗，已停止此應用剩餘資料恢復"], 2),
            (strings["凍結守衛不可用，尚未確認資料靜止"], 1),
            (strings["上次守護狀態未完全復原，已保留復原紀錄"], 1),
            (strings["無法確認內容提供者狀態及凍結保護，請重試還原"], 2),
            (strings["無法確認 App 在讀取期間維持凍結，已停止本輪備份。"], 2),
            (strings["無法確認 App 在讀取期間維持凍結，本項未完成。"], 2),
            (strings["凍結守護失去資料一致性保證"], 2),
        ]
        for action in ("本地JSON重生", "遠端JSON重生", "遠端 icon 更新"):
            template = strings[action + "完成: 成功={0} 跳過={1} 失敗={2}"]
            # A zero in the preceding skipped field must not mask failed=4.
            for skipped in (2, 0):
                cases.extend([(template.format(13, skipped, 0), 0), (template.format(13, skipped, 4), 2)])
        for index, (message, level) in enumerate(cases, 1):
            yield locale, index, "app.example · " + message, level
        # QQ's standalone advisory is a warning even though both Chinese
        # translations literally contain the words "backup failed".
        yield locale, "QQ", strings["QQ可能恢復備份失敗或是丟失聊天記錄"], 1
        delimiter = "：" if locale.startswith("zh-") else ": "
        for code in (-1, 0, 1, 75, 130, 143, 750):
            severity = 0 if code in (0, 75, 130, 143) else 2
            yield locale, f"exit {code}", strings["工作退出碼"] + delimiter + str(code), severity
    for tag, expected in (("V", 0), ("D", 0), ("I", 0), ("W", 1), ("E", 2), ("F", 2)):
        text = "OK" if expected == 2 else "failed"
        yield "threadtime", tag, f"12-24 23:50:53.412 25886 25886 {tag} Demo: {text}", expected
    for tag, expected in (("INFO", 0), ("WARN", 1), ("ERROR", 2), ("FATAL", 2)):
        yield "structured", tag, f"[{tag}] failed", expected


class LanguageCoverage(unittest.TestCase):
    def test_all_catalog_placeholders_in_order(self):
        # Date tokens in the backup suffix help must be matched before printf
        # (otherwise "%dd" looks like "%d"). Keep repeated slots and escapes.
        tokens = re.compile(r"%(?:yyyymmddhhmmss|yyyymmdd|hhmmss|yyyy|mm|dd)|" + sync.PLACEHOLDER.pattern)
        self.assertEqual(sync.LOCALES, ("zh-TW", "zh-CN", "en", "ru", "id", "pt-BR", "es", "ja"))
        source = sync.load_locale("zh-TW")
        cn = sync.load_locale("zh-CN")
        live = {slot for key in source for slot in tokens.findall(key)}
        self.assertLessEqual({"{0}", "{1}", "%s", "%d", "%1$s", "%%", "%.1f", "%dd"}, live)
        for locale in sync.LOCALES:
            catalog = sync.load_locale(locale)
            self.assertEqual(catalog.keys(), source.keys(), locale)
            for key, translated in catalog.items():
                self.assertTrue(translated.strip(), (locale, key))
                if locale in sync.TRANSLATED:
                    self.assertFalse(sync.untranslated_han(locale, key, translated, cn[key]), (locale, key))
                expected = tokens.findall(key)
                actual = tokens.findall(translated)
                if expected or actual:
                    with self.subTest(locale=locale, key=key):
                        self.assertEqual(actual, expected)

    def test_japanese_shares_kanji_without_allowing_chinese_fallback(self):
        self.assertFalse(sync.untranslated_han("ja", "設定", "設定", "设置"))
        for value in ("開始備份", "开始备份", "備份を開始"):
            self.assertTrue(sync.untranslated_han("ja", "開始備份", value, "开始备份"))
        for locale in ("en", "ru", "id", "pt-BR", "es"):
            self.assertTrue(sync.untranslated_han(locale, "設定", "設定", "设置"))

    def test_rust_backup_messages(self):
        """Exercise real Rust templates and formatters, including df fallback and non-CJK slots."""
        source = ROOT / "rust/src"

        # Run the actual formatters, terminal language dispatch, generated
        # catalogs and OpenCC. Substitute only device inputs and the UI sink.
        fixture = r"""
#![allow(dead_code, unused_imports)]
extern crate self as speedbackup_native_rs;
#[path="@@CATALOG@@"] mod i18n_table;
mod opencc { pub mod script_language { @@LANGUAGE@@ } @@OPENCC@@ }
mod speedscan { pub(crate) use super::applist_web; }
mod state_labels {
    use crate::opencc::script_language::Language;
    @@STATE@@
}
use std::path::{Path,PathBuf};
type Result<T=()> = std::io::Result<T>;
fn invalid() -> std::io::Error { std::io::Error::other("invalid path") }
@@PATH_TEXT@@
pub mod display_size { @@DISPLAY_BINARY@@ }
mod applist_web {
    @@TERMINAL@@
    thread_local! { pub static LANG: std::cell::Cell<TerminalLang> = const { std::cell::Cell::new(TerminalLang::En) }; }
    fn current_terminal_lang() -> TerminalLang { LANG.get() }
    @@TERMINAL_TEXT@@
    pub fn bounded_output(_: &mut std::process::Command, _: usize) -> Result<(i32, String), ()> { Err(()) }
}
use applist_web::{terminal_text, terminal_text as tr, LANG, TerminalLang::*};
fn all(render: impl Fn() -> String, expected: [&str;4]) {
    for (lang, text) in [ZhHant, ZhHans, En, Ru].into_iter().zip(expected) {
        LANG.set(lang);
        assert_eq!(render(), text, "{lang:?}");
    }
}
thread_local! { static OUTPUT: std::cell::RefCell<Option<(String,String)>> = const { std::cell::RefCell::new(None) }; }
type DisplayLevel<'a> = &'a str;
fn emit_display<'a>(level: impl Into<DisplayLevel<'a>>, msg: &str, _: bool) -> Result {
    OUTPUT.with(|out| assert!(out.replace(Some((level.into().into(), msg.into()))).is_none()));
    Ok(())
}
@@UI_RAW@@
@@UI@@
fn capture(level: &str, emit: impl FnOnce() -> Result) -> String {
    emit().unwrap();
    let (color, text) = OUTPUT.take().expect("missing backup log");
    assert_eq!(color, level);
    text
}

fn mountinfo_lookup_rs(path: &str) -> (String, (), ()) { (path.into(), (), ()) }
fn storage_capacity(path: &str) -> std::result::Result<(u64, u64, u64, u64), ()> {
    if path == "f2fs" { Ok((100 << 30,40 << 30,60 << 30,40)) } else { Err(()) }
}
mod shell_helpers { use std::io; @@DF_PARSE@@ }
@@SUMMARY@@
#[test] fn space_fields() {
    all(|| storage_summary("f2fs",""), [
        "總共:100.00 GB 已用:40.00 GB 剩餘:60.00 GB 使用率:40% 檔案系統: f2fs",
        "总共:100.00 GB 已用:40.00 GB 剩余:60.00 GB 使用率:40% 文件系统: f2fs",
        "Total: 100.00 GB Used: 40.00 GB Free: 60.00 GB Usage: 40% File system: f2fs",
        "Всего: 100.00 GB Занято: 40.00 GB Свободно: 60.00 GB Использовано: 40% Файловая система: f2fs",
    ]);
    all(|| storage_summary("ext4", "/dev/mock 100G 40G 60G 40% /data"), [
        "總共:100G 已用:40G 剩餘:60G 使用率:40% 檔案系統: ext4",
        "总共:100G 已用:40G 剩余:60G 使用率:40% 文件系统: ext4",
        "Total: 100G Used: 40G Free: 60G Usage: 40% File system: ext4",
        "Всего: 100G Занято: 40G Свободно: 60G Использовано: 40% Файловая система: ext4",
    ]);
    all(|| storage_summary("unknown", ""), [
        "總共:未知 已用:未知 剩餘:未知 使用率:未知 檔案系統: 未知",
        "总共:未知 已用:未知 剩余:未知 使用率:未知 文件系统: 未知",
        "Total: unknown. Used: unknown. Free: unknown. Usage: unknown File system: Unknown",
        "Всего: неизвестно. Занято: неизвестно. Свободно: неизвестно. Использовано: неизвестно. Файловая система: Неизвестно",
    ]);
    for (label, names) in [
        ("實際統計路徑",["實際統計路徑","实际统计路径","Actual stats path","Фактический путь статистики"]),
        ("底層對應",["底層對應","底层对应","Underlying mapping","Базовое сопоставление"]),
    ] {
        let lines = names.map(|name| format!("\n-└─ {name}: "));
        all(|| {
            let mut output = String::new();
            @@LABEL@@
            output
        }, lines.each_ref().map(String::as_str));
    }
}

#[test] fn concrete_template_before_generic() {
    for (icons, remote, names) in [
        (false,false,["本地JSON重生", "本地 JSON 重新生成", "Local JSON regeneration", "Локальные JSON-файлы пересозданы"]),
        (false,true,["遠端JSON重生", "远程 JSON 重新生成", "Remote JSON regeneration", "JSON-файлы на сервере пересозданы"]),
        (true,true,["遠端 icon 更新", "远程图标更新", "Remote icon update", "Значки на сервере обновлены"]),
    ] {
        for failed in [0,4] {
            let (done,skipped) = (13,2);
            all(|| {
                let text = capture(if failed == 0 { "1" } else { "0" }, || {
                    @@META@@
                    Ok(())
                });
                if matches!(LANG.get(), En | Ru) {
                    // Already-interpolated historical logs still use template matching.
                    let old = format!("{}完成: 成功={done} 跳過={skipped} 失敗={failed}", names[0]);
                    assert_eq!(terminal_text(&old), text);
                }
                text
            }, [
                &format!("{}完成: 成功=13 跳過=2 失敗={failed}", names[0]),
                &format!("{}完成: 成功=13 跳过=2 失败={failed}", names[1]),
                &format!("{} complete: succeeded=13 skipped=2 failed={failed}", names[2]),
                &format!("{}. Успешно: 13, пропущено: 2, ошибок: {failed}", names[3]),
            ]);
        }
    }
}
struct Transfer { usb:bool }
impl Transfer {
    fn heading(&self) -> Result {
        @@TARGET@@
        Ok(())
    }
}
#[test] fn log_spacing() {
    all(|| {
        let (label, shown, note) = ("data", 7u64 << 30, "");
        @@SIZE@@
        line
    }, [" data 大小: 7.00 GB", " data 大小: 7.00 GB", " data Size: 7.00 GB", " data Размер: 7.00 GB"]);
    for usb in [false,true] {
        let [tw,cn,en,ru] = if usb { ["USB";4] } else { ["本地","本地","Local","Локально"] };
        all(|| capture("1", || Transfer{usb}.heading()), [
            &format!("{tw} 備份資料夾所使用分區統計如下↓"),
            &format!("{cn} 备份文件夹所使用分区统计如下↓"),
            &format!("{en} Backup folder partition stats↓"),
            &format!("{ru} Статистика раздела для каталога бэкапов:"),
        ]);
    }
    struct Archive { dest: PathBuf }
    for name in ["apk.tar.zst", "data 1.{0}.%s.tar.zst"] {
        let file = Archive { dest: Path::new("subdir").join(name) };
        all(|| capture("1", || {
            @@ARCHIVE@@
            Ok(())
        }), [
            &format!("校驗 {name}"), &format!("校验 {name}"),
            &format!("Verify {name}"), &format!("Проверка {name}"),
        ]);
    }
}

mod device_ram {
    @@RAM_MERGE@@
    @@RAM_FACTS@@
    pub fn fallback() -> Option<(&'static str,u32)> { None }
    pub fn mv_fallback() -> Option<MvFacts> { None }
}
@@RAM_VENDOR@@
@@RAM_USABLE@@
@@RAM_DISPLAY@@
#[test] fn ram_fields_are_independently_translatable() {
    // Same raw strings exercised by the native Kotlin segment matcher below.
    assert_eq!(ram_display(None,None,"","null"), "未知 · 系統可用實體容量 7.59 GiB");
    assert_eq!(ram_display(None,Some(8),"fuxi"," LPDDR5 "), "未知 · 8 GB · LPDDR5");
    assert_eq!(ram_display(Some(0xab),None,"","LPDDR5"),
               "未知 (ID:0x000000ab) · 系統可用實體容量 7.59 GiB · LPDDR5");
}
"""
        session = "remote/remote_ops_session"
        pack = (source / "tasks/pack.rs").read_text(encoding="utf8")
        anchor = pack.index('tr("校驗"),')
        display = rust_section("storage/json_ops", "fn ram_display(", "fn ram_info(")
        probe = 'std::fs::read_to_string("/proc/meminfo")'
        self.assertEqual(display.count(probe), 1)
        inserts = {
            "CATALOG": (source / "ui/i18n_table.rs").as_posix(),
            "DISPLAY_BINARY": rust_section("ui/display_size", "pub fn binary(", "#[cfg(test)]"),
            "LANGUAGE": rust_section("ui/script_language", "#[derive(Clone, Copy", "fn execute(")
                        + (source / "ui/script_language.rs").read_text("utf8").split("#[cfg(test)]", 1)[1],
            "STATE": rust_section("android/appstate_labels", "fn identifier_label(", "pub(crate) fn simplified(")
                     + rust_section("android/appstate_labels", "fn localized_label(", "pub(crate) fn label(")
                     + rust_section("android/appstate_labels", "#[test]\nfn state_mode_", "#[test]\nfn wire_"),
            "TERMINAL": "pub(crate) use super::opencc::script_language::Language as TerminalLang;\n"
                        + rust_section("ui/applist_web", "fn terminal_lang(", "fn current_terminal_lang()")
                        + rust_section("ui/applist_web", "#[test]\nfn native_terminal_language_", "// Human-facing notices"),
            "TERMINAL_TEXT": rust_section("ui/applist_web", "pub(crate) fn terminal_text(", "// A foreground controller"),
            "PATH_TEXT": rust_section(session, "fn text(", "fn present("),
            "UI_RAW": rust_section(session, "fn ui_raw<", "fn emit_display<"),
            "UI": rust_section(session, "fn ui<", "fn fail_raw("),
            "DF_PARSE": rust_section("runtime/shell_helpers", "fn is_df_metric_token", "/// Filter or count app rows"),
            "SUMMARY": rust_section("bin/speedscan", "fn storage_summary(", "fn storage_suffix("),
            "LABEL": rust_section("storage/backup_storage", 'output.push_str(&format!("\\n-└─', "output.push_str(&p);"),
            "META": rust_section("storage/metadata_index", "let what = if icons", "    if failed == 0 {\n"),
            "SIZE": rust_section("storage/payload_report", "let binary = speedbackup_native_rs::display_size::binary;",
                                 'let mut reason = "";'),
            "TARGET": rust_section("remote/remote_transfer", 'let target = if self.usb { "USB" }', "for storage_line"),
            "ARCHIVE": pack[pack.rindex("ui_raw(", 0, anchor):pack.index("if archive_receipts::verify", anchor)],
            "RAM_MERGE": rust_section("android/device_ram", "pub fn merge(", "pub fn parse("),
            "RAM_FACTS": rust_section("android/device_ram", "pub struct MvFacts", "fn hex_id("),
            "RAM_VENDOR": rust_section("storage/json_ops", "fn ram_vendor(", "pub(crate) fn device_property"),
            "RAM_USABLE": rust_section("storage/json_ops", "pub(crate) fn usable_ram(", "fn soc_key("),
            "RAM_DISPLAY": display.replace(probe, 'Ok::<_,()>(String::from("MemTotal: 7958692 kB"))'),
        }
        # Keep the actual labels and interpolation without the download loop.
        labels = rust_section("storage/prescan_ops", '[("dex", tr("Dex 獲取品牌"))', " {")
        status = rust_section("storage/prescan_ops", 'ui_raw("", &format!("{display}', ")?;")
        output = rust_section("storage/prescan_ops", 'ui_raw(\n        "",\n        &format!("{} {}", tr("已下載機型列表在"),', "\n}")
        fixture += (
            '\nfn model_labels(_: &Path) -> Result {\n'
            f'let [(_, display), _] = {labels};\nlet brand = "xiaomi";\n{status})\n'
            '}\nfn model_output(dest:&Path) -> Result {\n' + output + '\n}\n'
        )
        # Reuse the real formatter for all new languages and check that values
        # containing placeholder text survive substitutions literally.
        fixture += "\n#[test] fn localized_storage_and_counters() {\n"
        variants = dict(zip(sync.LOCALES[1:], ("ZhHans", "En", "Ru", "Id", "PtBr", "Es", "Ja"), strict=True))
        for code, variant in variants.items():
            strings = sync.load_locale(code)
            fixture += f"LANG.set({variant});\n"
            for method, key, suffix in (("model_labels", "Dex 獲取品牌", "xiaomi"),
                                        ("model_output", "已下載機型列表在", "/tmp/機型")):
                expected = json.dumps(strings[key] + " " + suffix, ensure_ascii=False)
                fixture += (f'assert_eq!(capture("", || {method}(Path::new("/tmp/機型"))), '
                            f'{expected}, "{code}");\n')
            stats = strings["總共:{0} 已用:{1} 剩餘:{2} 使用率:{3}"].format("100G", "40G", "60G", "40%")
            expected = stats + " " + strings["檔案系統:"] + " ext4"
            fixture += ('assert_eq!(storage_summary("ext4", "/dev/mock 100G 40G 60G 40% /data"), '
                        + json.dumps(expected, ensure_ascii=False) + ");\n")
            for key, values in [
                ("執行：{0}", ["中文/檔名/{0} %s"]),
                ("備份第{0}/{1}個應用 剩下{2}個", [1, 3, 2]),
                *((action + "完成: 成功={0} 跳過={1} 失敗={2}", [13, 2, 4])
                  for action in ("本地JSON重生", "遠端JSON重生", "遠端 icon 更新")),
            ]:
                source_line = json.dumps(key.format(*values), ensure_ascii=False)
                translated = json.dumps(strings[key].format(*values), ensure_ascii=False)
                fixture += f'assert_eq!(tr({source_line}), {translated}, "{code}");\n'
        fixture += "}\n"
        with tempfile.TemporaryDirectory() as tmp:
            # Exercise every generated catalog and slot pattern through the
            # production terminal renderer. Use opaque payloads and no Android APIs.
            fixture += '\n#[test] fn all_exact_and_interpolated_entries() {\n'
            def fill(match):
                return "檔名" + match[1] + "{0}"
            for code, variant in variants.items():
                pairs = []
                for key, value in sync.load_locale(code).items():
                    pairs.extend((key, value))
                    if "{0}" in key:
                        pairs.extend(re.sub(r"\{(\d+)\}", fill, text) for text in (key, value))
                self.assertFalse(any("\0" in item for item in pairs))
                dataset = Path(tmp) / (code + ".txt")
                dataset.write_bytes(("\0".join(pairs) + "\0").encode("utf8"))
                fixture += (f'LANG.set({variant});\n'
                            f'let mut fields=include_str!("{dataset.as_posix()}").split_terminator(\'\\0\');\n'
                            'while let Some(key)=fields.next() {'
                            f'assert_eq!(tr(key), fields.next().unwrap(), "{code}: {{key}}");'
                            '}\n')
            fixture += "}\n"
            # Inflate the real phrase trie without requiring a host zlib
            # import library. OpenCC matching and conversion stay unchanged.
            data = Path(tmp) / "phrases.bin"
            data.write_bytes(zlib.decompress((source / "opencc_phrases.zlib").read_bytes()))
            cc = rust_section("ui/opencc", "use std::collections::HashMap;", '#[path = "script_language.rs"]')
            cc = cc.replace('"opencc_tables.rs"', f'"{(source / "ui/opencc_tables.rs").as_posix()}"')
            cc = cc.replace(rust_section("ui/opencc", "static COMPRESSED_TRIES:", "const TW_POLISH_PHRASES:"), "")
            inserts["OPENCC"] = cc.replace(
                rust_section("ui/opencc", "let mut data = vec![0u8;", "assert!(data.len() >= 8"),
                f'let data = include_bytes!("{data.as_posix()}").to_vec();\n')
            # Consume each insertion exactly once, never substitute inside a production snippet.
            fixture = re.sub(r"@@([A-Z_]+)@@", lambda m: inserts.pop(m[1]), fixture)
            self.assertFalse(inserts.keys(), "unexercised Rust fixture sections")
            run_rust_fixture(fixture, tmp)

    def test_scheduled_guard_anomalies(self):
        # The Rust recorder also infers levels for historical rows that lacked
        # levels. Its counters must agree with the viewer for every locale.
        ansi = rust_section("runtime/diagnostic_session", "pub(crate) fn strip_ansi(", "fn take_utf16(")
        level = rust_section("runtime/schedule_history", "// ANSI is a user palette", "// Cache only counts")
        logcat = rust_section("runtime/diagnostic_session", "pub(crate) fn logcat_level(", "#[cfg(test)]")
        terms = rust_section("ui/i18n_table", "pub(crate) static LOG_WARNINGS:", 'include!("i18n_templates.rs");')
        fixture = ("mod speedscan { pub mod i18n_table {\n" + terms + "}\n"
                   "pub mod diagnostic_session {\n" + ansi + logcat + "}}\n" + level +
                   "\n#[test] fn scheduled_guard_levels() {\n")
        for locale, index, message, severity in guard_cases():
            literal = json.dumps(message, ensure_ascii=False)
            expected = ("info", "warn", "error")[severity]
            fixture += f'assert_eq!(level({literal}), "{expected}", "{locale} case {index}");\n'
        with tempfile.TemporaryDirectory() as tmp:
            run_rust_fixture(fixture + "}\n", tmp)

    def test_guard_anomalies(self):
        doc = (ROOT / "webview/app/src/main/java/NativeLogLayout.kt").read_text(encoding="utf8")
        controls = (ROOT / "webview/app/src/main/java/NativeDocumentControls.kt").read_text(encoding="utf8")
        terms = sync.LOG_OUT.read_text(encoding="utf8")
        body = terms[terms.index("internal object LegacyLogStrings"):]
        body += doc[doc.index("private val logNormalSkipRegex"):doc.index("@Immutable data class NativeLogRow")]
        menu = (ROOT / "webview/app/src/main/java/NativeMenuPage.kt").read_text(encoding="utf8")
        self.assertIn('.put("logLevel",row.optString("level","OTHER"))', menu)
        self.assertIn('diagnosticHighlight(c.optString("logLevel","OTHER"))', controls)
        body += "fun main() {\n"
        body += 'check(diagnosticHighlight("WARN")==1)\n'
        body += 'for(l in listOf("ERROR","FATAL")) check(diagnosticHighlight(l)==2)\n'
        body += 'for(l in listOf("INFO","DEBUG","TRACE","VERBOSE","OTHER","failed","")) check(diagnosticHighlight(l)==0)\n'
        for locale, index, message, level in guard_cases():
            value = json.dumps(message, ensure_ascii=False).replace("$", r"\$")
            body += (f'check(classifyLogAnomaly({value}) == {level}) '
                     f'{{ "{locale} case {index}, expected {level}: " + {value} }}\n')
        body += 'check(classifyLogAnomaly("失敗=0") == 0)\n}'
        run_kotlin_fixture(body)

    def test_restore_and_remote_levels_do_not_depend_on_palette(self):
        # Check the producer beside each message. The decoder and history
        # regressions below exercise the transport and consumer separately.
        cases = (
            ("remote/remote_transfer", "remote_user 未設定", "Info"),
            ("remote/remote_transfer", "Cloudreve WebDAV 安全提示", "Warn"),
            ("remote/remote_transfer", "AList/OpenList 安全提示: 偵測版本", "Warn"),
            ("remote/remote_transfer", "下載中斷，等待驗證遠端位置", "Warn"),
            ("remote/remote_transfer", "將依已確認能力安全降級", "Warn"),
            ("storage/restore_selection", "獲取完成，但備份內應用都已安裝", "Info"),
            ("tasks/restore", "存在keystore", "Warn"),
            ("android/appstate_run", "疑似系統限制={}（仍有設定差異", "Warn"),
        )
        for module, message, expected in cases:
            with self.subTest(message=message):
                code = (ROOT / "rust/src" / (module + ".rs")).read_text(encoding="utf8")
                prefix = re.split(r"\bui(?:_raw)?\(", code[:code.index(message)])[-1]
                self.assertRegex(prefix, rf'^\s*\(log::Level::{expected},\s*"\d+"\)')
        summary = rust_section("tasks/restore", "fn summary(", "fn status(")
        self.assertIn("crate::sblog::outcome(!failed)", summary)
        self.assertIn('tr("恢復未完成")', summary)
        meta = (ROOT / "rust/src/storage/metadata_index.rs").read_text(encoding="utf8")
        self.assertRegex(meta, r'if allow_missing\s*\{\s*ui\(\(log::Level::Info, "0"\), message\)\s*\}\s*else\s*\{\s*fail\(message\)')
        self.assertEqual(meta.count('index.seed_index(base, &stage, "", "", true)'), 1)

    def test_producer_severity_survives_translation_and_chunk_boundaries(self):
        # Feed the real Rust framing, not a parallel encoding in the test,
        # to the same incremental decoder used by live and archived pages.
        frames = rust_section("ui/native_ui", "const CONSOLE_LEVELS:", "// Only legacy display input")
        messages = [sync.load_locale(locale)["備份失敗"] for locale in sync.LOCALES]
        fixture = r'''
mod log {pub enum Level { Info, Warn, Error }}
''' + frames + r'''
fn main(){
    for message in MESSAGES {
        for (level, name) in [(log::Level::Info,"info"),(log::Level::Warn,"warn"),(log::Level::Error,"error")] {
            let line=format!("\x1b[31m{message}\x1b[0m\n");
            let body=console_frame(level,&line);
            assert_eq!(console_record(&body),Some((name,line.as_str())));
            print!("{body}");
        }
    }
    print!("{}",console_frame(log::Level::Warn,"a\nb\n"));
    print!("{}",console_frame(log::Level::Error,&("x".repeat(9000)+"\n")));
    print!("legacy\nprefix\x1b[>51;2zbody\n\x1b[>51;3zinvalid\n");
    print!("{}",console_frame(log::Level::Info,"failed 😺\rfinal"));
}
'''.replace("MESSAGES", json.dumps(messages, ensure_ascii=False))
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "levels.exe"
            subprocess.run(["rustc", "--edition=2021", "-", "-o", str(binary)],
                           input=fixture.encode(), check=True)
            payload = subprocess.check_output([str(binary)])
        decoder = (ROOT / "webview/app/src/main/java/NativeLogDecoder.kt").read_text(encoding="utf8")
        body = decoder.partition("\n")[2] + r'''
fun main(){
    val payload=byteArrayOf(BYTES)
    for(size in listOf(1,2,7,31,payload.size)){
        val rows=mutableListOf<Pair<String,Int?>>()
        val d=NativeLogDecoder({text,_,level->rows+=text to level},{})
        for(i in payload.indices step size)d.bytes(payload.copyOfRange(i,minOf(i+size,payload.size)))
        d.bytes(byteArrayOf(),true)
        val messages=listOf(MESSAGES)
        for((i,text) in messages.withIndex())for(n in 0..2)check(rows[i*3+n]==text to n)
        val rest=rows.drop(messages.size*3)
        check(rest.map{it.second}==listOf(1,1,2,2,null,null,null,0))
        check(rest.take(2).map{it.first}==listOf("a","b"))
        check(rest[2].first+rest[3].first=="x".repeat(9000))
        check(rest.takeLast(4).map{it.first}==listOf("legacy","prefixbody","invalid","final"))
        check(d.position==payload.size.toLong())
    }
}
'''
        # Keep the test method below the JVM bytecode size limit.
        import base64
        body = body.replace("byteArrayOf(BYTES)", 'java.util.Base64.getDecoder().decode("' +
                            base64.b64encode(payload).decode() + '")')
        run_kotlin_fixture(body.replace("MESSAGES", json.dumps(messages, ensure_ascii=False)[1:-1]))

    def test_console_progress_and_fresh_install(self):
        base = ROOT / "webview/app/src/main/java"
        doc = (base / "NativeLogLayout.kt").read_text(encoding="utf8")
        progress = (base / "NativeProgressCard.kt").read_text(encoding="utf8")
        guide = (base / "NativeOnboarding.kt").read_text(encoding="utf8")
        fixture = doc[doc.index("private const val logDividerPrefix"):doc.index("// Measure with the actual renderer")]
        fixture += progress[progress.index("private val progressSuffix"):progress.index("@Composable private fun NativeWorkerProgress")].split("@Composable")[0]
        fixture += guide[guide.index("internal object NativeOnboarding"):guide.index("@Composable")].replace(
            "android.content.pm.PackageManager.NameNotFoundException", "NoPackage")
        fixture += """
class NoPackage: Exception()
class Prefs {
    val all = mutableMapOf<String,Boolean>()
    fun contains(k:String)=all.containsKey(k)
    fun getBoolean(k:String,d:Boolean)=all[k] ?: d
    fun edit()=this
    fun putBoolean(k:String,v:Boolean):Prefs { all[k]=v; return this }
    fun apply() {}
}
class Context {
    companion object { const val MODE_PRIVATE=0 }
    val applicationContext=this
    val packageName="test"
    val packageManager=this
    val firstInstallTime=100L
    var lastUpdateTime=100L
    fun getPackageInfo(name:String,flags:Int)=this
    val stores=mutableMapOf<String,Prefs>()
    fun getSharedPreferences(name:String,mode:Int)=stores.getOrPut(name){Prefs()}
}
fun main() {
    for (label in listOf("AlreadyElapsed:6s","Elapsed: 1d 15h 51m 6s","已經用時:6秒","已经用时: 不到 1 秒","Elapsed: < 1s")) {
        check(logDividerRules("______ $label ______")?.ranges?.size==2)
    }
    check(logDividerRules("___ file 6s ___")==null)
    check(progressLabelText("封裝約 1.3%",true)=="封裝")
    check(progressLabelText("解压约99%",true)=="解压")
    check(progressLabelText("解壓約 50%",false)=="解壓約 50%")
    for (state in listOf("native_viewport_v1","apk-release-feed")) {
        val c=Context()
        c.getSharedPreferences(state,0).putBoolean("startup",true)
        check(NativeOnboarding.shouldShow(c))
        NativeOnboarding.markShown(c)
        c.lastUpdateTime++
        check(NativeOnboarding.shouldShow(c))
        NativeOnboarding.markDone(c)
        NativeOnboarding.markShown(c)
        check(!NativeOnboarding.shouldShow(c))
        val old=Context()
        old.lastUpdateTime++
        old.getSharedPreferences(state,0).putBoolean("old",true)
        check(!NativeOnboarding.shouldShow(old))
    }
}
"""
        run_kotlin_fixture(fixture)

    def test_file_and_call_log_labels(self):
        cn = sync.load_locale("zh-CN")
        self.assertEqual(cn["通話記錄"], "通话记录")
        self.assertEqual(cn["資料夾"], "文件夹")
        for text in cn.values():
            self.assertNotRegex(text, "联系历史|封存盘|暂存盘|文档夹")
        self.assertFalse(any("if(davPreset" in k for k in cn))

    def test_localized_assets_retain_all_original_values_and_aliases(self):
        cn = sync.load_locale("zh-CN")
        self.assertEqual(json.loads((sync.APK_I18N_DIR / "zh-CN.json").read_text("utf8")), cn)
        for locale in sync.TRANSLATED:
            table = sync.load_locale(locale)
            asset = ROOT / f"webview/app/src/main/assets/i18n/{locale}.json"
            actual = json.loads(asset.read_text("utf8"))
            self.assertEqual({key: actual[key] for key in table}, table, locale)
            # Derive unambiguous simplified aliases independently of the generator.
            mappings = {}
            for key, simplified in cn.items():
                if simplified not in table and re.search(r"[一-鿿]", simplified):
                    mappings.setdefault(simplified, set()).add(table[key])
            aliases = {key: next(iter(values)) for key, values in mappings.items() if len(values) == 1}
            self.assertEqual(actual, {**table, **aliases}, locale)
            for cause in ("程序已結束", "握手逾時", "握手失敗", "狀態監測已中斷"):
                self.assertEqual(actual[cn[cause]], table[cause])
                if locale == "ru":
                    self.assertRegex(actual[cause], r"[А-Яа-яЁё]")

    def test_simplified_aliases_do_not_override_or_guess(self):
        en = {"甲": "A", "乙": "B", "丙": "C", "丁": "D"}
        cn = {"甲": "一", "乙": "一", "丙": "丁", "丁": "二"}
        self.assertEqual(sync.localized_aliases(en, cn), {**en, "二": "D"})
        actual = sync.localized_aliases(sync.load_locale("en"), sync.load_locale("zh-CN"))
        for cause in ("程序已结束", "程序已結束", "握手逾時", "握手失敗", "狀態監測已中斷",
                      "目前使用固定地址。重新搜尋並驗證設備識別後即可追蹤。"):
            self.assertNotRegex(actual[cause], r"[一-鿿]")

    def test_remote_health_reasons_have_english_text(self):
        menu = (ROOT / "webview/app/src/main/java/NativeMenuPage.kt").read_text("utf8")
        reasons = menu.split('val reason=when(code)', 1)[1].split('val failure=when', 1)[0]
        labels = re.findall(r'->"([^"]+)"', reasons)
        self.assertGreaterEqual(len(labels), 26)
        for code in ("smb_identity_changed","wrong_lan","auth_failed","connection_failed","path_missing"):
            self.assertIn(f'"{code}"->', reasons)
        english = sync.load_locale("en")
        for label in labels:
            self.assertNotRegex(english[label], r"[一-鿿]")

    def test_language_handoff_preserves_supervisor(self):
        rust = (ROOT / "rust/src/runtime/controller.rs").read_text("utf8")
        block = rust.split("fn settings(&mut self, initial: bool)", 1)[1].split("*self = next;", 1)[0]
        self.assertIn('if !initial && self.get("USER_ID") != user {', block)
        self.assertEqual(block.count("self.retire()?"), 1)
        self.assertIn("super::applist_web::set_dex_locale(", block)
        self.assertLess(block.index("self.retire()?"), block.index('self.get("APP_LABEL_LOCALE")'))
        self.assertIn("if self.root().is_err()", block)
        self.assertRegex(block, r"self\.retire\(\)\?;\s+if let Err\(error\) = next\.root\(\) \{")


    def test_network_card_uses_original_metrics(self):
        src = ROOT / "webview/app/src/main/java"
        catalog = (src / "NativeCatalog.kt").read_text("utf8")
        menu = (src / "NativeMainMenu.kt").read_text("utf8")
        for key in ("sourceLabel", "sourceCaption"):
            self.assertIn('row.put("' + key + '"', catalog)
            self.assertIn('optString("' + key + '"', menu)
        self.assertIn('l.equals("Frequency",ignoreCase=true)', menu)
        self.assertNotIn('cap.contains("非常好")', menu)

    def test_inventory_uses_captured_locale(self):
        src = ROOT / "dex/app/src/main/java/com/xayah/dex"
        inventory = (src / "AppInventoryUtil.java").read_text("utf8")
        self.assertIn("Locale locale = AppLocale.label()", inventory)
        self.assertIn("getPackageManager(ctx, locale)", inventory)
        self.assertIn("PackageManagerUtil.label(pm, app)", inventory)
        self.assertIn("PackageManagerUtil.label(pm, ai)", inventory)
        self.assertNotIn('System.getenv("APP_LABEL_LOCALE")', inventory)

    def test_settings_and_diagnostic_choices(self):
        assets = ROOT / "webview/app/src/main/assets"
        options = json.loads((assets / "settings-options.json").read_text("utf8"))
        english = json.loads((ROOT / "i18n/en.json").read_text("utf8"))
        self.assertEqual(options["Shell_LANG"][1:], [
            ["0", "繁體中文"], ["1", "简体中文"], ["en", "English"], ["ru", "Русский"],
            ["id", "Bahasa Indonesia"], ["pt-BR", "Português (Brasil)"], ["es", "Español"], ["ja", "日本語"],
        ])
        labels = [label for field, rows in options.items() for code, label in rows
                  if field != "Shell_LANG" or not code]
        for label in labels + ["搜尋 WebDAV", "速度測試"]:
            if re.search(r"[一-鿿]", label):
                with self.subTest(label=label):
                    self.assertIn(label, english)
                    self.assertNotRegex(english[label], r"[一-鿿]")

    def test_production_after_test_module(self):
        text = sync.rust_production("""
        #[cfg(test)]
        mod sample {
            fn nested() { tr("測試用"); let brace = "}"; }
        }
        #[test]
        fn other() { tr("測試二"); }
        fn live() { tr("正式訊息"); }
        """)
        self.assertNotIn("測試", text)
        self.assertIn("正式訊息", text)

    def test_url_and_comment(self):
        text = sync.strip_comments('"https://example.org"; t("每天"); // t("註解")')
        self.assertIn("https://example.org", text)
        self.assertIn("每天", text)
        self.assertNotIn("註解", text)

    def test_direct_literals_and_android_placeholders(self):
        required = sync.scan_required_source_strings()
        for key in ("每天", "監聽已停止", "確定刪除空資料夾", "排程備份", "Dex 獲取品牌", "獲取品牌", "已下載機型列表在",
                    "已找回原 %1$s 裝置，IP 已從 %2$s 更新為 %3$s"):
            self.assertIn(key, required)
        self.assertFalse(sync.check_placeholders("%1$s %2$s", "%1$s %1$s"))
        self.assertFalse(sync.check_placeholders("%1$s %2$s", "%2$s %1$s"))
        self.assertFalse(sync.check_placeholders("完成{0}%{1}{2}", "Ready {0}%{1} {2}"))
        self.assertTrue(sync.check_placeholders("完成{0}%{1}{2}", "Ready {0}%{1}{2}"))

    def test_replay_english(self):
        en = sync.load_locale("en")
        for key in ("作業已略過", "本輪排程未執行。", "排程備份", "估算中", "即時封裝", "監聽已停止"):
            self.assertFalse(sync.HAN.search(en[key]), key)

    def test_json_integrity_precedes_generic_archive_subtitle(self):
        menu = (ROOT / "webview/app/src/main/java/NativeMainMenu.kt").read_text(encoding="utf-8")
        rules = menu.split("fun resolveSubtitle(", 1)[1].split("fun rowSubtitle(", 1)[0]
        self.assertLess(rules.index('contains("JSON",true)'), rules.index('contains("Integrity",true)'))

    def test_auto_survives_queue_until_settings_commit(self):
        settings = (ROOT / "rust/src/ui/web_settings.rs").read_text(encoding="utf-8")
        self.assertIn('"auto" => ""', settings)
        web = (ROOT / "rust/src/ui/applist_web.rs").read_text(encoding="utf-8")
        self.assertIn('if language == "auto" { default_ui_language()', web)
        self.assertIn('web_settings::language(&state.original, value)', web)

    def test_native_english_interpolation(self):
        en = sync.load_locale("en")
        tw = sync.load_locale("zh-TW")
        cn = sync.load_locale("zh-CN")
        cases = """{0} 已連線|{0} connected
{0} 尚未啟動|{0} not running
{0}：掃描中|{0}: Scanning
{0}：驗證連線中|{0}: Verifying connection
發現 {0} 服務|Discover {0} services
{0} 連線設定|{0} Connection Settings
{0} 帳號與密碼|{0} Account & Password
此設定不包含 {0} 地址欄位，請返回手動設定。|This configuration does not include a {0} address field. Go back to configure manually.
搜尋結束，共 {0} 個地址。選擇後仍需儲存設定；不會自動登入或開始備份。|Scan finished: {0} address(es) found. Save settings after selecting; it will not sign in or start backup automatically.
共 {0} 項設定|{0} settings
找到 {0} 項|{0} found
找不到符合「{0}」的設定項目。|No settings matching "{0}".
沒有符合「{0}」的項目|No items matching "{0}"
已選 {0}|Selected {0}
未選 {0}|Unselected {0}
已選 {0} 項|{0} selected
{0} 項已改|{0} modified
{0} 項已修改|{0} modified
完整 {0} 個|Full {0}
僅 APK {0} 個|APK only {0}
第 {0} 項|Item {0}
刪除第 {0} 項|Delete item {0}
儲存失敗：{0}。編輯內容已保留，請確認檔案狀態後重試。|Save failed: {0}. Your edits are preserved; check file status and retry.
{0} 項原生|{0} native
{0} 項備援|{0} fallback
{0} 項不支援|{0} unsupported
{0} 個|{0}
共 {0} 份|Total {0}
正常 {0} 份|OK {0}
警告 {0} 份|Warn {0}
損壞 {0} 份|Corrupt {0}
已改名 {0} 個|Renamed {0}
略過 {0} 個|Skipped {0}
失敗 {0} 個|Failed {0}
已確認 {0} 個|Confirmed {0}
待確認 {0} 個|Pending {0}
備份總大小 {0}|Total backup size {0}
正在執行{0}…|Running {0}...
工作未完成（返回碼 {0}）|Job did not finish (exit code {0})
清單過長，另有 {0} 筆未顯示|List truncated; {0} more hidden
請在「{0}」允許 SpeedBackup 使用 Root。返回後會自動重新檢查。|Grant Root access to SpeedBackup in "{0}". Returning will re-check automatically.
後端啟動失敗 ({0})|Backend startup failed ({0})
清單過長，另有 {0} 項未顯示。|List truncated; {0} more hidden""".splitlines()
        checks = {
            "共 10 份 · 正常 8 份 · 警告 2 份 · 損壞 0 份": "Total 10 · OK 8 · Warn 2 · Corrupt 0",
            "沒有符合「a/{0}」的項目": 'No items matching "a/{0}"',
            "WebDAV 已連線": "WebDAV connected",
            "SELinux 嚴格": "SELinux Enforcing",
            "SELinux 寬容": "SELinux Permissive",
            "應用資料視圖已驗證": "App data view verified",
            "SELinux 嚴格 · User 0 · 應用資料視圖已驗證": "SELinux Enforcing · User 0 · App data view verified",
            "外置 · USB-1234": "External · USB-1234",
            "本地 · 2 份備份": "Local · 2 backups",
            "排程備份常駐監聽": "Scheduled backup listener",
            "排程備份常駐監聽 · 每天 03:15": "Scheduled backup listener · Daily 03:15",
            "顯示 Live Updates": "Show Live Updates",
            "AppState 共用 UID，已略過：com.test": "Skipped AppState for a shared UID: com.test",
            "備份與已安裝 App 的簽章不符，未還原 AppState：com.test": "The backup and installed app signatures do not match. AppState was not restored for com.test.",
            "SMB：驗證連線中": "SMB: Verifying connection",
        }
        console = (ROOT / "webview/app/src/main/java/NativeConsolePage.kt").read_text("utf-8")
        self.assertIn('正在執行${tr(name)}…', console)
        home = (ROOT / "webview/app/src/main/java/NativeHomeInfo.kt").read_text("utf-8")
        self.assertIn('NativeLanguage.text(context,"SELinux $it")', home)
        checks[f"正在執行{en['JSON 結構檢查']}…"] = "Running JSON Structure Check..."
        for case in cases:
            key, expected = case.split("|")
            self.assertEqual(en[key], expected)
            self.assertIn(key, tw)
            self.assertIn("{0}", cn[key])
            for value in ("0", "10", "123"):
                checks[key.format(value)] = expected.format(value)

        console = (ROOT / "webview/app/src/main/java/NativeConsolePage.kt").read_text("utf-8")
        for field, size in (("apps", "appSize"), ("media", "customSize")):
            row = next((line for line in console.splitlines() if f'if({size}.isNotEmpty())' in line), None)
            self.assertIsNotNone(row, f"Missing {field} statistics row")
            segment = row.split('} ', 1)[1].split(' · ', 1)[0]
            self.assertEqual(tw["{0} " + segment].format(5), "5 個")
            self.assertEqual(cn["{0} " + segment].format(5), "5 个")
            checks[f"5 {segment} · 1.2 GB"] = "5 · 1.2 GB"

        checks["未知"] = "Unknown"
        checks["未知 · 系統可用實體容量 7.59 GiB"] = "Unknown · Usable physical capacity 7.59 GiB"
        checks["未知 · 8 GB · LPDDR5"] = "Unknown · 8 GB · LPDDR5"
        checks["未知 (ID:0x000000ab) · 系統可用實體容量 7.59 GiB · LPDDR5"] = (
            "Unknown (ID:0x000000ab) · Usable physical capacity 7.59 GiB · LPDDR5")
        # Exercise actual priority and capture boundaries, including competing templates.
        src = (ROOT / "webview/app/src/main/java/NativeCatalog.kt").read_text("utf-8")
        matcher = src[src.index("    private val slot ="):src.index("    fun text(value:")]
        def literal(s):
            return json.dumps(s, ensure_ascii=False).replace("$", r"\$")
        fields = [f"{literal(k)} to {literal(cn[k])}" for k in en if "{0}" in k and
                  k.startswith(("找不到符合「", "沒有符合「", "此設定不包含 ", "清單過長，另有 "))]
        reasons = ["程序已結束", "握手逾時", "握手失敗", "狀態監測已中斷"]
        tables = {locale: sync.load_locale(locale) for locale in sync.TRANSLATED}
        fixture = ("class Catalog(val table:Map<String,String>, val locale:String) {\n"
                   " val language = this\n fun t2s(key:String):String = error(key)\n"
                   " val zhCnOverrides = mapOf(" + ",".join(fields) + ")\n"
                   " fun field(s:String,l:String) = localizedField(s,l,if(l==\"zh-Hant\") null else table)\n"
                   + matcher +
                   "\n private val formats by lazy { buildFormats(table) }\n"
                   ' fun render(s:String) = translateTableLine(s,table,formats,locale=="ja")\n}\n')
        # Keep each table in its own JVM method, below the bytecode size limit.
        for locale, table in tables.items():
            entries = [f"{literal(k)} to {literal(v)}" for k, v in table.items()
                       if "{0}" in k or k in checks or k in reasons]
            name = locale.replace("-", "_")
            fixture += (f"private fun {name}() = Catalog(mapOf(\n" + ",\n".join(entries)
                        + f'), "{locale}")\n')
        fixture += "fun main() {\n val catalogs = mapOf(" + ",".join(
            f'{literal(locale)} to {locale.replace("-", "_")}()' for locale in tables
        ) + ")\n"
        fixture += (' val catalog = catalogs.getValue("en")\n'
                    ' val russian = catalogs.getValue("ru")\n'
                    ' check(russian.render("未知 · 系統可用實體容量 7.59 GiB") == '
                    '"Неизвестно · Доступная физическая ёмкость системы: 7.59 GiB")\n'
                    ' check(russian.render("未知 · 8 GB · LPDDR5") == "Неизвестно · 8 GB · LPDDR5")\n'
                    ' check(russian.render("未知 (ID:0x000000ab) · 系統可用實體容量 7.59 GiB · LPDDR5") == '
                    '"Неизвестно (ID:0x000000ab) · Доступная физическая ёмкость системы: 7.59 GiB · LPDDR5")\n'
                    ' fun verify(s:String, expected:String) {\n'
                    '   val actual = catalog.render(s)\n'
                    '   check(actual == expected) { "$s => $actual, expected $expected" }\n }\n')
        for locale, table in tables.items():
            checks_for_locale = {reason: table[reason] for reason in reasons}
            checks_for_locale["未知 · 系統可用實體容量 7.59 GiB"] = (
                table["未知"] + " · " + table["系統可用實體容量 {0} GiB"].format("7.59"))
            checks_for_locale["未知 (ID:0x000000ab) · 系統可用實體容量 7.59 GiB · LPDDR5"] = (
                table["未知 (ID:0x{0})"].format("000000ab") + " · "
                + table["系統可用實體容量 {0} GiB"].format("7.59") + " · LPDDR5")
            for key, args in (("已選 {0} 項", (10,)), ("備份第{0}/{1}個應用 剩下{2}個", (1, 3, 2)),
                              ("執行：{0}", ("a/{0} %s",))):
                checks_for_locale[key.format(*args)] = table[key].format(*args)
            for line, expected in checks_for_locale.items():
                fixture += (f' check(catalogs.getValue("{locale}").render({literal(line)}) == '
                            f'{literal(expected)}) {{ "{locale}: " + {literal(line)} }}\n')
        for line, expected in checks.items():
            self.assertFalse(sync.HAN.search(expected), line)
            fixture += f" verify({literal(line)}, {literal(expected)})\n"
        for case in cases:
            key = case.split("|")[0]
            if not key.startswith(("找不到符合「", "沒有符合「", "此設定不包含 ", "清單過長，另有 ")):
                continue
            # The runtime also emits a different suffix for the legacy count.
            if key.endswith("項未顯示。"):
                continue
            value = "地址欄 · 項目/{0}"
            for locale, table in {"zh-Hant": tw, "zh-Hans": cn, **tables}.items():
                line = literal(key.format(value))
                expected = literal(table[key].format(value))
                fixture += f' check(catalogs.getOrDefault("{locale}", catalog).field({line}, "{locale}") == {expected})\n'
        fixture += r'''
        val tokens=Regex("""\{([0-9]+)\}""")
        fun fill(value:String)=tokens.replace(value){ m->"檔名"+m.groupValues[1]+"{0}" }
        for((tag,item) in catalogs) {
            for((key,target) in item.table) if("{0}" in key) {
                val actual=item.render(fill(key))
                val expected=fill(target)
                check(actual==expected){ "$tag $key => $actual, expected $expected" }
            }
        }
        }
'''
        run_kotlin_fixture(fixture)

    def test_dynamic_display_templates(self):
        en = sync.load_locale("en")
        for key, args, expected in [
            ("已選 {0} 項", (3,), "3 selected"),
            ("備份第{0}/{1}個應用 剩下{2}個", (1, 3, 2), "Backing up app 1/3, 2 left"),
            ("完成{0}%{1}{2}", (45, "", ""), "45% complete"),
            ("執行：{0}", ("a/{0}",), "Run: a/{0}"),
        ]:
            self.assertEqual(en[key].format(*args), expected)
        for key, value in en.items():
            if "{0}" in key:
                self.assertTrue(sync.check_placeholders(key, value), key)
                self.assertFalse(sync.HAN.search(value), key)

    def test_template_generator_rejects_unreachable_or_mismatched_slots(self):
        for src, dst in [("run {0}", "Run {0}"), ("執行 {0}", "Run {1}"),
                         ("執行 {0}", "Run"), ("執行 {0}", "{0} {0}")]:
            for locale in sync.TRANSLATED:
                with self.assertRaises(ValueError):
                    sync.render_rust_table({locale: {src: dst}}, {})

    def test_home_system_and_android_have_distinct_dashboard_keys(self):
        base = ROOT / "webview/app/src/main/java"
        menu = (base / "NativeMenuPage.kt").read_text(encoding="utf-8")
        home = (base / "NativeHomeInfo.kt").read_text(encoding="utf-8")
        self.assertIn('if(id=="os") "system" else id', menu)
        self.assertNotIn('if(id=="os")"android"', menu)
        self.assertIn('val systemRow=byKey["system"]', home)
        self.assertIn('val androidRow=byKey["android"]', home)

    def test_listener_states_and_streaming_storage(self):
        en = sync.load_locale("en")
        self.assertNotEqual(en["監聽未啟動"], en["監聽已停止"])
        self.assertNotIn("no local space", en["從遠端串流恢復(不佔本機)"].lower())
        self.assertIn("permissions", en["存取權限不足；請確認本機 Root 授權或遠端帳號對目標目錄的讀寫權限。"].lower())


if __name__ == "__main__":
    unittest.main()
