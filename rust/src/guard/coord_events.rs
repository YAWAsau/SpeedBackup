//! One watcher belongs to its session. Completion hints only wake waiters.
//! A positive answer still requires a live token, birth and kernel receipt.
use super::*;
use std::io::{BufRead, BufReader};
use std::process::{Child, Stdio};
use std::sync::Arc;

#[path = "coord_verdict.rs"]
mod verdict;
pub(super) fn observer_event(args: &[String]) -> Out {
    verdict::dispatch(args)
}

pub(super) fn observer_event_for(args: &[String], token: i32, events: &Arc<Observer>) -> Out {
    verdict::dispatch_for(args, Some((token, events)))
}

#[derive(Debug, Default)]
struct Watch {
    child: Option<Child>,
    ready: bool,
    rename: bool,
    closed: bool,
    wake: bool,
    completed: [(i32, i64); 32],
    // A verified child can revert to zygote argv during handoff.
    // Bound both memory and rediscovery. Normal logd fallback stays live.
    rearmed: BTreeSet<(i32, i64)>,
    next: usize,
}
#[derive(Debug, Default)]
pub(super) struct Observer {
    inner: Mutex<Watch>,
    tasks: TaskChecks,
    starts: Starts,
}

// All participants must register before the first snapshot. A task
// arriving during a proof queues for a new proof, never the active one.
// Neither the coordinator lock nor the watch lock is held while waiting.
#[derive(Debug, Default)]
struct TaskChecks {
    next: Mutex<Option<Arc<TaskGroup>>>,
    active: Mutex<()>,
}

#[derive(Debug)]
struct TaskGroup {
    token: i32,
    uid: i32,
    pkg: Box<str>,
    result: std::sync::OnceLock<Result<bool, io::ErrorKind>>,
}

impl TaskChecks {
    fn join(&self, token: i32, uid: i32, pkg: &str) -> io::Result<Arc<TaskGroup>> {
        let mut pending = self.next.lock().map_err(|_| io::ErrorKind::Other)?;
        let group = pending.get_or_insert_with(|| Arc::new(TaskGroup {
            token, uid, pkg: pkg.into(), result: std::sync::OnceLock::new(),
        }));
        if group.token != token || group.uid != uid || &*group.pkg != pkg {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(group.clone())
    }

    fn verify(&self, group: Arc<TaskGroup>, prove: impl FnOnce() -> io::Result<bool>)
        -> io::Result<(bool, bool)> {
        let mut joined = true;
        let result = group.result.get_or_init(|| {
            joined = false;
            let _active = self.active.lock().map_err(|_| io::ErrorKind::Other)?;
            let mut pending = self.next.lock().map_err(|_| io::ErrorKind::Other)?;
            if !pending.as_ref().is_some_and(|g| Arc::ptr_eq(g, &group)) {
                return Err(io::ErrorKind::InvalidData);
            }
            *pending = None;
            drop(pending);
            prove().map_err(|e| e.kind())
        });
        (*result).map(|valid| (valid, joined)).map_err(io::Error::from)
    }
}

#[test]
fn overlapping_tasks_require_a_fresh_proof_after_sealing() -> io::Result<()> {
    let checks = TaskChecks::default();
    let join = || checks.join(91, 10011, "a.b");
    let first = join()?;
    let peer = join()?;
    assert!(checks.join(92, 10011, "a.b").is_err());
    assert!(checks.join(91, 10012, "a.b").is_err());
    assert!(checks.join(91, 10011, "a.c").is_err());
    let mut next = None;
    assert_eq!(checks.verify(first, || { next = Some(join()?); Ok(true) })?, (true, false));
    assert_eq!(checks.verify(peer, || panic!("already checked"))?, (true, true));
    let later = next.unwrap();
    let concurrent = join()?;
    assert_eq!(checks.verify(later, || Ok(false))?, (false, false));
    assert_eq!(checks.verify(concurrent, || panic!("fallback required"))?, (false, true));
    let a = join()?;
    let b = join()?;
    assert!(checks.verify(a, || Err(io::ErrorKind::PermissionDenied.into())).is_err());
    assert!(checks.verify(b, || Ok(true)).is_err());
    assert_eq!(checks.verify(join()?, || Ok(true))?, (true, false));
    Ok(())
}

// Session-local scheduling hint. A concurrent external task may
// yield briefly to a live launch's two read-only observations. Never
// share PID results or verdicts here. No controller or watch lock is
// acquired by this queue, and an abandoned launch cannot block progress.
#[derive(Debug, Default)]
struct Starts {
    count: Mutex<usize>,
    done: std::sync::Condvar,
}

struct Started<'a>(&'a Starts);

