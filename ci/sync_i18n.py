"""Validate Crowdin catalogs and generate Rust, APK, and DEX localization data.

zh-TW is the source. All other locales use full catalogs for exact strings
and dynamic templates. OpenCC is a fallback for uncatalogued zh-CN text.
Run --generate after edits, then --check for parity and production coverage.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
I18N_DIR = ROOT / "i18n"
RUST_OUT = ROOT / "rust/src/ui/i18n_table.rs"
APK_I18N_DIR = ROOT / "webview/app/src/main/assets/i18n"
OPENCC_DIR = ROOT / "third_party/opencc-phrases"
DEX_OUT = ROOT / "dex/app/src/main/java/com/xayah/dex/NotificationStrings.java"
LOG_OUT = ROOT / "webview/app/src/main/java/LegacyLogStrings.kt"

LOCALES = ("zh-TW", "zh-CN", "en", "ru", "id", "pt-BR", "es", "ja")
TRANSLATED = LOCALES[2:]
VERBATIM = {"简体中文", "繁體中文", "雨季少年"}
# Short technical/UI words can be identical in Japanese and Chinese.
JA_SHARED = set("""
一般 一般設定 中断 低速 作者 信号 個 停止 全 凍結 分 基本 壁紙 夜空 大 失敗 小 展開 成功 成功率 星空 時間
更新中 更新内容 有線 未保存 未分類 未取得 未設定 標準 注意 準備中 確認 秒 第 統計 自動 自動更新 良好 色相
解除 計算中 設定 設定項目 警告 超 通話中 速度 進行中 電話 高 高速 許可 拒否 無視 制限
""".split())
# Japanese uses kanji too. Reject untranslated source text and distinctive
# Chinese terms, not every occurrence of a shared Han character.
JA_UNTRANSLATED = re.compile(r"備份|备份|還原|还原|恢復|恢复|應用程式|应用程序|資料夾|文件夹|連線|连接|螢幕|屏幕|點擊|点击|請先|请先|無法|无法|執行緒|单击|日誌|日志|讀取|读取|預設|默认|密碼|密码|重試|重试|儲存|存储|設備|设备|語言|语言")


HAN = re.compile(r"[\u3400-\u9fff]")
PLACEHOLDER = re.compile(r"%(?:yyyymmddhhmmss|yyyymmdd|hhmmss|yyyy|mm|dd)|\{[0-9a-zA-Z_]+\}|%(?:[0-9]+\$)?[-+0 #]*[0-9]*\.?[0-9]*[dfsxX%]")
STR_LIT = re.compile(r'"((?:\\.|[^"\\])*)"')


def unescape_code_str(s: str) -> str:
    return (
        s.replace(r"\n", "\n")
        .replace(r"\t", "\t")
        .replace(r"\"", '"')
        .replace(r"\\", "\\")
    )


def strip_comments(text: str) -> str:
    # Keep quoted URLs intact. Dropping everything after "://" shifts
    # subsequent quote pairs and silently loses notification strings.
    return re.sub(r'"(?:\\.|[^"\\\n])*"|//[^\n]*|/\*.*?\*/',
                  lambda match: match[0] if match[0].startswith('"') else " ",
                  text, flags=re.S)


def load_opencc_tw2sp_chain() -> list[dict[str, str]]:
    """Load the repo's pinned OpenCC tw2sp dictionaries for zh-TW -> zh-CN conversion."""
    config = json.loads((OPENCC_DIR / "tw2sp.json").read_text(encoding="utf-8"))

    def read_dict(name: str) -> dict[str, str]:
        entries: dict[str, str] = {}
        for line in (OPENCC_DIR / name).read_text(encoding="utf-8").splitlines():
            if not line or line.startswith("#"):
                continue
            k, v = line.split("\t", 1)
            entries[k] = v.split(" ")[0]
        return entries

    def merged(spec: dict) -> dict[str, str]:
        if spec["type"] == "ocd2":
            return read_dict(Path(spec["file"]).stem + ".txt")
        out: dict[str, str] = {}
        for child in spec["dicts"]:
            out.update(merged(child))
        return out

    chain = [merged(step["dict"]) for step in config["conversion_chain"]]
    # Project-specific terminology overrides matching SpeedBackup conventions
    overrides = {
        "排程備份": "定时备份",
        "排程": "定时",
        "備份": "备份",
        "還原": "还原",
        "恢復": "恢复",
        "網路": "网络",
        "資訊": "信息",
        "預設": "默认",
        "設定": "设置",
        "資料夾": "文件夹",
        "檔案": "文件",
        "簡訊": "短信",
        "通訊錄": "通讯录",
        "執行緒": "线程",
        "並發": "并发",
        "記憶體": "内存",
        "內核": "内核",
        "唯讀": "只读",
        "即時": "实时",
        "自訂": "自定义",
        "裝置": "设备",
        "應用": "应用",
        "螢幕": "屏幕",
        "截圖": "截图",
        "喚醒": "唤醒",
    }
    chain.insert(0, overrides)
    return chain


