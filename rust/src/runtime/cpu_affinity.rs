//! Select on dedicated worker entry and refresh on work boundaries only.
use std::{cell::RefCell, fs, mem};

type Decision<T> = Result<T, &'static str>;
const MIN_FAST: usize = 2;
const PARALLEL_MIN: usize = 3;
pub(crate) const PREFERRED_LANES: usize = 8;
const CAPACITY_THRESHOLD: u64 = 65;
const FREQUENCY_THRESHOLD: u64 = 85;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Job {
    Guard,
    Transfer,
}

impl Job {
    fn minimum(self) -> usize {
        match self {
            Self::Guard => MIN_FAST,
            Self::Transfer => PARALLEL_MIN,
        }
    }
}

// Only dedicated, finite jobs. Never pin a listener, selection UI or probe.
pub(crate) fn session_job(mode: &str, cmd: &str) -> Option<Job> {
    if mode == "cleanup" {
        return Some(if cmd == "1" {
            Job::Guard
        } else {
            Job::Transfer
        });
    }
    if !heavy_session(mode, cmd) {
        return None;
    }
    Some(match mode {
        "prescan" | "list" | "metadata-index" | "catalog" | "stats" | "local" | "local-delete"
        | "appstate-run" => Job::Guard,
        _ => Job::Transfer,
    })
}

fn heavy_session(mode: &str, cmd: &str) -> bool {
    match mode {
        "backup-task" | "metadata-index" | "payload-report" | "catalog" | "stats" | "local"
        | "local-delete" | "system" => true,
        "list" => matches!(cmd, "generate" | "plan"),
        "prescan" => cmd != "selection",
        "timeline" => matches!(cmd, "backup" | "restore" | "flush"),
        "appstate-run" => !matches!(cmd, "foreground" | "facts" | "caps" | "explain" | "enqueue"),
        "restore-task" => matches!(
            cmd,
            "workflow"
                | "apps"
                | "extract"
                | "batch"
                | "media"
                | "local-worker"
                | "states"
                | "custom"
        ),
        "transfer" => matches!(
            cmd,
            "pack"
                | "archive"
                | "archive-finalize"
                | "restore-download"
                | "download"
                | "upload"
                | "single"
                | "current"
                | "verify"
                | "inventory"
                | "snapshot"
                | "benchmark"
        ),
        _ => false,
    }
}

pub(crate) fn batch_command(cmd: &str) -> Option<Job> {
    if !heavy_command(cmd) {
        return None;
    }
    Some(match cmd {
        "check-archive-batch"
        | "debug-archive"
        | "stream-bench"
        | "restore-worker"
        | "restore-zstd-source"
        | "restore-zstd-manifest"
        | "local-backup-bundles"
        | "tar-source-gated"
        | "payload-archive-set" => Job::Transfer,
        _ => Job::Guard,
    })
}

fn heavy_command(cmd: &str) -> bool {
    matches!(
        cmd,
        "dir-size"
            | "dir-size-map"
            | "dir-size-manifest"
            | "file-list"
            | "manifest"
            | "manifest-verify"
            | "check-json-batch"
            | "check-json-batch-list"
            | "entry-size-facts"
            | "changed-entry-facts"
            | "restore-tree-verify"
            | "restore-tree-verify-bytes"
            | "restore-tree-manifest-bytes"
            | "app-media-index"
            | "check-archive-batch"
            | "payload-archive-set"
            | "scan-summary"
            | "path-audit"
            | "label-audit"
            | "backup-prescan-exact-input"
            | "backup-root-index"
            | "apk-size-map"
            | "restore-catalog"
            | "remote-inventory"
            | "restore-inventory"
            | "restore-worker"
            | "debug-archive"
            | "stream-bench"
            | "internal-tree-clear"
            | "internal-tree-clear-quiet"
            | "internal-tree-clear-if-gone"
            | "internal-tree-clear-frozen"
            | "restore-package-maps"
            | "external-policy-repair-selinux"
            | "selinux-restore-external"
            | "selinux-restore"
            | "selinux-restore-group"
            | "selinux-restore-plan-group"
            | "selinux-restore-generic-plan-group"
            | "external-tree-check"
            | "external-tree-clear"
            | "external-policy-fused"
            | "external-policy-repair"
            | "restore-metadata-batch"
            | "appdetails-summary-map"
            | "appstate-match-map"
            | "appdetails-bundle-audit"
            | "appdetails-health-batch"
            | "tar-source-manifest"
            | "tar-source-gated"
            | "restore-zstd-source"
            | "restore-zstd-manifest"
            | "local-backup-bundles"
            | "restore-source-verify"
            | "restore-tree-audit-bytes"
            | "manifest-diff-cache-index"
    )
}

