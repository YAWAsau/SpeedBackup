//! v1 has no cgroup.events. Watch writes to our own state files, without
//! changing membership or creating a second restore receipt.
use super::*;
use std::os::fd::FromRawFd;
use std::os::unix::fs::FileExt;

#[derive(Debug)]
pub(super) struct Watch {
    _stop: std::io::PipeWriter,
    notify: std::sync::Arc<fs::File>,
    pins: std::sync::Arc<Vec<Pin>>,
}

#[derive(Debug)]
struct Pin {
    entry: Entry,
    file: fs::File,
    path: PathBuf,
    rearmed: std::sync::atomic::AtomicU64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Repair {
    Frozen,
    Pending,
    Retiring,
}

impl Pin {
    fn attach(fd: i32, e: &Entry) -> Option<Self> {
        let group = format!("/speedbackup_frozen_{}", e.pid);
        if !e.legacy()
            || e.birth <= 0
            || e.pid <= 1
            || !e.managed.ends_with(&format!("{group}/cgroup.procs"))
            || super::super::parse_v1_freezer_relpath(e.pid).as_deref() != Some(&group)
        {
            return None;
        }
        let path = Path::new(&e.managed).with_file_name("freezer.state");
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .ok()?;
        let name = std::ffi::CString::new(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()?;
        if unsafe {
            libc::inotify_add_watch(fd, name.as_ptr(), libc::IN_MODIFY | libc::IN_CLOSE_WRITE)
        } < 0
        {
            return None;
        }
        Some(Self {
            entry: e.clone(),
            file,
            path,
            rearmed: 0.into(),
        })
    }

    // Read through a fresh file description of the pinned inode. A v1
    // seq_file may still contain the sample taken before the external write.
    fn state(&self) -> Option<char> {
        let mut buf = [0u8; 32];
        let n = fs::File::open(format!("/proc/self/fd/{}", self.file.as_raw_fd()))
            .ok()?.read(&mut buf).ok()?;
        match buf[..n].trim_ascii() {
            b"THAWED" => Some('0'),
            b"FROZEN" => Some('1'),
            b"FREEZING" => Some('?'),
            _ => None,
        }
    }

    fn repair(&self) -> Repair {
        let e = &self.entry;
        if self.state() == Some('1') {
            return Repair::Frozen;
        }
        let Ok(control) = super::super::backup_scope::V1Control::pinned(
            e.token, e.uid, e.pid, e.birth as u64, &self.file,
        ) else { return Repair::Pending };
        // Fatal retirement is not an external thaw. A new watch can pin the
        // same draining leaf, so this decision follows the control, not Pin.
        control.unless_retiring(|| self.repair_live()).unwrap_or(Repair::Retiring)
    }

    fn repair_live(&self) -> Repair {
        let e = &self.entry;
        let observed = || if self.state() == Some('1') { Repair::Frozen } else { Repair::Pending };
        let valid = || {
            let Ok(meta) = self.file.metadata() else {
                return false;
            };
            fs::metadata(&self.path).is_ok_and(|m| m.dev() == meta.dev() && m.ino() == meta.ino())
                && fs::read_to_string(&e.managed).is_ok_and(|s| s.trim() == e.pid.to_string())
                && super::super::parse_v1_freezer_relpath(e.pid)
                    == Some(format!("/speedbackup_frozen_{}", e.pid))
                && super::super::snapshot_package_target(e.pid, &e.pkg, e.user).is_some_and(|t| {
                    t.start_time == e.birth as u64 && t.uid == e.uid && t.process == e.process
                })
        };
        // The coordinator lock excludes STOP. Recheck the pinned file
        // and live incarnation immediately before each state transition.
        if !valid() || self.state() != Some('0') || !valid() {
            return observed();
        }
        if self.file.write_at(b"FROZEN\n", 0).is_ok_and(|n| n == 7) {
            if !valid() {
                // Only undo this write on the pinned managed group.
                let _ = self.file.write_at(b"THAWED\n", 0);
            } else {
                self.rearmed.store(arm_tick(), std::sync::atomic::Ordering::Release);
                log::warn!("CGFREEZER_V1_REARM pid={}", e.pid);
            }
        }
        observed()
    }
}

// A transient proc read failure must not require a second external write.
// The stop pipe and new events stay live during every bounded retry.
fn retry_timeout(pending: bool, attempt: usize) -> i32 {
    if pending { [1, 2, 5, 10].get(attempt).copied().unwrap_or(-1) } else { -1 }
}

#[test]
fn v1_retry_is_bounded_and_stops_on_convergence() {
    assert_eq!(retry_timeout(false, 0), -1);
    assert_eq!((0..5).map(|i| retry_timeout(true, i)).collect::<Vec<_>>(), [1, 2, 5, 10, -1]);
    assert_eq!(retry_timeout(false, 2), -1);
}

// The refresh caller already holds the coordinator mutex. The event
// thread cannot repair a concurrent external thaw until we release it.
// Use only the active watch's original pinned control, never a new path.
pub(super) fn reconcile(s: &Session, pid: i32) -> bool {
    if !s.active || pid <= 1 {
        return false;
    }
    let Some(watch) = s.v1_watch.as_ref() else { return false };
    let Some(pin) = watch.pins.iter().find(|p| p.entry.pid == pid) else { return false };
    match pin.repair() {
        Repair::Frozen => return true,
        Repair::Retiring => return false,
        Repair::Pending => (),
    }
    // Observe but never consume the event thread's queue. A sibling write
    // can also wake this fd. Only this pinned inode can prove convergence.
    let mut fd = Some(watch.notify.as_raw_fd());
    for ms in [1, 2, 5, 10] {
        let until = Instant::now() + Duration::from_millis(ms);
        if super::super::hint_before(&mut fd, until) {
            if pin.state() == Some('1') { return true; }
            super::super::hint_before(&mut fd, until);
        }
        match pin.repair() {
            Repair::Frozen => return true,
            Repair::Retiring => return false,
            Repair::Pending => (),
        }
    }
    false
}

// /proc stat field 22 is expressed in USER_HZ since boot. Pin the
// discovery horizon before scheduling the reader. A dying watch must
// not race the ordinary start/rename path for a later incarnation.
fn arm_tick() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if hz <= 0 || unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut ts) } != 0 {
        return u64::MAX;
    }
    (ts.tv_sec as u64 * hz as u64 + ts.tv_nsec as u64 * hz as u64 / 1_000_000_000).max(1)
}