impl Starts {
    fn enter(&self) -> Started<'_> {
        *self.count.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        Started(self)
    }

    fn yield_once(&self, limit: std::time::Duration) -> bool {
        let count = self.count.lock().unwrap_or_else(|e| e.into_inner());
        if *count == 0 { return false; }
        drop(self.done.wait_timeout_while(count, limit, |n| *n != 0));
        true
    }
}

impl Drop for Started<'_> {
    fn drop(&mut self) {
        let mut count = self.0.count.lock().unwrap_or_else(|e| e.into_inner());
        *count -= 1;
        if *count == 0 { self.0.done.notify_all(); }
    }
}

#[test]
fn launch_yield_is_local_bounded_and_drops_on_unwind() {
    use std::time::Duration;
    let launches = Starts::default();
    let other = Starts::default();
    let first = launches.enter();
    let second = launches.enter();
    assert!(!other.yield_once(Duration::ZERO));
    assert!(launches.yield_once(Duration::ZERO));
    drop(first);
    assert!(launches.yield_once(Duration::ZERO));
    drop(second);
    assert!(!launches.yield_once(Duration::ZERO));
    let _ = std::panic::catch_unwind(|| {
        let _start = launches.enter();
        panic!("early exit");
    });
    assert!(!launches.yield_once(Duration::ZERO));
}