def opencc_convert(text: str, chain: list[dict[str, str]]) -> str:
    for table in chain:
        if not table:
            continue
        max_len = max(len(k) for k in table)
        out = []
        i = 0
        n = len(text)
        while i < n:
            matched = False
            for length in range(min(max_len, n - i), 0, -1):
                sub = text[i : i + length]
                rep = table.get(sub)
                if rep is not None:
                    out.append(rep)
                    i += length
                    matched = True
                    break
            if not matched:
                out.append(text[i])
                i += 1
        text = "".join(out)
    return text


def rust_escape(s: str) -> str:
    out = []
    for ch in s:
        if ch == "\\":
            out.append("\\\\")
        elif ch == '"':
            out.append('\\"')
        elif ch == "\n":
            out.append("\\n")
        elif ch == "\r":
            out.append("\\r")
        elif ch == "\t":
            out.append("\\t")
        else:
            out.append(ch)
    return '"' + "".join(out) + '"'


def localized_aliases(table, cn):
    """Accept localized messages without runtime script conversion."""
    aliases = {}
    for key, value in table.items():
        alias = cn.get(key)
        if not alias or alias in table or not re.search(r"[一-鿿]", alias):
            continue
        if aliases.setdefault(alias, value) != value:
            aliases[alias] = None
    return {**table, **{key: val for key, val in aliases.items() if val is not None}}


# Only historical logs without structured levels need text classification.
# Keep these exact terms in one place for both native readers.
LEGACY_LOG_KEYS = {
    "warnings": ("凍結守衛不可用，尚未確認資料靜止", "上次守護狀態未完全復原，已保留復原紀錄"),
    "errors": (
        "備份失敗",
        "網路阻斷啟動失敗，已復原", "網路阻斷啟動失敗，保留復原記錄",
        " 資料清理或靜止/凍結確認失敗，已停止此應用剩餘資料恢復",
        "無法確認內容提供者狀態及凍結保護，請重試還原",
        "無法確認 App 在讀取期間維持凍結，已停止本輪備份。",
        "無法確認 App 在讀取期間維持凍結，本項未完成。",
        "凍結守護失去資料一致性保證",
    ),
    "qq": ("QQ可能恢復備份失敗或是丟失聊天記錄",),
    "exitCodes": ("工作退出碼",),
    "counters": tuple(prefix + "完成: 成功={0} 跳過={1} 失敗={2}"
                      for prefix in ("本地JSON重生", "遠端JSON重生", "遠端 icon 更新")),
}


def legacy_log_terms(catalogs):
    return {
        name: sorted({table[key].strip() for table in catalogs.values() for key in keys})
        for name, keys in LEGACY_LOG_KEYS.items()
    }


