//! Send properties in the authenticated daemon frame. Only dead-owner recovery
//! uses the standalone JVM file ABI. Token maps and journals remain durable.
use super::{check, disabled, invalid, operation_result, root, Result};
use std::{
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

struct Request(PathBuf);
impl Drop for Request {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
impl Request {
    fn publish(dir: &Path, body: &str) -> Result<Self> {
        check(dir.is_absolute() && body.len() <= 65536)?;
        let mut name = dir.join(format!(".guard_request_{}", std::process::id()));
        for n in 0..16 {
            name.set_extension(n.to_string());
            let mut f = match fs::OpenOptions::new()
                .create_new(true)
                .mode(0o600)
                .write(true)
                .open(&name)
            {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            let pending = Self(name);
            f.write_all(body.as_bytes())?;
            f.flush()?;
            return Ok(pending);
        }
        Err(invalid())
    }
}

fn integer(v: &str) -> Result<i32> {
    check(!v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))?;
    v.parse().map_err(|_| invalid())
}
fn config(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}
fn timeout(name: &str, default: u32) -> Result<u32> {
    let n = config(name).parse::<u32>().unwrap_or(default);
    Ok(n.min(60_000))
}
#[derive(Clone, Copy)]
pub(super) struct Scope<'a> {
    pub mode: &'a str,
    pub pkg: &'a str,
    pub observer: &'a str,
    pub cgroup: &'a str,
    pub net: &'a str,
    pub paused: &'a str,
    pub batch: &'a str,
    pub packages: &'a str,
    pub marker: &'a str,
}
fn parse_scope(args: &[String]) -> Result<Scope<'_>> {
    let [mode, pkg, observer, cgroup, net, paused, batch, packages, marker] = args else { return Err(invalid()) };
    Ok(Scope { mode, pkg, observer, cgroup, net, paused, batch, packages, marker })
}
#[cfg(test)]
fn request(user: &str, args: &[String]) -> Result<String> {
    encode(user, parse_scope(args)?)
}
fn encode(user: &str, scope: Scope<'_>) -> Result<String> {
    let Scope { mode, pkg, observer, cgroup, net, paused, batch, packages, marker } = scope;
    integer(user)?;
    check(matches!(
        mode,
        "app" | "cgroup" | "net" | "observer" | "all"
    ))?;
    check(if mode == "all" {
        pkg == "-"
    } else {
        pkg.contains('.')
            && pkg
                .split('.')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    })?;
    for val in [observer, cgroup, net] {
        integer(val)?;
    }
    if paused != "-" {
        for val in paused.split(',') {
            check(integer(val)? > 1 && !val.starts_with('0'))?;
        }
    }
    for field in [batch, packages, marker] {
        check(
            (field == "-" || Path::new(field).is_absolute())
                && !field.contains(['\\', '\r', '\n', '\0']),
        )?;
    }
    let limit = timeout("SPEEDBACKUP_CGROUP_FREEZER_TIMEOUT_MS", 1000)?;
    let thaw = timeout("SPEEDBACKUP_CGROUP_FREEZER_WCHAN_THAW_TIMEOUT_MS", 700)?;
    let wchan = u8::from(!disabled(&config(
        "SPEEDBACKUP_CGROUP_FREEZER_WCHAN_CONFIRM",
    )));
    let corrective =
        if wchan == 0 || disabled(&config("SPEEDBACKUP_CGROUP_FREEZER_WCHAN_CORRECTIVE")) {
            0
        } else {
            config("SPEEDBACKUP_CGROUP_FREEZER_WCHAN_CORRECTIVE_MAX")
                .parse::<u32>()
                .unwrap_or(1)
                .min(2)
        };
    let verify = u8::from(matches!(
        config("SPEEDBACKUP_PROCESS_OBSERVER_STOP_STATUS_VERIFY").as_str(),
        "1" | "true" | "TRUE" | "yes" | "YES" | "on" | "ON"
    ));
    Ok(format!("user={user}\npackage={pkg}\nmode={mode}\nobserver={observer}\ncgroup={cgroup}\nnet={net}\npaused={paused}\nbatch={batch}\nbatchPackages={packages}\ntimeout={limit}\nthawTimeout={thaw}\nwchan={wchan}\nverify={verify}\ncorrective={corrective}\nmarker={marker}\n"))
}
fn confirmed(code: u8, raw: &str, user: &str, pkg: &str) -> bool {
    code == 0
        && operation_result(raw, "guard-lifecycle", "ok")
            .is_ok_and(|r| r[6] == "true" && r[7] == "true" && r[8] == user && r[9] == pkg)
}