impl Watch {
    fn completed(&self, pid: i32, birth: i64) -> bool {
        pid > 1 && birth > 0 && self.completed.contains(&(pid, birth))
    }
    fn reserve_child_hint(&mut self, pid: i32, birth: i64) -> bool {
        self.ready && !self.closed && self.rename && pid > 1 && birth > 0
            && !self.completed(pid, birth) && self.rearmed.len() < 256
            && self.rearmed.insert((pid, birth))
    }
    fn write_hint(&mut self, pid: i32, birth: i64) -> bool {
        if self.closed || !self.ready || pid <= 1 {
            return false;
        }
        let mut frame = [0; 12];
        frame[..4].copy_from_slice(&pid.to_be_bytes());
        frame[4..].copy_from_slice(&birth.to_be_bytes());
        self.child
            .as_mut()
            .and_then(|c| c.stdin.as_mut())
            .is_some_and(|stdin| stdin.write(&frame).is_ok_and(|n| n == 12))
    }
}
impl Observer {
    fn watch(&self) -> MutexGuard<'_, Watch> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn publish(&self, pid: i32, birth: i64) {
        let mut w = self.watch();
        if w.closed || pid <= 1 || birth <= 0 || w.completed(pid, birth) {
            return;
        }
        let index = w.next;
        w.completed[index] = (pid, birth);
        w.next = (index + 1) % w.completed.len();
    }
    fn hint(&self, pid: i32, birth: i64) -> bool {
        self.watch().write_hint(pid, birth)
    }
    pub(super) fn rearm_child(&self, pid: i32, birth: i64, uid: i32) {
        if proc_birth(pid) != birth || uid_of(pid) != uid || proc_birth(pid) != birth {
            return;
        }
        let mut watch = self.watch();
        // Reservation and the nonblocking pipe write share this lock.
        if watch.reserve_child_hint(pid, birth) && !watch.write_hint(pid, birth) {
            watch.rearmed.remove(&(pid, birth));
        }
    }
    fn close_reader(&self) {
        let child = {
            let mut w = self.watch();
            w.ready = false;
            w.closed = true;
            w.child.take()
        };
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub(super) fn start_events(s: &Session, out: &mut String, already_held: bool) {
    if !s.active || !s.leaf_events() {
        return;
    }
    let token = s.token;
    // A lost acquisition response still requires a release by token.
    adopt_pending_lock(s);
    let held =
        already_held || dex("wakeLock", &[&token.to_string(), "true"]).is_ok_and(|v| v != "false");
    let _ = writeln!(out, "CGROUP_FREEZE_CPU_LOCK held={held} token={token}");
    if !s.v1 && !s.v2 {
        return;
    }
    let (owner, user, pkg, uid) = (Arc::clone(&s.events), s.user, s.pkg.clone(), s.observed_uid);
    // Linux ties PDEATHSIG to the spawning thread. Create and consume the
    // child on this same reader, never on the short-lived request thread.
    if std::thread::Builder::new()
        .name(format!("rename-{token}"))
        .spawn(move || {
            let _ = watch_rename(&owner, token, user, &pkg, uid);
            owner.close_reader();
        })
        .is_err()
    {
        out.push_str("CGROUP_FREEZE_RENAME_OBSERVER unavailable=true\n");
    }
}
pub(super) fn adopt_pending_lock(s: &Session) {
    s.events.watch().wake = true;
}
pub(super) fn postflight_owns_lock(s: &Session) {
    s.events.watch().wake = false;
}
pub(super) fn stop_events(s: &Session) {
    s.events.close_reader();
    let release = std::mem::take(&mut s.events.watch().wake);
    if release {
        let _ = dex("wakeLock", &[&s.token.to_string(), "false"]);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RenameHint {
    Candidate,
    Main,
    Child,
}

fn parse_rename(line: &str, user: i32) -> Option<(RenameHint, i32, i32, i64)> {
    let mut fields = line.split(' ');
    let hint = match fields.next()? {
        "CGFREEZER_RENAME_CANDIDATE" => RenameHint::Candidate,
        "CGFREEZER_RENAME_PID" => RenameHint::Main,
        "CGFREEZER_RENAME_CHILD" => RenameHint::Child,
        _ => return None,
    };
    let mut next = || {
        fields
            .next()
            .filter(|x| x.bytes().all(|b| b.is_ascii_digit()))
    };
    let pid = next()?.parse::<i32>().ok()?;
    let uid = next()?.parse::<i32>().ok()?;
    let birth = next()?.parse::<i64>().ok()?;
    (fields.next().is_none()
        && pid > 1
        && birth > 0
        && uid / 100000 == user
        && uid % 100000 >= 10000)
        .then_some((hint, pid, uid, birth))
}

fn watch_rename(
    owner: &Arc<Observer>,
    token: i32,
    user: i32,
    pkg: &str,
    uid: i32,
) -> io::Result<()> {
    if owner.watch().closed {
        return Ok(());
    }
    let child = crate::multicall::native_command("/proc/self/exe")
        .args([
            "cgfreezer",
            "watch-rename",
            pkg,
            &user.to_string(),
            &std::process::id().to_string(),
            &uid.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = {
        let mut w = owner.watch();
        let closed = w.closed;
        let child = w.child.insert(child);
        if closed {
            return Ok(());
        }
        let fd = child.stdin.as_ref().ok_or_else(invalid)?.as_raw_fd();
        // Atomic 12-byte pipe frames. A full pipe drops a speculative hint,
        // never blocking release or the authoritative callback behind it.
        unsafe extern "C" {
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        let flags = unsafe { fcntl(fd, 3) };
        if flags < 0 || unsafe { fcntl(fd, 4, flags | speedbackup_native_rs::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        child.stdout.take().ok_or_else(invalid)?
    };
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let text = line.trim_end_matches('\n');
        if matches!(text, "CGFREEZER_RENAME_READY" | "CGFREEZER_HINT_READY") {
            let mut w = owner.watch();
            if w.closed {
                break;
            }
            w.ready = true;
            w.rename = text == "CGFREEZER_RENAME_READY";
            continue;
        }
        let Some((hint, pid, hinted, birth)) = parse_rename(text, user) else {
            continue;
        };
        let candidate = hint == RenameHint::Candidate;
        let child = hint == RenameHint::Child;
        if hinted != uid || audio(user, pkg).unwrap_or(true) {
            continue;
        }
        let covered = {
            let mut state = locked()?;
            let Some(s) = leaf(&state, user, pkg) else {
                continue;
            };
            if s.token != token || s.observed_uid != hinted || !Arc::ptr_eq(&s.events, owner) {
                continue;
            }
            if has_birth(&state, s, pid, birth)
                && (!candidate || cmdline(pid) == pkg && proc_birth(pid) == birth)
            {
                true
            } else {
                refresh::run(
                    &mut state,
                    user,
                    pkg,
                    if child {
                        "native-leaf-pid-event"
                    } else {
                        "native-leaf-main-event"
                    },
                    1000,
                    pid,
                    true,
                    birth,
                    Some(refresh::RenameOwner { token, main_only: !child }),
                )
                .is_ok_and(|raw| is_ok(&raw, "cgroup-refresh"))
                    && proc_birth(pid) == birth
                    && owned(&state, user, pkg, pid)
            }
        };
        if covered {
            owner.publish(pid, birth)
        } else if candidate {
            owner.hint(pid, birth);
        }
    }
    Ok(())
}

fn cmdline(pid: i32) -> String {
    super::super::read_cmdline_c(pid, 512).unwrap_or_default()
}
fn uid_of(pid: i32) -> i32 {
    super::super::parse_status_uid_c(pid)
}

fn primary<'a>(state: &'a State, user: i32, pkg: &str) -> Option<&'a Session> {
    state.unique(user, pkg).filter(|s| s.native_uid)
}
fn leaf<'a>(state: &'a State, user: i32, pkg: &str) -> Option<&'a Session> {
    primary(state, user, pkg).filter(|s| !state.poisoned && s.leaf_events() && (s.v1 || s.v2))
}

fn leaf_check(e: &Entry) -> Option<String> {
    if e.pid <= 1 || e.birth <= 0 {
        return None;
    }
    let (op, path) = if e.legacy() {
        ("V1", &e.managed)
    } else {
        ("V2", &e.path)
    };
    if !path.starts_with('/') || path.contains(['\n', '\r', '\t', '\0']) {
        return None;
    }
    Some(format!(
        "{op}\n{}\t{}\t{}\t{}\t{path}\t\t",
        e.pid, e.uid, e.birth, e.pkg
    ))
}
pub(super) fn owned(state: &State, user: i32, pkg: &str, pid: i32) -> bool {
    if pid <= 1 {
        return false;
    }
    for s in state
        .sessions
        .values()
        .filter(|s| s.user == user && s.pkg == pkg)
    {
        if s.entries
            .iter()
            .filter(|e| e.pid == pid && e.pkg == pkg && e.user == user)
            .filter_map(leaf_check)
            .any(|op| journal(&op, &[]).is_ok_and(|r| r == "true"))
        {
            return true;
        }
    }
    // UID-parent holds may have no owned leaf request. Only the daemon
    // can attest to coverage of that precise process birth.
    let Some(s) = state.unique(user, pkg) else {
        return false;
    };
    let birth = proc_birth(pid);
    birth > 0
        && native(
            &format!("SCOPE_PID_COVERED {user} {pkg} {} {pid} {birth}", s.token),
            1000,
        )
        .is_ok_and(|v| v == "CGFREEZER_SCOPE result=COVERED")
}
fn has_birth(state: &State, s: &Session, pid: i32, birth: i64) -> bool {
    s.entries.iter().any(|e| e.pid == pid && e.birth == birth)
        && owned(state, s.user, &s.pkg, pid)
        && proc_birth(pid) == birth
}
fn exact(user: i32, pkg: &str, pid: i32, token: i32) -> io::Result<bool> {
    if pid <= 1 || !cmdline(pid).starts_with(pkg) {
        return Ok(false);
    }
    let birth = proc_birth(pid);
    if birth <= 0 {
        return Ok(false);
    }
    let mut state = locked()?;
    let Some(s) = leaf(&state, user, pkg).filter(|s| s.token == token) else {
        return Ok(false);
    };
    if has_birth(&state, s, pid, birth) {
        return Ok(true);
    }
    let result = refresh::run(
        &mut state,
        user,
        pkg,
        "native-leaf-pid-event",
        1000,
        pid,
        true,
        birth,
        None,
    )?;
    Ok(is_ok(&result, "cgroup-refresh")
        && proc_birth(pid) == birth
        && owned(&state, user, pkg, pid))
}

fn send(
    user: i32,
    pkg: &str,
    uid: i32,
    pid: i32,
    event: &str,
    token: i32,
    birth: i64,
) -> &'static str {
    let mut command = format!("SCOPE_OBSERVER_EVENT {user} {pkg} {uid} {token} {pid} {event}");
    if birth > 0 {
        let _ = write!(command, " {birth}");
    }
    match native(&command, 3000).as_deref() {
        Ok("CGFREEZER_SCOPE result=COVERED") => "COVERED",
        Ok("CGFREEZER_SCOPE result=INVALIDATED") => "INVALIDATED",
        Ok("CGFREEZER_SCOPE result=RESCAN") => "RESCAN",
        Ok("CGFREEZER_SCOPE result=TARGET") => "TARGET",
        _ => "HARD",
    }
}
fn outcome(v: &str) -> String {
    if v == "TARGET" {
        "RESCAN".into()
    } else {
        v.into()
    }
}

// A zombie leader can still have live threads. Even a readable pidfd or
// a logd death is only a wakeup; the original proc entry must disappear.
fn absent(pid: i32) -> bool {
    pid > 1 && matches!(fs::symlink_metadata(format!("/proc/{pid}")),
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)))
}

