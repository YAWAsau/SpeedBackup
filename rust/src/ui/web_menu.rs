//! One-shot selection transport. HTTP can select only a trusted manifest ID;
//! execution stays in the caller's original Shell dispatch table.
use super::*;

fn commit_choice(allowed: bool, pending: Option<(Session, String)>) -> io::Result<()> {
    if !allowed {
        return Err(err("遠端尚未連線，請檢查設定或點選連線狀態重新驗證。"));
    }
    if let Some((state, output)) = pending {
        if !super::super::remote_health::same_remote_connection(&state.original, &output)? {
            return Err(err("設定已變更，請重新開啟選擇"));
        }
        // Guarded publication checks the original contents and inode again.
        // Never republish a ready state or bypass validation on another request.
        state.save_text(&output)?;
        if read(&state.path)?.0 != output {
            return Err(err("設定已寫入但隨後變更，請重新確認"));
        }
    }
    Ok(())
}

// Only the asynchronous GET /api/backup-stats may abandon this response.
// A target change or page close cancels its client during the remote scan.
fn reply_stats(stream: &mut UiStream, json: &str) -> io::Result<()> {
    use speedbackup_native_rs::{poll, PollFd};
    use std::os::fd::AsRawFd;
    let mut peer = PollFd {
        fd: stream.as_raw_fd(),
        events: 0,
        revents: 0,
    };
    // POLLHUP is a full disconnect; a client half-closing its write side
    // can still receive a response. Errors other than peer cancellation stay visible.
    if unsafe { poll(&mut peer, 1, 0) } > 0 && peer.revents & speedbackup_native_rs::POLLHUP != 0 {
        ui_event("stats-peer-closed", "before-reply");
        return Err(io::ErrorKind::BrokenPipe.into());
    }
    let result = respond_inner(stream, "200 OK", "application/json", json);
    if let Err(e) = &result {
        match e.kind() {
            io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset => {
                ui_event("stats-peer-closed", "during-reply")
            }
            _ => ui_transport_error("stats-write", &format!("kind={:?}", e.kind())),
        }
    }
    result
}

#[test]
fn stats_reply_distinguishes_closed_and_half_closed() -> io::Result<()> {
    let (mut client, mut server) = UiStream::pair()?;
    client.shutdown(std::net::Shutdown::Write)?;
    reply_stats(&mut server, "{}")?;
    let mut prefix = [0; 12];
    client.read_exact(&mut prefix)?;
    assert_eq!(&prefix, b"HTTP/1.1 200");
    drop(client);
    assert!(reply_stats(&mut server, "{}").is_err());
    Ok(())
}

fn backup_marker(dir: &Path, name: &str) -> bool {
    fs::symlink_metadata(dir.join(name)).is_ok_and(|m| m.is_file())
}

fn is_local_set(dir: &Path) -> bool {
    for (child, markers) in [
        ("wifi", &["wifi.json"][..]),
        ("communications", &["messages.current", "calls.current"][..]),
    ] {
        let path = dir.join(child);
        if fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
            && markers.iter().any(|name| backup_marker(&path, name))
        {
            return true;
        }
    }
    source_matches(dir, "catalog", false).unwrap_or(false)
        || source_matches(dir, "manage", false).unwrap_or(false)
}

fn local_backup_sets(root: &Path) -> io::Result<Vec<String>> {
    backup_sets_matching(root, |dir| Ok(is_local_set(dir)))
}

fn backup_sets_matching(
    root: &Path,
    matches: impl Fn(&Path) -> io::Result<bool>,
) -> io::Result<Vec<String>> {
    if matches(root)? {
        return Ok(vec![".".into()]);
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !name.chars().any(char::is_control) && matches(&entry.path())? {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

use super::super::backup_helpers::inventory::{self, BackupStatsSummary, Inventory};
fn scan_local_set_stats(
    set_dir: &Path,
    out: &mut BackupStatsSummary,
    deadline: Instant,
) -> io::Result<()> {
    *out = inventory::local(set_dir, Some(deadline))?.summary;
    out.set_count = 1;
    Ok(())
}

fn valid_remote_cred(s: &str) -> bool {
    s.len() <= 4096 && !s.chars().any(char::is_control)
}

struct StreamRun {
    ok: bool,
    timed_out: bool,
    stderr: String,
}

// An escaped grandchild can hold the pipe open after the group exits.
// Poll before reading, with one absolute deadline for the whole stream.
struct StatsPipe<T>(T, Instant);
impl<T: std::io::Read + std::os::fd::AsRawFd> std::io::Read for StatsPipe<T> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        use speedbackup_native_rs::{poll, PollFd, POLLIN};
        let mut fd = PollFd {
            fd: self.0.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        };
        loop {
            let left = self.1.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            // This thread is the sole reader of the pipe.
            match unsafe {
                poll(
                    &mut fd,
                    1,
                    left.as_millis().clamp(1, i32::MAX as u128) as i32,
                )
            } {
                0 => continue,
                -1 => {
                    let e = io::Error::last_os_error();
                    if e.kind() != io::ErrorKind::Interrupted {
                        return Err(e);
                    }
                }
                _ => return self.0.read(dst),
            }
        }
    }
}
fn run_stats_stream(
    mut cmd: Command,
    input: Option<&str>,
    budget: Duration,
    mut on_line: impl FnMut(&str),
) -> io::Result<StreamRun> {
    use std::io::{BufRead, BufReader, Read};
    super::super::command_lifecycle::parent_guard(&mut cmd);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
    use crate::speedscan::command_lifecycle::{wait_checked, OwnedChild};
    let mut child = OwnedChild::spawn(&mut cmd)?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        let payload = text.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&payload);
        });
    }
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| err("stdout unavailable"))?;
    let deadline = Instant::now() + budget;
    let stderr_pipe = child.stderr.take().map(|pipe| StatsPipe(pipe, deadline));
    let (stderr_tx, stderr_rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let Some(mut err_r) = stderr_pipe else {
            return;
        };
        let mut cap = Vec::with_capacity(512);
        let mut chunk = [0u8; 512];
        loop {
            match err_r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = 4096usize.saturating_sub(cap.len());
                    if room > 0 {
                        cap.extend_from_slice(&chunk[..n.min(room)]);
                    }
                }
            }
        }
        let _ = stderr_tx.send(String::from_utf8_lossy(&cap).into_owned());
    });
    let (tx, rx) = std::sync::mpsc::sync_channel::<String>(256);
    let reader_thread = std::thread::spawn(move || {
        let mut r = BufReader::new(StatsPipe(stdout, deadline));
        let mut line = String::new();
        loop {
            line.clear();
            match r.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if tx.send(std::mem::take(&mut line)).is_err() {
                        break;
                    }
                }
            }
        }
    });
    // A daemon grandchild may retain either pipe beyond the stats deadline.
    let mut timed_out = false;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            timed_out = true;
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(line) => on_line(&line),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(_) => {
                timed_out = true;
                break;
            }
        }
    }
    drop(rx);
    drop(reader_thread);
    let remaining = deadline.saturating_duration_since(Instant::now());
    let result = if timed_out || remaining.is_zero() {
        Err(io::ErrorKind::TimedOut.into())
    } else {
        wait_checked(&mut child, remaining, || Ok(()))
    };
    let ok = match result {
        Ok(status) => status.success(),
        Err(error) => {
            // Kill the group before reaping its leader, which pins the PGID.
            unsafe {
                speedbackup_native_rs::kill(-(child.id() as i32), 9);
            }
            let _ = child.kill();
            let reaped = child.wait();
            if error.kind() != io::ErrorKind::TimedOut {
                return Err(error);
            }
            timed_out = true;
            reaped?;
            false
        }
    };
    let stderr = stderr_rx
        .recv_timeout(Duration::from_millis(200))
        .unwrap_or_default();
    Ok(StreamRun {
        ok,
        timed_out,
        stderr,
    })
}

#[test]
fn stats_exit_and_closed_stdout_deadline() -> io::Result<()> {
    let shell = |script: &str| {
        let mut cmd = Command::new("/system/bin/sh");
        cmd.args(["-c", script]);
        cmd
    };
    let now = Instant::now();
    let run = run_stats_stream(
        shell("echo ok >&2;exec 1>&-"),
        None,
        Duration::from_secs(5),
        |_| {},
    )?;
    assert!(run.ok && !run.timed_out && run.stderr.trim() == "ok");
    assert!(now.elapsed() < Duration::from_secs(2));
    let now = Instant::now();
    let run = run_stats_stream(
        shell("exec 1>&-;exec /system/bin/sleep 5"),
        None,
        Duration::from_millis(120),
        |_| {},
    )?;
    assert!(!run.ok && run.timed_out);
    assert!(now.elapsed() >= Duration::from_millis(100) && now.elapsed() < Duration::from_secs(2));
    Ok(())
}

fn extract_nt_status(text: &str) -> Option<&str> {
    let idx = text.find("NT_STATUS_")?;
    let tail = &text[idx..];
    let end = tail
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(tail.len());
    Some(&tail[..end])
}

fn smb_pwd_rel(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix("Current directory is ")?.trim();
    let norm = rest.replace('\\', "/");
    let trimmed = norm.trim_start_matches('/');
    let mut segs = trimmed.split('/').filter(|s| !s.is_empty());
    let _host = segs.next()?;
    let _share = segs.next()?;
    Some(segs.collect::<Vec<_>>().join("/"))
}

#[derive(Debug, PartialEq, Eq)]
enum SmbStatsError {
    Missing,
    PermissionDenied,
    Disconnected,
}

fn classify_smb_error(
    ok: bool,
    timed_out: bool,
    confirmed_dir: bool,
    nt_status: Option<&str>,
    stderr: &str,
) -> Option<SmbStatsError> {
    if ok && confirmed_dir && !timed_out {
        return None;
    }
    let status = nt_status
        .or_else(|| extract_nt_status(stderr))
        .unwrap_or("");
    if matches!(
        status,
        "NT_STATUS_ACCESS_DENIED"
            | "NT_STATUS_LOGON_FAILURE"
            | "NT_STATUS_ACCOUNT_DISABLED"
            | "NT_STATUS_WRONG_PASSWORD"
    ) {
        return Some(SmbStatsError::PermissionDenied);
    }
    if !confirmed_dir
        && matches!(
            status,
            "NT_STATUS_NO_SUCH_FILE"
                | "NT_STATUS_OBJECT_NAME_NOT_FOUND"
                | "NT_STATUS_OBJECT_PATH_NOT_FOUND"
                | "NT_STATUS_NOT_A_DIRECTORY"
        )
    {
        return Some(SmbStatsError::Missing);
    }
    if timed_out || !ok || !confirmed_dir {
        return Some(SmbStatsError::Disconnected);
    }
    None
}

