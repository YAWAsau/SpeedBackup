//! Restore run-scoped framework state before releasing its journals.
//! A stale run must never borrow the active daemon's environment.
use super::{private, require, run_dir};
use crate::{pm_process, unixsock::root_daemon_client::Client};
use std::{io, path::Path, process::Command, time::Duration};
const RELEASE: [&str; 4] = [
    "processObserverBatchCleanupStale",
    "appWakeBlockCleanupStale",
    "uidNetBlockCleanupStale",
    "cgroupFreezeCleanupStale",
];

// Current and legacy writers use these three directories. Inspect them
// before recovery (no indirect paths) and again at retirement (empty).
pub(super) fn check_journals(run: &Path, retired: bool) -> io::Result<()> {
    use std::{fs, os::{fd::AsRawFd, unix::fs::MetadataExt}};
    for name in [
        ".speedbackup_uid_netblock_state",
        ".speedbackup_wakeblock_state",
        ".speedbackup_process_observer_batch_state",
    ] {
        let path = run.join(name);
        let Some(before) = present(&path)? else { continue };
        require(before.is_dir() && before.uid() == 0 && before.mode() & 0o022 == 0)?;
        let dir = super::directory(&path)?;
        // Enumerate the pinned directory. A swapped path must neither hide
        // a pending state nor redirect us to an unrelated directory.
        for item in fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))? {
            let meta = item?.metadata()?;
            require(!retired && meta.is_file() && meta.uid() == 0
                && meta.nlink() == 1 && meta.mode() & 0o022 == 0)?;
        }
        let after = super::directory(&path)?.metadata()?;
        let pinned = dir.metadata()?;
        for m in [pinned, after] {
            require(m.dev() == before.dev() && m.ino() == before.ino() && m.mode() == before.mode()
                && m.ctime() == before.ctime() && m.ctime_nsec() == before.ctime_nsec()
                && m.mtime() == before.mtime() && m.mtime_nsec() == before.mtime_nsec())?;
        }
    }
    Ok(())
}

fn present(path: &Path) -> io::Result<Option<std::fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

