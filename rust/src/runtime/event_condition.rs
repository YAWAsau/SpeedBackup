//! Notifications wake callers to revalidate their original condition, never prove it.
use crate::{PollFd, POLLERR, POLLHUP, POLLIN};
use std::{
    ffi::CString,
    fs, io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{ffi::OsStrExt, fs::FileTypeExt},
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
pub struct PathWake {
    fd: Option<OwnedFd>,
    parents: Vec<PathBuf>,
    targets: Vec<PathBuf>,
    names: std::collections::BTreeMap<i32, Vec<Vec<u8>>>,
    complete: bool,
}
impl PathWake {
    pub fn new(paths: &[&Path]) -> Self {
        let raw = unsafe { crate::inotify_init1(crate::IN_NONBLOCK | crate::IN_CLOEXEC) };
        let mut value = Self {
            fd: (raw >= 0).then(|| unsafe { OwnedFd::from_raw_fd(raw) }),
            parents: Vec::new(),
            targets: paths.iter().map(|p| p.to_path_buf()).collect(),
            names: Default::default(),
            complete: false,
        };
        for path in paths {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            if !value.parents.contains(&parent.to_path_buf()) {
                value.parents.push(parent.to_path_buf());
            }
        }
        value.arm();
        value
    }
    fn arm(&mut self) {
        self.complete = self.fd.is_some();
        self.names.clear();
        if let Some(fd) = &self.fd {
            for parent in &self.parents {
                // No OPEN/ACCESS events: checking a condition must not wake itself.
                let wd = CString::new(parent.as_os_str().as_bytes())
                    .map(|p| unsafe {
                        crate::inotify_add_watch(
                            fd.as_raw_fd(),
                            p.as_ptr(),
                            0x2 | 0x4 | 0x8 | 0x40 | 0x80 | 0x100 | 0x200 | 0x400 | 0x800,
                        )
                    })
                    .unwrap_or(-1);
                self.complete &= wd >= 0;
                if wd >= 0 {
                    self.names.entry(wd).or_default().extend(
                        self.targets
                            .iter()
                            .filter(|p| {
                                p.parent()
                                    .filter(|p| !p.as_os_str().is_empty())
                                    .unwrap_or(Path::new("."))
                                    == parent
                            })
                            .filter_map(|p| p.file_name())
                            .map(|n| n.as_bytes().to_vec()),
                    );
                }
            }
        }
    }
    pub fn fd(&self) -> Option<i32> {
        self.fd.as_ref().map(AsRawFd::as_raw_fd)
    }
    pub fn armed(&self) -> bool {
        self.complete
    }
    pub fn drain(&mut self) -> bool {
        let mut changed = false;
        let incomplete = !self.complete;
        let mut rearm = incomplete;
        if let Some(fd) = &self.fd {
            let mut bytes = [0u8; 8192];
            for _ in 0..8 {
                let n =
                    unsafe { crate::read(fd.as_raw_fd(), bytes.as_mut_ptr() as _, bytes.len()) };
                if n <= 0 {
                    break;
                }
                let mut at = 0;
                let n = n as usize;
                while at + 16 <= n {
                    let wd = i32::from_ne_bytes({
                        let bytes = &bytes[at..at + 4];
                        std::array::from_fn(|index| bytes[index])
                    });
                    let mask = u32::from_ne_bytes({
                        let bytes = &bytes[at + 4..at + 8];
                        std::array::from_fn(|index| bytes[index])
                    });
                    let len = u32::from_ne_bytes({
                        let bytes = &bytes[at + 12..at + 16];
                        std::array::from_fn(|index| bytes[index])
                    }) as usize;
                    if len > n - at - 16 {
                        changed = true;
                        rearm = true;
                        break;
                    }
                    let name = &bytes[at + 16..at + 16 + len];
                    let name = &name[..name.iter().position(|b| *b == 0).unwrap_or(name.len())];
                    if mask & (0x400 | 0x800 | 0x2000 | 0x4000 | 0x8000) != 0 {
                        changed = true;
                        rearm = true;
                    } else if self
                        .names
                        .get(&wd)
                        .is_some_and(|names| names.iter().any(|target| target.as_slice() == name))
                    {
                        changed = true;
                    }
                    at += 16 + len;
                }
            }
        }
        // Re-arm after rename/delete/IN_IGNORED; missing parents use bounded fallback.
        if rearm {
            self.arm();
        }
        changed || incomplete
    }
    pub fn wait(
        &mut self,
        extra: Option<i32>,
        remaining: Duration,
        needs_fallback: bool,
    ) -> io::Result<()> {
        let duration = if needs_fallback || !self.complete {
            remaining.min(Duration::from_millis(100))
        } else {
            remaining
        };
        let mut fds = Vec::new();
        if let Some(fd) = self.fd() {
            fds.push(PollFd {
                fd,
                events: POLLIN,
                revents: 0,
            });
        }
        if let Some(fd) = extra {
            fds.push(PollFd {
                fd,
                events: POLLIN,
                revents: 0,
            });
        }
        let ms = duration
            .as_millis()
            .saturating_add(u128::from(duration.subsec_nanos() % 1_000_000 != 0))
            .min(i32::MAX as u128) as i32;
        let rc = unsafe { crate::poll(fds.as_mut_ptr(), fds.len() as _, ms) };
        if rc < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return Err(io::Error::last_os_error());
        }
        if fds.iter().any(|p| p.revents & (POLLERR | 0x20) != 0) {
            return Err(io::Error::other("event descriptor failed"));
        }
        self.drain();
        Ok(())
    }
}
pub fn identity(pid: i32) -> Option<String> {
    let s = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    if matches!(crate::proc_stat::field(&s, 0), Some("Z" | "X")) {
        return None;
    }
    crate::proc_stat::starttime(&s).map(str::to_owned)
}
pub fn exit_fd(pid: i32) -> Option<OwnedFd> {
    crate::pidfd_open(pid)
        .ok()
        .map(|fd| unsafe { OwnedFd::from_raw_fd(fd) })
}
// Some old Android kernels synchronize RCU on the last perf close. Reserve
// space *before* opening the event, including the mmap failure path. The
// reservation covers active polls, queued descriptors and the current close.
#[cfg(any(test, all(target_os = "android", target_arch = "aarch64")))]
#[doc(hidden)]
pub mod retire {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{sync_channel, SyncSender},
        Arc,
    };

    pub struct Queue<T> {
        tx: SyncSender<T>,
        free: Arc<AtomicUsize>,
        owner: u32,
    }
    pub struct Slot<'a, T> {
        queue: &'a Queue<T>,
        pub item: Option<T>,
    }
    impl<T: Send + 'static> Queue<T> {
        pub fn start(capacity: usize) -> Option<Self> {
            let (tx, rx) = sync_channel::<T>(capacity);
            let free = Arc::new(AtomicUsize::new(capacity));
            let slots = free.clone();
            std::thread::Builder::new()
                .name("sb-perf-close".into())
                .spawn(move || {
                    while let Ok(item) = rx.recv() {
                        drop(item);
                        slots.fetch_add(1, Ordering::Release);
                    }
                })
                .ok()?;
            Some(Self {
                tx,
                free,
                owner: std::process::id(),
            })
        }
        pub fn reserve(&self) -> Option<Slot<'_, T>> {
            // A forked child has neither the parent's thread nor its receiver.
            if self.owner != std::process::id() {
                return None;
            }
            let mut free = self.free.load(Ordering::Relaxed);
            loop {
                let remaining = free.checked_sub(1)?;
                match self.free.compare_exchange(free, remaining, Ordering::Acquire, Ordering::Relaxed) {
                    Ok(_) => return Some(Slot { queue: self, item: None }),
                    Err(now) => free = now,
                }
            }
        }
    }
    impl<T> Drop for Slot<'_, T> {
        fn drop(&mut self) {
            if let Some(item) = self.item.take() {
                // No other sender can consume this slot. In case the worker
                // unexpectedly died, retain normal descriptor ownership/close.
                if self.queue.tx.try_send(item).is_ok() {
                    return;
                }
            }
            self.queue.free.fetch_add(1, Ordering::Release);
        }
    }
}

