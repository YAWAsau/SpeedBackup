// Write-ahead recovery evidence for v2 mutations made by the run-owned daemon.
// This module never infers ownership from a UID-wide scan.
use super::*;
use std::io::{Seek, SeekFrom};
#[path = "../storage/backup_uid_scope.rs"]
pub(super) mod backup_scope;

#[derive(Clone)]
struct Context {
    root: PathBuf,
    owner: i32,
    owner_start: u64,
    daemon: i32,
    daemon_start: u64,
}
thread_local! { static CONTEXT: RefCell<Option<Context>> = const { RefCell::new(None) }; }
thread_local! { static RECOVERY_PENDING:RefCell<Vec<(i32,u64)>> = const { RefCell::new(Vec::new()) }; }
thread_local! { static RECOVERY_PATHS:RefCell<Vec<String>> = const { RefCell::new(Vec::new()) }; }
pub(super) fn queue_release_recovery(paths: Vec<String>) {
    RECOVERY_PATHS.with(|p| p.borrow_mut().extend(paths));
}
pub(super) fn queue_recovery(pid: i32, start: u64) {
    RECOVERY_PENDING.with(|p| p.borrow_mut().push((pid, start)));
}
pub(super) fn recovery_pending() -> bool {
    RECOVERY_PENDING.with(|p| !p.borrow().is_empty())
        || RECOVERY_PATHS.with(|p| !p.borrow().is_empty())
}
pub(super) fn drain_recovery() -> io::Result<()> {
    let paths = RECOVERY_PATHS.with(|p| std::mem::take(&mut *p.borrow_mut()));
    if !paths.is_empty() {
        recover_selected(None, false, Some(&paths))?;
    }
    let pending = RECOVERY_PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
    for pair in pending {
        if pair.1 == 0 {
            return Err(invalid());
        }
        recover(Some(pair), false)?;
    }
    Ok(())
}
struct Watch {
    record: Record,
    events: File,
    check: bool,
    acknowledgement_deadline: Option<Instant>,
    exit_deadline: Option<Instant>,
}
thread_local! { static WATCHES:RefCell<Vec<Watch>> = const { RefCell::new(Vec::new()) }; }
static WATCH_DIRTY: AtomicBool = AtomicBool::new(true);
pub(super) fn dirty() {
    WATCH_DIRTY.store(true, Ordering::Relaxed);
}
pub(super) fn released_watch(path: &str) {
    WATCHES.with(|w| w.borrow_mut().retain(|v| v.record.path != path));
}
thread_local! { static BLOCK_REASON: RefCell<Option<String>> = const { RefCell::new(None) }; }
static BLOCKED: AtomicBool = AtomicBool::new(false);
pub(super) fn blocked() -> bool {
    BLOCKED.load(Ordering::Relaxed)
}
pub(super) fn block(reason: &str) {
    BLOCKED.store(true, Ordering::Relaxed);
    BLOCK_REASON.with(|r| {
        if r.borrow().is_none() {
            *r.borrow_mut() = Some(reason.to_owned());
        }
    });
    retry_block_marker();
}
fn retry_block_marker() {
    if let Some(c) = context() {
        BLOCK_REASON.with(|r| {
            // No lease identity here. Keep dynamic block text in the private
            // marker only, never copy it into the lease failure log.
            let result = evidence_observed(
                &c, r.borrow().as_deref().unwrap_or("blocked"), None, None, false, None,
            );
            match result {
                Ok(Some(ms)) => log_first_taint(None, ms, "blocked", ""),
                Ok(None) => {}
                Err(e) => cgfreezer_stderr(format_args!(
                    "CGFREEZER_TAINT_WRITE_FAILED error={e} blocked=true retry=true"
                )),
            }
        });
    }
}
pub(super) fn external_owner_watch() -> Option<speedbackup_native_rs::ExitEvent> {
    let c = context()?;
    // For the embedded owner, coord_service already watches the host and
    // reaper. A pidfd on the current process would never wake this thread.
    if c.owner == std::process::id() as i32 { return None; }
    speedbackup_native_rs::ExitEvent::open(c.owner)
}

pub(super) fn owner_gone() -> bool {
    context().is_some_and(|c| !mutator_alive(c.owner, c.owner_start))
}

pub(super) fn owner_loss_requires_taint(active_mutators: bool) -> bool {
    if blocked() || active_mutators || backup_scope::active() {
        return true;
    }
    context().is_none_or(|c| idle_owner_has_guard_state(&c.root).unwrap_or(true))
}

fn guard_failure_markers(root: &Path) -> io::Result<bool> {
    for name in [
        ".cgroup_freezer_tainted",
        ".cgroup_attempt_failed",
    ] {
        match fs::symlink_metadata(root.join(name)) {
            Ok(_) => return Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

// This is a retirement gate, never a cleanup permit. The caller keeps
// both the verified journal directory and its writer lock open.
pub(crate) fn retirement_has_leases(
    leases: Option<&File>,
    lock: Option<&File>,
    mut verified_epoch: impl FnMut(&Path, &fs::Metadata) -> io::Result<bool>,
) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    // The caller checks failure markers separately for live and recovered runs.
    let Some(dir) = leases else { return Ok(lock.is_some()) };
    let mut found_lock = false;
    // Check slot contents and names in the same pinned enumeration. Do
    // not allow a second pathname lookup to substitute a vacant slot.
    for item in fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))? {
        let item = item?;
        let m = item.metadata()?;
        if !m.is_file() || m.nlink() != 1 || m.uid() != 0 || m.mode() & 0o077 != 0 {
            return Ok(true);
        }
        let name = item.file_name();
        if name == ".lock" {
            let Some(held) = lock else { return Ok(true) };
            let held = held.metadata()?;
            if found_lock || m.dev() != held.dev() || m.ino() != held.ino() || m.mode() != held.mode() {
                return Ok(true);
            }
            found_lock = true;
        } else if SLOTS.iter().any(|slot| name == *slot) {
            if m.len() != 0 {
                return Ok(true);
            }
        } else if lock.is_none() || !verified_epoch(&item.path(), &m)? {
            return Ok(true);
        }
    }
    Ok(found_lock != lock.is_some())
}

fn idle_owner_has_guard_state(root: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(root.join(".cgroup_integrity_pin")) {
        Ok(_) => return Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    has_leases_or_failure(root)
}

fn has_leases_or_failure(root: &Path) -> io::Result<bool> {
    if guard_failure_markers(root)? {
        return Ok(true);
    }
    let dir = root.join(".cgroup_leases");
    private_dir(&dir)?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if SLOTS.iter().any(|name| entry.file_name() == *name) && entry.metadata()?.len() != 0 {
            return Ok(true);
        }
        if matches!(
            entry.path().extension().and_then(|ext| ext.to_str()),
            Some("lease" | "hold" | "intent")
        ) {
            return Ok(true);
        }
    }
    Ok(false)
}
#[cfg(test)]
#[test]
fn idle_owner_exit_preserves_guard_state() {
    use std::os::unix::fs::DirBuilderExt;
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    if unsafe { geteuid() } != 0 {
        return;
    }
    let root = std::env::temp_dir().join(format!("speedbackup-idle-owner-{}", std::process::id()));
    let journals = root.join(".cgroup_leases");
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    assert!(idle_owner_has_guard_state(&root).is_err());
    fs::DirBuilder::new().mode(0o700).create(&journals).unwrap();
    fs::write(journals.join(".lock"), b"").unwrap();
    assert!(!idle_owner_has_guard_state(&root).unwrap());
    for flag in [
        root.join(".cgroup_integrity_pin"),
        root.join(".cgroup_freezer_tainted"),
        root.join(".cgroup_attempt_failed"),
        journals.join("pending.intent"),
        journals.join("active.hold"),
        journals.join("active.lease"),
    ] {
        fs::write(&flag, b"").unwrap();
        assert!(idle_owner_has_guard_state(&root).unwrap());
        fs::remove_file(&flag).unwrap();
    }
    fs::remove_dir_all(&root).unwrap();
}

pub(super) fn watch_pollfds() -> Vec<DaemonPollFd> {
    WATCHES.with(|w| {
        w.borrow()
            .iter()
            .map(|v| DaemonPollFd {
                fd: v.events.as_raw_fd(),
                events: 2 | 8,
                revents: 0,
            })
            .collect()
    })
}
fn read_events(f: &mut File) -> io::Result<String> {
    f.seek(SeekFrom::Start(0))?;
    let mut s = String::new();
    (&mut *f).take(4096).read_to_string(&mut s)?;
    Ok(s)
}

fn exiting_stat(stat: &str, start: u64) -> bool {
    const PF_EXITING: u64 = 0x00000004;
    let Some((_, fields)) = stat.rsplit_once(") ") else {
        return false;
    };
    let mut fields = fields.split_whitespace();
    let state = fields.next();
    let flags = fields.nth(5).and_then(|field| field.parse::<u64>().ok());
    let birth = fields.nth(12).and_then(|field| field.parse::<u64>().ok());
    birth == Some(start)
        && (matches!(state, Some("Z" | "X" | "x"))
            || flags.is_some_and(|value| value & PF_EXITING != 0))
}

fn exiting_leaf(c: &Context, r: &Record) -> io::Result<bool> {
    if !backup_scope::may_await_leaf_event(c, r) {
        return Ok(false);
    }
    let leaf = Path::new(&r.path).parent().ok_or_else(invalid)?;
    let exiting = || {
        parse_status_uid_c(r.pid) == r.uid
            && cg_v2_dir_for_pid(r.pid).as_deref() == Some(leaf)
            && read_file_c(&format!("/proc/{}/stat", r.pid), 4096)
                .is_some_and(|stat| exiting_stat(&stat, r.start))
    };
    if !exiting() {
        return Ok(false);
    }
    let mut ctrl = File::open(&r.path)?;
    let meta = ctrl.metadata()?;
    let mut requested = String::new();
    ctrl.read_to_string(&mut requested)?;
    if meta.dev() != r.dev
        || meta.ino() != r.ino
        || parse_events_value(&fs::read_to_string(leaf.join("cgroup.events"))?, "frozen") != '0'
        || normalize_freeze(&requested) != '1'
    {
        return Ok(false);
    }
    // Keep the original request and recovery record while the kernel removes
    // this process. An unexpected process in the leaf still needs verification.
    let original_group = fs::read_to_string(leaf.join("cgroup.procs"))?
        .split_whitespace()
        .all(|pid| pid.parse::<i32>() == Ok(r.pid));
    let current = fs::metadata(&r.path)?;
    Ok(original_group && current.dev() == r.dev && current.ino() == r.ino && exiting())
}