fn in_arm_window(birth: u64, through: u64) -> bool {
    birth > 0 && birth <= through
}

#[test]
fn v1_catch_up_cannot_consume_the_next_start() {
    assert!(in_arm_window(2167407, 2167407));
    assert!(!in_arm_window(2167410, 2167407));
    assert!(!in_arm_window(0, u64::MAX));
    assert!(in_arm_window(2167410, u64::MAX));
}

// A native fork before v1 attach inherits the old group and may have
// neither an AMS start callback nor a rename. Discover it after arm or
// external thaw, outside the STOP mutex. Never use the scan as authority.
fn catch_up(
    active: &std::sync::Weak<Watch>, user: i32, pkg: &str, app_uid: i32, token: i32, through: u64,
) -> io::Result<()> {
    let rows = super::super::refresh_rows(pkg, user)?;
    for (pid, uid, _, target) in rows {
        let Some(target) = target.filter(|t| uid == app_uid && in_arm_window(t.start_time, through)) else { continue };
        let birth = i64::try_from(target.start_time).map_err(|_| invalid())?;
        let mut state = locked()?;
        let Some(s) = state.unique(user, pkg).filter(|s| {
            !state.poisoned && s.active && s.token == token && s.native_uid
                && s.v1 && !s.v2 && s.leaf_events() && s.observed_uid == uid
                && s.v1_watch.as_ref().is_some_and(|w| {
                    active.ptr_eq(&std::sync::Arc::downgrade(w))
                })
        }) else { return Ok(()) };
        if s.entries.iter().any(|old| old.pid == pid && old.birth == birth)
            || proc_birth(pid) != birth
        {
            continue;
        }
        // The exact refresh path rechecks audio, token, package, incarnation
        // and controller, and publishes the ordinary rollback receipt.
        let owner = refresh::RenameOwner { token, main_only: target.process == pkg };
        let result = refresh::run(&mut state, user, pkg, "v1-post-arm",
            1000, pid, true, birth, Some(owner));
        if result.is_ok_and(|out| is_ok(&out, "cgroup-refresh")) && proc_birth(pid) == birth
            && events::owned(&state, user, pkg, pid)
        {
            log::info!("CGFREEZER_V1_POST_ARM_COVERED pid={pid} birth={birth}");
        } else if !super::super::departed_pid(pid, Some(target.start_time)) {
            log::warn!("CGFREEZER_V1_POST_ARM_UNCONFIRMED pid={pid} birth={birth}");
            state.warn(user, pkg, "v1_post_arm_unconfirmed");
            return Err(invalid());
        }
    }
    Ok(())
}

