"""Picker filters and the hot /proc name predicate use production source."""
from pathlib import Path
import subprocess
import tempfile
import unittest

from kotlin_fixture import run_kotlin_fixture

ROOT = Path(__file__).resolve().parents[1]


class PickerTests(unittest.TestCase):
    def test_submit_does_not_wait_for_preview(self):
        src = (ROOT / "webview/app/src/main/java/NativeEditorPage.kt").read_text("utf8")
        submit = src.split("private fun save()", 1)[1].split("override fun render", 1)[0]
        self.assertNotIn("sizesDone", submit)
        self.assertNotIn("waitForScan", submit)
        self.assertIn("selection.submission()", submit)
        backend = (ROOT / "rust/src/ui/applist_web.rs").read_text("utf8")
        self.assertNotIn("!scan.complete()", backend)
        self.assertLess(backend.index("timeline_options::save(s, &req.body)"),
                        backend.index("scanner.finish_for_backup()"))

    def test_filters(self):
        src = (ROOT / "webview/app/src/main/java/NativeModels.kt").read_text("utf8")
        sorter = src[src.index("    private fun applySort"):src.index("    fun filtered")]
        choices = src[src.index("internal val appBadgeSortOptions"):src.index("internal class NativeSelection")]
        normalize = src.split('sort=saved.optString("sort","name")',1)[1].splitlines()[0]
        run_kotlin_fixture(choices + "fun normalize(raw:String)=raw" + normalize + """
var sort=""
class JSONObject(val stamp:Long,val badge:String="",val chosen:Boolean=false,val apk:Boolean=false){
    fun optLong(k:String,d:Long)=if(k=="installedAt")stamp else d
    fun getString(k:String)="org.test.app"
    fun getBoolean(k:String)=if(k=="selected")chosen else apk
    fun optBoolean(k:String)=false
    fun optString(k:String)=badge
}
""" + sorter + """
fun main(){
    check(normalize("selected")=="name")
    check(normalize("installed")=="installed")
    val a=JSONObject(10,"Xposed · 新增應用",true,true)
    val b=JSONObject(20,"Xposed",false,true)
    val c=JSONObject(0,"",true,false)
    val all=listOf(a,b,c)
    sort="installed";check(applySort(all)==listOf(b,a,c))
    sort="apk";check(applySort(all)==listOf(a))
    sort="new";check(applySort(all)==listOf(a));check(applySort(listOf(b,c)).isEmpty())
    sort="xposed";check(applySort(all)==listOf(a,b))
}
""")

    def test_proc_names(self):
        src = (ROOT / "dex/app/src/main/java/com/xayah/dex/AppListReturn.java").read_text("utf8")
        i = src.index("private static boolean decimalName")
        with tempfile.TemporaryDirectory() as tmp:
            java = Path(tmp) / "Check.java"
            java.write_text("class Check { " + src[i:src.index("\n    }", i)] + """
    }
    public static void main(String[] args) {
        for(String s:new String[]{"","0","1","10","02","202","x5","-2","０１"}) {
            if(decimalName(s,false)!=s.matches("[0-9]+") ||
               decimalName(s,true)!=s.matches("[1-9][0-9]+")) throw new AssertionError(s);
        }
    }
}
""", encoding="utf8")
            subprocess.run(["java", "-Dfile.encoding=UTF-8", str(java)], check=True)

    def test_icon_batches(self):
        src = (ROOT / "dex/app/src/main/java/com/xayah/dex/AppListReturn.java").read_text("utf8")
        methods = src[src.index("    static ApplicationInfo iconInfo("):
                      src.index("    private static void dispatchIconBatch(")]
        syntax = "\n".join(line for line in src.splitlines()
                           if "Pattern USER_ID =" in line or "Pattern QUALIFIED_PACKAGE =" in line)
        # Run the actual readers and their shared semaphore. Only the clock and Android IPC are fake.
        fixture = r"""
import java.util.concurrent.*;
import java.util.concurrent.atomic.*;
class Check {
    static class Syntax {
""" + syntax + "\n    }\n" + methods + r"""
    static final String PROTOCOL = "speedbackup.webview.v1";
    static final String REQUEST = "ICONS\t10\tx.a\tx.b\tx.c\tx.d";
    static final String OK = "ICONS\tx.a:YQ==;x.b:Yg==;x.c:Yw==;x.d:ZA==";
    static final String EMPTY = "ICONS\tx.a:;x.b:;x.c:;x.d:";
    static final long LIMIT = TimeUnit.SECONDS.toNanos(6);
    static final AtomicInteger parcels = new AtomicInteger();
    static volatile Object power = false;
    static volatile long queryCost;
    static class System {
        static final java.io.PrintStream err = java.lang.System.err;
        static volatile long now;
        static long nanoTime() { return now; }
    }
    static class HiddenApiServices {
        static Object interfaceService(String service, String stub) { return service; }
    }
    static Object call(Object service, String method, Object... args) throws Exception {
        if (service.equals("power")) {
            assert method.equals("isPowerSaveMode") && args.length == 0;
            System.now += queryCost;
            if (power instanceof Exception) throw (Exception)power;
            return power;
        }
        assert method.equals("getApplicationInfo") && args[2].equals(10);
        return new ApplicationInfo((String)args[0]);
    }
    static class ApplicationInfo {
        int uid = 1000123;
        String packageName;
        ApplicationInfo(String name) { packageName = name; }
        void writeToParcel(Parcel p, int flags) { assert flags == 0; p.name = packageName; }
    }
    static class RemoteException extends Exception {}
    static class Parcel {
        String name;
        byte[] png;
        static Parcel obtain() { parcels.incrementAndGet(); return new Parcel(); }
        void recycle() { parcels.decrementAndGet(); }
        void writeInterfaceToken(String token) { assert PROTOCOL.equals(token); }
        void writeInt(int present) { assert present == 1; }
        void readException() {}
        byte[] createByteArray() { return png; }
    }
    static class android { static class util { static class Base64 {
        static final int NO_WRAP = 2;
        static String encodeToString(byte[] b, int flags) {
            assert flags == NO_WRAP;
            return java.util.Base64.getEncoder().encodeToString(b);
        }
    }}}
    interface IBinder {
        void onCall(char key) throws RemoteException;
        default boolean transact(int code, Parcel data, Parcel reply, int flags) throws RemoteException {
            assert code == 4 && flags == 0;
            char key = data.name.charAt(2);
            onCall(key);
            reply.png = new byte[]{(byte)key};
            return true;
        }
    }
    static void await(CountDownLatch latch) {
        try { if (!latch.await(5, TimeUnit.SECONDS)) throw new AssertionError("stalled worker"); }
        catch (InterruptedException e) { throw new AssertionError(e); }
    }
    static void until(java.util.function.BooleanSupplier ready) {
        long start = java.lang.System.nanoTime();
        while (!ready.getAsBoolean()) {
            if (java.lang.System.nanoTime() - start > TimeUnit.SECONDS.toNanos(4))
                throw new AssertionError("stalled caller");
            java.util.concurrent.locks.LockSupport.parkNanos(1000000);
        }
    }
    static void clean() {
        assert ICON_READERS.availablePermits() == 2 && parcels.get() == 0;
    }
    static void serial() throws Exception {
        Thread caller = Thread.currentThread();
        AtomicInteger calls = new AtomicInteger();
        String result = icons(REQUEST, key -> {
            assert Thread.currentThread() == caller;
            assert key == 'a' + calls.getAndIncrement();
        });
        assert OK.equals(result) && calls.get() == 4;
        clean();
    }
    static void overlap() throws Exception {
        // Hold both slots in one request while the other input exhausts its deadline.
        CountDownLatch entered = new CountDownLatch(2), resume = new CountDownLatch(1);
        CountDownLatch last = new CountDownLatch(1);
        AtomicInteger calls = new AtomicInteger();
        FutureTask<String> first = new FutureTask<>(() -> icons(REQUEST, key -> {
            calls.incrementAndGet();
            entered.countDown();
            await(resume);
            if (key == 'a') await(last);
            if (key == 'd') last.countDown();
        }));
        new Thread(first).start();
        try {
            await(entered);
            assert ICON_READERS.availablePermits() == 0 && parcels.get() == 4;
            queryCost = LIMIT - 1;
            String second = icons(REQUEST, key -> { throw new AssertionError("extra transaction"); });
            assert EMPTY.equals(second) && ICON_READERS.availablePermits() == 0;
        } finally {
            queryCost = 0;
            resume.countDown();
        }
        assert OK.equals(first.get(5, TimeUnit.SECONDS)) && calls.get() == 4;
        clean();
    }
    static void interruptJoin() throws Exception {
        CountDownLatch helper = new CountDownLatch(1), interrupted = new CountDownLatch(1);
        CountDownLatch release = new CountDownLatch(1);
        FutureTask<Boolean> batch = new FutureTask<>(() -> {
            Thread caller = Thread.currentThread();
            try {
                icons(REQUEST, key -> {
                    if (Thread.currentThread() != caller) {
                        helper.countDown();
                        await(release);
                    } else if (!caller.isInterrupted()) {
                        await(helper);
                        caller.interrupt();
                        interrupted.countDown();
                    }
                });
                return false;
            } catch (InterruptedException expected) {
                clean();
                return caller.isInterrupted();
            }
        });
        Thread caller = new Thread(batch);
        caller.start();
        try {
            await(interrupted);
            // The interrupted waiter must still join the worker holding its Binder parcels.
            until(() -> !caller.isAlive() || caller.getState() == Thread.State.WAITING);
            assert caller.isAlive() && parcels.get() == 2;
        } finally { release.countDown(); }
        assert batch.get(5, TimeUnit.SECONDS);
        clean();
    }
    static void interruptAdmission(boolean multicore) throws Exception {
        IBinder reject = key -> { throw new AssertionError("work after interruption"); };
        Thread.currentThread().interrupt();
        try {
            icons(REQUEST, reject);
            throw new AssertionError("ignored entry interrupt");
        } catch (InterruptedException expected) { assert Thread.interrupted(); }
        clean();

        ICON_READERS.acquire(2);
        FutureTask<Boolean> blocked = new FutureTask<>(() -> {
            try { icons(REQUEST, reject); return false; }
            catch (InterruptedException expected) { return Thread.currentThread().isInterrupted(); }
        });
        Thread caller = new Thread(blocked);
        caller.start();
        try {
            until(() -> ICON_READERS.getQueueLength() == (multicore ? 2 : 1));
            caller.interrupt();
            // A waiting helper may acquire its permit later, but must not claim new work.
            until(() -> !caller.isAlive() || caller.getState() == Thread.State.WAITING);
        } finally { ICON_READERS.release(2); }
        assert blocked.get(5, TimeUnit.SECONDS);
        clean();
    }
    public static void main(String[] args) throws Exception {
        boolean multicore = Runtime.getRuntime().availableProcessors() > 1;
        assert multicore == Boolean.parseBoolean(args[0]);
        for (Object mode : new Object[]{true, null, new NoSuchMethodException()}) {
            power = mode;
            serial();
        }
        power = false;
        interruptAdmission(multicore);
        if (multicore) {
            overlap();
            interruptJoin();
            Thread caller = Thread.currentThread();
            CountDownLatch both = new CountDownLatch(2);
            RemoteException original = new RemoteException(), secondary = new RemoteException();
            try {
                icons(REQUEST, key -> {
                    both.countDown();
                    await(both);
                    throw Thread.currentThread() == caller ? original : secondary;
                });
                throw new AssertionError("both icon readers failed");
            } catch (RemoteException caught) {
                assert caught == original : "worker masked caller failure";
                assert caught.getSuppressed().length == 1;
                assert caught.getSuppressed()[0].getCause() == secondary;
                clean();
            }
        } else serial();
        for (int i = 0; i < 3; ++i) {
            try {
                icons(REQUEST, key -> { throw new RemoteException(); });
                throw new AssertionError("lost RemoteException");
            } catch (RemoteException expected) { clean(); }
        }
        String expired = icons("ICONS\t10\tx.a\tx.b", key -> {
            assert key == 'a';
            System.now += LIMIT;
        });
        assert expired.equals("ICONS\tx.a:YQ==;x.b:");
        clean();
    }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            java = Path(tmp) / "Check.java"
            java.write_text(fixture, encoding="utf8")
            subprocess.run(["javac", "-encoding", "UTF-8", "-d", tmp, java], check=True, timeout=30)
            for cpus in (1, 4):
                with self.subTest(cpus=cpus):
                    subprocess.run(["java", "-ea", f"-XX:ActiveProcessorCount={cpus}", "-cp", tmp,
                                    "Check", str(cpus > 1)], check=True, timeout=20)

    def test_installed_set_requires_fresh_complete_inventory(self):
        src = (ROOT / "dex/app/src/main/java/com/xayah/dex/AppInventoryUtil.java").read_text("utf8")

        def method(name):
            start = src.index(name)
            return src[src.rindex("\n", 0, start):src.index("\n    }", start) + 6]

        patterns = "\n".join(line for line in src.splitlines() if "static final Pattern " in line)
        fixture = r"""
