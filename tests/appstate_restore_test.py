"""Run production restore decisions against an isolated Binder/shell double."""
import os
import pathlib
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
DEX = ROOT / "dex/app/src/main/java/com/xayah/dex"


def method(src, name):
    start = src.index(name)
    start = src.rindex("\n", 0, start)
    return src[start:src.index("\n    }", start) + 6]


class RestoreTest(unittest.TestCase):
    def test_dex_rust_summary_contract(self):
        dex = (DEX / "BatchResultFiles.java").read_text(encoding="utf8")
        rust = (ROOT / "rust/src/android/clean_batch.rs").read_text(encoding="utf8")
        fixture = rust.split("fn dex_wire_fixture()", 1)[1].split("SBRESULT", 1)[1].split('"', 1)[0]
        expected = ("SBRESULT" + fixture).encode().decode("unicode_escape").encode()
        code = """class Wire {
            String kind="verify";
            int total=10, ok=1, vendor=2, warn=3, failed=4, restored=5, same=6, ssaidFailed=7, checked=8;
            public static void main(String[] args) { System.out.print(new Wire().summary(1)); }
        """ + method(dex, "String summary(int code)") + "}"
        with tempfile.TemporaryDirectory() as folder:
            path = pathlib.Path(folder) / "Wire.java"
            path.write_text(code, encoding="utf8")
            self.assertEqual(subprocess.check_output(["java", str(path)]), expected)

    def test_legacy_wifi_ip_preflight(self):
        src = (DEX / "NetworkUtil.java").read_text(encoding="utf8")
        facts = (DEX / "DeviceFactsUtil.java").read_text(encoding="utf8")
        build = (ROOT / "dex/app/build.gradle.kts").read_text(encoding="utf8")
        version = build.split('com.google.code.gson:gson:')[1].split('"')[0]
        jar = ROOT / "dex/third_party/maven/com/google/code/gson/gson" / version / f"gson-{version}.jar"
        code = """
import java.util.*;
import com.google.gson.*;
class LegacyIp {
    static class Build { static class VERSION { static int SDK_INT=28; } }
    static class WifiConfiguration {
        static class KeyMgmt {static int WPA_PSK=1;}
        String SSID="lab", FQDN, preSharedKey="0123456789";
        BitSet allowedKeyManagement=new BitSet();
        static class Ip { String ipAssignment="DHCP", proxySettings="NONE"; }
        Ip mIpConfiguration=new Ip();
        WifiConfiguration() { allowedKeyManagement.set(1); }
    }
    static class WifiRecord {
        WifiConfiguration network;
        JsonArray keyManagementNames;
    }
    static Gson wifiGson() {return new Gson();}
""" + method(src, "boolean plainPsk(") + method(src, "boolean useLegacyDefault(") + method(src, "boolean verifiableIp(") + method(src, "String prepareSecurity(") + method(facts, "String join(") + """
""" + method(src, "void legacyPskDefaults(") + """
    static boolean equivalent(String before,String after) {
        JsonObject a=JsonParser.parseString(before).getAsJsonObject();
        JsonObject b=JsonParser.parseString(after).getAsJsonObject();
        legacyPskDefaults(a,b);
        return a.equals(b);
    }
    static boolean admitted(String json) {
        WifiRecord r=new WifiRecord();
        JsonObject row=JsonParser.parseString(json).getAsJsonObject();
        if(useLegacyDefault(row)) row.remove("mIpConfiguration");
        r.network=wifiGson().fromJson(row,WifiConfiguration.class);
        return prepareSecurity(r,new String[]{"NONE","WPA_PSK"},false)==null;
    }
    public static void main(String[] args) {
        String ip="{'mIpConfiguration':{'ipAssignment':'UNASSIGNED','proxySettings':'UNASSIGNED'},'allowedGroupMgmtCiphers':[],'allowedSuiteBCiphers':[]}";
        String observed="{'mIpConfiguration':{'ipAssignment':'DHCP','proxySettings':'NONE'},'allowedGroupMgmtCiphers':[1],'allowedSuiteBCiphers':[1]}";
        assert equivalent(ip,observed);
        assert !equivalent(ip,observed.replace("DHCP","STATIC"));
        assert !equivalent(ip,observed.replace("NONE","PAC"));
        assert !equivalent(ip,observed.replace("[1]","[0,1]"));
        assert !equivalent(ip,observed.replace("DHCP','proxySettings","DHCP','other':1,'proxySettings"));
        assert !equivalent(ip.replace("[]","[0,1]"),observed);
        assert admitted("{}");
        assert admitted("{'mIpConfiguration':null}");
        assert !admitted("{'mIpConfiguration':{'ipAssignment':null,'proxySettings':null}}");
        assert admitted("{'mIpConfiguration':{'ipAssignment':'DHCP','proxySettings':'NONE'}}");
        assert join(null).isEmpty();
        assert join(new String[]{null,"arm64-v8a","",null,"armeabi-v7a"}).equals("arm64-v8a,armeabi-v7a");
    }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "LegacyIp.java"
            path.write_text(code, encoding="utf8")
            subprocess.run(["javac", "-proc:none", "-cp", str(jar), str(path)], check=True)
            subprocess.run(["java", "-ea", "-cp", tmp + os.pathsep + str(jar), "LegacyIp"], check=True)
        restore = src[src.index("private static String restoreCore("):]
        before_add = restore[:restore.index("wifiManager.addNetwork(network)")]
        self.assertIn("prepareSecurity(record, known, supportsSae)", before_add)
        self.assertIn("record.defaultIp || !verifiableIp(prior)", before_add)
        self.assertIn("!samePsk(network, after)", restore)

    def test_legacy_wifi_identity(self):
        src = (DEX / "NetworkUtil.java").read_text(encoding="utf8")
        code = """
import java.util.*;
class Legacy {
    static class WifiConfiguration {
        static class KeyMgmt {static int WPA_PSK=1;}
        static class AuthAlgorithm {static int OPEN=0;}
        String SSID="lab", FQDN, preSharedKey;
        BitSet allowedKeyManagement=new BitSet();
    }
""" + method(src, "boolean plainPsk(") + method(src, "boolean defaultAuth(") + method(src, "WifiConfiguration existingPsk(") + """
    public static void main(String[] args) {
        WifiConfiguration x=new WifiConfiguration();
        x.allowedKeyManagement.set(1);
        assert !plainPsk(x);
        x.preSharedKey="*"; assert !plainPsk(x);
        x.preSharedKey="0123456789"; assert plainPsk(x);
        x.allowedKeyManagement.set(8); assert !plainPsk(x);
        x.allowedKeyManagement.clear(8);
        BitSet auth=new BitSet(); assert defaultAuth(auth);
        auth.set(0); assert defaultAuth(auth);
        auth.set(1); assert !defaultAuth(auth);
        WifiConfiguration alt=new WifiConfiguration();
        alt.allowedKeyManagement.set(8);
        assert existingPsk(List.of(alt,x),x)==x;
        assert existingPsk(List.of(alt),x)==null;
        try { existingPsk(List.of(x,x),x); throw new AssertionError(); }
        catch (IllegalStateException expected) {}
    }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "Legacy.java"
            path.write_text(code, encoding="utf8")
            subprocess.run(["javac", str(path)], check=True)
            subprocess.run(["java", "-ea", "-cp", tmp, "Legacy"], check=True)