def render_legacy_kotlin(terms):
    lines = [
        "// Generated by ci/sync_i18n.py. Do not edit.",
        "package io.github.yawasau.speedbackup.webview",
        "",
        "internal object LegacyLogStrings {",
    ]
    for name, messages in terms.items():
        lines.append(f"    val {name} = arrayOf(")
        for message in messages:
            literal = json.dumps(message, ensure_ascii=False).replace("$", r"\$")
            lines.append(f"        {literal},")
        lines.append("    )")
    return "\n".join(lines + ["}", ""])


def notification_java(catalogs, required):
    # DEX has no APK asset manager. Never rewrite package names or paths.
    keys = sorted(k for k, places in required.items() if any(p.startswith("dex/") for p in places))
    lines = [
        "// Generated by ci/sync_i18n.py. Do not edit.",
        "package com.xayah.dex;",
        "final class NotificationStrings {",
        "    static String translate(String language, String value) {",
        "        if (language == null || value == null) return value;",
        "        switch (language) {",
    ]
    for name in LOCALES[1:]:
        method = name.replace("-", "_")
        lines.append(f'            case "{name}": return {method}(value);')
    for name in LOCALES[1:]:
        lines.extend(["            default: return value;", "        }", "    }",
                      "    private static String " + name.replace("-", "_") + "(String value) {",
                      "        switch (value) {"])
        for key in keys:
            src, dst = (json.dumps(x, ensure_ascii=False) for x in (key, catalogs[name][key]))
            lines.append(f"            case {src}: return {dst};")
    return "\n".join(lines + ["            default: return value;", "        }", "    }", "}", ""])


def build_patterns(rows):
    patterns = []
    for src, target in rows:
        if "{0}" not in src:
            continue
        if src.isascii():
            raise ValueError(f"ASCII-only template cannot be localized: {src}")
        slots = re.findall(r"\{(\d+)\}", src)
        if re.findall(r"\{(\d+)\}", target) != slots:
            raise ValueError(f"Target template slots differ: {src} -> {target}")
        parts = re.split(r"\{\d+\}", src)
        if len(parts) > 17 or slots != [str(i) for i in range(len(parts) - 1)]:
            raise ValueError(f"Invalid template slots: {src}")
        output = re.split(r"\{\d+\}", target)
        head = ord(src[0]) if parts[0] else 0
        literals = ", ".join(map(rust_escape, parts))
        translated = ", ".join(map(rust_escape, output))
        patterns.append((head, -len(src), f"    ('\\u{{{head:x}}}', &[{literals}], &[{translated}]),"))
    return patterns


def render_rust_table(tables, terms):
    lines = [
        "// @generated by ci/sync_i18n.py from i18n/*.json. Do not edit.",
        "// Update translations via Crowdin and run python ci/sync_i18n.py --generate.",
        "",
    ]
    for name, table in tables.items():
        code = name.replace("-", "_").lower()
        symbol = code.upper()
        rows = sorted(table.items())
        lines.extend(["#[rustfmt::skip]", f"static {symbol}: &[(&str, &str)] = &["])
        lines.extend(f"    ({rust_escape(k)}, {rust_escape(v)})," for k, v in rows)
        lines.extend(["];", ""])
        lines.extend(["#[rustfmt::skip]", f"static {symbol}_PATTERNS: &[Pattern] = &["])
        lines.extend(row for _, _, row in sorted(build_patterns(rows)))
        lines.extend(["];", ""])
        if name != "zh-CN":
            lines.extend([f"pub(crate) fn translate_{code}(text: &str) -> String {{",
                          f"    translate_with(text, {symbol}, {symbol}_PATTERNS)", "}", ""])
    for name, messages in terms.items():
        symbol = "EXIT_CODES" if name == "exitCodes" else name.upper()
        if name == "counters":
            lines.append("pub(crate) static LOG_COUNTERS: &[[&str; 4]] = &[")
            for message in messages:
                parts = re.split(r"\{[012]\}", message)
                lines.append(f"    [{', '.join(map(rust_escape, parts))}],")
        else:
            lines.append(f"pub(crate) static LOG_{symbol}: &[&str] = &[")
            lines.extend(f"    {rust_escape(value)}," for value in messages)
        lines.extend(["];", ""])
    lines.extend(['include!("i18n_templates.rs");', ""])
    return "\n".join(lines)