import java.util.*;
import java.util.regex.Pattern;
import java.text.*;
class Check {
    static int calls, retries, snapshots, requestedUser = 10;
    static boolean fail, transientNull;
    static List<PackageInfo> result;
    static class ApplicationInfo {
        static final int FLAG_SYSTEM = 1;
        int flags, uid = 1012345;
        String packageName;
    }
    static class PackageInfo {
        ApplicationInfo applicationInfo = new ApplicationInfo();
        String packageName;
        PackageInfo(String name) { packageName = applicationInfo.packageName = name; }
    }
    static class PackageManager {}
    static class PackageManagerHidden {
        List<PackageInfo> getInstalledPackagesAsUser(int flags, int user) {
            calls++;
            assert flags == 0 && user == requestedUser;
            if (fail) throw new SecurityException("PM unavailable");
            if (transientNull) { transientNull = false; return null; }
            return result;
        }
    }
    static class Refine { static PackageManagerHidden unsafeCast(PackageManager pm) { return new PackageManagerHidden(); } }
    static class HiddenApiHelper { static Object getContext() { return null; } }
    static class PackageManagerUtil {
        static PackageManagerUtil getPackageManager(Object c) { return new PackageManagerUtil(); }
        PackageManager packageManager() { return new PackageManager(); }
        static String label(PackageManager pm, ApplicationInfo app) { throw new AssertionError(); }
    }
    static class android { static class os { static class SystemClock {
        static void sleep(long ms) { retries++; }
    }}}
    static class JsonArray { JsonArray(int n) {} void add(Object o) { throw new AssertionError(); } }
    static class GSON { static String toJson(Object o) { throw new AssertionError(); } }
    static String renderPackageMaps(int id, boolean paths) { throw new AssertionError(); }
    static String removeSpaces(String s) { throw new AssertionError(); }
    static class Item {
        String packageName, label, sourceDir, flag;
        String[] splitSourceDirs;
        boolean system, xposed, enabled;
        int uid, versionCode;
        Item(String pkg, String name, boolean sys) { packageName = pkg; label = name; system = sys; }
        Object toJson() { throw new AssertionError(); }
    }
    static List<Item> snapshot(int userId, boolean refresh) {
        assert userId == 10 && refresh == (snapshots == 0);
        snapshots++;
        List<Item> items = Arrays.asList(new Item("z.app", "Z", false), new Item("y.app", "A", true),
                                         new Item("a.app", "A", false));
        sortByLabel(items, Collator.getInstance(Locale.US));
        return items;
    }
""" + patterns + "".join(method(name) for name in (
            "String runCommand(", "String render(", "List<PackageInfo> installedPackages(",
            "boolean matchesFilter(", "void sortByLabel(", "int parseInt(")) + r"""
    static final String CMD = "appInventorySnapshot", SET = "installedSet";
    static String read() throws Exception { return runCommand(new String[]{CMD,""+requestedUser,SET,"all","refresh"}); }
    static void incomplete(List<PackageInfo> rows) throws Exception {
        result = rows;
        try { throw new AssertionError("accepted partial request: " + read()); }
        catch (IllegalStateException expected) {}
    }
    static void reject(String... args) throws Exception {
        int before = calls;
        try { throw new AssertionError("accepted args: " + runCommand(args)); }
        catch (IllegalArgumentException expected) { assert calls == before; }
    }
    static void rejectRender(int user, String filter, boolean refresh) throws Exception {
        int before = calls;
        try { throw new AssertionError("accepted direct render: " + render(user, SET, filter, refresh)); }
        catch (IllegalArgumentException expected) { assert calls == before; }
    }
    public static void main(String[] args) throws Exception {
        PackageInfo z = new PackageInfo("z.app"), broken = new PackageInfo("b.app");
        broken.applicationInfo = null;
        List<PackageInfo> valid = List.of(z, new PackageInfo("y.app"), new PackageInfo("a.app"));
        result = valid;
        assert read().equals("z.app\ny.app\na.app\n") && calls == 1 && retries == 0;
        transientNull = true;
        assert read().equals("z.app\ny.app\na.app\n") && calls == 3 && retries == 1;
        incomplete(null);
        assert calls == 5 && retries == 2;
        incomplete(List.of());
        for (PackageInfo bad : new PackageInfo[]{null, broken, new PackageInfo(null), new PackageInfo(""),
                                                new PackageInfo("invalid name"), new PackageInfo("evil\nname")})
            incomplete(Arrays.asList(z, bad));
        PackageInfo mismatch = new PackageInfo("b.app");
        mismatch.applicationInfo.packageName = "other.app";
        incomplete(List.of(z, mismatch));
        mismatch.applicationInfo.packageName = null;
        incomplete(List.of(z, mismatch));
        mismatch.applicationInfo.packageName = "b.app";
        mismatch.applicationInfo.uid = 12345;
        incomplete(List.of(z, mismatch));
        requestedUser = 0;
        result = List.of(mismatch);
        assert read().equals("b.app\n");
        mismatch.applicationInfo.uid = -1; // Java truncates -1 / 100000 to user 0.
        incomplete(List.of(mismatch));
        requestedUser = 10;
        result = valid;
        fail = true;
        try { throw new AssertionError("PM failure accepted: " + read()); }
        catch (SecurityException expected) {}
        fail = false;
        assert snapshots == 0;
        assert runCommand(new String[]{CMD,"10","pkgName","all","--refresh"}).equals("y.app\na.app\nz.app\n");
        assert runCommand(new String[]{CMD,"10","pkgName","user"}).equals("a.app\nz.app\n");
        reject(CMD,"10",SET,"all");
        reject(CMD,"10",SET,"system","refresh");
        reject(CMD,"10",SET,"","refresh");
        reject(CMD,"10",SET,"all","refresh","extra");
        reject(CMD,"10",SET,"all","--refresh");
        for (String user : new String[]{null, "", "-1", "+10", " 10", "bad", "000010", "999999999999"})
            reject(CMD,user,SET,"all","refresh");
        rejectRender(-1, "all", true);
        rejectRender(10, "user", true);
        rejectRender(10, "all", false);
        assert snapshots == 2;
    }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            java = Path(tmp) / "Check.java"
            java.write_text(fixture, encoding="utf8")
            subprocess.run(["java", "-ea", "-Dfile.encoding=UTF-8", java], check=True, timeout=20)