pub(super) fn arm(s: &mut Session) {
    if !s.active || !s.entries.iter().any(Entry::legacy) {
        return;
    }
    let through = arm_tick();
    let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if raw < 0 {
        return;
    }
    let notify = std::sync::Arc::new(unsafe { fs::File::from_raw_fd(raw) });
    let pins: Vec<_> = s
        .entries
        .iter()
        .filter_map(|e| Pin::attach(raw, e))
        .collect();
    if pins.is_empty() {
        return;
    }
    let Ok((stop, owner)) = std::io::pipe() else {
        return;
    };
    // Pins can include isolated processes. Only the session's verified
    // app UID may supply candidates for the supplemental scan.
    let (user, pkg, app_uid, token) = (s.user, s.pkg.clone(), s.observed_uid, s.token);
    let scan_app = s.native_uid && s.v1 && !s.v2 && s.leaf_events() && app_uid >= 10000;
    let pins = std::sync::Arc::new(pins);
    let key = std::sync::Arc::new(Watch { _stop: owner, notify: notify.clone(), pins: pins.clone() });
    let active = std::sync::Arc::downgrade(&key);
    if std::thread::Builder::new()
        .name("cg-v1-events".into())
        .spawn(move || {
            let mut fds = [stop.as_raw_fd(), notify.as_raw_fd()].map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            });
            let mut attempt = 0;
            let mut sweep = through;
            loop {
                let mut pending = false;
                {
                    // Serialize with STOP, including its final thaw and journal sync.
                    let Ok(state) = locked() else { return };
                    let Some(session) = state.sessions.get(&token) else {
                        return;
                    };
                    if !session.active
                        || !session.v1_watch.as_ref().is_some_and(|a| {
                            std::sync::Weak::ptr_eq(&active, &std::sync::Arc::downgrade(a))
                        })
                    {
                        return;
                    }
                    for pin in pins.iter() {
                        pending |= pin.repair() == Repair::Pending;
                        // A dead pin can remain pending until STOP. It must
                        // not initiate scans of unrelated new Zygote births.
                        sweep = sweep.max(pin.rearmed.swap(0, std::sync::atomic::Ordering::AcqRel));
                    }
                }
                if sweep != 0 && scan_app {
                    match catch_up(&active, user, &pkg, app_uid, token, sweep) {
                        Ok(()) => sweep = 0,
                        Err(err) => {
                            log::warn!("CGFREEZER_V1_POST_ARM_FAILED error={err}");
                            pending = true;
                        }
                    }
                }
                let timeout = retry_timeout(pending, attempt);
                let limit = (timeout >= 0).then(|| Instant::now() + Duration::from_millis(timeout as u64));
                let notified = loop {
                    // Signals cannot restart a bounded retry from scratch.
                    let wait = if let Some(until) = limit {
                        let left = until.saturating_duration_since(Instant::now());
                        if left.is_zero() { break false; }
                        left.as_nanos().div_ceil(1_000_000) as i32
                    } else { -1 };
                    let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, wait) };
                    if n < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    if n == 0 { break false; }
                    if n < 0 || fds[0].revents != 0 || fds[1].revents != libc::POLLIN {
                        return;
                    }
                    break true;
                };
                if !notified {
                    attempt += 1;
                    continue;
                }
                attempt = 0;
                if let Err(e) = notify.as_ref().read(&mut [0; 4096]) {
                    if !matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) {
                        return;
                    }
                }
            }
        })
        .is_ok()
    {
        s.v1_watch = Some(key);
    }
}
