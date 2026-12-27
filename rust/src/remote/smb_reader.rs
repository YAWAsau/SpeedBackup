//! A task owns one read-only smbclient. Bulk bytes never share the RPC socket.
use super::{invalid, tie_owner, OwnedChild, PidNote, SmbAction, SmbContext, Transfer};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{fs::MetadataExt, net::UnixStream, process::CommandExt},
    },
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) struct Reader {
    key: String,
    child: OwnedChild,
    _note: Option<PidNote>,
    wire: UnixStream,
    token: String,
    seq: u32,
}
fn command(dir: &str, op: &SmbAction<'_>) -> Option<String> {
    if !super::super::safe(dir) {
        return None;
    }
    let base = dir.trim_matches('/').replace('/', "\\");
    let prefix = if base.is_empty() {
        String::new()
    } else {
        format!("{base}\\")
    };
    let line = match op {
        SmbAction::Children => format!("ls \"\\{prefix}*\""),
        SmbAction::File(stage, name, "payload")
            if !name.is_empty() && !name.contains('/') && super::super::safe(name) =>
        {
            let meta = stage.symlink_metadata().ok()?;
            if !stage.is_absolute()
                || !meta.is_dir()
                || meta.uid() != 0
                || meta.mode() & 0o7777 != 0o700
                || !stage
                    .file_name()?
                    .as_encoded_bytes()
                    .starts_with(b".remote-fetch-")
            {
                return None;
            }
            let dst = stage.join("payload");
            if dst.symlink_metadata().err()?.kind() != io::ErrorKind::NotFound {
                return None;
            }
            let local = dst.to_str()?;
            if !super::super::safe(local) {
                return None;
            }
            format!("get \"\\{prefix}{name}\" \"{local}\"")
        }
        _ => return None,
    };
    (line.len() < 4096).then_some(line)
}
fn frame(buf: &[u8], marker: &[u8]) -> io::Result<Option<(bool, String)>> {
    if !buf.ends_with(b"\n") {
        return Ok(None);
    }
    let Some(i) = buf[..buf.len() - 1].iter().rposition(|&b| b == b'\n') else {
        return Ok(None);
    };
    let Some(rc) = buf[i..buf.len() - 1].strip_prefix(marker) else {
        return Ok(None);
    };
    let status = std::str::from_utf8(rc)
        .ok()
        .and_then(|s| s.parse::<i32>().ok())
        .ok_or_else(invalid)?;
    let text = String::from_utf8_lossy(&buf[..i]).into_owned();
    Ok(Some((
        status == 0 && !text.to_ascii_lowercase().contains("nt_status_"),
        text,
    )))
}
impl Reader {
    fn start(t: &Transfer<'_>, key: String, listing: bool) -> io::Result<Self> {
        let a = &t.client.common;
        let mut cmd = Command::new(&a[1]);
        cmd.arg(&a[2]).args([
            "-A",
            &a[3],
            "-s",
            &a[4],
            "-p",
            &a[5],
            "-m",
            "SMB3",
            "-D",
            "/",
            "-t",
            if listing { "5" } else { "60" },
        ]);
        if listing {
            cmd.arg("-g");
        }
        let owner = unsafe {
            OwnedFd::from_raw_fd(speedbackup_native_rs::pidfd_open(std::process::id() as i32)?)
        };
        let mut bytes = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let token = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let (wire, remote) = UnixStream::pair()?;
        cmd.env("SPEEDBACKUP_SMB_RPC_TOKEN", &token)
            .stdin(Stdio::from(OwnedFd::from(remote.try_clone()?)))
            .stderr(Stdio::from(OwnedFd::from(remote.try_clone()?)))
            .stdout(Stdio::from(OwnedFd::from(remote)));
        tie_owner(&mut cmd);
        unsafe {
            cmd.pre_exec(move || {
                if libc::dup2(owner.as_raw_fd(), 198) < 0 || libc::fcntl(198, libc::F_SETFD, 0) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                libc::umask(0o077);
                Ok(())
            });
        }
        let child = OwnedChild::spawn(&mut cmd)?;
        let note = PidNote::register(t.pids, &child.id().to_string());
        wire.set_write_timeout(Some(Duration::from_secs(2)))?;
        Ok(Self {
            key,
            child,
            _note: note,
            wire,
            token,
            seq: 0,
        })
    }
    fn call(&mut self, line: &str, op: &SmbAction<'_>, transfer: &Transfer<'_>) -> io::Result<(bool, String)> {
        self.seq = self.seq.checked_add(1).ok_or_else(invalid)?;
        let marker = format!("\nSBRPC1:{}:{}:", self.token, self.seq);
        self.wire.write_all(format!("{line}\n").as_bytes())?;
        let started = Instant::now();
        let deadline = started + Duration::from_secs(3600);
        let mut until = started
            + Duration::from_secs(if matches!(op, SmbAction::Children) {
                10
            } else {
                75
            });
        let mut size = 0;
        let mut buf = Vec::new();
        let mut block = [0; 8192];
        loop {
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.wire.set_read_timeout(Some(remaining))?;
            let n = match self.wire.read(&mut block) {
                Ok(n) => n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    // Only inspect the private staging file on timeout, never on the hot path.
                    let SmbAction::File(stage, ..) = op else { return Err(e) };
                    let m = stage.join("payload").symlink_metadata()?;
                    if !m.is_file() || m.nlink() != 1 || m.uid() != 0 || !advanced(size, m.len()) {
                        return Err(e);
                    }
                    size = m.len();
                    if stopped(transfer) {
                        return Err(invalid());
                    }
                    until = (Instant::now() + Duration::from_secs(75)).min(deadline);
                    continue;
                }
                Err(e) => return Err(e),
            };
            if n == 0 && buf.windows(10).any(|s| s == b"NT_STATUS_") {
                return Ok((false, String::from_utf8_lossy(&buf).into_owned()));
            }
            if n == 0 || buf.len() + n > 4 * 1024 * 1024 {
                return Err(invalid());
            }
            buf.extend_from_slice(&block[..n]);
            if let Some(answer) = frame(&buf, marker.as_bytes())? {
                return Ok(answer);
            }
        }
    }
}
fn advanced(previous: u64, current: u64) -> bool {
    current > previous
}

