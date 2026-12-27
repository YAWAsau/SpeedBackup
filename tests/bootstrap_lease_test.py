"""Cross-check the installed APK entry points against the native admission tests."""
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
JAVA = ROOT / 'webview/app/src/main/java'

class BootstrapLeaseTest(unittest.TestCase):
    def test_open_cannot_wait_for_the_initial_desktop_gate(self):
        launcher = (JAVA/'LauncherActivity.kt').read_text(encoding='utf8')
        main = (ROOT/'webview/MainActivity.java').read_text(encoding='utf8')
        console = (ROOT/'rust/src/ui/web_console.rs').read_text(encoding='utf8')
        self.assertIn('initial_desktop(&mut desktop, reopen)',console)
        self.assertIn('DesktopResult::Superseded => continue',console)
        self.assertIn('DESKTOP_ATTACHED {endpoint}',console)
        self.assertIn('val valid = endpoint.matches(host) && attached == null',launcher)
        self.assertIn('delivery.complete("")',launcher)
        self.assertNotIn('Runnable { gate.complete("") }',launcher)
        self.assertIn('if (attached != null && endpoint.matches(attached) && replies.isEmpty())',launcher)
        self.assertIn('runOnUiThread { acceptAttachment(gate, generation, attached) }',launcher)
        self.assertIn('launcher.pendingAttachment?.invoke(host)',launcher)
        self.assertIn('focused==null||focused==view',main)
        self.assertIn('view.session==root&&view.hasWindowFocus()',main)
        self.assertIn('view.activityResumed&&view.warmReady()&&host.equals(view.attachedHost)',main)
        self.assertIn('if(hasWindowFocus())LauncherActivity.desktopFocused(this)',main)
        self.assertIn('if(activityResumed)LauncherActivity.desktopFocused(this)',main)
        rendered = main[main.index('private void renderedDesktopWindow'):main.index('private long modelTicket')]
        self.assertLess(rendered.index('navigationId=null'),rendered.index('LauncherActivity.desktopFocused(this)'))

    def test_resident_receipt_waits_for_visibility_and_rejects_stale_callbacks(self):
        from kotlin_fixture import run_kotlin_fixture
        launcher = (JAVA/'LauncherActivity.kt').read_text(encoding='utf8')
        receipt = launcher[launcher.index('private var pendingAttachment:'):launcher.index('private var shareWhenReady')]
        run_kotlin_fixture("""
import java.util.concurrent.CompletableFuture
private object Log { fun i(tag: String, text: String) {} }
private class MainActivity {
    fun sameContext(owner: Launcher) = true
    fun move(owner: Launcher): Boolean { owner.moves++; return true }
    companion object {
        fun desktopTask() = view
        val view = MainActivity()
        var binder = Any()
        var visible = false
        fun attachedSession(owner: Launcher, host: String) = binder.takeIf { host == "verified" }
        fun attachedDesktop(owner: Launcher, host: String, root: Any, focused: MainActivity?) =
            host == "verified" && root === binder && visible && (focused == null || focused === view)
    }
}
private class Launcher {
    val gate = CompletableFuture<String>()
    var active: CompletableFuture<String>? = gate
    var waiting = java.lang.ref.WeakReference(this)
    var launchGeneration = 1
    var handingOff = true
    var checking = true
    var isDestroyed = false
    var isFinishing = false
    var locked = false
    var finishes = 0
    var intent = Any()
    var launcherResumed = true
    var plain = true
    var isInMultiWindowMode = false
    var isInPictureInPictureMode = false
    var moves = 0
    var denied = false
    var auth: ((Any?, Any?) -> Unit)? = null
    fun authorizeDesktop(done: (Any?, Any?) -> Unit) { auth = done }
    fun showRootFailure(f: Any, manager: Any?) { denied = true }
    fun reopenIntent() = plain
    fun unlocked() = !locked
    fun finish() { finishes++ }
    fun receipt(host: String = "verified") = acceptAttachment(gate, 1, host)
    fun focused(view: MainActivity = MainActivity.view) = pendingAttachment?.invoke(view)
""" + receipt.replace('android.util.Log', 'Log') + """
}
fun main() {
    // A background READY cannot dismiss a window or skip fresh authorization.
    val resident = Launcher()
    resident.receipt()
    check(resident.moves == 0 && resident.finishes == 0)
    resident.auth!!(null, null)
    check(resident.moves == 1 && resident.finishes == 0)
    MainActivity.visible = true
    resident.focused()
    check(resident.finishes == 1)

    MainActivity.visible = false
    val denied = Launcher()
    denied.receipt()
    denied.auth!!(Any(), null)
    MainActivity.visible = true
    denied.focused()
    check(denied.denied && denied.moves == 0 && denied.finishes == 0 && denied.active == null)
    MainActivity.visible = false
    fun blocked(change: Launcher.() -> Unit) {
        val launcher = Launcher()
        launcher.receipt()
        launcher.change()
        launcher.auth!!(null, null)
        check(launcher.moves == 0 && launcher.finishes == 0)
    }
    blocked { plain = false }
    blocked { intent = Any() }
    blocked { launcherResumed = false }
    blocked { locked = true }
    blocked { isInMultiWindowMode = true }
    blocked { isInPictureInPictureMode = true }
    blocked { MainActivity.binder = Any() }
    blocked { active = null }
    blocked { ++launchGeneration }
    // READY before resume, followed by focus, then an end-of-handoff model.
    val delayed = Launcher()
    delayed.receipt()
    delayed.focused()
    MainActivity.visible = true
    delayed.focused(MainActivity())
    delayed.locked = true
    delayed.focused()
    check(delayed.finishes == 0 && delayed.active === delayed.gate)
    delayed.locked = false
    repeat(3) { delayed.focused() }
    check(delayed.finishes == 1 && delayed.active == null && !delayed.checking)

    // Visibility before READY uses the same checks without requiring another event.
    val immediate = Launcher()
    immediate.receipt("different")
    immediate.focused()
    check(immediate.finishes == 0)
    immediate.receipt()
    check(immediate.finishes == 1)

    // Reuse of the public address cannot transfer a receipt to another Binder or attempt.
    fun rejected(retire: Launcher.() -> Unit) {
        MainActivity.visible = false
        val launcher = Launcher()
        launcher.receipt()
        launcher.retire()
        MainActivity.visible = true
        launcher.focused()
        check(launcher.finishes == 0)
    }
    rejected { MainActivity.binder = Any() }
    rejected { active = CompletableFuture<String>() }
    rejected { ++launchGeneration }
    rejected { waiting.clear() }
    rejected { handingOff = false }
    rejected { isDestroyed = true }
    rejected { isFinishing = true }
}
""")

    def test_desktop_reentry_is_foreground_and_single_use(self):
        from kotlin_fixture import run_kotlin_fixture
        launcher = (JAVA/'LauncherActivity.kt').read_text(encoding='utf8')
        requests = launcher[launcher.index('private class DesktopEntryRequests'):launcher.index('/** Public desktop entry')]
        predicates = launcher[launcher.index('private fun plainEntry()'):launcher.index('private fun clearWarm()')]
        run_kotlin_fixture(requests.replace('android.os.IBinder', 'Any') + """
private class Intent(val action: String? = null, val categories: Set<String>? = null,
                   val data: String? = null, val flags: Int = 0) {
    val component = "LauncherActivity"
    val type: String? = null
    val clipData: String? = null
    val selector: String? = null
    companion object {
        const val ACTION_MAIN = "main"
        const val CATEGORY_LAUNCHER = "launcher"
        const val FLAG_GRANT_READ_URI_PERMISSION = 1
        const val FLAG_GRANT_WRITE_URI_PERMISSION = 2
    }
}
private val componentName = "LauncherActivity"
private var intent = Intent()
""" + predicates.replace('android.content.Intent', 'Intent') + """
fun main() {
    val requests = DesktopEntryRequests()
    fun enter(resumed: Boolean = true, unlocked: Boolean = true, busy: Boolean = false) =
        requests.take(resumed, unlocked, busy)
    fun tap() { if (reopenIntent()) requests.reopen() }

    // Component-only launch while asleep. Resume and SCREEN_ON may both precede unlock.
    check(reopenIntent() && !desktopIcon())
    requests.defer()
    repeat(3) { tap(); check(!enter(unlocked = false)) }
    check(!enter(resumed = false))
    check(enter() && !enter())

    // HOME, then another explicit launch before the old backend's handoff timeout.
    requests.reset(starting = true)
    requests.interrupt(locked = false)
    repeat(3) { tap(); check(!enter()) }
    requests.missingHome()
    check(!enter(busy = true) && !enter(resumed = false))
    check(enter() && !enter())

    // Notification and launcher taps coalesce. Duplicates during normal startup
    // never schedule a retry, even if the handoff subsequently times out.
    intent = Intent(Intent.ACTION_MAIN, setOf(Intent.CATEGORY_LAUNCHER))
    check(desktopIcon() && reopenIntent())
    requests.reset(starting = true)
    repeat(3) { tap() }
    requests.missingHome()
    check(!enter())
    repeat(3) { tap() }
    check(enter() && !enter())

    // Lock during the old attempt. Successful delivery cancels any queued retry.
    requests.reset(starting = true)
    requests.interrupt(locked = true)
    check(!enter())
    requests.missingHome()
    check(!enter(unlocked = false) && enter() && !enter())
    requests.reset(starting = true)
    requests.interrupt(locked = true)
    tap()
    requests.reset(starting = true)
    requests.missingHome()
    check(!enter())

    // A verified delivery was refused while paused. Android can resume
    // directly without onStop, and the old shell can still be finishing.
    requests.reset(starting = true)
    requests.deliveryBlocked()
    check(!enter(resumed = false) && !enter(unlocked = false) && !enter())
    requests.missingHome()
    check(!enter(unlocked = false) && !enter(busy = true))
    check(enter() && !enter())

    // Delivery after the missing-home timer must not wait for a second timer.
    requests.reset(starting = true)
    requests.missingHome()
    requests.deliveryBlocked()
    check(!enter(resumed = false) && !enter(unlocked = false))
    check(enter() && !enter())

    // An older MainActivity may resume between root authorization and
    // dispatch of the new job. Only its own Binder can close the launcher.
    val old = String(charArrayOf('x'))
    val current = String(charArrayOf('x'))
    requests.dispatched(old)
    check(requests.visible(old) && !requests.visible(null))
    requests.interrupt(locked = true)
    requests.missingHome()
    check(enter() && !requests.visible(old))
    requests.reset(starting = true)
    check(!requests.visible(old) && !requests.visible(current))
    requests.dispatched(current)
    check(!requests.visible(old) && requests.visible(current))
    requests.missingHome()
    check(requests.visible(current) && !enter())

    // HOME between startActivity and MainActivity.onResume is still an interruption.
    requests.reset(starting = true)
    requests.interrupt(locked = false)
    tap()
    requests.missingHome()
    check(enter() && !enter())

    requests.missingHome()
    for (bad in listOf(Intent(data = "foreign"), Intent(flags = 1), Intent("other"),
                       Intent(Intent.ACTION_MAIN, setOf("other")))) {
        intent = bad
        tap()
        check(!desktopIcon() && !enter())
    }
}
""")
        self.assertIn('active !== gate', launcher)
        self.assertLess(launcher.index('console.substringBefore("/#") != host'),
                        launcher.index('launcher.entries.deliveryBlocked()'))
        self.assertLess(launcher.index('launcher.startActivity(view)'),
                        launcher.index('launcher.entries.dispatched(session)'))
        self.assertIn('launcher.entries.visible(session)', launcher)
        main = (ROOT/'webview/MainActivity.java').read_text(encoding='utf8')
        self.assertIn('LauncherActivity.backendVisible(resumedSession())', main)
        self.assertIn('if (permissionLaunch == null) return session;', main)
        self.assertIn('Bundle extras = permissionLaunch.getExtras();', main)
        self.assertIn('active === gate && waiting.get() === this && generation == launchGeneration', launcher)
        self.assertIn('if (generation != launchGeneration) return@postDelayed', launcher)
        self.assertNotIn('requestDismissKeyguard', launcher)

    def test_settings_parent_round_trip(self):
        activity = (ROOT/'webview/MainActivity.java').read_text(encoding='utf8')
        menu = (JAVA/'NativeMenuPage.kt').read_text(encoding='utf8')
        self.assertIn('route.startsWith("editor:") || route.equals("menu:logs")', activity)
        self.assertIn('&& lastModel.optBoolean("returnToMenu") ? previousGroup : ""', activity)
        self.assertIn('settingsParentGroup=""', activity)
        self.assertIn('!saved.has("group") && menu.optBoolean("idleMain")', menu)
        self.assertIn('choices.firstOrNull{nativeMenuGroupKey(it)==fromEditor}', menu)

    def test_active_launch_paths(self):
        launcher = (JAVA/'LauncherActivity.kt').read_text(encoding='utf8')
        bootstrap = (JAVA/'BackendBootstrap.java').read_text(encoding='utf8')
        api = (JAVA/'RuntimeDeployment.kt').read_text(encoding='utf8')
        self.assertLess(launcher.index('speedscan launch-current'),launcher.index('bootstrap(apk,hostUser)'))
        self.assertIn('Os.execv(exe,new String[]{exe,"speedscan","deploy"',bootstrap)
        self.assertIn('bootstrap(apk,user)',api)
        for path in [ROOT/'start.sh',ROOT/'tools/tools.sh',ROOT/'tools/cmd']:
            self.assertFalse(path.exists())

    def test_upgrade_pins_backend_before_any_launch(self):
        launcher = (JAVA/'LauncherActivity.kt').read_text(encoding='utf8')
        api = (JAVA/'RuntimeDeployment.kt').read_text(encoding='utf8')
        gradle = (ROOT/'webview/app/build.gradle.kts').read_text(encoding='utf8')
        self.assertIn('MessageDigest.getInstance("SHA-256").digest(nativeBytes)', gradle)
        steps = ['nativeHandle(filesDir)', 'Os.fstat(handle.fileDescriptor)', 'toybox sha256sum $path',
                 'matchesBundledNative(probe.code, digest, path, BuildConfig.NATIVE_SHA256)',
                 'return@use null', 'speedscan launch-current', 'needsBootstrap(warm?.code, stdout, lines)',
                 'bootstrap(apk,hostUser)']
        offsets = [launcher.index(step) for step in steps]
        self.assertEqual(offsets, sorted(offsets))
        self.assertIn('code == 75 && output.isEmpty()', api)
        self.assertNotIn('warm.code == 2', launcher)
        self.assertIn('diagnostics.none { it.startsWith("LAUNCH_CURRENT ") }', api)

    def test_desktop_handoff_preserves_root_and_session_boundary(self):
        from xml.etree import ElementTree
        manifest = ElementTree.parse(ROOT/'webview/AndroidManifest.xml')
        android = '{http://schemas.android.com/apk/res/android}'
        providers = [n for n in manifest.findall('application/provider')
                     if n.get(android+'name') == '.DesktopHandoffProvider']
        self.assertEqual([n.get(android+'exported') for n in providers], ['false'])
        launcher = (JAVA/'LauncherActivity.kt').read_text(encoding='utf8')
        dex = (ROOT/'dex/app/src/main/java/com/xayah/dex/AppListReturn.java').read_text(encoding='utf8')
        console = (ROOT/'rust/src/ui/web_console.rs').read_text(encoding='utf8')
        self.assertIn('Binder.getCallingUid() != 0', launcher)
        self.assertNotIn('gate.get(', launcher)
        self.assertIn('val delivery = gate.thenApply { it }', launcher)
        self.assertIn('delivery.thenAccept', launcher)
        self.assertEqual(launcher.count('SPEEDBACKUP_DESKTOP_HANDOFF=1'), 2)
        self.assertIn('console.substringBefore("/#") != host', launcher)
        self.assertLess(launcher.index('!launcher.unlocked()'), launcher.index('launcher.startActivity(view)'))
        self.assertIn('DESKTOP_READY {endpoint}', console)
        self.assertIn('DESKTOP_READY ', launcher)
        self.assertIn('DESKTOP_TARGET', dex)
        self.assertIn('DESKTOP_TARGET', console)
        self.assertLess(dex.index('if(!verify(info))', dex.index('String url=args[0]')),
                        dex.index('if(desktopRequest && desktopOrigin)'))
        self.assertIn('call(atm,"startActivityAsUser"', dex)

    def test_parallel_origin_preserves_the_desktop_snapshot(self):
        console = (ROOT/'rust/src/ui/web_console.rs').read_text(encoding='utf8')
        dex = (ROOT/'dex/app/src/main/java/com/xayah/dex/AppListReturn.java').read_text(encoding='utf8')
        setup = console[console.index('let standby =', console.index('let direct = desktop_requested()')):console.index('let metadata_ms = clock.elapsed()')]
        self.assertIn('if direct {', setup)
        self.assertNotIn('ro.build.version.sdk', setup)
        self.assertLess(setup.index('"--origin-standby"'), setup.index('"--desktop-parallel"'))
        self.assertIn('"--desktop"', setup)
        branch = dex[dex.index('if(parallelOrigin){'):dex.index('} else ensureOrigin(name,owner,identity,expected);')]
        for check in ('ownLauncher(expected)', 'expected.id', 'expected.user', 'expected.display',
                      'expected.base', 'expected.top', 'ORIGIN_READY', 'originCommand(name,identity,"PROBE")'):
            self.assertIn(check, branch)
        owner = dex[dex.index('void originServer('):dex.index('System.out.println("ORIGIN_READY")')]
        for check in ('original.token==null', 'checkAncestor(owner,original)', 'origin changed before capture',
                      'UiSocketLabel.bind(name,original.user)'):
            self.assertIn(check, owner)
        self.assertLess(console.index('prepared.activate_origin(server)'), console.index('prepared.view_access(true)'))

    def test_navigation_keys_share_the_visible_parent(self):
        menu = (JAVA/'NativeMenuPage.kt').read_text(encoding='utf8')
        editor = (JAVA/'NativeEditorPage.kt').read_text(encoding='utf8')
        history = (JAVA/'NativeBackHistory.kt').read_text(encoding='utf8')
        self.assertIn('private fun routeGroup()=group', menu)
        self.assertNotIn('routeGroup()=if(panel', menu)
        self.assertIn('val documentRoot=routeGroup().isEmpty()', menu)
        self.assertIn('panel==2->1', menu)
        for line in menu.splitlines():
            if 'menuRoute(' in line:
                self.assertNotIn('$group', line)
        render = editor[editor.index('override fun render(model:JSONObject)'):]
        self.assertLess(render.index('selection.page.coerceIn('), render.index('val baseRoute='))
        self.assertIn('put("sectionRoute",baseRoute)', render)
        self.assertIn('live!==lastParent', history)

    def test_deployment_excludes_other_launchers_until_exit(self):
        # The Android unit test exercises flock on the real deployment helper.
        body=(ROOT/'rust/src/runtime/deployment.rs').read_text(encoding='utf8')
        self.assertIn('fn lease_excludes_another_launcher_until_release()',body)
        launch = body.index('.args(["speedscan", "console-start"])')
        self.assertLess(body.index('let _lease = lock('), launch)
        self.assertLess(body.index('publish(&root, dir, release)?'), launch)
        self.assertIn('.status()?', body[launch:body.index('fn still_owner')])
        self.assertIn('disk.ino() == running.ino()', body)
        self.assertNotIn('drop(_lease)',body)
        self.assertIn('speedscan update-lease',(JAVA/'ApkInstallActivity.kt').read_text(encoding='utf8'))

if __name__ == '__main__':
    unittest.main()