// Waiting is not a freeze receipt. Restrict it to cleared, pinned,
// backup-only leaves with no runnable member and no active writer.
fn pending_backup_exit(
    c: &Context, r: &Record, deadline: &mut Option<Instant>, now: Instant,
) -> io::Result<bool> {
    if !backup_scope::may_await_leaf_event(c, r) { return Ok(false); }
    let proc = PathBuf::from(format!("/proc/{}", r.pid));
    let absent = || matches!(fs::symlink_metadata(&proc), Err(e) if e.kind() == io::ErrorKind::NotFound);
    let reaped = absent();
    if !reaped && !matches!(proc_state_char_rs(r.pid), 'Z' | 'X' | 'x') { return Ok(false); }
    if deadline.is_some_and(|until| now >= until) {
        backup_scope::log_restart_boundary(log::Level::Warn,
            format_args!("CGFREEZER_EXIT_TIMEOUT pid={} birth={}", r.pid, r.start));
        return Ok(false);
    }
    let path = Path::new(&r.path);
    let leaf = path.parent().ok_or_else(invalid)?;
    if !leaf.ends_with(format!("uid_{}/pid_{}", r.uid, r.pid)) || !path.ends_with("cgroup.freeze") {
        return Ok(false);
    }
    let members = |name: &str| -> io::Result<String> {
        let mut f = fs::OpenOptions::new().read(true).custom_flags(O_NOFOLLOW_NATIVE)
            .open(leaf.join(name))?;
        let mut text = String::new();
        f.read_to_string(&mut text)?;
        Ok(text)
    };
    let exact = || -> io::Result<bool> {
        let mut ctrl = fs::OpenOptions::new().read(true).custom_flags(O_NOFOLLOW_NATIVE).open(path)?;
        let m = ctrl.metadata()?;
        let mut value = String::new();
        ctrl.read_to_string(&mut value)?;
        if m.dev() != r.dev || m.ino() != r.ino || value.trim() != "0" { return Ok(false); }
        if reaped {
            return Ok(absent() && members("cgroup.threads")?.trim().is_empty()
                && members("cgroup.procs")?.trim().is_empty()
                && parse_events_value(&members("cgroup.events")?, "populated") == '0'
                && absent());
        }
        Ok(same_process(r.pid, r.start) && parse_status_uid_c(r.pid) == r.uid
            && matches!(proc_state_char_rs(r.pid), 'Z' | 'X' | 'x')
            && cg_v2_dir_for_pid(r.pid).as_deref() == Some(leaf))
    };
    if !exact()? { return Ok(false); }
    let dir = c.root.join(".cgroup_leases");
    let _lock = journal_lock(&dir)?;
    if read_record(&dir.join(r.key()))?.text() != r.text() { return Err(invalid()); }
    if !reaped {
        if !members("cgroup.procs")?.split_whitespace()
            .all(|id| id.parse::<i32>() == Ok(r.pid)) {
            return Ok(false);
        }
        let task = PathBuf::from(format!("/proc/{}/task", r.pid));
        let exiting = |tid: i32| {
            tid == r.pid || (tid > 1 && read_proc_start_time(tid).is_some_and(|birth| {
                fs::read_to_string(task.join(tid.to_string()).join("stat"))
                    .is_ok_and(|s| exiting_stat(&s, birth))
            }))
        };
        for entry in fs::read_dir(&task)? {
            let tid = entry?.file_name().to_string_lossy().parse().map_err(|_| invalid())?;
            if !exiting(tid) { return Ok(false); }
        }
        for id in members("cgroup.threads")?.split_whitespace() {
            if !exiting(id.parse().map_err(|_| invalid())?) { return Ok(false); }
        }
    }
    if !exact()? { return Ok(false); }
    if deadline.is_none() {
        let pkg = r.process.split(':').next().ok_or_else(invalid)?;
        backup_scope::note_breach(&c.root, r.uid / 100000, pkg, "leaf_exit_pending")?;
        *deadline = Some(now + Duration::from_secs(1));
        backup_scope::log_restart_boundary(log::Level::Info,
            format_args!("CGFREEZER_EXIT_PENDING pid={} birth={}", r.pid, r.start));
    }
    Ok(true)
}

#[test]
fn exiting_stat_checks_flags_and_task_birth() {
    let sample = |state, flags| {
        format!("22 (space ) name) {state} 1 2 3 4 5 {flags} 7 8 9 10 11 12 13 14 15 16 17 18 321")
    };
    assert!(exiting_stat(&sample("R", 4), 321));
    assert!(!exiting_stat(&sample("R", 0), 321));
    assert!(!exiting_stat(&sample("R", 4), 322));
    assert!(exiting_stat(&sample("Z", 0), 321));
    assert!(!exiting_stat("22 (partial) R 1 2 3", 321));
}

// Kernel poll notifications, not a periodic /proc or Shell scan. Only paths
// which this daemon changed from unfrozen are owned and eligible for refreeze.
pub(super) fn service_watches() -> io::Result<()> {
    let Some(c) = context() else {
        return Ok(());
    };
    if blocked() {
        retry_block_marker();
        return Ok(());
    }
    if WATCH_DIRTY.swap(false, Ordering::Relaxed) {
        let previous = WATCHES.with(|w| std::mem::take(&mut *w.borrow_mut()));
        let mut watches = Vec::new();
        for path in lease_paths(&c.root.join(".cgroup_leases"))? {
            let r = match read_record(&path) {
                Ok(r) => r,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if r.stopping {
                continue;
            }
            if r.daemon != c.daemon || r.daemon_start != c.daemon_start {
                return Err(invalid());
            }
            if watches.iter().any(|v: &Watch| v.record.path == r.path) {
                continue;
            }
            if retire_absent(&c, &r)? {
                continue;
            }
            let opened = (|| -> io::Result<(File, bool)> {
                let path = Path::new(&r.path);
                let m = fs::metadata(path)?;
                if m.dev() != r.dev || m.ino() != r.ino {
                    return Err(invalid());
                }
                let mut events =
                    File::open(path.parent().ok_or_else(invalid)?.join("cgroup.events"))?;
                let text = read_events(&mut events)?;
                Ok((events, parse_events_value(&text, "frozen") != '1'))
            })();
            if let Some((events, check)) = watch_result(&c, &r, "open", opened, None)? {
                let acknowledgement_deadline = previous
                    .iter()
                    .find(|watch| {
                        watch.acknowledgement_deadline.is_some() && watch.record.text() == r.text()
                    })
                    .and_then(|watch| watch.acknowledgement_deadline);
                let exit_deadline = previous.iter()
                    .find(|watch| watch.exit_deadline.is_some() && watch.record.text() == r.text())
                    .and_then(|watch| watch.exit_deadline);
                watches.push(Watch {
                    record: r,
                    events,
                    check,
                    acknowledgement_deadline,
                    exit_deadline,
                });
            }
        }
        WATCHES.with(|w| *w.borrow_mut() = watches);
    }
    WATCHES.with(|list| -> io::Result<()> {
        for watch in list.borrow_mut().iter_mut() {
            let mut checking_live_identity = false;
            let checked = (|| -> io::Result<()> {
                let mut fd = DaemonPollFd {
                    fd: watch.events.as_raw_fd(),
                    events: 2 | 8,
                    revents: 0,
                };
                let ready = unsafe { poll(&mut fd, 1, 0) };
                if ready < 0 {
                    return Err(io::Error::last_os_error());
                }
                let now = Instant::now();
                if !watch.check
                    && ready == 0
                    && watch.exit_deadline.is_none_or(|until| now < until)
                    && watch
                        .acknowledgement_deadline
                        .is_none_or(|until| now < until)
                {
                    return Ok(());
                }
                if retire_absent(&c, &watch.record)? {
                    watch.acknowledgement_deadline = None;
                    return Ok(());
                }
                watch.check = false;
                let text = read_events(&mut watch.events)?;
                // A populated/frozen transition can be emitted before Android
                // reaps the old PID, including when the final snapshot is frozen.
                if backup_scope::retire_exited_backup_leaf(&c, &watch.record)?
                    || parse_events_value(&text, "frozen") == '1'
                {
                    watch.acknowledgement_deadline = None;
                    return Ok(());
                }
                // A killed leader may remain populated while the last threads
                // exit. Do not feed its empty argv to the live refreeze path.
                // Keep the lease and event fd. Only the normal retirement
                // checks above can remove the record, never this deadline.
                if pending_backup_exit(&c, &watch.record, &mut watch.exit_deadline, now)? {
                    return Ok(());
                }
                // An empty cgroup can report frozen=0 while its freeze request is
                // still 1. No task can run there; a later entrant inherits the hold.
                let observed_request = read_file_c(&watch.record.path, 64)
                    .as_deref().map(normalize_freeze);
                if observed_request == Some('1')
                {
                    if parse_events_value(&text, "populated") == '0' {
                        watch.acknowledgement_deadline = None;
                        return Ok(());
                    }
                    if backup_scope::may_await_leaf_event(&c, &watch.record) {
                        if exiting_leaf(&c, &watch.record)? {
                            watch.acknowledgement_deadline = None;
                            return Ok(());
                        }
                        // Keep the journal and the existing acknowledgement timeout.
                        // Never certify coverage while waiting for the kernel event.
                        let until = *watch
                            .acknowledgement_deadline
                            .get_or_insert(now + Duration::from_secs(1));
                        if now < until {
                            return Ok(());
                        }
                    } else if wait_frozen(Path::new(&watch.record.path), '1', 1000).0 {
                        watch.acknowledgement_deadline = None;
                        return Ok(());
                    }
                }
                watch.acknowledgement_deadline = None;
                // Retain only the already-read event in memory until the freeze attempt.
                let observation = format!(
                    "pollRevents={}\nobservedEventsHex={}\nobservedRequest={}\nwatchElapsedUs={}\n",
                    fd.revents, hex(&text), observed_request.unwrap_or('?'), now.elapsed().as_micros()
                );
                let r = &watch.record;
                let pkg = r.process.split(':').next().ok_or_else(invalid)?;
                // Specialization can republish <pre-initialized> after the
                // first freeze. A second thaw can also race the final read.
                // Retry only a cleared request on the exact original leaf.
                checking_live_identity = true;
                let mut last = "identity";
                for delay in [0, 1, 2, 4, 8, 16] {
                    if blocked() || freeze_peer_closed() || now.elapsed() >= Duration::from_secs(1) {
                        break;
                    }
                    if delay != 0 {
                        fd.revents = 0;
                        if unsafe { poll(&mut fd, 1, delay) } < 0 {
                            return Err(io::Error::last_os_error());
                        }
                        if fd.revents & (16 | 32) != 0 {
                            return Err(invalid());
                        }
                        if fd.revents != 0 {
                            let _ = read_events(&mut watch.events)?;
                        }
                    }
                    let m = fs::metadata(&r.path)?;
                    if m.dev() != r.dev
                        || m.ino() != r.ino
                        || !same_process(r.pid, r.start)
                        || parse_status_uid_c(r.pid) != r.uid
                        || cg_v2_dir_for_pid(r.pid).map(|p| p.join("cgroup.freeze"))
                            != Some(PathBuf::from(&r.path))
                    {
                        return Err(invalid());
                    }
                    if delay != 0 && read_file_c(&r.path, 64).as_deref().map(normalize_freeze) != Some('0') {
                        return Err(invalid());
                    }
                    let name = read_cmdline_c(r.pid, 512).ok_or_else(invalid)?;
                    if name == "<pre-initialized>" {
                        last = "specializing";
                        continue;
                    }
                    if name != r.process {
                        return Err(invalid());
                    }
                    let Some(identity) = snapshot_package_target(r.pid, pkg, r.uid / 100000) else {
                        last = "snapshot";
                        continue;
                    };
                    if identity.start_time != r.start || identity.uid != r.uid || identity.process != r.process {
                        return Err(invalid());
                    }
                    checking_live_identity = false;
                    queue_warning(r, Some(&observation));
                    EXPECTED_FREEZE.with(|slot| *slot.borrow_mut() = Some(identity));
                    let rc = cmd_freeze_pid_v2(r.pid, 1000, None, true);
                    EXPECTED_FREEZE.with(|slot| *slot.borrow_mut() = None);
                    if rc == 4 {
                        last = "refreeze_rejected";
                        continue;
                    }
                    if rc != 0 {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("refreeze_rc_{rc}")));
                    }
                    // Never count the ioctl or the control write as frozen.
                    let text = read_events(&mut watch.events)?;
                    if parse_events_value(&text, "frozen") == '1' {
                        return Ok(());
                    }
                    last = "thawed_again";
                }
                Err(io::Error::new(io::ErrorKind::InvalidData, last))
            })();
            watch_result(&c, &watch.record, "service", checked,
                checking_live_identity.then_some(&mut watch.exit_deadline))?;
        }
        Ok(())
    })
}

