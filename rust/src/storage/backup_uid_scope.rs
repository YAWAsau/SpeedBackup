//! Backup scopes belong to the daemon, not an archive worker or the APK.
//! A UID hold has its own crash guardian; the on-disk record is committed
//! before writing the kernel control and names the exact cgroup inode.
use super::*;
use std::collections::{HashMap, HashSet};
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

#[path = "backup_v1_window.rs"]
mod v1_window;
#[path = "backup_leaf_guard.rs"]
mod leaf_guard;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Lease {
    // A late guardian must never match a new hold on the very same inode.
    incarnation: u64,
    user: i32,
    uid: i32,
    token: i32,
    pkg: String,
    daemon: i32,
    daemon_start: u64,
    owner: i32,
    owner_start: u64,
    dev: u64,
    ino: u64,
    boot: String,
    layout: &'static str,
}

fn app_uid(user: i32, uid: i32) -> bool {
    user >= 0 && uid / 100000 == user && (10000..=19999).contains(&(uid % 100000))
}
fn uid_path(layout: &str, uid: i32) -> PathBuf {
    let base = Path::new("/sys/fs/cgroup");
    let parent = if layout == "root" {
        base.to_owned()
    } else {
        base.join(layout)
    };
    parent.join(format!("uid_{uid}"))
}
fn valid_package(pkg: &str) -> bool {
    is_valid_pkg_name(pkg) && pkg.split('.').all(|component| !component.is_empty())
}
fn valid_nonce(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 64
        && n.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}