// Keep the admission locks and directory descriptors across the final
// ownership check, and through removal. A path that appeared, disappeared
// or changed identity must leave the run available for recovery.
pub(super) struct RetirementLocks {
    root: std::fs::File,
    guards: Vec<(&'static str, std::fs::File)>,
    leases: Option<std::fs::File>,
    lease_lock: Option<std::fs::File>,
}

fn same_file(file: &std::fs::File, m: &std::fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let held = file.metadata()?;
    require(held.dev() == m.dev() && held.ino() == m.ino() && held.mode() == m.mode()
        && held.nlink() == m.nlink() && held.uid() == 0 && m.uid() == 0)
}

fn hold_lock(path: &Path) -> io::Result<Option<std::fs::File>> {
    use speedbackup_native_rs::{O_NOFOLLOW_NATIVE, O_NONBLOCK};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let Some(m) = present(path)? else { return Ok(None) };
    require(m.is_file() && m.uid() == 0 && m.nlink() == 1 && m.mode() & 0o077 == 0)?;
    let lock = std::fs::OpenOptions::new().read(true)
        .custom_flags(O_NOFOLLOW_NATIVE | O_NONBLOCK).open(path)?;
    lock.try_lock().map_err(io::Error::from)?;
    same_file(&lock, &m)?;
    same_file(&lock, &path.symlink_metadata()?)?;
    Ok(Some(lock))
}

const GUARD_LOCKS: [&str; 3] = [".guard.lock", "cg.sock.lock", "c.lock"];

pub(super) fn retirement_locks(run: &Path) -> io::Result<RetirementLocks> {
    use std::os::fd::AsRawFd;
    let root = private(run)?;
    root.try_lock().map_err(io::Error::from)?;
    let mut guards = Vec::new();
    for name in GUARD_LOCKS {
        if let Some(file) = hold_lock(&run.join(name))? {
            guards.push((name, file));
        }
    }
    let path = run.join(".cgroup_leases");
    let (leases, lease_lock) = if let Some(before) = present(&path)? {
        let dir = private(&path)?;
        same_file(&dir, &before)?;
        let lock = hold_lock(Path::new(&format!("/proc/self/fd/{}/.lock", dir.as_raw_fd())))?;
        (Some(dir), lock)
    } else {
        (None, None)
    };
    Ok(RetirementLocks { root, guards, leases, lease_lock })
}

const PIN: &str = ".cgroup_integrity_pin";
const FAILURE: [&str; 2] = [".cgroup_freezer_tainted", ".cgroup_attempt_failed"];

// A stale pin is never an IdlePin. Require the exact coordinator receipt
// format and rule out a live instance even if the owner has already died.
fn departed_coordinator(bytes: &[u8]) -> io::Result<()> {
    let (pid, birth) = std::str::from_utf8(bytes).ok()
        .and_then(|s| s.strip_prefix("CGROUP_INTEGRITY_OK session="))
        .and_then(|s| s.strip_suffix('\n'))
        .and_then(|s| s.split_once('-')).ok_or(io::ErrorKind::InvalidData)?;
    super::pid(pid)?;
    require(birth.parse::<u64>().is_ok_and(|n| n > 0 && n.to_string() == birth))?;
    if present(Path::new(&format!("/proc/{pid}")))?.is_some() {
        let actual = super::identity(pid)?;
        let (boot, start) = actual.split_once(':').ok_or(io::ErrorKind::InvalidData)?;
        require(super::boot_changed(&actual, boot) == Some(false) && start != birth)?;
    }
    Ok(())
}

struct Evidence {
    file: std::fs::File,
    original: std::fs::Metadata,
    bytes: Vec<u8>,
}

impl Evidence {
    fn capture(path: &Path) -> io::Result<Option<Self>> {
        use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
        let Some(original) = present(path)? else {return Ok(None)};
        require(original.is_file() && original.uid() == 0 && original.nlink() == 1
            && original.mode() & 0o7777 == 0o600 && original.len() <= 65536)?;
        let file = std::fs::OpenOptions::new().read(true)
            .custom_flags(speedbackup_native_rs::O_NOFOLLOW_NATIVE | speedbackup_native_rs::O_NONBLOCK)
            .open(path)?;
        same_file(&file, &original)?;
        let mut bytes = vec![0; original.len() as usize];
        file.read_exact_at(&mut bytes, 0)?;
        Ok(Some(Self {file, original, bytes}))
    }