// kernfs can deactivate cgroup.events (ENODEV) before unlinking
// cgroup.freeze, and userspace reaping can occur in either order. A
// notification is only a reason to repeat the identity checks below.
fn deletion_watch(path: &Path) -> Option<OwnedFd> {
    use speedbackup_native_rs::{
        inotify_add_watch, inotify_init1, IN_CLOEXEC, IN_DELETE_SELF, IN_MOVE_SELF, IN_NONBLOCK,
    };
    let name = CString::new(path.as_os_str().as_bytes()).ok()?;
    let raw = unsafe { inotify_init1(IN_CLOEXEC | IN_NONBLOCK) };
    if raw < 0 {
        return None;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let wd = unsafe { inotify_add_watch(raw, name.as_ptr(), IN_DELETE_SELF | IN_MOVE_SELF) };
    (wd >= 0).then_some(fd)
}

// Android may reap /proc before kernfs removes the old leaf. Never
// open the stale control for writing. A wakeup grants no authority:
// callers must repeat their original process and path checks.
pub(super) fn wait_for_unlink(path: &Path, deadline: Instant) {
    if Instant::now() >= deadline { return; }
    let Some(fd) = deletion_watch(path) else { return; };
    if !path.try_exists().unwrap_or(false) { return; }
    let mut p = DaemonPollFd { fd: fd.as_raw_fd(), events: 1, revents: 0 };
    loop {
        let left = deadline.saturating_duration_since(Instant::now()).as_millis().min(40) as i32;
        if left <= 0 || unsafe { poll(&mut p, 1, left) } >= 0 { break; }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted { break; }
    }
}

#[test]
fn unlink_wait_never_changes_a_surviving_control() {
    let dir = std::env::temp_dir().join(format!("sb-leaf-wait-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("cgroup.freeze");
    fs::write(&path, b"1").unwrap();
    wait_for_unlink(&path, Instant::now() + Duration::from_millis(3));
    assert_eq!(fs::read(&path).unwrap(), b"1");
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(3));
            fs::remove_file(&path).unwrap();
        });
        wait_for_unlink(&path, Instant::now() + Duration::from_millis(40));
    });
    assert!(!path.try_exists().unwrap());
    fs::remove_dir(dir).unwrap();
}

fn reconcile_removal(c: &Context, r: &Record) -> io::Result<bool> {
    let start = Instant::now();
    let limit = Duration::from_millis(20); // pre-existing failure budget
    let path = Path::new(&r.path);
    let mut control = deletion_watch(path);
    let mut group = path.parent().and_then(deletion_watch);
    let mut process = if same_process(r.pid, r.start) {
        speedbackup_native_rs::ExitEvent::open(r.pid)
    } else {
        None
    };
    loop {
        // Also closes the race between the failed read and subscription.
        if retire_absent(c, r)? {
            backup_scope::log_restart_boundary(log::Level::Info, format_args!(
                "CGFREEZER_WATCH_RETIRED pid={} elapsedUs={}",
                r.pid,
                start.elapsed().as_micros()
            ));
            return Ok(true);
        }
        // pidfd readiness can precede the last thread disappearing. Recheck
        // after each notification instead of waiting only for directory removal.
        match backup_scope::retire_exited_backup_leaf(c, r) {
            Ok(true) => return Ok(true),
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let ms = limit.saturating_sub(start.elapsed()).as_millis() as i32;
        let mut fds = [
            control.as_ref().map(AsRawFd::as_raw_fd),
            group.as_ref().map(AsRawFd::as_raw_fd),
            process.as_ref().map(AsRawFd::as_raw_fd),
        ]
        .map(|f| DaemonPollFd {
            fd: f.unwrap_or(-1),
            events: 1,
            revents: 0,
        });
        if ms == 0 || fds.iter().all(|p| p.fd < 0) {
            return Ok(false);
        }
        let rc = unsafe { poll(fds.as_mut_ptr(), fds.len(), ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if rc == 0 {
            // One final check, including an unreaped but empty PID cgroup.
            if retire_absent(c, r)? { return Ok(true); }
            return match backup_scope::retire_exited_backup_leaf(c, r) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => retire_absent(c, r),
                result => result,
            };
        }
        if fds[0].revents != 0 {
            control = None;
        }
        if fds[1].revents != 0 {
            group = None;
        }
        if fds[2].revents != 0 {
            process = None;
        }
    }
}

// A process/cgroup may disappear after the initial liveness check but before
// metadata, event reads or refreeze. Reconcile again at the failure boundary.
// Only a missing original path AND a gone/reused PID may retire the lease;
// permission, identity and live-target failures still stop the run.
fn watch_result<T>(
    c: &Context,
    r: &Record,
    stage: &'static str,
    result: io::Result<T>,
    pending: Option<&mut Option<Instant>>,
) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) => {
            if error.kind() == io::ErrorKind::Interrupted {
                dirty();
                return Ok(None);
            }
            // A cleared restore leaf can still be exiting when refreeze
            // fails. As for worker failure, wait on the exact birth only;
            // pidfd readiness itself never discharges a lease.
            if stage == "service" && error.kind() == io::ErrorKind::InvalidData {
                backup_scope::await_respawn_exit(c, r);
            }
            let mut reconcile_error = None;
            let reconciled = (|| -> io::Result<bool> {
                if retire_absent(c, r)? {
                    return Ok(true);
                }
                if matches!(
                    error.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::NotFound
                ) {
                    match backup_scope::retire_exited_backup_leaf(c, r) {
                        Ok(true) => return Ok(true),
                        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                        _ => {}
                    }
                    if stage == "service" {
                        match exiting_leaf(c, r) {
                            Ok(true) => return Ok(true),
                            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                            _ => {}
                        }
                    }
                }
                const ENODEV: i32 = 19;
                if error.raw_os_error() == Some(ENODEV)
                    || !same_process(r.pid, r.start)
                    || matches!(proc_state_char_rs(r.pid), 'Z' | 'X' | 'x')
                {
                    return reconcile_removal(c, r);
                }
                Ok(false)
            })();
            match reconciled {
                Ok(true) => return Ok(None),
                Ok(false) => {
                    // Death may overtake the identity read or the reconciliation
                    // itself. No mutation or rollback failure may take this path.
                    if error.kind() == io::ErrorKind::InvalidData {
                        if let Some(deadline) = pending {
                            match pending_backup_exit(c, r, deadline, Instant::now()) {
                                Ok(true) => return Ok(None),
                                Ok(false) => {}
                                Err(e) => reconcile_error = Some(e),
                            }
                        }
                    }
                }
                Err(e) => reconcile_error = Some(e),
            }
            let mut observation = format!(
                "watchStage={}\nwatchErrorKind={:?}\nwatchErrno={}\nwatchErrorHex={}\n",
                stage,
                error.kind(),
                error.raw_os_error().unwrap_or(0),
                hex(&error.to_string())
            );
            if let Some(e) = &reconcile_error {
                observation.push_str(&format!(
                    "reconcileErrorKind={:?}\nreconcileErrno={}\nreconcileErrorHex={}\n",
                    e.kind(),
                    e.raw_os_error().unwrap_or(0),
                    hex(&e.to_string())
                ));
            }
            match evidence_observed(c, "watch_failed", Some(r), Some(&observation), false, None) {
                Ok(Some(ms)) => log_first_taint(
                    Some(r), ms, "watch_failed",
                    &watch_log_fields(stage, &error, reconcile_error.as_ref()),
                ),
                Ok(None) => {}
                Err(e) => cgfreezer_stderr(format_args!("CGFREEZER_WATCH_EVIDENCE_FAILED error={e}")),
            }
            Err(reconcile_error.unwrap_or(error))
        }
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid_freezer_lease")
}
pub(super) fn enabled() -> bool {
    context().is_some()
}
fn context() -> Option<Context> {
    CONTEXT.with(|c| c.borrow().clone())
}
pub(super) fn private_dir(p: &Path) -> io::Result<()> {
    let m = fs::symlink_metadata(p)?;
    if !m.is_dir()
        || m.uid() != 0
        || m.mode() & 0o077 != 0
        || !speedbackup_native_rs::host_identity(&p)?
    {
        return Err(invalid());
    }
    Ok(())
}
fn sync_dir(p: &Path) -> io::Result<()> {
    super::timed(|| File::open(p)?.sync_all(), |t, d| t.sync += d)
}
fn lease_paths(dir: &Path) -> io::Result<Vec<PathBuf>> {
    fs::read_dir(dir)?
        .filter_map(|e| match e {
            Ok(e) if e.file_name().to_string_lossy().ends_with(".lease") => Some(Ok(e.path())),
            Ok(_) => None,
            Err(e) => Some(Err(e)),
        })
        .collect()
}
fn journal_lock(dir: &Path) -> io::Result<File> {
    let f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW_NATIVE)
        .open(dir.join(".lock"))?;
    let m = f.metadata()?;
    if !m.is_file() || m.uid() != 0 || m.mode() & 0o077 != 0 || m.nlink() != 1 {
        return Err(invalid());
    }
    if unsafe { flock(f.as_raw_fd(), 2) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(f)
}
fn hex(s: &str) -> String {
    s.as_bytes().iter().map(|b| format!("{b:02x}")).collect()
}
fn unhex(s: &str) -> io::Result<String> {
    if s.len() % 2 != 0 || s.len() > 8192 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let bytes: Result<Vec<u8>, _> = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16))
        .collect();
    String::from_utf8(bytes.map_err(|_| invalid())?).map_err(|_| invalid())
}
#[derive(Clone)]
struct Record {
    pid: i32,
    uid: i32,
    start: u64,
    dev: u64,
    ino: u64,
    owner: i32,
    owner_start: u64,
    daemon: i32,
    daemon_start: u64,
    worker: i32,
    worker_start: u64,
    path: String,
    process: String,
    stopping: bool,
}
impl Record {
    fn text(&self) -> String {
        format!(
            "2\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            self.pid,
            self.uid,
            self.start,
            self.dev,
            self.ino,
            self.owner,
            self.owner_start,
            self.daemon,
            self.daemon_start,
            self.worker,
            self.worker_start,
            hex(&self.path),
            hex(&self.process),
            u8::from(self.stopping)
        )
    }
    fn parse(s: &str) -> io::Result<Self> {
        let a: Vec<_> = s.trim_end_matches('\n').split('\t').collect();
        if !((a.len() == 14 && a[0] == "1")
            || (a.len() == 15 && a[0] == "2" && matches!(a[14], "0" | "1")))
        {
            return Err(invalid());
        }
        let n = |i: usize| a[i].parse::<u64>().map_err(|_| invalid());
        let pid = |i: usize| -> io::Result<i32> {
            i32::try_from(n(i)?)
                .ok()
                .filter(|v| *v > 1)
                .ok_or_else(invalid)
        };
        let r = Self {
            pid: pid(1)?,
            uid: pid(2)?,
            start: n(3)?,
            dev: n(4)?,
            ino: n(5)?,
            owner: pid(6)?,
            owner_start: n(7)?,
            daemon: pid(8)?,
            daemon_start: n(9)?,
            worker: pid(10)?,
            worker_start: n(11)?,
            path: unhex(a[12])?,
            process: unhex(a[13])?,
            stopping: a.len() == 15 && a[14] == "1",
        };
        if r.start == 0
            || r.owner_start == 0
            || r.daemon_start == 0
            || r.worker_start == 0
            || r.uid % 100000 < 10000
            || !r.path.ends_with("/cgroup.freeze")
            || r.process.is_empty()
        {
            return Err(invalid());
        }
        Ok(r)
    }
    fn key(&self) -> String {
        format!(
            "{}-{}-{}-{}.lease",
            self.pid, self.start, self.dev, self.ino
        )
    }
}
fn read_record(p: &Path) -> io::Result<Record> {
    read_record_with_suffix(p, "")
}

