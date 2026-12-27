//! Direct RootDaemon and cgfreezer calls. Token journals survive worker loss.
use super::super::super::shell_helpers as helpers;
use super::*;
use crate::io_trace::IoTrace;
use crate::unixsock::root_daemon_client as root;
use std::os::unix::fs::FileTypeExt;

const OBS: &str = ".speedbackup_process_observer_tokens";
const NET: &str = ".speedbackup_uid_netblock_tokens";
const CG: &str = ".speedbackup_cgroup_freezer_tokens";
const BATCH: &str = ".speedbackup_process_observer_batch_tokens";
const PKGS: &str = ".speedbackup_process_observer_batch_pkgs";
fn check(b: bool) -> Result {
    if b {
        Ok(())
    } else {
        Err(invalid())
    }
}
fn enabled(s: &str) -> bool {
    matches!(
        s,
        "1" | "true" | "TRUE" | "on" | "ON" | "yes" | "YES" | "enable" | "ENABLE"
    )
}
fn disabled(s: &str) -> bool {
    matches!(
        s,
        "0" | "false" | "FALSE" | "off" | "OFF" | "no" | "NO" | "disable" | "DISABLE"
    )
}
fn setting(key: &str) -> Result<String> {
    let (name, default) = match key {
        "user" => return Ok(root::current_user()),
        "combined" => ("SPEEDBACKUP_WCHAN_COMBINED_QUERY", "1"),
        "refreeze-ms" => ("SPEEDBACKUP_CGROUP_FREEZER_WCHAN_REFREEZE_TIMEOUT_MS", ""),
        "thaw-ms" => ("SPEEDBACKUP_CGROUP_FREEZER_WCHAN_THAW_TIMEOUT_MS", ""),
        "after-sweep" => ("SPEEDBACKUP_CGROUP_FREEZER_SWEEP_AFTER_CLEAN_STOP", ""),
        "log" => ("SPEEDBACKUP_PROCESS_OBSERVER_LOG_MODE", ""),
        "policy" => ("SPEEDBACKUP_PROCESS_OBSERVER_POLICY", "smart"),
        "action" => ("SPEEDBACKUP_PROCESS_OBSERVER_ACTION", ""),
        "hard" => ("SPEEDBACKUP_CGROUP_FAST_SETTLE_PACKAGES", ""),
        "netmode" => ("SPEEDBACKUP_UID_NETBLOCK_MODE", "netpolicy"),
        "verify-start" => ("SPEEDBACKUP_PROCESS_OBSERVER_START_STATUS_VERIFY", ""),
        "verify-stop" => ("SPEEDBACKUP_PROCESS_OBSERVER_STOP_STATUS_VERIFY", ""),
        "cap-gate" => ("SPEEDBACKUP_PROCESS_OBSERVER_BATCH_CAP_GATE", ""),
        "stream" => ("_RESTORE_STREAM", ""),
        "wide" => ("SPEEDBACKUP_RESTORE_GUARD_SESSION_ALLOW_WIDE_COMPARE", ""),
        "home-on" => ("SPEEDBACKUP_CGROUP_FAST_SETTLE_DEFAULT_HOME", ""),
        "ime-on" => ("SPEEDBACKUP_CGROUP_FAST_SETTLE_DEFAULT_IME", ""),
        "direct" => ("SPEEDBACKUP_RESTORE_GUARD_SESSION_DIRECT_DEX", ""),
        _ => return Err(invalid()),
    };
    Ok(std::env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.into()))
}
fn debug<'a>(j: &'a Session) -> &'a Path {
    if j.debug.is_dir() {
        j.debug
    } else {
        j.tmp
    }
}
fn optional(p: &Path) -> Result<String> {
    match read(p).optional_at("guard.read", p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        v => v,
    }
}
fn remove(p: &Path) -> Result {
    match fs::remove_file(p).optional_at("guard.unlink", p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        v => v,
    }
}
fn replace(j: &Session, path: &Path, content: &str) -> Result {
    check(path.parent() == Some(j.tmp))?;
    if content.is_empty() {
        remove(path)?
    } else {
        crate::speedscan::publish_file::publish_journal(content.as_bytes(), path)
            .at("guard.journal.publish", path)?;
    }
    // A completed rename is visible even if the directory flush fails.
    // Retry without publishing a second token. A persistent I/O failure
    // must stop admission before the launcher can depend on this journal.
    let sync = || File::open(j.tmp).and_then(|dir| dir.sync_all());
    if let Err(error) = sync() {
        crate::io_trace::report("guard.directory.sync", &j.tmp.to_string_lossy(), &error);
        if let Err(retry) = sync() {
            if !matches!(retry.raw_os_error(), Some(22 | 95)) {
                return Err(retry).at("guard.journal.visible_not_durable", path);
            }
        }
    }
    Ok(())
}
fn append(j: &Session, path: &Path, rows: &str) -> Result {
    let mut raw = optional(path)?;
    check(raw.is_empty() || raw.ends_with('\n'))?;
    raw.push_str(rows);
    replace(j, path, &raw)
}
fn without(raw: &str, col: usize, keys: &BTreeSet<&str>) -> String {
    raw.split_inclusive('\n')
        .filter(|line| {
            !line
                .trim_end_matches('\n')
                .split('\t')
                .nth(col)
                .is_some_and(|v| keys.contains(v))
        })
        .collect()
}
fn prune(j: &Session, path: &Path, keys: &BTreeSet<&str>) -> Result {
    let raw = optional(path)?;
    let next = without(&raw, 0, keys);
    if raw != next {
        replace(j, path, &next)?
    }
    Ok(())
}
fn progress(n: usize, total: usize, title: &str, tag: &str) -> Result {
    progress_step(true, [&n.to_string(), &total.to_string(), title, tag])?;
    Ok(())
}
fn valid(v: &str) -> bool {
    !v.is_empty() && clean(v) && !v.contains('\t')
}
#[path = "../android/audio_playback.rs"]
pub(super) mod audio_playback;
#[path = "freezer_transaction.rs"]
mod freezer_transaction;
pub(crate) use freezer_transaction::operation_result as read_result;
#[path = "guard_lifecycle.rs"]
mod guard_lifecycle;
use crate::guard_policy;
use freezer_transaction::{operation_result, Start};
fn record(out: &Path, op: &str, state: &str) -> Result<Vec<String>> {
    operation_result(&read(out)?, op, state)
}
fn control(command: &str, out: &Path) -> Result<u8> {
    let socket = startup::guard_socket()?;
    Ok(root::control(socket, command, text(out)?))
}
fn safe_name(s: &str) -> String {
    s.chars()
        .map(|c| if "/\\ :\t\r\n".contains(c) { '_' } else { c })
        .filter(|c| c.is_ascii_alphanumeric() || "._+-".contains(*c))
        .take(96)
        .collect()
}
fn log_path(dir: &Path, legacy: bool, pkg: &str, entry: &str, stage: &str) -> PathBuf {
    if legacy {
        return dir.join(format!(
            "process_observer_{}_{}_{}.log",
            safe_name(pkg),
            safe_name(entry),
            safe_name(stage)
        ));
    }
    let kind = [stage, entry]
        .iter()
        .find_map(|s| {
            if s.contains("restore") {
                Some("restore")
            } else if s.contains("backup") {
                Some("backup")
            } else {
                None
            }
        })
        .unwrap_or("other");
    dir.join(format!("process_observer_{kind}_app_scope.log"))
}
fn env_value(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}
fn self_package(pkg: &str) -> Result<bool> {
    Ok(match pkg {
        "bin.mt.plus" | "bin.mt.plus.canary" => true,
        "com.termux" => {
            crate::session_config::current().restore_active != "1"
                || crate::session_config::current().termux_nonhost != "1"
                || !crate::speedscan::terminal_host::runtime_paths_safe()
        }
        _ => false,
    })
}
#[derive(Default)]
struct Roles {
    home: String,
    ime: String,
    dangerous: bool,
}
impl Roles {
    fn load(j: &Session, restore: bool) -> Result<Self> {
        if !restore {
            return Ok(Self::default());
        }
        Ok(Self {
            home: appstate_run::protected_role(j, "home")?,
            ime: match pinned_ime(j.tmp, &startup::user()?)? {
                Some(ime) => ime,
                None => appstate_run::protected_role(j, "ime")?,
            },
            dangerous: enabled(&env_value(
                "SPEEDBACKUP_RESTORE_HOME_IME_ALLOW_DANGEROUS_GUARD",
            )),
        })
    }
    fn target(&self, p: &str) -> bool {
        p == self.home || p == self.ime
    }
    fn guarded(&self, p: &str) -> bool {
        !self.dangerous && (self.target(p) || guard_policy::home_or_ime(p))
    }
    fn skip(&self, p: &str) -> bool {
        guard_policy::critical(p)
            || self.guarded(p)
            || (!self.dangerous && p == "com.sec.android.app.launcher")
    }
}
const IME_PIN: &str = ".restore_ime_pin";

// A force-stop can synchronously change DEFAULT_INPUT_METHOD. The extractor
// runs in a separate process. Keep it on the original protected-writer path.
// This hint cannot authorize a write without the live, exact freezer token.
fn pinned_ime(tmp: &Path, user: &str) -> Result<Option<String>> {
    let row = optional(&tmp.join(IME_PIN))?;
    if row.is_empty() { return Ok(None); }
    let (id, pkg) = row.split_once('\t').ok_or_else(invalid)?;
    check(id == user && crate::speedscan::process_helpers::is_valid_android_pkg(pkg))?;
    Ok(Some(pkg.into()))
}

// The writer pin is scoped to a single row. On an early return the
// selection itself stays in this session until the batch releases guards.
pub(super) struct ImePin(PathBuf);
impl Drop for ImePin {
    fn drop(&mut self) {
        if remove(&self.0).is_err() { log::error!("RESTORE_IME_PIN_REMOVE_FAILED"); }
    }
}
pub(super) struct ImeSelection {
    user: String,
    socket: String,
    saved: String,
    fallback: Option<String>,
    release_uncertain: bool,
}
impl ImeSelection {
    fn matches(&self, pkg: &str) -> bool {
        self.saved.split_once('/').map(|v| v.0) == Some(pkg)
    }
    fn before_stop(&mut self, current: &str) -> bool {
        if self.fallback.as_deref() != Some(current) { self.fallback = None; }
        current == self.saved
    }
    fn remember(&mut self, observed: Option<String>) {
        self.fallback = observed.filter(|value| value != &self.saved);
    }
    // A failed first stop is NOT proof. Only promote its observation
    // after the rebound stop was verified, with the same replacement
    // selected both immediately before that stop and after its receipt.
    fn confirm_rebound(&mut self, first: &str, before: &str, after: Option<String>) {
        if first == before && after.as_deref() == Some(first) { self.remember(after); }
    }
    fn release_failed(&mut self, pkg: &str) {
        if self.matches(pkg) { self.release_uncertain = true; }
    }
}
fn ime_before_stop(j: &Session, pkg: &str) -> Option<(bool, String)> {
    let mut pending = j.restore_docs.ime_selection.borrow_mut();
    let s = pending.as_mut().filter(|s| s.matches(pkg))?;
    let current = crate::android_settings::default_ime(&s.socket, &s.user).ok()?;
    Some((s.before_stop(&current), current))
}
pub(super) fn ime_selected(j: &Session, pkg: &str) -> bool {
    ime_before_stop(j, pkg).is_some_and(|(selected, _)| selected)
}
// An APK update and either verified stop can switch the keyboard. Never
// adopt a value first seen later during extraction or at a batch retry.
pub(super) fn record_ime_stop(j: &Session, observed: Option<String>) {
    if let Some(s) = j.restore_docs.ime_selection.borrow_mut().as_mut() {
        let current = observed.or_else(|| crate::android_settings::stopped_ime(&s.socket, &s.user, &s.saved).ok());
        s.remember(current);
    }
}
fn confirm_ime(
    pending: &mut Option<ImeSelection>,
    select: impl FnOnce(&mut ImeSelection) -> std::result::Result<bool, i32>,
) -> std::result::Result<bool, i32> {
    let selection = pending.as_mut().ok_or(74)?;
    if selection.release_uncertain { return Err(74); }
    let reselected = select(selection)?;
    // Both an already correct default and a read-back after set are verified.
    *pending = None;
    Ok(reselected)
}
pub(super) fn finish_ime(j: &Session, final_pass: bool) -> Result {
    let mut pending = j.restore_docs.ime_selection.borrow_mut();
    let Some(selection) = pending.as_ref() else { return Ok(()) };
    let pkg = selection.saved.split_once('/').ok_or_else(invalid)?.0;
    check(!j.restore_docs.release_uncertain.get()
        && restore_token(&optional(&j.tmp.join(CG))?, pkg)?.is_none()
        && !app_watched(&optional(&j.tmp.join(OBS))?, pkg))?;
    let user = selection.user.clone();
    let result = confirm_ime(&mut pending, |s| {
        crate::android_settings::reselect_ime(&s.socket, &s.user, &s.saved, &mut s.fallback)
    });
    let _ = log(crate::sblog::optional(result.is_ok()), &format!(
        "RESTORE_IME_SELECTION user={user} verified={} reselected={} final={final_pass}",
        result.is_ok(), result == Ok(true),
    ));
    if result.is_err() && !final_pass {
        let _ = ui_raw((log::Level::Warn, "2"), &tr("暫時無法確認原輸入法，收尾時會再試。"));
    }
    Ok(())
}
#[test]
fn ime_retry_retires_only_after_verified_selection() {
    for changed in [true, false] {
        let mut pending = Some(ImeSelection {
            user: "10".into(),
            socket: "socket".into(),
            saved: "com.keys/.Original".into(),
            fallback: Some("com.vendor/.Other".into()),
            release_uncertain: false,
        });
        for _ in 0..2 {
            assert_eq!(confirm_ime(&mut pending, |_| Err(74)), Err(74));
            assert!(pending.is_some());
        }
        assert_eq!(confirm_ime(&mut pending, |s| {
            assert_eq!(s.user, "10");
            assert_eq!(s.socket, "socket");
            assert_eq!(s.saved, "com.keys/.Original");
            assert_eq!(s.fallback.as_deref(), Some("com.vendor/.Other"));
            Ok(changed)
        }), Ok(changed));
        assert!(pending.is_none());
    }
}

#[test]
fn ime_rebound_requires_the_same_replacement_around_verified_stop() {
    let saved = "com.keys/.Original";
    let first = "com.vendor/.Other";
    let user = "com.third/.User";
    let mut s = ImeSelection {
        user: "10".into(), socket: "socket".into(), saved: saved.into(),
        fallback: None, release_uncertain: false,
    };
    assert!(s.before_stop(saved));
    assert!(!s.before_stop(first));
    assert_eq!(s.fallback, None); // no second receipt yet
    s.confirm_rebound(first, first, None);
    s.confirm_rebound(first, user, Some(first.into()));
    s.confirm_rebound(first, first, Some(user.into()));
    assert_eq!(s.fallback, None);
    s.confirm_rebound(first, first, Some(first.into()));
    assert_eq!(s.fallback.as_deref(), Some(first));
    assert!(!s.before_stop(user));
    assert!(!s.before_stop(first));
    assert_eq!(s.fallback, None);
}

#[test]
fn ime_unknown_app_release_stays_blocked_across_batch_retries() {
    let mut s = ImeSelection {
        user: "10".into(), socket: "socket".into(), saved: "com.keys/.Original".into(),
        fallback: Some("com.vendor/.Other".into()), release_uncertain: false,
    };
    s.release_failed("com.keys.extra");
    assert!(!s.release_uncertain);
    s.release_failed("com.keys");
    let mut pending = Some(s);
    for _ in 0..2 {
        assert_eq!(confirm_ime(&mut pending, |_| panic!("unconfirmed release")), Err(74));
        assert!(pending.is_some());
    }
}

pub(super) fn pin_ime(j: &Session, pkg: &str) -> Result<Option<ImePin>> {
    if guard_policy::critical(pkg) || self_package(pkg)? || appstate_run::protected_role(j, "ime")? != pkg {
        return Ok(None);
    }
    let user = startup::user()?;
    check(user == root::current_user())?;
    let socket = j.config.sb_root_socket.clone();
    let saved = crate::android_settings::default_ime(&socket, &user).map_err(|_| invalid())?;
    if saved.split_once('/').map(|a| a.0) != Some(pkg) { return Ok(None); }
    let path = j.tmp.join(IME_PIN);
    let mut pending = j.restore_docs.ime_selection.borrow_mut();
    check(pending.is_none() && !path.try_exists()?)?;
    replace(j, &path, &format!("{user}\t{pkg}"))?;
    *pending = Some(ImeSelection { user, socket, saved, fallback: None, release_uncertain: false });
    Ok(Some(ImePin(path)))
}

struct Policy {
    legacy: bool,
    policy: String,
    action: String,
    hard: String,
}
impl Policy {
    fn load() -> Result<Self> {
        Ok(Self {
            legacy: matches!(setting("log")?.as_str(), "legacy" | "per-app" | "package"),
            policy: setting("policy")?,
            action: setting("action")?,
            hard: setting("hard")?,
        })
    }
    fn action(&self, pkg: &str, restore: bool, batch: bool, roles: &Roles, freezer: &str) -> String {
        if !batch && guard_policy::selected_role(pkg, &roles.home, &roles.ime, freezer) {
            return "role-freeze".into();
        }
        if guard_policy::never(pkg) || guard_policy::frozen_writer(pkg, &roles.home, &roles.ime) {
            return "monitor".into();
        }
        let configured = if self.action.is_empty() { &self.policy } else { &self.action };
        if matches!(configured.as_str(), "monitor" | "log" | "off" | "none" | "disable") {
            return configured.clone();
        }
        // Before a restore owner exists, never freeze a live writer.
        // After admission the primary lease takes precedence over this fallback.
        if !restore && guard_policy::freezer_enabled(freezer) {
            return "cgroup-freeze".into();
        }
        if !self.action.is_empty() && !matches!(self.action.split(':').next(),
            Some("freeze" | "cgroup-freeze" | "guard-freeze" | "freeze-cgroup")) {
            return self.action.clone();
        }
        if batch && restore { "guard-stop:nologd" } else { "guard-stop" }.into()
    }
}
#[test]
fn observer_does_not_freeze_before_restore_stop() {
    let policy = Policy { legacy: false, policy: "smart".into(), action: String::new(), hard: "org.risk".into() };
    let roles = Roles { home: "org.home".into(), ime: "org.ime".into(), dangerous: false };
    for pkg in ["org.risk", "org.ordinary", "com.tencent.mobileqq"] {
        for batch in [true, false] {
            assert_eq!(policy.action(pkg, false, batch, &roles, "auto"), "cgroup-freeze");
            assert!(policy.action(pkg, true, batch, &roles, "auto").starts_with("guard-stop"));
            for disabled in ["none", "0", "off"] {
                assert_eq!(policy.action(pkg, false, batch, &roles, disabled), "guard-stop");
            }
        }
    }
    for pkg in ["org.home", "org.ime"] {
        for restore in [true, false] {
            assert_eq!(policy.action(pkg, restore, false, &roles, "auto"), "role-freeze");
            assert_eq!(policy.action(pkg, restore, false, &roles, "off"), "monitor");
        }
    }
    for pkg in ["org.home", "org.ime", "android", "com.miui.home"] {
        assert_eq!(policy.action(pkg, false, true, &roles, "all"), "monitor");
    }
}
fn inactive(action: &str) -> bool {
    matches!(action, "" | "none" | "off" | "disable")
}
fn acquire(
    j: &Session,
    pkg: &str,
    label: &str,
    entry: &str,
    stage: &str,
    scope: &str,
) -> Result<Option<String>> {
    if pkg.is_empty() || self_package(pkg)? {
        return Ok(None);
    }
    let net = scope == "net";
    let (action, path, op, key) = if net {
        (
            setting("netmode")?,
            debug(j).join(format!(
                "uid_netblock_{}_{}.log",
                safe_name(pkg),
                safe_name(stage)
            )),
            "uidnet-start",
            NET,
        )
    } else {
        let policy = Policy::load()?;
        let action = policy.action(
            pkg,
            stage == "restore_app_scope",
            false,
            &Roles::load(j, true)?,
            &j.config.cgroup_freezer,
        );
        if inactive(&action) {
            return Ok(None);
        }
        if enabled(&setting("verify-start")?) {
            let _ = observe_guard(j, pkg, &format!("{stage}_{scope}_before_start"), true);
        }
        (
            action,
            log_path(debug(j), policy.legacy, pkg, entry, stage),
            "observer-start",
            OBS,
        )
    };
    let path = text(&path)?;
    check(
        [pkg, entry, stage, path, &action].iter().all(|s| valid(s))
            && clean(label)
            && !label.contains('\t'),
    )?;
    let out = j.root.join("start");
    let rc = root::hidden(
        if net {
            "uidNetBlockStart"
        } else {
            "processObserverStart"
        },
        &[&root::current_user(), pkg, &action, path],
        &out,
    )?;
    let success = if rc == 0 {
        record(&out, op, "ok").ok()
    } else {
        None
    };
    let acquired = success.is_some();
    let fields = match success {
        Some(v) => v,
        None if net => {
            let f = record(&out, op, "failed")?;
            check(f[6] == "false" && f[7] == "false" && f[8] == setting("user")? && f[9] == pkg)?;
            f
        }
        None => return Err(invalid()),
    };
    let token = &fields[0];
    check(token.parse::<u32>().is_ok_and(|n| n > 0))?;
    let row = if net {
        format!("{token}\t{pkg}\t{label}\t{stage}\t{path}\n")
    } else {
        format!("{token}\t{pkg}\t{label}\t{entry}\t{stage}\t{path}\t{scope}\n")
    };
    if let Err(e) = append(j, &j.tmp.join(key), &row) {
        let _ = release(j, key, token, pkg, entry, "journal-failure");
        return Err(e);
    }
    if !acquired {
        if release(j, key, token, pkg, entry, "start-failure").is_err() {
            return fail_raw(&format!("{pkg} · {}", tr("網路阻斷啟動失敗，保留復原記錄"))).map(|_| None);
        }
        return fail_raw(&format!("{pkg} · {}", tr("網路阻斷啟動失敗，已復原"))).map(|_| None);
    }
    Ok(Some(token.clone()))
}

use std::cell::RefCell;

#[derive(Default)]
struct Held {
    observer: Option<String>,
    freezer: Option<String>,
    net: Option<String>,
    paused: bool,
}