#[derive(Default)]
struct SmbStatsAcc {
    expected_dir: String,
    confirmed_dir: bool,
    nt_status: Option<String>,
    current_dir: String,
    inventory: Inventory,
}
impl SmbStatsAcc {
    fn for_dir(expected_dir: &str) -> Self {
        Self {
            expected_dir: expected_dir.trim_matches('/').to_owned(),
            ..Default::default()
        }
    }
    fn feed(&mut self, raw: &str) {
        let line = raw.trim_end_matches(['\r', '\n']);
        if let Some(code) = extract_nt_status(line) {
            if self.nt_status.is_none() {
                self.nt_status = Some(code.to_owned());
            }
            return;
        }
        if let Some(rel) = smb_pwd_rel(line) {
            if !self.expected_dir.is_empty() && rel.eq_ignore_ascii_case(&self.expected_dir) {
                self.confirmed_dir = true;
            }
            return;
        }
        if !self.confirmed_dir {
            return;
        }
        if line.starts_with('\\') {
            let path = line.trim().trim_matches('\\').replace('\\', "/");
            // Some smbclient builds include the confirmed cd target in recursive headers.
            let n = self.expected_dir.len();
            self.current_dir = match (path.get(..n), path.get(n..)) {
                (Some(prefix), Some(rest))
                    if prefix.eq_ignore_ascii_case(&self.expected_dir)
                        && (rest.is_empty() || rest.starts_with('/')) =>
                {
                    rest.trim_start_matches('/').to_owned()
                }
                _ => path,
            };
            return;
        }
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('.') || trimmed.contains("blocks of size") {
            return;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() < 7 {
            return;
        }
        let size_idx = parts.len() - 6;
        let attr_idx = size_idx - 1;
        let Ok(sz) = parts[size_idx].parse::<u64>() else {
            return;
        };
        let attrs = parts[attr_idx];
        if attrs.contains('D') {
            return;
        }
        let end = parts[attr_idx].as_ptr() as usize - trimmed.as_ptr() as usize;
        let name = trimmed[..end].trim_end();
        if name.is_empty() {
            return;
        }
        self.inventory
            .add(&format!("{}/{}", self.current_dir, name), sz);
    }
    fn finish(self) -> BackupStatsSummary {
        self.inventory.summary
    }
}

#[derive(Default)]
struct WebDavStatsAcc {
    inventory: Inventory,
}
impl WebDavStatsAcc {
    fn feed(&mut self, raw: &str) {
        let line = raw.trim_end_matches(['\r', '\n']);
        let mut cols = line.split('\t');
        let kind = cols.next().unwrap_or("");
        let rel = cols.next().unwrap_or("").trim_start_matches('/');
        let size = cols.next().unwrap_or_default();
        if kind == "DIR" || rel.is_empty() {
            return;
        }
        self.inventory.add_webdav(rel, size);
    }
    fn finish(self) -> BackupStatsSummary {
        self.inventory.summary
    }
}

use super::super::otg;
fn displayed_target_key(raw: &str, leaf: &str, restore: Option<&Path>) -> String {
    if raw.len() != 64 {
        return String::new();
    }
    let encoded=if otg::key().is_empty(){serde_json::to_vec(&(raw,leaf,restore))}
        else {serde_json::to_vec(&(raw,leaf,restore,otg::key()))};
    encoded
        .ok()
        .and_then(|bytes| super::super::sha256_reader_hex(bytes.as_slice()).ok())
        .unwrap_or_default()
}
fn display_health(value: &mut serde_json::Value, leaf: &str, restore: Option<&Path>) {
    let raw = value["targetKey"].as_str().unwrap_or("");
    let key = displayed_target_key(raw, leaf, restore);
    value["targetKey"] = serde_json::json!(key);
    if restore.is_some() || !otg::key().is_empty() {
        value["protocol"] = serde_json::json!("local");
        value["status"] = serde_json::json!("local");
        value["reason"] = serde_json::json!("");
        value["autoDiscovery"] = serde_json::json!(false);
        value["trackingActive"] = serde_json::json!(false);
        value["addressChange"] = serde_json::Value::Null;
    }
}
#[derive(Debug, PartialEq, Eq)]
enum LocalStatTarget {
    Single(PathBuf, String),
    Ambiguous(Vec<String>, String),
    Empty(String),
}

pub(crate) fn deep_stat_target(root: &Path, leaf: &str) -> io::Result<Option<PathBuf>> {
    match stat_targets_until(root, leaf, Instant::now() + Duration::from_secs(30))? {
        LocalStatTarget::Single(path, _) => Ok(Some(path)),
        LocalStatTarget::Empty(_) => Ok(None),
        LocalStatTarget::Ambiguous(..) => Err(err("請選擇目前備份統計所涵蓋的備份集")),
    }
}

#[cfg(test)]
fn stat_targets(root: &Path, target_name: &str) -> LocalStatTarget {
    stat_targets_until(root, target_name, Instant::now() + Duration::from_secs(5)).unwrap()
}
fn stat_targets_until(
    root: &Path,
    target_name: &str,
    deadline: Instant,
) -> io::Result<LocalStatTarget> {
    if !root.try_exists()? {
        return Ok(LocalStatTarget::Empty(format!("本地 · {target_name}")));
    }
    if Instant::now() >= deadline {
        return Err(io::ErrorKind::TimedOut.into());
    }
    if !root.symlink_metadata()?.is_dir() {
        return Err(err("invalid backup directory"));
    }
    let marked = |dir: &Path| -> io::Result<bool> {
        if !dir.symlink_metadata()?.is_dir() {
            return Err(err("invalid backup directory"));
        }
        for entry in fs::read_dir(dir)? {
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let leaf = entry.file_name();
            let top = leaf.to_string_lossy();
            if inventory::ignored(&top) {
                continue;
            }
            for file in fs::read_dir(entry.path())? {
                if Instant::now() >= deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                let file = file?;
                let n = file.file_name();
                let name = n.to_string_lossy();
                if inventory::ignored(&name) {
                    continue;
                }
                if !file.file_type()?.is_file() {
                    continue;
                }
                if (inventory::app_dir(&top)
                    && (name == "app_details.json" || name.starts_with("apk.")
                        || name.split_once('.').is_some_and(|(stem, ext)| {
                            matches!(stem, "user" | "user_de" | "data" | "obb" | "external")
                                && matches!(ext, "tar" | "tar.zst" | "tar.lz4" | "tar.gz" | "tar.xz")
                        })))
                    || (top == "Media"
                        && (inventory::is_custom_archive_name(&name) || name == "app_details.json"))
                    || (top == "wifi" && name == "wifi.json")
                    || (top == "communications"
                        && matches!(name.as_ref(), "messages.current" | "calls.current"))
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    };
    // Never let a configured leaf escape root or follow a symlink.
    let valid_leaf = !inventory::ignored(target_name)
        && !target_name.chars().any(char::is_control)
        && Path::new(target_name).file_name() == Some(std::ffi::OsStr::new(target_name));
    if valid_leaf {
        let target = root.join(target_name);
        if target.symlink_metadata().is_ok_and(|m| m.is_dir()) && marked(&target)? {
            return Ok(LocalStatTarget::Single(target, format!("本地 · {target_name}")));
        }
    }
    let sets = backup_sets_matching(root, |dir| {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if dir != root && dir.file_name().and_then(|v| v.to_str()).is_none_or(inventory::ignored) {
            return Ok(false);
        }
        marked(dir)
    })?;
    Ok({
        if sets.len() == 1 && sets[0] == "." {
            let name = root.file_name().and_then(|n| n.to_str()).unwrap_or("本地");
            LocalStatTarget::Single(root.to_owned(), format!("本地 · {name}"))
        } else if sets.iter().any(|s| s == target_name) {
            LocalStatTarget::Single(root.join(target_name), format!("本地 · {target_name}"))
        } else if sets.len() == 1 {
            LocalStatTarget::Single(root.join(&sets[0]), format!("本地 · {}", sets[0]))
        } else if sets.len() > 1 {
            let lbl = format!("本地 · {} 份備份", sets.len());
            LocalStatTarget::Ambiguous(sets, lbl)
        } else {
            LocalStatTarget::Empty(format!("本地 · {target_name}"))
        }
    })
}

fn collect_backup_stats(
    conf_path: &Path,
    active_leaf: &str,
    restore_root: Option<&Path>,
) -> io::Result<String> {
    let state = Session::new(conf_path, false)?;
    let fields = super::super::web_settings::parse(&state.original)?;
    let get = |k: &str| -> String {
        fields
            .iter()
            .find(|f| f.key == k)
            .map(|f| f.value.clone())
            .unwrap_or_default()
    };
    let location = super::super::web_settings::backup_location(&state.original)
        .unwrap_or_else(|_| "local".into());
    let method = {
        let m = get("Compression_method");
        if m.is_empty() {
            "zstd".into()
        } else {
            m
        }
    };
    let user = {
        let u = get("user");
        if u.is_empty() {
            "0".into()
        } else {
            u
        }
    };
    let suffix = get("Backup_suffix");
    let target_name = if suffix.contains('%') {
        format!("Backup_{method}_{user}")
    } else {
        format!("Backup_{method}_{user}{suffix}")
    };
    let target_name = if !active_leaf.is_empty() {
        active_leaf.to_owned()
    } else {
        target_name
    };
    if Path::new(&target_name).file_name().and_then(|n| n.to_str()) != Some(target_name.as_str())
        || target_name.chars().any(char::is_control)
    {
        return Err(err("目錄名稱無效"));
    }

    let tkey = displayed_target_key(
        &super::super::remote_health::target_key_from_text(&state.original),
        active_leaf,
        restore_root,
    );
    let drive=otg::active()?;
    if drive.is_none() && location == "remote" && restore_root.is_none() {
        let proto = get("remote_type");
        if let Ok(dir) = crate::session_config::inputs().text_speedbackup_remote_health_dir() {
            let snap = super::super::remote_health::snapshot(conf_path, Path::new(&dir));
            let status = snap["status"].as_str().unwrap_or("offline");
            let lan_ok = snap["lanAvailable"].as_bool().unwrap_or(false);
            if status != "ready" || !lan_ok {
                return Ok(serde_json::json!({
                    "ok": false,
                    "location": "remote",
                    "protocol": proto,
                    "targetKey": tkey,
                    "waitingHealth": true,
                    "healthStatus": status,
                    "healthReason": snap["reason"].as_str().unwrap_or("")
                })
                .to_string());
            }
        }
        let tools = std::env::current_exe()?
            .parent()
            .ok_or_else(|| err("tools dir"))?
            .to_path_buf();
        let scratch = super::super::remote_probe::Scratch::new()?;
        if proto == "smb" {
            let url = get("smb_url");
            let smb_user = get("smb_remote_user");
            let smb_pass = get("smb_remote_pass");
            if !valid_remote_cred(&smb_user) || !valid_remote_cred(&smb_pass) {
                return Err(err("遠端憑證無效"));
            }
            let (host, port) = super::super::remote_control::endpoint("smb", &url)?;
            let rest = url
                .strip_prefix("smb://")
                .ok_or_else(|| err("SMB 地址無效"))?;
            let (_, path_part) = rest
                .split_once('/')
                .ok_or_else(|| err("SMB 缺少共享名稱"))?;
            let (share, sub) = match path_part.split_once('/') {
                Some((s, r)) => (s, r.trim_matches('/')),
                None => (path_part, ""),
            };
            let bad_seg = |s: &str| {
                s.contains("..")
                    || s.contains('"')
                    || s.contains(';')
                    || s.contains('\\')
                    || s.chars().any(char::is_control)
            };
            if share.is_empty()
                || share.chars().any(char::is_whitespace)
                || bad_seg(share)
                || bad_seg(sub)
                || bad_seg(&target_name)
            {
                return Err(err("遠端路徑無效"));
            }
            let rem_dir = if sub.is_empty() {
                target_name.clone()
            } else {
                format!("{sub}/{target_name}")
            };
            let cmd = super::super::remote_probe::smb_command(
                &tools, &scratch, &host, port, &smb_user, &smb_pass, share,
            )?;
            let mut args: Vec<std::ffi::OsString> =
                cmd.get_args().map(|a| a.to_os_string()).collect();
            if args.len() >= 2 && args[args.len() - 2] == "-c" {
                args.truncate(args.len() - 2);
            }
            let mut rebuilt = Command::new(cmd.get_program());
            rebuilt
                .args(args)
                .args(["-c", &format!("cd \"{rem_dir}\"; pwd; recurse; ls; exit")]);
            let mut acc = SmbStatsAcc::for_dir(&rem_dir);
            let run = run_stats_stream(rebuilt, None, Duration::from_secs(10), |line| {
                acc.feed(line)
            })?;
            if let Some(kind) = classify_smb_error(
                run.ok,
                run.timed_out,
                acc.confirmed_dir,
                acc.nt_status.as_deref(),
                &run.stderr,
            ) {
                let (error_kind, blocked_hint) = match kind {
                    SmbStatsError::Missing => ("missing", "遠端目標備份目錄不存在"),
                    SmbStatsError::PermissionDenied => {
                        ("permission_denied", "沒有權限讀取遠端備份目錄")
                    }
                    SmbStatsError::Disconnected => {
                        ("disconnected", "SMB 連線中斷或逾時，未取得完整統計")
                    }
                };
                return Ok(serde_json::json!({
                    "ok": false,
                    "location": "remote",
                    "protocol": "smb",
                    "targetKey": tkey,
                    "label": format!("SMB · {target_name}"),
                    "errorKind": error_kind,
                    "blockedHint": blocked_hint
                })
                .to_string());
            }
            let s = acc.finish();
            return Ok(serde_json::json!({"ok":true,"location":"remote","protocol":"smb","targetKey":tkey,"label":format!("SMB · {target_name}"),"appCount":s.app_count,"appBytes":s.app_bytes,"customCount":s.custom_count,"customBytes":s.custom_bytes,"totalBytes":s.total_bytes,"setCount":s.set_count}).to_string());
        } else if proto == "webdav" {
            let url = get("webdav_url");
            let wd_user = get("webdav_remote_user");
            let wd_pass = get("webdav_remote_pass");
            if !valid_remote_cred(&wd_user) || !valid_remote_cred(&wd_pass) {
                return Err(err("遠端憑證無效"));
            }
            let _ = super::super::remote_control::endpoint("webdav", &url)?;
            let body = serde_json::json!({"user":wd_user,"password":wd_pass,"url":url.trim_end_matches('/'),"rel":target_name}).to_string();
            let mut acc = WebDavStatsAcc::default();
            let ok = if let Some(response) = snapshot("webdav-stats", &body, 16 * 1024 * 1024, 10) {
                match response {
                    Ok(rows) => {
                        for row in rows.lines() {
                            acc.feed(row)
                        }
                        true
                    }
                    Err(_) => false,
                }
            } else {
                let mut cmd = Command::new("/system/bin/app_process");
                cmd.current_dir("/")
                    .env("CLASSPATH", tools.join("classes.dex"))
                    .args(["/system/bin", "com.xayah.dex.WebDavUtil", "statsRel"]);

                run_stats_stream(cmd, Some(&body), Duration::from_secs(10), |line| {
                    acc.feed(line)
                })?
                .ok
            };
            if !ok {
                return Ok(
                    serde_json::json!({"ok":false,"location":"remote","protocol":"webdav",
                    "targetKey":tkey,"label":format!("WebDAV · {target_name}"),
                    "errorKind":"stats_failed","blockedHint":"WebDAV 備份統計失敗"})
                    .to_string(),
                );
            }
            let s = acc.finish();
            return Ok(serde_json::json!({"ok":true,"location":"remote","protocol":"webdav","targetKey":tkey,"label":format!("WebDAV · {target_name}"),"sizeIncomplete":s.size_incomplete,"appCount":s.app_count,"appBytes":s.app_bytes,"customCount":s.custom_count,"customBytes":s.custom_bytes,"totalBytes":s.total_bytes,"setCount":s.set_count}).to_string());
        }
    }

    let op = drive.map(|d|d.path).unwrap_or_else(||get("Output_path"));
    let work = conf_path
        .parent()
        .ok_or_else(|| err("配置路徑無效"))?
        .join("work");
    let root = if op.is_empty() {
        work
    } else if op.starts_with('/') {
        PathBuf::from(&op)
    } else {
        work.join(&op)
    };
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut summary = BackupStatsSummary::default();
    let target = if let Some(path) = restore_root {
        LocalStatTarget::Single(
            path.to_owned(),
            format!(
                "本地 · {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            ),
        )
    } else {
        stat_targets_until(&root, &target_name, deadline)?
    };
    match target {
        LocalStatTarget::Single(dir, label) => {
            if scan_local_set_stats(&dir, &mut summary, deadline).is_err() {
                return Ok(serde_json::json!({"ok":false,"location":"local","protocol":"local","targetKey":tkey,"label":label,"errorKind":"stats_failed","blockedHint":"備份統計不完整。請核對檔案清單與大小後再使用這份備份。"}).to_string());
            }
            Ok(serde_json::json!({"ok":true,"location":"local","protocol":"local","targetKey":tkey,"label":label,"appCount":summary.app_count,"appBytes":summary.app_bytes,"customCount":summary.custom_count,"customBytes":summary.custom_bytes,"totalBytes":summary.total_bytes,"setCount":summary.set_count}).to_string())
        }
        LocalStatTarget::Ambiguous(candidates, label) => {
            let count = candidates.len();
            let blocked_hint = format!("偵測到 {count} 份本地備份，點擊選擇具體備份集");
            Ok(serde_json::json!({
                "ok": false,
                "location": "local",
                "protocol": "local",
                "targetKey": tkey,
                "label": label,
                "needsSelection": true,
                "setCount": count,
                "candidates": candidates,
                "blockedHint": blocked_hint
            }).to_string())
        }
        LocalStatTarget::Empty(label) => {
            Ok(serde_json::json!({"ok":true,"location":"local","protocol":"local","targetKey":tkey,"label":label,"appCount":0,"appBytes":0,"customCount":0,"customBytes":0,"totalBytes":0,"setCount":0}).to_string())
        }
    }
}

// Incrementally search actual backup markers. One iterator is held open, and each
// candidate set is validated once even when it contains hundreds of applications.
#[derive(Default)]
struct SourceSearch {
    root: PathBuf,
    kind: String,
    pending: std::collections::VecDeque<PathBuf>,
    entries: Option<(PathBuf, fs::ReadDir)>,
    checked: BTreeSet<PathBuf>,
    visited: std::collections::HashSet<(u64, u64)>,
    cursor: usize,
}
// A device-wide search visits public storage before its aliases. Explicitly
// opening a custom directory still searches that directory on its own.
fn browse_source_child(root: &Path, parent: &Path, name: &str) -> bool {
    if parent == Path::new("/storage") && (root == Path::new("/") || root == parent) {
        return !matches!(name, "emulated" | "self");
    }
    if root != Path::new("/") {
        return true;
    }
    if parent == root {
        return !matches!(
            name,
            "proc"
                | "sys"
                | "dev"
                | "apex"
                | "bootstrap-apex"
                | "system"
                | "system_ext"
                | "product"
                | "vendor"
                | "odm"
                | "oem"
                | "system_dlkm"
                | "vendor_dlkm"
                | "odm_dlkm"
                | "data"
                | "data_mirror"
                | "metadata"
                | "config"
                | "linkerconfig"
                | "debug_ramdisk"
                | "postinstall"
                | "second_stage_resources"
        );
    }
    parent != Path::new("/mnt")
        || !matches!(
            name,
            "user"
                | "runtime"
                | "pass_through"
                | "installer"
                | "androidwritable"
                | "expand"
                | "appfuse"
                | "asec"
                | "obb"
                | "secure"
                | "pre_reboot_dexopt"
                | "vm"
        )
}
impl SourceSearch {
    fn page(&mut self, kind: &str, raw: &str, cursor: usize, restore: bool) -> io::Result<String> {
        let root = picker_directory(Path::new("/sdcard"), raw)?;
        if root == Path::new("/data") {
            return Err(err("請選擇更精確的備份路徑"));
        }
        if cursor == 0 {
            *self = Self {
                root: root.clone(),
                kind: kind.into(),
                ..Default::default()
            };
            if root == Path::new("/") || root == Path::new("/storage") {
                // Prefer the current user's public spelling when a volume has bind aliases.
                if let Ok(internal) = picker_directory(Path::new("/sdcard"), "") {
                    self.pending.push_back(internal);
                }
                if root == Path::new("/") {
                    self.pending.push_back("/storage".into());
                }
            }
            self.pending.push_back(root.clone());
        } else if self.cursor != cursor || self.root != root || self.kind != kind {
            return Err(err("資料夾清單已變更，請重新選擇"));
        }
        let mut rows = Vec::new();
        let start = Instant::now();
        for _ in 0..4096 {
            if self.entries.is_none() {
                let Some(dir) = self.pending.pop_front() else {
                    break;
                };
                if fs::symlink_metadata(&dir)
                    .is_ok_and(|m| m.is_dir() && self.visited.insert((m.dev(), m.ino())))
                {
                    match fs::read_dir(&dir) {
                        Ok(it) => self.entries = Some((dir, it)),
                        Err(e) if dir == root => return Err(e),
                        Err(_) => {}
                    }
                }
            }
            if let Some((dir, it)) = self.entries.as_mut() {
                match it.next() {
                    None => self.entries = None,
                    Some(Ok(e)) => {
                        let name = e.file_name();
                        let Some(name) = name.to_str() else {
                            continue;
                        };
                        if name.starts_with('.') || name.chars().any(char::is_control) {
                            continue;
                        }
                        let Ok(ty) = e.file_type() else {
                            continue;
                        };
                        if ty.is_dir() {
                            if browse_source_child(&root, dir, name) {
                                self.pending.push_back(e.path());
                            }
                        } else if ty.is_file() {
                            let apk = name.starts_with("apk.");
                            let archive = name.contains(".tar") || name.contains(".zst");
                            let manage_media_archive = [
                                ".tar.zst",
                                ".tar.gz",
                                ".tar.bz2",
                                ".tar.xz",
                                ".tar.lz4",
                                ".tar.lzma",
                                ".tar.lzo",
                                ".tar",
                            ]
                            .iter()
                            .any(|ext| name.ends_with(ext));
                            let matched = match kind {
                                "settings" => {
                                    if restore {
                                        name == "restore_settings.conf"
                                    } else {
                                        matches!(
                                            name,
                                            "backup_settings.json" | "backup_settings.conf"
                                        )
                                    }
                                }
                                "catalog" => apk || (dir.ends_with("Media") && archive),
                                "apps" => apk,
                                "manage" => {
                                    (name == "app_details.json"
                                        && dir
                                            .parent()
                                            .is_some_and(|set| !self.checked.contains(set))
                                        && super::super::local_backup_manage::discover(dir))
                                        || (dir.ends_with("communications")
                                            && matches!(name, "messages.current" | "calls.current"))
                                        || (dir.ends_with("wifi") && name == "wifi.json")
                                        || (dir.ends_with("Media") && manage_media_archive)
                                }
                                "restore" => {
                                    apk || (dir.ends_with("communications")
                                        && matches!(name, "messages.current" | "calls.current"))
                                }
                                "details" => name == "app_details.json",
                                "ssaid" => {
                                    name == "app_details.json"
                                        && dir
                                            .parent()
                                            .is_some_and(|set| !self.checked.contains(set))
                                        && has_catalog_apk(dir)
                                        && super::super::profile::backup_ssaid_package(&e.path())
                                            .ok()
                                            .flatten()
                                            .is_some()
                                }
                                "media" => dir.ends_with("Media") && archive,
                                "archive" => {
                                    archive
                                        && (dir.ends_with("Media")
                                            || backup_marker(dir, "app_details.json"))
                                }
                                "wifi" => dir.ends_with("wifi") && name == "wifi.json",
                                _ => false,
                            };
                            if matched {
                                let p = if kind == "settings" || (kind == "details" && dir == &root)
                                {
                                    dir.as_path()
                                } else {
                                    dir.parent().unwrap_or(dir)
                                };
                                if (p.starts_with(&root) || root == Path::new("/storage"))
                                    && self.checked.insert(p.to_owned())
                                {
                                    let label = p
                                        .strip_prefix(&root)
                                        .ok()
                                        .filter(|r| !r.as_os_str().is_empty())
                                        .unwrap_or(p);
                                    rows.push(
                                        serde_json::json!({"path":p,"name":label,"directory":true}),
                                    );
                                }
                            }
                        }
                    }
                    Some(Err(_)) => {}
                }
            }
            if self.pending.len() + self.checked.len() + self.visited.len() > 100000 {
                return Err(err("搜尋範圍過大，請選擇更精確的備份位置"));
            }
            if rows.len() >= 128 || start.elapsed() >= Duration::from_millis(40) {
                break;
            }
        }
        self.cursor += 1;
        let mut page = serde_json::json!({
            "path":root, "parent":root, "entries":rows,
            "next":if self.entries.is_some() || !self.pending.is_empty(){Some(self.cursor)}else{None}
        });
        if cursor == 0 {
            page["shortcuts"] = serde_json::from_str(&format!("[{}]", picker_shortcuts()))?;
        }
        Ok(page.to_string())
    }
}
fn has_catalog_apk(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|it| {
        it.flatten().any(|e| {
            e.file_name().to_string_lossy().starts_with("apk.")
                && e.file_type().is_ok_and(|t| t.is_file())
        })
    })
}
fn source_matches(root: &Path, kind: &str, restore: bool) -> io::Result<bool> {
    if !root.is_dir() {
        return Ok(false);
    }
    if kind == "details" && backup_marker(root, "app_details.json") {
        return Ok(true);
    }
    let child_marker = |dir: &str, name: &str| {
        let child = root.join(dir);
        fs::symlink_metadata(&child).is_ok_and(|m| m.is_dir()) && backup_marker(&child, name)
    };
    if kind == "settings" {
        return Ok(if restore {
            backup_marker(root, "restore_settings.conf")
        } else {
            backup_marker(root, "backup_settings.json")
                || backup_marker(root, "backup_settings.conf")
        });
    }
    if kind == "wifi" {
        return Ok(child_marker("wifi", "wifi.json"));
    }
    if matches!(kind, "restore" | "manage")
        && ["messages.current", "calls.current"]
            .iter()
            .any(|n| child_marker("communications", n))
    {
        return Ok(true);
    }
    if kind == "manage" && child_marker("wifi", "wifi.json") {
        return Ok(true);
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        if kind == "manage" {
            if super::super::local_backup_manage::discover(&entry.path()) {
                return Ok(true);
            }
            if entry.file_name() == "Media"
                && fs::read_dir(entry.path()).is_ok_and(|it| {
                    it.flatten().any(|p| {
                        p.file_type().is_ok_and(|t| t.is_file())
                            && p.file_name().to_str().is_some_and(|n| {
                                [
                                    ".tar.zst",
                                    ".tar.gz",
                                    ".tar.bz2",
                                    ".tar.xz",
                                    ".tar.lz4",
                                    ".tar.lzma",
                                    ".tar.lzo",
                                    ".tar",
                                ]
                                .iter()
                                .any(|ext| n.ends_with(ext))
                            })
                    })
                })
            {
                return Ok(true);
            }
            continue;
        }
        let media = entry.file_name() == "Media";
        if (kind == "media" && !media) || (matches!(kind, "apps" | "restore" | "ssaid") && media) {
            continue;
        }
        let dir = entry.path();
        if !media && matches!(kind, "catalog" | "apps" | "restore" | "ssaid") {
            if has_catalog_apk(&dir)
                && (kind != "ssaid"
                    || (backup_marker(&dir, "app_details.json")
                        && super::super::profile::backup_ssaid_package(
                            &dir.join("app_details.json"),
                        )
                        .ok()
                        .flatten()
                        .is_some()))
            {
                return Ok(true);
            }
            continue;
        }
        if !backup_marker(&dir, "app_details.json")
            && !(media && matches!(kind, "catalog" | "archive" | "media"))
        {
            continue;
        }
        if !matches!(kind, "archive" | "media" | "catalog") {
            return Ok(true);
        }
        let Ok(payloads) = fs::read_dir(&dir) else {
            continue;
        };
        for payload in payloads.flatten() {
            if payload.file_type()?.is_file()
                && payload
                    .file_name()
                    .to_str()
                    .is_some_and(|n| n.contains(".tar") || n.contains(".zst"))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

struct Menu {
    sources: BTreeMap<String, String>,
    backup_leaf: String,
    local_restore: String,
    restore_picker: bool,
    idle_main: bool,
    prompt: bool,
    health: bool,
    health_local: bool,
    remote: BTreeMap<String, String>,
    preparing: bool,
    title: String,
    description: String,
    choices: BTreeMap<String, String>,
    info: Vec<(String, String, String)>,
    multi: bool,
    input: bool,
    config: Option<PathBuf>,
    settings: BTreeSet<String>,
    foreground: BTreeSet<String>,
    groups: BTreeMap<String, String>,
    icons: BTreeMap<String, String>,
    group_ids: BTreeMap<String, String>,
    roles: BTreeMap<String, String>,
    page: String,
    resume: String,
    confirm: bool,
    power: bool,
}
impl Menu {
    fn parse(text: &str) -> io::Result<Self> {
        if text.len() > 128 * 1024 {
            return Err(err("menu limit"));
        }
        let mut lines = text.lines();
        let title = lines
            .next()
            .filter(|s| !s.is_empty() && s.len() < 1024)
            .ok_or_else(|| err("menu title"))?
            .to_string();
        let mut menu = Self {
            sources: BTreeMap::new(),
            backup_leaf: String::new(),
            local_restore: String::new(),
            restore_picker: false,
            idle_main: false,
            prompt: false,
            health: false,
            health_local: false,
            remote: BTreeMap::new(),
            preparing: false,
            title,
            description: String::new(),
            choices: BTreeMap::new(),
            info: Vec::new(),
            multi: false,
            input: false,
            config: None,
            settings: BTreeSet::new(),
            foreground: BTreeSet::new(),
            groups: BTreeMap::new(),
            icons: BTreeMap::new(),
            group_ids: BTreeMap::new(),
            roles: BTreeMap::new(),
            page: "actions".into(),
            resume: String::new(),
            confirm: false,
            power: false,
        };
        for line in lines {
            if let Some(row) = line.strip_prefix("INFOID\t") {
                let parts: Vec<_> = row.splitn(3, '\t').collect();
                if parts.len() != 3
                    || parts.iter().any(|v| v.is_empty())
                    || !parts[0]
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b == b'-')
                {
                    return Err(err("info identity"));
                }
                // Unicode line separators keep multiline details inside one manifest record.
                menu.info.push((
                    parts[0].into(),
                    parts[1].into(),
                    parts[2].replace('\u{2028}', "\n"),
                ));
                continue;
            }
            let fields: Vec<_> = line.splitn(3, '\t').collect();
            if fields.len() != 3 || fields[1].is_empty() || fields[2].is_empty() {
                return Err(err("menu row"));
            }
            match fields[0] {
                "SOURCE"
                    if matches!(
                        fields[2],
                        "manage"
                            | "details"
                            | "restore"
                            | "apps"
                            | "ssaid"
                            | "media"
                            | "wifi"
                            | "archive"
                            | "settings"
                            | "restore-settings"
                    ) =>
                {
                    if menu
                        .sources
                        .insert(fields[1].into(), fields[2].into())
                        .is_some()
                    {
                        return Err(err("duplicate source kind"));
                    }
                }
                "VIEW" if fields[1] == "backup-leaf" => menu.backup_leaf = fields[2].into(),
                "MODE" if fields[1] == "idle-main" && fields[2] == "1" => menu.idle_main = true,
                "HEALTH" if fields[1] == "mode" && matches!(fields[2], "backup" | "restore") => {
                    menu.health = true;
                    menu.health_local = fields[2] == "restore";
                }
                "REMOTE"
                    if matches!(
                        fields[2],
                        "only" | "backup" | "setup" | "connected" | "local"
                    ) =>
                {
                    menu.remote.insert(fields[1].into(), fields[2].into());
                }
                "CHOICE"
                    if (fields[1].len() <= 4 && fields[1].bytes().all(|c| c.is_ascii_digit())) =>
                {
                    if menu
                        .choices
                        .insert(fields[1].into(), fields[2].into())
                        .is_some()
                    {
                        return Err(err("duplicate menu id"));
                    }
                }
                "ICON" | "GROUPID"
                    if fields[2].len() <= 80
                        && fields[2]
                            .bytes()
                            .all(|c| c.is_ascii_lowercase() || c == b'-') =>
                {
                    let map = if fields[0] == "ICON" {
                        &mut menu.icons
                    } else {
                        &mut menu.group_ids
                    };
                    if map.insert(fields[1].into(), fields[2].into()).is_some() {
                        return Err(err("duplicate metadata identity"));
                    }
                }
                "ROLE" if matches!(fields[2], "back" | "action") => {
                    if menu
                        .roles
                        .insert(fields[1].into(), fields[2].into())
                        .is_some()
                    {
                        return Err(err("duplicate role"));
                    }
                }
                "GROUP" if fields[2].len() <= 80 => {
                    if menu
                        .groups
                        .insert(fields[1].into(), fields[2].into())
                        .is_some()
                    {
                        return Err(err("duplicate group"));
                    }
                }
                "VIEW"
                    if fields[1] == "page"
                        && matches!(fields[2], "home" | "actions" | "settings") =>
                {
                    menu.page = fields[2].into()
                }
                "VIEW"
                    if fields[1] == "local-restore"
                        && matches!(fields[2], "sets" | "from-sets") =>
                {
                    menu.local_restore = fields[2].into()
                }
                "VIEW" if fields[1] == "restore-picker" && fields[2] == "1" => {
                    menu.restore_picker = true
                }
                "VIEW"
                    if fields[1] == "resume" && fields[2].bytes().all(|b| b.is_ascii_digit()) =>
                {
                    menu.resume = fields[2].into()
                }
                "MODE" if fields[1] == "power-countdown" && fields[2] == "30" && !menu.power => {
                    menu.power = true
                }
                "MODE" if fields[1] == "prompt" && fields[2] == "1" => menu.prompt = true,
                "MODE" if fields[1] == "confirm" && fields[2] == "1" => menu.confirm = true,
                "SETTING" if fields[2] == "1" => {
                    if !menu.settings.insert(fields[1].into()) {
                        return Err(err("duplicate setting id"));
                    }
                }
                "UI" if fields[2] == "1" => {
                    if !menu.foreground.insert(fields[1].into()) {
                        return Err(err("duplicate UI id"));
                    }
                }
                "MODE" if fields[1] == "preparing" && fields[2] == "1" => menu.preparing = true,
                "MODE" if fields[1] == "input" && fields[2] == "1" && !menu.input => {
                    menu.input = true
                }
                "MODE" if fields[1] == "multi" && fields[2] == "1" && !menu.multi => {
                    menu.multi = true
                }
                "CONFIG" if matches!(fields[1], "backup" | "restore") && menu.config.is_none() => {
                    let p = PathBuf::from(fields[2]);
                    if !p.is_absolute()
                        || !matches!(
                            p.file_name().and_then(|v| v.to_str()),
                            Some("backup_settings.json" | "backup_settings.conf")
                        )
                    {
                        return Err(err("menu config path"));
                    }
                    menu.config = Some(p);
                }
                "DESCRIPTION"
                    if fields[1] == "detail"
                        && fields[2].len() <= 4096
                        && menu.description.is_empty() =>
                {
                    menu.description = fields[2].into()
                }
                "INFO" => menu
                    .info
                    .push((String::new(), fields[1].into(), fields[2].into())),
                _ => return Err(err("menu record")),
            }
        }
        if (menu.multi && menu.input)
            || menu.choices.is_empty()
            || menu.choices.len() > 1000
            || menu.info.len() > 80
        {
            return Err(err("menu count"));
        }
        if menu.preparing
            && (menu.multi
                || menu.input
                || menu.power
                || menu.confirm
                || menu.config.is_some()
                || !menu.info.is_empty()
                || menu.choices.len() != 1
                || !menu.choices.contains_key("0"))
        {
            return Err(err("preparation manifest"));
        }
        if menu.remote.keys().any(|id| !menu.choices.contains_key(id)) {
            return Err(err("invalid remote id"));
        }
        if menu
            .settings
            .iter()
            .any(|id| !menu.choices.contains_key(id))
        {
            return Err(err("invalid setting id"));
        }
        if menu
            .foreground
            .iter()
            .any(|id| !menu.choices.contains_key(id))
        {
            return Err(err("invalid UI id"));
        }
        if menu.groups.keys().any(|id| !menu.choices.contains_key(id)) {
            return Err(err("invalid group id"));
        }
        if menu
            .sources
            .keys()
            .chain(menu.roles.keys())
            .chain(menu.icons.keys())
            .chain(menu.group_ids.keys())
            .any(|id| !menu.choices.contains_key(id))
        {
            return Err(err("invalid metadata id"));
        }
        if menu.power
            && (menu.multi
                || menu.input
                || menu.confirm
                || menu.config.is_some()
                || !menu.info.is_empty()
                || !menu.foreground.is_empty()
                || !menu.groups.is_empty()
                || menu.choices.len() != 2
                || !menu.choices.contains_key("0")
                || !menu.choices.contains_key("1"))
        {
            return Err(err("power countdown manifest"));
        }
        // Compatibility for callers predating the explicit setup marker.
        for (id, label) in &menu.choices {
            if menu.health
                && menu.foreground.contains(id)
                && matches!(label.as_str(), "測試遠端連線" | "测试远端连接")
                && menu.remote.get(id).is_some_and(|v| v == "only")
            {
                menu.remote.insert(id.clone(), "setup".into());
            }
        }
        Ok(menu)
    }
    fn operation_source(&self, kind: &str, selected: Option<&str>) -> io::Result<Option<PathBuf>> {
        let drive=otg::active()?;
        if drive.is_some() && selected.is_some(){return Err(err("備份位置已變更，請重新選擇"))}
        let restore = self.health_local || kind == "restore-settings";
        let kind = if kind == "restore-settings" {
            "settings"
        } else {
            kind
        };
        let base = self
            .info
            .iter()
            .find(|(id, _, _)| id == "script-path")
            .map(|(_, _, p)| Path::new(p))
            .filter(|p| p.is_absolute())
            .ok_or_else(|| err("缺少工作目錄"))?;
        if kind == "manage" {
            let path = self.config.as_ref().ok_or_else(|| err("缺少共用配置"))?;
            let state = Session::new(path, false)?;
            let fields = super::super::web_settings::parse(&state.original)?;
            let output = fields
                .iter()
                .find(|f| f.key == "Output_path")
                .map(|f| f.value.as_str())
                .unwrap_or("");
            let configured = path
                .parent()
                .ok_or_else(|| err("配置路徑無效"))?
                .join("work")
                .join(drive.as_ref().map_or(output,|d|d.path.as_str()));
            let target = if self.health_local {
                LocalStatTarget::Single(base.to_owned(), String::new())
            } else {
                stat_targets_until(
                    &configured,
                    &self.backup_leaf,
                    Instant::now() + Duration::from_millis(1500),
                )?
            };
            let targets: Vec<PathBuf> = match target {
                LocalStatTarget::Ambiguous(_, _) => {
                    return Err(err("目前的備份統計包含多個資料夾。請在「備份與恢復位置」使用「更改本地目錄」選擇一份具體備份，再進入備份管理。"));
                }
                LocalStatTarget::Single(p, _) => vec![p],
                LocalStatTarget::Empty(_) => Vec::new(),
            };
            let source = if let Some(raw) = selected {
                let chosen = picker_directory(Path::new("/sdcard"), raw)?;
                let listed = targets
                    .iter()
                    .any(|p| fs::canonicalize(p).ok().as_ref() == Some(&chosen));
                let has_apps = || {
                    targets
                        .iter()
                        .any(|p| source_matches(p, kind, false).unwrap_or(false))
                };
                if !Path::new(raw).is_absolute() || (!listed && has_apps()) {
                    return Err(err("請選擇目前備份統計所涵蓋的備份集"));
                }
                chosen
            } else if let [only] = targets.as_slice() {
                only.clone()
            } else {
                return Ok(None);
            };
            return if source_matches(&source, kind, false)? {
                Ok(Some(source))
            } else {
                Ok(None)
            };
        }
        let mut roots = Vec::new();
        if let Some(raw) = selected {
            if !Path::new(raw).is_absolute() {
                return Err(err("目錄無效"));
            }
            roots.push(picker_directory(Path::new("/sdcard"), raw)?);
        } else if self.health_local {
            roots.push(base.to_owned());
        } else {
            let conf = Session::new(
                self.config.as_ref().ok_or_else(|| err("缺少共用配置"))?,
                false,
            )?;
            let fields = super::super::web_settings::parse(&conf.original)?;
            let path = fields
                .iter()
                .find(|f| f.key == "Output_path")
                .map(|f| f.value.as_str())
                .unwrap_or("");
            let root = base.join(drive.as_ref().map_or(path,|d|d.path.as_str()));
            if kind != "settings"
                && Path::new(&self.backup_leaf)
                    .file_name()
                    .and_then(|n| n.to_str())
                    == Some(self.backup_leaf.as_str())
            {
                roots.push(root.join(&self.backup_leaf));
            }
            if drive.is_some() || !path.is_empty() || kind != "settings" {
                roots.push(root);
            }
        }
        for root in roots {
            if root
                .to_str()
                .is_none_or(|s| s.chars().any(char::is_control))
            {
                return Err(err("目錄名稱無效"));
            }
            if source_matches(&root, kind, restore)? {
                return Ok(Some(root));
            }
        }
        Ok(None)
    }
    fn selection(&self, value: &str) -> Option<String> {
        if !self.multi {
            return self.choices.contains_key(value).then(|| value.to_string());
        }
        if value == "0" {
            return self.choices.contains_key(value).then(|| value.to_string());
        }
        let mut selected = BTreeSet::new();
        for id in value.split(' ') {
            if id == "0" || !self.choices.contains_key(id) || !selected.insert(id) {
                return None;
            }
        }
        (!selected.is_empty()).then(|| selected.into_iter().collect::<Vec<_>>().join(" "))
    }
    fn restore_root(&self) -> Option<PathBuf> {
        self.health_local
            .then(|| {
                self.info
                    .iter()
                    .find(|(id, _, _)| id == "script-path")
                    .map(|(_, _, p)| PathBuf::from(p))
            })
            .flatten()
    }
    fn health_state(&self) -> serde_json::Value {
        let mut result = match (
            self.config.as_ref(),
            crate::session_config::inputs().text_speedbackup_remote_health_dir(),
        ) {
            (Some(conf), Ok(dir)) => super::super::remote_health::snapshot(conf, Path::new(&dir)),
            _ => serde_json::json!({
                "protocol":"invalid", "status":"offline",
                "eventDrivers":super::super::daemon_health::event_drivers::snapshot()
            }),
        };
        if self.health_local && result["targetKey"].is_null() {
            result["targetKey"] = serde_json::json!(self
                .config
                .as_deref()
                .map(super::super::remote_health::target_key)
                .unwrap_or_default());
        }
        // A configless local restore menu has no monitor or script-path.
        // Keep its action policy local without inventing a root or a receipt.
        if self.health_local && self.config.is_none() {
            result["protocol"] = serde_json::json!("local");
            result["status"] = serde_json::json!("local");
        }
        display_health(
            &mut result,
            &self.backup_leaf,
            self.restore_root().as_deref(),
        );
        result
    }
    fn allowed(&self, id: &str) -> bool {
        if !self.health {
            return true;
        }
        self.allowed_with_health(id, &self.health_state())
    }
    fn allowed_with_health(&self, id: &str, health: &serde_json::Value) -> bool {
        if !self.health {
            return true;
        }
        let local = health["protocol"] == "local";
        match self.remote.get(id).map(String::as_str) {
            Some("local") => local,
            Some("setup") => !local,
            Some("only" | "connected") => !local && health["status"] == "ready",
            Some("backup") => local || health["status"] == "ready",
            _ => true,
        }
    }
    fn json(&self) -> String {
        // display_health preserves network and daemon fields from this snapshot.
        // A second read could mix generations during a target change.
        let health = self.health_state();
        let local = health["protocol"] == "local";
        let choices:Vec<_>=self.choices.iter().map(|(id,label)|serde_json::json!({"id":id,"label":label,"group":self.groups.get(id).map(String::as_str).unwrap_or(""),"groupId":self.group_ids.get(id).map(String::as_str).unwrap_or(""),"source":self.sources.get(id),"role":self.roles.get(id).map(String::as_str).unwrap_or_else(||if id=="0"&&label.starts_with("返回"){"back"}else{"action"}),"iconKey":self.icons.get(id).map(String::as_str).unwrap_or(""),"setting":self.settings.contains(id),"remote":self.remote.get(id).map(String::as_str).unwrap_or(""),"hidden":self.health&&self.remote.get(id).is_some_and(|v|if local{matches!(v.as_str(),"only"|"setup")}else{v=="local"}),"disabled":!self.allowed_with_health(id,&health)})).collect();
        let info: Vec<_> = self
            .info
            .iter()
            .map(|(id, key, value)| serde_json::json!({"id":id,"key":key,"value":value}))
            .collect();
        serde_json::json!({"viewportScope":self.config.as_ref().and_then(|p| {
            let run=crate::session_config::inputs().text_speedbackup_run_tmpdir().ok()?;
            super::super::sha256_reader_hex(format!("{}\n{}",run,p.display()).as_bytes()).ok()
        }).unwrap_or_default(),"title":self.title,"choices":choices,"info":info,"multi":self.multi,"input":self.input,"confirm":self.confirm,"page":self.page,"localRestore":self.local_restore,"restorePicker":self.restore_picker,"idleMain":self.idle_main,"otgKey":otg::key(),"otgLost":crate::session_config::options().opt_otg_lost()=="1","resume":self.resume,"prompt":self.prompt,"powerCountdown":self.power,"description":self.description,"healthEnabled":self.health,"healthLocal":self.health_local,"health":health}).to_string()
    }
}

// Only native elapsed time or an authenticated explicit choice can produce a
// positive receipt. Window close/transport loss/error never imply timeout.
fn power_result(
    result: &mut File,
    parent: &Path,
    meta: &fs::Metadata,
    task: &mut Option<ReturnTask>,
    send: bool,
) -> io::Result<i32> {
    let visible = fs::symlink_metadata(parent)?;
    if (meta.dev(), meta.ino()) != (visible.dev(), visible.ino()) {
        return Err(err("menu directory changed"));
    }
    if let Some(t) = task.take() {
        t.finish(false, false);
    }
    result.write_all(if send { b"1\n" } else { b"0\n" })?;
    result.sync_all()?;
    Ok(0)
}

fn same_menu_file(path: &Path, held: &fs::Metadata) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| {
        m.dev() == held.dev() && m.ino() == held.ino() && m.file_type() == held.file_type()
    })
}

fn app_owner_replaced(bound: u32, current: Option<u32>) -> bool {
    current.is_some_and(|uid| {
        uid != bound
            && uid / 100000 == bound / 100000
            && (10000..=19999).contains(&(uid % 100000))
            && (10000..=19999).contains(&(bound % 100000))
    })
}
#[test]
fn main_menu_identity_requires_positive_same_user_replacement() {
    assert!(app_owner_replaced(10370, Some(10467)));
    for other in [None, Some(10370), Some(0), Some(110467)] {
        assert!(!app_owner_replaced(10370, other));
    }
}
fn preparation_completion(state: &str, loaded: bool, elapsed: Duration) -> Option<i32> {
    if !matches!(state, "ready" | "failed") {
        return None;
    }
    if loaded {
        return Some(if state == "ready" { 0 } else { 65 });
    }
    (elapsed >= Duration::from_secs(15)).then_some(65)
}
// Only a newly bound idle menu owns the return from an editor or task.
// A refresh from a stale UI stream must never resume probes during a transfer.
fn menu_health_event(menu: &Menu, opening: bool) -> Option<&'static str> {
    if !otg::key().is_empty(){return Some("pause")}
    match (menu.health, menu.idle_main, opening) {
        (true, true, true) => Some("resume"),
        (true, _, false) => Some("pause"),
        _ => None,
    }
}

fn notify_menu_health(menu: &Menu, opening: bool) -> bool {
    if let (Some(event), Some(dir)) = (
        menu_health_event(menu, opening),
        crate::session_config::inputs().os_speedbackup_remote_health_dir(),
    ) {
        if let Err(e) = super::super::remote_health::event(Path::new(&dir), event) {
            ui_event("menu-health", &format!("{event} failed: {e}"));
            return false;
        }
    }
    true
}

fn serve_menu(input: &Path, output: &Path, mode: &str, announce: bool, preview: &[&str]) -> io::Result<i32> {
    if !matches!(mode, "--open" | "--return" | "--test") {
        return Err(err("menu-web INPUT OUTPUT --open|--return|--test"));
    }
    if !input.is_absolute() || !output.is_absolute() || input.parent() != output.parent() {
        return Err(err("menu paths"));
    }
    let parent = input.parent().ok_or_else(|| err("menu parent"))?;
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(
            speedbackup_native_rs::O_NOFOLLOW_NATIVE | speedbackup_native_rs::O_DIRECTORY_NATIVE,
        )
        .open(parent)?;
    let meta = dir.metadata()?;
    if meta.uid() != 0
        || meta.mode() & 0o777 != 0o700
        || !speedbackup_native_rs::host_identity(&parent)?
    {
        return Err(err("private menu directory required"));
    }
    let input_meta = fs::symlink_metadata(input)?;
    let menu = Menu::parse(&read(input)?.0)?;
    // Display only. Keep labels out of the menu command file and out of the
    // response parser; both confirmations borrow the same verified selection.
    let preview_json = if preview.is_empty() {
        String::new()
    } else {
        if !menu.prompt || preview.iter().any(|s| s.trim().is_empty() || s.contains(['\n', '\r', '\0'])) {
            return Err(err("invalid confirmation preview"));
        }
        format!(",\"deletePreview\":{}", serde_json::to_string(preview)?)
    };
    let remote_prepare_cancel = menu.preparing
        && selection_flow::flow() == "remote"
        && crate::session_config::inputs().text_speedbackup_local_cancel_ack().as_deref() == Ok("1");
    let local_prepare_cancel =
        menu.preparing && selection_flow::local_cancel_ack(&selection_flow::flow());
    let mut config = menu
        .config
        .as_ref()
        .map(|p| Session::new(p, false))
        .transpose()?;
    let mut result = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(speedbackup_native_rs::O_NOFOLLOW_NATIVE)
        .open(output)?;
    let result_meta = result.metadata()?;
    let _lock = if menu.preparing {
        None
    } else {
        Some(editor_lock()?)
    };
    let token = random_hex()?;
    let (listener, host, owner_uid) = ui_bind_with_owner()?;
    listener.set_nonblocking(true)?;
    let mut resume_pending = mode != "--test" && !notify_menu_health(&menu, true);
    let idle_owner = owner_uid.filter(|_| {
        menu.idle_main
            && !menu.info.is_empty()
            && !menu.prompt
            && !menu.preparing
            && !menu.input
            && !menu.confirm
            && !menu.power
            && !menu.multi
    });
    let idle_repair = idle_owner
        .filter(|_| mode != "--test")
        .map(|_| super::super::daemon_health::IdleRepair::open());
    let mut next_owner_check = Instant::now();
    let owner_dir = idle_owner.map(|uid| {
        PathBuf::from(format!(
            "/data/user/{}/io.github.yawasau.speedbackup.webview",
            uid / 100000
        ))
    });
    let origin = format!("unix://{host}");
    let url = format!("{origin}/#{token}");
    let mut _console_page = if menu.power {
        web_console::Page::register_modal(&url)?
    } else {
        web_console::Page::register(
            &url,
            !menu.prompt
                && !menu.preparing
                && !(menu.page == "settings"
                    && crate::session_config::inputs().text_speedbackup_language_return().as_deref() == Ok("1")),
        )?
    };
    let result = (|| -> io::Result<i32> {
        let mut task = if _console_page.is_some() {
            None
        } else {
            match mode {
                "--open" => ReturnTask::capture(Some(&url)),
                "--return" => ReturnTask::capture(None),
                _ => None,
            }
        };
        if !menu.power && mode == "--open" && task.is_none() && _console_page.is_none() {
            return Err(err("無法安全啟動原生選單；請檢查啟動日誌後重試"));
        }
        if announce && _console_page.is_none() {
            terminal_println!("正在開啟原生選單");
        }
        io::stdout().flush()?;
        if menu.preparing {
            fs::write(parent.join("opened"), b"1")?;
        }
        unsafe extern "C" {
            fn getppid() -> i32;
        }
        let owner = unsafe { getppid() };
        let started = Instant::now();
        let mut last = started;
        // The root coordinator owns the deadline; UI visibility and heartbeats do not extend it.
        let power_started = started;
        // A shell can outlive its run leader after update/cleanup. Parent PID alone
        // is not proof that this menu still has a valid destination for its result.
        let mut lifetime_check = Instant::now();
        let mut theme: Option<String> = None;
        let mut native_loaded = false;
        let mut completion_started: Option<Instant> = None;
        let mut health_stream: Option<UiStream> = None;
        let mut otg_stream:Option<UiStream>=None;
        let mut source_search = SourceSearch::default();
        let discovery = lan_discovery::Discovery::default();
        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        let request_wake = RequestWake::new()?;
        let mut preparation_wake = menu.preparing.then(|| {
            speedbackup_native_rs::event_condition::PathWake::new(&[&parent.join("state")])
        });
        let due = Path::new(speedbackup_native_rs::host_path!(
            "/.speedbackup/schedule-due"
        ));
        let mut schedule_wake =
            idle_owner.map(|_| speedbackup_native_rs::event_condition::PathWake::new(&[due]));
        let mut preparation_state = None;
        let active = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        loop {
            if let Some(wake) = schedule_wake.as_mut() {
                wake.drain();
                if due.exists() && web_console::detached_menu() {
                    return Ok(130);
                }
            }
            if let (Some(uid), Some(path)) = (idle_owner, owner_dir.as_ref()) {
                if Instant::now() >= next_owner_check {
                    next_owner_check = Instant::now() + Duration::from_secs(2);
                    let current = fs::symlink_metadata(path)
                        .ok()
                        .filter(|m| m.is_dir())
                        .map(|m| m.uid());
                    if app_owner_replaced(uid, current) {
                        ui_event("menu-lifetime", "idle_main_app_uid_replaced");
                        return Ok(130); // Same Shell exit as cancelling this idle main menu.
                    }
                }
            }
            if menu.preparing {
                let changed = preparation_wake.as_mut().is_some_and(|wake| wake.drain());
                if preparation_state.is_none() || changed {
                    preparation_state =
                        Some(fs::read_to_string(parent.join("state")).unwrap_or_default());
                }
                if let Some(state) = preparation_state.as_ref() {
                    let elapsed = if matches!(state.as_str(), "ready" | "failed") {
                        completion_started
                            .get_or_insert_with(Instant::now)
                            .elapsed()
                    } else {
                        Duration::ZERO
                    };
                    if let Some(rc) = preparation_completion(&state, native_loaded, elapsed) {
                        if !native_loaded {
                            ui_error("preparation-handoff", "native_load_ack_timeout");
                        }
                        if let Some(page) = _console_page.as_mut() {
                            page.return_to_menu();
                        }
                        return Ok(rc);
                    }
                }
            }
            if task.as_mut().is_some_and(ReturnTask::externally_closed) {
                if menu.power {
                    task.take();
                } else {
                    return Ok(130);
                }
            }
            if lifetime_check.elapsed() >= Duration::from_millis(250) {
                lifetime_check = Instant::now();
                if !same_menu_file(parent, &meta)
                    || !same_menu_file(input, &input_meta)
                    || !same_menu_file(output, &result_meta)
                {
                    // Do not navigate or signal another session. Dropping this menu
                    // releases its own flock; Page::drop uses its unique page ID.
                    ui_error("menu-lifetime", "session_files_changed");
                    return Ok(75);
                }
            }
            if unsafe { getppid() } != owner
                || (_console_page.is_none()
                    && (last.elapsed() > Duration::from_secs(900)
                        || started.elapsed() > Duration::from_secs(3600)))
            {
                ui_error("menu-lifetime", "owner_exit_or_timeout");
                if let Some(t) = task.take() {
                    t.finish(false, false);
                }
                return Ok(75);
            }
            if menu.power && power_started.elapsed() >= Duration::from_secs(30) {
                return power_result(&mut result, parent, &meta, &mut task, true);
            }
            use std::sync::atomic::Ordering;
            match listener.accept() {
                Ok((mut stream, _)) => {
                    if active.load(Ordering::Relaxed) < 8 {
                        active.fetch_add(1, Ordering::Relaxed);
                        let active = active.clone();
                        let tx = tx.clone();
                        let wake = request_wake.writer.clone();
                        std::thread::spawn(move || {
                            let req = request(&mut stream);
                            let _ = tx.send((stream, req));
                            let _ = wake.send(&[1]);
                            active.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
            let (mut stream, req) = match rx.try_recv() {
                Ok(v) => v,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    request_wake.wait_with(
                        &listener,
                        preparation_wake
                            .as_ref()
                            .or(schedule_wake.as_ref())
                            .and_then(|w| w.fd()),
                    )?;
                    continue;
                }
                Err(_) => return Err(err("menu request channel closed")),
            };
            let mut req = match req {
                Ok(r) => r,
                Err(e) if e.kind() == io::ErrorKind::ConnectionAborted => continue,
                Err(_) => {
                    let _ = respond(&mut stream, "400 Bad Request", "text/plain", "請求格式錯誤");
                    continue;
                }
            };
            if req.headers.get("host") != Some(&host)
                || req.headers.get("origin").is_some_and(|o| o != &origin)
                || (req.path.starts_with("/api/")
                    && req
                        .headers
                        .get("sec-fetch-site")
                        .is_some_and(|s| !matches!(s.as_str(), "same-origin" | "none")))
            {
                let _ = respond(&mut stream, "403 Forbidden", "text/plain", "來源不符");
                continue;
            }
            if req.headers.get("x-speedbackup-token") != Some(&token) {
                let _ = respond(&mut stream, "403 Forbidden", "text/plain", "憑證無效");
                continue;
            }
            if req.method == "GET" && req.path == "/api/session" && req.body.is_empty() {
                let _ = respond(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    r#"{"protocol":1,"kind":"menu","native":true}"#,
                );
                continue;
            }
            // native-open is emitted after NativeMenuPage.load has consumed its APIs.
            // An "opened" file only means listening, not that Android loaded the page.
            if menu.preparing
                && req.method == "POST"
                && req.path == "/api/diagnostic"
                && req.body == "native-open"
            {
                native_loaded = true;
            }
            if appearance_request(&mut stream, &req) {
                continue;
            }
            if menu.health && menu.config.is_some() && req.path.starts_with("/api/discovery") {
                let mut activated = false;
                let result = (|| -> io::Result<()> {
                    if req.method != "POST" {
                        return Err(err("搜尋請求無效"));
                    }
                    if req.path == "/api/discovery-stop" {
                        discovery.stop(&req.body);
                        return respond(&mut stream, "200 OK", "text/plain", "");
                    }
                    if req.path == "/api/discovery-target-stop" {
                        discovery.stop_target(&req.body);
                        return respond(&mut stream, "200 OK", "text/plain", "");
                    }
                    // Verification proof and revision guard local commits, even if the LAN changes afterwards.
                    if matches!(
                        req.path.as_str(),
                        "/api/discovery" | "/api/discovery-target"
                    ) && menu.health_state()["lanAvailable"] != true
                    {
                        return Err(err("未連接區域網路"));
                    }
                    match req.path.as_str() {
                        "/api/discovery" => discovery.start(stream.try_clone()?, &req.body),
                        "/api/discovery-target" => discovery.target_config(
                            stream.try_clone()?,
                            req.body.clone(),
                            menu.config.clone(),
                        ),
                        "/api/discovery-save" => {
                            let mut value = serde_json::from_str(&req.body)?;
                            discovery.fill_saved(&mut value)?;
                            if !discovery.verified(&value) {
                                return Err(err("請先驗證連線，再儲存帳密"));
                            }
                            let activate = value["activateRemote"] == true;
                            if activate
                                && (!menu.idle_main
                                    || menu.info.is_empty()
                                    || (menu.health_local
                                        && !menu.roles.get("0").is_some_and(|r| r == "back")))
                            {
                                return Err(err("此選單無法切換備份位置"));
                            }
                            let mut saved = value.clone();
                            if let Some(id) = discovery.bind_login(&value) {
                                saved["identity"] = serde_json::json!(id);
                            }
                            web_connection::save(
                                menu.config
                                    .as_ref()
                                    .ok_or(std::io::ErrorKind::InvalidData)?,
                                &saved.to_string(),
                            )?;
                            discovery.remember_login(&value);
                            activated = activate;
                            config = menu
                                .config
                                .as_ref()
                                .map(|p| Session::new(p, false))
                                .transpose()?;
                            if let Ok(dir) = crate::session_config::inputs().text_speedbackup_remote_health_dir() {
                                let _ =
                                    super::super::remote_health::event(Path::new(&dir), "refresh");
                            }
                            respond(&mut stream, "200 OK", "text/plain", "連線設定已儲存")
                        }
                        _ => Err(err("未知搜尋操作")),
                    }
                })();
                if activated {
                    if let Some(page) = _console_page.as_mut() {
                        page.return_to_menu();
                    }
                    if let Some(t) = task.take() {
                        t.finish(true, false);
                    }
                    return Ok(12);
                }
                if let Err(e) = result {
                    let _ = respond(&mut stream, "409 Conflict", "text/plain", &e.to_string());
                }
                continue;
            }
            if menu.health && req.path == "/api/connection-revision" && req.method == "GET" {
                let result = menu
                    .config
                    .as_ref()
                    .ok_or_else(|| err("缺少設定"))
                    .and_then(|p| Session::new(p, false))
                    .and_then(|s| super::super::sha256_reader_hex(s.original.as_bytes()));
                match result {
                    Ok(revision) => {
                        let _ = respond(&mut stream, "200 OK", "text/plain", &revision);
                    }
                    Err(e) => {
                        let _ = respond(&mut stream, "409 Conflict", "text/plain", &e.to_string());
                    }
                }
                continue;
            }
            if req.method == "POST" && req.path == "/api/browse-path" && menu.idle_main {
                let result = (|| -> io::Result<String> {
                    let fields: Vec<_> = req.body.split('\n').collect();
                    if !(4..=7).contains(&fields.len()) || fields[1] != "Output_path" {
                        return Err(err("目錄請求無效"));
                    }
                    let offset = fields[2].parse().map_err(|_| err("頁碼無效"))?;
                    if let Some(kind) = fields[0].strip_prefix("source:") {
                        if kind != "catalog" && !menu.sources.values().any(|v| v == kind) {
                            return Err(err("未知備份類型"));
                        }
                        let restore = menu.health_local || kind == "restore-settings";
                        return source_search.page(
                            if kind == "restore-settings" {
                                "settings"
                            } else {
                                kind
                            },
                            fields[3],
                            offset,
                            restore,
                        );
                    }
                    if fields[0] != "backup" {
                        return Err(err("目錄請求無效"));
                    }
                    let show_hidden = fields.get(4).is_some_and(|v| *v == "1");
                    let sort_by = fields.get(5).copied().unwrap_or("name");
                    let sort_desc = fields.get(6).is_some_and(|v| *v == "1");
                    picker_listing(
                        Path::new("/sdcard"),
                        fields[3],
                        offset,
                        false,
                        show_hidden,
                        sort_by,
                        sort_desc,
                    )
                })();
                match result {
                    Ok(body) => {
                        let _ = respond(&mut stream, "200 OK", "application/json", &body);
                    }
                    Err(e) => {
                        let _ =
                            respond(&mut stream, "400 Bad Request", "text/plain", &e.to_string());
                    }
                }
                continue;
            }
            if req.method == "POST" && req.path == "/api/picker-manage" && menu.idle_main {
                let result = (|| -> io::Result<String> {
                    let fields: Vec<_> = req.body.split('\n').collect();
                    if fields.len() != 3 {
                        return Err(err("目錄操作請求無效"));
                    }
                    picker_manage(fields[0], fields[1], fields[2])
                })();
                match result {
                    Ok(body) => {
                        let _ = respond(&mut stream, "200 OK", "text/plain", &body);
                    }
                    Err(e) => {
                        let _ =
                            respond(&mut stream, "400 Bad Request", "text/plain", &e.to_string());
                    }
                }
                continue;
            }
            if req.path == "/api/guide-settings"
                && menu.idle_main
                && matches!(req.method.as_str(), "GET" | "POST")
            {
                let result = (|| -> io::Result<String> {
                    let path = menu.config.as_ref().ok_or_else(|| err("缺少共用配置"))?;
                    let state = Session::new(path, false)?;
                    let write = req.method == "POST";
                    let output = super::super::web_settings::guide(
                        &state.original,
                        write.then_some(req.body.as_str()),
                    )?;
                    if write {
                        state.save_text(&output)?;
                        return Ok("{}".into());
                    }
                    Ok(output)
                })();
                match result {
                    Ok(body) => {
                        let _ = respond(&mut stream, "200 OK", "application/json", &body);
                    }
                    Err(e) => {
                        let _ =
                            respond(&mut stream, "400 Bad Request", "text/plain", &e.to_string());
                    }
                }
                continue;
            }
            if req.method == "GET" && req.path == "/api/settings-export" && menu.idle_main {
                let result = (|| -> io::Result<String> {
                    let path = menu.config.as_ref().ok_or_else(|| err("缺少共用配置"))?;
                    let state = Session::new(path, false)?;
                    super::super::web_settings::compact(&state.original)
                })();
                match result {
                    Ok(body) => {
                        let _ = respond(&mut stream, "200 OK", "application/json", &body);
                    }
                    Err(e) => {
                        let _ =
                            respond(&mut stream, "400 Bad Request", "text/plain", &e.to_string());
                    }
                }
                continue;
            }
            if req.method == "POST" && req.path == "/api/settings-import" && menu.idle_main {
                let result = (|| -> io::Result<()> {
                    if req.body.len() > 262144 {
                        return Err(err("設定檔過大"));
                    }
                    let path = menu.config.as_ref().ok_or_else(|| err("缺少共用配置"))?;
                    let state = Session::new(path, false)?;
                    let merged = super::super::runtime_conf::merge_import_text(
                        &state.original,
                        &req.body,
                        false,
                    )?;
                    state.save_text(&merged)?;
                    if let Ok(dir) = crate::session_config::inputs().text_speedbackup_remote_health_dir() {
                        if otg::key().is_empty(){let _ = super::super::remote_health::event(Path::new(&dir), "refresh");}
                    }
                    Ok(())
                })();
                match result {
                    Ok(()) => {
                        let _ = respond(&mut stream, "200 OK", "text/plain", "imported");
                    }
                    Err(e) => {
                        let _ =
                            respond(&mut stream, "400 Bad Request", "text/plain", &e.to_string());
                    }
                }
                continue;
            }
            if menu.idle_main && menu.health && req.path=="/api/otg-events" && req.method=="GET" && crate::session_config::current().schedule_id.is_empty(){
                if let Some(old)=otg_stream.take(){let _=old.shutdown(std::net::Shutdown::Both);}
                otg_stream=Some(stream.try_clone()?);
                std::thread::spawn(move ||{let _=otg::observe(stream);});
                continue;
            }
            if menu.idle_main && menu.health && req.path=="/api/otg" && crate::session_config::current().schedule_id.is_empty(){
                let filter=crate::session_config::options().opt_mount_point();
                if req.method=="GET" {
                    match otg::list(filter){
                        Ok(drives)=>{
                            let items:Vec<_>=drives.iter().map(|d|serde_json::json!({"key":d.key,"name":Path::new(&d.path).file_name().and_then(|n|n.to_str()),"kind":d.kind,"free":d.available,"total":d.total})).collect();
                            let _=respond(&mut stream,"200 OK","application/json",&serde_json::json!({"drives":items}).to_string());
                        }
                        Err(_)=>{let _=respond(&mut stream,"409 Conflict","text/plain","OTG 隨身碟無法使用");}
                    }
                    continue;
                }
                if req.method=="POST" && req.headers.get("content-type").is_some_and(|v|v=="text/plain;charset=UTF-8")
                    && ((req.body=="off" && !otg::key().is_empty()) || otg::resolve(&req.body,filter).is_ok()){
                    let current=fs::symlink_metadata(parent)?;
                    if (meta.dev(),meta.ino())!=(current.dev(),current.ino()){return Err(err("menu directory changed"))}
                    writeln!(result,"otg\n{}",req.body)?;
                    result.sync_all()?;
                    let _=respond(&mut stream,"200 OK","text/plain","已選擇，正在執行。");
                    if let Some(page)=_console_page.as_mut(){page.return_to_menu();}
                    if let Some(t)=task.take(){t.finish(true,false);}
                    return Ok(0)
                }
                let _=respond(&mut stream,"409 Conflict","text/plain","OTG 隨身碟無法使用");
                continue;
            }
            if menu.idle_main && !otg::key().is_empty() && req.path=="/api/choose" && otg::active().is_err(){
                let _=respond(&mut stream,"409 Conflict","text/plain","OTG 隨身碟無法使用");
                continue;
            }
            if req.method == "GET" && req.path == "/api/backup-stats" && menu.idle_main {
                static STATS_INFLIGHT: std::sync::atomic::AtomicUsize =
                    std::sync::atomic::AtomicUsize::new(0);
                use std::sync::atomic::Ordering;
                if STATS_INFLIGHT.fetch_add(1, Ordering::AcqRel) >= 2 {
                    STATS_INFLIGHT.fetch_sub(1, Ordering::AcqRel);
                    let _ = respond(
                        &mut stream,
                        "200 OK",
                        "application/json",
                        &serde_json::json!({"ok":false,"error":"掃描進行中"}).to_string(),
                    );
                    continue;
                }
                struct StatsGuard;
                impl Drop for StatsGuard {
                    fn drop(&mut self) {
                        STATS_INFLIGHT.fetch_sub(1, Ordering::AcqRel);
                    }
                }
                let conf = menu.config.clone();
                let leaf = menu.backup_leaf.clone();
                let restore_root = menu.restore_root();
                std::thread::spawn(move || {
                    let _guard = StatsGuard;
                    let mut bg_stream = stream;
                    let result = match conf {
                        Some(path) => collect_backup_stats(&path, &leaf, restore_root.as_deref()),
                        None => Err(err("缺少共用配置")),
                    };
                    match result {
                        Ok(body) => {
                            let _ = reply_stats(&mut bg_stream, &body);
                        }
                        Err(e) => {
                            let _ = reply_stats(
                                &mut bg_stream,
                                &serde_json::json!({"ok":false,"error":e.to_string()}).to_string(),
                            );
                        }
                    }
                });
                continue;
            }
            if req.method == "GET" && req.path == "/api/local-backup-sets" && menu.idle_main {
                let result = (|| -> io::Result<String> {
                    let path = menu.config.as_ref().ok_or_else(|| err("缺少共用配置"))?;
                    let state = Session::new(path, false)?;
                    let fields = super::super::web_settings::parse(&state.original)?;
                    let destination = fields
                        .iter()
                        .find(|f| f.key == "Output_path" && !f.value.is_empty())
                        .ok_or_else(|| err("請先選擇本地備份目錄"))?;
                    let root = path
                        .parent()
                        .ok_or_else(|| err("配置路徑無效"))?
                        .join("work")
                        .join(&destination.value);
                    let sets = local_backup_sets(&root)?;
                    Ok(serde_json::json!({"count":sets.len(),"names":sets.iter().take(12).collect::<Vec<_>>()}).to_string())
                })();
                match result {
                    Ok(body) => {
                        let _ = respond(&mut stream, "200 OK", "application/json", &body);
                    }
                    Err(e) => {
                        let _ =
                            respond(&mut stream, "400 Bad Request", "text/plain", &e.to_string());
                    }
                }
                continue;
            }
            // Request-local only. Do not invalidate the current proof before
            // /api/choose performs its final live gate.
            let mut pending_destination = None;
            if req.path == "/api/backup-location"
                && menu.health
                && (!menu.health_local
                    || (menu.idle_main && menu.roles.get("0").is_some_and(|role| role == "back")))
                && !menu.info.is_empty()
            {
                let change = req.method == "POST";
                let mut next_choice = None;
                let outcome = (|| -> io::Result<String> {
                    let path = menu
                        .config
                        .as_ref()
                        .filter(|p| {
                            matches!(
                                p.file_name().and_then(|v| v.to_str()),
                                Some("backup_settings.json" | "backup_settings.conf")
                            )
                        })
                        .ok_or_else(|| err("此選單無法切換備份位置"))?;
                    let state = Session::new(path, false)?;
                    let revision = super::super::sha256_reader_hex(state.original.as_bytes())?;
                    if req.method == "GET" {
                        let fields = super::super::web_settings::parse(&state.original)?;
                        let destination = fields
                            .iter()
                            .find(|f| f.key == "Output_path")
                            .map(|f| f.value.as_str())
                            .unwrap_or("");
                        let stream = fields.iter().any(|f| {
                            f.key == "remote_stream"
                                && (f.value == "1" || f.value.eq_ignore_ascii_case("true"))
                        });
                        let keep = !stream
                            && fields.iter().any(|f| {
                                f.key == "remote_keep_local"
                                    && (f.value == "1" || f.value.eq_ignore_ascii_case("true"))
                            });
                        let protocol = fields
                            .iter()
                            .find(|f| f.key == "remote_type")
                            .map(|f| f.value.as_str())
                            .unwrap_or("");
                        let configured = matches!(protocol, "smb" | "webdav")
                            && fields.iter().any(|f| {
                                f.key == format!("{protocol}_url") && !f.value.trim().is_empty()
                            });
                        return Ok(serde_json::json!({"remoteConfigured":configured,"keepLocal":keep,"value":super::super::web_settings::backup_location(&state.original)?,"revision":revision,"destination":destination}).to_string());
                    }
                    if !change
                        || !req
                            .headers
                            .get("content-type")
                            .is_some_and(|v| v == "text/plain;charset=UTF-8")
                    {
                        return Err(err("備份位置請求無效"));
                    }
                    let request: serde_json::Value = serde_json::from_str(&req.body)?;
                    if !otg::key().is_empty()
                        && (!menu.idle_main || request["leaveOtg"].as_str() != Some(otg::key())
                            || request.get("continueChoice").is_some())
                    {
                        return Err(err("設定已變更，請重新開啟選擇"));
                    }
                    if request["revision"].as_str() != Some(revision.as_str()) {
                        return Err(err("設定已變更，請重新開啟選擇"));
                    }
                    let output = super::super::web_settings::set_backup_location(
                        &state.original,
                        request["value"].as_str().unwrap_or(""),
                    )?;
                    let output = match request.get("destination") {
                        Some(v)
                            if request["value"] == "local"
                                || (request["value"] == "remote"
                                    && super::super::web_settings::backup_location(
                                        &state.original,
                                    )? == "remote") =>
                        {
                            let raw = v.as_str().ok_or_else(|| err("目錄無效"))?;
                            let selected = Path::new(raw);
                            if !selected.is_absolute() || !selected.is_dir() {
                                return Err(err("目錄不存在"));
                            }
                            let destination = picker_directory(Path::new("/sdcard"), raw)?;
                            // Browsing FAT32 is fine, using it as a backup destination is not.
                            if let Some(volume) = otg::picker_volume(&destination) {
                                let drives = otg::list(crate::session_config::options().opt_mount_point())?;
                                let drive = drives.iter().find(|d| Path::new(&d.path) == volume)
                                    .ok_or_else(|| err("OTG 隨身碟無法使用"))?;
                                if drive.kind == "vfat" {
                                    return Err(err("隨身碟檔案系統 vfat 不支援單檔超過 4 GB，請格式化為 exFAT"));
                                }
                            }
                            super::super::web_settings::set_local_destination(
                                &output,
                                &destination,
                            )?
                        }
                        Some(_) => return Err(err("只有本地備份可選目錄")),
                        None => output,
                    };
                    if let Some(next) = request.get("continueChoice") {
                        let id = next.as_str().ok_or_else(|| err("功能選擇無效"))?;
                        let role = menu.remote.get(id).map(String::as_str);
                        let backup = role == Some("backup")
                            && menu
                                .group_ids
                                .get(id)
                                .is_some_and(|group| group == "backup");
                        let local =
                            request["value"] == "local" && (backup || role == Some("local"));
                        let parsed_fields = super::super::web_settings::parse(&state.original)?;
                        let stream_backup = parsed_fields.iter().any(|f| {
                            f.key == "remote_stream"
                                && (f.value == "1" || f.value.eq_ignore_ascii_case("true"))
                        });
                        let keep_backup = backup
                            && !stream_backup
                            && parsed_fields.iter().any(|f| {
                                f.key == "remote_keep_local"
                                    && (f.value == "1" || f.value.eq_ignore_ascii_case("true"))
                            });
                        let download = request["value"] == "remote"
                            && (keep_backup
                                || (role == Some("only")
                                    && menu
                                        .icons
                                        .get(id)
                                        .is_some_and(|v| v == "download-restore")));
                        if !menu.idle_main
                            || !(local || download)
                            || request.get("destination").is_none()
                            || menu.selection(id).is_none()
                            || !menu.allowed(id)
                        {
                            return Err(err("無法繼續所選功能，請重新選擇"));
                        }
                        if role == Some("local") {
                            let dir = picker_directory(
                                Path::new("/sdcard"),
                                request["destination"].as_str().unwrap_or(""),
                            )?;
                            if !source_matches(&dir, "catalog", false)? {
                                return Err(err("此路徑不含備份資料夾"));
                            }
                        }
                        next_choice = Some(id.to_owned());
                        if download && output != state.original {
                            pending_destination = Some((state, output));
                            return Ok(String::new());
                        }
                    }
                    state.save_text(&output)?;
                    if read(path)?.0 != output {
                        return Err(err("設定已寫入但隨後變更，請重新確認"));
                    }
                    Ok("設定已儲存，正在重新載入選單".into())
                })();
                match outcome {
                    Err(e) => {
                        let _ = respond(&mut stream, "409 Conflict", "text/plain", &e.to_string());
                        continue;
                    }
                    Ok(_) if next_choice.is_some() => {
                        // Dispatch through the same validated receipt path as a normal tap.
                        req.path = "/api/choose".into();
                        req.body = match next_choice {
                            Some(v) => v,
                            None => continue,
                        };
                    }
                    Ok(text) => {
                        let _ = respond(&mut stream, "200 OK", "text/plain", &text);
                        if change {
                            if let Some(page) = _console_page.as_mut() {
                                page.return_to_menu();
                            }
                            if let Some(t) = task.take() {
                                t.finish(true, false);
                            }
                            return Ok(12);
                        }
                        continue;
                    }
                }
            }
            if req.path == LANGUAGE_PATH {
                if req.method == "POST" {
                    config = menu
                        .config
                        .as_ref()
                        .map(|p| Session::new(p, false))
                        .transpose()?;
                }
                language_request(&mut stream, &req, config.as_mut(), None);
                continue;
            }
            // If the nonblocking control queue was full at bind, retry only
            // from this menu's own authenticated refresh or stream handshake.
            if resume_pending
                && matches!(
                    (req.method.as_str(), req.path.as_str()),
                    ("GET", "/api/remote-health") | ("POST", "/api/remote-refresh")
                )
            {
                resume_pending = !notify_menu_health(&menu, true);
            }
            if menu.health && req.path == "/api/remote-health" && req.method == "GET" {
                if let (Some(conf), Ok(dir)) = (
                    menu.config.clone(),
                    crate::session_config::inputs().text_speedbackup_remote_health_dir(),
                ) {
                    // One subscription per menu; replace old foreground stream.
                    if let Some(old) = health_stream.take() {
                        let _ = old.shutdown(std::net::Shutdown::Both);
                    }
                    health_stream = stream.try_clone().ok();
                    let leaf = menu.backup_leaf.clone();
                    let restore_root = menu.restore_root();
                    let repair = idle_repair.as_ref().map(|p| p.observer());
                    std::thread::spawn(move || {
                        let _ = super::super::remote_health::stream_with(
                            stream,
                            conf,
                            PathBuf::from(dir),
                            |v| {
                                if let Some(check) = &repair {
                                    check(v)
                                }
                                display_health(v, &leaf, restore_root.as_deref())
                            },
                        );
                    });
                    continue;
                }
            }
            if menu.health
                && req.path == "/api/remote-refresh"
                && req.method == "POST"
                && req.body.is_empty()
            {
                if let Ok(dir) = crate::session_config::inputs().text_speedbackup_remote_health_dir() {
                    let _ = super::super::remote_health::event(Path::new(&dir), "refresh");
                }
                let _ = respond(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    &menu.health_state().to_string(),
                );
                continue;
            }
            let mut manage_key = None;
            if menu.idle_main
                && req.method == "POST"
                && matches!(req.path.as_str(), "/api/choose" | "/api/choose-source")
                && req
                    .body
                    .lines()
                    .next()
                    .is_some_and(|id| menu.sources.get(id).is_some_and(|kind| kind == "manage"))
            {
                let fields: Vec<_> = req.body.split('\n').collect();
                let key = fields
                    .get(1)
                    .and_then(|s| s.strip_prefix("target:"))
                    .unwrap_or("");
                if fields.len() != if req.path == "/api/choose" { 2 } else { 3 }
                    || key.len() != 64
                    || menu.health_state()["targetKey"] != key
                {
                    let _ = respond(
                        &mut stream,
                        "409 Conflict",
                        "text/plain",
                        "備份位置已變更，請重新選擇",
                    );
                    continue;
                }
                manage_key = Some(key.to_owned());
                req.body = if fields.len() == 2 {
                    fields[0].to_owned()
                } else {
                    format!("{}\n{}", fields[0], fields[2])
                };
            }
            let mut selected_source = None;
            if req.path == "/api/choose-source" && req.method == "POST" && menu.idle_main {
                let Some((id, raw)) = req.body.split_once('\n') else {
                    let _ = respond(&mut stream, "400 Bad Request", "text/plain", "目錄請求無效");
                    continue;
                };
                if !menu.sources.contains_key(id)
                    || !menu.allowed(id)
                    || menu.health_state()["protocol"] != "local"
                {
                    let _ = respond(
                        &mut stream,
                        "409 Conflict",
                        "text/plain",
                        "功能或備份位置已變更",
                    );
                    continue;
                }
                selected_source = Some(raw.to_owned());
                req.body = id.to_owned();
                req.path = "/api/choose".into();
            }
            match (req.method.as_str(), req.path.as_str()) {
                ("GET", "/api/licenses") => {
                    let _ = respond(
                        &mut stream,
                        "200 OK",
                        "application/json",
                        include_str!("../open_source_licenses.json"),
                    );
                }
                ("POST", "/api/countdown") if menu.power && req.body.is_empty() => {
                    let remaining = 30000u128.saturating_sub(power_started.elapsed().as_millis());
                    let _ = respond(
                        &mut stream,
                        "200 OK",
                        "application/json",
                        &format!("{{\"remainingMs\":{remaining}}}"),
                    );
                }
                ("GET", "/api/menu") => {
                    let mut data = menu.json();
                    data.pop();
                    data.push_str(&preview_json);
                    let sched = if menu.idle_main {
                        format!(",\"schedule\":{}", super::super::schedule::status_json())
                    } else {
                        String::new()
                    };
                    match crate::session_config::inputs().text_sb_nav_branch().as_deref() {
                        Ok("manage") => data.push_str(",\"navBranch\":\"manage\""),
                        Ok("diagnostics") => data.push_str(",\"navBranch\":\"diagnostics\""),
                        _ => (),
                    }
                    data.push_str(&format!(
                        ",\"preparing\":{},\"managed\":{}{}}}",
                        menu.preparing,
                        _console_page.is_some(),
                        sched
                    ));
                    let _ = respond(&mut stream, "200 OK", "application/json", &data);
                }
                ("GET", path)
                    if menu.idle_main
                        && (path == "/api/schedule-history"
                            || path.starts_with("/api/schedule-history-log?")) =>
                {
                    let query = path.split_once('?').map(|(_, q)| q);
                    match super::super::schedule::history::query(query) {
                        Ok(data) => {
                            let _ = respond(
                                &mut stream,
                                "200 OK",
                                "application/json",
                                &data.to_string(),
                            );
                        }
                        Err(_) => {
                            let _ = respond(
                                &mut stream,
                                "400 Bad Request",
                                "text/plain",
                                "無法讀取排程紀錄",
                            );
                        }
                    }
                }
                ("GET", "/api/schedule") if menu.idle_main => {
                    let _ = respond(
                        &mut stream,
                        "200 OK",
                        "application/json",
                        &super::super::schedule::status_json().to_string(),
                    );
                }
                ("POST", "/api/schedule-pick") if menu.idle_main && req.body.len() == 36 => {
                    match super::super::schedule::prepare_pick(&req.body) {
                        Ok(v) => {
                            let _ =
                                respond(&mut stream, "200 OK", "application/json", &v.to_string());
                        }
                        Err(e) => {
                            let _ = respond(
                                &mut stream,
                                "400 Bad Request",
                                "text/plain",
                                &e.to_string(),
                            );
                        }
                    }
                }
                ("POST", "/api/schedule-import") if menu.idle_main && req.body.len() == 36 => {
                    match super::super::schedule::import_main_list(&req.body) {
                        Ok(v) => {
                            let _ =
                                respond(&mut stream, "200 OK", "application/json", &v.to_string());
                        }
                        Err(e) => {
                            let _ = respond(
                                &mut stream,
                                "400 Bad Request",
                                "text/plain",
                                &e.to_string(),
                            );
                        }
                    }
                }
                ("POST", "/api/schedule") if menu.idle_main && req.body.len() <= 4096 => {
                    match super::super::schedule::save_from_json(&req.body) {
                        Ok(v) => {
                            let _ =
                                respond(&mut stream, "200 OK", "application/json", &v.to_string());
                        }
                        Err(e) => {
                            let _ = respond(
                                &mut stream,
                                "400 Bad Request",
                                "text/plain",
                                &e.to_string(),
                            );
                        }
                    }
                }
                ("GET", "/api/theme") => {
                    if theme.is_none() {
                        theme = Some(read_theme().unwrap_or_else(|_| "{}".into()));
                    }
                    let _ = respond(
                        &mut stream,
                        "200 OK",
                        "application/json",
                        theme.as_deref().unwrap_or("{}"),
                    );
                }
                ("POST", "/api/input")
                    if menu.input
                        && req
                            .headers
                            .get("content-type")
                            .is_some_and(|v| v == "text/plain;charset=UTF-8")
                        && req.body.len() <= 2048
                        && !req.body.chars().any(|c| c.is_control()) =>
                {
                    let visible = fs::symlink_metadata(parent)?;
                    if (meta.dev(), meta.ino()) != (visible.dev(), visible.ino()) {
                        return Err(err("menu directory changed"));
                    }
                    result.write_all(format!("{}\n", req.body).as_bytes())?;
                    result.sync_all()?;
                    if crate::session_config::inputs().text_sb_diagnostic_prompt().as_deref() == Ok("1") {
                        if let Some(page) = _console_page.as_mut() {
                            page.return_to_menu();
                        }
                    }
                    let _ = respond(&mut stream, "200 OK", "text/plain", "已確認輸入。");
                    if let Some(t) = task.take() {
                        if !t.finish(true, true) {
                            return Ok(130);
                        }
                    }
                    return Ok(0);
                }
                ("POST", "/api/choose")
                    if !menu.input
                        && req
                            .headers
                            .get("content-type")
                            .is_some_and(|v| v == "text/plain;charset=UTF-8")
                        && menu.selection(&req.body).is_some() =>
                {
                    if let Err(e) = commit_choice(menu.allowed(&req.body), pending_destination) {
                        let _ = respond(&mut stream, "409 Conflict", "text/plain", &e.to_string());
                        continue;
                    }
                    if menu.preparing {
                        let sent = respond(&mut stream, "200 OK", "text/plain", "已取消").is_ok();
                        if remote_prepare_cancel || local_prepare_cancel {
                            if sent
                                && _console_page
                                    .as_mut()
                                    .is_some_and(|page| page.acknowledge_remote_cancel())
                            {
                                // Only this private preparation directory has a matching reader.
                                if remote_prepare_cancel {
                                    let _ = OpenOptions::new()
                                        .write(true)
                                        .create_new(true)
                                        .mode(0o600)
                                        .open(parent.join("cancel-read"));
                                }
                                return Ok(21);
                            }
                            return Ok(130);
                        }
                        if let Some(page) = _console_page.as_mut() {
                            page.cancel_selection();
                        }
                        if let Some(t) = task.take() {
                            if !t.finish(true, false) {
                                return Ok(130);
                            }
                        }
                        return Ok(130);
                    }
                    if menu.power {
                        let send = req.body == "1";
                        let _ = respond(
                            &mut stream,
                            "200 OK",
                            "text/plain",
                            if send {
                                "已確認，正在檢查是否可以送出關機請求。"
                            } else {
                                "已取消本次電腦關機。"
                            },
                        );
                        return power_result(&mut result, parent, &meta, &mut task, send);
                    }
                    let mut receipt = match menu.selection(&req.body) {
                        Some(v) => v,
                        None => continue,
                    };
                    if let Some(kind) = menu
                        .sources
                        .get(&req.body)
                        .filter(|_| menu.idle_main && menu.health_state()["protocol"] == "local")
                    {
                        match menu.operation_source(kind, selected_source.as_deref()) {
                            Ok(Some(path)) => {
                                receipt.push('\n');
                                receipt.push_str(match path.to_str() {
                                    Some(v) => v,
                                    None => continue,
                                });
                            }
                            Ok(None) => {
                                if !otg::key().is_empty(){
                                    let _=respond(&mut stream,"409 Conflict","text/plain","此目錄尚無備份");
                                    continue;
                                }
                                let start = selected_source
                                    .or_else(|| {
                                        if menu.health_local {
                                            menu.info
                                                .iter()
                                                .find(|(id, _, _)| id == "script-path")
                                                .map(|(_, _, p)| p.clone())
                                        } else {
                                            menu.config
                                                .as_ref()
                                                .and_then(|p| Session::new(p, false).ok())
                                                .and_then(|c| {
                                                    super::super::web_settings::parse(&c.original)
                                                        .ok()
                                                })
                                                .and_then(|f| {
                                                    f.into_iter()
                                                        .find(|v| v.key == "Output_path")
                                                        .map(|v| v.value)
                                                })
                                        }
                                    })
                                    .unwrap_or_default();
                                let _ = respond(
                                    &mut stream,
                                    "200 OK",
                                    "text/plain",
                                    &format!("LOCAL_SOURCE_MISSING\n{start}"),
                                );
                                continue;
                            }
                            Err(e) => {
                                let _ = respond(
                                    &mut stream,
                                    "409 Conflict",
                                    "text/plain",
                                    &e.to_string(),
                                );
                                continue;
                            }
                        }
                    } else if selected_source.is_some() {
                        let _ =
                            respond(&mut stream, "409 Conflict", "text/plain", "備份位置已變更");
                        continue;
                    }
                    if menu.sources.get(&req.body).is_some_and(|s| s == "manage") {
                        let health = menu.health_state();
                        let protocol = health["protocol"].as_str().unwrap_or("").to_owned();
                        let key = menu
                            .config
                            .as_deref()
                            .map(super::super::remote_health::target_key)
                            .unwrap_or_default();
                        if key.len() != 64
                            || manage_key.as_deref()
                                != Some(
                                    displayed_target_key(
                                        &key,
                                        &menu.backup_leaf,
                                        menu.restore_root().as_deref(),
                                    )
                                    .as_str(),
                                )
                            || !matches!(protocol.as_str(), "local" | "smb" | "webdav")
                            || !menu.allowed_with_health(&req.body, &health)
                            || ((protocol == "local") != receipt.contains('\n'))
                        {
                            let _ = respond(
                                &mut stream,
                                "409 Conflict",
                                "text/plain",
                                "備份位置已變更，請重新選擇",
                            );
                            continue;
                        }
                        if protocol != "local" {
                            receipt.push('\n');
                        }
                        receipt.push_str(&format!("\n{protocol}\n{key}\n{}", menu.backup_leaf));
                    }
                    notify_menu_health(&menu, false);
                    let visible = fs::symlink_metadata(parent)?;
                    if (meta.dev(), meta.ino()) != (visible.dev(), visible.ino()) {
                        return Err(err("menu directory changed"));
                    }
                    // Receipt is created before serving; never accept a path or command from HTTP.
                    result.write_all(format!("{receipt}\n").as_bytes())?;
                    result.sync_all()?;
                    let _ = respond(&mut stream, "200 OK", "text/plain", "已選擇，正在執行。");
                    let main_menu = !menu.info.is_empty();
                    let parent_return =
                        req.body == "0" && menu.roles.get("0").is_some_and(|role| role == "back");
                    let leave = main_menu && req.body == "0" && !parent_return;
                    let background = !parent_return && !menu.foreground.contains(&req.body);
                    if !background
                        || (menu.idle_main
                            && menu_session::card_choice(menu.health_local, &req.body))
                        || crate::session_config::inputs().text_sb_diagnostic_prompt().as_deref() == Ok("1")
                    {
                        if let Some(page) = _console_page.as_mut() {
                            page.return_to_menu();
                        }
                    }
                    // Returning from a submenu is a direct page handoff, not a log review.
                    if !main_menu && !menu.confirm && req.body == "0" {
                        if let Some(page) = _console_page.as_mut() {
                            page.return_to_menu();
                        }
                    }
                    if let Some(t) = task.take() {
                        if !t.finish(!leave, background) {
                            return Ok(130);
                        }
                    }
                    return Ok(0);
                }
                ("POST", "/api/prepare-apk-update")
                    if idle_owner.is_some() && _console_page.is_some() && req.body.is_empty() =>
                {
                    let id = crate::session_config::options().opt_speedbackup_debug_session().to_owned();
                    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                        let _ = respond(
                            &mut stream,
                            "409 Conflict",
                            "text/plain",
                            "無法確認目前工作階段",
                        );
                        continue;
                    }
                    let supervisor = crate::session_config::inputs().text_speedbackup_console_owner()
                        .ok()
                        .and_then(|v| v.parse::<u32>().ok());
                    let Some(pid) = supervisor.filter(|v| *v > 1) else {
                        let _ = respond(
                            &mut stream,
                            "409 Conflict",
                            "text/plain",
                            "無法確認後端程序",
                        );
                        continue;
                    };
                    let ticket = serde_json::json!({"session":id,"supervisor":pid}).to_string();
                    respond_inner(&mut stream, "200 OK", "application/json", &ticket)?;
                    return Ok(13);
                }
                ("POST", "/api/cancel") if req.body.is_empty() => {
                    if menu.info.is_empty() && !menu.power && !menu.input && !menu.confirm {
                        if let Some(page) = _console_page.as_mut() {
                            page.return_to_menu();
                        }
                    }
                    let _ = respond(&mut stream, "200 OK", "text/plain", "已離開選單。");
                    if let Some(t) = task.take() {
                        if !t.finish(
                            !menu.power && menu.info.is_empty(),
                            !menu.power && !menu.foreground.contains("0"),
                        ) {
                            return Ok(130);
                        }
                    }
                    return Ok(130);
                }
                ("POST", "/api/ping") if req.body.is_empty() => {
                    last = Instant::now();
                    let _ = respond(&mut stream, "200 OK", "text/plain", "OK");
                }
                _ => {
                    let _ = respond(&mut stream, "400 Bad Request", "text/plain", "無效選項");
                }
            }
        }
    })();
    if let Some(page) = _console_page.as_mut() {
        page.finish();
    }
    result
}
#[path = "menu_session.rs"]
mod menu_session;
pub(crate) use menu_session::choose;
pub(super) fn run(args: &[String]) -> i32 {
    if matches!(
        args.first().map(String::as_str),
        Some("--action" | "--select")
    ) {
        return menu_session::entry(args);
    }
    if let [mode, root] = args {
        if mode != "--local-sets" || !Path::new(root).is_absolute() {
            return 2;
        }
        return match local_backup_sets(Path::new(root)) {
            Ok(names) => {
                for name in names {
                    println!("{name}");
                }
                0
            }
            Err(e) => {
                eprintln!("{}{e}", terminal_text("本地備份目錄讀取失敗："));
                1
            }
        };
    }
    let [input, output, mode] = args else {
        ui_error("open-menu", "menu-web INPUT OUTPUT --open|--return|--test");
        return 65;
    };
    prompt_menu(Path::new(input), Path::new(output), mode, true, &[])
}
pub(crate) fn prompt_menu(input: &Path, output: &Path, mode: &str, announce: bool, preview: &[&str]) -> i32 {
    ui_event("menu-open", "begin");
    match serve_menu(input, output, mode, announce, preview) {
        Ok(code) => {
            ui_event("menu-close", &format!("rc={code}"));
            code
        }
        Err(e) => {
            ui_error("open-menu", &e.to_string());
            65
        }
    }
}

#[cfg(test)]
mod preparation_handoff_tests {
    use super::*;

    #[test]
    fn retired_update_timeout_manifest_is_rejected_before_choice() {
        let choices = "Test\nMODE\tprompt\t1\nCHOICE\t0\tBack\nCHOICE\t1\tProceed\n";
        assert!(Menu::parse(choices).unwrap().prompt);
        let obsolete = format!("{choices}MODE\tskip-after\t30\n");
        assert_eq!(
            Menu::parse(&obsolete).err().unwrap().to_string(),
            "menu record"
        );
        let power = "Test\nMODE\tpower-countdown\t30\nCHOICE\t0\tCancel\nCHOICE\t1\tProceed\n";
        assert!(Menu::parse(power).unwrap().power);
    }

    #[test]
    fn explicit_back_role_is_independent_of_label_and_legacy_still_works() {
        for (label, role, expected) in [
            ("Go back", "back", "back"),
            ("返回", "action", "action"),
            ("返回設定", "", "back"),
            ("取消", "", "action"),
        ] {
            let mut input = format!("Test\nCHOICE\t0\t{label}\n");
            if !role.is_empty() {
                input.push_str(&format!("ROLE\t0\t{role}\n"));
            }
            let v: serde_json::Value =
                serde_json::from_str(&Menu::parse(&input).unwrap().json()).unwrap();
            assert_eq!(v["choices"][0]["role"], expected);
        }
        for tail in [
            "ROLE\t0\tback\nROLE\t0\taction\n",
            "ROLE\t0\tinvalid\n",
            "ROLE\t9\tback\n",
            "ICON\t9\tlogs\n",
            "GROUPID\t9\tbackup\n",
        ] {
            assert!(Menu::parse(&format!("Test\nCHOICE\t0\tBack\n{tail}")).is_err());
        }
    }

    #[test]
    fn only_idle_menu_return_resumes_paused_health() {
        for mode in ["backup", "restore"] {
            let input = format!("Test\nHEALTH\tmode\t{mode}\nCHOICE\t0\tBack\n");
            let nested = Menu::parse(&input).unwrap();
            assert_eq!(menu_health_event(&nested, true), None);
            let main = Menu::parse(&format!("{input}MODE\tidle-main\t1\n")).unwrap();
            assert_eq!(menu_health_event(&main, false), Some("pause"));
            assert_eq!(menu_health_event(&main, true), Some("resume"));
        }
        let ordinary = Menu::parse("Test\nCHOICE\t0\tBack\n").unwrap();
        assert_eq!(menu_health_event(&ordinary, true), None);
        assert_eq!(menu_health_event(&ordinary, false), None);
    }

    #[test]
    fn connected_local_speedtest_is_visible_but_disabled() {
        let menu=Menu::parse("Diagnostics\nHEALTH\tmode\trestore\nCHOICE\t0\tBack\nCHOICE\t1\tScan\nCHOICE\t2\tSpeedtest\nUI\t0\t1\nUI\t1\t1\nREMOTE\t2\tconnected\n").unwrap();
        assert!(menu.allowed("0"));
        assert!(menu.allowed("1"));
        assert!(!menu.allowed("2"));
        assert_eq!(menu.foreground, BTreeSet::from(["0".into(), "1".into()]));
        let model: serde_json::Value = serde_json::from_str(&menu.json()).unwrap();
        assert_eq!(model["healthEnabled"], true);
        assert!(model["health"]["eventDrivers"]["pidfd"]["status"].is_string());
        for choice in model["choices"].as_array().unwrap() {
            assert_eq!(choice["hidden"], false);
            assert_eq!(choice["disabled"], choice["id"] == "2");
        }
        assert_eq!(model["choices"][2]["remote"], "connected");
    }
    #[test]
    fn connected_missing_monitor_blocks_only_speedtest() {
        // No CONFIG means offline regardless of the process environment.
        let menu=Menu::parse("Diagnostics\nHEALTH\tmode\tbackup\nCHOICE\t0\tBack\nCHOICE\t1\tScan\nCHOICE\t2\tSpeedtest\nUI\t0\t1\nUI\t1\t1\nREMOTE\t2\tconnected\n").unwrap();
        assert!(menu.allowed("0"));
        assert!(menu.allowed("1"));
        assert!(!menu.allowed("2"));
        let model: serde_json::Value = serde_json::from_str(&menu.json()).unwrap();
        for choice in model["choices"].as_array().unwrap() {
            assert_eq!(choice["hidden"], false);
            assert_eq!(choice["disabled"], choice["id"] == "2");
        }
    }
    #[test]
    fn connected_requires_an_existing_choice_id() {
        assert!(Menu::parse(
            "Diagnostics\nHEALTH\tmode\tbackup\nCHOICE\t1\tScan\nREMOTE\t2\tconnected\n"
        )
        .is_err());
        assert!(Menu::parse(
            "Diagnostics\nHEALTH\tmode\tbackup\nCHOICE\t1\tScan\nREMOTE\tx\tconnected\n"
        )
        .is_err());
    }
    #[test]
    fn changed_destination_continue_choice() {
        let dir = std::env::temp_dir().join(format!("sb-continue-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("backup_settings.conf");
        let menu = Menu::parse("Test\nHEALTH\tmode\tbackup\nCHOICE\t1\tBackup\nREMOTE\t1\tbackup\nCHOICE\t2\tRestore\nREMOTE\t2\tonly\n").unwrap();
        for protocol in ["smb", "webdav"] {
            let before = format!("backup_location=remote\nremote_type={protocol}\n{protocol}_url=server\nOutput_path=/sdcard/old\n");
            let after = before.replace("/old", "/new");
            for id in ["1", "2"] {
                fs::write(&path, &before).unwrap();
                let save = |status: &str, output: &str| {
                    let health = serde_json::json!({"protocol":protocol,"status":status});
                    commit_choice(
                        menu.allowed_with_health(id, &health),
                        Some((Session::new(&path, false).unwrap(), output.to_owned())),
                    )
                };
                assert!(save("checking", &after).is_err());
                assert!(save("offline", &after).is_err());
                assert!(save("ready", &after.replace("server", "other")).is_err());
                assert_eq!(fs::read_to_string(&path).unwrap(), before);
                let stale = Session::new(&path, false).unwrap();
                let replacement = dir.join("replacement");
                fs::write(&replacement, &before).unwrap();
                fs::rename(&replacement, &path).unwrap();
                assert!(commit_choice(true, Some((stale, after.clone()))).is_err());
                save("ready", &after).unwrap();
                assert_eq!(fs::read_to_string(&path).unwrap(), after);
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn remote_actions_require_a_current_ready_state() {
        let menu = Menu::parse(concat!(
            "Test\nHEALTH\tmode\tbackup\n",
            "CHOICE\t1\tBackup\nREMOTE\t1\tbackup\n",
            "CHOICE\t2\tRestore\nREMOTE\t2\tonly\n",
            "CHOICE\t3\tManage\nREMOTE\t3\tbackup\n",
            "CHOICE\t4\tConnection\nREMOTE\t4\tsetup\n",
            "CHOICE\t5\tLocal\nREMOTE\t5\tlocal\n"
        ))
        .unwrap();
        for protocol in ["smb", "webdav"] {
            for status in ["checking", "offline", "", "ready", "checking", "ready"] {
                let health = serde_json::json!({"protocol": protocol, "status": status});
                for id in ["1", "2", "3"] {
                    assert_eq!(menu.allowed_with_health(id, &health), status == "ready");
                }
                assert!(menu.allowed_with_health("4", &health));
                assert!(!menu.allowed_with_health("5", &health));
            }
        }
        let local = serde_json::json!({"protocol": "local", "status": "local"});
        for id in ["1", "3", "5"] {
            assert!(menu.allowed_with_health(id, &local));
        }
        assert!(!menu.allowed_with_health("2", &local));
    }
    #[test]
    fn local_keeps_backup_and_hides_remote_actions() {
        let menu=Menu::parse("Test\nHEALTH\tmode\trestore\nCHOICE\t1\tBackup\nCHOICE\t2\tUpload\nREMOTE\t1\tbackup\nREMOTE\t2\tonly\n").unwrap();
        assert!(menu.allowed("1"));
        assert!(!menu.allowed("2"));
        let model: serde_json::Value = serde_json::from_str(&menu.json()).unwrap();
        assert_eq!(model["choices"][0]["hidden"], false);
        assert_eq!(model["choices"][1]["hidden"], true);
    }
    #[test]
    fn missing_monitor_disables_remote_but_keeps_settings() {
        let menu=Menu::parse("Test\nHEALTH\tmode\tbackup\nCHOICE\t1\tBackup\nCHOICE\t2\tSettings\nREMOTE\t1\tbackup\n").unwrap();
        assert!(!menu.allowed("1"));
        assert!(menu.allowed("2"));
    }
    #[test]
    fn stable_choice_metadata_survives_labels() {
        let menu=Menu::parse("Test\nCHOICE\t1\t任意翻譯\nICON\t1\tbackup-settings\nGROUP\t1\t任意群組\nGROUPID\t1\tbackup\n").unwrap();
        let v: serde_json::Value = serde_json::from_str(&menu.json()).unwrap();
        assert_eq!(v["choices"][0]["iconKey"], "backup-settings");
        assert_eq!(v["choices"][0]["groupId"], "backup");
        assert!(Menu::parse("Test\nCHOICE\t1\tX\nICON\t1\tbackup\nICON\t1\trestore\n").is_err());
    }
    #[test]
    fn legacy_setup_marker_does_not_lock_network_settings() {
        let menu=Menu::parse("Test\nHEALTH\tmode\tbackup\nCHOICE\t5\t測試遠端連線\nREMOTE\t5\tonly\nUI\t5\t1\nCHOICE\t7\t刪除遠端已卸載應用\nREMOTE\t7\tonly\n").unwrap();
        assert!(menu.allowed("5"));
        assert!(!menu.allowed("7"));
        assert_eq!(menu.remote["5"], "setup");
    }
    #[test]
    fn disconnected_remote_keeps_setup_route_available() {
        let menu=Menu::parse("Test\nHEALTH\tmode\tbackup\nCHOICE\t1\tBackup\nCHOICE\t2\tNetwork setup\nREMOTE\t1\tbackup\nREMOTE\t2\tsetup\n").unwrap();
        assert!(!menu.allowed("1"));
        assert!(menu.allowed("2"));
        let local = Menu::parse(
            "Test\nHEALTH\tmode\trestore\nCHOICE\t2\tNetwork setup\nREMOTE\t2\tsetup\n",
        )
        .unwrap();
        assert!(!local.allowed("2"));
    }
    #[test]
    fn fast_inventory_does_not_close_unloaded_page() {
        assert_eq!(
            preparation_completion("ready", false, Duration::from_millis(50)),
            None
        );
        assert_eq!(
            preparation_completion("ready", true, Duration::from_millis(80)),
            Some(0)
        );
        assert_eq!(
            preparation_completion("failed", false, Duration::from_millis(50)),
            None
        );
        assert_eq!(
            preparation_completion("failed", true, Duration::from_millis(80)),
            Some(65)
        );
    }
    #[test]
    fn missing_client_ack_is_bounded_and_not_success() {
        assert_eq!(
            preparation_completion("ready", false, Duration::from_secs(15)),
            Some(65)
        );
    }

    fn make_ustar_bytes(total_len: usize) -> Vec<u8> {
        let mut buf = vec![0u8; total_len.max(512)];
        let name = b"base.apk";
        buf[..name.len()].copy_from_slice(name);
        buf[257..262].copy_from_slice(b"ustar");
        buf
    }

    fn write_valid_app(dir: &Path, pkg: &str, apk_len: usize) {
        fs::create_dir_all(dir).unwrap();
        let details =
            format!("{{\"App\":{{\"PackageName\":\"{pkg}\",\"apk_version\":\"1.0\"}}}}\n");
        let details_len = details.len();
        fs::write(dir.join("app_details.json"), details).unwrap();
        fs::write(
            dir.join("apk.tar"),
            make_ustar_bytes(apk_len.saturating_sub(details_len)),
        )
        .unwrap();
    }

    #[test]
    fn sibling_downloads_do_not_shadow_backup_set() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("sb-target-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let leaf = "Backup_zstd_0";
        let set = root.join(leaf);
        write_valid_app(&set.join("App1"), "com.test.one", 4096);
        fs::create_dir(root.join("QQ"))?;
        for file in ["x.apk", "x.tar", "x.zst", "x.lz4"] {
            fs::write(root.join("QQ").join(file), "unrelated")?;
        }
        for name in [leaf, "Other"] {
            let path = deep_stat_target(&root, name)?.unwrap();
            assert_eq!(path, set);
            let inv = inventory::local(&path, None)?;
            assert_eq!((inv.summary.app_count, inv.summary.total_bytes), (1, 4096));
            assert!(inv.apps.contains("App1"));
        }
        fs::write(root.join("QQ/apk.tar"), "other marker")?;
        assert_eq!(deep_stat_target(&root, leaf)?, Some(set));
        assert!(stat_targets_until(&root, leaf, Instant::now()).is_err());
        fs::remove_dir_all(root)
    }

    #[test]
    fn webdav_unknown_size_preserves_counts() {
        let mut card = WebDavStatsAcc::default();
        for row in ["DIR\tApp\t-1", "FILE\tApp/apk.tar\t12", "FILE\tApp/user.tar\t-1",
                    "FILE\tMedia/photos.tar\t-1"] {
            card.feed(row);
        }
        let s = card.finish();
        assert!(s.size_incomplete);
        assert_eq!((s.app_count, s.custom_count, s.total_bytes), (1, 1, 12));
    }

    #[test]
    fn local_multi_set_never_aggregates_and_single_selection_is_exact() {
        let root = std::env::temp_dir().join(format!("sb_test_multiset_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let alpha = root.join("Backup_tar_0-Alpha");
        let bravo = root.join("Backup_tar_0-Bravo");
        write_valid_app(&alpha.join("SBProbe1"), "com.qa.probe1", 98_754);
        write_valid_app(&bravo.join("SBProbe2"), "com.qa.probe2", 160_194);

        // Parent dir without expected Backup_tar_0 -> Ambiguous (never aggregated)
        assert_eq!(
            stat_targets(&root, "Backup_tar_0"),
            LocalStatTarget::Ambiguous(
                vec!["Backup_tar_0-Alpha".into(), "Backup_tar_0-Bravo".into()],
                "本地 · 2 份備份".into()
            )
        );

        // Selecting Alpha directly -> only SBProbe1, 98,754 B
        assert_eq!(
            stat_targets(&alpha, "Backup_tar_0"),
            LocalStatTarget::Single(alpha.clone(), "本地 · Backup_tar_0-Alpha".into())
        );
        let mut s_alpha = BackupStatsSummary::default();
        scan_local_set_stats(
            &alpha,
            &mut s_alpha,
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(s_alpha.app_count, 1);
        assert_eq!(s_alpha.total_bytes, 98_754);

        // Selecting Bravo directly -> only SBProbe2, 160,194 B
        assert_eq!(
            stat_targets(&bravo, "Backup_tar_0"),
            LocalStatTarget::Single(bravo.clone(), "本地 · Backup_tar_0-Bravo".into())
        );
        let mut s_bravo = BackupStatsSummary::default();
        scan_local_set_stats(
            &bravo,
            &mut s_bravo,
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(s_bravo.app_count, 1);
        assert_eq!(s_bravo.total_bytes, 160_194);

        // Removing Bravo leaves single candidate -> auto-resolves to Alpha
        fs::remove_dir_all(&bravo).unwrap();
        assert_eq!(
            stat_targets(&root, "Backup_tar_0"),
            LocalStatTarget::Single(alpha.clone(), "本地 · Backup_tar_0-Alpha".into())
        );

        // Removing Alpha leaves empty
        fs::remove_dir_all(&alpha).unwrap();
        assert_eq!(
            stat_targets(&root, "Backup_tar_0"),
            LocalStatTarget::Empty("本地 · Backup_tar_0".into())
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn smb_recursive_stats_use_backup_relative_directories() {
        for prefix in ["", "NAS\\BACKUP\\"] {
            let mut acc = SmbStatsAcc::for_dir("nas/Backup");
            acc.feed(r"Current directory is \\host\share\nas\Backup");
            for (dir, file, bytes) in [
                ("Media", "DCIM2.tar", 200),
                ("Media", "Pictures.tar", 300),
                ("one", "apk.tar", 31),
                ("two", "data.tar", 45),
                ("tools", "utils.tar", 11),
            ] {
                acc.feed(&format!("\\{prefix}{dir}"));
                acc.feed(&format!("  {file}  A  {bytes} Fri Nov 27 10:00:00 2026"));
            }
            let stats = acc.finish();
            assert_eq!((stats.app_count, stats.app_bytes), (2, 76));
            assert_eq!((stats.custom_count, stats.custom_bytes), (2, 500));
            assert_eq!(stats.total_bytes, 587);
        }
    }

    #[test]
    fn smb_failed_cd_never_leaks_share_root_and_classifies_errors() {
        // Missing target: cd fails with NT_STATUS_NO_SUCH_FILE, pwd stays at share root,
        // ls dumps sibling backup qa-share/Backup_tar_0.
        let mut acc = SmbStatsAcc::for_dir("no-target/Backup_tar_0");
        acc.feed("NT_STATUS_NO_SUCH_FILE opening remote file \\no-target\\Backup_tar_0\n");
        acc.feed("Current directory is \\\\192.168.1.10\\share\\\n");
        acc.feed("\\qa-share\\Backup_tar_0\\SBProbe1\n");
        acc.feed("  apk.tar      A   409600  Fri Nov 27 10:00:00 2026\n");
        assert!(!acc.confirmed_dir);
        assert_eq!(
            classify_smb_error(
                false,
                false,
                acc.confirmed_dir,
                acc.nt_status.as_deref(),
                ""
            ),
            Some(SmbStatsError::Missing)
        );
        let summary = acc.finish();
        assert_eq!(summary.app_count, 0);
        assert_eq!(summary.total_bytes, 0);
        assert_eq!(summary.set_count, 0);

        // Valid cd confirmed by pwd -> counts target contents
        let mut ok_acc = SmbStatsAcc::for_dir("qa-share/Backup_tar_0");
        ok_acc.feed("Current directory is \\\\192.168.1.10\\share\\qa-share\\Backup_tar_0\\\n");
        ok_acc.feed("\\SBProbe1\n");
        ok_acc.feed("  apk.tar      A   98754  Fri Nov 27 10:00:00 2026\n");
        assert!(ok_acc.confirmed_dir);
        assert_eq!(
            classify_smb_error(
                true,
                false,
                ok_acc.confirmed_dir,
                ok_acc.nt_status.as_deref(),
                ""
            ),
            None
        );
        let ok_sum = ok_acc.finish();
        assert_eq!(ok_sum.app_count, 1);
        assert_eq!(ok_sum.total_bytes, 98_754);

        // Permission denied
        assert_eq!(
            classify_smb_error(
                false,
                false,
                false,
                None,
                "tree connect failed: NT_STATUS_ACCESS_DENIED"
            ),
            Some(SmbStatsError::PermissionDenied)
        );

        // Mid-listing disconnect / timeout
        assert_eq!(
            classify_smb_error(false, true, true, None, ""),
            Some(SmbStatsError::Disconnected)
        );
        assert_eq!(
            classify_smb_error(false, false, true, None, "NT_STATUS_CONNECTION_RESET"),
            Some(SmbStatsError::Disconnected)
        );
    }

    #[test]
    fn stats_light_never_opens_details_and_matches_deep() -> io::Result<()> {
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::ffi::OsStrExt;
        let root = std::env::temp_dir().join(format!("sb-stat-light-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut dav = WebDavStatsAcc::default();
        let mut smb = SmbStatsAcc::for_dir("root");
        smb.feed(r"Current directory is \\host\share\root");
        for (rel, data) in [
            ("One/app_details.json", "{"),
            ("One/user.tar", "abc"),
            ("One/deep/x", "ab"),
            ("Media/Camera/a", "a"),
            ("Media/Camera/b", "b"),
            ("Media/Two.tar", "two"),
            ("tools/bin.tar", "xx"),
            (".hidden/x", "xx"),
            ("One/.hidden/x", "xxx"),
            ("Media/old.tar.tmp", "tmp"),
            ("Legacy/data.tar", "app"),
        ] {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(&path, data)?;
            dav.feed(&format!("FILE\t{rel}\t{}", data.len()));
            let (dir, name) = rel.rsplit_once('/').unwrap();
            smb.feed(&format!("\\{}", dir.replace('/', "\\")));
            smb.feed(&format!(
                "  {name} A {} Fri Nov 27 10:00:00 2026",
                data.len()
            ));
        }
        let path = std::ffi::CString::new(root.join("One/app_details.json").as_os_str().as_bytes())
            .unwrap();
        // SAFETY: the returned descriptor is checked before taking ownership.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        assert!(fd >= 0);
        let mut watch = unsafe { std::fs::File::from_raw_fd(fd) };
        assert!(
            unsafe { libc::inotify_add_watch(watch.as_raw_fd(), path.as_ptr(), libc::IN_OPEN) }
                >= 0
        );
        let mut light = BackupStatsSummary::default();
        assert!(scan_local_set_stats(&root, &mut light, Instant::now()).is_err());
        assert!(matches!(
            stat_targets(&root, "root"),
            LocalStatTarget::Single(..)
        ));
        scan_local_set_stats(&root, &mut light, Instant::now() + Duration::from_secs(5))?;
        let mut buf = [0u8; 128];
        assert_eq!(
            std::io::Read::read(&mut watch, &mut buf)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(light, dav.finish());
        assert_eq!(light, smb.finish());
        assert_eq!(
            (
                light.app_count,
                light.custom_count,
                light.app_bytes,
                light.custom_bytes,
                light.total_bytes
            ),
            (2, 2, 9, 5, 16)
        );
        let deep = crate::speedscan::backup_helpers::local_stats(&root)?;
        assert!(std::io::Read::read(&mut watch, &mut buf)? > 0);
        assert_eq!(
            (deep.apps as u64, deep.custom as u64, deep.bytes),
            (light.app_count, light.custom_count, light.total_bytes)
        );
        assert_eq!((deep.valid, deep.bad.len(), deep.files), (0, 2, 8));
        fs::remove_dir_all(root)
    }

    #[test]
    fn metadata_only_stats_leave_content_checks_to_deep_scan() {
        let root = std::env::temp_dir().join(format!("sb_test_payload_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        write_valid_app(&root.join("AppOne"), "com.example.one", 2048);
        write_valid_app(&root.join("AppTwo"), "com.example.two", 2048);

        // Fake QA_NotAnApp: only {"note":"..."} and 13-byte fake apk.tar
        let fake = root.join("QA_NotAnApp");
        fs::create_dir_all(&fake).unwrap();
        fs::write(fake.join("app_details.json"), "{\"note\":\"not an app\"}").unwrap();
        fs::write(fake.join("apk.tar"), b"not-a-tar-123").unwrap();
        // A structural candidate is counted even when its JSON or archive is corrupt.

        let mut s = BackupStatsSummary::default();
        scan_local_set_stats(&root, &mut s, Instant::now() + Duration::from_secs(5)).unwrap();
        assert_eq!(s.app_count, 3);

        // Legacy data-only backup (no APK, no app_details.json, valid ZSTD user archive)
        let legacy_no_meta = root.join("LegacyDataOnly");
        fs::create_dir_all(&legacy_no_meta).unwrap();
        let mut zst = vec![0x28, 0xB5, 0x2F, 0xFD];
        zst.extend_from_slice(&[0u8; 16]);
        fs::write(legacy_no_meta.join("user.tar.zst"), &zst).unwrap();

        // Legacy data-only backup with valid app_details.json + user_de.tar
        let legacy_user_de = root.join("LegacyUserDe");
        fs::create_dir_all(&legacy_user_de).unwrap();
        fs::write(
            legacy_user_de.join("app_details.json"),
            "{\"App\":{\"PackageName\":\"com.legacy.de\",\"apk_version\":\"1.0\"}}",
        )
        .unwrap();
        fs::write(legacy_user_de.join("user_de.tar"), make_ustar_bytes(1024)).unwrap();

        let mut s2 = BackupStatsSummary::default();
        scan_local_set_stats(&root, &mut s2, Instant::now() + Duration::from_secs(5)).unwrap();
        assert_eq!(s2.app_count, 5);

        let _ = fs::remove_dir_all(&root);
    }
}
