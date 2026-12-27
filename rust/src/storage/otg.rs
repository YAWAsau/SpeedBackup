//! Only a validated mount fingerprint crosses the menu/controller boundary.
//! No user-supplied paths or persistent settings are used for selection.
use std::{fs, io, os::unix::fs::MetadataExt, path::Path};

#[derive(Debug, Clone)]
pub(crate) struct Drive {
    pub key: String,
    pub path: String,
    pub kind: String,
    pub available: u64,
    pub total: u64,
}
fn unavailable() -> io::Error {
    io::Error::other("OTG 隨身碟無法使用")
}

fn entries<'a>(
    mounts: &'a str,
    filter: &'a str,
) -> impl Iterator<Item = (String, &'a str, &'a str)> {
    mounts.lines().filter_map(move |line| {
        let mut fields = line.split_whitespace();
        let device = fields.next()?;
        let path = super::unescape_mountinfo(fields.next()?);
        let kind = fields.next()?;
        let name = path.strip_prefix("/mnt/media_rw/")?;
        if name.is_empty()
            || matches!(name, "." | "..")
            || name.contains('/')
            || name.chars().any(char::is_control)
            || super::backup_storage::excluded(filter, &format!("{path} {kind}"))
        {
            return None;
        }
        Some((path, kind, device))
    })
}

pub(crate) fn list(filter: &str) -> io::Result<Vec<Drive>> {
    let mounts = fs::read_to_string("/proc/self/mounts")?;
    let mut drives = Vec::new();
    for (path, kind, device) in entries(&mounts, filter) {
        let Ok(dir) = fs::File::open(&path) else {
            continue;
        };
        let stat = dir.metadata()?;
        if !stat.is_dir() || fs::canonicalize(&path)? != Path::new(&path) {
            continue;
        }
        // Some Android kernels omit mnt_id from fdinfo. Require a unique
        // mountinfo entry for this exact path, matching the opened device,
        // source and file system. A stacked or replaced mount is ambiguous.
        let table = fs::read_to_string("/proc/self/mountinfo")?;
        let dev = format!("{}:{}", libc::major(stat.dev()), libc::minor(stat.dev()));
        let Some(id) = mount_id(&table, &path, &dev, kind, device) else {
            continue;
        };
        let key = super::sha256_reader_hex(
            format!("{path}\n{device}\n{kind}\n{id}\n{}", stat.dev()).as_bytes(),
        )?;
        let Ok((total, _, available, _)) = super::storage_capacity(&path) else {
            continue;
        };
        if fs::symlink_metadata(&path)
            .is_ok_and(|m| m.is_dir() && m.dev() == stat.dev() && m.ino() == stat.ino())
        {
            drives.push(Drive {
                path,
                key,
                kind: kind.into(),
                total,
                available,
            });
        }
    }
    Ok(drives)
}
// Android exposes a volume under its mount name through FUSE as well.
pub(crate) fn picker_volume(path: &Path) -> Option<std::path::PathBuf> {
    let root = Path::new("/mnt/media_rw");
    if let Ok(relative) = path.strip_prefix(root) {
        return Some(root.join(relative.iter().next().unwrap_or_default()));
    }
    let name = path.strip_prefix("/storage").ok()?.iter().next()?;
    if name == "emulated" || name == "self" {
        return None;
    }
    Some(root.join(name))
}

#[test]
fn otg_picker_volume_alias() {
    for prefix in ["/mnt/media_rw", "/storage"] {
        for suffix in ["", "/folder"] {
            let p = format!("{prefix}/1234-ABCD{suffix}");
            assert_eq!(picker_volume(Path::new(&p)).as_deref(), Some(Path::new("/mnt/media_rw/1234-ABCD")));
        }
    }
    assert!(picker_volume(Path::new("/storage/emulated/0/DCIM")).is_none());
    assert!(picker_volume(Path::new("/storage/self/primary")).is_none());
    assert_ne!(picker_volume(Path::new("/storage/1234-ABCDE")).as_deref(), Some(Path::new("/mnt/media_rw/1234-ABCD")));
}