fn excluded_target(j: &Session, pkg: &str) -> Result<bool> {
    Ok(guard_policy::never(pkg) || guard_policy::frozen_writer(
        pkg, &appstate_run::protected_role(j, "home")?, &appstate_run::protected_role(j, "ime")?,
    ))
}

pub(super) struct BackupGuard<'a> {
    j: &'a Session<'a>,
    pkg: &'a str,
    label: &'a str,
    marker: PathBuf,
    restore: bool,
    run: String,
    held: RefCell<Held>,
    released: std::cell::Cell<bool>,
    uncertain: std::cell::Cell<bool>,
}
impl<'a> BackupGuard<'a> {
    pub(super) fn open(j: &'a Session<'a>, pkg: &'a str, label: &'a str) -> Result<Self> {
        check(
            !pkg.is_empty()
                && pkg
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._".contains(&c)),
        )?;
        let marker = j.tmp.join(format!(
            ".app_local_read_released_{}",
            pkg.replace('.', "_")
        ));
        remove(&marker)?;
        let mut run = crate::session_config::current().run_tmpdir.clone();
        if run.is_empty() {
            run = text(j.tmp)?.to_owned()
        }
        check(Path::new(&run).is_absolute())?;
        Ok(Self {
            j,
            pkg,
            label,
            marker,
            restore: false,
            run,
            held: Default::default(),
            released: Default::default(),
            uncertain: Default::default(),
        })
    }
    pub(super) fn owns(&self, pkg: &str) -> bool {
        self.pkg == pkg && !self.released.get()
    }
    pub(super) fn frozen(&self) -> bool {
        self.held.borrow().freezer.is_some()
    }
    fn batch(&self) -> Result<Option<(String, String)>> {
        let inherited = crate::session_config::current().process_observer_batch_active == "1";
        let path = |key: &str, name: &str| {
            let raw = env_value(key);
            if inherited && !raw.is_empty() {
                PathBuf::from(raw)
            } else {
                self.j.tmp.join(name)
            }
        };
        let state = path("PROCESS_OBSERVER_BATCH_STATE", BATCH);
        let packages = path("PROCESS_OBSERVER_BATCH_PKGS", PKGS);
        if !optional(&state)?.is_empty()
            && optional(&packages)?
                .lines()
                .any(|l| l.split('\t').next() == Some(self.pkg))
        {
            Ok(Some((text(&state)?.into(), text(&packages)?.into())))
        } else {
            Ok(None)
        }
    }
    pub(super) fn policy(&self, freeze: &str, net: &str) -> Result<String> {
        let role = |kind: &str| {
            if self.restore && kind == "ime" {
                if let Some(ime) = pinned_ime(self.j.tmp, &startup::user()?)? { return Ok(ime); }
            }
            appstate_run::protected_role(self.j, kind)
        };
        let flags = guard_policy::classify_request(guard_policy::PolicyInput {
            pkg: self.pkg,
            restore: if self.restore { "1" } else { "0" },
            home: &role("home")?,
            ime: &role("ime")?,
            use_home: &crate::session_config::current().cgroup_fast_settle_default_home,
            use_ime: &crate::session_config::current().cgroup_fast_settle_default_ime,
            extra_fast: &crate::session_config::current().cgroup_fast_settle_packages,
            extra_risk: &crate::session_config::current().process_observer_high_risk_packages,
            freeze,
            net: &crate::session_config::current().uid_netblock,
            net_policy: net,
        })
        .ok_or_else(invalid)?;
        Ok(flags)
    }
    fn app<'b>(&self, socket: &'b str, user: &'b str, verify: &'b str) -> Package<'b>
    where
        'a: 'b,
    {
        Package {
            client: root::Client { socket },
            user,
            name: self.pkg,
            verify: if verify.is_empty() { "700" } else { verify },
        }
    }
    pub(super) fn freeze(&self) -> Result {
        self.freeze_mode(false)
    }
    fn freeze_mode(&self, writer: bool) -> Result {
        check(!writer || self.restore)?;
        let _scope = crate::sblog::scope(self.pkg, "freeze");
        log::debug!("freeze requested restore={}", self.restore);
        let j = self.j;
        if self_package(self.pkg)? || self.frozen() {
            return Ok(());
        }
        if !crate::session_config::current().audio_playback_file.is_empty()
            && audio_playback::Playback::default().blocks(self.pkg)?
        {
            return Ok(());
        }
        let checkpoint = |old, phase| {
            crate::speedscan::daemon_health::TaskFence::check(old, false, false, phase, || {
                startup::running().unwrap_or(false)
            })
        };
        let prior = if !crate::session_config::current().sb_root_socket.is_empty()
            && !crate::session_config::current().run_tmpdir.is_empty()
        {
            Some(checkpoint(None, "before_freeze")?)
        } else {
            None
        };
        startup::ensure_root(j.tmp, false)?;
        if let Some(old) = prior {
            check(checkpoint(Some(old), "freeze_admission")? == old)?;
        }
        let user = root::current_user();
        check(user == startup::user()?)?;
        let socket = crate::session_config::current().sb_root_socket.clone();
        // The daemon discovers live PIDs and owns the idle session too.
        // A foreground hint must never gate arming an empty scope.
        let pin = if self.restore {
            crate::unixsock::guard_pin::run(&socket, &self.run)
        } else {
            crate::unixsock::guard_pin::backup_read(&socket, &self.run, &user, self.pkg)
        };
        check(pin == 0)?;
        let (stage, mode) = if self.restore {
            ("restore_app_scope", if writer { "protect-writes" } else { "respawn-guard" })
        } else {
            ("backup_app_scope", "")
        };
        let token = j.isolated("app-freeze", |job| {
            freeze_token(job, self.pkg, self.label, stage, "-1", mode)
        })?;
        self.held.borrow_mut().freezer = token;
        Ok(())
    }
    pub(super) fn stop_app(&self) -> Result<bool> {
        check(!self.released.get())?;
        if self.frozen() || self_package(self.pkg)? || excluded_target(self.j, self.pkg)? {
            return Ok(true);
        }
        if !crate::session_config::current().audio_playback_file.is_empty()
            && audio_playback::Playback::default().blocks(self.pkg)?
        {
            return Ok(false);
        }
        let user = root::current_user();
        check(user == startup::user()?)?;
        let socket = crate::session_config::current().sb_root_socket.clone();
        let timeout = crate::session_config::current().force_stop_verify_timeout_ms.clone();
        let app = self.app(&socket, &user, &timeout);
        let id = user.parse::<u32>().map_err(|_| invalid())?;
        if startup::ensure_root(self.j.tmp, false).is_ok() {
            if enabled(crate::session_config::options().opt_speedbackup_kill_app_top_status_verify()) {
                let _ = observe_guard(self.j, self.pkg, "kill_app_before", true);
            }
            match app.live() {
                Some((false, _)) => return Ok(true),
                Some((true, _)) => {
                    if app.stop_for_prepare(id) {
                        ui("1", "事件瞬殺成功")?;
                        return Ok(true);
                    }
                    let mode = crate::session_config::options().opt_speedbackup_live_app_pause_mode().to_owned();
                    let mode = if mode.is_empty() {
                        crate::session_config::options().opt_speedbackup_live_app_pause().to_owned()
                    } else {
                        mode
                    };
                    if matches!(
                        mode.as_str(),
                        "1" | "true" | "TRUE" | "yes" | "YES" | "auto" | "pause" | "PAUSE"
                    ) && !guard_policy::never(self.pkg)
                        && !self.held.borrow().paused
                        && crate::cgfreezer::guard_pause::change(Path::new(&self.run), crate::cgfreezer::guard_pause::PauseAction::Hold(self.pkg, &user)).is_ok()
                    {
                        self.held.borrow_mut().paused = true;
                        ui((log::Level::Warn, "2"), "事件瞬殺失敗，已改用暫停進程")?;
                        return Ok(true);
                    }
                }
                None => (),
            }
        }
        ui("0", "事件瞬殺失敗")?;
        if self.restore {
            ui_raw(
                "0",
                &format!("{}{}", self.label, tr(" 停止後又被喚醒，已略過此項恢復")),
            )?;
        } else {
            ui_raw(
                (log::Level::Warn, "2"),
                &format!(
                    "{}{}",
                    self.label,
                    tr(" 停止後又被喚醒，繼續封裝並記錄凍結異常")
                ),
            )?;
        }
        Ok(false)
    }
    pub(super) fn watch(&self, net: bool) -> Result {
        if self_package(self.pkg)? {
            return Ok(());
        }
        let watch =
            !disabled(&crate::session_config::current().process_observer_guard) && self.batch()?.is_none();
        if !net && !watch {
            return Ok(());
        }
        startup::ensure_root(self.j.tmp, false)?;
        let stage = if self.restore {
            "restore_app_scope"
        } else {
            "backup_app_scope"
        };
        let start = |kind| {
            self.j.isolated("app-observer", |job| {
                acquire(job, self.pkg, self.label, "app", stage, kind)
            })
        };
        if net {
            match start("net") {
                Ok(token) => self.held.borrow_mut().net = token,
                Err(e) => {
                    log(log::Level::Warn, &format!(
                        "BACKUP_NET_GUARD_FAILED pkg={} kind={:?}",
                        self.pkg,
                        e.kind()
                    ))?;
                }
            }
        }
        if watch {
            self.held.borrow_mut().observer = start("app")?;
        }
        Ok(())
    }
    pub(super) fn finish(&self, early: bool) -> Result {
        // The app owner releases after publication and metadata, never on
        // the last WebDAV producer receipt while work is still pending.
        if early && !self.restore { return Ok(()); }
        if self.released.get() {
            return Ok(());
        }
        // The daemon may have consumed a subset of tokens before losing
        // its reply. Only the durable recovery journal may select them again.
        check(!self.uncertain.get())?;
        let mut held = self.held.borrow_mut();
        if early
            && (held.paused
                || !matches!(
                    crate::session_config::options().opt_speedbackup_guard_release_dex().to_owned().as_str(),
                    "" | "1"
                ))
        {
            return Ok(());
        }
        let (batch, packages) = if self.restore { None } else { self.batch()? }
            .unwrap_or_else(|| ("-".into(), "-".into()));
        if early
            || held.observer.is_some()
            || held.freezer.is_some()
            || held.net.is_some()
            || batch != "-"
        {
            let cfg = self.j.config;
            let rc = guard_lifecycle::release_guard(guard_lifecycle::Release {
                dir: text(self.j.tmp)?,
                socket: &cfg.sb_root_socket,
                user: &root::current_user(),
                pidfile: &cfg.root_daemon_pid_file,
                dex: &connection::tool("classes.dex")?,
                start_lock: &cfg.root_daemon_start_lock,
                watchdog: &format!("{}/rootdex.pid", cfg.dex_watchdog_dir),
                scope: guard_lifecycle::Scope {
                    mode: "app", pkg: self.pkg,
                    observer: held.observer.as_deref().unwrap_or("0"),
                    cgroup: held.freezer.as_deref().unwrap_or("0"),
                    net: held.net.as_deref().unwrap_or("0"),
                    paused: "-", batch: &batch, packages: &packages,
                    marker: if early { text(&self.marker)? } else { "-" },
                },
            }).unwrap_or_else(|e| {
                log::error!("guard lifecycle: {e}");
                74
            });
            if rc != 0 {
                if held.freezer.is_some() {
                    guard_lifecycle::phase(log::Level::Error, self.pkg, "release_unknown");
                }
                self.uncertain.set(true);
                // Writer reaping already succeeded at this point. The pause
                // journal is independent of the observer/freezer receipt.
                if self.restore
                    && held.paused
                    && crate::cgfreezer::guard_pause::change(Path::new(&self.run), crate::cgfreezer::guard_pause::PauseAction::Resume(self.pkg)).is_ok()
                {
                    held.paused = false;
                }
                let _ = release_failure(Path::new(&self.run), self.pkg);
                return Err(invalid());
            }
            if held.freezer.is_some() {
                guard_lifecycle::phase(log::Level::Info, self.pkg, "released");
            }
            held.observer = None;
            held.freezer = None;
            held.net = None;
        }
        if held.paused {
            check(
                crate::cgfreezer::guard_pause::change(Path::new(&self.run), crate::cgfreezer::guard_pause::PauseAction::Resume(self.pkg)).is_ok(),
            )?;
            held.paused = false;
        }
        if early {
            // Acknowledged tokens are already retired. A missing receipt
            // prevents early completion, but must not replay those tokens.
            check(
                self.marker.symlink_metadata()?.is_file()
                    && release_marker(&read(&self.marker)?, self.pkg),
            )?;
            let _ = log(log::Level::Info, &format!(
                "APP_LOCAL_READ_RELEASE_DONE app={} package={} remoteResponsePending=1",
                self.label, self.pkg
            ));
        }
        self.released.set(true);
        Ok(())
    }
}
fn release_marker(body: &str, pkg: &str) -> bool {
    let mut lines = body.lines();
    lines.next().and_then(|line| line.strip_prefix("package=")) == Some(pkg)
        && lines.next() == Some("released=1")
        && lines.next().is_none()
}
#[test]
fn early_release_requires_exact_package_and_receipt() {
    assert!(release_marker("package=org.app\nreleased=1\n", "org.app"));
    for value in [
        "",
        "package=org.app\n",
        "package=org.app2\nreleased=1",
        "package=org.app\nreleased=1\nreleased=0",
    ] {
        assert!(!release_marker(value, "org.app"));
    }
}
fn release_failure(root: &Path, pkg: &str) -> Result {
    use std::os::unix::fs::OpenOptionsExt;
    check(root.is_absolute() && root.symlink_metadata()?.is_dir())?;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(root.join(".cgroup_freezer_warning"))?;
    writeln!(f, "reason=backup_worker_release_unconfirmed\npackage={pkg}")?;
    f.sync_all()
        .trace("guard.sync", ".cgroup_freezer_warning")?;
    fs::File::open(root)?.sync_all()
}
impl Drop for BackupGuard<'_> {
    fn drop(&mut self) {
        // Only the restore finalizer or the batch recovery barrier may
        // release these tokens after dirty writers have been reaped.
        if self.restore {
            return;
        }
        if self.finish(false).is_err() {
            let _ = release_failure(Path::new(&self.run), self.pkg);
            let _ = log(log::Level::Error, &format!(
                "BACKUP_GUARD_RELEASE_FAILED pkg={} action=recover-journal",
                self.pkg
            ));
        }
        if self.held.borrow().paused {
            let _ = crate::cgfreezer::guard_pause::change(Path::new(&self.run), crate::cgfreezer::guard_pause::PauseAction::Resume(self.pkg));
        }
        let _ = remove(&self.marker);
    }
}

fn app_watched(rows: &str, pkg: &str) -> bool {
    rows.lines().any(|row| {
        let mut parts = row.split('\t');
        parts
            .next()
            .is_some_and(|t| t.parse::<u32>().is_ok_and(|v| v > 0))
            && parts.next() == Some(pkg)
            && parts.nth(4) == Some("app")
    })
}
#[test]
fn payload_reuse_needs_matching_app_token() {
    let rows="17\torg.app\tApp\tapp\tbackup_app_scope\t/log\tapp\n18\torg.other\tOther\tuser\tbackup-dir-local\t/log\tpayload\n";
    assert!(app_watched(rows, "org.app"));
    assert!(!app_watched(rows, "org.ap"));
    assert!(!app_watched(rows, "org.other"));
    assert!(!app_watched(
        "0\torg.app\t-\tapp\tstage\t/log\tapp",
        "org.app"
    ));
}
pub(super) struct PayloadObserver<'a> {
    job: &'a Session<'a>,
    pkg: &'a str,
    entry: &'a str,
    token: Option<String>,
}
impl<'a> PayloadObserver<'a> {
    pub(super) fn start(
        job: &'a Session<'a>,
        pkg: &'a str,
        label: &str,
        entry: &'a str,
        stage: &str,
    ) -> Self {
        let mut guard = Self {
            job,
            pkg,
            entry,
            token: None,
        };
        if pkg.is_empty() || disabled(&crate::session_config::current().process_observer_guard) {
            return guard;
        }
        let outcome = job.isolated("payload-observer", |j| {
            if app_watched(&optional(&j.tmp.join(OBS))?, pkg) {
                return Ok(None);
            }
            let batch = crate::session_config::options().opt_process_observer_batch_pkgs().to_owned();
            let path = if crate::session_config::current().process_observer_batch_active == "1" && !batch.is_empty() {
                PathBuf::from(batch)
            } else {
                j.tmp.join(PKGS)
            };
            if (crate::session_config::current().process_observer_batch_active == "1"
                || !optional(&j.tmp.join(BATCH))?.is_empty())
                && optional(&path)?
                    .lines()
                    .any(|row| row.split('\t').next() == Some(pkg))
            {
                return Ok(None);
            }
            startup::ensure_root(j.tmp, false)?;
            acquire(j, pkg, label, entry, stage, "payload")
        });
        match outcome {
            Ok(token) => guard.token = token,
            Err(e) => {
                let _ = log(log::Level::Warn, &format!(
                    "PAYLOAD_OBSERVER_START_FAILED pkg={pkg} stage={stage} kind={:?}",
                    e.kind()
                ));
            }
        }
        guard
    }
    pub(super) fn stop(&mut self, code: u8) {
        let Some(token) = self.token.take() else {
            return;
        };
        let result = self.job.isolated("payload-stop", |j| {
            release(
                j,
                OBS,
                &token,
                self.pkg,
                self.entry,
                &format!("payload-rc-{code}"),
            )
        });
        if result.is_err() {
            let _ = log(log::Level::Warn, &format!(
                "PAYLOAD_OBSERVER_STOP_FAILED pkg={} recovery=journal",
                self.pkg
            ));
        }
    }
}
impl Drop for PayloadObserver<'_> {
    fn drop(&mut self) {
        self.stop(125)
    }
}

fn freezer_call(cmd: &str, params: &[&str]) -> Result<(u8, String)> {
    let socket = crate::session_config::inputs().text_sb_root_socket().map_err(io::Error::other)?;
    let args = params.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let client = root::Client { socket: &socket };
    let reply = if matches!(cmd, "cgroupFreezeStart" | "cgroupFreezeStop") {
        client.scope_args(cmd, &args)
    } else {
        client.args("hiddenapi", cmd, &args)
    }
    .map_err(|_| invalid())?;
    Ok((
        reply.code,
        String::from_utf8(reply.body).map_err(io::Error::other)?,
    ))
}

fn freezer_version(line: &str) -> &'static str {
    match member(line, "backend") {
        Some("v1") => " v1",
        Some("v2") => " v2",
        Some("v2+v1" | "v1+v2") => " v2+v1",
        _ => "",
    }
}

#[test]
fn only_report_known_freezer_versions() {
    for (field, expected) in [
        ("backend=v1", " v1"),
        ("backend=v2", " v2"),
        ("backend=v2+v1", " v2+v1"),
        ("backend=v1+v2", " v2+v1"),
        ("", ""),
        ("backend=", ""),
        ("backend=none", ""),
        ("backend=other", ""),
        ("backend=v2+other", ""),
        ("backend=v3", ""),
        ("backend=v1 backend=v2", ""),
    ] {
        let line = format!("CGROUP_FREEZER_SUMMARY stage=start {field} checked=1");
        assert_eq!(freezer_version(&line), expected);
    }
}

fn freezer_log(level: log::Level, raw: &str, stage: &str) {
    let persistent = crate::session_config::inputs().text_cgroup_freezer_batch_session_active().as_deref() == Ok("1");
    for line in raw.lines().filter(|s| {
        [
            "CGROUP_FREEZER_SUMMARY",
            "RESTORE_INITIAL_RENAME verified=true",
            "CGROUP_FREEZE_START_OK",
            "CGROUP_FREEZE_START_DONE ok=false",
            "CGROUP_FREEZE_STOP_DONE ok=false",
            "CGROUP_FREEZE_STOP_OK",
            "CGROUP_FREEZE_NATIVE_HELPER_SCAN",
            "CGROUP_FREEZE_DAEMON_ENSURE",
            "CGROUP_FREEZE_SCOPE",
        ]
        .iter()
        .any(|prefix| s.starts_with(prefix))
    }) {
        // The full line includes a token and is redacted. Keep a separate
        // allowlisted reason so a failed admission can be diagnosed safely.
        if line.starts_with("CGROUP_FREEZE_START_DONE ok=false") {
            let reason = match member(line, "reason") {
                Some(v @ ("pending_primary_recovery" | "audio_playback_guard" | "no_cgroup_root"
                    | "identity_unconfirmed" | "preflight_unconfirmed" | "native_freeze_uncertain"
                    | "rollback_pending" | "idle_scope_unconfirmed" | "backup_scope_unconfirmed"
                    | "partial_package_freeze" | "state_write_failed" | "rescan")) => v,
                Some("no_alive_pid") => "no_alive_pid",
                _ => "unknown",
            };
            if reason != "no_alive_pid" { let _ = log(level, &format!("GUARD_ADMISSION_FAILED reason={reason}")); }
        }
        if stage == "backup_app_scope" && line.starts_with("CGROUP_FREEZE_SCOPE command=SCOPE_BEGIN ") {
            let layer = match line.split_ascii_whitespace().last() {
                Some("reply=CGFREEZER_SCOPE_result=PARENT") => "uid_parent",
                Some("reply=CGFREEZER_SCOPE_result=LEAF") => "pid_only",
                _ => "unknown",
            };
            let policy = line.split_ascii_whitespace().find_map(|part| match part {
                "policy=exclusive-backup" => Some("exclusive-backup"),
                "policy=opaque" => Some("opaque"),
                "policy=leaf" => Some("leaf"),
                _ => None,
            }).unwrap_or("unknown");
            let _ = log(level, &format!("BACKUP_FREEZE_COVERAGE layer={layer} policy={policy}"));
        }
        if persistent && line.starts_with("CGROUP_FREEZE_NATIVE_HELPER_SCAN") {
            let _ = log(level, &line.replace(
                " daemonPersistent=false",
                " daemonSessionPersistent=true daemonPersistentSource=batch-session",
            ));
        } else {
            let _ = log(level, line);
        }
    }
    if !matches!(stage, "backup_app_scope" | "restore_app_scope") {
        return;
    }
    let Some(line) = raw
        .lines()
        .rev()
        .find(|s| s.contains("CGROUP_FREEZER_SUMMARY stage=start"))
    else {
        return;
    };
    let count = |key| {
        member(line, key)
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(0)
    };
    if count("checked") == 0 {
        return;
    }
    let backend = freezer_version(line);
    if count("failed") == 0 && count("frozenCount") > 0 {
        let _ = ui("1", &format!("事件cgroup{backend}成功"));
    } else {
        let _ = ui("0", &format!("事件cgroup{backend}失敗"));
    }
}
fn verify_freezer(j: &Session, pkg: &str, phase: &str, expect: &str) {
    if !matches!(wchan(j, pkg, phase, expect), Ok(true))
        && expect != "any"
        && !disabled(
            crate::session_config::options().opt_speedbackup_cgroup_freezer_wchan_corrective(),
        )
    {
        let limit =
            crate::session_config::options().opt_speedbackup_cgroup_freezer_wchan_corrective_max().to_owned();
        let _ = corrective(j, pkg, phase, expect, &limit);
    }
}
fn freezer_journal(j: &Session, change: impl FnOnce(&Path) -> Result) -> Result {
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(speedbackup_native_rs::O_NOFOLLOW_NATIVE | speedbackup_native_rs::O_NONBLOCK)
        .open(j.tmp.join(".cgroup-journal.lock"))?;
    check(lock.metadata()?.is_file())?;
    lock.lock()?;
    change(&j.tmp.join(CG))
}
fn rollback_freezer(j: &Session, token: &str, user: &str, pkg: &str) {
    // After a lost bind acknowledgement the pump is unavailable. Never call
    // back into it, and never thaw a whole package to undo a single start.
    if freezer_transaction::release(token, user, pkg, true, freezer_call, |_| {}).is_ok() {
        let _ = freezer_journal(j, |path| prune(j, path, &BTreeSet::from([token])));
    }
}
fn end_freezer(
    j: &Session,
    token: &str,
    reason: &str,
    pkg: &str,
    stage: &str,
    confirmed: bool,
) -> Result {
    if !confirmed {
        verify_freezer(j, pkg, &format!("before_freeze_stop_{reason}"), "frozen");
    }
    guard_lifecycle::phase(log::Level::Info, pkg, "releasing");
    let result = freezer_transaction::release(
        token,
        &root::current_user(),
        pkg,
        stage == "backup_app_scope",
        |cmd, args| {
            let reply = freezer_call(cmd, args)?;
            freezer_log(crate::sblog::outcome(reply.0 == 0), &reply.1, "");
            Ok(reply)
        },
        |expected| verify_freezer(j, pkg, &format!("after_freeze_stop_{reason}"), expected),
    );
    guard_lifecycle::phase(crate::sblog::outcome(result.is_ok()), pkg, if result.is_ok() { "released" } else { "release_unknown" });
    result?;
    // Leave unconfirmed tokens for the cleanup pass.
    freezer_journal(j, |path| prune(j, path, &BTreeSet::from([token])))
}
fn freeze_timeout(default: u32) -> String {
    crate::session_config::inputs().text_speedbackup_cgroup_freezer_timeout_ms()
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(default)
        .min(60_000)
        .to_string()
}
pub(super) fn backup_risk(pkg: &str) -> bool {
    guard_policy::hard(pkg, false)
        || guard_policy::listed(
            &crate::session_config::current().process_observer_high_risk_packages,
            pkg,
        )
}

