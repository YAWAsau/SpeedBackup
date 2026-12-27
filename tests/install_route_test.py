from pathlib import Path
import unittest


class InstallRouteTest(unittest.TestCase):
    def test_settings_authority_and_target_are_separate(self):
        root = Path(__file__).resolve().parents[1]
        src = (root / "dex/app/src/main/java/com/xayah/dex/InstallVerification.java").read_text("utf8")
        calls = src[src.index("if (resolver == null"):src.index("Method developer =")]
        self.assertIn("new FakeContext(HiddenApiHelper.getContext(), true).getContentResolver()", calls)
        self.assertEqual(calls.count('extras.putInt("_user", user);'), 1)
        self.assertLess(calls.index('extras.putInt("_user"'), calls.index("resolver.call("))
        self.assertEqual(calls.count("args[3], extras)"), 2)
        self.assertIn("!value.equals(args[4])", calls)
        self.assertNotIn("extras.clear()", calls)

    def test_clone_settings_and_restore_lease(self):
        import subprocess
        import tempfile
        dex = Path(__file__).resolve().parents[1] / "dex/app/src/main/java/com/xayah/dex"
        src = (dex / "InstallAutoRestoreGuard.java").read_text("utf8")
        display = (dex / "DisplayTimeoutSettings.java").read_text("utf8")
        self.assertIn("new FakeContext(HiddenApiHelper.getContext(),true).getContentResolver()", src)
        self.assertIn('putInt("_user",user)', src)
        self.assertEqual(display.count("new FakeContext(HiddenApiHelper.getContext(), true).getContentResolver()"), 3)
        self.assertEqual(display.count('putInt("_user", user)'), 3)
        lease = src[src.index("    interface Backend"):src.index("    static final class AndroidBackend")]
        policy = src[src.index("        static boolean inactiveClone("):src.index("        public boolean inactiveClone()")]
        fixture = '''import java.io.*;
import java.nio.channels.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
public class GuardCheck {
''' + lease + policy + '''
    public static class Manager {
        boolean ready,active;
        public boolean isUserReadyForBackup(int id){check(id==999);return ready;}
        public boolean isBackupServiceActive(int id){check(id==999);return active;}
    }
    static class Fake implements Backend {
        String value="1"; int writes; boolean inactive,ignore;
        public boolean inactiveClone(){return inactive;}
        public String read(){return value;}
        public void live(boolean enabled){writes++;if(!ignore)value=enabled?"1":"0";}
        public void persist(String v){writes++;value=v;}
    }
    static void check(boolean b){if(!b)throw new AssertionError();}
    public static void main(String[] args)throws Exception {
        Manager m=new Manager();
        check(!inactiveClone(m,0) && !inactiveClone(m,10) && !inactiveClone(new Object(),999));
        check(inactiveClone(m,999));
        m.active=true;check(!inactiveClone(m,999));
        m.ready=true;check(!inactiveClone(m,999));
        File journal=new File(args[0],"test.journal");
        Fake f=new Fake(); f.inactive=true;
        try(Lease l=new Lease(f,journal)){l.begin();check(!l.dirty);}
        check(f.writes==0 && !journal.exists());
        Files.write(journal.toPath(),new byte[]{49});
        try(Lease l=new Lease(f,journal)){l.begin();}
        check(f.writes==2 && !journal.exists());
        f.inactive=false;
        try(Lease l=new Lease(f,journal)){l.begin();check(l.dirty && journal.exists());}
        check(f.writes==6 && !journal.exists() && "1".equals(f.value));
        f.ignore=true;
        try(Lease l=new Lease(f,journal)){l.begin();throw new AssertionError();}
        catch(IOException e){check("pause not confirmed".equals(e.getMessage()));}
        check(!journal.exists());
    }
}
'''
        if __import__("os").name == "nt":
            start = fixture.index(",\n                    java.nio.file.attribute.PosixFilePermissions")
            fixture = fixture[:start] + fixture[fixture.index(")) {", start):]
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "GuardCheck.java"
            path.write_text(fixture, encoding="utf8")
            subprocess.run(["javac", "--release", "11", "-encoding", "UTF-8", str(path)], check=True)
            subprocess.run(["java", "-cp", tmp, "GuardCheck", tmp], check=True)

    def test_native_transaction_with_binder_verification(self):
        root = Path(__file__).resolve().parents[1]
        dex = root / "dex/app/src/main/java/com/xayah/dex"
        hidden = (dex / "HiddenApiUtil.java").read_text("utf8")
        caps = (root / "ci/capabilities.json").read_text("utf8")
        for obsolete in ("createSession(", "openSession(", "PackageInstaller.SessionParams",
                         "installSessionCreate", "installSessionCommit",
                         "hiddenapi.install_session.hybrid_write.v1",
                         "hiddenapi.install_session.batch", "hiddenapi.install_precheck_apks"):
            self.assertNotIn(obsolete, hidden)
            self.assertNotIn(obsolete, caps)
        verify = (dex / "InstallVerification.java").read_text("utf8")
        self.assertIn('"installVerification".equals(command)', verify)
        native = (root / "rust/src/android/pm_install.rs").read_text("utf8")
        for required in ("guard.ready()", "guard.begin(false)", "pm_session::run_request",
                         "guard.begin(true)", "guard.finish()", "result.cleanup |= guard.pending"):
            self.assertIn(required, native)
