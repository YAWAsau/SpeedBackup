//! Run-scoped freezer coordinator. Only callback handles leave this process.
//! Kernel leases and the durable SESSION_V1 rows remain cgfreezer-owned.
use crate::unixsock::{root_daemon_client as root, scope_client as scope};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    io::{self, Read, Write},
    os::fd::AsRawFd,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};
#[path = "coord_actions.rs"]
mod actions;
#[path = "coord_v1_watch.rs"]
mod v1_watch;
#[path = "coord_events.rs"]
mod events;
#[path = "coord_lifecycle.rs"]
mod lifecycle;
#[path = "coord_observer.rs"]
mod observer;
#[path = "coord_policy.rs"]
mod policy;
#[path = "coord_refresh.rs"]
mod refresh;
#[path = "coord_release.rs"]
mod release;
#[path = "coord_service.rs"]
mod service;
#[path = "coord_timeline.rs"]
mod timeline;
use events::stop_events;
pub(crate) use service::{boot, call, call_until, recover_stale, reuse_integrity};
use service::{dex, endpoint, frame, journal, native, run_dir};
type Out = io::Result<String>;
fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn require(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(invalid())
    }
}
fn int<T: std::str::FromStr>(s: &str) -> io::Result<T> {
    s.parse().map_err(|_| invalid())
}
fn valid_pkg(s: &str) -> bool {
    (3..=128).contains(&s.len())
        && s.contains('.')
        && s.split('.')
            .all(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}
fn safe_word(s: &str) -> String {
    if s.trim().is_empty() {
        "-".into()
    } else {
        s.trim().replace([' ', '\r', '\t', '\n'], "_")
    }
}
fn sanitize(s: &str) -> String {
    if s.is_empty() {
        return "-".into();
    }
    let mut out: String = s
        .chars()
        .take(1500)
        .map(|c| match c {
            '\n' | '\r' => '|',
            c if c.is_ascii_graphic() => c,
            _ => '_',
        })
        .collect();
    if s.len() > 1500 {
        out.push_str("...")
    }
    out
}
fn field<'a>(s: &'a str, key: &str) -> &'a str {
    s.split_ascii_whitespace()
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
        .unwrap_or("")
}
fn proc_birth(pid: i32) -> i64 {
    super::read_proc_start_time(pid)
        .and_then(|v| v.try_into().ok())
        .unwrap_or(-1)
}
fn audio(user: i32, pkg: &str) -> io::Result<bool> {
    match dex("audio", &[&user.to_string(), pkg])?.as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(invalid()),
    }
}
fn managed_path(raw: &str, pid: i32) -> String {
    for s in raw
        .lines()
        .filter(|l| l.starts_with("CGFREEZER_FREEZE_DONE "))
    {
        let path = field(s, "groupState");
        if field(s, "ok") == "true"
            && field(s, "backend") == "v1"
            && field(s, "pid") == pid.to_string()
            && path.ends_with(&format!("/speedbackup_frozen_{pid}/freezer.state"))
        {
            return path.trim_end_matches("freezer.state").to_owned() + "cgroup.procs";
        }
    }
    String::new()
}
fn result(
    op: &str,
    ok: bool,
    token: i32,
    counts: [i32; 5],
    restored: Option<(bool, bool)>,
    identity: Option<(i32, &str)>,
) -> String {
    let mut out = format!(
        "SBRESULT\t1\t{op}\t{}\t{}",
        if ok { "ok" } else { "failed" },
        if ok { 0 } else { 1 }
    );
    for i in std::iter::once(token).chain(counts) {
        if i < 0 {
            out.push_str("\t-")
        } else {
            let _ = write!(out, "\t{i}");
        }
    }
    if let Some((a, b)) = restored {
        let _ = write!(out, "\t{a}\t{b}");
    } else {
        out.push_str("\t-\t-");
    }
    if let Some((a, b)) = identity {
        let _ = writeln!(out, "\t{a}\t{b}");
    } else {
        out.push_str("\t-\t-\n");
    }
    out
}
fn is_ok(raw: &str, op: &str) -> bool {
    let mut rows = raw
        .lines()
        .filter(|s| s.starts_with("SBRESULT\t") && s.split('\t').nth(2) == Some(op));
    rows.next().is_some_and(|s| {
        s.split('\t').count() == 15 && s.starts_with(&format!("SBRESULT\t1\t{op}\tok\t0\t"))
    }) && rows.next().is_none()
}
#[derive(Clone, Default, Debug)]
struct Entry {
    token: i32,
    user: i32,
    pkg: String,
    pid: i32,
    uid: i32,
    started: i64,
    owner: String,
    original: String,
    frozen: String,
    path: String,
    process: String,
    birth: i64,
    managed: String,
    kept: bool,
    saw_thaw: bool,
}
// original = originalFreeze, frozen = originalFrozen, managed = v1ManagedProcs or empty. Entry::decode(&str)->io::Result<Entry>, e.encode()->String
#[derive(Clone, Default, Debug)]
struct Session {
    token: i32,
    user: i32,
    pkg: String,
    owner: String,
    started: i64,
    entries: Vec<Entry>,
    active: bool,
    respawn: bool,
    observed_uid: i32,
    submitted: bool,
    native_uid: bool,
    opaque_stop: bool,
    v1: bool,
    v2: bool,
    // The v2 leaf watcher flag is deliberately unset on PARENT. This
    // remembers admission only. It cannot attest current kernel ownership.
    bound_parent: bool,
    guard: bool,
    observer_failed: bool,
    events: std::sync::Arc<events::Observer>,
    v1_watch: Option<std::sync::Arc<v1_watch::Watch>>,
}
// s.primary()->bool owner only; s.leaf_events()->bool; s.needs_end()->bool
#[derive(Default)]
struct State {
    sessions: BTreeMap<i32, Session>,
    // A force-stop crosses Binder. Never hold the session lock across it.
    observer_stops: std::collections::BTreeSet<(i32, String)>,
    poisoned: bool,
    // Only the coordinator that durably created a local observer fault may
    // recognize it for another package's read-only backup admission.
    observer_marker: Option<(i32, String, String)>,
}
// state.active(user:i32,pkg:&str,skip:i32)->Vec<i32> active primary tokens; state.poison(user:i32,pkg:&str,reason:&str) -> (); state.warn(user:i32,pkg:&str,reason:&str)->()