    def test_only_restore_requests_badges(self):
        src = (ROOT / "rust/src/storage/prescan_ops.rs").read_text("utf8")
        start = src.index("let mut request", src.index("fn selector_inventory("))
        route = src[start:src.index("let Ok(reply)", start)]
        fixture = """
fn request(mode: &str, base: &str) -> String {
""" + route.replace("list_session::picker_refresh()", "base.to_owned()") + """
    request
}
fn main() {
    for base in ["picker", "picker-active"] {
        assert_eq!(request("restore", base), format!("{base}-badges"));
        for mode in ["backup", "restore-other", ""] {
            assert_eq!(request(mode, base), base);
        }
    }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "check.exe"
            subprocess.run(["rustc", "--edition=2021", "-", "-o", exe], input=fixture.encode(),
                           check=True, timeout=30)
            subprocess.run([exe], check=True, timeout=10)

    def test_picker_badges_keep_inventory_without_label_queries(self):
        dex = ROOT / "dex/app/src/main/java/com/xayah/dex"
        src = (dex / "AppInventoryUtil.java").read_text("utf8")

        def method(name):
            start = src.index(name)
            return src[start:src.index("\n    }", start) + 6]

        def section(start, end):
            return src[src.index(start):src.index(end, src.index(start))]

        # Keep both snapshot paths, the item conversion and the full wire formatter.
        fixture = r"""
package com.xayah.dex;
import java.util.*;
import java.util.regex.Pattern;
import java.text.*;
class Check {
""" + "\n".join(line for line in src.splitlines() if "static final Pattern " in line) + "\n" + (
            method("static synchronized String runGetlistCommand(")
            + method("private static List<Item> snapshot(") + method("static void sortByLabel(")
            + section("private static List<Item> selectionItems(", "private static boolean matchesFilter(")
            + section("private static String removeSpaces(", "static XposedModuleScanner.Facts xposedFacts(")
            + method("private static int parseInt(") + method("private static Set<String> parsePackageSet(")
            + method("private static final class ImeInfo") + method("static final class HomeInfo")
            + section("static final class Item {", "JsonObject toJson()")
        ) + r"""
    }
    static final Map<String,List<Item>> CACHE = new HashMap<>();
    static final List<PackageInfo> packages = new ArrayList<>();
    static final java.util.concurrent.atomic.AtomicInteger labels = new java.util.concurrent.atomic.AtomicInteger();
    static class Context {}
    static class HiddenApiHelper { static Context getContext() { return null; } }
    static class AppLocale { static Locale label() { return Locale.US; } }
    static class android { static class os { static class SystemClock {
        static void sleep(long ms) { throw new AssertionError(); }
    }}}
    static class ApplicationInfo {
        static final int FLAG_SYSTEM = 1, FLAG_UPDATED_SYSTEM_APP = 2;
        int flags = FLAG_SYSTEM, uid, labelRes;
        String name, sourceDir, publicSourceDir, nonLocalizedLabel;
        String[] splitSourceDirs;
        boolean enabled = true;
    }
    static class PackageInfo {
        String packageName, versionName;
        long firstInstallTime = 42;
        ApplicationInfo applicationInfo = new ApplicationInfo();
        PackageInfo(String pkg) {
            packageName = applicationInfo.name = pkg;
            if (pkg.equals("a.user")) applicationInfo.flags = 0;
        }
    }
    static class PackageManager {
        static final int GET_META_DATA = 1;
        PackageManager getResourcesForApplication(ApplicationInfo app) { throw new AssertionError(); }
        String getText(int id) { throw new AssertionError(); }
        String getInstallerPackageName(String pkg) { throw new AssertionError(); }
    }
    static class PackageManagerUtil {
        static PackageManager getPackageManager(Context ctx, Locale locale) { return new PackageManager(); }
        static String label(PackageManager pm, ApplicationInfo app) {
            labels.incrementAndGet();
            return "Name_" + app.name;
        }
    }
    static List<PackageInfo> installedPackages(PackageManager pm, int user, int flags) {
        assert user == 10 && flags == PackageManager.GET_META_DATA;
        return packages;
    }
    static String negativeApks(List<PackageInfo> pkgs) { return ""; }
    static long longVersionCode(PackageInfo pkg) { return 1; }
    static XposedModuleScanner.Facts xposedFacts(ApplicationInfo app, boolean absent) {
        XposedModuleScanner.Facts f = new XposedModuleScanner.Facts();
        f.apkScanned = 1;
        f.module = f.legacyMetadata = app.name.equals("a.module");
        return f;
    }
    static class XposedRuntimeFactsUtil {
        static class Facts { String toTsv() { return "ok"; } }
        static Facts inspect(int user) { return new Facts(); }
    }
    static HomeInfo defaultHomeInfo(int user) { HomeInfo h = new HomeInfo(); h.packageName = "a.home"; return h; }
    static ImeInfo defaultImeInfo(int user) { ImeInfo i = new ImeInfo(); i.packageName = "a.ime"; return i; }
    static class AudioPlaybackGuard {
        static Set<String> pickerPlaying(int user) { return Set.of("a.user"); }
    }
    static class AppStateEngine {
        static Set<String> pickerActivePackages(int user) { return Set.of("a.user", "a.home"); }
    }
    static List<String> rows(String mode, boolean picker, boolean active, boolean badges) throws Exception {
        labels.set(0);
        String raw = runGetlistCommand(new String[]{"appInventoryGetlist", "10", "a.target", mode});
        assert labels.get() == (badges ? 0 : 5) && CACHE.isEmpty() : mode;
        assert raw.contains("#META\tdefaultHome\ta.home\t") && raw.contains("#META\tdefaultIme\ta.ime\t");
        assert raw.contains("#META\txposedModule\ta.module\t") && raw.contains("#META\tinstalled\ta.hidden\n");
        assert raw.contains("#META\tinventoryEnd\t10\t" + packages.size() + "\t5\n");
        assert raw.contains((badges ? "\na.user" : "\nName_a.user") + " a.user user\n");
        assert raw.lines().filter(s -> s.startsWith("#META\tpicker\t")).count() == (picker ? packages.size() : 0);
        if (picker) {
            assert raw.contains("#META\tpicker\ta.user\t42\tplaying\n");
            assert raw.contains("#META\tpicker\ta.home\t42\t" + (active ? "running" : "-") + "\n");
        }
        // Restore consumes these rows by package. Ignore only display labels and sort order.
        return raw.lines().map(s -> s.startsWith("#META\t") ? s : s.substring(s.indexOf(' '))).sorted().toList();
    }
    public static void main(String[] args) throws Exception {
        for (String name : List.of("a.user","a.home","a.ime","a.module","a.target","a.hidden"))
            packages.add(new PackageInfo(name));
        for (int size : new int[]{6, 32}) {
            while (packages.size() < size) packages.add(new PackageInfo("sys.app" + packages.size()));
            for (String mode : List.of("picker", "picker-active")) {
                boolean active = mode.equals("picker-active");
                assert rows(mode,true,active,false).equals(rows(mode+"-badges",true,active,true));
            }
            for (String mode : List.of("unknown-badges", "picker-active-badges-extra"))
                assert rows(mode,false,false,false).equals(rows("refresh",false,false,false));
        }
    }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            java = Path(tmp) / "Check.java"
            java.write_text(fixture, encoding="utf8")
            subprocess.run(["javac", "-encoding", "UTF-8", "-d", tmp, java, dex / "AppLabelResolver.java",
                            dex / "XposedModuleScanner.java"], check=True, timeout=30)
            subprocess.run(["java", "-ea", "-cp", tmp, "com.xayah.dex.Check"], check=True, timeout=20)

