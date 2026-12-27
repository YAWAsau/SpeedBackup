//! Authoritative backend progress & high-precision ETA tracker for web_console.
//! Survives APK background kills, restarts, and log tail truncation.
use std::collections::{HashSet, VecDeque};
#[path = "console_eta.rs"]
mod console_eta;
use console_eta::Estimate;

#[derive(Clone, Copy, PartialEq, Eq)]
enum JobMode {
    Unknown,
    Backup,
    Restore,
}

#[derive(Clone)]
struct BytePoint {
    time: f64,
    bytes: f64,
}

#[derive(Clone)]
struct ActiveArchive {
    key: String,
    attempt: i64,
    budget: u64,
}

struct WorkerProgress {
    op: String,
    index: u32,
    pkg: String,
    app: String,
    entry: String,
    stage: String,
    // bytes, optional total (zero means unknown), and measured bytes/second
    sample: Option<(u64, u64, u64)>,
    items: Option<(u64, u64)>,
}

impl WorkerProgress {
    fn json(&self) -> String {
        let number = |n: Option<u64>| n.map_or_else(|| "null".into(), |n| n.to_string());
        format!(
            "{{\"op\":{},\"index\":{},\"pkg\":{},\"app\":{},\"entry\":{},\"stage\":{},\"bytes\":{},\"totalBytes\":{},\"bytesPerSec\":{},\"itemsDone\":{},\"itemsTotal\":{}}}",
            json_str(&self.op), self.index, json_str(&self.pkg), json_str(&self.app),
            json_str(&self.entry), json_str(&self.stage), number(self.sample.map(|v| v.0)),
            number(self.sample.map(|v| v.1).filter(|n| *n > 0)), number(self.sample.map(|v| v.2)),
            number(self.items.map(|v| v.0)), number(self.items.map(|v| v.1)),
        )
    }
}

#[derive(Clone)]
struct ItemPoint {
    time: f64,
    completed: u32,
}

#[derive(Clone)]
struct Frame {
    bytes: f64,
    precision: f64,
    percent: Option<f64>,
    speed: String,
    creating: bool,
}

// Owned by the backend job, not by an APK connection, log window or ETA stage.
struct RunSnapshot {
    started_ms: u64,
    ended_ms: u64,
    counts: Option<[u32; 4]>,
}

fn run_counts(fields: &str) -> Option<[u32; 4]> {
    let mut counts = [None; 4];
    for token in fields.split_ascii_whitespace() {
        let (name, value) = token.split_once('=')?;
        let slot = match name {
            "succeeded" => 0,
            "failed" => 1,
            "skipped" => 2,
            "total" => 3,
            _ => return None,
        };
        if counts[slot].is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        counts[slot] = Some(value.parse::<u32>().ok().filter(|n| *n <= i32::MAX as u32)?);
    }
    let [s, f, k, t] = counts;
    let counts = [s?, f?, k?, t?];
    let total = u64::from(counts[3]);
    let accounted = counts[..3].iter().copied().map(u64::from).sum::<u64>();
    // Interrupted jobs can still have unprocessed entries.
    (total > 0 && accounted <= total).then_some(counts)
}

pub(super) struct ConsoleProgress {
    run: Option<RunSnapshot>,
    line_buf: Vec<u8>,
    discard_line: bool,
    mode: JobMode,
    backup_cost: Estimate,
    restore_cost: Estimate,
    media_cost: Estimate,
    // Current display snapshot (survives APK kill / tail truncation)
    pub kind: String,
    pub pkg: String,
    pub app: String,
    pub count: String,
    pub speed: String,
    pub size: String,
    pub icon_b64: String,
    icon_user: Option<u32>,
    pub(super) icon_revision: u64,
    pub fallback_overall: Option<u32>,

    // Backup byte-accurate estimator (ARCHIVE_PLAN + ARCHIVE_ENTRY + live tar)
    b_start: f64,
    b_last_event: f64,
    b_remote: Option<bool>,
    b_total: u64,
    b_count: u64,
    b_finished: u64,
    b_skipped: u64,
    b_settled: HashSet<String>,
    parallel_backup: bool,
    workers: Vec<WorkerProgress>,
    b_active: Option<ActiveArchive>,
    b_prev_frame: Option<f64>,
    b_live: f64,
    b_last_frame_at: f64,
    b_last_advance: f64,
    b_points: VecDeque<BytePoint>,

    // Post-app backup tail stages (index verify/upload, wifi, comms, final manifest check)
    b_tail_planned: u32,
    b_tail_done: u32,
    b_tail_started: bool,
    b_tail_start_at: f64,
    b_tail_step_start: f64,

    // Restore / media / fallback-backup item estimator
    r_kind: String,
    r_start: f64,
    r_total: u32,
    r_completed: u32,
    r_last_cur: u32,
    r_last_advance: f64,
    r_planned_apps: u32,
    r_local_bytes: bool,
    parallel_restore_done: Option<u32>,
    r_planned_tail: u32,
    r_tail_done: u32,
    r_tail_started: bool,
    r_tail_start_at: f64,
    r_tail_step_start: f64,
    r_points: VecDeque<ItemPoint>,
    r_phase_start: f64,
    r_phase_start_pct: f64,
    r_last_phase_at: f64,
    r_last_phase_pct: f64,

    // Asymmetric anti-regression ETA smoother
    smooth_mode: Option<JobMode>,
    smooth_eta: Option<f64>,
    smooth_at: f64,
    slow_since: f64,
}

impl Default for ConsoleProgress {
    fn default() -> Self {
        Self {
            run: None,
            line_buf: Vec::new(),
            discard_line: false,
            mode: JobMode::Unknown,
            backup_cost: Estimate::default(),
            restore_cost: Estimate::default(),
            media_cost: Estimate::default(),
            kind: "app".into(),
            pkg: String::new(),
            app: String::new(),
            count: String::new(),
            speed: String::new(),
            size: String::new(),
            icon_b64: String::new(),
            icon_user: None,
            icon_revision: 0,
            fallback_overall: None,
            b_start: 0.0,
            b_last_event: 0.0,
            b_remote: None,
            b_total: 0,
            b_count: 0,
            b_finished: 0,
            b_skipped: 0,
            b_settled: HashSet::new(),
            parallel_backup: false,
            workers: Vec::new(),
            b_active: None,
            b_prev_frame: None,
            b_live: 0.0,
            b_last_frame_at: 0.0,
            b_last_advance: 0.0,
            b_points: VecDeque::new(),
            b_tail_planned: 4,
            b_tail_done: 0,
            b_tail_started: false,
            b_tail_start_at: 0.0,
            b_tail_step_start: 0.0,
            r_kind: String::new(),
            r_start: 0.0,
            r_total: 0,
            r_completed: 0,
            r_last_cur: 0,
            r_last_advance: 0.0,
            r_planned_apps: 0,
            r_local_bytes: false,
            parallel_restore_done: None,
            r_planned_tail: 0,
            r_tail_done: 0,
            r_tail_started: false,
            r_tail_start_at: 0.0,
            r_tail_step_start: 0.0,
            r_points: VecDeque::new(),
            r_phase_start: 0.0,
            r_phase_start_pct: 0.0,
            r_last_phase_at: 0.0,
            r_last_phase_pct: 0.0,
            smooth_mode: None,
            smooth_eta: None,
            smooth_at: 0.0,
            slow_since: 0.0,
        }
    }
}

fn format_bytes_short(bytes: f64) -> String {
    if bytes >= 1073741824.0 {
        format!("{:.2} GB", bytes / 1073741824.0)
    } else if bytes >= 1048576.0 {
        format!("{:.1} MB", bytes / 1048576.0)
    } else if bytes >= 1024.0 {
        format!("{:.0} KB", bytes / 1024.0)
    } else {
        String::new()
    }
}

fn parse_unit_scale(unit: &str) -> Option<f64> {
    match unit {
        "TB" => Some(1099511627776.0),
        "GB" => Some(1073741824.0),
        "MB" => Some(1048576.0),
        "KB" => Some(1024.0),
        "B" => Some(1.0),
        _ => None,
    }
}

fn parse_frame(text: &str) -> Option<Frame> {
    // Matches: (封裝|封装|解包|解壓|解压)[約约 X%] 已[處处]理[約约] V UNIT R RUNIT/s
    let trimmed = text.trim();
    let creating = if trimmed.contains("封裝") || trimmed.contains("封装") {
        true
    } else if trimmed.contains("解包") || trimmed.contains("解壓") || trimmed.contains("解压")
    {
        false
    } else {
        return None;
    };
    let marker = trimmed
        .find("已處理約")
        .or_else(|| trimmed.find("已处理约"))?;
    let head = &trimmed[..marker];
    let percent = head.rfind('%').and_then(|pct_pos| {
        let before = &head[..pct_pos];
        let start = before
            .rfind(|c: char| !c.is_ascii_digit() && c != '.')
            .map(|i| i + before[i..].chars().next().map_or(1, |c| c.len_utf8()))
            .unwrap_or(0);
        before[start..].trim().parse::<f64>().ok()
    });
    let after = trimmed[marker..]
        .strip_prefix("已處理約")
        .or_else(|| trimmed[marker..].strip_prefix("已处理约"))?
        .trim();
    let parts: Vec<&str> = after.split_whitespace().collect();
    if parts.len() < 4 {
        return None;
    }
    let val_str = parts[0];
    let unit = parts[1];
    let rate_val = parts[2];
    let rate_unit_raw = parts[3];
    if !rate_unit_raw.ends_with("/s") {
        return None;
    }
    let scale = parse_unit_scale(unit)?;
    let val = val_str.parse::<f64>().ok()?;
    let bytes = val * scale;
    if !bytes.is_finite() {
        return None;
    }
    let digits = val_str.split_once('.').map(|(_, d)| d.len()).unwrap_or(0);
    let precision = scale * 0.1_f64.powi(digits as i32) / 2.0;
    Some(Frame {
        bytes,
        precision,
        percent,
        speed: format!("{rate_val} {rate_unit_raw}"),
        creating,
    })
}

