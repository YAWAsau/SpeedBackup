//! Refresh the active owner. Re-submit an exact event only after the
//! daemon explicitly reports that it rejected the target before mutation.
use super::*;

const NOT_READY: &str = "CGFREEZER_FREEZE_PKG_DONE ok=false reason=target_not_ready";
const ENTRY: &str = "CGFREEZER_FREEZE_PKG_ENTRY ";
const DONE: &str = "CGFREEZER_FREEZE_PKG_DONE ";

fn attr<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split_ascii_whitespace()
        .find_map(|s| s.split_once('=').filter(|p| p.0 == key).map(|p| p.1))
}

fn count(line: &str, key: &str) -> Option<usize> {
    attr(line, key)?.parse().ok()
}

#[derive(Debug, PartialEq, Eq)]
enum Status {
    Idle,
    Complete,
    Partial,
}

fn classify(done: &str, verified: usize) -> Status {
    if count(done, "failed") != Some(0)
        || count(done, "frozen") != Some(verified)
        || count(done, "checked") != Some(verified)
        || attr(done, "noRetry") == Some("true")
    {
        return Status::Partial;
    }
    if verified == 0
        && attr(done, "reason") == Some("no_alive_pid")
        && attr(done, "ok") == Some("false")
        && count(done, "scanned") == Some(0)
    {
        Status::Idle
    } else if verified > 0
        && attr(done, "ok") == Some("true")
        && count(done, "scanned").is_some_and(|n| n >= verified)
    {
        Status::Complete
    } else {
        Status::Partial
    }
}
fn mode(main: bool, v1: bool) -> &'static str {
    match (main, v1) {
        (true, true) => "observer-main-v1",
        (true, false) => "observer-main-v2",
        (false, true) => "observer-v1",
        (false, false) => "observer-v2",
    }
}

fn event(s: &Session, uid: i32, pid: i32) -> Out {
    let value = native(
        &format!(
            "SCOPE_OBSERVER_EVENT {} {} {uid} {} {pid} refresh",
            s.user, s.pkg, s.token
        ),
        3000,
    )?;
    match value.strip_prefix("CGFREEZER_SCOPE result=") {
        Some(v @ ("INVALIDATED" | "COVERED" | "TARGET" | "RESCAN")) => Ok(v.into()),
        _ => Err(invalid()),
    }
}
fn same_main(pid: i32, birth: i64, uid: i32, pkg: &str) -> bool {
    if proc_birth(pid) != birth {
        return false;
    }
    let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) else {
        return false;
    };
    let actual = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|line| line.split_ascii_whitespace().next()?.parse::<i32>().ok());
    actual == Some(uid)
        && fs::read(format!("/proc/{pid}/cmdline"))
            .is_ok_and(|v| v.split(|&b| b == 0).next() == Some(pkg.as_bytes()))
        && proc_birth(pid) == birth
}

// Only INVALIDATED may defer a pending logd start until argv rename.
// Only rc=16 rejects an already managed v1 group before any mutation.
// Never replay a partial transaction or a response with multiple rows.
fn managed_collision(raw: &str) -> Option<i32> {
    if raw.contains("noRetry=true") { return None; }
    let mut entries = raw.lines().filter(|l| l.starts_with(ENTRY));
    let row = entries.next()?;
    let mut ends = raw.lines().filter(|l| l.starts_with(DONE));
    let end = ends.next()?;
    if entries.next().is_some() || ends.next().is_some()
        || field(row, "ok") != "false" || field(row, "rc") != "16"
        || field(row, "reason") != "freeze_failed"
        || field(end, "reason") != "all_failed" || field(end, "checked") != "1"
        || field(end, "failed") != "1" || field(end, "frozen") != "0"
    { return None; }
    field(row, "pid").parse().ok()
}

#[test]
fn managed_collision_only_replays_single_refusal() {
    let row = "CGFREEZER_FREEZE_PKG_ENTRY ok=false pid=72 rc=16 reason=freeze_failed";
    let done = "CGFREEZER_FREEZE_PKG_DONE ok=false checked=1 failed=1 frozen=0 reason=all_failed";
    let raw = format!("{row}\n{done}");
    assert_eq!(managed_collision(&raw), Some(72));
    for bad in [format!("{row}\n{raw}"), format!("{raw} noRetry=true"), raw.replace("rc=16","rc=74"),
                raw.replace("frozen=0","frozen=1"), raw.replace("checked=1","checked=2")] {
        assert_eq!(managed_collision(&bad), None);
    }
}

// An observer hint only restarts read-only discovery. Require an exact,
// single refusal before mutation. Never resubmit the previous transaction.
fn child_refused(raw: &str, pid: i32) -> bool {
    if raw == NOT_READY { return true; }
    if raw.contains("noRetry=true") { return false; }
    let one = |prefix: &str| {
        let mut lines = raw.lines().filter(|l| l.starts_with(prefix));
        let line = lines.next()?;
        lines.next().is_none().then_some(line)
    };
    let (Some(leaf), Some(row), Some(end)) =
        (one("CGFREEZER_FREEZE_DONE "), one(ENTRY), one(DONE))
    else { return false; };
    let same = |l: &str| attr(l, "pid").and_then(|v| v.parse().ok()) == Some(pid);
    if !same(leaf) || !same(row) || [leaf, row, end].iter().any(|l| attr(l, "ok") != Some("false"))
        || attr(row, "reason") != Some("freeze_failed") || attr(end, "reason") != Some("all_failed")
        || count(end, "scanned") != Some(1) || count(end, "checked") != Some(1)
        || count(end, "failed") != Some(1) || count(end, "frozen") != Some(0)
    { return false; }
    match (attr(row, "rc"), attr(leaf, "reason")) {
        (Some("64"), Some("identity_required")) => true,
        (Some("4"), Some("identity_changed_before_journal" | "identity_changed_before_binder")) => true,
        // This exact failure is emitted only after the failed ioctl
        // and successful lease release. It is never a freeze receipt.
        (Some("4"), Some("binder_barrier_failed")) => attr(leaf, "binderErrno") == Some("22"),
        (Some("4"), Some("identity_mismatch")) => attr(leaf, "mutation") == Some("false"),
        (Some("4"), Some("shared_or_unverified_cgroup")) =>
            attr(leaf, "check") == Some("identity")
                && attr(leaf, "member").and_then(|v| v.parse().ok()) == Some(pid),
        _ => false,
    }
}