def rust_production(text: str) -> str:
    """Skip test items, not the production code following them."""
    text = strip_comments(text)
    if "#[" not in text:
        return text
    tokens = re.compile(
        r'r(?P<h>#{0,32})".*?"(?P=h)|"(?:\\.|[^"\\])*"|'
        r"'(?:\\.|[^'\\\n])'|#\[\s*(?:cfg\s*\(\s*test\s*\)|test)\s*\]|[{};]", re.S)
    parts = []
    start = depth = 0
    skipping = False
    for match in tokens.finditer(text):
        token = match[0]
        if not skipping:
            if token.startswith("#["):
                parts.append(text[start:match.start()])
                skipping = True
        elif token == "{":
            depth += 1
        elif token == "}" or (token == ";" and depth == 0):
            if token == "}":
                depth -= 1
            if depth == 0:
                skipping = False
                start = match.end()
    if skipping:
        return text  # Ambiguous input must not mask unchecked production text.
    return "\n".join(parts + [text[start:]])


def scan_required_source_strings() -> dict[str, list[str]]:
    """Scan Rust tr()/ui()/terminal_text()/session_text(), settings-labels.json, and Dex notifications."""
    required: dict[str, list[str]] = {}

    def record(s: str, loc: str) -> None:
        if not s or not HAN.search(s):
            return
        required.setdefault(s, []).append(loc)

    # 1. settings-labels.json
    sl_path = ROOT / "webview/app/src/main/assets/settings-labels.json"
    sl = json.loads(sl_path.read_text(encoding="utf-8"))
    for k, v in sl.get("labels", {}).items():
        record(v, f"settings-labels.json:labels.{k}")
    for k, v in sl.get("help", {}).items():
        record(v, f"settings-labels.json:help.{k}")

    # 2. Rust direct tr/terminal_text/session_text/ui literals (non-test code)
    rust_skip = {
        "android/device_model_db.rs",
        "android/appstate_labels.rs",
        "ui/opencc.rs",
        "ui/i18n_table.rs",
        "runtime/shell_helpers_tests.rs",
    }
    for p in sorted((ROOT / "rust/src").rglob("*.rs")):
        rel = p.relative_to(ROOT / "rust/src").as_posix()
        if rel in rust_skip or rel.endswith("_tests.rs"):
            continue
        text = p.read_text(encoding="utf-8", errors="ignore")
        text = rust_production(text)
        for m in re.finditer(r'\b(?:tr|terminal_text|session_text)\s*\(\s*"((?:\\.|[^"\\])*)"\s*\)', text):
            record(unescape_code_str(m.group(1)), f"rust/src/{rel}")
        for m in re.finditer(r'\bui\s*\(\s*"[^"]*"\s*,\s*"((?:\\.|[^"\\])*)"\s*\)', text):
            record(unescape_code_str(m.group(1)), f"rust/src/{rel}")

    # 3. Dex notification strings
    for name in ("RootLiveUpdates.java", "NotificationUtil.java", "DaemonTaskPill.java"):
        p = ROOT / "dex/app/src/main/java/com/xayah/dex" / name
        if p.exists():
            text = strip_comments(p.read_text(encoding="utf-8", errors="ignore"))
            for m in re.finditer(r'"((?:\\.|[^"\\\n])*)"', text):
                record(unescape_code_str(m.group(1)), f"dex/{name}")

    # Exact power UI lines only, excluding menu protocol fields.
    power = (ROOT / "rust/src/runtime/power_completion.rs").read_text(encoding="utf-8")
    for literal in re.findall(r'"((?:\\.|[^"\\\n])*)"', strip_comments(power)):
        for line in unescape_code_str(literal).splitlines():
            if "\t" not in line:
                record(line, "rust/src/runtime/power_completion.rs")

    # Schedule results carry a clock, a reason and an optional exit code.
    schedule = (ROOT / "rust/src/runtime/schedule.rs").read_text(encoding="utf-8")
    reasons = schedule.split("fn skip_reason(", 1)[1].split("#[test]", 1)[0]
    for key in re.findall(r'"([^"\n{}]+)"', reasons):
        record(key, "dex/schedule")
    for key in ("完成", "已取消", "未完整完成", "已略過，{0}", "條件未達成",
                "當時電量 {0}%，須高於 {1}%", "未充電，且當時電量 {0}%，須高於 {1}%",
                "延後已超過 2 小時上限", "裝置持續亮屏使用中", "裝置持續通話中",
                "排程後端無法啟動，已略過本次排程", "系統時間或時區已變更，本次排程已略過",
                "延後紀錄儲存失敗，僅本次監聽期間保留重試",
                "舊後端尚未釋放，已略過本次排程", "排程交接失敗，請查看診斷",
                "SpeedBackup v1580 排程測試，未執行備份"):
        record(key, "dex/schedule")

    # Include production code after inline Rust tests. Scan static JVM
    # translation arguments, leaving interpolated values and paths alone.
    for p in sorted((ROOT / "webview/app/src/main/java").rglob("*")):
        if p.suffix not in (".kt", ".java"):
            continue
        text = strip_comments(p.read_text(encoding="utf-8"))
        for match in re.finditer(
            r'\b(?:NativeLanguage\.text\s*\(\s*[\w.]+\s*,|(?:t|tr|label|catalog\.text|chip)\s*\()\s*'
            r'"((?:\\.|[^"\\$])*)"\s*(?=[,)])', text):
            record(unescape_code_str(match[1]).replace(r"\$", "$"), p.name)
    return required