fn stopped(t: &Transfer<'_>) -> bool {
    t.client.changed()
        || t.client
            .tmp
            .join(".remote_stream_fatal")
            .metadata()
            .is_ok_and(|m| m.len() > 0)
}
pub(super) fn read(
    slot: &mut Option<Reader>,
    t: &Transfer<'_>,
    ctx: &SmbContext,
    dir: &str,
    op: &SmbAction<'_>,
) -> io::Result<Option<(bool, String)>> {
    let Some(cmd) = command(dir, op) else {
        return Ok(None);
    };
    let a = &t.client.common;
    if a[3] == "-" || ctx.binding.is_empty() {
        return Ok(None);
    }
    let listing = matches!(op, SmbAction::Children);
    let fingerprint = |path: &str, auth: bool| crate::smb_publisher::fingerprint(path, auth);
    let (Ok(auth), Ok(conf)) = (fingerprint(&a[3], true), fingerprint(&a[4], false)) else {
        return Ok(None);
    };
    let key = super::super::digest(&[
        &ctx.url,
        &ctx.binding,
        &ctx.user,
        &ctx.bin,
        &ctx.owner,
        &ctx.watch,
        &auth,
        &conf,
        if listing { "ls" } else { "get" },
    ])?;
    crate::cpu_affinity::work_event();
    if stopped(t) {
        slot.take();
        return Err(invalid());
    }
    if slot
        .as_mut()
        .is_some_and(|w| w.key != key || !matches!(w.child.try_wait(), Ok(None)))
    {
        slot.take();
    }
    if slot.is_none() {
        let Ok(worker) = Reader::start(t, key, listing) else {
            return Ok(None);
        };
        *slot = Some(worker);
    }
    let result = slot.as_mut().ok_or_else(invalid)?.call(&cmd, op, t);
    if stopped(t) {
        slot.take();
        return Err(invalid());
    }
    match result {
        Ok((true, text)) => Ok(Some((true, text))),
        Ok((false, text)) => {
            slot.take();
            Ok(Some((false, text)))
        }
        Err(_) => {
            slot.take();
            // Replay only an unpublished read. No override of an authentication or path refusal.
            if let SmbAction::File(stage, ..) = op {
                if stage
                    .join("payload")
                    .symlink_metadata()
                    .err()
                    .is_none_or(|e| e.kind() != io::ErrorKind::NotFound)
                {
                    return Err(invalid());
                }
            }
            Ok(None)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn idle_timeout_requires_progress() {
        assert!(advanced(0, 8192));
        assert!(advanced(8192, 16384));
        assert!(!advanced(8192, 8192));
        assert!(!advanced(8192, 0));
    }
    #[test]
    fn read_only_frames() -> io::Result<()> {
        let mark = b"\nSBRPC1:test:1:";
        assert!(frame(b"body\nSBRPC1:test:2:0\n", mark)?.is_none());
        assert!(frame(b"body\nSBRPC1:test:1:0", mark)?.is_none());
        assert_eq!(
            frame(b"body\nSBRPC1:test:1:0\n", mark)?,
            Some((true, "body".into()))
        );
        assert!(
            !frame(b"NT_STATUS_LOGON_FAILURE\nSBRPC1:test:1:0\n", mark)?
                .unwrap()
                .0
        );
        assert!(command("a;quit", &SmbAction::Children).is_none());
        assert!(command("a", &SmbAction::Probe).is_none());
        assert_eq!(
            command("home/a", &SmbAction::Children).as_deref(),
            Some("ls \"\\home\\a\\*\"")
        );
        Ok(())
    }
}

#[test]
#[ignore = "requires a verified read-only SMB fixture and private staging directory"]
fn live_read_session() -> io::Result<()> {
    use super::manage;
    let value = |key| std::env::var(key).map_err(io::Error::other);
    let tmp = std::env::temp_dir();
    let stage = tmp.join(".remote-fetch-test");
    let context = SmbContext {
        bin: value("TEST_CLIENT")?,
        auth: format!("-A {}", value("TEST_AUTH")?),
        conf: value("TEST_CONF")?,
        pids: String::new(),
        watch: String::new(),
        files: value("TEST_FILES")?,
        owner: std::process::id().to_string(),
        url: value("TEST_SHARE")?,
        user: "fixture".to_owned(),
        binding: "test".into(),
    };
    let dir = value("TEST_DIRECTORY")?;
    let filename = value("TEST_FILE")?;
    let mut slot = None;
    for listing in [true, false] {
        let mut expected = None;
        let begin = Instant::now();
        for n in 1..=6 {
            let op = if listing {
                SmbAction::Children
            } else {
                SmbAction::File(&stage, &filename, "payload")
            };
            let (ok, text) = manage(&mut slot, &tmp, &context, &dir, op)?;
            assert!(ok, "read failed");
            assert_eq!(slot.as_ref().map(|s| s.seq), Some(n));
            if listing {
                assert!(text.contains(&filename));
            } else {
                let payload = stage.join("payload");
                let digest = crate::speedscan::sha256_file_hex(&payload)?;
                assert_eq!(&digest, expected.get_or_insert_with(|| digest.clone()));
                assert_eq!(digest, value("TEST_HASH")?);
                std::fs::remove_file(payload)?;
            }
        }
        eprintln!(
            "read session listing={listing} elapsedMs={}",
            begin.elapsed().as_millis()
        );
    }
    Ok(())
}