fn barrier_required(enabled: &str, risk: bool, entry: &str) -> bool {
    risk && !disabled(enabled) && matches!(entry, "data" | "user" | "user_de")
}
#[test]
fn stable_barrier_applies_only_to_risky_mutable_data() {
    for entry in ["user", "user_de", "data"] {
        assert!(barrier_required("", true, entry));
        assert!(!barrier_required("off", true, entry));
        assert!(!barrier_required("1", false, entry));
    }
    assert!(!barrier_required("1", true, "apk"));
    assert!(!barrier_required("1", true, "media"));
}

thread_local! {
    static STABLE_APP:std::cell::RefCell<Option<(u32,String,std::time::Instant)>>=const{std::cell::RefCell::new(None)};
}

#[derive(Debug, PartialEq, Eq)]
enum EntryWarning {
    Unconfirmed,
    PackageHistory,
    BatchHistory,
}

fn entry_warning(run: &Path, user: &str, pkg: &str, prepared: bool, failed: bool) -> Option<EntryWarning> {
    use std::os::unix::fs::MetadataExt;
    if !prepared {
        return Some(EntryWarning::Unconfirmed);
    }
    if !super::backup::tainted(run, failed) {
        return None;
    }
    // A first-writer run marker survives across apps. Only a private epoch
    // from backup_uid_scope::note_breach can attribute history to this package.
    // Neither marker describes the outcome of the current refresh.
    let leases = run.join(".cgroup_leases");
    if run.is_absolute() && speedbackup_native_rs::is_valid_pkg_name(pkg)
        && user.parse::<u32>().is_ok_and(|id| id.to_string() == user)
        && [run, leases.as_path()].iter().all(|dir| dir.symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.uid() == 0 && m.mode() & 0o077 == 0))
        && leases.join(format!("epoch-{user}-{pkg}")).symlink_metadata().is_ok_and(|m|
            m.is_file() && m.uid() == 0 && m.mode() & 0o077 == 0 && m.nlink() == 1 && m.len() > 0)
    {
        return Some(EntryWarning::PackageHistory);
    }
    Some(EntryWarning::BatchHistory)
}

pub(super) fn prepare_backup_entry(j: &Session, pkg: &str, entry: &str, frozen: bool) {
    let prepared = matches!(prepare_entry(j, pkg, entry, frozen), Ok(true));
    let run = if j.config.run_tmpdir.is_empty() { j.tmp } else { Path::new(&j.config.run_tmpdir) };
    let failed = !matches!(crate::session_config::options().opt_guard_lifecycle_verified_failure(), "" | "0");
    match entry_warning(run, &root::current_user(), pkg, prepared, failed) {
        Some(EntryWarning::Unconfirmed) => {
            log::warn!("BACKUP_QUIESCE_UNCONFIRMED pkg={pkg} entry={entry} action=continue_archive");
        }
        Some(EntryWarning::PackageHistory) => {
            log::warn!("BACKUP_GUARD_HISTORY scope=package pkg={pkg} reason=prior_breach action=continue_archive");
        }
        Some(EntryWarning::BatchHistory) => {
            log::warn!("BACKUP_GUARD_HISTORY scope=batch action=continue_archive");
        }
        None => {}
    }
}

#[test]
fn backup_warning_does_not_blame_the_next_package() -> Result {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use EntryWarning::*;
    let run = Scope::child(&std::env::temp_dir(), "guard-history")?;
    let leases = run.0.join(".cgroup_leases");
    fs::DirBuilder::new().mode(0o700).create(&leases)?;
    let epoch = leases.join("epoch-0-com.android.chrome");
    let mut file = fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&epoch)?;
    file.write_all(b"!")?;
    let qq = |prepared, failed| entry_warning(&run.0, "0", "com.tencent.mobileqq", prepared, failed);
    assert_eq!(qq(true, false), None);
    assert_eq!(qq(true, true), Some(BatchHistory));
    assert_eq!(qq(false, false), Some(Unconfirmed));
    for name in [".cgroup_freezer_warning", ".cgroup_freezer_tainted", ".cgroup_attempt_failed"] {
        let marker = run.0.join(name);
        fs::write(&marker, "fixture")?;
        assert_eq!(qq(true, false), Some(BatchHistory));
        assert_eq!(qq(false, false), Some(Unconfirmed));
        assert_eq!(entry_warning(&run.0, "10", "com.android.chrome", true, false), Some(BatchHistory));
        let own = if file.metadata()?.uid() == 0 { PackageHistory } else { BatchHistory };
        assert_eq!(entry_warning(&run.0, "0", "com.android.chrome", true, false), Some(own));
        assert_eq!(fs::read_to_string(&marker)?, "fixture");
        fs::remove_file(marker)?;
    }
    fs::write(run.0.join(".cgroup_freezer_warning"), "fixture")?;
    std::os::unix::fs::symlink(&epoch, leases.join("epoch-0-com.tencent.mobileqq"))?;
    assert_eq!(qq(true, false), Some(BatchHistory));
    Ok(())
}
fn prepare_entry(j: &Session, pkg: &str, entry: &str, frozen: bool) -> Result<bool> {
    if pkg.is_empty() {
        return Ok(true);
    }
    let risk = backup_risk(pkg);
    let wait = barrier_required(
        crate::session_config::options().opt_speedbackup_hard_quiesce_stable_wait(),
        risk,
        entry,
    );
    if !wait || excluded_target(j, pkg)? || self_package(pkg)? {
        return Ok(true);
    }
    let held = wait && frozen;
    let user = startup::user()?;
    check(
        user == root::current_user()
            && pkg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_')),
    )?;
    let id = user.parse::<u32>().map_err(|_| invalid())?;
    let socket = j.config.sb_root_socket.clone();
    let verify = j.config.force_stop_verify_timeout_ms.clone();
    let app = Package {
        client: root::Client { socket: &socket },
        user: &user,
        name: pkg,
        verify: if verify.is_empty() { "700" } else { &verify },
    };
    let can_stop = !held
        && (j.config.audio_playback_file.is_empty()
            || !audio_playback::Playback::default().blocks(pkg)?)
        && startup::ensure_root(j.tmp, false).is_ok();
    if held {
        let phase = "before_tar";
        if refresh_freezer(pkg, entry, phase).is_err() {
            return Ok(false);
        }
    } else if wait && can_stop {
        let ms = crate::session_config::options().opt_speedbackup_hard_quiesce_stable_ms().to_owned()
            .parse::<i64>()
            .ok()
            .filter(|v| *v >= 0)
            .unwrap_or(2500);
        let ttl = crate::session_config::options().opt_speedbackup_hard_quiesce_stable_cache_ttl_ms().to_owned()
            .parse::<u64>()
            .unwrap_or(600000);
        let recent = STABLE_APP.with(|s| {
            s.borrow().as_ref().is_some_and(|(u, p, t)| {
                *u == id && p == pkg && ttl > 0 && t.elapsed().as_millis() <= ttl as u128
            })
        });
        match app.stable(id, ms, recent) {
            0 => STABLE_APP
                .with(|s| s.replace(Some((id, pkg.to_owned(), std::time::Instant::now())))),
            10 => None,
            _ => STABLE_APP.with(|s| s.take()),
        };
    }
    Ok(true)
}
fn refresh_freezer(pkg: &str, entry: &str, phase: &str) -> Result {
    let (code, raw) = freezer_call(
        "cgroupFreezeRefreshPrimary",
        &[
            &root::current_user(),
            pkg,
            &format!("tools-{phase}-{entry}"),
            &freeze_timeout(1000),
        ],
    )?;
    check(code == 0)?;
    let skipped = operation_result(&raw, "cgroup-refresh", "skipped").is_ok();
    check(skipped || operation_result(&raw, "cgroup-refresh", "ok").is_ok())?;
    let _ = log(log::Level::Info, &format!(
        "CGROUP_FREEZER_APP_REFRESH pkg={pkg} phase={phase} skipped={skipped}"
    ));
    Ok(())
}
fn freeze_token(
    j: &Session,
    pkg: &str,
    label: &str,
    stage: &str,
    event: &str,
    mode: &str,
) -> Result<Option<String>> {
    let _scope = crate::sblog::scope(pkg, stage);
    check(
        valid(pkg)
            && pkg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._".contains(&b))
            && valid(stage)
            && clean(label)
            && !label.contains('\t'),
    )?;
    let user = root::current_user();
    let pid = event
        .parse::<i32>()
        .ok()
        .filter(|p| *p > 1)
        .unwrap_or(-1)
        .to_string();
    let timeout = freeze_timeout(1500);
    let mut params = vec![user.as_str(), pkg, &pid, &timeout, stage];
    if !mode.is_empty() {
        check(stage == "restore_app_scope" && matches!(mode, "protect-writes" | "respawn-guard"))?;
        params.push(mode);
    }
    guard_lifecycle::phase(log::Level::Info, pkg, "preparing");
    let freeze = || -> Result<Option<String>> {
        let (rc, raw) = freezer_call("cgroupFreezeStart", &params)?;
        let result = freezer_transaction::start(rc, &raw, stage == "backup_app_scope");
        let action = match result {
            Ok(Start::Skipped) => return Ok(None),
            Ok(action) => action,
            Err(e) => {
                freezer_log(log::Level::Error, &raw, stage);
                return Err(e);
            }
        };
        let (token, kind) = match action {
            Start::Active(t) => (t, "active"),
            Start::Idle(t) => (t, "idle"),
            Start::Recovery(t) => (t, "recovery"),
            Start::Skipped => return Ok(None),
        };
        // Journal ownership before publishing the token to the launcher.
        if let Err(e) = freezer_journal(j, |path| {
            append(j, path, &format!("{token}\t{pkg}\t{label}\t{stage}\n"))
        }) {
            rollback_freezer(j, &token, &user, pkg);
            return Err(e);
        }
        if kind == "recovery" {
            freezer_log(log::Level::Error, &raw, stage);
            // A failed start may still own a live lease. Only the exact token
            // can undo it. Keep its journal row unless the daemon confirms release.
            rollback_freezer(j, &token, &user, pkg);
            return Err(invalid());
        }
        freezer_log(log::Level::Info, &raw, stage);
        verify_freezer(j, pkg, &format!("after_freeze_start_{stage}"), "frozen");
        Ok(Some(token))
    };
    let result = freeze();
    match &result {
        Ok(Some(_)) => guard_lifecycle::phase(log::Level::Info, pkg, "guard_active"),
        Ok(None) => guard_lifecycle::phase(log::Level::Warn, pkg, "fallback"),
        Err(_) => guard_lifecycle::phase(log::Level::Error, pkg, "fallback"),
    }
    result
}
fn release(j: &Session, key: &str, token: &str, pkg: &str, entry: &str, reason: &str) -> Result {
    if token.is_empty() {
        return Ok(());
    }
    let out = j.root.join("stop");
    match key {
        CG => {
            return end_freezer(j, token, reason, pkg, entry, false);
        }
        NET => {
            let mut restored = false;
            let user = root::current_user();
            for recover in [false, true] {
                let rc = if recover {
                    root::hidden("uidNetBlockRestorePackage", &[&user, pkg], &out)?
                } else {
                    root::hidden("uidNetBlockStop", &[token, &user, pkg], &out).unwrap_or(125)
                };
                if rc == 0 {
                    if let Ok(v) = record(&out, "uidnet-stop", "ok") {
                        if (recover || v[0] == token) && v[6] == "true" && v[7] == "true" {
                            restored = true;
                            break;
                        }
                    }
                }
            }
            check(restored)?;
        }
        OBS => {
            let rc = root::hidden(
                "processObserverStop",
                &[token, &root::current_user(), pkg],
                &out,
            )?;
            let verdict = super::super::super::process_helpers::observer_verdict(
                &read(&out)?,
                &rc.to_string(),
            );
            let skip = matches!(
                reason,
                "exit_cleanup" | "restore_post_appstate_done" | "restore_post_appstate_final"
            ) || ((matches!(
                reason,
                "backup_app_scope_done" | "backup_local_read_complete"
            ) || reason.starts_with("payload-rc-"))
                && !enabled(&setting("verify-stop")?));
            if !skip {
                let _ = observe_guard(j, pkg, &format!("{reason}_{entry}_after_stop"), true);
            }
            log(match verdict { "RETAIN" => log::Level::Error, "DEFER" => log::Level::Warn, _ => log::Level::Info }, &format!(
                "PROCESS_OBSERVER_STOP pkg={pkg} reason={reason} verdict={verdict}"
            ))?;
            match verdict {
                "RETAIN" => return Err(invalid()),
                "DEFER" => return Ok(()),
                _ => {}
            }
        }
        _ => return Err(invalid()),
    }
    prune(j, &j.tmp.join(key), &BTreeSet::from([token]))
}
pub(super) fn before_appstate(j: &Session) -> Result {
    // Payload writers have finished. Keep freezer and observer ownership until
    // after AppState. Its netpolicy reader must never see our transient bit.
    if !j.tmp.join(NET).try_exists()? { return Ok(()); }
    j.isolated("restore-net", |job| release_all(job, "net", "before-appstate"))
}

fn release_all(j: &Session, kind: &str, reason: &str) -> Result {
    let (key, title, tag) = match kind {
        "observer" => (OBS, "ProcessObserver", "process_observer_stop_all"),
        "net" => (NET, "網路阻斷", "uid_netblock_stop_all"),
        "cgroup" => (CG, "cgroup freezer", "cgroup_freezer_stop_all"),
        _ => return Err(invalid()),
    };
    let path = j.tmp.join(key);
    let raw = optional(&path)?;
    let total = raw.lines().count();
    if total == 0 {
        return Ok(());
    }
    progress(0, total, &format!("正在解除 {title}"), tag)?;
    let mut failed = false;
    for (i, line) in raw.lines().enumerate() {
        let f: Vec<_> = line.split('\t').collect();
        if f.len() < 4 || !valid(f[0]) {
            failed = true;
            continue;
        }
        progress(i + 1, total, &format!("解除 {title} {}", f[2]), tag)?;
        if release(j, key, f[0], f[1], f[3], reason).is_err() {
            failed = true
        }
    }
    check(!failed && optional(&path)?.is_empty())
}
fn batch_verified(fields: &[String], requested: usize) -> bool {
    let n = |i: usize| fields.get(i).and_then(|v| v.parse::<usize>().ok());
    requested > 0
        && n(1) == Some(requested)
        && n(2).and_then(|v| v.checked_add(n(3)?)) == Some(requested)
        && n(4) == Some(0)
        && n(5) == Some(0)
        && fields.get(6).is_some_and(|s| s == "true")
        && fields.get(7).is_some_and(|s| s == "true")
}
pub(super) fn skip_playing(j: &Session, pkg: &str, label: &str, operation: &str) -> Result {
    let user = startup::user()?;
    ui_raw("2", &format!("{label}{}", tr("：應用音訊播放中，忽略處理")))?;
    j.accounting.add_audio(&format!("{label} ({pkg})\n"))?;
    log(log::Level::Info, &format!(
        "APP_AUDIO_SKIP package={pkg} user={user} state=playing operation={operation}"
    ))?;
    let batch = j.tmp.join(BATCH);
    let pkgs = j.tmp.join(PKGS);
    if !present(&batch)
        || !optional(&pkgs)?
            .lines()
            .any(|l| l.split('\t').next() == Some(pkg))
    {
        return Ok(());
    }
    let cfg = j.config;
    let rc = guard_lifecycle::release_guard(guard_lifecycle::Release {
        dir: text(j.tmp)?,
        socket: &cfg.sb_root_socket,
        user: &user,
        pidfile: &cfg.root_daemon_pid_file,
        dex: &connection::tool("classes.dex")?,
        start_lock: &cfg.root_daemon_start_lock,
        watchdog: &format!("{}/rootdex.pid", cfg.dex_watchdog_dir),
        scope: guard_lifecycle::Scope {
            mode: "observer", pkg, observer: "0", cgroup: "0", net: "0", paused: "-",
            batch: text(&batch)?, packages: text(&pkgs)?, marker: "-",
        },
    }).unwrap_or_else(|e| {
        log::error!("guard lifecycle: {e}");
        74
    });
    if rc != 0 {
        log(log::Level::Warn, &format!("APP_AUDIO_RELEASE_DEFERRED package={pkg} rc={rc}"))?;
    }
    Ok(())
}

pub(super) fn backup_warning(j: &Session) -> Result {
    use std::os::unix::fs::OpenOptionsExt;
    let run = j.config.run_tmpdir.clone();
    let root = if run.is_empty() {
        j.tmp
    } else {
        Path::new(&run)
    };
    let Some(marker) = [
        ".cgroup_freezer_tainted",
        ".cgroup_attempt_failed",
        ".cgroup_freezer_warning",
    ]
    .iter()
    .map(|name| root.join(name))
    .find(|path| path.symlink_metadata().is_ok_and(|m| m.is_file())) else {
        return Ok(());
    };
    log(log::Level::Warn, &format!(
        "BACKUP_FREEZER_WARNING marker={} archivePolicy=continue",
        marker.display()
    ))?;
    ui(
        (log::Level::Warn, "2"),
        "備份時凍結守護曾異常，來源一致性未驗證。封裝及提交結果請見備份摘要。",
    )?;
    let dir = j.config.speed_debug_run_dir.clone();
    if Path::new(&dir).symlink_metadata().is_ok_and(|m| m.is_dir()) {
        if let (Ok(input), Ok(mut file)) = (
            fs::File::open(marker),
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(Path::new(&dir).join("freezer_warning.txt")),
        ) {
            let _ = std::io::copy(&mut std::io::Read::take(input, 65536), &mut file);
        }
        if !Path::new(&dir).join("freezer-system-warning.log").exists() {
            if let Err(e) = crate::speedscan::crash_diagnostics::collect_freezer(Path::new(&dir), "", "warning") {
                log::warn!("FREEZER_DIAGNOSTICS unavailable: {e}");
            }
        }
    }
    Ok(())
}