    def test_idle_and_modes(self):
        src = (DEX / "AppStateEngine.java").read_text(encoding="utf8")
        with tempfile.TemporaryDirectory() as tmp:
            code = r"""
import java.util.*;
class Check {
    enum IdleResult { SAME, MATCHED, UNKNOWN, MISMATCH }
    static int reads,writes,commands,rc;
    static boolean live,fail,ignore,reject,unknown;
    static class HiddenApiServices {
        static Object deviceIdle(){return new Object();}
    }
    static class HiddenApiReflection {
        static class Call {
            String op;
            Call(String name, String pkg){op=name;}
        }
        static Object callRequired(Object o, Call call) throws Exception {
            if(fail) throw new NoSuchMethodException();
            writes++;
            if(reject) return false;
            if(!ignore) live=call.op.startsWith("add");
            return true;
        }
    }
    static int runShellCommand(String... args){commands++; return rc;}
    static Set<String> getDeviceIdleWhitelist(){
        if(++reads>1 && unknown) return null;
        return live?Collections.singleton("org.test"):Collections.emptySet();
    }
    static class JsonElement {
        String value;
        JsonElement(String v){value=v;}
        boolean isJsonNull(){return value==null;}
        boolean isJsonPrimitive(){return !isJsonNull();}
        JsonElement getAsJsonPrimitive(){return this;}
        boolean isNumber(){return !value.startsWith("s");}
        String getAsString(){return value;}
    }
    static class JsonObject extends HashMap<String,JsonElement>{}
    static String stringMember(JsonObject o,String key){return o.containsKey(key)?o.get(key).value:"";}
    static Integer nullableIntMember(JsonObject o,String key){return (int)Double.parseDouble(stringMember(o,key));}
""" + src[src.index("    private static final java.util.regex.Pattern IDLE_PACKAGE"):
          src.index("    private static Set<String> getDeviceIdleWhitelist()")] + "".join(
                method(src, name) for name in [
                    "IdleResult setDeviceIdleWhitelist(", "boolean recordedModes(",
                    "boolean optionalMode(", "boolean validMode(", "boolean askValue(",
                    "boolean packageAsk(", "boolean foreignOpName(", "boolean isCanonicalMiuiOp("]) + r"""
    public static void main(String[] args) throws Exception {
        String rows="system-excidle,org.a,9\r\nsystem,android,1000\nuser,org.b,12345\nuser,org.b,12345\n";
        assert parseDeviceIdleWhitelist(rows).equals(Set.of("android","org.b"));
        assert parseDeviceIdleWhitelist(rows+"system,org.a,9\n").size()==3;
        assert parseDeviceIdleWhitelist("system-excidle,org.a,9\n").isEmpty();
        for(String id:new String[]{"0","99999","1010034","2147483646"})
            assert parseDeviceIdleWhitelist("user,org.a,"+id+"\n").contains("org.a");
        for(String id:new String[]{"2147483647","2147483648","99999999999","-1","+2","1x"})
            assert parseDeviceIdleWhitelist("user,org.a,"+id+"\n")==null;
        for(String s:new String[]{"","unknown,a,1\n","system,android,1","user,a,\n",rows+"garbage\n"})
            assert parseDeviceIdleWhitelist(s)==null;
        String p="org.test";
        try{setDeviceIdleWhitelist("org.te st",true);throw new AssertionError();}
        catch(IllegalArgumentException expected){}
        assert reads==0;
        assert setDeviceIdleWhitelist(p,false)==IdleResult.SAME && reads==1 && writes==0;
        reads=0;
        assert setDeviceIdleWhitelist(p,true)==IdleResult.MATCHED && reads==2 && writes==1;
        ignore=true;
        assert setDeviceIdleWhitelist(p,false)==IdleResult.MISMATCH && writes==2;
        unknown=true;reads=0;
        assert setDeviceIdleWhitelist(p,false)==IdleResult.UNKNOWN && reads==2 && writes==3;
        unknown=false;reject=true;
        try{setDeviceIdleWhitelist(p,false);throw new AssertionError();}
        catch(IllegalStateException expected){}
        assert writes==4 && commands==0;
        fail=true;
        assert setDeviceIdleWhitelist(p,false)==IdleResult.MISMATCH && commands==1;
        rc=124;
        assert setDeviceIdleWhitelist(p,false)==IdleResult.UNKNOWN && commands==2;
        assert foreignOpName("vendor:10017") && foreignOpName("OEM:location");
        assert !foreignOpName("MIUI:10017") && !foreignOpName("android:camera");
        JsonObject ext=new JsonObject();
        ext.put("op",new JsonElement("10017"));
        assert isCanonicalMiuiOp(ext,"MIUI:10017");
        assert !isCanonicalMiuiOp(ext,"MIUI:10018") && !isCanonicalMiuiOp(ext,"other:10017");
        ext.put("op",new JsonElement("10017.5"));
        assert !isCanonicalMiuiOp(ext,"MIUI:10017");
        ext.put("mode",new JsonElement("5"));ext.put("packageMode",new JsonElement("5"));
        assert !packageAsk(ext);
        ext.put("scope",new JsonElement("package"));
        ext.put("uidMode",new JsonElement("0"));
        assert packageAsk(ext) && !recordedModes(ext,"mode");
        for(String field:new String[]{"mode","packageMode","uidMode","appOpStoredMode","appOpRestoreMode"}){
            JsonElement original=ext.get(field);
            for(String bad:new String[]{"-1","5.0","6","s5","99"}){
                ext.put(field,new JsonElement(bad));assert !packageAsk(ext);
            }
            ext.put(field,original);
        }
        ext.put("uidMode",new JsonElement("5"));assert !packageAsk(ext);
        for(String key:new String[]{"mode","appOpMode"}){
            JsonObject row=new JsonObject();
            assert !recordedModes(row,key);
            for(String scope:new String[]{"uidMode","packageMode"}){
                for(int m=0;m<5;m++){
                    row.put(key,new JsonElement(""+m));row.put(scope,new JsonElement(""+m));
                    assert recordedModes(row,key);
                }
                for(String bad:new String[]{"5","-1","99","0.1","s0"}){
                    row.put(scope,new JsonElement(bad));assert !recordedModes(row,key);
                }
                row.put(scope,new JsonElement(null));assert recordedModes(row,key);
            }
        }
    }
}
"""
            path = pathlib.Path(tmp) / "Check.java"
            path.write_text(code, encoding="utf8")
            subprocess.run(["javac", "-encoding", "UTF-8", str(path)], check=True)
            subprocess.run(["java", "-ea", "-cp", tmp, "Check"], check=True)

    def test_permission_flags_if_needed(self):
        src = (DEX / "AppStateEngine.java").read_text(encoding="utf8")
        restore = method(src, "JsonObject restorePackageState(")
        start = restore.index("int matchedGrantFlags")
        end = restore.index("if (op != AppOpsManagerHidden.OP_NONE)", start)
        code = """
import com.google.gson.*;
class PermissionWrites {
    static class PackageManagerHidden {
        boolean live, ignore;
        int flags, changes, reads;
        int getPermissionFlags(String name, String pkg, UserHandle user) { return flags; }
        void grantRuntimePermission(String pkg, String name, UserHandle user) { changes++; if (!ignore) live = true; }
        void revokeRuntimePermission(String pkg, String name, UserHandle user) { changes++; if (!ignore) live = false; }
    }
    static class UserHandle {}
    static final PackageManagerHidden PM = new PackageManagerHidden();
    static final UserHandle USER = new UserHandle();
    static final int MASK = 0x43;
    static final Exception FAILURE = new Exception("update rejected");
    static class PermissionCompat {
        static int writes, value;
        static boolean fail;
        static void updatePermissionFlags(PackageManagerHidden pm, String pkg, String name,
                                          int mask, int flags, int userId, UserHandle user) throws Exception {
            assert pm == PM && pkg.equals("org.test") && name.equals("android.permission.CAMERA");
            assert mask == MASK && userId == 10 && user == USER;
            writes++;
            value = flags;
            if (fail) throw FAILURE;
        }
    }
    enum ResultCode { PARTIAL, PERMISSION_DENIED, BAD_REQUEST, UNSUPPORTED }
    static class Report {
        int partial;
        void note(Object... args) { partial++; }
        void success(Object... args) {}
        void failure(String key, String name, Throwable e) { throw new AssertionError(e); }
    }
    static boolean permissionGrantedNow(PackageManagerHidden pm, String pkg, String name, int user) {
        pm.reads++;
        return pm.live;
    }
    static boolean isPolicyFixedPermission(int flags) { return (flags & 4) != 0; }
    static boolean isNonRestorablePermissionFlags(String name, int flags) { return false; }
    static boolean recordedBoolean(JsonElement e) { return e.getAsJsonPrimitive().isBoolean(); }
    static int intMember(JsonObject row, String key, int fallback) { return row.get(key).getAsInt(); }
    static ResultCode classifyThrowable(Throwable t) { return ResultCode.PARTIAL; }
    static String failureMessage(Throwable e) { return e.getMessage(); }
""" + method(src, "void updatePermissionFlagsIfNeeded(") + """
    static void replay(int test) {
        boolean before = (test & 1) != 0, wanted = (test & 2) != 0;
        boolean ignored = (test & 4) != 0, fixed = (test & 8) != 0;
        boolean runtime = true, development = false, changeableGrant = true, specialAccessOp = false;
        String packageName = "org.test", name = "android.permission.CAMERA";
        int permissionMask = MASK, userId = 10;
        UserHandle user = USER;
        PackageManagerHidden pmHidden = PM;
        PM.live = before;
        PM.flags = fixed ? 5 : 1;
        PM.ignore = ignored;
        PM.reads = PM.changes = PermissionCompat.writes = 0;
        Report report = new Report();
        JsonObject permission = new JsonObject();
        permission.addProperty("granted", wanted);
        permission.addProperty("flags", 1);
        // Run the production grant and flags branches for one permission.
        do {
""" + restore[start:end] + """
        } while (false);
        boolean changed = before != wanted && !fixed;
        assert PM.changes == (changed ? 1 : 0);
        assert PM.reads == (changed ? 2 : 1);
        assert PermissionCompat.writes == (changed && !ignored ? 1 : 0);
        assert report.partial == (before != wanted && (fixed || ignored) ? 1 : 0);
    }
    static void apply(int flags, int matched) throws Exception {
        updatePermissionFlagsIfNeeded(PM, "org.test", "android.permission.CAMERA",
                                      MASK, flags, 10, USER, matched);
    }
    static void check(int flags, int matched, int expectedWrites) throws Exception {
        PermissionCompat.writes = 0;
        apply(flags, matched);
        assert PermissionCompat.writes == expectedWrites;
        if (expectedWrites != 0) assert PermissionCompat.value == (flags & MASK);
    }
    public static void main(String[] args) throws Exception {
        for (int test = 0; test < 16; test++) replay(test);
        check(0, 0, 0);
        check(0x41, 0x41, 0);
        check(0x81, 0x101, 0); // Differences outside the restorable mask.
        check(0x83, 0x81, 1);
        check(0x81, 0xC1, 1);
        // Missing evidence and a grant/revoke both invalidate pre-change flags.
        check(0, -1, 1);
        check(MASK, -1, 1); // Masking the sentinel first would falsely match.
        PermissionCompat.fail = true;
        PermissionCompat.writes = 0;
        try { apply(1, 0); throw new AssertionError("swallowed write failure"); }
        catch (Exception e) { assert e == FAILURE; }
        assert PermissionCompat.writes == 1;
    }
}
"""
        version = (ROOT / "dex/gradle/libs.versions.toml").read_text().split('gson = "')[1].split('"')[0]
        jar = next((ROOT / "dex/third_party/maven").rglob(f"gson-{version}.jar"))
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "PermissionWrites.java"
            path.write_text(code, encoding="utf8")
            subprocess.run(["javac", "-encoding", "UTF-8", "-cp", str(jar), str(path)], check=True)
            subprocess.run(["java", "-ea", "-cp", tmp + os.pathsep + str(jar), "PermissionWrites"], check=True)

