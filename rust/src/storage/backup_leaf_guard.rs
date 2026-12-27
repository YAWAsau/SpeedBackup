//! Short-lived PID holds while an owned UID is parked for Zygote.
//! All mutations and recovery run under the existing journal lock.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pin {
    pid: i32,
    birth: u64,
    dev: u64,
    ino: u64,
}

fn path(root: &Path, l: &Lease) -> PathBuf {
    root.join(format!(
        ".cgroup_leases/uid-{}-{}.pins",
        l.uid, l.incarnation
    ))
}

fn decode(l: &Lease, raw: &str) -> io::Result<Vec<Pin>> {
    let rows = raw.strip_prefix(&l.encode()).ok_or_else(invalid)?;
    let mut pins = Vec::new();
    for line in rows.lines() {
        let mut nums = line
            .split_whitespace()
            .map(|v| v.parse::<u64>().map_err(|_| invalid()));
        let mut next = || nums.next().ok_or_else(invalid)?;
        let p = Pin {
            pid: next()?.try_into().map_err(|_| invalid())?,
            birth: next()?,
            dev: next()?,
            ino: next()?,
        };
        if nums.next().is_some()
            || p.pid <= 1
            || p.birth == 0
            || p.ino == 0
            || pins.len() >= 256
            || pins.contains(&p)
        {
            return Err(invalid());
        }
        pins.push(p);
    }
    Ok(pins)
}

fn load(root: &Path, l: &Lease) -> io::Result<Vec<Pin>> {
    let mut file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW_NATIVE | libc::O_NONBLOCK)
        .open(path(root, l))
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let m = file.metadata()?;
    if !m.is_file() || m.uid() != 0 || m.nlink() != 1 || m.mode() & 0o077 != 0 || m.len() > 32768 {
        return Err(invalid());
    }
    let mut raw = String::new();
    file.read_to_string(&mut raw)?;
    decode(l, &raw)
}

fn save(root: &Path, l: &Lease, pins: &[Pin], release: bool) -> io::Result<()> {
    let dest = path(root, l);
    let dir = dest.parent().ok_or_else(invalid)?;
    let tmp = dest.with_extension("pins-tmp");
    let mut data = l.encode();
    for p in pins {
        data.push_str(&format!("{} {} {} {}\n", p.pid, p.birth, p.dev, p.ino));
    }
    if decode(l, &data)? != pins {
        return Err(invalid());
    }
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW_NATIVE)
        .open(&tmp)?;
    let live = !release && l.incarnation != 0 && boot_id().is_ok_and(|boot| boot == l.boot);
    let result = f
        .write_all(data.as_bytes())
        .and_then(|_| if live { Ok(()) } else { f.sync_all() })
        .and_then(|_| fs::rename(&tmp, &dest));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result?;
    if live { Ok(()) } else { sync_dir(dir) }
}

fn exact(l: &Lease, p: Pin, leaf: &Path) -> bool {
    same_process(p.pid, p.birth)
        && parse_status_uid_c(p.pid) == l.uid
        && cg_v2_dir_for_pid(p.pid).as_deref() == Some(leaf)
        && fs::read_to_string(leaf.join("cgroup.procs"))
            .is_ok_and(|s| s.trim() == p.pid.to_string())
        && snapshot_package_target(p.pid, &l.pkg, l.user)
            .is_some_and(|t| t.uid == l.uid && t.start_time == p.birth)
        && same_process(p.pid, p.birth)
}

fn matches_inode(p: Pin, m: &fs::Metadata) -> bool {
    p.dev == m.dev() && p.ino == m.ino()
}

// Never claim or release the OS's own freeze. Do not change Binder state.
pub(super) fn arm(c: &Context, l: &Lease, pid: i32, birth: u64) -> io::Result<bool> {
    let leaf = l.path().join(format!("pid_{pid}"));
    let f = control(&leaf)?;
    let m = f.metadata()?;
    let p = Pin {
        pid,
        birth,
        dev: m.dev(),
        ino: m.ino(),
    };
    if !exact(l, p, &leaf) {
        return Err(invalid());
    }
    if bit(&f)? == 1 {
        return Ok(false);
    }
    let mut pins = load(&c.root, l)?;
    if !pins.contains(&p) {
        pins.push(p);
        save(&c.root, l, &pins, false)?;
    }
    if !exact(l, p, &leaf)
        || !matches_inode(p, &fs::metadata(leaf.join("cgroup.freeze"))?)
        || bit(&f)? != 0
    {
        pins.retain(|x| *x != p);
        save(&c.root, l, &pins, false)?;
        return Err(invalid());
    }
    set_bit(&f, 1)?;
    Ok(true)
}