fn rejected_all(raw: &str, user: &str) -> bool {
    operation_result(raw, "guard-lifecycle", "failed")
        .is_ok_and(|v| v[6] == "false" && v[7] == "false" && v[8] == user && v[9] == "-")
}

fn release(args: &[String]) -> Result<i32> {
    let [dir, socket, user, pidfile, dex, start_lock, watchdog, params @ ..] = args else {
        return Err(invalid());
    };
    release_guard(Release { dir, socket, user, pidfile, dex, start_lock, watchdog, scope: parse_scope(params)? })
}
pub(super) struct Release<'a> {
    pub dir: &'a str,
    pub socket: &'a str,
    pub user: &'a str,
    pub pidfile: &'a str,
    pub dex: &'a str,
    pub start_lock: &'a str,
    pub watchdog: &'a str,
    pub scope: Scope<'a>,
}
// The raw freezer reply contains sensitive fields. Publish only the validated
// package and the outcome of the transaction, independent of reply redaction.
pub(super) fn phase(level: log::Level, pkg: &str, phase: &'static str) {
    if log::log_enabled!(level) {
        if let Ok(stamp) = crate::speedscan::local_clock::stamp() {
            if let Some((_, time)) = stamp.split_once(' ') {
                log::log!(level, "[{time}] GUARD_PHASE package={pkg} phase={phase}");
            }
        }
    }
}