/// No polling fallback here: callers retain their identity-aware compatibility wait.
pub fn pid_exit_event(pid: i32, timeout: Duration, boottime: bool) -> i32 {
    if pid <= 1 {
        return 2;
    }
    if let Some(fd) = exit_fd(pid) {
        return poll_exit(pid, &crate::ExitEvent::native(fd), timeout, boottime);
    }
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    {
        static RETIRE: std::sync::OnceLock<Option<retire::Queue<crate::ExitEvent>>> =
            std::sync::OnceLock::new();
        let queue = RETIRE.get_or_init(|| retire::Queue::start(8));
        if let Some(mut slot) = queue.as_ref().and_then(retire::Queue::reserve) {
            let hint = crate::ExitHint::open_with(pid, |fd| {
                slot.item = Some(crate::ExitEvent::native(fd.into()));
            });
            if let Some(hint) = hint {
                let event = slot.item.insert(crate::ExitEvent(crate::ExitSource::Perf(hint)));
                return poll_exit(pid, event, timeout, boottime);
            }
        }
    }
    if identity(pid).is_none() { 0 } else { 125 }
}

fn poll_exit(pid: i32, fd: &crate::ExitEvent, timeout: Duration, boottime: bool) -> i32 {
    #[repr(C)]
    struct Timespec {
        seconds: std::os::raw::c_long,
        nanos: std::os::raw::c_long,
    }
    #[repr(C)]
    struct Timer {
        interval: Timespec,
        value: Timespec,
    }
    unsafe extern "C" {
        fn timerfd_create(clock: i32, flags: i32) -> i32;
        fn timerfd_settime(fd: i32, flags: i32, new: *const Timer, old: *mut Timer) -> i32;
    }
    let timer = if boottime {
        let raw = unsafe { timerfd_create(7, crate::IN_CLOEXEC | crate::IN_NONBLOCK) };
        if raw < 0 {
            return 125;
        }
        let timer = unsafe { OwnedFd::from_raw_fd(raw) };
        let value = Timer {
            interval: Timespec {
                seconds: 0,
                nanos: 0,
            },
            value: Timespec {
                seconds: timeout.as_secs() as _,
                nanos: timeout.subsec_nanos().max(1) as _,
            },
        };
        if unsafe { timerfd_settime(raw, 0, &value, std::ptr::null_mut()) } < 0 {
            return 125;
        }
        Some(timer)
    } else {
        None
    };
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let mut p = [
            PollFd {
                fd: fd.as_raw_fd(),
                events: POLLIN,
                revents: 0,
            },
            PollFd {
                fd: timer.as_ref().map(AsRawFd::as_raw_fd).unwrap_or(-1),
                events: POLLIN,
                revents: 0,
            },
        ];
        let rc = unsafe {
            crate::poll(
                p.as_mut_ptr(),
                2,
                left.as_millis().saturating_add(1).min(i32::MAX as u128) as i32,
            )
        };
        if rc > 0 {
            return if p[0].revents & (POLLIN | POLLHUP) != 0 {
                if fd.is_hint() && identity(pid).is_some() {
                    125
                } else {
                    0
                }
            } else if p[1].revents & POLLIN != 0 {
                124
            } else {
                125
            };
        }
        if rc < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return 125;
        }
        if Instant::now() >= deadline {
            return 124;
        }
    }
}
/// 0=path condition, 3=owner exited/reused, 124=deadline, 125=event error, 2=arguments.
pub fn path_pid(path: &Path, condition: &str, pid: i32, expected: &str, timeout: Duration) -> i32 {
    if !matches!(condition, "exists" | "missing" | "socket")
        || pid < 0
        || pid == 1
        || pid > 1 && expected.parse::<u64>().is_err()
    {
        return 2;
    }
    let mut wake = PathWake::new(&[path]);
    let process = if pid > 1 {
        crate::ExitEvent::open(pid)
    } else {
        None
    };
    let deadline = Instant::now() + timeout;
    loop {
        // Register first, check second: an event between check and wait stays queued.
        let ready = match condition {
            "exists" => path.exists(),
            "missing" => !path.exists(),
            _ => fs::metadata(path).is_ok_and(|m| m.file_type().is_socket()),
        };
        if ready {
            return 0;
        }
        if pid > 1 && identity(pid).as_deref() != Some(expected) {
            return 3;
        }
        if let Some(fd) = &process {
            let mut p = PollFd {
                fd: fd.as_raw_fd(),
                events: POLLIN,
                revents: 0,
            };
            if unsafe { crate::poll(&mut p, 1, 0) } > 0 && p.revents & (POLLIN | POLLHUP) != 0 {
                return if fd.is_hint() && identity(pid).as_deref() == Some(expected) {
                    125
                } else {
                    3
                };
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return 124;
        }
        if wake
            .wait(
                process.as_ref().map(AsRawFd::as_raw_fd),
                remaining,
                pid > 1 && process.is_none(),
            )
            .is_err()
        {
            return 125;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn perf_close_is_bounded_until_background_drop_finishes() {
        use std::sync::mpsc::{channel, Receiver, Sender};
        struct SlowClose(Sender<std::thread::ThreadId>, Receiver<()>);
        impl Drop for SlowClose {
            fn drop(&mut self) {
                let _ = self.0.send(std::thread::current().id());
                let _ = self.1.recv_timeout(Duration::from_secs(2));
            }
        }
        let queue = retire::Queue::start(1).unwrap();
        drop(queue.reserve().unwrap()); // descriptor creation failed
        let mut permit = queue.reserve().unwrap();
        assert!(queue.reserve().is_none());
        let (worker, started) = channel();
        let (resume, blocked) = channel();
        permit.item = Some(SlowClose(worker, blocked));
        drop(permit);
        let id = started.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_ne!(id, std::thread::current().id());
        assert!(queue.reserve().is_none());
        resume.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while queue.reserve().is_none() {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
    }
    #[test]
    fn pid_exit_event_keeps_argument_and_gone_codes() {
        assert_eq!(pid_exit_event(1, Duration::ZERO, false), 2);
        assert_eq!(pid_exit_event(i32::MAX, Duration::ZERO, true), 0);
    }
    fn directory(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("sb-event-{}-{name}", std::process::id()));
        fs::create_dir_all(&p).unwrap();
        p
    }
    #[test]
    fn events_before_wait_are_not_lost_and_reads_do_not_wake() {
        let d = directory("queued");
        let p = d.join("ready");
        let mut w = PathWake::new(&[&p]);
        fs::write(&p, b"ready").unwrap();
        let t = Instant::now();
        w.wait(None, Duration::from_secs(1), false).unwrap();
        assert!(t.elapsed() < Duration::from_millis(200));
        fs::read(&p).unwrap();
        let t = Instant::now();
        w.wait(None, Duration::from_millis(80), false).unwrap();
        assert!(t.elapsed() >= Duration::from_millis(70));
        fs::write(d.join("unrelated-log"), b"x").unwrap();
        assert!(
            !w.drain(),
            "unrelated output must not invalidate the state cache"
        );
        fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn atomic_replace_delete_and_timeout() {
        let d = directory("replace");
        let p = d.join("ready");
        let q = p.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            let tmp = q.with_extension("tmp");
            fs::write(&tmp, b"x").unwrap();
            fs::rename(tmp, q).unwrap();
        });
        assert_eq!(path_pid(&p, "exists", 0, "-", Duration::from_secs(1)), 0);
        t.join().unwrap();
        let q = p.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            fs::remove_file(q).unwrap();
        });
        assert_eq!(path_pid(&p, "missing", 0, "-", Duration::from_secs(1)), 0);
        t.join().unwrap();
        assert_eq!(
            path_pid(&p, "exists", 0, "-", Duration::from_millis(30)),
            124
        );
        fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn live_exit_event_is_quiet_then_preserves_child_status() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = Command::new("/system/bin/sh").args(["-c","read answer; exit 37"])
            .stdin(Stdio::piped()).spawn().unwrap();
        let mut input=child.stdin.take().unwrap();
        let Some(event)=crate::ExitEvent::open(child.id() as i32) else {
            drop(input);
            child.wait().unwrap();
            return; // Both observers may be restricted on a vendor kernel.
        };
        let mut p=PollFd { fd:event.as_raw_fd(), events:POLLIN, revents:0 };
        let early=unsafe { crate::poll(&mut p,1,30) };
        input.write_all(b"go\n").unwrap();
        let wake=unsafe { crate::poll(&mut p,1,2000) };
        assert_eq!(child.wait().unwrap().code(),Some(37));
        assert_eq!(early,0);
        assert_eq!(wake,1);
        assert_ne!(p.revents & (POLLIN|POLLHUP),0);
        eprintln!("exit_event perf={} revents={}",event.is_hint(),p.revents);
    }
    #[test]
    fn owner_exit_and_identity_mismatch_never_report_ready() {
        let d = directory("exit");
        let p = d.join("absent");
        let mut child = std::process::Command::new("/system/bin/sh")
            .args(["-c", "sleep 0.05"])
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let start = identity(pid).unwrap();
        assert_eq!(path_pid(&p, "exists", pid, "0", Duration::from_secs(1)), 3);
        assert_eq!(
            path_pid(&p, "exists", pid, &start, Duration::from_secs(1)),
            3
        );
        child.wait().unwrap();
        fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn missing_parent_fallback_recovers() {
        let d = directory("parent");
        let p = d.join("late/ready");
        let q = p.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            fs::create_dir(q.parent().unwrap()).unwrap();
            fs::write(q, b"x").unwrap();
        });
        assert_eq!(path_pid(&p, "exists", 0, "-", Duration::from_secs(1)), 0);
        t.join().unwrap();
        fs::remove_dir_all(d).unwrap();
    }
}