// A specialization rollback may only remove a pin actually created by
// this lease. All sibling entries remain armed and in their original order.
fn pin_index(pins: &[Pin], target: Pin) -> Option<usize> {
    let i = pins.iter().position(|p| *p == target)?;
    (pins.iter().filter(|p| p.pid == target.pid).count() == 1).then_some(i)
}

// The kernel bit alone cannot grant ownership. If a request has already
// been cleared, forget only the exact pin so a later external freeze on
// this same process and inode cannot be released by our cleanup.
fn temporary_pin(pins: &[Pin], target: Pin, armed: bool) -> Result<Option<usize>, ()> {
    match pin_index(pins, target) {
        Some(i) => Ok(Some(i)),
        None if !armed && !pins.iter().any(|p| p.pid == target.pid) => Ok(None),
        None => Err(()),
    }
}

#[test]
fn supplement_pin_requires_unique_journaled_incarnation() {
    let held = Pin { pid: 210, birth: 400, dev: 2, ino: 900 };
    let sibling = Pin { pid: 211, ino: 901, ..held };
    assert_eq!(pin_index(&[sibling, held], held), Some(1));
    for armed in [false, true] {
        let mut pins = vec![sibling, held];
        let i = temporary_pin(&pins, held, armed).unwrap().unwrap();
        pins.remove(i);
        assert_eq!(pins, [sibling]);
        assert!(temporary_pin(&pins, Pin { birth: 401, ..sibling }, armed).is_err());
    }
    assert_eq!(temporary_pin(&[sibling], held, false), Ok(None));
    assert!(temporary_pin(&[sibling], held, true).is_err());
    for wrong in [sibling, Pin { birth: 401, ..held }, Pin { dev: 3, ..held }, Pin { ino: 902, ..held }] {
        assert!(pin_index(&[held], wrong).is_none());
    }
    assert!(pin_index(&[held, Pin { birth: 401, ..held }], held).is_none());
}

pub(super) fn unpin_temporary(c: &Context, h: &Hold, w: &RestartRecheck) -> io::Result<bool> {
    let l = &h.lease;
    if bit(&h.ctrl)? != 0 || !temporary_child(l, w) || l.incarnation == 0 || l.boot != boot_id()? {
        return Ok(false);
    }
    let leaf = l.path().join(format!("pid_{}", w.pid));
    let f = control(&leaf)?;
    let armed = bit(&f)? == 1;
    let m = f.metadata()?;
    let target = Pin { pid: w.pid, birth: w.birth, dev: m.dev(), ino: m.ino() };
    let mut pins = load(&c.root, l)?;
    let i = match temporary_pin(&pins, target, armed) {
        Ok(Some(i)) => i,
        Ok(None) => return Ok(bit(&f)? == 0),
        Err(()) => return Ok(false),
    };
    if !matches_inode(target, &fs::metadata(leaf.join("cgroup.freeze"))?)
        || fs::read_to_string(leaf.join("cgroup.procs"))?.trim() != w.pid.to_string()
        || !temporary_child(l, w) || (bit(&f)? == 1) != armed { return Ok(false); }
    if armed { set_bit(&f, 0)?; }
    pins.remove(i);
    save(&c.root, l, &pins, false)?;
    Ok(true)
}

pub(super) fn clear(root: &Path, l: &Lease) -> io::Result<()> {
    let dest = path(root, l);
    let pins = load(root, l)?;
    if pins.is_empty() {
        if dest.try_exists()? {
            fs::remove_file(dest)?;
        }
        return Ok(());
    }
    if boot_id()? == l.boot {
        let mut failed = Vec::new();
        let mut failure = None;
        for p in pins {
            let release_one = || -> io::Result<()> {
                let leaf = l.path().join(format!("pid_{}", p.pid));
                if !leaf.try_exists()? {
                    return Ok(());
                }
                let f = match control(&leaf) {
                    Ok(f) => f,
                    Err(_) if !leaf.try_exists()? => return Ok(()),
                    Err(e) => return Err(e),
                };
                if !matches_inode(p, &f.metadata()?) || bit(&f)? == 0 {
                    return Ok(());
                }
                let members = fs::read_to_string(leaf.join("cgroup.procs"))?;
                if !members.trim().is_empty()
                    && (!same_process(p.pid, p.birth)
                        || parse_status_uid_c(p.pid) != l.uid
                        || members.trim() != p.pid.to_string()
                        || cg_v2_dir_for_pid(p.pid).as_ref() != Some(&leaf))
                {
                    return Err(invalid());
                }
                set_bit(&f, 0)?;
                Ok(())
            };
            if let Err(e) = release_one() {
                failed.push(p);
                failure = Some(e);
            }
        }
        if let Some(e) = failure {
            save(root, l, &failed, true)?;
            return Err(e);
        }
    }
    fs::remove_file(dest)?;
    sync_dir(&root.join(".cgroup_leases"))
}