type Topology = (Vec<u32>, u64);

fn topology(
    allowed: &[usize],
    mut read: impl FnMut(usize, &str) -> Option<u32>,
) -> Decision<Topology> {
    // Never combine capacities and frequencies in one decision.
    [
        ("cpu_capacity", CAPACITY_THRESHOLD),
        ("cpufreq/cpuinfo_max_freq", FREQUENCY_THRESHOLD),
    ]
    .into_iter()
    .find_map(|(file, threshold)| {
        allowed
            .iter()
            .map(|&i| read(i, file).filter(|v| *v != 0))
            .collect::<Option<Vec<_>>>()
            .map(|scores| (scores, threshold))
    })
    .ok_or("sysfs")
}

fn read_topology(allowed: &[usize]) -> Decision<Topology> {
    topology(allowed, |i, file| {
        fs::read_to_string(format!("/sys/devices/system/cpu/cpu{i}/{file}"))
            .ok()?
            .trim()
            .parse()
            .ok()
    })
}

#[cfg(test)]
fn choose(
    job: Job,
    allowed: &[usize],
    read: impl FnMut(usize, &str) -> Option<u32>,
) -> Decision<Vec<usize>> {
    if allowed.len() < MIN_FAST {
        return Err("allowed");
    }
    select(job, allowed, &topology(allowed, read)?)
}

fn select(job: Job, allowed: &[usize], (scores, threshold): &Topology) -> Decision<Vec<usize>> {
    let min = *scores.iter().min().ok_or("empty")?;
    let max = *scores.iter().max().ok_or("empty")?;
    if u64::from(min) * 100 >= u64::from(max) * *threshold {
        return Err("homogeneous");
    }
    let selected: Vec<_> = allowed
        .iter()
        .copied()
        .zip(scores.iter().copied())
        .filter_map(|(cpu, value)| (u64::from(value) * 100 > u64::from(min) * 110).then_some(cpu))
        .collect();
    if selected.len() < job.minimum() {
        return Err("too_few");
    }
    Ok(selected)
}

fn current() -> Decision<Vec<usize>> {
    let mut set: libc::cpu_set_t = unsafe { mem::zeroed() };
    if unsafe { libc::sched_getaffinity(0, mem::size_of_val(&set), &mut set) } != 0 {
        return Err("getaffinity");
    }
    Ok((0..libc::CPU_SETSIZE as usize)
        .filter(|&i| unsafe { libc::CPU_ISSET(i, &set) })
        .collect())
}

#[derive(Clone)]
pub(crate) struct Plan {
    allowed: Vec<usize>,
    cpus: Vec<usize>,
}

// Inline prescan also runs inside the long-lived transfer workflow. Apply its
// lower threshold to disposable readers only, never to the parent compressor.
#[cfg(test)]
pub(crate) fn reader_plan() -> Option<std::sync::Arc<Plan>> {
    plan(Job::Guard).ok().map(std::sync::Arc::new)
}

#[cfg(test)]
fn plan(job: Job) -> Decision<Plan> {
    plan_on(job, current()?)
}

fn plan_on(job: Job, allowed: Vec<usize>) -> Decision<Plan> {
    plan_with(job, allowed, read_topology)
}

pub(crate) fn power_saving() -> bool {
    crate::session_config::inputs().os_low_battery_mode().is_some_and(|raw| {
        !matches!(
            raw.to_string_lossy().trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "off" | "no"
        )
    })
}

// Android's cpuset tasks file accepts zero for the calling thread. Its
// descendants inherit the group. No listener, parent or global mask changes.
fn move_backup_thread(tasks: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(tasks)?
        .write_all(b"0")
}

pub(crate) fn prepare_session(mode: &str, command: &str) {
    if (mode, command) != ("backup-task", "workflow")
        || crate::session_config::inputs().os_speedbackup_schedule_id().is_none_or(|id| id.is_empty())
        || power_saving()
        || unsafe { libc::geteuid() } != 0
    {
        return;
    }
    if fs::read_to_string("/proc/thread-self/cpuset")
        .is_ok_and(|group| group.trim() == "/background")
    {
        // Best effort. The normal selector always reads the effective mask
        // afterwards, even if this device lacks the group or denies the move.
        let _ = move_backup_thread("/dev/cpuset/foreground/tasks");
    }
}

fn plan_with(
    job: Job,
    allowed: Vec<usize>,
    get: impl FnOnce(&[usize]) -> Decision<Topology>,
) -> Decision<Plan> {
    // Intentional opt-out: unknown nonempty policy values also leave scheduling
    // alone. This is an optimisation only, never an admission/security decision.
    if power_saving() {
        return Err("low_battery");
    }
    if allowed.len() < MIN_FAST {
        return Err("allowed");
    }
    if allowed.len() <= job.minimum() {
        return Err("too_few");
    }
    let cpus = select(job, &allowed, &get(&allowed)?)?;
    Ok(Plan { allowed, cpus })
}