fn read_record_with_suffix(p: &Path, suffix: &str) -> io::Result<Record> {
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW_NATIVE)
        .open(p)?;
    let m = f.metadata()?;
    if !m.is_file() || m.uid() != 0 || m.mode() & 0o077 != 0 || m.nlink() != 1 || m.len() > 16384 {
        return Err(invalid());
    }
    let mut s = String::new();
    f.take(16385).read_to_string(&mut s)?;
    let r = Record::parse(&s)?;
    if p.file_name().and_then(|x| x.to_str()) != Some(format!("{}{suffix}", r.key()).as_str()) {
        return Err(invalid());
    }
    Ok(r)
}
fn same_process(pid: i32, start: u64) -> bool {
    read_proc_start_time(pid) == Some(start)
}
fn mutator_alive(pid: i32, start: u64) -> bool {
    same_process(pid, start) && !matches!(proc_state_char_rs(pid), 'Z' | 'X' | 'x')
}
fn retire_absent(c: &Context, r: &Record) -> io::Result<bool> {
    match fs::symlink_metadata(&r.path) {
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let gone = match read_proc_start_time(r.pid) {
        Some(start) => start != r.start || matches!(proc_state_char_rs(r.pid), 'Z' | 'X' | 'x'),
        None => matches!(fs::symlink_metadata(format!("/proc/{}",r.pid)),
            Err(e) if e.kind()==io::ErrorKind::NotFound),
    };
    if !gone {
        return Ok(false);
    }
    let dir = c.root.join(".cgroup_leases");
    let _lock = journal_lock(&dir)?;
    // Never retire a replacement journal or a newly visible control.
    if !matches!(fs::symlink_metadata(&r.path), Err(e) if e.kind()==io::ErrorKind::NotFound) {
        return Ok(false);
    }
    match read_record(&dir.join(r.key())) {
        Ok(existing) if existing.text() != r.text() => return Err(invalid()),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    match fs::remove_file(dir.join(r.key())) {
        Ok(()) => sync_dir(&dir)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    dirty();
    Ok(true)
}

// Linux exposes each task at /proc/<tid>. A fresh task and its kernel
// start time distinguish successive mutations, including after a crash.
fn worker_id()->i32{
    unsafe extern "C" {fn gettid()->i32;}
    unsafe{gettid()}
}
pub(super) fn operation<T:Send>(f:impl FnOnce()->T+Send)->io::Result<(i32,u64,T)>{
    let ctx=context().ok_or_else(invalid)?;
    backup_scope::scoped_task(move||{
        CONTEXT.with(|c| c.replace(Some(ctx)));
        let tid=worker_id();
        let birth=read_proc_start_time(tid).filter(|t|*t>0).ok_or_else(invalid)?;
        Ok((tid,birth,f()))
    })?
}
#[test]
fn worker_identity_is_live_for_entire_ledger_borrow() -> io::Result<()> {
    let owner = std::process::id() as i32;
    let stamp = read_proc_start_time(owner).ok_or_else(invalid)?;
    let prior = CONTEXT.with(|c| c.replace(Some(Context {
        root:std::env::temp_dir(), owner, owner_start:stamp,daemon:owner,daemon_start:stamp,
    })));
    let (tid,birth,(prepare,commit))=operation(||{
        let prepare=worker_id();
        assert!(context().is_some());
        assert_ne!(prepare,owner);
        assert!(read_proc_start_time(prepare).is_some());
        (prepare,worker_id())
    })?;
    CONTEXT.with(|c|c.replace(prior));
    assert_eq!((prepare,commit),(tid,tid));
    assert!(birth>0);
    Ok(())
}

pub(super) fn configure(socket: &str) -> io::Result<()> {
    let Ok(raw) = crate::session_config::inputs().text_speedbackup_freezer_owner_pid() else {
        return Ok(());
    };
    let owner = raw.parse::<i32>().map_err(|_| invalid())?;
    configure_owned(socket,owner)
}
pub(super) fn configure_owned(socket:&str,owner:i32)->io::Result<()> {
    let owner_start = read_proc_start_time(owner).ok_or_else(invalid)?;
    let root = Path::new(socket)
        .parent()
        .ok_or_else(invalid)?
        .to_path_buf();
    private_dir(&root)?;
    let dir = root.join(".cgroup_leases");
    if !dir.exists() {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        sync_dir(&root)?;
    }
    private_dir(&dir)?;
    let daemon = std::process::id() as i32;
    CONTEXT.with(|c| {
        *c.borrow_mut() = Some(Context {
            root,
            owner,
            owner_start,
            daemon,
            daemon_start: read_proc_start_time(daemon).unwrap_or(0),
        })
    });
    // Rebuild the key before either UID or PID recovery enumerates leases.
    settle_slot(&dir)?;
    backup_scope::recover_previous()?;
    recover(None, true)
}

fn intent_matches(target: &KillTarget, r: &Record, dev: u64, ino: u64) -> bool {
    target.pid == r.pid
        && target.uid == r.uid
        && target.start_time == r.start
        && target.process == r.process
        && r.dev == dev
        && r.ino == ino
}

#[test]
fn intent_matches_only_verified_owner_and_control() {
    let target = KillTarget {
        pid: 11,
        uid: 10011,
        start_time: 23,
        process: "com.fixture".into(),
    };
    let mut r = Record {
        pid: 11,
        uid: 10011,
        start: 23,
        dev: 40,
        ino: 41,
        owner: 2,
        owner_start: 2,
        daemon: 3,
        daemon_start: 3,
        worker: 4,
        worker_start: 4,
        path: "/test/cgroup.freeze".into(),
        process: target.process.clone(),
        stopping: false,
    };
    assert!(intent_matches(&target, &r, 40, 41));
    assert!(!intent_matches(&target, &r, 40, 42));
    r.process = "<pre-initialized>".into();
    assert!(!intent_matches(&target, &r, 40, 41));
    r.process = target.process.clone();
    r.start += 1;
    assert!(!intent_matches(&target, &r, 40, 41));
}

// Ok(false) is a pre-mutation identity race. I/O errors stay fatal.
pub(super) fn prepare(pid: i32, uid: i32, path: &Path, pinned: &fs::Metadata) -> io::Result<bool> {
    let Some(c) = context() else {
        return Ok(true);
    };
    if blocked() {
        return Err(invalid());
    }
    if !same_process(c.owner, c.owner_start) {
        return Err(invalid());
    }
    let m = fs::metadata(path)?;
    let worker = worker_id();
    let r = Record {
        pid,
        uid,
        start: read_proc_start_time(pid).ok_or_else(invalid)?,
        dev: m.dev(),
        ino: m.ino(),
        owner: c.owner,
        owner_start: c.owner_start,
        daemon: c.daemon,
        daemon_start: c.daemon_start,
        worker,
        worker_start: read_proc_start_time(worker).ok_or_else(invalid)?,
        path: path.to_str().ok_or_else(invalid)?.to_owned(),
        process: read_cmdline_c(pid, 512).ok_or_else(invalid)?,
        stopping: false,
    };
    // Do not durably record a transient argv as the rollback owner.
    // A rename before this point has not mutated either freezer. Leave
    // any previous lease intact and let the exact event re-admit the PID.
    if !EXPECTED_FREEZE.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|target| intent_matches(target, &r, pinned.dev(), pinned.ino()))
    }) {
        backup_scope::log_restart_boundary(log::Level::Error, format_args!(
            "CGFREEZER_INTENT_REJECTED pid={pid} transient={}",
            r.process == "<pre-initialized>"
        ));
        return Ok(false);
    }
    let dir = c.root.join(".cgroup_leases");
    private_dir(&dir)?;
    let _lock = journal_lock(&dir)?;
    let file = dir.join(r.key());
    match read_record(&file) {
        Ok(old) => {
            if old.stopping {
                return Err(invalid());
            }
            // A verified owned group was thawed externally. This is a warning,
            // but changed identity/ownership remains a hard integrity failure.
            if old.pid != r.pid
                || old.uid != r.uid
                || old.start != r.start
                || old.path != r.path
                || old.dev != r.dev
                || old.ino != r.ino
                || old.process != r.process
                || old.owner != c.owner
                || old.owner_start != c.owner_start
                || old.daemon != c.daemon
                || old.daemon_start != c.daemon_start
            {
                taint(&c, "lease_identity_changed", Some(&old))?;
                return Err(invalid());
            }
            // The same worker keeps its intent while rolling back and
            // rechecking a child fork. Only another worker implies adoption.
            if old.worker == r.worker && old.worker_start == r.worker_start {
                return Ok(true);
            }
            queue_warning(&old, Some("detectionSource=prepare\n"));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if stage_new(&dir, &r)? {
                return Ok(true);
            }
        }
        Err(e) => return Err(e),
    }
    // Invalidate under the same journal lock even on a failed directory
    // sync after rename. A fresh daemon always rebuilds from disk.
    dirty();
    persist_record(&dir, &r, true)?;
    // A watch-triggered refreeze can transfer the journal from the original
    // worker to the event owner. Rebuild before checking the next event,
    // otherwise retire_absent compares the old worker with the new record.
    dirty();
    Ok(true)
}