    def test_appops_ambiguous_write_is_never_replayed(self):
        src = (DEX / "compat/AppOpsCompat.java").read_text(encoding="utf8")
        reflection = (DEX / "compat/HiddenApiReflection.java").read_text(encoding="utf8")
        code = """
package com.xayah.dex.compat;
import java.util.List;
class CompatDebug { static void throwable(String operation, Throwable error) {} }
class NoReplay {
    static class AppOpsManagerHidden {
        int numeric, string, reads;
        static class PackageOps { List<OpEntry> getOps() { return null; } }
        static class OpEntry { int getOp() { return 26; } int getMode() { return 3; } }
        public int getUidMode(int op, int uid) throws android.os.RemoteException {
            throw new android.os.RemoteException();
        }
        public int getUidMode(String op, int uid) { reads++; return 0; }
        List<PackageOps> getOpsForPackage(int uid, String pkg, int[] ops) throws android.os.RemoteException {
            throw new android.os.RemoteException();
        }
        static String opToPublicName(int op) { return "android:camera"; }
        public void setUidMode(String key, int uid, int mode) { string++; }
    }
    static class Both extends AppOpsManagerHidden {
        Exception failure;
        public void setUidMode(int op, int uid, int mode) throws Exception {
            numeric++;
            if (failure != null) throw failure;
        }
    }
    static Integer tryGetDefaultMode(int op) { throw new AssertionError("default on dead service"); }
""" + "".join(method(src, name) for name in [
            "interface OpNameResolver {", "void setUidMode(", "void throwIfRemoteFailure(",
            "boolean isBrokenFilteredUidQuery(", "Integer tryGetUidModeRaw(",
            "private static Integer tryGetPackageModeRaw("]) + """
    public static void main(String[] args) throws Exception {
        AppOpsManagerHidden legacy = new AppOpsManagerHidden();
        setUidMode(legacy, 26, 10120, 1, null);
        assert legacy.string == 1 && legacy.numeric == 0;
        try {
            tryGetUidModeRaw(legacy, 26, 10120, null);
            throw new AssertionError("reused failed service");
        } catch (IllegalStateException expected) {
            assert expected.getCause() instanceof java.lang.reflect.InvocationTargetException;
        }
        assert legacy.reads == 0;
        try {
            tryGetPackageModeRaw(legacy, 26, 10120, "org.test", false, 3);
            throw new AssertionError("inferred a default on dead service");
        } catch (IllegalStateException expected) {
            assert expected.getCause() instanceof android.os.RemoteException;
        }
        Both both = new Both();
        setUidMode(both, 26, 10120, 1, null);
        assert both.numeric == 1 && both.string == 0;
        for (Exception failure : new Exception[]{new java.io.IOException("reply lost"),
                new android.os.RemoteException(), new SecurityException("denied"), new NoSuchMethodException("thrown inside method")}) {
            Both uncertain = new Both();
            uncertain.failure = failure;
            try {
                setUidMode(uncertain, 26, 10120, 1, null);
                throw new AssertionError("write failure hidden, numeric=" + uncertain.numeric
                        + " fallback=" + uncertain.string);
            } catch (java.lang.reflect.InvocationTargetException expected) {
                assert expected.getCause() == failure;
            }
            assert uncertain.numeric == 1 && uncertain.string == 0;
        }
    }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            base = pathlib.Path(tmp)
            target = base / "NoReplay.java"
            helper = base / "HiddenApiReflection.java"
            target.write_text(code, encoding="utf8")
            helper.write_text(reflection, encoding="utf8")
            stub = base / "RemoteException.java"
            stub.write_text("package android.os; public class RemoteException extends Exception {}", encoding="utf8")
            subprocess.run(["javac", "-encoding", "UTF-8", "-d", tmp, str(stub), str(helper), str(target)],
                           check=True)
            subprocess.run(["java", "-ea", "-cp", tmp, "com.xayah.dex.compat.NoReplay"], check=True)


    def test_appop_modes_if_needed(self):
        src = (DEX / "compat/AppOpsCompat.java").read_text(encoding="utf8")
        code = """
class ModeWrites {
    static final int OP = 26, UID = 1012345;
    static final String PKG = "org.test";
    static final OpNameResolver RESOLVER = op -> "android:camera";
    static class AppOpsManagerHidden {
        Integer pkgMode, uidMode;
        int pkgReads, uidReads, pkgWrites, uidWrites;
        void setMode(int op, int uid, String pkg, int mode) {
            assert op == OP && uid == UID && pkg.equals(PKG) && mode == 3;
            pkgWrites++;
        }
    }
    static Integer tryGetPackageModeRaw(AppOpsManagerHidden ops, int op, int uid, String pkg) {
        assert op == OP && uid == UID && pkg.equals(PKG);
        ops.pkgReads++;
        return ops.pkgMode;
    }
    static Integer tryGetUidModeRaw(AppOpsManagerHidden ops, int op, int uid, OpNameResolver resolver) {
        assert op == OP && uid == UID && resolver == RESOLVER;
        ops.uidReads++;
        return ops.uidMode;
    }
    static void setUidMode(AppOpsManagerHidden ops, int op, int uid, int mode, OpNameResolver resolver) {
        assert op == OP && uid == UID && mode == 0 && resolver == RESOLVER;
        ops.uidWrites++;
    }
""" + "".join(method(src, name) for name in [
            "interface OpNameResolver {", "void setPackageModeIfNeeded(", "void setUidModeIfNeeded("]) + """
    public static void main(String[] args) throws Exception {
        // A failed raw query is not evidence of a package or UID default.
        for (Integer pkg : new Integer[]{3, 0, null}) {
            for (Integer uid : new Integer[]{0, 3, null}) {
                AppOpsManagerHidden ops = new AppOpsManagerHidden();
                ops.pkgMode = pkg;
                ops.uidMode = uid;
                setPackageModeIfNeeded(ops, OP, UID, PKG, 3);
                setUidModeIfNeeded(ops, OP, UID, 0, RESOLVER);
                assert ops.pkgReads == 1 && ops.uidReads == 1;
                assert ops.pkgWrites == (Integer.valueOf(3).equals(pkg) ? 0 : 1);
                assert ops.uidWrites == (Integer.valueOf(0).equals(uid) ? 0 : 1);
            }
        }
    }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "ModeWrites.java"
            path.write_text(code, encoding="utf8")
            subprocess.run(["javac", "-encoding", "UTF-8", str(path)], check=True)
            subprocess.run(["java", "-ea", "-cp", tmp, "ModeWrites"], check=True)