// A full observer scan may catch argv changing between journal creation
// and Binder. This refusal is emitted only after successful lease release.
// Request a fresh scan once, with all admission checks intact.
fn observer_rescan(raw: &str) -> bool {
    let Some(line) = raw.lines().find(|s| s.starts_with("CGFREEZER_FREEZE_DONE ")) else {
        return false;
    };
    attr(line, "reason") == Some("identity_changed_before_binder")
        && attr(line, "pid").and_then(|v| v.parse::<i32>().ok())
            .is_some_and(|pid| pid > 1 && child_refused(raw, pid))
}

// Keep failed rows attributable without copying argv, package names,
// paths or any untrusted free-form diagnostics into the observer log.
fn rejection_detail(raw: &str) -> String {
    let row = raw.lines().find(|l| l.starts_with(ENTRY) && field(l, "ok") == "false").unwrap_or("");
    let pid = field(row, "pid").parse::<i32>().ok().filter(|v| *v > 1);
    let leaf = raw.lines().find(|l| (l.starts_with("CGFREEZER_FREEZE_DONE ")
        || l.starts_with("CGFREEZER_FREEZE_V1_DONE "))
        && field(l, "ok") == "false" && pid.is_some() && field(l, "pid").parse::<i32>().ok() == pid)
        .unwrap_or("");
    let number = |s: &str, k: &str| field(s, k).parse::<i32>().map_or_else(|_| "-".into(), |v| v.to_string());
    fn code(value: &str) -> &str {
        if !value.is_empty() && value.len() <= 48
            && value.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        { value } else { "-" }
    }
    let successful = raw.lines().find(|l| l.starts_with(ENTRY) && field(l, "ok") == "true").unwrap_or("");
    let shape = match (field(successful, "backend"),field(successful, "inheritedManaged")) {
        ("v2", "true") => "inherited", ("v2", _) => "v2", ("v1", _) => "v1",
        ("unknown", _) => "unknown", _ => "none",
    };
    let prior = if field(row,"reason") == "missing_restore_path" {
        format!(" priorOwned={} priorRequest={} priorFrozen={} legacy={}",
            code(field(row,"priorOwned")),number(row,"priorRequest"),number(row,"priorFrozen"),code(field(row,"legacy")))
    } else { String::new() };
    let verify = if field(leaf, "reason") == "verify_failed" {
        format!(" before={} priorFrozen={} readback={} frozen={} eventOk={} barrierOk={}",
            number(leaf, "beforeFreeze"), number(leaf, "beforeFrozen"), number(leaf, "readback"),
            number(leaf, "frozen"), code(field(leaf, "eventOk")), code(field(leaf, "binderBarrierOk")))
    } else { String::new() };
    format!("pid={} rc={} entryReason={} leafReason={} check={} member={} binderErrno={} noRetry={} rowType={shape}{prior}{verify}",
        number(row, "pid"), number(row, "rc"), code(field(row, "reason")),
        code(field(leaf, "reason")), code(field(leaf, "check")), number(leaf, "member"),
        number(leaf, "binderErrno"), raw.contains("noRetry=true"))
}

// Only an unambiguous read-only rejection can defer to another full UID
// inventory. Neither all_failed by itself nor a pending name is coverage.
fn publication_refusal(s: &Session, raw: &str) -> Option<(i32, i64)> {
    let primary = match s.owner.as_str() {
        "restore_app_scope" => s.respawn,
        "backup_app_scope" => !s.respawn,
        _ => false,
    };
    if !primary || !s.active || !s.native_uid || s.opaque_stop || s.observer_failed
        || !(s.v1 && !s.v2 && s.owner == "backup_app_scope" && s.guard && s.submitted && !s.bound_parent
            || !s.v1 && (s.v2 || (s.bound_parent && s.owner == "backup_app_scope"
            && s.guard && s.submitted && !s.entries.is_empty()
            && s.entries.iter().all(|r| !r.legacy() && r.path.ends_with("/cgroup.freeze")))))
        || s.token <= 0 || s.observed_uid / 100000 != s.user
        || !(10000..=19999).contains(&(s.observed_uid % 100000))
        || raw.contains("noRetry=") || raw.contains("mutation=true")
    { return None; }
    let mut lines = raw.lines();
    let begin = lines.next()?;
    let first = lines.next()?;
    let (leaf, row) = if first.starts_with("CGFREEZER_FREEZE_DONE ") {
        (Some(first), lines.next()?)
    } else { (None, first) };
    let end = lines.next()?;
    let pid = attr(row, "pid")?.parse::<i32>().ok()?;
    let birth = attr(row, "startTime")?.parse::<i64>().ok()?;
    let name = attr(row, "process")?;
    if name != s.pkg && !name.strip_prefix(&s.pkg).and_then(|n| n.strip_prefix(':'))
        .is_some_and(|v| !v.is_empty() && !v.contains(':')) { return None; }
    let valid = |l: &str| {
        let mut seen = BTreeSet::new();
        l.split_ascii_whitespace().skip(1).all(|f| f.split_once('=').is_some_and(|(k, _)| seen.insert(k)))
    };
    if lines.next().is_some() || !raw.lines().all(valid)
        || !begin.starts_with("CGFREEZER_FREEZE_PKG_BEGIN ") || !row.starts_with(ENTRY)
        || !end.starts_with(DONE) || pid <= 1 || birth <= 0
        || [begin, row, end].iter().any(|l| field(l, "package") != s.pkg
            || field(l, "user").parse::<i32>().ok() != Some(s.user))
        || field(begin, "ok") != "true" || field(begin, "scanned") != "1"
        || field(begin, "pids") != format!("{pid}:{}:{name}", s.observed_uid)
        || field(row, "ok") != "false"
        || field(row, "uid").parse::<i32>().ok() != Some(s.observed_uid)
        || field(end, "ok") != "false" || field(end, "reason") != "all_failed"
        || field(end, "scanned") != "1" || field(end, "checked") != "1"
        || field(end, "failed") != "1" || field(end, "frozen") != "0"
        || field(end, "alreadyFrozen") != "0"
    { return None; }
    if s.v1 {
        let line = leaf?;
        // The first gate may see the same placeholder before any
        // controller was opened. The later gate must prove rollback.
        let before_controller = field(line, "reason") == "identity_required"
            && field(line, "placeholder") == "true" && field(row, "rc") == "64"
            && attr(line, "v1PreAttach").is_none() && attr(line, "emptyReleased").is_none();
        let before_attach = field(line, "v1PreAttach") == "true" && field(line, "emptyReleased") == "true"
            && field(line, "reason") == "identity_mismatch"
            && field(line, "uid").parse::<i32>().ok() == Some(s.observed_uid);
        if !before_controller && !before_attach { return None; }
    } else if leaf.is_some_and(|l| attr(l, "v1PreAttach").is_some()) { return None; }
    let refused = if let Some(leaf) = leaf {
        field(leaf, "firstAttempt") == "true" && field(leaf, "mutation") == "false"
            && attr(leaf, "uid").is_none_or(|u| u.parse::<i32>().ok() == Some(s.observed_uid))
            && match field(leaf, "reason") {
                "identity_changed_before_binder" => field(leaf, "intentReleased") == "true",
                "identity_required" | "identity_changed_before_journal"
                    | "identity_mismatch" | "shared_or_unverified_cgroup" => true,
                _ => false,
            }
            && (field(leaf, "reason") != "shared_or_unverified_cgroup" || field(leaf, "members") == "1")
            && child_refused(raw, pid)
    } else {
        field(row, "reason") == "identity_unverified" && field(row, "specialization") == "true"
            && field(row, "mutation") == "false" && attr(row, "rc").is_none()
    };
    refused.then_some((pid, birth))
}