    fn verify(&self, path: &Path) -> io::Result<()> {
        use std::os::unix::fs::{FileExt, MetadataExt};
        let mut current = vec![0; self.bytes.len()];
        self.file.read_exact_at(&mut current, 0)?;
        let m = path.symlink_metadata()?;
        same_file(&self.file, &m)?;
        same_file(&self.file, &self.original)?;
        require(current == self.bytes && m.len() == self.original.len()
            && m.ctime() == self.original.ctime() && m.ctime_nsec() == self.original.ctime_nsec())
    }
}

pub(super) fn sweep_pending(run: &Path, authorize: impl Fn() -> io::Result<()>,
    sweep: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    authorize()?;
    let path = run.join(".cgfreezer_stop_pending");
    let Some(marker) = Evidence::capture(&path)? else { return Ok(()) };
    require(marker.bytes.is_empty())?;
    sweep()?;
    authorize()?;
    marker.verify(&path)?;
    std::fs::remove_file(path)
}

// A fallback with only its original receipts and empty journals has no
// workers, reaper, freezer, package or framework records to replay. Anything
// else takes the full recovery path. Never recursively remove this fast path.
pub(super) fn idle_dex(run: &Path, authorize: impl Fn() -> io::Result<()>) -> io::Result<bool> {
    use std::{fs, os::{fd::AsRawFd, unix::fs::MetadataExt}};
    let Some(name) = run.file_name().and_then(|n| n.to_str()) else { return Ok(false) };
    if !name.strip_prefix(".run_dex_").is_some_and(|id| id.len() == 24
        && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))) {
        return Ok(false);
    }
    authorize()?;
    let locks = retirement_locks(run)?;
    let root = Path::new("/proc/self/fd").join(locks.root.as_raw_fd().to_string());
    let external = Path::new("/data/misc/speedbackup-verification").join(name);
    let inventory = || -> io::Result<Option<Vec<String>>> {
        if present(&external)?.is_some() { return Ok(None); }
        let mut journals = Vec::new();
        for entry in fs::read_dir(&root)? {
            let item = entry?;
            match item.file_name().to_str() {
                Some("owner.pid" | "owner.identity") => {}
                Some(n @ (".speedbackup_uid_netblock_state" | ".speedbackup_wakeblock_state"
                    | ".speedbackup_process_observer_batch_state")) => journals.push(n.to_owned()),
                _ => return Ok(None),
            }
        }
        journals.sort();
        Ok(Some(journals))
    };
    let Some(names) = inventory()? else { return Ok(false) };
    let mut pinned = Vec::new();
    for n in &names {
        let dir = super::directory(&run.join(n))?;
        let m = dir.metadata()?;
        require(m.mode() & 0o022 == 0 && m.dev() == locks.root.metadata()?.dev())?;
        if fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))?.next().transpose()?.is_some() {
            return Ok(false);
        }
        pinned.push((dir, m));
    }
    let pid = root.join("owner.pid");
    let identity = root.join("owner.identity");
    let owner = Evidence::capture(&pid)?.ok_or(io::ErrorKind::InvalidData)?;
    let stamp = Evidence::capture(&identity)?.ok_or(io::ErrorKind::InvalidData)?;
    locks.verify(run, None)?;
    authorize()?;
    require(inventory()?.as_ref() == Some(&names))?;
    owner.verify(&pid)?;
    stamp.verify(&identity)?;
    for (n, (dir, before)) in names.iter().zip(&pinned) {
        let after = root.join(n).symlink_metadata()?;
        same_file(dir, &after)?;
        require(after.ctime() == before.ctime() && after.ctime_nsec() == before.ctime_nsec()
            && after.mtime() == before.mtime() && after.mtime_nsec() == before.mtime_nsec())?;
    }
    for n in names { fs::remove_dir(root.join(n))?; }
    authorize()?;
    require(inventory()?.is_some_and(|v| v.is_empty()))?;
    owner.verify(&pid)?;
    stamp.verify(&identity)?;
    same_file(&locks.root, &private(run)?.metadata()?)?;
    fs::remove_file(identity)?;
    fs::remove_file(pid)?;
    fs::remove_dir(run)?;
    Ok(true)
}