    def test_snapshot_reads_flags_only_for_retained_permissions(self):
        src = (DEX / "AppStateEngine.java").read_text(encoding="utf8")
        code = """
import com.google.gson.*;
import java.util.*;
class PermissionRows {
    static class UserHandle {}
    static class PackageManager {}
    static class PackageInfo {
        static final int REQUESTED_PERMISSION_GRANTED = 2;
        PackageInfo applicationInfo = this;
        int uid = 1012345;
        String packageName = "org.test";
        String[] requestedPermissions = {"install", "unknown", "special", "devSpecial",
            "runtimeSpecial", "development", "operation", "unknownOp", "runtimeError"};
        int[] requestedPermissionsFlags = {0, 0, 0, 0, 2, 0, 0, 0};
    }
    static class PermissionInfo {
        static final int PROTECTION_DANGEROUS = 1, PROTECTION_FLAG_DEVELOPMENT = 32;
    }
    static int[] permissionProtection(PackageManager pm, String name) {
        if (name.startsWith("unknown")) throw new IllegalArgumentException();
        return new int[]{name.startsWith("runtime") ? 1 : 0, name.startsWith("dev") ? 32 : 0};
    }
    static class PackageManagerHidden {
        final List<String> reads = new ArrayList<>();
        int getPermissionFlags(String name, String pkg, UserHandle user) {
            reads.add(name);
            if (name.equals("runtimeError")) throw new SecurityException("denied");
            return 7;
        }
    }
    static class AppOpsManagerHidden {
        static final int OP_NONE = -1;
        static int permissionToOpCode(String name) {
            if (name.equals("special") || name.endsWith("Special")) return 31;
            if (name.equals("operation")) return 26;
            if (name.equals("unknownOp")) return 27;
            return OP_NONE;
        }
    }
    static String failureMessage(Throwable e) { return e.getMessage(); }
    static void addJsonNull(JsonObject item, String key) { item.add(key, JsonNull.INSTANCE); }
    static String publicOpName(int op) { return "op" + op; }
    static void addScopedOpState(JsonObject item, AppOpsManagerHidden ops, int op, int uid,
                                 String pkg, String key) { item.addProperty(key, op); }
""" + method(src, "JsonArray collectPermissions(") + """
    public static void main(String[] args) {
        PackageManagerHidden pm = new PackageManagerHidden();
        Set<Integer> handled = new HashSet<>();
        Map<Integer,Integer> raw = new HashMap<>(Map.of(26, 0, 27, 1, 31, 2, 99, 3));
        JsonArray rows = collectPermissions(new PackageManager(), pm, new AppOpsManagerHidden(),
                new UserHandle(), new PackageInfo(), raw, handled, Set.of(31));
        List<String> expected = List.of("runtimeSpecial", "development", "operation", "unknownOp", "runtimeError");
        assert pm.reads.equals(expected) && rows.size() == expected.size();
        for (int i = 0; i < expected.size(); i++)
            assert rows.get(i).getAsJsonObject().get("name").getAsString().equals(expected.get(i));
        JsonObject special = rows.get(0).getAsJsonObject();
        assert special.get("granted").getAsBoolean() && special.get("flags").getAsInt() == 7;
        assert special.get("appOpManagedBy").getAsString().equals("specialAccess");
        assert special.get("appOp").getAsInt() == -1 && !special.has("appOpMode");
        assert rows.get(1).getAsJsonObject().get("development").getAsBoolean();
        assert rows.get(2).getAsJsonObject().get("appOpMode").getAsInt() == 26;
        assert rows.get(3).getAsJsonObject().get("appOpMode").getAsInt() == 27;
        assert handled.equals(Set.of(26, 27)) && raw.equals(Map.of(31, 2, 99, 3));
        JsonObject failed = rows.get(4).getAsJsonObject();
        assert failed.get("granted").isJsonNull() && !failed.has("flags");
        assert failed.get("flagsError").getAsString().equals("denied");
    }
}
"""
        version = (ROOT / "dex/gradle/libs.versions.toml").read_text().split('gson = "')[1].split('"')[0]
        jar = next((ROOT / "dex/third_party/maven").rglob(f"gson-{version}.jar"))
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "PermissionRows.java"
            path.write_text(code, encoding="utf8")
            subprocess.run(["javac", "-encoding", "UTF-8", "-cp", str(jar), str(path)], check=True)
            subprocess.run(["java", "-ea", "-cp", tmp + os.pathsep + str(jar), "PermissionRows"], check=True)

