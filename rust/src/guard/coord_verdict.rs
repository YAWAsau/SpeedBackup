//! Terminal authority for events delivered by the Android observer.
//! Callback PIDs are hints, never proof of membership or authority to write.
use super::super::super::{scan_package_rows, snapshot_package_target};
use super::*;

#[derive(Debug, PartialEq, Eq)]
struct Event<'a> {
    user: i32,
    pkg: &'a str,
    uid: i32,
    pid: i32,
    kind: &'a str,
}
impl<'a> Event<'a> {
    fn parse(args: &'a [String]) -> io::Result<Self> {
        let [user, pkg, uid, pid, kind] = args else {
            return Err(invalid());
        };
        let (user, uid, pid) = (int::<i32>(user)?, int::<i32>(uid)?, int::<i32>(pid)?);
        require(user >= 0 && valid_pkg(pkg))?;
        let group = matches!(kind.as_str(), "task" | "gap" | "subscription");
        require(if group {
            pid == -1
        } else {
            pid > 1
                && matches!(
                    kind.as_str(),
                    "bound-main"
                        | "bound"
                        | "start-main"
                        | "start"
                        | "death"
                        | "refresh"
                        | "leaf"
                        | "accounting"
                )
        })?;
        require(
            (uid == -1 && group) || (uid >= 0 && uid / 100000 == user && uid % 100000 >= 10000),
        )?;
        Ok(Self {
            user,
            pkg,
            uid,
            pid,
            kind,
        })
    }

    fn operation(&self) -> &'static str {
        match self.kind {
            "bound-main" | "bound" => "bound",
            "death" => "death",
            _ => "refresh",
        }
    }
}

// An event cannot borrow a successor's guard, even across a lock-free wait.
struct Owner {
    token: i32,
    uid: i32,
    events: Arc<Observer>,
    leaf: bool,
    native: bool,
    legacy: bool,
    exclusive: bool,
    v2_parent: bool,
}
impl Owner {
    fn pin(state: &State, e: &Event<'_>) -> io::Result<Option<Self>> {
        require(!state.poisoned)?;
        if state.active(e.user, e.pkg, -1).is_empty() {
            return Ok(None);
        }
        let s = state.unique(e.user, e.pkg).ok_or_else(invalid)?;
        require(
            s.token > 0
                && s.observed_uid >= 10000
                && s.observed_uid / 100000 == e.user
                && (e.uid == -1 || e.uid == s.observed_uid),
        )?;
        Ok(Some(Self {
            token: s.token,
            uid: s.observed_uid,
            events: Arc::clone(&s.events),
            leaf: s.native_uid && s.leaf_events(),
            native: s.submitted,
            legacy: s.v1,
            exclusive: s.native_uid,
            v2_parent: exclusive_parent(s),
        }))
    }

    fn current(&self, state: &State, e: &Event<'_>) -> bool {
        !state.poisoned
            && state.unique(e.user, e.pkg).is_some_and(|s| {
                s.token == self.token
                    && s.observed_uid == self.uid
                    && Arc::ptr_eq(&s.events, &self.events)
            })
    }

    fn check(&self, e: &Event<'_>) -> io::Result<()> {
        let state = locked()?;
        require(self.current(&state, e))
    }
}

#[derive(PartialEq, Eq, Debug)]
enum Verdict {
    Safe,
    Hard,
    Noop,
}

fn finish(state: &State, e: &Event<'_>, owner: &Owner, ok: bool) -> Verdict {
    if state.poisoned || !ok {
        return Verdict::Hard;
    }
    if owner.current(state, e) {
        return Verdict::Safe;
    }
    if state.active(e.user, e.pkg, -1).is_empty() {
        Verdict::Noop
    } else {
        Verdict::Hard
    }
}

fn response(verdict: Verdict, audit: String) -> String {
    let mut result = match verdict {
        Verdict::Safe => "SAFE",
        Verdict::Hard => "HARD",
        Verdict::Noop => "NOOP",
    }
    .to_owned();
    for line in audit.lines().filter(|line| {
        line.starts_with("PROCESS_OBSERVER_") || line.starts_with("CGROUP_FREEZE_PRIMARY_")
    }) {
        result.push('\n');
        result.extend(line.chars().map(|c| if c.is_control() { ' ' } else { c }));
    }
    result
}

pub(super) fn dispatch(args: &[String]) -> Out {
    dispatch_for(args, None)
}