fn boot_id() -> io::Result<String> {
    let text = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let id = text.trim();
    if id.len() != 36 || !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return Err(invalid());
    }
    Ok(id.to_owned())
}
impl Lease {
    fn path(&self) -> PathBuf {
        uid_path(self.layout, self.uid)
    }
    fn journal(&self, root: &Path) -> PathBuf {
        root.join(format!(".cgroup_leases/uid-{}.hold", self.uid))
    }
    fn intent(&self, root: &Path) -> PathBuf {
        root.join(format!(
            ".cgroup_leases/uid-{}-{}-{}.intent",
            self.uid, self.daemon, self.token
        ))
    }
    fn encode(&self) -> String {
        format!(
            "3 {} {} {} {} {} {} {} {} {} {} {} {} {}\n",
            self.incarnation,
            self.user,
            self.uid,
            self.token,
            self.pkg,
            self.daemon,
            self.daemon_start,
            self.owner,
            self.owner_start,
            self.dev,
            self.ino,
            self.boot,
            self.layout
        )
    }
    fn decode(text: &str) -> io::Result<Self> {
        let a: Vec<_> = text.split_whitespace().collect();
        let mut incarnation = 0;
        let (layout, fields) = match a.as_slice() {
            ["3", seq, fields @ .., name] => {
                incarnation = seq.parse::<u64>().map_err(|_| invalid())?;
                if incarnation == 0 { return Err(invalid()); }
                let name = match *name {
                    "apps" => "apps", "root" => "root", "app" => "app",
                    _ => return Err(invalid()),
                };
                (name, fields)
            }
            ["1", fields @ ..] => ("apps", fields),
            ["2", fields @ .., "apps"] => ("apps", fields),
            ["2", fields @ .., "root"] => ("root", fields),
            ["2", fields @ .., "app"] => ("app", fields),
            _ => return Err(invalid()),
        };
        let [user, uid, token, pkg, daemon, ds, owner, os, dev, ino, boot] = fields else {
            return Err(invalid());
        };
        let i = |s: &str| s.parse::<i32>().map_err(|_| invalid());
        let n = |s: &str| s.parse::<u64>().map_err(|_| invalid());
        let out = Self {
            incarnation,
            layout,
            user: i(user)?,
            uid: i(uid)?,
            token: i(token)?,
            pkg: pkg.to_string(),
            daemon: i(daemon)?,
            daemon_start: n(ds)?,
            owner: i(owner)?,
            owner_start: n(os)?,
            dev: n(dev)?,
            ino: n(ino)?,
            boot: boot.to_string(),
        };
        if !app_uid(out.user, out.uid)
            || !valid_package(&out.pkg)
            || out.token < 0
            || out.daemon < 2
            || out.owner < 2
            || out.daemon_start == 0
            || out.owner_start == 0
            || out.ino == 0
            || boot.len() != 36
            || !boot.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        {
            return Err(invalid());
        }
        Ok(out)
    }
    fn current(&self, root: &Path) -> io::Result<Option<Self>> {
        match read_lease(&self.journal(root)) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn persist(&self, root: &Path) -> io::Result<()> {
        let dst = self.intent(root);
        let dir = dst.parent().ok_or_else(invalid)?;
        let _lock = journal_lock(dir)?;
        if self.current(root)?.is_some() {
            return Err(invalid());
        }
        let tmp = dir.join(format!(
            ".uid-{}-{}-{}-{}.tmp",
            self.uid, self.daemon, self.daemon_start, self.token
        ));
        let tmp = tmp.with_extension(format!(
            "{}-{}.tmp",
            std::process::id(),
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
        // Only a current v3 kernel hold is volatile. Keep older records
        // and all release/recovery transitions on their original barriers.
        let live = self.incarnation != 0 && boot_id().is_ok_and(|boot| boot == self.boot);
        let result = f
            .write_all(self.encode().as_bytes())
            .and_then(|_| if live { Ok(()) } else { f.sync_all() })
            .and_then(|_| fs::rename(&tmp, &dst));
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result?;
        if live { return Ok(()); }
        if let Err(error) = sync_dir(dir) {
            // The caller still owns the journal lock. No mutation or guardian exists yet.
            if let Err(cleanup) = fs::remove_file(&dst) {
                log::warn!("INTENT_ROLLBACK_FAILED error={cleanup}");
            }
            return Err(error);
        }
        Ok(())
    }
    fn same_inode(&self, f: &File) -> io::Result<bool> {
        let m = f.metadata()?;
        Ok(m.dev() == self.dev && m.ino() == self.ino)
    }
}
fn read_lease(path: &Path) -> io::Result<Lease> {
    let mut f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW_NATIVE)
        .open(path)?;
    let m = f.metadata()?;
    if !m.is_file() || m.uid() != 0 || m.nlink() != 1 || m.mode() & 0o077 != 0 || m.len() > 1024 {
        return Err(invalid());
    }
    let mut text = String::new();
    f.read_to_string(&mut text)?;
    let r = Lease::decode(&text)?;
    if path.file_name() != r.journal(Path::new("/")).file_name()
        && path.file_name() != r.intent(Path::new("/")).file_name()
    {
        return Err(invalid());
    }
    Ok(r)
}
fn retire_quiet_nonce(active: &mut Option<String>, phase: &str, nonce: &str) -> bool {
    if phase != "quiet-end" || active.as_deref() != Some(nonce) {
        return false;
    }
    *active = None;
    true
}

#[test]
fn quiet_cancel_only_retires_its_own_window() {
    let mut active = Some(String::from("a"));
    assert!(!retire_quiet_nonce(&mut active, "quiet-check", "a"));
    assert!(!retire_quiet_nonce(&mut active, "quiet-end", "b"));
    assert!(retire_quiet_nonce(&mut active, "quiet-end", "a"));
    assert!(active.is_none());
    assert!(!retire_quiet_nonce(&mut active, "quiet-end", "a"));
}

fn control(group: &Path) -> io::Result<File> {
    if group.canonicalize()? != group {
        return Err(invalid());
    }
    let path = group.join("cgroup.freeze");
    if !valid_thaw_control(path.to_str().ok_or_else(invalid)?, true) {
        return Err(invalid());
    }
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(O_NOFOLLOW_NATIVE)
        .open(path)
}
fn bit(f: &File) -> io::Result<u8> {
    let mut b = [0u8; 16];
    let n = f.read_at(&mut b, 0)?;
    match &b[..n] {
        b"0" | b"0\n" => Ok(0),
        b"1" | b"1\n" => Ok(1),
        _ => Err(invalid()),
    }
}
fn set_bit(f: &File, value: u8) -> io::Result<()> {
    let text = if value == 1 { b"1\n" } else { b"0\n" };
    if f.write_at(text, 0)? != text.len() || bit(f)? != value {
        return Err(invalid());
    }
    Ok(())
}
fn release(root: &Path, lease: &Lease, pinned: Option<&File>) -> io::Result<()> {
    release_inner(root, lease, pinned, false)
}

fn release_inner(
    root: &Path,
    lease: &Lease,
    pinned: Option<&File>,
    normal_end: bool,
) -> io::Result<()> {
    let dir = root.join(".cgroup_leases");
    let _lock = journal_lock(&dir)?;
    if lease.current(root)?.as_ref() != Some(lease) {
        return Ok(());
    }
    // A failed child release must never strand all other siblings.
    let cleanup = leaf_guard::clear(root, lease);
    if let Err(e) = &cleanup {
        log_restart_boundary(log::Level::Warn, format_args!("CGFREEZER_PID_RELEASE_PENDING uid={} kind={:?}", lease.uid, e.kind()));
    }
    if boot_id()? == lease.boot {
        match control(&lease.path()) {
            Ok(current) => {
                // If the original group was removed and recreated, only the
                // replacement survives and it must never receive a thaw.
                if lease.same_inode(&current)? {
                    let f = pinned.unwrap_or(&current);
                    if !lease.same_inode(f)? {
                        return Err(invalid());
                    }
                    if bit(f)? != 0 {
                        set_bit(f, 0)?;
                        if normal_end {
                            // Single-threaded daemon dispatch excludes leaf event
                            // handling here. Only a successful write to our exact
                            // parent disarms leaf watches; failed writes leave them armed.
                            disarm_released_descendants(&dir, lease)?;
                        }
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && !lease.path().exists() => {}
            Err(e) => return Err(e),
        }
    }
    cleanup?;
    fs::remove_file(lease.journal(root))?;
    sync_dir(&dir)
}

fn owns_descendant(lease: &Lease, record: &Record) -> bool {
    let group = lease.path();
    record.uid == lease.uid
        && record.owner == lease.owner
        && record.owner_start == lease.owner_start
        && record.daemon == lease.daemon
        && record.daemon_start == lease.daemon_start
        && record.process.split(':').next() == Some(lease.pkg.as_str())
        && Path::new(&record.path)
            .parent()
            .is_some_and(|leaf| leaf != group && leaf.starts_with(&group))
}

fn has_only_departed_thread(threads: &str, pid: i32) -> bool {
    threads
        .split_whitespace()
        .all(|tid| tid.parse::<i32>() == Ok(pid))
}

fn departed_leaf_process(record: &Record) -> bool {
    matches!(proc_state_char_rs(record.pid), 'Z' | 'X' | 'x')
        && parse_status_uid_c(record.pid) == record.uid
        && same_process(record.pid, record.start)
}

fn only_departed_leaf_thread(record: &Record, leaf: &Path) -> io::Result<bool> {
    if !has_only_departed_thread(
        &fs::read_to_string(leaf.join("cgroup.threads"))?,
        record.pid,
    ) {
        return Ok(false);
    }
    for entry in fs::read_dir(format!("/proc/{}/task", record.pid))? {
        if entry?
            .file_name()
            .to_str()
            .and_then(|tid| tid.parse::<i32>().ok())
            != Some(record.pid)
        {
            return Ok(false);
        }
    }
    Ok(departed_leaf_process(record) && cg_v2_dir_for_pid(record.pid).as_deref() == Some(leaf))
}

// An initial package scan has no active UID scope yet. This is
// exclusively for abandoning an uncommitted attempt by its live writer.
// A zombie leader alone does not prove thread-group exit.
pub(super) fn departed_startup_target(record: &Record) -> bool {
    if active()
        || record.stopping
        || record.worker != worker_id()
        || !same_process(record.worker, record.worker_start)
    {
        return false;
    }
    departed_leaf_target(record)
}

// A respawn watch is not permission to retire a live target or a writer.
// Require the exact session, independent evidence of death and an empty
// or departed leaf. The caller rechecks under the journal lock.
fn idle_respawn_scope(c: &Context, record: &Record) -> bool {
    record.owner == c.owner && record.owner_start == c.owner_start
        && record.daemon == c.daemon && record.daemon_start == c.daemon_start
        && SCOPES.with(|pool| pool.try_borrow().is_ok_and(|ledger| {
            ledger.active.iter().any(|s| s.respawn_guard && s.exclusive
                && !s.promoted_writer && s.quiet_nonce.is_none()
                && s.uid == record.uid && s.user == record.uid / 100000
                && record.process.split(':').next() == Some(s.pkg.as_str())
                && s.attempts.is_empty() && s.write_attempt.is_none() && s.write_worker.is_none())
        }))
}

pub(super) fn departed_respawn_target(c: &Context, record: &Record) -> bool {
    idle_respawn_scope(c, record) && departed_leaf_target(record)
}

// During force-stop Android may clear the leaf just before the last
// thread exits. Wait outside the journal lock, only on worker failure.
// No readiness result authorizes retirement. The caller must start
// the full scope, process, leaf and journal validation from scratch.
pub(super) fn await_respawn_exit(c: &Context, r: &Record) {
    if !idle_respawn_scope(c, r) { return; }
    let path = Path::new(&r.path);
    if !path.ends_with(format!("uid_{}/pid_{}/cgroup.freeze", r.uid, r.pid)) { return; }
    if matches!(fs::symlink_metadata(format!("/proc/{}", r.pid)),
        Err(e) if e.kind() == io::ErrorKind::NotFound)
    {
        super::cgroup_lease::wait_for_unlink(path, Instant::now() + Duration::from_millis(40));
        return;
    }
    let deadline = Instant::now() + Duration::from_millis(40);
    let Ok(exit) = identity_fd(r.pid, r.start) else { return; };
    let remaining_ms = || deadline.saturating_duration_since(Instant::now()).as_millis() as i32;
    let Ok(mut ctrl) = File::open(path) else {
        if matches!(fs::symlink_metadata(path), Err(e) if e.kind()==io::ErrorKind::NotFound) {
            let _ = pidfd_exited(&exit, remaining_ms());
        }
        return;
    };
    let Ok(meta) = ctrl.metadata() else { return; };
    let mut state = String::new();
    if meta.dev() == r.dev && meta.ino() == r.ino
        && ctrl.read_to_string(&mut state).is_ok() && normalize_freeze(&state) == '0'
    {
        let _ = pidfd_exited(&exit, remaining_ms());
        if matches!(fs::symlink_metadata(format!("/proc/{}", r.pid)),
            Err(e) if e.kind()==io::ErrorKind::NotFound) {
            super::cgroup_lease::wait_for_unlink(path, deadline);
        }
    }
}

fn departed_leaf_target(record: &Record) -> bool {
    let path = Path::new(&record.path);
    let Some(leaf) = path.parent() else {
        return false;
    };
    if !leaf.ends_with(format!("uid_{}/pid_{}", record.uid, record.pid))
        || !path.ends_with("cgroup.freeze")
    {
        return false;
    }
    if departed_leaf_process(record) && only_departed_leaf_thread(record, leaf).unwrap_or(false) {
        return true;
    }
    // Android may unlink the leaf before it reaps the zombie or
    // reap the leader before removing an already empty leaf. Verify
    // the two independent lifetimes, including the last thread.
    let absent = |p: &Path| matches!(fs::metadata(p), Err(e) if e.kind()==io::ErrorKind::NotFound);
    let proc = PathBuf::from(format!("/proc/{}", record.pid));
    if absent(&proc) {
        // The caller also requires the pinned inode to be thawed under
        // the journal lock. Never cover a replacement or a populated leaf.
        return (absent(leaf)
            || (fs::read_to_string(leaf.join("cgroup.threads"))
                .is_ok_and(|t| t.trim().is_empty())
                && fs::read_to_string(leaf.join("cgroup.events"))
                    .is_ok_and(|e| parse_events_value(&e, "populated") == '0')))
            && absent(&proc);
    }
    if !absent(leaf) || !departed_leaf_process(record) {
        return false;
    }
    let raw = unsafe { syscall(SYS_PIDFD_OPEN, record.pid as c_ulong, 0u64) };
    if raw < 0 {
        return false;
    }
    let fd = unsafe { File::from_raw_fd(raw as c_int) };
    pidfd_exited(&fd, 0).unwrap_or(false)
        && departed_pid(record.pid, Some(record.start))
        && departed_leaf_process(record)
        && absent(leaf)
}

pub(super) fn may_await_leaf_event(c: &Context, record: &Record) -> bool {
    !record.stopping && admits_backup_departure(c, record)
}

pub(super) fn admits_backup_departure(c: &Context, record: &Record) -> bool {
    record.owner == c.owner
        && record.owner_start == c.owner_start
        && record.daemon == c.daemon
        && record.daemon_start == c.daemon_start
        && SCOPES.with(|pool| {
            pool.try_borrow().is_ok_and(|pool| {
                pool.active.iter().any(|scope| {
                    scope.backup_only
                        && scope.exclusive
                        && scope.uid == record.uid
                        && record.process.split(':').next() == Some(scope.pkg.as_str())
                        && scope.attempts.is_empty()
                        && scope.write_attempt.is_none()
                        && scope.write_worker.is_none()
                })
            })
        })
}

// Final STOP under the session lock, after excluding overlapping owners.
// A dead PID cannot receive Binder ioctls. Release only our exact, empty
// kernel object, never a proc-derived path or a newly opened replacement.
pub(crate) fn release_empty_owned_leaf(
    pkg: &str, pid: i32, uid: i32, birth: u64, path: &Path, token: i32,
) -> io::Result<bool> {
    let Some(c) = context() else { return Ok(false); };
    let leaf = path.parent().ok_or_else(invalid)?;
    if token <= 0 || pid <= 1 || birth == 0 || !app_uid(uid / 100000, uid)
        || !leaf.ends_with(format!("uid_{uid}/pid_{pid}")) || !path.ends_with("cgroup.freeze")
    { return Ok(false); }
    let dir = c.root.join(".cgroup_leases");
    let _lock = journal_lock(&dir)?;
    let ctrl = control(leaf)?;
    let m = ctrl.metadata()?;
    let journal = dir.join(format!("{pid}-{birth}-{}-{}.lease", m.dev(), m.ino()));
    // A later row or Android wake cleanup may fail after this row.
    // A completed receipt permits read-only revalidation, never a new thaw.
    let suffix = format!(".stop-{token}");
    let receipt = dir.join(format!("{pid}-{birth}-{}-{}.lease{suffix}", m.dev(), m.ino()));
    let (record, replay) = match read_record(&journal) {
        Ok(r) if !receipt.try_exists()? => (r, false),
        Ok(_) => return Err(invalid()),
        Err(e) if e.kind() == io::ErrorKind::NotFound =>
            (read_record_with_suffix(&receipt, &suffix)?, true),
        Err(e) => return Err(e),
    };
    if record.pid != pid || record.start != birth || record.uid != uid
        || record.process.split(':').next() != Some(pkg) || Path::new(&record.path) != path
        || record.owner != c.owner || record.owner_start != c.owner_start
        || record.daemon != c.daemon || record.daemon_start != c.daemon_start
        || record.dev != m.dev() || record.ino != m.ino()
    { return Ok(false); }
    let absent = || matches!(fs::symlink_metadata(format!("/proc/{pid}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound);
    let empty = || -> io::Result<bool> {
        if !absent() || fs::read_dir(leaf)?.any(|e| e.and_then(|e| e.file_type())
            .map(|ty| ty.is_dir() || ty.is_symlink()).unwrap_or(true)) { return Ok(false); }
        for name in ["cgroup.procs", "cgroup.threads"] {
            if !fs::read_to_string(leaf.join(name))?.trim().is_empty() { return Ok(false); }
        }
        let events = fs::read_to_string(leaf.join("cgroup.events"))?;
        let current = fs::symlink_metadata(path)?;
        Ok(current.dev() == m.dev() && current.ino() == m.ino()
            && populated_matches(&events, true) && absent())
    };
    if !empty()? { return Ok(false); }
    if replay { return Ok(bit(&ctrl)? == 0 && empty()?); }
    if bit(&ctrl)? == 1 {
        if !empty()? { return Ok(false); }
        set_bit(&ctrl, 0)?;
    }
    if !empty()? || bit(&ctrl)? != 0 || read_record(&journal)?.text() != record.text() {
        return Err(invalid());
    }
    fs::rename(journal, receipt)?;
    sync_dir(&dir)?;
    dirty();
    log_restart_boundary(log::Level::Info, format_args!("CGFREEZER_EMPTY_STOP pid={pid} birth={birth}"));
    Ok(true)
}

// Android can clear an exiting PID's request before removing its cgroup.
// A cleared request needs no thaw. Keep every sibling and the UID guardian
// attached, even when the parent is temporarily settling or is unavailable.
// This retires only an exact dead lease and never certifies a replacement.
fn retire_cleared_zombie(c: &Context, r: &Record) -> io::Result<bool> {
    if !admits_backup_departure(c, r) && !departed_respawn_target(c, r) { return Ok(false); }
    let path = Path::new(&r.path);
    let leaf = path.parent().ok_or_else(invalid)?;
    if !path.ends_with("cgroup.freeze")
        || !leaf.ends_with(format!("uid_{}/pid_{}", r.uid, r.pid))
        || cg_v2_dir_for_pid(r.pid).as_deref() != Some(leaf)
    { return Ok(false); }
    let Ok(exit) = identity_fd(r.pid, r.start) else { return Ok(false); };
    if !pidfd_exited(&exit, 0)? { return Ok(false); }
    let dir = c.root.join(".cgroup_leases");
    let _lock = journal_lock(&dir)?;
    let journal = dir.join(r.key());
    let cleared = || -> io::Result<bool> {
        let ctrl = control(leaf)?;
        let meta = ctrl.metadata()?;
        Ok(meta.dev() == r.dev && meta.ino() == r.ino && bit(&ctrl)? == 0)
    };
    if !cleared()? || read_record(&journal)?.text() != r.text()
        || !only_departed_leaf_thread(r, leaf)? || !cleared()?
    { return Ok(false); }
    let pkg = r.process.split(':').next().ok_or_else(invalid)?;
    note_breach(&c.root, r.uid / 100000, pkg, "zombie_leaf_request_cleared")?;
    fs::remove_file(journal)?;
    sync_dir(&dir)?;
    dirty();
    log_restart_boundary(log::Level::Info, format_args!(
        "CGFREEZER_EXITED_LEAF_RETIRED package={pkg} pid={} request=cleared pidfd=exited", r.pid
    ));
    Ok(true)
}

// A zombie may outlive its kernel freezer acknowledgement. Only a backup
// scope's still-held parent can authorize retiring that exact empty leaf.
// Never signal the old PID or change a replacement cgroup.
pub(super) fn retire_exited_backup_leaf(c: &Context, record: &Record) -> io::Result<bool> {
    if record.stopping || !departed_leaf_process(record) {
        return Ok(false);
    }
    match retire_cleared_zombie(c, record) {
        Ok(true) => return Ok(true),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    SCOPES.with(|pool| {
        let scopes = pool.try_borrow().map_err(|_| invalid())?;
        let Some(scope) = scopes.active.iter().find(|scope| {
            scope.backup_only
                && scope
                    .hold
                    .as_ref()
                    .is_some_and(|hold| owns_descendant(&hold.lease, record))
        }) else {
            return Ok(false);
        };
        let Some(hold) = scope.hold.as_ref() else {
            return Ok(false);
        };
        let lease = &hold.lease;
        let group = lease.path();
        let leaf = group.join(format!("pid_{}", record.pid));
        if leaf.join("cgroup.freeze") != Path::new(&record.path)
            || cg_v2_dir_for_pid(record.pid).as_ref() != Some(&leaf)
        {
            return Ok(false);
        }
        let dir = c.root.join(".cgroup_leases");
        let _lock = journal_lock(&dir)?;
        let journal = dir.join(record.key());
        if read_record(&journal)?.text() != record.text()
            || lease.current(&c.root)?.as_ref() != Some(lease)
            || !lease.same_inode(&control(&group)?)?
            || !lease.same_inode(&hold.ctrl)?
            || bit(&hold.ctrl)? != 1
            || parse_events_value(&fs::read_to_string(group.join("cgroup.events"))?, "frozen")
                != '1'
        {
            return Ok(false);
        }
        let leaf_control = control(&leaf)?;
        let identity = leaf_control.metadata()?;
        if identity.dev() != record.dev
            || identity.ino() != record.ino
            || !only_departed_leaf_thread(record, &leaf)?
        {
            return Ok(false);
        }

        // Invalidate open reads before touching the leaf. The parent stays
        // frozen throughout, so even an entrant cannot run here.
        note_breach(&c.root, scope.user, &scope.pkg, "exited_backup_leaf")?;
        if bit(&leaf_control)? != 0 {
            set_bit(&leaf_control, 0)?;
        }
        fs::remove_file(journal)?;
        sync_dir(&dir)?;
        dirty();
        log_restart_boundary(log::Level::Info, format_args!(
            "CGFREEZER_EXITED_LEAF_RETIRED package={} uid={} pid={}",
            scope.pkg, record.uid, record.pid
        ));
        Ok(true)
    })
}

// Caller still holds the journal lock across kernel release and journal handoff.
fn disarm_released_descendants(dir: &Path, lease: &Lease) -> io::Result<()> {
    // Invalidate the in-memory watch list even if writing one record fails.
    dirty();
    for file in lease_paths(dir)? {
        let mut record = read_record(&file)?;
        if record.stopping || !owns_descendant(lease, &record) {
            continue;
        }
        // Keep the owning worker identity and the exact control inode. Recovery
        // still restores these endpoints if the normal THAW_BATCH never comes.
        record.stopping = true;
        persist_record(dir, &record, false)?;
    }
    Ok(())
}

// PM certifies the UID's package mapping. Verify the current process tree
// independently before acquiring it. Isolated/out-of-tree services must not
// silently be included in an exclusive UID guarantee.
// A backup may add a *primary UID only* hold when isolated children
// are independently frozen. Never use these observations to take ownership
// of another UID or to attest package containment. Restore stays strict.
#[derive(Debug, PartialEq, Eq, Hash)]
struct IsolatedLeaf {
    pid: i32, birth: u64, uid: i32, name: String, path: PathBuf, dev: u64, ino: u64,
}
type Isolates = HashSet<IsolatedLeaf>;

impl IsolatedLeaf {
    fn matches(&self, leaf: &Leaf, uid: i32) -> bool {
        leaf.frozen && (self.pid, self.birth, self.uid) == (leaf.pid, leaf.start, uid)
            && self.path == leaf.path && (self.dev, self.ino) == (leaf.dev, leaf.ino)
            && read_cmdline_c(leaf.pid, 512).as_deref() == Some(self.name.as_str())
    }
}

#[test]
fn isolated_names_never_admit_another_app_user_or_main() {
    for (uid, name) in [(10123, "app.a:x"), (20123, "app.a:x"), (190000, "app.a:x"),
                        (90000, "app.ab:x"), (90000, "app.a"), (-1, "app.a:x")] {
        assert!(!isolated_candidate(0, uid, "app.a", name));
    }
    assert!(isolated_candidate(0, 90030, "app.a", "app.a:sandboxed_process0"));
    assert!(isolated_candidate(10, 1099999, "app.a", "app.a:worker"));
    assert_eq!(admission(None), "LEAF");
}

// Android Process.isIsolatedUid: app-zygote 90000..98999, ordinary
// isolated 99000..99999. SDK sandboxes (20000..29999) remain excluded.
fn isolated_candidate(user: i32, other: i32, pkg: &str, name: &str) -> bool {
    other >= 0 && other / 100000 == user && (90000..=99999).contains(&(other % 100000))
        && name != pkg && is_package_process_name(name, pkg)
}

fn isolated_snapshot(c: &Context, pid: i32, uid: i32, pkg: &str, user: i32, primary: &Path) -> io::Result<IsolatedLeaf> {
    let t = snapshot_package_target(pid, pkg, user).ok_or_else(invalid)?;
    let path = cg_v2_dir_for_pid(pid).ok_or_else(invalid)?;
    if t.uid != uid || !isolated_candidate(user, uid, pkg, &t.process)
        || path.starts_with(primary)
        || !["apps", "root", "app"].iter().any(|layout|
            path == uid_path(layout, uid).join(format!("pid_{pid}")))
    {
        return Err(invalid());
    }
    let (dev, ino) = isolated_controls(c, &t, &path, primary)?;
    if cg_v2_dir_for_pid(pid).as_ref() != Some(&path)
        || !snapshot_package_target(pid, pkg, user).is_some_and(|again| t.same_as(&again))
    {
        return Err(invalid());
    }
    Ok(IsolatedLeaf { pid, birth: t.start_time, uid, name: t.process, path, dev, ino })
}

fn isolated_read_error(e: io::Error, pid: i32, path: &Path, primary: &Path) -> io::Error {
    let missing = |e: &io::Error| e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(ESRCH);
    // Recheck the original validated leaf. Android can reap it while the PID
    // is still a zombie and /proc/<pid>/cgroup no longer resolves that path.
    // A missing control on an existing, live leaf is still an I/O failure.
    // A previously opened kernfs control may return ENODEV during removal.
    // It can trigger the checks, but is never itself evidence of departure.
    if (missing(&e) || e.raw_os_error() == Some(libc::ENODEV))
        && fs::symlink_metadata(primary).is_ok_and(|m| m.is_dir())
        && (matches!(fs::symlink_metadata(path), Err(ref err) if missing(err))
            || matches!(fs::symlink_metadata(format!("/proc/{pid}")), Err(ref err) if missing(err)))
    {
        // Membership changed: reject the whole snapshot, never skip this PID.
        // The pre/post-write checks then discard the intent or roll back.
        invalid()
    } else {
        e
    }
}

fn isolated_controls(c: &Context, t: &KillTarget, path: &Path, primary: &Path) -> io::Result<(u64, u64)> {
    let (pid, uid, birth) = (t.pid, t.uid, t.start_time);
    let classify = |e| isolated_read_error(e, pid, path, primary);
    // This also permits an Android-owned, already frozen leaf. Such a leaf
    // remains read-only. A lease, if present, must be ours and match exactly.
    if path.canonicalize().map_err(classify)? != path { return Err(invalid()); }
    let ctrl = fs::OpenOptions::new().read(true).custom_flags(O_NOFOLLOW_NATIVE)
        .open(path.join("cgroup.freeze")).map_err(classify)?;
    let meta = ctrl.metadata().map_err(classify)?;
    let (dev, ino) = (meta.dev(), meta.ino());
    {
        let file = c.root.join(".cgroup_leases").join(format!("{pid}-{birth}-{dev}-{ino}.lease"));
        match read_record(&file) {
            Ok(r) if !r.stopping && r.pid == pid && r.uid == uid && r.start == birth
                && r.process == t.process && r.dev == dev && r.ino == ino
                && Path::new(&r.path) == path.join("cgroup.freeze")
                && (r.owner, r.owner_start) == (c.owner, c.owner_start)
                && (r.daemon, r.daemon_start) == (c.daemon, c.daemon_start) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
            Ok(_) => return Err(invalid()),
        }
    }
    let fresh = fs::metadata(path.join("cgroup.freeze")).map_err(classify)?;
    if bit(&ctrl).map_err(classify)? != 1 || (fresh.dev(), fresh.ino()) != (dev, ino)
        || parse_events_value(&fs::read_to_string(path.join("cgroup.events")).map_err(classify)?, "frozen") != '1'
    {
        return Err(invalid());
    }
    Ok((dev, ino))
}

// A single observation of both UID membership and package names. The
// scan covers *all* PIDs, not just cgroup members. Never share it between
// preflight, pre-write, post-write, post-kernel or either empty witness.
#[derive(Default)]
struct PackageMembers {
    primary: Vec<(i32, u64)>,
    other_named: bool,
}

impl PackageMembers {
    fn empty(&self) -> bool { self.primary.is_empty() && !self.other_named }
}

#[test]
fn absence_needs_both_uid_and_out_of_tree_names_to_be_empty() {
    let mut view = PackageMembers::default();
    assert!(view.empty());
    view.other_named = true;
    assert!(!view.empty());
    view.primary.push((33, 100));
    assert!(!view.empty());
    view.other_named = false;
    assert!(!view.empty());
}

enum MemberScan<'a> {
    Containment(Option<&'a std::sync::Mutex<Isolates>>),
    Absence,
}

fn scan_package_members(
    pkg: &str,
    user: i32,
    uid: i32,
    group: &Path,
    progress: Option<&(dyn Fn() + Sync)>,
    mode: MemberScan<'_>,
) -> io::Result<PackageMembers> {
    let (isolated, absence) = match mode {
        MemberScan::Containment(list) => (list, false),
        MemberScan::Absence => (None, true),
    };
    let owner_ctx = isolated.and_then(|_| context());
    enum Member { Primary(i32, u64), Isolated(IsolatedLeaf), OtherNamed }
    let package = pkg.to_owned();
    let parent = group.to_owned();
    let inspect = move |entries: &proc_scan::Scan, task: proc_scan::Task| {
        let (pkg, group) = (package.as_str(), parent.as_path());
        let pid = task.pid;
        let Some((owner, ids, kernel)) = entries.package_identity(task)? else { return Ok(None); };
        let real = i32::try_from(ids[0]).map_err(|_| invalid())?;
        let target = uid as u32;
        if proc_scan::candidate(owner, target, true)
            || owner == target + 10000
            || ids.contains(&target)
            || ids.contains(&(target + 10000))
        {
            if ids.contains(&(target + 10000)) {
                return Err(invalid());
            }
            proc_scan::stable(owner, ids)?;
        }
        if ids[0] / 100000 != user as u32 || kernel && target != 0 {
            return Ok(None);
        }
        if ids[0] != target {
            let Some(name) = entries.name(task, pkg)? else { return Ok(None); };
            // Includes the two OS app-zygote suffixes, with the same data
            // owner and SELinux-domain checks as scan_package_checked.
            if !package_process_identity(pid, real, &name, pkg) { return Ok(None); }
            proc_scan::stable(owner, ids)?;
            // Only a negative decision: a newly visible named process
            // disproves absence. It is never granted coverage here. The
            // normal refresh must discover, authenticate and protect it.
            if absence || !is_package_process_name(&name, pkg) {
                return Ok(Some(Member::OtherNamed));
            }
            let leaf = isolated_snapshot(owner_ctx.as_ref().ok_or_else(invalid)?,
                pid, real, pkg, user, group)?;
            return Ok(Some(Member::Isolated(leaf)));
        }
        // Every primary UID counts, even a custom name, a placeholder or
        // an empty argv. No name filter can turn one into an empty result.
        let start = read_proc_start_time(pid).ok_or_else(invalid)?;
        if !cg_v2_dir_for_pid(pid).is_some_and(|d| d.starts_with(group))
            || !same_process(pid, start)
        {
            return Err(invalid());
        }
        Ok(Some(Member::Primary(pid, start)))
    };
    // A live PinGate borrows the controller. Keep its progress on scoped
    // readers; no reference to the transaction escapes into the pool.
    let found = match progress {
        Some(progress) => {
            let entries = proc_scan::Scan::new()?;
            entries.inspect(|t| { progress(); inspect(&entries, t) })?
        }
        None => proc_scan::Scan::walk(inspect)?,
    };
    let mut members = PackageMembers::default();
    for row in found {
        match row {
            Member::Primary(pid, birth) => members.primary.push((pid, birth)),
            Member::OtherNamed => members.other_named = true,
            Member::Isolated(leaf) => {
                members.other_named = true;
                if !isolated.ok_or_else(invalid)?.lock().map_err(|_| invalid())?.insert(leaf) {
                    return Err(invalid());
                }
            }
        }
    }
    Ok(members)
}

fn package_contained(
    pkg: &str,
    user: i32,
    uid: i32,
    group: &Path,
    allow_empty: bool,
) -> io::Result<bool> {
    contained_with_hook(pkg, user, uid, group, allow_empty, None, None, None)
}

struct ParentCandidate<'a> {
    ctrl: &'a File,
    sole: Option<(i32, u64)>,
}

fn contained_with_hook(
    pkg: &str, user: i32, uid: i32, group: &Path, allow_empty: bool, progress: Option<&(dyn Fn() + Sync)>,
    isolated: Option<&std::sync::Mutex<Isolates>>,
    candidate: Option<&mut ParentCandidate<'_>>,
) -> io::Result<bool> {
    // Never reuse PID/UID observations across write or confirmation boundaries.
    let members = match scan_package_members(pkg, user, uid, group, progress, MemberScan::Containment(isolated)) {
        Ok(members) => members,
        Err(e) if e.kind() == io::ErrorKind::InvalidData => return Ok(false),
        Err(e) => return Err(e),
    };
    // Use this exact scan, including setuid and non-package names. A caller
    // may use the sole identity only after full tree verification succeeds.
    if allow_empty && members.primary.is_empty() && !members.empty() { return Ok(false); }
    let candidate = candidate.map(|p| {
        p.sole = match members.primary.as_slice() { [one] => Some(*one), _ => None };
        p.ctrl
    });
    let from_proc: HashSet<_> = members.primary.into_iter().collect();
    let result = verify_group_membership(group, uid, from_proc, allow_empty);
    membership_result(group, candidate, result)
}

// Android may unlink an empty UID subtree at any boundary, not just
// during the first scan. Only a *cgroup* lookup may use this proof.
// Never classify a missing journal, guardian, /proc or layout as a departure.
fn removed_group(group: &Path, ctrl: &File, e: &io::Error) -> bool {
    // An already-open kernfs control can return ENODEV on removal.
    // The errno alone never proves disappearance or authorizes a write.
    matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENODEV))
        && group.parent().and_then(|p| fs::symlink_metadata(p).ok())
            .is_some_and(|m| m.is_dir() && ctrl.metadata().is_ok_and(|c| c.dev() == m.dev()))
        && matches!(fs::symlink_metadata(group), Err(gone) if gone.raw_os_error() == Some(libc::ENOENT))
}

fn candidate_read<T>(group: &Path, ctrl: &File, stage: &str, result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(v) => Ok(Some(v)),
        Err(e) if removed_group(group, ctrl, &e) => {
            log_restart_boundary(log::Level::Info, format_args!(
                "CGFREEZER_UID_CANDIDATE_REMOVED stage={stage}"));
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn membership_result(group: &Path, candidate: Option<&File>, result: io::Result<bool>) -> io::Result<bool> {
    match candidate {
        Some(ctrl) => Ok(candidate_read(group, ctrl, "membership", result)?.unwrap_or(false)),
        None => result,
    }
}

// A second view of the subtree catches an unlisted child arriving after
// read_dir, including one still being specialized by Android.
fn populated_matches(text: &str, empty: bool) -> bool {
    let mut rows = text.lines().filter(|l| l.split_whitespace().next() == Some("populated"));
    rows.next().map(str::trim) == Some(if empty { "populated 0" } else { "populated 1" })
        && rows.next().is_none()
}

// cgroup.stat counts all visible descendants at every depth. Dying
// groups are already invisible. Use the count only to disprove nesting,
// never to establish process membership, even in an empty UID tree.
fn visible_descendants(stat: &str) -> Option<usize> {
    let mut count = None;
    for line in stat.lines() {
        let mut fields = line.split_ascii_whitespace();
        if fields.next() != Some("nr_descendants") { continue; }
        let value = fields.next()?;
        if count.is_some() || fields.next().is_some() || !value.bytes().all(|v| v.is_ascii_digit()) {
            return None;
        }
        count = Some(value.parse().ok()?);
    }
    count
}

#[test]
fn descendant_count_must_be_exact_and_unambiguous() {
    assert_eq!(visible_descendants("nr_dying_descendants 8\nnr_descendants 14\n"), Some(14));
    for text in ["", "nr_dying_descendants 0", "nr_descendants +1", "nr_descendants -1",
                 "nr_descendants 0 1", "nr_descendants 0\nnr_descendants 0",
                 "nr_descendants 18446744073709551616"] {
        assert_eq!(visible_descendants(text), None);
    }
}

fn flat_device(group: &Path, dirs: &[(std::ffi::OsString, u64)]) -> Option<u64> {
    if !group.starts_with("/sys/fs/cgroup")
        || dirs.iter().map(|(d,_)| d).collect::<HashSet<_>>().len() != dirs.len() {
        return None;
    }
    let mut stat = fs::OpenOptions::new().read(true).custom_flags(O_NOFOLLOW_NATIVE)
        .open(group.join("cgroup.stat")).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // Only accept counters from the live cgroup v2 filesystem.
    if unsafe { libc::fstatfs(stat.as_raw_fd(), info.as_mut_ptr()) } != 0
        || unsafe { info.assume_init() }.f_type as u64 != 0x63677270 {
        return None;
    }
    let dev = stat.metadata().ok()?.dev();
    let mut text = String::new();
    stat.read_to_string(&mut text).ok()?;
    (visible_descendants(&text)? == dirs.len().checked_sub(1)?).then_some(dev)
}

fn group_identity(group: &Path) -> io::Result<(u64, u64)> {
    let m = fs::symlink_metadata(group)?;
    if !m.is_dir() || m.ino() == 0 { return Err(invalid()); }
    Ok((m.dev(), m.ino()))
}

// An open kernfs file can return ENODEV as Android removes its PID
// directory. Reject the entire snapshot, just as for ENOENT, only after
// proving that the leaf itself vanished under the same live parent.
fn lost_pid_leaf(
    group: &Path, parent: (u64, u64), name: &std::ffi::OsStr, error: &io::Error,
) -> bool {
    use std::os::unix::ffi::OsStrExt;
    if !matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ENODEV))
        || !pid_leaf_name(name.as_bytes()) || parent.1 == 0
    { return false; }
    let absent = || matches!(fs::symlink_metadata(group.join(name)),
        Err(e) if e.raw_os_error() == Some(libc::ENOENT));
    let removed = absent() && group_identity(group).is_ok_and(|m| m == parent) && absent();
    if std::env::var_os("SB_GUARD_PROFILE").is_some() {
        guard_profile(format_args!("CGFREEZER_PID_LEAF_ERROR errno={} removed={removed}",
            error.raw_os_error().unwrap_or(0)));
    }
    removed
}

fn group_dirs(group: &Path) -> io::Result<Option<Vec<(std::ffi::OsString, u64)>>> {
    group_dirs_at(group, group_identity(group)?)
}

fn group_dirs_at(group: &Path, parent: (u64, u64)) -> io::Result<Option<Vec<(std::ffi::OsString, u64)>>> {
    use std::os::unix::{ffi::OsStrExt, fs::DirEntryExt};
    let mut dirs = vec![(std::ffi::OsString::new(), 0)];
    for entry in fs::read_dir(group)? {
        let e = entry?;
        let ty = match e.file_type() {
            Err(err) if lost_pid_leaf(group, parent, &e.file_name(), &err) => return Ok(None),
            other => other?,
        };
        if !ty.is_dir() { continue; }
        let name = e.file_name();
        if !pid_leaf_name(name.as_bytes()) { return Ok(None); }
        dirs.push((name, e.ino()));
    }
    Ok(Some(dirs))
}

// Most PID leaves on older v2 devices are empty. A successful zero-byte
// read at offset zero is EOF. Do not stat, preallocate a page or rely on
// st_size. Every populated file still has to be read all the way to EOF.
fn group_procs(mut stream: impl io::Read) -> io::Result<String> {
    let mut first = [0; 64];
    let n = loop {
        match stream.read(&mut first) {
            Ok(0) => return Ok(String::new()),
            Ok(n) => break n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    };
    let mut bytes = first[..n].to_vec();
    stream.read_to_end(&mut bytes)?;
    String::from_utf8(bytes).map_err(|_| invalid())
}

#[test]
fn group_proc_reads_count_every_member_and_never_hide_truncation() {
    use std::io::Read;
    assert_eq!(group_procs(&b""[..]).unwrap(), "");
    let pids = "12345\n".repeat(99);
    assert_eq!(group_procs(pids.as_bytes()).unwrap(), pids);
    assert_eq!(group_procs((&b"1"[..]).chain(&b"2\n"[..])).unwrap(), "12\n");
    assert!(group_procs(&b"123\n\xff"[..]).is_err());
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }
    assert_eq!(group_procs((&b"1\n"[..]).chain(Broken)).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
}

fn pid_leaf_name(name: &[u8]) -> bool {
    name.strip_prefix(b"pid_").is_some_and(|s| !s.is_empty() && s.iter().all(u8::is_ascii_digit))
}

#[test]
fn relative_lookup_accepts_only_one_decimal_leaf() {
    for ok in ["pid_1", "pid_12345"] {
        assert!(pid_leaf_name(ok.as_bytes()));
    }
    for name in ["", ".", "..", "pid_", "pid_a", "pid_1/", "/pid_1", "pid_1/../pid_3",
        "pid_1\0", "pid_1\n", "pid_-1", "pid_1/cgroup.procs"] {
        assert!(!pid_leaf_name(name.as_bytes()));
    }
}

fn relative_procs(root: &File, child: &std::ffi::OsStr, dev: u64, ino: u64) -> io::Result<Option<File>> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::fd::{AsRawFd, FromRawFd};
    let name = child.as_bytes();
    if !pid_leaf_name(name) || ino == 0 {
        return Ok(None);
    }
    let mut local = [0u8; 272];
    const PROCS: &[u8] = b"/cgroup.procs";
    if name.len() + PROCS.len() >= local.len() { return Ok(None); }
    local[..name.len()].copy_from_slice(name);
    let fd = root.as_raw_fd();
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // group_dirs admitted only direct, decimal PID leaves. NUL termination
    // is preserved at both syscalls. Keep the pinned parent alive to EOF.
    if unsafe { libc::fstatat(fd, local.as_ptr().cast(), st.as_mut_ptr(),
        libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let st = unsafe { st.assume_init() };
    if st.st_dev as u64 != dev || st.st_ino as u64 != ino
        || st.st_mode & libc::S_IFMT != libc::S_IFDIR {
        return Ok(None);
    }
    local[name.len()..name.len() + PROCS.len()].copy_from_slice(PROCS);
    let opened = unsafe { libc::openat(fd, local.as_ptr().cast(),
        libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW) };
    if opened < 0 { return Err(io::Error::last_os_error()); }
    Ok(Some(unsafe { File::from_raw_fd(opened) }))
}

fn verify_group_membership(
    group: &Path,
    uid: i32,
    from_proc: HashSet<(i32, u64)>,
    allow_empty: bool,
) -> io::Result<bool> {
    check_group_view(group, uid, from_proc, GroupView::Inventory { allow_empty })
}

#[derive(Clone, Copy)]
enum GroupView {
    Inventory { allow_empty: bool },
    StableParent,
}

impl GroupView {
    // An already populated parent stays populated when a new PID leaf
    // appears. A stable task therefore needs the closing directory view
    // even without the cgroup.stat optimization. Normal empty-inventory
    // and renewal protocols retain their independent turnover checks.
    // stable_parent brackets this with check_ownership on both pinned
    // parent controls. Here we compare the children; flat_device uses
    // their unique names and count, independent of directory order.
    fn matches_after(
        self,
        group: &Path,
        before: &mut [(std::ffi::OsString, u64)],
        flat: Option<u64>,
    ) -> io::Result<bool> {
        if flat.is_none() && !matches!(self, Self::StableParent) {
            return Ok(true);
        }
        let Some(mut after) = group_dirs(group)? else { return Ok(false); };
        if before != after.as_slice() || flat.is_none() {
            before.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            after.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        }
        if before != after.as_slice() {
            return Ok(false);
        }
        if let Some(dev) = flat {
            return Ok(flat_device(group, &after) == Some(dev));
        }
        // The empty name is the synthetic root. Real PID leaves must be
        // unique and identify the same inode in both traversals.
        Ok(after.iter().all(|(name, ino)| name.is_empty() || *ino != 0)
            && !after.windows(2).any(|pair| pair[0].0 == pair[1].0))
    }
}

fn check_group_view(
    group: &Path,
    uid: i32,
    mut from_proc: HashSet<(i32, u64)>,
    view: GroupView,
) -> io::Result<bool> {
    let allow_empty = matches!(view, GroupView::Inventory { allow_empty: true });
    let empty = from_proc.is_empty();
    if empty
        && (!allow_empty
            || parse_events_value(
                &fs::read_to_string(group.join("cgroup.events"))?,
                "populated",
            ) != '0')
    {
        return Ok(false);
    }
    let diagnostic = std::env::var_os("SB_GUARD_PROFILE").is_some();
    let tree_at = Instant::now();
    let parent = group_identity(group)?;
    let Some(mut dirs) = group_dirs_at(group, parent)? else { return Ok(false); };
    let shape = if dirs.len() >= 16 {
        flat_device(group, &dirs)
    } else { None };
    let pinned = if shape.is_some() {
        Some(std::sync::Arc::new(fs::OpenOptions::new().read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(group)?))
    } else { None };
    let live = || -> io::Result<bool> {
        let Some(parent) = &pinned else { return Ok(true); };
        let a = parent.metadata()?;
        let b = fs::symlink_metadata(group)?;
        Ok(Some(a.dev()) == shape && a.dev() == b.dev() && a.ino() == b.ino() && b.is_dir())
    };
    if !live()? { return Ok(false); }
    let listed = tree_at.elapsed().as_micros();
    let count = dirs.len();
    // No subgroups except direct PID leaves are allowed.
    // Do not infer emptiness from a stale PID name, cgroup.stat or a cache.
    // Merge in directory order only after all readers finished. An unknown
    // or duplicated birth, a vanished leaf or an incomplete walk cannot pass.
    fn check_dir(pin: Option<&File>, group: &Path, parent: (u64, u64), row: &(std::ffi::OsString, u64), uid: i32, shape: Option<u64>, expected: &HashSet<(i32, u64)>)
        -> io::Result<Option<Vec<(i32, u64)>>> {
        let name = row.0.as_os_str();
        let leaf = !name.is_empty();
        let absolute = || if leaf { group.join(name) } else { group.to_owned() };
        // Only a removed PID leaf with its parent still mounted is a normal
        // membership race. Missing controls on an existing group stay errors.
        let vanished_leaf = |e: &io::Error| lost_pid_leaf(group, parent, name, e);
        let mut relative = None;
        if let (Some(fd), Some(dev)) = (pin.filter(|_| leaf), shape) {
            match relative_procs(fd, name, dev, row.1) {
                Ok(Some(file)) => relative = Some(file),
                Ok(None) => return Ok(None),
                Err(e) if vanished_leaf(&e) => return Ok(None),
                Err(e) => return Err(e),
            }
        } else if let Some(dev) = shape {
            let meta = match fs::symlink_metadata(absolute()) {
                Err(e) if vanished_leaf(&e) => return Ok(None),
                result => result?,
            };
            if !meta.is_dir() || meta.dev() != dev || (leaf && (row.1 == 0 || meta.ino() != row.1)) {
                return Ok(None);
            }
        } else if leaf {
            let entries = match fs::read_dir(absolute()) {
                Err(e) if vanished_leaf(&e) => return Ok(None),
                result => result?,
            };
            for entry in entries {
                match entry.and_then(|e| e.file_type()) {
                    Err(e) if vanished_leaf(&e) => return Ok(None),
                    result => if result?.is_dir() { return Ok(None); },
                }
            }
        }
        let members = match relative.map_or_else(|| File::open(absolute().join("cgroup.procs")), Ok)
            .and_then(group_procs) {
            Err(e) if vanished_leaf(&e) => return Ok(None),
            result => result?,
        };
        let mut found = Vec::new();
        for member in members.split_whitespace() {
            let pid = member.parse::<i32>().map_err(|_| invalid())?;
            let Some(start) = read_proc_start_time(pid) else {
                return Ok(None);
            };
            if (leaf && name.to_str() != Some(format!("pid_{pid}").as_str()))
                || !expected.contains(&(pid, start))
                || parse_status_uid_c(pid) != uid
                || cg_v2_dir_for_pid(pid) != Some(absolute())
                || !same_process(pid, start)
            {
                return Ok(None);
            }
            found.push((pid, start));
        }
        Ok(Some(found))
    }

    let mut pooled = false;
    if count >= 16 {
        let tree = std::sync::Arc::new(dirs);
        let root = group.to_owned();
        let expected = from_proc.clone();
        let view = tree.clone();
        let pin = pinned.clone();
        if let Some(rows) = proc_scan::indexed(count, 2,
            move |i| check_dir(pin.as_deref(), &root, parent, &view[i], uid, shape, &expected))? {
            if rows.len() != count || rows.into_iter().flatten().any(|id| !from_proc.remove(&id)) {
                return Ok(false);
            }
            pooled = true;
        }
        dirs = std::sync::Arc::try_unwrap(tree).map_err(|_| invalid())?;
    }
    if !pooled {
        for d in &dirs {
            let Some(found) = check_dir(pinned.as_deref(), group, parent, d, uid, shape, &from_proc)? else { return Ok(false); };
            if found.into_iter().any(|id| !from_proc.remove(&id)) { return Ok(false); }
        }
    }
    if !view.matches_after(group, &mut dirs, shape)? || !live()? {
        return Ok(false);
    }
    if diagnostic {
        guard_profile(format_args!("CGFREEZER_MEMBERS dirs={count} empty={empty} rootUs={listed} pooled={pooled} flat={} allUs={}",shape.is_some(),tree_at.elapsed().as_micros()));
    }
    // Membership churn (including a PID moving out between the two views)
    // cannot be used to admit a hold or certify an in-flight read.
    Ok(from_proc.is_empty() &&
        populated_matches(&fs::read_to_string(group.join("cgroup.events"))?, empty))
}

fn generation_path(root: &Path, user: i32, pkg: &str) -> PathBuf {
    root.join(format!(".cgroup_leases/epoch-{user}-{pkg}"))
}
#[track_caller]
pub(super) fn note_breach(root: &Path, user: i32, pkg: &str, reason: &'static str) -> io::Result<()> {
    if !valid_package(pkg) {
        return Err(invalid());
    }
    // One atomic append per observed breach, including events raised by
    // native freeze workers. Read-window cursors use the file length.
    let mut f = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW_NATIVE)
        .open(generation_path(root, user, pkg))?;
    let (seq, unix_us) = append_epoch(&mut f)?;
    let caller = std::panic::Location::caller();
    let file = caller.file().rsplit(['/', '\\']).next().unwrap_or("unknown");
    log::info!(target: "speednative::guard",
        "CGFREEZER_EPOCH user={user} package={pkg} seq={seq} unixUs={unix_us} reason={reason} branch={file}:{} writerPid={}",
        caller.line(), std::process::id());
    Ok(())
}

fn append_epoch(f: &mut fs::File) -> io::Result<(u64, u128)> {
    use std::io::Seek;
    f.write_all(b"!")?;
    // Each append owns its open file description. Its cursor is our exact
    // one-based epoch even when another worker has already appended again.
    // Diagnostics must never authorize an operation or mask a successful mark.
    let unix_us = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_micros());
    let seq = f.stream_position().unwrap_or(0);
    Ok((seq, unix_us))
}
fn generation(root: &Path, user: i32, pkg: &str) -> io::Result<u64> {
    match fs::symlink_metadata(generation_path(root, user, pkg)) {
        Ok(m) if m.is_file() && m.uid() == 0 && m.nlink() == 1 && m.mode() & 0o077 == 0 => {
            Ok(m.len())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        _ => Err(invalid()),
    }
}

fn identity_fd(pid: i32, start: u64) -> io::Result<File> {
    let fd = unsafe { File::from_raw_fd(speedbackup_native_rs::pidfd_open(pid)?) };
    if !same_process(pid, start) {
        return Err(invalid());
    }
    Ok(fd)
}
fn job_identity(root: &Path) -> io::Result<(i32, u64)> {
    let pid = fs::read_to_string(root.join("owner.pid"))?
        .trim()
        .parse::<i32>()
        .map_err(|_| invalid())?;
    let raw = fs::read_to_string(root.join("owner.identity"))?;
    let (boot, start) = raw.trim_end().split_once(':').ok_or_else(invalid)?;
    let start = start.parse::<u64>().map_err(|_| invalid())?;
    if boot != boot_id()? || !same_process(pid, start) {
        return Err(invalid());
    }
    Ok((pid, start))
}
fn poll_fd(f: &impl AsRawFd, events: i16) -> DaemonPollFd {
    DaemonPollFd {
        fd: f.as_raw_fd(),
        events,
        revents: 0,
    }
}
fn wait_ready(fds: &mut [DaemonPollFd], mut ms: i32) -> io::Result<i32> {
    // Never restart a full finite wait after EINTR. Keep zero-time probes
    // and the indefinite idle wait free of clock reads.
    let deadline = (ms > 0).then(|| Instant::now() + Duration::from_millis(ms as u64));
    loop {
        let n = unsafe { poll(fds.as_mut_ptr(), fds.len(), ms) };
        if n >= 0 {
            return Ok(n);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
        if let Some(end) = deadline {
            // Even at the deadline, perform a final nonblocking poll so a
            // pending exit or hangup cannot be mistaken for a clean timeout.
            ms = end.saturating_duration_since(Instant::now()).as_millis() as i32;
        }
    }
}

// Both descriptors belong to the same Hold, whose private guardian has
// already acknowledged this incarnation. No bytes are legal after READY.
// Readiness can only reject the hold or prompt another kernel state read.
fn wait_parent_event(events: &impl AsRawFd, guardian: &UnixStream, ms: i32) -> io::Result<()> {
    let mut watches = [poll_fd(events, 2 | 8), poll_fd(guardian, 1)];
    wait_ready(&mut watches, ms)?;
    if watches[1].revents != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "uid_freezer_guardian_disconnected",
        ));
    }
    // kernfs may report POLLERR with POLLPRI on an ordinary change.
    // Let read_events surface the actual read error on a deactivated node.
    if watches[0].revents & (16 | 32) != 0 {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(())
}
fn pidfd_exit_event(revents: i16) -> bool {
    // pidfd_open flags=0 reports process exit via POLLIN and may report
    // POLLHUP once reaped. An fd error alone is not proof of process death.
    revents & (1 | 16) != 0
}
fn pidfd_exited(fd: &File, ms: i32) -> io::Result<bool> {
    let mut d = [poll_fd(fd, 1)];
    if wait_ready(&mut d, ms)? == 0 {
        return Ok(false);
    }
    if pidfd_exit_event(d[0].revents) {
        Ok(true)
    } else {
        Err(invalid())
    }
}
fn peer_disconnected(link: &mut UnixStream, revents: i16) -> io::Result<bool> {
    if revents & (1 | 16 | 8) == 0 {
        return Ok(false);
    }
    link.set_nonblocking(true)?;
    match link.read(&mut [0u8]) {
        Ok(0) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::ConnectionReset => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(false),
        // No data is permitted from the supervisor after its initial handshake.
        Ok(_) => Ok(false),
        Err(e) => Err(e),
    }
}
// Caller holds the journal flock. A same-name intent after pid reuse still
// must agree on boot, daemon start, token, and cgroup inode.
fn discard_intent(root: &Path, lease: &Lease) -> io::Result<bool> {
    let path = lease.intent(root);
    match read_lease(&path) {
        Ok(record) if &record == lease => {
            leaf_guard::clear(root, lease)?;
            fs::remove_file(path)?;
            sync_dir(&root.join(".cgroup_leases"))?;
            Ok(true)
        }
        Ok(_) => Err(invalid()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}
// Invoke only as a child of the cgfreezer daemon. fd 0 is its private
// socketpair, never a path or an address supplied by the app.
pub(crate) fn guardian(args: &[String]) -> io::Result<()> {
    let [root, uid, token] = args else {
        return Err(invalid());
    };
    let root = Path::new(root);
    private_dir(root)?;
    let token = token.parse::<i32>().map_err(|_| invalid())?;
    let mut link = unsafe { UnixStream::from_raw_fd(0) };
    let mut peer = PeerCredentials {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut size = std::mem::size_of::<PeerCredentials>() as u32;
    if unsafe {
        getsockopt(
            link.as_raw_fd(),
            1,
            17,
            (&mut peer as *mut PeerCredentials).cast(),
            &mut size,
        )
    } != 0
        || size as usize != std::mem::size_of::<PeerCredentials>()
        || peer.uid != 0
    {
        return Err(invalid());
    }
    // A prestarted child has no authority before this one-shot handoff.
    // Its private socket is tied to the peer, never a public listener.
    let (uid, expected) = if uid == "pending" {
        let mut bytes = [0u8; 12];
        link.set_read_timeout(Some(Duration::from_secs(5)))?;
        link.read_exact(&mut bytes)?;
        link.set_read_timeout(None)?;
        let (id, incarnation) = pending_target(bytes)?;
        (id, Some(incarnation))
    } else {
        (uid.parse::<i32>().map_err(|_| invalid())?, None)
    };
    let intent = root.join(format!(
        ".cgroup_leases/uid-{uid}-{}-{token}.intent",
        peer.pid
    ));
    let lease = read_lease(&intent)?;
    if lease.uid != uid
        || lease.token != token
        || expected.is_some_and(|id| id != lease.incarnation)
        || peer.pid != lease.daemon
        || lease.boot != boot_id()?
    {
        return Err(invalid());
    }
    let daemon_fd = identity_fd(lease.daemon, lease.daemon_start)?;
    let owner_fd = identity_fd(lease.owner, lease.owner_start)?;
    let (job, start) = job_identity(root)?;
    let job_fd = identity_fd(job, start)?;
    let f = control(&lease.path())?;
    if !lease.same_inode(&f)? {
        return Err(invalid());
    }
    link.write_all(b"R")?;
    let mut fds = [
        poll_fd(&link, 1),
        poll_fd(&daemon_fd, 1),
        poll_fd(&owner_fd, 1),
        poll_fd(&job_fd, 1),
    ];
    let identities = [
        (lease.daemon, lease.daemon_start),
        (lease.owner, lease.owner_start),
        (job, start),
    ];
    let (supervisor_exited, abandoned) = loop {
        // An error-only pidfd event is not proof of death. Fall back to
        // checking that exact PID/start pair without spinning on POLLERR.
        let degraded = fds[1..].iter().any(|d| d.fd < 0);
        wait_ready(&mut fds, if degraded { 250 } else { -1 })?;
        let abandoned = peer_disconnected(&mut link, fds[0].revents)?;
        let mut exited = false;
        for (d, (pid, birth)) in fds[1..].iter_mut().zip(identities) {
            if pidfd_exit_event(d.revents) {
                exited = true;
                break;
            }
            if d.revents != 0 {
                d.fd = -1;
            }
            if d.fd < 0 {
                exited = match read_proc_start_time(pid) {
                    Some(t) => t != birth || matches!(proc_state_char_rs(pid), 'Z' | 'X' | 'x'),
                    None => {
                        matches!(fs::symlink_metadata(format!("/proc/{pid}")), Err(e) if e.kind()==io::ErrorKind::NotFound)
                    }
                };
                if exited {
                    break;
                }
            }
        }
        if exited || abandoned {
            break (exited, abandoned);
        }
        if fds[0].revents & (8 | 32) != 0 {
            return Err(invalid());
        }
    };
    // A normal release removes the journal before closing the socket. Only
    // an abnormal expiry of this exact lease may unlock the pinned inode.
    let owned_or_preparing = {
        let _lock = journal_lock(&root.join(".cgroup_leases"))?;
        // If the guardian outlives its job but wakes before activation, revoke
        // the intent under the same lock used for rename + freeze. A later
        // activation can no longer consume it.
        lease.current(root)?.as_ref() == Some(&lease) || discard_intent(root, &lease)?
    };
    if owned_or_preparing {
        let c = Context {
            root: root.to_owned(),
            owner: lease.owner,
            owner_start: lease.owner_start,
            daemon: lease.daemon,
            daemon_start: lease.daemon_start,
        };
        let _ = taint(&c, "uid_guard_owner_lost", None);
        release(root, &lease, Some(&f))?;
        // If the daemon itself was killed, release native-owned PID/Binder
        // leases as well. The process-start lock excludes a replacement.
        if supervisor_exited || abandoned {
            // During exit the kernel can close the daemon's sockets before
            // notifying pidfds. An EOF on this private socket with an active
            // exact journal is an abandoned lease, even when all three pidfd
            // revents in the original poll are still zero.
            if !pidfd_exited(&daemon_fd, if abandoned { 150 } else { 0 })? {
                // Ask this run's daemon to reap its workers, release their
                // Binder/leaf leases and exit, even if only the shell died.
                let rc = unsafe {
                    syscall(
                        SYS_PIDFD_SEND_SIGNAL as i64,
                        daemon_fd.as_raw_fd() as i64,
                        15i64,
                        0i64,
                        0i64,
                    )
                };
                if rc != 0 && errno_now() != ESRCH {
                    return Err(io::Error::last_os_error());
                }
                if !pidfd_exited(&daemon_fd, 5000)? {
                    unsafe {
                        syscall(
                            SYS_PIDFD_SEND_SIGNAL as i64,
                            daemon_fd.as_raw_fd() as i64,
                            9i64,
                            0i64,
                            0i64,
                        )
                    };
                    if !pidfd_exited(&daemon_fd, 3000)? {
                        return Err(invalid());
                    }
                }
            }
            let socket = root.join("cg.sock");
            let until = Instant::now() + Duration::from_secs(5);
            let _lock = loop {
                match daemon_owner_lock(socket.to_str().ok_or_else(invalid)?) {
                    Ok(lock) => break lock,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => {}
                    Err(e) => return Err(e),
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            CONTEXT.with(|slot| *slot.borrow_mut() = Some(c));
            // In-flight workers may outlive SIGKILL briefly. Their own
            // receipts carry start times and are never replayed live.
            for _ in 0..100 {
                if recover(None, true).is_ok() {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            recover(None, true)?;
        }
    }
    Ok(())
}

struct RestartRecheck {
    yielded: Instant,
    pid: i32,
    birth: u64,
    death: Option<File>,
    parked: Option<Hold>,
    renewal: bool,
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    rename: Option<task_rename_events::RenameWake>,
}

struct Scope {
    user: i32,
    pkg: String,
    uid: i32,
    token: i32,
    hold: Option<Hold>,
    // A replaced UID inode must not promote this session's LEAF receipt.
    supplement_only: bool,
    exclusive: bool,
    backup_only: bool,
    respawn_guard: bool,
    role_writer: bool,
    // Keep the original bind identity even after the last role PID exits.
    role_bound_live: bool,
    promoted_writer: bool,
    quiet_nonce: Option<String>,
    restart_recheck: Option<RestartRecheck>,
    opaque: bool,
    opaque_stop: bool,
    leaves: Vec<Leaf>,
    v1_window: Option<v1_window::Window>,
    renew_layout: Option<&'static str>,
    refresh_pending: bool,
    pending_pids: HashMap<i32, u64>,
    retiring_v1_groups: Vec<(PathBuf, u64, u64, RetiringV1)>,
    last_death: Option<(i32, Instant)>,
    burst_until: Option<Instant>,
    last_dirty: Option<Instant>,
    ever_armed: bool,
    attempts: HashMap<String, u64>,
    write_attempt: Option<String>,
    write_worker: Option<File>,
    writer_epoch: Option<speedbackup_native_rs::event_condition::PathWake>,
}
struct Leaf {
    pid: i32,
    start: u64,
    dev: u64,
    ino: u64,
    path: PathBuf,
    events: File,
    frozen: bool,
}
#[derive(PartialEq, Eq)]
enum Coverage {
    Frozen,
    Exposed,
    Unsupported,
    EmptyLeaf,
}
#[derive(Default)]
struct Ledger {
    active: Vec<Scope>,
    // Final read may have closed before the shell obtains the completion
    // receipt. Only an already-armed nonce can consume such a sealed result.
    sealed: HashMap<(i32, String, String), Instant>,
    managed: Vec<(i32, String, i32)>,
}
impl Ledger {
    fn seal(&mut self, key: (i32, String, String)) {
        // These are negative receipts only. An evicted FINISH has no armed
        // start generation and fails closed; it can never return CLEAN.
        if self.sealed.len() >= 256 {
            if let Some(old) = self
                .sealed
                .iter()
                .min_by_key(|(_, at)| **at)
                .map(|(k, _)| k.clone())
            {
                self.sealed.remove(&old);
            }
        }
        self.sealed.insert(key, Instant::now());
    }
}
// Move the ledger out for calls that can run external code. Re-entry sees a
// busy ledger, never an empty pool or a RefCell panic. The guard restores the
// ledger on both early returns and unwinding.
struct ScopeSlot(RefCell<Option<Ledger>>);
impl ScopeSlot {
    fn try_borrow(&self) -> Result<std::cell::Ref<'_, Ledger>, ()> {
        std::cell::Ref::filter_map(self.0.try_borrow().map_err(|_| ())?, Option::as_ref)
            .map_err(|_| ())
    }
    fn try_borrow_mut(&self) -> Result<std::cell::RefMut<'_, Ledger>, ()> {
        std::cell::RefMut::filter_map(self.0.try_borrow_mut().map_err(|_| ())?, Option::as_mut)
            .map_err(|_| ())
    }
}
thread_local! {static SCOPES:ScopeSlot=ScopeSlot(RefCell::new(Some(Ledger::default())));}
// While the ledger is checked out, queries cannot authorize departure,
// exclusive refresh or inheritance (false/None). Scope presence, sweep
// restrictions, ownership and conflicts conservatively return true.
// Only the outer daemon loop may collect poll descriptors (empty on busy).
// Fallible mutations return an error; optional lookups return None.
fn with_ledger<T>(f: impl FnOnce(&mut Ledger) -> io::Result<T>) -> io::Result<T> {
    struct Restore<'a>(&'a ScopeSlot, Option<Ledger>);
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            self.0 .0.replace(self.1.take());
        }
    }
    SCOPES.with(|slot| {
        let ledger = slot
            .0
            .try_borrow_mut()
            .map_err(|_| invalid())?
            .take()
            .ok_or_else(invalid)?;
        let mut guard = Restore(slot, Some(ledger));
        f(guard.1.as_mut().ok_or_else(invalid)?)
    })
}
// The owner waits for the scoped task. Move (never clone) its ledger.
// Creating a task may fail before it runs; in that case ownership stays here.
pub(crate) fn scoped_task<T:Send>(f:impl FnOnce()->T + Send)->io::Result<T>{
    with_ledger(|ledger|std::thread::scope(|scope|{
        let task=std::thread::Builder::new().name("cg-operation".into()).spawn_scoped(scope,move||{
            SCOPES.with(|child|{
                child.0.replace(Some(std::mem::take(ledger)));
                let result=f();
                *ledger=child.0.take().expect("scoped ledger");
                result
            })
        })?;
        // Never continue admission with a lost ledger. The independent
        // recovery owner handles an abort just like other fatal exits.
        Ok(task.join().unwrap_or_else(|_|std::process::abort()))
    }))
}

fn observe_leaves(c: &Context, s: &mut Scope) -> io::Result<()> {
    for leaf in &mut s.leaves {
        let mut fds = [poll_fd(&leaf.events, 2 | 8)];
        if wait_ready(&mut fds, 0)? == 0 {
            continue;
        }
        let updated = read_events(&mut leaf.events);
        // A change event only supplies the latest effective state, so two
        // intervening transitions can be coalesced. Never infer continuous
        // suspension solely from a final "1".
        if s.backup_only || !s.attempts.is_empty() {
            note_breach(&c.root, s.user, &s.pkg, "leaf_event_notified")?;
        }
        leaf.frozen = updated.is_ok_and(|ev| parse_events_value(&ev, "frozen") == '1');
        if !leaf.frozen && !same_process(leaf.pid, leaf.start) {
            // An unlinked kernfs fd stays pollable forever. Drop retired
            // descriptors after the per-package epoch has recorded the loss.
            leaf.start = 0;
        }
    }
    s.leaves.retain(|l| l.start != 0);
    Ok(())
}
fn leaf_cover(c: &Context, s: &mut Scope) -> io::Result<Coverage> {
    observe_leaves(c, s)?;
    let scan = scan_package_checked(&s.pkg, s.user, false, Some(s.uid), s.exclusive);
    if scan.rc == -4 {
        return Ok(Coverage::Unsupported);
    }
    if scan.rc == -3 {
        return Ok(Coverage::Exposed);
    }
    if scan.rc != 0 {
        return Err(invalid());
    }
    if scan.count == 0 {
        return Ok(Coverage::EmptyLeaf);
    }
    let pids: Vec<i32> = scan
        .csv
        .split(',')
        .map(|row| {
            row.split(':')
                .next()
                .and_then(|v| v.parse().ok())
                .ok_or_else(invalid)
        })
        .collect::<io::Result<_>>()?;
    let backends: Vec<_> = pids
        .iter()
        .map(|&pid| cgfb_select_for_pid(pid, false))
        .collect();
    if backends.contains(&CgFreezeBackend::V1) {
        if !s.exclusive
            || !s.backup_only
            || backends.iter().any(|b| *b != CgFreezeBackend::V1)
            || (!s.attempts.is_empty() && s.v1_window.is_none())
        {
            return Ok(Coverage::Unsupported);
        }
        if s.attempts.is_empty() {
            s.v1_window = None;
            let window = match v1_window::Window::open(s.uid, &pids) {
                Ok(window) => window,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Coverage::Exposed),
                Err(e) => {
                    cgfreezer_stderr(format_args!(
                        "CGFREEZER_V1_WINDOW_UNAVAILABLE package={} error={e}",
                        s.pkg
                    ));
                    return Ok(Coverage::Unsupported);
                }
            };
            // The first package scan preceded event registration. Repeat it with
            // the window open before accepting this as the archive's baseline.
            s.v1_window = Some(window);
            let confirmed = scan_package_checked(&s.pkg, s.user, false, Some(s.uid), true);
            if confirmed.rc != 0 || confirmed.csv != scan.csv {
                return Ok(Coverage::Exposed);
            }
        }
        return Ok(
            match s
                .v1_window
                .as_mut()
                .ok_or_else(invalid)?
                .intact(s.uid, &pids)
            {
                Ok(true) => Coverage::Frozen,
                result => {
                    cgfreezer_stderr(format_args!(
                        "CGFREEZER_V1_WINDOW_CHANGED package={} result={result:?}",
                        s.pkg
                    ));
                    Coverage::Exposed
                }
            },
        );
    }
    if !s.attempts.is_empty() && s.v1_window.is_some() {
        return Ok(Coverage::Exposed);
    }
    s.v1_window = None;
    let mut seen = Vec::new();
    let mut changed = false;
    for (pid, backend) in pids.into_iter().zip(backends) {
        let start = read_proc_start_time(pid).ok_or_else(invalid)?;
        if backend != CgFreezeBackend::V2 {
            return Ok(Coverage::Unsupported);
        }
        let group = cg_v2_dir_for_pid(pid).ok_or_else(invalid)?;
        let m = fs::metadata(group.join("cgroup.freeze"))?;
        seen.push((pid, start, m.dev(), m.ino()));
        if let Some(l) = s.leaves.iter_mut().find(|l| {
            l.pid == pid
                && l.start == start
                && l.dev == m.dev()
                && l.ino == m.ino()
                && l.path == group
        }) {
            // Also check a freshly opened sysfs snapshot. Do not consume the
            // pinned fd here: it retains notifications for coalesced changes.
            let now =
                parse_events_value(&fs::read_to_string(group.join("cgroup.events"))?, "frozen")
                    == '1';
            if now != l.frozen && !s.attempts.is_empty() {
                note_breach(&c.root, s.user, &s.pkg, "leaf_frozen_changed")?;
            }
            l.frozen = now;
            if !now || !same_process(pid, start) || cg_v2_dir_for_pid(pid).as_ref() != Some(&group)
            {
                return Ok(Coverage::Exposed);
            }
        } else {
            let mut events = File::open(group.join("cgroup.events"))?;
            let frozen = parse_events_value(&read_events(&mut events)?, "frozen") == '1';
            if !same_process(pid, start) || cg_v2_dir_for_pid(pid).as_ref() != Some(&group) {
                return Ok(Coverage::Exposed);
            }
            // These are read-only descriptors, including processes which
            // Android already froze before this scope was started.
            s.leaves.push(Leaf {
                pid,
                start,
                dev: m.dev(),
                ino: m.ino(),
                path: group,
                events,
                frozen,
            });
            changed = true;
            if !frozen {
                return Ok(Coverage::Exposed);
            }
        }
    }
    let old = s.leaves.len();
    s.leaves
        .retain(|l| seen.contains(&(l.pid, l.start, l.dev, l.ino)));
    if (changed || s.leaves.len() != old) && !s.attempts.is_empty() {
        note_breach(&c.root, s.user, &s.pkg, "leaf_membership_changed")?;
    }
    Ok(Coverage::Frozen)
}
fn covered(c: &Context, s: &mut Scope) -> io::Result<Coverage> {
    let result = sample_coverage(c, s);
    if !s.attempts.is_empty() && !matches!(&result, Ok(Coverage::Frozen)) {
        // All concurrently reading archives for this app shared the exposure.
        note_breach(&c.root, s.user, &s.pkg, "coverage_not_confirmed")?;
    }
    result
}
// A task killer can remove an empty UID hierarchy even while the daemon
// holds its freezer fd. An inode-bound lease cannot protect the replacement.
fn refresh_parent(c: &Context, s: &mut Scope) -> io::Result<bool> {
    let Some(h) = s.hold.as_mut() else {
        return Ok(false);
    };
    match h.check(c, s.backup_only || !s.attempts.is_empty()) {
        Ok(true) => return Ok(true),
        Ok(false) => (), // relinquished after an external takeover
        Err(e) => {
            // Never turn loss of the guardian, journal or filesystem access into
            // a recoverable process restart.
            let mut guardian = [poll_fd(&h.guardian, 1)];
            if wait_ready(&mut guardian, 0)? != 0 {
                return Err(e);
            }
            let dir = c.root.join(".cgroup_leases");
            let _lock = journal_lock(&dir)?;
            if h.lease.current(&c.root)?.as_ref() != Some(&h.lease) {
                return Err(e);
            }
            match control(&h.lease.path()) {
                Ok(current) if h.lease.same_inode(&current)? => {
                    if e.kind() != io::ErrorKind::WouldBlock {
                        return Err(e);
                    }
                    // A live guardian still owns this same inode. If its
                    // request was cleared, retire only our journal; never
                    // thaw a concurrently refrozen parent.
                    // The inode may be unlinked between open and pread.
                    // Only retire via the same locked journal/breach path below.
                    if candidate_read(&h.lease.path(), &current, "retire-bit", bit(&current))?
                        .is_some_and(|v| v != 0) {
                        return Ok(false);
                    }
                }
                Err(lookup) if !removed_group(&h.lease.path(), &h.ctrl, &lookup) => return Err(lookup),
                _ => {}
            }
            cgfreezer_stderr(format_args!(
                "CGFREEZER_UID_HOLD_RETIRED package={} uid={} reason={:?}",
                s.pkg,
                s.uid,
                e.kind()
            ));
            note_breach(&c.root, s.user, &s.pkg, "parent_hold_retired")?;
            // No write to either freezer. The old guardian checks this exact
            // journal identity before acting on EOF.
            leaf_guard::clear(&c.root, &h.lease)?;
            fs::remove_file(h.lease.journal(&c.root))?;
            sync_dir(&dir)?;
        }
    }
    let _ = h.guardian.shutdown(Shutdown::Both);
    s.renew_layout = Some(h.lease.layout);
    s.hold = None;
    Ok(false)
}
// Verify an exact member against its scope's journal and effective freezer state.
fn supplemental(hold: Option<&Hold>) -> bool {
    hold.is_some_and(|h| h.supplement)
}
fn admission(hold: Option<&Hold>) -> &'static str {
    if hold.is_some() && !supplemental(hold) { "PARENT" } else { "LEAF" }
}

fn held_pid_frozen(c: &Context, h: &Hold, pid: i32, birth: u64) -> io::Result<bool> {
    if supplemental(Some(h)) {
        return Ok(false); // Never skip the normal observer's leaf refresh.
    }
    effective_pid_frozen(c, h, pid, birth)
}

fn effective_pid_frozen(c: &Context, h: &Hold, pid: i32, birth: u64) -> io::Result<bool> {
    let group = h.lease.path();
    let Some(leaf) = cg_v2_dir_for_pid(pid) else {
        return Ok(false);
    };
    let mut guardian = [poll_fd(&h.guardian, 1)];
    if leaf == group
        || !leaf.starts_with(&group)
        || wait_ready(&mut guardian, 0)? != 0
        || h.lease.current(&c.root)?.as_ref() != Some(&h.lease)
        || !h.lease.same_inode(&control(&group)?)?
        || bit(&h.ctrl)? != 1
    {
        return Ok(false);
    }
    let mut events = File::open(group.join("cgroup.events"))?;
    let pinned = h.events.metadata()?;
    let fresh = events.metadata()?;
    if (fresh.dev(), fresh.ino()) != (pinned.dev(), pinned.ino())
        || parse_events_value(&read_events(&mut events)?, "frozen") != '1'
        || parse_events_value(&fs::read_to_string(leaf.join("cgroup.events"))?, "frozen") != '1'
        || cg_v2_dir_for_pid(pid).as_ref() != Some(&leaf)
        || parse_status_uid_c(pid) != h.lease.uid
        || !same_process(pid, birth)
    {
        return Ok(false);
    }
    Ok(true)
}

// EmptyLeaf is intentionally not coverage. A departed event may be
// invalidated only after the observer also proves the complete current
// package is absent. This read-only check cannot mint a frozen receipt.
fn empty_observer_idle(s: &Scope, uid: i32, token: i32) -> bool {
    s.backup_only && s.exclusive && !s.respawn_guard && !s.opaque
        && !s.role_writer && !s.promoted_writer && s.quiet_nonce.is_none()
        && uid == s.uid && app_uid(s.user, uid) && token > 0 && token == s.token
        && s.restart_recheck.is_none() && s.renew_layout.is_none() && !s.refresh_pending
        && s.pending_pids.is_empty() && s.attempts.is_empty()
        && s.write_attempt.is_none() && s.write_worker.is_none()
}

// After a successful observer refresh an inherited leaf has no independent
// thaw authority. Confirm its exact birth and ALL package leaves together.
// This cannot be used by SCOPE_PID_COVERED or the debounce path.
fn verify_supplement(c: &Context, s: &mut Scope, uid: i32, token: i32,
    members: &std::collections::BTreeMap<i32, u64>) -> io::Result<bool> {
    if members.is_empty() || !empty_observer_idle(s, uid, token) { return Ok(false); }
    let Some(h) = s.hold.as_ref().filter(|h| h.supplement) else { return Ok(false); };
    let l = h.lease.clone();
    if l.uid != uid || l.token != token || l.pkg != s.pkg || l.user != s.user
        || l.incarnation == 0 || l.boot != boot_id()? { return Ok(false); }
    // Every birth needs its own package identity (including DE owner
    // and SELinux domain for app zygotes), pinned leaf and kernel ack.
    let snapshot = |p: i32, b: u64| snapshot_for_uid(p, &l.pkg, l.user, Some(uid)).ok()
        .filter(|t| t.uid == uid && t.start_time == b
            && cg_v2_dir_for_pid(p) == Some(l.path().join(format!("pid_{p}"))));
    let mut before = Vec::with_capacity(members.len());
    for (&pid, &birth) in members {
        if pid <= 1 || birth == 0 { return Ok(false); }
        let Some(t) = snapshot(pid, birth) else { return Ok(false); };
        if !effective_pid_frozen(c, h, pid, birth)? { return Ok(false); }
        before.push(t);
    }
    if covered(c, s)? != Coverage::Frozen || !empty_observer_idle(s, uid, token) {
        return Ok(false);
    }
    let Some(h) = s.hold.as_ref().filter(|h| h.supplement && h.lease == l) else { return Ok(false); };
    h.check_ownership(c, false)?;
    for t in &before {
        let (p, b) = (t.pid, t.start_time);
        let Some(leaf) = s.leaves.iter().find(|v| v.frozen && v.pid == p && v.start == b) else {
            return Ok(false);
        };
        let dir = l.path().join(format!("pid_{p}"));
        let m = fs::metadata(dir.join("cgroup.freeze"))?;
        if leaf.path != dir || (leaf.dev, leaf.ino) != (m.dev(), m.ino())
            || !effective_pid_frozen(c, h, p, b)?
            || !snapshot(p, b).is_some_and(|now| t.same_as(&now)) {
            return Ok(false);
        }
    }
    Ok(true)
}

// A read-only inventory witness. Never grants write, thaw or archive authority.
// The coordinator separately checks for targets outside this subtree.
fn stable_parent(c: &Context, s: &Scope, members: &std::collections::BTreeMap<i32, u64>) -> io::Result<bool> {
    let at = Instant::now();
    let Some(h) = s.hold.as_ref().filter(|h| !h.supplement && h.isolated.is_empty()) else {
        return Ok(false);
    };
    let l = &h.lease;
    if members.is_empty() || s.supplement_only || l.uid != s.uid || l.token != s.token
        || l.pkg != s.pkg || l.user != s.user || l.incarnation == 0 || l.boot != boot_id()? {
        return Ok(false);
    }
    let group = l.path();
    h.check_ownership(c, false)?;
    if bit(&h.ctrl)? != 1 || !check_group_view(
        &group, s.uid, members.iter().map(|(&p, &b)| (p, b)).collect(), GroupView::StableParent,
    )? {
        return Ok(false);
    }
    let tree = at.elapsed();
    for (&pid, &birth) in members {
        if !snapshot_with_state(pid, &l.pkg, l.user, Some(l.uid), |_| {}).is_ok_and(|(t,state)|
            t.uid == l.uid && t.start_time == birth && !matches!(state, 'Z'|'X'|'x'|'-')
            && cg_v2_dir_for_pid(pid) == Some(group.join(format!("pid_{pid}"))))
            || !held_pid_frozen(c, h, pid, birth)? { return Ok(false); }
    }
    h.check_ownership(c, false)?;
    let held = bit(&h.ctrl)? == 1;
    if std::env::var_os("SB_GUARD_PROFILE").is_some() {
        guard_profile(format_args!("CGFREEZER_TREE treeUs={} identityUs={}", tree.as_micros(), (at.elapsed()-tree).as_micros()));
    }
    Ok(held)
}

fn observer_members(pid: i32, fields: &[&str]) -> io::Result<std::collections::BTreeMap<i32, u64>> {
    let Some((birth, more)) = fields.split_first() else { return Err(invalid()); };
    let mut members = std::collections::BTreeMap::new();
    let mut add = |p: i32, value: &str| {
        let b: u64 = value.parse().map_err(|_| invalid())?;
        if p <= 1 || b == 0 || members.insert(p, b).is_some() { return Err(invalid()); }
        Ok(())
    };
    add(pid, birth)?;
    for pair in more.chunks(2) {
        let [p, b] = pair else { return Err(invalid()); };
        add(p.parse().map_err(|_| invalid())?, b)?;
    }
    Ok(members)
}

#[test]
fn observer_members_require_complete_unique_births() {
    assert_eq!(observer_members(32, &["57", "33", "58", "41", "11"]).unwrap().len(), 3);
    for fields in [&[][..], &["10", "11"], &["1", "32", "4"], &["0"], &["1", "2", "0"], &["4", "1", "1"]] {
        assert!(observer_members(32, fields).is_err());
    }
}

fn supplement_name(pkg: &str, process: &str, helper: bool) -> bool {
    if !helper { return process == pkg; }
    matches!(process.strip_prefix(pkg), Some("_zygote" | "_zygote_native"))
}

fn empty_observer_proof(c: &Context, s: &Scope) -> io::Result<bool> {
    Ok(empty_inventory(c, s)? == "EMPTY_PAIR")
}

fn parent_change_pending(revents: i16) -> bool {
    // kernfs commonly returns POLLPRI together with POLLERR.
    matches!(revents, 2 | 10)
}

#[test]
fn parent_change_requires_priority_without_hangup_or_invalid_fd() {
    for mask in 0i16..64 {
        assert_eq!(parent_change_pending(mask), mask == 2 || mask == 10);
    }
}

// Neither a single EMPTY nor two adjacent kernel reads are a census.
// Only this sequence can mint EMPTY_PAIR. Never mask the first failure.
fn verify_empty_pair(
    mut kernel: impl FnMut() -> io::Result<&'static str>,
    mut inventory: impl FnMut() -> io::Result<&'static str>,
) -> io::Result<&'static str> {
    for step in 0..5 {
        match if step % 2 == 0 { kernel()? } else { inventory()? } {
            "EMPTY" => (),
            "EMPTY_PAIR" => return Err(invalid()),
            other => return Ok(other),
        }
    }
    Ok("EMPTY_PAIR")
}

#[test]
fn empty_pair_requires_two_complete_rounds_between_kernel_proofs() {
    use std::cell::RefCell;
    for fail in 0..=5 {
        for rejected in ["RESCAN reason=parent_event", "RESCAN reason=members", "HARD reason=request", "EMPTY_PAIR", "io"] {
            let order = RefCell::new(String::new());
            let sample = |kind| {
                let mut seq = order.borrow_mut();
                seq.push(kind);
                if seq.len() != fail + 1 { return Ok("EMPTY"); }
                if rejected == "io" { return Err(io::ErrorKind::PermissionDenied.into()); }
                Ok(rejected)
            };
            let result = verify_empty_pair(|| sample('k'), || sample('s'));
            assert_eq!(&*order.borrow(), &"ksksk"[..(fail + 1).min(5)]);
            if fail == 5 { assert_eq!(result.unwrap(), "EMPTY_PAIR"); }
            else if rejected == "io" { assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied); }
            else if rejected == "EMPTY_PAIR" { assert!(result.is_err()); }
            else { assert_eq!(result.unwrap(), rejected); }
        }
    }
}

// Restrict this conversion to cgroup reads. Missing process, journal or
// guardian evidence must never be converted into a successful inventory.
fn inventory_read<T>(group: &Path, ctrl: &File, result: io::Result<T>,
    intact: impl FnOnce() -> io::Result<bool>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if removed_group(group, ctrl, &e) && intact()? && removed_group(group, ctrl, &e) => Ok(None),
        Err(e) => Err(e),
    }
}

fn inventory_lease_intact(c: &Context, s: &Scope, h: &Hold) -> io::Result<bool> {
    let l = &h.lease;
    Ok(empty_observer_idle(s, s.uid, s.token) && !blocked()
        && l.user == s.user && l.uid == s.uid && l.pkg == s.pkg && l.token == s.token
        && l.incarnation != 0 && l.boot == boot_id()?
        && wait_ready(&mut [poll_fd(&h.guardian, 1)], 0)? == 0
        && l.current(&c.root)?.as_ref() == Some(l) && l.same_inode(&h.ctrl)?)
}

fn empty_inventory(c: &Context, s: &Scope) -> io::Result<&'static str> {
    let Some(h) = s.hold.as_ref() else { return Ok("HARD reason=ownership"); };
    let l = &h.lease;
    if l.user != s.user || l.uid != s.uid || l.pkg != s.pkg || l.token != s.token
        || l.incarnation == 0 || l.boot != boot_id()? { return Ok("HARD reason=ownership"); }
    let group = l.path();
    let absent = |pid| matches!(fs::symlink_metadata(format!("/proc/{pid}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound);
    let intact_for_rescan = || inventory_lease_intact(c, s, h);
    let membership = || inventory_read(&group, &h.ctrl,
        verify_group_membership(&group, s.uid, HashSet::new(), true), intact_for_rescan);
    let empty = || -> io::Result<&'static str> {
        let owner = h.check_ownership(c, false);
        let request = || inventory_read(&group, &h.ctrl, bit(&h.ctrl), intact_for_rescan);
        let events = || inventory_read(&group, &h.ctrl,
            fs::read_to_string(group.join("cgroup.events")), intact_for_rescan);
        let requested = match &owner {
            Ok(()) => match request()? {
                Some(value) => value == 1,
                None => return Ok("RESCAN reason=removed"),
            },
            Err(e) if removed_group(&group, &h.ctrl, e) && intact_for_rescan()?
                && removed_group(&group, &h.ctrl, e) => return Ok("RESCAN reason=removed"),
            Err(_) => false,
        };
        if !requested {
            // A kill can clear the bit just before kernfs unlinks the old
            // group. A clear alone never constitutes an empty receipt.
            let intact = || -> io::Result<bool> {
                Ok(wait_ready(&mut [poll_fd(&h.guardian, 1)], 0)? == 0
                    && l.current(&c.root)?.as_ref() == Some(l) && l.same_inode(&h.ctrl)?)
            };
            if !intact()? { return Ok("HARD reason=lease"); }
            if owner.is_ok() && empty_observer_idle(s, s.uid, s.token) {
                if request()? == Some(0)
                    && events()?.is_some_and(|v| populated_matches(&v, true)) {
                    // service() consumes this exact pinned notification under
                    // the same ledger lock. Waiting for unlink here can starve
                    // renewal when Android retains an empty UID directory.
                    // Invalidate the read window and yield; this is never an
                    // EMPTY receipt, a release or permission to write.
                    let started = Instant::now();
                    let deadline = started + Duration::from_millis(8);
                    // A retained UID directory need not disappear. Kernfs
                    // can publish POLLPRI *after* both the bit and populated
                    // have changed. A stale directory is never proof. Wait
                    // only for the pinned descriptors, watching the guardian
                    // too. Do not drain the event that service() must consume.
                    let mut fds = [poll_fd(&h.events, 2 | 8), poll_fd(&h.guardian, 1)];
                    wait_ready(&mut fds, 0)?;
                    let initial = fds[0].revents;
                    for pass in 0..2 {
                        if pass == 0 && initial == 0 && fds[1].revents == 0 {
                            // Some Android kernels defer the notification
                            // beyond the unlink window. Only for an idle,
                            // already empty backup, with no live known PID.
                            let wait_until = if h.isolated.iter().all(|v| absent(v.pid))
                                && s.leaves.iter().all(|v| absent(v.pid)) {
                                started + Duration::from_millis(24)
                            } else { deadline };
                            let ms = wait_until.saturating_duration_since(Instant::now()).as_millis() as i32;
                            wait_ready(&mut fds, ms)?;
                        } else if pass != 0 {
                            // A previously visible dying leaf may have left.
                            cgroup_lease::wait_for_unlink(&group, deadline);
                            wait_ready(&mut fds, 0)?;
                        }
                        if fds[1].revents != 0 { return Ok("HARD reason=lease"); }
                        let wake = fds[0].revents;
                        if wake != 0 && !parent_change_pending(wake) { break; }
                        let gone = parent_change_pending(wake) && h.isolated.iter().all(|v| absent(v.pid))
                            && s.leaves.iter().all(|v| absent(v.pid));
                        let clear = if gone {
                            let Some(clear) = membership()? else { return Ok("RESCAN reason=removed"); };
                            clear
                        } else { false };
                        if std::env::var_os("SB_GUARD_PROFILE").is_some() {
                            guard_profile(format_args!("CGFREEZER_EMPTY_WAKE initial={initial} revents={wake} pass={pass} gone={gone} clear={clear} waitUs={}", started.elapsed().as_micros()));
                        }
                        if clear && intact()? && h.check_ownership(c, false).is_ok()
                            && request()? == Some(0)
                            && events()?.is_some_and(|v| populated_matches(&v, true))
                        {
                            note_breach(&c.root, s.user, &s.pkg, "empty_parent_request_cleared")?;
                            return Ok("RESCAN reason=parent_event");
                        }
                    }
                }
                if inventory_read(&group, &h.ctrl, fs::symlink_metadata(&group), intact_for_rescan)?.is_none() {
                    return Ok("RESCAN reason=removed");
                }
            }
            if std::env::var_os("SB_GUARD_PROFILE").is_some() {
                let mut wake = [poll_fd(&h.events, 2 | 8)];
                let _ = wait_ready(&mut wake, 0);
                let events = fs::read_to_string(group.join("cgroup.events")).unwrap_or_default();
                guard_profile(format_args!(
                    "CGFREEZER_EMPTY_REJECT owner={} idle={} pending={} restart={} leaves={} live={} iso={} bit={:?} populated={} frozen={} wake={}",
                    owner.is_ok(), empty_observer_idle(s,s.uid,s.token), s.refresh_pending,
                    s.restart_recheck.is_some(), s.leaves.len(),
                    s.leaves.iter().filter(|l| !absent(l.pid)).count(),
                    h.isolated.iter().filter(|l| !absent(l.pid)).count(),
                    bit(&h.ctrl).ok(), parse_events_value(&events,"populated"),
                    parse_events_value(&events,"frozen"), wake[0].revents));
            }
            return Ok(if owner.is_err() { "HARD reason=control" } else { "HARD reason=request" });
        }
        let Some(events) = events()?
            else { return Ok("RESCAN reason=removed"); };
        if !populated_matches(&events, true) { return Ok("RESCAN reason=populated"); }
        if parse_events_value(&events, "frozen") != '1' { return Ok("RESCAN reason=freezing"); }
        if !h.isolated.iter().all(|v| absent(v.pid)) { return Ok("RESCAN reason=isolated"); }
        if !s.leaves.iter().all(|v| absent(v.pid)) { return Ok("RESCAN reason=leaf"); }
        Ok("EMPTY")
    };
    verify_empty_pair(empty, || {
        let members = scan_package_members(&s.pkg, s.user, s.uid, &group, None, MemberScan::Absence)?;
        if !members.empty() { return Ok("RESCAN reason=members"); }
        let Some(clear) = membership()? else { return Ok("RESCAN reason=removed"); };
        if !clear { return Ok("RESCAN reason=membership"); }
        Ok("EMPTY")
    })
}

fn sample_coverage(c: &Context, s: &mut Scope) -> io::Result<Coverage> {
    if s.opaque {
        return Ok(Coverage::Unsupported);
    }
    if s.hold.is_some() && !refresh_parent(c, s)? && s.renew_layout.is_none() {
        return Ok(Coverage::Exposed);
    }
    reacquire_parent(c, s)?;
    if s.restart_recheck.is_some() {
        return Ok(Coverage::Exposed);
    }
    // A supplement is not package coverage. Run the normal leaf scan,
    // including pending-birth reconciliation, even while this parent exists.
    if let Some(h) = s.hold.as_ref().filter(|h| !h.supplement) {
        // At an attempt boundary also verify no matching isolated/out-of-tree
        // process has appeared while the parent remained frozen.
        let group = h.lease.path();
        // A start callback can precede specialization. Keep that PID as a
        // barrier until it has gone, been reused, or joined the held subtree.
        s.pending_pids.retain(|pid, birth| {
            if matches!(fs::metadata(format!("/proc/{pid}")), Err(e) if e.kind() == io::ErrorKind::NotFound) {
                return false;
            }
            let current = read_proc_start_time(*pid);
            if current.is_some_and(|now| *birth != now) { return false; }
            !(current.is_some() && parse_status_uid_c(*pid) == s.uid
                && cg_v2_dir_for_pid(*pid).is_some_and(|d| d.starts_with(&group))
                && read_proc_start_time(*pid) == current)
        });
        if !s.pending_pids.is_empty() {
            return Ok(Coverage::Exposed);
        }
        // An app killed during capture leaves a still-frozen empty subtree.
        // The empty case checks both the package scan and the kernel's empty
        // membership within the same verification.
        return Ok(if package_contained(&s.pkg, s.user, s.uid, &group, true)? {
            Coverage::Frozen
        } else {
            Coverage::Exposed
        });
    }
    if !s.supplement_only && s.renew_layout.is_none() && s.pending_pids.is_empty() {
        return leaf_cover(c, s);
    }
    let coverage = match leaf_cover(c, s) {
        // A replacement leaf can vanish between the process and cgroup reads.
        Err(e) if e.kind() == io::ErrorKind::NotFound => Coverage::Exposed,
        result => result?,
    };
    // A replacement PID can already be safely frozen at its own leaf while
    // Android rebuilds the UID parent. Do not forget start events ahead of /proc.
    s.pending_pids.retain(|pid, birth| {
        if matches!(fs::symlink_metadata(format!("/proc/{pid}")), Err(e) if e.kind() == io::ErrorKind::NotFound) {
            return false;
        }
        let current = read_proc_start_time(*pid);
        !current.is_some_and(|now| now != *birth)
            && !(coverage == Coverage::Frozen
                && current == Some(*birth)
                && parse_status_uid_c(*pid) == s.uid
                && (s.leaves.iter().any(|leaf| leaf.pid == *pid && leaf.start == *birth && leaf.frozen)
                    || s.v1_window.as_ref().is_some_and(|window| window.covers_pid(*pid, *birth))))
    });
    Ok(
        if coverage == Coverage::Frozen
            && s.pending_pids.is_empty()
            && s.leaves.iter().all(|leaf| {
                let uid = parse_status_uid_c(leaf.pid);
                let exact = uid == s.uid || s.hold.as_ref().is_some_and(|h| h.supplement
                    && isolated_snapshot(c, leaf.pid, uid, &s.pkg, s.user, &h.lease.path())
                        .is_ok_and(|other| other.matches(leaf, uid)));
                exact && same_process(leaf.pid, leaf.start)
            })
        {
            Coverage::Frozen
        } else {
            Coverage::Exposed
        },
    )
}
// Only the daemon can renew the parent held by a previously admitted exclusive scope.
pub(crate) fn renew_on_refresh(pkg: &str, user: i32, busy: bool) -> io::Result<()> {
    let Some(c) = context() else { return Ok(()) };
    if blocked() {
        return Err(invalid());
    }
    with_ledger(|pool| {
        let Some(s) = pool
            .active
            .iter_mut()
            .find(|s| s.exclusive && s.user == user && s.pkg == pkg)
        else {
            return Ok(());
        };
        s.refresh_pending = busy;
        if busy {
            Ok(())
        } else {
            renew_parent_for_event(&c, s)
        }
    })
}

pub(crate) fn admits_event_refresh(pkg: &str, user: i32, token: i32, pid: i32, birth: u64) -> bool {
    SCOPES.with(|pool| {
        pool.try_borrow().is_ok_and(|pool| {
            pool.active.iter().any(|s| {
                s.user == user
                    && s.pkg == pkg
                    && s.token == token
                    && may_refresh_leaf_event(s)
                    && s.pending_pids.get(&pid) == Some(&birth)
                    && parse_status_uid_c(pid) == s.uid
                    && same_process(pid, birth)
                    && matches!(
                        cgfb_select_for_pid(pid, false),
                        CgFreezeBackend::V1 | CgFreezeBackend::V2
                    )
            })
        })
    })
}

// snapshot_for_uid already verified package membership. A real child
// invalidates the quiet window even if this particular request can only
// refresh the leader, or its cgroup backend no longer matches.
fn observe_leaf_identity(scope: &mut Scope, identity: &KillTarget, birth: u64, main_only: bool) -> bool {
    if identity.uid != scope.uid || identity.start_time != birth {
        return false;
    }
    if scope.respawn_guard {
        scope.quiet_nonce = None;
    }
    !main_only || identity.process == scope.pkg
}

// The exact leaf preflight runs in the daemon that owns the scope, so
// the caller need not send a separate observer registration round trip.
pub(crate) fn admit_observer_refresh(
    pkg: &str,
    user: i32,
    token: i32,
    pid: i32,
    birth: u64,
    backend: CgFreezeBackend,
    main_only: bool,
) -> Option<KillTarget> {
    if blocked() || birth == 0 {
        return None;
    }
    SCOPES.with(|pool| {
        let mut pool = pool.try_borrow_mut().ok()?;
        let Some(scope) = pool.active.iter_mut().find(|scope| {
            scope.user == user
                && scope.pkg == pkg
                && scope.token == token
                && may_refresh_leaf_event(scope)
        }) else {
            return None;
        };
        let identity = snapshot_for_uid(pid, pkg, user, Some(scope.uid)).ok()?;
        if !observe_leaf_identity(scope, &identity, birth, main_only)
            || cgfb_select_for_pid(pid, false) != backend
        {
            return None;
        }
        if scope.pending_pids.len() >= 256 && !scope.pending_pids.contains_key(&pid) {
            scope
                .pending_pids
                .retain(|pid, birth| !departed_pid(*pid, Some(*birth)));
            if scope.pending_pids.len() >= 256 {
                return None;
            }
        }
        scope.pending_pids.insert(pid, birth);
        Some(identity)
    })
}

// Only the sole idle backup owner can run a v1 event synchronously.
// Restore, active attempts and multi-package scopes keep isolated workers.
pub(crate) fn sole_idle_leaf_owner(pkg: &str, user: i32, token: i32) -> bool {
    SCOPES.with(|pool| {
        let Ok(pool) = pool.try_borrow() else {
            return false;
        };
        pool.active.len() == 1
            && pool.active.iter().any(|s| {
                s.pkg == pkg && s.user == user && s.token == token && may_refresh_leaf_event(s)
            })
    })
}

// A child may follow transient argv only in an idle restore guard.
// This permits waiting only. The caller must still verify the full identity.
pub(crate) fn can_follow_rename(t: &KillTarget) -> bool {
    idle_respawn_owner(t) || (!t.process.contains(':') && sole_idle_pid_owner(t))
}

fn sole_idle_pid_owner(t: &KillTarget) -> bool {
    SCOPES.with(|pool| {
        let Ok(pool) = pool.try_borrow() else {
            return false;
        };
        pool.active.len() == 1
            && pool.active.iter().any(|s| {
                s.uid == t.uid
                    && s.pkg == t.process
                    && may_refresh_leaf_event(s)
                    && s.pending_pids.get(&t.pid) == Some(&t.start_time)
            })
    })
}

// A snapshot and a callback must resolve the same unique idle restore
// owner. Neither an app-specific suffix nor the number of deferred apps
// changes admission. A pending identity is not a frozen receipt.
fn respawn_index(scopes: &[Scope], t: &KillTarget) -> Option<usize> {
    let i = scopes.iter().position(|s| s.uid == t.uid)?;
    let s = &scopes[i];
    if t.pid <= 1 || t.start_time == 0 || !app_uid(s.user, t.uid)
        || s.user != t.uid / 100000 || s.token <= 0 || !s.respawn_guard
        || s.opaque || s.opaque_stop || s.backup_only || s.role_writer
        || s.promoted_writer || s.quiet_nonce.is_some() || !may_refresh_leaf_event(s)
        || !distinct_idle_siblings(scopes, i, t)
        || s.pending_pids.get(&t.pid).is_some_and(|birth| *birth != t.start_time)
        || s.leaves.iter().any(|l| l.pid == t.pid)
    { return None; }
    if t.process != s.pkg {
        let suffix = t.process.strip_prefix(&s.pkg)?.strip_prefix(':')?;
        if suffix.is_empty() || suffix.contains(':') { return None; }
    }
    Some(i)
}

fn distinct_idle_siblings(scopes: &[Scope], i: usize, t: &KillTarget) -> bool {
    let owner = &scopes[i];
    scopes.iter().enumerate().all(|(j, s)| j == i || (
        s.uid != t.uid && s.user == owner.user && app_uid(s.user, s.uid)
        && s.pkg != owner.pkg && s.token > 0 && s.token != owner.token
        && (s.respawn_guard || s.opaque_stop) && !s.backup_only
        && !s.promoted_writer && s.quiet_nonce.is_none() && s.attempts.is_empty()
        && s.write_attempt.is_none() && s.write_worker.is_none()
        && !s.pending_pids.contains_key(&t.pid) && s.leaves.iter().all(|l| l.pid != t.pid)
    ))
}

// Authorizes only waiting for the same, independently observed member.
// Never registers a pending PID, promotes a writer or grants coverage.
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
pub(crate) fn scanned_member_owner(t: &KillTarget) -> Option<i32> {
    SCOPES.with(|pool| {
        let ledger = pool.try_borrow().ok()?;
        let s = &ledger.active[respawn_index(&ledger.active, t)?];
        Some(s.token)
    })
}

#[cfg(all(target_os = "android", target_arch = "aarch64"))]
fn idle_backup_publication(s: &Scope, t: &KillTarget) -> bool {
    s.backup_only && s.exclusive && app_uid(s.user, s.uid) && s.uid == t.uid
        && s.token > 0 && s.user == t.uid / 100000 && t.pid > 1 && t.start_time != 0
        && !s.respawn_guard && !s.role_writer && !s.promoted_writer && !s.opaque && !s.opaque_stop
        && s.quiet_nonce.is_none() && s.write_worker.is_none() && s.write_attempt.is_none()
        && s.attempts.is_empty() && s.hold.is_none()
        && s.pending_pids.get(&t.pid).is_none_or(|birth| *birth == t.start_time)
        && s.leaves.iter().all(|l| l.pid != t.pid)
}

// A USAP can be much older than the publication race. Only the time we
// parked this exact child is relevant. It carries no ownership, permission
// to retry, or evidence of a successful freeze.
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
pub(crate) fn parked_publication_hint(t: &KillTarget) -> Option<Instant> {
    SCOPES.with(|pool| {
        let ledger = pool.try_borrow().ok()?;
        let [s] = ledger.active.as_slice() else { return None; };
        let w = s.restart_recheck.as_ref()?;
        let h = w.parked.as_ref()?;
        if !idle_backup_publication(s, t) || s.v1_window.is_some() || s.pkg != t.process
            || w.pid != t.pid || w.birth != t.start_time || h.lease.token != s.token
            || h.lease.uid != s.uid || h.lease.user != s.user || h.lease.pkg != s.pkg
            || s.renew_layout != Some(h.lease.layout)
            || !matches!(pidfd_exited(w.death.as_ref()?, 0), Ok(false))
        { return None; }
        Some(w.yielded)
    })
}

// An idle backup can see the final argv twice around specialization too.
// This token is ONLY for waiting on the unmutated, independently scanned
// child before Binder. Do not admit an event, register a PID, follow a
// post-write rename, or borrow authority from an idle restore scope.
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
pub(crate) fn backup_publication_owner(t: &KillTarget) -> Option<i32> {
    SCOPES.with(|pool| {
        let ledger = pool.try_borrow().ok()?;
        let [s] = ledger.active.as_slice() else { return None; };
        if s.restart_recheck.is_some() || !idle_backup_publication(s, t) { return None; }
        if t.process != s.pkg {
            let suffix = t.process.strip_prefix(&s.pkg)?.strip_prefix(':')?;
            if suffix.is_empty() || suffix.contains(':') { return None; }
        }
        Some(s.token)
    })
}

// The UID scan can reach any member before its callback. Register only
// two independently matching snapshots. The normal journal, rollback and
// final kernel checks are still required, including on a parallel pass.
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
pub(crate) fn track_scanned_member(scanned: &KillTarget, current: &KillTarget) -> bool {
    if !scanned.same_as(current) { return false; }
    SCOPES.with(|pool| {
        let Ok(mut ledger) = pool.try_borrow_mut() else { return false; };
        let Some(i) = respawn_index(&ledger.active, current) else { return false; };
        let scope = &mut ledger.active[i];
        if scope.pending_pids.len() >= 256 || scope.pending_pids.contains_key(&current.pid) {
            return false;
        }
        scope.pending_pids.insert(current.pid, current.start_time);
        true
    })
}

pub(crate) fn idle_respawn_owner(t: &KillTarget) -> bool {
    SCOPES.with(|pool| pool.try_borrow().is_ok_and(|p| {
        let Some(i) = respawn_index(&p.active, t) else { return false; };
        let s = &p.active[i];
        s.pending_pids.get(&t.pid) == Some(&t.start_time)
    }))
}

fn may_refresh_leaf_event(s: &Scope) -> bool {
    s.exclusive
        && (s.backup_only || s.respawn_guard)
        && s.hold.is_none()
        && s.renew_layout.is_none()
        && s.attempts.is_empty()
        && s.write_attempt.is_none()
        && s.write_worker.is_none()
}

fn v1_fatal_signal_pending(status: &str) -> bool {
    const SIGKILL_MASK: u64 = 1 << 8;
    ["SigPnd:", "ShdPnd:"].iter().all(|key| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(*key))
            .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
            .is_some_and(|mask| mask & SIGKILL_MASK != 0)
    })
}

#[test]
fn v1_killed_member_requires_both_fatal_signal_masks() {
    assert!(v1_fatal_signal_pending(
        "SigPnd:\t0000000000000100\nShdPnd:\t0000000000000100\n"
    ));
    assert!(!v1_fatal_signal_pending(
        "SigPnd:\t0000000000000100\nShdPnd:\t0000000000000000\n"
    ));
    assert!(!v1_fatal_signal_pending("ShdPnd:\t0000000000000100\n"));
    assert!(!v1_fatal_signal_pending(
        "SigPnd:\t0000000000000001\nShdPnd:\t0000000000000001\n"
    ));
}

fn release_v1_killed_member(s: &mut Scope, pid: i32, birth: u64) -> io::Result<bool> {
    if !may_refresh_leaf_event(s) { return Ok(false); }
    release_v1_member(s, pid, birth)
}

fn opaque_stop_idle(s: &Scope) -> bool {
    s.opaque_stop && s.opaque && !s.exclusive && !s.respawn_guard && !s.backup_only
        && !s.role_writer && !s.promoted_writer && s.hold.is_none() && s.renew_layout.is_none()
        && s.quiet_nonce.is_none() && s.restart_recheck.is_none() && s.v1_window.is_none()
        && s.write_attempt.is_none() && s.write_worker.is_none() && s.attempts.is_empty()
        && !s.refresh_pending && s.token > 0 && app_uid(s.user, s.uid)
}

// The in-process v1 watcher sees our intentional THAWED as soon as the write
// returns. Serialize its last validation/write with the fatal release. Never
// use the coordinator lock here: it may be waiting for the scope thread.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(in super::super) struct V1Control {
    token: i32,
    uid: i32,
    pid: i32,
    birth: u64,
    dev: u64,
    ino: u64,
}

static V1_DRAINING: std::sync::Mutex<std::collections::BTreeSet<V1Control>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

// Owned only by the existing scope cleanup queue, never a freeze or exit receipt.
struct RetiringV1(V1Control);

impl Drop for RetiringV1 {
    fn drop(&mut self) {
        V1_DRAINING.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

impl V1Control {
    pub(in super::super) fn pinned(
        token: i32, uid: i32, pid: i32, birth: u64, file: &File,
    ) -> io::Result<Self> {
        let meta = file.metadata()?;
        Ok(Self { token, uid, pid, birth, dev: meta.dev(), ino: meta.ino() })
    }

    fn retire(self, release: impl FnOnce() -> io::Result<bool>) -> io::Result<Option<RetiringV1>> {
        let mut retiring = V1_DRAINING.lock().map_err(|_| invalid())?;
        if retiring.contains(&self) || !release()? {
            return Ok(None);
        }
        retiring.insert(self);
        Ok(Some(RetiringV1(self)))
    }

    pub(in super::super) fn unless_retiring<T>(self, repair: impl FnOnce() -> T) -> Option<T> {
        let retiring = V1_DRAINING.lock().unwrap_or_else(|e| e.into_inner());
        (!retiring.contains(&self)).then(repair)
    }
}

#[test]
fn v1_retirement_excludes_only_the_successfully_released_control() {
    let key = V1Control { token: 51, uid: 10094, pid: 13215, birth: 6043587, dev: 9, ino: 42 };
    assert!(key.retire(|| Ok(false)).unwrap().is_none());
    assert!(key.retire(|| Err(invalid())).is_err());
    assert_eq!(key.unless_retiring(|| V1_DRAINING.try_lock().is_err()), Some(true));
    let ticket = key.retire(|| Ok(true)).unwrap().unwrap();
    assert_eq!(key.unless_retiring(|| true), None);
    assert!(key.retire(|| panic!("duplicate release")).unwrap().is_none());
    for other in [
        V1Control { token: 52, ..key }, V1Control { uid: 10095, ..key },
        V1Control { pid: 13216, ..key }, V1Control { birth: key.birth + 1, ..key },
        V1Control { dev: 10, ..key }, V1Control { ino: 43, ..key },
    ] {
        assert_eq!(other.unless_retiring(|| true), Some(true));
    }
    drop(ticket);
    assert_eq!(key.unless_retiring(|| true), Some(true));
}

#[test]
fn v1_watcher_sees_the_outcome_of_the_inflight_thaw() {
    let key = V1Control { token: 91, uid: 10101, pid: 120, birth: 139, dev: 12, ino: 80 };
    for released in [false, true] {
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::sync_channel(0);
            let owner = scope.spawn(move || key.retire(|| {
                // The write is visible but its result has not been published yet.
                tx.send(()).unwrap();
                Ok(released)
            }).unwrap());
            rx.recv().unwrap();
            let repair = key.unless_retiring(|| true);
            let ticket = owner.join().unwrap();
            assert_eq!(ticket.is_some(), released);
            assert_eq!(repair.is_some(), !released);
        });
    }
}

fn release_v1_member(s: &mut Scope, pid: i32, birth: u64) -> io::Result<bool> {
    if birth == 0
        || !same_process(pid, birth)
        || parse_status_uid_c(pid) != s.uid
        || cgfb_select_for_pid(pid, false) != CgFreezeBackend::V1
    {
        return Ok(false);
    }
    let Some(mount) = find_v1_freezer_mount() else {
        return Ok(false);
    };
    let directory = PathBuf::from(format!("{mount}/speedbackup_frozen_{pid}"));
    let directory_identity = directory.metadata()?;
    let pinned = fs::OpenOptions::new().write(true)
        .custom_flags(libc::O_NOFOLLOW).open(directory.join("freezer.state"))?;
    let control = V1Control::pinned(s.token, s.uid, pid, birth, &pinned)?;
    let Some(retired) = control.retire(|| release_v1_fatal(&directory, &pinned, pid, s.uid, birth))? else {
        return Ok(false);
    };
    s.retiring_v1_groups.push((directory, directory_identity.dev(), directory_identity.ino(), retired));
    Ok(true)
}

// Only proof that our SIGKILL-only v1 release is draining. This is
// never authority to cover, re-freeze or thaw anything. Both control and
// directory must still be the exact inodes retained by this live scope.
pub(in super::super) fn draining_v1(
    pkg: &str, t: &KillTarget, procs: &Path,
) -> Option<V1Control> {
    let dir = procs.parent()?;
    let meta = fs::symlink_metadata(dir).ok().filter(|m| m.is_dir())?;
    let state = fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW)
        .open(dir.join("freezer.state")).ok()?;
    SCOPES.with(|pool| {
        let ledger = pool.try_borrow().ok()?;
        let [s] = ledger.active.as_slice() else { return None; };
        if s.pkg != pkg || !may_refresh_leaf_event(s)
            || !empty_observer_idle(s, t.uid, s.token) || t.pid <= 1 || t.start_time == 0
        { return None; }
        let key = V1Control::pinned(s.token, s.uid, t.pid, t.start_time, &state).ok()?;
        s.retiring_v1_groups.iter().any(|(path, dev, ino, old)|
            path == dir && *dev == meta.dev() && *ino == meta.ino() && old.0 == key
        ).then_some(key)
    })
}