    def test_special_access_snapshot_and_verify(self):
        src = (DEX / "AppStateEngine.java").read_text(encoding="utf8")
        descriptors = src.index("    private static final class SpecialAccessDescriptor {")
        table = src[descriptors:src.index("\n    ));", descriptors) + 8]
        # Execute the snapshot caller's ownership loop too. Even filtered special
        # operations must stay out of otherAppOps, including pre-existing raw rows.
        start = src.index("            specialAccess = collectSpecialAccess(")
        collect = src[start:src.index("\n        } catch (Throwable e)", start)]
        code = """
import com.google.gson.*;
import java.util.*;
class SpecialRows {
    static class ActivityInfoHidden { static final int FLAG_SUPPORTS_PICTURE_IN_PICTURE = 8; }
    static class ActivityInfo { int flags; ActivityInfo(int flags) { this.flags = flags; } }
    static class ApplicationInfo { int uid = 1012345; }
    static class PackageInfo {
        String packageName = "org.test";
        ApplicationInfo applicationInfo = new ApplicationInfo();
        String[] requestedPermissions;
        ActivityInfo[] activities;
    }
    static class AppOpsManagerHidden {
        static final int OP_NONE = -1, MODE_ALLOWED = 0, MODE_ERRORED = 2, MODE_DEFAULT = 3, MODE_FOREGROUND = 4;
        final List<Integer> reads = new ArrayList<>();
        Integer mode;
    }
    enum ResultCode { OK, PARTIAL }
    static final String WINDOW = "SYSTEM_ALERT_WINDOW", PIP = "PICTURE_IN_PICTURE";
    static final String UNSUPPORTED = "SCHEDULE_EXACT_ALARM";
    static final int COVERED = 990, OTHER = 991;
""" + table + """
    static int resolveOp(String name) {
        for (int i = 0; i < SPECIAL_ACCESS.size(); i++) {
            SpecialAccessDescriptor d = SPECIAL_ACCESS.get(i);
            if (name.equals(d.publicName)) return d.key.equals(UNSUPPORTED) ? -1 : i + 100;
        }
        throw new AssertionError(name);
    }
    static String publicOpName(int op) { return "android:test_" + op; }
    static void addScopedOpState(JsonObject row, AppOpsManagerHidden ops, int op, int uid, String pkg, String key) {
        assert uid == 1012345 && pkg.equals("org.test") && key.equals("mode") && op >= 0;
        ops.reads.add(op);
        row.addProperty(key, ops.mode);
        row.addProperty("packageMode", 3);
        row.addProperty("uidMode", 3);
    }
    static void addMismatch(JsonArray out, String path, Object expected, Object actual, String message) {
        out.add(path);
    }
    static int savedOp(JsonObject row, String key) { return intMember(row, key, -1); }
    static boolean specialAccessUnavailable(String key, JsonObject row) { return false; }
    static boolean backgroundUsesFrameworkDefault(JsonObject row, int op) { throw new AssertionError(); }
    static boolean isPackageRestrictedSettingsDeny(JsonObject row, int op) { throw new AssertionError(); }
    static boolean installRequestUsesPackageMode(JsonObject row, int op) { throw new AssertionError(); }
    static class AppOpsCompat {
        static Integer tryGetDefaultMode(int op) { throw new AssertionError(); }
        static boolean legacyPackageModes() { throw new AssertionError(); }
    }
    static class AppOpModePolicy {
        static boolean scopedDefaultMatches(int e, int a, Integer... modes) { throw new AssertionError(); }
    }
""" + "".join(method(src, name) for name in [
            "JsonObject collectSpecialAccess(", "boolean isSpecialAccessRequested(",
            "Set<Integer> collectRequestedSpecialAccessOps(", "JsonArray collectOtherAppOps(",
            "void compareSpecialAccessState(", "void compareOpState(", "void compareEffectiveOpState(",
            "boolean isLegacySpecialAccessPackageFallback(", "boolean isEffectiveModeAdvisory(",
            "boolean legacyDefaultRow(", "boolean scopedDefaultEquivalent(", "void addEffectiveConstraint(",
            "boolean modeEquivalent(", "boolean nullableModeEquivalent(", "boolean equivalentAllowedMode(",
            "boolean allowedMode(", "JsonObject objectMember(", "boolean booleanMember(",
            "Integer nullableIntMember(", "int intMember(", "void addJsonNull("]) + """
    static JsonObject snapshot(PackageInfo packageInfo, JsonObject verifyExpected, Integer mode,
                               Set<String> expectedKeys, boolean partial) {
        AppOpsManagerHidden appOps = new AppOpsManagerHidden();
        appOps.mode = mode;
        JsonObject root = new JsonObject(), specialAccess;
        ResultCode code = ResultCode.OK;
        Set<Integer> handledOps = collectRequestedSpecialAccessOps(packageInfo);
        handledOps.add(COVERED);
""" + collect + """
        assert (code == ResultCode.PARTIAL) == partial;
        assert specialAccess.keySet().equals(expectedKeys) : specialAccess;
        Set<Integer> expectedHandled = new HashSet<>(Set.of(COVERED));
        List<Integer> expectedReads = new ArrayList<>();
        for (SpecialAccessDescriptor d : SPECIAL_ACCESS) {
            int op = resolveOp(d.publicName);
            if (op != -1) {
                expectedHandled.add(op);
                if (expectedKeys.contains(d.key)) expectedReads.add(op);
            }
            if (expectedKeys.contains(d.key)) {
                JsonObject row = specialAccess.getAsJsonObject(d.key);
                assert row.get("op").getAsInt() == op && row.get("supported").getAsBoolean() == (op != -1);
                assert row.get("publicName").getAsString().equals(d.publicName);
            }
        }
        assert appOps.reads.equals(expectedReads) : appOps.reads;
        assert handledOps.equals(expectedHandled) : handledOps;
        Map<Integer,Integer> raw = new HashMap<>();
        for (int op : expectedHandled) raw.put(op, 0);
        raw.put(OTHER, 1);
        JsonArray others = collectOtherAppOps(appOps, packageInfo, raw, handledOps);
        assert others.size() == 1 && others.get(0).getAsJsonObject().get("op").getAsInt() == OTHER;
        expectedReads.add(OTHER);
        assert appOps.reads.equals(expectedReads);
        return root;
    }
    static JsonObject row(JsonObject root, String key) {
        return root.getAsJsonObject("specialAccess").getAsJsonObject(key);
    }
    static void verify(JsonObject desired, JsonObject live, String... paths) {
        JsonArray mismatches = new JsonArray(), notes = new JsonArray(), unsupported = new JsonArray();
        compareSpecialAccessState(desired, live, mismatches, notes, unsupported);
        assert notes.size() == 0 && unsupported.size() == 0;
        assert mismatches.size() == paths.length : mismatches;
        for (int i = 0; i < paths.length; i++) assert mismatches.get(i).getAsString().equals(paths[i]);
    }
    public static void main(String[] args) {
        Set<String> all = new HashSet<>();
        for (SpecialAccessDescriptor d : SPECIAL_ACCESS) all.add(d.key);
        PackageInfo none = new PackageInfo(), window = new PackageInfo();
        window.requestedPermissions = new String[]{"android.permission.SYSTEM_ALERT_WINDOW"};
        JsonObject empty = snapshot(none, null, 0, all, false);
        for (String key : all) assert !row(empty, key).get("requested").getAsBoolean();
        assert row(empty, PIP).get("manifestPermission").isJsonNull();
        assert row(empty, UNSUPPORTED).get("scope").getAsString().equals("unsupported");
        verify(empty, snapshot(none, empty, 2, Set.of(), false));
        JsonObject sparse = new JsonObject();
        sparse.add("specialAccess", new JsonObject());
        snapshot(none, sparse, 0, Set.of(), false);

        JsonObject added = snapshot(window, empty, 2, Set.of(WINDOW), false);
        assert row(added, WINDOW).get("requested").getAsBoolean();
        verify(empty, added);
        JsonObject saved = snapshot(window, null, 0, all, false);
        JsonObject removed = snapshot(none, saved, 2, Set.of(WINDOW), false);
        assert !row(removed, WINDOW).get("requested").getAsBoolean();
        verify(saved, removed, "specialAccess.SYSTEM_ALERT_WINDOW.mode");
        verify(saved, snapshot(none, saved, 0, Set.of(WINDOW), false));
        verify(saved, snapshot(window, saved, 0, Set.of(WINDOW), false));
        verify(saved, snapshot(window, saved, 2, Set.of(WINDOW), false), "specialAccess.SYSTEM_ALERT_WINDOW.mode");
        snapshot(window, saved, null, Set.of(WINDOW), true);

        PackageInfo pip = new PackageInfo();
        pip.activities = new ActivityInfo[]{null, new ActivityInfo(0), new ActivityInfo(8)};
        pip.requestedPermissions = new String[]{"android.permission.SCHEDULE_EXACT_ALARM"};
        JsonObject mixed = snapshot(pip, saved, 2, Set.of(WINDOW, PIP, UNSUPPORTED), false);
        assert row(mixed, PIP).get("requested").getAsBoolean();
        assert row(mixed, UNSUPPORTED).get("requested").getAsBoolean();
        verify(saved, mixed, "specialAccess.SYSTEM_ALERT_WINDOW.mode");
    }
}
"""
        version = (ROOT / "dex/gradle/libs.versions.toml").read_text().split('gson = "')[1].split('"')[0]
        jar = next((ROOT / "dex/third_party/maven").rglob(f"gson-{version}.jar"))
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "SpecialRows.java"
            path.write_text(code, encoding="utf8")
            subprocess.run(["javac", "-encoding", "UTF-8", "-cp", str(jar), str(path)], check=True)
            subprocess.run(["java", "-ea", "-cp", tmp + os.pathsep + str(jar), "SpecialRows"], check=True)