pub(super) fn release_guard(req: Release<'_>) -> Result<i32> {
    let Release { dir, socket, user, pidfile, dex, start_lock, watchdog, scope } = req;
    let body = encode(user, scope)?;
    if scope.cgroup != "0" && scope.pkg != "-" {
        phase(log::Level::Info, scope.pkg, "releasing");
    }
    let (code, raw) = match (root::Client { socket }).guard_release(dir, &body) {
        Ok(reply) => (
            reply.code,
            String::from_utf8(reply.body).map_err(std::io::Error::other)?,
        ),
        Err(125) => {
            // Only a demonstrably dead owner permits recovery outside the JVM.
            // Neither an absent PID file nor a transport timeout proves death.
            let lock = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags(
                    speedbackup_native_rs::O_NOFOLLOW_NATIVE | speedbackup_native_rs::O_NONBLOCK,
                )
                .open(start_lock)?;
            check(lock.metadata()?.is_file() && lock.try_lock().is_ok())?;
            // A supervisor may independently start the old owner's replacement.
            check(!Path::new(watchdog).try_exists()?)?;
            let saved = fs::read_to_string(pidfile)?;
            let pid = integer(saved.trim())?;
            check(
                pid > 1
                    && matches!(fs::metadata(format!("/proc/{pid}")),Err(e) if e.kind()==std::io::ErrorKind::NotFound),
            )?;
            check(!Path::new(socket).try_exists()? && fs::read_to_string(pidfile)? == saved)?;
            let input = Request::publish(Path::new(dir), &body)?;
            let path = input.0.to_str().ok_or_else(invalid)?;
            let mut cmd = std::process::Command::new("/system/bin/app_process");
            cmd.env("CLASSPATH", dex)
                .args(["/system/bin", "com.xayah.dex.GuardLifecycle", path]);
            let (status, raw) = super::super::super::super::applist_web::bounded_output_limit(
                &mut cmd,
                90,
                64 * 1024 * 1024,
            )?;
            (if status.success() { 0 } else { 1 }, raw)
        }
        _ => return Err(invalid()),
    };
    // All rows belong to the same reply. Sample the local clock once.
    let stamp = crate::speedscan::local_clock::stamp().unwrap_or_default();
    let time = stamp.split_once(' ').map_or("unknown", |(_, t)| t);
    let mismatch = raw.lines().any(|s| s == "GUARD_RELEASE_WCHAN_MISMATCH_RETAINED");
    let accepted = !mismatch && confirmed(code, &raw, user, scope.pkg);
    for line in raw.lines() {
        log::log!(crate::sblog::outcome(accepted), "[{time}] GUARD_LIFECYCLE {line}");
    }
    check(!mismatch)?;
    if accepted {
        return Ok(0);
    }
    // Recovery may consume the remaining journal only on a definitive
    // negative acknowledgement for this exact user and scope.
    if code == 1 && scope.mode == "all" && rejected_all(&raw, user) {
        return Ok(75);
    }
    Err(invalid())
}
pub(super) fn run(args: &[String]) -> i32 {
    match release(args) {
        Ok(rc) => rc,
        Err(e) => {
            eprintln!("guard lifecycle: {e}");
            74
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires isolated Android root daemon with an empty test run"]
    fn hot_guard_receipts() -> Result<()> {
        let root = std::env::var("SB_GUARD_FIXTURE").map_err(std::io::Error::other)?;
        check(
            Path::new(&root)
                .file_name()
                .is_some_and(|f| f.as_encoded_bytes().starts_with(b".run_sbevent")),
        )?;
        let socket = format!("{root}/.rd.sock");
        let args = [
            root.as_str(),
            socket.as_str(),
            "0",
            "",
            "",
            "",
            "",
            "app",
            "com.example.sbfixture",
            "0",
            "0",
            "0",
            "-",
            "-",
            "-",
            "-",
        ]
        .map(String::from);
        let mut times = vec![];
        for _ in 0..25 {
            let start = std::time::Instant::now();
            assert_eq!(release(&args)?, 0);
            times.push(start.elapsed());
        }
        times.sort();
        eprintln!(
            "guard lifecycle empty scope median={:?} max={:?}",
            times[12], times[24]
        );
        Ok(())
    }
    #[test]
    fn properties_are_not_injectable() -> Result<()> {
        let mut args =
            ["app", "com.test", "42", "43", "0", "15,16", "-", "-", "-"].map(String::from);
        let data = request("10", &args)?;
        assert!(data.contains("observer=42\ncgroup=43\nnet=0\npaused=15,16\n"));
        args[8] = "/path\nmode=all".into();
        assert!(request("10", &args).is_err());
        args[8] = "-".into();
        args[5] = "12,0".into();
        assert!(request("10", &args).is_err());
        Ok(())
    }
    #[test]
    fn recovery_requires_two_explicit_negative_flags() {
        let raw =
            "SBRESULT\t1\tguard-lifecycle\tfailed\t1\t-\t-\t-\t-\t-\t-\tfalse\tfalse\t10\t-\n";
        assert!(rejected_all(raw, "10"));
        assert!(!rejected_all(raw, "0"));
        assert!(!rejected_all(&raw.replacen("false", "true", 1), "10"));
        assert!(!rejected_all(&raw.replace("false\t10", "-\t10"), "10"));
        assert!(!rejected_all(raw.trim_end_matches("-\n"), "10"));
    }
    #[test]
    fn lifecycle_requires_exact_identity() {
        let raw =
            "SBRESULT\t1\tguard-lifecycle\tok\t0\t-\t-\t-\t-\t-\t-\ttrue\ttrue\t10\tcom.test\n";
        assert!(confirmed(0, raw, "10", "com.test"));
        assert!(!confirmed(0, raw, "0", "com.test"));
        assert!(!confirmed(0, raw, "10", "com.test2"));
        assert!(!confirmed(0, &raw.repeat(2), "10", "com.test"));
        assert!(!confirmed(1, raw, "10", "com.test"));
    }
}
