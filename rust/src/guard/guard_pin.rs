//! Pin a run to the first confirmed freezer session. No caller may replace
//! an existing pin, including an incomplete one left by a killed writer.
use speedbackup_native_rs::{O_NOFOLLOW_NATIVE, O_NONBLOCK};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    time::{Duration, Instant},
};

fn check(condition: bool) -> io::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(io::Error::other("invalid freezer pin"))
    }
}

fn store(root: &Path, reply: &[u8]) -> io::Result<()> {
    check(root.is_absolute())?;
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW_NATIVE | O_NONBLOCK)
        .open(root)?;
    let md = dir.metadata()?;
    check(md.is_dir() && md.uid() == 0 && md.mode() & 0o077 == 0)?;
    // Serialize the short create-and-sync interval. No daemon or socket I/O
    // is performed with the directory lock held.
    let limit = Instant::now() + Duration::from_secs(2);
    let mut hint = None;
    loop {
        match dir.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) if Instant::now() < limit => {
                // Watch the first publisher's close on the pinned directory.
                // flock release has no guaranteed event, so bound every wait.
                if hint.is_none() {
                    use std::os::fd::AsRawFd;
                    let pin = Path::new(&format!("/proc/self/fd/{}", dir.as_raw_fd()))
                        .join(".cgroup_integrity_pin");
                    hint = Some(speedbackup_native_rs::event_condition::PathWake::new(&[&pin]));
                    continue;
                }
                let until = limit.min(Instant::now() + Duration::from_millis(5));
                if let Some(wake) = &mut hint {
                    if wake.wait(None, until.saturating_duration_since(Instant::now()), true).is_err() {
                        std::thread::sleep(until.saturating_duration_since(Instant::now()));
                    }
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    use std::os::fd::AsRawFd;
    let path =
        Path::new(&format!("/proc/self/fd/{}", dir.as_raw_fd())).join(".cgroup_integrity_pin");
    let open = || {
        let mut opts = OpenOptions::new();
        opts.read(true).custom_flags(O_NOFOLLOW_NATIVE | O_NONBLOCK);
        opts
    };
    let mut file = match open().create_new(true).write(true).mode(0o600).open(&path) {
        Ok(mut f) => {
            f.write_all(reply)?;
            f.sync_all()?;
            dir.sync_all()?;
            drop(f);
            open().open(&path)?
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => open().open(&path)?,
        Err(e) => return Err(e),
    };
    let pin = file.metadata()?;
    check(
        pin.is_file()
            && pin.uid() == 0
            && pin.nlink() == 1
            && pin.mode() & 0o077 == 0
            && pin.len() == reply.len() as u64,
    )?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut file).take(2049).read_to_end(&mut bytes)?;
    let after = path.symlink_metadata()?;
    let current = root.symlink_metadata()?;
    check(
        bytes == reply
            && (after.dev(), after.ino()) == (pin.dev(), pin.ino())
            && (current.dev(), current.ino()) == (md.dev(), md.ino()),
    )
}
// Controller does not export its run environment. Only pin a verified idle
// coordinator in the supplied run. Existing pins can never be replaced.
pub(crate) fn pin_idle(root: &Path) -> io::Result<()> {
    let reply = crate::cgfreezer::coordinator::reuse_integrity(root)?;
    store(root, reply.as_bytes())
}
pub(crate) fn confirm_existing(root: &Path) -> io::Result<()> {
    let reply = crate::cgfreezer::coordinator::reuse_integrity(root)?;
    check(root.join(".cgroup_integrity_pin").try_exists()?)?;
    store(root, reply.as_bytes())
}

// A normal, pinned session leaves a pin even after a successful STOP.
// Only the live controller can obtain this evidence, before shutting down.
// Never reconstruct it from a path, PID or a stale-run command line.
pub(crate) struct IdlePin {
    dir: fs::File,
    pin: fs::File,
    receipt: String,
}

impl IdlePin {
    #[cfg(test)]
    pub(crate) fn fixture(root: &Path) -> io::Result<Self> {
        let path = root.join(".cgroup_integrity_pin");
        Ok(Self { dir: fs::File::open(root)?, pin: fs::File::open(&path)?,
            receipt: fs::read_to_string(path)? })
    }

    pub(crate) fn observe(root: &Path) -> io::Result<Option<Self>> {
        let path = root.join(".cgroup_integrity_pin");
        match path.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
            Ok(_) => {}
        }
        let open = |name: &Path| OpenOptions::new().read(true)
            .custom_flags(O_NOFOLLOW_NATIVE | O_NONBLOCK).open(name);
        let dir = open(root)?;
        let pin = open(&path)?;
        let receipt = crate::cgfreezer::coordinator::reuse_integrity(root)?;
        let proof = Self { dir, pin, receipt };
        proof.verify(root)?;
        Ok(Some(proof))
    }

    pub(crate) fn verify(&self, root: &Path) -> io::Result<()> {
        use std::os::unix::fs::FileExt;
        let dir = self.dir.metadata()?;
        let pin = self.pin.metadata()?;
        check(dir.is_dir() && dir.uid() == 0 && dir.mode() & 0o7777 == 0o700
            && pin.is_file() && pin.nlink() == 1 && pin.uid() == 0
            && pin.mode() & 0o7777 == 0o600 && pin.len() == self.receipt.len() as u64)?;
        let mut bytes = vec![0; self.receipt.len()];
        self.pin.read_exact_at(&mut bytes, 0)?;
        let current = root.symlink_metadata()?;
        let after = root.join(".cgroup_integrity_pin").symlink_metadata()?;
        check(bytes == self.receipt.as_bytes()
            && (current.dev(), current.ino(), current.mode(), current.uid())
                == (dir.dev(), dir.ino(), dir.mode(), dir.uid())
            && (after.dev(), after.ino(), after.mode(), after.uid(), after.nlink(), after.len())
                == (pin.dev(), pin.ino(), pin.mode(), pin.uid(), pin.nlink(), pin.len()))
    }
}