pub(super) fn dispatch_for(args: &[String], expected: Option<(i32, &Arc<Observer>)>) -> Out {
    let e = Event::parse(args);
    let (user, pkg) = e.as_ref().map_or((-1, "invalid"), |e| (e.user, e.pkg));
    let mut audit = String::new();
    let result = (|| -> io::Result<Verdict> {
        let e = e.as_ref().map_err(|_| invalid())?;
        let owner = {
            let state = locked()?;
            let Some(owner) = Owner::pin(&state, e)? else {
                require(expected.is_none())?;
                return Ok(Verdict::Noop);
            };
            if let Some((token, events)) = expected {
                require(token == owner.token && Arc::ptr_eq(&owner.events, events))?;
            }
            owner
        };
        let started = std::time::Instant::now();
        let outcome = apply(e, &owner, &mut audit, expected.is_none());
        let _ = writeln!(audit, "PROCESS_OBSERVER_TIMING event={} applyUs={}", e.kind, started.elapsed().as_micros());
        if outcome.is_err() {
            let _ = writeln!(
                audit,
                "PROCESS_OBSERVER_EVENT_UNCONFIRMED package={} callback={} pid={} uid={}",
                e.pkg, e.kind, e.pid, owner.uid
            );
        }
        let mut state = locked()?;
        let verdict = finish(&state, e, &owner, outcome.is_ok());
        if verdict == Verdict::Hard {
            state.fail_observer(user, pkg, "observer-event-unconfirmed", Some(owner.token));
        }
        Ok(verdict)
    })();
    let verdict = result.unwrap_or_else(|_| {
        if let Ok(mut state) = locked() {
            if e.is_ok() {
                state.fail_observer(user, pkg, "observer-event-invalid", expected.map(|x| x.0));
            } else {
                state.poison(user, pkg, "observer-event-invalid");
            }
        } else {
            mark(user, pkg, "observer-lock-unavailable", false);
        }
        Verdict::Hard
    });
    Ok(response(verdict, audit))
}

// Consume the existing leaf/parent fast receipt only for the exact live
// session. Invalidation, a queued hint and uncommitted changes are not proof.
fn apply(e: &Event<'_>, owner: &Owner, audit: &mut String, external: bool) -> io::Result<()> {
    let Event {
        user,
        pkg,
        pid,
        kind,
        ..
    } = *e;
    let uid = owner.uid;
    let _launch = (owner.v2_parent && kind == "start-main" && pid > 1)
        .then(|| owner.events.starts.enter());
    if external && owner.v2_parent && kind == "task" {
        let wait = Instant::now();
        if owner.events.starts.yield_once(Duration::from_millis(16)) {
            let _ = writeln!(audit, "PROCESS_OBSERVER_TIMING event=task launchWaitUs={}",
                wait.elapsed().as_micros());
            owner.check(e)?;
        }
    }
    let clock = std::time::Instant::now();
    require(!audio(user, pkg)?)?;
    let audio_us = clock.elapsed().as_micros();
    owner.check(e)?;
    if owner.leaf && pid > 1 {
        if kind == "start-main" {
            owner.events.hint(pid, -i64::from(uid));
        } else if matches!(kind, "leaf" | "accounting") {
            owner.events.hint(pid, 0);
            if owner.legacy && kind == "accounting" {
                dex("prepareLeaf", &[])?;
            }
        }
    }
    if kind == "task" && !owner.legacy && owner.native && owner.exclusive {
        let (stable, joined) = if external {
            let queue = &owner.events.tasks;
            let group = queue.join(owner.token, uid, pkg)?;
            queue.verify(group, || parent_receipt(e, owner, audit))?
        } else {
            (parent_receipt(e, owner, audit)?, false)
        };
        owner.check(e)?;
        if joined {
            let _ = writeln!(audit, "PROCESS_OBSERVER_COALESCED package={pkg} event=task stable={stable}");
        }
        if stable {
            let _ = writeln!(audit, "PROCESS_OBSERVER_PARENT_STABLE package={pkg} event=task audioUs={audio_us}");
            return Ok(());
        }
    }
    let event = e.operation();
    let fast_at = clock.elapsed().as_micros();
    let status = if owner.leaf && pid > 1 {
        fast(user, pkg, uid, pid, event)?
    } else if owner.native && owner.exclusive {
        send(user, pkg, uid, pid, event, owner.token, -1).to_owned()
    } else {
        "RESCAN".to_owned()
    };
    // Fast receipts and PID notifications update native state (including
    // v1 retirement) but cannot attest the contents of an entire UID.
    require(matches!(status.as_str(), "COVERED" | "RESCAN" | "INVALIDATED" | "TARGET"))?;
    let fast_us = clock.elapsed().as_micros() - fast_at;
    let _ = writeln!(audit, "PROCESS_OBSERVER_TIMING event={kind} audioUs={audio_us} fastUs={fast_us}");
    converge_uid(e, owner, audit)
}

// Only exact, nonempty primary receipts may take this path. A PID list
// from a callback or from the cgroup alone cannot exclude isolated targets.
fn exclusive_parent(s: &Session) -> bool {
    s.bound_parent && s.guard && s.submitted && s.native_uid && !s.observer_failed
        && s.owner == "backup_app_scope" && !s.v1
        && s.entries.iter().all(|r| !r.legacy() && r.path.ends_with("/cgroup.freeze"))
}
fn parent_candidate(s: &Session) -> bool {
    (1..=32).contains(&s.entries.len()) && exclusive_parent(s)
}