def check_placeholders(src: str, dst: str) -> bool:
    if PLACEHOLDER.findall(src) != PLACEHOLDER.findall(dst):
        return False
    # Already-formatted console lines have no boundary between adjacent
    # slots. Inserting a new separator would corrupt the recovered payload.
    return all(pair in dst for pair in re.findall(r"(?=(\{\d+\}\{\d+\}))", src))


def untranslated_han(name, key, value, simplified):
    if not HAN.search(value) or (key in VERBATIM and value == key):
        return False
    if name != "ja":
        return True
    if JA_UNTRANSLATED.search(value):
        return True
    if value.strip() in (key.strip(), simplified.strip() if isinstance(simplified, str) else ""):
        return not all(word in JA_SHARED for word in re.findall(r"[\u3400-\u9fff]+", value))
    return False


def load_locale(name: str) -> dict[str, str]:
    path = I18N_DIR / f"{name}.json"
    if not path.is_file():
        raise SystemExit(f"Missing locale file: {path}")
    data = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise SystemExit(f"Locale file must be a flat JSON object: {path}")
    return data


def main() -> int:
    parser = argparse.ArgumentParser(description="Crowdin i18n generator & CI validator")
    parser.add_argument("--generate", action="store_true", help="Generate Rust table and Android APK assets")
    parser.add_argument("--check", action="store_true", help="Verify completeness, placeholders, and generated sync")
    parser.add_argument("--bootstrap-zh-cn", action="store_true", help="Generate/fill missing zh-CN.json entries via OpenCC")
    args = parser.parse_args()

    zh_tw = load_locale("zh-TW")

    if args.bootstrap_zh_cn:
        opencc_chain = load_opencc_tw2sp_chain()
        cn_path = I18N_DIR / "zh-CN.json"
        existing = json.loads(cn_path.read_text(encoding="utf-8")) if cn_path.is_file() else {}
        updated = {}
        for k in sorted(zh_tw.keys()):
            updated[k] = existing.get(k) or opencc_convert(zh_tw[k], opencc_chain)
        cn_path.write_text(json.dumps(updated, ensure_ascii=False, indent=2) + "\n", encoding="utf-8", newline="\n")
        print(f"Bootstrapped {cn_path} with {len(updated)} entries.")
        return 0

    catalogs = {"zh-TW": zh_tw, **{loc: load_locale(loc) for loc in LOCALES[1:]}}
    zh_cn = catalogs["zh-CN"]
    errors: list[str] = []
    tw_keys = set(zh_tw)
    for key in sorted(tw_keys):
        if re.search(r"\n\s*}\s*\n\s*(?:if\s*\(|else\b|return\b|val\s+)", key):
            errors.append(f"Source code in translation key: {key!r}")
        if "(?:" in key or key.startswith(("^", "(_{3,})")):
            errors.append(f"Regex is not a translation key: {key!r}")

    for name, table in catalogs.items():
        missing = sorted(tw_keys - table.keys())
        extra = sorted(table.keys() - tw_keys)
        if missing:
            errors.append(f"{name}.json missing {len(missing)} keys (first 5): {missing[:5]}")
        if extra:
            errors.append(f"{name}.json has {len(extra)} stale keys (first 5): {extra[:5]}")
        for key, value in table.items():
            if not isinstance(value, str) or not value.strip():
                errors.append(f"{name}.json empty value for {key!r}")
                continue
            if not check_placeholders(key, value):
                errors.append(f"{name}.json placeholder mismatch for {key!r}: {value!r}")
            if name in TRANSLATED and untranslated_han(name, key, value, zh_cn.get(key) or ""):
                errors.append(f"Unexpected Han text in {name}.json for {key!r}")

    # 2. Coverage of statically identifiable translation calls.
    required = scan_required_source_strings()
    missing_from_source = sorted(k for k in required if k not in tw_keys)
    if missing_from_source:
        sample = [f"{k!r} ({required[k][0]})" for k in missing_from_source[:10]]
        errors.append(
            f"Found {len(missing_from_source)} user-facing strings in code missing from i18n/zh-TW.json: "
            + "; ".join(sample)
        )

    for keys in LEGACY_LOG_KEYS.values():
        for key in keys:
            if key not in tw_keys:
                errors.append(f"Missing legacy log label: {key!r}")
    if errors:
        for error in errors:
            print("ERROR:", error, file=sys.stderr)
        return 1

    # Native and JVM OpenCC both apply extra terminology rules. The pinned
    # bootstrap dictionaries alone cannot predict all runtime substitutions.
    localized = {"zh-CN": zh_cn}
    localized.update({loc: localized_aliases(catalogs[loc], zh_cn) for loc in TRANSLATED})
    terms = legacy_log_terms(catalogs)
    outputs = {
        DEX_OUT: notification_java(catalogs, required),
        LOG_OUT: render_legacy_kotlin(terms),
        RUST_OUT: render_rust_table(localized, terms),
    }
    for name, table in localized.items():
        outputs[APK_I18N_DIR / f"{name}.json"] = json.dumps(
            table, ensure_ascii=False, sort_keys=True, separators=(",", ":")
        ) + "\n"

    if args.generate:
        APK_I18N_DIR.mkdir(parents=True, exist_ok=True)
        for path, content in outputs.items():
            path.write_text(content, encoding="utf-8", newline="\n")
        print(f"i18n synced: {len(tw_keys)} keys, {len(LOCALES)} locales, {len(outputs)} files")
    if args.check:
        for path, content in outputs.items():
            if not path.is_file() or path.read_text(encoding="utf-8") != content:
                errors.append(f"{path.relative_to(ROOT)} is out of date; run python ci/sync_i18n.py --generate")
        if errors:
            for error in errors:
                print("ERROR:", error, file=sys.stderr)
            return 1
        print(f"i18n check passed: {len(tw_keys)} keys ({'/'.join(LOCALES)}), {len(required)} code strings verified")
    if args.generate or args.check:
        return 0

    parser.print_help()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