// Only the original writer can continue a still-unmutated intent.
pub(super) fn same_intent(
    target: &KillTarget,
    path: &Path,
    pinned: &fs::Metadata,
) -> io::Result<bool> {
    let c = context().ok_or_else(invalid)?;
    if blocked() || !same_process(c.owner, c.owner_start) {
        return Ok(false);
    }
    let dir = c.root.join(".cgroup_leases");
    let _lock = journal_lock(&dir)?;
    let key = format!(
        "{}-{}-{}-{}.lease",
        target.pid,
        target.start_time,
        pinned.dev(),
        pinned.ino()
    );
    let r = read_record(&dir.join(&key))?;
    Ok(!r.stopping
        && r.key() == key
        && r.uid == target.uid
        && r.process == target.process
        && Path::new(&r.path) == path
        && r.owner == c.owner
        && r.owner_start == c.owner_start
        && r.daemon == c.daemon
        && r.daemon_start == c.daemon_start
        && r.worker == worker_id()
        && same_process(r.worker, r.worker_start))
}

// A worker can lose a process after journaling its intent and before the
// freezer acknowledges it. Retire only its exact record when no kernel
// freezer request or Binder endpoint from that birth can remain.
pub(super) fn rollback_attempt(
    pid: i32,
    birth: u64,
    path: &Path,
    restore_binder: bool,
) -> io::Result<bool> {
    let Some(c) = context() else { return Ok(false) };
    let dir = c.root.join(".cgroup_leases");
    let worker = worker_id();
    let worker_start = read_proc_start_time(worker).ok_or_else(invalid)?;
    let prefix = format!("{pid}-{birth}-");
    let mut found = None;
    for file in lease_paths(&dir)? {
        if !file
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(&prefix))
        {
            continue;
        }
        let record = read_record(&file)?;
        if Path::new(&record.path) != path
            || record.stopping
            || record.owner != c.owner
            || record.owner_start != c.owner_start
            || record.daemon != c.daemon
            || record.daemon_start != c.daemon_start
            || record.worker != worker
            || record.worker_start != worker_start
        {
            continue;
        }
        if found.replace((file, record)).is_some() {
            return Ok(false);
        }
    }
    let Some((file, record)) = found else {
        return Ok(false);
    };
    retire_unfrozen_attempt(&c, &file, &record, restore_binder)
}