fn backup_owner(state: &State, user: i32, pkg: &str, uid: i32, token: i32, events: &Arc<Observer>) -> bool {
    token > 0 && uid >= 0 && uid / 100000 == user && (10000..=19999).contains(&(uid % 100000))
        && !state.poisoned && primary(state, user, pkg).is_some_and(|s| {
            s.owner == "backup_app_scope" && s.submitted && s.guard && s.v2 && !s.v1
                && s.token == token && s.observed_uid == uid && Arc::ptr_eq(&s.events, events)
        })
}

fn verify_supplement(user: i32, pkg: &str, uid: i32, token: i32,
    members: &BTreeMap<i32, i64>) -> io::Result<bool> {
    let live = || members.iter().all(|(&pid, &birth)|
        verdict::member_matches(user, pkg, uid, pid, birth));
    let mut rows = members.iter();
    let (&pid, &birth) = rows.next().ok_or_else(invalid)?;
    let events = {
        let state = locked()?;
        let s = primary(&state, user, pkg).ok_or_else(invalid)?;
        if !backup_owner(&state, user, pkg, uid, token, &s.events) { return Err(invalid()); }
        Arc::clone(&s.events)
    };
    let mut op = format!("SCOPE_OBSERVER_EVENT {user} {pkg} {uid} {token} {pid} verify-supplement {birth}");
    for (p, b) in rows { let _ = write!(op, " {p} {b}"); }
    // Only an intact, read-only exchange may report a stale snapshot.
    // Never turn a transport, ownership or protocol error into a retry.
    let verified = live() && match native(&op, 700)?.as_str() {
        "CGFREEZER_SCOPE result=VERIFIED" => live(),
        "CGFREEZER_SCOPE result=RESCAN" => false,
        _ => return Err(invalid()),
    };
    let state = locked()?;
    if !backup_owner(&state, user, pkg, uid, token, &events) { return Err(invalid()); }
    Ok(verified)
}