pub(crate) fn resolve(key: &str, filter: &str) -> io::Result<Drive> {
    list(filter)?
        .into_iter()
        .find(|d| d.key == key && d.kind != "vfat")
        .ok_or_else(unavailable)
}
pub(crate) fn key() -> &'static str {
    crate::session_config::options().opt_otg_key()
}
pub(crate) fn active() -> io::Result<Option<Drive>> {
    if key().is_empty() {
        return Ok(None);
    }
    if !crate::session_config::current().schedule_id.is_empty() {
        return Err(unavailable());
    }
    resolve(key(), crate::session_config::options().opt_mount_point()).map(Some)
}
#[test]
fn otg_mounts_are_single_level_and_filtered() {
    let sample="a /mnt/media_rw/A exfat rw\nb /mnt/media_rw/B vfat rw\nc /mnt/media_rw/B/dir ext4 rw\nd /mnt/media_rw/.. ext4 rw";
    assert_eq!(entries(sample, "").count(), 2);
    assert_eq!(entries(sample, "/A").next().unwrap().1, "vfat");
}

// Linux reports mount namespace changes as POLLPRI. The second fd makes
// backgrounding or leaving the menu cancel a blocked wait immediately.
pub(crate) fn observe(mut stream: std::os::unix::net::UnixStream) -> io::Result<()> {
    use std::{io::Write, os::fd::AsRawFd};
    let mounts = fs::File::open("/proc/self/mounts")?;
    let mut fds = [
        libc::pollfd {
            fd: mounts.as_raw_fd(),
            events: libc::POLLPRI,
            revents: 0,
        },
        libc::pollfd {
            fd: stream.as_raw_fd(),
            events: 0,
            revents: 0,
        },
    ];
    stream.set_write_timeout(Some(std::time::Duration::from_secs(2)))?;
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")?;
    let mut last = None;
    loop {
        let drives = list(crate::session_config::options().opt_mount_point())?;
        let keys = drives.into_iter().map(|d| d.key).collect::<Vec<_>>();
        if last.as_ref() != Some(&keys) {
            stream.write_all(b"{}\n")?;
            last = Some(keys);
        }
        loop {
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } >= 0 {
                break;
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        if fds[1].revents != 0 || fds[0].revents & libc::POLLPRI == 0 {
            return Ok(());
        }
    }
}

fn mount_id<'a>(
    table: &'a str,
    path: &str,
    dev: &str,
    kind: &str,
    source: &str,
) -> Option<&'a str> {
    let mut entries = table.lines().filter(|line| {
        line.split_whitespace()
            .nth(4)
            .is_some_and(|p| super::unescape_mountinfo(p) == path)
    });
    let mut f = entries.next()?.split_whitespace();
    if entries.next().is_some() {
        return None;
    }
    let id = f.next()?;
    (id.parse::<u64>().is_ok()
        && f.nth(1) == Some(dev)
        && f.any(|v| v == "-")
        && f.next() == Some(kind)
        && f.next() == Some(source))
    .then_some(id)
}
#[test]
fn otg_match_checks_mount_device_and_replacement() {
    let path = "/mnt/media_rw/SIM_OTG";
    let line = "11625 42 7:336 / /mnt/media_rw/SIM_OTG rw shared:59 - exfat /dev/block/loop42 rw";
    let find = |table: &str, dev: &str| {
        mount_id(table, path, dev, "exfat", "/dev/block/loop42").map(str::to_owned)
    };
    assert_eq!(find(line, "7:336").as_deref(), Some("11625"));
    assert!(find(line, "7:1").is_none());
    assert!(find(&format!("{line}\n{line}"), "7:336").is_none());
    assert!(find(&line.replace("exfat", "vfat"), "7:336").is_none());
}