// A reaped worker may have died after the Binder ioctl. Undo it for the
// original live identity as ordinary recovery would, but only retire the
// record without an integrity failure if the kernel leaf is already thawed.
fn retire_unfrozen_attempt(
    c: &Context,
    file: &Path,
    record: &Record,
    restore_binder: bool,
) -> io::Result<bool> {
    let require_exit = !backup_scope::admits_backup_departure(c, record);
    let exited = || backup_scope::departed_startup_target(record)
        || backup_scope::departed_respawn_target(c, record);
    if require_exit && !exited() {
        return Ok(false);
    }
    let dir = c.root.join(".cgroup_leases");
    let _lock = journal_lock(&dir)?;
    let current = match read_record(file) {
        Ok(current) => current,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    if current.text() != record.text() {
        return Ok(false);
    }
    let path = Path::new(&record.path);
    match File::open(path) {
        Ok(mut ctrl) => {
            let meta = ctrl.metadata()?;
            let mut requested = String::new();
            ctrl.read_to_string(&mut requested)?;
            if meta.dev() != record.dev
                || meta.ino() != record.ino
                || normalize_freeze(&requested) != '0'
                || parse_events_value(&fs::read_to_string(events_path_for_freeze(path))?, "frozen")
                    != '0'
            {
                return Ok(false);
            }
            let current = fs::metadata(path)?;
            if current.dev() != record.dev || current.ino() != record.ino {
                return Ok(false);
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let departed = departed_pid(record.pid, Some(record.start));
    // The writer has already undone the pinned request. Check both
    // membership and birth again under the journal lock. This can only
    // return a failed attempt, never a successful freeze receipt.
    if require_exit && (!departed || !exited()) {
        return Ok(false);
    }
    if !departed {
        if read_proc_start_time(record.pid) != Some(record.start)
            || parse_status_uid_c(record.pid) != record.uid
        {
            return Ok(false);
        }
        if restore_binder {
            let binder = binder_freeze_set(record.pid, false, 0);
            if !binder.ok && binder.supported && !matches!(binder.err, EINVAL | 2 | 3) {
                return Ok(false);
            }
        }
    }
    fs::remove_file(file)?;
    sync_dir(&dir)?;
    dirty();
    cgfreezer_stderr(format_args!(
        "CGFREEZER_FREEZE_ATTEMPT_ROLLED_BACK pid={} birth={} departed={departed}",
        record.pid, record.start
    ));
    Ok(true)
}

pub(super) fn owns_frozen_leaf(pid: i32, uid: i32, birth: u64, path: &Path) -> bool {
    let Some(c) = context() else { return false };
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    let file = c.root.join(".cgroup_leases").join(format!(
        "{pid}-{birth}-{}-{}.lease",
        meta.dev(),
        meta.ino()
    ));
    read_record(&file).is_ok_and(|record| {
        record.uid == uid
            && record.path == path.to_string_lossy()
            && !record.stopping
            && record.daemon == c.daemon
            && record.daemon_start == c.daemon_start
            && read_file_c(&record.path, 64).is_some_and(|v| normalize_freeze(&v) == '1')
            && read_file_c(&events_path_for_freeze(path).to_string_lossy(), 256)
                .is_some_and(|events| parse_events_value(&events, "frozen") == '1')
    })
}

// Only undo a mutation recorded by this run. A forked app child can exec
// between the scan and rollback, changing its name without changing its
// PID, birth, UID or cgroup. Match the lease instead of trusting that name.
pub(super) fn rollback_renamed_leaf(
    pid: i32,
    uid: i32,
    birth: u64,
    path: &str,
    pkg: &str,
    timeout: i64,
) -> bool {
    let Some(c) = context() else { return false };
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    let file = c.root.join(".cgroup_leases").join(format!(
        "{pid}-{birth}-{}-{}.lease",
        meta.dev(),
        meta.ino()
    ));
    let Ok(record) = read_record(&file) else {
        return false;
    };
    if record.uid != uid
        || record.path != path
        || record.owner != c.owner
        || record.owner_start != c.owner_start
        || record.daemon != c.daemon
        || record.daemon_start != c.daemon_start
        || !is_package_process_name(&record.process, pkg)
    {
        return false;
    }
    restore_renamed_leaf(&record, timeout).is_ok()
}

fn restore_renamed_leaf(r: &Record, timeout: i64) -> io::Result<()> {
    let path = Path::new(&r.path);
    let group = path.parent().ok_or_else(invalid)?;
    let parent = parent_uid_freeze_candidate(path).ok_or_else(invalid)?;
    if parent
        .parent()
        .and_then(Path::file_name)
        .and_then(|p| p.to_str())
        .and_then(|p| p.strip_prefix("uid_"))
        .and_then(|p| p.parse::<i32>().ok())
        != Some(r.uid)
        || !valid_thaw_control(&r.path, true)
        || backup_scope::owns_parent_path(path)
    {
        return Err(invalid());
    }
    let mut control = fs::OpenOptions::new()
        .write(true)
        .custom_flags(O_NOFOLLOW_NATIVE)
        .open(path)?;
    let meta = control.metadata()?;
    if meta.dev() != r.dev || meta.ino() != r.ino {
        return Err(invalid());
    }
    let mut found = false;
    for member in fs::read_to_string(group.join("cgroup.procs"))?.split_whitespace() {
        let pid = member.parse::<i32>().map_err(|_| invalid())?;
        if parse_status_uid_c(pid) != r.uid {
            return Err(invalid());
        }
        found |= pid == r.pid;
    }
    if !found
        || !same_process(r.pid, r.start)
        || cg_v2_dir_for_pid(r.pid).as_deref() != Some(group)
        || fs::read_dir(group)?.any(|e| {
            e.and_then(|entry| entry.file_type())
                .map_or(true, |t| t.is_dir())
        })
    {
        return Err(invalid());
    }
    begin_release(r.pid, &r.path)?;
    control.write_all(b"0\n")?;
    let inherited = parent_uid_is_frozen(path);
    let (verified, _, _) = wait_frozen(path, '0', if inherited { 0 } else { timeout });
    let meta = fs::metadata(path)?;
    if meta.dev() != r.dev
        || meta.ino() != r.ino
        || !read_file_c(&r.path, 64).is_some_and(|v| normalize_freeze(&v) == '0')
        || (!verified && !parent_uid_is_frozen(path))
    {
        return Err(invalid());
    }
    if same_process(r.pid, r.start) {
        if parse_status_uid_c(r.pid) != r.uid {
            return Err(invalid());
        }
        let binder = binder_freeze_set(r.pid, false, 0);
        if binder.supported && !binder.ok && !matches!(binder.err, EINVAL | 2 | 3) {
            return Err(invalid());
        }
    }
    complete_release(r.pid, &r.path)
}

// A single-use inode for a live kernel leaf. A populated slot is the
// same-boot reaper's recovery record until
// publication. Never truncate it, and never replace an existing keyed lease.
// All transitions are serialized by the existing cross-process journal lock.
const SLOT: &str = ".leaf-slot";
// Preserve the original name for restart across upgrades. Only one
// occupied, unpublished slot is permitted at a time under journal_lock.
const SLOTS: [&str; 4] = [SLOT, ".leaf-slot-1", ".leaf-slot-2", ".leaf-slot-3"];
thread_local! { static SLOT_USED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

fn slot_file(dir: &Path, name: &str) -> io::Result<Option<File>> {
    let f = match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(O_NOFOLLOW_NATIVE | 0o4000)
        .open(dir.join(name))
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let m = f.metadata()?;
    if !m.is_file() || m.uid() != 0 || m.mode() & 0o077 != 0 || m.nlink() != 1 || m.len() > 16384 {
        return Err(invalid());
    }
    Ok(Some(f))
}

fn slot_record(mut file: &File) -> io::Result<Option<Record>> {
    let mut text = String::new();
    file.seek(SeekFrom::Start(0))?;
    file.take(16385).read_to_string(&mut text)?;
    if text.is_empty() {
        return Ok(None);
    }
    let r = Record::parse(&text)?;
    if r.stopping || text != r.text() {
        return Err(invalid());
    }
    Ok(Some(r))
}

// Rebuild the ordinary index before recovery or another mutation. On
// interruption either the slot or the keyed name refers to the synced inode.
fn publish_slot(dir: &Path, name: &str, expected: Option<&Record>) -> io::Result<bool> {
    let Some(file) = slot_file(dir, name)? else {
        return Ok(false);
    };
    let r = match slot_record(&file) {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(false),
        Err(e) if expected.is_none() && e.kind() == io::ErrorKind::InvalidData => {
            // Only quarantine an unpublished, verified private slot while
            // holding the journal lock. Never discard a conflicting valid lease.
            let mut check = &file;
            check.seek(SeekFrom::Start(0))?;
            let mut contents = Vec::new();
            check.take(16385).read_to_end(&mut contents)?;
            if contents.contains(&b'\n') {
                return Err(e); // A full corrupt record is not a known short write.
            }
            let uuid = fs::read_to_string("/proc/sys/kernel/random/uuid")?;
            let bad = dir.join(format!(".incomplete-{}", uuid.trim()));
            fs::rename(dir.join(name), &bad)?;
            super::timed(|| File::open(dir)?.sync_all(), |t, d| t.sync += d)?;
            log::warn!(
                "LEASE_SLOT_INCOMPLETE name={name} evidence={}",
                bad.display()
            );
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    if expected.is_some_and(|v| v.text() != r.text()) {
        return Err(invalid());
    }
    let dest = dir.join(r.key());
    if !matches!(fs::symlink_metadata(&dest), Err(e) if e.kind()==io::ErrorKind::NotFound) {
        return Err(invalid());
    }
    // Only a live, validated new intent can skip the storage barrier.
    // Recovery of an interrupted slot retains its original durability.
    if expected.is_none() {
        file.sync_all()?;
    }
    fs::rename(dir.join(name), dest)?;
    Ok(true)
}

fn refill_slots(dir: &Path, recovery: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut cold = Vec::new();
    for name in SLOTS {
        let file = match slot_file(dir, name)? {
            Some(f) => f,
            None => fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o400)
                .custom_flags(O_NOFOLLOW_NATIVE)
                .open(dir.join(name))?,
        };
        let m = file.metadata()?;
        if m.len() != 0 {
            return Err(invalid());
        }
        if m.mode() & 0o200 == 0 {
            if recovery { file.sync_all()?; }
            cold.push(file);
        }
    }
    // Restart may also have restored a populated slot. Live replenishment
    // creates only empty spares, unusable until chmod under the lock.
    if recovery { sync_dir(dir)?; }
    for file in cold {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn settle_slot(dir: &Path) -> io::Result<()> {
    let _lock = journal_lock(dir)?;
    for row in fs::read_dir(dir)? {
        let row = row?;
        let name = row.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|s| s.strip_prefix(".pending-"))
            .and_then(|s| s.strip_suffix(".tmp"))
        else {
            continue;
        };
        let mut fields = id.split('-');
        let (Some(pid), Some(start)) = (
            fields.next().and_then(|s| s.parse::<i32>().ok()),
            fields.next().and_then(|s| s.parse::<u64>().ok()),
        ) else {
            continue;
        };
        if pid <= 1 || start == 0 || mutator_alive(pid, start) {
            continue;
        }
        let m = row.metadata()?;
        if m.is_file() && m.uid() == 0 && m.nlink() == 1 && m.mode() & 0o077 == 0 {
            let _ = fs::remove_file(row.path());
        }
    }
    for name in SLOTS {
        publish_slot(dir, name, None)?;
    }
    refill_slots(dir, true)
}

fn complete_batch(dir: &Path) -> io::Result<()> {
    let _lock = journal_lock(dir)?;
    // The reaper sees the validated rename under this same lock.
    // No mutation here persists across kernel reboot. STOP is separate.
    if let Some(last) = slot_file(dir, SLOTS[SLOTS.len() - 1])? {
        if last.metadata()?.len() != 0 {
            return Err(invalid());
        }
        return Ok(());
    }
    refill_slots(dir, false)
}

pub(super) fn finish_slot() -> io::Result<()> {
    if !SLOT_USED.with(|used| used.replace(false)) {
        return Ok(());
    }
    let dir = context().ok_or_else(invalid)?.root.join(".cgroup_leases");
    complete_batch(&dir)
}

fn stage_new(dir: &Path, r: &Record) -> io::Result<bool> {
    let mut selected = None;
    for name in SLOTS {
        if let Some(f) = slot_file(dir, name)? {
            selected = Some((name, f));
            break;
        }
    }
    let Some((name, mut file)) = selected else {
        return Ok(false);
    };
    let m = file.metadata()?;
    if m.len() != 0 {
        return Err(invalid());
    }
    if m.mode() & 0o200 == 0 {
        return Ok(false);
    }
    if r.stopping {
        return Err(invalid());
    }
    let text = r.text();
    if text.len() > 16384 || Record::parse(&text)?.text() != text {
        return Err(invalid());
    }

    let started = std::time::Instant::now();
    if let Err(error) = file.write_all(text.as_bytes()) {
        if let Err(cleanup) = file.set_len(0).and_then(|_| super::timed(|| file.sync_all(), |t, d| t.sync += d)) {
            log::warn!("LEASE_SLOT_RESET_FAILED error={cleanup}");
        }
        return Err(error);
    }

    // Publish under the normal key before the barrier so *all*
    // readers, including rollback and the parent, see the same record.
    // A killed worker leaves either the slot or the keyed name. Both
    // paths re-read and validate the entire record under journal_lock.
    if !publish_slot(dir, name, Some(r))? {
        return Err(invalid());
    }
    SLOT_USED.with(|used| used.set(true));
    super::leaf_sample(format_args!(
        "CGFREEZER_JOURNAL_SLOT pid={} publishUs={}",
        r.pid,
        started.elapsed().as_micros()
    ));
    Ok(true)
}

#[cfg(target_os = "android")]
#[test]
#[ignore = "requires a private Android root test directory"]
fn slot_restart_preserves_identity_and_excludes_conflicts() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::current_dir()?.join(format!("slot-test-{}", std::process::id()));
    fs::create_dir(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let r = Record {
        pid: 101,
        uid: 10011,
        start: 23,
        dev: 40,
        ino: 41,
        owner: 13,
        owner_start: 11,
        daemon: 15,
        daemon_start: 12,
        worker: 17,
        worker_start: 14,
        path: "/sys/fs/cgroup/uid_10011/pid_101/cgroup.freeze".into(),
        process: "com.fixture".into(),
        stopping: false,
    };
    let dest = dir.join(r.key());
    let slot = dir.join(SLOT);
    // Simulate interruption before the first directory barrier.
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(&slot)?;
    assert!(!stage_new(&dir, &r)?);
    settle_slot(&dir)?;
    assert!(stage_new(&dir, &r)?);
    assert_eq!(read_record(&dest)?.text(), r.text());
    assert!(!slot.exists());
    // Worker dies after rename but before replenishment.
    settle_slot(&dir)?;
    assert_eq!(read_record(&dest)?.text(), r.text());
    let mut other = r.clone();
    other.worker += 1;
    fs::write(&slot, other.text())?;
    assert!(settle_slot(&dir).is_err());
    assert_eq!(read_record(&dest)?.text(), r.text());
    assert_eq!(fs::read_to_string(&slot)?, other.text());
    fs::remove_file(&dest)?;
    // The persisted name may still be the slot on restart.
    settle_slot(&dir)?;
    assert_eq!(read_record(&dest)?.text(), other.text());
    fs::write(&slot, b"2\t101")?;
    settle_slot(&dir)?;
    assert_eq!(fs::metadata(&slot)?.len(), 0);
    assert_eq!(read_record(&dest)?.text(), other.text());
    let bad = fs::read_dir(&dir)?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with(".incomplete-"))
        .ok_or_else(invalid)?;
    assert_eq!(fs::read(bad.path())?, b"2\t101");
    fs::remove_file(bad.path())?;
    fs::remove_file(&slot)?;
    std::os::unix::fs::symlink(&dest, &slot)?;
    assert!(settle_slot(&dir).is_err());
    fs::remove_file(&slot)?;
    fs::remove_file(&dest)?;
    settle_slot(&dir)?;
    for (index, name) in SLOTS.iter().enumerate() {
        let mut item = r.clone();
        item.ino += index as u64;
        assert!(stage_new(&dir, &item)?);
        assert!(!dir.join(name).exists());
        complete_batch(&dir)?;
        assert_eq!(read_record(&dir.join(item.key()))?.text(), item.text());
        fs::remove_file(dir.join(item.key()))?;
        assert_eq!(slot.exists(), index + 1 == SLOTS.len());
    }
    for name in SLOTS {
        fs::remove_file(dir.join(name))?;
    }
    fs::remove_file(dir.join(".lock"))?;
    fs::remove_dir(dir)?;
    SLOT_USED.with(|used| used.set(false));
    Ok(())
}

fn persist_record(dir: &Path, r: &Record, admission: bool) -> io::Result<()> {
    let text = r.text();
    Record::parse(&text)?;
    let file = dir.join(r.key());
    let tmp = dir.join(format!(
        ".pending-{}-{}-{}",
        r.worker,
        r.worker_start,
        r.key()
    ));
    // Pending names deliberately do not end in .lease; only complete atomic
    // records are visible to recovery. The lock serializes same-scope adoption.
    let tmp = tmp.with_extension(format!(
        "{}.tmp",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW_NATIVE)
        .open(&tmp)?;
    let started = std::time::Instant::now();
    let discard = |_: &io::Error| {
        let _ = fs::remove_file(&tmp);
    };
    f.write_all(text.as_bytes()).inspect_err(discard)?;
    let written = started.elapsed();
    // Re-adoption of a live lease is also a same-boot operation. Never
    // omit a barrier for release or for records written by recovery.
    let live = admission && !r.stopping && context().is_some_and(|c| {
        c.daemon == r.daemon && c.daemon_start == r.daemon_start
            && c.owner == r.owner && c.owner_start == r.owner_start
            && r.worker == worker_id() && same_process(r.worker, r.worker_start)
    });
    if !live {
        super::timed(|| f.sync_all(), |t, d| t.sync += d).inspect_err(discard)?;
    }
    let synced = started.elapsed();
    fs::rename(&tmp, &file).inspect_err(discard)?;
    let renamed = started.elapsed();
    if !live { sync_dir(dir)?; }
    let done = started.elapsed();
    if done.as_millis() >= 4 {
        super::leaf_sample(format_args!(
            "CGFREEZER_JOURNAL pid={} writeUs={} syncUs={} renameUs={} dirUs={}",
            r.pid,
            written.as_micros(),
            (synced - written).as_micros(),
            (renamed - synced).as_micros(),
            (done - renamed).as_micros()
        ));
    }
    Ok(())
}

// A live PID has one exact identity key. Avoid rescanning every other lease
// for each member of a multi-process app. A vanished PID still needs the
// bounded journal scan because its original start time is no longer readable.
fn release_candidates(
    dir: &Path,
    pid: i32,
    start: Option<u64>,
    control: &fs::Metadata,
) -> io::Result<Vec<PathBuf>> {
    if let Some(start) = start {
        let path = dir.join(format!(
            "{}-{}-{}-{}.lease",
            pid,
            start,
            control.dev(),
            control.ino()
        ));
        match fs::symlink_metadata(&path) {
            Ok(_) => Ok(vec![path]),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    } else {
        lease_paths(dir)
    }
}

// Called after a thaw attempt while the mutating worker still excludes the
// parent watcher. On crash, failed-worker recovery runs before any watch reload.
// Other PID records must remain as Binder evidence but stop watching the whole
// shared group as soon as intentional release begins.
fn finish_release(pid: i32, path: &str, remove_own: bool, disarm_group: bool) -> io::Result<()> {
    let Some(c) = context() else {
        return Ok(());
    };
    let dir = c.root.join(".cgroup_leases");
    let _lock = journal_lock(&dir)?;
    let control = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let current_start = read_proc_start_time(pid);
    let candidates = if disarm_group {
        let suffix = format!("-{}-{}.lease", control.dev(), control.ino());
        lease_paths(&dir)?
            .into_iter()
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().ends_with(&suffix))
            })
            .collect()
    } else {
        release_candidates(&dir, pid, current_start, &control)?
    };
    let mut remove = None;
    for file in candidates {
        let mut r = read_record(&file)?;
        if r.path != path || r.dev != control.dev() || r.ino != control.ino() {
            continue;
        }
        let own = r.pid == pid && current_start.map(|s| s == r.start).unwrap_or(true);
        if own && remove_own {
            remove = Some(file);
            continue;
        }
        if disarm_group && !r.stopping {
            r.stopping = true;
            r.worker = worker_id();
            r.worker_start = read_proc_start_time(r.worker).ok_or_else(invalid)?;
            persist_record(&dir, &r, false)?;
        }
    }
    // Commit every remaining Binder record's disarm before dropping ours.
    if let Some(file) = remove {
        fs::remove_file(file)?;
        sync_dir(&dir)?;
    }
    Ok(())
}
// Final session release runs in a different worker. Parent disarm may
// already have marked the record stopping; require the same live owners.
pub(super) fn binder_release_lease(t: &KillTarget, path: &Path) -> io::Result<Option<(File, std::time::Instant)>> {
    let c = context().ok_or_else(invalid)?;
    let dir = c.root.join(".cgroup_leases");
    let _lock = journal_lock(&dir)?;
    let acquired = std::time::Instant::now();
    let m = fs::metadata(path)?;
    let key = format!("{}-{}-{}-{}.lease", t.pid, t.start_time, m.dev(), m.ino());
    let r = read_record(&dir.join(key))?;
    Ok((intent_matches(t, &r, m.dev(), m.ino()) && Path::new(&r.path) == path
        && r.owner == c.owner && r.owner_start == c.owner_start
        && r.daemon == c.daemon && r.daemon_start == c.daemon_start
        && same_process(c.owner, c.owner_start)
        && same_process(t.pid, t.start_time)).then_some((_lock, acquired)))
}

pub(super) fn begin_release(pid: i32, path: &str) -> io::Result<()> {
    finish_release(pid, path, false, true)
}
pub(super) fn complete_release(pid: i32, path: &str) -> io::Result<()> {
    finish_release(pid, path, true, true)
}
pub(super) fn released(pid: i32, path: &str) -> io::Result<()> {
    finish_release(pid, path, true, false)
}

// Match the private marker's field names and errno convention (0 = no
// OS errno). Omit the reconciliation pair if there was no second error.
fn watch_log_fields(stage: &'static str, error: &io::Error, reconcile: Option<&io::Error>) -> String {
    let mut fields = format!(
        " watchStage={stage} watchErrorKind={:?} watchErrno={}",
        error.kind(), error.raw_os_error().unwrap_or(0),
    );
    if let Some(e) = reconcile {
        fields.push_str(&format!(
            " reconcileErrorKind={:?} reconcileErrno={}", e.kind(), e.raw_os_error().unwrap_or(0),
        ));
    }
    fields
}

#[test]
fn watch_log_omits_private_text_and_absent_reconciliation() {
    let denied = io::Error::from_raw_os_error(libc::EACCES);
    let invalid = io::Error::new(io::ErrorKind::InvalidData, "private process and path");
    assert_eq!(watch_log_fields("open", &denied, None),
        " watchStage=open watchErrorKind=PermissionDenied watchErrno=13");
    assert_eq!(watch_log_fields("service", &invalid, Some(&denied)),
        " watchStage=service watchErrorKind=InvalidData watchErrno=0 reconcileErrorKind=PermissionDenied reconcileErrno=13");
}

// The temporary marker may disappear during cleanup. Mirror its first
// failure only, without process names, paths or arbitrary error text.
fn log_first_taint(record: Option<&Record>, ms: u128, reason: &'static str, detail: &str) {
    let identity = record.map_or_else(String::new, |r| format!(
        " targetPid={} targetStart={} worker={} workerStart={}", r.pid, r.start, r.worker, r.worker_start,
    ));
    backup_scope::log_restart_boundary(log::Level::Error, format_args!(
        "CGFREEZER_FIRST_TAINT reason={reason} detectedUnixMs={ms}{identity}{detail}",
    ));
}

fn taint(c: &Context, reason: &'static str, record: Option<&Record>) -> io::Result<()> {
    if let Some(ms) = evidence_observed(c, reason, record, None, false, None)? {
        log_first_taint(record, ms, reason, "");
    }
    Ok(())
}
struct PendingWarning {
    record: Record,
    observation: String,
    detected: u128,
    started: Instant,
}
thread_local! { static PENDING_WARNING:RefCell<Option<PendingWarning>> = const { RefCell::new(None) }; }
fn queue_warning(record: &Record, observation: Option<&str>) {
    PENDING_WARNING.with(|pending| {
        let mut pending = pending.borrow_mut();
        // Watch detection may be followed by prepare() for the same freeze call.
        // Preserve the first event; no file creation, proc snapshot or sync here.
        if pending.is_none() {
            *pending = Some(PendingWarning {
                record: record.clone(),
                observation: observation.unwrap_or("").to_owned(),
                detected: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0),
                started: Instant::now(),
            });
        }
    });
}
pub(super) fn finish_warning(freeze_rc: i32) -> io::Result<()> {
    defer_warning()(freeze_rc)
}
pub(super) fn defer_warning() -> impl FnOnce(i32) -> io::Result<()> {
    let pending = PENDING_WARNING.with(|p| p.borrow_mut().take());
    move |freeze_rc| persist_warning(pending,freeze_rc)
}
fn persist_warning(pending: Option<PendingWarning>,freeze_rc:i32) -> io::Result<()> {
    if let Some(p) = pending {
        let c = context().ok_or_else(invalid)?;
        let pkg = p.record.process.split(':').next().ok_or_else(invalid)?;
        backup_scope::note_breach(&c.root, p.record.uid / 100000, pkg, "unexpected_thaw")?;
        let observation=format!("{}snapshotPhase=after_refreeze_attempt\nrefreezeBeforeDiagnostic=true\nrefreezeResultRc={}\nrefreezeElapsedUs={}\n",p.observation,freeze_rc,p.started.elapsed().as_micros());
        let _ = evidence_observed(
            &c,
            "unexpected_thaw",
            Some(&p.record),
            Some(&observation),
            true,
            Some(p.detected),
        )?;
    }
    Ok(())
}
// Only the creator gets the detection time. A later report cannot claim first cause.
fn evidence_observed(
    c: &Context,
    reason: &str,
    record: Option<&Record>,
    observation: Option<&str>,
    warning: bool,
    detected: Option<u128>,
) -> io::Result<Option<u128>> {
    let unix_ms = detected.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    });
    let observed_uptime = read_file_c("/proc/uptime", 128).unwrap_or_default();
    let p = c.root.join(if warning {
        ".cgroup_freezer_warning"
    } else {
        ".cgroup_freezer_tainted"
    });
    // First writer wins. Never overwrite the original trigger during cleanup.
    // Warning and fatal evidence are separate: a later hard failure must still
    // deny publication even if the first warning already exists.
    let mut f = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW_NATIVE)
        .open(&p)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let m = fs::symlink_metadata(&p)?;
            if !m.is_file() || m.uid() != 0 || m.mode() & 0o077 != 0 || m.nlink() != 1 {
                return Err(invalid());
            }
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    writeln!(
        f,
        "{}\nreason={reason}\nowner={}\ndaemon={}\nwriter={}",
        if warning {
            "native_freezer_warning"
        } else {
            "native_freezer_recovery"
        },
        c.owner,
        c.daemon,
        std::process::id()
    )?;
    if let Some(r) = record {
        writeln!(f,"targetPid={}\ntargetStart={}\nuid={}\nprocessHex={}\ncontrolPathHex={}\nworker={}\nworkerStart={}",
            r.pid,r.start,r.uid,hex(&r.process),hex(&r.path),r.worker,r.worker_start)?;
    }
    // Preserve the pre-v989 durable minimal marker contract. Optional diagnostics
    // must not introduce new errors that can bypass the existing refreeze path.
    super::timed(|| f.sync_all(), |t, d| t.sync += d)?;
    sync_dir(&c.root)?;
    let mut diagnostic = format!(
        "diagnosticVersion=2\ndetectedUnixMs={unix_ms}\nuptimeHex={}\n",
        hex(&observed_uptime)
    );
    if let Some(observation) = observation {
        diagnostic.push_str(observation);
    }
    if let Some(r) = record {
        // Bounded snapshots, not attribution of which process wrote the control.
        let control = read_file_c(&r.path, 64).unwrap_or_default();
        let events = read_file_c(
            &events_path_for_freeze(Path::new(&r.path)).to_string_lossy(),
            4096,
        )
        .unwrap_or_default();
        let current_path = cg_v2_dir_for_pid(r.pid)
            .map(|p| p.join("cgroup.freeze").to_string_lossy().into_owned())
            .unwrap_or_default();
        let same_inode = fs::metadata(&r.path)
            .map(|m| m.dev() == r.dev && m.ino() == r.ino)
            .unwrap_or(false);
        let status = read_file_c(&format!("/proc/{}/status", r.pid), 4096).unwrap_or_default();
        let state = status
            .lines()
            .find(|l| l.starts_with("State:"))
            .unwrap_or("");
        diagnostic.push_str(&format!("snapshotControl={}\nsnapshotEventsHex={}\nsameProcess={}\nsameControlInode={}\ncurrentControlPathHex={}\ncurrentUid={}\nprocStateHex={}\n",
            normalize_freeze(&control),hex(&events),same_process(r.pid,r.start),same_inode,hex(&current_path),parse_status_uid_c(r.pid),hex(state)));
    }
    diagnostic.push_str("diagnosticComplete=1\n");
    append_diagnostic(&mut f, &diagnostic);
    Ok(Some(unix_ms))
}

// The durable failure marker already exists. ENOSPC/EIO on optional detail
// only reduces evidence; the caller must still attempt its normal refreeze.
fn append_diagnostic(f: &mut File, text: &str) {
    if let Err(e) = f.write_all(text.as_bytes()).and_then(|_| super::timed(|| f.sync_all(), |t, d| t.sync += d)) {
        cgfreezer_stderr(format_args!("CGFREEZER_DIAGNOSTIC_WRITE_FAILED error={e} evidenceRetained=true recoveryContinues=true"));
    }
}

// Called only after the selected failed worker has been reaped, or while the
// lifetime daemon lock excludes the previous daemon during startup.
pub(super) fn recover(worker: Option<(i32, u64)>, startup: bool) -> io::Result<()> {
    recover_selected(worker, startup, None)
}
// A scoped join may wake when clear_child_tid fires, before /proc drops
// the TID. Wait only for the exact joined local worker. Never authorize
// recovery from a timer, or retry a mutation.
fn worker_quiescent(tid: i32, joined: bool, mut alive: impl FnMut() -> bool) -> bool {
    if !joined { return !alive(); }
    // pidfd may reject a non-leader TID. ExitEvent also tries a per-task
    // perf notification. Neither source can authorize replay by itself.
    let pauses = [100, 250, 500, 1000, 2000].map(Duration::from_micros);
    recheck_exit(tid, &pauses, || !alive())
}

#[test]
fn recovery_requires_observed_worker_exit() {
    let mut live = [true,true,false].into_iter();
    assert!(worker_quiescent(-1, true, || live.next().unwrap()));
    assert!(!worker_quiescent(-1, false, || true));
    assert!(!worker_quiescent(-1, true, || true));
    let tid = std::process::id() as i32;
    let mut after_arm = [true, false].into_iter();
    assert!(worker_quiescent(tid, true, || after_arm.next().unwrap()));
    assert!(!worker_quiescent(tid, true, || true));
}

fn recover_selected(
    worker: Option<(i32, u64)>,
    startup: bool,
    paths: Option<&[String]>,
) -> io::Result<()> {
    let Some(c) = context() else {
        return Ok(());
    };
    let dir = c.root.join(".cgroup_leases");
    private_dir(&dir)?;
    // Freeze the recovery set before complete_release can rewrite sibling
    // records. A shared group must restore every owned Binder endpoint.
    let mut records = Vec::new();
    for p in lease_paths(&dir)? {
        match read_record(&p) {
            Ok(r) => records.push((p, r)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    let selected: Vec<_> = records
        .iter()
        .filter(|(_, r)| {
            paths.is_none_or(|p| p.contains(&r.path))
                && worker.is_none_or(|(pid, start)| {
                    r.worker == pid
                        && r.worker_start == start
                        && r.daemon == c.daemon
                        && r.daemon_start == c.daemon_start
                })
        })
        .map(|(_, r)| (r.path.clone(), r.dev, r.ino))
        .collect();
    for (p, r) in records {
        if !selected
            .iter()
            .any(|(path, dev, ino)| *path == r.path && *dev == r.dev && *ino == r.ino)
        {
            continue;
        }
        if startup && mutator_alive(r.daemon, r.daemon_start) {
            return Err(invalid());
        }
        let own_parent_recovery = !startup
            && worker.is_none()
            && r.worker == c.daemon
            && r.worker_start == c.daemon_start;
        let joined = !startup && worker == Some((r.worker, r.worker_start))
            && r.worker != worker_id() && local_core::installed();
        if !own_parent_recovery && !worker_quiescent(r.worker, joined, || mutator_alive(r.worker, r.worker_start)) {
            return Err(invalid());
        }
        // A failed worker may leave only Binder state for the original
        // identity. Resolve it without tainting only in the inactive read/write
        // scope and only if the original kernel leaf is already thawed.
        if !startup && worker == Some((r.worker, r.worker_start)) {
            backup_scope::await_respawn_exit(&c, &r);
            match retire_unfrozen_attempt(&c, &p, &r, true) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENODEV)) => {
                    // kernfs can unlink the control between open and read.
                    // Only an independently proven departure permits retirement.
                    if (backup_scope::admits_backup_departure(&c, &r)
                        || backup_scope::departed_respawn_target(&c, &r))
                        && departed_pid(r.pid, Some(r.start)) && retire_absent(&c, &r)?
                    { continue; }
                    return Err(e);
                }
                Err(e) => return Err(e),
            }
        }
        // Invalidate output before recovery can allow the source to run.
        taint(
            &c,
            if startup {
                "startup_recovery"
            } else {
                "worker_recovery"
            },
            Some(&r),
        )?;
        let path = Path::new(&r.path);
        let exists = same_process(r.pid, r.start);
        if exists && parse_status_uid_c(r.pid) != r.uid {
            return Err(invalid());
        }
        if exists
            && read_cmdline_c(r.pid, 512).as_deref() != Some(r.process.as_str())
            && fs::symlink_metadata(path).is_ok()
        {
            restore_renamed_leaf(&r, 1500)?;
            continue;
        }
        let m = match fs::metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if exists {
                    let b = binder_freeze_set(r.pid, false, 0);
                    if b.supported && !b.ok && !matches!(b.err, EINVAL | 2 | 3) {
                        return Err(invalid());
                    }
                }
                fs::remove_file(&p)?;
                sync_dir(&dir)?;
                continue;
            }
            Err(e) => return Err(e),
        };
        if m.dev() != r.dev || m.ino() != r.ino || !valid_thaw_control(&r.path, true) {
            return Err(invalid());
        }
        let group = path.parent().ok_or_else(invalid)?;
        let members = fs::read_to_string(group.join("cgroup.procs"))?;
        let pkg = r.process.split(':').next().ok_or_else(invalid)?;
        for member in members.split_whitespace() {
            let pid = member.parse::<i32>().map_err(|_| invalid())?;
            if parse_status_uid_c(pid) != r.uid
                || !is_package_process_name(&read_cmdline_c(pid, 512).unwrap_or_default(), pkg)
            {
                return Err(invalid());
            }
        }
        if fs::read_dir(group)?.any(|e| {
            e.and_then(|x| x.file_type())
                .map(|t| t.is_dir())
                .unwrap_or(true)
        }) {
            return Err(invalid());
        }
        if cmd_thaw_path_internal(r.pid, &r.path, '0', 1500, exists) != 0 {
            return Err(invalid());
        }
        // The normal thaw path also removes this record when the PID survives.
        if p.exists() {
            fs::remove_file(p)?;
            sync_dir(&dir)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "android")]