    def test_fresh_ssaid(self):
        src = (DEX / "SsaidUtil.java").read_text(encoding="utf8")
        code = """
import java.util.*;
class Recovery {
""" + method(src, "String rollbackBaseline(") + """
    public static void main(String[] args) {
        assert rollbackBaseline(null, "desired").equals("desired");
        assert rollbackBaseline("prior", "desired").equals("prior");
    }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "Recovery.java"
            path.write_text(code, encoding="utf8")
            subprocess.run(["javac", str(path)], check=True)
            subprocess.run(["java", "-ea", "-cp", tmp, "Recovery"], check=True)
        self.assertIn("checkDefault && !matchesAndroidDefault(", src)
        self.assertIn("if (!checkDefault && current != null && !current.equals(claim.before))", src)

    def test_stale_socket(self):
        # Exercise the actual coordinator gate and transport fallback. Simulate
        # both a pre-send connect failure and a failure after the first write.
        guard = ROOT / 'rust/src/guard'
        service = (guard / 'coord_service.rs').read_text(encoding='utf8')
        client = (guard / 'scope_client.rs').read_text(encoding='utf8')

        def section(text, start, end):
            begin = text.index(start)
            return text[begin:text.index(end, begin)]

        fixture = r'''
use std::{io::{self,ErrorKind},sync::atomic::{AtomicUsize,Ordering},time::{Duration,Instant}};
type Out=io::Result<String>;
struct Entry;
struct Stream;
impl Stream{ fn as_raw_fd(&self)->i32{42} }
static MODE:AtomicUsize=AtomicUsize::new(0);
static READS:AtomicUsize=AtomicUsize::new(0);
static SENDS:AtomicUsize=AtomicUsize::new(0);
static IDENTITIES:AtomicUsize=AtomicUsize::new(0);
fn invalid()->io::Error{ErrorKind::InvalidData.into()}
fn endpoint()->Out{Ok("fixture".into())}
use std::{fmt::Write,path::{Path,PathBuf},sync::OnceLock};
impl Entry{ fn encode(&self)->String{panic!("unexpected row")} }
fn require(ok:bool)->io::Result<()>{if ok{Ok(())}else{Err(invalid())}}
static PEER:OnceLock<(i32,i64)>=OnceLock::new();
fn pinned(pid:i32,birth:i64)->bool{pid==23 && birth==42 && MODE.load(Ordering::SeqCst)==5}
fn checked()->io::Result<PathBuf>{Ok(PathBuf::from("fixture"))}
mod session_config {
    pub struct Inputs;
    pub fn inputs() -> Inputs { Inputs }
    impl Inputs {
        pub fn os_speedbackup_cgroup_freezer_state_file(&self) -> Option<std::ffi::OsString> { None }
    }
}
mod freezer_sessions {
    use super::*;
    pub const NAME:&str="test.state";
    pub fn transaction(_:&Path,s:&str)->Out{
        assert_eq!(s,"SESSION_V1 OPEN\n.\n");
        Ok("local".to_owned())
    }
}
mod unixsock{
    use super::*;
    pub(super) fn connect_unix_socket_timeout(_:&str,_:Option<Duration>)->io::Result<Stream>{
        match MODE.load(Ordering::SeqCst){
            0|4=>Err(ErrorKind::ConnectionRefused.into()),
            1=>Err(ErrorKind::NotFound.into()),
            2=>Err(ErrorKind::PermissionDenied.into()),
            _=>Ok(Stream)
        }
    }
}
mod cgfreezer{
    use super::*;
    pub(super) fn root_peer_pid(fd:i32)->Option<i32>{assert_eq!(fd,42);Some(23)}
    pub(crate) mod local_core{
        pub fn installed()->bool{false}
        pub fn live()->bool{false}
        pub fn call(_: &str,_:&[u8],_:std::time::Instant)->std::io::Result<Vec<u8>>{unreachable!()}
    }
    pub(super) fn standalone_leases(_:&str)->String{
        READS.fetch_add(1,Ordering::SeqCst);
        "SESSION_OK\nfalse\nSESSION_END\n".to_owned()
    }
}
mod scope{
    use super::*;
    fn identity(_:&str)->io::Result<Option<(u64,u64)>>{
        let n=IDENTITIES.fetch_add(1,Ordering::SeqCst);
        Ok(Some((1,if MODE.load(Ordering::SeqCst)==4{n as u64}else{2})))
    }
    fn exchange(_:Stream,_:&[u8],_:Instant)->io::Result<Vec<u8>>{
        SENDS.fetch_add(1,Ordering::SeqCst);
        Err(ErrorKind::UnexpectedEof.into())
    }
''' + section(client,'const QUERY:', 'pub(crate) fn socket(') + section(client,'fn remaining(', 'pub(crate) fn legacy_address(') + r'''
    fn legacy_address(_: &str) -> io::Result<(std::fs::File, String)> {
        panic!("short test socket must not use legacy path translation")
    }
''' + section(client,'fn request(', 'fn admit(') + section(client,'pub(crate) fn leases(', '#[cfg(test)]') + r'''
    pub(super) fn try_raw(raw:&[u8])->io::Result<Vec<u8>>{
        request("fixture",raw,&mut None,Instant::now()+TIMEOUT)
    }
}

''' + section(service, 'fn encoded(', 'pub(super) fn frame(') + section(service, 'pub(super) fn journal(', 'fn write_frame(').replace('pub(super) fn journal(', 'fn journal(').replace('super::super::freezer_sessions', 'freezer_sessions') + r'''
#[test]
fn only_exact_lease_reads_may_fall_back(){
    PEER.set((23,42)).unwrap();
    for mode in 0..=4{
        MODE.store(mode,Ordering::SeqCst);
        READS.store(0,Ordering::SeqCst);
        if mode<2{assert_eq!(journal("LEASES",&[]).unwrap(),"false");}
        else{assert!(journal("LEASES",&[]).is_err());}
        assert!(journal("LEASES",&[Entry]).is_err());
        for op in ["DEL 1","LEASES extra","LEASES\nextra","ADD 1","READ"]{
            assert!(journal(op,&[]).is_err());
        }
        for op in ["SESSION_V1 DEL 1","SESSION_V1 LEASES extra","THAW_SESSION 1","FREEZE_SESSION 1"]{
            assert!(scope::try_raw(format!("{op}\n.\n").as_bytes()).is_err());
        }
        assert_eq!(READS.load(Ordering::SeqCst),usize::from(mode<2));
    }
    MODE.store(5,Ordering::SeqCst);
    assert_eq!(journal("OPEN",&[]).unwrap(),"local");
    assert_eq!(SENDS.load(Ordering::SeqCst),5);
}
'''
        with tempfile.TemporaryDirectory() as tmp:
            exe = pathlib.Path(tmp) / 'stale.exe'
            subprocess.run(['rustc', '--edition=2021', '--test', '-', '-o', exe], check=True, input=fixture.encode())
            subprocess.run([exe], check=True, cwd=tmp)

    def test_publish_guards(self):
        src = (DEX / "SsaidUtil.java").read_text(encoding="utf8")
        body = method(src, "SsaidWriteResult writeLocked(")
        offset = 0
        for token in ("sameInstall(", "stable(file, generation)", "already-matches",
                      "deferUntilExplicitPersistLocked", "stageLocked", "validMetadata(ready)",
                      "sameInstall(", "stable(file, generation)", "Os.rename(", "STATE_CACHE.remove",
                      "getSettingsStateHolder(", "snapshot.equals(", "stable(file, published)",
                      "rememberSafely("):
            offset = body.index(token, offset) + len(token)
        self.assertNotIn("persistSyncLocked", body)


    def test_uid_scope_and_signing_history(self):
        src = (DEX / "AppStateEngine.java").read_text(encoding="utf8")
        code = """
import java.util.*;
class CheckIdentity {
    private enum UidScope { EXCLUSIVE, SHARED, UNKNOWN }
    static class PackageInfo {String sharedUserId="legacy";String packageName="app.example";PackageInfo applicationInfo=this;int uid=1012345;}
    static class PackageManager {
        String[] peers;
        String[] getPackagesForUid(int uid){assert uid==1012345;return peers;}
    }
""" + method(src, "final class Syntax {") + method(src, "UidScope classifyUid(") + method(src, "UidScope restoreUidScope(") + method(src, "boolean signingHistoryMatches(") + method(src, "boolean rotationProofMatches(") + """
    public static void main(String[] args) {
        String p="app.example";
        PackageManager pm=new PackageManager();PackageInfo info=new PackageInfo();
        assert restoreUidScope(pm,info)==UidScope.UNKNOWN;
        pm.peers=new String[]{p};
        assert restoreUidScope(pm,info)==UidScope.EXCLUSIVE;
        pm.peers=new String[]{p,"peer"};
        assert restoreUidScope(pm,info)==UidScope.SHARED;
        assert classifyUid(p,new String[]{p})==UidScope.EXCLUSIVE;
        assert classifyUid(p,new String[]{"sibling",p})==UidScope.SHARED;
        for(String[] names:new String[][]{null,{},{"sibling"},{null},{p,""}})
            assert classifyUid(p,names)==UidScope.UNKNOWN;
        String a="a".repeat(64), b="b".repeat(64), c="c".repeat(64);
        String ab=a+","+b, ba=b+","+a, ac=a+","+c;
        assert !signingHistoryMatches(a,a+",bad",false);
        assert signingHistoryMatches(a,ab,false);
        assert rotationProofMatches(List.of(a,b),a,b,a,ab);
        assert rotationProofMatches(List.of(a,b),a,b,a,b);
        assert !rotationProofMatches(List.of(a,b),a,b,a,a);
        assert !rotationProofMatches(List.of(a,b),a,b,c,ab);
        assert !rotationProofMatches(List.of(a,b),a,c,a,ab);
        assert !rotationProofMatches(List.of(a,c,b),a,b,a,ab);
        assert !rotationProofMatches(List.of(a,b,b),a,b,a,b);
        assert signingHistoryMatches(b,ab,false);
        assert signingHistoryMatches(ab,ab+","+c,false);
        assert !signingHistoryMatches(ab,a,false);
        assert !signingHistoryMatches(ac,ab,false);
        assert !signingHistoryMatches(ba,ab,false);
        assert !signingHistoryMatches(a,ab,true);
        assert signingHistoryMatches(ba,ab,true);
        assert !signingHistoryMatches(a+","+a,ab,true);
        assert !signingHistoryMatches(ac,ab,true);
        for(String bad:new String[]{"",",",a+",",a.substring(1),c})
            assert !signingHistoryMatches(bad,ab,false);
    }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "CheckIdentity.java"
            path.write_text(code, encoding="utf8")
            subprocess.run(["javac", "-encoding", "UTF-8", str(path)], check=True)
            subprocess.run(["java", "-ea", "-cp", tmp, "CheckIdentity"], check=True)

    def test_pill_handoff_is_scoped_to_job(self):
        app = ROOT / "webview/app/src/main/java"
        console = (app / "NativeConsolePage.kt").read_text(encoding="utf8")
        body = console.split("private fun pushOverlaySnapshot()", 1)[1]
        self.assertLess(body.index("!TaskOverlayState.dismissed(session.appContext, pillJob)"),
                        body.index('post("pill-visibility","background")'))
        state = (app / "TaskOverlayService.kt").read_text(encoding="utf8")
        self.assertIn("dismissedJob == job", state)
        provider = (app / "WorkNotificationProvider.java").read_text(encoding="utf8")
        self.assertIn('case "live-dismissed":', provider)
        route = method((DEX / "RootLiveUpdates.java").read_text(encoding="utf8"),
                       "void routePill(")
        self.assertLess(route.index("show && !pillRequested"), route.index('call("live-dismissed"'))
        self.assertLess(route.index('call("live-dismissed"'), route.index("new DaemonTaskPill"))