// Speculative launcher only. The host supervises the pinned RootDaemon
// and its own reaper, even when this short-lived launcher is cancelled.
// No batch pin, app command or lease until normal admission.
pub(super) fn prescan_warm(j: &Session) -> Option<crate::speedscan::command_lifecycle::OwnedChild> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let cfg = crate::session_config::current();
    let opts = crate::session_config::options();
    let socket = Path::new(startup::guard_socket().ok()?);
    if cfg.process_observer_batch_active == "1"
        || opts.opt_cgroup_freezer_batch_session_active() == "1"
        || opts.opt_speedbackup_root_daemon_prewarm_disable() == "1"
        || matches!(cfg.cgroup_freezer.trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "off" | "no" | "disable" | "none")
        || !matches!(opts.opt_low_battery_mode().trim().to_ascii_lowercase().as_str(),
                     "" | "0" | "no" | "false" | "off")
        || socket != j.tmp.join("cg.sock")
        || Path::new(&cfg.sb_root_socket) != j.tmp.join(".rd.sock")
        || !matches!(socket.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        || !startup::running().unwrap_or(false)
    {
        return None;
    }
    let mut child = Command::new("/proc/self/exe");
    child.arg0("speednative").args(["speedscan", "guard-prewarm"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    crate::speedscan::command_lifecycle::parent_guard(&mut child);
    crate::speedscan::command_lifecycle::OwnedChild::spawn(&mut child).ok()
}

pub(super) struct BackupBatch<'a> {
    j: &'a Session<'a>,
    owned: bool,
}
impl<'a> BackupBatch<'a> {
    pub(super) fn open(j: &'a Session<'a>) -> Self {
        let owned = crate::session_config::current().process_observer_batch_active != "1";
        let mode = crate::session_config::current().cgroup_freezer.clone();
        if !disabled(&mode) && mode != "none" && owned {
            let started = std::time::Instant::now();
            let result = j.isolated("backup-prewarm", |job| {
                let socket = startup::guard_socket()?;
                startup::ensure_root(j.tmp, false)?;
                if crate::session_config::options().opt_cgroup_freezer_cleanup_stale_done() != "1" {
                    let ttl = crate::session_config::options().opt_speedbackup_cgroup_freezer_cleanup_ttl_ms().to_owned()
                        .parse::<u64>()
                        .unwrap_or(0);
                    let status = root::hidden(
                        "cgroupFreezeCleanupStale",
                        &["startup-recover", &ttl.to_string()],
                        &job.root.join("cleanup"),
                    );
                    log(crate::sblog::optional(matches!(status, Ok(0))), &format!(
                        "CGROUP_FREEZER_CLEANUP_STALE_ONCE rc={} ttlMs={ttl}",
                        status.unwrap_or(125)
                    ))?;
                }
                if crate::session_config::options().opt_cgroup_freezer_batch_session_active() != "1" {
                    daemon(
                        job,
                        "backup-batch",
                        socket,
                        &crate::session_config::current().cgroup_freezer_cap_retry_max,
                        true,
                    )?;
                }
                Ok(())
            });
            let _ = log(crate::sblog::outcome(result.is_ok()), &format!(
                "BACKUP_PHASE_TIMING phase=freezer-session rc={} elapsedMs={} clock=monotonic",
                u8::from(result.is_err()),
                started.elapsed().as_millis()
            ));
        }
        Self { j, owned }
    }
    pub(super) fn active(&self) -> bool {
        !self.owned || !matches!(optional(&self.j.tmp.join(BATCH)),Ok(body) if body.is_empty())
    }
    pub(super) fn stop(&self) -> Result {
        if self.owned && self.active() {
            self.j
                .isolated("batch-release", |j| stop_batch(j, "", false))?;
        }
        Ok(())
    }
}
impl Drop for BackupBatch<'_> {
    fn drop(&mut self) {
        if self.stop().is_err() {
            let _ = log(log::Level::Error, "BACKUP_BATCH_RELEASE_FAILED action=recover-journal");
        }
    }
}

fn stop_batch(j: &Session, pkg: &str, _notify: bool) -> Result {
    let path = j.tmp.join(BATCH);
    let pkgs = j.tmp.join(PKGS);
    let raw = optional(&path)?;
    let full = pkg.is_empty();
    let selected: Vec<_> = raw
        .lines()
        .filter(|l| !l.is_empty() && (full || l.split('\t').nth(1) == Some(pkg)))
        .collect();
    let n = selected.len();
    if n > 0 {
        let subset = j.root.join("subset");
        let summary = debug(j).join("process_observer_batch_stop_summary.tsv");
        let (input, report) = if full {
            remove(&summary)?;
            progress(0, n, "正在解除批量喚醒守護", "process_observer_batch_stop")?;
            (text(&path)?, text(&summary)?)
        } else {
            fs::write(&subset, selected.join("\n") + "\n")?;
            (text(&subset)?, "")
        };
        let out = j.root.join("batch-stop");
        let user = root::current_user();
        let mut args = vec![input, &user];
        if !report.is_empty() {
            args.push(report)
        }
        check(root::hidden("processObserverBatchStop", &args, &out)? == 0)?;
        if !report.is_empty() {
            speedbackup_native_rs::wait_stable_quiet(Path::new(report), "80", 1200);
        }
        let fields = record(&out, "observer-batch-stop", "ok")?;
        check(batch_verified(&fields, n))?;
        let keys = selected
            .iter()
            .filter_map(|s| s.split('\t').next())
            .collect();
        prune(j, &j.tmp.join(OBS), &keys)?;
        if full {
            progress(n, n, "批量喚醒守護已解除", "process_observer_batch_stop")?
        }
    }
    let keys = BTreeSet::from([pkg]);
    let remaining = if full {
        String::new()
    } else {
        without(&raw, 1, &keys)
    };
    if remaining.is_empty() {
        remove(&pkgs)?;
        replace(j, &path, "")?;
    } else {
        replace(j, &pkgs, &without(&optional(&pkgs)?, 0, &keys))?;
        replace(j, &path, &remaining)?;
    }
    Ok(())
}

fn capabilities(j: &Session, direct: bool) -> Result<bool> {
    if !direct {
        if disabled(&setting("cap-gate")?) {
            return Ok(true);
        }
    }
    let mut path = j.debug.join("appstate_capabilities.json");
    if !present(&path) {
        let input = j.root.join("input");
        fs::write(&input, "{}\n")?;
        path = j.root.join("cap");
        if root::application("capabilities", text(&input)?, text(&path)?, "")?.0 != 0 {
            return Ok(false);
        }
    }
    let supported =
        present(&path) && super::super::super::profile::guard_capability(&read(&path)?, direct);
    Ok(supported)
}
fn batch_result(j: &Session, out: &Path, mode: &str, rc: u8) -> Result<bool> {
    let state = j.tmp.join(BATCH);
    let draft = j.root.join("tokens");
    let n = helpers::observer_parse_batch_start(out, &draft, mode)?;
    if n == 0 {
        return Ok(false);
    }
    let tokens = read(&draft)?;
    replace(j, &state, &tokens)?;
    append(j, &j.tmp.join(OBS), &tokens)?;
    let op = if mode == "restore_action" {
        "observer-restore-start"
    } else {
        "observer-batch-start"
    };
    let accepted = rc == 0 && record(out, op, "ok").is_ok_and(|v| v.get(2) == Some(&n.to_string()));
    if !accepted {
        // Do not retry a partially successful direct start until all acquired
        // tokens have been accounted for. Preserve journals on failed rollback.
        stop_batch(j, "", mode != "backup")?;
        return Ok(false);
    }

    log(log::Level::Info, &format!(
        "PROCESS_OBSERVER_BATCH_START scope={mode} started={n}"
    ))?;
    Ok(true)
}
fn work_name(line: &str) -> &str {
    let trimmed = line.trim();
    let Some(rest) = trimmed.strip_prefix(['!', '！']) else {
        return trimmed;
    };
    rest.strip_prefix("play")
        .filter(|s| s.starts_with(char::is_whitespace))
        .unwrap_or(rest)
        .trim()
}
fn staged_identity(path: &Path) -> Option<(String, String)> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let data = fs::read_to_string(path).ok()?;
    super::super::super::profile::regen_identity(&data).ok()
}
#[test]
fn roles_distinguish_wide_restore_from_scoped_freeze() {
    let mut roles = Roles {
        home: "test.home".into(),
        ime: "test.ime".into(),
        dangerous: false,
    };
    for p in [
        "test.home",
        "test.ime",
        "com.google.android.inputmethod.latin",
        "com.miui.home",
        "com.baidu.input.foo",
    ] {
        assert!(roles.guarded(p) && roles.skip(p));
    }
    assert!(roles.skip("com.sec.android.app.launcher"));
    assert!(!roles.skip("test.ordinary"));
    roles.dangerous = true;
    assert!(!roles.skip("test.ime"));
    assert!(roles.skip("com.android.providers.contacts"));
}
fn from_selection(
    j: &Session,
    input: &str,
    restore: bool,
    blacklist: &str,
) -> Result<Vec<(String, String)>> {
    let blocked: std::collections::HashSet<_> = blacklist.split('\n').collect();
    let mut out = Vec::new();
    for line in input
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with(['#', '＃']))
    {
        if !restore {
            if line.starts_with(['!', '！']) {
                continue;
            }
            let Some((name, rest)) = line.split_once(' ') else {
                continue;
            };
            let pkg = rest.split(' ').next().unwrap_or("");
            if valid(pkg) && valid(name) && !blocked.contains(pkg) {
                out.push((pkg.into(), name.into()))
            }
            continue;
        }
        let name = work_name(line);
        if !valid(name) || name.contains('/') || matches!(name, "." | "..") {
            continue;
        }
        let path = j
            .tmp
            .join(".restore_stage")
            .join(name)
            .join("app_details.json");
        if let Some((label, pkg)) = staged_identity(&path) {
            out.push((pkg, if label.is_empty() { name.into() } else { label }));
            continue;
        }
        if let Some(row) = super::super::super::restore_helpers::session_identity(name) {
            out.push(row)
        }
    }
    Ok(out)
}
fn direct_policy(policy: &str, home: bool, ime: bool, termux: bool, hard: &str) -> String {
    let mut out = format!(
        "{policy};home={};ime={};termux_nonhost={}",
        u8::from(home),
        u8::from(ime),
        u8::from(termux)
    );
    let csv = hard
        .split([' ', ',', ';'])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(",");
    if !csv.is_empty() {
        out.push_str(";hard=");
        out.push_str(&csv)
    }
    out
}
pub(super) fn observe(j: &Session, restore: bool, input: &str, blacklist: &str) -> Result {
    let flag = if restore {
        "SPEEDBACKUP_RESTORE_GUARD_SESSION"
    } else {
        "SPEEDBACKUP_PROCESS_OBSERVER_BATCH_GUARD"
    };
    if disabled(&env_value(flag)) || j.config.process_observer_batch_active == "1" {
        return Ok(());
    }
    if !restore
        && (input.trim().is_empty()
            || !enabled(crate::session_config::options().opt_speedbackup_process_observer_batch_full_list()))
    {
        return Ok(());
    }
    j.isolated("observer", |session| {
        batch(session, restore, input, blacklist)
    })
}
fn batch(j: &Session, restore: bool, input: &str, blacklist: &str) -> Result {
    if disabled(&j.config.process_observer_guard) || !capabilities(j, false)? {
        return Ok(());
    }
    let state = j.tmp.join(BATCH);
    let pkgs = j.tmp.join(PKGS);
    if present(&state) {
        return log(log::Level::Warn, "PROCESS_OBSERVER_BATCH_RETAIN previous tokens still pending");
    }
    let policy = Policy::load()?;
    let mut candidates = vec![];
    let mut selected = false;
    let roles = Roles::load(j, true)?;
    let home = &roles.home;
    let ime = &roles.ime;
    let out = j.root.join("reply");
    if restore {
        let stream = setting("stream")? == "1";
        let mut cmp = j.tmp.join(".restore_package_compare_map.tsv");
        if !present(&cmp) {
            cmp = j.debug.join("restore_package_compare_map.tsv")
        }
        if stream {
            ui("3", "正在比對已選應用的守護清單")?;
            log(log::Level::Info, &format!(
                "PROGRESS_HINT tag=restore_guard_selection msg={}",
                tr("正在比對已選應用的守護清單")
            ))?;
            let subset = j.root.join("subset-map");
            if present(&cmp)
                && !input.trim().is_empty()
                && helpers::restore_select_compare(&cmp, &subset, &input).is_ok()
                && present(&subset)
            {
                cmp = subset;
                selected = true
            }
        }
        let use_map = present(&cmp)
            && if stream {
                selected
            } else {
                enabled(&setting("wide")?)
                    || helpers::restore_compare_scope_ok(&cmp, &input)?.0 == 0
            };
        let allow = roles.dangerous;
        let home_on = !disabled(&setting("home-on")?);
        let ime_on = !disabled(&setting("ime-on")?);
        if use_map {
            let filtered = j.root.join("filtered");
            let termux = j.config.termux_nonhost == "1"
                && crate::speedscan::terminal_host::runtime_paths_safe();
            let (kept, skipped, _, _) =
                helpers::restore_filter_compare_map(&cmp, &filtered, &home, &ime, termux)?;
            log(log::Level::Info, &format!(
                "RESTORE_GUARD_SESSION_FILTER kept={kept} skipped={skipped}"
            ))?;
            if kept == 0 {
                return Ok(());
            }
            if !policy.legacy
                && policy.action.is_empty()
                && !disabled(&setting("direct")?)
                && capabilities(j, true)?
            {
                let opts = direct_policy(
                    &policy.policy,
                    allow && home_on,
                    allow && ime_on,
                    termux,
                    &policy.hard,
                );
                let facts = debug(j).join("restore_session_facts.tsv");
                remove(&facts)?;
                remove(&pkgs)?;
                let rc = root::hidden(
                    "processObserverRestoreSessionStart",
                    &[
                        &root::current_user(),
                        text(&filtered)?,
                        text(&pkgs)?,
                        &opts,
                        text(&debug(j).join("process_observer_restore_app_scope.log"))?,
                        "-",
                        "-",
                        text(&facts)?,
                    ],
                    &out,
                )?;
                if rc == 0 {
                    speedbackup_native_rs::wait_stable_quiet(&facts, "80", 1200);
                }
                if batch_result(j, &out, "restore_action", rc)? {
                    return Ok(());
                }
            }
            let pairs = j.root.join("pairs");
            helpers::restore_compare_dedupe_pkgs(&filtered, &pairs)?;
            for row in read(&pairs)?.lines() {
                if let Some((pkg, label)) = row.split_once('\t') {
                    candidates.push((
                        pkg.to_owned(),
                        if label.is_empty() {
                            pkg.to_owned()
                        } else {
                            label.to_owned()
                        },
                    ))
                }
            }
        }
    }
    let fast = !candidates.is_empty();
    if !fast && !selected {
        candidates = from_selection(j, input, restore, blacklist)?
    }
    let mut spec = String::new();
    let mut names = String::new();
    let total = candidates.len();
    let stage = if restore {
        "restore_session"
    } else {
        "backup_batch_scope"
    };
    for (idx, (pkg, label)) in candidates.iter().enumerate() {
        if restore && idx % 10 == 0 {
            progress(idx, total, "正在準備批量恢復守護", "restore_guard_prepare")?
        }
        if !valid(pkg) || !valid(label) || self_package(pkg)? {
            continue;
        }
        // A role observer binds to its own app session only. A batch
        // monitor would shadow it and miss the active v1 event source.
        if (restore && roles.skip(pkg)) || (!restore && roles.target(pkg)) {
            continue;
        }
        let mut action = policy.action(pkg, restore, true, &roles, &j.config.cgroup_freezer);
        if fast && roles.target(pkg) && action != "cgroup-freeze" {
            action = "monitor".into()
        }
        if inactive(&action) {
            continue;
        }
        let path = log_path(debug(j), policy.legacy, pkg, label, stage);
        check(valid(text(&path)?) && valid(&action))?;
        spec.push_str(&format!("{pkg}\t{label}\t{action}\t{}\n", text(&path)?));
        names.push_str(&format!("{pkg}\t{label}\n"));
    }
    if restore && total > 0 {
        progress(
            total,
            total,
            "正在準備批量恢復守護",
            "restore_guard_prepare",
        )?
    }
    if names.is_empty() {
        return Ok(());
    }
    let path = j.root.join("spec");
    fs::write(&path, spec)?;
    replace(j, &pkgs, &names)?;
    if restore {
        ui("3", "正在啟用已準備的批量恢復守護")?;
        log(log::Level::Info, &format!(
            "PROGRESS_HINT tag=restore_guard_start msg={}",
            tr("正在啟用已準備的批量恢復守護")
        ))?;
    }
    let rc = root::hidden(
        "processObserverBatchStart",
        &[&root::current_user(), text(&path)?],
        &out,
    )?;
    if !batch_result(j, &out, if restore { "restore" } else { "backup" }, rc)? {
        remove(&pkgs)?;
        return log(log::Level::Warn, "PROCESS_OBSERVER_BATCH_GUARD_SKIP reason=unconfirmed-start");
    }
    Ok(())
}
const SECTIONS: [&str; 4] = ["STATUS", "STATS", "STATS_DETAIL", "LAST_ERROR"];
fn split_sections(raw: &str) -> Result<Vec<String>> {
    let mut lines = raw.lines();
    let mut parts = vec![];
    for section in SECTIONS {
        let prefix = format!("CGFREEZER_DAEMON_{section}");
        check(
            lines.next()
                == Some(format!("CGFREEZER_DAEMON_DIAGNOSTICS_BEGIN section={section}").as_str()),
        )?;
        let first = lines.next().ok_or_else(invalid)?;
        check(first.starts_with(&format!("{prefix} ")))?;
        let mut body = format!("{first}\n");
        let mut worker = false;
        loop {
            let line = lines.next().ok_or_else(invalid)?;
            body.push_str(line);
            body.push('\n');
            if line.starts_with(&format!("{prefix}_END ")) {
                break;
            }
            if line.starts_with("CGFREEZER_DAEMON_LAST_WORKER_ERROR ") {
                check(section == "LAST_ERROR" && !worker)?;
                worker = true
            } else {
                check(line.starts_with(&format!("{prefix}_ROW ")))?
            }
        }
        check(
            lines.next()
                == Some(format!("CGFREEZER_DAEMON_DIAGNOSTICS_END section={section}").as_str()),
        )?;
        parts.push(body);
    }
    check(lines.next().is_none())?;
    Ok(parts)
}
// Status and diagnostics are read-only snapshots. Keep STOP receipts on disk.
#[derive(Default)]
struct Snapshot(Vec<u8>);
impl std::io::Write for Snapshot {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > 8 * 1024 * 1024 - self.0.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
#[test]
fn snapshot_accepts_chunked_utf8_and_bounds_growth() -> io::Result<()> {
    use std::io::Write;
    let mut buf = Snapshot::default();
    for part in "就緒".as_bytes().chunks(2) {
        buf.write_all(part)?;
    }
    assert_eq!(buf.0, "就緒".as_bytes());
    buf.0.resize(8 * 1024 * 1024, 0);
    assert_eq!(
        buf.write(b"x").err().map(|e| e.kind()),
        Some(io::ErrorKind::InvalidData)
    );
    Ok(())
}
fn query_snapshot(command: &str) -> Result<(u8, String)> {
    let mut reply = Snapshot::default();
    let code = root::control_into(startup::guard_socket()?, command, &mut reply);
    let body = String::from_utf8(reply.0)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
        .trace("guard.decode", "cgfreezer")?;
    Ok((code, body))
}
fn diagnostics(j: &Session, reason: &str) -> Result<String> {
    let mut snapshot = String::new();
    let start = std::time::Instant::now();
    let parts = if let (0, raw) = query_snapshot("DIAGNOSTICS")? {
        split_sections(&raw).ok()
    } else {
        None
    };
    let safe: String = reason
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c) || ('一'..='龥').contains(c))
        .take(80)
        .collect();
    for (i, cmd) in SECTIONS.iter().enumerate() {
        let (rc, raw) = if let Some(v) = &parts {
            (0, v[i].clone())
        } else {
            query_snapshot(cmd)?
        };
        let flat: String = raw
            .replace('\n', "|")
            .replace(['\r', '\x1c', '\0'], " ")
            .chars()
            .take(900)
            .collect();
        if i == 0 && parts.is_some() {
            snapshot = flat.clone();
        }
        log(crate::sblog::outcome(rc == 0), &format!(
            "CGROUP_FREEZER_DAEMON_{cmd} reason={reason} rc={rc} out={flat}"
        ))?;
        if !raw.is_empty() && j.debug.is_dir() {
            let p = j
                .debug
                .join(format!("cgroup_freezer_daemon_{cmd}_{safe}.txt"));
            if let Ok(mut file) = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .custom_flags(
                    speedbackup_native_rs::O_NOFOLLOW_NATIVE | speedbackup_native_rs::O_NONBLOCK,
                )
                .mode(0o600)
                .open(p)
            {
                let _ = file.write_all(raw.as_bytes());
            }
        }
    }
    log(log::Level::Info, &format!("CGROUP_FREEZER_DAEMON_DIAGNOSTICS_TIMING reason={reason} requests={} sections=4 totalMs={}",if parts.is_some(){1}else{5},start.elapsed().as_millis()))?;
    Ok(snapshot)
}
fn freezer_caps(out: &Path) -> Result<bool> {
    let caps = crate::session_config::inputs().text_speedbackup_cgroup_freezer_required_caps()
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "cgroup-v2-uid-root-fallback".to_owned());
    Ok(super::super::super::process_helpers::freezer_caps(out, &caps).unwrap_or(false))
}
fn socket_identity(socket: &str) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::symlink_metadata(socket)
        .optional_at("guard.socket.stat", Path::new(socket))
        .ok()?;
    (m.file_type().is_socket() && m.uid() == 0).then_some((m.dev(), m.ino()))
}
fn sweep_daemon(socket: &str) -> Result {
    crate::eventwait::stream_wait::sweep_freezer(
        socket,
        crate::session_config::options().opt_speedbackup_cgroup_freezer_process_sweep_timeout_ms(),
    )
}
fn preflight_freezer(j: &Session, socket: &str, force: bool) -> Result {
    let Some(id) = socket_identity(socket) else {
        return Ok(());
    };
    check(startup::guard_socket()? == socket)?;
    let out = j.root.join("preflight");
    if !force && control("CAPS", &out)? == 0 && freezer_caps(&out)? {
        return Ok(());
    }
    if socket_identity(socket) != Some(id) {
        return Ok(());
    }
    let rc = root::stop_freezer(socket, text(&out)?, None, || {
        socket_identity(socket) == Some(id)
    });
    check(rc != 74)?;
    let stopped = rc == 0
        && optional(&out)
            .ok()
            .and_then(|s| pid(&s))
            .is_some_and(|n| crate::eventwait::stream_wait::wait_service(n, socket));
    if !stopped {
        check(socket_identity(socket).is_none_or(|current| current == id))?;
        sweep_daemon(socket)?;
    }
    if socket_identity(socket) == Some(id) {
        remove(Path::new(socket))?
    }
    Ok(())
}
pub(super) fn restore_prewarm(job: &Session) -> Result {
    let started = std::time::Instant::now();
    let result = daemon(
        job,
        "restore-batch",
        startup::guard_socket()?,
        &job.config.cgroup_freezer_cap_retry_max,
        true,
    );
    let _ = log(crate::sblog::optional(result.is_ok()), &format!("RESTORE_FREEZER_PREWARM ok={} elapsedUs={}", result.is_ok(), started.elapsed().as_micros()));
    result
}
fn warm_binding(row: &str, before: Option<(u64, u64)>, after: Option<(u64, u64)>) -> bool {
    let Some(id) = before else { return false };
    after == Some(id) && member(row, "viaDaemon") == Some("true")
        && member(row, "persistent") == Some("true") && member(row, "pinned") == Some("true")
        && member(row, "boundDev").and_then(|v| v.parse().ok()) == Some(id.0)
        && member(row, "boundIno").and_then(|v| v.parse().ok()) == Some(id.1)
}
#[test]
fn warm_binding_requires_same_inode_and_unique_proof() {
    let row = "viaDaemon=true persistent=true pinned=true boundDev=7 boundIno=23";
    let id = Some((7,23));
    assert!(warm_binding(row, id, id));
    assert!(!warm_binding(row, id, Some((7,24))));
    assert!(!warm_binding(row, None, None));
    assert!(!warm_binding(row, Some((8,23)), Some((8,23))));
    assert!(!warm_binding(&format!("{row} boundIno=23"), id, id));
    assert!(!warm_binding("viaDaemon=true", id, id));
}
#[test]
#[ignore = "isolated Android prewarm fixture"]
fn warm_existing_android() {
    let dir = std::env::current_dir().unwrap();
    assert!(dir.starts_with("/data/local/tmp") && dir.file_name().unwrap().as_encoded_bytes().starts_with(b".run_sbh"));
    let sock = dir.join("cg.sock");
    let socket = sock.to_str().unwrap();
    let initial = socket_identity(socket);
    assert!(initial.is_some());
    for reason in ["backup-batch", "restore-batch"] {
        let out = dir.join("test-ensure");
        assert_eq!(root::hidden("cgroupFreezeDaemonEnsure", &[reason], &out).unwrap(), 0);
        assert!(record(&out, "cgroup-daemon-ensure", "ok").is_ok());
        let raw = std::fs::read_to_string(&out).unwrap();
        assert!(raw.lines().any(|l| l.starts_with("CGFREEZER_DAEMON_CAPS ")));
        let row = raw.lines().find(|l| l.starts_with("CGROUP_FREEZE_DAEMON_ENSURE ok=true ")).unwrap();
        assert!(warm_binding(row, initial, socket_identity(socket)), "{row}");
    }
}
fn daemon(j: &Session, reason: &str, socket: &str, max: &str, _native: bool) -> Result {
    let before = (reason == "backup-batch").then(|| socket_identity(socket)).flatten();
    let mut existing = before.is_some();
    if !existing {
        preflight_freezer(j, socket, false)?;
    }
    let out = j.root.join("ensure");
    let mut attempt = 1;
    while attempt <= max.parse::<u32>().unwrap_or(1).clamp(1, 2) {
        let ensured = root::hidden("cgroupFreezeDaemonEnsure", &[reason], &out)? == 0
            && record(&out, "cgroup-daemon-ensure", "ok").is_ok();
        let caps = ensured && freezer_caps(&out)?;
        if existing {
            existing = false;
            let raw = optional(&out)?;
            if !caps
                || !raw.lines().any(|l| l.starts_with("CGFREEZER_DAEMON_CAPS "))
                || !raw.lines().any(|l| {
                    l.starts_with("CGROUP_FREEZE_DAEMON_ENSURE ok=true ")
                        && (warm_binding(l, before, socket_identity(socket))
                            || format!("{l} ").contains(&format!(
                                " socket={socket} helloBefore=true started=false viaDaemon=true "
                            )))
                })
            {
                preflight_freezer(j, socket, false)?;
                continue;
            }
        }
        check(ensured)?;
        if caps {
            check(
                crate::unixsock::guard_pin::run(&j.config.sb_root_socket, text(j.tmp)?) == 0,
            )?;
            freezer_log(log::Level::Info, &optional(&out)?, "");
            if let Err(e) = diagnostics(j, &format!("batch_begin_{reason}")) {
                log(log::Level::Warn, &format!("CGROUP_FREEZER_DIAGNOSTICS_ERROR {e}"))?
            }
            return Ok(());
        }
        preflight_freezer(j, socket, true)?;
        attempt += 1;
    }
    Err(invalid())
}