fn exact_thread_uid(status: &str, pid: i32, uid: i32) -> bool {
    let field = |key: &str| status.lines().find_map(|l| l.strip_prefix(key));
    field("Tgid:").and_then(|v| v.trim().parse::<i32>().ok()) == Some(pid)
        && field("Uid:").is_some_and(|v| {
            let mut ids = v.split_whitespace();
            (0..4).all(|_| ids.next().and_then(|s| s.parse::<i32>().ok()) == Some(uid))
                && ids.next().is_none()
        })
}

fn fatal_v1_thread(status: &str, pid: i32, uid: i32) -> bool {
    exact_thread_uid(status, pid, uid) && v1_fatal_signal_pending(status)
}

#[test]
fn fatal_release_requires_exact_thread_credentials() {
    let ok = "Tgid: 83\nUid: 10123 10123 10123 10123\nSigPnd: 100\nShdPnd: 100\n";
    assert!(fatal_v1_thread(ok,83,10123));
    for bad in [ok.replace("83","84"),ok.replacen("10123","0",1),ok.replace(" 10123\n","\n"),
                ok.replace("SigPnd: 100","SigPnd: 0"),ok.replace("ShdPnd: 100","")] {
        assert!(!fatal_v1_thread(&bad,83,10123));
    }
}