impl Plan {
    pub(crate) fn apply(&self) -> Decision<()> {
        let Self { allowed, cpus } = self;
        if &current()? != allowed {
            return Err("cpuset_changed");
        }
        let mut set: libc::cpu_set_t = unsafe { mem::zeroed() };
        for &i in cpus {
            unsafe { libc::CPU_SET(i, &mut set) }
        }
        if unsafe { libc::sched_setaffinity(0, mem::size_of_val(&set), &set) } != 0 {
            return Err("setaffinity");
        }
        if current().as_ref() != Ok(cpus) {
            // Hotplug or cpuset race. Revert to the original mask; the kernel
            // still intersects it with the current online cpuset.
            unsafe { libc::CPU_ZERO(&mut set) };
            for &i in allowed {
                unsafe { libc::CPU_SET(i, &mut set) }
            }
            unsafe { libc::sched_setaffinity(0, mem::size_of_val(&set), &set) };
            return Err("readback");
        }
        Ok(())
    }
}

pub(crate) fn worker(job: Job) {
    worker_width(job);
}

#[derive(Clone)]
struct Worker {
    job: Job,
    observed: Vec<usize>,
    decision: Decision<Vec<usize>>,
}

impl Worker {
    fn new(job: Job, mask: Decision<Vec<usize>>) -> Self {
        let mut observed = mask.as_ref().cloned().unwrap_or_default();
        let decision = mask
            .and_then(|allowed| plan_on(job, allowed))
            .and_then(|p| p.apply().map(|_| p.cpus));
        if let Ok(cpus) = &decision {
            observed.clone_from(cpus);
        }
        Self {
            job,
            observed,
            decision,
        }
    }

    fn refresh(
        &mut self,
        mask: Decision<Vec<usize>>,
        make: impl FnOnce(Job, Vec<usize>) -> Self,
    ) -> bool {
        let Ok(now) = mask else { return false };
        // Never widen a restricted mask, borrow another thread's permissions
        // or try to "undo" a system-imposed reduction. A previously skipped
        // worker can opt in when more cores become available.
        if now.is_empty() || now == self.observed || matches!(self.decision, Err("low_battery")) {
            return false;
        }
        if let Ok(bound) = &self.decision {
            if now.iter().all(|cpu| bound.contains(cpu)) {
                self.observed = now;
                return false;
            }
        }
        let next = make(self.job, now);
        let changed = next.decision != self.decision;
        *self = next;
        changed
    }
}

thread_local! {
    static CONSOLE: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
    static WORKER: RefCell<Option<Worker>> = const { RefCell::new(None) };
}