    def test_runtime_rechecks_actual_manager_binders_before_reuse(self):
        engine = (DEX / "AppStateEngine.java").read_text(encoding="utf8")
        services = engine[engine.index("    private static final Object RUNTIME_LOCK"):
                          engine.index("    private static final class ForegroundProcess")]
        body = """
class RuntimeCheck {
    static class android {
        static class os {
            interface IBinder { boolean isBinderAlive(); }
            interface IInterface { IBinder asBinder(); }
            static class DeadObjectException extends java.io.IOException {}
        }
    }
    static class Endpoint implements android.os.IBinder, android.os.IInterface {
        boolean live = true;
        public boolean isBinderAlive(){return live;}
        public Endpoint asBinder(){return this;}
    }
    static class PackageManagerHidden {}
    static class PackageManager extends PackageManagerHidden {
        private final Endpoint mPM = new Endpoint();
        PackageManager packageManager(){return this;}
    }
    static class VendorPackageManager extends PackageManager {}
    static class AppOpsManagerHidden {
        private final Endpoint mService = new Endpoint();
    }
    static class Context {
        static final String APP_OPS_SERVICE = "appops";
        AppOpsManagerHidden ops = new AppOpsManagerHidden();
        PackageManager pm = new VendorPackageManager();
        Object getSystemService(String name){return ops;}
    }
    static class HiddenApiHelper {
        static int calls;
        static Context context = new Context();
        static Context initializeContext(){calls++;return context;}
    }
    static class HiddenApiServices {
        static final String SERVICE_PACKAGE="package", SERVICE_APP_OPS="appops";
        static Object binder(String name){throw new AssertionError("unrelated service");}
    }
    static class PackageManagerUtil {
        static PackageManager getPackageManager(Context c){return c.pm;}
    }
    static class Refine {static PackageManagerHidden unsafeCast(PackageManager p){return p;}}
""" + services + method(engine, "RuntimeServices runtimeServices(") + """
    public static void main(String[] args)throws Exception{
        Context c=HiddenApiHelper.context;
        assert HiddenApiHelper.calls==0;
        RuntimeServices first=runtimeServices();
        assert first==runtimeServices() && HiddenApiHelper.calls==1;
        c.pm.mPM.live=false;
        try{runtimeServices();throw new AssertionError("dead PM reused");}
        catch(android.os.DeadObjectException wanted){}
        assert RUNTIME_SERVICES==null && HiddenApiHelper.calls==2;
        c.pm=new VendorPackageManager();
        RuntimeServices next=runtimeServices();
        assert first!=next && next==runtimeServices() && HiddenApiHelper.calls==3;
        c.ops.mService.live=false;
        try{runtimeServices();throw new AssertionError("dead AppOps reused");}
        catch(android.os.DeadObjectException wanted){}
        assert RUNTIME_SERVICES==null && HiddenApiHelper.calls==4;
        c.ops=new AppOpsManagerHidden();
        assert runtimeServices().appOpsManager==c.ops && HiddenApiHelper.calls==5;
    }
}
"""
        with tempfile.TemporaryDirectory() as folder:
            path = pathlib.Path(folder) / "RuntimeCheck.java"
            path.write_text(body, encoding="utf8")
            subprocess.run(["java", "-ea", str(path)], cwd=folder, check=True)


    def test_uid_policy_pending_is_fresh_and_fail_closed(self):
        lock = (DEX / "UidPolicyLock.java").read_text(encoding="utf8")
        lifecycle = (DEX / "GuardLifecycle.java").read_text(encoding="utf8")
        # Remap just the three scan roots and lstat. Exercise the real directory
        # checks, canonical path selection, deduplication and directory reads.
        lock = lock.split("package com.xayah.dex;", 1)[1].replace(
            '"/data/local/tmp"', 'GuardLifecycle.hostFiles("/public")')
        self.assertIn('GuardLifecycle.hostFiles("/public")', lock)
        identity = lifecycle[lifecycle.index("    private static final String OWNER"):
                             lifecycle.index("    static boolean hostDirectory(")]
        code = lock[:lock.index("final class UidPolicyLock")] + """
class CheckPending {
    static final String STATE=".speedbackup_uid_netblock_state";
    static File dir(File parent,String name)throws Exception{
        return Files.createDirectories(new File(parent,name).toPath()).toFile();
    }
    static void expect(File current,File... want)throws Exception{
        List<File> rows=UidPolicyLock.pendingStateFiles(current);
        if(rows.size()!=want.length || !rows.containsAll(Arrays.asList(want)))throw new AssertionError(rows);
    }
    static void denied(File current, File unavailable)throws Exception{
        android.system.Os.deny=unavailable;
        try {UidPolicyLock.pendingStateFiles(current);throw new AssertionError("access error ignored");}
        catch(android.system.ErrnoException expected){if(expected.errno!=13)throw expected;}
        finally{android.system.Os.deny=null;}
    }
    static void replaced(File current, File changed)throws Exception{
        android.system.Os.replace=changed;
        android.system.Os.seen=0;
        try {UidPolicyLock.pendingStateFiles(current);throw new AssertionError("journal switched "+changed);}
        catch(IOException expected){}
        finally{android.system.Os.replace=null;}
    }
    public static void main(String[] args)throws Exception{
        File base=dir(GuardLifecycle.root,".r/t"), legacy=dir(GuardLifecycle.root,".speedbackup_tmp");
        File current=dir(dir(base,".run_active"),STATE);
        File a=Files.createFile(current.toPath().resolve("current.properties")).toFile();
        dir(base,".run_missing");
        dir(dir(base,".run_other_owner"),STATE);
        Files.createFile(new File(new File(base,".run_other_owner"),STATE).toPath().resolve("foreign"));
        expect(current,a);
        File old=dir(dir(legacy,".run_old"),STATE);
        File b=Files.createFile(old.toPath().resolve("old.properties")).toFile();
        File tmp=dir(dir(dir(GuardLifecycle.root,"public"),".run_tmp"),STATE);
        File c=Files.createFile(tmp.toPath().resolve("temp.properties")).toFile();
        expect(current,a,b,c);
        // No current scope: all legacy, managed and public roots still matter.
        expect(null,a,b,c);
        File missing=new File(new File(base,".run_missing"),STATE);
        expect(missing,a,b,c);
        if(missing.exists() || UidPolicyLock.currentStateFiles(missing).length!=0 || missing.exists())
            throw new AssertionError("query created a journal");
        android.system.Os.deny=missing;
        try{UidPolicyLock.currentStateFiles(missing);throw new AssertionError("denial reported as zero states");}
        catch(UidPolicyLock.StateUnavailable expected){
            if(!(expected.getCause() instanceof android.system.ErrnoException))throw expected;
        }finally{android.system.Os.deny=null;}
        android.system.Os.symlink=current;
        try{UidPolicyLock.currentStateFiles(current);throw new AssertionError("linked journal accepted");}
        catch(UidPolicyLock.StateUnavailable expected){}
        finally{android.system.Os.symlink=null;}
        File late=Files.createFile(dir(missing.getParentFile(),STATE).toPath().resolve("late.properties")).toFile();
        expect(current,a,b,c,late);
        expect(null,a,b,c,late);
        Files.delete(late.toPath());
        expect(current,a,b,c);
        for(File path:new File[]{base,old,old.getParentFile(),current})
            replaced(current,path);
        denied(current,current);
        denied(current,b);
        denied(current,legacy);
        denied(current,old);
        denied(current,old.getParentFile());
        for(File bad:new File[]{tmp,b,current,base}){
            android.system.Os.symlink=bad;
            try{UidPolicyLock.pendingStateFiles(current);throw new AssertionError("symlink accepted "+bad);}
            catch(IOException expected){}
            finally{android.system.Os.symlink=null;}
        }
        Files.delete(b.toPath());
        expect(current,a,c);
        File alias=new File(current.getPath()){
            public String getCanonicalPath(){return tmp.getPath();}
        };
        if(GuardLifecycle.hostIdentity(alias)||GuardLifecycle.verifiedHostPath(alias)!=null)
            throw new AssertionError("accepted redirected path");
        Files.createFile(dir(base,".run_invalid").toPath().resolve(STATE));
        try{UidPolicyLock.pendingStateFiles(current);throw new AssertionError("non-directory accepted");}
        catch(IOException expected){}
    }
}
class GuardLifecycle {
    static File root=new File(".").getAbsoluteFile().getParentFile();
    static int hostUser(){return 0;}
    static String hostFiles(String suffix){return new File(root,suffix.substring(1)).getAbsolutePath();}
""" + identity + """
}
class android {
    static class os {static class Process {static int myUid(){return 0;}}}
    static class system {
        static class ErrnoException extends Exception {int errno; ErrnoException(int e){errno=e;}}
        static class StructStat {int st_mode,st_uid,st_nlink=1; long st_dev=1,st_ino=123;}
        static class OsConstants {
            static int ENOENT=2;
            static boolean S_ISDIR(int mode){return (mode&0170000)==0040000;}
            static boolean S_ISREG(int mode){return (mode&0170000)==0100000;}
        }
        static class Os {
            static File deny,symlink,replace; static int seen;
            static StructStat lstat(String s)throws ErrnoException {
                File file=new File(s);
                if(file.equals(deny))throw new ErrnoException(13);
                if(!file.exists())throw new ErrnoException(2);
                StructStat info=new StructStat();
                if(file.equals(replace) && ++seen>1)info.st_ino++;
                info.st_mode=(file.equals(symlink)?0120000:file.isDirectory()?0040000:0100000)|0700;
                if(file.getName().equals(".run_other_owner"))info.st_uid=2000;
                return info;
            }
        }
    }
}
""" + lock[lock.index("final class UidPolicyLock"):]
        with tempfile.TemporaryDirectory() as folder:
            path = pathlib.Path(folder) / "CheckPending.java"
            path.write_text(code, encoding="utf8")
            subprocess.run(["java", str(path)], cwd=folder, check=True)