// A dead leader can already be back in the root cgroup while its
// SIGKILL-pending threads remain frozen. The dedicated control must
// belong to the caller's attach or an owned, birth-checked receipt.
pub(in super::super) fn release_v1_fatal(
    directory: &Path, pinned: &fs::File, pid: i32, uid: i32, birth: u64,
) -> io::Result<bool> {
    let membership = format!("/speedbackup_frozen_{pid}");
    let dir = fs::OpenOptions::new().read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(directory)?;
    let expected = dir.metadata()?;
    let root = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
    let control = root.join("freezer.state");
    let identity = pinned.metadata()?;
    let valid = || -> io::Result<bool> {
        let named = fs::symlink_metadata(directory)?;
        let current = fs::symlink_metadata(&control)?;
        let leader = parse_v1_freezer_relpath(pid);
        let detached = leader.as_deref() == Some("/") && proc_state_char_rs(pid) == 'Z';
        Ok(pid > 1 && birth > 0 && uid % 100000 >= 10000
            && named.dev() == expected.dev() && named.ino() == expected.ino()
            && directory.file_name() == Some(std::ffi::OsStr::new(&membership[1..]))
            && same_process(pid, birth) && parse_status_uid_c(pid) == uid
            && (leader.as_deref() == Some(&membership) || detached)
            && current.dev() == identity.dev() && current.ino() == identity.ino()
            && normalize_v1_state(&fs::read_to_string(&control)?) == '1')
    };
    if !valid()? { return Ok(false); }
    for entry in fs::read_dir(&root)? {
        if entry?.file_type()?.is_dir() { return Ok(false); }
    }
    let members = fs::read_to_string(root.join("cgroup.procs"))?;
    let tasks = fs::read_to_string(root.join("tasks"))?;
    if members.trim() != pid.to_string() || tasks.trim().is_empty() { return Ok(false); }
    for task in tasks.split_whitespace() {
        let Ok(tid) = task.parse::<i32>() else { return Ok(false); };
        if tid <= 1 || parse_v1_freezer_relpath(tid).as_deref() != Some(&membership)
            || !fs::read_to_string(format!("/proc/{tid}/status"))
                .is_ok_and(|s| fatal_v1_thread(&s, pid, uid))
        { return Ok(false); }
    }
    if fs::read_to_string(root.join("tasks"))? != tasks
        || fs::read_to_string(root.join("cgroup.procs"))? != members
        || !valid()?
    { return Ok(false); }
    if pinned.write_at(b"THAWED\n", 0)? != 7 {
        return Err(io::ErrorKind::WriteZero.into());
    }
    Ok(true)
}

fn clean_retired_v1_groups(s: &mut Scope) {
    s.retiring_v1_groups.retain(|(path, dev, ino, _retired)| {
        if !fs::metadata(path).is_ok_and(|current| current.dev() == *dev && current.ino() == *ino) {
            return false;
        }
        match fs::remove_dir(path) {
            Err(e) if matches!(e.raw_os_error(), Some(16 | 39)) => true, // EBUSY / ENOTEMPTY
            _ => false,
        }
    });
}
fn renew_parent_for_event(c: &Context, s: &mut Scope) -> io::Result<()> {
    if s.hold.is_some() {
        refresh_parent(c, s)?;
    }
    reacquire_parent(c, s)?;
    yield_parent_for_specialization(c, s)
}

// Both exclusive and supplemental parents can trap a child before argv
// publication. Neither may prevent the mandatory UID inventory. A hint
// can request a wait, but only a fresh, exact package snapshot can end it.
fn transient_child_name(name: &str) -> bool {
    matches!(name, "<pre-initialized>" | "usap64" | "usap32" | "zygote64" | "zygote")
}

fn rearm_name(l: &Lease, w: &RestartRecheck) -> Option<KillTarget> {
    let t = snapshot_for_uid(w.pid, &l.pkg, l.user, Some(l.uid)).ok()?;
    (t.start_time == w.birth && t.uid == l.uid
        && cg_v2_dir_for_pid(w.pid) == Some(l.path().join(format!("pid_{}", w.pid)))
        && same_process(w.pid, w.birth)).then_some(t)
}

fn temporary_child(l: &Lease, w: &RestartRecheck) -> bool {
    let pid = w.pid;
    w.death.as_ref().is_some_and(|fd| matches!(pidfd_exited(fd, 0), Ok(false)))
        && same_process(pid, w.birth)
        && cg_v2_dir_for_pid(pid) == Some(l.path().join(format!("pid_{pid}")))
        && fs::read_to_string(format!("/proc/{pid}/status"))
            .is_ok_and(|s| exact_thread_uid(&s, pid, l.uid))
        && read_cmdline_c(pid, 512).is_some_and(|s| transient_child_name(&s))
        && same_process(pid, w.birth)
}

// No active archive, only the original parked UID and original pidfd.
// Subscribe before re-reading to cover rename between the two snapshots.
fn await_supplement_name(h: &Hold, w: &RestartRecheck) -> Option<KillTarget> {
    if let Some(t) = rearm_name(&h.lease, w) { return Some(t); }
    if !temporary_child(&h.lease, w) { return None; }
    let start = Instant::now();
    let budget = Duration::from_millis(32);
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    let mut notify = task_rename_events::LeaderRename::arm(w.pid);
    let mut result = None;
    for delay in [0, 100, 250, 500, 1000, 2000, 4000, 8000, 12000] {
        let left = budget.saturating_sub(start.elapsed());
        if left.is_zero() { break; }
        if delay != 0 {
            let timeout = left.min(Duration::from_micros(delay));
            #[cfg(all(target_os = "android", target_arch = "aarch64"))]
            if let Some(event) = notify.as_mut().filter(|_| timeout.as_millis() > 0) {
                let _ = event.changed(w.pid, h.guardian.as_raw_fd(), timeout);
            } else { std::thread::sleep(timeout); }
            #[cfg(not(all(target_os = "android", target_arch = "aarch64")))]
            std::thread::sleep(timeout);
        }
        result = rearm_name(&h.lease, w);
        if result.is_some() || !temporary_child(&h.lease, w) { break; }
    }
    log_restart_boundary(log::Level::Info, format_args!(
        "CGFREEZER_SUPPLEMENT_NAME pid={} verified={} elapsedUs={}",
        w.pid, result.is_some(), start.elapsed().as_micros()));
    result
}

#[test]
fn supplement_name_wait_rejects_foreign_and_incomplete_identity() {
    assert!(transient_child_name("<pre-initialized>"));
    assert!(transient_child_name("usap64"));
    for name in ["", "a.b", "a.b:other", "zygote-other", "<pre-initialized>x"] {
        assert!(!transient_child_name(name));
    }
    let ok = "Tgid: 81\nUid: 10100 10100 10100 10100\n";
    assert!(exact_thread_uid(ok, 81, 10100));
    assert!(!exact_thread_uid(ok, 82, 10100));
    for bad in [ok.replacen("10100", "0", 1), ok.replace(" 10100\n", "\n"), ok.replace(" 10100\n"," 10100 0\n")] {
        assert!(!exact_thread_uid(&bad, 81, 10100));
    }
}

// Notification only. Never certify the parent or accept a stale pidfd.
fn specialization_published(uid: i32, mut live: impl FnMut() -> bool, read_uid: impl FnOnce() -> i32) -> bool {
    live() && read_uid() == uid && live()
}

#[test]
fn parked_uid_wake_requires_the_same_incarnation_across_publication() {
    assert!(!specialization_published(10123, || false, || panic!("dead PID")));
    assert!(!specialization_published(10123, || true, || 0));
    assert!(!specialization_published(10123, || true, || 10124));
    let mut live = [true, false].into_iter();
    assert!(!specialization_published(10123, || live.next().unwrap(), || 10123));
    assert!(specialization_published(10123, || true, || 10123));
}

fn parked_uid_hint(wait: &mut RestartRecheck, uid: i32) -> bool {
    let Some(fd) = &wait.death else { return false; };
    let (pid, birth) = (wait.pid, wait.birth);
    let live = || same_process(pid, birth) && matches!(pidfd_exited(fd, 0), Ok(false));
    // An early task_rename can precede setuid. Rearm before checking again.
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    if wait.rename.is_none() && live() && parse_status_uid_c(pid) == 0 {
        wait.rename = task_rename_events::RenameWake::arm(pid);
        if wait.rename.is_none() {
            // No tracepoint: share one bounded budget, outside the journal lock.
            let until = wait.yielded + Duration::from_millis(32);
            if Instant::now() < until {
                task_rename_events::wait_publication(pid, until,
                    || live() && parse_status_uid_c(pid) == 0);
            }
        }
    }
    specialization_published(uid, live, || parse_status_uid_c(pid))
}

fn reacquire_parent(c: &Context, s: &mut Scope) -> io::Result<()> {
    if let Some(wait) = &mut s.restart_recheck {
        if wait.death.is_some()
            && same_process(wait.pid, wait.birth)
            && parse_status_uid_c(wait.pid) != s.uid
            && !parked_uid_hint(wait, s.uid)
        {
            return Ok(());
        }
    }
    if let Some(layout) = s.renew_layout {
        if s.restart_recheck.is_some() && (!s.backup_only || !s.exclusive
            || !s.attempts.is_empty() || s.write_attempt.is_some() || s.write_worker.is_some()) {
            return Ok(());
        }
        let parked = s
            .restart_recheck
            .as_mut()
            .and_then(|wait| wait.parked.take());
        if let Some(mut hold) = parked {
            let wait = s.restart_recheck.as_ref().ok_or_else(invalid)?;
            // Only pending rechecks retain PID protection. On a terminal
            // error release/retire also recover the pins under the journal lock.
            let mut waiting_for_name = false;
            match hold.refreeze(c, wait, &mut waiting_for_name) {
                Ok(true) => s.hold = Some(hold),
                Ok(false) => {
                    let wait = s.restart_recheck.as_mut().ok_or_else(invalid)?;
                    // A name published after the bounded wait must still
                    // wake the daemon, even when AMS already sent bound.
                    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
                    if waiting_for_name && wait.death.is_some() {
                        wait.rename = task_rename_events::RenameWake::arm(wait.pid);
                        if rearm_name(&hold.lease, wait).is_some() { s.refresh_pending = true; }
                    }
                    wait.parked = Some(hold);
                    return Ok(());
                }
                Err(e) => {
                    release(&c.root, &hold.lease, Some(&hold.ctrl))?;
                    hold.retire_parked(c)?;
                    if e.kind() != io::ErrorKind::NotFound {
                        return Err(e);
                    }
                }
            }
        }
        if s.hold.is_none() {
            // No parent receipt is permitted while a pre-specialization
            // child is parked. Keep sibling pins on the original guardian.
            let allow_park = can_park_renewal(s);
            s.hold = Hold::acquire(c, s.user, &s.pkg, s.uid, s.token, Some(layout),
                s.backup_only && s.supplement_only, false,
                allow_park.then_some(&mut s.restart_recheck))?;
            if allow_park {
                if let Some(wait) = &mut s.restart_recheck {
                    s.refresh_pending |= parked_uid_hint(wait, s.uid);
                }
            }
            if let Some(hold) = &mut s.hold {
                hold.supplement |= s.supplement_only;
            }
        }
        if s.hold.is_some() {
            // Switching from leaf watches to the parent is a new boundary.
            if !s.attempts.is_empty() {
                note_breach(&c.root, s.user, &s.pkg, "parent_reacquired_during_attempt")?;
            }
            if !supplemental(s.hold.as_ref()) { s.leaves.clear(); }
            s.renew_layout = None;
            if let Some(wait) = s.restart_recheck.take() {
                s.refresh_pending = false;
                log_restart_boundary(log::Level::Info, format_args!(
                    "CGFREEZER_UID_HOLD_REACQUIRED package={} uid={} frozen=1 yieldToVerifiedMs={}",
                    s.pkg,
                    s.uid,
                    wait.yielded.elapsed().as_millis()
                ));
            }
        }
    }
    Ok(())
}

// Some Android builds place a zygote child in the app subtree before it
// changes UID. The parent's freezer then prevents that child from ever
// completing specialization. Only yield our own hold, with no strict reader or writer armed.
fn blocked_specialization(group: &Path) -> io::Result<Option<(i32, u64)>> {
    pending_specialization(group, None)
}

// An uncommitted replacement can stop between setuid and argv publication.
// The rollback must still release the parent, but can preserve independently
// verified siblings under the original guardian. Never arm this child here.
fn publishing_member(status: &str, pid: i32, uid: i32, name: &str, members: &str) -> bool {
    pid > 1 && exact_thread_uid(status, pid, uid)
        && transient_child_name(name) && members.trim() == pid.to_string()
}

#[test]
fn renewal_requires_exact_publication_hint_and_single_leaf() {
    let ok = "Tgid: 83\nUid: 10123 10123 10123 10123\n";
    assert!(publishing_member(ok,83,10123,"<pre-initialized>","83\n"));
    for bad in ["Tgid: 83\nUid: 10123 0 10123 10123", "Tgid: 84\nUid: 10123 10123 10123 10123",
                "Tgid: 83\nUid: 10123 10123 10123"] {
        assert!(!publishing_member(bad,83,10123,"<pre-initialized>","83"));
    }
    assert!(!publishing_member(ok,83,10123,"a.b:child","83"));
    assert!(!publishing_member(ok,83,10123,"<pre-initialized>","83 84"));
}

// Some kernels report get_signal while the uid-0 fork is frozen.
// A wait channel alone is never evidence of a frozen zygote.
fn trapped_zygote(leaf_bit: Option<u8>, status: &str, pid: i32, name: &str, members: &str, events: &str) -> bool {
    // Only inherited suspension can be resolved by parking the parent.
    // A leaf with its own freeze request stays under its original owner.
    leaf_bit == Some(0) && matches!(name, "zygote" | "zygote64" | "usap32" | "usap64")
        && publishing_member(status, pid, 0, name, members)
        && populated_matches(events, false)
        && events.lines().filter(|l| l.split_whitespace().next() == Some("frozen"))
            .eq(["frozen 1"])
}

#[test]
fn get_signal_requires_single_frozen_zygote() {
    let root = "Tgid: 83\nUid: 0 0 0 0\n";
    let frozen = "populated 1\nfrozen 1\n";
    assert!(trapped_zygote(Some(0),root,83,"zygote64","83\n",frozen));
    for bit in [None, Some(1)] {
        assert!(!trapped_zygote(bit,root,83,"zygote64","83",frozen));
    }
    for events in ["", "populated 0\nfrozen 1", "populated 1\nfrozen 0", "populated 1\nfrozen 1\nfrozen 0"] {
        assert!(!trapped_zygote(Some(0),root,83,"zygote64","83",events));
    }
    assert!(!trapped_zygote(Some(0),root,83,"qq","83",frozen));
    assert!(!trapped_zygote(Some(0),root,83,"zygote64","83 84",frozen));
    assert!(!trapped_zygote(Some(0),"Tgid: 83\nUid: 0 0 1 0\n",83,"zygote64","83",frozen));
}

fn pending_specialization(group: &Path, publishing: Option<i32>) -> io::Result<Option<(i32, u64)>> {
    for entry in fs::read_dir(group)? {
        let entry = entry?;
        let leaf = entry.path();
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix("pid_"))
            .and_then(|name| name.parse::<i32>().ok())
        else {
            continue;
        };
        let Some(birth) = read_proc_start_time(pid) else {
            continue;
        };
        let waiting = match publishing {
            None => parse_status_uid_c(pid) == 0
                && fs::read_to_string(format!("/proc/{pid}/wchan"))
                    .is_ok_and(|state| match state.trim() {
                        "do_freezer_trap" => true,
                        "get_signal" => fs::read_to_string(format!("/proc/{pid}/status")).is_ok_and(|status|
                                read_cmdline_c(pid, 512).is_some_and(|name|
                                fs::read_to_string(leaf.join("cgroup.procs")).is_ok_and(|members|
                                fs::read_to_string(leaf.join("cgroup.events")).is_ok_and(|events|
                                    trapped_zygote(control(&leaf).and_then(|f| bit(&f)).ok(), &status, pid, &name, &members, &events))))),
                        _ => false,
                    }),
            Some(uid) => parse_status_uid_c(pid) == uid
                && fs::read_to_string(format!("/proc/{pid}/status")).is_ok_and(|status|
                    read_cmdline_c(pid, 512).is_some_and(|name|
                        fs::read_to_string(leaf.join("cgroup.procs")).is_ok_and(|members|
                            publishing_member(&status, pid, uid, &name, &members))))
                && control(&leaf).and_then(|f| bit(&f)).is_ok_and(|b| b == 0),
        };
        if !waiting || cg_v2_dir_for_pid(pid).as_ref() != Some(&leaf)
            || !same_process(pid, birth)
        {
            continue;
        }
        return Ok(Some((pid, birth)));
    }
    Ok(None)
}