fn retiring_entry(s: &Session, pid: i32, uid: i32, token: i32, birth: i64) -> Option<String> {
    if !s.active || !s.native_uid || !s.respawn || s.owner != "restore_app_scope"
        || !s.v1 || s.v2 || token <= 0 || s.token != token || s.observed_uid != uid
        || uid / 100000 != s.user || !(10000..=19999).contains(&(uid % 100000))
        || pid <= 1 || birth <= 0 || !s.entries.iter().all(Entry::legacy)
    { return None; }
    let e = s.entries.iter().find(|e| e.pid == pid && e.birth == birth
        && e.pkg == s.pkg && e.user == s.user && e.uid == uid && e.token == token
        && e.original == "0" && e.frozen == "0" && !e.saw_thaw)?;
    leaf_check(e)
}

// An opaque package may own isolated services we cannot enumerate.
// Never attest coverage. Only finish a fatal signal on its own journaled
// v1 leaves, then let the caller independently prove package-wide exit.
fn opaque_leaf(s: &Session, e: &Entry, token: i32) -> Option<String> {
    if !s.active || !s.submitted || !s.guard || !s.opaque_stop || s.native_uid
        || !s.respawn || s.owner != "restore_app_scope" || s.v2 || token <= 0 || s.token != token
        || e.token != token || e.owner != s.owner || e.pkg != s.pkg || e.user != s.user
        || e.uid != s.observed_uid || e.uid < 0 || e.uid / 100000 != s.user
        || !(10000..=19999).contains(&(e.uid % 100000))
        || !super::super::is_package_process_name(&e.process, &s.pkg)
        || !e.legacy() || e.original != "0" || e.frozen != "0" || e.saw_thaw
        || !e.managed.ends_with(&format!("/speedbackup_frozen_{}/cgroup.procs", e.pid))
    { return None; }
    leaf_check(e)
}