impl RetirementLocks {
    pub(super) fn verify_recovered(&self, run: &Path) -> io::Result<()> {
        let names = [PIN, FAILURE[0], FAILURE[1]];
        let receipts = names.map(|name| Evidence::capture(&run.join(name)));
        let mut epochs = Vec::new();
        let pin = receipts[0].as_ref().ok().and_then(Option::as_ref);
        if let Some(pin) = pin {
            departed_coordinator(&pin.bytes)?;
        }
        self.verify_common(run, |path, meta| {
            use std::os::unix::fs::MetadataExt;
            // Only the old, drained coordinator can leave a recoverable breach
            // counter. Never admit arbitrary files or journal suffixes.
            let Some((user, pkg)) = path.file_name().and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("epoch-")).and_then(|s| s.split_once('-'))
            else { return Ok(false) };
            if pin.is_none() || !user.parse::<i32>().is_ok_and(|id| id >= 0 && id.to_string() == user)
                || !speedbackup_native_rs::is_valid_pkg_name(pkg) || pkg.split('.').any(str::is_empty)
                || matches!(path.extension().and_then(|s| s.to_str()), Some("lease" | "hold" | "intent"))
                || meta.len() == 0 || meta.len() > 65536
            {
                return Ok(false);
            }
            let Some(proof) = Evidence::capture(path)? else { return Ok(false) };
            same_file(&proof.file, meta)?;
            require(proof.original.len() == meta.len() && proof.original.ctime() == meta.ctime()
                && proof.original.ctime_nsec() == meta.ctime_nsec()
                && proof.bytes.iter().all(|b| *b == b'!'))?;
            epochs.push((path.to_owned(), proof));
            Ok(true)
        })?;
        for (name, saved) in names.into_iter().zip(receipts) {
            let path = run.join(name);
            if let Some(proof) = saved? {
                if name == PIN {
                    departed_coordinator(&proof.bytes)?;
                }
                proof.verify(&path)?;
            } else {
                require(present(&path)?.is_none())?;
            }
        }
        for (path, proof) in epochs {
            proof.verify(&path)?;
        }
        same_file(&self.root, &private(run)?.metadata()?)
    }

    pub(super) fn verify(&self, run: &Path, pin: Option<&crate::unixsock::guard_pin::IdlePin>) -> io::Result<()> {
        if let Some(proof) = pin {
            // Only a live idle receipt revalidated after shutdown can admit
            // epochs here. Require the same departed coordinator, locked
            // inventory and stable, all-'!' evidence as startup recovery.
            proof.verify(run)?;
            for name in FAILURE {
                require(present(&run.join(name))?.is_none())?;
            }
            self.verify_recovered(run)?;
        } else {
            self.verify_common(run, |_, _| Ok(false))?;
        }
        for name in FAILURE {
            require(present(&run.join(name))?.is_none())?;
        }
        match pin {
            Some(proof) => proof.verify(run),
            None => require(present(&run.join(PIN))?.is_none()),
        }
    }

    fn verify_common(&self, run: &Path,
        verified_epoch: impl FnMut(&Path, &std::fs::Metadata) -> io::Result<bool>) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let before = self.leases.as_ref().map(|d| d.metadata()).transpose()?;
        for marker in [
            ".cgfreezer_stop_pending", ".restore_frozen_uid_dirty", ".uid_policy_locks",
            ".pause.lock", ".display_power_restore_pending", ".screen_timeout_dex_uncertain",
            ".speedbackup_root_daemon.pid", ".speedbackup_root_daemon.pid.identity", ".rd.sock",
            ".webdav_daemon.pid", ".wd.sock",
        ] {
            require(present(&run.join(marker))?.is_none())?;
        }
        require(!crate::cgfreezer::retirement_has_leases(self.leases.as_ref(), self.lease_lock.as_ref(), verified_epoch)?)?;
        check_journals(run, true)?;
        for name in GUARD_LOCKS {
            match (self.guards.iter().find(|(n, _)| *n == name), present(&run.join(name))?) {
                (Some((_, file)), Some(m)) => {
                    require(m.is_file() && m.nlink() == 1 && m.mode() & 0o077 == 0)?;
                    same_file(file, &m)?;
                }
                (None, None) => {}
                _ => return require(false),
            }
        }
        let path = run.join(".cgroup_leases");
        match (&self.leases, before) {
            (Some(dir), Some(m)) => {
                let after = private(&path)?.metadata()?;
                same_file(dir, &after)?;
                require(m.ctime() == after.ctime() && m.ctime_nsec() == after.ctime_nsec()
                    && m.mtime() == after.mtime() && m.mtime_nsec() == after.mtime_nsec())?;
            }
            (None, None) => require(present(&path)?.is_none())?,
            _ => return require(false),
        }
        same_file(&self.root, &private(run)?.metadata()?)
    }
}