#[allow(clippy::too_many_arguments)]
fn request(
    s: &Session,
    timeout: i32,
    pid: i32,
    exact: bool,
    birth: i64,
    owner: Option<RenameOwner>,
    logd_start: bool,
    inventory: bool,
) -> io::Result<Option<String>> {
    let base = format!("FREEZE_PKG_REFRESH {} {} {timeout}", s.pkg, s.user);
    let scan = || -> io::Result<String> {
        let raw = native(&base, 30000)?;
        if !inventory && !exact && s.respawn && s.owner == "restore_app_scope" && s.v2 && !s.v1
            && s.observed_uid >= 10000 && observer_rescan(&raw)
        {
            return native(&base, 30000);
        }
        Ok(raw)
    };
    let birth = if exact {
        birth
    } else if pid > 1 {
        proc_birth(pid)
    } else {
        -1
    };
    if pid <= 1 || birth <= 0 {
        return if exact {
            Err(invalid())
        } else {
            scan().map(Some)
        };
    }
    let target = format!("{base} {pid} {birth} {}", s.token);
    let main = owner.is_some_and(|hint| hint.main_only);
    let command = if exact {
        format!("{target} {}", mode(main, s.v1))
    } else {
        target.clone()
    };
    let mut raw = native(&command, 30000)?;
    if exact && owner.is_some_and(|hint| !hint.main_only && hint.token == s.token)
        && s.respawn && s.owner == "restore_app_scope" && s.v2 && !s.v1
        && s.observed_uid >= 10000 && child_refused(&raw, pid)
    {
        s.events.rearm_child(pid, birth, s.observed_uid);
    }
    if raw == NOT_READY {
        if exact {
            let uid = s.entries.first().map_or(s.observed_uid, |entry| entry.uid);
            if uid < 0 || uid != s.observed_uid {
                return Err(invalid());
            }
            if !same_main(pid, birth, uid, &s.pkg) {
                return Err(invalid());
            }
            raw = if main && s.v1 {
                native(&format!("{target} observer-reconcile-v1"), 30000)?
            } else if matches!(event(s, uid, pid)?.as_str(), "TARGET" | "RESCAN") {
                native(&command, 30000)?
            } else {
                return Err(invalid());
            };
            if raw == NOT_READY {
                return Err(invalid());
            }
        } else {
            if logd_start && (s.v1 || s.v2) {
                if let Some(first) = s.entries.first() {
                    if event(s, first.uid, pid)? == "INVALIDATED" {
                        return Ok(None);
                    }
                }
            }
            raw = scan()?;
        }
    }
    Ok(Some(raw))
}

fn key(e: &Entry) -> (i32, i32, i64, &str) {
    (e.pid, e.uid, e.birth, &e.path)
}

fn verified_row(s: &Session, line: &str) -> io::Result<Entry> {
    let pid: i32 = field(line, "pid").parse().map_err(|_| invalid())?;
    let uid: i32 = field(line, "uid").parse().map_err(|_| invalid())?;
    let birth: i64 = field(line, "startTime").parse().map_err(|_| invalid())?;
    let path = field(line, "path");
    let process = field(line, "process");
    if pid <= 1
        || uid < 10000
        || uid / 100000 != s.user
        || birth <= 0
        || field(line, "user").parse::<i32>().ok() != Some(s.user)
        || field(line, "package") != s.pkg
        || !path.starts_with('/')
        || process.is_empty()
        || field(line, "rc") != "0"
    {
        return Err(invalid());
    }
    if process != s.pkg
        && !process
            .strip_prefix(s.pkg.as_str())
            .is_some_and(|v| v.starts_with(':'))
        && journal(&format!("PACKAGE {pid} {uid} {} {process}", s.pkg), &[])? != "true"
    {
        return Err(invalid());
    }
    let before = field(line, "beforeFreeze") == "1";
    let frozen = before || field(line, "beforeFrozen") == "1";
    Ok(Entry {
        token: s.token,
        user: s.user,
        pkg: s.pkg.clone(),
        started: s.started,
        owner: s.owner.clone(),
        pid,
        uid,
        birth,
        path: path.into(),
        process: process.into(),
        original: if before { "1" } else { "0" }.into(),
        frozen: if frozen { "1" } else { "0" }.into(),
        ..Entry::default()
    })
}