pub(super) fn retire_opaque_stop(user: i32, pkg: &str, token: i32) -> Out {
    let leaves = {
        let st = locked()?;
        let Some(s) = st.unique(user, pkg).filter(|s| !st.poisoned && s.opaque_stop
            && s.token == token && s.entries.iter().all(Entry::legacy)) else {
            return Ok("0".into());
        };
        s.entries.iter().filter_map(|e| {
            let check = opaque_leaf(s, e, token)?;
            (proc_birth(e.pid) == e.birth && uid_of(e.pid) == e.uid
                && journal(&check, &[]).is_ok_and(|v| v == "true")
                && proc_birth(e.pid) == e.birth).then_some((e.uid, e.pid, e.birth))
        }).collect::<Vec<_>>()
    };
    let mut retired = 0;
    for (uid, pid, birth) in leaves {
        let cmd = format!("SCOPE_OBSERVER_EVENT {user} {pkg} {uid} {token} {pid} retire-opaque-stop {birth}");
        if matches!(native(&cmd, 700).as_deref(), Ok("CGFREEZER_SCOPE result=RETIRED")) {
            retired += 1;
        }
    }
    Ok(retired.to_string())
}

#[test]
fn opaque_retire_requires_original_v1_restore_entry() {
    let mut e = Entry {
        user: 0, pid: 23, uid: 10111, token: 77, birth: 88, pkg: "app.a".into(),
        process: "app.a:renderer".into(), owner: "restore_app_scope".into(),
        path: "/original/cgroup.procs".into(), original: "0".into(), frozen: "0".into(),
        managed: "/speedbackup_frozen_23/cgroup.procs".into(), ..Entry::default()
    };
    let mut s = Session {
        user: 0, pkg: "app.a".into(), token: 77, observed_uid: 10111,
        respawn: true, active: true, guard: true, submitted: true, opaque_stop: true,
        owner: "restore_app_scope".into(), ..Session::default()
    };
    assert!(opaque_leaf(&s, &e, 77).is_some());
    assert!(opaque_leaf(&s, &e, 78).is_none());
    for bad in [Entry { uid: 99000, ..e.clone() }, Entry { pid: 24, ..e.clone() },
        Entry { process: "app.ab".into(), ..e.clone() }, Entry { birth: 0, ..e.clone() },
        Entry { original: "1".into(), ..e.clone() }, Entry { saw_thaw: true, ..e.clone() }]
    { assert!(opaque_leaf(&s, &bad, 77).is_none()); }
    s.opaque_stop = false;
    assert!(opaque_leaf(&s, &e, 77).is_none());
    s.opaque_stop = true;
    s.owner = "backup_app_scope".into();
    e.owner = s.owner.clone();
    assert!(opaque_leaf(&s, &e, 77).is_none());
}

// This is a hint from a confirmed restore stop, never a synthetic death
// event. Require the same active owner and the live v1 journal entry.
fn retire_killed(user: i32, pkg: &str, uid: i32, pid: i32, token: i32) -> Out {
    let birth = proc_birth(pid);
    {
        let state = locked()?;
        let check = state.unique(user, pkg).filter(|_| !state.poisoned)
            .and_then(|s| retiring_entry(s, pid, uid, token, birth));
        if proc_birth(pid) != birth || uid_of(pid) != uid
            || !check.is_some_and(|op| journal(&op, &[]).is_ok_and(|r| r == "true"))
        {
            return Ok("RETAINED".into());
        }
    }
    // No coordinator lock across a native worker wait. The daemon rechecks
    // this token, all task credentials, pending masks and cgroup inode.
    let cmd = format!("SCOPE_OBSERVER_EVENT {user} {pkg} {uid} {token} {pid} retire-killed {birth}");
    Ok(if matches!(native(&cmd, 700).as_deref(), Ok("CGFREEZER_SCOPE result=RETIRED")) {
        "RETIRED"
    } else { "RETAINED" }.into())
}