impl Entry {
    fn decode(line: &str) -> io::Result<Self> {
        let f: Vec<_> = line.split('\t').collect();
        require(matches!(f.len(), 11 | 12))?;
        let dec = |s: &str| {
            s.replace("%0D", "\r")
                .replace("%0A", "\n")
                .replace("%09", "\t")
                .replace("%25", "%")
        };
        let e = Self {
            token: int(f[0])?,
            user: int(f[1])?,
            pkg: f[2].into(),
            pid: int(f[3])?,
            uid: int(f[4])?,
            started: int(f[5])?,
            owner: f[6].into(),
            original: f[7].into(),
            frozen: f[8].into(),
            path: dec(f[9]),
            process: dec(f[10]),
            birth: int(f.get(11).unwrap_or(&"0"))?,
            ..Default::default()
        };
        require(e.token > 0 && e.user >= 0 && valid_pkg(&e.pkg) && !e.path.is_empty())?;
        Ok(e)
    }
    fn encode(&self) -> String {
        let enc = |s: &str| {
            s.replace('%', "%25")
                .replace('\t', "%09")
                .replace('\n', "%0A")
                .replace('\r', "%0D")
        };
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.token,
            self.user,
            self.pkg,
            self.pid,
            self.uid,
            self.started,
            self.owner,
            self.original,
            self.frozen,
            enc(&self.path),
            enc(&self.process),
            self.birth
        )
    }
    fn legacy(&self) -> bool {
        self.path.contains("cgroup.procs") && !self.path.ends_with("cgroup.freeze")
    }
}
impl Session {
    fn primary(&self) -> bool {
        matches!(
            self.owner.as_str(),
            "backup_app_scope" | "restore_app_scope"
        )
    }
    fn arm_idle_writer(&mut self) {
        // Without a live PID the first UID parent cannot be authenticated.
        // Bind a restart observer instead. Only a verified empty UID can
        // then use the quiet protocol, never an unproven frozen write.
        if self.guard && self.owner == "restore_app_scope" {
            self.respawn = true;
        }
    }
    fn bound_observer(&mut self, policy: &str, reply: &str) {
        // Keep the live role's original bind mode on the wire. Only after
        // admission may it observe the same restart events as an idle role.
        if policy == "exclusive-role-live" {
            self.respawn = true;
        }
        self.bound_parent = reply == "PARENT" && policy == "exclusive-backup";
        self.native_uid = reply == "PARENT" || matches!(policy,
            "exclusive-backup" | "exclusive-respawn" | "exclusive-role" | "exclusive-role-live");
    }
    fn leaf_events(&self) -> bool {
        self.owner == "backup_app_scope" || self.respawn && self.owner == "restore_app_scope"
    }
    fn needs_guard(&self) -> bool {
        self.owner == "backup_app_scope"
            || self.owner == "restore_app_scope"
                && (self.guard
                    || self.respawn
                    || self.entries.iter().any(|e| e.frozen == "1" && !e.legacy()))
    }
    fn needs_end(&self) -> bool {
        self.submitted || self.native_uid || !self.entries.is_empty() && self.needs_guard()
    }
}
static STATE: OnceLock<Mutex<State>> = OnceLock::new();
fn locked() -> io::Result<MutexGuard<'static, State>> {
    STATE
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| invalid())
}
fn mark(user: i32, pkg: &str, reason: &str, warning: bool) -> Option<String> {
    let path = run_dir().join(if warning {
        ".cgroup_freezer_warning"
    } else {
        ".cgroup_freezer_tainted"
    });
    if let Ok(mut f) = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        let text = format!(
            "primary_freezer_failure\nreason={}\nuser={user}\npackage={}\n",
            safe_word(reason),
            safe_word(pkg)
        );
        f.write_all(text.as_bytes()).and_then(|_| f.sync_all()).ok()?;
        return Some(text);
    }
    None
}
fn backup_read_marker(st: &State, args: &[&str]) -> bool {
    let ["backup-read", user, pkg] = args else { return false; };
    let Some((source, failed, text)) = &st.observer_marker else { return false; };
    let Ok(id) = user.parse::<i32>() else { return false; };
    if id < 0 || !valid_pkg(pkg) || (id == *source && *pkg == failed.as_str()) {
        return false;
    }
    let dir = run_dir();
    let path = dir.join(".cgroup_freezer_tainted");
    matches!(fs::symlink_metadata(dir.join(".cgroup_attempt_failed")),
        Err(e) if e.kind() == io::ErrorKind::NotFound)
        && path.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == text.len() as u64)
        && fs::read(path).is_ok_and(|bytes| bytes == text.as_bytes())
}
impl State {
    fn poison(&mut self, user: i32, pkg: &str, reason: &str) {
        self.poisoned = true;
        let _ = mark(user, pkg, reason, false);
    }
    // Keep a failed scope active for release and fallback exclusion. Only
    // this session loses authority. The run-wide warning remains durable.
    fn fail_observer(&mut self, user: i32, pkg: &str, reason: &str, token: Option<i32>) {
        for s in self.sessions.values_mut() {
            if s.active && s.primary() && s.user == user && s.pkg == pkg
                && token.is_none_or(|id| id == s.token)
            {
                s.observer_failed = true;
            }
        }
        if let Some(text) = mark(user, pkg, reason, false) {
            self.observer_marker = Some((user, pkg.to_owned(), text));
        }
    }
    fn warn(&self, user: i32, pkg: &str, reason: &str) {
        let _ = mark(user, pkg, reason, true);
    }
    fn active(&self, user: i32, pkg: &str, skip: i32) -> Vec<i32> {
        self.sessions
            .values()
            .filter(|s| {
                s.active && s.primary() && s.user == user && s.pkg == pkg && s.token != skip
            })
            .map(|s| s.token)
            .collect()
    }
    fn unique(&self, user: i32, pkg: &str) -> Option<&Session> {
        let ids = self.active(user, pkg, -1);
        if let [token] = ids.as_slice() {
            self.sessions.get(token).filter(|s| !s.observer_failed)
        } else {
            None
        }
    }
}
fn end_scope(s: &Session) -> io::Result<()> {
    scope::end(&endpoint()?, s.user, &s.pkg, s.token)
}