fn inherited(s: &Session, e: &Entry, line: &str) -> io::Result<bool> {
    if !s.primary()
        || field(line, "mutation") != "false"
        || field(line, "beforeFreeze") != "0"
        || field(line, "beforeFrozen") != "1"
        || field(line, "scopeToken").parse::<i32>().ok() != Some(s.token)
        || !field(line, "parent").starts_with('/')
        || field(line, "backend") != "v2"
        || !e.path.ends_with("/cgroup.freeze")
        || field(line, "existingManaged") == "true"
    {
        return Err(invalid());
    }
    let op = format!(
        "INHERITED\n{}\t{}\t{}\t{}\t{}\t{}\t{}",
        e.pid,
        e.uid,
        e.birth,
        s.pkg,
        e.path,
        field(line, "parent"),
        e.process
    );
    match journal(&op, &[])?.as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(invalid()),
    }
}

// Already-managed v1 leaves never replace their original restore path.
fn observe(s: &mut Session, line: &str, raw: &str, changes: &mut Vec<Entry>,
    turnover: &mut BTreeMap<i32, i64>) -> io::Result<i32> {
    let mut e = verified_row(s, line)?;
    let pid = e.pid;
    if field(line, "inheritedManaged") == "true" {
        if !inherited(s, &e, line)? {
            // Never accept this row or modify the lease. A complete frame
            // may only request a fresh inventory after confirmed departure.
            turnover.insert(pid, e.birth);
            return Ok(pid);
        }
        for old in &mut s.entries {
            if key(old) == key(&e) && old.original == "1" {
                old.saw_thaw = true
            }
        }
        return Ok(pid);
    }
    if field(line, "existingManaged") == "true" {
        if field(line, "mutation") != "false"
            || !e
                .path
                .ends_with(&format!("/speedbackup_frozen_{pid}/cgroup.procs"))
        {
            return Err(invalid());
        }
        let old = s
            .entries
            .iter_mut()
            .find(|old| {
                old.pid == pid
                    && old.uid == e.uid
                    && old.birth == e.birth
                    && old.path.ends_with("/cgroup.procs")
                    && old.process == e.process
            })
            .ok_or_else(invalid)?;
        old.managed = e.path;
        return Ok(pid);
    }
    if e.path.ends_with("/cgroup.procs") {
        e.managed = managed_path(raw, pid);
    }
    if let Some(old) = s.entries.iter().find(|old| key(old) == key(&e)) {
        if old.original == e.original || e.original != "0" {
            return Ok(pid);
        }
        // A transferred journal may predate the active recipient.
        e.started = old.started;
    }
    changes.push(e);
    Ok(pid)
}

fn restore_annotations(s: &Session, changes: &[Entry], receipt: &str) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for line in receipt.lines() {
        let mut e = Entry::decode(line)?;
        if e.token != s.token
            || e.user != s.user
            || e.pkg != s.pkg
            || e.owner != s.owner
            || entries.iter().any(|v| key(v) == key(&e))
        {
            return Err(invalid());
        }
        if let Some(old) = s.entries.iter().chain(changes).find(|v| key(v) == key(&e)) {
            e.managed = old.managed.clone();
            e.saw_thaw = old.saw_thaw || old.original == "1" && e.original == "0";
            e.kept = old.kept;
        }
        entries.push(e);
    }
    Ok(entries)
}
fn commit(s: &mut Session, changes: &[Entry], out: &mut String) -> io::Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    let receipt = journal(&format!("REFRESH {}", s.token), changes)?;
    let entries = restore_annotations(s, changes, &receipt)?;
    for prior in s.entries.iter().chain(changes) {
        let row = entries
            .iter()
            .find(|v| key(v) == key(prior))
            .ok_or_else(invalid)?;
        if prior.process != row.process
            || prior.started != row.started
            || (prior.original == "0"
                && prior.frozen == "0"
                && row.original != "0"
                && prior.path.ends_with("/cgroup.freeze"))
        {
            return Err(invalid());
        }
    }
    for entry in &entries {
        if entry.saw_thaw
            && s.entries
                .iter()
                .any(|v| key(v) == key(entry) && v.original == "1" && entry.original == "0")
        {
            let _ = writeln!(
                out,
                "CGROUP_REFRESH_THAW_OBSERVED pid={} release=0",
                entry.pid
            );
        }
    }
    s.entries = entries;
    v1_watch::arm(s);
    Ok(())
}

// A failed publish may already have committed. Read back first. Never
// roll back a shared leaf, replay REFRESH, or discard the durable journal.
fn recover(s: &mut Session, changes: &[Entry], timeout: i32, out: &mut String) -> io::Result<()> {
    let saved = journal(&format!("READ {}", s.token), &[])?;
    let durable = restore_annotations(s, changes, &saved)?;
    if s.entries
        .iter()
        .any(|e| !durable.iter().any(|d| key(e) == key(d)))
    {
        return Err(invalid());
    }
    let mut rollback = Session::default();
    for e in changes {
        if !durable.iter().any(|d| key(e) == key(d)) {
            rollback.entries.push(e.clone());
        }
    }
    s.entries = durable;
    if !rollback.entries.is_empty() {
        if !matches!(
            release::thaw(
                &mut rollback,
                timeout,
                out,
                "CGROUP_FREEZE_REFRESH_ROLLBACK"
            ),
            Ok((_, _, 0, _))
        ) {
            // Retain every unresolved birth in the coordinator and on disk.
            s.entries.extend(rollback.entries.iter().cloned());
            journal(&format!("ADD {}", s.token), &rollback.entries)?;
            return Err(invalid());
        }
    }
    Ok(())
}

struct Observations<'a> {
    done: &'a str,
    status: Status,
    changes: Vec<Entry>,
    alive: BTreeSet<i32>,
    turnover: BTreeMap<i32, i64>,
    rejected: Option<(bool, io::ErrorKind, i32)>,
}
fn parse<'a>(s: &mut Session, raw: &'a str) -> Observations<'a> {
    let mut done = "";
    let mut alive = BTreeSet::new();
    let mut changes = Vec::new();
    let mut turnover = BTreeMap::new();
    let mut rejected = None;
    let mut valid = !raw.contains("noRetry=true");
    for line in raw.lines() {
        if line.starts_with(DONE) {
            valid &= done.is_empty()
                && field(line, "package") == s.pkg
                && field(line, "user").parse::<i32>().ok() == Some(s.user);
            done = line;
        } else if line.starts_with(ENTRY) {
            valid &= done.is_empty() && field(line, "ok") == "true";
            if field(line, "ok") == "true" {
                match observe(s, line, raw, &mut changes, &mut turnover) {
                    Ok(pid) => valid &= alive.insert(pid),
                    Err(e) => {
                        rejected = Some((field(line, "inheritedManaged") == "true", e.kind(), e.raw_os_error().unwrap_or(0)));
                        valid = false;
                    }
                }
            }
        }
    }
    // Partial responses still contain real mutations and must be committed.
    let status = if valid {
        classify(done, alive.len())
    } else {
        Status::Partial
    };
    alive.retain(|pid| !turnover.contains_key(pid));
    if status != Status::Complete {
        turnover.clear();
    }
    Observations {
        done,
        status: if turnover.is_empty() { status } else { Status::Partial },
        changes,
        alive,
        turnover,
        rejected,
    }
}

