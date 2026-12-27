"""Run the DEX locale and notification paths without an Android runtime."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
DEX = ROOT / "dex/app/src/main/java/com/xayah/dex"
SCHEDULE = ROOT / "shared/notifications/io/github/yawasau/speedbackup/notifications/ScheduleText.java"


def member(source, declaration):
    start = source.index(declaration)
    return source[start:source.index("\n    }", start) + 6]


class DexLanguageTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.work = Path(tmp.name)
        notify = (DEX / "NotificationUtil.java").read_text(encoding="utf8")
        live = (DEX / "RootLiveUpdates.java").read_text(encoding="utf8")
        # Only replace Android, file storage and wall-clock dependencies.
        java = r"""
package com.xayah.dex;
import java.io.*;
import java.util.*;
import java.nio.charset.StandardCharsets;
import io.github.yawasau.speedbackup.notifications.ScheduleText;

class Probe {
    static final int DEFAULT_RESULT_ID = 2020, MAX_INBOX_LINES = 6;
    static class NotificationManager {
        static final int IMPORTANCE_HIGH=4, IMPORTANCE_DEFAULT=3, IMPORTANCE_LOW=2,
                IMPORTANCE_MIN=1, IMPORTANCE_NONE=0;
    }
    static class Bitmap {}
    static class Drawable {}
    static class ApplicationInfo {}
    static class Context {
        PackageManager getPackageManager() { return new PackageManager(); }
    }
    static class PackageManager {
        ApplicationInfo getApplicationInfo(String name, int flags) { return new ApplicationInfo(); }
        String getApplicationLabel(ApplicationInfo info) { return "備份"; }
        Drawable getApplicationIcon(ApplicationInfo info) { return new Drawable(); }
    }
    static Bitmap drawableToBitmap(Drawable image) { return new Bitmap(); }
    static File stateDir() { return new File("."); }
    static File recentFile() { return new File("recent"); }
    static File errorFile() { return new File("errors"); }
    static File errorPropsFile() { return new File("props"); }
    static String timestamp() { return "12:34:56"; }
    static String recent;
    static int incrementErrorCount() { return 7; }
    static void appendBoundedLines(File f, String line, int n) { recent = line; }
    static List<String> tailLines(File f, int n) { return List.of(recent); }
    static Properties loadState(File f) {
        Properties p = new Properties();
        p.setProperty("start.ms", String.valueOf(System.currentTimeMillis() - 1000));
        p.setProperty("start.value", "0");
        return p;
    }
    static void saveState(File f, Properties p) {}
"""
        java += member(live, "static String progressTitle(")
        for signature in (
            "private static class NotifyEvent", "private static List<NotifyEvent> parseNotifyBatch(",
            "private static void prepareEvent(", "private static void enrichPackage(",
            "private static void applyMetrics(", "private static void updateRecentAndErrors(",
            "private static int parseInt(", "private static long parseLong(",
            "private static boolean parseBool(", "private static String safeFileName(",
            "private static String shortEvent(", "private static String firstNonEmpty(",
            "private static String percent(", "private static String formatDuration(",
            "private static String formatBytesPerSec(", "private static String notificationText(",
        ):
            java += member(notify, signature)
        java += r"""
    static void eq(Object expected, Object actual) {
        if (!Objects.equals(expected, actual))
            throw new AssertionError("expected " + expected + ", got " + actual);
    }
    static void language(String ui, String key, String script, String tag, String... expected) throws Exception {
        eq(true, AppLocale.update(ui, tag));
        eq(key, AppLocale.language());
        eq(key, AppLocale.liveLanguage("ru"));
        eq(key, AppLocale.liveLanguage(key));
        eq(key, AppLocale.liveLanguage(null));
        eq(Locale.forLanguageTag(tag.replace('_', '-')), AppLocale.label());
        eq(key, AppLocale.catalog(script));
        eq(key, AppLocale.catalog(tag));
        eq(expected[0], progressTitle(key, false, false, false));
        eq(expected[1], progressTitle(key, true, false, false));
        eq(expected[2], progressTitle(key, false, true, false));
        eq(expected[3], progressTitle(key, false, false, true));
        eq(expected[4], progressTitle(key, true, false, true));
        eq(expected[5], notificationText("正在處理", ui));
        eq(expected[6], notificationText("遠端", script));
        if (key.startsWith("zh-"))
            eq(key.equals("zh-TW") ? "即時速率" : "实时速率", notificationText("即時速率", key));
        for (int i = 0; i < 6; ++i)
            eq(expected[7+i], notificationText(new String[]{"速度","已處理","預估剩餘","返回應用","收合","隱藏"}[i], script));
        eq(null, notificationText(null, script));
        eq("/storage/備份/one.apk", notificationText("/storage/備份/one.apk", tag));
        String other = ui.equals("en") ? "ja" : "en";
        eq(true, AppLocale.update(other, "de-DE"));
        eq("de-DE", AppLocale.label().toLanguageTag());
        eq(other, AppLocale.liveLanguage(key));
        String event = "LANGUAGE|" + script + "\nEVENT|PROGRESS\nTEXT|正在處理\nITEMS|5|10\nEND\n"
                + "EVENT|ERROR\nLANGUAGE|" + ui + "\nTEXT|正在停止\nEND\n"
                + "EVENT|PROGRESS\nLANGUAGE|" + tag + "\nPACKAGE|example.app\nTEXT|備份\nBYTES|10|20\nEND\n"
                + "EVENT|OPERATION_RESTORE_FINISH\nLANGUAGE|" + ui + "\nEND\n"
                + "EVENT|OPERATION_BACKUP_FINISH\nEND\n";
        List<NotifyEvent> rows = parseNotifyBatch(new ByteArrayInputStream(event.getBytes(StandardCharsets.UTF_8)));
        eq(5, rows.size());
        eq(other, rows.get(4).language);
        eq(true, AppLocale.update("ru", "ru-RU"));
        Context context = new Context();
        NotifyEvent items = rows.get(0);
        prepareEvent(context, items);
        eq(key, items.language);
        eq(expected[5] + "\n" + items.metricLine, items.bigText);
        eq("12:34:56 • " + expected[5], items.inboxLines.get(0));
        assert items.metricLine.startsWith("50% · ");
        assert items.metricLine.contains(expected[13]);
        assert items.metricLine.contains(expected[14].replace("%.1f", ""));
        NotifyEvent error = rows.get(1);
        prepareEvent(context, error);
        eq(expected[15] + "7)", error.title);
        eq("12:34:56 ❌ " + expected[2], error.inboxLines.get(0));
        NotifyEvent app = rows.get(2);
        prepareEvent(context, app);
        eq("備份", app.displaySubText());
        eq("12:34:56 • 備份", app.inboxLines.get(0));
        assert app.metricLine.contains(" B/s" + expected[13]);
        eq(expected[16], rows.get(3).display(rows.get(3).text));
        String message = "2026-12-01 12:34 已略過，未充電，且當時電量 9%，須高於 50%（-5）";
        String result = expected[17].replace("{0}", expected[18].replace("{0}","9").replace("{1}","50"));
        String suffix = Set.of("zh-CN", "zh-TW", "ja").contains(key) ? "（-5）" : " (-5)";
        for (String lang : List.of(ui, key))
            eq("2026-12-01 12:34 " + result + suffix,
               ScheduleText.format(message, lang, value -> notificationText(value, lang)));
    }
    public static void main(String[] args) throws Exception {
        eq(args[0], AppLocale.language());
        if (args.length > 1) return;
        eq("es", AppLocale.liveLanguage("es"));
        for (String fallback : new String[]{null, "", "unknown"})
            eq("已完成（-5）", ScheduleText.format("已完成（-5）", fallback, value -> value));
        for (String tag : List.of("id-ID","in_ID","IN","ID","id")) {
            eq("id", AppLocale.catalog(tag));
            assert AppLocale.parse(tag) != null;
        }
        for (String tag : List.of("pt","PT","pt_PT","PT-br")) eq("pt-BR", AppLocale.catalog(tag));
        for (String tag : List.of("zh-HK","zh-MO","zh_Hant_TW")) eq("zh-TW", AppLocale.catalog(tag));
        for (String tag : List.of("zh","zh-SG","zh_Hans_CN")) eq("zh-CN", AppLocale.catalog(tag));
        eq("es", AppLocale.catalog("es-419"));
        eq("ja", AppLocale.catalog("ja_JP"));
        for (String bad : List.of("ind","ptx","java","español","../ru","es/ES","es--MX","es_"))
            eq(null, AppLocale.catalog(bad));
        eq(true, AppLocale.update("es", "es-AR"));
        for (String invalid : List.of("auto","zh-TW","CN","RU","in","pt","pt_BR","es-ES","ja-JP","fr",""))
            eq(false, AppLocale.update(invalid, "es-ES"));
        for (String invalid : List.of("", "id\nin", "a".repeat(97), "es--MX", "../ru"))
            eq(false, AppLocale.update("ru", invalid));
        eq("es", AppLocale.language());
        eq("es-AR", AppLocale.label().toLanguageTag());
"""
        keys = (
            "備份", "還原", "正在停止", "備份完成", "還原完成", "正在處理", "遠端", "速度", "已處理", "預估剩餘",
            "返回應用", "收合", "隱藏", " · 剩餘 ", "%.1f項/s", "SpeedBackup 錯誤/警告 (", "恢復結束",
            "已略過，{0}", "未充電，且當時電量 {0}%，須高於 {1}%",
        )
        for ui, catalog, script, tag in (
            ("zh-Hant", "zh-TW", "TW", "zh_TW"), ("zh-Hans", "zh-CN", "CN", "zh-CN"),
            ("en", "en", "EN", "en-US"), ("ru", "ru", "RU", "ru-RU"),
            ("id", "id", "ID", "in-ID"), ("pt-BR", "pt-BR", "PT", "pt_PT"),
            ("es", "es", "ES", "es-419"), ("ja", "ja", "JA", "ja-JP"),
        ):
            strings = json.loads((ROOT / "i18n" / (catalog + ".json")).read_bytes())
            expected = [ui, catalog, script, tag] + [strings[k] for k in keys]
            java += "        language(" + json.dumps(expected, ensure_ascii=False)[1:-1] + ");\n"
        src = cls.work / "Probe.java"
        src.write_text(java + "    }\n}\n", encoding="utf8")
        subprocess.run(["javac", "-encoding", "UTF-8", "-d", cls.work, DEX / "AppLocale.java",
                        DEX / "NotificationStrings.java", SCHEDULE, src], check=True, timeout=60)

    def run_probe(self, *args, **settings):
        env = os.environ.copy()
        for name in ("SCRIPT_LANG", "APP_LABEL_LOCALE", "SPEEDBACKUP_UI_LANGUAGE"):
            env.pop(name, None)
        env.update(settings)
        subprocess.run(["java", "-ea", "-Dfile.encoding=UTF-8", "-cp", self.work,
                        "com.xayah.dex.Probe", *args], cwd=self.work, env=env, check=True, timeout=30)

    def test_live_updates_notifications_and_schedule(self):
        self.run_probe("zh-TW")

    def test_language_precedence_on_startup(self):
        self.run_probe("es", "init", APP_LABEL_LOCALE="in-ID", SCRIPT_LANG="PT", SPEEDBACKUP_UI_LANGUAGE="es")
        self.run_probe("pt-BR", "init", APP_LABEL_LOCALE="es-MX", SCRIPT_LANG="PT")
        self.run_probe("id", "init", APP_LABEL_LOCALE="in_ID")
        self.run_probe("en", "init", APP_LABEL_LOCALE="fr-FR")


if __name__ == "__main__":
    unittest.main()