    def test_policy_round_trip_and_batch_counts(self):
        src = (DEX / "AppStateEngine.java").read_text(encoding="utf8")
        net = (DEX / "UidNetworkBlockUtil.java").read_text(encoding="utf8")
        for path in ("meteredBackgroundPolicy", "bindAppWidget", "android.permission.BIND_APPWIDGET"):
            self.assertIn(path, src)
        self.assertIn("verifyExpected != null && jsonIsNull(verifyExpected.get(key))", src)
        self.assertIn("if (jsonIsNull(value)) continue;", src)
        self.assertNotIn("shared UID: preserved", src)
        self.assertIn('copyJsonMember(install, compact, "multipleSigners")', src)
        self.assertIn('readWidget(service, pkg, userId) != current', src)
        code = """
package com.xayah.dex;
import java.io.*;
import com.google.gson.*;
import java.util.Properties;
import java.nio.file.Files;
class PolicyCheck {
    static int policy=262144,writes;
    static boolean widget,pending,locked,ignore;
    public static int POLICY_ALLOW_METERED_BACKGROUND=4, POLICY_REJECT_METERED_BACKGROUND=1;
    static class UidPolicyLock implements AutoCloseable {
        static UidPolicyLock acquire(int uid){locked=true;return new UidPolicyLock();}
        public void close(){locked=false;}
    }
    static File journal;
    static void requireNoOverlappingUid(int uid,Object o,String readOnlyPolicy)throws IOException{
        assert locked;if(pending)throw new IOException();
        if(journal!=null)checkPendingOwner(uid,journal,readOnlyPolicy);
    }
    static Object netPolicyService(){return new Object();}
    static class Context {static String APPWIDGET_SERVICE="appwidget";}
    static class HiddenApiServices {static Object interfaceService(String a,String b){return new Object();}}
    static class HiddenApiReflection {
        static Class<?> classForNameCached(String name){return PolicyCheck.class;}
        static Object invokeFlexible(Object svc,String method,Object... args){
            if(method.contains("UidPolicy")){assert locked && (int)args[0]==1012345;}
            else {assert args[0].equals("test.pkg") && (int)args[1]==10;}
            switch(method){
                case "getUidPolicy":return policy;
                case "setUidPolicy":writes++;if(!ignore)policy=(int)args[1];return null;
                case "hasBindAppWidgetPermission":return widget;
                case "setBindAppWidgetPermission":writes++;if(!ignore)widget=(boolean)args[2];return null;
                default:throw new AssertionError();
            }
        }
    }
""" + "".join(method(net, m) for m in (
            "int parseInt(", "String sanitize(", "String safePackage(", "String safeFilePart(",
            "int namedOwner(", "void checkPendingOwner(", "int readPolicy(", "String meteredName(",
            "String meteredPolicy(")) + method(src,"boolean readWidget(") + method(src,"String widgetPolicy(") + """
    public static void main(String[] args)throws Exception{
        int uid=1012345;
        assert meteredPolicy(uid,null,null).equals("default");
        assert meteredPolicy(uid,"allow",()->true).equals("restored") && policy==262148;
        assert meteredPolicy(uid,"allow",null).equals("same");
        assert meteredPolicy(uid,"reject",()->true).equals("restored") && policy==262145;
        assert meteredPolicy(uid,"default",()->true).equals("restored") && policy==262144;
        pending=true;
        for(String v:new String[]{null,"reject"})try{meteredPolicy(uid,v,()->true);throw new AssertionError();}catch(IOException ok){}
        pending=false;
        journal=new File(args[0],"unb91_u10_uid1012346_example.other.properties");
        String other="schema=speedbackup.uid_net_block.persistent.v1\\ntoken=91\\nuser=10\\npackage=example.other\\n";
        policy=262145;
        for(String bad:new String[]{"","uid=garbage\\n","uid=2147483648\\n"}){
            Files.writeString(journal.toPath(),other+bad);
            assert meteredPolicy(uid,null,null).equals("reject");
            assert meteredPolicy(uid,"reject",null).equals("same");
            try{meteredPolicy(uid,"allow",()->true);throw new AssertionError();}
            catch(IOException e){assert e.getMessage().contains(journal.getName());}
            try{checkPendingOwner(uid+1,journal,"reject");throw new AssertionError();}catch(IllegalStateException ok){}
        }
        Files.writeString(journal.toPath(),other+"uid="+uid);
        try{meteredPolicy(uid,null,null);throw new AssertionError();}catch(IllegalStateException ok){}
        for(String corrupt:new String[]{"",other.replace("user=10","user=0"),other.replace("example.other","other.pkg"),
                "uid=1012346\\ninvalid="+(char)92+"uZZZZ"}){
            Files.writeString(journal.toPath(),corrupt);
            for(int marked:new int[]{262145,262148}){
                policy=marked;
                for(String expected:new String[]{null,"reject","allow"})try{
                    meteredPolicy(uid,expected,()->true);throw new AssertionError();
                }catch(IOException e){assert e.getMessage().contains(journal.getName());}
            }
            policy=262144;
            assert meteredPolicy(uid,null,null).equals("default");
            assert meteredPolicy(uid,"default",null).equals("same");
            try{meteredPolicy(uid,"reject",()->true);throw new AssertionError();}catch(IOException ok){}
        }
        Files.writeString(journal.toPath(),"uid="+uid);
        try{meteredPolicy(uid,null,null);throw new AssertionError();}catch(IllegalStateException ok){}
        journal=null;
        try{meteredPolicy(uid,"reject",()->false);throw new AssertionError();}catch(IOException ok){}
        assert !locked && writes==3;
        assert widgetPolicy("test.pkg",10,true,()->true).equals("restored");
        assert widgetPolicy("test.pkg",10,true,null).equals("same") && writes==4;
        ignore=true;
        try{widgetPolicy("test.pkg",10,false,()->true);throw new AssertionError();}catch(IllegalStateException ok){}
        try{meteredPolicy(uid,"allow",()->true);throw new AssertionError();}catch(IOException ok){}
        for(String action:new String[]{"skipped_shared_uid","skipped_uid_unavailable","denied"}){
            boolean denied=action.equals("denied");
            JsonObject row=new JsonObject(),item=new JsonObject(),result=new JsonObject();
            result.addProperty("name",denied?"PERMISSION_DENIED":"PARTIAL");
            row.add("result",result);item.add("result",result);
            item.addProperty("category","uidScope");item.addProperty("action",action);
            JsonArray items=new JsonArray();items.add(item);row.add("items",items);
            BatchResultFiles batch=new BatchResultFiles(false);batch.accept(row);
            assert batch.warn==(denied?0:1) && batch.failed==(denied?1:0);
            assert batch.powerProblems==(action.equals("skipped_shared_uid")?0:1);
        }
    }
}
"""
        version = (ROOT / "dex/gradle/libs.versions.toml").read_text().split('gson = "')[1].split('"')[0]
        jar = next((ROOT / "dex/third_party/maven").rglob(f"gson-{version}.jar"))
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "PolicyCheck.java"
            path.write_text(code, encoding="utf8")
            subprocess.run(["javac", "-encoding", "UTF-8", "-cp", str(jar), "-d", tmp,
                            str(DEX / "BatchResultFiles.java"), str(path)], check=True)
            subprocess.run(["java", "-ea", "-cp", tmp + os.pathsep + str(jar),
                            "com.xayah.dex.PolicyCheck", tmp], check=True)

    def test_scheduled_live_updates(self):
        view = (ROOT / "webview/app/src/main/java/NativeScheduleView.kt").read_text(encoding="utf8")
        self.assertIn("if (LiveUpdateNotifier.isSupported())", view)
        self.assertIn('.put("liveUpdates", liveUpdates)', view)
        schedule = (ROOT / "rust/src/runtime/schedule.rs").read_text(encoding="utf8")
        self.assertIn('fs::write(dir.join("live-off")', schedule)
        self.assertIn('SPEEDBACKUP_SCHEDULE_LIVE', schedule)
        live = (ROOT / "rust/src/ui/console_live.rs").read_text(encoding="utf8")
        self.assertIn('"scheduleLive":{schedule_live}', live)
        root = (DEX / "RootLiveUpdates.java").read_text(encoding="utf8")
        self.assertIn('first.optBoolean("scheduleLive", true)', root)
        self.assertLess(root.index('pillEnabled = options.getBoolean("pill")'), root.index('if(!scheduleLive'))