fn failure(reason: &str) -> String {
    format!(
        "CGROUP_FREEZE_PRIMARY_REFRESH_DONE ok=false reason={reason}\n{}",
        result("cgroup-refresh", false, -1, [-1; 5], None, None)
    )
}

#[derive(Clone, Copy)]
pub(super) struct RenameOwner {
    pub(super) token: i32,
    pub(super) main_only: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    state: &mut State,
    user: i32,
    pkg: &str,
    reason: &str,
    timeout: i32,
    pid: i32,
    exact: bool,
    birth: i64,
    owner: Option<RenameOwner>,
) -> Out {
    execute(state, user, pkg, reason, timeout, pid, exact, birth, owner, None)
}

// This receipt never comes from a string supplied by a callback. Only a
// completed, committed, single-session scan can publish its member set.
#[derive(Default)]
pub(super) struct Proof {
    pub(super) members: Option<BTreeMap<i32, i64>>,
    pub(super) turnover: BTreeMap<i32, i64>,
    pub(super) publication: Option<(i32, i64)>,
}

pub(super) fn full(state: &mut State, user: i32, pkg: &str, reason: &str, proof: &mut Proof) -> Out {
    *proof = Proof::default();
    execute(state, user, pkg, reason, 1000, -1, false, -1, None, Some(proof))
}