#[test]
#[ignore = "root Android fixture"]
fn pinned_recovery_requires_departure_and_empty_journals() -> io::Result<()> {
    use std::{fs, os::unix::fs::symlink};
    let run = super::temporary(&std::env::temp_dir(), "pin_recovery_")?;
    let pin = run.join(PIN);
    let verify = || retirement_locks(&run)?.verify_recovered(&run);
    let live = std::process::id().to_string();
    let id = super::identity(&live)?;
    let birth = id.split_once(':').unwrap().1;
    super::receipt(&pin, &format!("CGROUP_INTEGRITY_OK session={live}-{birth}"))?;
    assert!(verify().is_err());
    fs::write(&pin, b"CGROUP_INTEGRITY_OK session=bad\n")?;
    assert!(verify().is_err());
    fs::remove_file(&pin)?;
    let text = "CGROUP_INTEGRITY_OK session=2147483647-321";
    super::receipt(&pin, text)?;
    verify()?;
    for name in FAILURE {
        super::receipt(&run.join(name), "primary_freezer_failure")?;
    }
    verify()?;
    assert!(retirement_locks(&run)?.verify(&run, None).is_err());
    let proof = Evidence::capture(&pin)?.unwrap();
    fs::rename(&pin, run.join("saved"))?;
    symlink(run.join("saved"), &pin)?;
    assert!(verify().is_err());
    fs::remove_file(&pin)?;
    super::receipt(&pin, text)?;
    assert!(proof.verify(&pin).is_err());
    let leases = run.join(".cgroup_leases");
    super::ensure(&leases, false)?;
    super::receipt(&leases.join(".lock"), "")?;
    let epoch = leases.join("epoch-0-com.example.app");
    super::receipt(&epoch, "")?;
    fs::write(&epoch, b"!!!!!!!!")?;
    verify()?;
    let normal = crate::unixsock::guard_pin::IdlePin::fixture(&run)?;
    let finish = || retirement_locks(&run)?.verify(&run, Some(&normal));
    assert!(finish().is_err());
    for name in FAILURE { fs::remove_file(run.join(name))?; }
    finish()?;
    fs::write(&epoch, b"!!x")?;
    assert!(finish().is_err());
    fs::write(&epoch, b"!!")?;
    let pending = run.join(".speedbackup_uid_netblock_state");
    super::ensure(&pending, false)?;
    super::receipt(&pending.join("pending"), "state")?;
    assert!(finish().is_err());
    fs::remove_file(pending.join("pending"))?;
    fs::remove_dir(pending)?;
    finish()?;
    assert!(retirement_locks(&run)?.verify(&run, None).is_err());
    fs::remove_file(&pin)?;
    assert!(verify().is_err());
    super::receipt(&pin, text)?;
    assert!(finish().is_err());
    for bad in [b"".as_slice(), b"!!x", b"!\n"] {
        fs::write(&epoch, bad)?;
        assert!(verify().is_err());
    }
    fs::write(&epoch, b"!")?;
    for bad in ["epoch-00-com.example.app", "epoch-0-com.example.lease", "epoch-0-com..app"] {
        let other = leases.join(bad);
        fs::rename(&epoch, &other)?;
        assert!(verify().is_err());
        fs::rename(&other, &epoch)?;
    }
    let alias = leases.join("epoch-0-com.example.other");
    symlink(&epoch, &alias)?;
    assert!(verify().is_err());
    fs::remove_file(&alias)?;
    fs::hard_link(&epoch, &alias)?;
    assert!(verify().is_err());
    fs::remove_file(&alias)?;
    verify()?;
    let state = run.join(".speedbackup_uid_netblock_state");
    super::ensure(&state, false)?;
    for pending in [state.join("pending"), leases.join("active.hold"),
                    run.join(".cgfreezer_stop_pending"), run.join(".uid_policy_locks")] {
        super::receipt(&pending, "pending")?;
        assert!(verify().is_err());
        assert_eq!(super::read(&pending)?, "pending");
        fs::remove_file(pending)?;
    }
    let held = retirement_locks(&run)?;
    assert!(verify().is_err());
    held.verify_recovered(&run)?;
    fs::remove_dir_all(run)
}