#[test]
fn killed_restore_member_requires_exact_owned_v1_entry() {
    let e = Entry {
        user: 0, pid: 23, uid: 10111, token: 77, birth: 88, pkg: "app.a".into(),
        path: "/original/cgroup.procs".into(), original: "0".into(), frozen: "0".into(),
        managed: "/speedbackup_frozen_23/cgroup.procs".into(), ..Entry::default()
    };
    let mut s = Session {
        user: 0, pkg: "app.a".into(), token: 77, observed_uid: 10111, v1: true,
        respawn: true, active: true, native_uid: true, owner: "restore_app_scope".into(),
        entries: vec![e], ..Session::default()
    };
    assert!(retiring_entry(&s, 23, 10111, 77, 88).is_some());
    for (pid,uid,t,birth) in [(24,10111,77,88),(23,10112,77,88),(23,10111,78,88),(23,10111,77,89)] {
        assert!(retiring_entry(&s, pid, uid, t, birth).is_none());
    }
    s.entries[0].frozen = "1".into();
    assert!(retiring_entry(&s, 23, 10111, 77, 88).is_none());
    s.entries[0].frozen = "0".into();
    s.owner = "backup_app_scope".into();
    assert!(retiring_entry(&s, 23, 10111, 77, 88).is_none());
}

fn fast(user: i32, pkg: &str, uid: i32, pid: i32, event: &str) -> Out {
    require(matches!(event, "bound" | "death" | "refresh"))?;
    let (token, attempt, owned_birth) = {
        let state = locked()?;
        let Some(s) =
            primary(&state, user, pkg).filter(|s| pid > 1 && !state.poisoned && s.leaf_events())
        else {
            return Ok("null".into());
        };
        let birth = if event == "death" && s.entries.iter().all(Entry::legacy) {
            s.entries
                .iter()
                .find(|e| {
                    e.pid == pid
                        && e.uid == uid
                        && e.birth > 0
                        && e.original == "0"
                        && e.frozen == "0"
                        && e.birth == proc_birth(pid)
                })
                .map_or(-1, |e| e.birth)
        } else {
            -1
        };
        (s.token, event != "death" && (s.v1 || s.v2), birth)
    };
    if attempt && exact(user, pkg, pid, token)? {
        return Ok("COVERED".into());
    }
    // No coordinator lock across this socket wait. The owner daemon
    // checks its own active token again, including concurrent release.
    let verdict = send(user, pkg, uid, pid, event, token, owned_birth);
    if verdict != "TARGET" {
        return Ok(verdict.into());
    }
    if attempt {
        if exact(user, pkg, pid, token)? {
            return Ok("COVERED".into());
        }
        return Ok(outcome(send(user, pkg, uid, pid, "refresh", token, -1)));
    }
    let mut state = locked()?;
    if state.poisoned || !primary(&state, user, pkg).is_some_and(|s| s.token == token) {
        return Ok("RESCAN".into());
    }
    let receipt = refresh::run(
        &mut state,
        user,
        pkg,
        &format!("native-leaf-event-{event}"),
        1000,
        pid,
        false,
        -1,
        None,
    )?;
    Ok(
        if is_ok(&receipt, "cgroup-refresh") && owned(&state, user, pkg, pid) {
            "COVERED"
        } else {
            "RESCAN"
        }
        .into(),
    )
}