fn pid_list(s: &str) -> bool {
    s.split(',')
        .all(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
}
fn wchan_pass(raw: &str, expected: &str, rc: u8) -> bool {
    if expected == "any" {
        return true;
    }
    let Some(summary) = raw
        .lines()
        .rev()
        .find(|s| s.contains("CGFREEZER_WCHAN_DONE ") || s.contains("CGFREEZER_WCHAN_UID_DONE "))
    else {
        return false;
    };
    let get = |k: &str| {
        summary
            .split_whitespace()
            .rev()
            .filter_map(|v| v.split_once('='))
            .find(|(key, _)| *key == k)
            .map(|(_, v)| v)
    };
    rc == 0
        && (get("ok") == Some("true")
            || (get("outcome") == Some("skipped")
                && get("checked") == Some("0")
                && get("mismatch") == Some("0")))
}
fn evidence(j: &Session, tag: &str, phase: &str, pkg: &str, raw: &str) {
    if !j.debug.is_dir() || raw.is_empty() {
        return;
    }
    let path = j.debug.join(format!(
        "cgroup_{tag}_{}_{}.txt",
        safe_name(phase),
        safe_name(pkg)
    ));
    if let Ok(mut f) = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(speedbackup_native_rs::O_NOFOLLOW_NATIVE | speedbackup_native_rs::O_NONBLOCK)
        .mode(0o600)
        .open(path)
    {
        let _ = f.write_all(raw.as_bytes());
    }
}
fn wchan(j: &Session, pkg: &str, phase: &str, expect: &str) -> Result<bool> {
    if disabled(crate::session_config::options().opt_speedbackup_cgroup_freezer_wchan_confirm()) {
        return Ok(true);
    }
    let out = j.root.join("wchan");
    let user = setting("user")?;
    let combined = matches!(
        phase,
        "before_freeze_stop_backup_local_read_complete"
            | "after_freeze_stop_backup_local_read_complete"
    ) && setting("combined")? == "1";
    let mut response = None;
    if combined && root::hidden("processObserverWchan", &[&user, pkg, expect], &out)? == 0 {
        let raw = read(&out)?;
        let prefix =
            format!("PROCESS_OBSERVER_WCHAN_READY user={user} package={pkg} expect={expect} pids=");
        if let Some(pids) = raw.lines().rev().find_map(|s| s.strip_prefix(&prefix)) {
            if pids == "none" {
                return Ok(true);
            }
            if pid_list(pids) && raw.lines().any(|s| s.starts_with("CGFREEZER_WCHAN_DONE ")) {
                response = Some((0, raw))
            }
        }
    }
    let (rc, raw) = if let Some(reply) = response {
        reply
    } else {
        let pids = observe_guard(j, pkg, "wchan_confirm", false)?;
        if pids.is_empty() {
            return Ok(true);
        }
        check(pid_list(&pids))?;
        query_snapshot(&format!("WCHAN_PID_LIST {user} {pids} {expect}"))?
    };
    evidence(j, "wchan", phase, pkg, &raw);
    let pass = wchan_pass(&raw, expect, rc);
    log(crate::sblog::optional(pass), &format!(
        "CGROUP_WCHAN_CONFIRM phase={phase} pkg={pkg} expected={expect} rc={rc} ok={pass}"
    ))?;
    Ok(pass)
}
fn corrective(j: &Session, pkg: &str, phase: &str, expect: &str, max: &str) -> Result {
    let freeze = expect == "frozen";
    if phase.starts_with("before_freeze_stop_")
        || !matches!(expect, "frozen" | "thawed" | "not-frozen")
    {
        return Ok(());
    }
    let max = max.parse::<usize>().unwrap_or(1).min(2);
    if max == 0 {
        return Ok(());
    }
    let ms = setting(if freeze { "refreeze-ms" } else { "thaw-ms" })?
        .parse::<u32>()
        .unwrap_or(700)
        .min(60_000);
    check(
        pkg.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
    )?;
    let out = j.root.join("corrective");
    for i in 1..=max {
        let name = format!("{phase}_attempt{i}");
        log(log::Level::Warn, &format!(
            "CGROUP_WCHAN_CORRECTIVE_BEGIN phase={phase} pkg={pkg} expected={expect} attempt={i}"
        ))?;
        remove(&out)?;
        if freeze {
            if !env_value("CGROUP_FREEZER_APP_TOKEN").is_empty()
                && crate::session_config::options().opt_cgroup_freezer_app_pkg() == pkg
            {
                let _ = refresh_freezer(pkg, "wchan_corrective", &name);
            } else {
                let user = setting("user")?;
                control(&format!("FREEZE_PKG {pkg} {user} {ms}"), &out)?;
                evidence(j, "wchan_corrective_freeze", &name, pkg, &optional(&out)?);
            }
        } else {
            let uid =
                crate::speedscan::restore_package_maps::inventory::lookup_value(j.tmp, "uid", pkg);
            if let Some(uid) = uid.ok().and_then(|s| s.parse::<u32>().ok()) {
                control(&format!("THAW_UID {uid} {ms}"), &out)?;
                evidence(j, "wchan_corrective_thaw", &name, pkg, &optional(&out)?);
            }
            root::hidden(
                "cgroupFreezeRestorePackage",
                &[&root::current_user(), pkg],
                &out,
            )?;
            evidence(j, "wchan_corrective_restore", &name, pkg, &optional(&out)?);
        }
        if wchan(j, pkg, &format!("after_corrective_{name}"), expect)? {
            return Ok(());
        }
    }
    Err(invalid())
}
fn pid(raw: &str) -> Option<u32> {
    raw.split_whitespace().find_map(|field| {
        field
            .strip_prefix("pid=")?
            .parse::<u32>()
            .ok()
            .filter(|n| *n > 1 && *n <= i32::MAX as u32)
    })
}
fn exit_verified(raw: &str) -> bool {
    raw.lines().any(|line| {
        let mut words = line.split_whitespace();
        words.next() == Some("CGFREEZER_DAEMON_EXIT")
            && words.next() == Some("ok=true")
            && line.split_whitespace().any(|s| s == "activeChildren=0")
            && line.split_whitespace().any(|s| s == "cleanupVerified=true")
    })
}
#[test]
#[ignore = "requires an isolated root-owned Android TMPDIR and deployed cgfreezer"]
fn freezer_exit_churn() -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let dir = std::env::temp_dir().join(format!("probe-{}", std::process::id()));
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let sock = dir.join("cg.sock");
    let path = sock.to_str().ok_or(std::io::ErrorKind::InvalidInput)?;
    let out = dir.join("receipt");
    let mut misses = 0;
    for i in 0..500 {
        let mut child = Command::new(speedbackup_native_rs::host_path!(
            "/.speedbackup/tools/speednative"
        ))
        .args(["cgfreezer", "daemon", path])
        .env(
            "SPEEDBACKUP_FREEZER_OWNER_PID",
            std::process::id().to_string(),
        )
        .stdout(Stdio::null())
        .spawn()?;
        let id = child.id();
        for _ in 0..1000 {
            if socket_identity(path).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let inode = socket_identity(path);
        let mut info = Vec::new();
        let s = root::control_into(path, "DIAGNOSTICS", &mut info);
        let status = pid(&String::from_utf8_lossy(&info));
        let rc = root::stop_freezer(
            path,
            out.to_str().ok_or(std::io::ErrorKind::InvalidInput)?,
            Some(id),
            || socket_identity(path) == inode,
        );
        if rc != 0 {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert_eq!(rc, 0);
        let reaper = std::thread::spawn(move || child.wait());
        let raw = std::fs::read_to_string(&out)?;
        let gone = crate::eventwait::stream_wait::wait_service(id, path);
        let live = socket_identity(path).is_some();
        let ok = reaper
            .join()
            .map_err(|_| std::io::ErrorKind::Other)??
            .success();
        if !(ok
            && s == 0
            && status == Some(id)
            && gone
            && !live
            && pid(&raw) == status
            && exit_verified(&raw))
        {
            misses += 1;
            if misses < 6 {
                eprintln!("miss i={i} id={id} ok={ok} status={status:?} s={s} gone={gone} live={live} raw={raw}");
            }
        }
    }
    std::fs::remove_dir_all(dir)?;
    assert_eq!(misses, 0);
    Ok(())
}
fn shutdown(j: &Session, reason: &str, socket: &str) -> Result {
    let path = Path::new(socket);
    let Some(original) = socket_identity(socket) else {
        let flag = |s| std::env::var(s).as_deref() == Ok("1");
        return if flag("_CGROUP_FREEZER_BATCH_SESSION_ACTIVE")
            || flag("SPEEDBACKUP_CGROUP_FREEZER_SWEEP_ON_NO_SOCKET")
            || crate::session_config::inputs().text_cgroup_freezer_batch_session_reason().is_ok_and(|s| !s.is_empty())
            || j.tmp.join(".cgroup_integrity_pin").is_file()
            || j.tmp.join(".cgfreezer_stop_pending").is_file()
        {
            sweep_daemon(socket)
        } else {
            Ok(())
        };
    };
    check(startup::guard_socket()? == socket)?;
    let snapshot = diagnostics(j, &format!("before_final_stop_{reason}")).unwrap_or_default();
    let used = reason == "normal_finish"
        && snapshot.starts_with("CGFREEZER_DAEMON_STATUS ok=true pid=")
        && pid(&snapshot).is_some();
    let status = if used {
        pid(&snapshot)
    } else {
        if let Ok((0, raw)) = query_snapshot("STATUS") {
            pid(&raw)
        } else {
            None
        }
    };
    let out = j.root.join("exit");
    check(socket_identity(socket).is_none_or(|id| id == original))?;
    check(startup::guard_socket()? == socket)?;
    let rc = root::stop_freezer(socket, text(&out)?, status, || {
        socket_identity(socket) == Some(original)
    });
    if rc == 74 {
        return Err(error("freezer identity changed before stop"));
    }
    let raw = optional(&out).unwrap_or_default();
    let stopped = pid(&raw);
    let wait = stopped
        .or(status)
        .map(|n| n.to_string())
        .unwrap_or_default();
    let gone = stopped
        .or(status)
        .is_some_and(|n| crate::eventwait::stream_wait::wait_service(n, socket));
    let current = socket_identity(socket);
    check(current.is_none() || current == Some(original))?;
    let live = current.is_some();
    let receipt = exit_verified(&raw);
    let confirmed = rc == 0 && gone && !live && stopped.is_some() && stopped == status && receipt;
    let _=log(crate::sblog::outcome(confirmed), &format!("CGROUP_FREEZER_DAEMON_FINAL_STOP reason={reason} rc={rc} pid={wait} confirmed={confirmed} snapshot={used} gone={gone} live={live} receipt={receipt} stopped={stopped:?} status={status:?}"));
    if !confirmed || setting("after-sweep")? == "1" {
        sweep_daemon(socket)?;
        if socket_identity(socket) == Some(original) {
            remove(path)?
        }
    }
    Ok(())
}

// Decisions here are consumed by both the launcher and task controllers.
// A failed live-state query must never count as evidence that a package is gone.
#[test]
fn member_rejects_repeated_fields() {
    assert_eq!(member("boundIno=23", "boundIno"), Some("23"));
    assert_eq!(member("boundIno=23 boundIno=23", "boundIno"), None);
    assert_eq!(member("boundIno=23 other=1 boundIno=24", "boundIno"), None);
}
fn member<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let mut fields = line
        .split_ascii_whitespace()
        .filter_map(|v| v.split_once('='))
        .filter(|v| v.0 == name);
    let value = fields.next()?.1;
    if fields.next().is_some() {
        None
    } else {
        Some(value)
    }
}
fn matching<'a>(body: &'a str, kind: &str, user: &str, package: &str) -> Option<&'a str> {
    body.lines().rev().find(|s| {
        s.split_ascii_whitespace().next() == Some(kind)
            && member(s, "package") == Some(package)
            && member(s, "user") == Some(user)
    })
}

#[derive(Debug, PartialEq)]
struct Foreground<'a> {
    active: bool,
    top: bool,
    alive: bool,
    pids: &'a str,
}
fn foreground<'a>(body: &'a str, user: &str, pkg: &str) -> Option<Foreground<'a>> {
    let row = matching(body, "PROCESS_OBSERVER_FOREGROUND", user, pkg)?;
    let pids = member(row, "alivePids")?;
    let count = member(row, "aliveCount")?.parse::<usize>().ok()?;
    let alive = member(row, "alive")?.parse::<bool>().ok()?;
    if alive != (count != 0)
        || (count == 0 && !pids.is_empty())
        || (count > 0
            && (pids.split(',').count() != count
                || !pid_list(pids)
                || pids
                    .split(',')
                    .any(|p| !p.parse::<i32>().is_ok_and(|v| v > 1))))
    {
        return None;
    }
    Some(Foreground {
        active: member(row, "active")?.parse().ok()?,
        top: member(row, "topTarget")?.parse().ok()?,
        alive,
        pids,
    })
}
fn barrier_quiet(body: &str, user: &str, pkg: &str) -> bool {
    foreground(body, user, pkg).is_some_and(|v| !v.active && !v.top && !v.alive && v.pids.is_empty())
}

#[test]
fn exit_recheck_requires_a_complete_quiet_foreground_snapshot() {
    let row = "PROCESS_OBSERVER_FOREGROUND user=0 package=test.pkg active=false topTarget=false alive=false aliveCount=0 alivePids=";
    assert!(barrier_quiet(row, "0", "test.pkg"));
    for bad in [
        row.replace("user=0", "user=10"),
        row.replace("test.pkg", "test.pkg2"),
        row.replace("active=false", "active=true"),
        row.replace("topTarget=false", "topTarget=true"),
        row.replace("topTarget=false", ""),
        format!("{row}31"),
        row.replace("alive=false aliveCount=0 alivePids=", "alive=true aliveCount=1 alivePids=31"),
    ] {
        assert!(!barrier_quiet(&bad, "0", "test.pkg"));
    }
}

fn rebound_in_background(body: &str, user: &str, pkg: &str) -> bool {
    // Dex sets active = topTarget || alive, including a background IME.
    foreground(body, user, pkg).is_some_and(|v| v.active && v.alive && !v.top)
}
#[test]
fn rebound_requires_verified_live_background() {
    let s = "PROCESS_OBSERVER_FOREGROUND user=0 package=test.pkg active=true topTarget=false alive=true aliveCount=1 alivePids=123";
    assert!(rebound_in_background(s, "0", "test.pkg"));
    for bad in [s.replace("topTarget=false", "topTarget=true"), s.replace("Count=1", "Count=0"),
        s.replace("active=true", "active=false"), s.replace("user=0", "user=10")] {
        assert!(!rebound_in_background(&bad, "0", "test.pkg"));
    }
}
#[test]
fn observer_requires_complete_identity_and_pid_count() {
    let s="PROCESS_OBSERVER_FOREGROUND user=10 package=test.pkg active=false topTarget=false alive=true aliveCount=2 alivePids=31,42";
    assert_eq!(
        foreground(s, "10", "test.pkg").map(|v| v.pids),
        Some("31,42")
    );
    for bad in [
        s.replace("Count=2", "Count=1"),
        s.replace("31", "1"),
        s.replace("true", "false"),
        s.replace("user=10", "user=0"),
        format!("{s} alive=true"),
    ] {
        assert!(foreground(&bad, "10", "test.pkg").is_none())
    }
}
fn save_diagnostic(debug: &Path, name: String, body: &[u8]) {
    if debug.is_dir() && !body.is_empty() {
        if let Ok(mut file) = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(
                speedbackup_native_rs::O_NOFOLLOW_NATIVE | speedbackup_native_rs::O_NONBLOCK,
            )
            .open(debug.join(name))
        {
            let _ = file.write_all(body);
        }
    }
}

fn barrier_delay(fast: bool, input: &str) -> u64 {
    let ms = input
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| input.parse::<u64>().ok())
        .flatten();
    if fast {
        ms.unwrap_or(80).min(300)
    } else {
        ms.unwrap_or(300)
    }
}

#[test]
fn barrier_defaults_and_fast_limit() {
    assert_eq!(barrier_delay(true, ""), 80);
    assert_eq!(barrier_delay(true, "400"), 300);
    assert_eq!(barrier_delay(false, "400"), 400);
    assert_eq!(barrier_delay(false, "-1"), 300);
    assert_eq!(barrier_delay(true, "0"), 0);
}

pub(super) fn observer_record(
    client: &root::Client<'_>,
    user: &str,
    pkg: &str,
    debug: &Path,
    stage: &str,
) -> Option<String> {
    let mut args = vec![user.to_owned()];
    let (cmd, name) = if pkg.is_empty() {
        (
            "processObserverTop",
            format!("process_observer_top_{}.txt", safe_name(stage)),
        )
    } else {
        args.push(pkg.to_owned());
        (
            "processObserverForeground",
            format!(
                "process_observer_foreground_{}_{}.txt",
                safe_name(stage),
                safe_name(pkg)
            ),
        )
    };
    let reply = client.args("hiddenapi", cmd, &args).ok()?;
    save_diagnostic(debug, name, &reply.body);
    if reply.code != 0 {
        return None;
    }
    String::from_utf8(reply.body).ok()
}
pub(super) fn archive_processes(j: &Session, pkg: &str) -> Result<(String, u8)> {
    let user = root::current_user();
    let socket = j.config.sb_root_socket.clone();
    if !disabled(&j.config.process_observer_direct_status) {
        if let Some(raw) = observer_record(
            &root::Client { socket: &socket },
            &user,
            pkg,
            j.debug,
            "tar_error",
        ) {
            if let Some(record) = foreground(&raw, &user, pkg) {
                return Ok((record.pids.replace(',', "\n"), u8::from(!record.active)));
            }
        }
    }
    let fg = match crate::unixsock::foreground_state(&socket, &user, pkg, "") {
        Ok(active) => u8::from(!active),
        Err(_) => 2,
    };
    let mut cmd = std::process::Command::new("/system/bin/dumpsys");
    cmd.args(["activity", "processes"]);
    let mut bytes = Vec::new();
    let mut pids = Vec::new();
    if read_tool(cmd, |chunk| {
        if bytes.len() + chunk.len() > 16 * 1024 * 1024 {
            return Err(invalid());
        }
        bytes.extend_from_slice(chunk);
        Ok(())
    })
    .is_ok()
    {
        let lines = String::from_utf8_lossy(&bytes)
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        crate::speedscan::process_helpers::write_proc_pids(pkg, &user, &lines, &mut pids)?;
    }
    Ok((String::from_utf8(pids).map_err(io::Error::other)?, fg))
}
fn observe_guard(j: &Session, pkg: &str, stage: &str, top: bool) -> Result<String> {
    check(!disabled(
        &crate::session_config::current().process_observer_direct_status.clone(),
    ))?;
    let socket = crate::session_config::inputs().text_sb_root_socket().map_err(|_| invalid())?;
    let client = root::Client { socket: &socket };
    let user = root::current_user();
    if top {
        let _ = observer_record(&client, &user, "", j.debug, stage);
    }
    let body = observer_record(&client, &user, pkg, j.debug, stage).ok_or_else(invalid)?;
    Ok(foreground(&body, &user, pkg)
        .ok_or_else(invalid)?
        .pids
        .to_owned())
}