// The token is unique before any lock can be acquired. Until the session
// assumes ownership, every early return (including rescan) must unwind it.
#[derive(Default)]
struct PendingCpuLock(Option<i32>);
impl Drop for PendingCpuLock {
    fn drop(&mut self) {
        if let Some(token) = self.0 {
            let _ = dex("wakeLock", &[&token.to_string(), "false"]);
        }
    }
}

fn bind(s: &mut Session, out: &mut String, preflight: Option<&str>) -> io::Result<()> {
    let queried;
    let facts = match preflight {
        Some(id) => id,
        None => {
            queried = dex("identity", &[&s.user.to_string(), &s.pkg])?;
            &queried
        }
    };
    let (uid, kind) = facts.split_once(' ').ok_or_else(invalid)?;
    let uid = int::<i32>(uid)?;
    // Never bind an exclusive parent against a conflicting regular app
    // UID observed by the native freeze after preflight.
    if preflight.is_some() && kind == "exclusive" {
        require(
            uid >= 0
                && uid / 100000 == s.user
                && (10000..=19999).contains(&(uid % 100000))
                && !s
                    .entries
                    .iter()
                    .any(|e| (10000..=19999).contains(&(e.uid % 100000)) && e.uid != uid),
        )?;
    }
    let policy = match kind {
        "opaque" if s.respawn && !s.guard && s.owner == "restore_app_scope"
            && uid >= 0 && uid / 100000 == s.user && (10000..=19999).contains(&(uid % 100000))
            => "opaque-stop",
        "opaque" => "opaque",
        "leaf" => "leaf",
        "exclusive" if s.owner == "backup_app_scope" => "exclusive-backup",
        // Only protect-writes starts with guard=true before bind. Ordinary
        // respawn observers (including a legacy IME) remain read-only.
        "exclusive" if s.respawn && s.guard && s.owner == "restore_app_scope" => "exclusive-role",
        "exclusive" if s.respawn => "exclusive-respawn",
        "exclusive" if s.guard && s.owner == "restore_app_scope" => "exclusive-role-live",
        "exclusive" => "exclusive",
        _ => return Err(invalid()),
    };
    let socket = endpoint()?;
    s.submitted = true;
    s.guard = true;
    let reply = scope::begin(&socket, s.user, &s.pkg, uid, s.token, policy)?;
    let _=writeln!(out,"CGROUP_FREEZE_SCOPE command=SCOPE_BEGIN uid={uid} token={} policy={policy} reply=CGFREEZER_SCOPE_result={reply}",s.token);
    s.observed_uid = uid;
    s.bound_observer(policy, &reply);
    s.opaque_stop = policy == "opaque-stop" && reply == "LEAF";
    if reply == "LEAF" && s.native_uid && s.leaf_events() {
        if s.entries.is_empty() {
            // An idle session has no receipt paths. Select an observer mode
            // only. admit_observer_refresh still checks the actual PID backend.
            if let Ok(probe) = native("BACKEND_PROBE", 2000) {
                (s.v1, s.v2) = idle_observer_mode(&probe);
            }
        } else {
            s.v1 = s.entries.iter().all(Entry::legacy);
            s.v2 = s.entries.iter().all(|e| !e.legacy());
        }
    }
    Ok(())
}
#[test]
fn live_role_keeps_its_observer_after_binding_even_without_a_parent() {
    for reply in ["LEAF", "PARENT"] {
        let mut s = Session { owner: "restore_app_scope".into(), guard: true, ..Default::default() };
        assert!(!s.leaf_events());
        s.bound_observer("exclusive-role-live", reply);
        assert!(s.native_uid && s.leaf_events() && s.respawn);
    }
    for policy in ["opaque", "leaf", "exclusive"] {
        let mut s = Session { owner: "restore_app_scope".into(), guard: true, ..Default::default() };
        s.bound_observer(policy, "LEAF");
        assert!(!s.native_uid && !s.leaf_events() && !s.respawn);
    }
}
#[test]
fn idle_protected_restore_requires_native_scope() {
    let mut s = Session { owner: "restore_app_scope".into(), guard: true, ..Default::default() };
    assert!(s.entries.is_empty() && s.primary() && s.needs_guard());
    assert!(!s.respawn && !s.leaf_events());
    s.arm_idle_writer();
    assert!(s.respawn && s.leaf_events());
    s.respawn = false;
    s.guard = false;
    s.arm_idle_writer();
    assert!(!s.needs_guard());
    s.respawn = true;
    assert!(s.needs_guard() && s.leaf_events());
}
fn idle_observer_mode(probe: &str) -> (bool, bool) {
    let Some(row) = probe.lines().find(|l| l.starts_with("CGFREEZER_BACKEND_PROBE ok=true ")) else {
        return (false, false);
    };
    match field(row, "preferred") {
        "v1" => (true, false),
        "v2" => (false, true),
        _ => (false, false),
    }
}