#[test]
#[ignore = "root Android fixture"]
fn pending_or_busy_never_retires() -> io::Result<()> {
    use std::fs;
    let run = super::temporary(&std::env::temp_dir(), "retain_")?;
    let acquire = || -> io::Result<RetirementLocks> {
        let proof = retirement_locks(&run)?;
        proof.verify(&run, None)?;
        Ok(proof)
    };
    assert_eq!(acquire()?.guards.len(), 0);
    for name in [".cgfreezer_stop_pending", ".pause.lock", ".rd.sock", ".webdav_daemon.pid",
        ".speedbackup_root_daemon.pid.identity", ".display_power_restore_pending",
        ".cgroup_integrity_pin", ".cgroup_attempt_failed", ".cgroup_freezer_tainted"] {
        let evidence = run.join(name);
        super::receipt(&evidence, "unresolved")?;
        assert!(acquire().is_err());
        assert_eq!(super::read(&evidence)?, "unresolved");
        fs::remove_file(evidence)?;
    }
    let state = run.join(".speedbackup_uid_netblock_state");
    super::ensure(&state, false)?;
    let pending = state.join("unb.properties");
    super::receipt(&pending, "uid=10000")?;
    check_journals(&run, false)?;
    assert!(acquire().is_err());
    fs::remove_file(&pending)?;
    std::os::unix::fs::symlink("missing", &pending)?;
    assert!(check_journals(&run, false).is_err());
    fs::remove_file(&pending)?;
    let parked = run.join("parked");
    fs::rename(&state, &parked)?;
    std::os::unix::fs::symlink(&parked, &state)?;
    assert!(check_journals(&run, true).is_err());
    fs::remove_file(&state)?;
    fs::rename(&parked, &state)?;
    let dir = run.join(".cgroup_leases");
    super::ensure(&dir, false)?;
    let lease = dir.join("unresolved.hold");
    super::receipt(&lease, "")?;
    assert!(acquire().is_err());
    fs::remove_file(lease)?;
    super::receipt(&run.join(".guard.lock"), "")?;
    let busy = acquire()?;
    assert!(acquire().is_err());
    drop(busy);
    assert_eq!(acquire()?.guards.len(), 1);
    // A newly published lock, replaced directory, or replaced lock inode
    // cannot borrow an earlier idle observation.
    let proof = acquire()?;
    super::receipt(&dir.join(".lock"), "")?;
    assert!(proof.verify(&run, None).is_err());
    drop(proof);
    let proof = acquire()?;
    fs::rename(dir.join(".lock"), run.join("parked.lock"))?;
    super::receipt(&dir.join(".lock"), "")?;
    assert!(proof.verify(&run, None).is_err());
    drop(proof);
    let proof = acquire()?;
    fs::rename(&dir, &parked)?;
    super::ensure(&dir, false)?;
    assert!(proof.verify(&run, None).is_err());
    drop(proof);
    let slot = dir.join(".leaf-slot-1");
    super::receipt(&slot, "unresolved")?;
    assert!(acquire().is_err());
    assert_eq!(super::read(&slot)?, "unresolved");
    fs::remove_dir_all(run)
}