fn yield_parent_for_specialization(c: &Context, s: &mut Scope) -> io::Result<()> {
    if !s.backup_only || !s.exclusive || !s.attempts.is_empty() || s.write_attempt.is_some() || s.write_worker.is_some() {
        return Ok(());
    }
    if let Some(h) = s.hold.as_mut() {
        // A live parent can also catch the child after setuid but before
        // argv publication. Use the same protected transfer as renewal.
        let mut publishing = None;
        let mut candidate = blocked_specialization(&h.lease.path());
        if matches!(candidate, Ok(None)) && !s.opaque && !s.respawn_guard
            && !s.role_writer && !s.promoted_writer && s.quiet_nonce.is_none()
            && s.restart_recheck.is_none() && s.renew_layout.is_none() && s.token > 0
        {
            publishing = Some(s.uid);
            candidate = pending_specialization(&h.lease.path(), publishing);
        }
        let pid = match candidate {
            Ok(Some(pid)) => pid,
            Ok(None) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let (pid, birth) = pid;
        let death = match identity_fd(pid, birth) {
            Ok(fd) => fd,
            Err(_) if !same_process(pid, birth) => return Ok(()),
            Err(e) => return Err(e),
        };
        match h.check(c, false) {
            Ok(true) => (),
            Ok(false) => {
                s.renew_layout = Some(h.lease.layout);
                let _ = h.guardian.shutdown(Shutdown::Both);
                s.hold = None;
                return Ok(());
            }
            // Our exact hold can block specialization while the effective bit is
            // still settling. Release still verifies the journal and freezer inode.
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        }
        if !same_process(pid, birth) || parse_status_uid_c(pid) != publishing.unwrap_or(0) {
            return Ok(());
        }
        if let Some(mut wait) = park_specialization(c, h, pid, birth, death, publishing)? {
            s.renew_layout = Some(h.lease.layout);
            wait.parked = s.hold.take();
            s.refresh_pending |= parked_uid_hint(&mut wait, s.uid);
            s.restart_recheck = Some(wait);
        }
    }
    Ok(())
}

fn can_park_renewal(s: &Scope) -> bool {
    s.backup_only && s.exclusive && !s.opaque && !s.respawn_guard && !s.role_writer
        && !s.promoted_writer && s.token > 0 && s.renew_layout.is_some()
        && s.hold.is_none() && s.restart_recheck.is_none() && s.quiet_nonce.is_none()
        && s.attempts.is_empty() && s.write_attempt.is_none() && s.write_worker.is_none()
}

fn park_specialization(c: &Context, h: &Hold, pid: i32, birth: u64, death: File, publishing: Option<i32>)
    -> io::Result<Option<RestartRecheck>>
{
    if publishing.is_some_and(|uid| uid != h.lease.uid)
        || !same_process(pid, birth) || parse_status_uid_c(pid) != publishing.unwrap_or(0)
        || !matches!(pidfd_exited(&death, 0), Ok(false)) { return Ok(None); }
    // Arm before allowing the child to run. Both park callers re-read the
    // original pidfd/birth and UID after transfer, even without AMS traffic.
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    let rename = task_rename_events::RenameWake::arm(pid);
    // Layer independent per-PID holds under the still-frozen parent.
    // Never drop the parent on a stale hint or an uncovered sibling.
    let (yielded, owned, existing, stage) = {
        let _lock = journal_lock(&c.root.join(".cgroup_leases"))?;
        h.check_ownership(c, false)?;
        if bit(&h.ctrl)? != 1 { return Ok(None); }
        let protection = leaf_guard::siblings(c,h,pid);
        let still_blocked = pending_specialization(&h.lease.path(), publishing);
        if protection.is_err() || !matches!(pidfd_exited(&death, 0), Ok(false))
            || !matches!(still_blocked, Ok(Some(pair)) if pair == (pid,birth)) {
            leaf_guard::clear(&c.root,&h.lease)?;
            log_restart_boundary(log::Level::Warn, format_args!("CGFREEZER_UID_YIELD_DEFERRED package={} pid={pid}", h.lease.pkg));
            return Ok(None);
        }
        let (owned,existing) = protection?;
        h.check_ownership(c, false)?;
        note_breach(&c.root, h.lease.user, &h.lease.pkg, "specialization_parked")?;
        let stage = if publishing.is_some() {
            "stage=publication"
        } else {
            match fs::read_to_string(format!("/proc/{pid}/wchan")).unwrap_or_default().trim() {
                "get_signal" => "stage=pre-setuid wchan=get_signal",
                "do_freezer_trap" => "stage=pre-setuid wchan=do_freezer_trap",
                _ => "stage=pre-setuid wchan=unknown",
            }
        };
        let start = Instant::now();
        h.park(c)?;
        (start,owned,existing,stage)
    };
    log_restart_boundary(log::Level::Info, format_args!(
        "CGFREEZER_UID_HOLD_YIELD package={} uid={} pid={} observedUid={} {} siblingPins={owned} alreadyFrozen={existing}",
        h.lease.pkg, h.lease.uid, pid, publishing.unwrap_or(0),
        stage
    ));
    Ok(Some(RestartRecheck {
        yielded, pid, birth, death: Some(death), parked: None, renewal: false,
        #[cfg(all(target_os = "android", target_arch = "aarch64"))]
        rename,
    }))
}

pub(crate) fn log_restart_boundary(level: log::Level, args: std::fmt::Arguments<'_>) {
    cgfreezer_stderr(args);
    log::log!(target: "speednative::guard", level, "{args}");
}

pub(crate) fn invalidate_departure(pkg: &str, user: i32) -> io::Result<()> {
    if let Some(c) = context() {
        note_breach(&c.root, user, pkg, "refresh_departure")?;
    }
    Ok(())
}

pub(crate) fn poll_fds() -> Vec<DaemonPollFd> {
    SCOPES.with(|pool| {
        let Ok(p) = pool.try_borrow() else {
            debug_assert!(false, "poll_fds during ledger mutation");
            return Vec::new();
        };
        let mut fds = Vec::new();
        for h in p.active.iter().filter_map(|s| s.hold.as_ref()) {
            fds.push(poll_fd(&h.events, 2 | 8));
            fds.push(poll_fd(&h.guardian, 1));
        }
        for l in p.active.iter().flat_map(|s| s.leaves.iter()) {
            fds.push(poll_fd(&l.events, 2 | 8));
        }
        for fd in p.active.iter().filter_map(|s| s.writer_epoch.as_ref()?.fd()) {
            fds.push(DaemonPollFd { fd, events: 1, revents: 0 });
        }
        for wait in p.active.iter().filter_map(|s| s.restart_recheck.as_ref()) {
            if let Some(event) = &wait.death {
                fds.push(poll_fd(event, 1));
            }
            #[cfg(all(target_os = "android", target_arch = "aarch64"))]
            if let Some(event) = &wait.rename {
                fds.push(poll_fd(event, 1));
            }
            if let Some(h) = &wait.parked {
                fds.push(poll_fd(&h.guardian, 1));
            }
        }
        fds
    })
}

fn stop_writer(worker: &File) -> io::Result<()> {
    let rc = unsafe {
        syscall(
            SYS_PIDFD_SEND_SIGNAL as i64,
            worker.as_raw_fd() as i64,
            SIGKILL as i64,
            0i64,
            0i64,
        )
    };
    if rc != 0 && errno_now() != ESRCH {
        return Err(io::Error::last_os_error());
    }
    if pidfd_exited(worker, 200)? {
        Ok(())
    } else {
        Err(io::ErrorKind::TimedOut.into())
    }
}

pub(crate) fn abort_writers() -> io::Result<()> {
    SCOPES.with(|pool| {
        let mut result = Ok(());
        for scope in &mut pool.try_borrow_mut().map_err(|_| invalid())?.active {
            if let Some(worker) = &scope.write_worker {
                match stop_writer(worker) {
                    Ok(()) => { scope.write_worker = None; scope.writer_epoch = None; }
                    Err(e) => result = Err(e),
                }
            }
        }
        result
    })
}

fn service_stage<T>(stage: &str, uid: i32, r: io::Result<T>) -> io::Result<T> {
    if let Err(e) = &r {
        log_restart_boundary(log::Level::Error, format_args!(
            "CGFREEZER_UID_STAGE_FAILED uid={uid} stage={stage} kind={:?} errno={}",
            e.kind(), e.raw_os_error().unwrap_or(0)));
    }
    r
}

pub(crate) fn service(workers_idle: bool) -> io::Result<()> {
    let Some(c) = context() else { return Ok(()) };
    with_ledger(|pool| {
        for s in &mut pool.active {
            clean_retired_v1_groups(s);
            if let Some(wait) = s.restart_recheck.as_mut() {
                if let Some(h) = &wait.parked {
                    if wait_ready(&mut [poll_fd(&h.guardian, 1)], 0)? != 0 {
                        h.retire_parked(&c)?;
                        return Err(invalid());
                    }
                }
                #[cfg(all(target_os = "android", target_arch = "aarch64"))]
                if let Some(fd) = &wait.rename {
                    if wait_ready(&mut [poll_fd(fd, 1)], 0)? != 0 {
                        wait.rename = None;
                        s.refresh_pending = true; // hint only. Recheck birth and all credentials.
                    }
                }
                if let Some(fd) = wait.death.as_ref() {
                    if pidfd_exited(fd, 0)? {
                        wait.death = None;
                        s.refresh_pending = true;
                    }
                }
            }
            if workers_idle && s.refresh_pending {
                s.refresh_pending = false;
                service_stage("renew", s.uid, renew_parent_for_event(&c, s))?;
            }
            if let Some(h) = s.hold.as_mut() {
                let mut fds = [poll_fd(&h.events, 2 | 8), poll_fd(&h.guardian, 1)];
                let notified = wait_ready(&mut fds, 0)? > 0;
                if notified && s.write_attempt.is_some() {
                    note_breach(&c.root, s.user, &s.pkg, "writer_watch_notified")?;
                }
                if notified {
                    let needs_renewal = !service_stage("refresh", s.uid, refresh_parent(&c, s))? && s.renew_layout.is_some();
                    if workers_idle {
                        if needs_renewal {
                            service_stage("renew", s.uid, renew_parent_for_event(&c, s))?;
                        } else {
                            service_stage("specialization", s.uid, yield_parent_for_specialization(&c, s))?;
                        }
                    } else if needs_renewal || s.backup_only {
                        s.refresh_pending = true;
                    }
                }
            }
            // A publication already visible at park time needs no further
            // callback. Consume at most one hint before blocking in poll.
            if workers_idle && s.refresh_pending && s.restart_recheck.is_some() {
                s.refresh_pending = false;
                service_stage("park-publication", s.uid, reacquire_parent(&c, s))?;
            }
            if s.hold.is_none() || supplemental(s.hold.as_ref()) {
                service_stage("leaf", s.uid, observe_leaves(&c, s))?;
            }
            if let Some(wake) = &mut s.writer_epoch {
                wake.drain();
            }
            if let (Some(nonce), Some(worker)) = (&s.write_attempt, &s.write_worker) {
                if s.hold.is_none()
                    || s.attempts.get(nonce).copied() != Some(generation(&c.root, s.user, &s.pkg)?)
                {
                    stop_writer(worker)?;
                    s.write_worker = None;
                    s.writer_epoch = None;
                }
            }
        }
        Ok(())
    })
}
pub(crate) fn recover_previous() -> io::Result<()> {
    let Some(c) = context() else { return Ok(()) };
    let dir = c.root.join(".cgroup_leases");
    for f in fs::read_dir(&dir)? {
        let f = f?;
        let path = f.path();
        let intent = path.extension() == Some(std::ffi::OsStr::new("intent"));
        if !intent && path.extension() != Some(std::ffi::OsStr::new("hold")) {
            continue;
        }
        let lease = match read_lease(&path) {
            Ok(v) => v,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if lease.daemon == c.daemon && lease.daemon_start == c.daemon_start {
            continue;
        }
        if mutator_alive(lease.daemon, lease.daemon_start) {
            return Err(invalid());
        }
        if intent {
            // A dead owner's preparation never authorized a kernel write.
            let _lock = journal_lock(&dir)?;
            discard_intent(&c.root, &lease)?;
        } else {
            taint(&c, "uid_guard_restart", None)?;
            release(&c.root, &lease, None)?;
        }
    }
    Ok(())
}
pub(crate) fn active() -> bool {
    SCOPES.with(|p| p.try_borrow().map_or(true, |p| !p.active.is_empty()))
}
pub(crate) fn release_all() -> io::Result<()> {
    let Some(c) = context() else { return Ok(()) };
    with_ledger(|pool| {
        let active = &mut pool.active;
        let mut failure = None;
        active.retain(|s| {
            let mut keep = false;
            if let Some(h) = &s.hold {
                match release(&c.root, &h.lease, Some(&h.ctrl)) {
                    Ok(_) => {
                        let _ = h.guardian.shutdown(Shutdown::Both);
                    }
                    Err(e) => {
                        failure.get_or_insert(e);
                        keep = true;
                    }
                }
            }
            if let Some(h) = s.restart_recheck.as_ref().and_then(|w| w.parked.as_ref()) {
                if let Err(e) = h.retire_parked(&c) {
                    failure.get_or_insert(e);
                    keep = true;
                }
            }
            keep
        });
        failure.map_or(Ok(()), Err)
    })
}
pub(crate) fn inherited(uid: i32, path: &Path) -> bool {
    SCOPES.with(|p| {
        let Ok(p) = p.try_borrow() else {
            debug_assert!(false, "inherited during ledger mutation");
            return false;
        };
        p.active.iter().filter_map(|s| s.hold.as_ref()).any(|h| {
            h.lease.uid == uid && path.starts_with(h.lease.path()) && bit(&h.ctrl).ok() == Some(1)
        })
    })
}
/// A refresh worker inherits the parent daemon's read-only snapshot at fork.
/// Check the durable owner and current control inode again before attesting it.
pub(crate) fn inherited_receipt(pkg: &str, uid: i32, path: &Path) -> Option<(i32, PathBuf)> {
    let ctx = context()?;
    SCOPES.with(|scopes| {
        let scopes = scopes.try_borrow().ok()?;
        let hold = scopes
            .active
            .iter()
            .find(|s| s.uid == uid && s.pkg == pkg)?
            .hold
            .as_ref()?;
        let lease = &hold.lease;
        let group = lease.path();
        if path.parent()? == group
            || !path.starts_with(&group)
            || lease.current(&ctx.root).ok()?.as_ref() != Some(lease)
            || !lease.same_inode(&control(&group).ok()?).ok()?
            || bit(&hold.ctrl).ok()? != 1
            || parse_events_value(
                &fs::read_to_string(group.join("cgroup.events")).ok()?,
                "frozen",
            ) != '1'
        {
            return None;
        }
        Some((lease.token, group))
    })
}
pub(crate) fn restrict_sweep(uid: i32, package: Option<(&str, i32)>) -> bool {
    SCOPES.with(|p| {
        let Ok(p) = p.try_borrow() else {
            return true;
        };
        p.managed
            .iter()
            .any(|(u, p, i)| package.map_or(*i == uid, |(name, user)| name == p && user == *u))
    })
}
pub(crate) fn owns_parent_path(path: &Path) -> bool {
    SCOPES.with(|p| {
        let Ok(p) = p.try_borrow() else {
            return true;
        };
        p.active
            .iter()
            .filter_map(|s| s.hold.as_ref())
            .any(|h| path == h.lease.path().join("cgroup.freeze"))
    })
}
pub(crate) fn conflicts(line: &str) -> bool {
    let fields: Vec<_> = line.split_whitespace().collect();
    SCOPES.with(|p| {
        let Ok(p) = p.try_borrow() else {
            return true;
        };
        p.active.iter().any(|s| match fields.as_slice() {
            ["THAW_UID", uid, ..] => uid
                .parse::<i32>()
                .is_ok_and(|uid| s.uid == uid || (s.uid == -1 && uid / 100000 == s.user)),
            ["THAW_PKG", pkg, user, ..] => {
                *pkg == s.pkg && user.parse::<i32>().ok() == Some(s.user)
            }
            _ => false,
        })
    })
}
pub(crate) fn owns_sweep_member(pid: i32, path: Option<&str>) -> io::Result<bool> {
    let Some(c) = context() else { return Ok(false) };
    let dir = c.root.join(".cgroup_leases");
    for file in lease_paths(&dir)? {
        let r = read_record(&file)?;
        if r.daemon == c.daemon
            && r.daemon_start == c.daemon_start
            && (pid < 0 || (r.pid == pid && same_process(pid, r.start)))
            && path.is_none_or(|v| v == r.path)
            && fs::metadata(&r.path).is_ok_and(|m| m.dev() == r.dev && m.ino() == r.ino)
        {
            return Ok(true);
        }
    }
    Ok(false)
}
fn boundary(
    c: &Context,
    ledger: &mut Ledger,
    args: &[&str],
    busy: bool,
) -> io::Result<&'static str> {
    let [op, user, pkg, tail @ ..] = args else {
        return Err(invalid());
    };
    let user = user.parse::<i32>().map_err(|_| invalid())?;
    if user < 0 || !valid_package(pkg) {
        return Err(invalid());
    }
    let index = ledger
        .active
        .iter()
        .position(|s| s.user == user && &s.pkg == pkg);
    let retry = *op == "ATTEMPT_BEGIN" && matches!(tail, [_, "retry"]);
    let promote = match (*op, tail) {
        ("ATTEMPT_BEGIN", [_, "promote-write", uid, token]) => Some((*uid, *token)),
        _ => None,
    };
    let role = match (*op, tail) {
        ("ATTEMPT_BEGIN", [_, "role-write", uid, token]) => Some((*uid, *token)),
        _ => None,
    };
    let write = role.is_some() || promote.is_some() || (*op == "ATTEMPT_BEGIN" && matches!(tail, [_, "write"]));
    let tail = if retry || write { &tail[..1] } else { tail };
    match (*op, tail) {
        ("SCOPE_BEGIN", [uid, token, mode]) => {
            let uid = uid.parse::<i32>().map_err(|_| invalid())?;
            let token = token.parse::<i32>().map_err(|_| invalid())?;
            let backup_only = *mode == "exclusive-backup";
            // Still opaque for every coverage, write and observer decision.
            let opaque_stop = *mode == "opaque-stop";
            let opaque = *mode == "opaque" || opaque_stop;
            // Escalation can reuse exact event admission but never grants
            // a restore writer access or changes the protected-write path.
            let role_bound_live = *mode == "exclusive-role-live";
            let role_writer = *mode == "exclusive-role" || role_bound_live;
            // A live HOME/IME at bind may disappear before the next payload.
            // The same observer must invalidate quiet nonces on a later start.
            let respawn_guard = role_writer || *mode == "exclusive-respawn";
            let exclusive = backup_only || respawn_guard || *mode == "exclusive";
            if token < 0
                || !matches!(
                    *mode,
                    "exclusive" | "exclusive-backup" | "exclusive-respawn" | "exclusive-role" | "exclusive-role-live" | "leaf" | "opaque" | "opaque-stop"
                )
                || (uid != -1 && (uid < 0 || uid / 100000 != user))
                || ((exclusive || opaque_stop) && !app_uid(user, uid))
                || (opaque_stop && token <= 0)
                || busy
                || blocked()
            {
                return Err(invalid());
            }
            if let Some(i) = index {
                let s = &ledger.active[i];
                if s.token == token
                    && s.uid == uid
                    && s.opaque == opaque && s.opaque_stop == opaque_stop
                    && s.exclusive == exclusive
                    && s.backup_only == backup_only
                    && s.respawn_guard == respawn_guard
                    && s.role_writer == role_writer
                    && s.role_bound_live == role_bound_live
                {
                    return Ok(admission(s.hold.as_ref()));
                }
                return Err(invalid());
            }
            if ledger.active.len() >= 128
                || (uid >= 0 && ledger.active.iter().any(|s| s.uid == uid))
            {
                return Err(invalid());
            }
            let hold = if exclusive {
                Hold::acquire(c, user, pkg, uid, token, None, backup_only,
                    *mode == "exclusive-respawn", None)?
            } else {
                None
            };
            let response = admission(hold.as_ref());
            if let Some(h) = hold.as_ref().filter(|h| h.supplement) {
                log_restart_boundary(log::Level::Info, format_args!(
                    "CGFREEZER_UID_SUPPLEMENT package={pkg} uid={uid} isolated={} coverage=leaf", h.isolated.len()
                ));
            }
            let mut managed_uids = vec![uid];
            if uid == -1 {
                let scan = scan_package_collect(pkg, user, false);
                if scan.rc == 0 {
                    for row in scan.csv.split(',') {
                        if let Some(found) = row.split(':').nth(1).and_then(|v| v.parse().ok()) {
                            if app_uid(user, found) {
                                managed_uids.push(found);
                            }
                        }
                    }
                }
            }
            for managed in managed_uids {
                if !ledger
                    .managed
                    .iter()
                    .any(|(u, p, i)| *u == user && p == *pkg && *i == managed)
                {
                    ledger.managed.push((user, (*pkg).to_owned(), managed));
                }
            }
            ledger.active.push(Scope {
                user,
                pkg: (*pkg).to_owned(),
                uid,
                token,
                supplement_only: supplemental(hold.as_ref()),
                hold,
                exclusive,
                backup_only,
                respawn_guard,
                role_writer,
                role_bound_live,
                promoted_writer: false,
                quiet_nonce: None,
                restart_recheck: None,
                opaque,
                opaque_stop,
                attempts: HashMap::new(),
                write_attempt: None,
                write_worker: None,
                writer_epoch: None,
                leaves: Vec::new(),
                v1_window: None,
                renew_layout: None,
                refresh_pending: false,
                pending_pids: HashMap::new(),
                retiring_v1_groups: Vec::new(),
                last_death: None,
                burst_until: None,
                last_dirty: None,
                ever_armed: false,
            });
            Ok(response)
        }
        ("SCOPE_PID_COVERED", [token, pid, birth]) => {
            let token = token.parse::<i32>().map_err(|_| invalid())?;
            let pid = pid.parse::<i32>().map_err(|_| invalid())?;
            let birth = birth.parse::<u64>().map_err(|_| invalid())?;
            let s = &ledger.active[index.ok_or_else(invalid)?];
            let Some(h) = &s.hold else {
                return Ok("RESCAN");
            };
            if blocked()
                || !s.exclusive
                || s.token != token
                || birth == 0
                || pid <= 0
                || !same_process(pid, birth)
                || parse_status_uid_c(pid) != s.uid
            {
                return Ok("RESCAN");
            }
            // Read-only effective suspension, never authority to thaw the leaf.
            Ok(if held_pid_frozen(c, h, pid, birth)? {
                "COVERED"
            } else {
                "RESCAN"
            })
        }
        ("SCOPE_OBSERVER_EVENT", [uid, token, pid, event, owned @ ..])
            if owned.len() <= 1 || matches!(*event, "verify-supplement" | "stable-parent") => {
            let uid = uid.parse::<i32>().map_err(|_| invalid())?;
            let token = token.parse::<i32>().map_err(|_| invalid())?;
            let pid = pid.parse::<i32>().map_err(|_| invalid())?;
            let s = &mut ledger.active[index.ok_or_else(invalid)?];
            if *event == "stable-parent" {
                let members = observer_members(pid, owned)?;
                if blocked() || busy || !empty_observer_idle(s, uid, token) { return Ok("RESCAN"); }
                // An observation can race normal leaf removal. Never use
                // a failed read as a receipt. The full path rechecks the lease.
                return Ok(if stable_parent(c, s, &members).unwrap_or(false) && !blocked() {
                    "STABLE"
                } else { "RESCAN" });
            }
            if *event == "verify-supplement" {
                let members = observer_members(pid, owned)?;
                if blocked() || busy || !empty_observer_idle(s, uid, token) { return Err(invalid()); }
                let verified = verify_supplement(c, s, uid, token, &members)?;
                if blocked() || !empty_observer_idle(s, uid, token) { return Err(invalid()); }
                return Ok(if verified { "VERIFIED" } else { "RESCAN" });
            }
            if *event == "inventory-pair" {
                // Only the owner of an idle v2 parent can attest both
                // independent observations. A leaf-only scope has no such
                // proof. No new ability to mutate or release is granted.
                if blocked() { return Ok("HARD reason=blocked"); }
                if pid != -1 || !owned.is_empty() || uid != s.uid || token <= 0 || token != s.token {
                    return Ok("HARD reason=ownership");
                }
                if busy || !empty_observer_idle(s, uid, token) || s.supplement_only {
                    return Ok("STANDARD");
                }
                let Some(h) = s.hold.as_ref().filter(|h| !h.supplement && h.isolated.is_empty())
                    else { return Ok("STANDARD"); };
                // Unsettled parents, publications and concurrent arrivals
                // still require the coordinator's normal turnover logic.
                let group = h.lease.path();
                let intact = || inventory_lease_intact(c, s, h);
                let Some(request) = inventory_read(&group, &h.ctrl, bit(&h.ctrl), intact)?
                    else { return Ok("RESCAN reason=removed"); };
                if request != 1 { return Ok("STANDARD"); }
                let Some(events) = inventory_read(&group, &h.ctrl,
                    fs::read_to_string(group.join("cgroup.events")), intact)?
                    else { return Ok("RESCAN reason=removed"); };
                if !populated_matches(&events, true) { return Ok("STANDARD"); }
                let answer = empty_inventory(c, s)?;
                if blocked() || !empty_observer_idle(s, uid, token) { return Err(invalid()); }
                return Ok(match answer {
                    "EMPTY_PAIR" => "EMPTY_PAIR",
                    "EMPTY" => return Err(invalid()),
                    "RESCAN reason=parent_event" | "RESCAN reason=removed" => answer,
                    result if result.starts_with("RESCAN reason=") => "STANDARD",
                    _ => answer,
                });
            }
            if *event == "inventory-empty" {
                // Read only. This is never a writer receipt or a reason to
                // release any guard. A leaf-only scope has no parent to prove.
                if blocked() { return Ok("HARD reason=blocked"); }
                if pid != -1 || !owned.is_empty() || !s.exclusive
                    || !app_uid(s.user, uid) || uid != s.uid || token <= 0 || token != s.token
                { return Ok("HARD reason=ownership"); }
                if busy { return Ok("RESCAN reason=busy"); }
                if s.restart_recheck.is_some() { return Ok("RESCAN reason=restart"); }
                let result = if s.hold.is_some() {
                    match empty_inventory(c, s)? {
                        "EMPTY_PAIR" => "EMPTY",
                        "EMPTY" => return Err(invalid()),
                        result => result,
                    }
                } else if s.supplement_only { "RESCAN reason=supplement" }
                else { "EMPTY" };
                return Ok(if blocked() { "HARD reason=blocked" } else { result });
            }
            if *event == "verify-empty" {
                if pid != -1 || !owned.is_empty() || blocked() || busy
                    || !supplemental(s.hold.as_ref()) || !empty_observer_idle(s, uid, token) { return Ok("RESCAN"); }
                return Ok(if empty_observer_proof(c, s)? && !blocked() { "EMPTY" } else { "RESCAN" });
            }
            if *event == "retire-opaque-stop" {
                let [birth] = owned else { return Err(invalid()) };
                let birth = birth.parse::<u64>().map_err(|_| invalid())?;
                if blocked() || busy || token != s.token || uid != s.uid || pid <= 1 || birth == 0
                    || !opaque_stop_idle(s)
                { return Ok("RETAINED"); }
                return Ok(if release_v1_member(s, pid, birth)? { "RETIRED" } else { "RETAINED" });
            }
            if *event == "retire-killed" {
                let [birth] = owned else { return Err(invalid()) };
                let birth = birth.parse::<u64>().map_err(|_| invalid())?;
                if blocked() || busy || token <= 0 || token != s.token || uid != s.uid
                    || pid <= 1 || birth == 0 || !s.respawn_guard || s.backup_only || s.role_writer
                    || !may_refresh_leaf_event(s) || s.quiet_nonce.is_some() || s.promoted_writer
                    || s.v1_window.is_some() || s.restart_recheck.is_some()
                { return Ok("RETAINED"); }
                return Ok(if release_v1_killed_member(s, pid, birth)? { "RETIRED" } else { "RETAINED" });
            }
            if blocked()
                || uid != s.uid
                || token != s.token
                || !matches!(*event, "death" | "refresh" | "bound")
                || (pid <= 0 && (pid != -1 || *event == "death"))
            {
                return Err(invalid());
            }
            if !owned.is_empty() && *event != "death" {
                return Err(invalid());
            }
            // Resolve the exact birth against the pinned parent before any
            // package-wide scan. A parked parent is renewed on the first
            // matching specialization event, including refresh before bound.
            if !busy && s.backup_only && s.exclusive && pid > 1 && *event != "death"
                && s.attempts.is_empty() && s.write_attempt.is_none() && s.write_worker.is_none()
            {
                if let Some(birth) = read_proc_start_time(pid) {
                    if parse_status_uid_c(pid) == uid && same_process(pid, birth) {
                        if s.restart_recheck.as_ref().is_some_and(|w| w.pid == pid && w.birth == birth) {
                            reacquire_parent(c, s)?;
                        }
                        if let Some(h) = &s.hold {
                            if held_pid_frozen(c, h, pid, birth).unwrap_or(false) {
                                s.pending_pids.remove(&pid);
                                return Ok("COVERED");
                            }
                        }
                    }
                }
            }
            // A transient restart must also invalidate a quiet IME write between scans.
            s.quiet_nonce = None;
            // logd can deliver start after AMS death. A stale hint has no
            // coverage authority and must not serialize the next live PID
            // behind a package scan. Preserve all pending read obligations.
            if !busy
                && pid > 0
                && matches!(*event, "refresh" | "bound")
                && may_refresh_leaf_event(s)
                && departed_pid(pid, read_proc_start_time(pid))
            {
                log_restart_boundary(log::Level::Info, format_args!(
                    "CGFREEZER_STALE_LEAF_EVENT pid={pid} event={event}"
                ));
                return Ok("INVALIDATED");
            }
            // Both cpuacct and unified leaf creation can precede argv or credentials.
            // A package scan cannot resolve that exact child yet and would
            // block rename/bound events on the same native request stream.
            if !busy
                && pid > 0
                && matches!(*event, "refresh" | "bound")
                && may_refresh_leaf_event(s)
                && (cgfb_ensure_global(false) == CgFreezeBackend::V1
                    || (*event == "refresh"
                        && cgfb_ensure_global(false) == CgFreezeBackend::V2
                        && cg_v2_dir_for_pid(pid)
                            .is_some_and(|leaf| leaf.ends_with(format!("uid_{uid}/pid_{pid}")))))
            {
                if let Some(birth) = read_proc_start_time(pid) {
                    let observed_uid = parse_status_uid_c(pid);
                    let identity_pending = observed_uid == 0
                        || (observed_uid == uid
                            && snapshot_package_target(pid, pkg, user).is_none_or(|target| {
                                target.uid != uid || target.start_time != birth
                            }));
                    // A fully identified v1 leader can be handled by the exact
                    // observer. TARGET is a dispatch hint only. Do not allow
                    // this shortcut to certify coverage or skip a guarded scan.
                    let target_v1 = observed_uid == uid
                        && !identity_pending
                        && cgfb_ensure_global(false) == CgFreezeBackend::V1
                        && cgfb_select_for_pid(pid, false) == CgFreezeBackend::V1;
                    if (identity_pending || target_v1)
                        && !departed_pid(pid, Some(birth))
                        && same_process(pid, birth)
                    {
                        if s.pending_pids.len() >= 256 && !s.pending_pids.contains_key(&pid) {
                            s.pending_pids
                                .retain(|pid, birth| !departed_pid(*pid, Some(*birth)));
                            if s.pending_pids.len() >= 256 {
                                return Err(invalid());
                            }
                        }
                        s.pending_pids.insert(pid, birth);
                        if target_v1 {
                            return Ok("TARGET");
                        }
                        // Keep pending proof for guarded reads. This reply
                        // never certifies suspension, even if no later event arrives.
                        let backend = cgfb_ensure_global(false).name();
                        log_restart_boundary(log::Level::Warn, format_args!(
                            "CGFREEZER_IDENTITY_PENDING backend={backend} package={pkg} pid={pid}"
                        ));
                        return Ok("INVALIDATED");
                    }
                }
            }
            // A leaf-only scope can freeze the exact identified v2 PID before
            // sampling the package. Keep full coverage checks at guarded reads.
            let v2_identity = if !busy
                && pid > 0
                && matches!(*event, "refresh" | "bound")
                && may_refresh_leaf_event(s)
                && cgfb_select_for_pid(pid, false) == CgFreezeBackend::V2
            {
                snapshot_package_target(pid, pkg, user).filter(|identity| identity.uid == uid)
            } else {
                None
            };
            if let Some(identity) = v2_identity {
                if s.pending_pids.get(&pid) == Some(&identity.start_time)
                    && cg_v2_dir_for_pid(pid).is_some_and(|leaf| {
                        let ctrl = leaf.join("cgroup.freeze");
                        cgroup_lease::owns_frozen_leaf(pid, uid, identity.start_time, &ctrl)
                    })
                {
                    return Ok("COVERED");
                }
                if !s.pending_pids.contains_key(&pid) && s.pending_pids.len() >= 256 {
                    return Err(invalid());
                }
                s.pending_pids.insert(pid, identity.start_time);
                return Ok("TARGET");
            }
            if *event == "bound" {
                if !busy
                    && may_refresh_leaf_event(s)
                    && parse_status_uid_c(pid) == uid
                    && cgfb_select_for_pid(pid, false) == CgFreezeBackend::V1
                {
                    if let Some(birth) = read_proc_start_time(pid) {
                        if !s.pending_pids.contains_key(&pid) && s.pending_pids.len() >= 256 {
                            return Err(invalid());
                        }
                        s.pending_pids.insert(pid, birth);
                    }
                    return Ok("RESCAN");
                }
                if !s.backup_only
                    || !s.restart_recheck.as_ref().is_some_and(|wait| {
                        wait.pid == pid
                            && same_process(pid, wait.birth)
                            && parse_status_uid_c(pid) == uid
                    })
                {
                    return Ok("RESCAN");
                }
                if busy {
                    s.refresh_pending = true;
                    return Ok("INVALIDATED");
                }
                reacquire_parent(c, s)?;
                return Ok(if admission(s.hold.as_ref()) == "PARENT" {
                    "COVERED"
                } else {
                    "INVALIDATED"
                });
            }
            if !s.exclusive
                || (!s.backup_only
                    && !s.respawn_guard
                    && s.hold.is_none()
                    && s.renew_layout.is_none())
            {
                return Ok("RESCAN");
            }
            if *event == "death" && s.last_death.is_none_or(|(last, _)| last != pid) {
                let now = Instant::now();
                if s.last_death
                    .is_some_and(|(_, when)| now.duration_since(when) < Duration::from_secs(1))
                {
                    s.burst_until = Some(now + Duration::from_millis(750));
                }
                s.last_death = Some((pid, now));
            }
            if *event == "death"
                && (s.backup_only || may_refresh_leaf_event(s))
                && s.attempts.is_empty()
                && s.write_attempt.is_none()
                && s.write_worker.is_none()
            {
                if let Some(birth) = owned.first() {
                    let birth = birth.parse::<u64>().map_err(|_| invalid())?;
                    match release_v1_killed_member(s,pid,birth) {
                        Ok(true)=>log_restart_boundary(log::Level::Info, format_args!(
                            "CGFREEZER_V1_KILLED_MEMBER_RELEASED package={} uid={} pid={pid}",s.pkg,uid)),
                        Ok(false)=>{},
                        Err(error)=>cgfreezer_stderr(format_args!(
                            "CGFREEZER_V1_KILLED_MEMBER_RETAINED package={} pid={pid} reason={error}",s.pkg)),
                    }
                }
                // A PID death does not certify coverage. Existing kernel
                // watches and the next process event still reconcile the
                // scope; a departed PID need not delay that event's scan.
                return Ok("INVALIDATED");
            }
            let mut departed = false;
            if pid > 0 && *event != "death" {
                if !s.pending_pids.contains_key(&pid) && s.pending_pids.len() >= 256 {
                    return Err(invalid());
                }
                if let Some(birth) = read_proc_start_time(pid) {
                    departed = matches!(proc_state_char_rs(pid), 'Z' | 'X' | 'x')
                        && same_process(pid, birth);
                    if !departed {
                        // A named process already held under our v2 parent
                        // needs an exact-member check, without a package-wide scan.
                        if s.backup_only
                            && !busy
                            && s.attempts.is_empty()
                            && s.pending_pids.is_empty()
                            && parse_status_uid_c(pid) == uid
                            && read_cmdline_c(pid, 512)
                                .is_some_and(|name| is_package_process_name(&name, pkg))
                            && s.hold
                                .as_ref()
                                .is_some_and(|h| held_pid_frozen(c, h, pid, birth).unwrap_or(false))
                        {
                            return Ok("COVERED");
                        }
                        s.pending_pids.insert(pid, birth);
                        if *event == "refresh"
                            && !busy
                            && may_refresh_leaf_event(s)
                            && !s
                                .v1_window
                                .as_ref()
                                .is_some_and(|window| window.covers_pid(pid, birth))
                            && parse_status_uid_c(pid) == uid
                            && same_process(pid, birth)
                            && cgfb_select_for_pid(pid, false) == CgFreezeBackend::V1
                        {
                            // The checked package refresh is already responsible for the new v1 PID.
                            // Keep the exact birth queued for any later coverage certification.
                            return Ok("RESCAN");
                        }
                    }
                } else if matches!(fs::symlink_metadata(format!("/proc/{pid}")), Err(e) if e.kind() == io::ErrorKind::NotFound)
                {
                    departed = true;
                } else {
                    return Err(invalid());
                }
            }
            if (*event == "death" || busy || departed) && !s.attempts.is_empty() {
                note_breach(&c.root, user, pkg, if *event == "death" { "observer_death" } else if departed { "observer_departed" } else { "observer_busy" })?;
            }
            if busy {
                s.refresh_pending = true;
                return Ok("INVALIDATED");
            }
            if *event == "refresh" && pid > 0 && parse_status_uid_c(pid) == 0 {
                // Let the exact blocked Zygote child specialize before doing a
                // global process scan that cannot certify it yet.
                yield_parent_for_specialization(c, s)?;
                if s.restart_recheck.is_some() {
                    return Ok("INVALIDATED");
                }
            }
            // An argv transition can occur between the two identity
            // snapshots above. A fresh exact event is still required. Do
            // not make a package-wide proc scan on the daemon event thread.
            if *event == "refresh"
                && pid > 0
                && may_refresh_leaf_event(s)
                && cgfb_ensure_global(false) == CgFreezeBackend::V2
            {
                // am_proc_start can arrive before the new leaf exists. Never
                // serialize a live rename behind a synchronous /proc walk on
                // the sole daemon reader. Keep the pending birth and require
                // the observer to revalidate this exact PID or do its full
                // RESCAN. Neither the hint nor this reply certifies coverage.
                let published = cg_v2_dir_for_pid(pid)
                    .is_some_and(|leaf| leaf.ends_with(format!("uid_{uid}/pid_{pid}")));
                if published
                    || (!departed
                        && s.pending_pids.get(&pid).is_some_and(|birth| {
                            same_process(pid, *birth)
                                && matches!(parse_status_uid_c(pid), u if u == 0 || u == uid)
                        }))
                {
                    if !published {
                        log_restart_boundary(log::Level::Info, format_args!("CGFREEZER_PRELEAF_RESCAN pid={pid}"));
                    }
                    return Ok("RESCAN");
                }
            }
            // The coordinator always follows RESCAN with a complete package
            // refresh and two full inventories. Never speculatively construct
            // an archive perf window for an idle legacy observer. ATTEMPT_BEGIN
            // still registers and verifies its own window under the ledger lock.
            if *event == "refresh" && pid == -1 && s.backup_only
                && may_refresh_leaf_event(s) && s.v1_window.is_none()
                && !s.promoted_writer && !s.role_writer && !s.opaque
                && !s.refresh_pending && s.restart_recheck.is_none()
                && s.pending_pids.is_empty() && cgfb_ensure_global(false) == CgFreezeBackend::V1
            {
                return Ok("RESCAN");
            }
            // A scope can acknowledge a covered callback without starting a
            // redundant freeze worker. This reply does not seal any archive.
            let state = if *event == "death" {
                sample_coverage(c, s)?
            } else {
                covered(c, s)?
            };
            yield_parent_for_specialization(c, s)?;
            if s.restart_recheck.is_some() {
                return Ok("INVALIDATED");
            }
            // A legacy guarded read already lost its proof. A stale callback or a child
            // blocked before specialization must wait for a fresh read boundary.
            // A live, uncovered process still uses the ordinary refresh worker.
            if state == Coverage::Exposed
                && *event == "refresh"
                && s.backup_only
                && !s.attempts.is_empty()
                && (departed
                    || s.hold.as_ref().is_some_and(|h| {
                        blocked_specialization(&h.lease.path()).is_ok_and(|pid| pid.is_some())
                    }))
            {
                log_restart_boundary(log::Level::Warn, format_args!(
                    "CGFREEZER_OBSERVER_REFRESH_DEFERRED package={} uid={} pid={} departed={}",
                    s.pkg, uid, pid, departed
                ));
                return Ok("INVALIDATED");
            }
            match state {
                Coverage::Frozen => Ok("COVERED"),
                Coverage::Exposed if *event == "refresh" => Ok("RESCAN"),
                Coverage::Exposed => Ok("INVALIDATED"),
                Coverage::Unsupported | Coverage::EmptyLeaf => Ok("RESCAN"),
            }
        }
        ("SCOPE_END", [uid, token]) => {
            let uid = uid.parse::<i32>().map_err(|_| invalid())?;
            let token = token.parse::<i32>().map_err(|_| invalid())?;
            let Some(i) = index else {
                return Ok("RELEASED");
            };
            let s = &mut ledger.active[i];
            if token != s.token || (uid != -1 && s.uid != uid) {
                return Err(invalid());
            }
            if let Some(worker) = &s.write_worker {
                stop_writer(worker)?;
                s.write_worker = None;
                s.writer_epoch = None;
            }
            if let Some(h) = s
                .restart_recheck
                .as_ref()
                .and_then(|wait| wait.parked.as_ref())
            {
                h.retire_parked(c)?;
            }
            if let Some(h) = &s.hold {
                if release_inner(&c.root, &h.lease, Some(&h.ctrl), true).is_err() {
                    block("scope_release_watch_cleanup_failed");
                    return Err(invalid());
                }
                // Descendant socket workers may briefly inherit the daemon's
                // fd. Explicit shutdown also wakes its guardian in that case.
                let _ = h.guardian.shutdown(Shutdown::Both);
            }
            let s = ledger.active.remove(i);
            for (nonce, _) in s.attempts {
                // Only FINISH proves the producer has closed its reads. Never
                // pre-authorize a still-open producer across the normal thaw.
                ledger.seal((user, s.pkg.clone(), nonce));
            }
            Ok("RELEASED")
        }
        ("ATTEMPT_WRITER", [nonce, pid, birth]) if valid_nonce(nonce) => {
            let s = &mut ledger.active[index.ok_or_else(invalid)?];
            if blocked()
                || s.hold.is_none()
                || s.write_worker.is_some()
                || s.write_attempt.as_deref() != Some(*nonce)
                || s.attempts.get(*nonce).copied() != Some(generation(&c.root, user, pkg)?)
            {
                return Err(invalid());
            }
            let pid: i32 = pid.parse().map_err(|_| invalid())?;
            let birth: u64 = birth.parse().map_err(|_| invalid())?;
            if pid <= 1 || parse_status_uid_c(pid) != 0 {
                return Err(invalid());
            }
            let writer = identity_fd(pid, birth)?;
            // A concurrent native worker appends to the epoch on a breach.
            // Arm before the final read. Missing inotify retains the periodic
            // check and the same full comparison at each operation boundary.
            let epoch = generation_path(&c.root, user, pkg);
            let wake = speedbackup_native_rs::event_condition::PathWake::new(&[&epoch]);
            if s.attempts.get(*nonce).copied() != Some(generation(&c.root, user, pkg)?) {
                return Err(invalid());
            }
            s.writer_epoch = wake.armed().then_some(wake);
            s.write_worker = Some(writer);
            Ok("REGISTERED")
        }
        ("ATTEMPT_STATUS", [nonce, phase, token]) if valid_nonce(nonce) => {
            let s = &mut ledger.active[index.ok_or_else(invalid)?];
            if blocked() || busy {
                return Ok("BUSY");
            }
            if !s.respawn_guard || !s.exclusive || !app_uid(user, s.uid) {
                return Ok("UNPROTECTED");
            }
            if s.token.to_string() != *token {
                return Ok("STALE");
            }
            // Read-only restore admission. The fourth field is the UID from
            // the live observer. Never issue a write lease or consume a nonce.
            if *phase == "quiet-probe" {
                if *nonce != s.uid.to_string()
                    || s.quiet_nonce.is_some()
                    || s.refresh_pending
                    || !s.pending_pids.is_empty()
                    || !s.leaves.is_empty()
                    || s.last_dirty.is_some()
                    || s.last_death.is_some()
                    || s.restart_recheck.is_some()
                    || !s.attempts.is_empty()
                    || s.write_attempt.is_some()
                    || !uid_pids(s.uid as u32)?.is_empty()
                {
                    return Ok("LIVE");
                }
                return Ok("QUIET");
            }
            // End retires only its own nonce even on LIVE or a scan error.
            // It must still report the failed admission to the writer.
            let ending = retire_quiet_nonce(&mut s.quiet_nonce, phase, nonce);
            if !s.attempts.is_empty() || !uid_pids(s.uid as u32)?.is_empty() {
                return Ok("LIVE");
            }
            match *phase {
                "quiet-start" if s.quiet_nonce.is_none() => s.quiet_nonce = Some((*nonce).into()),
                "quiet-check" if s.quiet_nonce.as_deref() == Some(*nonce) => (),
                "quiet-end" if ending => (),
                _ => return Ok("DIRTY"),
            }
            Ok("QUIET")
        }
        ("ATTEMPT_STATUS", [nonce]) if valid_nonce(nonce) => {
            let key = (user, (*pkg).to_owned(), (*nonce).to_owned());
            if ledger.sealed.contains_key(&key) {
                return Ok("DIRTY");
            }
            let Some(start) = index.and_then(|i| ledger.active[i].attempts.get(*nonce)) else {
                return Ok("DONE");
            };
            Ok(if generation(&c.root, user, pkg)? == *start {
                "ARMED"
            } else {
                "DIRTY"
            })
        }
        ("ATTEMPT_BEGIN" | "ATTEMPT_FINISH" | "ATTEMPT_ABORT", [nonce]) if valid_nonce(nonce) => {
            let key = (user, (*pkg).to_owned(), (*nonce).to_owned());
            if *op != "ATTEMPT_BEGIN" {
                if ledger.sealed.remove(&key).is_some() {
                    return Ok(if *op == "ATTEMPT_ABORT" {
                        "CLEAN"
                    } else {
                        "DIRTY"
                    });
                }
            }
            let Some(i) = index else {
                return if *op == "ATTEMPT_ABORT" {
                    Ok("CLEAN")
                } else if *op == "ATTEMPT_BEGIN" {
                    Ok("UNGUARDED")
                } else {
                    Err(invalid())
                };
            };
            let s = &mut ledger.active[i];
            let ending_write = *op != "ATTEMPT_BEGIN" && s.write_attempt.as_deref() == Some(*nonce);
            if ending_write {
                s.promoted_writer = false;
                if *op == "ATTEMPT_FINISH" {
                    match &s.hold {
                        Some(h) => {
                            let mut watches = [poll_fd(&h.events, 2 | 8), poll_fd(&h.guardian, 1)];
                            if wait_ready(&mut watches, 0)? > 0 {
                                note_breach(&c.root, user, pkg, "finish_watch_notified")?;
                            }
                        }
                        None => note_breach(&c.root, user, pkg, "finish_hold_missing")?,
                    }
                }
                s.write_attempt = None;
                s.write_worker = None;
                s.writer_epoch = None;
            }
            if *op == "ATTEMPT_ABORT" {
                s.attempts.remove(*nonce);
                if s.attempts.is_empty() {
                    s.v1_window = None;
                }
                return Ok("CLEAN");
            }
            if blocked() {
                return Err(invalid());
            }
            if *op == "ATTEMPT_BEGIN" {
                if s.v1_window.is_some() && !s.attempts.is_empty() {
                    return Ok("UNSTABLE");
                }
                // Promotion and BEGIN share the ledger lock. Keep the
                // observer and its original release path on every outcome.
                // A verified stop can leave protect-writes idle at bind, then
                // HOME/IME can respawn before the first payload. Authenticate
                // that same scope and require a live, pinned parent below.
                if let Some((uid, token)) = role {
                    if s.token <= 0 || token != s.token.to_string() || !s.exclusive
                        || s.backup_only || s.opaque || !s.role_writer || uid != s.uid.to_string()
                    {
                        return Ok("UNPROTECTED");
                    }
                }
                if write && s.role_writer && role.is_none() {
                    return Ok("UNPROTECTED");
                }
                let upgrade = promote.or_else(|| role.filter(|_| s.respawn_guard && !s.promoted_writer));
                if let Some((uid, token)) = upgrade {
                    if busy || !s.respawn_guard || s.promoted_writer || !s.exclusive
                        || !app_uid(user, s.uid) || uid != s.uid.to_string()
                        || token != s.token.to_string() || s.token <= 0 || s.backup_only || s.opaque
                        || s.quiet_nonce.is_some() || s.restart_recheck.is_some()
                        || s.renew_layout.is_some() || s.v1_window.is_some()
                        || !s.attempts.is_empty() || s.write_attempt.is_some() || s.write_worker.is_some()
                        || ledger.sealed.contains_key(&key) || uid_pids(s.uid as u32)?.is_empty()
                    {
                        return Ok("UNPROTECTED");
                    }
                    if s.hold.is_none() {
                        s.hold = Hold::acquire(c, user, pkg, s.uid, s.token, None, false, false, None)?;
                    }
                }
                if write
                    && (s.backup_only
                        || (s.respawn_guard && !s.promoted_writer && upgrade.is_none())
                        || !s.exclusive
                        || s.hold.is_none()
                        || s.write_attempt.is_some())
                {
                    return Ok("UNSUPPORTED");
                }
                if s.attempts.contains_key(*nonce)
                    || ledger.sealed.contains_key(&key)
                    || s.attempts.len() >= 256
                {
                    return Err(invalid());
                }
                // A refresh worker may still be reconciling a new PID when the
                // producer retries a dirty read. No nonce has been armed yet.
                let verified_scope =
                    s.ever_armed || (s.exclusive && (s.hold.is_some() || s.renew_layout.is_some()));
                // Delay this item's reread only during an observed burst. An
                // ordinary first read, or another entry, pays no quiet period.
                // Periodically re-probe even under continuous lifecycle noise.
                if retry
                    && s.burst_until.is_some_and(|until| Instant::now() < until)
                    && s.last_dirty
                        .is_some_and(|dirty| dirty.elapsed() < Duration::from_secs(30))
                {
                    return Ok("UNSTABLE");
                }
                if busy {
                    return if verified_scope {
                        Ok("UNSTABLE")
                    } else {
                        Err(invalid())
                    };
                }
                match covered(c, s)? {
                    Coverage::Frozen => {}
                    Coverage::EmptyLeaf if s.ever_armed => return Ok("NO_PIDS"),
                    Coverage::Unsupported | Coverage::EmptyLeaf => return Ok("UNSUPPORTED"),
                    Coverage::Exposed if verified_scope || s.v1_window.is_some() => {
                        yield_parent_for_specialization(c, s)?;
                        return Ok("UNSTABLE");
                    }
                    _ => return Err(invalid()),
                }
                s.ever_armed = true;
                s.attempts
                    .insert((*nonce).to_owned(), generation(&c.root, user, pkg)?);
                if write {
                    if s.hold.is_none() {
                        s.attempts.remove(*nonce);
                        return Ok("UNSUPPORTED");
                    }
                    s.write_attempt = Some((*nonce).to_owned());
                }
                Ok("ARMED")
            } else {
                let clean = if busy {
                    if !s.attempts.is_empty() {
                        note_breach(&c.root, user, pkg, "attempt_busy")?;
                    }
                    false
                } else {
                    covered(c, s)? == Coverage::Frozen
                };
                let start = s.attempts.remove(*nonce).ok_or_else(invalid)?;
                if s.attempts.is_empty() {
                    s.v1_window = None;
                }
                Ok(if clean && generation(&c.root, user, pkg)? == start {
                    if ending_write && s.respawn_guard && s.hold.is_some() {
                        s.promoted_writer = true;
                    }
                    "CLEAN"
                } else {
                    s.last_dirty = Some(Instant::now());
                    "DIRTY"
                })
            }
        }
        _ => Err(invalid()),
    }
}
pub(crate) fn request(line: &str, busy: bool) -> String {
    let args: Vec<_> = line.split_whitespace().collect();
    let r = context()
        .ok_or_else(invalid)
        .and_then(|c| with_ledger(|ledger| boundary(&c, ledger, &args, busy)));
    let kind = if line.starts_with("SCOPE_") {
        "SCOPE"
    } else {
        "ATTEMPT"
    };
    format!("CGFREEZER_{kind} result={}\n", r.unwrap_or("HARD"))
}
fn pending_target(bytes: [u8; 12]) -> io::Result<(i32, u64)> {
    let uid = i32::from_le_bytes(bytes[..4].try_into().map_err(|_| invalid())?);
    let incarnation = u64::from_le_bytes(bytes[4..].try_into().map_err(|_| invalid())?);
    if uid < 10000 || incarnation == 0 { return Err(invalid()); }
    Ok((uid, incarnation))
}

#[test]
fn one_shot_guardian_requires_live_incarnation_and_valid_uid() {
    let mut bytes = [0u8; 12];
    bytes[..4].copy_from_slice(&10033i32.to_le_bytes());
    assert!(pending_target(bytes).is_err());
    bytes[4..].copy_from_slice(&0x1_0000_0022u64.to_le_bytes());
    assert_eq!(pending_target(bytes).unwrap(), (10033, 0x1_0000_0022));
    bytes[..4].copy_from_slice(&(-1i32).to_le_bytes());
    assert!(pending_target(bytes).is_err());
}

// Only the in-process v2 daemon can stage a child. One child per
// FREEZE_SESSION, never pooled or shared between tokens. Closing the socket
// before sending a full assignment leaves it with no lease to release.
struct PendingGuardian {
    root: PathBuf,
    token: i32,
    user: i32,
    pkg: String,
    stream: UnixStream,
    child: std::process::Child,
}

thread_local! {
    static PENDING: RefCell<Option<PendingGuardian>> = const { RefCell::new(None) };
}

pub(crate) fn cancel_pending() {
    if let Some(pending) = PENDING.with(|p| p.take()) {
        drop(pending.stream);
        reap_guardian(pending.child);
    }
}

pub(crate) fn prestart(args: &[String]) {
    cancel_pending();
    let [_, pkg, user, _, _, kind, _, token] = args else { return; };
    if kind != "backup_app_scope" || !valid_package(pkg) { return; }
    let (Ok(token), Ok(user), Some(c)) = (token.parse::<i32>(), user.parse::<i32>(), context()) else { return; };
    if token <= 0 || user < 0 || c.daemon != std::process::id() as i32 { return; }
    if let Ok((stream, child)) = spawn_guardian(&c.root, "pending", token) {
        PENDING.with(|p| p.replace(Some(PendingGuardian {
            root: c.root, token, user, pkg: pkg.clone(), stream, child,
        })));
    }
}

fn start_guardian(root: &Path, lease: &Lease) -> io::Result<(UnixStream, std::process::Child)> {
    if let Some(mut pending) = PENDING.with(|p| p.take()) {
        if pending.root == root && pending.token == lease.token
            && pending.user == lease.user && pending.pkg == lease.pkg
            && lease.daemon == std::process::id() as i32
        {
            let mut bytes = [0; 12];
            bytes[..4].copy_from_slice(&lease.uid.to_le_bytes());
            bytes[4..].copy_from_slice(&lease.incarnation.to_le_bytes());
            if pending.stream.write_all(&bytes).is_ok() {
                if std::env::var_os("SB_GUARD_PROFILE").is_some() {
                    guard_profile(format_args!("CGFREEZER_GUARDIAN_HANDOFF prestarted=true"));
                }
                return Ok((pending.stream, pending.child));
            }
        }
        drop(pending.stream);
        reap_guardian(pending.child);
    }
    spawn_guardian(root, &lease.uid.to_string(), lease.token)
}

fn spawn_guardian(root: &Path, uid: &str, token: i32) -> io::Result<(UnixStream, std::process::Child)> {
    let (ours, theirs) = UnixStream::pair()?;
    let fd: OwnedFd = theirs.into();
    let child = Command::new(std::env::current_exe()?)
        .arg0("cgfreezer")
        .arg("backup-uid-watch")
        .arg(root)
        .arg(uid)
        .arg(token.to_string())
        .stdin(Stdio::from(fd))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    Ok((ours, child))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context_fixture() -> Context {
        Context {
            root: PathBuf::from("/invalid-unused-test-scope"),
            owner: 12,
            owner_start: 23,
            daemon: 34,
            daemon_start: 45,
        }
    }

    #[test]
    #[cfg(target_os = "android")]
    #[ignore = "requires isolated Android root test directory and cgroup v2"]
    fn cleared_zombie_keeps_guard_for_replacement() -> io::Result<()> {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Child};
        struct Fixture { child: Option<Child>, groups: Vec<PathBuf> }
        impl Drop for Fixture {
            fn drop(&mut self) {
                if let Some(child) = &mut self.child {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                for group in self.groups.iter().rev() { let _ = fs::remove_dir(group); }
            }
        }
        let root = std::env::current_dir()?;
        assert!(root.starts_with("/data/local/tmp") && root.file_name().unwrap().as_encoded_bytes().starts_with(b"sb1716."));
        let mut c = context_fixture();
        c.root = root.join("lease-fixture");
        fs::create_dir(&c.root)?;
        let dir = c.root.join(".cgroup_leases");
        fs::create_dir(&dir)?;
        let mut fixture = Fixture { child: None, groups: vec![] };
        let base = Path::new("/sys/fs/cgroup").join(format!("sb-test-{}",std::process::id()));
        let uid = 99919999;
        let parent = base.join(format!("uid_{uid}"));
        for path in [&base,&parent] {
            fs::create_dir(path)?;
            fixture.groups.push(path.clone());
        }
        let pkg = "com.example.fixture";
        with_ledger(|ledger| {
            boundary(&c,ledger,&["SCOPE_BEGIN","999",pkg,"99919999","77","leaf"],false)?;
            ledger.active[0].backup_only = true;
            ledger.active[0].exclusive = true;
            Ok(())
        })?;
        let parent_fd = control(&parent)?;
        for round in 0..5 {
            let child = Command::new("/system/bin/sleep").arg("15").uid(uid as u32).spawn()?;
            let pid = child.id() as i32;
            fixture.child = Some(child);
            let start = read_proc_start_time(pid).ok_or_else(invalid)?;
            let leaf = parent.join(format!("pid_{pid}"));
            fs::create_dir(&leaf)?;
            fixture.groups.push(leaf.clone());
            let path = leaf.join("cgroup.freeze");
            let ctrl = control(&leaf)?;
            let m = ctrl.metadata()?;
            let r = Record { pid, uid, start, dev:m.dev(), ino:m.ino(),
                owner:c.owner,owner_start:c.owner_start,daemon:c.daemon,daemon_start:c.daemon_start,
                worker:17,worker_start:14,path:path.to_str().unwrap().to_owned(),
                process:pkg.into(),stopping:false };
            persist_record(&dir,&r, false)?;
            let enter = Instant::now();
            fs::write(leaf.join("cgroup.procs"),pid.to_string())?;
            if round == 0 || round == 4 { set_bit(&parent_fd,1)?; }
            assert!(wait_frozen(&path,'1',1000).0);
            let inherited_us = enter.elapsed().as_micros();
            set_bit(&ctrl,1)?;
            assert_eq!(bit(&ctrl)?,1);
            let exit = identity_fd(pid,start)?;
            fixture.child.as_mut().unwrap().kill()?;
            assert!(pidfd_exited(&exit,1000)?);
            set_bit(&ctrl,0)?;
            let at = Instant::now();
            let mut wrong = r.clone();
            wrong.start += 1;
            assert!(!retire_exited_backup_leaf(&c,&wrong)?);
            let mut until = None;
            assert!(!pending_backup_exit(&c, &wrong, &mut until, at)?);
            let mut other = r.clone();
            other.ino += 1;
            assert!(!pending_backup_exit(&c, &other, &mut until, at)?);
            assert!(pending_backup_exit(&c, &r, &mut until, at)?);
            assert!(pending_backup_exit(&c, &r, &mut until, at + Duration::from_millis(50))?);
            assert!(!pending_backup_exit(&c, &r, &mut until, at + Duration::from_secs(1))?);
            assert_eq!(read_record(&dir.join(r.key()))?.text(), r.text());
            assert_eq!(bit(&ctrl)?, 0);
            if round == 4 {
                CONTEXT.with(|ctx| *ctx.borrow_mut() = Some(c.clone()));
                set_bit(&ctrl, 1)?;
                assert!(!release_empty_owned_leaf(pkg, pid, uid, start, &path, 77)?);
                fixture.child.take().unwrap().wait()?;
                assert!(!release_empty_owned_leaf("org.wrong", pid, uid, start, &path, 77)?);
                assert!(release_empty_owned_leaf(pkg, pid, uid, start + 1, &path, 77).is_err());
                assert_eq!(bit(&ctrl)?, 1);
                assert!(release_empty_owned_leaf(pkg, pid, uid, start, &path, 77)?);
                assert_eq!(bit(&ctrl)?, 0);
                assert!(release_empty_owned_leaf(pkg, pid, uid, start, &path, 77)?);
                assert!(release_empty_owned_leaf(pkg, pid, uid, start, &path, 78).is_err());
                set_bit(&ctrl, 1)?;
                assert!(!release_empty_owned_leaf(pkg, pid, uid, start, &path, 77)?);
                assert_eq!(bit(&ctrl)?, 1);
                set_bit(&ctrl, 0)?;
                assert!(!dir.join(r.key()).exists());
                CONTEXT.with(|ctx| *ctx.borrow_mut() = None);
                continue;
            }
            if round == 3 {
                // Reaping and removal of the kernfs node are independent.
                fixture.child.take().unwrap().wait()?;
                set_bit(&parent_fd,0)?;
                let mut delayed = None;
                let retry = watch_result::<()>(&c, &r, "service", Err(invalid()), Some(&mut delayed))?;
                assert!(retry.is_none() && delayed.is_some());
                assert!(dir.join(r.key()).exists());
                CONTEXT.with(|ctx| *ctx.borrow_mut() = Some(c.clone()));
                dirty();
                service_watches()?;
                let deadline = WATCHES.with(|w| w.borrow()[0].exit_deadline.unwrap());
                std::thread::sleep(Duration::from_millis(50));
                dirty();
                service_watches()?;
                assert_eq!(WATCHES.with(|w| w.borrow()[0].exit_deadline), Some(deadline));
                assert_eq!(read_record(&dir.join(r.key()))?.text(), r.text());
                assert!(!blocked());
                fs::remove_dir(&leaf)?;
                fixture.groups.pop();
                WATCHES.with(|w| w.borrow_mut()[0].exit_deadline = Some(Instant::now()));
                service_watches()?;
                dirty();
                service_watches()?;
                assert!(!dir.join(r.key()).exists());
                assert!(!blocked());
                CONTEXT.with(|ctx| *ctx.borrow_mut() = None);
                continue;
            }
            assert!(retire_exited_backup_leaf(&c,&r)?);
            println!("SB_ZOMBIE round={round} attach_to_frozen_us={inherited_us} retire_us={}",at.elapsed().as_micros());
            assert_eq!(bit(&parent_fd)?,1);
            assert!(!dir.join(r.key()).exists());
            fixture.child.take().unwrap().wait()?;
        }
        set_bit(&parent_fd,0)?;
        with_ledger(|ledger| { ledger.active.clear(); Ok(()) })?;
        fs::remove_dir_all(c.root)
    }

    #[test]
    fn freezer_incarnation_and_membership() {
        let old = lease_fixture();
        let newer = Lease { incarnation: 2, ..old.clone() };
        assert_ne!(Lease::decode(&newer.encode()).unwrap(), old);
        let legacy = old.encode().replacen("3 1 ", "2 ", 1);
        assert_eq!(Lease::decode(&legacy).unwrap().incarnation, 0);
        assert!(Lease::decode(&old.encode().replacen("3 1 ", "3 0 ", 1)).is_err());
        assert!(populated_matches("populated 1\nfrozen 1", false));
        assert!(populated_matches("populated 0\nfrozen 0", true));
        for bad in ["", "populated 1", "populated 0\npopulated 1", "populated 00"] {
            assert!(!populated_matches(bad, true));
        }
    }
    #[test]
    fn isolated_control_loss_rejects_snapshot_only_on_confirmed_departure() -> io::Result<()> {
        let mut c = context_fixture();
        c.root = std::env::temp_dir().canonicalize()?
            .join(format!("speedbackup-sandbox-{}", std::process::id()));
        fs::create_dir(&c.root)?;
        let primary = c.root.join("uid_10241");
        fs::create_dir(&primary)?;
        let pid = std::process::id() as i32;
        let mut task = KillTarget {
            pid, uid: 99041, start_time: 11, process: "org.example.app:sandboxed_process0".into(),
        };
        let leaf = c.root.join(format!("pid_{pid}"));
        fs::create_dir(&leaf)?;
        let ctrl = leaf.join("cgroup.freeze");
        let events = leaf.join("cgroup.events");
        fs::write(&ctrl, "1\n")?;
        fs::write(&events, "populated 1\nfrozen 1\n")?;
        let verified = isolated_controls(&c, &task, &leaf, &primary)?;
        assert_eq!(verified.1, fs::metadata(&ctrl)?.ino());
        let journal = c.root.join(".cgroup_leases");
        fs::write(&journal, b"not a directory")?;
        assert_eq!(isolated_controls(&c, &task, &leaf, &primary).unwrap_err().raw_os_error(),
            Some(libc::ENOTDIR));
        fs::remove_file(journal)?;
        // ENOENT on a required control with both owners present is not churn.
        fs::remove_file(events)?;
        assert_eq!(isolated_controls(&c, &task, &leaf, &primary).unwrap_err().kind(),
            io::ErrorKind::NotFound);
        let esrch = || io::Error::from_raw_os_error(ESRCH);
        let gone_fd = || io::Error::from_raw_os_error(libc::ENODEV);
        assert_eq!(isolated_read_error(gone_fd(), pid, &leaf, &primary).raw_os_error(),
            Some(libc::ENODEV));
        assert_eq!(isolated_read_error(esrch(), pid, &leaf, &primary).raw_os_error(), Some(ESRCH));
        // Exercise the same required-control read after the original PID exited.
        task.pid = i32::MAX;
        assert_eq!(isolated_read_error(gone_fd(), task.pid, &leaf, &primary).kind(),
            io::ErrorKind::InvalidData);
        assert_eq!(isolated_controls(&c, &task, &leaf, &primary).unwrap_err().kind(),
            io::ErrorKind::InvalidData);
        task.pid = pid;
        fs::remove_file(ctrl)?;
        fs::remove_dir(&leaf)?;
        // The original directory disappeared while /proc still exists.
        assert_eq!(isolated_read_error(gone_fd(), pid, &leaf, &primary).kind(),
            io::ErrorKind::InvalidData);
        assert_eq!(isolated_controls(&c, &task, &leaf, &primary).unwrap_err().kind(),
            io::ErrorKind::InvalidData);
        assert_eq!(isolated_read_error(esrch(), pid, &leaf, &primary).kind(),
            io::ErrorKind::InvalidData);
        for code in [libc::EIO, libc::EACCES] {
            let error = isolated_read_error(io::Error::from_raw_os_error(code), pid, &leaf, &primary);
            assert_eq!(error.raw_os_error(), Some(code));
        }
        fs::remove_dir(&primary)?;
        assert_eq!(isolated_read_error(gone_fd(), pid, &leaf, &primary).raw_os_error(),
            Some(libc::ENODEV));
        assert_eq!(isolated_read_error(esrch(), pid, &leaf, &primary).raw_os_error(), Some(ESRCH));
        fs::remove_dir(&c.root)?;
        Ok(())
    }

    #[test]
    fn supplemental_hold_never_certifies_the_package_or_shortcuts_the_observer() {
        let (guardian, _peer) = UnixStream::pair().unwrap();
        let mut h = Hold {
            supplement: true, isolated: Isolates::new(), lease: lease_fixture(),
            ctrl: File::open("/dev/null").unwrap(), events: File::open("/dev/null").unwrap(),
            guardian,
        };
        // Even if all sandboxes departed while the parent was parked.
        assert_eq!(admission(Some(&h)), "LEAF");
        h.supplement = false;
        assert_eq!(admission(Some(&h)), "PARENT");
    }

    pub(super) fn lease_fixture() -> Lease {
        Lease {
            incarnation: 1,
            layout: "apps",
            user: 0,
            uid: 10241,
            token: 12,
            pkg: "com.example.test".into(),
            daemon: 34,
            daemon_start: 45,
            owner: 12,
            owner_start: 23,
            dev: 1,
            ino: 22,
            boot: "01234567-89ab-cdef-0123-456789abcdef".into(),
        }
    }
    #[test]
    fn journal_rejects_shared_system_isolated_and_cross_user_identities() {
        let r = lease_fixture();
        assert_eq!(Lease::decode(&r.encode()).unwrap(), r);
        for uid in [999, 20000, 99001, 110241] {
            assert!(Lease::decode(&Lease { uid, ..r.clone() }.encode()).is_err());
        }
        assert!(Lease::decode(
            &Lease {
                pkg: "../example".into(),
                ..r.clone()
            }
            .encode()
        )
        .is_err());
        assert_ne!(r.intent(Path::new("/run")), r.journal(Path::new("/run")));
        assert!(app_uid(1, 110241));
    }

    #[test]
    fn uid_candidate_disappearance_is_not_a_membership_receipt() -> io::Result<()> {
        let layout = std::env::temp_dir().join(format!("sb-parent-race-{}", std::process::id()));
        let group = layout.join("uid_10241");
        fs::create_dir(&layout)?;
        fs::create_dir(&group)?;
        let control = group.join("cgroup.freeze");
        let pinned = File::create(&control)?;
        let stale = || candidate_read::<()>(&group, &pinned, "test",
            Err(io::Error::from_raw_os_error(libc::ENODEV)));
        assert_eq!(stale().unwrap_err().raw_os_error(), Some(libc::ENODEV));
        let probe = |candidate| membership_result(&group, candidate,
            verify_group_membership(&group, 10241, HashSet::new(), true));
        let missing = io::ErrorKind::NotFound;
        // Missing events, then missing procs, on an existing parent.
        assert_eq!(probe(Some(&pinned)).unwrap_err().kind(), missing);
        fs::write(group.join("cgroup.events"), "populated 0\nfrozen 0\n")?;
        assert_eq!(probe(Some(&pinned)).unwrap_err().kind(), missing);
        fs::remove_file(group.join("cgroup.events"))?;
        fs::remove_file(&control)?;
        fs::remove_dir(&group)?;
        assert!(!probe(Some(&pinned))?);
        let open = || candidate_read(&group, &pinned, "test", File::open(group.join("cgroup.events")));
        assert!(open()?.is_none());
        assert!(stale()?.is_none());
        for errno in [libc::ENOENT, libc::ENODEV, libc::EIO, libc::EACCES] {
            let fault = |ok| inventory_read::<()>(&group, &pinned,
                Err(io::Error::from_raw_os_error(errno)), || Ok(ok));
            assert!(fault(false).is_err());
            if matches!(errno, libc::ENOENT | libc::ENODEV) {
                assert!(fault(true)?.is_none());
            } else { assert!(fault(true).is_err()); }
        }
        assert!(inventory_read(&group, &pinned,
            verify_group_membership(&group, 10241, HashSet::new(), true), || Ok(true))?.is_none());
        // A group reappearing while the lease is checked is a replacement.
        assert!(inventory_read::<()>(&group, &pinned, Err(io::Error::from_raw_os_error(libc::ENOENT)), || {
            fs::create_dir(&group)?;
            Ok(true)
        }).is_err());
        fs::remove_dir(&group)?;
        assert!(inventory_read::<()>(&group, &pinned, Err(io::Error::from_raw_os_error(libc::ENOENT)), || Err(invalid())).is_err());
        assert!(candidate_read::<()>(&group, &pinned, "test", Err(io::Error::from_raw_os_error(libc::EIO))).is_err());
        assert!(candidate_read::<()>(&group, &pinned, "test", Err(missing.into())).is_err());
        let nonempty = HashSet::from([(7, 42u64)]);
        assert!(!membership_result(&group, Some(&pinned),
            verify_group_membership(&group, 10241, nonempty, false))?);
        assert_eq!(probe(None).unwrap_err().kind(), missing);
        for kind in [io::ErrorKind::PermissionDenied,io::ErrorKind::InvalidData,io::ErrorKind::Other] {
            assert_eq!(membership_result(&group, Some(&pinned), Err(kind.into())).unwrap_err().kind(), kind);
        }
        let earlier = verify_group_membership(&group, 10241, HashSet::new(), true);
        fs::create_dir(&group)?;
        assert_eq!(membership_result(&group, Some(&pinned), earlier).unwrap_err().kind(), missing);
        assert_eq!(open().unwrap_err().kind(), missing);
        assert_eq!(stale().unwrap_err().raw_os_error(), Some(libc::ENODEV));
        fs::remove_dir(&group)?;
        fs::remove_dir(&layout)?;
        assert_eq!(stale().unwrap_err().raw_os_error(), Some(libc::ENODEV));
        assert_eq!(probe(Some(&pinned)).unwrap_err().kind(), missing);
        Ok(())
    }

    #[test]
    fn renewal_requires_kernel_confirmation_of_empty_membership() {
        let group =
            std::env::temp_dir().join(format!("speedbackup-empty-uid-{}", std::process::id()));
        fs::create_dir(&group).unwrap();
        let events = group.join("cgroup.events");
        let members = group.join("cgroup.procs");
        fs::write(&events, "populated 0\nfrozen 0\n").unwrap();
        fs::write(&members, "").unwrap();
        assert!(!verify_group_membership(&group, 10241, HashSet::new(), false).unwrap());
        assert!(verify_group_membership(&group, 10241, HashSet::new(), true).unwrap());
        fs::write(&events, "populated 1\nfrozen 0\n").unwrap();
        assert!(!verify_group_membership(&group, 10241, HashSet::new(), true).unwrap());
        fs::write(&events, "populated 0\nfrozen 0\n").unwrap();
        fs::write(&members, format!("{}\n", std::process::id())).unwrap();
        assert!(!verify_group_membership(&group, 10241, HashSet::new(), true).unwrap());
        fs::remove_file(events).unwrap();
        fs::remove_file(members).unwrap();
        fs::remove_dir(group).unwrap();
    }

    #[test]
    fn pidfd_error_alone_is_not_process_death() {
        for flags in [0, 2, 8, 32, 8 | 32] {
            assert!(!pidfd_exit_event(flags));
        }
        for flags in [1, 16, 1 | 16] {
            assert!(pidfd_exit_event(flags));
        }
    }

    #[test]
    fn uid_confirmation_wakes_on_guardian_loss_or_unexpected_data() -> io::Result<()> {
        let (events, _keep_events_open) = UnixStream::pair()?;
        for eof in [true, false] {
            let (guardian, mut peer) = UnixStream::pair()?;
            wait_parent_event(&events, &guardian, 0)?;
            if eof {
                drop(peer);
            } else {
                peer.write_all(b"x")?;
            }
            let error = wait_parent_event(&events, &guardian, 1000).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(error.to_string(), "uid_freezer_guardian_disconnected");
        }
        Ok(())
    }

    #[test]
    fn uid_confirmation_preserves_event_hangup_and_guardian_priority() -> io::Result<()> {
        let (events, source) = UnixStream::pair()?;
        let (guardian, peer) = UnixStream::pair()?;
        drop(source);
        assert_eq!(
            wait_parent_event(&events, &guardian, 0).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        drop(peer);
        assert_eq!(
            wait_parent_event(&events, &guardian, 0).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        Ok(())
    }

    #[test]
    fn exited_leaf_rejects_another_thread_or_invalid_membership() {
        assert!(has_only_departed_thread("", 16124));
        assert!(has_only_departed_thread("16124\n", 16124));
        assert!(!has_only_departed_thread("16124\n16125\n", 16124));
        assert!(!has_only_departed_thread("unreadable", 16124));
    }

    #[test]
    fn parent_release_disarms_only_owned_descendant_records() {
        let lease = lease_fixture();
        let r = Record {
            pid: 555,
            uid: lease.uid,
            start: 11,
            dev: 12,
            ino: 13,
            owner: lease.owner,
            owner_start: lease.owner_start,
            daemon: lease.daemon,
            daemon_start: lease.daemon_start,
            worker: 44,
            worker_start: 32,
            path: lease
                .path()
                .join("pid_555/cgroup.freeze")
                .to_str()
                .unwrap()
                .to_owned(),
            process: format!("{}:worker", lease.pkg),
            stopping: false,
        };
        assert!(owns_descendant(&lease, &r));
        for foreign in [
            Record {
                process: format!("{}.sibling", lease.pkg),
                ..r.clone()
            },
            Record {
                uid: lease.uid + 1,
                ..r.clone()
            },
            Record {
                owner_start: r.owner_start + 1,
                ..r.clone()
            },
            Record {
                daemon_start: r.daemon_start + 1,
                ..r.clone()
            },
            Record {
                path: format!(
                    "/sys/fs/cgroup/apps/uid_{}0/pid_555/cgroup.freeze",
                    lease.uid
                ),
                ..r.clone()
            },
            Record {
                path: lease
                    .path()
                    .join("cgroup.freeze")
                    .to_str()
                    .unwrap()
                    .to_owned(),
                ..r.clone()
            },
        ] {
            assert!(!owns_descendant(&lease, &foreign));
        }
    }
    #[test]
    fn private_socket_eof_is_evidence_before_any_pidfd_event() {
        let (mut monitor, mut daemon) = UnixStream::pair().unwrap();
        assert!(!peer_disconnected(&mut monitor, 8).unwrap());
        daemon.write_all(b"x").unwrap();
        assert!(!peer_disconnected(&mut monitor, 1).unwrap());
        drop(daemon);
        assert!(peer_disconnected(&mut monitor, 1).unwrap());
        assert!(!pidfd_exit_event(0));
    }

    #[test]
    fn guardian_cancels_only_its_own_uncommitted_intent() {
        // Live journals require UID 0, the same privilege as this Android test.
        if parse_status_uid_c(std::process::id() as i32) != 0 {
            return;
        }
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("speedbackup-intent-{}-{nonce}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let dir = root.join(".cgroup_leases");
        fs::create_dir(&dir).unwrap();
        let r = lease_fixture();
        r.persist(&root).unwrap();
        let prior = Lease { incarnation: r.incarnation + 1, ..r.clone() };
        assert!(discard_intent(&root, &prior).is_err());
        assert!(r.intent(&root).exists());
        release(&root, &prior, None).unwrap();
        fs::rename(r.intent(&root), r.journal(&root)).unwrap();
        release(&root, &prior, None).unwrap();
        assert_eq!(read_lease(&r.journal(&root)).unwrap(), r);
        fs::rename(r.journal(&root), r.intent(&root)).unwrap();
        let old = Lease {
            daemon_start: r.daemon_start + 1,
            ..r.clone()
        };
        {
            let _lock = journal_lock(&dir).unwrap();
            assert!(discard_intent(&root, &old).is_err());
            assert!(discard_intent(&root, &r).unwrap());
            assert!(!discard_intent(&root, &r).unwrap());
            assert_eq!(
                fs::rename(r.intent(&root), r.journal(&root))
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::NotFound
            );
        }
        fs::remove_file(dir.join(".lock")).unwrap();
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn nested_scope_operations_fail_closed_then_restore_ledger() {
        assert!(with_ledger(|_| {
            assert!(with_ledger(|_| Ok(())).is_err());
            assert!(SCOPES.with(|p| p.try_borrow().is_err()));
            Err::<(), _>(invalid())
        })
        .is_err());
        assert!(with_ledger(|_| Ok(())).is_ok());
    }

    #[test]
    fn stale_negative_receipts_do_not_exhaust_attempt_capacity() {
        let mut ledger = Ledger::default();
        for i in 0..300 {
            ledger.seal((0, "com.example.test".into(), format!("tar-{i}")));
        }
        assert_eq!(ledger.sealed.len(), 256);
        let missing = (0..300)
            .map(|i| format!("tar-{i}"))
            .find(|id| {
                !ledger
                    .sealed
                    .contains_key(&(0, "com.example.test".into(), id.clone()))
            })
            .unwrap();
        assert!(boundary(
            &context_fixture(),
            &mut ledger,
            &["ATTEMPT_FINISH", "0", "com.example.test", &missing],
            false
        )
        .is_err());
    }

    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    #[test]
    fn prejournal_rename_requires_idle_member_and_rejects_conflicting_birth() {
        let c = context_fixture();
        let mut t = KillTarget { pid: 728, uid: 10241, start_time: 87, process: "com.example.test".into() };
        with_ledger(|l| {
            boundary(&c, l, &["SCOPE_BEGIN", "0", "com.example.test", "10241", "12", "leaf"], false)?;
            l.active[0].exclusive = true;
            Ok(())
        }).unwrap();
        let change = |f: fn(&mut Scope)| with_ledger(|l| { f(&mut l.active[0]); Ok(()) }).unwrap();
        assert!(scanned_member_owner(&t).is_none());
        change(|s| s.respawn_guard = true);
        assert!(scanned_member_owner(&t).is_some());
        assert!(!idle_respawn_owner(&t));
        let mut prior = t.clone();
        prior.start_time -= 1;
        assert!(!track_scanned_member(&prior, &t));
        assert!(track_scanned_member(&t, &t));
        assert!(idle_respawn_owner(&t));
        assert!(!track_scanned_member(&t, &t));
        change(|s| { s.pending_pids.clear(); });
        t.process.push_str(":MSF");
        assert!(scanned_member_owner(&t).is_some());
        assert!(!track_scanned_member(&prior, &t));
        assert!(track_scanned_member(&t, &t));
        assert!(idle_respawn_owner(&t));
        t.process = "com.example.test".into();
        change(|s| { s.pending_pids.insert(728, 88); });
        assert!(scanned_member_owner(&t).is_none());
        assert!(!track_scanned_member(&t, &t));
        change(|s| { assert_eq!(s.pending_pids.remove(&728), Some(88)); s.pending_pids.insert(728, 87); });
        assert!(scanned_member_owner(&t).is_some());
        change(|s| s.promoted_writer = true);
        assert!(scanned_member_owner(&t).is_none());
        change(|s| { s.pending_pids.clear(); s.promoted_writer = false; s.write_attempt = Some("busy".into()); });
        assert!(scanned_member_owner(&t).is_none());
        assert!(!track_scanned_member(&t, &t));
        change(|s| { s.write_attempt = None; s.quiet_nonce = Some("busy".into()); });
        assert!(!track_scanned_member(&t, &t));
        with_ledger(|l| { l.active.clear(); Ok(()) }).unwrap();
    }

    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    #[test]
    fn scanned_child_wait_requires_a_unique_idle_restore_scope() {
        let c = context_fixture();
        let mut t = KillTarget { pid: 728, uid: 10241, start_time: 87, process: "com.example.test:MSF".into() };
        with_ledger(|l| {
            boundary(&c, l, &["SCOPE_BEGIN", "0", "com.example.other", "10242", "11", "opaque-stop"], false)?;
            boundary(&c, l, &["SCOPE_BEGIN", "0", "com.example.test", "10241", "12", "leaf"], false)?;
            l.active[1].exclusive = true;
            l.active[1].respawn_guard = true;
            Ok(())
        }).unwrap();
        let edit = |i:usize, f:fn(&mut Scope)| with_ledger(|l| { f(&mut l.active[i]); Ok(()) }).unwrap();
        assert_eq!(scanned_member_owner(&t), Some(12));
        assert!(!can_follow_rename(&t));
        for name in ["com.example.test:", "com.example.test:MSF:2",
                     "com.example.test_zygote", "com.example.other:MSF", "<pre-initialized>"] {
            t.process = name.into();
            assert_eq!(scanned_member_owner(&t), None);
        }
        t.process = "com.example.test:MSF".into();
        edit(1, |s| { assert!(s.pending_pids.is_empty()); s.pending_pids.insert(728, 86); });
        assert_eq!(scanned_member_owner(&t), None);
        edit(1, |s| { s.pending_pids.insert(728, 87); });
        assert_eq!(scanned_member_owner(&t), Some(12));
        assert!(idle_respawn_owner(&t));
        edit(1, |s| s.pending_pids.clear());
        assert!(track_scanned_member(&t, &t));
        assert!(idle_respawn_owner(&t));
        assert!(!track_scanned_member(&t, &t));
        edit(0, |s| {s.token=12;});
        assert!(!idle_respawn_owner(&t));
        assert_eq!(scanned_member_owner(&t), None);
        edit(0, |s| {s.token=11;s.uid=10241;});
        assert_eq!(scanned_member_owner(&t), None);
        edit(0, |s| {s.uid=10242;s.pending_pids.insert(728, 87);});
        assert_eq!(scanned_member_owner(&t), None);
        edit(0, |s| {s.pending_pids.clear();s.write_attempt=Some("busy".into());});
        assert_eq!(scanned_member_owner(&t), None);
        edit(0, |s| s.write_attempt=None);
        edit(1, |s| s.promoted_writer=true);
        assert_eq!(scanned_member_owner(&t), None);
        edit(1, |s| {s.promoted_writer=false;s.backup_only=true;});
        assert_eq!(scanned_member_owner(&t), None);
        with_ledger(|l| { l.active.clear(); Ok(()) }).unwrap();
    }

    #[test]
    fn deferred_respawn_requires_unique_idle_owner_and_same_birth() {
        let c = context_fixture();
        let mut t = KillTarget { pid: 728, uid: 10241, start_time: 87, process: "com.example.test".into() };
        with_ledger(|l| {
            boundary(&c, l, &["SCOPE_BEGIN", "0", "com.example.other", "10242", "11", "opaque-stop"], false)?;
            boundary(&c, l, &["SCOPE_BEGIN", "0", "com.example.test", "10241", "12", "leaf"], false)?;
            l.active[1].exclusive = true;
            l.active[1].respawn_guard = true;
            Ok(())
        }).unwrap();
        let sibling = |f: fn(&mut Scope)| with_ledger(|l| { f(&mut l.active[0]); Ok(()) }).unwrap();
        assert!(scanned_member_owner(&t).is_some());
        assert!(!idle_respawn_owner(&t));
        assert!(track_scanned_member(&t, &t));
        assert!(can_follow_rename(&t));
        assert!(idle_respawn_owner(&t));
        assert!(!sole_idle_pid_owner(&t));
        t.start_time += 1;
        assert!(scanned_member_owner(&t).is_none() && !can_follow_rename(&t));
        t.start_time -= 1;
        sibling(|s| s.token = 12);
        assert!(!can_follow_rename(&t));
        sibling(|s| { s.token = 11; s.uid = 10241; });
        assert!(!can_follow_rename(&t));
        sibling(|s| { s.uid = 10242; s.pending_pids.insert(728, 89); });
        assert!(!can_follow_rename(&t));
        sibling(|s| { s.pending_pids.clear(); s.write_attempt = Some("busy".into()); });
        assert!(!can_follow_rename(&t));
        sibling(|s| { s.write_attempt = None; s.backup_only = true; });
        assert!(!can_follow_rename(&t));
        sibling(|s| { s.backup_only = false; s.opaque_stop = false; s.respawn_guard = true; });
        assert!(can_follow_rename(&t));
        with_ledger(|l| { l.active[1].promoted_writer = true; Ok(()) }).unwrap();
        assert!(!can_follow_rename(&t));
        with_ledger(|l| { l.active.clear(); Ok(()) }).unwrap();
    }

    #[test]
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    fn backup_specialization_wait_cannot_borrow_restore_or_writer_ownership() {
        let c = context_fixture();
        let mut t = KillTarget { pid: 728, uid: 10241, start_time: 87, process: "com.example.test".into() };
        with_ledger(|l| {
            boundary(&c, l, &["SCOPE_BEGIN", "0", "com.example.test", "10241", "12", "leaf"], false)?;
            l.active[0].exclusive = true;
            Ok(())
        }).unwrap();
        let edit = |f: fn(&mut Scope)| with_ledger(|l| { f(&mut l.active[0]); Ok(()) }).unwrap();
        assert_eq!(backup_publication_owner(&t), None);
        edit(|s| s.backup_only = true);
        assert_eq!(backup_publication_owner(&t), Some(12));
        for name in ["com.example.test:", "com.example.test:MSF:other",
                     "com.example.test_zygote", "com.example.other", "<pre-initialized>"] {
            t.process = name.into();
            assert_eq!(backup_publication_owner(&t), None);
        }
        t.process = "com.example.test:MSF".into();
        assert_eq!(backup_publication_owner(&t), Some(12));
        t.uid += 1;
        assert_eq!(backup_publication_owner(&t), None);
        t.uid -= 1;
        edit(|s| { s.pending_pids.insert(728, 86); });
        assert_eq!(backup_publication_owner(&t), None);
        edit(|s| { s.pending_pids.clear(); s.respawn_guard = true; });
        assert_eq!(backup_publication_owner(&t), None);
        edit(|s| { s.respawn_guard = false; s.write_attempt = Some("busy".into()); });
        assert_eq!(backup_publication_owner(&t), None);
        edit(|s| { s.write_attempt = None; s.promoted_writer = true; });
        assert_eq!(backup_publication_owner(&t), None);
        edit(|s| { s.promoted_writer = false; s.role_writer = true; });
        assert_eq!(backup_publication_owner(&t), None);
        edit(|s| { s.role_writer = false; });
        assert_eq!(backup_publication_owner(&t), Some(12));
        with_ledger(|l| {
            boundary(&c, l, &["SCOPE_BEGIN", "0", "com.example.other", "10242", "13", "leaf"], false)?;
            Ok(())
        }).unwrap();
        assert_eq!(backup_publication_owner(&t), None);
        with_ledger(|l| { l.active.clear(); Ok(()) }).unwrap();
    }

    #[test]
    fn v1_drain_requires_exact_retired_control_and_idle_scope() -> io::Result<()> {
        let c = context_fixture();
        let t = KillTarget { pid: 721, uid: 10241, start_time: 85, process: "com.example.test".into() };
        let dir = std::env::temp_dir().join(format!("sb-retire-test-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let path = dir.join("freezer.state");
        let procs = dir.join("cgroup.procs");
        let state = File::create(&path)?;
        let key = V1Control::pinned(12, t.uid, t.pid, t.start_time, &state)?;
        let meta = dir.metadata()?;
        with_ledger(|l| {
            boundary(&c, l, &["SCOPE_BEGIN", "0", "com.example.test", "10241", "12", "leaf"], false)?;
            let s = &mut l.active[0];
            s.exclusive = true;
            s.backup_only = true;
            Ok(())
        })?;
        let check = |v: &KillTarget| draining_v1("com.example.test", v, &procs);
        assert_eq!(check(&t), None);
        with_ledger(|l| {
            let retirement = key.retire(|| Ok(true))?.ok_or_else(invalid)?;
            l.active[0].retiring_v1_groups.push((dir.clone(), meta.dev(), meta.ino(), retirement));
            Ok(())
        })?;
        assert_eq!(check(&t), Some(key));
        assert_eq!(draining_v1("com.example.other", &t, &procs), None);
        assert_eq!(check(&KillTarget { start_time: 84, ..t.clone() }), None);
        with_ledger(|l| { l.active[0].write_attempt = Some("busy".into()); Ok(()) })?;
        assert_eq!(check(&t), None);
        with_ledger(|l| { l.active[0].write_attempt = None; Ok(()) })?;
        fs::remove_file(&path)?;
        File::create(&path)?;
        assert_eq!(check(&t), None);
        with_ledger(|l| { l.active.clear(); Ok(()) })?;
        assert_eq!(key.unless_retiring(|| true), Some(true));
        fs::remove_file(path)?;
        fs::remove_dir(dir)
    }

    #[test]
    fn empty_observer_rejects_conflicts_and_never_issues_a_receipt() {
        let c = context_fixture();
        let mut l = Ledger::default();
        boundary(&c, &mut l, &["SCOPE_BEGIN", "0", "com.example.test", "10241", "12", "leaf"], false).unwrap();
        let s = &mut l.active[0];
        assert!(!empty_observer_idle(s, 10241, 12));
        s.exclusive = true;
        s.backup_only = true;
        assert!(empty_observer_idle(s, 10241, 12));
        assert!(!can_park_renewal(s));
        s.renew_layout = Some("apps");
        assert!(can_park_renewal(s));
        s.attempts.insert("busy".to_owned(), 1);
        assert!(!can_park_renewal(s));
        s.attempts.clear();
        s.write_attempt = Some("writer".into());
        assert!(!can_park_renewal(s));
        s.write_attempt = None;
        s.renew_layout = None;
        // Both forms of UID coverage must authenticate the same incarnation.
        // A parked parent, or a stale grant, cannot certify an empty UID.
        let (guardian, _peer) = UnixStream::pair().unwrap();
        s.hold = Some(Hold {
            supplement: false, isolated: Isolates::new(),
            lease: Lease { incarnation: 0, ..lease_fixture() },
            ctrl: File::open("/dev/null").unwrap(), events: File::open("/dev/null").unwrap(),
            guardian,
        });
        assert!(!empty_observer_proof(&c, s).unwrap());
        s.hold.as_mut().unwrap().supplement = true;
        assert!(!empty_observer_proof(&c, s).unwrap());
        s.hold = None;
        // An idle scope or an empty inventory alone cannot vouch for a PID.
        assert!(!verify_supplement(&c, s, 10241, 12, &observer_members(42, &["23"]).unwrap()).unwrap());
        assert!(!verify_supplement(&c, s, 10241, 12, &std::collections::BTreeMap::from([(42,0),(44,17)])).unwrap());
        for (name, main, helper) in [("p.a",true,false),("p.a_zygote",false,true),
            ("p.a_zygote_native",false,true),("p.a:zygote",false,false),
            ("p.a_zygote:1",false,false),("p.b_zygote",false,false),("zygote64",false,false)] {
            assert_eq!(supplement_name("p.a",name,false),main);
            assert_eq!(supplement_name("p.a",name,true),helper);
        }
        assert!(!empty_observer_idle(s, 10242, 12));
        assert!(!empty_observer_idle(s, 10241, 11));
        s.write_attempt = Some("active".into());
        assert!(!empty_observer_idle(s, 10241, 12));
        s.write_attempt = None;
        s.pending_pids.insert(42, 23);
        assert!(!empty_observer_idle(s, 10241, 12));
        s.pending_pids.clear();
        let args = ["SCOPE_OBSERVER_EVENT", "0", "com.example.test", "10241", "12", "-1", "verify-empty"];
        for busy in [true, false] {
            assert_eq!(boundary(&c, &mut l, &args, busy).unwrap(), "RESCAN");
        }
    }

    #[test]
    fn opaque_stop_cannot_attest_coverage_or_run_during_write() {
        let c = context_fixture();
        let mut ledger = Ledger::default();
        let args = ["SCOPE_BEGIN", "0", "com.example.test", "10241", "12", "opaque-stop"];
        assert_eq!(boundary(&c, &mut ledger, &args, false).unwrap(), "LEAF");
        assert!(boundary(&c, &mut ledger, &["SCOPE_BEGIN", "0", "com.example.test",
            "10241", "12", "opaque"], false).is_err());
        let s = &mut ledger.active[0];
        assert!(opaque_stop_idle(s));
        assert!(!may_refresh_leaf_event(s));
        assert!(matches!(sample_coverage(&c, s), Ok(Coverage::Unsupported)));
        s.write_attempt = Some("busy".into());
        assert!(!opaque_stop_idle(s));
        s.write_attempt = None;
        s.opaque_stop = false;
        assert!(!opaque_stop_idle(s));
    }

    #[test]
    fn specialization_requires_idle_respawn_and_exact_birth() {
        let c = context_fixture();
        let mut t = KillTarget { pid: 728, uid: 10241, start_time: 87, process: "com.example.test".into() };
        with_ledger(|l| {
            boundary(&c, l, &["SCOPE_BEGIN", "0", "com.example.test", "10241", "12", "leaf"], false)?;
            let s = &mut l.active[0];
            s.exclusive = true;
            s.pending_pids.insert(t.pid, t.start_time);
            Ok(())
        }).unwrap();
        assert!(!idle_respawn_owner(&t));
        assert!(!can_follow_rename(&t));
        let change = |f: fn(&mut Scope)| with_ledger(|l| { f(&mut l.active[0]); Ok(()) }).unwrap();
        change(|s| s.respawn_guard = true);
        assert!(idle_respawn_owner(&t));
        assert!(can_follow_rename(&t));
        t.process = "com.example.test2:MSF".into();
        assert!(!idle_respawn_owner(&t));
        assert!(!can_follow_rename(&t));
        t.process = "com.example.test:MSF".into();
        assert!(idle_respawn_owner(&t));
        assert!(can_follow_rename(&t));
        assert!(!sole_idle_pid_owner(&t));
        t.start_time += 1;
        assert!(!idle_respawn_owner(&t));
        assert!(!can_follow_rename(&t));
        t.start_time -= 1;
        t.uid += 1;
        assert!(!idle_respawn_owner(&t));
        assert!(!can_follow_rename(&t));
        t.uid -= 1;
        change(|s| s.promoted_writer = true);
        assert!(!idle_respawn_owner(&t));
        assert!(!can_follow_rename(&t));
        change(|s| { s.promoted_writer = false; s.write_attempt = Some("busy".into()); });
        assert!(!idle_respawn_owner(&t));
        assert!(!can_follow_rename(&t));
        with_ledger(|l| { l.active.clear(); Ok(()) }).unwrap();
    }

    #[test]
    fn respawn_departure_rejects_writer_and_wrong_owner() {
        let c = context_fixture();
        let r = Record {
            pid: i32::MAX, uid: 10241, start: 1, dev: 2, ino: 3,
            owner: c.owner, owner_start: c.owner_start, daemon: c.daemon,
            daemon_start: c.daemon_start, worker: 4, worker_start: 5,
            path: "/sys/fs/cgroup/uid_10241/pid_2147483647/cgroup.freeze".into(),
            process: "com.example.test".into(), stopping: true,
        };
        with_ledger(|l| {
            boundary(&c, l, &["SCOPE_BEGIN", "0", "com.example.test", "10241", "12", "leaf"], false)?;
            let s = &mut l.active[0];
            s.exclusive = true;
            s.respawn_guard = true;
            Ok(())
        }).unwrap();
        assert!(departed_respawn_target(&c, &r));
        let mut other = c.clone();
        other.owner_start += 1;
        assert!(!departed_respawn_target(&other, &r));
        with_ledger(|l| { l.active[0].write_attempt = Some("busy".into()); Ok(()) }).unwrap();
        assert!(!departed_respawn_target(&c, &r));
        with_ledger(|l| { l.active.clear(); Ok(()) }).unwrap();
    }

    #[test]
    fn unfinished_read_is_never_sealed_clean_by_release() {
        let c = context_fixture();
        let mut l = Ledger::default();
        assert_eq!(
            boundary(
                &c,
                &mut l,
                &[
                    "SCOPE_BEGIN",
                    "0",
                    "com.example.test",
                    "10241",
                    "12",
                    "leaf"
                ],
                false
            )
            .unwrap(),
            "LEAF"
        );
        let s = &mut l.active[0];
        s.attempts.insert("tar-one".into(), 0);
        s.attempts.insert("tar-two".into(), 0);
        assert!(boundary(
            &c,
            &mut l,
            &["SCOPE_END", "0", "com.example.test", "-1", "13"],
            false
        )
        .is_err());
        assert_eq!(
            boundary(
                &c,
                &mut l,
                &["SCOPE_END", "0", "com.example.test", "-1", "12"],
                false
            )
            .unwrap(),
            "RELEASED"
        );
        assert!(boundary(
            &c,
            &mut l,
            &["ATTEMPT_FINISH", "1", "com.example.test", "tar-one"],
            false
        )
        .is_err());
        assert_eq!(
            boundary(
                &c,
                &mut l,
                &["ATTEMPT_FINISH", "0", "com.example.test", "tar-one"],
                false
            )
            .unwrap(),
            "DIRTY"
        );
        assert_eq!(
            boundary(
                &c,
                &mut l,
                &["ATTEMPT_ABORT", "0", "com.example.test", "tar-two"],
                false
            )
            .unwrap(),
            "CLEAN"
        );
        assert!(boundary(
            &c,
            &mut l,
            &["ATTEMPT_FINISH", "0", "com.example.test", "tar-two"],
            false
        )
        .is_err());
    }

    #[test]
    fn epoch_sequences_are_per_append_not_file_length() -> io::Result<()> {
        let path = std::env::temp_dir().join(format!("epoch-cursor-{}", std::process::id()));
        let first = fs::OpenOptions::new().append(true).create_new(true).mode(0o600).open(&path)?;
        let second = fs::OpenOptions::new().append(true).open(&path)?;
        let reader = fs::File::open(&path)?;
        fs::remove_file(&path)?;
        let writers = [first, second].map(|mut file| std::thread::spawn(move || {
            (0..32).map(|_| append_epoch(&mut file)).collect::<io::Result<Vec<_>>>()
        }));
        let mut seqs = Vec::new();
        for writer in writers {
            for (seq, time) in writer.join().unwrap()? {
                assert!(time > 0);
                seqs.push(seq);
            }
        }
        seqs.sort_unstable();
        assert_eq!(seqs, (1..=64).collect::<Vec<_>>());
        assert!(append_epoch(&mut reader.try_clone()?).is_err());
        assert_eq!(std::io::read_to_string(reader)?, "!".repeat(64));
        Ok(())
    }

    #[test]
    fn writer_breach_wakes_and_requires_epoch_readback() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("epoch-fixture-{}", std::process::id()));
        let leases = root.join(".cgroup_leases");
        fs::create_dir_all(&leases)?;
        let pkg = "org.example.fixture";
        let path = generation_path(&root, 0, pkg);
        let mut hint = speedbackup_native_rs::event_condition::PathWake::new(&[&path]);
        assert!(hint.armed());
        let before = generation(&root, 0, pkg)?;
        fs::write(leases.join("unrelated"), b"")?;
        assert!(!hint.drain());
        assert_eq!(generation(&root, 0, pkg)?, before);
        note_breach(&root, 0, pkg, "test_notification")?;
        assert!(hint.drain());
        assert_eq!(generation(&root, 0, pkg)?, before + 1);
        fs::remove_dir_all(root)
    }

    #[test]
    fn live_role_can_prove_absence_but_never_freezes_from_a_quiet_receipt() -> io::Result<()> {
        let c = context_fixture();
        let pkg = "org.example.home";
        for (mode, other) in [
            ("exclusive-role-live", "exclusive-role"),
            ("exclusive-role", "exclusive-role-live"),
        ] {
            let mut l = Ledger::default();
            // Use the actual SCOPE_BEGIN branch with an unused app UID, as
            // observed by the next item after the last launcher process exits.
            let mut begin = ["SCOPE_BEGIN", "999", pkg, "99919999", "71", mode];
            assert_eq!(boundary(&c, &mut l, &begin, false)?, "LEAF");
            assert_eq!(boundary(&c, &mut l, &begin, false)?, "LEAF");
            begin[5] = other;
            assert!(boundary(&c, &mut l, &begin, false).is_err());
            let mut probe = ["ATTEMPT_STATUS", "999", pkg, "quiet", "quiet-start", "72"];
            assert_eq!(boundary(&c, &mut l, &probe, false)?, "STALE");
            probe[5] = "71";
            assert_eq!(boundary(&c, &mut l, &probe, true)?, "BUSY");
            for phase in ["quiet-start", "quiet-check", "quiet-end"] {
                probe[4] = phase;
                assert_eq!(boundary(&c, &mut l, &probe, false)?, "QUIET");
            }
            let write = ["ATTEMPT_BEGIN", "999", pkg, "write1", "role-write", "99919999", "71"];
            assert_eq!(boundary(&c, &mut l, &write, false)?, "UNPROTECTED");
            probe[4] = "quiet-start";
            assert_eq!(boundary(&c, &mut l, &probe, false)?, "QUIET");
            let child = KillTarget { pid: 73, uid: 99919999, start_time: 37, process: format!("{pkg}:child") };
            assert!(!observe_leaf_identity(&mut l.active[0], &child, 37, true));
            for phase in ["quiet-check", "quiet-end"] {
                probe[4] = phase;
                assert_eq!(boundary(&c, &mut l, &probe, false)?, "DIRTY");
            }
            assert!(l.active[0].write_attempt.is_none() && l.active[0].quiet_nonce.is_none());
        }
        Ok(())
    }

    #[test]
    fn quiet_child_invalidates_even_when_main_refresh_is_rejected() {
        let c = context_fixture();
        let mut l = Ledger::default();
        let pkg = "org.example.test";
        let begin = ["SCOPE_BEGIN", "999", pkg, "99919999", "71", "leaf"];
        assert_eq!(boundary(&c, &mut l, &begin, false).unwrap(), "LEAF");
        l.active[0].exclusive = true;
        l.active[0].respawn_guard = true;
        let mut args = ["ATTEMPT_STATUS", "999", pkg, "old", "quiet-start", "71"];
        assert_eq!(boundary(&c, &mut l, &args, false).unwrap(), "QUIET");
        let s = &mut l.active[0];
        assert!(may_refresh_leaf_event(s));
        let mut child = KillTarget { pid: 72, uid: s.uid + 1, start_time: 37, process: format!("{pkg}:MSF") };
        assert!(!observe_leaf_identity(s, &child, 37, true));
        child.uid = s.uid;
        assert!(!observe_leaf_identity(s, &child, 36, true));
        assert_eq!(s.quiet_nonce.as_deref(), Some("old"));
        assert!(!observe_leaf_identity(s, &child, 37, true));
        assert!(s.quiet_nonce.is_none() && s.pending_pids.is_empty());
        // No PID remains at either scan. The old nonce must still fail.
        for phase in ["quiet-check", "quiet-end"] {
            args[4] = phase;
            assert_eq!(boundary(&c, &mut l, &args, false).unwrap(), "DIRTY");
        }
        // A matching leader also invalidates silence before backend selection.
        // Simulate a mismatched backend by declining to register that leader.
        args[3] = "leader";
        args[4] = "quiet-start";
        assert_eq!(boundary(&c, &mut l, &args, false).unwrap(), "QUIET");
        child.process = pkg.to_owned();
        let s = &mut l.active[0];
        assert!(observe_leaf_identity(s, &child, 37, true));
        assert!(s.quiet_nonce.is_none() && s.pending_pids.is_empty());
        args[4] = "quiet-end";
        assert_eq!(boundary(&c, &mut l, &args, false).unwrap(), "DIRTY");

        args[3] = "new";
        args[4] = "quiet-start";
        assert_eq!(boundary(&c, &mut l, &args, false).unwrap(), "QUIET");
        args[4] = "quiet-end";
        assert_eq!(boundary(&c, &mut l, &args, false).unwrap(), "QUIET");
    }

    #[test]
    fn provider_probe_is_read_only_and_fails_closed() {
        let c = context_fixture();
        let mut l = Ledger::default();
        // A synthetic leaf avoids creating a real cgroup hold.
        let begin = [
            "SCOPE_BEGIN",
            "999",
            "org.example.test",
            "99919999",
            "71",
            "leaf",
        ];
        assert_eq!(boundary(&c, &mut l, &begin, false).unwrap(), "LEAF");
        let mut args = [
            "ATTEMPT_STATUS",
            "999",
            "org.example.test",
            "99919999",
            "quiet-probe",
            "71",
        ];
        assert_eq!(boundary(&c, &mut l, &args, false).unwrap(), "UNPROTECTED");
        l.active[0].exclusive = true;
        l.active[0].respawn_guard = true;
        assert_eq!(boundary(&c, &mut l, &args, false).unwrap(), "QUIET");
        assert!(l.active[0].quiet_nonce.is_none());
        assert_eq!(boundary(&c, &mut l, &args, true).unwrap(), "BUSY");
        args[5] = "72";
        assert_eq!(boundary(&c, &mut l, &args, false).unwrap(), "STALE");
        args[5] = "71";
        args[3] = "99919998";
        assert_eq!(boundary(&c, &mut l, &args, false).unwrap(), "LIVE");
        args[3] = "99919999";
        l.active[0].pending_pids.insert(41, 100);
        assert_eq!(boundary(&c, &mut l, &args, false).unwrap(), "LIVE");
        l.active[0].pending_pids.clear();
        l.active[0].quiet_nonce = Some("prior".into());
        assert_eq!(boundary(&c, &mut l, &args, false).unwrap(), "LIVE");
        assert_eq!(l.active[0].quiet_nonce.as_deref(), Some("prior"));
        l.active[0].quiet_nonce = None;
        let mut role = ["ATTEMPT_BEGIN", "999", "org.example.test", "123", "role-write", "99919999", "71"];
        l.active[0].respawn_guard = false;
        assert_eq!(boundary(&c, &mut l, &role, false).unwrap(), "UNPROTECTED");
        l.active[0].respawn_guard = true;
        assert_eq!(boundary(&c, &mut l, &role, false).unwrap(), "UNPROTECTED");
        l.active[0].role_writer = true;
        assert_eq!(boundary(&c, &mut l, &role, true).unwrap(), "UNPROTECTED");
        role[5] = "99919998";
        assert_eq!(boundary(&c, &mut l, &role, false).unwrap(), "UNPROTECTED");
        role[5] = "99919999";
        role[6] = "72";
        assert_eq!(boundary(&c, &mut l, &role, false).unwrap(), "UNPROTECTED");
        role[6] = "71";
        // Empty UID cannot authenticate a parent, even for the exact token.
        assert_eq!(boundary(&c, &mut l, &role, false).unwrap(), "UNPROTECTED");
        assert!(l.active[0].write_attempt.is_none());
        let plain = ["ATTEMPT_BEGIN", "999", "org.example.test", "123", "write"];
        assert_eq!(boundary(&c, &mut l, &plain, false).unwrap(), "UNPROTECTED");
        l.active[0].role_writer = false;
        l.active[0].quiet_nonce = Some("prior".into());
        let mut promote = ["ATTEMPT_BEGIN", "999", "org.example.test", "123", "promote-write", "99919999", "71"];
        assert_eq!(boundary(&c, &mut l, &promote, false).unwrap(), "UNPROTECTED");
        l.active[0].quiet_nonce = None;
        assert_eq!(boundary(&c, &mut l, &promote, true).unwrap(), "UNPROTECTED");
        promote[6] = "72";
        assert_eq!(boundary(&c, &mut l, &promote, false).unwrap(), "UNPROTECTED");
        assert!(!l.active[0].promoted_writer && l.active[0].respawn_guard);
        assert!(l.active[0].write_attempt.is_none());
    }

    #[test]
    fn opaque_package_scope_cannot_certify_any_archive() {
        let c = context_fixture();
        let mut l = Ledger::default();
        let begin = [
            "SCOPE_BEGIN",
            "0",
            "com.example.test",
            "10241",
            "12",
            "opaque",
        ];
        assert_eq!(boundary(&c, &mut l, &begin, false).unwrap(), "LEAF");
        assert_eq!(boundary(&c, &mut l, &begin, false).unwrap(), "LEAF");
        assert_eq!(
            boundary(
                &c,
                &mut l,
                &["ATTEMPT_BEGIN", "0", "com.example.test", "archive"],
                false
            )
            .unwrap(),
            "UNSUPPORTED"
        );
        assert!(l.active[0].attempts.is_empty());
        assert!(boundary(
            &c,
            &mut l,
            &[
                "SCOPE_BEGIN",
                "0",
                "com.example.test",
                "10241",
                "12",
                "leaf"
            ],
            false
        )
        .is_err());
        assert!(boundary(
            &c,
            &mut l,
            &["ATTEMPT_FINISH", "0", "com.example.test", "archive"],
            false
        )
        .is_err());
    }
    #[test]
    fn no_registered_scope_does_not_authorize_a_read_window() {
        let c = context_fixture();
        let mut l = Ledger::default();
        assert_eq!(
            boundary(
                &c,
                &mut l,
                &["ATTEMPT_BEGIN", "0", "com.example.test", "n"],
                false
            )
            .unwrap(),
            "UNGUARDED"
        );
        assert!(boundary(
            &c,
            &mut l,
            &["ATTEMPT_FINISH", "0", "com.example.test", "n"],
            false
        )
        .is_err());
        for invalid in ["", "../a", "a b", &"a".repeat(65)] {
            assert!(!valid_nonce(invalid));
        }
    }
}

// Every confirmation rechecks both the entire primary tree and exactly
// the original isolated identities. No new, replaced or vanished PID passes.
fn confirm_members(pkg: &str, user: i32, uid: i32, group: &Path, empty: bool,
                   expected: &Isolates, progress: Option<&(dyn Fn() + Sync)>) -> io::Result<bool> {
    let seen = std::sync::Mutex::new(Isolates::new());
    let valid = contained_with_hook(pkg, user, uid, group, empty, progress,
        (!expected.is_empty()).then_some(&seen), None)?;
    Ok(valid && seen.into_inner().map_err(|_| invalid())? == *expected)
}

struct Hold {
    supplement: bool,
    isolated: Isolates,
    lease: Lease,
    ctrl: File,
    events: File,
    guardian: UnixStream,
}
// A guardian owns recovery independently of its parent. Reap exited
// children without waiting on a live thaw or running a thread per package.
fn reap_guardian(mut child: std::process::Child) {
    if super::super::local_core::installed(){
        let _=std::thread::Builder::new().name("uid-reap".into()).spawn(move||{let _=child.wait();});
        return;
    }
    // The standalone daemon calls waitpid(-1, WNOHANG) on every pass.
    // Do not retain stale Child handles after that loop reaps a guardian.
    let _ = child.try_wait();
}
// After UID directory replacement the old parked lease is unavailable.
// A supplemental replacement still needs names for the independent leaf
// observer. Inspect just this UID subtree, without another /proc walk.
type RenewalMembers = std::collections::BTreeMap<i32, (u64, String)>;

fn renew_member(names: &mut RenewalMembers, t: KillTarget, uid: i32, pkg: &str) -> bool {
    t.pid > 1 && t.uid == uid && t.start_time > 0 && !transient_child_name(&t.process)
        && package_process_identity(t.pid, uid, &t.process, pkg)
        && names.insert(t.pid, (t.start_time, t.process)).is_none()
}

#[test]
fn supplement_renewal_refuses_placeholder_reuse_or_unrelated_member() {
    let mut names = RenewalMembers::new();
    let t = KillTarget { pid: 33, uid: 10078, start_time: 71, process: "a.b".into() };
    assert!(renew_member(&mut names, t.clone(), 10078, "a.b"));
    assert!(!renew_member(&mut names, t.clone(), 10078, "a.b"));
    let mut next = RenewalMembers::new();
    for name in ["<pre-initialized>", "usap64", "a.bc", "a.bc:other"] {
        assert!(!renew_member(&mut next, KillTarget { process: name.into(), ..t.clone() }, 10078, "a.b"));
    }
    assert!(!renew_member(&mut next, t.clone(), 10079, "a.b"));
    assert!(renew_member(&mut next, KillTarget { start_time: 72, ..t }, 10078, "a.b"));
    assert_ne!(names, next);
}

fn renewal_members(h: &Hold, before: bool) -> io::Result<RenewalMembers> {
    let l = &h.lease;
    let group = l.path();
    let retry = || io::Error::from(io::ErrorKind::WouldBlock);
    if !fs::read_to_string(group.join("cgroup.procs"))?.trim().is_empty() {
        return Err(retry());
    }
    let mut names = RenewalMembers::new();
    let mut waited = false;
    for entry in fs::read_dir(&group)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() { continue; }
        let dir = entry.path();
        let procs = fs::read_to_string(dir.join("cgroup.procs"))?;
        if procs.trim().is_empty() { continue; }
        let pid: i32 = procs.trim().parse().map_err(|_| retry())?;
        if pid <= 1 || dir != group.join(format!("pid_{pid}")) { return Err(retry()); }
        let birth = read_proc_start_time(pid).filter(|v| *v > 0).ok_or_else(retry)?;
        let mut w = RestartRecheck {
            pid, birth, death: None, parked: None, renewal: false, yielded: Instant::now(),
            #[cfg(all(target_os = "android", target_arch = "aarch64"))]
            rename: None,
        };
        let identity = match rearm_name(l, &w) {
            Some(t) => t,
            None if before && !waited => {
                w.death = Some(identity_fd(pid, birth)?);
                waited = true;
                await_supplement_name(h, &w).ok_or_else(retry)?
            }
            None => return Err(retry()),
        };
        if !renew_member(&mut names, identity, l.uid, &l.pkg) { return Err(retry()); }
    }
    Ok(names)
}

// An app zygote can outlive the verified package stop. If its leaf is
// independently held, adding a UID freeze here traps the next USAP at uid 0
// before Android can publish its identity. Keep the existing leaf and use
// the normal respawn observer. This is never a writer or parent receipt.
fn sole_respawn_zygote(
    pkg: &str, uid: i32, sole: Option<(i32, u64)>,
    mut snapshot: impl FnMut(i32, u64) -> Option<KillTarget>,
    recheck: impl FnOnce(i32, u64) -> bool,
) -> bool {
    let Some((pid, birth)) = sole.filter(|&(p, b)| p > 1 && b > 0) else { return false; };
    let Some(t) = snapshot(pid, birth) else { return false; };
    t.pid == pid && t.uid == uid && t.start_time == birth && supplement_name(pkg, &t.process, true)
        && recheck(pid, birth) && snapshot(pid, birth).is_some_and(|again| t.same_as(&again))
}

fn retained_zygote(pkg: &str, user: i32, uid: i32, group: &Path, parent: &ParentCandidate<'_>) -> bool {
    sole_respawn_zygote(pkg, uid, parent.sole, |pid, birth| {
        // snapshot_for_uid also checks DE owner and the corresponding
        // app_zygote/native_app_zygote domain, independently on both sides.
        let t = snapshot_for_uid(pid, pkg, user, Some(uid)).ok()?;
        if !supplement_name(pkg, &t.process, true) { return None; }
        let leaf = cg_v2_dir_for_pid(pid)?;
        (leaf == group.join(format!("pid_{pid}"))
            && cgroup_lease::owns_frozen_leaf(pid, uid, birth, &leaf.join("cgroup.freeze")))
            .then_some(t)
    }, |pid, birth| {
        let Ok(old) = parent.ctrl.metadata() else { return false; };
        matches!(verify_group_membership(group, uid, HashSet::from([(pid, birth)]), false), Ok(true))
            && control(group).and_then(|ctrl| ctrl.metadata()).is_ok_and(|new|
                old.dev() == new.dev() && old.ino() == new.ino())
            && matches!(bit(parent.ctrl), Ok(0))
    })
}

#[test]
fn respawn_leaf_requires_one_stable_owned_zygote_and_unchanged_tree() {
    let target = KillTarget { pid: 33, uid: 10078, start_time: 71, process: "a.b_zygote_native".into() };
    let sole = Some((33, 71));
    let check = |member, first: Option<KillTarget>, second, same| {
        let mut reads = [first, second].into_iter();
        sole_respawn_zygote("a.b", 10078, member, |_, _| reads.next().flatten(), |_, _| same)
    };
    let owned = Some(target.clone());
    for name in ["a.b_zygote", "a.b_zygote_native"] {
        let t = Some(KillTarget { process: name.into(), ..target.clone() });
        assert!(check(sole, t.clone(), t, true));
    }
    for invalid in [None, Some((1, 71)), Some((33, 0)), Some((33, 72)), Some((34, 71))] {
        assert!(!check(invalid, owned.clone(), owned.clone(), true));
    }
    for name in ["a.b", "a.b:zygote", "a.bc_zygote", "<pre-initialized>", "usap64"] {
        let t = Some(KillTarget { process: name.into(), ..target.clone() });
        assert!(!check(sole, t.clone(), t, true));
    }
    for lost in [None, Some(KillTarget { uid: 0, ..target.clone() }),
        Some(KillTarget { start_time: 72, ..target.clone() }),
        Some(KillTarget { process: "a.b_zygote".into(), ..target.clone() })] {
        assert!(!check(sole, owned.clone(), lost.clone(), true));
        assert!(!check(sole, lost, owned.clone(), true));
    }
    assert!(!check(sole, owned.clone(), owned, false));
}

// Initial read-only backup only. Select a candidate from a live frozen
// primary leaf. This is not coverage: no parent write before the full
// locked /proc + subtree check, followed by both post-write checks.
fn frozen_candidate(group: &Path, uid: i32, pkg: &str, user: i32) -> bool {
    let Ok(entries) = fs::read_dir(group) else { return false; };
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|v| v.strip_prefix("pid_"))
            .and_then(|v| v.parse::<i32>().ok()).filter(|p| *p > 1) else { continue; };
        let leaf = entry.path();
        if let Some(t) = snapshot_package_target(pid, pkg, user) {
            if t.uid == uid && cg_v2_dir_for_pid(pid).as_ref() == Some(&leaf)
                && fs::read_to_string(leaf.join("cgroup.events")).is_ok_and(|e|
                    populated_matches(&e, false) && parse_events_value(&e, "frozen") == '1')
                && same_process(pid, t.start_time)
            { return true; }
        }
    }
    false
}

impl Hold {
    fn acquire(
        c: &Context,
        user: i32,
        pkg: &str,
        uid: i32,
        token: i32,
        previous_layout: Option<&'static str>,
        backup_only: bool,
        initial_respawn: bool,
        park: Option<&mut Option<RestartRecheck>>,
    ) -> io::Result<Option<Self>> {
        if !app_uid(user, uid) {
            return Ok(None);
        }
        let started = Instant::now();
        let mut chosen = None;
        for layout in ["apps", "root", "app"] {
            let group = uid_path(layout, uid);
            let Ok(ctrl) = control(&group) else { continue };
            // An empty group is eligible only at the layout already verified
            // for this same exclusive UID, never during first admission.
            let allow_empty = previous_layout == Some(layout);
            let isolated = std::sync::Mutex::new(Isolates::new());
            let mut parent = ParentCandidate { ctrl: &ctrl, sole: None };
            let probe = previous_layout.is_none() && backup_only && !initial_respawn && token > 0
                && frozen_candidate(&group, uid, pkg, user);
            if !probe && !contained_with_hook(pkg, user, uid, &group, allow_empty, None,
                (backup_only && token > 0).then_some(&isolated), Some(&mut parent))? {
                continue;
            }
            let Some(requested) = candidate_read(&group, &ctrl, "initial-bit", bit(&ctrl))? else {
                continue;
            };
            if requested != 0 {
                return Ok(None);
            }
            if initial_respawn && token > 0 && !backup_only && previous_layout.is_none()
                && retained_zygote(pkg, user, uid, &group, &parent)
            {
                log_restart_boundary(log::Level::Info, format_args!(
                    "CGFREEZER_RESPAWN_ZYGOTE_LEAF package={pkg} uid={uid}"));
                return Ok(None);
            }
            chosen = Some((layout, group, ctrl, allow_empty, probe, isolated.into_inner().map_err(|_| invalid())?));
            break;
        }
        let Some((layout, group, ctrl, allow_empty, probe, isolated)) = chosen else {
            return Ok(None);
        };
        let preflight = started.elapsed();
        let Ok((job, start)) = job_identity(&c.root) else {
            return Ok(None);
        };
        if identity_fd(job, start).is_err() {
            return Ok(None);
        }
        let meta = ctrl.metadata()?;
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let lease = Lease {
            incarnation: NEXT.try_update(std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed, |n| n.checked_add(1)).map_err(|_| invalid())?,
            user,
            layout,
            pkg: pkg.to_owned(),
            uid,
            token,
            owner: c.owner,
            owner_start: c.owner_start,
            daemon: c.daemon,
            daemon_start: c.daemon_start,
            dev: meta.dev(),
            ino: meta.ino(),
            boot: boot_id()?,
        };
        let Some(mut events) = candidate_read(&group, &ctrl, "initial-events",
            File::open(group.join("cgroup.events")))? else { return Ok(None) };
        if candidate_read(&group, &ctrl, "initial-read", read_events(&mut events))?.is_none() {
            return Ok(None);
        }
        lease.persist(&c.root)?;
        let guardian_started = Instant::now();
        let (guardian, mut guardian_child) = match start_guardian(&c.root, &lease) {
            Ok(g) => g,
            Err(_) => {
                // No write has been attempted: remove only the intent, never
                // thaw a concurrent pre-existing holder on admission failure.
                let dir = c.root.join(".cgroup_leases");
                let _lock = journal_lock(&dir)?;
                discard_intent(&c.root, &lease)?;
                return Ok(None);
            }
        };
        let mut hold = Self {
            supplement: !isolated.is_empty(),
            isolated,
            ctrl,
            events,
            guardian,
            lease,
        };
        let guardian_spawned = started.elapsed();
        let mut pending_stage = None;
        let result = (|| -> io::Result<bool> {
            let dir = c.root.join(".cgroup_leases");
            let _lock = journal_lock(&dir)?;
            if hold.lease.current(&c.root)?.is_some()
                || !hold.admission_control(&group, "intent-control")?
                || !hold.before_request(&group, allow_empty, probe)?
                || candidate_read(&group, &hold.ctrl, "intent-bit", bit(&hold.ctrl))? != Some(0)
            {
                // Still pre-write. Remove only this intent while holding the
                // same lock the crash guardian uses.
                discard_intent(&c.root, &hold.lease)?;
                return Ok(false);
            }
            // The guardian authenticates the intent independently while we
            // verify the process tree. Both must succeed before any write.
            let membership_checked = started.elapsed();
            let remaining = Duration::from_secs(3).saturating_sub(guardian_started.elapsed());
            let mut reply = [0];
            if remaining.is_zero()
                || hold.guardian.set_read_timeout(Some(remaining)).is_err()
                || hold.guardian.read_exact(&mut reply).is_err()
                || reply != *b"R"
                || wait_ready(&mut [poll_fd(&hold.guardian, 1)], 0)? != 0
                || !hold.admission_control(&group, "guardian-control")?
            {
                discard_intent(&c.root, &hold.lease)?;
                return Ok(false);
            }
            // A replaced UID directory may contain a new, still unnamed birth.
            // Require the identical published set on both sides of the write.
            let names = if previous_layout.is_some() {
                let Ok(names) = renewal_members(&hold, true) else {
                    discard_intent(&c.root, &hold.lease)?;
                    log_restart_boundary(log::Level::Info, format_args!(
                        "CGFREEZER_SUPPLEMENT_RENEW_DEFER uid={uid}"));
                    return Ok(false);
                };
                hold.check_ownership(c, true)?;
                if bit(&hold.ctrl)? != 0 {
                    discard_intent(&c.root, &hold.lease)?;
                    return Ok(false);
                }
                Some(names)
            } else { None };
            let guardian_ready = started.elapsed();
            fs::rename(hold.lease.intent(&c.root), hold.lease.journal(&c.root))?;
            // The guardian already authenticated the current boot and
            // incarnation. Publish atomically before the kernel request.
            candidate_read(&group, &hold.ctrl, "request", set_bit(&hold.ctrl, 1))?
                .ok_or(io::ErrorKind::WouldBlock)?;
            let requested = started.elapsed();
            pending_stage = Some("post-write-members");
            if !hold.admission_members(&group, allow_empty)? {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let post_write = started.elapsed();
            pending_stage = Some("kernel-confirm");
            let confirmation = hold.confirm_frozen(&group);
            candidate_read(&group, &hold.ctrl, "kernel-confirm", confirmation)?
                .ok_or(io::ErrorKind::WouldBlock)?;
            let kernel_confirmed = started.elapsed();
            pending_stage = Some("final-members");
            if !hold.admission_members(&group, allow_empty)? {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            pending_stage = Some("published-identities");
            if let Some(expected) = names {
                if !renewal_members(&hold, false).is_ok_and(|current| current == expected) {
                    log_restart_boundary(log::Level::Info, format_args!(
                        "CGFREEZER_SUPPLEMENT_RENEW_ROLLBACK uid={uid}"));
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                hold.check_ownership(c, false)?;
                if bit(&hold.ctrl)? != 1 { return Err(invalid()); }
            }
            if std::env::var_os("SB_GUARD_PROFILE").is_some() {
                let finished = started.elapsed();
                guard_profile(format_args!(
                    "CGFREEZER_UID_ADMISSION renew={} preflightUs={} spawnUs={} preWriteUs={} readyUs={} requestUs={} postWriteUs={} confirmUs={} finalUs={} totalUs={}",
                    previous_layout.is_some(), preflight.as_micros(),
                    (guardian_spawned - preflight).as_micros(),
                    (membership_checked - guardian_spawned).as_micros(),
                    (guardian_ready - membership_checked).as_micros(),
                    (requested - guardian_ready).as_micros(),
                    (post_write - requested).as_micros(),
                    (kernel_confirmed - post_write).as_micros(),
                    (finished - kernel_confirmed).as_micros(), finished.as_micros()));
            }
            if previous_layout.is_some() {
                let finished = started.elapsed();
                log_restart_boundary(log::Level::Info, format_args!(
                    "CGFREEZER_UID_RENEW_TIMING package={pkg} uid={uid} preflightMs={} guardianSpawnMs={} preWriteMembershipMs={} guardianWaitMs={} requestMs={} postWriteMembershipMs={} kernelConfirmMs={} finalMembershipMs={} totalMs={}",
                    preflight.as_millis(),
                    (guardian_spawned - preflight).as_millis(),
                    (membership_checked - guardian_spawned).as_millis(),
                    (guardian_ready - membership_checked).as_millis(),
                    (requested - guardian_ready).as_millis(),
                    (post_write - requested).as_millis(),
                    (kernel_confirmed - post_write).as_millis(),
                    (finished - kernel_confirmed).as_millis(),
                    finished.as_millis()
                ));
            }
            Ok(true)
        })();
        match result {
            Ok(true) => {
                reap_guardian(guardian_child);
                Ok(Some(hold))
            }
            Ok(false) => {
                let _ = guardian_child.kill();
                let _ = guardian_child.wait();
                Ok(None)
            }
            Err(e) => {
                if let (Some(stage), Some(slot)) = (pending_stage, park) {
                    log_restart_boundary(log::Level::Info, format_args!(
                        "CGFREEZER_UID_RENEW_DECLINED package={pkg} stage={stage} error={:?}", e.kind()));
                    if e.kind() == io::ErrorKind::WouldBlock && slot.is_none() {
                        // A new UID-0 child can enter *after* preflight but
                        // before post-write membership. The same pinned yield
                        // as for an established hold avoids thawing siblings.
                        let transfer = (|| -> io::Result<Option<RestartRecheck>> {
                            // This is already the rollback path. No membership
                            // failure is converted to a parent receipt.
                            for publishing in [None, Some(uid)] {
                                if let Some((pid, birth)) = pending_specialization(&group, publishing)? {
                                    let death = identity_fd(pid, birth)?;
                                    return park_specialization(c, &hold, pid, birth, death, publishing);
                                }
                            }
                            Ok(None)
                        })();
                        match transfer {
                            Ok(Some(mut wait)) => {
                                hold.supplement |= backup_only;
                                wait.renewal = true;
                                wait.parked = Some(hold);
                                *slot = Some(wait);
                                reap_guardian(guardian_child);
                                return Ok(None);
                            }
                            Err(err) if err.kind() != io::ErrorKind::NotFound => {
                                reap_guardian(guardian_child);
                                return Err(err);
                            }
                            _ => (),
                        }
                    }
                }
                // If release fails, keep the independent recovery guardian.
                if let Err(err) = release(&c.root, &hold.lease, Some(&hold.ctrl)) {
                    reap_guardian(guardian_child);
                    return Err(err);
                }
                // Keep the socket live until the intent is gone. If the lock
                // or unlink fails, EOF hands recovery to the existing watcher.
                let cleanup = (|| -> io::Result<()> {
                    let _lock = journal_lock(&c.root.join(".cgroup_leases"))?;
                    discard_intent(&c.root, &hold.lease)?;
                    Ok(())
                })();
                if let Err(error) = cleanup {
                    reap_guardian(guardian_child);
                    return Err(error);
                }
                let _ = guardian_child.kill();
                let _ = guardian_child.wait();
                if e.kind() == io::ErrorKind::WouldBlock {
                    Ok(None)
                } else {
                    Err(e)
                }
            }
        }
    }
    // Only for Hold::acquire. After intent publication WouldBlock still
    // requires successful release + intent cleanup before returning None.
    fn admission_control(&self, group: &Path, stage: &str) -> io::Result<bool> {
        let Some(current) = candidate_read(group, &self.ctrl, stage, control(group))? else {
            return Ok(false);
        };
        Ok(self.lease.same_inode(&current)?
            && candidate_read(group, &self.ctrl, stage, bit(&self.ctrl))? == Some(0))
    }
    fn before_request(&mut self, group: &Path, empty: bool, probe: bool) -> io::Result<bool> {
        if !probe { return self.admission_members(group, empty); }
        let l = &self.lease;
        let seen = std::sync::Mutex::new(Isolates::new());
        let mut candidate = ParentCandidate { ctrl: &self.ctrl, sole: None };
        if empty || !contained_with_hook(&l.pkg, l.user, l.uid, group, false, None,
            Some(&seen), Some(&mut candidate))? { return Ok(false); }
        self.isolated = seen.into_inner().map_err(|_| invalid())?;
        self.supplement = !self.isolated.is_empty();
        // A supplemental hold still requires two identical pinned isolate sets.
        Ok(!self.supplement || self.admission_members(group, false)?)
    }
    fn admission_members(&self, group: &Path, empty: bool) -> io::Result<bool> {
        let l = &self.lease;
        let seen = std::sync::Mutex::new(Isolates::new());
        let mut candidate = ParentCandidate { ctrl: &self.ctrl, sole: None };
        let valid = contained_with_hook(&l.pkg, l.user, l.uid, group, empty, None,
            (!self.isolated.is_empty()).then_some(&seen), Some(&mut candidate))?;
        Ok(valid && seen.into_inner().map_err(|_| invalid())? == self.isolated)
    }
    fn check_ownership(&self, c: &Context, parked: bool) -> io::Result<()> {
        let owner_matches = if parked {
            self.lease.current(&c.root)?.is_none()
                && read_lease(&self.lease.intent(&c.root))? == self.lease
        } else {
            self.lease.current(&c.root)?.as_ref() == Some(&self.lease)
        };
        if wait_ready(&mut [poll_fd(&self.guardian, 1)], 0)? != 0 || !owner_matches {
            return Err(invalid());
        }
        let group = self.lease.path();
        let current_events = File::open(group.join("cgroup.events"))?.metadata()?;
        let pinned_events = self.events.metadata()?;
        if !self.lease.same_inode(&control(&group)?)?
            || (current_events.dev(), current_events.ino())
                != (pinned_events.dev(), pinned_events.ino())
        {
            // The replacement is never touched with this lease.
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(())
    }

    // Caller holds the journal lock. The parked intent cannot authorize thaw
    // during crash recovery if another owner sets the bit while we are parked.
    fn park(&self, c: &Context) -> io::Result<()> {
        set_bit(&self.ctrl, 0)?;
        fs::rename(self.lease.journal(&c.root), self.lease.intent(&c.root))?;
        sync_dir(&c.root.join(".cgroup_leases"))
    }

    fn retire_parked(&self, c: &Context) -> io::Result<()> {
        let _lock = journal_lock(&c.root.join(".cgroup_leases"))?;
        discard_intent(&c.root, &self.lease)?;
        let _ = self.guardian.shutdown(Shutdown::Both);
        Ok(())
    }

    fn refreeze(&mut self, c: &Context, wait: &RestartRecheck, waiting: &mut bool) -> io::Result<bool> {
        let _lock = journal_lock(&c.root.join(".cgroup_leases"))?;
        let done = self.rearm_locked(c, wait, waiting)?;
        // Every preflight, membership and kernel-timeout exit converges
        // here. A provisional pin must not keep its own rename blocked.
        if !done && temporary_child(&self.lease, wait) {
            *waiting = true;
            self.check_ownership(c, true)?;
            if bit(&self.ctrl)? != 0 { return Err(invalid()); }
            if !leaf_guard::unpin_temporary(c, self, wait)? {
                log_restart_boundary(log::Level::Warn, format_args!(
                    "CGFREEZER_SUPPLEMENT_PIN_RETAINED pid={}", wait.pid));
            }
        }
        Ok(done)
    }

    fn rearm_locked(&mut self, c: &Context, wait: &RestartRecheck, waiting: &mut bool) -> io::Result<bool> {
        let group = self.lease.path();
        let start = Instant::now();
        self.check_ownership(c, true)?;
        if bit(&self.ctrl)? != 0 {
            // An external freeze on the same inode does not belong to us.
            return Err(io::ErrorKind::NotFound.into());
        }
        // Cover only the verified specialized PID while the full, independent
        // containment checks run. This request cannot certify the parent.
        let (pid, birth, yielded) = (wait.pid, wait.birth, wait.yielded);
        let pin = || {
            let enter_us = yielded.elapsed().as_micros();
            let result = leaf_guard::arm(c, &self.lease, pid, birth);
            let frozen = result.is_ok() && leaf_guard::confirmed(&self.lease, pid, birth)
                .unwrap_or(false);
            log_restart_boundary(log::Level::Info, format_args!(
                "CGFREEZER_CHILD_PIN package={} pid={} owned={} frozen={frozen} pinStartUs={enter_us} pinSampleUs={}",
                self.lease.pkg, pid, matches!(result, Ok(true)), yielded.elapsed().as_micros()
            ));
            frozen
        };
        // UID can change before argv settles. Piggyback on scoped scan
        // workers, never start a timer/re-list or wait for another worker.
        // The caller keeps the lease lock until every worker has joined.
        let expect = if wait.death.is_some() && same_process(wait.pid, wait.birth) {
            let Some(t) = await_supplement_name(self, wait) else {
                *waiting = true;
                return Ok(false);
            };
            Some(t)
        } else { None };
        let retry = wait.death.is_some() && same_process(wait.pid, wait.birth) && !pin();
        let gate = leaf_guard::PinGate::new(retry);
        // This is a new acquisition after specialization. The previous
        // sandbox may have exited too. Bind a fresh full set before writing
        // and require exactly that same set after kernel acknowledgement.
        let fresh = std::sync::Mutex::new(Isolates::new());
        if !contained_with_hook(
            &self.lease.pkg, self.lease.user, self.lease.uid, &group, true,
            Some(&|| gate.progress(|| {
                snapshot_package_target(pid, &self.lease.pkg, self.lease.user)
                    .is_some_and(|t| t.uid == self.lease.uid && t.start_time == birth)
                    && pin()
            })),
            self.supplement.then_some(&fresh), None,
        )? {
            return Ok(false);
        }
        let fresh = fresh.into_inner().map_err(|_| invalid())?;
        // An interrupted replacement must pass the same before/after name
        // and birth checks as a new acquisition. Never reuse its first map.
        let names = if wait.renewal {
            match renewal_members(self, false) {
                Ok(names) => Some(names),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) => return Err(e),
            }
        } else { None };
        self.check_ownership(c, true)?;
        if let Some(expected) = &expect {
            if !rearm_name(&self.lease, wait).is_some_and(|t| expected.same_as(&t)) {
                *waiting = true;
                return Ok(false);
            }
        }
        if bit(&self.ctrl)? != 0 {
            return Err(io::ErrorKind::NotFound.into());
        }
        if self.lease.incarnation == 0 || self.lease.boot != boot_id()? {
            return Err(invalid());
        }
        fs::rename(self.lease.intent(&c.root), self.lease.journal(&c.root))?;
        let request_us = wait.yielded.elapsed().as_micros();
        set_bit(&self.ctrl, 1)?;
        if let Err(e) = self.confirm_frozen(&group) {
            if e.kind() == io::ErrorKind::WouldBlock {
                self.park(c)?;
                return Ok(false);
            }
            return Err(e);
        }
        let kernel_us = wait.yielded.elapsed().as_micros();
        if !confirm_members(
            &self.lease.pkg,
            self.lease.user,
            self.lease.uid,
            &group,
            true, &fresh, None,
        )? {
            self.park(c)?;
            return Ok(false);
        }
        if let Some(expected) = &expect {
            if !rearm_name(&self.lease, wait).is_some_and(|t| expected.same_as(&t)) {
                // This new request is still uncommitted. If argv changed
                // during the write, keep sibling pins until the next full
                // capture. Never release an externally owned child request.
                self.check_ownership(c, false)?;
                if bit(&self.ctrl)? != 1 { return Err(invalid()); }
                if temporary_child(&self.lease, wait) {
                    leaf_guard::siblings(c, self, wait.pid)?;
                    self.check_ownership(c, false)?;
                    if bit(&self.ctrl)? != 1 { return Err(invalid()); }
                }
                *waiting = true;
                self.park(c)?;
                return Ok(false);
            }
        }
        if let Some(expected) = names {
            if !renewal_members(self, false).is_ok_and(|now| now == expected) {
                self.check_ownership(c, false)?;
                if bit(&self.ctrl)? != 1 { return Err(invalid()); }
                self.park(c)?;
                return Ok(false);
            }
        }
        self.isolated = fresh;
        self.check_ownership(c, false)?;
        if bit(&self.ctrl)? != 1
            || parse_events_value(&read_events(&mut self.events)?, "frozen") != '1'
        {
            return Err(invalid());
        }
        leaf_guard::clear(&c.root,&self.lease)?;
        log_restart_boundary(log::Level::Info, format_args!(
            "CGFREEZER_UID_REARM_EXISTING package={} uid={} elapsedMs={} requestUs={request_us} kernelUs={kernel_us} verifiedUs={}",
            self.lease.pkg,
            self.lease.uid,
            start.elapsed().as_millis(),wait.yielded.elapsed().as_micros()
        ));
        Ok(true)
    }

    fn confirm_frozen(&mut self, group: &Path) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(1);
        let effective = loop {
            let value = parse_events_value(&read_events(&mut self.events)?, "frozen");
            let remaining = deadline.saturating_duration_since(Instant::now());
            if value != '0' || remaining.is_zero() {
                break value;
            }
            wait_parent_event(&self.events, &self.guardian, remaining.as_millis().max(1) as i32)?;
        };
        let current_events = File::open(group.join("cgroup.events"))?.metadata()?;
        let pinned_events = self.events.metadata()?;
        if !self.lease.same_inode(&control(group)?)? || bit(&self.ctrl)? != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "uid_freezer_request_changed",
            ));
        }
        if (current_events.dev(), current_events.ino())
            != (pinned_events.dev(), pinned_events.ino())
        {
            return Err(io::ErrorKind::NotFound.into());
        }
        match effective {
            '1' => {
                log_restart_boundary(log::Level::Info, format_args!(
                    "CGFREEZER_UID_KERNEL_FROZEN package={} uid={}",
                    self.lease.pkg, self.lease.uid
                ));
                Ok(())
            }
            '0' => Err(io::ErrorKind::WouldBlock.into()),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "uid_cgroup_events_missing_frozen",
            )),
        }
    }
    fn check(&mut self, c: &Context, armed: bool) -> io::Result<bool> {
        let mut p = [poll_fd(&self.guardian, 1)];
        if wait_ready(&mut p, 0)? != 0 {
            release(&c.root, &self.lease, Some(&self.ctrl))?;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "uid_freezer_guardian_disconnected",
            ));
        }
        let group = self.lease.path();
        if !self.lease.same_inode(&control(&group)?)? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "uid_freezer_control_inode_changed",
            ));
        }
        let mut pending = [poll_fd(&self.events, 2 | 8)];
        let signaled = wait_ready(&mut pending, 0)? > 0;
        let events = if signaled {
            read_events(&mut self.events)?
        } else {
            // Keep notifications queued on the pinned fd. A fresh snapshot
            // must still describe the exact inode registered for this hold.
            let mut fresh = File::open(group.join("cgroup.events"))?;
            let actual = fresh.metadata()?;
            let pinned = self.events.metadata()?;
            if (actual.dev(), actual.ino()) != (pinned.dev(), pinned.ino()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "uid_freezer_events_inode_changed",
                ));
            }
            read_events(&mut fresh)?
        };
        let requested = bit(&self.ctrl)? == 1;
        let effective = parse_events_value(&events, "frozen");
        if !matches!(effective, '0' | '1') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "uid_cgroup_events_missing_frozen",
            ));
        }
        if requested {
            // A birth or departure can briefly change effective coverage while
            // the kernel still owns the freeze request. Invalidate the read
            // and leave that request in place instead of issuing another
            // freeze and treating its convergence delay as lease loss.
            if effective == '0' || (signaled && armed) {
                note_breach(&c.root, self.lease.user, &self.lease.pkg, if effective == '0' { "parent_effective_unfrozen" } else { "parent_signal_armed" })?;
            }
            return if effective == '1' {
                Ok(true)
            } else {
                Err(io::ErrorKind::WouldBlock.into())
            };
        }
        note_breach(&c.root, self.lease.user, &self.lease.pkg, "parent_request_cleared")?;
        // A cleared request ends our claim. Recheck under the guardian lock.
        // If someone took over, retire the journal without writing either bit.
        let dir = c.root.join(".cgroup_leases");
        let _lock = journal_lock(&dir)?;
        self.check_ownership(c, false)?;
        let contained = bit(&self.ctrl)? == 0 && confirm_members(
            &self.lease.pkg, self.lease.user, self.lease.uid, &group, true, &self.isolated, None,
        )?;
        self.check_ownership(c, false)?;
        if !contained || bit(&self.ctrl)? != 0 {
            leaf_guard::clear(&c.root, &self.lease)?;
            fs::remove_file(self.lease.journal(&c.root))?;
            sync_dir(&dir)?;
            return Ok(false);
        }
        set_bit(&self.ctrl, 1)?;
        self.confirm_frozen(&group)?;
        if !confirm_members(&self.lease.pkg, self.lease.user, self.lease.uid, &group, true,
            &self.isolated, None)? {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.check_ownership(c, false)?;
        cgfreezer_stderr(format_args!(
            "CGFREEZER_UID_BREACH package={} uid={} refrozen=true",
            self.lease.pkg, self.lease.uid
        ));
        Ok(true)
    }
}