#[test]
fn idle_leaf_mode_is_only_a_backend_hint() {
    for (mode, expected) in [("v1", (true, false)), ("v2", (false, true)), ("none", (false, false))] {
        let row = format!("CGFREEZER_BACKEND_PROBE ok=true preferred={mode}");
        assert_eq!(idle_observer_mode(&row), expected);
        assert_eq!(idle_observer_mode(&row.replace("true", "false")), (false, false));
    }
}

// Only report the backends in the validated native session receipt.
// Idle observation and failed/rolled-back binds are not successful freezes.
fn start_backend<'a>(paths: impl Iterator<Item = &'a str>) -> &'static str {
    let mut mask = 0;
    for path in paths {
        if path.ends_with("/cgroup.freeze") {
            mask |= 2;
        } else if path.ends_with("/cgroup.procs") {
            mask |= 1;
        } else {
            return "unknown";
        }
    }
    match mask { 1 => "v1", 2 => "v2", 3 => "v2+v1", _ => "none" }
}

#[test]
fn start_backend_matches_receipts() {
    let v1 = "/dev/freezer/apps/cgroup.procs";
    let v2 = "/sys/fs/cgroup/uid_10123/cgroup.freeze";
    assert_eq!(start_backend([v1].into_iter()), "v1");
    assert_eq!(start_backend([v2].into_iter()), "v2");
    assert_eq!(start_backend([v2, v1].into_iter()), "v2+v1");
    assert_eq!(start_backend([v2, "bad"].into_iter()), "unknown");
    assert_eq!(start_backend(std::iter::empty()), "none");
}
fn receipt(s: &mut Session, raw: &str) -> io::Result<(String, i32, i32, i32, i32)> {
    let (_, body) = raw
        .rsplit_once("CGFREEZER_SESSION_START ")
        .ok_or_else(invalid)?;
    let mut lines = body.lines();
    let header = lines.next().ok_or_else(invalid)?;
    let number = |key| int::<i32>(field(header, key));
    let checked = number("checked")?;
    let frozen = number("frozen")?;
    let failed = number("failed")?;
    let already = number("alreadyFrozen")?;
    require(
        number("token")? == s.token
            && frozen >= 0
            && checked >= frozen
            && failed >= 0
            && already >= 0,
    )?;
    for _ in 0..frozen {
        let mut e = Entry::decode(lines.next().ok_or_else(invalid)?)?;
        require(
            e.token == s.token
                && e.user == s.user
                && e.pkg == s.pkg
                && e.owner == s.owner
                && e.started == s.started,
        )?;
        if e.legacy() {
            e.managed = managed_path(raw, e.pid)
        }
        s.entries.push(e);
    }
    require(
        lines.next() == Some(format!("CGFREEZER_SESSION_END token={}", s.token).as_str())
            && lines.next().is_none(),
    )?;
    Ok((
        field(header, "status").into(),
        checked,
        frozen,
        failed,
        already,
    ))
}
fn start(
    state: &mut State,
    user: i32,
    pkg: &str,
    pid: i32,
    timeout: i32,
    owner: &str,
    protect: bool,
    respawn: bool,
) -> Out {
    require(
        valid_pkg(pkg)
            && user >= 0
            && !owner.is_empty()
            && safe_word(owner) == owner
            && !owner.contains('\0'),
    )?;
    if matches!(owner, "backup_app_scope" | "restore_app_scope") {
        require(!state.observer_stops.contains(&(user, pkg.to_owned())))?;
    }
    let clock = Instant::now();
    let timeout = timeout.clamp(100, 5000);
    let mut out=format!("CGROUP_FREEZE_START_BEGIN user={user} package={pkg} pid={pid} timeoutMs={timeout} owner={owner}\n");
    let done = |out: &mut String, why: &str, token, checked, frozen, failed| {
        let ok = why == "ok";
        let idle = why == "no_alive_pid" && frozen == 0;
        let outcome = if ok {
            "ok"
        } else if idle {
            "skipped"
        } else {
            "failed"
        };
        let _=writeln!(out,"CGROUP_FREEZE_START_DONE ok={ok} token={token} checked={checked} frozenCount={frozen} skipped={failed} reason={why} outcome={outcome} elapsedMs={}",clock.elapsed().as_millis());
        let line = result(
            "cgroup-start",
            ok,
            token,
            [checked, frozen, 0, if idle { 0 } else { -1 }, -1],
            None,
            None,
        );
        out.push_str(&if idle {
            line.replace("\tfailed\t1\t", "\tskipped\t0\t")
        } else {
            line
        });
    };
    for attempt in 0..2 {
        if let Some(prior) = state
            .sessions
            .values()
            .find(|s| s.primary() && s.pkg == pkg && s.user == user && !s.active)
        {
            done(&mut out, "pending_primary_recovery", prior.token, 0, 0, 0);
            return Ok(out);
        }
        let combined =
            service::streaming() && matches!(owner, "backup_app_scope" | "restore_app_scope");
        let audio_at = Instant::now();
        if !combined && audio(user, pkg).unwrap_or(true) {
            done(&mut out, "audio_playback_guard", -1, 0, 0, 0);
            return Ok(out);
        }
        let audio_us = audio_at.elapsed().as_micros();
        let open_at = Instant::now();
        let opened = journal("OPEN", &[])?;
        let (n, check) = opened.split_once('\t').ok_or_else(invalid)?;
        let token = int(n)?;
        require(token > 0 && !state.sessions.contains_key(&token))?;
        let _ = writeln!(out, "{check}");
        // Root layout is cached by the native journal. Only legacy-only devices
        // require a separate backend availability probe.
        if !check.starts_with("CGROUP_FREEZE_CHECK exists=true ") {
            let probe = native("BACKEND_PROBE", 2000)?;
            if field(&probe, "v1Freezer") != "true" && field(&probe, "preferred") != "v1" {
                done(&mut out, "no_cgroup_root", -1, 0, 0, 0);
                return Ok(out);
            }
        }
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| invalid())?
            .as_millis() as i64;
        let mut s = Session {
            user,
            pkg: pkg.into(),
            token,
            owner: owner.into(),
            started,
            respawn: respawn && !protect && owner == "restore_app_scope",
            guard: protect && owner == "restore_app_scope",
            observed_uid: -1,
            ..Default::default()
        };
        let open_us = open_at.elapsed().as_micros();
        let pre_at = Instant::now();
        let mut pending = PendingCpuLock::default();
        let mut preflight = None;
        if combined {
            pending.0 = s.leaf_events().then_some(token);
            let lock = pending.0.unwrap_or(0).to_string();
            let reply = dex("startPreflight", &[&user.to_string(), pkg, &lock]);
            match reply.as_deref() {
                Ok("BLOCK" | "UNKNOWN") => {
                    pending.0 = None;
                    let reason = if reply.as_deref().ok() == Some("BLOCK") {
                        "audio_playback_guard"
                    } else {
                        "identity_unconfirmed"
                    };
                    done(&mut out, reason, -1, 0, 0, 0);
                    return Ok(out);
                }
                Ok(id)
                    if id.split_once(' ').is_some_and(|(uid, kind)| {
                        int::<i32>(uid).is_ok_and(|v| v >= 0 && v / 100000 == user)
                            && matches!(kind, "exclusive" | "opaque" | "leaf")
                    }) =>
                {
                    preflight = Some(id.to_owned())
                }
                _ => {
                    done(&mut out, "preflight_unconfirmed", -1, 0, 0, 0);
                    return Ok(out);
                }
            }
        }
        let command =
            format!("FREEZE_SESSION {pkg} {user} {timeout} {pid} {owner} {started} {token}");
        let pre_us = pre_at.elapsed().as_micros();
        let native_at = Instant::now();
        let r = frame(&command, &[], 30000).and_then(|raw| {
            if raw.lines().any(|l| l == "CGFREEZER_RESTORE_RENAME verified=true") {
                out.push_str("RESTORE_INITIAL_RENAME verified=true\n");
            }
            for row in raw.lines().filter(|l| l.starts_with("CGFREEZER_PHASES ") || l.starts_with("CGFREEZER_JOURNAL ")) {
                let _ = writeln!(out, "{row}");
            }
            let _ = writeln!(
                out,
                "CGROUP_FREEZE_NATIVE_PACKAGE package={pkg} user={user} viaDaemon=true output={}",
                sanitize(raw.split("CGFREEZER_SESSION_START ").next().unwrap_or(""))
            );
            receipt(&mut s, &raw)
        });
        let Ok((status, checked, frozen, failed, already)) = r else {
            state.poison(user, pkg, "native_freeze_uncertain");
            done(&mut out, "native_freeze_uncertain", -1, 0, 0, 0);
            return Ok(out);
        };
        let idle = status == "idle";
        if status == "rescan" && attempt == 0 && !state.poisoned {
            let _ = writeln!(out, "CGROUP_FREEZE_PARTIAL_RESCAN rolledBack={frozen}");
            continue;
        }
        if !idle && status != "ok" {
            if status == "rollback_pending" {
                state.sessions.insert(token, s);
                state.poison(user, pkg, "native_freeze_uncertain");
            }
            done(
                &mut out,
                &status,
                if state.sessions.contains_key(&token) {
                    token
                } else {
                    -1
                },
                checked,
                frozen,
                failed,
            );
            return Ok(out);
        }
        let native_us = native_at.elapsed().as_micros();
        let bind_at = Instant::now();
        let keep = !idle || s.primary() || owner == "timeline";
        if keep {
            if idle { s.arm_idle_writer(); }
            // A verified force-stop commonly leaves protect-writes idle.
            // Its native scope must exist before QuietIme or FrozenWrite.
            let scope_at = Instant::now();
            if s.needs_guard()
                && bind(&mut s, &mut out, preflight.as_deref()).is_err()
            {
                // The rollback owns both wake restoration and lock release.
                if pending.0.take().is_some() {
                    events::adopt_pending_lock(&s);
                }
                state.sessions.insert(token, s);
                if let Ok(rollback) = release::stop(state, token, user, pkg) {
                    out.push_str(&rollback)
                }
                let why = if idle {
                    "idle_scope_unconfirmed"
                } else {
                    "backup_scope_unconfirmed"
                };
                state.poison(user, pkg, why);
                done(
                    &mut out,
                    why,
                    if state.sessions.contains_key(&token) {
                        token
                    } else {
                        -1
                    },
                    checked,
                    frozen,
                    failed,
                );
                return Ok(out);
            }
            let scope_us = scope_at.elapsed().as_micros();
            let watch_at = Instant::now();
            if !idle {
                let backend = start_backend(s.entries.iter().map(|e| e.path.as_str()));
                let _ = writeln!(out, "CGROUP_FREEZER_SUMMARY stage=start ok=true token={token} user={user} package={pkg} checked={checked} frozenCount={frozen} alreadyFrozen={already} failed={failed} backend={backend}");
            }
            s.active = s.primary();
            v1_watch::arm(&mut s);
            if s.active && s.leaf_events() {
                events::start_events(&s, &mut out, pending.0.take().is_some())
            }
            state.sessions.insert(token, s);
            let _ = writeln!(out, "CGROUP_BIND_PHASES scopeUs={scope_us} watchUs={}", watch_at.elapsed().as_micros());
        }
        let _ = writeln!(out, "CGROUP_START_PHASES combined={combined} audioUs={audio_us} openUs={open_us} preflightUs={pre_us} nativeUs={native_us} bindWatchUs={} totalUs={}",bind_at.elapsed().as_micros(), clock.elapsed().as_micros());
        if idle && keep {
            out.push_str("CGROUP_FREEZE_IDLE_SESSION stateWritten=true\n")
        }
        if !idle {
            let _=writeln!(out,"CGROUP_FREEZE_START_OK token={token} user={user} package={pkg} owner={owner} mode=auto checked={checked} frozenCount={frozen} alreadyFrozen={already} skipped={failed} stateWritten=true");
        }
        done(
            &mut out,
            if idle { "no_alive_pid" } else { "ok" },
            if keep { token } else { -1 },
            checked,
            frozen,
            failed,
        );
        return Ok(out);
    }
    Err(invalid())
}
// This is only a pre-payload stop route. It neither promotes an opaque
// session to a UID owner nor hands out a frozen-write receipt.
fn v1_prepare_session<'a>(state: &'a State, user: i32, pkg: &str, token: i32) -> io::Result<&'a Session> {
    let s = state.unique(user, pkg).ok_or_else(invalid)?;
    require(!state.poisoned && s.token == token && token > 0 && s.owner == "restore_app_scope"
        && s.respawn && s.guard && s.submitted && s.observed_uid / 100000 == user
        && (10000..=19999).contains(&(s.observed_uid % 100000)))?;
    Ok(s)
}