fn clean(body: &str) -> bool {
    if body.trim().is_empty()
        || [
            "_FAILED",
            "_REJECTED",
            "stateRetained=true",
            "stateDeleted=false",
        ]
        .iter()
        .any(|v| body.contains(v))
    {
        return false;
    }
    !["fail=", "failed=", "failures="].iter().any(|key| {
        body.match_indices(key).any(|(i, _)| {
            body[i + key.len()..]
                .bytes()
                .take_while(u8::is_ascii_digit)
                .any(|b| b != b'0')
        })
    })
}
fn accepted(body: &str) -> bool {
    super::super::remote_ops::read_result(body, "run-state-cleanup", "ok").is_ok_and(|fields| {
        fields.get(6).is_some_and(|s| s == "true") && fields.get(7).is_some_and(|s| s == "true")
    })
}
fn request(client: &Client<'_>, op: &str, args: &[String]) -> io::Result<String> {
    let reply = client
        .args("hiddenapi", op, args)
        .map_err(|rc| io::Error::other(format!("daemon rc={rc}")))?;
    require(reply.code == 0)?;
    String::from_utf8(reply.body).map_err(|_| io::ErrorKind::InvalidData.into())
}
fn restore(mut invoke: impl FnMut(&str) -> io::Result<String>, debug: &str) -> io::Result<()> {
    let mut success = true;
    for op in RELEASE {
        let result = invoke(op);
        let ok = result.as_ref().is_ok_and(|body| clean(body));
        let text = result.unwrap_or_else(|e| format!("request_failed={e}"));
        if op == "cgroupFreezeCleanupStale"
            && !debug.is_empty()
            && private(Path::new(debug)).is_ok()
        {
            let path = Path::new(debug).join("cgroup_lock_metrics.log");
            let _ = super::super::publish_file::publish_bytes_guarded(
                text.as_bytes(),
                &path,
                Some(0o600),
                false,
                &mut || Ok(()),
            );
        }
        println!(
            "TMPDIR_ROOT_STATE_CLEANUP_CMD cmd={op} ok={ok} out={}",
            text.replace(['\r', '\n'], " ")
                .chars()
                .take(900)
                .collect::<String>()
        );
        if !ok {
            log::warn!("RUN_SCOPE_CLEANUP_FAILED op={op}");
        }
        success &= ok;
    }
    require(success)
}
pub(super) fn execute(root: &Path, args: &[String]) -> io::Result<()> {
    run_dir(root)?;
    let [mode, reason, socket, bin, base, debug] = args else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let client = Client { socket };
    let guards = (|| match mode.as_str() {
        "normal" => {
            let binder = request(&client, "runStateCleanup", std::slice::from_ref(reason));
            // Always attempt both phases, including after a lost Binder reply.
            let native = request(
                &client,
                "cgroupFreezeCleanupStale",
                &[reason.clone(), "0".into()],
            );
            for body in [&binder, &native].into_iter().flatten() {
                for line in body.lines() {
                    println!("RUN_STATE_CLEANUP {line}");
                }
            }
            require(
                accepted(&binder?)
                    && super::super::remote_ops::read_result(&native?, "cgroup-cleanup", "ok")
                        .is_ok(),
            )
        }
        "rescue" => restore(
            |op| request(&client, op, &[reason.clone(), "0".into()]),
            debug,
        ),
        "stale" => {
            require(
                crate::session_config::inputs().os_speedbackup_run_tmpdir().as_deref() == Some(root.as_os_str()),
            )?;
            require(std::env::var_os("CLASSPATH").is_some_and(|cp| !cp.is_empty()))?;
            crate::dex_client::protect();
            restore(
                |op| {
                    if op == "cgroupFreezeCleanupStale" {
                        return crate::cgfreezer::coordinator::recover_stale();
                    }
                    let mut command = Command::new(bin);
                    command.arg(base);
                    command.args(["com.xayah.dex.HiddenApiUtil", op, "startup-recover", "0"]);
                    let (code, data, complete) =
                        pm_process::capture_command(command, Duration::from_secs(120))?;
                    require(complete && code == 0)?;
                    String::from_utf8(data).map_err(|_| io::ErrorKind::InvalidData.into())
                },
                "",
            )
        }
        _ => Err(io::ErrorKind::InvalidInput.into()),
    })();
    if !matches!(mode.as_str(), "normal" | "rescue" | "stale")
        || mode == "stale"
            && crate::session_config::inputs().os_speedbackup_run_tmpdir().as_deref() != Some(root.as_os_str())
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // Recovery of an independently disabled package must survive a Dex failure.
    let released = guards.and(super::blocks::release_all(root));
    released?;
    // Do not retire the run while native recovery evidence still exists.
    let socket = root.join("cg.sock");
    require(!crate::unixsock::scope_client::leases(
        socket.to_str().ok_or(io::ErrorKind::InvalidInput)?,
    )?)
}
#[test]
fn all_releases_attempted_and_any_failure_retains_state() {
    let mut seen = Vec::new();
    let result = restore(
        |op| {
            seen.push(op.to_string());
            Ok(if op == RELEASE[1] {
                "failed=01"
            } else {
                "failures=0"
            }
            .to_string())
        },
        "",
    );
    assert!(result.is_err());
    assert_eq!(seen, RELEASE);
    for text in [
        "",
        "stateRetained=true",
        "STATE_REJECTED",
        "stateDeleted=false",
        "fail=2",
        "failures=010",
    ] {
        assert!(!clean(text));
    }
    assert!(!accepted("success"));
}