#[test]
#[ignore = "root Android fixture"]
fn retirement_proof_does_not_follow_replacement() -> io::Result<()> {
    let dir = std::env::temp_dir().join(format!("idle-pin-{}", std::process::id()));
    std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700).create(&dir)?;
    let name = dir.join(".cgroup_integrity_pin");
    assert!(IdlePin::observe(&dir)?.is_none());
    let receipt = "fixture".to_owned();
    store(&dir, receipt.as_bytes())?;
    let proof = IdlePin { dir: fs::File::open(&dir)?, pin: fs::File::open(&name)?, receipt };
    proof.verify(&dir)?;
    fs::write(&name, "changed")?;
    assert!(proof.verify(&dir).is_err());
    fs::write(&name, "fixture")?;
    fs::rename(&name, dir.join("old"))?;
    store(&dir, b"fixture")?;
    assert!(proof.verify(&dir).is_err());
    fs::remove_dir_all(dir)
}

#[test]
#[ignore = "isolated Android guard-host fixture"]
fn reuse_without_environment() {
    let root = std::env::current_dir().unwrap();
    assert!(root.starts_with("/data/local/tmp") && root.file_name().unwrap().as_encoded_bytes().starts_with(b".run_sbh"));
    assert!(std::env::var_os("SPEEDBACKUP_RUN_TMPDIR").is_none());
    confirm_existing(&root).unwrap();
    let pin = root.join(".cgroup_integrity_pin");
    let original = fs::read(&pin).unwrap();
    fs::write(&pin, b"bad").unwrap();
    let rejected = confirm_existing(&root).is_err();
    fs::write(pin, original).unwrap();
    assert!(rejected);
}

pub(crate) fn run(socket: &str, root: &str) -> i32 {
    run_until(
        socket,
        root,
        std::time::Instant::now() + std::time::Duration::from_secs(6),
    )
}
pub(crate) fn run_until(socket: &str, root: &str, deadline: std::time::Instant) -> i32 {
    pin_request(socket, root, deadline, &[])
}

// No writer uses this call. A trusted local observer failure may coexist
// with an unrelated backup only under the original coordinator's pin.
pub(crate) fn backup_read(socket: &str, root: &str, user: &str, pkg: &str) -> i32 {
    pin_request(socket, root, Instant::now() + Duration::from_secs(6),
        &["backup-read".into(), user.to_string(), pkg.into()])
}

fn pin_request(socket: &str, root: &str, deadline: Instant, args: &[String]) -> i32 {
    match super::bounded_root_until(
        socket,
        "cgroupFreezeIntegrity",
        args,
        super::guard_integrity_reply,
        deadline,
    ) {
        Ok((0, body)) if store(Path::new(root), &body).is_ok() => 0,
        _ => 74,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, DirBuilderExt};
    #[test]
    fn pin_hint_follows_open_directory_after_rename() -> io::Result<()> {
        use std::os::fd::AsRawFd;
        let root = std::env::temp_dir().join(format!("sb-pin-fd-{}", std::process::id()));
        let moved = root.with_extension("moved");
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let dir = fs::File::open(&root)?;
        fs::rename(&root, &moved)?;
        let pin = Path::new(&format!("/proc/self/fd/{}", dir.as_raw_fd()))
            .join(".cgroup_integrity_pin");
        let mut hint = speedbackup_native_rs::event_condition::PathWake::new(&[&pin]);
        assert!(hint.armed());
        fs::write(moved.join("unrelated"), [])?;
        assert!(!hint.drain());
        fs::write(moved.join(".cgroup_integrity_pin"), b"published")?;
        assert!(hint.drain());
        fs::remove_dir_all(moved)
    }

    #[test]
    fn concurrent_first_pin_cannot_be_replaced() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("sb-pin-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let replies = [
            b"CGROUP_INTEGRITY_OK session=abc\n",
            b"CGROUP_INTEGRITY_OK session=xyz\n",
        ];
        let wins = std::thread::scope(|scope| {
            let dir = &root;
            let handles = replies.map(|r| scope.spawn(move || store(dir, r)));
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .filter(Result::is_ok)
                .count()
        });
        assert_eq!(wins, 1);
        let path = root.join(".cgroup_integrity_pin");
        let pinned = fs::read(&path)?;
        store(&root, &pinned)?;
        fs::write(&path, [])?;
        assert!(store(&root, &pinned).is_err());
        fs::remove_file(&path)?;
        symlink(root.join("absent"), &path)?;
        assert!(store(&root, &pinned).is_err());
        assert!(!root.join("absent").exists());
        fs::remove_dir_all(root)
    }
}
