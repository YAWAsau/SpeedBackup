//! Release the whole restore session only after the app-state batch.
//! A guard token is evidence of ownership, never authorization to stop
//! arbitrary packages. Re-evaluate exclusions on the main controller.
use super::*;
use crate::speedscan::{process_helpers, shell_helpers::restore_guard_rows};

fn pending(dir: &Path) -> Result<BTreeSet<(String, String)>> {
    restore_guard_rows(
        &dir.join(".speedbackup_cgroup_freezer_tokens"),
        &dir.join(".speedbackup_process_observer_tokens"),
        &dir.join(".speedbackup_uid_netblock_tokens"),
    )
}
#[derive(Debug, PartialEq)]
enum Action {
    Skip,
    Frozen,
    Ordinary(bool),
}
fn action(p: &str, roles: &Roles, fast_list: &str, risk_list: &str, owned: bool) -> Result<Action> {
    if !process_helpers::is_valid_android_pkg(p) {
        return Err(invalid());
    }
    if roles.guarded(p) || roles.target(p) || guard_policy::never(p) {
        return Ok(Action::Skip);
    }
    let flags = guard_policy::classify_request(guard_policy::PolicyInput {
        pkg: p,
        restore: "1",
        home: &roles.home,
        ime: &roles.ime,
        use_home: "1",
        use_ime: "1",
        extra_fast: fast_list,
        extra_risk: risk_list,
        freeze: "auto",
        net: "1",
        net_policy: "smart",
    },
    )
    .ok_or_else(invalid)?;
    let has = |key: &str| flags.split_ascii_whitespace().any(|s| s == key);
    if !has("fast") && !has("risk") && !owned {
        return Ok(Action::Skip);
    }
    if (p.starts_with("com.android.launcher")
        || matches!(
            p,
            "com.google.android.apps.nexuslauncher"
                | "com.miui.home"
                | "com.sec.android.app.launcher"
                | "com.oppo.launcher"
                | "com.coloros.launcher"
                | "com.huawei.android.launcher"
                | "com.vivo.launcher"
        ))
        && !has("home")
    {
        return Ok(Action::Skip);
    }
    let other_ime = !roles.ime.is_empty()
        && roles.ime != "__unset__"
        && !roles.target(p)
        && (p == "com.google.android.inputmethod.latin"
            || p.starts_with("com.baidu.input")
            || p.starts_with("com.sohu.inputmethod.sogou"));
    if !other_ime && (roles.target(p) || guard_policy::home_or_ime(p)) {
        return Ok(Action::Frozen);
    }
    Ok(Action::Ordinary(has("fast")))
}
fn stop(
    job: &Session,
    pkg: &str,
    action: Action,
    reason: &str,
    playback: &mut audio_playback::Playback,
) -> Result {
    let user = root::current_user();
    let fast_settle = match action {
        Action::Skip => return Ok(()),
        Action::Frozen => {
            let dir = crate::session_config::inputs().text_speedbackup_run_tmpdir().unwrap_or_default();
            if Path::new(&dir)
                .join(".restore_frozen_uid_dirty")
                .try_exists()?
            {
                check(process_helpers::frozen_marker(std::path::Path::new(&dir), &user, pkg, None).is_ok())?;
            }
            return Ok(());
        }
        Action::Ordinary(settle) => settle,
    };
    if !crate::session_config::current().audio_playback_file.is_empty() && playback.blocks(pkg)? {
        return Ok(());
    }
    let id = user.parse::<u32>().map_err(|_| invalid())?;
    if id > i32::MAX as u32 {
        return Err(invalid());
    }
    let socket = crate::session_config::current().sb_root_socket.clone();
    if socket.is_empty() {
        return Err(invalid());
    }
    let verify = crate::session_config::current().force_stop_verify_timeout_ms.clone();
    let app = Package {
        client: root::Client { socket: &socket },
        user: &user,
        name: pkg,
        verify: if verify.is_empty() { "700" } else { &verify },
    };
    let fast = !disabled(&crate::session_config::current().restore_guard_fastpath.clone());
    if !fast {
        let delay = env_value(if fast_settle {
            "SPEEDBACKUP_CGROUP_FAST_SETTLE_BARRIER_MS"
        } else {
            "SPEEDBACKUP_PROCESS_OBSERVER_TOP_BARRIER_MS"
        });
        let _ = app.barrier(
            &format!("restore_post_state_kill_{reason}"),
            job.debug,
            crate::session_config::options().opt_speed_debug_deep() == "1",
            barrier_delay(fast_settle, &delay),
        );
    }
    let mut scan = Vec::new();
    let mut kills = Vec::new();
    let rc = restore_wait(
        &app,
        id,
        [
            "auto",
            if fast { "1" } else { "0" },
            crate::session_config::options().opt_speedbackup_restore_guard_fastpath_recheck_ms(),
            crate::session_config::options().opt_speedbackup_restore_live_guard_recheck_ms(),
            crate::session_config::options().opt_speedbackup_restore_live_guard_procwait_timeout_ms(),
            crate::session_config::options().opt_speedbackup_native_kill_timeout_ms(),
        ],
        &mut scan,
        &mut kills,
    );
    crate::sblog::at(std::path::Path::new(&crate::session_config::current().speed_debug_cmd_log.clone()),false,||{
        for data in [&scan,&kills] {
            if !data.is_empty() {log::info!("{}",String::from_utf8_lossy(data));}
        }
    });
    check(rc == 0)
}
fn sweep(job: &Session, rows: BTreeSet<(String, String)>, reason: &str) -> Result {
    let roles = Roles::load(job, true)?;
    let fast_list = setting("hard")?;
    let high = crate::session_config::current().process_observer_high_risk_packages.clone();
    let leases = optional(&job.tmp.join(CG))?;
    let mut targets = Vec::new();
    let mut seen = BTreeSet::new();
    for (pkg, label) in rows {
        if !seen.insert(pkg.clone()) || self_package(&pkg)? {
            continue;
        }
        let op = action(&pkg, &roles, &fast_list, &high, restore_token(&leases, &pkg)?.is_some())?;
        if op != Action::Skip {
            targets.push((pkg, label, op));
        }
    }
    let total = targets.len();
    let tag = "restore_post_kill_before_thaw";
    let mut playback = audio_playback::Playback::default();
    let mut failed = false;
    for (n, (pkg, label, op)) in targets.into_iter().enumerate() {
        let _ = progress(n, total, &format!("正在終止App 舊進程 {label}"), tag);
        if let Err(e) = stop(job, &pkg, op, reason, &mut playback) {
            failed = true;
            let _ = log(log::Level::Error, &format!(
                "RESTORE_POST_STATE_KILL_FAILED package={pkg} reason={reason} error={e}"
            ));
        }
        let _ = progress(
            n + 1,
            total,
            &format!("App 舊進程處理完成 {label}"),
            tag,
        );
    }
    check(!failed)
}
pub(in super::super) fn after_state(job: &Session, final_pass: bool) -> Result<bool> {
    // A lost batch receipt leaves token ownership unknown. Do not even
    // repeat the pre-release sweep. The durable journal owns recovery.
    if job.restore_docs.release_uncertain.get() {
        return Ok(false);
    }
    let reason = if final_pass {
        "restore_post_appstate_final"
    } else {
        "restore_post_appstate_done"
    };
    let switch = crate::session_config::options().opt_speedbackup_restore_post_state_guard().to_owned();
    let enabled = !disabled(&switch) && switch != "none";
    let rows = pending(job.tmp);
    let release = present(&job.tmp.join(BATCH))
        || job.tmp.join(".pause.lock").exists()
        || !matches!(&rows,Ok(v) if v.is_empty());
    let mut success = rows.is_ok();
    if release {
        let _ = ui("3", "正在釋放恢復守護，AppState/SSAID 已處理完成");
        let _ = log(log::Level::Info, &format!(
            "PROGRESS_HINT tag=restore_guard_release msg={}",
            tr("正在釋放恢復守護，AppState/SSAID 已處理完成")
        ));
        if enabled {
            if let Ok(rows) = rows {
                success = sweep(job, rows, reason).is_ok();
            }
        }
    }
    if release && finish(job, reason).is_err() {
        operation_problem("restore_guard_release_failed")?;
        return Ok(false);
    }
    Ok(success && pending(job.tmp).is_ok_and(|v| v.is_empty()))
}
fn release_once(uncertain: &std::cell::Cell<bool>, run: impl FnOnce() -> i32) -> Result<i32> {
    check(!uncertain.replace(true))?;
    let rc = run();
    if matches!(rc, 0 | 75) {
        uncertain.set(false);
    }
    Ok(rc)
}
#[test]
fn ambiguous_batch_reply_is_not_replayed() -> Result {
    use std::cell::Cell;
    for rc in [1, 5, 74, 125] {
        let pending = Cell::new(false);
        let calls = Cell::new(0);
        let send = || {
            calls.set(calls.get() + 1);
            rc
        };
        assert_eq!(release_once(&pending, send)?, rc);
        assert!(release_once(&pending, send).is_err());
        assert_eq!(calls.get(), 1);
    }
    let pending = Cell::new(false);
    assert_eq!(release_once(&pending, || 75)?, 75);
    assert_eq!(release_once(&pending, || 0)?, 0);
    Ok(())
}
fn finish(job: &Session, reason: &str) -> Result {
    startup::start(job.tmp)?;
    let tmp = text(job.tmp)?;
    let cfg = job.config;
    let batch = job.tmp.join(BATCH);
    let packages = job.tmp.join(PKGS);
    let release = guard_lifecycle::Release {
        dir: tmp,
        socket: &cfg.sb_root_socket,
        user: &startup::user()?,
        pidfile: &cfg.root_daemon_pid_file,
        dex: &connection::tool("classes.dex")?,
        start_lock: &cfg.root_daemon_start_lock,
        watchdog: &format!("{}/rootdex.pid", cfg.dex_watchdog_dir),
        scope: guard_lifecycle::Scope {
            mode: "all", pkg: "-", observer: "0", cgroup: "0", net: "0", paused: "-",
            batch: text(&batch)?,
            packages: text(&packages)?,
            marker: "-",
        },
    };
    let rc = release_once(&job.restore_docs.release_uncertain, || {
        guard_lifecycle::release_guard(release).unwrap_or_else(|e| {
            log::error!("guard lifecycle: {e}");
            74
        })
    })?;
    if job.tmp.join(".pause.lock").try_exists()? {
        check(crate::cgfreezer::guard_pause::change(std::path::Path::new(tmp), crate::cgfreezer::guard_pause::PauseAction::Recover).is_ok())?;
    }
    match rc {
        0 => Ok(()),
        75 => super::recover_guards(job, reason),
        _ => Err(invalid()),
    }
}
#[test]
fn policy_skips_protected_roles_and_checks_ordinary_packages() -> Result {
    let roles = Roles {
        home: "org.test.home".into(),
        ime: "org.test.ime".into(),
        dangerous: false,
    };
    for p in [
        "org.test.home",
        "org.test.ime",
        "com.google.android.inputmethod.latin",
        "com.miui.home",
    ] {
        assert_eq!(action(p, &roles, p, p, true)?, Action::Skip);
    }
    assert_eq!(action("org.test.other", &roles, "", "", false)?, Action::Skip);
    assert_eq!(action("org.test.other", &roles, "", "", true)?, Action::Ordinary(false));
    assert_eq!(
        action("org.test.other", &roles, "org.test.other", "", false)?,
        Action::Ordinary(true)
    );
    assert_eq!(
        action("org.test.other", &roles, "", "org.test.other", false)?,
        Action::Ordinary(false)
    );
    Ok(())
}