fn stop_scanned(scan: i32, stop: impl FnOnce() -> Result) -> Result<bool> {
    match scan {
        0 => Ok(false),
        124 => stop().map(|()| true),
        _ => Err(invalid()),
    }
}
#[test]
fn payload_stop_requires_live_and_verified_receipt() {
    for rc in [0, 1, 2, 74, 124] {
        let mut calls = 0;
        let outcome = stop_scanned(rc, || { calls += 1; Ok(()) });
        assert_eq!(calls, i32::from(rc == 124));
        assert_eq!(outcome.ok(), match rc { 0 => Some(false), 124 => Some(true), _ => None });
    }
    assert!(stop_scanned(124, || Err(invalid())).is_err());
}

enum StopBoundary {
    PayloadEnd,
    LegacyImeRetry,
}
enum StopReceipt {
    Gone,
    Accepted,
}

// A package can be stopped again only on the first payload, after two
// proven live-before-mutation receipts. Never restart a write or a clear.
fn prepare_respawn(
    mut route: impl FnMut(&str, &str) -> Result<String>,
    live: impl FnOnce() -> Result<bool>,
    stop: impl FnOnce() -> Option<StopReceipt>,
    confirm: impl FnOnce(StopReceipt) -> bool,
    gone: impl FnOnce() -> bool,
) -> Result {
    let first = route("begin", "-")?;
    let mut lines = first.lines();
    let stamp = lines.next().and_then(|s| s.strip_prefix("V1 ")).ok_or_else(invalid)?;
    check(!stamp.is_empty() && lines.next() == Some("SAFE"))?;
    if live()? {
        let receipt = stop().ok_or_else(invalid)?;
        if matches!(receipt, StopReceipt::Accepted) {
            check(route("accepted", stamp)? == format!("RECHECK {stamp}"))?;
        }
        check(confirm(receipt))?;
    }
    let last = route("finish", stamp)?;
    let mut lines = last.lines();
    check(lines.next() == first.lines().next() && lines.next() == Some("SAFE") && gone())?;
    Ok(())
}

#[test]
fn initial_respawn_is_not_a_write_receipt() {
    use std::cell::RefCell;
    let run = |case: &str| {
        let calls = RefCell::new(Vec::new());
        let note = |s: &str| calls.borrow_mut().push(s.to_owned());
        let result = prepare_respawn(|stage, stamp| {
            note(stage);
            assert_eq!(stamp, if stage == "begin" { "-" } else { "17:10111:1:exclusive" });
            Ok(match (stage, case) {
                ("begin", "v2") => "SKIP",
                ("begin", "hard") => "HARD",
                ("begin", "noop") => "NOOP",
                ("begin", "unsafe") => "V1 17:10111:1:exclusive\nHARD",
                ("accepted", "lost") => "RECHECK 18:10111:1:exclusive",
                ("accepted", _) => "RECHECK 17:10111:1:exclusive",
                ("finish", "replaced") => "V1 18:10111:1:exclusive\nSAFE",
                ("finish", "missing") => "V1 17:10111:1:exclusive\nNOOP",
                _ => "V1 17:10111:1:exclusive\nSAFE\naudit",
            }.into())
        }, || Ok(case != "departed"), || {
            note("stop");
            match case {
                "denied" => None,
                "gone" => Some(StopReceipt::Gone),
                _ => Some(StopReceipt::Accepted),
            }
        }, |_| { note("confirm"); case != "unconfirmed" },
        || { note("gone"); case != "restarted" });
        (result.ok(), calls.into_inner().join(" "))
    };
    assert_eq!(run("v2"), (None, "begin".into()));
    for case in ["hard", "noop", "unsafe"] {
        assert_eq!(run(case), (None, "begin".into()));
    }
    assert_eq!(run("departed"), (Some(()), "begin finish gone".into()));
    assert_eq!(run("denied"), (None, "begin stop".into()));
    assert_eq!(run("lost"), (None, "begin stop accepted".into()));
    assert_eq!(run("unconfirmed"), (None, "begin stop accepted confirm".into()));
    assert_eq!(run("gone"), (Some(()), "begin stop confirm finish gone".into()));
    assert_eq!(run("accepted"), (Some(()), "begin stop accepted confirm finish gone".into()));
    for case in ["replaced", "missing", "restarted"] {
        assert_eq!(run(case).0, None);
    }
}

impl StopReceipt {
    fn confirm(self, local: impl FnOnce() -> bool, full: impl FnOnce() -> bool) -> bool {
        match self {
            Self::Gone => local(),
            Self::Accepted => full(),
        }
    }
}
struct Package<'a> {
    client: root::Client<'a>,
    user: &'a str,
    name: &'a str,
    verify: &'a str,
}
impl Package<'_> {
    fn request(&self, command: &str, extra: &[&str]) -> Option<String> {
        let mut args = vec![self.user.to_owned(), self.name.to_owned()];
        args.extend(extra.iter().map(|s| s.to_string()));
        let reply = self.client.args("hiddenapi", command, &args).ok()?;
        if reply.code != 0 {
            return None;
        }
        String::from_utf8(reply.body).ok()
    }
    fn live(&self) -> Option<(bool, bool)> {
        let data = self.request("processObserverForeground", &[])?;
        let status = foreground(&data, self.user, self.name)?;
        Some((status.active || status.top, status.alive))
    }
    fn barrier(&self, stage: &str, debug: &Path, deep: bool, delay: u64) -> Option<String> {
        let probe = |suffix: &str| {
            observer_record(
                &self.client,
                self.user,
                self.name,
                debug,
                &format!("{stage}_{suffix}"),
            )
        };
        let before = probe("before")?;
        let status = foreground(&before, self.user, self.name)?;
        if status.active {
            for (key, cmd, prefix) in [
                ("uid", "uidLiveState", "uid_live_state"),
                (
                    "install",
                    "packageInstallSnapshot",
                    "package_install_snapshot",
                ),
                (
                    "restriction",
                    "packageRestrictionSnapshot",
                    "package_restriction_snapshot",
                ),
            ] {
                if key != "uid" && !deep {
                    continue;
                }
                if let Ok(reply) = self.client.args(
                    "hiddenapi",
                    cmd,
                    &[self.user.to_owned(), self.name.to_owned()],
                ) {
                    let name = format!(
                        "{prefix}_{}_{}.txt",
                        safe_name(&format!("{stage}_{key}_before")),
                        safe_name(self.name)
                    );
                    save_diagnostic(debug, name, &reply.body);
                }
            }
            if status.top {
                let duration = std::time::Duration::from_millis(delay);
                let started = std::time::Instant::now();
                // At most one early Binder recheck. An exit event cannot prove
                // absence of a replacement PID, nor that the task left TOP.
                if !duration.is_zero() && !status.pids.is_empty()
                    && started.checked_add(duration).is_some_and(|deadline| {
                        crate::procwait::wait_exit_hint(status.pids, deadline)
                    })
                {
                    if let Some(row) = probe("after_wait") {
                        if barrier_quiet(&row, self.user, self.name) {
                            return Some(row);
                        }
                    }
                }
                let remaining = duration.saturating_sub(started.elapsed());
                if !remaining.is_zero() {
                    std::thread::sleep(remaining);
                }
                return probe("after_wait");
            }
        }
        Some(before)
    }
    fn verified_stop(&self, data: &str) -> bool {
        matching(data, "FORCE_STOP_VERIFY", self.user, self.name).is_some_and(|s| {
            member(s, "ok") == Some("true")
                && member(s, "forceStopOk") == Some("true")
                && member(s, "aliveAfter") == Some("false")
                && member(s, "topTargetAfter") == Some("false")
        })
    }
    fn stop_receipt(&self, verify: bool) -> Option<StopReceipt> {
        if verify
            && self
                .request("forceStopPackageVerify", &[self.verify])
                .is_some_and(|data| self.verified_stop(&data))
        {
            return Some(StopReceipt::Gone);
        }
        let result = operation_result(
            &self.request("forceStopPackageBatch", &[])?,
            "force-stop",
            "ok",
        )
        .ok()?;
        (result[8] == self.user && result[9] == self.name).then_some(StopReceipt::Accepted)
    }
    fn force_stop(&self) -> Option<StopReceipt> {
        self.stop_receipt(true)
    }
    fn prepare_v1_respawn(&self, job: &Session, token: &str) -> Result {
        let id = self.user.parse::<u32>().map_err(|_| invalid())?;
        let scan = || crate::procwait::wait_scan_into("pkg", self.name, 0, 0, id, false, &mut io::sink());
        let current = || check(root::current_user() == self.user && startup::user()? == self.user
            && restore_token(&optional(&job.tmp.join(CG))?, self.name)?.as_deref() == Some(token));
        {
            let route = |stage: &str, stamp: &str| {
                current()?;
                let reply = crate::cgfreezer::coordinator::call(self.client.socket, "prepareV1Respawn",
                    &[self.user.into(), self.name.into(), token.into(), stage.into(), stamp.into()])?;
                let result = reply.lines().next().unwrap_or_default().split_whitespace().next().unwrap_or("-");
                log(log::Level::Info, &format!("RESTORE_V1_PREPARE package={} stage={stage} outcome={result}", self.name))?;
                for line in reply.lines().filter(|l| l.starts_with("PROCESS_OBSERVER_")
                    || l.starts_with("CGROUP_FREEZE_PRIMARY_")) {
                    log(log::Level::Info, line)?;
                }
                current()?;
                Ok(reply)
            };
            prepare_respawn(route, || {
                let roles = Roles::load(job, true)?;
                check(!roles.target(self.name) && !roles.guarded(self.name)
                    && !self_package(self.name)? && (job.config.audio_playback_file.is_empty()
                        || !audio_playback::Playback::default().blocks(self.name)?))?;
                current()?;
                stop_scanned(scan(), || Ok(()))
            }, || self.stop_receipt(false), |r| self.confirm_stop(id, r), || self.gone(id, 0, 0))?;
        }
        current()
    }
    fn local_absent(&self, user: u32) -> bool {
        crate::procwait::wait_scan_into("pkg", self.name, 0, 0, user, true, &mut std::io::sink()) == 0
    }
    // No delay or Binder stop on the common empty path. Only an explicit
    // live scan is permission to attempt the existing event-driven stop.
    fn stop_if_live(&self, id: u32, job: &Session, token: &str, boundary: StopBoundary) -> Result<bool> {
        let scan = crate::procwait::wait_scan_into("pkg", self.name, 0, 0, id, false, &mut io::sink());
        stop_scanned(scan, || {
            check(job.config.audio_playback_file.is_empty()
                || !audio_playback::Playback::default().blocks(self.name)?)?;
            let current = || check(root::current_user() == self.user
                && restore_token(&optional(&job.tmp.join(CG))?, self.name)?.as_deref() == Some(token));
            current()?;
            let receipt = self.force_stop().ok_or_else(invalid)?;
            let retire = matches!(boundary, StopBoundary::PayloadEnd)
                && matches!(receipt, StopReceipt::Accepted);
            if retire {
                // A new opaque v1 leaf can arrive after pre-clear retirement.
                // The Binder wait may have outlived this owner. Never adopt a
                // replacement token, or treat a retired leaf as proof of exit.
                current()?;
                self.retire_opaque_stop(token)?;
            }
            check(self.confirm_stop(id, receipt))?;
            if retire { current()?; }
            Ok(())
        })
    }
    fn retire_opaque_stop(&self, token: &str) -> Result {
        let retired = crate::cgfreezer::coordinator::call(self.client.socket, "retireOpaqueStop",
            &[self.user.to_owned(), self.name.to_owned(), token.to_owned()])?;
        let n = retired.parse::<usize>().map_err(|_| invalid())?;
        if n > 0 {
            log(log::Level::Info, &format!("RESTORE_V1_FATAL_RETIRE package={} opaque=true count={n}", self.name))?;
        }
        Ok(())
    }
    fn confirm_stop(&self, user: u32, receipt: StopReceipt) -> bool {
        receipt.confirm(|| self.local_absent(user), || self.gone(user, 50, 450))
    }
    fn stop_for_prepare(&self, user: u32) -> bool {
        self.force_stop().is_some_and(|receipt| self.confirm_stop(user, receipt))
    }
    fn gone(&self, user: u32, ms: i64, slack: i64) -> bool {
        crate::procwait::wait_scan_gone("pkg", self.name, ms.saturating_add(slack), ms, user) == 0
            && self.live() == Some((false, false))
    }
    fn stable(&self, user: u32, ms: i64, recent: bool) -> i32 {
        if ms == 0 {
            return 0;
        }
        if recent && self.gone(user, 0, 0) {
            return 10;
        }
        for slack in [1200, 800] {
            // A configured hard-quiesce window protects mutable data even
            // after a verified stop. Reject immediate respawn on its first scan.
            let quiet = self.force_stop().is_some_and(|receipt| {
                receipt.confirm(
                    || crate::procwait::wait_scan_gone_with_admission(
                        "pkg", self.name, ms.saturating_add(slack), ms, user, true,
                    ) == 0,
                    || self.gone(user, ms, slack),
                )
            });
            if quiet {
                return 0;
            }
            if !self.live().is_some_and(|(_, alive)| alive) {
                break;
            }
        }
        1
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Quiesce {
    Inspect,
    Stop,
    Escalate,
    Block,
}
fn settle(mut step: impl FnMut(Quiesce) -> Result<(bool, bool)>) -> Result<bool> {
    use Quiesce::*;
    if step(Inspect)?.0 {
        return Ok(false);
    }
    let (gone, verified) = step(Stop)?;
    if gone {
        return Ok(false);
    }
    let (gone, second) = step(Escalate)?;
    if gone {
        return Ok(false);
    }
    check(verified && second && step(Block)?.0)?;
    Ok(true)
}
#[test]
fn only_verified_respawn_can_hold_an_enablement_lease() {
    for (gone, verified) in [(true, true), (true, false), (false, false), (false, true)] {
        let mut calls = Vec::new();
        let result = settle(|step| {
            calls.push(step);
            Ok(match step {
                Quiesce::Inspect => (false, false),
                Quiesce::Stop => (gone, verified),
                Quiesce::Escalate => (false, true),
                Quiesce::Block => (true, true),
            })
        });
        assert_eq!(result.is_ok(), gone || verified);
        assert_eq!(calls.contains(&Quiesce::Block), !gone && verified);
    }
}
fn restore_token(rows: &str, pkg: &str) -> Result<Option<String>> {
    let mut token = None;
    for row in rows.lines() {
        let mut cols = row.split('\t');
        let id = cols.next().ok_or_else(invalid)?;
        if cols.next() != Some(pkg) {
            continue;
        }
        check(
            token.is_none()
                && id.parse::<u32>().is_ok_and(|v| v > 0)
                && cols.nth(1) == Some("restore_app_scope"),
        )?;
        token = Some(id.to_owned());
    }
    Ok(token)
}
#[test]
fn freezer_adoption_is_exclusive_and_package_bound() -> Result {
    let row = "17\torg.one\tOne\trestore_app_scope\n";
    assert_eq!(restore_token(row, "org.one")?.as_deref(), Some("17"));
    assert_eq!(restore_token(row, "org.other")?, None);
    assert!(restore_token(&row.repeat(2), "org.one").is_err());
    assert!(restore_token(&row.replace("restore", "backup"), "org.one").is_err());
    Ok(())
}

pub(super) fn restore_pool_allowed(j: &Session, pkg: &str) -> Result<bool> {
    if self_package(pkg)? {
        return Ok(false);
    }
    let roles = Roles::load(j, true)?;
    if roles.target(pkg) || guard_policy::home_or_ime(pkg) {
        return Ok(false);
    }
    let flags = guard_policy::classify_request(guard_policy::PolicyInput {
        pkg,
        restore: "1",
        home: &roles.home,
        ime: &roles.ime,
        use_home: &j.config.cgroup_fast_settle_default_home,
        use_ime: &j.config.cgroup_fast_settle_default_ime,
        extra_fast: &j.config.cgroup_fast_settle_packages,
        extra_risk: &j.config.process_observer_high_risk_packages,
        freeze: &j.config.cgroup_freezer,
        net: &j.config.uid_netblock,
        net_policy: &j.config.uid_netblock_policy,
    })
    .ok_or_else(invalid)?;
    Ok(!flags
        .split_ascii_whitespace()
        .any(|v| matches!(v, "protected" | "net" | "global")))
}
// Never cache across an install or across users. A legacy daemon's ordinary
// package snapshot cannot authorize the trim or disable paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProviderProfile {
    Ordinary,
    Guard,
    Protected,
    Unknown,
}

impl ProviderProfile {
    fn freeze_requested(self, scoped: bool, escalate: bool, previous: bool) -> bool {
        scoped || (self == Self::Guard && !previous && escalate)
    }
    fn guarded_unknown(self, scoped: bool) -> bool {
        self == Self::Unknown && scoped
    }
    fn needs_quiet_exit(self, previous: bool) -> bool {
        self == Self::Unknown || (!previous && self == Self::Guard)
    }
}

fn provider_profile(data: &str, user: &str, pkg: &str) -> ProviderProfile {
    use ProviderProfile::*;
    let mut fields = data.trim_end_matches(['\r', '\n']).split('\t');
    if fields.next() != Some("PROVIDER_GUARD_V1")
        || fields.next() != Some(user)
        || fields.next() != Some(pkg)
    {
        return Unknown;
    }
    match (fields.next(), fields.next()) {
        (Some("ordinary"), None) => Ordinary,
        (Some("guard"), None) => Guard,
        (Some("protected"), None) => Protected,
        _ => Unknown,
    }
}

impl Package<'_> {
    fn provider_profile(&self) -> ProviderProfile {
        self.request("packageInstallSnapshot", &["--provider-guard"])
            .map(|s| provider_profile(&s, self.user, self.name))
            .unwrap_or(ProviderProfile::Unknown)
    }
}

fn provider_ready_uid(reply: &str, user: &str, pkg: &str, token: &str) -> Option<u32> {
    let value = reply
        .strip_suffix('\n')?
        .strip_prefix(&format!("PROVIDER_READY_V1\t{user}\t{pkg}\t{token}\t"))?;
    let uid = value.parse::<u32>().ok()?;
    (uid.to_string() == value
        && uid / 100000 == user.parse::<u32>().ok()?
        && (10000..=19999).contains(&(uid % 100000)))
    .then_some(uid)
}

#[test]
fn provider_ready_requires_matching_scope() {
    let read = |r| provider_ready_uid(r, "10", "org.app", "71");
    assert_eq!(
        read("PROVIDER_READY_V1\t10\torg.app\t71\t1010001\n"),
        Some(1010001)
    );
    for bad in [
        "NOT_READY\n",
        "PROVIDER_READY_V1\t10\torg.app\t7\t1010001\n",
        "PROVIDER_READY_V1\t10\torg.app\t71\t10001\n",
        "PROVIDER_READY_V1\t10\torg.app\t71\t1001000\n",
        "PROVIDER_READY_V1\t10\torg.app\t71\t1010001\nX\n",
        "PROVIDER_READY_V1\t10\torg.other\t71\t1010001\n",
    ] {
        assert_eq!(read(bad), None);
    }
}

impl Package<'_> {
    fn provider_quiet(&self, token: &str, id: u32, settle: bool) -> bool {
        if !token.parse::<i32>().is_ok_and(|t| t > 0) {
            return false;
        }
        let ready = || {
            let flag = if settle {
                "--provider-settle"
            } else {
                "--provider-ready"
            };
            self.request("packageInstallSnapshot", &[flag, token])
                .and_then(|reply| provider_ready_uid(&reply, self.user, self.name, token))
        };
        if settle
            && crate::procwait::wait_scan_into("pkg", self.name, 0, 0, id, false, &mut io::sink())
                != 0
        {
            return false;
        }
        let Some(uid) = ready() else { return false };
        let Ok(socket) = startup::guard_socket() else {
            return false;
        };
        let command = format!(
            "ATTEMPT_STATUS {} {} {uid} quiet-probe {token}",
            self.user, self.name
        );
        let mut reply = Vec::new();
        // Check both the full exclusive UID and named processes with other
        // UIDs. Bracket the fast scan with readiness receipts. In recovery
        // mode the observer already waited for a full quiet interval.
        root::control_into(socket, &command, &mut reply) == 0
            && reply == b"CGFREEZER_ATTEMPT result=QUIET\n"
            && crate::procwait::wait_scan_into("pkg", self.name, 0, 0, id, false, &mut io::sink())
                == 0
            && (settle || ready() == Some(uid))
    }
}

#[test]
fn provider_rpc_failure_keeps_scoped_freeze_and_denies_escalation() {
    let missing = std::env::temp_dir().join(format!("missing-root-{}.sock", std::process::id()));
    let app = Package {
        client: root::Client { socket: missing.to_str().unwrap() },
        user: "0",
        name: "org.speedbackup.testvone",
        verify: "",
    };
    let profile = app.provider_profile();
    assert_eq!(profile, ProviderProfile::Unknown);
    assert!(profile.guarded_unknown(true));
    assert!(!profile.guarded_unknown(false));
    assert!(!ProviderProfile::Ordinary.guarded_unknown(true));
    for previous in [true, false] {
        assert!(profile.needs_quiet_exit(previous));
        assert!(profile.freeze_requested(true, false, previous));
        assert!(!profile.freeze_requested(false, true, previous));
    }
}

