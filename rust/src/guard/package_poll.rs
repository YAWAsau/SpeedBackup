//! Package-wide wait set. The caller retains every pinned control and
//! completes all issued leaves, including on peer loss and journal failure.
use super::*;
use std::os::unix::fs::FileExt;

pub(super) type Verdict = (bool, char, i64);
pub(super) struct Pending {
    pub events: Option<File>,
    pub issued: Instant,
    pub complete: Box<dyn FnOnce(Verdict) -> i32>,
    pub identity: KillTarget,
    pub path: PathBuf,
    pub before: (char, char),
}

fn read(events: &File) -> char {
    let mut data = [0; 512];
    match events.read_at(&mut data, 0) {
        Ok(n) => parse_events_value(std::str::from_utf8(&data[..n]).unwrap_or(""), "frozen"),
        Err(_) => '-',
    }
}

fn converge(
    fds: &mut [DaemonPollFd],
    budget: Duration,
    mut sample: impl FnMut(usize) -> char,
    mut wait: impl FnMut(&mut [DaemonPollFd], i32) -> io::Result<()>,
) -> Vec<char> {
    let start = Instant::now();
    let n = fds.len() - 1; // last fd is the peer cancellation channel
    let mut states = vec!['-'; n];
    loop {
        if fds[n].revents != 0 {
            states.fill('-');
            break;
        }
        let mut pending = false;
        for (i, fd) in fds[..n].iter_mut().enumerate() {
            if fd.fd < 0 {
                continue;
            }
            let ev = fd.revents;
            states[i] = if ev & (16 | 32) != 0 || (ev != 0 && ev & 2 == 0) {
                '-'
            } else {
                sample(i)
            };
            if states[i] == '0' {
                pending = true;
            } else {
                fd.fd = -1;
            }
            fd.revents = 0;
        }
        let left = budget.saturating_sub(start.elapsed());
        if !pending || left.is_zero() {
            break;
        }
        let ms = left.as_millis().clamp(1, i32::MAX as u128) as i32;
        if let Err(e) = wait(fds, ms) {
            if e.kind() != io::ErrorKind::Interrupted {
                // A poll error is not a kernel timeout.
                for state in &mut states {
                    if *state == '0' {
                        *state = '-';
                    }
                }
                break;
            }
            for fd in &mut *fds {
                fd.revents = 0;
            }
        }
    }
    states
}

pub(super) fn finish(
    leaves: Vec<Pending>,
    until: Instant,
    abort: bool,
    mut receipt: impl FnMut(KillTarget, PathBuf, (char, char), i32),
) {
    if leaves.is_empty() {
        return;
    }
    let mut fds: Vec<_> = leaves
        .iter()
        .map(|p| DaemonPollFd {
            fd: p.events.as_ref().map_or(-1, AsRawFd::as_raw_fd),
            events: 2,
            revents: 0,
        })
        .collect();
    fds.push(DaemonPollFd {
        fd: FREEZE_PEER.with(|f| f.get()),
        events: 0,
        revents: 0,
    });
    let wait_at = Instant::now();
    let states = if abort || freeze_peer_closed() {
        vec!['-'; leaves.len()]
    } else {
        converge(
            &mut fds,
            until.saturating_duration_since(Instant::now()),
            |i| read(leaves[i].events.as_ref().unwrap()),
            |set, ms| {
                if unsafe { poll(set.as_mut_ptr(), set.len(), ms) } < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            },
        )
    };
    charge(|t| t.wait += wait_at.elapsed());
    for (leaf, state) in leaves.into_iter().zip(states) {
        // A sibling may have changed state while we waited for the slowest.
        let ok = state == '1'
            && !freeze_peer_closed()
            && leaf.events.as_ref().is_some_and(|f| read(f) == '1');
        // Identity is thread-local. A nested retry must restore its caller's
        // context even when unwinding during a failed confirmation.
        struct Restore(Option<KillTarget>);
        impl Drop for Restore {
            fn drop(&mut self) {
                EXPECTED_FREEZE.with(|s| *s.borrow_mut() = self.0.take());
            }
        }
        let restore = Restore(EXPECTED_FREEZE.with(|s| s.replace(Some(leaf.identity.clone()))));
        let rc = (leaf.complete)((ok, state, leaf.issued.elapsed().as_millis() as i64));
        drop(restore);
        receipt(leaf.identity, leaf.path, leaf.before, rc);
    }
}

#[test]
fn package_poll_concurrent_hup_timeout_and_cancel() {
    let make = || {
        [3, 4, 5, 6, 7].map(|fd| DaemonPollFd {
            fd,
            events: 2,
            revents: 0,
        })
    };
    let stage = std::cell::Cell::new(0);
    let states = converge(
        &mut make(),
        Duration::from_secs(1),
        |i| if i == 0 || stage.get() >= i { '1' } else { '0' },
        |fds, _| {
            assert_eq!(fds.len(), 5);
            assert_eq!(fds[0].fd, -1);
            if stage.get() == 0 {
                fds[2].revents = 16;
                fds[1].revents = 2;
                stage.set(1);
            } else {
                assert_eq!(fds[2].fd, -1);
                fds[3].revents = 2;
                stage.set(3);
            }
            Ok(())
        },
    );
    assert_eq!(states, ['1', '1', '-', '1']);
    assert_eq!(
        converge(&mut make(), Duration::ZERO, |_| '0', |_, _| panic!()),
        ['0'; 4]
    );
    assert_eq!(
        converge(
            &mut make(),
            Duration::from_secs(1),
            |_| '0',
            |f, _| {
                f[4].revents = 16;
                Ok(())
            }
        ),
        ['-'; 4]
    );
}