fn parent_receipt(e: &Event<'_>, owner: &Owner, audit: &mut String) -> io::Result<bool> {
    let clock = std::time::Instant::now();
    if owner.legacy || !owner.native || !owner.exclusive { return Ok(false); }
    let (user, pkg, uid, token) = (e.user, e.pkg, owner.uid, owner.token);
    let snapshot = || -> io::Result<Option<BTreeMap<i32,i64>>> {
        let state = locked()?;
        require(owner.current(&state, e))?;
        let s = state.unique(user, pkg).ok_or_else(invalid)?;
        if !parent_candidate(s) { return Ok(None); }
        let mut ids = BTreeMap::new();
        for row in &s.entries {
            if row.legacy() || row.token != token || row.uid != uid || row.user != user || row.pkg != pkg
                || row.pid <= 1 || row.birth <= 0 || row.saw_thaw || row.kept
                || ids.insert(row.pid, row.birth).is_some()
                || !snapshot_package_target(row.pid, pkg, user).is_some_and(|t|
                    t.uid == uid && t.start_time == row.birth as u64 && t.process == row.process)
                { return Ok(None); }
            // The daemon proves effective coverage of every birth in this
            // batch via held_pid_frozen, including the lease and reaper.
            // No per-leaf thaw or write capability is derived here.
        }
        Ok(Some(ids))
    };
    let Some(ids) = snapshot()? else { return Ok(false); };
    let mut it = ids.iter();
    let (&p,&birth) = it.next().ok_or_else(invalid)?;
    let mut op = format!("SCOPE_OBSERVER_EVENT {user} {pkg} {uid} {token} {p} stable-parent {birth}");
    for (p,b) in it { let _ = write!(op, " {p} {b}"); }
    let witness = || -> io::Result<bool> {
        owner.check(e)?;
        match native(&op, 1000)?.as_str() {
            "CGFREEZER_SCOPE result=STABLE" => Ok(true),
            "CGFREEZER_SCOPE result=RESCAN" => Ok(false),
            _ => Err(invalid()),
        }
    };
    {
        if !witness()? { return Ok(false); }
        let first_us = clock.elapsed().as_micros();
        let scan = scan_package_rows(pkg, user, false, Some(uid), true, true);
        let _ = writeln!(audit, "PROCESS_OBSERVER_WITNESS firstUs={first_us} scanUs={}", clock.elapsed().as_micros()-first_us);
        if scan.rc != 0 || scan.count as usize != ids.len() || scan.identities.len() != ids.len()
            || !scan.identities.iter().all(|(p,t)| t.uid == uid && ids.get(p) == Some(&(t.start_time as i64))
                && snapshot_package_target(*p, pkg, user).is_some_and(|now| now.same_as(t))) {
            return Ok(false);
        }
    }
    // The last kernel witness must follow the final coordinator snapshot,
    // so an arrival during local validation is also checked against the tree.
    Ok(snapshot()?.as_ref() == Some(&ids) && witness()? && owner.check(e).is_ok())
}