#[test]
#[ignore = "requires a private Android root test directory"]
fn removed_control_reconciles_only_departed_original() -> io::Result<()> {
    let root = std::env::current_dir()?.join(format!("fixture-{}", std::process::id()));
    fs::create_dir(&root)?;
    let dir = root.join(".cgroup_leases");
    fs::create_dir(&dir)?;
    let c = Context {
        root: root.clone(),
        owner: 13,
        owner_start: 11,
        daemon: 15,
        daemon_start: 12,
    };
    let control = root.join("cgroup.freeze");
    let mut record = Record {
        pid: i32::MAX,
        uid: 10011,
        start: 23,
        dev: 40,
        ino: 41,
        owner: 13,
        owner_start: 11,
        daemon: 15,
        daemon_start: 12,
        worker: 17,
        worker_start: 14,
        path: control.to_str().unwrap().to_string(),
        process: "com.fixture".into(),
        stopping: false,
    };
    fs::write(&control, b"1")?;
    persist_record(&dir, &record, false)?;
    let watch = deletion_watch(&control).unwrap();
    assert!(!retire_absent(&c, &record)?);
    fs::remove_file(&control)?;
    let mut notification = DaemonPollFd {
        fd: watch.as_raw_fd(),
        events: 1,
        revents: 0,
    };
    assert_eq!(unsafe { poll(&mut notification, 1, 1000) }, 1);
    assert_ne!(notification.revents & 1, 0);
    // Replacement control or changed lease must not be deleted.
    fs::write(&control, b"0")?;
    assert!(!retire_absent(&c, &record)?);
    fs::remove_file(&control)?;
    record.worker_start += 1;
    assert!(retire_absent(&c, &record).is_err());
    assert!(dir.join(record.key()).exists());
    record.worker_start -= 1;
    assert!(watch_result::<()>(
        &c,
        &record,
        "service",
        Err(io::Error::from_raw_os_error(19)),
        None,
    )?
    .is_none());
    assert!(!dir.join(record.key()).exists());
    record.pid = std::process::id() as i32;
    record.start = read_proc_start_time(record.pid).unwrap();
    assert!(!retire_absent(&c, &record)?);

    // A live birth and a real watch error must fail closed. A later recovery
    // attempt must neither replace the first evidence nor claim a new cause.
    let failure = watch_result::<()>(&c, &record, "open",
        Err(io::Error::from_raw_os_error(libc::EACCES)), None).unwrap_err();
    assert_eq!(failure.raw_os_error(), Some(libc::EACCES));
    let marker = root.join(".cgroup_freezer_tainted");
    let original = fs::read_to_string(&marker)?;
    assert!(original.contains("\nreason=watch_failed\n"));
    assert!(original.lines().any(|line| line == "watchStage=open"));
    assert!(original.lines().any(|line| line == "watchErrorKind=PermissionDenied"));
    assert!(original.ends_with("diagnosticComplete=1\n"));
    taint(&c, "worker_recovery", Some(&record))?;
    assert_eq!(evidence_observed(&c, "startup_recovery", Some(&record), None, false, None)?, None);
    assert_eq!(fs::read_to_string(&marker)?, original);
    fs::remove_file(&marker)?;

    // Separate incident. Keep the dynamic reason private. The Android
    // --nocapture check also validates the emitted line and its count.
    let old_context = CONTEXT.with(|slot| slot.replace(Some(c.clone())));
    let old_reason = BLOCK_REASON.with(|slot| slot.replace(Some("private_fixture_reason".into())));
    retry_block_marker();
    retry_block_marker();
    BLOCK_REASON.with(|slot| slot.replace(old_reason));
    CONTEXT.with(|slot| slot.replace(old_context));
    assert!(fs::read_to_string(&marker)?.contains("\nreason=private_fixture_reason\n"));
    fs::remove_file(marker)?;
    fs::remove_file(dir.join(".lock"))?;
    fs::remove_dir(dir)?;
    fs::remove_dir(root)
}