#[test]
fn timeout_runs_each_rollback_with_its_own_identity() {
    let mut results = Vec::new();
    let mut paths = Vec::new();
    let leaves = (10..13)
        .map(|pid| {
            let path = std::env::temp_dir().join(format!("events-{}-{pid}", std::process::id()));
            let value = if pid == 11 {
                "frozen 0\n"
            } else {
                "frozen 1\n"
            };
            fs::write(&path, value).unwrap();
            let events = File::open(&path).unwrap();
            paths.push(path.clone());
            Pending {
                events: Some(events),
                issued: Instant::now(),
                path,
                before: ('0', '0'),
                identity: KillTarget {
                    pid,
                    uid: 10100,
                    start_time: 42,
                    process: "com.example.test".into(),
                },
                complete: Box::new(move |(ok, _, _)| {
                    assert!(EXPECTED_FREEZE.with(|s| s.borrow().as_ref().unwrap().pid == pid));
                    if ok {
                        0
                    } else {
                        6
                    }
                }),
            }
        })
        .collect();
    finish(leaves, Instant::now(), false, |t, _, _, rc| {
        results.push((t.pid, rc))
    });
    for file in paths {
        fs::remove_file(file).unwrap();
    }
    assert_eq!(results, [(10, 0), (11, 6), (12, 0)]);
    assert!(EXPECTED_FREEZE.with(|s| s.borrow().is_none()));
}

#[test]
#[ignore = "requires private Android root test directory and cgroup v2"]
fn package_timeout_thaws_only_failed_leaf() -> io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    struct Fixture(Vec<Child>, Vec<PathBuf>);
    impl Drop for Fixture {
        fn drop(&mut self) {
            for child in &mut self.0 {
                let _ = child.kill();
                let _ = child.wait();
            }
            for p in self.1.iter().rev() {
                let _ = fs::remove_dir(p);
            }
        }
    }
    let run = std::env::current_dir()?;
    assert!(
        run.parent() == Some(Path::new("/data/local/tmp"))
            && run
                .file_name()
                .unwrap()
                .as_encoded_bytes()
                .starts_with(b"sb1716.")
    );
    let pkg = format!("com.example.sbtimeout{}", std::process::id());
    let root = PathBuf::from("/sys/fs/cgroup").join(&pkg);
    let parent = root.join("uid_99919999");
    let mut fixture = Fixture(vec![], vec![]);
    for p in [&root, &parent] {
        fs::create_dir(p)?;
        fixture.1.push(p.clone());
    }
    let mut pending = Vec::new();
    for i in 0..2 {
        let name = format!("{pkg}:worker{i}");
        let child = Command::new("/system/bin/sh")
            .arg0(&name)
            .args(["-c", "read dummy"])
            .stdin(Stdio::piped())
            .uid(99919999)
            .gid(99919999)
            .spawn()?;
        let pid = child.id() as i32;
        fixture.0.push(child);
        let dir = parent.join(format!("pid_{pid}"));
        fs::create_dir(&dir)?;
        fixture.1.push(dir.clone());
        fs::write(dir.join("cgroup.procs"), pid.to_string())?;
        let identity = snapshot_package_target(pid, &pkg, 999).expect("isolated test worker");
        EXPECTED_FREEZE.with(|s| s.replace(Some(identity.clone())));
        let rc = checked_v2_attempt(
            pid,
            500,
            true,
            None,
            Some((&mut pending, identity, ('0', '0'), None)),
        );
        EXPECTED_FREEZE.with(|s| s.replace(None));
        assert_eq!(rc, 0);
    }
    assert_eq!(pending.len(), 2);
    for p in &pending {
        assert!(wait_frozen(&p.path, '1', 500).0);
    }
    // Keep a real pinned freezer control but withhold the first event.
    let stale = run.join("unconfirmed.events");
    fs::write(&stale, b"frozen 0\n")?;
    pending[0].events = Some(File::open(&stale)?);
    fs::remove_file(stale)?;
    let mut receipts = Vec::new();
    finish(pending, Instant::now(), false, |id, path, _, rc| {
        receipts.push((id.pid, path, rc))
    });
    assert_eq!(receipts[0].2, 6);
    assert_eq!(receipts[1].2, 0);
    assert!(wait_frozen(&receipts[0].1, '0', 500).0);
    assert!(wait_frozen(&receipts[1].1, '1', 500).0);
    assert_eq!(
        cmd_thaw_pid(receipts[1].0, receipts[1].1.to_str().unwrap(), "0", 500),
        0
    );
    Ok(())
}