fn parse_overall_line(line: &str) -> Option<u32> {
    let trimmed = line.trim().strip_prefix('-').unwrap_or(line.trim()).trim();
    let rest = trimmed.strip_prefix("完成")?.trim();
    let num = rest.strip_suffix('%')?.trim();
    if num.is_empty() || num.len() > 3 || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let v = num.parse::<u32>().ok()?;
    (v <= 100).then_some(v)
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(super) fn proc_uptime_secs() -> f64 {
    std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .unwrap_or(0.0)
}

impl ConsoleProgress {
    pub(super) fn start_run(&mut self, started_ms: u64) {
        self.run = Some(RunSnapshot { started_ms, ended_ms: 0, counts: None });
    }

    pub(super) fn finish_run(&mut self, now: u64) {
        if let Some(run) = self.run.as_mut() {
            if run.ended_ms == 0 && run.started_ms > 0 && now >= run.started_ms {
                run.ended_ms = now;
            }
        }
    }

    pub(super) fn clear_run(&mut self) {
        self.run = None;
    }

    pub(super) fn run_fields_json(&self) -> String {
        let (start, end, counts) = self.run.as_ref()
            .map(|r| (r.started_ms, r.ended_ms, r.counts))
            .unwrap_or_default();
        let summary = counts.map_or_else(|| "null".to_owned(), |[s, f, k, t]| {
            format!(r#"{{"succeeded":{s},"failed":{f},"skipped":{k},"total":{t}}}"#)
        });
        format!(r#""runStartedAtMs":{start},"runEndedAtMs":{end},"runSummary":{summary}"#)
    }

    pub(super) fn reset(&mut self) {
        let revision = self.icon_revision.wrapping_add(1);
        *self = Self::default();
        self.icon_revision = revision;
    }

    fn clear_backup_active(&mut self) {
        self.b_active = None;
        self.b_live = 0.0;
        self.b_prev_frame = None;
        self.b_last_frame_at = 0.0;
    }

    fn set_icon(&mut self, icon: &str) {
        if self.icon_b64 != icon {
            self.icon_b64.clear();
            self.icon_b64.push_str(icon);
            self.icon_revision = self.icon_revision.wrapping_add(1);
        }
    }

    fn reset_backup(&mut self) {
        self.backup_cost = Estimate::default();
        self.b_start = 0.0;
        self.b_last_event = 0.0;
        self.b_remote = None;
        self.b_total = 0;
        self.b_count = 0;
        self.b_finished = 0;
        self.b_skipped = 0;
        self.b_last_advance = 0.0;
        self.b_settled.clear();
        self.b_points.clear();
        self.b_tail_done = 0;
        self.b_tail_started = false;
        self.b_tail_start_at = 0.0;
        self.b_tail_step_start = 0.0;
        self.clear_backup_active();
    }

    fn clear_restore_phase(&mut self) {
        self.r_phase_start = 0.0;
        self.r_phase_start_pct = 0.0;
        self.r_last_phase_at = 0.0;
        self.r_last_phase_pct = 0.0;
    }

    fn push_backup_point(&mut self, t: f64, done: f64) {
        if let Some(last) = self.b_points.back_mut() {
            if t < last.time {
                return;
            }
            if t - last.time < 1.0 {
                if done > last.bytes {
                    last.time = t;
                    last.bytes = done;
                }
                return;
            }
        }
        self.b_points.push_back(BytePoint {
            time: t,
            bytes: done,
        });
        while self.b_points.len() > 2 && self.b_points[1].time <= t - 45.0 {
            self.b_points.pop_front();
        }
    }

    fn advance_backup_tail(&mut self, min_done: u32, now: f64) {
        if self.mode != JobMode::Backup {
            return;
        }
        if !self.b_tail_started {
            self.b_tail_started = true;
            self.b_tail_start_at = now;
        }
        self.b_tail_step_start = now;
        if min_done > self.b_tail_done {
            self.b_tail_done = min_done.min(self.b_tail_planned);
        } else if self.b_tail_done < self.b_tail_planned {
            self.b_tail_done += 1;
        }
        self.speed.clear();
        self.clear_restore_phase();
    }

    pub(super) fn ingest_bytes(&mut self, bytes: &[u8], now: f64) {
        for chunk in bytes.split_inclusive(|&b| b == b'\n') {
            if self.discard_line || self.line_buf.len().saturating_add(chunk.len()) > 80_000 {
                self.discard_line = !chunk.ends_with(b"\n");
                self.line_buf.clear();
                continue;
            }
            if chunk.ends_with(b"\n") {
                if self.line_buf.is_empty() {
                    let s = String::from_utf8_lossy(chunk);
                    self.ingest_line(s.trim_end_matches(['\r', '\n']), now);
                } else {
                    self.line_buf.extend_from_slice(chunk);
                    let raw = std::mem::take(&mut self.line_buf);
                    let s = String::from_utf8_lossy(&raw);
                    self.ingest_line(s.trim_end_matches(['\r', '\n']), now);
                }
            } else if self.line_buf.len() + chunk.len() <= 80_000 {
                self.line_buf.extend_from_slice(chunk);
            } else {
                self.line_buf.clear();
            }
        }
    }

    fn eta_event(&mut self, event: &str, now: f64) -> bool {
        let fields: Vec<_> = event.split('\t').take(9).collect();
        match fields.as_slice() {
            ["ETA_LOCATION", "backup", start, location @ ("local" | "remote")]
                if self.mode == JobMode::Backup
                    && self.b_remote.is_none()
                    && self.b_total > 0
                    && start.parse::<f64>().ok() == Some(self.b_start) =>
            {
                self.b_remote = Some(*location == "remote");
                true
            }
            ["ETA_PLAN", kind, count, bytes, location @ ..] if location.len() <= 1 => {
                let Ok(n @ 1..=1_000_000) = count.parse::<u32>() else {
                    return false;
                };
                let total = bytes.parse::<u64>().unwrap_or(0);
                let remote = location.first() == Some(&"remote");
                match *kind {
                    "restore" => {
                        self.r_local_bytes = total > 0
                            && n == self.r_planned_apps
                            && location.first() == Some(&"local");
                        self.restore_cost = Estimate::plan(n, total, true, remote);
                        self.restore_cost.local_decoder = self.r_local_bytes;
                    }
                    "media_backup" | "media_restore" | "media_input" => {
                        let restore = *kind != "media_backup";
                        self.mode = if restore {
                            JobMode::Restore
                        } else {
                            JobMode::Backup
                        };
                        self.media_cost = Estimate::plan(n, total, restore, remote);
                    }
                    _ => return false,
                }
                true
            }
            ["ETA_ITEM", kind, index, budget, phase] => {
                let (Ok(id), Ok(bytes)) = (index.parse::<u32>(), budget.parse::<u64>()) else {
                    return false;
                };
                let plan = match *kind {
                    "restore" => &mut self.restore_cost,
                    "media_backup" if self.mode == JobMode::Backup => &mut self.media_cost,
                    "media_restore" | "media_input" if self.mode == JobMode::Restore => {
                        &mut self.media_cost
                    }
                    _ => return false,
                };
                plan.item_event(id, bytes, phase, now);
                true
            }
            ["ETA_MEDIA_IO", phase] if self.kind == "media" => self.media_cost.media_io(phase, now),
            ["ETA_IO", "restore", index, key, bytes, total, phase] => {
                let (index, attempt) = index.split_once(':').unwrap_or((index, "0"));
                let Ok(attempt @ 0..) = attempt.parse::<i64>() else {
                    return false;
                };
                let (Ok(id), Ok(n), Ok(b)) = (index.parse(), bytes.parse(), total.parse()) else {
                    return false;
                };
                let plan = if *key == "@media" {
                    &mut self.media_cost
                } else {
                    &mut self.restore_cost
                };
                plan.stream(id, key, attempt, phase, n, b, now)
            }
            _ => false,
        }
    }

    pub(super) fn ingest_line(&mut self, line: &str, now: f64) {
        if let Some(rest) = line.strip_prefix("WEBUI_EVENT ") {
            if let Some(fields) = rest.strip_prefix("RUN_SUMMARY ") {
                // stdout can still drain after the terminal RESULT RPC.
                if let Some(run) = self.run.as_mut() {
                    if let Some(counts) = run_counts(fields) {
                        run.counts = Some(counts);
                    }
                }
            } else if rest.starts_with("ETA_") {
                self.eta_event(rest, now);
            } else if let Some(fields) = rest.strip_prefix("LOCAL_WORKER\t") {
                if let Some((old, user)) = fields
                    .rsplit_once('\t')
                    .filter(|(old, _)| old.split('\t').count() == 9)
                {
                    self.icon_user = user.parse::<u32>().ok().filter(|u| *u <= 99999);
                    self.worker_event(old, now);
                } else {
                    self.worker_event(fields, now);
                }
            } else if let Some(op) = rest.strip_prefix("LOCAL_WORKERS_END\t") {
                self.workers.retain(|w| w.op != op);
            } else if let Some(body) = rest.strip_prefix("LOCAL_RESTORE_COUNT\t") {
                let Some((done, total)) = body.split_once('\t') else {
                    return;
                };
                let (Ok(done), Ok(total)) = (done.parse::<u32>(), total.parse::<u32>()) else {
                    return;
                };
                if total == 0
                    || total != self.r_planned_apps
                    || done > total
                    || self.r_tail_started
                    || self.parallel_restore_done.is_some_and(|old| done < old)
                {
                    return;
                }
                self.parallel_restore_done = Some(done);
                self.mode = JobMode::Restore;
                self.kind = "restore_app".into();
                self.app = "恢復".into();
                self.pkg.clear();
                self.set_icon("");
                self.speed.clear();
                self.size.clear();
                self.count = format!("{done}/{total}");
                self.on_item("restore_app", done, total, now);
            } else if let Some(flag) = rest.strip_prefix("PARALLEL_BACKUP\t") {
                match flag {
                    "1" => self.parallel_backup = true,
                    "0" => {
                        self.parallel_backup = false;
                        self.workers.retain(|w| w.op != "backup");
                    }
                    _ => return,
                }
                self.clear_backup_active();
                self.speed.clear();
                self.size.clear();
            } else if let Some(body) = rest.strip_prefix("ARCHIVE_PLAN\t") {
                let f: Vec<&str> = body.split('\t').collect();
                if f.len() == 3 {
                    let t = f[0]
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite() && *v > 0.0);
                    let b = f[1].parse::<u64>().ok().filter(|v| *v > 0);
                    let n = f[2]
                        .parse::<u64>()
                        .ok()
                        .filter(|v| (1..=1_000_000).contains(v));
                    if let (Some(t), Some(b), Some(n)) = (t, b, n) {
                        if self.b_total > 0
                            && t == self.b_start
                            && b == self.b_total
                            && n == self.b_count
                        {
                            return;
                        }
                        if self.b_total > 0 && t < self.b_start {
                            return;
                        }
                        self.reset_backup();
                        self.mode = JobMode::Backup;
                        self.b_start = t;
                        self.b_total = b;
                        self.b_count = n;
                        self.b_last_event = t;
                        self.b_last_advance = t;
                        self.b_points.push_back(BytePoint {
                            time: t,
                            bytes: 0.0,
                        });
                    } else {
                        self.reset_backup();
                    }
                }
            } else if let Some(body) = rest.strip_prefix("ARCHIVE_ENTRY\t") {
                let f: Vec<&str> = body.split('\t').collect();
                if self.b_total == 0 || f.len() != 6 {
                    return;
                }
                if f[0].parse::<f64>().ok() != Some(self.b_start) {
                    return;
                }
                // Parallel tar workers timestamp before writing their events to
                // the shared pipe. A later arrival can belong to an earlier tick.
                let earliest = if self.parallel_backup {
                    self.b_start
                } else {
                    self.b_last_event
                };
                let Some(event_time) = f[1]
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite() && *v >= earliest)
                else {
                    return;
                };
                let t = event_time.max(self.b_last_event);
                let key = f[2];
                let state = f[3];
                let Some(budget) = f[4].parse::<u64>().ok().filter(|v| *v <= self.b_total) else {
                    return;
                };
                let Some(attempt) = f[5].parse::<i64>().ok().filter(|v| *v >= 0) else {
                    return;
                };
                if !(3..=320).contains(&key.len()) || self.b_settled.contains(key) {
                    return;
                }
                self.backup_cost
                    .archive_event(key, attempt, state, budget, t);
                match state {
                    "begin" | "failed" if self.parallel_backup => return,
                    "begin" => {
                        if self
                            .b_active
                            .as_ref()
                            .is_some_and(|a| a.key == key && a.attempt >= attempt)
                        {
                            return;
                        }
                        self.clear_backup_active();
                        self.b_active = Some(ActiveArchive {
                            key: key.into(),
                            attempt,
                            budget,
                        });
                    }
                    "failed" => {
                        if self
                            .b_active
                            .as_ref()
                            .is_some_and(|a| a.key == key && a.attempt == attempt)
                        {
                            self.clear_backup_active();
                        }
                    }
                    "skipped" | "success" => {
                        if self
                            .b_active
                            .as_ref()
                            .is_some_and(|a| a.key == key && a.attempt > attempt)
                        {
                            return;
                        }
                        if (self.b_settled.len() as u64) >= self.b_count
                            || budget
                                > self
                                    .b_total
                                    .saturating_sub(self.b_finished.saturating_add(self.b_skipped))
                        {
                            self.reset_backup();
                            return;
                        }
                        if self.b_active.as_ref().is_some_and(|a| a.key == key) {
                            self.clear_backup_active();
                        }
                        self.b_settled.insert(key.into());
                        if state == "skipped" {
                            self.b_skipped += budget;
                        } else {
                            self.b_finished += budget;
                            if budget > 0 {
                                self.b_last_advance = t;
                                self.push_backup_point(t, self.b_finished as f64);
                            }
                        }
                    }
                    _ => return,
                }
                self.b_last_event = t;
            } else if let Some(body) = rest.strip_prefix("RESTORE_PLAN\t") {
                let f: Vec<&str> = body.split('\t').collect();
                if f.len() >= 2 {
                    let apps = f[0].parse::<u32>().unwrap_or(0);
                    let tail = f[1].parse::<u32>().unwrap_or(0);
                    if apps != 0 || tail != 0 {
                        self.mode = JobMode::Restore;
                        self.restore_cost = Estimate::default();
                        self.r_planned_apps = apps;
                        self.r_local_bytes = false;
                        self.parallel_restore_done = None;
                        self.r_planned_tail = tail;
                        self.r_tail_done = 0;
                        self.r_tail_started = false;
                        self.r_tail_start_at = 0.0;
                        self.r_tail_step_start = 0.0;
                        if self.r_start <= 0.0 {
                            self.r_start = now;
                        }
                    }
                }
            } else if let Some(body) = rest.strip_prefix("OVERLAY_ITEM\t") {
                let f: Vec<&str> = body.split('\t').collect();
                if f.len() >= 4 {
                    if self.parallel_restore_done.is_some() && f[0] == "restore_app" {
                        return;
                    }
                    let icon_user = f
                        .get(4)
                        .and_then(|s| s.parse::<u32>().ok())
                        .filter(|u| *u <= 99999);
                    let kind = if f[0].is_empty() { "app" } else { f[0] };
                    let pkg = if f[2] == "-" { "" } else { f[2] };
                    // Preparation and execution announce the same app separately. Keep its
                    // icon while the execution event's optional icon is still in flight.
                    if self.kind != kind || self.pkg != pkg || self.icon_user != icon_user {
                        self.set_icon("");
                    }
                    self.icon_user = icon_user;
                    self.kind = kind.into();
                    let cnt = f[1];
                    self.pkg = pkg.into();
                    let lbl = f[3].trim();
                    if !lbl.is_empty() {
                        self.app = lbl.into();
                    }
                    self.speed.clear();
                    self.size.clear();
                    if self.kind == "app" {
                        self.mode = JobMode::Backup;
                    } else if self.kind == "restore_app" {
                        self.mode = JobMode::Restore;
                    }
                    if cnt != "-" && !cnt.is_empty() {
                        self.count = cnt.into();
                        if let Some((a, b)) = cnt.split_once('/') {
                            if let (Ok(cur), Ok(tot)) = (a.parse::<u32>(), b.parse::<u32>()) {
                                if tot > 0 && cur <= tot {
                                    if self.kind == "app" && self.b_total > 0 {
                                        if self.backup_cost.items() != tot {
                                            let remote = self.b_remote.unwrap_or_else(|| {
                                                let config = crate::session_config::inputs();
                                                matches!(config.text_remote_type().as_deref(), Ok("webdav" | "smb"))
                                                    && config.text_backup_location().as_deref() != Ok("local")
                                            });
                                            self.backup_cost =
                                                Estimate::plan(tot, self.b_total, false, remote);
                                        }
                                        if !self.parallel_backup && cur > 0 {
                                            self.backup_cost.serial_app(cur, pkg, now);
                                        }
                                    }
                                    if self.kind == "tail" {
                                        if self.r_planned_tail == 0 {
                                            self.r_planned_tail = tot;
                                        }
                                        if !self.r_tail_started {
                                            self.r_tail_started = true;
                                            self.r_tail_start_at = now;
                                        }
                                        self.r_tail_step_start = now;
                                        if self.r_planned_apps > 0 {
                                            self.r_completed = self
                                                .parallel_restore_done
                                                .unwrap_or(self.r_planned_apps);
                                        }
                                        let done =
                                            cur.saturating_sub(1).min(self.r_planned_tail.max(1));
                                        if done > self.r_tail_done {
                                            self.r_tail_done = done;
                                        }
                                        if self.r_start <= 0.0 {
                                            self.r_start = now;
                                        }
                                        self.clear_restore_phase();
                                    } else if cur >= 1
                                        || (self.parallel_backup && self.kind == "app")
                                    {
                                        // Track item-rate for restore_app, media, verify, and backup fallback when ARCHIVE_PLAN is absent.
                                        self.on_item(&self.kind.clone(), cur, tot, now);
                                    }
                                    self.fallback_overall =
                                        Some(((u64::from(cur) * 100) / u64::from(tot)).min(100)
                                            as u32);
                                }
                            }
                        }
                    } else if matches!(self.kind.as_str(), "wifi" | "comms") {
                        self.count.clear();
                        if self.mode == JobMode::Backup {
                            let target_done = if self.kind == "wifi" { 1 } else { 2 };
                            self.advance_backup_tail(target_done, now);
                        } else {
                            if self.r_planned_tail == 0 {
                                self.r_planned_tail = 1;
                            }
                            if !self.r_tail_started {
                                self.r_tail_started = true;
                                self.r_tail_start_at = now;
                            }
                            self.r_tail_step_start = now;
                            if self.r_planned_apps > 0 {
                                self.r_completed =
                                    self.parallel_restore_done.unwrap_or(self.r_planned_apps);
                            }
                            if self.r_tail_done < self.r_planned_tail {
                                self.r_tail_done += 1;
                            }
                            if self.r_start <= 0.0 {
                                self.r_start = now;
                            }
                            self.clear_restore_phase();
                        }
                    }
                }
            } else if let Some(body) = rest.strip_prefix("OVERLAY_ICON\t") {
                if let Some((pkg, b64)) = body.split_once('\t') {
                    if !(self.parallel_restore_done.is_some() && self.kind == "restore_app")
                        && b64.len() <= 65536
                        && !self.pkg.is_empty()
                        && self.pkg == pkg
                    {
                        self.set_icon(b64);
                    }
                }
            }
        } else {
            if self.mode == JobMode::Backup {
                if line.contains("正在上傳應用備份索引") || line.contains("正在上传应用备份索引")
                {
                    self.advance_backup_tail(0, now);
                } else if line.contains("最終檔案計數核驗") || line.contains("最终文件计数核验")
                {
                    self.advance_backup_tail(3, now);
                    self.app = "最終檔案計數核驗".into();
                    self.pkg.clear();
                    self.count.clear();
                    self.size.clear();
                }
            }
            if let Some(pct) = parse_overall_line(line) {
                self.fallback_overall = Some(pct);
            }
        }
    }

    fn on_item(&mut self, new_kind: &str, cur: u32, tot: u32, now: f64) {
        if self.r_kind != new_kind || self.r_total != tot || cur < self.r_last_cur {
            let keep_start = if self.r_kind == new_kind && self.r_total == tot && self.r_start > 0.0
            {
                self.r_start
            } else {
                0.0
            };
            self.r_kind = new_kind.into();
            self.r_total = tot;
            self.r_completed = 0;
            self.r_last_cur = 0;
            self.r_last_advance = now;
            self.r_points.clear();
            self.clear_restore_phase();
            self.r_start = if keep_start > 0.0 { keep_start } else { now };
            if new_kind == "restore_app" && self.r_planned_apps == 0 {
                self.r_planned_apps = tot;
            }
        }
        if self.r_start <= 0.0 {
            self.r_start = now;
        }
        let counted = (self.parallel_backup && new_kind == "app")
            || (self.parallel_restore_done.is_some() && new_kind == "restore_app");
        let done = if counted { cur } else { cur.saturating_sub(1) };
        if cur != self.r_last_cur {
            self.r_last_cur = cur;
            self.clear_restore_phase();
        }
        if done > self.r_completed {
            self.r_completed = done;
            self.r_last_advance = now;
            if self.r_points.is_empty()
                || now - self.r_points.back().map(|point| point.time).unwrap_or(now) >= 0.25
            {
                self.r_points.push_back(ItemPoint {
                    time: now,
                    completed: done,
                });
                while self.r_points.len() > 16
                    || (self.r_points.len() > 2
                        && now - self.r_points.front().map(|point| point.time).unwrap_or(now)
                            > 120.0)
                {
                    self.r_points.pop_front();
                }
            } else if let Some(last) = self.r_points.back_mut() {
                last.time = now;
                last.completed = done;
            }
        }
    }

    fn worker_event(&mut self, body: &str, now: f64) {
        let mut f = body.split('\t');
        let (
            Some(op),
            Some(id),
            Some(pkg),
            Some(app),
            Some(entry),
            Some(stage),
            Some(unit),
            Some(done),
            Some(total),
        ) = (
            f.next(),
            f.next(),
            f.next(),
            f.next(),
            f.next(),
            f.next(),
            f.next(),
            f.next(),
            f.next(),
        )
        else {
            return;
        };
        let Ok(index) = id.parse::<u32>() else { return };
        if f.next().is_some()
            || !matches!(op, "backup" | "restore")
            || !(1..=1_000_000).contains(&index)
            || pkg.is_empty()
            || pkg.len() > 255
            || !pkg
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._".contains(&c))
            || entry.is_empty()
            || entry.len() > 128
            || !entry
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
        {
            return;
        }
        let at = self
            .workers
            .iter()
            .position(|w| w.index == index && w.op == op && w.pkg == pkg);
        match stage {
            "start" if at.is_none() && self.workers.len() < 3 => {
                if op == "backup" {
                    self.backup_cost.begin(index, 0, pkg, now);
                }
                self.workers.push(WorkerProgress {
                    op: op.into(),
                    index,
                    pkg: pkg.into(),
                    app: app.chars().take(256).collect(),
                    entry: entry.into(),
                    stage: stage.into(),
                    sample: None,
                    items: None,
                });
                self.workers.sort_by_key(|w| w.index);
            }
            "work" => {
                let Some(w) = at.map(|i| &mut self.workers[i]) else {
                    return;
                };
                if w.entry != entry {
                    w.entry = entry.into();
                    w.sample = None;
                }
                w.stage = stage.into();
                w.items = done
                    .parse::<u64>()
                    .ok()
                    .zip(total.parse::<u64>().ok())
                    .filter(|(n, t)| unit == "items" && *t > 0 && n <= t);
            }
            "done" | "failed" => {
                if let Some(i) = at {
                    if op == "backup" {
                        self.backup_cost.finish(index, now);
                    }
                    self.workers.remove(i);
                }
            }
            _ => {}
        }
    }

    pub(super) fn ingest_worker_frame(&mut self, raw: &str) -> bool {
        if let Some(event) = raw
            .strip_prefix("WEBUI_EVENT ")
            .and_then(|s| s.strip_suffix(';'))
        {
            return event.starts_with("ETA_IO\trestore\t")
                && event.ends_with("\tprogress")
                && self.eta_event(event, proc_uptime_secs());
        }
        // The FIFO reader may show a partial final line. Only a complete frame
        // for the active package AND payload can update a live row.
        let Some(body) = raw
            .strip_prefix("SBWF1\t")
            .and_then(|v| v.strip_suffix(';'))
        else {
            return false;
        };
        let mut f = body.split('\t');
        let (Some(key), Some(bytes), Some(total), Some(rate)) =
            (f.next(), f.next(), f.next(), f.next())
        else {
            return false;
        };
        let mut k = key.split('/');
        let (Some(op), Some(id), Some(pkg), Some(entry)) = (k.next(), k.next(), k.next(), k.next())
        else {
            return false;
        };
        if k.next().is_some() || f.next().is_some() {
            return false;
        }
        let (Ok(index), Ok(bytes), Ok(total), Ok(rate)) = (
            id.parse::<u32>(),
            bytes.parse::<u64>(),
            total.parse::<u64>(),
            rate.parse::<u64>(),
        ) else {
            return false;
        };
        let Some(w) = self.workers.iter_mut().find(|w| {
            w.index == index && w.op == op && w.pkg == pkg && w.entry == entry && w.stage == "work"
        }) else {
            return false;
        };
        let sample = Some((bytes, total, rate));
        if w.sample == sample {
            return false;
        }
        if op == "backup" && self.parallel_backup {
            self.backup_cost
                .archive_progress(index, entry, bytes, proc_uptime_secs());
        }
        w.sample = sample;
        true
    }

    pub(super) fn ingest_progress(&mut self, line: &str, now: f64) {
        // Tar's text frames carry neither a package nor an attempt ID. During
        // overlap only the keyed, validated archive receipts credit total bytes.
        if self.parallel_backup
            || (self.parallel_restore_done.is_some() && self.kind == "restore_app")
        {
            return;
        }
        // tar sends an explicit terminal erase after its last live frame.
        // Keep completion and ETA accounting independent of the live counters.
        if line.trim().is_empty() {
            self.speed.clear();
            self.size.clear();
            return;
        }
        let Some(frame) = parse_frame(line) else {
            return;
        };
        if self.kind == "media" && frame.creating == (self.mode == JobMode::Backup) {
            self.media_cost.media_progress(frame.bytes as u64, now);
        } else if self.kind == "restore_app" && !frame.creating {
            if let Some(pct) = frame.percent {
                self.restore_cost.decoder_fraction(pct, now);
            }
        }
        self.speed = frame.speed;
        self.size = format_bytes_short(frame.bytes);
        if frame.creating {
            if let Some(item) = self.b_active.clone() {
                if now >= self.b_last_event && item.budget > 0 {
                    let ok = match frame.percent {
                        Some(pct) if (0.0..=99.9).contains(&pct) => {
                            let expected = (frame.bytes / item.budget as f64 * 100.0).min(99.9);
                            (expected - pct).abs()
                                <= 0.5 + frame.precision / item.budget as f64 * 100.0
                        }
                        None => frame.bytes <= item.budget as f64 * 1.15,
                        _ => false,
                    };
                    if ok {
                        let prev = self.b_prev_frame;
                        self.b_prev_frame = Some(frame.bytes);
                        if prev.is_none_or(|p| frame.bytes < p) {
                            self.b_live = 0.0;
                        } else if prev.is_some_and(|p| frame.bytes > p) {
                            self.b_live = frame.bytes.clamp(0.0, item.budget as f64);
                            self.b_last_frame_at = now;
                            if let Some((pkg, entry)) = item.key.split_once('/') {
                                if let Some(index) = self.backup_cost.app_index(pkg) {
                                    self.backup_cost.archive_progress(
                                        index,
                                        entry,
                                        self.b_live as u64,
                                        now,
                                    );
                                }
                            }
                            self.b_last_advance = now;
                            let done = self.b_finished as f64 + self.b_live;
                            self.push_backup_point(now, done);
                        }
                    }
                }
            }
        }
        if let Some(pct) = frame.percent {
            if (0.5..=99.9).contains(&pct) {
                if self.r_phase_start <= 0.0 || pct < self.r_last_phase_pct {
                    self.r_phase_start = now;
                    self.r_phase_start_pct = pct;
                    self.r_last_phase_at = now;
                    self.r_last_phase_pct = pct;
                } else if pct > self.r_last_phase_pct {
                    self.r_last_phase_at = now;
                    self.r_last_phase_pct = pct;
                }
            }
        }
    }

    fn backup_tail_rem_sec(&self, now: f64) -> f64 {
        if self.b_tail_planned == 0 {
            return 0.0;
        }
        // Local archive runs end about half a second after the last receipt.
        // There is no index upload. Charge optional Wi-Fi/communications work
        // only if it actually starts. Keep the legacy estimate for unmarked plans.
        if self.b_remote == Some(false)
            && (!self.b_tail_started || self.b_tail_done >= self.b_tail_planned.saturating_sub(1))
        {
            return 0.5;
        }
        let rem_steps = self.b_tail_planned.saturating_sub(self.b_tail_done).max(1) as f64;
        if !self.b_tail_started {
            return rem_steps * 4.0;
        }
        let step_est = if self.b_tail_done >= 1
            && self.b_tail_start_at > 0.0
            && now - self.b_tail_start_at >= 2.0
        {
            let obs = ((now - self.b_tail_start_at) / self.b_tail_done as f64).clamp(2.0, 45.0);
            4.0 * 0.3 + obs * 0.7
        } else {
            4.0
        };
        let cur_spent = if self.b_tail_step_start > 0.0 && now >= self.b_tail_step_start {
            (now - self.b_tail_step_start).min(step_est - 1.0).max(0.0)
        } else {
            0.0
        };
        (rem_steps * step_est - cur_spent).max(1.0)
    }

    fn active_item_frac(&self, now: f64) -> Option<f64> {
        if self.r_total == 0 {
            return None;
        }
        let sub = if self.r_phase_start > 0.0 && now - self.r_last_phase_at <= 15.0 {
            (self.r_last_phase_pct / 100.0).clamp(0.0, 0.95)
        } else {
            0.0
        };
        let done = (self.r_completed as f64 + sub).min(self.r_total as f64);
        Some((done / self.r_total as f64).clamp(0.0, 0.99))
    }

    fn backup_pct(&self, now: f64) -> Option<u32> {
        if self.b_tail_started {
            let tail_frac =
                (self.b_tail_done as f64 / self.b_tail_planned.max(1) as f64).clamp(0.0, 1.0);
            return Some((95.0 + tail_frac * 4.0).floor().clamp(95.0, 99.0) as u32);
        }
        if self.kind == "media" && self.r_kind == "media" && self.r_total > 0 {
            let frac = self.active_item_frac(now)?;
            return if self.b_total > 0 {
                Some((90.0 + frac * 5.0).floor().clamp(90.0, 95.0) as u32)
            } else {
                Some((frac * 100.0).floor().clamp(0.0, 99.0) as u32)
            };
        }
        if self.b_total > self.b_skipped {
            let done = self.b_finished as f64 + self.b_live;
            let denom = (self.b_total - self.b_skipped) as f64;
            return Some(((done / denom) * 95.0).floor().clamp(0.0, 95.0) as u32);
        }
        if self.r_kind == "app" && self.r_total > 0 {
            let frac = self.active_item_frac(now)?;
            return Some((frac * 95.0).floor().clamp(0.0, 95.0) as u32);
        }
        None
    }

    fn backup_eta_raw(&self, now: f64) -> Option<f64> {
        let tail_rem = self.backup_tail_rem_sec(now);
        if self.kind == "media" && self.r_kind == "media" && self.r_total > 0 {
            let post_tail = if self.b_total > 0 { tail_rem } else { 0.0 };
            if self.media_cost.warming() {
                return None;
            }
            if let Some(eta) = self.media_cost.estimate(now, post_tail, None) {
                return Some(eta);
            }
            return self
                .item_eta_raw(now, post_tail)
                .or_else(|| (post_tail > 0.0).then_some(post_tail.max(1.0)));
        }
        if self.b_tail_started {
            return Some(tail_rem.max(1.0));
        }
        let completed = if self.r_kind == "app" {
            self.r_completed
        } else {
            0
        };
        let mixed_local = self.b_remote == Some(false) && !self.parallel_backup
            && self.backup_cost.items() > 0 && self.b_count > self.backup_cost.items() as u64
            && self.b_skipped == 0 && completed == 0;
        if mixed_local && self.b_settled.is_empty()
            && self.b_active.as_ref().is_some_and(|a| a.budget > 0 && a.budget <= self.b_total / 4)
            && self.backup_cost.initial_apk(now)
        {
            return None;
        }
        if self.backup_cost.ready() {
            let live = if self.parallel_backup {
                self.backup_cost.archive_live()
            } else {
                self.b_live as u64
            };
            let remaining = self
                .b_total
                .saturating_sub(self.b_skipped)
                .saturating_sub(self.b_finished)
                .saturating_sub(live);
            if let Some(eta) =
                self.backup_cost
                    .estimate(now, tail_rem, Some((remaining, completed)))
            {
                let eta = if mixed_local && self.b_settled.len() == 1
                    && self.b_finished > 0 && self.b_finished <= self.b_total / 4
                {
                    eta + self.backup_cost.mixed_io_reserve(remaining)
                } else { eta };
                if self.b_remote == Some(false)
                    && !self.parallel_backup
                    && self.b_prev_frame.is_none()
                {
                    if let Some(active) = &self.b_active {
                        let elapsed = self.backup_cost.unreported_io(now, remaining, active.attempt);
                        return Some((eta - elapsed).max(1.0));
                    }
                }
                return Some(eta);
            }
        }
        if self.b_total > 0
            && now >= self.b_last_event
            && !self.b_points.is_empty()
            && now - self.b_start >= 2.0
            && now - self.b_last_advance <= 45.0
        {
            let done = self.b_finished as f64 + self.b_live;
            let remaining = (self.b_total.saturating_sub(self.b_skipped)) as f64 - done;
            if remaining <= 0.0 {
                return Some(tail_rem.max(1.0));
            }
            let base = self.b_points.front()?;
            let pause = (now - self.b_last_advance).max(0.0);
            // During short pauses between apps/archives (<= 15s), measure rate at last_advance
            // and subtract pause so ETA counts down smoothly instead of climbing backwards.
            let ref_time = if pause <= 15.0 {
                self.b_last_advance
            } else {
                self.b_last_advance + (pause - 15.0) * 0.5
            };
            let recent = done - base.bytes;
            let recent_elapsed = ref_time - base.time;
            let total_elapsed = ref_time - self.b_start;
            let rate = if recent > 0.0 && recent_elapsed >= 1.0 {
                let recent_rate = recent / recent_elapsed;
                if total_elapsed >= 15.0 && done > 0.0 {
                    (done / total_elapsed) * 0.4 + recent_rate * 0.6
                } else {
                    recent_rate
                }
            } else if done > 0.0 && total_elapsed >= 1.0 {
                done / total_elapsed
            } else {
                0.0
            };
            let rate = if self.backup_cost.items() > 0 {
                self.backup_cost
                    .fallback_rate(done, total_elapsed, completed)
                    .unwrap_or(rate)
            } else {
                rate
            };
            if rate > 0.0 && rate.is_finite() {
                let rem_sec = (remaining / rate + self.backup_cost.fixed(completed)
                    - pause.min(15.0))
                .max(1.0)
                    + tail_rem;
                if rem_sec.is_finite() && rem_sec < u64::MAX as f64 {
                    return Some(rem_sec.max(1.0));
                }
            }
        }
        // Fallback when ARCHIVE_PLAN is absent or skipped: use item-rate + current tar phase.
        self.item_eta_raw(now, tail_rem)
    }

    fn restore_pct(&self, now: f64) -> Option<u32> {
        let apps_at_tail = self.parallel_restore_done.unwrap_or(self.r_planned_apps);
        if matches!(self.kind.as_str(), "media" | "verify")
            && self.r_kind == self.kind
            && self.r_total > 0
        {
            let frac = self.active_item_frac(now)?;
            if self.r_planned_apps == 0 {
                return Some((frac * 100.0).floor().clamp(0.0, 99.0) as u32);
            }
            let denom = self.r_planned_apps as f64 + self.r_planned_tail.max(1) as f64;
            let done = apps_at_tail as f64 + self.r_tail_done as f64 + frac;
            return Some(((done / denom) * 100.0).floor().clamp(0.0, 99.0) as u32);
        }
        let denom = self.r_planned_apps as f64 + self.r_planned_tail as f64;
        if denom <= 0.0 {
            return None;
        }
        let sub_frac = if !self.r_tail_started
            && self.r_phase_start > 0.0
            && now - self.r_last_phase_at <= 15.0
        {
            (self.r_last_phase_pct / 100.0).clamp(0.0, 0.95)
        } else {
            0.0
        };
        let done = if self.r_tail_started {
            apps_at_tail as f64 + self.r_tail_done as f64
        } else {
            (self.r_completed as f64 + sub_frac).min(self.r_planned_apps as f64)
        };
        Some(((done / denom) * 100.0).floor().clamp(0.0, 99.0) as u32)
    }

    fn tail_rem_sec(&self, now: f64) -> f64 {
        if self.r_planned_tail == 0 {
            return 0.0;
        }
        // Local app-only batches have two mandatory passes (apply state and
        // release/check guards). Together they took about a second. Optional
        // media, Wi-Fi or communications steps keep the existing estimator.
        if self.r_local_bytes && self.r_planned_tail == 2 {
            return 1.0;
        }
        let rem_steps = self.r_planned_tail.saturating_sub(self.r_tail_done).max(1) as f64;
        if !self.r_tail_started {
            return rem_steps * 5.0;
        }
        let step_est = if self.r_tail_done >= 1
            && self.r_tail_start_at > 0.0
            && now - self.r_tail_start_at >= 2.0
        {
            let obs = ((now - self.r_tail_start_at) / self.r_tail_done as f64).clamp(2.0, 60.0);
            5.0 * 0.3 + obs * 0.7
        } else {
            5.0
        };
        let cur_spent = if self.r_tail_step_start > 0.0 && now >= self.r_tail_step_start {
            (now - self.r_tail_step_start).min(step_est - 1.0).max(0.0)
        } else {
            0.0
        };
        (rem_steps * step_est - cur_spent).max(1.0)
    }

    fn active_phase_rem_sec(&self, now: f64) -> Option<f64> {
        if self.r_phase_start <= 0.0
            || now - self.r_phase_start < 2.0
            || now - self.r_last_phase_at > 15.0
        {
            return None;
        }
        let delta = self.r_last_phase_pct - self.r_phase_start_pct;
        let rem = 100.0 - self.r_last_phase_pct;
        if delta < 2.0 || rem <= 0.0 {
            return None;
        }
        let sec = rem * (now - self.r_phase_start) / delta;
        (sec.is_finite() && sec < u64::MAX as f64).then_some(sec.max(1.0))
    }

    fn item_eta_raw(&self, now: f64, tail_rem: f64) -> Option<f64> {
        if self.r_total > 1 && self.r_completed >= 1 && self.r_start > 0.0 {
            let pause = (now - self.r_last_advance).max(0.0);
            let ref_time = if pause <= 15.0 {
                self.r_last_advance
            } else {
                self.r_last_advance + (pause - 15.0) * 0.5
            };
            let total_elapsed = ref_time - self.r_start;
            let remaining = self.r_total.saturating_sub(self.r_completed);
            if remaining == 0 || total_elapsed < 2.0 {
                return (tail_rem > 0.0).then_some(tail_rem.max(1.0));
            }
            let overall_rate = self.r_completed as f64 / total_elapsed;
            let mut rate = overall_rate;
            if self.r_points.len() >= 2 {
                let base = self.r_points.front()?;
                let recent_items = (self.r_completed.saturating_sub(base.completed)) as f64;
                let recent_elapsed = ref_time - base.time;
                if recent_items >= 2.0 && recent_elapsed >= 10.0 {
                    let recent_rate = recent_items / recent_elapsed;
                    if recent_rate > 0.0 {
                        rate = overall_rate * 0.5 + recent_rate * 0.5;
                    }
                }
            }
            if rate <= 0.0 || !rate.is_finite() {
                return None;
            }
            let apps_sec = if let Some(cur_rem) = self.active_phase_rem_sec(now) {
                cur_rem + (remaining.saturating_sub(1) as f64) / rate
            } else {
                ((remaining as f64) / rate - pause.min(15.0)).max(1.0)
            };
            let sec = apps_sec + tail_rem;
            if sec.is_finite() && sec < u64::MAX as f64 {
                return Some(sec.max(1.0));
            }
        }
        if self.r_total <= 1 {
            if let Some(phase_rem) = self.active_phase_rem_sec(now) {
                return Some((phase_rem + tail_rem).max(1.0));
            }
        }
        None
    }

    fn restore_eta_raw(&self, now: f64) -> Option<f64> {
        let tail_rem = self.tail_rem_sec(now);
        if matches!(self.kind.as_str(), "media" | "verify")
            && self.r_kind == self.kind
            && self.r_total > 0
        {
            let post_tail = if self.r_planned_tail > 0 {
                tail_rem
            } else {
                0.0
            };
            if self.kind == "media" {
                if self.media_cost.warming() {
                    return None;
                }
                if let Some(eta) = self.media_cost.estimate(now, post_tail, None) {
                    return Some(eta);
                }
            }
            return self
                .item_eta_raw(now, post_tail)
                .or_else(|| (post_tail > 0.0).then_some(post_tail.max(1.0)));
        }
        if self.r_tail_started && self.r_planned_tail > 0 {
            return Some(tail_rem.max(1.0));
        }
        if self.kind == "restore_app" {
            // Avoid seeding smooth() with a tail-only estimate while waiting
            // for the first measured input. Missing plans keep item-rate ETA.
            if self.restore_cost.warming()
                || (self.r_local_bytes && self.restore_cost.awaiting_interval())
            {
                return None;
            }
            if let Some(eta) = self.restore_cost.estimate(now, tail_rem, None) {
                return Some(eta);
            }
        }
        self.item_eta_raw(now, tail_rem)
    }

    fn smooth(&mut self, mode: JobMode, raw: Option<f64>, now: f64) -> Option<u64> {
        if self.smooth_mode != Some(mode) {
            self.smooth_mode = Some(mode);
            self.smooth_eta = None;
            self.smooth_at = 0.0;
            self.slow_since = 0.0;
        }
        let Some(raw_val) = raw else {
            self.smooth_eta = None;
            self.slow_since = 0.0;
            return None;
        };
        let next = match self.smooth_eta {
            Some(prev) if now >= self.smooth_at && now - self.smooth_at <= 30.0 => {
                let dt = now - self.smooth_at;
                let predicted = (prev - dt).max(1.0);
                if raw_val <= predicted {
                    self.slow_since = 0.0;
                    (predicted * 0.72 + raw_val * 0.28).max(1.0)
                } else {
                    // Anti-regression: ignore transient pauses (< 5s), then gently converge upward with slew cap.
                    if self.slow_since <= 0.0 {
                        self.slow_since = now;
                    }
                    if now - self.slow_since < 5.0 {
                        predicted
                    } else {
                        let ratio = raw_val / predicted.max(1.0);
                        let alpha = if ratio > 1.5 { 0.22 } else { 0.12 };
                        let max_up = if ratio > 1.5 {
                            2.0 * dt.max(0.5)
                        } else {
                            1.0 * dt.max(0.5)
                        };
                        let target = predicted * (1.0 - alpha) + raw_val * alpha;
                        target.min(predicted + max_up).max(1.0)
                    }
                }
            }
            _ => {
                self.slow_since = 0.0;
                raw_val.max(1.0)
            }
        };
        self.smooth_eta = Some(next);
        self.smooth_at = now;
        Some((next.ceil() as u64).max(1))
    }

    fn has_activity(&self) -> bool {
        !self.app.is_empty()
            || !self.count.is_empty()
            || !self.speed.is_empty()
            || self.b_total > 0
            || self.r_planned_apps > 0
            || self.r_total > 0
            || self.fallback_overall.is_some()
    }

    pub(super) fn snapshot_json(&mut self, now: f64, include_icon: bool) -> String {
        let mode = match self.mode {
            JobMode::Unknown => {
                if self.kind == "app" || self.b_total > 0 {
                    JobMode::Backup
                } else {
                    JobMode::Restore
                }
            }
            m => m,
        };
        let is_backup = mode == JobMode::Backup;
        let pct = if is_backup {
            self.backup_pct(now).or(self.fallback_overall)
        } else {
            self.restore_pct(now).or(self.fallback_overall)
        };
        let raw_eta = if is_backup {
            self.backup_eta_raw(now)
        } else {
            self.restore_eta_raw(now)
        };
        let eta = self.smooth(mode, raw_eta, now);
        let size = if is_backup && !self.b_tail_started && self.b_total > self.b_skipped {
            format_bytes_short(self.b_finished as f64 + self.b_live)
        } else {
            self.size.clone()
        };
        let active = self.has_activity() || !self.workers.is_empty();
        let pct_str = pct.map(|v| v.to_string()).unwrap_or_else(|| "null".into());
        let eta_str = eta.map(|v| v.to_string()).unwrap_or_else(|| "null".into());
        let icon_revision = self.icon_revision;
        let icon_user = self.icon_user.map_or(-1, i64::from);
        let icon_field = if include_icon {
            format!(",\"icon\":{}", json_str(&self.icon_b64))
        } else {
            String::new()
        };
        let workers = self
            .workers
            .iter()
            .map(WorkerProgress::json)
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"active\":{active},\"iconUser\":{icon_user},\"iconRevision\":{icon_revision},\"kind\":{},\"pkg\":{},\"app\":{},\"count\":{},\"pct\":{pct_str},\"etaSec\":{eta_str},\"speed\":{},\"size\":{},\"workers\":[{workers}]{icon_field}}}",
            json_str(&self.kind),
            json_str(&self.pkg),
            json_str(&self.app),
            json_str(&self.count),
            json_str(&self.speed),
            json_str(&size),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_summary_survives_split_delivery_and_unprocessed_entries() {
        let mut p = ConsoleProgress::default();
        let summary = b"WEBUI_EVENT RUN_SUMMARY succeeded=3 failed=1 skipped=2 total=12\r\n";
        for split in 0..=summary.len() {
            p.reset();
            p.start_run(10_000);
            p.ingest_bytes(&summary[..split], 11.0);
            p.finish_run(25_500);
            p.ingest_bytes(&summary[split..], 26.0);
            p.finish_run(99_000);
            assert_eq!(
                p.run_fields_json(),
                r#""runStartedAtMs":10000,"runEndedAtMs":25500,"runSummary":{"succeeded":3,"failed":1,"skipped":2,"total":12}"#
            );
        }
        p.clear_run();
        p.ingest_bytes(summary, 101.0);
        assert!(p.run_fields_json().contains(r#""runSummary":null"#));
        p.start_run(102_000);
        assert_eq!(
            p.run_fields_json(),
            r#""runStartedAtMs":102000,"runEndedAtMs":0,"runSummary":null"#
        );
    }

    #[test]
    fn run_summary_zero_attempts_and_invalid_replacements() {
        assert_eq!(run_counts("succeeded=0 failed=0 skipped=5 total=5"), Some([0,0,5,5]));
        assert_eq!(run_counts("total=5 failed=0 skipped=0 succeeded=0"), Some([0,0,0,5]));
        let mut p = ConsoleProgress::default();
        p.start_run(1);
        p.ingest_line("WEBUI_EVENT RUN_SUMMARY succeeded=0 failed=0 skipped=5 total=5", 1.0);
        for fields in [
            "succeeded=0 failed=0 skipped=0 total=0",
            "succeeded=4 failed=1 skipped=1 total=5",
            "succeeded=0 failed=-1 skipped=0 total=1",
            "succeeded=0 failed=0 skipped=0 total=2147483648",
            "succeeded=2147483647 failed=2147483647 skipped=1 total=2147483647",
            "succeeded=1 failed=0 skipped=0",
            "succeeded=1 failed=0 skipped=0 total=1 total=2",
        ] {
            assert_eq!(run_counts(fields), None);
            p.ingest_line(&format!("WEBUI_EVENT RUN_SUMMARY {fields}"), 2.0);
            assert_eq!(p.run.as_ref().unwrap().counts, Some([0,0,5,5]));
        }
        p.reset();
        assert!(p.run.is_none());
    }

    #[test]
    fn validation_counts_reset_between_phases() {
        let mut p = ConsoleProgress::default();
        for (kind, count, pct) in [
            ("json_check", "583/583", 100),
            ("archive_check", "0/1382", 0),
            ("archive_check", "691/1382", 50),
            ("archive_check", "1382/1382", 100),
        ] {
            p.ingest_line(
                &format!("WEBUI_EVENT OVERLAY_ITEM\t{kind}\t{count}\t-\tcheck"),
                1.0,
            );
            let state: serde_json::Value =
                serde_json::from_str(&p.snapshot_json(1.0, true)).expect("snapshot");
            assert_eq!(state["count"], count);
            assert_eq!(state["pct"], pct);
        }
    }

    #[test]
    fn overlay_icon_is_bound_to_target_user_and_item() {
        let mut p = ConsoleProgress::default();
        p.ingest_line(
            "WEBUI_EVENT OVERLAY_ITEM\trestore_app\t1/2\tcom.example.a\tA\t10",
            1.0,
        );
        p.ingest_line("WEBUI_EVENT OVERLAY_ICON\tcom.example.a\tfirst", 1.0);
        assert!(p.snapshot_json(1.0, true).contains("\"iconUser\":10"));
        assert!(p.snapshot_json(1.0, true).contains("\"icon\":\"first\""));
        let rev = p.icon_revision;
        assert!(!p.snapshot_json(1.0, false).contains("\"icon\":"));
        p.ingest_line(
            "WEBUI_EVENT OVERLAY_ITEM\trestore_app\t1/2\tcom.example.a\tA\t10",
            1.5,
        );
        assert_eq!(p.icon_b64, "first");
        assert_eq!(p.icon_revision, rev);
        p.ingest_line(
            "WEBUI_EVENT OVERLAY_ITEM\trestore_app\t1/2\tcom.example.a\tA\t0",
            1.75,
        );
        assert!(p.icon_revision > rev && p.icon_b64.is_empty());
        p.ingest_line("WEBUI_EVENT OVERLAY_ICON\tcom.example.a\tsecond", 1.75);
        let rev = p.icon_revision;
        p.ingest_line(
            "WEBUI_EVENT OVERLAY_ITEM\trestore_app\t2/2\tcom.example.b\tB\t0",
            2.0,
        );
        p.ingest_line("WEBUI_EVENT OVERLAY_ICON\tcom.example.a\tlate", 2.0);
        assert!(p.icon_revision > rev && p.icon_b64.is_empty());
        p.ingest_line(
            "WEBUI_EVENT LOCAL_WORKER\tbackup\t1\tcom.example.a\tA\tapk\tstart\t-\t-\t-\t10",
            3.0,
        );
        assert_eq!(p.workers.len(), 1);
        assert_eq!(p.icon_user, Some(10));
    }

    #[test]
    fn restore_prefetch_erase_retires_only_live_metrics() {
        let mut p = ConsoleProgress::default();
        p.ingest_line(
            "WEBUI_EVENT OVERLAY_ITEM\trestore_app\t2/3\tcom.b\tYouCut",
            1.0,
        );
        p.ingest_progress("解包約 20.0% 已處理約 20 MB 2 MB/s", 1.1);
        assert_eq!(p.speed, "2 MB/s");
        p.ingest_progress("", 1.2);
        assert!(p.speed.is_empty() && p.size.is_empty());
        assert_eq!(p.pkg, "com.b");
        assert_eq!(p.app, "YouCut");
        p.ingest_progress("解包約 10.0% 已處理約 10 MB 5 MB/s", 1.3);
        assert_eq!(p.speed, "5 MB/s");
    }

    #[test]
    fn restore_plan_subitem_and_adaptive_tail() {
        let mut p = ConsoleProgress::default();
        p.ingest_line("WEBUI_EVENT RESTORE_PLAN\t100\t4", 10.0);
        p.ingest_line(
            "WEBUI_EVENT OVERLAY_ITEM\trestore_app\t1/100\tcom.a\tAppA",
            10.0,
        );
        p.ingest_line(
            "WEBUI_EVENT OVERLAY_ITEM\trestore_app\t51/100\tcom.b\tAppB",
            110.0,
        );
        assert_eq!(p.restore_pct(110.0), Some(48));
        assert_eq!(p.restore_eta_raw(110.0).map(|v| v.ceil() as u64), Some(120));

        p.ingest_progress("解包約 10.0% 已處理約 500.0 MB 50 MB/s", 110.0);
        p.ingest_progress("解包約 20.0% 已處理約 1.0 GB 50 MB/s", 120.0);
        let eta_large = p.restore_eta_raw(120.0).unwrap();
        assert!(eta_large > 180.0 && eta_large < 220.0, "got {eta_large}");

        p.ingest_line(
            "WEBUI_EVENT OVERLAY_ITEM\ttail\t1/4\t-\t批量套用權限與 SSAID",
            210.0,
        );
        assert_eq!(p.restore_pct(210.0), Some(96));
        assert_eq!(p.restore_eta_raw(210.0).map(|v| v.ceil() as u64), Some(20));

        p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\twifi\t-\t-\tWi-Fi 設定", 220.0);
        assert_eq!(p.restore_pct(220.0), Some(97));
        let tail_eta = p.restore_eta_raw(220.0).unwrap();
        assert!(tail_eta >= 25.0 && tail_eta <= 26.0, "got {tail_eta}");
    }

    #[test]
    fn local_restore_does_not_seed_eta_from_one_decoder_read() {
        let mut p = ConsoleProgress::default();
        p.ingest_bytes(
            b"WEBUI_EVENT RESTORE_PLAN\t3\t2\nWEBUI_EVENT ETA_PLAN\trestore\t3\t755039560\tlocal\nWEBUI_EVENT ETA_ITEM\trestore\t1\t488456603\tbegin\nWEBUI_EVENT OVERLAY_ITEM\trestore_app\t1/3\tcom.a\tA\n",
            1.0,
        );
        p.ingest_line("WEBUI_EVENT ETA_IO\trestore\t1:1\tuser\t0\t488456333\tbegin", 1.32);
        p.ingest_line("WEBUI_EVENT ETA_IO\trestore\t1:1\tuser\t1966125\t488456333\tprogress", 1.83);
        assert!(p.snapshot_json(1.93, false).contains("\"etaSec\":null"));
        assert!(p.smooth_eta.is_none());
        p.ingest_line("WEBUI_EVENT ETA_IO\trestore\t1:1\tuser\t56362250\t488456333\tprogress", 2.08);
        assert!(p.restore_eta_raw(2.18).is_some_and(|v| (8.0..10.0).contains(&v)));

        let mut q = ConsoleProgress::default();
        q.ingest_bytes(b"WEBUI_EVENT RESTORE_PLAN\t2\t2\nWEBUI_EVENT ETA_PLAN\trestore\t2\t2000\tlocal\nWEBUI_EVENT ETA_ITEM\trestore\t1\t1000\tbegin\nWEBUI_EVENT OVERLAY_ITEM\trestore_app\t1/2\tcom.a\tA\n", 1.0);
        q.ingest_line("WEBUI_EVENT ETA_IO\trestore\t1\tuser\t0\t1000\tbegin", 1.2);
        q.ingest_line("WEBUI_EVENT ETA_IO\trestore\t1\tuser\t1000\t1000\tend", 1.8);
        assert!(q.restore_eta_raw(1.8).is_some());
    }

    #[test]
    fn local_restore_tail_requires_app_only_plan_with_known_bytes() {
        for (count, bytes, location, steps, expected) in [
            (3, "4000", "\tlocal", 2, 1.0),
            (3, "4000", "\tremote", 2, 10.0),
            (3, "4000", "", 2, 10.0),
            (3, "-", "\tlocal", 2, 10.0),
            (3, "0", "\tlocal", 2, 10.0),
            (2, "4000", "\tlocal", 2, 10.0),
            (3, "4000", "\tlocal", 3, 15.0),
        ] {
            let mut p = ConsoleProgress::default();
            p.ingest_line(&format!("WEBUI_EVENT RESTORE_PLAN\t3\t{steps}"), 1.0);
            p.ingest_line(
                &format!("WEBUI_EVENT ETA_PLAN\trestore\t{count}\t{bytes}{location}"),
                2.0,
            );
            assert_eq!(p.tail_rem_sec(3.0), expected);
            p.ingest_line(&format!("WEBUI_EVENT OVERLAY_ITEM\ttail\t1/{steps}\t-\tstate"), 8.0);
            assert_eq!(p.restore_eta_raw(8.0), Some(expected));
            p.ingest_line("WEBUI_EVENT RESTORE_PLAN\t3\t2", 15.0);
            assert_eq!(p.tail_rem_sec(15.0), 10.0);
        }
    }

    #[test]
    fn mixed_backup_does_not_seed_from_the_first_apk_burst() {
        let mut p = ConsoleProgress::default();
        p.ingest_line("WEBUI_EVENT ARCHIVE_PLAN\t1\t3710003200\t12", 1.0);
        p.ingest_line("WEBUI_EVENT ETA_LOCATION\tbackup\t1\tlocal", 1.0);
        p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tapp\t1/3\tcom.a\tA", 1.0);
        p.ingest_line("WEBUI_EVENT ARCHIVE_ENTRY\t1\t1.5\tcom.a/apk\tbegin\t387819520\t1", 1.5);
        p.backup_cost.archive_progress(1, "apk", 27000000, 1.7);
        assert!(p.backup_eta_raw(1.7).is_none());
        assert!(p.backup_eta_raw(7.6).is_some());
        p.ingest_line("WEBUI_EVENT ARCHIVE_ENTRY\t1\t7.7\tcom.a/apk\tsuccess\t387819520\t1", 7.7);
        assert!(p.backup_eta_raw(7.7).is_some_and(|s| s > 75.0 && s < 100.0));
        p.ingest_line("WEBUI_EVENT ARCHIVE_ENTRY\t1\t8\tcom.a/data\tbegin\t1766184960\t2", 8.0);
        p.backup_cost.archive_progress(1, "data", 400000000, 18.0);
        assert_eq!(p.backup_cost.mixed_io_reserve(4000000), 0.0);
    }

    #[test]
    fn backup_tail_only_shortens_for_the_matching_local_archive_plan() {
        let mut p = ConsoleProgress::default();
        p.ingest_line("WEBUI_EVENT ARCHIVE_PLAN\t1\t2000\t2", 1.0);
        for bad in ["0\tlocal", "1\tunknown", "1\tlocal\textra"] {
            p.ingest_line(&format!("WEBUI_EVENT ETA_LOCATION\tbackup\t{bad}"), 1.0);
            assert_eq!(p.backup_tail_rem_sec(1.0), 16.0);
        }
        p.ingest_bytes(b"WEBUI_EVENT ETA_LOCATION\tbackup\t1\tlocal\n", 1.0);
        p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tapp\t1/1\tcom.a\tA", 1.0);
        p.ingest_line("WEBUI_EVENT ARCHIVE_ENTRY\t1\t1.5\tcom.a/apk\tbegin\t1000\t1", 1.5);
        p.ingest_line("WEBUI_EVENT ARCHIVE_ENTRY\t1\t11.5\tcom.a/apk\tsuccess\t1000\t1", 11.5);
        p.ingest_line("WEBUI_EVENT ARCHIVE_ENTRY\t1\t12\tcom.a/user\tbegin\t1000\t2", 12.0);
        assert_eq!(p.backup_eta_raw(12.0), Some(10.5));
        assert_eq!(p.backup_eta_raw(19.0), Some(3.5));
        assert_eq!(p.backup_pct(19.0), Some(47));
        p.ingest_line("WEBUI_EVENT ARCHIVE_ENTRY\t1\t22\tcom.a/user\tsuccess\t1000\t2", 22.0);
        assert_eq!(p.backup_eta_raw(22.0), Some(1.0));
        p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\twifi\t-\t-\tWi-Fi", 22.2);
        assert!(p.backup_tail_rem_sec(22.2) > 1.0);
        p.ingest_line("最終檔案計數核驗", 24.0);
        assert_eq!(p.backup_eta_raw(24.0), Some(1.0));
        p.ingest_line("WEBUI_EVENT ARCHIVE_PLAN\t25\t2000\t2", 25.0);
        assert_eq!(p.backup_tail_rem_sec(25.0), 16.0);
        p.ingest_bytes(b"WEBUI_EVENT ETA_LOCATION\tbackup\t25\tremote\nWEBUI_EVENT ETA_LOCATION\tbackup\t25\tlocal\n", 25.0);
        assert_eq!(p.backup_tail_rem_sec(25.0), 16.0);
        p.reset();
        p.ingest_line("WEBUI_EVENT ETA_LOCATION\tbackup\t0\tlocal", 26.0);
        assert_eq!(p.backup_tail_rem_sec(26.0), 16.0);
    }

    #[test]
    fn backup_continuity_through_wifi_comms_verify_and_no_regression() {
        let mut p = ConsoleProgress::default();
        p.ingest_line("WEBUI_EVENT ARCHIVE_PLAN\t100.0\t1000000000\t2", 100.0);
        p.ingest_line(
            "WEBUI_EVENT ARCHIVE_ENTRY\t100.0\t100.0\tcom.a/user\tbegin\t500000000\t1",
            100.0,
        );
        p.ingest_line(
            "WEBUI_EVENT ARCHIVE_ENTRY\t100.0\t110.0\tcom.a/user\tsuccess\t500000000\t1",
            110.0,
        );
        assert_eq!(p.backup_pct(110.0), Some(47)); // 50% of 95%
                                                   // 10s remaining bytes + 4*4s backup tail = 26s
        let eta0 = p.snapshot_json(110.0, false);
        assert!(eta0.contains("\"etaSec\":26"), "got {eta0}");

        // 3s pause between apps: ETA must count down, NEVER climb backwards!
        let eta1 = p.snapshot_json(113.0, false);
        assert!(eta1.contains("\"etaSec\":23"), "got {eta1}");

        // Transition into wifi -> comms -> final verify stays in Backup mode with valid ETA
        p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\twifi\t-\t-\tWi-Fi 設定", 120.0);
        assert!(p.snapshot_json(120.0, false).contains("\"pct\":96"));
        p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tcomms\t-\t-\t通話紀錄", 124.0);
        let snap_comms = p.snapshot_json(124.0, false);
        assert!(snap_comms.contains("\"pct\":97"), "got {snap_comms}");
        assert!(!snap_comms.contains("\"etaSec\":null"), "got {snap_comms}");
        p.ingest_line("—————— 最終檔案計數核驗 ——————", 128.0);
        let snap_verify = p.snapshot_json(128.0, false);
        assert!(snap_verify.contains("\"pct\":98"), "got {snap_verify}");
        assert!(
            !snap_verify.contains("\"etaSec\":null"),
            "got {snap_verify}"
        );
    }

    #[test]
    fn media_in_batch_backup_and_restore_and_standalone_comms() {
        // Batch restore: Apps -> tail 1/4 -> Media 1/2..2/2 (must not be masked by r_tail_started)
        let mut r = ConsoleProgress::default();
        r.ingest_line("WEBUI_EVENT RESTORE_PLAN\t10\t4", 10.0);
        r.ingest_line(
            "WEBUI_EVENT OVERLAY_ITEM\ttail\t1/4\t-\t批量套用權限與 SSAID",
            30.0,
        );
        r.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tmedia\t1/2\t-\tDCIM", 35.0);
        r.ingest_progress("解包約 10.0% 已處理約 500.0 MB 50 MB/s", 35.0);
        r.ingest_progress("解包約 20.0% 已處理約 1.0 GB 50 MB/s", 45.0);
        r.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tmedia\t2/2\t-\tDownload", 115.0);
        // 1 media item took 80s -> 1 remaining media item (~80s) + tail (20s) = ~100s
        let rem = r.restore_eta_raw(115.0).unwrap();
        assert!(rem >= 95.0 && rem <= 105.0, "got {rem}");

        // Standalone comms restore (no RESTORE_PLAN) still produces a valid ETA
        let mut c = ConsoleProgress::default();
        c.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tcomms\t-\t-\t通話紀錄", 10.0);
        assert!(c.restore_eta_raw(10.0).is_some());

        // Batch backup: Apps finished -> Media 1/2..2/2 tracks media ETA + backup tail
        let mut b = ConsoleProgress::default();
        b.ingest_line("WEBUI_EVENT ARCHIVE_PLAN\t10.0\t1000\t1", 10.0);
        b.ingest_line(
            "WEBUI_EVENT ARCHIVE_ENTRY\t10.0\t20.0\ta/user\tsuccess\t1000\t1",
            20.0,
        );
        b.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tmedia\t1/2\t-\tDCIM", 25.0);
        b.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tmedia\t2/2\t-\tDownload", 45.0);
        // 1 media item took 20s -> 1 remaining (20s) + 4*4s backup tail = 36s
        let b_rem = b.backup_eta_raw(45.0).unwrap();
        assert!(b_rem >= 34.0 && b_rem <= 38.0, "got {b_rem}");
    }

    #[test]
    fn fallback_overall_and_reset_work() {
        let mut p = ConsoleProgress::default();
        let raw = "- 完成 42%\n".as_bytes();
        p.ingest_bytes(&raw[..4], 5.0);
        p.ingest_bytes(&raw[4..], 5.0);
        assert_eq!(p.fallback_overall, Some(42));
        let f = parse_frame("解包約42.5% 已處理約 500.0 MB 50 MB/s").unwrap();
        assert_eq!(f.percent, Some(42.5));
        p.reset();
        assert_eq!(p.fallback_overall, None);
        assert!(!p.has_activity());
    }

    #[test]
    fn parallel_backup_accepts_reordered_completions_without_misattributing_tar_frames() {
        let mut p = ConsoleProgress::default();
        p.ingest_line("WEBUI_EVENT ARCHIVE_PLAN\t10.0\t1000\t3", 10.0);
        p.ingest_line("WEBUI_EVENT PARALLEL_BACKUP\t1", 11.0);
        p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tapp\t0/3\t-\t備份", 11.0);
        p.ingest_line(
            "WEBUI_EVENT ARCHIVE_ENTRY\t10.0\t12.0\ta/user\tbegin\t500\t1",
            12.0,
        );
        p.ingest_progress("封裝約 50.0% 已處理約 250 B 25 KB/s", 13.0);
        assert!(p.speed.is_empty());
        p.ingest_line(
            "WEBUI_EVENT ARCHIVE_ENTRY\t10.0\t17.0\tb/user\tsuccess\t300\t1",
            17.0,
        );
        p.ingest_line(
            "WEBUI_EVENT ARCHIVE_ENTRY\t10.0\t16.0\ta/user\tsuccess\t500\t1",
            17.0,
        );
        p.ingest_line(
            "WEBUI_EVENT ARCHIVE_ENTRY\t10.0\t16.0\ta/user\tsuccess\t500\t1",
            17.0,
        );
        p.ingest_line(
            "WEBUI_EVENT ARCHIVE_ENTRY\t10.0\t16.0\tc/user\tfailed\t200\t1",
            17.0,
        );
        p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tapp\t2/3\t-\t備份", 17.0);
        assert_eq!(
            (p.b_finished, p.r_completed, p.b_last_event),
            (800, 2, 17.0)
        );
        p.ingest_line("WEBUI_EVENT PARALLEL_BACKUP\t0", 18.0);
        p.ingest_progress("封裝約 20.0% 已處理約 20 MB 2 MB/s", 19.0);
        assert_eq!(p.speed, "2 MB/s");
    }

    #[test]
    fn parallel_restore_credits_only_finalized_apps_across_waves_and_tail() {
        let mut p = ConsoleProgress::default();
        p.ingest_line("WEBUI_EVENT RESTORE_PLAN\t3\t2", 1.0);
        p.ingest_line("WEBUI_EVENT LOCAL_RESTORE_COUNT\t0\t3", 2.0);
        for i in 1..=3 {
            p.ingest_line(
                &format!("WEBUI_EVENT OVERLAY_ITEM\trestore_app\t{i}/3\tcom.test{i}\tApp{i}"),
                3.0,
            );
        }
        p.ingest_progress("解包約 90.0% 已處理約 900.0 MB 50 MB/s", 4.0);
        assert_eq!((p.restore_pct(4.0), p.count.as_str()), (Some(0), "0/3"));
        p.ingest_line("WEBUI_EVENT LOCAL_RESTORE_COUNT\t1\t3", 5.0);
        p.ingest_line("WEBUI_EVENT LOCAL_WORKERS_END\trestore", 5.1);
        p.ingest_line("WEBUI_EVENT LOCAL_RESTORE_COUNT\t0\t3", 5.2);
        p.ingest_line("WEBUI_EVENT LOCAL_RESTORE_COUNT\t4\t4", 5.3);
        assert_eq!((p.restore_pct(5.3), p.count.as_str()), (Some(20), "1/3"));
        p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\ttail\t1/2\t-\tAppState", 6.0);
        p.ingest_line("WEBUI_EVENT LOCAL_RESTORE_COUNT\t3\t3", 6.1);
        assert_eq!(p.restore_pct(6.1), Some(20));
        p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\ttail\t2/2\t-\tWiFi", 7.0);
        assert_eq!(p.restore_pct(7.0), Some(40));
    }

    #[test]
    fn parallel_rows_keep_identity_across_reordered_frames_failures_and_slot_reuse() {
        let mut p = ConsoleProgress::default();
        for (id, pkg) in [(3, "com.c"), (1, "com.a"), (2, "com.b"), (4, "com.d")] {
            p.ingest_line(
                &format!("WEBUI_EVENT LOCAL_WORKER\trestore\t{id}\t{pkg}\tTest\t-\tstart\t-\t-\t-"),
                1.0,
            );
            p.ingest_line(
                &format!(
                    "WEBUI_EVENT LOCAL_WORKER\trestore\t{id}\t{pkg}\tTest\tuser\twork\titems\t1\t3"
                ),
                1.0,
            );
        }
        assert_eq!(
            p.workers.iter().map(|w| w.index).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert!(p.ingest_worker_frame("SBWF1\trestore/2/com.b/user\t30\t100\t10;"));
        assert!(p.ingest_worker_frame("SBWF1\trestore/1/com.a/user\t50\t0\t20;"));
        assert!(!p.ingest_worker_frame("SBWF1\trestore/1/com.a/user\t50\t0\t20"));
        assert!(!p.ingest_worker_frame("SBWF1\trestore/1/com.b/user\t50\t0\t20;"));
        assert!(p.snapshot_json(2.0, false).contains(
            "\"bytes\":50,\"totalBytes\":null,\"bytesPerSec\":20,\"itemsDone\":1,\"itemsTotal\":3"
        ));
        p.ingest_line(
            "WEBUI_EVENT LOCAL_WORKER\trestore\t1\tcom.a\tTest\tobb\twork\titems\t2\t3",
            3.0,
        );
        assert!(p.workers[0].sample.is_none());
        assert!(!p.ingest_worker_frame("SBWF1\trestore/1/com.a/user\t60\t0\t20;"));
        p.ingest_line(
            "WEBUI_EVENT LOCAL_WORKER\trestore\t2\tcom.b\tTest\t-\tfailed\t-\t-\t-",
            4.0,
        );
        p.ingest_line(
            "WEBUI_EVENT LOCAL_WORKER\trestore\t4\tcom.d\tTest\t-\tstart\t-\t-\t-",
            4.1,
        );
        assert_eq!(
            p.workers.iter().map(|w| w.index).collect::<Vec<_>>(),
            vec![1, 3, 4]
        );
        assert!(!p.ingest_worker_frame("SBWF1\trestore/2/com.b/user\t60\t100\t10;"));
        p.ingest_line("WEBUI_EVENT LOCAL_WORKERS_END\trestore", 4.2);
        assert!(p.workers.is_empty());
    }
    #[test]
    fn eta_restore_mixed_sizes_excludes_install_and_tracks_live_input() {
        let mut p = ConsoleProgress::default();
        let mb = 1u64 << 20;
        let small = 10 * mb;
        let big = 10240 * mb;
        p.ingest_line("WEBUI_EVENT RESTORE_PLAN\t21\t0", 1.0);
        p.ingest_line(
            &format!("WEBUI_EVENT ETA_PLAN\trestore\t21\t{}", 20 * small + big),
            1.0,
        );
        for i in 1..=20 {
            let t = 1.0 + (i - 1) as f64 * 2.0;
            p.ingest_line(
                &format!("WEBUI_EVENT OVERLAY_ITEM\trestore_app\t{i}/21\tcom.a\tA"),
                t,
            );
            p.ingest_line(
                &format!("WEBUI_EVENT ETA_ITEM\trestore\t{i}\t{small}\tbegin"),
                t,
            );
            p.ingest_line(
                &format!("WEBUI_EVENT ETA_IO\trestore\t{i}\tuser\t0\t{small}\tbegin"),
                t + 1.8,
            );
            p.ingest_line(
                &format!("WEBUI_EVENT ETA_IO\trestore\t{i}\tuser\t{small}\t{small}\tend"),
                t + 2.0,
            );
            p.ingest_line(
                &format!("WEBUI_EVENT ETA_ITEM\trestore\t{i}\t{small}\tend"),
                t + 2.0,
            );
        }
        p.ingest_line(
            "WEBUI_EVENT OVERLAY_ITEM\trestore_app\t21/21\tcom.b\tB",
            41.0,
        );
        p.ingest_line(
            &format!("WEBUI_EVENT ETA_ITEM\trestore\t21\t{big}\tbegin"),
            41.0,
        );
        let eta = p.restore_eta_raw(41.0).unwrap();
        assert!((204.0..210.0).contains(&eta), "got {eta}");
        p.ingest_line(
            &format!("WEBUI_EVENT ETA_IO\trestore\t21\tuser\t0\t{big}\tbegin"),
            42.8,
        );
        p.ingest_line(
            &format!(
                "WEBUI_EVENT ETA_IO\trestore\t21\tuser\t{}\t{big}\tprogress",
                big / 2
            ),
            145.2,
        );
        assert_eq!(p.restore_cost.live_bytes(), big / 2);
        assert!((101.0..104.0).contains(&p.restore_eta_raw(145.2).unwrap()));
    }

    #[test]
    fn eta_backup_keeps_eighty_app_switches_after_large_archive() {
        let mut p = ConsoleProgress::default();
        let big = 20u64 << 30;
        let total = big + 80 * (5 << 20);
        p.ingest_line(&format!("WEBUI_EVENT ARCHIVE_PLAN\t1\t{total}\t81"), 1.0);
        p.b_tail_planned = 0;
        p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tapp\t1/81\tcom.a\tA", 1.0);
        p.ingest_line(
            &format!("WEBUI_EVENT ARCHIVE_ENTRY\t1\t1.25\tcom.a/user\tbegin\t{big}\t1"),
            1.25,
        );
        p.ingest_line(
            &format!("WEBUI_EVENT ARCHIVE_ENTRY\t1\t21.25\tcom.a/user\tsuccess\t{big}\t1"),
            21.25,
        );
        p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tapp\t2/81\tcom.b\tB", 21.25);
        let eta = p.backup_eta_raw(21.25).unwrap();
        assert!((20.0..21.0).contains(&eta), "got {eta}");
        assert!(p.snapshot_json(21.25, false).contains("\"etaSec\":21"));
    }

    #[test]
    fn eta_media_uses_bytes_for_both_directions_and_falls_back_on_unknown() {
        for (kind, verb) in [("media_backup", "封裝"), ("media_restore", "解包")] {
            let mut p = ConsoleProgress::default();
            let big = 35u64 << 30;
            let small = 20u64 << 20;
            p.ingest_line(
                &format!("WEBUI_EVENT ETA_PLAN\t{kind}\t2\t{}\tlocal", big + small),
                1.0,
            );
            p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tmedia\t1/2\t-\tDCIM", 1.0);
            p.ingest_line(
                &format!("WEBUI_EVENT ETA_ITEM\t{kind}\t1\t{big}\tbegin"),
                1.0,
            );
            p.ingest_line("WEBUI_EVENT ETA_MEDIA_IO\tbegin", 1.0);
            p.ingest_progress(&format!("{verb}約 28.6% 已處理約 10 GB 100 MB/s"), 101.0);
            let read = |p: &ConsoleProgress, t| {
                if kind == "media_backup" {
                    p.backup_eta_raw(t)
                } else {
                    p.restore_eta_raw(t)
                }
            };
            let eta = read(&p, 101.0).unwrap();
            assert!((249.0..260.0).contains(&eta), "got {eta}");
            p.ingest_line("WEBUI_EVENT ETA_MEDIA_IO\tend", 351.0);
            p.ingest_line(
                &format!("WEBUI_EVENT ETA_ITEM\t{kind}\t1\t{big}\tend"),
                351.0,
            );
            p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tmedia\t2/2\t-\tDocuments", 351.0);
            p.ingest_line(
                &format!("WEBUI_EVENT ETA_ITEM\t{kind}\t2\t{small}\tbegin"),
                351.0,
            );
            assert!(read(&p, 351.0).unwrap() < 4.0);
            p.reset();
            p.ingest_line(&format!("WEBUI_EVENT ETA_PLAN\t{kind}\t2\t-\tlocal"), 1.0);
            p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tmedia\t1/2\t-\tA", 1.0);
            p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\tmedia\t2/2\t-\tB", 21.0);
            assert_eq!(read(&p, 21.0), p.item_eta_raw(21.0, 0.0));
            assert_eq!(read(&p, 21.0), Some(20.0));
        }
    }

    #[test]
    fn eta_parallel_restore_counts_wall_time_once_and_rejects_stale_frames() {
        let mut p = ConsoleProgress::default();
        p.ingest_line("WEBUI_EVENT RESTORE_PLAN\t4\t0", 1.0);
        p.ingest_line("WEBUI_EVENT ETA_PLAN\trestore\t4\t4000", 1.0);
        p.ingest_line("WEBUI_EVENT LOCAL_RESTORE_COUNT\t0\t4", 1.0);
        for id in [1, 2] {
            p.ingest_line(
                &format!("WEBUI_EVENT ETA_ITEM\trestore\t{id}\t1000\tbegin"),
                1.0,
            );
            p.ingest_line(
                &format!("WEBUI_EVENT ETA_IO\trestore\t{id}\tuser\t0\t1000\tbegin"),
                3.0,
            );
        }
        for id in [2, 1] {
            let receipt = format!("WEBUI_EVENT ETA_IO\trestore\t{id}\tuser\t1000\t1000\tend");
            p.ingest_line(&receipt, 13.0);
            p.ingest_line(&receipt, 13.0);
            p.ingest_line(
                &format!("WEBUI_EVENT ETA_ITEM\trestore\t{id}\t1000\tend"),
                13.0,
            );
        }
        assert!(
            !p.ingest_worker_frame("WEBUI_EVENT ETA_IO\trestore\t1\tuser\t500\t1000\tprogress;")
        );
        assert_eq!(p.restore_cost.live_bytes(), 0);
        let eta = p.restore_eta_raw(13.0).unwrap();
        assert!((11.0..13.0).contains(&eta), "got {eta}");
    }

    #[test]
    fn eta_restore_frames_ignore_late_attempts_and_skips_without_priming_smooth() {
        let mut p = ConsoleProgress::default();
        p.ingest_bytes(b"WEBUI_EVENT RESTORE_PLAN\t3\t2\nWEBUI_EVENT ETA_PLAN\trestore\t3\t102000\nWEBUI_EVENT OVERLAY_ITEM\trestore_app\t1/3\tcom.a\tA\nWEBUI_EVENT ETA_ITEM\trestore\t1\t1000\tbegin\n", 1.0);
        p.ingest_bytes(b"WEBUI_EVENT ETA_ITEM\trestore\t1\t1000\tend\nWEBUI_EVENT OVERLAY_ITEM\trestore_app\t2/3\tcom.b\tB\nWEBUI_EVENT ETA_ITEM\trestore\t2\t1000\tbegin\n",1.7);
        assert_eq!(p.r_planned_tail, 2);
        assert!(p.snapshot_json(1.7, false).contains("\"etaSec\":null"));
        p.ingest_bytes(b"WEBUI_EVENT ETA_IO\trestore\t2:1\tuser\t0\t1000\tbegin\nWEBUI_EVENT ETA_IO\trestore\t2:1\tuser\t0\t1000\tfailed\nWEBUI_EVENT ETA_IO\trestore\t2:2\tuser\t0\t1000\tbegin\n", 2.0);
        assert!(
            !p.ingest_worker_frame("WEBUI_EVENT ETA_IO\trestore\t2:1\tuser\t800\t1000\tprogress;")
        );
        p.ingest_line(
            "WEBUI_EVENT ETA_IO\trestore\t2:2\tuser\t1000\t1000\tend",
            4.0,
        );
        let value: serde_json::Value = serde_json::from_str(&p.snapshot_json(4.0, false)).unwrap();
        assert!(value["etaSec"].as_u64().unwrap() >= 200);
    }

    #[test]
    fn eta_restore_unknown_is_item_rate_and_media_input_is_never_decoded_twice() {
        let mut p = ConsoleProgress::default();
        p.ingest_bytes(b"WEBUI_EVENT RESTORE_PLAN\t2\t0\nWEBUI_EVENT ETA_PLAN\trestore\t2\t-\nWEBUI_EVENT OVERLAY_ITEM\trestore_app\t1/2\tcom.a\tA\n",1.0);
        p.ingest_line("WEBUI_EVENT OVERLAY_ITEM\trestore_app\t2/2\tcom.b\tB", 8.0);
        assert_eq!(p.restore_eta_raw(8.0), Some(7.0));
        p.ingest_bytes(b"WEBUI_EVENT ETA_PLAN\tmedia_input\t2\t1024\tremote\nWEBUI_EVENT OVERLAY_ITEM\tmedia\t1/2\t-\tA\nWEBUI_EVENT ETA_ITEM\tmedia_input\t1\t1000\tbegin\nWEBUI_EVENT ETA_IO\trestore\t1:3\t@media\t0\t1000\tbegin\n",10.0);
        p.ingest_line(
            "WEBUI_EVENT ETA_IO\trestore\t1:3\t@media\t500\t1000\tprogress",
            20.0,
        );
        p.ingest_progress("解包約 90.0% 已處理約 900 B 100 MB/s", 20.0);
        assert_eq!(p.media_cost.live_bytes(), 500);
        assert!((12.0..15.0).contains(&p.restore_eta_raw(20.0).unwrap()));
    }

    #[test]
    fn eta_remote_unmetered_pipe_uses_only_fraction_of_listed_length() {
        let mut p = ConsoleProgress::default();
        p.ingest_bytes(b"WEBUI_EVENT RESTORE_PLAN\t2\t0\nWEBUI_EVENT ETA_PLAN\trestore\t2\t2000\nWEBUI_EVENT OVERLAY_ITEM\trestore_app\t1/2\tcom.a\tA\nWEBUI_EVENT ETA_ITEM\trestore\t1\t1000\tbegin\nWEBUI_EVENT ETA_IO\trestore\t1:9\tuser\t0\t1000\tstream\n", 1.0);
        p.ingest_progress("解包約 25.0% 已處理約 1 GB 100 MB/s", 3.0);
        assert_eq!(p.restore_cost.live_bytes(), 250);
        p.ingest_line(
            "WEBUI_EVENT ETA_IO\trestore\t1:9\tuser\t1000\t1000\tend",
            9.0,
        );
        assert_eq!(p.restore_cost.live_bytes(), 1000);
    }
}
