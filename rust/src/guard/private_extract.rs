//! CE/DE only. No archive bytes, application files or environment values
//! can stand in for the tar child's post-exec acknowledgement.
use super::*;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::{fs::OpenOptionsExt, process::CommandExt};

pub(crate) struct Creation {
    pipe: io::PipeReader,
    stamp: String,
}

fn eligible(uid: u32, gid: u32, path: &Path, empty: bool, label: &str) -> bool {
    let user = uid / 100000;
    empty
        && uid == gid
        && (10000..20000).contains(&(uid % 100000))
        && ["user", "user_de"]
            .iter()
            .any(|kind| path.parent() == Some(Path::new(&format!("/data/{kind}/{user}"))))
        && label.starts_with("u:object_r:app_data_file:s0:c")
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_,:".contains(&b))
}

fn label(fd: &fs::File) -> io::Result<String> {
    let mut buf = [0u8; 256];
    let n = unsafe {
        libc::fgetxattr(
            fd.as_raw_fd(),
            c"security.selinux".as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if n <= 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(std::str::from_utf8(&buf[..n as usize])
        .map_err(|_| io::ErrorKind::InvalidData)?
        .trim_end_matches('\0')
        .to_owned())
}
fn stamp(m: &fs::Metadata, ctx: &str, path: &Path) -> String {
    format!(
        "v1 {} {} {} {} {ctx} {}",
        m.dev(),
        m.ino(),
        m.uid(),
        m.gid(),
        path.display()
    )
}
pub(crate) fn prepare(
    writer: &mut std::process::Command,
    fd: &fs::File,
    path: &Path,
    uid: u32,
) -> io::Result<Creation> {
    let meta = fd.metadata()?;
    let ctx = label(fd)?;
    let pinned = format!("/proc/self/fd/{}", fd.as_raw_fd());
    let empty = fs::read_dir(&pinned)?.next().transpose()?.is_none();
    if !meta.is_dir()
        || uid != meta.uid()
        || !eligible(uid, meta.gid(), path, empty, &ctx)
        || fs::read_link(&pinned)? != fs::canonicalize(path)?
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let (pipe, ack) = io::pipe()?;
    if ack.as_raw_fd() < 3
        || unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0
    {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let data = CString::new(ctx.as_str()).map_err(|_| io::ErrorKind::InvalidData)?;
    writer
        .args([
            "--numeric-owner",
            "--no-same-owner",
            &format!("--owner={uid}"),
            &format!("--group={uid}"),
        ])
        .env("SPEEDBACKUP_PRIVATE_PIPE", ack.as_raw_fd().to_string())
        .env("SPEEDBACKUP_PRIVATE_LABEL", &ctx);
    // Only async-signal-safe calls between fork and exec. If the kernel
    // rejects the label the pipe stays CLOEXEC and tar restores archive IDs.
    unsafe {
        writer.pre_exec(move || {
            let attr = libc::open(
                c"/proc/self/attr/fscreate".as_ptr(),
                libc::O_WRONLY | libc::O_CLOEXEC,
            );
            if attr >= 0 {
                let len = data.as_bytes_with_nul().len();
                let written = libc::write(attr, data.as_ptr().cast(), len);
                libc::close(attr);
                if written == len as isize {
                    libc::fcntl(ack.as_raw_fd(), libc::F_SETFD, 0);
                }
            }
            Ok(())
        });
    }
    Ok(Creation {
        pipe,
        stamp: stamp(&meta, &ctx, path),
    })
}
fn acked(mut pipe: io::PipeReader) -> bool {
    let mut b = [0; 2];
    matches!(pipe.read(&mut b), Ok(1)) && b[0] == b'1'
}
impl Creation {
    pub(crate) fn publish(self, prefix: &str) -> io::Result<()> {
        if !acked(self.pipe) {
            return Ok(());
        }
        let source = fs::symlink_metadata(format!("{prefix}.source"))?;
        let mut out = fs::OpenOptions::new()
            .write(true)
            .mode(0o600)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(format!("{prefix}.created"))?;
        writeln!(out, "{} {} {}", self.stamp, source.dev(), source.ino())
    }
}
#[test]
fn requires_empty_app_root_and_child_confirmation() -> io::Result<()> {
    let ctx = "u:object_r:app_data_file:s0:c1,c2";
    for kind in ["user", "user_de"] {
        let p = PathBuf::from(format!("/data/{kind}/0/test.app"));
        assert!(eligible(10123, 10123, &p, true, ctx));
        assert!(!eligible(10123, 10123, &p, false, ctx));
        assert!(!eligible(
            10123,
            10123,
            &p,
            true,
            "u:object_r:system_data_file:s0"
        ));
        assert!(!eligible(10123, 10124, &p, true, ctx));
    }
    assert!(!eligible(
        10123,
        10123,
        Path::new("/storage/emulated/0/Android/data/test.app"),
        true,
        ctx
    ));
    for bytes in [b"".as_slice(), b"1", b"0", b"11"] {
        let (r, mut w) = io::pipe()?;
        w.write_all(bytes)?;
        drop(w);
        assert_eq!(acked(r), bytes == b"1");
    }
    Ok(())
}

// Only accept a uniform Android /data rule. Prove all other rules
// disjoint by a mandatory literal prefix. This is deliberately incomplete:
// ambiguous alternatives, binary/substitution tables and custom app rules
// all go through libselinux's normal recursive walk.
fn unrelated(pattern: &str) -> bool {
    // Older Android policies spell the dot as a regex wildcard. The
    // fixed "layout_version" suffix still excludes every private root.
    if matches!(pattern, "(/vendor)?/custom(/.*)?" | "/data/.layout_version") {
        return true;
    }
    if pattern.contains(r"\\") {
        return false;
    }
    let pattern = pattern.replace("\\/", "/");
    // A top-level alternative can bypass the initial literal. Only accept
    // simple parenthesized alternatives with no escaped delimiters/classes.
    if pattern.contains('|') {
        let mut depth = 0u32;
        let mut class = false;
        let mut escaped = false;
        for b in pattern.bytes() {
            if escaped {
                if !b".b-+()d@".contains(&b) {
                    return false;
                }
                escaped = false;
                continue;
            }
            match b {
                b'\\' => escaped = true,
                b'[' if !class => class = true,
                b']' if class => class = false,
                b'[' | b']' => return false,
                _ if class && !b.is_ascii_alphanumeric() && !b"-^/._:".contains(&b) => {
                    return false
                }
                b'(' => depth += 1,
                b')' if depth > 0 => depth -= 1,
                b')' => return false,
                b'|' if depth == 0 => return false,
                _ => (),
            }
        }
        if depth != 0 || class || escaped || pattern.contains("(?") {
            return false;
        }
    }
    let literal = |b: u8| b.is_ascii_alphanumeric() || b"/_-".contains(&b);
    let disjoint = |s: &str| {
        !["/data/data/", "/data/user/", "/data/user_de/"]
            .iter()
            .any(|root| root.starts_with(s) || s.starts_with(root))
    };
    let n = pattern.bytes().take_while(|b| literal(*b)).count();
    if n == pattern.len() {
        return !["/data/data/", "/data/user/", "/data/user_de/"]
            .iter()
            .any(|r| pattern.starts_with(r));
    }
    let prefix = &pattern[..n];
    let tail = &pattern[n..];
    if tail.starts_with('(') && !disjoint(prefix) {
        if let Some((choices, rest)) = tail[1..].split_once(')') {
            if rest.starts_with('/') || rest == "(/.*)?" {
                return choices.split('|').all(|part| {
                    !part.is_empty()
                        && part.bytes().all(literal)
                        && disjoint(&format!("{prefix}{part}/"))
                });
            }
        }
    }
    let optional = tail.starts_with(['*', '?', '{']);
    disjoint(&prefix[..n.saturating_sub(usize::from(optional))])
}

fn default_data_rule(pattern: &str, context: Option<&str>) -> bool {
    // Both cover every descendant of /data. The older form also
    // includes /data itself, which is never a private extraction root.
    matches!(pattern, "/data/(.*)?" | "/data(/.*)?")
        && context == Some("u:object_r:system_data_file:s0")
}

#[test]
fn legacy_data_rule_requires_exact_pattern_and_label() {
    let base = Some("u:object_r:system_data_file:s0");
    for pattern in ["/data/(.*)?", "/data(/.*)?"] {
        assert!(default_data_rule(pattern, base));
        assert!(!default_data_rule(
            pattern,
            Some("u:object_r:app_data_file:s0")
        ));
        assert!(!default_data_rule(pattern, None));
    }
    assert!(!default_data_rule("/data/user(/.*)?", base));
    assert!(unrelated("/data/.layout_version"));
    assert!(!unrelated("/data/.layout_version|/data/user(/.*)?"));
}

fn uniform_data_rules() -> io::Result<Vec<u64>> {
    let stamp = file_policy_stamp()?;
    let mut base = false;
    for path in policy_sources() {
        let data = match fs::read_to_string(&path) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if !path.ends_with("file_contexts") || data.contains('\0') {
            return Err(io::ErrorKind::Unsupported.into());
        }
        for line in data.lines() {
            let mut fields = line.split_ascii_whitespace();
            let Some(pattern) = fields.next() else {
                continue;
            };
            if pattern.starts_with('#') {
                continue;
            }
            if default_data_rule(pattern, fields.next()) {
                base = true;
            } else if !unrelated(pattern) {
                return Err(io::ErrorKind::Unsupported.into());
            }
        }
    }
    if !base || file_policy_stamp()? != stamp {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(stamp)
}

#[test]
fn custom_app_rules_require_full_repair() {
    for p in [
        "/data/user/0/a.b/files",
        "/data/user_de(/.*)?",
        "/data/data/.+",
        "/data/(user|other)/.*",
        "/other|/data/user/.*",
        "/data/userX?/0/.*",
        "/data/.*/files",
    ] {
        assert!(!unrelated(p), "{p}");
    }
    for p in [
        "/data/user",
        "/data/media(/.*)?",
        "/(vendor|system/vendor)/bin/.*",
    ] {
        assert!(unrelated(p), "{p}");
    }
}
// Resolve beneath the pinned package without following any component.
fn open_member(root: &fs::File, rel: &Path) -> io::Result<fs::File> {
    use std::os::fd::FromRawFd;
    let mut parent = None::<fs::File>;
    let mut parts = rel.components().peekable();
    while let Some(part) = parts.next() {
        let std::path::Component::Normal(name) = part else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let name = CString::new(name.as_bytes()).map_err(|_| io::ErrorKind::InvalidData)?;
        let flags = if parts.peek().is_some() {
            libc::O_DIRECTORY
        } else {
            0
        };
        let fd = unsafe {
            libc::openat(
                parent.as_ref().unwrap_or(root).as_raw_fd(),
                name.as_ptr(),
                flags
                    | libc::O_RDONLY
                    | libc::O_NOFOLLOW
                    | libc::O_CLOEXEC
                    | libc::O_NONBLOCK
                    | libc::O_NOCTTY,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        parent = Some(unsafe { fs::File::from_raw_fd(fd) });
    }
    parent.ok_or_else(|| io::ErrorKind::InvalidData.into())
}

// Check labels during the mandatory source verification. A different
// file_contexts match, implicit parent, link or read failure requires
// full package repair; the verifier never accepts a failed comparison.
pub(crate) struct Audit {
    pinned: fs::File,
    target: u32,
    generation: Vec<u64>,
    ctx: String,
    root: PathBuf,
    dirs: HashSet<PathBuf>,
    dev: u64,
}
impl Audit {
    pub(crate) fn begin(args: &[String]) -> io::Result<Self> {
        let target = uid(&args[1])?;
        let root = Path::new(&args[3]);
        let seinfo = args[4].as_str();
        let prefix = &args[5];
        let parent = fs::symlink_metadata(
            Path::new(prefix)
                .parent()
                .ok_or(io::ErrorKind::InvalidInput)?,
        )?;
        if !parent.is_dir()
            || parent.uid() != 0
            || parent.mode() & 0o022 != 0
            || uid(&args[2])? != target
            || seinfo == "-"
            || args[6].parse::<i32>().ok() != Some(device_api())
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let path = format!("{prefix}.created");
        let mut f = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(&path)?;
        let m = f.metadata()?;
        if !m.is_file()
            || m.mode() & 0o777 != 0o600
            || m.uid() != 0
            || m.nlink() != 1
            || m.len() > 1024
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        fs::remove_file(path)?;
        let mut proof = String::new();
        f.read_to_string(&mut proof)?;
        let source = fs::symlink_metadata(format!("{prefix}.source"))?;
        let fd = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(root)?;
        let meta = fd.metadata()?;
        let ctx = label(&fd)?;
        if !eligible(target, meta.gid(), root, true, &ctx)
            || meta.uid() != target
            || proof
                != format!(
                    "{} {} {}\n",
                    stamp(&meta, &ctx, root),
                    source.dev(),
                    source.ino()
                )
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let canonical = fs::canonicalize(root)?;
        let generation = uniform_data_rules()?;
        relabel(root, Some(seinfo), target, 8)?;
        if label(&fd)? != ctx {
            return Err(io::ErrorKind::InvalidData.into());
        }
        for name in ["cache", "code_cache"] {
            let dir = root.join(name);
            match fs::symlink_metadata(&dir) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Ok(m) if m.is_dir() && m.dev() == meta.dev() => {
                    owners_at(&dir, target, target, device_api(), false, true)?;
                    relabel(&dir, Some(seinfo), target, 12)?;
                }
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        Ok(Self {
            pinned: fd,
            target,
            generation,
            ctx,
            root: canonical,
            dirs: HashSet::new(),
            dev: meta.dev(),
        })
    }
    // The bundled tar preserves archived cache groups even after a file
    // moved out of cache. Only a creation audit may correct that one case.
    fn repair_gid(&self, p: &Path, m: &mut fs::Metadata, source: (u8, u64, u64)) -> io::Result<()> {
        let uid = self.target;
        if m.gid() != uid + 10000
            || m.uid() != uid
            || source
                != (
                    if m.is_dir() { b'5' } else { b'0' },
                    uid.into(),
                    m.gid().into(),
                )
            || (m.is_file() && m.nlink() != 1)
        {
            return Ok(());
        }
        let rel = p
            .strip_prefix(&self.root)
            .map_err(|_| io::ErrorKind::InvalidData)?;
        if rel.as_os_str().is_empty() || rel.starts_with("cache") || rel.starts_with("code_cache") {
            return Ok(());
        }
        let fd = open_member(&self.pinned, rel)?;
        let same = |a: &fs::Metadata| {
            a.dev() == m.dev()
                && a.ino() == m.ino()
                && a.uid() == uid
                && a.nlink() == m.nlink()
                && a.mode() == m.mode()
        };
        let before = fd.metadata()?;
        if !same(&before) || before.gid() != m.gid() || label(&fd)? != self.ctx {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if unsafe { libc::fchown(fd.as_raw_fd(), u32::MAX, uid) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let after = fs::symlink_metadata(p)?;
        if !same(&after) || after.gid() != uid || label(&fd)? != self.ctx {
            return Err(io::ErrorKind::InvalidData.into());
        }
        *m = after;
        Ok(())
    }

    pub(crate) fn check(
        &mut self,
        p: &Path,
        m: &mut fs::Metadata,
        source: (u8, u64, u64),
    ) -> io::Result<()> {
        if !(m.is_dir() || m.is_file())
            || m.dev() != self.dev
            || (p != self.root && !p.parent().is_some_and(|d| self.dirs.contains(d)))
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.repair_gid(p, m, source)?;
        if m.is_dir() {
            self.dirs.insert(p.to_owned());
        }
        let path = cpath(p)?;

        let mut buf = [0u8; 256];
        let n = unsafe {
            libc::lgetxattr(
                path.as_ptr(),
                c"security.selinux".as_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
            )
        };
        if n <= 0
            || buf[..n as usize]
                .strip_suffix(&[0])
                .unwrap_or(&buf[..n as usize])
                != self.ctx.as_bytes()
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
    pub(crate) fn complete(&self) -> bool {
        self.dirs.contains(&self.root) && file_policy_stamp().is_ok_and(|s| s == self.generation)
    }
}

#[test]
fn targeted_cache_matches_full_walk() -> io::Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        return Ok(());
    }
    let scratch = std::env::temp_dir().join(format!("cache-policy-{}", std::process::id()));
    fs::create_dir(&scratch)?;
    let run = || -> io::Result<()> {
        for name in ["cache", "code_cache"] {
            for kind in ["whole", "targeted"] {
                let root = scratch.join(kind);
                let dir = root.join(name);
                fs::create_dir_all(dir.join("sub"))?;
                let paths = [dir.clone(), dir.join("sub"), dir.join("sub/file")];
                fs::write(&paths[2], b"ok")?;
                for p in &paths {
                    std::os::unix::fs::chown(p, Some(10321), Some(10321))?;
                }
                if kind == "whole" {
                    owners_at(&root, 10321, 10321, 35, false, false)?;
                } else {
                    owners_at(&dir, 10321, 10321, 35, false, true)?;
                }
                for p in paths {
                    let m = p.symlink_metadata()?;
                    assert_eq!((m.uid(), m.gid()), (10321, 20321));
                }
            }
        }
        Ok(())
    };
    let result = run();
    fs::remove_dir_all(scratch)?;
    result
}

#[test]
fn misplaced_cache_group_only_on_proven_members() -> io::Result<()> {
    use std::os::unix::fs::{chown, symlink};
    if unsafe { libc::geteuid() } != 0 {
        return Ok(());
    }
    let root = std::env::temp_dir().join(format!("gid-policy-{}", std::process::id()));
    fs::create_dir(&root)?;
    let run = || -> io::Result<()> {
        let pinned = fs::File::open(&root)?;
        let mut audit = Audit {
            dev: pinned.metadata()?.dev(),
            ctx: label(&pinned)?,
            pinned,
            target: 10321,
            generation: vec![],
            root: root.clone(),
            dirs: HashSet::from([root.clone()]),
        };
        for name in ["cache", "code_cache", "files", "files/cache"] {
            let p = root.join(name);
            fs::create_dir(&p)?;
            chown(&p, Some(10321), Some(20321))?;
            let mut meta = p.symlink_metadata()?;
            audit.check(&p, &mut meta, (b'5', 10321, 20321))?;
            assert_eq!(
                meta.gid(),
                if name.starts_with("files") {
                    10321
                } else {
                    20321
                }
            );
        }
        for (name, uid, gid, archived, expected) in [
            ("cache/f", 10321, 20321, 20321, 20321),
            ("code_cache/f", 10321, 20321, 20321, 20321),
            ("files/cache/f", 10321, 20321, 20321, 10321),
            ("foreign", 10322, 20321, 20321, 20321),
            ("wrong", 10321, 20321, 10321, 20321),
            ("other", 10321, 12345, 12345, 12345),
            ("linked", 10321, 20321, 20321, 20321),
        ] {
            let p = root.join(name);
            fs::write(&p, b"x")?;
            chown(&p, Some(uid), Some(gid))?;
            if name == "linked" {
                fs::hard_link(&p, root.join("second"))?;
            }
            let mut meta = p.symlink_metadata()?;
            audit.check(&p, &mut meta, (b'0', 10321, archived))?;
            assert_eq!((meta.uid(), meta.gid()), (uid, expected));
            assert_eq!(p.symlink_metadata()?.gid(), expected);
        }
        symlink("files", root.join("alias"))?;
        for rel in ["alias/cache/f", "alias", "../outside", "/"] {
            assert!(open_member(&audit.pinned, Path::new(rel)).is_err());
        }
        let p = root.join("wrong");
        let mut stale = p.symlink_metadata()?;
        fs::rename(&p, root.join("original"))?;
        fs::write(&p, b"x")?;
        chown(&p, Some(10321), Some(20321))?;
        assert!(audit.check(&p, &mut stale, (b'0', 10321, 20321)).is_err());
        assert_eq!(p.symlink_metadata()?.gid(), 20321);
        audit.ctx.push_str("_mismatch");
        assert!(audit
            .check(&p, &mut p.symlink_metadata()?, (b'0', 10321, 20321))
            .is_err());
        assert_eq!(p.symlink_metadata()?.gid(), 20321);
        Ok(())
    };
    let result = run();
    fs::remove_dir_all(root)?;
    result
}