pub(super) fn run(op: &str, a: &[String]) -> Out {
    let [u, pkg, rest @ ..] = a else {
        return Err(invalid());
    };
    let user: i32 = int(u)?;
    require(user >= 0 && valid_pkg(pkg))?;
    if op == "isOwnedPidFrozen" {
        let [p] = rest else { return Err(invalid()) };
        let state = locked()?;
        return Ok(owned(&state, user, pkg, int(p)?).to_string());
    }
    if let ("observeBackupProcessFast", [uid, pid, event, token]) = (op, rest) {
        require(event == "retire-killed")?;
        return retire_killed(user, pkg, int(uid)?, int(pid)?, int(token)?);
    }
    Err(invalid())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backup_exit_requires_same_owner_and_v2_scope() {
        let mut state = State::default();
        let mut s = Session {
            token: 71, user: 0, pkg: "app.a".into(), owner: "backup_app_scope".into(),
            active: true, native_uid: true, observed_uid: 10187, submitted: true,
            guard: true, v2: true, ..Session::default()
        };
        let observer = Arc::clone(&s.events);
        let valid = |st: &State| backup_owner(st, 0, "app.a", 10187, 71, &observer);
        state.sessions.insert(71, s.clone());
        assert!(valid(&state));
        assert!(!backup_owner(&state, 0, "app.a", 10187, 72, &observer));
        assert!(!backup_owner(&state, 0, "app.a", 10188, 71, &observer));
        assert!(!backup_owner(&state, 0, "app.a", 10187, 71, &Arc::default()));
        state.poisoned = true;
        assert!(!valid(&state));
        state.poisoned = false;
        s.v1 = true;
        state.sessions.insert(71, s.clone());
        assert!(!valid(&state));
        s.v1 = false;
        s.owner = "restore_app_scope".into();
        state.sessions.insert(71, s);
        assert!(!valid(&state));
    }

    #[test]
    fn observer_absence_rejects_live_and_invalid_pid() {
        assert!(!absent(std::process::id() as i32));
        assert!(!absent(-1));
    }
    #[test]
    fn rename_hint_is_bounded_and_birth_specific() {
        let o = Observer::default();
        o.publish(23, 100);
        o.publish(23, 101);
        for _ in 0..40 {
            o.publish(23, 101)
        }
        assert!(o.watch().completed(23, 100));
        assert!(o.watch().completed(23, 101));
        assert!(!o.watch().completed(24, 100));
        for pid in 100..132 {
            o.publish(pid, 101)
        }
        assert!(!o.watch().completed(23, 101));
        o.close_reader();
        o.publish(42, 111);
        assert!(!o.watch().completed(42, 111));
    }
    #[test]
    fn child_rediscovery_is_once_per_birth() {
        let mut w = Watch::default();
        assert!(!w.reserve_child_hint(23, 10));
        w.ready = true;
        w.rename = true;
        assert!(!w.reserve_child_hint(23, 0));
        assert!(w.reserve_child_hint(23, 10));
        assert!(!w.reserve_child_hint(23, 10));
        assert!(w.reserve_child_hint(23, 11));
        w.completed[0] = (23, 12);
        assert!(!w.reserve_child_hint(23, 12));
        w.closed = true;
        assert!(!w.reserve_child_hint(23, 13));
    }
    #[test]
    fn strict_main_hint() {
        assert_eq!(
            parse_rename("CGFREEZER_RENAME_CANDIDATE 21 110123 47", 1),
            Some((RenameHint::Candidate, 21, 110123, 47))
        );
        assert_eq!(
            parse_rename("CGFREEZER_RENAME_CHILD 21 110123 47", 1),
            Some((RenameHint::Child, 21, 110123, 47))
        );
        for tail in [
            "21 110123 0",
            "21 10123 47",
            "21 100100 44",
            "11 110111 +43",
            "32 110032 12 extra",
            "2147483648 110032 99",
        ] {
            assert!(parse_rename(&format!("CGFREEZER_RENAME_PID {tail}"), 1).is_none());
            assert!(parse_rename(&format!("CGFREEZER_RENAME_CHILD {tail}"), 1).is_none())
        }
    }
    #[test]
    fn v1_requires_a_managed_destination() {
        let mut e = Entry {
            user: 0,
            pid: 23,
            uid: 10111,
            birth: 88,
            pkg: "app.a".into(),
            path: "/original/cgroup.procs".into(),
            ..Entry::default()
        };
        assert!(leaf_check(&e).is_none());
        e.managed = "/speedbackup_frozen_23/cgroup.procs".into();
        assert_eq!(
            leaf_check(&e).unwrap(),
            "V1\n23\t10111\t88\tapp.a\t/speedbackup_frozen_23/cgroup.procs\t\t"
        );
        e.path = "/leaf/cgroup.freeze".into();
        assert_eq!(
            leaf_check(&e).unwrap(),
            "V2\n23\t10111\t88\tapp.a\t/leaf/cgroup.freeze\t\t"
        );
    }
}