fn execute(
    state: &mut State, user: i32, pkg: &str, reason: &str, timeout: i32,
    pid: i32, exact: bool, birth: i64, owner: Option<RenameOwner>, mut proof: Option<&mut Proof>,
) -> Out {
    if user < 0 || !valid_pkg(pkg) {
        return Ok(failure("bad_args"));
    }
    if audio(user, pkg).unwrap_or(true) {
        return Ok(failure("audio_playback_guard"));
    }
    let start = Instant::now();
    let timeout = if (100..=5000).contains(&timeout) {
        timeout
    } else {
        1000
    };
    let tokens = state.active(user, pkg, -1);
    if owner.is_some_and(|hint| !exact || tokens.as_slice() != [hint.token])
        || exact && (pid <= 1 || birth <= 0 || tokens.len() != 1)
    {
        return Ok(failure("invalid_owner"));
    }
    let mut out = String::new();
    if !exact {
        let _=writeln!(out,"CGROUP_FREEZE_PRIMARY_REFRESH_BEGIN user={user} package={pkg} reason={} timeoutMs={timeout}",safe_word(reason));
    }
    if tokens.is_empty() {
        let _=writeln!(out,"CGROUP_FREEZE_PRIMARY_REFRESH_DONE ok=true reason=no_primary_session refreshed=0 added=0 elapsedMs={}",start.elapsed().as_millis());
        out.push_str(&result("cgroup-refresh", true, -1, [-1; 5], None, None));
        return Ok(out);
    }
    let (mut refreshed, mut added, mut skipped, mut failed) = (0i32, 0usize, 0usize, 0i32);
    let mut alive = BTreeSet::new();
    let mut births = BTreeMap::new();
    let mut turnover = BTreeMap::new();
    let mut queued = false;
    let inventory = proof.is_some() && !state.poisoned && tokens.len() == 1 && !exact && pid == -1;
    for &token in &tokens {
        let s = state.sessions.get_mut(&token).ok_or_else(invalid)?;
        let target = if tokens.len() == 1 && s.native_uid && s.leaf_events() {
            pid
        } else {
            -1
        };
        let ask = |s: &Session| request(
            s,
            timeout,
            target,
            exact,
            birth,
            owner,
            reason.ends_with("native-logd-am_proc_start"),
            inventory,
        );
        let mut raw = match ask(s) {
            Ok(Some(raw)) => raw,
            Ok(None) => {
                queued = true;
                skipped += 1;
                let _ = writeln!(out, "CGROUP_LEAF_START_PENDING pid={pid}");
                continue;
            }
            Err(e) => {
                failed += 1;
                let _ = writeln!(
                    out,
                    "CGROUP_FREEZE_PRIMARY_REFRESH_NATIVE_PACKAGE_ERROR token={token} error={:?}",
                    e.kind()
                );
                continue;
            }
        };
        if s.v1_watch.is_some() && managed_collision(&raw).is_some_and(|p| v1_watch::reconcile(s, p)) {
            // A repaired control is not a receipt. Require a fresh native
            // scan with the original owner and birth and parse it normally.
            if let Ok(Some(rechecked)) = ask(s) {
                raw = rechecked;
            }
        }
        // An explicit refusal before journal/Binder mutation is not a
        // partial transaction. Never reissue a command for that callback.
        // Let the UID loop wait without the state lock, then start afresh.
        if inventory && raw.contains("reason=all_failed") {
            if let Some((p, b)) = publication_refusal(s, &raw) {
                // Run-wide markers still gate writes. A read-only retry belongs
                // to this live session alone; inventory already excludes poison.
                require(!s.observer_failed)?;
                proof.as_deref_mut().ok_or_else(invalid)?.publication = Some((p, b));
                let _ = writeln!(out, "CGROUP_FREEZE_PRIMARY_INVENTORY_PENDING token={token} reason=pre_mutation_refusal pid={p}");
                return Ok(out);
            }
        }
        let rows = parse(s, &raw);
        if proof.is_some() && rows.status == Status::Complete {
            // Preserve the exact births from verified entries across commit.
            // A new occupant of the same numeric PID needs its own receipt.
            for row in raw.lines().filter(|row| row.starts_with(ENTRY)) {
                if let (Ok(p), Ok(b)) = (int::<i32>(field(row,"pid")), int::<i64>(field(row,"startTime"))) {
                    births.insert(p, b);
                }
            }
        }
        let scanned = field(rows.done, "scanned");
        match rows.status {
            Status::Idle => skipped += 1,
            Status::Complete => (),
            // Full transaction completed; a non-mutating inherited row
            // changed during verification. Only the observer can wait for
            // confirmed exit outside this lock. There is no usable receipt.
            Status::Partial if proof.is_some() && tokens.len() == 1 && !rows.turnover.is_empty() => {
                let _ = writeln!(out, "CGROUP_FREEZE_PRIMARY_INVENTORY_PENDING token={token} reason=unverified_inherited count={}", rows.turnover.len());
            }
            Status::Partial => {
                failed += 1;
                let (inherited, kind, errno) = rows.rejected.unwrap_or((false, io::ErrorKind::Other, 0));
                let _=writeln!(out,"CGROUP_FREEZE_PRIMARY_REFRESH_RECEIPT verified={} reject={} inherited={inherited} kind={kind:?} errno={errno} scanned={scanned} checked={} frozen={} failed={} nativeReason={} {}",rows.alive.len(),rows.rejected.is_some(),field(rows.done,"checked"),field(rows.done,"frozen"),field(rows.done,"failed"),sanitize(field(rows.done,"reason")),rejection_detail(&raw));
            }
        }
        turnover.extend(rows.turnover);
        refreshed += rows.alive.len() as i32;
        alive.extend(rows.alive);
        let before = s.entries.len();
        if commit(s, &rows.changes, &mut out).is_err() {
            failed += 1;
            let _ = writeln!(
                out,
                "CGROUP_FREEZE_STATE_WRITE_FAILED token={token} stateRetained=true"
            );
            if recover(s, &rows.changes, timeout, &mut out).is_err() {
                out.push_str("CGROUP_FREEZE_REFRESH_ROLLBACK_FAILED stateRetained=true\n");
            }
            state.poison(user, pkg, "refresh_commit_uncertain");
            break;
        }
        let delta = s.entries.len().saturating_sub(before);
        added += delta;
        let _=writeln!(out,"CGROUP_FREEZE_PRIMARY_REFRESH_SESSION token={token} user={user} package={pkg} owner={} alive={scanned} entries={} delta={delta}",s.owner,s.entries.len());
    }
    if failed == 0 && !turnover.is_empty() && !state.poisoned && !queued {
        if let Some(pending) = proof {
            // RPC errors, malformed replies and uncertain mutations never
            // populate this map. The pending pass has no member proof.
            pending.turnover = turnover;
            return Ok(out);
        }
        return Err(invalid());
    }
    let ok = failed == 0;
    let idle = ok && skipped > 0 && refreshed == 0;
    if let Some(proof) = proof {
        if ok && tokens.len() == 1 && !state.poisoned
            && ((skipped == 1 && idle) || (skipped == 0 && refreshed > 0))
            && !queued && births.keys().eq(alive.iter())
        {
            proof.members = Some(births);
        }
    }
    let (why, outcome) = if idle {
        ("no_alive_pid", "skipped")
    } else if ok {
        ("ok", "ok")
    } else {
        ("partial_or_no_refresh", "failed")
    };
    let _=writeln!(out,"CGROUP_FREEZE_PRIMARY_REFRESH_DONE ok={ok} reason={why} outcome={outcome} skipped={skipped} sessions={} alive={} refreshed={refreshed} added={added} failed={failed} elapsedMs={}",tokens.len(),alive.len(),start.elapsed().as_millis());
    if idle {
        out.push_str("SBRESULT\t1\tcgroup-refresh\tskipped\t0\t-\t-\t0\t0\t0\t-\t-\t-\t-\t-\n");
    } else {
        out.push_str(&result(
            "cgroup-refresh",
            ok,
            -1,
            [-1, refreshed, 0, failed, -1],
            None,
            None,
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    const ROW:&str="CGFREEZER_FREEZE_PKG_ENTRY ok=true package=a.b user=0 pid=32 uid=10088 process=a.b backend=v2 path=/sys/fs/cgroup/uid_10088/pid_32/cgroup.freeze beforeFreeze=0 beforeFrozen=0 startTime=234 rc=0";
    const FINISH:&str="CGFREEZER_FREEZE_PKG_DONE ok=true package=a.b user=0 scanned=1 checked=1 frozen=1 failed=0 reason=ok";
    #[test]
    fn rearm_only_before_mutation() {
        let raw = "CGFREEZER_FREEZE_DONE ok=false pid=32 reason=identity_changed_before_journal\nCGFREEZER_FREEZE_PKG_ENTRY ok=false pid=32 rc=4 reason=freeze_failed\nCGFREEZER_FREEZE_PKG_DONE ok=false scanned=1 checked=1 frozen=0 failed=1 reason=all_failed";
        assert!(child_refused(NOT_READY, 32));
        assert!(child_refused(raw, 32));
        assert!(!child_refused(raw, 33));
        let released = raw.replace("identity_changed_before_journal", "identity_changed_before_binder");
        assert!(observer_rescan(&released));
        assert!(!observer_rescan(&format!("{released} noRetry=true")));
        assert!(!observer_rescan(&released.replace("rc=4", "rc=74")));
        assert!(!observer_rescan(raw));
        let refused = raw.replace("identity_changed_before_journal", "binder_barrier_failed binderErrno=22");
        assert!(child_refused(&refused, 32));
        assert!(!child_refused(&refused.replace("=22", "=11"), 32));
        for bad in [raw.replace("rc=4", "rc=74"), format!("{raw} noRetry=true"),
            raw.replace("frozen=0", "frozen=1"), format!("{raw}\n{raw}"),
            raw.replace("identity_changed_before_journal", "binder_barrier_failed"),
            raw.replace("identity_changed_before_journal", "lease_not_durable")]
        { assert!(!child_refused(&bad, 32)); }
    }
    fn owner() -> Session {
        Session {
            user: 0,
            pkg: "a.b".into(),
            token: 12,
            started: 78,
            owner: "backup_app_scope".into(),
            ..Session::default()
        }
    }
    #[test]
    fn failed_v1_receipt_retains_only_matching_diagnostic() {
        let raw = "CGFREEZER_FREEZE_V1_DONE ok=false pid=31 reason=other\nCGFREEZER_FREEZE_V1_DONE ok=false pid=32 reason=pre_attach_rejected check=release_unconfirmed path=/private\nCGFREEZER_FREEZE_PKG_ENTRY ok=false pid=32 rc=4 reason=freeze_failed";
        let msg = rejection_detail(raw);
        assert!(msg.contains("leafReason=pre_attach_rejected check=release_unconfirmed"));
        assert!(!msg.contains("private") && !msg.contains("other"));
        let verify = rejection_detail(&raw.replace("pre_attach_rejected check=release_unconfirmed",
            "verify_failed check=identity eventOk=true readback=1 frozen=1 binderBarrierOk=true"));
        assert!(verify.contains("check=identity"));
        assert!(verify.contains("readback=1 frozen=1 eventOk=true barrierOk=true"));
    }
    #[test]
    fn failed_receipt_never_logs_argv_or_unrelated_members() {
        let raw = "CGFREEZER_FREEZE_DONE ok=false pid=31 reason=identity_mismatch check=other\nCGFREEZER_FREEZE_DONE ok=false pid=32 reason=binder_barrier_failed binderErrno=22 cmdline=secret path=/data/private\nCGFREEZER_FREEZE_PKG_ENTRY ok=false pid=32 rc=4 reason=freeze_failed process=secret\nCGFREEZER_FREEZE_PKG_DONE noRetry=true";
        assert_eq!(rejection_detail(raw), "pid=32 rc=4 entryReason=freeze_failed leafReason=binder_barrier_failed check=- member=- binderErrno=22 noRetry=true rowType=none");
        let bad = rejection_detail(&raw.replace("binder_barrier_failed", "/private/value"));
        assert!(bad.contains("leafReason=-"));
        assert!(!bad.contains("private"));
    }
    #[test]
    fn observer_event_publication_retry_requires_exclusive_pre_mutation_proof() {
        let s = Session { owner: "restore_app_scope".into(), observed_uid: 10088,
            active: true, native_uid: true, respawn: true, v2: true, ..owner() };
        let begin = "CGFREEZER_FREEZE_PKG_BEGIN ok=true package=a.b user=0 scanned=1 pids=32:10088:a.b";
        let leaf = "CGFREEZER_FREEZE_DONE ok=false pid=32 reason=identity_changed_before_journal mutation=false firstAttempt=true";
        let row = "CGFREEZER_FREEZE_PKG_ENTRY ok=false package=a.b user=0 pid=32 uid=10088 process=a.b rc=4 reason=freeze_failed startTime=234";
        let end = "CGFREEZER_FREEZE_PKG_DONE ok=false package=a.b user=0 scanned=1 checked=1 frozen=0 alreadyFrozen=0 failed=1 reason=all_failed";
        let raw = format!("{begin}\n{leaf}\n{row}\n{end}");
        assert_eq!(publication_refusal(&s, &raw), Some((32, 234)));
        let backup = Session { owner: "backup_app_scope".into(), respawn: false, ..s.clone() };
        let legacy = Session { v1: true, v2: false, guard: true, submitted: true, ..backup.clone() };
        let guarded = raw.replace("identity_changed_before_journal",
            "identity_mismatch uid=10088 v1PreAttach=true emptyReleased=true");
        assert_eq!(publication_refusal(&legacy, &guarded), Some((32,234)));
        assert!(publication_refusal(&backup, &guarded).is_none());
        assert!(publication_refusal(&legacy, &raw).is_none());
        let early = raw.replace("identity_changed_before_journal","identity_required placeholder=true")
            .replace("rc=4","rc=64");
        assert_eq!(publication_refusal(&legacy, &early), Some((32,234)));
        let failed = Session { observer_failed: true, ..legacy.clone() };
        assert!(publication_refusal(&failed, &early).is_none());
        assert!(publication_refusal(&failed, &guarded).is_none());
        for bad in [early.replace("placeholder=true","placeholder=false"), early.replace("rc=64","rc=4"),
            early.replace("mutation=false","mutation=true"),early.replace("firstAttempt=true","firstAttempt=false"),
            early.replace("checked=1","checked=2"), early.replace("pid=32","pid=33")] {
            assert!(publication_refusal(&legacy, &bad).is_none());
        }
        for bad in [guarded.replace("emptyReleased=true","emptyReleased=false"),
            guarded.replace("rc=4","rc=13"),guarded.replace("frozen=0","frozen=1"),
            guarded.replace("rc=4","rc=15"),
            guarded.replace("mutation=false","mutation=true")] {
            assert!(publication_refusal(&legacy, &bad).is_none());
        }
        // A v1 verify failure follows a possible move. A v2 pre-write
        // failure may already have issued Binder. Neither is a clean refusal.
        let moved = raw.replace(leaf,
            "CGFREEZER_FREEZE_DONE ok=false backend=v1 pid=32 uid=10088 reason=v1_verify_failed")
            .replace("rc=4", "rc=15");
        let binder = raw.replace(leaf,
            "CGFREEZER_FREEZE_DONE ok=false pid=32 reason=specialization_before_write");
        for dirty in [&moved, &binder, &binder.replace("rc=4", "rc=74")] {
            assert!(!child_refused(dirty, 32));
            assert!(!observer_rescan(dirty));
            for session in [&legacy, &backup, &s] {
                assert!(publication_refusal(session, dirty).is_none());
            }
        }
        let mut parent = Session { v2: false, guard: true, submitted: true, ..backup.clone() };
        parent.bound_observer("exclusive-backup", "PARENT");
        let refused = raw.replace("identity_changed_before_journal", "identity_required").replace("rc=4", "rc=64");
        parent.entries = vec![Entry { path: "/sys/fs/cgroup/uid_10088/pid_19/cgroup.freeze".into(), ..Default::default() }];
        assert_eq!(publication_refusal(&parent, &refused), Some((32,234)));
        assert!(publication_refusal(&parent, &binder).is_none());
        assert!(publication_refusal(&parent, &format!("{refused}\n{binder}")).is_none());
        assert!(publication_refusal(&parent, &refused.replace("mutation=false","mutation=true")).is_none());
        assert!(publication_refusal(&Session { v1: true, ..parent.clone() }, &refused).is_none());
        assert!(publication_refusal(&Session { observer_failed: true, ..parent.clone() }, &refused).is_none());
        parent.bound_observer("exclusive-backup", "LEAF");
        assert!(publication_refusal(&parent, &refused).is_none());
        let before = raw.replace("identity_changed_before_journal", "identity_changed_before_binder");
        let released = before.replace("firstAttempt=true", "firstAttempt=true intentReleased=true");
        for session in [&backup, &s] {
            assert_eq!(publication_refusal(session, &released), Some((32, 234)));
            for bad in [&before, &released.replace("intentReleased=true", "intentReleased=false"),
                &released.replace("mutation=false", "mutation=true"),
                &released.replace("rc=4", "rc=74"), &format!("{released} noRetry=true")] {
                assert!(publication_refusal(session, bad).is_none());
            }
        }
        assert!(publication_refusal(&Session { native_uid: false, ..backup.clone() }, &released).is_none());
        assert!(publication_refusal(&Session { opaque_stop: true, ..backup.clone() }, &released).is_none());
        assert!(publication_refusal(&Session { owner: "other".into(), ..backup }, &released).is_none());
        let child = raw.replace("10088:a.b", "10088:a.b:MSF").replace("process=a.b", "process=a.b:MSF");
        assert_eq!(publication_refusal(&s, &child), Some((32, 234)));
        assert!(publication_refusal(&s, &child.replace("10088", "10089")).is_none());
        for bad in [":", ":a:b", "_foreign"] {
            assert!(publication_refusal(&s, &child.replace(":MSF", bad)).is_none());
        }
        let identity = format!("{begin}\nCGFREEZER_FREEZE_PKG_ENTRY ok=false pid=32 reason=identity_unverified package=a.b user=0 uid=10088 process=a.b startTime=234 mutation=false specialization=true\n{end}");
        assert_eq!(publication_refusal(&s, &identity), Some((32, 234)));
        let member = raw.replace("identity_changed_before_journal", "shared_or_unverified_cgroup check=identity member=32 members=1");
        assert_eq!(publication_refusal(&s, &member), Some((32, 234)));
        for bad in [format!("{raw} noRetry=true"), format!("{raw}\n{leaf}"), format!("{raw}\n{raw}"),
            raw.replace("pid=32", "pid=33"), raw.replace("uid=10088", "uid=10099"),
            raw.replace("startTime=234", "startTime=0"), raw.replace("rc=4", "rc=74"),
            raw.replace("rc=4", "rc=4 rc=74"), raw.replace("process=a.b", "process=a.b:child"),
            raw.replace("firstAttempt=true", "firstAttempt=false"), raw.replace("mutation=false", "mutation=true"),
            raw.replace("identity_changed_before_journal", "binder_barrier_failed binderErrno=22"),
            raw.replace("identity_changed_before_journal", "lease_not_durable"),
            identity.replace("specialization=true", "specialization=false"),
            member.replace("member=32", "member=33"), member.replace("members=1", "members=2"),
            raw.replace("checked=1", "checked=2"), raw.replace("frozen=0", "frozen=1")]
        { assert_eq!(publication_refusal(&s, &bad), None, "{bad}"); }
        assert!(publication_refusal(&Session { v1: true, ..s.clone() }, &raw).is_none());
        assert!(publication_refusal(&Session { active: false, ..s.clone() }, &raw).is_none());
        assert!(publication_refusal(&Session { respawn: false, ..s }, &raw).is_none());
    }
    #[test]
    fn complete_rows_require_one_valid_receipt() {
        let mut s = owner();
        let raw = format!("{ROW}\n{FINISH}");
        let receipt = parse(&mut s, &raw);
        assert_eq!(receipt.status, Status::Complete);
        assert_eq!(receipt.changes.len(), 1);
        s.entries = receipt.changes;
        assert!(parse(&mut s, &raw).changes.is_empty());
        for bad in [
            format!("{raw}\n{FINISH}"),
            format!("{ROW}\n{raw}"),
            raw.replace("checked=1", "checked=2"),
            raw.replace("user=0", "user=1"),
            raw.replace("startTime=234", "startTime=0"),
            raw.replace("failed=0", "failed=1"),
        ] {
            assert_eq!(parse(&mut s, &bad).status, Status::Partial);
        }
    }
    #[test]
    fn uncertain_rows_remain_recovery_evidence() {
        for raw in [
            ROW.to_owned(),
            format!("{ROW}\n{FINISH} noRetry=true"),
            format!("{ROW}\nCGFREEZER_FREEZE_PKG_ENTRY ok=false pid=37\n{FINISH}"),
        ] {
            let rows = parse(&mut owner(), &raw);
            assert_eq!(rows.status, Status::Partial);
            assert_eq!(rows.changes.len(), 1);
        }
    }
    #[test]
    fn no_alive_requires_all_zeroes() {
        let idle="CGFREEZER_FREEZE_PKG_DONE ok=false package=a.b user=0 scanned=0 checked=0 frozen=0 failed=0 reason=no_alive_pid";
        assert_eq!(parse(&mut owner(), idle).status, Status::Idle);
        for key in ["scanned", "checked", "frozen", "failed"] {
            assert_eq!(
                parse(
                    &mut owner(),
                    &idle.replace(&format!("{key}=0"), &format!("{key}=1"))
                )
                .status,
                Status::Partial
            )
        }
    }
    #[test]
    fn refreeze_retains_thaw_annotation_and_rejects_unowned_receipts() {
        let mut s = owner();
        let mut old = verified_row(&s, ROW).unwrap();
        old.original = "1".into();
        old.frozen = "1".into();
        s.entries.push(old);
        let rows = parse(&mut s, ROW);
        assert_eq!(rows.changes.len(), 1);
        let confirmed = restore_annotations(&s, &rows.changes, &rows.changes[0].encode()).unwrap();
        assert!(confirmed[0].saw_thaw);
        for extra in [
            "existingManaged=true mutation=false",
            "inheritedManaged=true scopeToken=13 mutation=false",
        ] {
            let raw = format!("{ROW} {extra}\n{FINISH}");
            let rows = parse(&mut s, &raw);
            assert_eq!(rows.status, Status::Partial);
            assert!(rows.changes.is_empty() && rows.alive.is_empty());
        }
    }
}