fn converge_uid(e: &Event<'_>, owner: &Owner, audit: &mut String) -> io::Result<()> {
    let (user, pkg, pid, kind) = (e.user, e.pkg, e.pid, e.kind);
    let reason = if kind == "task" {
        "processObserver-action-onTaskStackChanged"
    } else {
        "processObserver-action-event"
    };
    // Re-enumerate after verified churn or explicit pre-mutation refusal.
    // Never replay an uncertain RPC or a partially applied transaction.
    let mut previous = None;
    let mut pending_birth = None;
    let mut empty_retries = 0usize;
    let mut transaction = 0;
    let mut observations = 0;
    let idle = check_inventory(|final_pass| {
        observations = 0;
        transaction += 1;
        let mut proof = refresh::Proof::default();
        {
            let mut state = locked()?;
            require(owner.current(&state, e))?;
            let at = Instant::now();
            let log = refresh::full(&mut state, user, pkg, reason, &mut proof)?;
            let _ = writeln!(audit, "PROCESS_OBSERVER_TIMING event={kind} refreshUs={}", at.elapsed().as_micros());
            audit.push_str(&log);
        }
        if let Some((p, birth)) = proof.publication {
            require(!final_pass && p > 1 && birth > 0 && proof.members.is_none() && proof.turnover.is_empty())?;
            wait_publication(e, owner, p, birth)?;
            previous = None;
            return Ok(Evidence::Changed("publication"));
        }
        if !proof.turnover.is_empty() {
            require(!final_pass && proof.members.is_none())?;
            let until = Instant::now() + Duration::from_millis(160);
            for (&p, &birth) in &proof.turnover {
                require(p > 1 && birth > 0)?;
                if !retired(p, birth) {
                    await_exit(e, owner, p, birth, until)?;
                }
                require(retired(p, birth))?;
                let _ = writeln!(audit, "PROCESS_OBSERVER_INVENTORY_CHANGED package={pkg} pid={p} reason=birth_retired");
            }
            previous = None;
            return Ok(Evidence::Changed("inventory_turnover"));
        }
        let members = proof.members.ok_or_else(invalid)?;
        let ids = members
            .keys()
            .map(i32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let _ = writeln!(audit, "PROCESS_OBSERVER_PRIMARY_CGROUP_REFRESH stage=action package={pkg} callback={kind} pid={pid} alivePids={ids} outcome={} ok=true", if members.is_empty() { "skipped" } else { "ok" });
        owner.check(e)?;
        // A new isolated process may be born outside the held parent
        // between observations. Re-enumerate on both passes, even on v2.
        let mut pending = None;
        let verify_at = Instant::now();
        // Only after full refresh committed the empty map. The native
        // operation brackets TWO fresh global scans, including out-of-tree
        // names, custom UID members and SDKs, with ownership/kernel checks.
        // No coordinator lock crosses the call. An ordinary EMPTY receipt
        // cannot replace either observation.
        let paired = if members.is_empty() && owner.exclusive && owner.native && !owner.legacy {
            let state = locked()?;
            require(owner.current(&state, e))?;
            state.unique(user, pkg).is_some_and(exclusive_parent)
        } else { false };
        let mut transition = None;
        if paired {
            let op = format!("SCOPE_OBSERVER_EVENT {user} {pkg} {} {} -1 inventory-pair", owner.uid, owner.token);
            let reply = native(&op, 1000)?;
            owner.check(e)?;
            match reply.as_str() {
                "CGFREEZER_SCOPE result=EMPTY_PAIR" => {
                    let state = locked()?;
                    require(owner.current(&state, e) && state.unique(user, pkg).is_some_and(exclusive_parent))?;
                    observations = 2;
                    let _ = writeln!(audit, "PROCESS_OBSERVER_TIMING event={kind} verifyUs={} paired=true", verify_at.elapsed().as_micros());
                    return Ok(Evidence::Committed { idle: true });
                }
                "CGFREEZER_SCOPE result=STANDARD" => (),
                "CGFREEZER_SCOPE result=RESCAN reason=parent_event"
                | "CGFREEZER_SCOPE result=RESCAN reason=removed" => transition = Some(reply),
                _ => {
                    let _ = writeln!(audit, "PROCESS_OBSERVER_EMPTY package={pkg} reason=pair_verification outcome=HARD");
                    return Err(invalid());
                }
            }
        }
        let evidence = if transition.is_some() {
            Evidence::Changed("empty_membership")
        } else {
            twice(|| {
                owner.check(e)?;
                let result = corroborate(e, owner, &members, previous.as_ref(), audit, final_pass, &mut pending)
                    .inspect_err(|err| {
                        let _ = writeln!(audit, "PROCESS_OBSERVER_EVIDENCE_REJECTED package={pkg} stage=corroborate observation={observations} kind={:?}", err.kind());
                    })?;
                owner.check(e)?;
                if matches!(result, Evidence::Committed { .. }) { observations += 1; }
                Ok(result)
            })?
        };
        let _ = writeln!(audit, "PROCESS_OBSERVER_TIMING event={kind} verifyUs={}", verify_at.elapsed().as_micros());
        // A fork can enter a v2 subtree before /proc publishes the app UID.
        // Cross-check the pinned hierarchy after both independent snapshots.
        if transition.is_some() || (matches!(evidence, Evidence::Committed { idle: true })
            && owner.exclusive && owner.native && !owner.legacy)
        {
            let reply = if let Some(reply) = transition { reply } else {
                let op = format!("SCOPE_OBSERVER_EVENT {user} {pkg} {} {} -1 inventory-empty", owner.uid, owner.token);
                native(&op, 1000).inspect_err(|_| {
                    let _ = writeln!(audit, "PROCESS_OBSERVER_EMPTY package={pkg} reason=transport outcome=HARD");
                })?
            };
            owner.check(e)?;
            if reply != "CGFREEZER_SCOPE result=EMPTY" {
                let reason = match reply.strip_prefix("CGFREEZER_SCOPE result=RESCAN reason=") {
                    Some(r @ ("busy" | "restart" | "supplement" | "populated" | "freezing"
                        | "isolated" | "leaf" | "members" | "publication" | "membership" | "removed" | "parent_event")) => r,
                    _ if reply == "CGFREEZER_SCOPE result=RESCAN" => "legacy",
                    _ => {
                        let reason = match reply.as_str() {
                            "CGFREEZER_SCOPE result=HARD reason=blocked" => "blocked",
                            "CGFREEZER_SCOPE result=HARD reason=ownership" => "ownership",
                            "CGFREEZER_SCOPE result=HARD reason=lease" => "lease",
                            "CGFREEZER_SCOPE result=HARD reason=control" => "control",
                            "CGFREEZER_SCOPE result=HARD reason=request" => "request",
                            "CGFREEZER_SCOPE result=HARD" => "verification",
                            _ => "protocol",
                        };
                        let _ = writeln!(audit, "PROCESS_OBSERVER_EMPTY package={pkg} reason={reason} outcome=HARD");
                        return Err(invalid());
                    }
                };
                let delay = if final_pass { 0 } else { [8u64, 16, 32, 64][empty_retries.min(3)] };
                let _ = writeln!(audit, "PROCESS_OBSERVER_EMPTY package={pkg} reason={reason} transaction={transaction} backoffMs={delay} finalPass={final_pass} outcome=RESCAN");
                previous = None;
                empty_retries += 1;
                if delay > 0 {
                    // The coordinator and native ledger are both unlocked.
                    std::thread::sleep(Duration::from_millis(delay));
                    owner.check(e)?;
                }
                return Ok(Evidence::Changed("empty_membership"));
            }
        }
        // The package-name map can remain empty across distinct unpublished
        // processes. A changed candidate invalidates the stagnation counter,
        // never the wall deadline, transaction cap or required observations.
        let replaced = previous.as_ref().is_some_and(|last| *last != members)
            || pending_birth.zip(pending).is_some_and(|(old, now)| old != now);
        pending_birth = pending;
        previous = Some(members);
        if let Evidence::Changed(why) = evidence {
            let terminal = transaction == MAX_TRANSACTIONS || (!replaced && final_pass);
            let _ = writeln!(audit,"PROCESS_OBSERVER_EVIDENCE_CHANGED package={pkg} event={kind} pid={pid} reason={why} finalPass={terminal} generationChanged={replaced} transaction={transaction}");
            if replaced {
                // The new generation has no evidence yet. Discard the old
                // progress without extending the session's time budget.
                return Ok(Evidence::Replaced);
            }
        }
        Ok(evidence)
    })?;
    owner.check(e)?;
    require(observations == 2)?;
    let _ = writeln!(audit, "PROCESS_OBSERVER_INVENTORY_CONFIRMED package={pkg} observations={observations} idle={idle}");
    if kind == "subscription" {
        let _ = writeln!(audit, "PROCESS_OBSERVER_SUBSCRIPTION idle={idle}");
    }
    Ok(())
}

// Both observations must match the same committed PID -> birth map.
// A single rejection resets both, even if a prior observation was safe.
fn twice(mut observe: impl FnMut() -> io::Result<Evidence>) -> io::Result<Evidence> {
    let first = observe()?;
    let Evidence::Committed { idle } = first else { return Ok(first); };
    let second = observe()?;
    if matches!(second, Evidence::Committed { idle: next } if next != idle) {
        return Ok(Evidence::Changed("membership"));
    }
    Ok(second)
}

#[derive(Debug)]
enum Evidence {
    Committed { idle: bool },
    Changed(&'static str),
    Replaced,
}

// Bound stagnation independently from actual UID membership changes.
// Neither changing generations nor an endless series of births can reset
// the wall deadline or cause an unbounded number of full transactions.
const MAX_SAMPLES: usize = 5;
const MAX_TRANSACTIONS: usize = 3 * MAX_SAMPLES;
fn check_inventory(mut sample: impl FnMut(bool) -> io::Result<Evidence>) -> io::Result<bool> {
    let deadline = Instant::now() + Duration::from_millis(650);
    let mut stagnant = 0;
    for pass in 1..=MAX_TRANSACTIONS {
        if stagnant == MAX_SAMPLES || (pass > 1 && Instant::now() >= deadline) {
            return Err(invalid());
        }
        match sample(stagnant + 1 == MAX_SAMPLES || pass == MAX_TRANSACTIONS)? {
            Evidence::Committed { idle } => return Ok(idle),
            Evidence::Changed(_) => stagnant += 1,
            Evidence::Replaced => stagnant = 0,
        }
    }
    Err(invalid())
}

#[test]
fn observer_event_generation_change_discards_prior_evidence_but_stays_bounded() {
    let mut count = 0;
    let result = check_inventory(|_| {
        count += 1;
        Ok(match count {
            1..=4 => Evidence::Changed("unpublished"),
            5 => Evidence::Replaced,
            _ => twice(|| Ok(Evidence::Committed { idle: false }))?,
        })
    });
    assert_eq!(count, 6);
    assert!(!result.unwrap());
    let mut churn = 0;
    assert!(check_inventory(|last| {
        churn += 1;
        assert_eq!(last, churn == MAX_TRANSACTIONS);
        Ok(Evidence::Replaced)
    }).is_err());
    assert_eq!(churn, MAX_TRANSACTIONS);
}

// The event and perf reader are wakeups, not identity receipts. Only a
// second full scan can use the newly published name. No state lock held.
fn wait_publication(e: &Event<'_>, owner: &Owner, pid: i32, birth: i64) -> io::Result<()> {
    if pid <= 1 || birth <= 0 || absent(pid) {
        return Ok(());
    }
    let pending = || {
        if birth <= 0 || proc_birth(pid) != birth {
            return false;
        }
        let uid = uid_of(pid);
        let name = cmdline(pid);
        let waiting = uid == owner.uid
            && (name == "<pre-initialized>"
                || name.is_empty()
                || matches!(
                    name.as_str(),
                    "zygote" | "zygote32" | "zygote64" | "usap32" | "usap64"
                )
                || name.ends_with("/app_process64")
                || name.ends_with("/app_process32"));
        waiting && uid_of(pid) == uid && proc_birth(pid) == birth
    };
    if !pending() || cmdline(pid).is_empty() {
        if member_matches(e.user, e.pkg, owner.uid, pid, birth) {
            return owner.check(e);
        }
        // A process in the current UID with an unpublished or foreign
        // name cannot be certified from a callback. Wait only for this birth.
        return await_turnover(e, owner, pid, birth);
    }
    owner.check(e)?;
    let deadline = Instant::now() + Duration::from_millis(120);
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    super::super::super::task_rename_events::wait_publication(pid, deadline, pending);
    #[cfg(not(all(target_os = "android", target_arch = "aarch64")))]
    for ms in [1, 2, 4, 8, 16, 24, 32, 32] {
        if !pending() || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(
            Duration::from_millis(ms).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    owner.check(e)
}

// Called only outside the coordinator and native transaction locks.
// pidfd/perf readability is a wakeup, never a death receipt. A stale hint
// must not consume the deadline or target a recycled process.
fn await_turnover(e: &Event<'_>, owner: &Owner, pid: i32, birth: i64) -> io::Result<()> {
    await_exit(e, owner, pid, birth, Instant::now() + Duration::from_millis(48))
}

fn retired(pid: i32, birth: i64) -> bool {
    if pid <= 1 || birth <= 0 { return false; }
    let now = proc_birth(pid);
    absent(pid) || (now > 0 && now != birth)
}

fn await_exit(e: &Event<'_>, owner: &Owner, pid: i32, birth: i64, deadline: Instant) -> io::Result<()> {
    owner.check(e)?;
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() || retired(pid, birth) { return Ok(()); }
    let _ = speedbackup_native_rs::event_condition::pid_exit_event(pid, left, false);
    for ms in [1, 2, 4, 8, 16, 32, 48, 48, 8] {
        if Instant::now() >= deadline || retired(pid, birth) { break; }
        std::thread::sleep(Duration::from_millis(ms).min(deadline.saturating_duration_since(Instant::now())));
    }
    owner.check(e)
}

#[test]
fn observer_event_pair_requires_two_committed_observations() {
    for idle in [true, false] {
        let mut n = 0;
        let r = twice(|| { n += 1; Ok(Evidence::Committed { idle }) }).unwrap();
        assert!(matches!(r, Evidence::Committed {idle: i} if i == idle));
        assert_eq!(n, 2);
        for fail in [1,2] {
            let mut k = 0;
            assert!(twice(|| { k += 1; if k == fail { Err(invalid()) } else { Ok(Evidence::Committed {idle}) } }).is_err());
            assert_eq!(k, fail);
        }
        let mut k = 0;
        let r = twice(|| { k += 1; Ok(Evidence::Committed {idle: if k==1 { idle } else { !idle }}) }).unwrap();
        assert!(matches!(r,Evidence::Changed(_)));
    }
}

pub(super) fn member_matches(user: i32, pkg: &str, uid: i32, pid: i32, birth: i64) -> bool {
    pid > 1 && birth > 0 && snapshot_package_target(pid, pkg, user)
        .is_some_and(|t| t.uid == uid && t.start_time == birth as u64)
}

fn corroborate(
    e: &Event<'_>,
    owner: &Owner,
    members: &BTreeMap<i32, i64>,
    previous: Option<&BTreeMap<i32, i64>>,
    audit: &mut String,
    final_pass: bool,
    pending: &mut Option<(i32, i64)>,
) -> io::Result<Evidence> {
    let (user, pkg, uid) = (e.user, e.pkg, owner.uid);
    let scan = if owner.legacy && e.kind == "task" && !final_pass {
        super::super::super::v1_observer_rows(pkg, user, uid, owner.exclusive)
    } else {
        scan_package_rows(pkg, user, false, Some(uid), owner.exclusive, true)
    };
    if scan.rc == -4 {
        *pending = scan.pending.filter(|&(p, b)| p > 1 && b > 0);
        if let Some((p, b)) = *pending {
            let _ = writeln!(audit, "PROCESS_OBSERVER_PUBLICATION_PENDING package={pkg} candidatePid={p} candidateStart={b}");
        }
        // A task or death callback frequently has no live PID of its own.
        // Arm the independently observed candidate, never the callback PID.
        if !final_pass {
            if let Some((p, birth)) = scan.pending {
                wait_publication(e, owner, p, birth)?;
            }
        }
        return Ok(Evidence::Changed("unpublished"));
    }
    if scan.rc != 0 || scan.count < 0 {
        let _ = writeln!(audit, "PROCESS_OBSERVER_EVIDENCE_REJECTED package={pkg} stage=scan rc={} count={}",scan.rc,scan.count);
        return Err(invalid());
    }
    if scan.identities.len() != scan.count as usize {
        return Ok(Evidence::Changed("unstable_identity"));
    }
    let mut inherited = false;
    for (&p, identity) in &scan.identities {
        let birth = i64::try_from(identity.start_time).map_err(|_| invalid())?;
        require(birth > 0)?;
        if members.get(&p) != Some(&birth) {
            return Ok(Evidence::Changed("membership"));
        }
        {
            let state = locked()?;
            require(owner.current(&state, e))?;
            inherited |= !owned(&state, user, pkg, p);
        }
        if !snapshot_package_target(p, pkg, user).is_some_and(|now| now.same_as(identity)) {
            if !final_pass { await_turnover(e, owner, p, birth)?; }
            return Ok(Evidence::Changed("identity_turnover"));
        }
    }
    if members.len() != scan.identities.len() {
        if !final_pass {
            if let Some((&p, &b)) = members.iter().find(|(p, _)| !scan.identities.contains_key(p)) {
                await_turnover(e, owner, p, b)?;
            }
        }
        return Ok(Evidence::Changed("departing"));
    }
    if inherited {
        // SCOPE_PID_COVERED deliberately denies supplemental parent holds.
        // A successful refresh is not a leaf lease. Use only the existing
        // all-member kernel proof, pinned to both successful receipts.
        if !supplement_set(members, previous, scan.identities.len()) {
            return Ok(Evidence::Changed("unowned_leaf"));
        }
        owner.check(e)?;
        if !verify_supplement(user, pkg, uid, owner.token, members)? {
            // A disappearing member invalidates the entire observation pair.
            // A live but uncovered member, including a reused PID, stays HARD.
            owner.check(e)?;
            require(!final_pass)?;
            // A dying thread group may still have a proc entry after a
            // read-only RESCAN. Wait once per set, outside both locks.
            // Never accept a live/recycled PID or a transport failure.
            let gone = || members.keys().any(|&p| absent(p));
            if !gone() {
                let _ = writeln!(audit, "PROCESS_OBSERVER_SUPPLEMENT_PENDING package={pkg} members={}", members.len());
                let until = Instant::now() + Duration::from_millis(48);
                for ms in [1, 2, 4, 8, 16, 17] {
                    if gone() || Instant::now() >= until { break; }
                    std::thread::sleep(Duration::from_millis(ms).min(until.saturating_duration_since(Instant::now())));
                }
                owner.check(e)?;
            }
            require(gone())?;
            return Ok(Evidence::Changed("supplement_departure"));
        }
        let _ = writeln!(audit, "PROCESS_OBSERVER_SUPPLEMENT_VERIFIED package={pkg} members={} outcome=COVERED", members.len());
    }
    Ok(Evidence::Committed {
        idle: members.is_empty(),
    })
}

fn supplement_set(
    now: &BTreeMap<i32, i64>,
    prior: Option<&BTreeMap<i32, i64>>,
    count: usize,
) -> bool {
    now.len() == count && !now.is_empty() && prior == Some(now)
        && now.iter().all(|(&pid, &birth)| pid > 1 && birth > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn args(kind: &str, pid: &str) -> Vec<String> {
        ["0", "com.example.test", "10241", pid, kind]
            .map(str::to_string)
            .to_vec()
    }
    fn active() -> State {
        let mut st = State::default();
        st.sessions.insert(
            41,
            Session {
                token: 41,
                user: 0,
                pkg: "com.example.test".into(),
                owner: "restore_app_scope".into(),
                active: true,
                submitted: true,
                guard: true,
                respawn: true,
                observed_uid: 10241,
                ..Default::default()
            },
        );
        st
    }
    #[test]
    fn stable_task_excludes_legacy_mixed_idle_and_failed_sessions() {
        let mut s = active().sessions.remove(&41).unwrap();
        s.native_uid = true;
        s.bound_parent = true;
        assert!(!exclusive_parent(&s));
        s.owner = "backup_app_scope".into();
        assert!(exclusive_parent(&s));
        assert!(!parent_candidate(&s));
        s.entries.push(Entry { path: "/sys/fs/cgroup/uid_10241/pid_42/cgroup.freeze".into(), ..Default::default() });
        assert!(parent_candidate(&s));
        s.v1 = true;
        assert!(!exclusive_parent(&s));
        assert!(!parent_candidate(&s));
        s.v1 = false;
        s.observer_failed = true;
        assert!(!parent_candidate(&s));
        s.observer_failed = false;
        s.entries.push(Entry { path: "/dev/freezer/speedbackup_frozen_44/cgroup.procs".into(), ..Default::default() });
        assert!(!parent_candidate(&s));
    }
    #[test]
    fn observer_event_namespace_and_shape() {
        for k in [
            "start-main",
            "start",
            "bound-main",
            "bound",
            "death",
            "leaf",
            "accounting",
            "refresh",
        ] {
            assert!(Event::parse(&args(k, "42")).is_ok());
            for p in ["-1", "0", "1", "2147483648"] {
                assert!(Event::parse(&args(k, p)).is_err());
            }
        }
        for k in ["task", "subscription", "gap"] {
            assert!(Event::parse(&args(k, "-1")).is_ok());
            assert!(Event::parse(&args(k, "42")).is_err());
        }
        for k in ["", "INVALIDATED", "SAFE", "retire-killed", "death\nHARD"] {
            assert!(Event::parse(&args(k, "42")).is_err());
        }
        let mut q = args("task", "-1");
        for uid in ["-2", "0", "9999", "110241"] {
            q[2] = uid.into();
            assert!(Event::parse(&q).is_err());
        }
        q[2] = "-1".into();
        assert!(Event::parse(&q).is_ok());
        q.push("extra".into());
        assert!(Event::parse(&q).is_err());
    }

    #[test]
    fn observer_event_late_reply_and_poison_are_terminal() {
        let mut st = active();
        let q = args("death", "42");
        let e = Event::parse(&q).unwrap();
        let p = Owner::pin(&st, &e).unwrap().unwrap();
        assert_eq!(finish(&st, &e, &p, true), Verdict::Safe);
        assert_eq!(finish(&st, &e, &p, false), Verdict::Hard);
        st.poisoned = true;
        assert!(Owner::pin(&st, &e).is_err());
        assert_eq!(finish(&st, &e, &p, true), Verdict::Hard);
        st.poisoned = false;
        let s = st.sessions.get_mut(&41).unwrap();
        s.events = Arc::new(Observer::default());
        assert_eq!(finish(&st, &e, &p, true), Verdict::Hard);
        st.sessions.clear();
        assert!(Owner::pin(&st, &e).unwrap().is_none());
        assert_eq!(finish(&st, &e, &p, true), Verdict::Noop);
        assert_eq!(finish(&st, &e, &p, false), Verdict::Hard);
        st.poisoned = true;
        assert_eq!(finish(&st, &e, &p, true), Verdict::Hard);
    }

    #[test]
    fn observer_event_requires_unambiguous_owner() {
        let mut st = active();
        let q = args("subscription", "-1");
        let e = Event::parse(&q).unwrap();
        let mut s = st.sessions[&41].clone();
        s.token = 42;
        st.sessions.insert(42, s);
        assert!(Owner::pin(&st, &e).is_err());
        st.sessions.remove(&41);
        st.sessions.get_mut(&42).unwrap().observed_uid = 10242;
        assert!(Owner::pin(&st, &e).is_err());
    }

    #[test]
    fn observer_event_never_exports_native_decisions() {
        let raw = "RESCAN\nTARGET\nINVALIDATED\nSBRESULT\t1\tcgroup-refresh\nskipped\nCGROUP_FREEZE_PRIMARY_REFRESH_DONE ok=true\n";
        for (v, line) in [
            (Verdict::Hard, "HARD"),
            (Verdict::Safe, "SAFE"),
            (Verdict::Noop, "NOOP"),
        ] {
            assert_eq!(
                response(v, raw.into()),
                format!("{line}\nCGROUP_FREEZE_PRIMARY_REFRESH_DONE ok=true")
            );
        }
    }
}

#[test]
fn observer_event_resample_only_completed_changed_inventory() {
    let mut calls = 0;
    let status = check_inventory(|_| {
        calls += 1;
        if calls == 2 {
            Ok(Evidence::Committed { idle: false })
        } else {
            Ok(Evidence::Changed("membership"))
        }
    });
    assert!(!status.unwrap());
    assert_eq!(calls, 2);
    let mut attempts = 0;
    assert!(check_inventory(|last| {
        attempts += 1;
        assert_eq!(last, attempts == MAX_SAMPLES);
        Ok(Evidence::Changed("unpublished"))
    }).is_err());
    assert_eq!(attempts, MAX_SAMPLES);
    for idle in [true, false] {
        let mut step = 0;
        let status = check_inventory(|_| {
            step += 1;
            Ok(match step {
                1 => Evidence::Changed("identity_turnover"),
                2 => Evidence::Changed("departing"),
                3 => Evidence::Changed("membership"),
                _ => Evidence::Committed { idle },
            })
        }).unwrap();
        assert_eq!(status, idle);
        assert_eq!(step, 4);
    }
    assert!(check_inventory(|second| {
        assert!(!second);
        Err(invalid())
    })
    .is_err());
    assert!(check_inventory(|second| {
        assert!(!second);
        Ok(Evidence::Committed { idle: true })
    })
    .unwrap());
}

#[test]
fn observer_event_supplement_requires_exact_evidence() {
    let a = BTreeMap::from([(11, 121)]);
    let b = BTreeMap::from([(11, 121), (12, 133), (13, 141)]);
    let recycled = BTreeMap::from([(11, 122), (12, 133), (13, 141)]);
    assert!(supplement_set(&a, Some(&a), 1));
    assert!(supplement_set(&b, Some(&b), 3));
    assert!(!supplement_set(&b, None, 3));
    assert!(!supplement_set(&b, Some(&a), 3));
    assert!(!supplement_set(&b, Some(&recycled), 3));
    assert!(!supplement_set(&b, Some(&b), 2));
    for bad in [BTreeMap::new(), BTreeMap::from([(1, 42)]), BTreeMap::from([(23, 0)])] {
        assert!(!supplement_set(&bad, Some(&bad), bad.len()));
    }
}