#[test]
fn provider_facts_are_user_and_package_bound() {
    use ProviderProfile::*;
    for previous in [false, true] {
        assert!(Unknown.needs_quiet_exit(previous));
        for escalate in [false, true] {
            assert!(Unknown.freeze_requested(true, escalate, previous));
            assert!(!Unknown.freeze_requested(false, escalate, previous));
            assert_eq!(Guard.freeze_requested(false, escalate, previous), !previous && escalate);
        }
        assert_eq!(Guard.needs_quiet_exit(previous), !previous);
        assert!(!Ordinary.needs_quiet_exit(previous));
        assert!(!Protected.needs_quiet_exit(previous));
    }
    let read = |s| provider_profile(s, "10", "example.any");
    assert_eq!(read("PROVIDER_GUARD_V1\t10\texample.any\tguard\n"), Guard);
    assert_eq!(
        read("PROVIDER_GUARD_V1\t10\texample.any\tordinary"),
        Ordinary
    );
    assert_eq!(
        read("PROVIDER_GUARD_V1\t10\texample.any\tprotected"),
        Protected
    );
    for bad in [
        "PROVIDER_GUARD_V1\t0\texample.any\tordinary",
        "PROVIDER_GUARD_V1\t10\texample.any.beta\tordinary",
        "PROVIDER_GUARD_V1\t10\texample.any\tordinary\tguard",
        "PROVIDER_GUARD_V1\t10\texample.any\tordinary\nother",
        "PROVIDER_GUARD_V1\t10\texample.any\tunknown",
        "PACKAGE_INSTALL_SNAPSHOT_DONE ok=true",
        "",
    ] {
        assert_eq!(read(bad), Unknown);
    }
}
pub(super) struct RestoreGuard<'a> {
    owner: BackupGuard<'a>,
    pub(super) trimmed: bool,
    defer: bool,
    protected: bool,
}
impl<'a> RestoreGuard<'a> {
    pub(super) fn start(
        j: &'a Session<'a>,
        pkg: &'a str,
        label: &'a str,
        previous: bool,
        confirmed: &str,
        visible: &str,
    ) -> Result<Self> {
        let mut owner = BackupGuard::open(j, pkg, label)?;
        owner.restore = true;
        check(restore_token(&optional(&j.tmp.join(CG))?, pkg)?.is_none())?;
        let roles = Roles::load(j, true)?;
        let flags = owner.policy(
            &crate::session_config::current().cgroup_freezer,
            &crate::session_config::current().uid_netblock_policy,
        )?;
        let has = |flag| flags.split_ascii_whitespace().any(|v| v == flag);
        let protected = guard_policy::frozen_writer(pkg, &roles.home, &roles.ime);
        let post = crate::session_config::options().opt_speedbackup_restore_post_state_guard().to_owned();
        let defer = !protected
            && !roles.guarded(pkg)
            && !disabled(&post)
            && post != "none"
            && !has("excluded") && !self_package(pkg)?
            && (has("global") || has("scope") || has("risk") || has("fast"));
        let user = startup::user()?;
        check(user == root::current_user())?;
        let direct = !disabled(&crate::session_config::current().process_observer_direct_status);
        // A newly registered sync provider can start after the first empty
        // process snapshot. Stop it before the destructive clear, never retry
        // a clear whose post-mutation receipt is uncertain.
        let probe_provider = (!previous || has("global") || has("scope"))
            && !protected
            && !roles.target(pkg)
            && !guard_policy::home_or_ime(pkg)
            && !guard_policy::never(pkg)
            && !self_package(pkg)?
            && !disabled(&crate::session_config::current().restore_live_guard);
        let mut profile = ProviderProfile::Ordinary;
        if probe_provider {
            startup::ensure_root(j.tmp, false)?;
            let socket = crate::session_config::current().sb_root_socket.clone();
            profile = owner.app(&socket, &user, "").provider_profile();
            // An older daemon cannot attest provider metadata. Require a
            // stable exit without granting new freezer or disable privileges.
            if profile == ProviderProfile::Unknown {
                let _ = log(log::Level::Warn, &format!(
                    "RESTORE_PROVIDER_UNKNOWN pkg={pkg} user={user} action=verify_exit"
                ));
            }
        }
        let provider_race = profile.needs_quiet_exit(previous);
        let scoped = profile.freeze_requested(has("global") || has("scope"), has("escalate"), previous)
            && !protected && !has("excluded") && !self_package(pkg)?;
        // A role is excluded from ordinary guards but cannot enter the
        // destructive writer without its own protected restore token.
        let writer = protected && guard_policy::restore_writer(
            pkg, &roles.home, &roles.ime, &j.config.cgroup_freezer,
        ) && !self_package(pkg)?;
        let trimmed = !protected && !scoped && direct
            && !provider_race
            && !self_package(pkg)?
            && !has("protected")
            && owner.batch()?.is_some()
            && startup::ensure_root(j.tmp, false).is_ok()
            && guard_policy::can_trim(
                crate::session_config::options().opt_speedbackup_restore_low_risk_guard_trim(),
                previous, confirmed, visible,
            )
            && trim_idle(&crate::session_config::current().sb_root_socket, &user, pkg, j.debug) == Ok(true);
        if trimmed {
            log(log::Level::Info, &format!("RESTORE_LOW_RISK_GUARD_TRIM_APPLY pkg={pkg}"))?;
        } else {
            if scoped || writer {
                // A frozen process may retain its old DB handles. Require a
                // confirmed stop before issuing any restore freezer request.
                check(j.config.audio_playback_file.is_empty()
                    || !audio_playback::Playback::default().blocks(pkg)?)?;
                startup::ensure_root(j.tmp, false)?;
                let socket = crate::session_config::current().sb_root_socket.clone();
                let app = owner.app(&socket, &user, &j.config.force_stop_verify_timeout_ms);
                let id = user.parse().map_err(io::Error::other)?;
                let selected = ime_before_stop(j, pkg).and_then(|(active, id)| active.then_some(id));
                let stopped = app.stop_for_prepare(id);
                // The IME service can have a queued bind even after Android
                // switches DEFAULT_INPUT_METHOD and the first receipt is clean.
                // Re-snapshot only that service, before acquiring any lease.
                let mut provisional = None;
                let switched = if (stopped || selected.is_some()) && writer && pkg == roles.ime
                    && pinned_ime(j.tmp, &user)?.as_deref() == Some(pkg)
                {
                    let observation = match &selected {
                        Some(saved) => crate::android_settings::stopped_ime(&socket, &user, saved),
                        None => crate::android_settings::default_ime(&socket, &user),
                    };
                    if stopped {
                        let current = observation.map_err(|_| invalid())?;
                        let changed = current.split_once('/').is_some_and(|v| v.0 != pkg);
                        if selected.is_some() { record_ime_stop(j, Some(current)); }
                        changed
                    } else {
                        provisional = observation.ok().filter(|v| Some(v) != selected.as_ref());
                        false
                    }
                } else { false };
                if !stopped || switched {
                    check(writer && roles.target(pkg) && root::current_user() == user)?;
                    let status = app.request("processObserverForeground", &[]).ok_or_else(invalid)?;
                    let scan = crate::procwait::wait_scan_into("pkg", pkg, 0, 0, id, false, &mut io::sink());
                    if stopped && scan == 0 && foreground(&status, &user, pkg)
                        .is_some_and(|v| !v.active && !v.alive && !v.top)
                    {
                        // No rebound. Do not send another Binder stop.
                    } else {
                        let latest = if rebound_in_background(&status, &user, pkg) { status }
                            else { app.request("processObserverForeground", &[]).ok_or_else(invalid)? };
                        check(scan == 124 && rebound_in_background(&latest, &user, pkg)
                        && (j.config.audio_playback_file.is_empty()
                            || !audio_playback::Playback::default().blocks(pkg)?)
                        && restore_token(&optional(&j.tmp.join(CG))?, pkg)?.is_none())?;
                        log(log::Level::Info, &format!("RESTORE_ROLE_REBOUND pkg={pkg} action=verify_stop"))?;
                        let rebound = ime_before_stop(j, pkg);
                        check(app.stop_for_prepare(id))?;
                        match (rebound, provisional) {
                            (Some((true, _)), _) => record_ime_stop(j, None),
                            (Some((false, before)), Some(first)) if before == first => {
                                let after = crate::android_settings::default_ime(&socket, &user).ok();
                                if let Some(s) = j.restore_docs.ime_selection.borrow_mut().as_mut() {
                                    s.confirm_rebound(&first, &before, after);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if writer {
                    let quiet_only = legacy_role(pkg, &roles.home, &roles.ime);
                    let admission = owner.freeze_mode(!quiet_only).and_then(|_| check(owner.frozen()));
                    if let Err(e) = admission {
                        log(log::Level::Error, &format!(
                            "RESTORE_WRITER_GUARD_FAILED pkg={pkg} quietOnly={quiet_only} kind={:?}", e.kind()
                        ))?;
                        return Err(e);
                    }
                } else if let Err(e) = owner.freeze() {
                    log(log::Level::Error, &format!(
                        "RESTORE_FREEZE_UNAVAILABLE pkg={pkg} kind={:?}",
                        e.kind()
                    ))?;
                    check(restore_token(&optional(&j.tmp.join(CG))?, pkg)?.is_none())?;
                    let _ = ui_raw((log::Level::Warn, "2"), &format!("{pkg} · {}", tr("凍結守衛不可用，尚未確認資料靜止")));
                }
                if profile.guarded_unknown(scoped) && !owner.frozen() {
                    let _ = log(log::Level::Error, &format!("RESTORE_PROVIDER_UNSAFE pkg={pkg} reason=unknown_without_lease action=retry"));
                    return Err(io::Error::other("無法確認內容提供者狀態及凍結保護，請重試還原"));
                }
            }
            let watch = || -> Result<bool> {
                if let Err(e) = owner.watch(has("net")) {
                    log(log::Level::Error, &format!(
                        "RESTORE_OBSERVER_UNAVAILABLE pkg={pkg} kind={:?}",
                        e.kind()
                    ))?;
                    return Ok(false);
                }
                Ok(true)
            };
            if provider_race {
                // A respawn guard is not a frozen-write lease. Require actual
                // process exit and still perform the normal clear admission.
                let socket = crate::session_config::current().sb_root_socket.clone();
                let timeout = crate::session_config::current().force_stop_verify_timeout_ms.clone();
                let app = owner.app(&socket, &user, &timeout);
                let id = user.parse::<u32>().map_err(io::Error::other)?;
                let watching = watch()?;
                let eligible = watching
                    && profile == ProviderProfile::Guard
                    && !disabled(&crate::session_config::current().restore_guard_fastpath)
                    && !disabled(&crate::session_config::current().process_observer_guard);
                let token = owner.held.borrow().freezer.clone().filter(|_| eligible);
                let fast = token
                    .as_deref()
                    .is_some_and(|t| app.provider_quiet(t, id, false));
                let rc = if fast {
                    0
                } else {
                    restore_wait_observed(
                        &app,
                        id,
                        ["auto", "0", "", "350", "1200", "700"],
                        token.as_deref(),
                        &mut io::sink(),
                        &mut io::sink(),
                    )
                };
                let _=log(crate::sblog::outcome(rc == 0), &format!("RESTORE_PROVIDER_GUARD fast={fast} pkg={pkg} user={user} cgroupSession={} quietRc={rc} packageDisabled=false", owner.frozen()));
                check(rc == 0)?;
            } else if !has("excluded") && !protected {
                check(owner.stop_app()?)?;
            }
            if writer {
                check(watch()?)?;
            } else if !provider_race && !has("excluded") && !protected {
                watch()?;
            }
            if !disabled(&crate::session_config::current().restore_live_guard)
                && !guard_policy::critical(pkg)
            {
                let _ = observe_guard(j, pkg, "restore_app_scope", false);
            }
        }
        // If no lease could be acquired, keep the immediate exit probe.
        let defer = defer && (owner.frozen() || has("risk") || has("fast"));
        Ok(Self {
            owner,
            trimmed,
            defer,
            protected,
        })
    }
    pub(super) fn pooled(
        j: &'a Session<'a>,
        pkg: &'a str,
        label: &'a str,
        trimmed: bool,
    ) -> Result<Self> {
        let mut owner = BackupGuard::open(j, pkg, label)?;
        owner.restore = true;
        let roles = Roles::load(j, true)?;
        let protected = guard_policy::frozen_writer(pkg, &roles.home, &roles.ime);
        Ok(Self {
            owner,
            trimmed,
            defer: false,
            protected,
        })
    }
    pub(super) fn independent(&self) -> bool {
        let h = self.owner.held.borrow();
        !self.protected
            && !h.paused
            && h.freezer.is_none()
            && h.observer.is_none()
            && h.net.is_none()
    }
    pub(super) fn covered(&self) -> Result<bool> {
        Ok(self.owner.batch()?.is_some())
    }
    pub(super) fn protected(&self) -> bool {
        self.protected
    }
    // Called at the data boundary, before diagnostics, AppState enqueue,
    // marker reaping and thaw. Do not derive authority from the package list.
    pub(super) fn payload_stop(&self, pkg: &str) -> Result {
        let owner = &self.owner;
        check(owner.owns(pkg))?;
        let Some(token) = owner.held.borrow().freezer.clone() else { return Ok(()) };
        let user = startup::user()?;
        check(root::current_user() == user && !self_package(pkg)? && !guard_policy::critical(pkg))?;
        let recorded = restore_token(&optional(&owner.j.tmp.join(CG))?, pkg)?;
        check(recorded.as_ref() == Some(&token))?;
        let id = user.parse::<u32>().map_err(io::Error::other)?;
        let cfg = owner.j.config;
        let app = owner.app(&cfg.sb_root_socket, &user, &cfg.force_stop_verify_timeout_ms);
        let started = std::time::Instant::now();
        let selected = ime_selected(owner.j, pkg);
        let result = app.stop_if_live(id, owner.j, &token, StopBoundary::PayloadEnd);
        if selected && matches!(result, Ok(true)) { record_ime_stop(owner.j, None); }
        let action = match &result { Ok(true) => "force_stop_verified", Ok(false) => "already_gone", Err(_) => "unconfirmed" };
        let _ = log(crate::sblog::outcome(result.is_ok()), &format!(
            "RESTORE_PAYLOAD_STOP pkg={pkg} action={action} elapsedUs={}", started.elapsed().as_micros()
        ));
        result.map(drop)
    }
    pub(super) fn finalize(&self, pkg: &str, success: bool, probe: bool, wait: bool) -> Result {
        let owner = &self.owner;
        check(owner.owns(pkg))?;
        let user = startup::user()?;
        let id = user.parse::<u32>().map_err(io::Error::other)?;
        let journal = restore_token(&optional(&owner.j.tmp.join(CG))?, pkg)?;
        let mut held = owner.held.borrow_mut();
        if held.freezer.is_some() {
            check(held.freezer == journal)?;
        }
        held.freezer = journal;
        if probe
            && !self.defer
            && !self.protected
            && !self_package(pkg)?
            && !excluded_target(owner.j, pkg)?
            && !disabled(&crate::session_config::current().restore_live_guard)
            && !Roles::load(owner.j, true)?.guarded(pkg)
        {
            let socket = crate::session_config::current().sb_root_socket.clone();
            let timeout = crate::session_config::current().force_stop_verify_timeout_ms.clone();
            let app = owner.app(&socket, &user, &timeout);
            let fast = !disabled(&crate::session_config::current().restore_guard_fastpath);
            let args = [
                "SPEEDBACKUP_RESTORE_GUARD_FASTPATH_RECHECK_MS",
                "SPEEDBACKUP_RESTORE_LIVE_GUARD_RECHECK_MS",
                "SPEEDBACKUP_RESTORE_LIVE_GUARD_PROCWAIT_TIMEOUT_MS",
                "SPEEDBACKUP_RESTORE_LIVE_GUARD_KILL_TIMEOUT_MS",
            ]
            .map(env_value);
            let rc = restore_wait(
                &app,
                id,
                [
                    "auto",
                    if fast { "1" } else { "0" },
                    &args[0],
                    &args[1],
                    &args[2],
                    &args[3],
                ],
                &mut io::sink(),
                &mut io::sink(),
            );
            if rc != 0 {
                let _ = log(crate::sblog::outcome(rc == 0), &format!("RESTORE_FINAL_RECHECK pkg={pkg} rc={rc}"));
            }
            if wait {
                let _ = crate::procwait::wait_scan_into(
                    "pkg",
                    pkg,
                    700,
                    120,
                    id,
                    false,
                    &mut io::sink(),
                );
            }
        }
        // Reap under the same run-directory lock even if a role changed
        // while the streaming worker held the lease. Never thaw on error.
        if Path::new(&owner.run)
            .join(".restore_frozen_uid_dirty")
            .try_exists()?
            && crate::speedscan::process_helpers::frozen_marker(Path::new(&owner.run), &user, pkg, None).is_err()
        {
            operation_problem("restore_old_process_exit_unconfirmed")?;
            return Err(invalid());
        }
        if success && self.defer {
            // Leave journals intact for post_state::after_state, which
            // checks the whole watch set after the AppState queue drains.
            held.freezer = None;
            held.observer = None;
            held.net = None;
        }
        drop(held);
        // A lost per-app receipt may leave the journals empty. Preserve
        // that uncertainty on this IME through both batch retries without
        // preventing the batch from releasing the other applications.
        owner.finish(false).inspect_err(|_| {
            if let Some(s) = owner.j.restore_docs.ime_selection.borrow_mut().as_mut() {
                s.release_failed(pkg);
            }
        })
    }
}
// No v2 UID parent or no pidfd: require whole-UID absence, never
// substitute a numeric PID for a frozen writer.
fn legacy_role(pkg: &str, home: &str, ime: &str) -> bool {
    use std::os::fd::{FromRawFd, OwnedFd};
    if !guard_policy::selected_role(pkg, home, ime, "auto") {
        return false;
    }
    if matches!(Path::new("/sys/fs/cgroup/cgroup.controllers").try_exists(), Ok(false)) {
        return true;
    }
    match speedbackup_native_rs::pidfd_open(std::process::id() as i32) {
        Ok(fd) => {
            // SAFETY: the probe returned a fresh descriptor owned by this call.
            drop(unsafe { OwnedFd::from_raw_fd(fd) });
            false
        }
        Err(e) => e.raw_os_error() == Some(38),
    }
}
pub(super) fn has_restore_token(pkg: &str) -> Result<bool> {
    Ok(current_restore_token(pkg)?.is_some())
}
pub(super) fn current_restore_token(pkg: &str) -> Result<Option<String>> {
    let run = PathBuf::from(crate::session_config::current().run_tmpdir.clone());
    check(run.is_absolute())?;
    restore_token(&optional(&run.join(CG))?, pkg)
}
pub(super) fn promote_writer(user: &str, pkg: &str, uid: &str, token: &str) -> Result<String> {
    check(user == startup::user()? && user == root::current_user() && !self_package(pkg)?
        && !guard_policy::critical(pkg) && !guard_policy::never(pkg)
        && !guard_policy::home_or_ime(pkg))?;
    let run = PathBuf::from(crate::session_config::current().run_tmpdir.clone());
    check(run.is_absolute() && restore_token(&optional(&run.join(CG))?, pkg)?.as_deref() == Some(token))?;
    check(uid.parse::<u32>().is_ok_and(|n| (n / 100000).to_string() == user))?;
    Ok(startup::guard_socket()?.to_owned())
}

pub(super) enum WriterPolicy {
    Normal,
    Frozen(String, Option<(String, String)>),
    QuietIme(String, String),
}
pub(super) fn writer_policy(
    tmp: &Path,
    debug: &Path,
    user: &str,
    pkg: &str,
    _label: &str,
    entry: &str,
    live_token: Option<&str>,
) -> Result<WriterPolicy> {
    check(user == startup::user()? && user == root::current_user() && !self_package(pkg)?)?;
    let run = crate::session_config::current().run_tmpdir.clone();
    let tmp = if run.is_empty() { tmp } else { Path::new(&run) };
    check(tmp.is_absolute())?;
    let scratch = Scope::child(tmp, "restore-admit")?;
    let j = Session {
        tmp,
        work: tmp,
        debug,
        root: &scratch.0,
        protocol: String::new(),
        dir: String::new(),
        accounting: Default::default(),
        sizes: Default::default(),
        config: crate::session_config::current(),
        smb_reader: Default::default(),
        roots: Default::default(),
        restore_docs: Default::default(),
        resume: Default::default(),
        dav_delete: Default::default(),
    };
    let roles = Roles::load(&j, true)?;
    if !guard_policy::frozen_writer(pkg, &roles.home, &roles.ime) {
        check(live_token.is_none())?;
        // Following payloads must renew an already promoted writer. The
        // journal selects the strict path; it cannot authorize a write.
        if optional(&tmp.join(".restore_frozen_uid_dirty"))?.split_once('\t')
            .is_some_and(|(p, _)| p == pkg)
        {
            check(has_restore_token(pkg)?)?;
            return Ok(WriterPolicy::Frozen(startup::guard_socket()?.to_owned(), None));
        }
        return Ok(WriterPolicy::Normal);
    }
    let socket = startup::guard_socket()?;
    // An idle protect-writes session has no authenticated parent. This
    // scan only selects the protocol. QuietIme independently requires the
    // exact exclusive respawn token and a whole-UID absence check at
    // start, before extraction and at the end, also on pre-pidfd kernels.
    let legacy = legacy_role(pkg, &roles.home, &roles.ime);
    let expected = restore_token(&optional(&tmp.join(CG))?, pkg)?.ok_or_else(invalid)?;
    if let Some(token) = live_token {
        check(token == expected)?;
        if legacy {
            // Only a LIVE response to quiet-start can request this retry.
            // Never retry after mutation or infer a writer from a leaf.
            check(roles.target(pkg) && !guard_policy::critical(pkg))?;
            let app = Package {
                client: root::Client { socket: &j.config.sb_root_socket },
                user, name: pkg, verify: &j.config.force_stop_verify_timeout_ms,
            };
            let stopped = app.stop_if_live(user.parse().map_err(io::Error::other)?, &j, &expected,
                StopBoundary::LegacyImeRetry)?;
            check(restore_token(&optional(&tmp.join(CG))?, pkg)?.as_ref() == Some(&expected))?;
            log(log::Level::Info, &format!("RESTORE_ROLE_QUIET_RETRY pkg={pkg} stopped={stopped}"))?;
            return Ok(WriterPolicy::QuietIme(socket.into(), expected));
        }
    } else if legacy || crate::procwait::wait_scan_into("pkg", pkg, 0, 0,
            user.parse().map_err(io::Error::other)?, true, &mut io::sink()) == 0
    {
        return Ok(WriterPolicy::QuietIme(socket.into(), expected));
    }
    // Only reuse the protected lease acquired after the verified stop.
    // Never create a general restore freezer here without first stopping it.
    for attempt in 1..=2 {
        let held = restore_token(&optional(&tmp.join(CG))?, pkg)?.as_ref() == Some(&expected);
        let action = if held {
            if refresh_freezer(pkg, entry, &format!("restore_frozen_pre_clear_{attempt}")).is_ok() {
                "refresh"
            } else {
                "refresh_failed"
            }
        } else {
            "policy_skip"
        };
        let token = restore_token(&optional(&tmp.join(CG))?, pkg)?.as_ref() == Some(&expected);
        let rc = if held && token && action == "refresh" {
            Some(root::hidden(
                "verifyUidFrozen",
                &[user, pkg],
                &j.root.join("verified"),
            )?)
        } else {
            None
        };
        let _=log(crate::sblog::optional(rc == Some(0)), &format!("RESTORE_UID_FROZEN_CHECK pkg={pkg} user={user} payload={entry} attempt={attempt} action={action} allowed={held} token={token} verify={rc:?}"));
        if rc == Some(0) {
            log(log::Level::Info, &format!("RESTORE_UID_FROZEN_VERIFIED pkg={pkg} user={user} payload={entry} attempt={attempt}"))?;
            // Resolve independently of the guard ledger. A reinstall or
            // stale scope must not bind a different UID to this writer.
            let path = j.root.join("role-uid");
            check(root::hidden("getAppRestorePolicy", &[user, pkg], &path)? == 0)?;
            let policy = optional(&path)?;
            let (uid, _) = policy.trim_end_matches('\n').split_once('\t').ok_or_else(invalid)?;
            check(uid.parse::<u32>().is_ok_and(|n| (n / 100000).to_string() == user))?;
            return Ok(WriterPolicy::Frozen(socket.into(), Some((uid.into(), expected))));
        }
    }
    let _ = log(log::Level::Error, &format!(
        "RESTORE_UID_FROZEN_FAILED pkg={pkg} user={user} payload={entry} action=abort"
    ));
    Err(invalid())
}
pub(super) fn clear_policy(pkg: &str, protected: bool) -> &'static str {
    if protected {
        "frozen"
    } else if guard_policy::critical(pkg) {
        "critical"
    } else if !disabled(&crate::session_config::current().restore_guard_fastpath)
        && !disabled(&crate::session_config::current().restore_live_guard)
    {
        "probe"
    } else {
        "quiet"
    }
}
pub(super) fn before_clear(
    tmp: &Path,
    debug: &Path,
    pkg: &str,
    user: &str,
    action: &str,
) -> Result<bool> {
    before_clear_inner(tmp, debug, pkg, user, action, None)
}
pub(super) fn stop_first_live(tmp: &Path, debug: &Path, pkg: &str, user: &str, token: &str) -> Result {
    check(before_clear_inner(tmp, debug, pkg, user, "first-live", Some(token))?)
}
fn before_clear_inner(
    tmp: &Path, debug: &Path, pkg: &str, user: &str, action: &str, first: Option<&str>,
) -> Result<bool> {
    check(startup::user()? == user && root::current_user() == user && !self_package(pkg)?)?;
    let id = user.parse::<u32>().map_err(io::Error::other)?;
    let root = PathBuf::from(crate::session_config::current().run_tmpdir.clone());
    check(root.is_absolute() && tmp.is_absolute())?;
    let tmp = root.as_path();
    let scratch = Scope::child(tmp, "restore-guard")?;
    let j = Session {
        tmp,
        work: tmp,
        debug,
        root: &scratch.0,
        protocol: String::new(),
        dir: String::new(),
        accounting: Default::default(),
        sizes: Default::default(),
        config: crate::session_config::current(),
        smb_reader: Default::default(),
        roots: Default::default(),
        restore_docs: Default::default(),
        resume: Default::default(),
        dav_delete: Default::default(),
    };
    let roles = Roles::load(&j, true)?;
    if guard_policy::never(pkg)
        || roles.target(pkg) || roles.guarded(pkg)
        || disabled(&crate::session_config::current().restore_live_guard)
    {
        check(action != "block")?;
        return Ok(false);
    }
    if !crate::session_config::current().audio_playback_file.is_empty()
        && audio_playback::Playback::default().blocks(pkg)?
    {
        return Err(invalid());
    }
    let socket = crate::session_config::current().sb_root_socket.clone();
    let verify = crate::session_config::current().force_stop_verify_timeout_ms.clone();
    let app = Package {
        client: root::Client { socket: &socket },
        user,
        name: pkg,
        verify: if verify.is_empty() { "700" } else { &verify },
    };
    if let Some(token) = first {
        check(action == "first-live" && !guard_policy::critical(pkg) && !guard_policy::home_or_ime(pkg)
            && !guard_policy::frozen_writer(pkg, &roles.home, &roles.ime))?;
        app.prepare_v1_respawn(&j, token)?;
        return Ok(true);
    }
    let scan = |ms, stable| {
        crate::procwait::wait_scan_into("pkg", pkg, ms, stable, id, false, &mut io::sink())
    };
    let direct = !disabled(&crate::session_config::current().process_observer_direct_status);
    let block = || -> Result<bool> {
        check(!roles.target(pkg) && !guard_policy::home_or_ime(pkg) && !guard_policy::never(pkg))?;
        // Escalation is rare. Re-read live ownership before a possible
        // enablement change, even for an app previously admitted as ordinary.
        let profile = app.provider_profile();
        if profile != ProviderProfile::Ordinary {
            let reason = if profile == ProviderProfile::Unknown {
                "RESTORE_PROVIDER_UNKNOWN"
            } else {
                "RESTORE_PROVIDER_UNSAFE"
            };
            let _ = log(log::Level::Error, &format!(
                "{reason} pkg={pkg} user={user} action=abort packageDisabled=false"
            ));
            return Err(invalid());
        }
        crate::speedscan::run_scope::blocks::begin(&root, user, pkg, || {
            app.stop_receipt(direct).is_some() && scan(1500, 120) == 0
        })?;
        let _ = log(log::Level::Info, &format!("RESTORE_BLOCK_QUIET pkg={pkg} user={user}"));
        Ok(true)
    };
    if action == "block" {
        return block();
    }
    check(matches!(action, "stop" | "external"))?;
    let fast = !disabled(&crate::session_config::current().restore_guard_fastpath);
    if action == "external" || !fast {
        let args = [
            "SPEEDBACKUP_RESTORE_GUARD_FASTPATH_RECHECK_MS",
            "SPEEDBACKUP_RESTORE_LIVE_GUARD_RECHECK_MS",
            "SPEEDBACKUP_RESTORE_LIVE_GUARD_PROCWAIT_TIMEOUT_MS",
            "SPEEDBACKUP_RESTORE_LIVE_GUARD_KILL_TIMEOUT_MS",
        ]
        .map(env_value);
        check(
            restore_wait(
                &app,
                id,
                [
                    "auto",
                    if fast { "1" } else { "0" },
                    &args[0],
                    &args[1],
                    &args[2],
                    &args[3],
                ],
                &mut io::sink(),
                &mut io::sink(),
            ) == 0,
        )?;
        return Ok(false);
    }
    settle(|step| {
        use Quiesce::*;
        let gone = |rc| match rc {
            0 => Ok(true),
            124 => Ok(false),
            _ => Err(invalid()),
        };
        match step {
            Inspect => return Ok((gone(scan(0, 0))?, false)),
            Block => return Ok((block()?, true)),
            Stop => (),
            Escalate => {
                let flags = guard_policy::classify_request(guard_policy::PolicyInput {
                    pkg,
                    restore: "1",
                    home: &roles.home,
                    ime: &roles.ime,
                    use_home: &crate::session_config::current().cgroup_fast_settle_default_home,
                    use_ime: &crate::session_config::current().cgroup_fast_settle_default_ime,
                    extra_fast: &crate::session_config::current().cgroup_fast_settle_packages,
                    extra_risk: &crate::session_config::current().process_observer_high_risk_packages,
                    freeze: &crate::session_config::current().cgroup_freezer,
                    net: &crate::session_config::current().uid_netblock,
                    net_policy: &crate::session_config::current().uid_netblock_policy,
                })
                .ok_or_else(invalid)?;
                let held = optional(&tmp.join(CG))?
                    .lines()
                    .any(|row| row.split('\t').nth(1) == Some(pkg));
                if !held && flags.split_ascii_whitespace().any(|v| v == "escalate") {
                    check(app.stop_for_prepare(id))?;
                    let pin = startup::guard_socket()?;
                    daemon(
                        &j,
                        "restore-respawn",
                        pin,
                        &crate::session_config::current().cgroup_freezer_cap_retry_max,
                        true,
                    )?;
                    freeze_token(&j, pkg, pkg, "restore_app_scope", "-1", "respawn-guard")?;
                }
            }
        }
        let receipt = app.stop_receipt(direct);
        if matches!(receipt, Some(StopReceipt::Accepted)) {
            if let Some(token) = restore_token(&optional(&tmp.join(CG))?, pkg)? {
                app.retire_opaque_stop(&token)?;
            }
        }
        // Retirement is not a verified stop, and can never authorize a write.
        Ok((gone(scan(1000, 120))?, matches!(receipt, Some(StopReceipt::Gone))))
    })
}

fn restore_wait(
    app: &Package<'_>,
    id: u32,
    args: [&str; 6],
    report: &mut dyn std::io::Write,
    kill_log: &mut impl std::io::Write,
) -> i32 {
    restore_wait_observed(app, id, args, None, report, kill_log)
}

fn restore_wait_observed(
    app: &Package<'_>,
    id: u32,
    [mode, fast, short, normal, timeout, kill]: [&str; 6],
    provider_token: Option<&str>,
    report: &mut dyn std::io::Write,
    kill_log: &mut impl std::io::Write,
) -> i32 {
    let package = app.name;
    let mut scan = |kind: &str, pkg: &str, ms, stable, user| {
        crate::procwait::wait_scan_into(kind, pkg, ms, stable, user, false, report)
    };
    let fast = fast == "1";
    let quiet = if fast {
        short.parse::<u32>().unwrap_or(80).min(180)
    } else {
        normal.parse::<u32>().unwrap_or(180)
    };
    let timeout = timeout.parse::<u32>().unwrap_or(700).max(quiet);
    let kill = kill.parse::<u32>().unwrap_or(700);
    let force = match mode {
        "auto" => true,
        "process_only" | "default_home_process_kill" => false,
        _ => return 2,
    };
    for pass in 0..2 {
        match scan("pkg", package, 0, 0, id) {
            0 if fast && pass == 0 => return 0,
            0 => (),
            124 => {
                if force {
                    // Both receipts require the local scan below. Preserve
                    // the separate pre-mutation quiet window and kill fallback.
                    let _ = app.force_stop();
                }
                match scan("pkg", package, 0, 0, id) {
                    0 => (),
                    124 => {
                        crate::cgfreezer::with_cgfreezer_output(kill_log, || {
                            crate::cgfreezer::cmd_kill_package(package, id as i32, -1, kill.into())
                        });
                    }
                    _ => return 1,
                }
            }
            _ => return 1,
        }
        if pass == 0
            && quiet == 350
            && provider_token.is_some_and(|t| app.provider_quiet(t, id, true))
        {
            let _ = log(log::Level::Info, &format!("RESTORE_PROVIDER_EVENT_QUIET pkg={package}"));
            return 0;
        }
        match scan("pkg", package, timeout.into(), quiet.into(), id) {
            0 => return 0,
            124 => (),
            _ => return 1,
        }
    }
    124
}
#[path = "../storage/post_state.rs"]
mod post_state;
pub(super) use post_state::after_state;
fn trim_idle(socket: &str, user: &str, package: &str, debug: &Path) -> std::result::Result<bool, ()> {
    if user.parse::<u32>().is_err() || package.is_empty()
        || !package.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_')) {
        return Err(());
    }
    let data = observer_record(&root::Client { socket }, user, package, debug,
        "restore_lowrisk_guard_trim_probe").ok_or(())?;
    let status = foreground(&data, user, package).ok_or(())?;
    Ok(!status.active && !status.top && !status.alive && status.pids.is_empty())
}
pub(crate) fn quiesce(args: &[String]) -> i32 {
    if let [op, params @ ..] = args {
        if op == "audio" {
            return audio_playback::run(params);
        }
        if op == "policy" {
            let Some(flags) = guard_policy::classify(params) else {
                return 2;
            };
            println!("{flags}");
            return 0;
        }
        if op == "lifecycle" {
            return guard_lifecycle::run(params);
        }
    }
    if let [op, socket, limit] = args {
        if op == "sweep" {
            return if crate::eventwait::stream_wait::sweep_freezer(socket, limit).is_ok() {
                0
            } else {
                1
            };
        }
    }
    let [socket, user, package, verify, kind, rest @ ..] = args else {
        return 2;
    };
    let Ok(id) = user.parse::<u32>() else {
        return 2;
    };
    if package.is_empty()
        || !package
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_'))
    {
        return 2;
    }
    let app = Package {
        client: root::Client { socket },
        user,
        name: package,
        verify,
    };
    match (kind.as_str(), rest) {
        ("trim", [debug, facts @ ..]) if guard_policy::new_install(facts) => {
            match trim_idle(socket, user, package, Path::new(debug)) {
                Ok(true) => 0, Ok(false) => 1, Err(()) => 2,
            }
        }
        ("force-stop", [direct]) if id <= i32::MAX as u32 => {
            match app.stop_receipt(direct == "1") {
                Some(StopReceipt::Gone) if app.local_absent(id) => 0,
                Some(StopReceipt::Gone) => 1,
                Some(StopReceipt::Accepted) => 10,
                None => 1,
            }
        }
        ("restore", [mode, fast, short, normal, timeout, kill]) if id <= i32::MAX as u32 => {
            restore_wait(
                &app,
                id,
                [mode, fast, short, normal, timeout, kill],
                &mut std::io::stdout(),
                &mut std::io::stdout(),
            )
        }
        ("foreground", [stage, debug]) | ("barrier", [stage, debug, _, _, _]) => {
            let body = match rest {
                [_, _, deep, fast, delay] => app.barrier(
                    stage,
                    Path::new(debug),
                    deep == "1",
                    barrier_delay(fast == "1", delay),
                ),
                _ => observer_record(&app.client, user, package, Path::new(debug), stage),
            };
            let Some(body) = body else {
                return 2;
            };
            let Some(status) = foreground(&body, user, package) else {
                return 2;
            };
            println!(
                "{} {} {} {}",
                status.active, status.top, status.alive, status.pids
            );
            0
        }
        ("top", [stage, debug]) => {
            let Some(body) = observer_record(&app.client, user, "", Path::new(debug), stage) else {
                return 2;
            };
            println!(
                "{}",
                body.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(700)
                    .collect::<String>()
            );
            0
        }
        ("stable", [ms, now, stamp, ttl]) => {
            let ms = ms.parse::<i64>().ok().filter(|n| *n >= 0).unwrap_or(2500);
            let ttl = ttl.parse::<u64>().unwrap_or(600000);
            let recent = now
                .parse::<u64>()
                .ok()
                .zip(stamp.parse().ok())
                .and_then(|(n, s)| n.checked_sub(s))
                .is_some_and(|age| ttl > 0 && age <= ttl);
            app.stable(id, ms, recent)
        }
        ("prepare", []) => {
            match app.live() {
                Some((false, _)) => return 10,
                Some((true, _)) => (),
                None => return 125,
            }
            if app.stop_for_prepare(id) {
                0
            } else {
                11
            }
        }
        _ => 2,
    }
}

#[test]
fn foreground_members_match_exact_user_and_pkg() {
    let body="PROCESS_OBSERVER_FOREGROUND user=0 package=me.app active=false alive=false\nPROCESS_OBSERVER_FOREGROUND user=10 package=me.app active=true alive=true\n";
    let line = matching(body, "PROCESS_OBSERVER_FOREGROUND", "0", "me.app").expect("target row");
    assert_eq!(member(line, "alive"), Some("false"));
    assert!(matching(body, "PROCESS_OBSERVER_FOREGROUND", "0", "me").is_none());
    assert_eq!(member("alive=true alive=false", "alive"), None);
}
fn recover_guards(j: &Session, reason: &str) -> Result {
    let mut complete = stop_batch(j, "", true).is_ok();
    for kind in ["observer", "cgroup", "net"] {
        if release_all(j, kind, reason).is_err() {
            complete = false;
        }
    }
    check(complete)
}

pub(super) fn run(j: &Session, args: &[String]) -> Result {
    let [mode, rest @ ..] = args else {
        return Err(invalid());
    };
    match (mode.as_str(), rest) {
        ("freeze-stop", [token, reason, pkg, stage, confirmed]) => {
            end_freezer(j, token, reason, pkg, stage, confirmed == "1")
        }
        ("freeze-refresh", [pkg, entry, phase]) => refresh_freezer(pkg, entry, phase),
        ("pre-stop", [pkg, reason, label, stage]) => {
            let token = std::env::var("CGROUP_FREEZER_APP_TOKEN").unwrap_or_default();
            check(valid(&token) && valid(pkg) && valid(reason) && clean(label) && clean(stage))?;
            let phase = format!("before_freeze_stop_{reason}");
            // No second freeze is allowed once release has started. Keep the
            // diagnostic result, then let the caller release the observer.
            let rc = u8::from(!matches!(wchan(j, pkg, &phase, "frozen"), Ok(true)));
            log(crate::sblog::optional(rc == 0), &format!("CGROUP_WCHAN_PRESTOP_BEFORE_OBSERVER token={token} reason={reason} pkg={pkg} label={label:?} stage={stage:?} rc={rc}"))
        }
        ("shutdown", [reason, path]) => shutdown(j, reason, path),

        ("stop", [kind, token, reason, pkg, entry]) => release(
            j,
            if kind == "net" { NET } else { OBS },
            token,
            pkg,
            entry,
            reason,
        ),
        ("recover", [reason]) => recover_guards(j, reason),
        ("all", [kind, reason]) => release_all(j, kind, reason),
        ("batch", [kind]) => {
            let blacklist = if kind == "restore" {
                String::new()
            } else {
                descriptor_lines(SessionInput::Extra)?
            };
            batch(
                j,
                kind == "restore",
                &descriptor_lines(SessionInput::Selection)?,
                &blacklist,
            )
        }
        ("batch-stop", [pkg]) => stop_batch(j, pkg, true),
        ("diagnostics", [reason, _]) => diagnostics(j, reason).map(drop),
        ("daemon", [reason, socket, max]) => daemon(j, reason, socket, max, false),
        _ => Err(invalid()),
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn only_verified_absence_for_exact_target_counts() {
        let app = super::Package {
            client: super::root::Client { socket: "" },
            user: "10",
            name: "com.app",
            verify: "700",
        };
        let receipt = "FORCE_STOP_VERIFY ok=true user=10 package=com.app forceStopOk=true aliveAfter=false topTargetAfter=false";
        assert!(app.verified_stop(receipt));
        for invalid in [
            "user=0 package=com.app",
            "user=10 package=com.app2",
            "package=com.app",
            "user=10 user=10 package=com.app",
        ] {
            assert!(!app.verified_stop(&receipt.replace("user=10 package=com.app", invalid)));
        }
        for field in ["ok=true", "forceStopOk=true", "aliveAfter=false", "topTargetAfter=false"] {
            assert!(!app.verified_stop(&receipt.replace(field, "")));
            assert!(!app.verified_stop(&format!("{receipt} {field}")));
            let (name, val) = field.split_once('=').unwrap();
            assert!(!app.verified_stop(&receipt.replace(field, &format!("{name}={}", val != "true"))));
        }
    }

    #[test]
    fn receipt_requires_local_absence_or_full_confirmation() {
        for absent in [true, false] {
            assert_eq!(StopReceipt::Gone.confirm(|| absent, || panic!("duplicate Binder")), absent);
            assert_eq!(StopReceipt::Accepted.confirm(|| panic!("unverified shortcut"), || absent), absent);
        }
    }

    use super::*;
    #[test]
    fn guard_receipt_rejects_duplicate_and_invalid_counts() {
        let row =
            "SBRESULT\t1\tobserver-start\tok\t0\t1\t2\t2\t0\t0\t0\ttrue\tfalse\t0\torg.test\n";
        assert!(operation_result(row, "observer-start", "ok").is_ok());
        for bad in [
            row.repeat(2),
            row.replace("\t2\t", "\t02\t"),
            row.replace("false", "yes"),
            row.replace("org.test", "a/b"),
        ] {
            assert!(operation_result(&bad, "observer-start", "ok").is_err());
        }
    }
    #[test]
    fn verify_wait_and_stop() {
        assert!(!wchan_pass("CGFREEZER_WCHAN_DONE ok=true", "frozen", 1));
        assert!(wchan_pass(
            "CGFREEZER_WCHAN_DONE ok=false outcome=skipped checked=0 mismatch=0",
            "frozen",
            0
        ));
        assert!(!wchan_pass(
            "CGFREEZER_WCHAN_DONE ok=false checked=1 mismatch=1",
            "thawed",
            0
        ));
        assert!(!pid_list("12,,13"));
        assert!(!exit_verified(
            "CGFREEZER_DAEMON_EXIT ok=true pid=22 activeChildren=0"
        ));
        assert!(exit_verified(
            "CGFREEZER_DAEMON_EXIT ok=true pid=22 activeChildren=0 cleanupVerified=true"
        ));
    }
    #[test]
    fn journal_removal_is_exact() {
        assert_eq!(
            without("1\tone\n11\ttwo\n", 0, &BTreeSet::from(["1"])),
            "11\ttwo\n"
        );
        assert_eq!(
            without("1\tone\n2\tone\n3\ttwo\n", 1, &BTreeSet::from(["one"])),
            "3\ttwo\n"
        );
    }
    #[test]
    fn stop_requires_complete_recovery() {
        let mut fields: Vec<_> = "-:3:1:2:0:0:true:true:0:-"
            .split(':')
            .map(String::from)
            .collect();
        assert!(batch_verified(&fields, 3));
        assert!(!batch_verified(&fields, 2));
        for i in 1..=7 {
            let old = std::mem::replace(&mut fields[i], "-".into());
            assert!(!batch_verified(&fields, 3));
            fields[i] = old
        }
    }
    #[test]
    fn direct_scope_and_names() {
        assert_eq!(
            work_name("！play   Demo [com.example]"),
            "Demo [com.example]"
        );
        assert_eq!(
            direct_policy("smart", false, false, true, " a.b,;c.d "),
            "smart;home=0;ime=0;termux_nonhost=1;hard=a.b,c.d"
        );
        assert_eq!(safe_name("a/b :c"), "a_b__c");
    }
    #[test]
    fn diagnostics_are_all_or_nothing() -> Result {
        let mut raw = String::new();
        for s in SECTIONS {
            raw.push_str(&format!("CGFREEZER_DAEMON_DIAGNOSTICS_BEGIN section={s}\nCGFREEZER_DAEMON_{s} ok\nCGFREEZER_DAEMON_{s}_END ok\nCGFREEZER_DAEMON_DIAGNOSTICS_END section={s}\n"))
        }
        assert_eq!(split_sections(&raw)?.len(), 4);
        assert!(split_sections(&raw.replace("STATUS_END", "STATS_END")).is_err());
        assert!(split_sections(&(raw + "unexpected\n")).is_err());
        Ok(())
    }
}