fn v1_prepare_route(s: &Session) -> bool {
    s.native_uid && s.v1 && !s.v2 && !s.opaque_stop && s.entries.iter().all(Entry::legacy)
}

#[test]
fn v1_prepare_only_routes_a_submitted_unique_restore_session() {
    let s = Session {
        token: 17, pkg: "pkg.app".into(), observed_uid: 10111, owner: "restore_app_scope".into(),
        active: true, guard: true, submitted: true, respawn: true, native_uid: true, v1: true,
        ..Session::default()
    };
    let mut state = State::default();
    let admit = |state: &State| v1_prepare_session(state, 0, "pkg.app", 17).is_ok();
    for bad in [
        Session { active: false, ..s.clone() }, Session { guard: false, ..s.clone() },
        Session { submitted: false, ..s.clone() }, Session { respawn: false, ..s.clone() },
        Session { observed_uid: 110111, ..s.clone() }, Session { owner: "backup_app_scope".into(), ..s.clone() },
    ] {
        state.sessions.insert(17, bad);
        assert!(!admit(&state));
    }
    state.sessions.insert(17, s.clone());
    assert!(admit(&state));
    assert!(v1_prepare_session(&state, 0, "pkg.app", 18).is_err());
    assert!(v1_prepare_route(&s));
    state.poisoned = true;
    assert!(!admit(&state));
    state.poisoned = false;
    state.sessions.insert(18, Session { token: 18, ..s.clone() });
    assert!(!admit(&state));
    assert!(!v1_prepare_route(&Session { v2: true, ..s.clone() }));
    let mut opaque = Session { native_uid: false, opaque_stop: true, v1: false, ..s.clone() };
    assert!(!v1_prepare_route(&opaque));
    opaque.entries.push(Entry { path: "/old/cgroup.procs".into(), ..Entry::default() });
    assert!(!v1_prepare_route(&opaque));
    assert!(!v1_prepare_route(&Session {
        entries: vec![Entry { path: "/new/cgroup.freeze".into(), ..Entry::default() }], ..s
    }));
}

