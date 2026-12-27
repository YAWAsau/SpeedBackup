//! A new /proc enumeration for each decision. No session-global PID cache.
use super::*;
use std::ffi::CStr;
use std::sync::atomic::AtomicUsize;

#[derive(Copy, Clone)]
pub(super) struct Task {
    pub pid: i32,
    name: [u8; 11],
    len: u8,
}

// A best-effort hint for guard hosts and scan threads. Keep the policy,
// nice value, CPU affinity and the caller's scheduling attributes intact.
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
pub(super) fn scan_hint() {
    if crate::cpu_affinity::power_saving() { return; }
    // Linux sched_attr v1. Old kernels reject non-zero extension fields.
    #[repr(C)]
    struct Attr {
        size: u32, policy: u32, flags: u64, nice: i32, priority: u32,
        runtime: u64, deadline: u64, period: u64, min: u32, max: u32,
    }
    // E2BIG writes the kernel's supported struct size back to user space.
    let mut hint = Attr {
        size: std::mem::size_of::<Attr>() as u32, policy: 0, flags: 0x08 | 0x10 | 0x20,
        nice: 0, priority: 0, runtime: 0, deadline: 0, period: 0, min: 768, max: 0,
    };
    unsafe { libc::syscall(libc::SYS_sched_setattr, 0, &mut hint, 0); }
}

fn parse(name: &[u8]) -> Option<Task> {
    if name.is_empty() || name.len() > 10 || name[0] == b'0' {
        return None;
    }
    let mut pid = 0i32;
    for &c in name {
        if !c.is_ascii_digit() {
            return None;
        }
        pid = pid.checked_mul(10)?.checked_add((c - b'0') as i32)?;
    }
    let mut task = Task {
        pid,
        name: [0; 11],
        len: name.len() as u8,
    };
    task.name[..name.len()].copy_from_slice(name);
    Some(task)
}

#[test]
fn proc_numbers_must_fit_positive_pids() {
    for ok in [1, 832, 2147483647] {
        let token = ok.to_string();
        let task = parse(token.as_bytes()).unwrap();
        assert_eq!(task.pid, ok);
        assert_eq!(task.name[usize::from(task.len)], 0);
    }
    for value in ["", "0", "-2", "+1", "1/2", "01", "2147483648", "10000000000"] {
        assert!(parse(value.as_bytes()).is_none());
    }
}

#[path = "proc_pool.rs"]
mod pool;

pub(super) fn prewarm() { pool::warm(); }

#[derive(Clone)]
pub(super) struct Scan {
    root: std::sync::Arc<File>,
    pub tasks: Vec<Task>,
    enumerate_us: u128,
    kthread: bool,
}

struct Directory(*mut libc::DIR);
impl Drop for Directory {
    fn drop(&mut self) {
        unsafe {
            libc::closedir(self.0);
        }
    }
}

// Only owned, read-only jobs. A busy or absent pool returns None so
// callers can complete the exact same walk in their existing context.
pub(super) fn indexed<T: Send + 'static>(
    count: usize, chunk: usize,
    worker: impl Fn(usize) -> io::Result<Option<T>> + Sync + Send + 'static,
) -> io::Result<Option<Vec<T>>> {
    use std::sync::{Arc, Mutex};
    assert!(chunk != 0);
    let results = Arc::new(Mutex::new(Ok(Vec::new())));
    let chunks = Arc::clone(&results);
    let cursor = AtomicUsize::new(0);

    let done = pool::run(move || {
        let mut local = Vec::new();
        loop {
            let base = cursor.fetch_add(chunk, Ordering::Relaxed);
            if base >= count { break; }
            for i in base..(base + chunk).min(count) {
                match worker(i) {
                    Ok(Some(row)) => local.push((i, row)),
                    Ok(None) => (),
                    Err(e) => {
                        *chunks.lock().unwrap() = Err(e);
                        return;
                    }
                }
            }
        }
        if !local.is_empty() {
            if let Ok(rows) = chunks.lock().unwrap().as_mut() {
                rows.extend(local);
            }
        }

    });
    let Some(done) = done else { return Ok(None); };
    done?;
    let mut rows = Arc::try_unwrap(results).map_err(|_| bad())?
        .into_inner().map_err(|_| bad())??;
    rows.sort_unstable_by_key(|x| x.0);
    Ok(Some(rows.into_iter().map(|(_, v)| v).collect()))
}