pub(super) fn confirmed(l: &Lease, pid: i32, birth: u64) -> io::Result<bool> {
    let leaf = l.path().join(format!("pid_{pid}"));
    let mut events = fs::File::open(leaf.join("cgroup.events"))?;
    if parse_events_value(&read_events(&mut events)?, "frozen") != '1' {
        let mut fds = [poll_fd(&events, 2 | 8)];
        if wait_ready(&mut fds, 2)? == 0
            || parse_events_value(&read_events(&mut events)?, "frozen") != '1'
        {
            return Ok(false);
        }
    }
    Ok(same_process(pid, birth)
        && parse_status_uid_c(pid) == l.uid
        && cg_v2_dir_for_pid(pid).as_ref() == Some(&leaf))
}

// Only walk the small UID subtree on a verified stuck specialization.
pub(super) fn siblings(c: &Context, h: &Hold, child: i32) -> io::Result<(usize, usize)> {
    let l = &h.lease;
    let group = l.path();
    if !fs::read_to_string(group.join("cgroup.procs"))?
        .trim()
        .is_empty()
    {
        return Err(invalid());
    }
    let mut owned = 0;
    let mut existing = 0;
    for e in fs::read_dir(group)? {
        let e = e?;
        if !e.file_type()?.is_dir() {
            continue;
        }
        let leaf = e.path();
        let pid = e
            .file_name()
            .to_str()
            .and_then(|v| v.strip_prefix("pid_"))
            .and_then(|v| v.parse::<i32>().ok())
            .ok_or_else(invalid)?;
        if pid == child {
            continue;
        }
        let members = fs::read_to_string(leaf.join("cgroup.procs"))?;
        if members.trim().is_empty() {
            continue;
        }
        let birth = read_proc_start_time(pid).ok_or_else(invalid)?;
        if arm(c, l, pid, birth)? {
            owned += 1;
        } else {
            existing += 1;
        }
        if parse_events_value(&fs::read_to_string(leaf.join("cgroup.events"))?, "frozen") != '1' {
            return Err(invalid());
        }
    }
    Ok((owned, existing))
}

// This exists only for an already parked UID. Sample at most once per
// 64 tasks, capped at 16 attempts even on a very large process table.
pub(super) struct PinGate {
    visited: std::sync::atomic::AtomicUsize,
    done: std::sync::atomic::AtomicBool,
    writer: std::sync::Mutex<()>,
}
impl PinGate {
    pub(super) fn new(retry: bool) -> Self {
        Self {
            visited: std::sync::atomic::AtomicUsize::new(0),
            done: std::sync::atomic::AtomicBool::new(!retry),
            writer: std::sync::Mutex::new(()),
        }
    }
    pub(super) fn progress(&self, check: impl FnOnce() -> bool) {
        use std::sync::atomic::Ordering::Relaxed;
        if self.done.load(Relaxed) {
            return;
        }
        let n = self.visited.fetch_add(1, Relaxed);
        if n >= 1024 || n % 64 != 0 {
            return;
        }
        if let Ok(_guard) = self.writer.try_lock() {
            if !self.done.load(Relaxed) && check() {
                self.done.store(true, Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pin_gate_stops_at_success_and_caps_failed_checks() {
        for (enabled, success, expected) in [(false, 1, 0), (true, 3, 3), (true, 99, 16)] {
            let gate = PinGate::new(enabled);
            let mut n = 0;
            for _ in 0..4096 {
                gate.progress(|| {
                    n += 1;
                    gate.progress(|| panic!("overlapping writer"));
                    n == success
                });
            }
            assert_eq!(n, expected);
        }
    }
    #[test]
    fn leaf_guard_journal_is_bound_to_one_lease() {
        let mut l = super::super::tests::lease_fixture();
        let data = format!("{}123 45 1 43\n", l.encode());
        assert_eq!(decode(&l, &data).unwrap().len(), 1);
        for bad in [
            "0 45 1 43",
            "123 0 1 43",
            "123 45 1 0",
            "123 45 1 43 5",
            "123 45 1 43\n123 45 1 43",
        ] {
            assert!(decode(&l, &format!("{}{bad}", l.encode())).is_err());
        }
        l.incarnation += 1;
        assert!(decode(&l, &data).is_err());
    }
}