fn v1_finish_idle(audit: &str, pkg: &str) -> bool {
    let mut confirmed = audit.lines().filter(|line| line.starts_with("PROCESS_OBSERVER_INVENTORY_CONFIRMED "));
    let expected = format!("PROCESS_OBSERVER_INVENTORY_CONFIRMED package={pkg} observations=2 idle=true");
    audit.lines().next() == Some("SAFE") && confirmed.next() == Some(expected.as_str())
        && confirmed.next().is_none()
}
#[test]
fn finish_requires_two_empty_inventories() {
    let ok = "SAFE\nPROCESS_OBSERVER_INVENTORY_CONFIRMED package=pkg.app observations=2 idle=true";
    assert!(v1_finish_idle(ok, "pkg.app"));
    assert!(!v1_finish_idle(ok, "pkg.other"));
    for bad in ["SAFE".to_owned(), ok.replace("SAFE", "HARD"), ok.replace("true", "false"),
        ok.replace("=2", "=1"), format!("{ok}\n{ok}")] {
        assert!(!v1_finish_idle(&bad, "pkg.app"));
    }
}
fn prepare_v1_respawn(user: i32, pkg: &str, token: i32, stage: &str, expected: &str) -> Out {
    require(user >= 0 && valid_pkg(pkg) && matches!(stage, "begin" | "accepted" | "finish"))?;
    let s = {
        let state = locked()?;
        v1_prepare_session(&state, user, pkg, token)?.clone()
    };
    require(v1_prepare_route(&s))?;
    let uid = s.observed_uid;
    let kind = "exclusive";
    let stamp = format!("{token}:{uid}:{}:{kind}", s.started);
    require(if stage == "begin" { expected == "-" } else { expected == stamp })?;
    let current = || -> io::Result<()> {
        let state = locked()?;
        let now = v1_prepare_session(&state, user, pkg, token)?;
        require(std::sync::Arc::ptr_eq(&now.events, &s.events) && now.observed_uid == uid
            && now.started == s.started && v1_prepare_route(now))
    };
    let u = user.to_string();
    require(dex("identity", &[&u, pkg])? == format!("{uid} {kind}") && !audio(user, pkg)?)?;
    current()?;
    if stage == "accepted" {
        // Only after an accepted Binder stop. The journal and native worker
        // must still independently attest the exact fatal, owned leaf.
        for e in &s.entries {
            events::run("observeBackupProcessFast", &[u.clone(), pkg.into(), uid.to_string(),
                e.pid.to_string(), "retire-killed".into(), token.to_string()])?;
        }
        current()?;
        return Ok(format!("RECHECK {stamp}"));
    }
    // No coordinator lock across the independently pinned UID convergence.
    let audit = events::observer_event_for(
        &[u, pkg.into(), uid.to_string(), "-1".into(), "task".into()], token, &s.events,
    )?;
    if audit.lines().next() != Some("SAFE") {
        return Ok(audit);
    }
    if stage == "finish" && !v1_finish_idle(&audit, pkg) {
        return Ok(format!("NOT_EMPTY\n{audit}"));
    }
    current()?;
    Ok(format!("V1 {stamp}\n{audit}"))
}