fn report(applied: &Decision<Vec<usize>>) {
    let line = match applied {
        Ok(cpus) => format!(
            "CPU_AFFINITY_APPLIED cpus={}",
            cpus.iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Err(reason) => format!("CPU_AFFINITY_SKIPPED reason={reason}"),
    };
    log::info!("{line}");
}

pub(crate) fn worker_width(job: Job) -> usize {
    WORKER
        .try_with(|cell| {
            let Ok(mut slot) = cell.try_borrow_mut() else {
                return 0;
            };
            let worker = slot.get_or_insert_with(|| {
                let w = Worker::new(job, current());
                report(&w.decision);
                w
            });
            worker.decision.as_ref().map_or(0, Vec::len)
        })
        .unwrap_or(0)
}

// Scoped children inherit the OS mask but not Rust TLS. Carry the decision
// only, never apply the parent's mask to the child. Recheck on first work.
#[derive(Clone)]
pub(crate) struct Seed(Option<Worker>);

pub(crate) fn inherit() -> Seed {
    Seed(
        WORKER
            .try_with(|c| c.try_borrow().ok()?.clone())
            .ok()
            .flatten(),
    )
}

// Shared eligibility for splittable work. Protocol limits, explicit user
// settings and available pool slots still constrain actual concurrency.
pub(crate) fn parallel_ready(width: usize) -> bool {
    width >= PARALLEL_MIN
}

impl Seed {
    // Only dedicated scan/verification threads may opt in without a parent.
    pub(crate) fn dedicated(job: Job) -> Self {
        let mut parent = inherit();
        if let Some(w) = &mut parent.0 {
            if w.job == job || (job == Job::Guard && w.decision.is_ok()) {
                // A pinned transfer already satisfies the scan threshold.
                // Don't mistake the inherited fast cluster for the full SoC.
                w.job = job;
                return parent;
            }
        }
        Self(Some(Worker {
            job,
            observed: vec![],
            decision: Err("uninitialized"),
        }))
    }

    pub(crate) fn parallel_event(&self) -> bool {
        self.0.is_some() && refresh(self.0.as_ref()).is_some_and(parallel_ready)
    }

    pub(crate) fn event(&self) {
        if self.0.is_some() {
            refresh(self.0.as_ref());
        }
    }
}

// None means the caller is not a batch worker. A failed read never grants
// parallelism. A temporarily reduced mask counts only CPUs still available.
fn refresh(seed: Option<&Worker>) -> Option<usize> {
    let mut changed = false;
    let width = WORKER
        .try_with(|cell| {
            let mut slot = cell.try_borrow_mut().ok()?;
            if slot.is_none() {
                *slot = Some(seed?.clone());
            }
            let w = slot.as_mut()?;
            if matches!(w.decision, Err("low_battery")) {
                return Some(0);
            }
            let Ok(now) = current() else { return Some(0) };
            // Compare effective masks, including temporary cpuset reductions.
            // Never publish a requested mask as the effective mask.
            if now != w.observed {
                let previous = w.observed.clone();
                let reclassified = w.refresh(Ok(now), |role, mask| Worker::new(role, Ok(mask)));
                changed = previous != w.observed;
                if changed && reclassified {
                    report(&w.decision);
                }
            }
            Some(w.decision.as_ref().map_or(0, |_| w.observed.len()))
        })
        .ok()
        .flatten();
    // Never call the UI while holding a TLS borrow or from inherited helpers.
    if changed {
        if let Ok(Some(notify)) = CONSOLE.try_with(|sink| sink.get()) {
            notify();
        }
    }
    width
}

pub(crate) fn follow_console(notify: fn()) {
    let _ = CONSOLE.try_with(|sink| sink.set(Some(notify)));
}

pub(crate) fn work_event() {
    refresh(None);
}

fn format_ranges(cpus: &[usize]) -> String {
    if cpus.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    let mut start = cpus[0];
    let mut prev = cpus[0];
    for &c in &cpus[1..] {
        if c == prev + 1 {
            prev = c;
        } else {
            parts.push(if start == prev {
                start.to_string()
            } else {
                format!("{start}–{prev}")
            });
            start = c;
            prev = c;
        }
    }
    parts.push(if start == prev {
        start.to_string()
    } else {
        format!("{start}–{prev}")
    });
    parts.join(",")
}

/// Side-effect-free SoC topology & affinity preview for the Home dashboard.
pub(crate) fn preview_spec() -> String {
    let Ok(allowed) = current() else {
        return String::new();
    };
    if allowed.is_empty() {
        return String::new();
    }
    // Preview both policies against one snapshot, with no affinity changes.
    let snapshot = read_topology(&allowed);
    let preview = |job| plan_with(job, allowed.clone(), |_| snapshot.clone());
    let guard = preview(Job::Guard);
    let transfer = preview(Job::Transfer);
    let guard_str = guard
        .as_ref()
        .map(|p| {
            p.cpus
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default();
    let transfer_str = transfer
        .as_ref()
        .map(|p| {
            p.cpus
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default();
    let reason = match (&guard, &transfer) {
        (Ok(_), Ok(_)) => "",
        (Ok(_), Err(r)) => r,
        (Err(r), _) => r,
    };
    let cores = if let Ok((scores, threshold)) = snapshot {
        let min = *scores.iter().min().unwrap_or(&0);
        let max = *scores.iter().max().unwrap_or(&0);
        let homogeneous = u64::from(min) * 100 >= u64::from(max) * threshold;
        let has_prime = if homogeneous {
            u64::from(max) * 100 > u64::from(min) * 110
        } else {
            scores.iter().any(|&v| {
                u64::from(v) * 100 > u64::from(min) * 110
                    && u64::from(v) * 100 < u64::from(max) * 95
            })
        };
        allowed
            .iter()
            .copied()
            .zip(scores)
            .map(|(cpu, score)| {
                let tier = if homogeneous {
                    if has_prime && u64::from(score) * 100 >= u64::from(max) * 95 {
                        'P'
                    } else {
                        'B'
                    }
                } else if u64::from(score) * 100 <= u64::from(min) * 110 {
                    'S'
                } else if has_prime && u64::from(score) * 100 >= u64::from(max) * 95 {
                    'P'
                } else {
                    'B'
                };
                format!("{cpu}:{tier}")
            })
            .collect::<Vec<_>>()
            .join(",")
    } else {
        allowed
            .iter()
            .map(|cpu| format!("{cpu}:A"))
            .collect::<Vec<_>>()
            .join(",")
    };
    format!("v1|guard={guard_str}|transfer={transfer_str}|cores={cores}|reason={reason}")
}

// Keep the original decision separate from the live mask (hotplug, cpusets).
pub(crate) fn worker_decision() -> String {
    WORKER
        .try_with(|once| match once.borrow().as_ref().map(|w| &w.decision) {
            Some(Ok(cpus)) => format!("applied cpus={}", format_ranges(cpus)),
            Some(Err(reason)) => format!("skipped reason={reason}"),
            None => "uninitialized".into(),
        })
        .unwrap_or_else(|_| "unknown".into())
}

/// Human-readable one-line summary for Backup / Restore Console startup logs.
pub(crate) fn console_summary() -> String {
    let tr = crate::speedscan::terminal_text;
    // A worker may already be pinned or inherit a restricted mask. Replanning
    // inside it would classify the fast cluster alone as a homogeneous SoC.
    let mask = match current() {
        Ok(cpus) if !cpus.is_empty() => format!(
            "{} {}（{} {}）",
            tr("核心"),
            format_ranges(&cpus),
            cpus.len(),
            tr("核")
        ),
        _ => tr("未知"),
    };
    if WORKER
        .try_with(|once| {
            matches!(
                once.borrow().as_ref().map(|w| &w.decision),
                Some(Err("low_battery"))
            )
        })
        .unwrap_or(false)
    {
        format!("{} · {mask}", tr("已暫停（低電量模式）"))
    } else {
        mask
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn idle_events_do_not_opt_in_and_scoped_workers_keep_their_role() {
        std::thread::spawn(|| {
            work_event();
            inherit().event();
            assert_eq!(worker_decision(), "uninitialized");
            assert!(!inherit().parallel_event());
            WORKER.with(|c| {
                *c.borrow_mut() = Some(Worker {
                    job: Job::Guard,
                    observed: vec![],
                    decision: Err("low_battery"),
                })
            });
            let seed = Seed::dedicated(Job::Guard);
            std::thread::spawn(move || {
                seed.event();
                assert_eq!(worker_decision(), "skipped reason=low_battery");
                assert!(!seed.parallel_event());
            })
            .join()
            .unwrap();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn inherited_guard_does_not_reselect_prime_cores() {
        let scores = [260, 260, 260, 260, 610, 610, 1024, 1024];
        let read = |i: usize, _: &str| Some(scores[i]);
        let initial = choose(Job::Guard, &(0..8).collect::<Vec<_>>(), read).unwrap();
        assert_eq!(initial, [4, 5, 6, 7]);
        assert_eq!(choose(Job::Guard, &initial, read).unwrap(), [6, 7]);
        std::thread::spawn(move || {
            WORKER.with(|c| {
                *c.borrow_mut() = Some(Worker {
                    job: Job::Guard,
                    observed: initial.clone(),
                    decision: Ok(initial.clone()),
                })
            });
            let seed = inherit();
            std::thread::spawn(move || {
                let mut owner = seed.0.unwrap();
                assert!(!owner.refresh(Ok(initial), |_, _| panic!("second selection")));
                assert_eq!(owner.decision, Ok(vec![4, 5, 6, 7]));
            })
            .join()
            .unwrap();
        })
        .join()
        .unwrap();
    }

    #[test]
    #[ignore = "isolated device thread changes only its own allowed mask"]
    fn live_console_event() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        worker(Job::Transfer);
        follow_console(|| {
            println!("changed {}", console_summary());
            COUNT.fetch_add(1, Ordering::Relaxed);
        });
        let seed = inherit();
        std::thread::spawn(move || {
            seed.event();
            assert!(CONSOLE.with(|c| c.get().is_none()));
        })
        .join()
        .unwrap();
        let allowed = current().unwrap();
        assert!(allowed.len() >= 3);
        let cpus = allowed[..2].to_vec();
        Plan { allowed, cpus }.apply().unwrap();
        work_event();
        work_event();
        assert_eq!(COUNT.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn eligibility_is_by_workload_only() {
        let cpus = [0, 1, 2, 3, 4];
        for n in 2..=3 {
            let data = topology(&cpus, |i, _| Some(if i < 5 - n { 300 } else { 900 })).unwrap();
            assert_eq!(select(Job::Guard, &cpus, &data).unwrap().len(), n);
            assert_eq!(
                select(Job::Transfer, &cpus, &data).is_ok(),
                parallel_ready(n)
            );
        }
    }

    #[test]
    fn parallel_work_and_transfers_share_admission() {
        for width in 0..=12 {
            assert_eq!(parallel_ready(width), width >= 3);
        }
        let scores = [300, 300, 700, 700, 1000];
        let read = |i: usize, _: &str| Some(scores[i]);
        assert_eq!(
            choose(Job::Transfer, &[0, 1, 2, 3, 4], read),
            Ok(vec![2, 3, 4])
        );
        assert!(parallel_ready(
            choose(Job::Guard, &[0, 1, 2, 3, 4], read).unwrap().len()
        ));
    }

    #[test]
    fn only_changed_masks_replan_on_work_events() {
        let mut state = Worker {
            job: Job::Transfer,
            observed: vec![0, 1, 2],
            decision: Err("too_few"),
        };
        let unexpected = |_, _| panic!("unexpected replan");
        assert!(!state.refresh(Err("getaffinity"), unexpected));
        assert!(!state.refresh(Ok(vec![0, 1, 2]), unexpected));
        assert!(state.refresh(Ok((0..8).collect()), |job, mask| {
            assert!(matches!(job, Job::Transfer));
            assert_eq!(mask.len(), 8);
            Worker {
                job,
                observed: vec![4, 5, 6, 7],
                decision: Ok(vec![4, 5, 6, 7]),
            }
        }));
        for mask in [vec![4, 5, 6, 7], vec![4, 6], vec![4, 5, 6, 7]] {
            assert!(!state.refresh(Ok(mask), unexpected));
        }
        assert!(state.refresh(Ok(vec![0, 1, 4, 5]), |job, observed| Worker {
            job,
            observed,
            decision: Err("cpuset_changed")
        }));
        state.decision = Err("low_battery");
        assert!(!state.refresh(Ok((0..8).collect()), unexpected));
    }

    #[test]
    fn only_batch_work_selects_fast_cores() {
        assert!(matches!(session_job("cleanup", "1"), Some(Job::Guard)));
        for cmd in [
            "local-backup-bundles",
            "restore-zstd-manifest",
            "restore-zstd-source",
        ] {
            assert!(matches!(batch_command(cmd), Some(Job::Transfer)));
        }
        assert!(matches!(session_job("cleanup", "0"), Some(Job::Transfer)));
        assert!(matches!(batch_command("dir-size-map"), Some(Job::Guard)));
        assert!(matches!(
            session_job("prescan", "catalog"),
            Some(Job::Guard)
        ));
        assert!(matches!(
            session_job("transfer", "benchmark"),
            Some(Job::Transfer)
        ));
        for cmd in [
            "menu-web",
            "selection-web",
            "remote-health",
            "schedule",
            "console-service",
            "file-daemon",
            "uid-frozen-check",
            "pkg-gone-check",
            "remote-probe",
            "guard-host",
        ] {
            assert!(batch_command(cmd).is_none());
        }
        for cmd in [
            "dir-size-map",
            "manifest-verify",
            "restore-zstd-source",
            "remote-inventory",
        ] {
            assert!(batch_command(cmd).is_some());
        }
        for (mode, cmd) in [
            ("timeline", "selection"),
            ("prescan", "selection"),
            ("guard", "start"),
            ("appstate-run", "facts"),
            ("transfer", "options"),
        ] {
            assert!(session_job(mode, cmd).is_none());
        }
        for (mode, cmd) in [
            ("timeline", "restore"),
            ("prescan", "catalog"),
            ("transfer", "upload"),
            ("restore-task", "workflow"),
            ("backup-task", "apps"),
        ] {
            assert!(session_job(mode, cmd).is_some());
        }
    }

    // Simulated scores exercise each layout, not a model lookup table.
    // 'first' is the first fast CPU, or None for a homogeneous topology.
    #[test]
    fn soc_layout_matrix() {
        let layouts: &[(&str, &[u32], Option<usize>)] = &[
            ("9T", &[492, 492, 492, 492, 492, 492, 1024, 1024], Some(6)),
            (
                "SD695",
                &[440, 440, 440, 440, 440, 440, 1024, 1024],
                Some(6),
            ),
            (
                "SD680",
                &[498, 498, 498, 498, 1024, 1024, 1024, 1024],
                Some(4),
            ),
            ("SD865", &[350, 350, 350, 350, 780, 780, 780, 1024], Some(4)),
            ("SD888", &[360, 360, 360, 360, 800, 800, 800, 1024], Some(4)),
            ("13", &[280, 280, 280, 855, 855, 855, 855, 1024], Some(3)),
            ("8Gen3", &[330, 330, 790, 790, 790, 855, 855, 1024], Some(2)),
            (
                "8sGen4",
                &[550, 550, 780, 780, 850, 850, 850, 1024],
                Some(2),
            ),
            ("Oryon", &[762, 762, 762, 762, 762, 762, 1024, 1024], None),
            ("G99", &[490, 490, 490, 490, 490, 490, 1024, 1024], Some(6)),
            (
                "D7200",
                &[380, 380, 380, 380, 380, 380, 1024, 1024],
                Some(6),
            ),
            (
                "D8100",
                &[430, 430, 430, 430, 1024, 1024, 1024, 1024],
                Some(4),
            ),
            ("D8300", &[410, 410, 410, 410, 930, 930, 930, 1024], Some(4)),
            ("D8400", &[502, 502, 502, 502, 880, 880, 880, 1024], Some(4)),
            (
                "D9300/9400",
                &[580, 580, 580, 580, 880, 880, 880, 1024],
                Some(4),
            ),
            (
                "Tensor G3",
                &[360, 360, 360, 360, 760, 760, 760, 760, 1024],
                Some(4),
            ),
            (
                "Exynos 2400",
                &[350, 350, 350, 350, 740, 740, 740, 850, 850, 1024],
                Some(4),
            ),
            (
                "Kirin 9000S",
                &[380, 380, 380, 380, 700, 700, 700, 700, 700, 700, 1024, 1024],
                Some(4),
            ),
            ("equal", &[777; 12], None),
            (
                "tolerance",
                &[500, 501, 549, 550, 551, 750, 950, 1024],
                Some(4),
            ),
            (
                "capacity boundary",
                &[650, 650, 1000, 1000, 1000, 1000],
                None,
            ),
            ("one fast", &[380, 380, 380, 1024], Some(3)),
            ("three fast", &[380, 380, 800, 900, 1024], Some(2)),
        ];
        for &(name, scores, first) in layouts {
            let allowed: Vec<_> = (0..scores.len()).collect();
            for (job, required) in [(Job::Guard, 2), (Job::Transfer, 3)] {
                let expect = first
                    .filter(|&i| scores.len() - i >= required)
                    .map(|i| allowed[i..].to_vec());
                let result = choose(job, &allowed, |i, file| {
                    assert_eq!(file, "cpu_capacity");
                    Some(scores[i])
                });
                assert_eq!(result.ok(), expect, "{name}, minimum={required}");
            }
        }
    }

    #[test]
    fn hotplug_and_frequency_fallback() {
        for job in [Job::Guard, Job::Transfer] {
            let scores = [280, 280, 280, 855, 855, 855, 855, 1024];
            let allowed: Vec<_> = (0..=6).collect();
            assert_eq!(
                choose(job, &allowed, |i, _| Some(scores[i])).unwrap(),
                [3, 4, 5, 6]
            );
            assert_eq!(
                choose(job, &[0, 1, 2, 7], |i, _| Some(scores[i])),
                Err("too_few")
            );
            let allowed = [0, 1, 2, 3, 4, 5, 6, 7];
            for missing in [true, false] {
                let fallback = choose(job, &allowed, |i, file| {
                    if file == "cpu_capacity" {
                        return if missing { None } else { Some(0) };
                    }
                    assert_eq!(file, "cpufreq/cpuinfo_max_freq");
                    Some(if i < 6 { 1804800 } else { 2208000 })
                });
                match job {
                    Job::Guard => assert_eq!(fallback.unwrap(), [6, 7]),
                    Job::Transfer => assert_eq!(fallback, Err("too_few")),
                }
            }
            assert_eq!(
                choose(job, &allowed, |i, file| (file != "cpu_capacity")
                    .then_some(if i < 4 { 850 } else { 1000 })),
                Err("homogeneous")
            );
            assert_eq!(
                choose(job, &allowed, |i, file| (file != "cpu_capacity")
                    .then_some(if i < 4 { 849 } else { 1000 }))
                .unwrap(),
                [4, 5, 6, 7]
            );
            assert_eq!(
                choose(job, &allowed, |i, file| {
                    if file == "cpu_capacity" && i == 0 || file != "cpu_capacity" && i == 1 {
                        None
                    } else {
                        Some(500)
                    }
                }),
                Err("sysfs")
            );
            assert_eq!(
                choose(job, &[0, 2, 5, 9, 11, 15], |i, _| Some(if i < 5 {
                    300
                } else {
                    1000
                }))
                .unwrap(),
                [5, 9, 11, 15]
            );
        }
    }
    #[test]
    #[ignore = "dedicated Android root process with foreground/background cpusets"]
    fn live_scheduled_backup_cpuset() {
        let mask = |group: &str| {
            assert_eq!(
                fs::read_to_string("/proc/thread-self/cpuset").unwrap().trim(),
                group
            );
            current().unwrap()
        };
        let job = session_job("backup-task", "workflow").unwrap();
        assert!(matches!(job, Job::Transfer));
        move_backup_thread("/dev/cpuset/background/tasks").unwrap();
        let background = mask("/background");
        assert!(move_backup_thread("/dev/null/missing").is_err());
        for (mode, command) in [
            ("restore-task", "workflow"),
            ("backup-task", "apps"),
            ("schedule", "listen"),
        ] {
            prepare_session(mode, command);
            assert_eq!(mask("/background"), background);
        }
        prepare_session("backup-task", "workflow");
        let scheduled = crate::session_config::inputs().os_speedbackup_schedule_id()
            .is_some_and(|id| !id.is_empty());
        let eligible = scheduled && !power_saving();
        let before = if eligible {
            mask("/foreground")
        } else {
            mask("/background")
        };
        // Compare the manual plan against the same post-move snapshot.
        // A mobile kernel may park a core between selection and readback.
        let expected = plan_on(job, before.clone()).map(|p| p.cpus);
        worker(job);
        work_event();
        let after = current().unwrap();
        if eligible {
            let selected = expected.expect("test device needs a usable fast cluster");
            assert!(worker_decision().starts_with("applied cpus="));
            assert!(!after.is_empty() && after.iter().all(|cpu| selected.contains(cpu)));
        } else if power_saving() {
            assert_eq!(worker_decision(), "skipped reason=low_battery");
            assert_eq!(before, after);
        }
        let child = std::thread::spawn(current).join().unwrap().unwrap();
        assert!(!child.is_empty() && child.iter().all(|cpu| after.contains(cpu)));
        println!(
            "background={background:?} before={before:?} after={after:?} child={child:?} {}",
            worker_decision()
        );
    }

    #[test]
    #[ignore = "run in a dedicated Android test process"]
    fn live_affinity_inheritance() {
        let job = match std::env::var("SB_TEST_ROLE").as_deref() {
            Ok("guard") => Job::Guard,
            Ok("transfer") => Job::Transfer,
            _ => return,
        };
        let before = current().unwrap();
        worker(job);
        work_event();
        let actual = current().unwrap();
        let reader = reader_plan();
        let expected = reader
            .as_ref()
            .map_or_else(|| actual.clone(), |v| v.cpus.clone());
        let isolated = std::thread::spawn(move || {
            if let Some(p) = reader {
                p.apply().unwrap();
            }
            let applied = current().unwrap();
            assert_eq!(
                std::thread::spawn(current).join().unwrap().unwrap(),
                applied
            );
            applied
        })
        .join()
        .unwrap();
        assert_eq!(isolated, expected);
        assert_eq!(current().unwrap(), actual);
        println!("READER cpus={isolated:?} parent={actual:?}");
        assert!(actual.iter().all(|i| before.contains(i)));
        assert_eq!(std::thread::spawn(current).join().unwrap().unwrap(), actual);
        let child = std::process::Command::new("/system/bin/cat")
            .arg("/proc/self/status")
            .output()
            .unwrap();
        let read = |buf: &str| {
            buf.lines()
                .find(|s| s.starts_with("Cpus_allowed_list:"))
                .unwrap()
                .to_owned()
        };
        let self_mask = read(&fs::read_to_string("/proc/thread-self/status").unwrap());
        assert_eq!(read(&String::from_utf8(child.stdout).unwrap()), self_mask);
        let summary = console_summary();
        assert!(summary.contains(&format_ranges(&actual)));
        println!("SUMMARY {} {summary}", worker_decision());
        println!("AFFINITY before={before:?} after={actual:?} child={self_mask}");
    }

    #[test]
    fn topology_examples() {
        let all = [0, 1, 2, 3, 4, 5, 6, 7];
        let mixed = [350, 350, 350, 750, 750, 750, 750, 1024];
        assert_eq!(
            choose(Job::Guard, &all, |i, _| Some(mixed[i])).unwrap(),
            [3, 4, 5, 6, 7]
        );
        assert_eq!(
            choose(Job::Guard, &all, |i, _| Some(
                [820, 820, 820, 900, 900, 900, 950, 1024][i]
            )),
            Err("homogeneous")
        );
        assert_eq!(
            choose(Job::Guard, &[0, 1, 7], |i, _| Some(mixed[i])),
            Err("too_few")
        );
        assert_eq!(
            choose(Job::Guard, &[0, 3, 6], |i, _| Some(mixed[i])).unwrap(),
            [3, 6]
        );
        assert!(choose(Job::Guard, &[], |_, _| None).is_err());
        assert!(choose(Job::Guard, &all, |_, _| None).is_err());
        assert!(choose(Job::Guard, &all, |_, _| Some(0)).is_err());
        assert_eq!(
            choose(Job::Guard, &all, |i, file| if file == "cpu_capacity" {
                (i != 1).then_some(2)
            } else {
                Some(mixed[i])
            })
            .unwrap(),
            [3, 4, 5, 6, 7]
        );
    }
}