#[test]
#[ignore = "root Android fixture"]
fn idle_dex_retirement() -> io::Result<()> {
    use std::{fs, os::unix::fs::{MetadataExt, symlink}};
    let tmp = super::temporary(&std::env::temp_dir(), "idle_run_")?;
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let make = |i: usize| -> io::Result<_> {
        let run = tmp.join(format!(".run_dex_{i:024x}"));
        fs::create_dir(&run)?;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&run, fs::Permissions::from_mode(0o700))?;
        fs::write(run.join("owner.pid"), i32::MAX.to_string())?;
        fs::write(run.join("owner.identity"), format!("{}:123", boot.trim()))?;
        for key in ["owner.pid", "owner.identity"] {
            fs::set_permissions(run.join(key), fs::Permissions::from_mode(0o600))?;
        }
        fs::create_dir(run.join(".speedbackup_uid_netblock_state"))?;
        Ok(run)
    };
    let run = make(0)?;
    let state = run.join(".speedbackup_uid_netblock_state");
    let pending = state.join("pending");
    let ino = private(&run)?.metadata()?.ino();
    let auth = || require(private(&run)?.metadata()?.ino() == ino && super::stale_receipt(&run)?.is_some());
    let held = private(&run)?;
    held.try_lock().map_err(io::Error::from)?;
    assert!(idle_dex(&run, auth).is_err());
    drop(held);
    for n in [".uid_policy_locks", ".cgroup_leases", ".guard.reaper", PIN, "unknown"] {
        let path = run.join(n);
        fs::create_dir(&path)?;
        assert!(!idle_dex(&run, auth).unwrap_or(false));
        fs::remove_dir(path)?;
    }
    fs::write(&pending, "x")?;
    assert!(!idle_dex(&run, auth)?);
    fs::remove_file(&pending)?;
    fs::remove_dir(&state)?;
    symlink(&tmp, &state)?;
    assert!(idle_dex(&run, auth).is_err());
    fs::remove_file(&state)?;
    fs::create_dir(&state)?;
    let calls = std::cell::Cell::new(0);
    assert!(idle_dex(&run, || {
        calls.set(calls.get()+1);
        if calls.get() == 2 { fs::write(&pending, "pending")?; }
        auth()
    }).is_err());
    assert_eq!(fs::read(&pending)?, b"pending");
    let moved = tmp.join("original");
    fs::rename(&run, &moved)?;
    make(0)?;
    assert!(idle_dex(&run, auth).is_err());
    let live = std::process::id().to_string();
    fs::write(run.join("owner.pid"), &live)?;
    fs::write(run.join("owner.identity"), super::identity(&live)?)?;
    assert!(super::stale_receipt(&run)?.is_none());
    fs::remove_dir_all(&run)?;
    fs::remove_dir_all(moved)?;
    for size in [0, 16, 64, 114, 169] {
        for i in 0..size { make(i)?; }
        let start = std::time::Instant::now();
        let mut retired = 0;
        for entry in fs::read_dir(&tmp)? {
            let path = entry?.path();
            let before = private(&path)?.metadata()?;
            let token = super::stale_receipt(&path)?.unwrap();
            assert!(idle_dex(&path, || {
                let m = private(&path)?.metadata()?;
                require(m.dev() == before.dev() && m.ino() == before.ino()
                    && super::stale_receipt(&path)?.as_ref() == Some(&token))
            })?);
            retired += 1;
        }
        assert_eq!(retired, size);
        assert!(fs::read_dir(&tmp)?.next().is_none());
        println!("idle={size} elapsed_ms={} retained=0", start.elapsed().as_millis());
    }
    fs::remove_dir(tmp)
}

#[test]
fn otg_pending_sweep_rechecks_identity() -> io::Result<()> {
    use std::{fs, os::unix::fs::{OpenOptionsExt, symlink}};
    let run = std::env::temp_dir().join(format!("pending-{}", std::process::id()));
    fs::create_dir(&run)?;
    let marker = run.join(".cgfreezer_stop_pending");
    let create = || fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&marker).map(drop);
    let ok = || Ok(());
    let fail = || Err(io::Error::other("forced"));
    sweep_pending(&run, ok, || panic!())?;
    create()?;
    assert!(sweep_pending(&run, ok, fail).is_err());
    assert!(marker.exists());
    let authorized = std::cell::Cell::new(true);
    assert!(sweep_pending(&run, || require(authorized.get()), || { authorized.set(false); Ok(()) }).is_err());
    assert!(sweep_pending(&run, ok, || { fs::remove_file(&marker)?; create() }).is_err());
    assert!(marker.exists());
    sweep_pending(&run, ok, ok)?;
    assert!(!marker.exists());
    symlink("missing", &marker)?;
    assert!(sweep_pending(&run, ok, || panic!()).is_err());
    fs::remove_file(marker)?;
    fs::remove_dir(run)
}