impl Scan {
    fn open() -> io::Result<(Directory, Self)> {
        let raw = unsafe { libc::opendir(c"/proc".as_ptr()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let dir = Directory(raw);
        // Keep a CLOEXEC duplicate for relative reads after closedir.
        let fd = unsafe { libc::fcntl(libc::dirfd(dir.0), libc::F_DUPFD_CLOEXEC, 3) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let root = unsafe { File::from_raw_fd(fd) };
        // The probe only disables work on kernels lacking the field.
        // A positive decision always uses the specific task's own header.
        static HAS_KTHREAD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let kthread = *HAS_KTHREAD.get_or_init(|| {
            fs::read("/proc/self/status").is_ok_and(|sample| sample.split_inclusive(|c| *c == b'\n')
                .any(|line| line == b"Kthread:\t0\n"))
        });
        Ok((dir, Self { root: root.into(), tasks: Vec::new(), enumerate_us: 0, kthread }))
    }

    fn enumerate(dir: &mut Directory, push: &mut dyn FnMut(Task)) -> io::Result<()> {
        loop {
            #[cfg(target_os = "android")]
            let errno = unsafe { libc::__errno() };
            #[cfg(not(target_os = "android"))]
            let errno = unsafe { libc::__errno_location() };
            unsafe { *errno = 0 };
            let ent = unsafe { libc::readdir(dir.0) };
            if ent.is_null() {
                let e = unsafe { *errno };
                if e != 0 {
                    return Err(io::Error::from_raw_os_error(e));
                }
                break;
            }
            // readdir owns the NUL-terminated entry until the next call.
            let name = unsafe { CStr::from_ptr(std::ptr::addr_of!((*ent).d_name).cast()) };
            let name = name.to_bytes();
            if let Some(t) = parse(name) {
                push(t);
            } else if name.iter().all(u8::is_ascii_digit) {
                return Err(bad());
            }
        }
        Ok(())
    }

    fn collect(mut self, mut dir: Directory, at: std::time::Instant) -> io::Result<Self> {
        self.tasks.reserve(1024);
        Self::enumerate(&mut dir, &mut |task| self.tasks.push(task))?;
        self.enumerate_us = at.elapsed().as_micros();
        Ok(self)
    }

    pub fn new() -> io::Result<Self> {
        let at = std::time::Instant::now();
        let (dir, scan) = Self::open()?;
        scan.collect(dir, at)
    }

    // Reuse threads, never PID lists or credentials. Each decision gets
    // its own directory and reads it to EOF, including on cgroup v1.
    pub fn walk<T: Send + 'static>(
        visit: impl Fn(&Scan, Task) -> io::Result<Option<T>> + Sync + Send + 'static,
    ) -> io::Result<Vec<T>> {
        let visit = std::sync::Arc::new(visit);
        retry_vanished(|invalidated| {
            let visit = visit.clone();
            Self::walk_once(move |scan, task| {
                cross_check_exit(visit(scan, task), || scan.owner(task), &invalidated)
            })
        })
    }

    fn walk_once<T: Send + 'static>(
        visit: impl Fn(&Scan, Task) -> io::Result<Option<T>> + Sync + Send + 'static,
    ) -> io::Result<Vec<T>> {
        let at = std::time::Instant::now();
        let (mut dir, scan) = Self::open()?;
        let reader = scan.clone();
        let visit = std::sync::Arc::new(visit);
        let worker = visit.clone();
        if let Some(result) = pool::stream(|push| Self::enumerate(&mut dir, push),
            move |task| worker(&reader, task)) {
            let (count, enum_us, rows) = result.inspect_err(|e| {
                if std::env::var_os("SB_GUARD_PROFILE").is_some() {
                    guard_profile(format_args!("CGFREEZER_WALK_REJECT kind={:?} errno={:?}",e.kind(),e.raw_os_error()));
                }
            })?;
            if std::env::var_os("SB_GUARD_PROFILE").is_some() {
                guard_profile(format_args!(
                    "CGFREEZER_PROC count={count} enumUs={enum_us} wallUs={} hits={} streamed=true",
                    at.elapsed().as_micros(), rows.len()));
            }
            return Ok(rows);
        }
        // Pool absent, forked or busy. No producer has started.
        let entries = scan.collect(dir, at)?;
        entries.inspect(|task| visit(&entries, task))
    }

    // Keep the tail small even when the last reader lands on a slow core.
    // The cursor stride must equal the chunk size.
    // No changes to cgroups or process state before all readers have joined.
    pub fn inspect<T: Send>(
        &self,
        visit: impl Fn(Task) -> io::Result<Option<T>> + Sync,
    ) -> io::Result<Vec<T>> {
        let at = std::time::Instant::now();
        let mut spawn_us = 0;
        let mut local_us = 0;
        const CHUNK: usize = 4;
        let cursor = AtomicUsize::new(0);
        let run = || -> io::Result<Vec<_>> {
            let mut rows = Vec::new();
            loop {
                let b = cursor.fetch_add(CHUNK, Ordering::Relaxed);
                if b >= self.tasks.len() {
                    break;
                }
                for i in b..(b + CHUNK).min(self.tasks.len()) {
                    if let Some(row) = visit(self.tasks[i])? {
                        rows.push((i, row));
                    }
                }
            }
            Ok(rows)
        };
        let width = if self.tasks.len() < 128 { 1 } else { 8 };
        let mut rows = std::thread::scope(|s| -> io::Result<Vec<_>> {
            let mut workers = Vec::new();
            for _ in 1..width {
                if let Ok(w) = std::thread::Builder::new().spawn_scoped(s, || {
                    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
                    scan_hint();
                    run()
                }) {
                    workers.push(w)
                }
            }
            spawn_us = at.elapsed().as_micros();
            let mut rows = run();
            local_us = at.elapsed().as_micros() - spawn_us;
            for w in workers {
                let more = w
                    .join()
                    .map_err(|_| io::Error::from(io::ErrorKind::Other))
                    .and_then(|x| x);
                match (&mut rows, more) {
                    (Ok(v), Ok(m)) => v.extend(m),
                    (_, Err(e)) => rows = Err(e),
                    _ => {}
                }
            }
            rows
        })?;
        if std::env::var_os("SB_GUARD_PROFILE").is_some() {
            guard_profile(format_args!(
                "CGFREEZER_PROC count={} enumUs={} spawnUs={spawn_us} callerUs={local_us} joinUs={} hits={}",
                self.tasks.len(), self.enumerate_us, at.elapsed().as_micros() - spawn_us - local_us, rows.len()));
        }
        rows.sort_unstable_by_key(|x| x.0);
        Ok(rows.into_iter().map(|(_, v)| v).collect())
    }

    pub fn identity(&self, t: Task) -> io::Result<Option<(u32, [u32; 4])>> {
        let Some(owner) = self.owner(t)? else {
            return Ok(None);
        };
        Ok(self.creds(t)?.map(|ids| (owner, ids)))
    }
    pub fn real(&self, t: Task) -> io::Result<Option<i32>> {
        let Some((owner, ids)) = self.identity(t)? else {
            return Ok(None);
        };
        // A proc inode tracks effective, not real, ownership.
        if ids[1] != owner {
            return Err(bad());
        }
        Ok(Some(i32::try_from(ids[0]).map_err(|_| bad())?))
    }
    pub fn owner(&self, t: Task) -> io::Result<Option<u32>> {
        Ok(self.owner_key(t)?.map(|(owner, _, _)| owner))
    }
    fn owner_key(&self, t: Task) -> io::Result<Option<(u32, u64, u64)>> {
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        // name is digits followed by NUL; no symlink traversal or heap paths.
        if unsafe {
            libc::fstatat(
                self.root.as_raw_fd(),
                t.name.as_ptr().cast(),
                st.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return vanished(io::Error::last_os_error());
        }
        let st = unsafe { st.assume_init() };
        if st.st_mode & libc::S_IFMT != libc::S_IFDIR {
            return Err(bad());
        }
        Ok(Some((st.st_uid, st.st_dev as u64, st.st_ino as u64)))
    }
    fn file(&self, t: Task, suffix: &[u8]) -> io::Result<Option<File>> {
        let mut path = [0u8; 24];
        let len = usize::from(t.len);
        path[..len].copy_from_slice(&t.name[..len]);
        path[len..len + suffix.len()].copy_from_slice(suffix);
        let fd = unsafe {
            libc::openat(
                self.root.as_raw_fd(),
                path.as_ptr().cast(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return vanished(io::Error::last_os_error());
        }
        Ok(Some(unsafe { File::from_raw_fd(fd) }))
    }

    // All tasks still get the inode and all four UID checks. A positive
    // kernel-thread flag in the very same status read proves that there is
    // no userspace argv. A missing field or short read proves nothing.
    pub fn package_identity(&self, t: Task) -> io::Result<Option<(u32, [u32; 4], bool)>> {
        self.package_observation(t, None)
    }

    pub(super) fn package_observation(
        &self, t: Task, publishing_uid: Option<u32>,
    ) -> io::Result<Option<(u32, [u32; 4], bool)>> {
        let Some(key @ (owner, _, _)) = self.owner_key(t)? else { return Ok(None); };
        let mut kernel = false;
        let Some(ids) = self.status(t, |header, ids| {
            if self.kthread { kernel = kernel_only(header, owner, ids); }
        })? else { return Ok(None); };
        if let Some(target) = publishing_uid.filter(|uid| owner == 0 && ids == [*uid; 4]) {
            let birth = read_proc_start_time(t.pid).ok_or_else(bad)?;
            let next = self.owner_key(t)?.ok_or_else(bad)?;
            let again = self.creds(t)?.ok_or_else(bad)?;
            let end = self.owner_key(t)?.ok_or_else(bad)?;
            if !published_owner(target, key, ids, next, again, end, birth, read_proc_start_time(t.pid)) {
                return Err(bad());
            }
            // This row (including the corroborating reads) can NEVER be
            // returned. The whole read-only walk must start again at byte 0.
            return Err(io::Error::other(OwnerPublished));
        }
        Ok(Some((owner, ids, kernel)))
    }

    pub fn creds(&self, t: Task) -> io::Result<Option<[u32; 4]>> {
        self.status(t, |_, _| ())
    }

    fn status(&self, t: Task, inspect: impl FnOnce(&[u8], [u32; 4])) -> io::Result<Option<[u32; 4]>> {
        let Some(mut f) = self.file(t, b"/status")? else {
            return Ok(None);
        };
        // The Uid line normally fits the first 256 bytes. Keep the full
        // 4096-byte limit for slow paths and short reads on older kernels.
        let mut head = [0u8; 256];
        let first = loop {
            match f.read(&mut head) {
                Ok(0) => return Err(bad()),
                Ok(n) => break n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.raw_os_error() == Some(libc::ESRCH) && self.owner(t)?.is_none() => {
                    return Ok(None)
                }
                Err(e) => return vanished(e),
            }
        };
        if let Some(uid) = uids(&head[..first])? {
            inspect(&head[..first], uid);
            return Ok(Some(uid));
        }
        self.slow_creds(t, f, &head[..first])
    }

    #[cold]
    fn slow_creds(&self, t: Task, mut f: File, head: &[u8]) -> io::Result<Option<[u32; 4]>> {
        let mut buf = [0u8; 4096];
        let mut n = head.len();
        buf[..n].copy_from_slice(head);
        loop {
            let end = (n + 512).min(buf.len());
            if n == end {
                return Err(bad());
            }
            match f.read(&mut buf[n..end]) {
                Ok(0) => return Err(bad()),
                Ok(m) => n += m,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.raw_os_error() == Some(libc::ESRCH) && self.owner(t)?.is_none() => {
                    return Ok(None)
                }
                Err(e) => return vanished(e),
            }
            if let Some(uid) = uids(&buf[..n])? {
                return Ok(Some(uid));
            }
        }
    }

    // All legacy name matches start with pkg. Only materialise matching names.
    pub fn name(&self, t: Task, pkg: &str) -> io::Result<Option<String>> {
        let Some(f) = self.file(t, b"/cmdline")? else {
            return Ok(None);
        };
        package_cmdline(f, pkg)
    }
}

fn package_cmdline(mut f: impl io::Read, pkg: &str) -> io::Result<Option<String>> {
    let mut buf = [0; 64];
    // A prefix mismatch cannot be repaired by another short read.
    // Replay matching bytes through the original bounded EOF check.
    let n = loop {
        match f.read(&mut buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
            Ok(0) => return Ok(None),
            Ok(n) => break n,
        }
    };
    let common = n.min(pkg.len());
    if buf[..common] != pkg.as_bytes()[..common] { return Ok(None); }
    let mut full = [0; 512];
    // A possible match needs the entire bounded record. Permission errors,
    // truncated argv and late I/O failures are not negative package evidence.
    let raw = read_proc_bounded(std::io::Read::chain(&buf[..n], f), &mut full).ok_or_else(bad)?;
    if !raw.starts_with(pkg.as_bytes()) {
        return Ok(None);
    }
    let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    Ok(Some(String::from_utf8_lossy(&raw[..end]).into_owned()))
}

#[test]
fn command_line_errors_never_prove_a_name_miss() {
    use std::io::{Error, ErrorKind, Read};
    struct Broken(ErrorKind);
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> { Err(Error::from(self.0)) }
    }
    let pkg = "org.example";
    assert_eq!(package_cmdline(&b""[..], pkg).unwrap(), None);
    assert_eq!(package_cmdline(&b"other\0"[..], pkg).unwrap(), None);
    let split = (&b"org."[..]).chain(&b"example:worker\0arg"[..]);
    assert_eq!(package_cmdline(split, pkg).unwrap().as_deref(), Some("org.example:worker"));
    for kind in [ErrorKind::PermissionDenied, ErrorKind::Other] {
        assert!(package_cmdline(Broken(kind), pkg).is_err());
        assert!(package_cmdline(pkg.as_bytes().chain(Broken(kind)), pkg).is_err());
        assert!(package_cmdline((&b"org"[..]).chain(Broken(kind)), pkg).is_err());
    }
    let long = |n| pkg.as_bytes().chain(io::repeat(0).take(n - pkg.len() as u64));
    assert_eq!(package_cmdline(long(511), pkg).unwrap().as_deref(), Some(pkg));
    assert!(package_cmdline(long(512), pkg).is_err());
    assert!(package_cmdline(long(513), pkg).is_err());
}

// An openat racing exit can return ESRCH even though a second fstatat
// sees ENOENT. Only the latter proves absence. Finish all other readers
// (any hard error wins), discard every row and reopen /proc once. Never
// retry an enumerator error, a partial mutation or a live/recycled PID.
fn cross_check_exit<T>(
    value: io::Result<Option<T>>,
    owner: impl FnOnce() -> io::Result<Option<u32>>,
    invalidated: &std::sync::atomic::AtomicBool,
) -> io::Result<Option<T>> {
    match value {
        Err(e) if e.get_ref().is_some_and(|err| err.is::<OwnerPublished>()) => {
            invalidated.store(true, Ordering::Release);
            if std::env::var_os("SB_GUARD_PROFILE").is_some() {
                guard_profile(format_args!("CGFREEZER_PROC_OWNER_CHANGE sameInode=true checked=true discard=true"));
            }
            Ok(None)
        }
        Err(e) if e.raw_os_error() == Some(libc::ESRCH) => {
            if owner()?.is_some() { return Err(e); }
            invalidated.store(true, Ordering::Release);
            Ok(None)
        }
        other => other,
    }
}

fn retry_vanished<T>(
    mut pass: impl FnMut(std::sync::Arc<std::sync::atomic::AtomicBool>) -> io::Result<T>,
) -> io::Result<T> {
    for attempt in 0..2 {
        let invalidated = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let result = pass(invalidated.clone())?;
        if !invalidated.load(Ordering::Acquire) { return Ok(result); }
        if std::env::var_os("SB_GUARD_PROFILE").is_some() {
            guard_profile(format_args!("CGFREEZER_PROC_DISCARD retry={}", attempt == 0));
        }
    }
    Err(bad())
}

#[test]
fn exit_race_requires_independent_absence_and_complete_new_walk() {
    let gone = || Err::<Option<u32>, _>(io::Error::from_raw_os_error(libc::ESRCH));
    let flag = std::sync::atomic::AtomicBool::new(false);
    assert!(cross_check_exit(gone(), || Ok(Some(123)), &flag).is_err());
    assert!(cross_check_exit(gone(), || Err(io::ErrorKind::PermissionDenied.into()), &flag).is_err());
    for error in [io::ErrorKind::PermissionDenied, io::ErrorKind::InvalidData] {
        assert!(cross_check_exit::<u32>(Err(error.into()), || panic!(), &flag).is_err());
    }
    assert!(!flag.load(Ordering::Acquire));
    let mut passes = 0;
    let rows = retry_vanished(|invalid| {
        passes += 1;
        if passes == 1 {
            assert!(cross_check_exit(gone(), || Ok(None), &invalid)?.is_none());
            return Ok(vec![17, 21]);
        }
        Ok(vec![36])
    }).unwrap();
    assert_eq!((passes, rows), (2, vec![36]));
    assert!(retry_vanished(|invalid| cross_check_exit(gone(), || Ok(None), &invalid)).is_err());
    let mut calls = 0;
    let result = retry_vanished(|invalid| {
        calls += 1;
        cross_check_exit(gone(), || Ok(None), &invalid)?;
        Err::<(), _>(io::Error::from(io::ErrorKind::PermissionDenied))
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(calls, 1);
}

#[derive(Debug)]
struct OwnerPublished;
impl std::fmt::Display for OwnerPublished {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("owner changed during observer census")
    }
}
impl std::error::Error for OwnerPublished {}

fn published_owner(
    target: u32, initial: (u32, u64, u64), ids: [u32; 4], next: (u32, u64, u64),
    fresh: [u32; 4], end: (u32, u64, u64), birth: u64, last_birth: Option<u64>,
) -> bool {
    (10000..=19999).contains(&(target % 100000)) && initial.0 == 0 && initial.2 != 0
        && ids == [target; 4] && fresh == ids && birth > 0 && last_birth == Some(birth)
        && next == (target, initial.1, initial.2) && next == end
}

#[test]
fn publication_does_not_admit_a_row_or_overrule_other_errors() {
    let ids = [10111; 4];
    let first = (0, 7, 88);
    let last = (10111, 7, 88);
    let ok = |target, a, b, c, d, e, f| published_owner(target, a, b, c, d, e, 15, f);
    assert!(ok(10111, first, ids, last, ids, last, Some(15)));
    let zero = (10111, 7, 0);
    assert!(!ok(10111, (0, 7, 0), ids, zero, ids, zero, Some(15)));
    for bad_key in [first, (10111, 7, 89), (10111, 8, 88), (10112, 7, 88)] {
        assert!(!ok(10111, first, ids, bad_key, ids, last, Some(15)));
        assert!(!ok(10111, first, ids, last, ids, bad_key, Some(15)));
    }
    for i in 0..4 {
        let mut bad = ids;
        bad[i] = 0;
        assert!(!ok(10111, first, bad, last, ids, last, Some(15)));
        assert!(!ok(10111, first, ids, last, bad, last, Some(15)));
    }
    for t in [0, 1000, 20000, 99001] {
        let k = (t, 7, 88);
        assert!(!ok(t, first, [t; 4], k, [t; 4], k, Some(15)));
    }
    for b in [None, Some(0), Some(16)] {
        assert!(!ok(10111, first, ids, last, ids, last, b));
    }
    let invalidate = |flag: &std::sync::atomic::AtomicBool|
        cross_check_exit::<()>(Err(io::Error::other(OwnerPublished)), || panic!(), flag);
    let mut n = 0;
    let rows = retry_vanished(|flag| {
        n += 1;
        if n == 1 { assert!(invalidate(&flag)?.is_none()); }
        Ok(vec![n])
    }).unwrap();
    assert_eq!(rows, [2]);
    assert!(retry_vanished(|flag| invalidate(&flag)).is_err());
    assert!(retry_vanished(|flag| {
        invalidate(&flag)?;
        Err::<(),_>(io::Error::from(io::ErrorKind::PermissionDenied))
    }).is_err());
}

pub fn stable(owner: u32, ids: [u32; 4]) -> io::Result<()> {
    if ids == [owner; 4] {
        Ok(())
    } else {
        if std::env::var_os("SB_GUARD_PROFILE").is_some() {
            guard_profile(format_args!(
                "CGFREEZER_CREDENTIAL_REJECT uniform={} ownerMatch={} startedRoot={}",
                ids == [ids[0]; 4], ids[1] == owner, owner == 0));
        }
        Err(bad())
    }
}
fn bad() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn vanished<T>(e: io::Error) -> io::Result<Option<T>> {
    if e.raw_os_error() == Some(libc::ENOENT) {
        Ok(None)
    } else {
        if std::env::var_os("SB_GUARD_PROFILE").is_some() {
            guard_profile(format_args!("CGFREEZER_PROC_REJECT errno={:?}", e.raw_os_error()));
        }
        Err(e)
    }
}
fn kernel_only(raw: &[u8], owner: u32, ids: [u32; 4]) -> bool {
    if owner != 0 || ids != [0; 4] { return false; }
    let mut fields = raw.split_inclusive(|c| *c == b'\n')
        .filter(|line| line.starts_with(b"Kthread:"));
    fields.next() == Some(b"Kthread:\t1\n".as_slice()) && fields.next().is_none()
}

#[test]
fn kernel_marker_is_positive_and_same_credential_only() {
    let kernel = b"Name:\tkworker\nUid:\t0\t0\t0\t0\nKthread:\t1\n";
    assert!(kernel_only(kernel, 0, [0; 4]));
    assert!(!kernel_only(kernel, 1, [0; 4]));
    for i in 0..4 {
        let mut ids = [0; 4];
        ids[i] = 10121;
        assert!(!kernel_only(kernel, 0, ids));
    }
    for sample in ["", "Kthread:\t1", "Kthread:\t0\n", "Name:\tKthread:\t1\n",
        "Kthread:\t1\nKthread:\t1\n", "Kthread:\t1\nKthread:\t0", "Kthread:\t10\n"] {
        assert!(!kernel_only(sample.as_bytes(), 0, [0; 4]));
    }
}

fn uids(raw: &[u8]) -> io::Result<Option<[u32; 4]>> {
    let Some(line) = raw
        .split_inclusive(|&c| c == b'\n')
        .find_map(|l| l.strip_prefix(b"Uid:").and_then(|l| l.strip_suffix(b"\n")))
    else {
        return Ok(None);
    };
    let mut fields = std::str::from_utf8(line)
        .map_err(|_| bad())?
        .split_ascii_whitespace();
    let mut ids = [0; 4];
    for uid in &mut ids {
        *uid = fields.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
    }
    if fields.next().is_some() {
        return Err(bad());
    }
    Ok(Some(ids))
}

// /proc/<pid> reports effective ownership, not necessarily the real UID.
// A negative hint never certifies absence (setuid, SDK sandbox, same-name UID).
pub fn candidate(owner: u32, target: u32, package: bool) -> bool {
    owner == target
        || (package
            && owner / 100000 == target / 100000
            && (owner % 100000 >= 90000 || owner.checked_sub(10000) == Some(target)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inode_hints_and_uid_boundaries() {
        for uid in [110001, 120001, 190000, 199999] {
            assert!(candidate(uid, 110001, true))
        }
        for uid in [0, 1000, 110002, 189999, 90000, 99999, 290000] {
            assert!(!candidate(uid, 110001, true))
        }
        assert!(!candidate(190000, 110001, false));
        assert!(candidate(110001, 110001, false));
        assert!(parse(b"2147483648").is_none() && parse(b"4/5").is_none());
        assert_eq!(
            uids(b"Uid:\t10100 0 0 0\n").unwrap(),
            Some([10100, 0, 0, 0])
        );
        assert!(uids(b"Uid: 1 2 3\n").is_err());
        assert_eq!(uids(b"Uid: 1 2 3 4").unwrap(), None);
    }
    #[test]
    fn setuid_and_sdk_are_not_discarded_as_unrelated() {
        let ids = uids(b"Uid: 10123 1000 1000 1000\n").unwrap().unwrap();
        assert!(!candidate(1000, 10123, true));
        assert!(ids.contains(&10123));
        assert!(stable(1000, ids).is_err());
        assert!(stable(10123, [10123; 4]).is_ok());
        assert!(stable(10123, [10123, 10123, 10123, 0]).is_err());
        assert!(candidate(20123, 10123, true));
    }
    #[test]
    fn only_enoent_is_vanished() {
        assert!(vanished::<()>(io::Error::from_raw_os_error(libc::ENOENT))
            .unwrap()
            .is_none());
        for code in [libc::EPERM, libc::EACCES, libc::EIO] {
            assert!(vanished::<()>(io::Error::from_raw_os_error(code)).is_err());
        }
    }
    #[test]
    fn proc_scan_matches_self() -> io::Result<()> {
        let scan = Scan::new()?;
        let t = scan
            .tasks
            .iter()
            .find(|t| t.pid == std::process::id() as i32)
            .unwrap();
        assert_eq!(scan.owner(*t)?, Some(unsafe { libc::geteuid() }));
        assert_eq!(scan.creds(*t)?.unwrap()[0], unsafe { libc::getuid() });
        Ok(())
    }
}