fn dispatch(op: &str, args: &[String]) -> Out {
    let a: Vec<_> = args.iter().map(String::as_str).collect();
    let p = |i: usize| a.get(i).ok_or_else(invalid).and_then(|s| int::<i32>(s));
    let word = |i: usize| a.get(i).copied().ok_or_else(invalid);
    match op {
        "observerPreferred" => return Ok(crate::guard_policy::hard(word(0)?, false).to_string()),
        "observerAction" => return policy::run(args),
        "prepareV1Respawn" if a.len() == 5 =>
            return prepare_v1_respawn(p(0)?, word(1)?, p(2)?, word(3)?, word(4)?),
        "retireOpaqueStop" if a.len() == 3 =>
            return events::retire_opaque_stop(p(0)?, word(1)?, p(2)?),
        "lifecycle" => return lifecycle::run(word(0)?, word(1)?),
        "observerRestored" => return Ok(actions::observer_restored(word(0)?).to_string()),
        "wchanPidList" => return actions::wchan_pids(p(0)?, word(1)?, word(2)?),
        "observerEvent" => return events::observer_event(args),
        "observeBackupProcessFast"
        | "isOwnedPidFrozen" => return events::run(op, args),
        "cgroupFreezeDaemonEnsure" => {
            let hello = native("HELLO", 800)?;
            let caps = native("CAPS", 800)?;
            require(
                hello.starts_with("CGFREEZER_DAEMON_HELLO ok=true ")
                    && caps.starts_with("CGFREEZER_DAEMON_CAPS ")
                    && !caps.contains('\n'),
            )?;
            let pid = std::process::id().to_string();
            let proof = service::binding()
                .filter(|_| field(&hello, "pid") == pid && field(&caps, "parentDirect") == "true")
                .map(|(dev, ino)| format!(" boundDev={dev} boundIno={ino}"))
                .unwrap_or_default();
            if !proof.is_empty() && a.first() == Some(&"backup-batch") {
                // Only prepare the run's own authenticated facts connection.
                // No state lock, app identity, playback verdict or CPU lock.
                static WARM: std::sync::Once = std::sync::Once::new();
                WARM.call_once(|| {
                    let user = root::current_user();
                    let _ = std::thread::Builder::new().name("guard-facts".into()).spawn(move || {
                        let _ = dex("warmPreflight", &[&user]);
                    });
                });
            }
            return Ok(format!("CGROUP_FREEZE_DAEMON_ENSURE ok=true reason={} viaDaemon=true persistent=true pinned=true{proof}\n{caps}\n{}",sanitize(a.first().unwrap_or(&"batch")),result("cgroup-daemon-ensure",true,-1,[-1;5],None,None)));
        }
        _ => (),
    }
    let mut lock = locked()?;
    let st = &mut *lock;
    match op {
        "observerStart" | "observerProbe" | "observerFinish" => return observer::run(st, op, args),
        "cgroupFreezeStart" => start(
            st,
            p(0)?,
            word(1)?,
            p(2)?,
            p(3)?,
            word(4)?,
            a.get(5) == Some(&"protect-writes"),
            a.get(5) == Some(&"respawn-guard"),
        ),
        "stop" | "cgroupFreezeStop" => release::stop(st, p(0)?, p(1)?, word(2)?),
        "restorePersistedPackage" | "restoreObserverPackage" | "cgroupFreezeRestorePackage" => {
            release::restore_package(
                st,
                p(0)?,
                word(1)?,
                a.get(2).unwrap_or(&"daemon-package"),
                op == "restoreObserverPackage",
            )
        }
        "cgroupFreezeCleanupStale" => release::cleanup(
            st,
            a.first().unwrap_or(&"cleanup"),
            Some(int::<i64>(a.get(1).unwrap_or(&"0"))?.max(0)),
        ),
        "refreshPrimaryAppScopePackageFreeze" | "cgroupFreezeRefreshPrimary" => refresh::run(
            st,
            p(0)?,
            word(1)?,
            word(2)?,
            p(3)?,
            if a.len() > 4 { p(4)? } else { -1 },
            false,
            -1,
            None,
        ),
        "primaryIntegrityFailed" => Ok(st.poisoned.to_string()),
        "markPrimaryIntegrityFailure" => {
            let (user, pkg, reason) = (p(0)?, word(1)?, word(2)?);
            // Java also reports HARD (including connection failures).
            if (reason.starts_with("observer-") || reason == "audio-guard-primary")
                && user >= 0 && valid_pkg(pkg)
            {
                st.fail_observer(user, pkg, reason, None);
            } else {
                st.poison(user, pkg, reason);
            }
            Ok("OK".into())
        }
        "cgroupFreezeIntegrity" => Ok(
            if st.poisoned
                || (!matches!(fs::symlink_metadata(run_dir().join(".cgroup_freezer_tainted")),
                    Err(e) if e.kind() == io::ErrorKind::NotFound)
                    && !backup_read_marker(st, &a))
            {
                "CGROUP_INTEGRITY_FAILED\n".into()
            } else {
                format!(
                    "CGROUP_INTEGRITY_OK session={}-{}\n",
                    std::process::id(),
                    proc_birth(std::process::id() as i32)
                )
            },
        ),
        "hasActivePrimaryAppScopeSession" => {
            Ok((!st.active(p(0)?, word(1)?, p(2)?).is_empty()).to_string())
        }
        "nativeBackupObserverToken"
        | "hasNativeLeafObserver"
        | "hasV1BackupScope"
        | "matchesRespawnUid" => {
            let user = p(0)?;
            let pkg = word(1)?;
            let s = st
                .unique(user, pkg)
                .filter(|s| s.native_uid && s.leaf_events());
            Ok(match op {
                "nativeBackupObserverToken" => s.map_or(-1, |s| s.token).to_string(),
                "hasNativeLeafObserver" => s.is_some_and(|s| s.v1 || s.v2).to_string(),
                "hasV1BackupScope" => s
                    .is_some_and(|s| !s.entries.is_empty() && s.entries.iter().all(Entry::legacy))
                    .to_string(),
                _ => {
                    let token = p(2)?;
                    let uid = p(3)?;
                    (!st.poisoned
                        && uid >= 0
                        && uid / 100000 == user
                        && (10000..=19999).contains(&(uid % 100000))
                        && s.is_some_and(|s| {
                            s.token == token
                                && s.respawn
                                && s.owner == "restore_app_scope"
                                && s.observed_uid == uid
                        }))
                    .to_string()
                }
            })
        }
        "timelineStart" | "timelineCheck" | "timelineBaseline" => timeline::run(st, op, args),
        _ => Err(invalid()),
    }
}