    def test_inventory_scan_exit_and_interrupt(self):
        src = (ROOT / "dex/app/src/main/java/com/xayah/dex/AppInventoryUtil.java").read_text("utf8")
        i = src.index("private static boolean scanSucceeded(")
        fixture = """
import java.util.concurrent.*;
class Check {
    interface Process { int waitFor() throws InterruptedException; }
""" + src[i:src.index("\n    }", i) + 6] + """
    public static void main(String[] args) throws Exception {
        assert scanSucceeded(() -> 0);
        assert !scanSucceeded(() -> 7);
        assert !scanSucceeded(() -> { throw new IllegalStateException("wait failed"); });
        Thread caller = Thread.currentThread();
        CountDownLatch cancelled = new CountDownLatch(1);
        try {
            scanSucceeded(() -> {
                assert Thread.currentThread() != caller && Thread.currentThread().isDaemon();
                caller.interrupt();
                try { new CountDownLatch(1).await(); return 0; }
                catch (InterruptedException stopped) { cancelled.countDown(); throw stopped; }
            });
            throw new AssertionError("caller interrupt lost");
        } catch (InterruptedException expected) {
            assert cancelled.await(2, TimeUnit.SECONDS) : "child waiter left blocked";
        }
    }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            java = Path(tmp) / "Check.java"
            java.write_text(fixture, encoding="utf8")
            subprocess.run(["java", "-ea", "-Dfile.encoding=UTF-8", java], check=True, timeout=20)
