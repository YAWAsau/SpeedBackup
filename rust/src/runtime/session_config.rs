//! A multicall invocation owns one immutable session. Do not cache live files,
//! credentials, owner liveness, or the controller's per-run variable overrides.
use std::sync::OnceLock;

macro_rules! fields {
    ($($field:ident => $key:literal,)+) => {
        pub(crate) struct SessionConfig {
            $(pub(crate) $field:String,)+
            pub(crate) stop_requested:bool,
            pub(crate) progress_ready:bool,
        }
        impl SessionConfig {
            fn parse(get:impl Fn(&str)->String)->Self {
                Self {
                    $($field:get($key),)+
                    stop_requested:get("SPEEDBACKUP_STOP_REQUESTED")=="1",
                    progress_ready:get("SPEEDBACKUP_TAR_PROGRESS")!="0" && get("_SPEEDBACKUP_TAR_PROGRESS_READY")=="1",
                }
            }
        }
    }
}
fields! {
    classpath => "CLASSPATH",
    compression_method => "Compression_method",
    dex_app_process_base => "DEX_APP_PROCESS_BASE",
    dex_app_process_bin => "DEX_APP_PROCESS_BIN",
    local_pool_job_dir => "LOCAL_POOL_JOB_DIR",
    moddir => "MODDIR",
    output_path => "Output_path",
    process_observer_batch_active => "PROCESS_OBSERVER_BATCH_ACTIVE",
    sb_root_socket => "SB_ROOT_SOCKET",
    sb_root_user => "SB_ROOT_USER",
    cgroup_fast_settle_default_home => "SPEEDBACKUP_CGROUP_FAST_SETTLE_DEFAULT_HOME",
    cgroup_fast_settle_default_ime => "SPEEDBACKUP_CGROUP_FAST_SETTLE_DEFAULT_IME",
    cgroup_fast_settle_packages => "SPEEDBACKUP_CGROUP_FAST_SETTLE_PACKAGES",
    cgroup_freezer => "SPEEDBACKUP_CGROUP_FREEZER",
    cgroup_freezer_cap_retry_max => "SPEEDBACKUP_CGROUP_FREEZER_CAP_RETRY_MAX",
    console_dir => "SPEEDBACKUP_CONSOLE_DIR",
    files => "SPEEDBACKUP_FILES",
    force_stop_verify_timeout_ms => "SPEEDBACKUP_FORCE_STOP_VERIFY_TIMEOUT_MS",
    info_log => "SPEEDBACKUP_INFO_LOG",
    main_pid => "SPEEDBACKUP_MAIN_PID",
    process_observer_direct_status => "SPEEDBACKUP_PROCESS_OBSERVER_DIRECT_STATUS",
    process_observer_guard => "SPEEDBACKUP_PROCESS_OBSERVER_GUARD",
    process_observer_high_risk_packages => "SPEEDBACKUP_PROCESS_OBSERVER_HIGH_RISK_PACKAGES",
    remote_manage_cancel_ack => "SPEEDBACKUP_REMOTE_MANAGE_CANCEL_ACK",
    restore_guard_fastpath => "SPEEDBACKUP_RESTORE_GUARD_FASTPATH",
    restore_live_guard => "SPEEDBACKUP_RESTORE_LIVE_GUARD",
    run_tmpdir => "SPEEDBACKUP_RUN_TMPDIR",
    schedule_id => "SPEEDBACKUP_SCHEDULE_ID",
    termux_nonhost => "SPEEDBACKUP_TERMUX_NONHOST",
    tmp_base => "SPEEDBACKUP_TMP_BASE",
    uid_netblock => "SPEEDBACKUP_UID_NETBLOCK",
    uid_netblock_policy => "SPEEDBACKUP_UID_NETBLOCK_POLICY",
    speed_debug_cmd_log => "SPEED_DEBUG_CMD_LOG",
    speed_debug_enable => "SPEED_DEBUG_ENABLE",
    speed_debug_err_log => "SPEED_DEBUG_ERR_LOG",
    speed_debug_run_dir => "SPEED_DEBUG_RUN_DIR",
    user_id => "USER_ID",
    audio_playback_file => "_AUDIO_PLAYBACK_FILE",
    dex_watchdog_dir => "_DEX_WATCHDOG_DIR",
    picker_confirmed_extras => "_PICKER_CONFIRMED_EXTRAS",
    restore_subdir => "_RESTORE_SUBDIR",
    root_daemon_pid_file => "_ROOT_DAEMON_PID_FILE",
    root_daemon_start_lock => "_ROOT_DAEMON_START_LOCK",
    selection_confirmed_kind => "_SELECTION_CONFIRMED_KIND",
    conf_user => "_SPEEDBACKUP_CONF_USER",
    restore_active => "_SPEEDBACKUP_RESTORE_ACTIVE",
    main_manage_key => "_main_manage_key",
    remote_classified_basename => "_remote_classified_basename",
    backup_calllogs => "backup_calllogs",
    backup_messages => "backup_messages",
    conf_path => "conf_path",
    external => "path",
    ce => "path2",
    de => "path3",
    remote_stream => "remote_stream",
    ssaid_mode => "ssaid_mode",
    user => "user",

}
// Task-specific inputs stay lazy so the multicall dispatcher and unrelated
// workers never enumerate the entire environment. Mutable launch state and
// authentication material must not be retained by this cache.
macro_rules! options {
    ($($field:ident => $key:literal,)+) => {
        #[derive(Default)]
        pub(crate) struct RunOptions {
            $($field: OnceLock<String>,)+
        }
        impl RunOptions {
            $(pub(crate) fn $field(&self) -> &str {
                self.$field.get_or_init(|| crate::native_ui::env($key))
            })+
        }
    }
}
options! {
    opt_activity => "activity",
    opt_appstate_restore_chunk_size => "APPSTATE_RESTORE_CHUNK_SIZE",
    opt_background_apps_ignore => "Background_apps_ignore",
    opt_backup => "Backup",
    opt_backup_dirname_cached => "_BACKUP_DIRNAME_CACHED",
    opt_backup_icon_dir => "_BACKUP_ICON_DIR",
    opt_backup_mode => "Backup_Mode",
    opt_backup_suffix => "Backup_suffix",
    opt_blacklist_mode => "blacklist_mode",
    opt_cgroup_freezer_app_pkg => "CGROUP_FREEZER_APP_PKG",
    opt_cgroup_freezer_batch_session_active => "_CGROUP_FREEZER_BATCH_SESSION_ACTIVE",
    opt_cgroup_freezer_cleanup_stale_done => "CGROUP_FREEZER_CLEANUP_STALE_DONE",
    opt_default_home_pkg_cache => "_DEFAULT_HOME_PKG_CACHE",
    opt_default_ime_pkg_cache => "_DEFAULT_IME_PKG_CACHE",
    opt_dex_debug => "_dex_debug",
    opt_display_control_mode => "display_control_mode",
    opt_download_wifi_selected => "_DOWNLOAD_WIFI_SELECTED",
    opt_event_unixsock_bin => "EVENT_UNIXSOCK_BIN",
    opt_expected_appdetails => "_expected_appdetails",
    opt_filepath => "filepath",
    opt_guard_lifecycle_verified_failure => "_GUARD_LIFECYCLE_VERIFIED_FAILURE",
    opt_helper_session => "_helper_session",
    opt_list_location => "list_location",
    opt_local_parallel_apps => "local_parallel_apps",
    opt_local_pool_active => "LOCAL_POOL_ACTIVE",
    opt_local_worker_pkg => "LOCAL_WORKER_PKG",
    opt_local_worker_ui_name => "LOCAL_WORKER_UI_NAME",
    opt_low_battery_mode => "low_battery_mode",
    opt_main_manage_leaf => "_main_manage_leaf",
    opt_main_manage_protocol => "_main_manage_protocol",
    opt_manage_nav_eligible => "_manage_nav_eligible",
    opt_maps_timeline_choice_file => "_MAPS_TIMELINE_CHOICE_FILE",
    opt_media_recovery => "media_recovery",
    opt_otg_lost => "SB_OTG_LOST",
    opt_otg_key => "SB_OTG_KEY",
    opt_menu_mode => "_menu_mode",
    opt_mount_point => "mount_point",
    opt_notification_enable => "notification_enable",
    opt_op_resume_dir => "_OP_RESUME_DIR",
    opt_power_job => "_POWER_JOB",
    opt_process_observer_batch_pkgs => "PROCESS_OBSERVER_BATCH_PKGS",
    opt_recover_wifi => "recover_wifi",
    opt_recovery_mode => "recovery_mode",
    opt_remote_appdetails_bundle_allow_shrink => "REMOTE_APPDETAILS_BUNDLE_ALLOW_SHRINK",
    opt_remote_backup_root_missing => "REMOTE_BACKUP_ROOT_MISSING",
    opt_remote_exact_app => "REMOTE_EXACT_APP",
    opt_remote_full_dir => "REMOTE_FULL_DIR",
    opt_remote_keep_local => "remote_keep_local",
    opt_remote_netwatch_flag => "REMOTE_NETWATCH_FLAG",
    opt_remote_skip_appdata => "REMOTE_SKIP_APPDATA",
    opt_remote_trigger => "REMOTE_TRIGGER",
    opt_remote_upload_communications => "REMOTE_UPLOAD_COMMUNICATIONS",
    opt_remote_upload_media => "REMOTE_UPLOAD_MEDIA",
    opt_remote_upload_per_app => "remote_upload_per_app",
    opt_remote_upload_wifi => "REMOTE_UPLOAD_WIFI",
    opt_restore_allow_low_target_sdk => "restore_allow_low_target_sdk",
    opt_restore_calllogs => "restore_calllogs",
    opt_restore_messages => "restore_messages",
    opt_restore_pm_install_with_installer => "restore_pm_install_with_installer",
    opt_restore_stream => "_RESTORE_STREAM",
    opt_restore_system_list => "_restore_system_list",
    opt_rgb_c => "rgb_c",
    opt_root_daemon_ready => "_ROOT_DAEMON_READY",
    opt_sb_backup_reply_v1 => "SB_BACKUP_REPLY_V1",
    opt_sb_dav_trace_id => "_SB_DAV_TRACE_ID",
    opt_sb_extract_entry => "SB_EXTRACT_ENTRY",
    opt_sb_extract_external => "SB_EXTRACT_EXTERNAL",
    opt_sb_extract_label => "SB_EXTRACT_LABEL",
    opt_sb_extract_user => "SB_EXTRACT_USER",
    opt_sb_link_host => "_SB_LINK_HOST",
    opt_sb_link_iface => "_SB_LINK_IFACE",
    opt_sb_link_peer => "_SB_LINK_PEER",
    opt_sb_picker_black => "SB_PICKER_BLACK",
    opt_sb_picker_black_mode => "SB_PICKER_BLACK_MODE",
    opt_sb_picker_list => "SB_PICKER_LIST",
    opt_sb_picker_schedule => "SB_PICKER_SCHEDULE",
    opt_sb_picker_suffix => "SB_PICKER_SUFFIX",
    opt_sb_picker_system => "SB_PICKER_SYSTEM",
    opt_sb_picker_white => "SB_PICKER_WHITE",
    opt_sb_pool_birth => "SB_POOL_BIRTH",
    opt_sb_pool_parent => "SB_POOL_PARENT",
    opt_sb_restore_reply_v1 => "SB_RESTORE_REPLY_V1",
    opt_sb_tcp_dir => "_SB_TCP_DIR",
    opt_sb_upload_keep => "SB_UPLOAD_KEEP",
    opt_sb_worker_black => "SB_WORKER_BLACK",
    opt_sb_worker_parts => "SB_WORKER_PARTS",
    opt_sb_worker_plan => "SB_WORKER_PLAN",
    opt_sb_worker_row => "SB_WORKER_ROW",
    opt_sb_worker_volume => "SB_WORKER_VOLUME",
    opt_schedule_list => "_schedule_list",
    opt_script_lang => "SCRIPT_LANG",
    opt_sdk => "sdk",
    opt_selected_command => "_selected_command",
    opt_selection_confirmed => "_SELECTION_CONFIRMED",
    opt_selection_exec_list => "_SELECTION_EXEC_LIST",
    opt_smbclient_pids_dir => "SMBCLIENT_PIDS_DIR",
    opt_speed_debug_deep => "SPEED_DEBUG_DEEP",
    opt_speed_debug_dex_human_log => "SPEED_DEBUG_DEX_HUMAN_LOG",
    opt_speed_debug_dex_translate => "SPEED_DEBUG_DEX_TRANSLATE",
    opt_speed_debug_dex_translate_terminal => "SPEED_DEBUG_DEX_TRANSLATE_TERMINAL",
    opt_speed_debug_main_log => "SPEED_DEBUG_MAIN_LOG",
    opt_speed_debug_packed => "SPEED_DEBUG_PACKED",
    opt_speed_debug_run_dir_removed => "SPEED_DEBUG_RUN_DIR_REMOVED",
    opt_speedbackup_app_quiesce_scope_cache => "SPEEDBACKUP_APP_QUIESCE_SCOPE_CACHE",
    opt_speedbackup_app_quiesce_scope_cache_ttl_ms => "SPEEDBACKUP_APP_QUIESCE_SCOPE_CACHE_TTL_MS",
    opt_speedbackup_batch_text => "SPEEDBACKUP_BATCH_TEXT",
    opt_speedbackup_bg_finish_receipt => "_SPEEDBACKUP_BG_FINISH_RECEIPT",
    opt_speedbackup_cgroup_freezer_cleanup_ttl_ms => "SPEEDBACKUP_CGROUP_FREEZER_CLEANUP_TTL_MS",
    opt_speedbackup_cgroup_freezer_process_sweep_timeout_ms => "SPEEDBACKUP_CGROUP_FREEZER_PROCESS_SWEEP_TIMEOUT_MS",
    opt_speedbackup_cgroup_freezer_wchan_confirm => "SPEEDBACKUP_CGROUP_FREEZER_WCHAN_CONFIRM",
    opt_speedbackup_cgroup_freezer_wchan_corrective => "SPEEDBACKUP_CGROUP_FREEZER_WCHAN_CORRECTIVE",
    opt_speedbackup_cgroup_freezer_wchan_corrective_max => "SPEEDBACKUP_CGROUP_FREEZER_WCHAN_CORRECTIVE_MAX",
    opt_speedbackup_cleanup_lease_id => "SPEEDBACKUP_CLEANUP_LEASE_ID",
    opt_speedbackup_debug_session => "SPEEDBACKUP_DEBUG_SESSION",
    opt_speedbackup_debug_timeline_msg => "SPEEDBACKUP_DEBUG_TIMELINE_MSG",
    opt_speedbackup_display_settings_get_timeout_ms => "SPEEDBACKUP_DISPLAY_SETTINGS_GET_TIMEOUT_MS",
    opt_speedbackup_display_settings_put_timeout_ms => "SPEEDBACKUP_DISPLAY_SETTINGS_PUT_TIMEOUT_MS",
    opt_speedbackup_entry_dir => "SPEEDBACKUP_ENTRY_DIR",
    opt_speedbackup_entry_mode => "SPEEDBACKUP_ENTRY_MODE",
    opt_speedbackup_guard_release_dex => "SPEEDBACKUP_GUARD_RELEASE_DEX",
    opt_speedbackup_hard_quiesce_stable_cache_ttl_ms => "SPEEDBACKUP_HARD_QUIESCE_STABLE_CACHE_TTL_MS",
    opt_speedbackup_hard_quiesce_stable_ms => "SPEEDBACKUP_HARD_QUIESCE_STABLE_MS",
    opt_speedbackup_hard_quiesce_stable_wait => "SPEEDBACKUP_HARD_QUIESCE_STABLE_WAIT",
    opt_speedbackup_host_user => "SPEEDBACKUP_HOST_USER",
    opt_speedbackup_icon_read_timeout => "SPEEDBACKUP_ICON_READ_TIMEOUT",
    opt_speedbackup_install_auto_restore_guard => "SPEEDBACKUP_INSTALL_AUTO_RESTORE_GUARD",
    opt_speedbackup_kill_app_top_status_verify => "SPEEDBACKUP_KILL_APP_TOP_STATUS_VERIFY",
    opt_speedbackup_live_app_pause => "SPEEDBACKUP_LIVE_APP_PAUSE",
    opt_speedbackup_live_app_pause_mode => "SPEEDBACKUP_LIVE_APP_PAUSE_MODE",
    opt_speedbackup_name_timestamp => "SPEEDBACKUP_NAME_TIMESTAMP",
    opt_speedbackup_native_facts_keep_detail => "SPEEDBACKUP_NATIVE_FACTS_KEEP_DETAIL",
    opt_speedbackup_native_kill_timeout_ms => "SPEEDBACKUP_NATIVE_KILL_TIMEOUT_MS",
    opt_speedbackup_notify_package => "SPEEDBACKUP_NOTIFY_PACKAGE",
    opt_speedbackup_operation_kind => "_SPEEDBACKUP_OPERATION_KIND",
    opt_speedbackup_operation_owner => "_SPEEDBACKUP_OPERATION_OWNER",
    opt_speedbackup_picker_extras => "SPEEDBACKUP_PICKER_EXTRAS",
    opt_speedbackup_process_observer_batch_full_list => "SPEEDBACKUP_PROCESS_OBSERVER_BATCH_FULL_LIST",
    opt_speedbackup_progress_notify_min_pct => "SPEEDBACKUP_PROGRESS_NOTIFY_MIN_PCT",
    opt_speedbackup_progress_notify_small_total => "SPEEDBACKUP_PROGRESS_NOTIFY_SMALL_TOTAL",
    opt_speedbackup_restore_guard_fastpath_recheck_ms => "SPEEDBACKUP_RESTORE_GUARD_FASTPATH_RECHECK_MS",
    opt_speedbackup_restore_install_existing_for_owner => "SPEEDBACKUP_RESTORE_INSTALL_EXISTING_FOR_OWNER",
    opt_speedbackup_restore_live_guard_procwait_timeout_ms => "SPEEDBACKUP_RESTORE_LIVE_GUARD_PROCWAIT_TIMEOUT_MS",
    opt_speedbackup_restore_live_guard_recheck_ms => "SPEEDBACKUP_RESTORE_LIVE_GUARD_RECHECK_MS",
    opt_speedbackup_restore_low_risk_guard_trim => "SPEEDBACKUP_RESTORE_LOW_RISK_GUARD_TRIM",
    opt_speedbackup_restore_package_visible_sleep => "SPEEDBACKUP_RESTORE_PACKAGE_VISIBLE_SLEEP",
    opt_speedbackup_restore_package_visible_tries => "SPEEDBACKUP_RESTORE_PACKAGE_VISIBLE_TRIES",
    opt_speedbackup_restore_permission_status_pair => "SPEEDBACKUP_RESTORE_PERMISSION_STATUS_PAIR",
    opt_speedbackup_restore_post_state_guard => "SPEEDBACKUP_RESTORE_POST_STATE_GUARD",
    opt_speedbackup_restore_session_per_app_final_check => "SPEEDBACKUP_RESTORE_SESSION_PER_APP_FINAL_CHECK",
    opt_speedbackup_restore_session_per_app_procwait => "SPEEDBACKUP_RESTORE_SESSION_PER_APP_PROCWAIT",
    opt_speedbackup_restore_stream_tail_overlap => "SPEEDBACKUP_RESTORE_STREAM_TAIL_OVERLAP",
    opt_speedbackup_restore_trace => "SPEEDBACKUP_RESTORE_TRACE",
    opt_speedbackup_root_daemon_prewarm_disable => "SPEEDBACKUP_ROOT_DAEMON_PREWARM_DISABLE",
    opt_speedbackup_root_manager => "_SPEEDBACKUP_ROOT_MANAGER",
    opt_speedbackup_run_tmpdir_own => "SPEEDBACKUP_RUN_TMPDIR_OWN",
    opt_speedbackup_selection_before => "SPEEDBACKUP_SELECTION_BEFORE",
    opt_speedbackup_selection_flow => "SPEEDBACKUP_SELECTION_FLOW",
    opt_speedbackup_selection_origin => "SPEEDBACKUP_SELECTION_ORIGIN",
    opt_speedbackup_selection_report => "SPEEDBACKUP_SELECTION_REPORT",
    opt_speedbackup_session_output => "SPEEDBACKUP_SESSION_OUTPUT",
    opt_speedbackup_shared_config => "SPEEDBACKUP_SHARED_CONFIG",
    opt_speedbackup_speedscan_required_caps => "SPEEDBACKUP_SPEEDSCAN_REQUIRED_CAPS",
    opt_speedbackup_stream_apk_prefetch => "SPEEDBACKUP_STREAM_APK_PREFETCH",
    opt_speedbackup_stream_manifest_strict_relist => "SPEEDBACKUP_STREAM_MANIFEST_STRICT_RELIST",
    opt_speedbackup_tar_changed_retry_sleep => "SPEEDBACKUP_TAR_CHANGED_RETRY_SLEEP",
    opt_speedbackup_tar_worker => "SPEEDBACKUP_TAR_WORKER",
    opt_speedbackup_tz_offset_sec => "SPEEDBACKUP_TZ_OFFSET_SEC",
    opt_speedbackup_ui_language => "SPEEDBACKUP_UI_LANGUAGE",
    opt_speedbackup_ui_relay_pid => "_SPEEDBACKUP_UI_RELAY_PID",
    opt_speedbackup_ui_relay_ready => "_SPEEDBACKUP_UI_RELAY_READY",
    opt_speedbackup_ui_relay_start => "_SPEEDBACKUP_UI_RELAY_START",
    opt_speedbackup_web_description => "_SPEEDBACKUP_WEB_DESCRIPTION",
    opt_speedbackup_web_progress_fifo => "SPEEDBACKUP_WEB_PROGRESS_FIFO",
    opt_speedbackup_webdav_prepare_dirs_progress_slice_ms => "SPEEDBACKUP_WEBDAV_PREPARE_DIRS_PROGRESS_SLICE_MS",
    opt_speedbackup_webdav_prepare_dirs_timeout_sec => "SPEEDBACKUP_WEBDAV_PREPARE_DIRS_TIMEOUT_SEC",
    opt_speedbackup_webmenu_enabled => "_SPEEDBACKUP_WEBMENU_ENABLED",
    opt_speedbackup_zstd_plan_bytes_ret => "SPEEDBACKUP_ZSTD_PLAN_BYTES_RET",
    opt_speedscan_dirsize_workers => "SPEEDSCAN_DIRSIZE_WORKERS",
    opt_tar_oom_tag => "TAR_OOM_TAG",
    opt_tmpdir => "TMPDIR",
    opt_ui_failure_file => "_UI_FAILURE_FILE",
    opt_webdav_daemon_pid_file => "_WEBDAV_DAEMON_PID_FILE",
    opt_webdav_daemon_socket => "_WEBDAV_DAEMON_SOCKET",
    opt_whitelist => "whitelist",
    opt_wifi_backup_timeout => "WIFI_BACKUP_TIMEOUT",
}

#[test]
fn cached_options_exclude_auth_material() {
    let source = include_str!("session_config.rs");
    for line in source.lines().filter(|line| line.contains(" => \"") && line.trim_start().starts_with("opt_")) {
        let key = line.to_ascii_lowercase();
        assert!(!["pass", "credential", "token", "secret", "cookie"].iter().any(|word| key.contains(word)));
    }
}
pub(crate) fn options() -> &'static RunOptions {
    static INPUTS: OnceLock<RunOptions> = OnceLock::new();
    INPUTS.get_or_init(RunOptions::default)
}

#[test]
fn run_options_are_stable_and_lazy() {
    let opts = RunOptions::default();
    assert!(opts.opt_restore_messages.get().is_none());
    let first = opts.opt_restore_messages();
    assert_eq!(first, opts.opt_restore_messages());
    assert!(opts.opt_restore_calllogs.get().is_none());
}
pub(crate) fn current() -> &'static SessionConfig {
    static CONFIG: OnceLock<SessionConfig> = OnceLock::new();
    CONFIG.get_or_init(|| SessionConfig::parse(crate::native_ui::env))
}
#[test]
fn session_defaults_and_flags() {
    let c = SessionConfig::parse(|_| String::new());
    assert!(!c.progress_ready && !c.stop_requested && c.sb_root_socket.is_empty());
    let c = SessionConfig::parse(|key| {
        match key {
            "SPEEDBACKUP_STOP_REQUESTED" | "_SPEEDBACKUP_TAR_PROGRESS_READY" => "1",
            "SB_ROOT_SOCKET" => "/private/test",
            _ => "",
        }
        .into()
    });
    assert!(c.stop_requested && c.progress_ready);
    let disabled = SessionConfig::parse(|key| match key {
        "SPEEDBACKUP_TAR_PROGRESS" => "0",
        "_SPEEDBACKUP_TAR_PROGRESS_READY" => "1",
        _ => "",
    }.into());
    assert!(!disabled.progress_ready);
    assert_eq!(c.sb_root_socket, "/private/test");
}

pub(crate) struct TransferOptions {
    pub(crate) parallel_put: bool,
    pub(crate) keep: Option<bool>,
    pub(crate) quiet: bool,
    pub(crate) custom: bool,
    pub(crate) verbose: bool,
}
impl TransferOptions {
    fn parse(read: impl Fn(&str) -> Option<String>) -> Self {
        Self {
            parallel_put: matches!(read("SPEEDBACKUP_WEBDAV_PARALLEL_PUT").as_deref(), None | Some("" | "1")),
            keep: read("SB_UPLOAD_KEEP").map(|v| !matches!(v.as_str(), "0" | "false" | "False" | "FALSE")),
            quiet: read("REMOTE_QUIET").as_deref() == Some("1"),
            custom: read("SB_UPLOAD_CUSTOM").as_deref() == Some("1"),
            verbose: read("SPEEDBACKUP_VERBOSE_WEBDAV_FEATURES").as_deref() == Some("1"),
        }
    }
}
pub(crate) fn transfer() -> &'static TransferOptions {
    static CONFIG: OnceLock<TransferOptions> = OnceLock::new();
    CONFIG.get_or_init(|| TransferOptions::parse(|k| std::env::var(k).ok()))
}
#[test]
fn transfer_option_defaults() {
    let missing = TransferOptions::parse(|_| None);
    assert!(missing.parallel_put && !missing.quiet && !missing.custom && missing.keep.is_none());
    let empty = TransferOptions::parse(|_| Some(String::new()));
    assert!(empty.parallel_put && empty.keep == Some(true));
    let zero = TransferOptions::parse(|_| Some("0".into()));
    assert!(!zero.parallel_put && zero.keep == Some(false));
}

// Preserve absence and non-UTF8 values at the multicall boundary.
// No secrets, mutable launch overrides, or consumed descriptor leases here.
macro_rules! launch_inputs {
    ($($field:ident: $ty:ty = $read:ident($key:literal),)+) => {
        #[derive(Default)]
        pub(crate) struct LaunchInputs { $($field: OnceLock<$ty>,)+ }
        impl LaunchInputs {
            $(pub(crate) fn $field(&self) -> $ty {
                if cfg!(test) { return std::env::$read($key); }
                self.$field.get_or_init(|| std::env::$read($key)).clone()
            })+
        }
    }
}
pub(crate) fn inputs() -> &'static LaunchInputs {
    static INPUTS: OnceLock<LaunchInputs> = OnceLock::new();
    INPUTS.get_or_init(LaunchInputs::default)
}
launch_inputs! {
    os_dex_watchdog_dir: Option<std::ffi::OsString> = var_os("_DEX_WATCHDOG_DIR"),
    os_path: Option<std::ffi::OsString> = var_os("PATH"),
    os_speed_debug_err_log: Option<std::ffi::OsString> = var_os("SPEED_DEBUG_ERR_LOG"),
    os_speed_debug_run_dir: Option<std::ffi::OsString> = var_os("SPEED_DEBUG_RUN_DIR"),
    os_speedbackup_bounded_log: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_BOUNDED_LOG"),
    os_speedbackup_cgroup_freezer_socket: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_CGROUP_FREEZER_SOCKET"),
    os_speedbackup_cgroup_freezer_state_file: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_CGROUP_FREEZER_STATE_FILE"),
    os_speedbackup_dav_request: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_DAV_REQUEST"),
    os_speedbackup_info_log: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_INFO_LOG"),
    os_speedbackup_module_facts: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_MODULE_FACTS"),
    os_speedbackup_native_exe: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_NATIVE_EXE"),
    os_speedbackup_remote_health_dir: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_REMOTE_HEALTH_DIR"),
    os_speedbackup_run_tmpdir: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_RUN_TMPDIR"),
    os_speedbackup_web_progress_fifo: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_WEB_PROGRESS_FIFO"),
    os_tmpdir: Option<std::ffi::OsString> = var_os("TMPDIR"),
    os_uidexec_debug: Option<std::ffi::OsString> = var_os("UIDEXEC_DEBUG"),
    text_conf_path: Result<String, std::env::VarError> = var("conf_path"),
    text_path: Result<String, std::env::VarError> = var("PATH"),
    text_remote_address_mode: Result<String, std::env::VarError> = var("remote_address_mode"),
    text_remote_host: Result<String, std::env::VarError> = var("REMOTE_HOST"),
    text_remote_netwatch_flag: Result<String, std::env::VarError> = var("REMOTE_NETWATCH_FLAG"),
    text_remote_port: Result<String, std::env::VarError> = var("REMOTE_PORT"),
    text_sb_dav_base: Result<String, std::env::VarError> = var("SB_DAV_BASE"),
    text_sb_dav_err_log: Result<String, std::env::VarError> = var("SB_DAV_ERR_LOG"),
    text_sb_dav_info_log: Result<String, std::env::VarError> = var("SB_DAV_INFO_LOG"),
    text_sb_dav_tcp_log: Result<String, std::env::VarError> = var("SB_DAV_TCP_LOG"),
    text_sb_dav_trace_id: Result<String, std::env::VarError> = var("_SB_DAV_TRACE_ID"),
    text_sb_root_socket: Result<String, std::env::VarError> = var("SB_ROOT_SOCKET"),
    text_speed_debug_archive: Result<String, std::env::VarError> = var("SPEED_DEBUG_ARCHIVE"),
    text_speed_debug_enable: Result<String, std::env::VarError> = var("SPEED_DEBUG_ENABLE"),
    text_speed_debug_main_log: Result<String, std::env::VarError> = var("SPEED_DEBUG_MAIN_LOG"),
    text_speed_debug_packed: Result<String, std::env::VarError> = var("SPEED_DEBUG_PACKED"),
    text_speed_debug_run_dir: Result<String, std::env::VarError> = var("SPEED_DEBUG_RUN_DIR"),
    text_speed_debug_run_dir_removed: Result<String, std::env::VarError> = var("SPEED_DEBUG_RUN_DIR_REMOVED"),
    text_speed_debug_ts: Result<String, std::env::VarError> = var("SPEED_DEBUG_TS"),
    text_speedbackup_batch_text: Result<String, std::env::VarError> = var("SPEEDBACKUP_BATCH_TEXT"),
    text_speedbackup_cgroup_freezer_socket: Result<String, std::env::VarError> = var("SPEEDBACKUP_CGROUP_FREEZER_SOCKET"),
    text_speedbackup_console_owner: Result<String, std::env::VarError> = var("SPEEDBACKUP_CONSOLE_OWNER"),
    text_speedbackup_entry_mode: Result<String, std::env::VarError> = var("SPEEDBACKUP_ENTRY_MODE"),
    text_speedbackup_freezer_owner_pid: Result<String, std::env::VarError> = var("SPEEDBACKUP_FREEZER_OWNER_PID"),
    text_speedbackup_procwait_stats: Result<String, std::env::VarError> = var("SPEEDBACKUP_PROCWAIT_STATS"),
    text_speedbackup_remote_health_dir: Result<String, std::env::VarError> = var("SPEEDBACKUP_REMOTE_HEALTH_DIR"),
    text_speedbackup_run_tmpdir: Result<String, std::env::VarError> = var("SPEEDBACKUP_RUN_TMPDIR"),
    text_speedbackup_schedule_id: Result<String, std::env::VarError> = var("SPEEDBACKUP_SCHEDULE_ID"),
    text_speedbackup_start_exit: Result<String, std::env::VarError> = var("SPEEDBACKUP_START_EXIT"),
    text_speedbackup_start_stderr: Result<String, std::env::VarError> = var("SPEEDBACKUP_START_STDERR"),
    text_speedbackup_web_progress_fifo: Result<String, std::env::VarError> = var("SPEEDBACKUP_WEB_PROGRESS_FIFO"),
    text_transfer_initial_iface: Result<String, std::env::VarError> = var("_TRANSFER_INITIAL_IFACE"),
    text_transfer_initial_peer: Result<String, std::env::VarError> = var("_TRANSFER_INITIAL_PEER"),
    text_webdav_stream_finalize_timeout_sec: Result<String, std::env::VarError> = var("webdav_stream_finalize_timeout_sec"),
    os_backup: Option<std::ffi::OsString> = var_os("Backup"),
    os_dex_app_process_base: Option<std::ffi::OsString> = var_os("DEX_APP_PROCESS_BASE"),
    os_dex_app_process_bin: Option<std::ffi::OsString> = var_os("DEX_APP_PROCESS_BIN"),
    os_low_battery_mode: Option<std::ffi::OsString> = var_os("low_battery_mode"),
    os_sb_pool_parent: Option<std::ffi::OsString> = var_os("SB_POOL_PARENT"),
    os_speedbackup_cleanup_lease: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_CLEANUP_LEASE"),
    os_speedbackup_files: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_FILES"),
    os_speedbackup_publish_timing: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_PUBLISH_TIMING"),
    os_speedbackup_resolve_conf: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_RESOLVE_CONF"),
    os_speedbackup_schedule_id: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_SCHEDULE_ID"),
    os_speedbackup_schedule_receipt: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_SCHEDULE_RECEIPT"),
    os_speedbackup_selection_report: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_SELECTION_REPORT"),
    os_speedbackup_shared_config: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_SHARED_CONFIG"),
    os_speedbackup_tar_close_output: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_TAR_CLOSE_OUTPUT"),
    os_speedbackup_tar_progress_plan: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_TAR_PROGRESS_PLAN"),
    os_speedbackup_tar_worker: Option<std::ffi::OsString> = var_os("SPEEDBACKUP_TAR_WORKER"),
    os_termux_version: Option<std::ffi::OsString> = var_os("TERMUX_VERSION"),
    os_ui_failure_file: Option<std::ffi::OsString> = var_os("_UI_FAILURE_FILE"),
    text_backup_location: Result<String, std::env::VarError> = var("backup_location"),
    text_cgroup_freezer_batch_session_active: Result<String, std::env::VarError> = var("_CGROUP_FREEZER_BATCH_SESSION_ACTIVE"),
    text_cgroup_freezer_batch_session_reason: Result<String, std::env::VarError> = var("_CGROUP_FREEZER_BATCH_SESSION_REASON"),
    text_dex_app_process_base: Result<String, std::env::VarError> = var("DEX_APP_PROCESS_BASE"),
    text_dex_app_process_bin: Result<String, std::env::VarError> = var("DEX_APP_PROCESS_BIN"),
    text_moddir: Result<String, std::env::VarError> = var("MODDIR"),
    text_remote_type: Result<String, std::env::VarError> = var("remote_type"),
    text_sb_diagnostic_prompt: Result<String, std::env::VarError> = var("SB_DIAGNOSTIC_PROMPT"),
    text_sb_native_tool: Result<String, std::env::VarError> = var("SB_NATIVE_TOOL"),
    text_sb_nav_branch: Result<String, std::env::VarError> = var("SB_NAV_BRANCH"),
    text_sb_picker_backup: Result<String, std::env::VarError> = var("SB_PICKER_BACKUP"),
    text_sb_picker_schedule: Result<String, std::env::VarError> = var("SB_PICKER_SCHEDULE"),
    text_sb_root_user: Result<String, std::env::VarError> = var("SB_ROOT_USER"),
    text_sb_schedule_origin: Result<String, std::env::VarError> = var("SB_SCHEDULE_ORIGIN"),
    text_script_lang: Result<String, std::env::VarError> = var("SCRIPT_LANG"),
    text_sdk: Result<String, std::env::VarError> = var("sdk"),
    text_skip_playing_audio: Result<String, std::env::VarError> = var("skip_playing_audio"),
    text_speedbackup_archive_timeout_sec: Result<String, std::env::VarError> = var("SPEEDBACKUP_ARCHIVE_TIMEOUT_SEC"),
    text_speedbackup_cgroup_freezer_required_caps: Result<String, std::env::VarError> = var("SPEEDBACKUP_CGROUP_FREEZER_REQUIRED_CAPS"),
    text_speedbackup_cgroup_freezer_timeout_ms: Result<String, std::env::VarError> = var("SPEEDBACKUP_CGROUP_FREEZER_TIMEOUT_MS"),
    text_speedbackup_discovery_setup: Result<String, std::env::VarError> = var("SPEEDBACKUP_DISCOVERY_SETUP"),
    text_speedbackup_files: Result<String, std::env::VarError> = var("SPEEDBACKUP_FILES"),
    text_speedbackup_host_user: Result<String, std::env::VarError> = var("SPEEDBACKUP_HOST_USER"),
    text_speedbackup_language_return: Result<String, std::env::VarError> = var("SPEEDBACKUP_LANGUAGE_RETURN"),
    text_speedbackup_local_cancel_ack: Result<String, std::env::VarError> = var("SPEEDBACKUP_LOCAL_CANCEL_ACK"),
    text_speedbackup_local_manage_cancel_ack: Result<String, std::env::VarError> = var("SPEEDBACKUP_LOCAL_MANAGE_CANCEL_ACK"),
    text_speedbackup_media_omitted: Result<String, std::env::VarError> = var("SPEEDBACKUP_MEDIA_OMITTED"),
    text_speedbackup_native_wait_backend: Result<String, std::env::VarError> = var("SPEEDBACKUP_NATIVE_WAIT_BACKEND"),
    text_speedbackup_remote_manage_cancel_ack: Result<String, std::env::VarError> = var("SPEEDBACKUP_REMOTE_MANAGE_CANCEL_ACK"),
    text_speedbackup_schedule_day: Result<String, std::env::VarError> = var("SPEEDBACKUP_SCHEDULE_DAY"),
    text_speedbackup_schedule_live: Result<String, std::env::VarError> = var("SPEEDBACKUP_SCHEDULE_LIVE"),
    text_speedbackup_schedule_retry: Result<String, std::env::VarError> = var("SPEEDBACKUP_SCHEDULE_RETRY"),
    text_speedbackup_selection_flow: Result<String, std::env::VarError> = var("SPEEDBACKUP_SELECTION_FLOW"),
    text_speedbackup_session_output: Result<String, std::env::VarError> = var("SPEEDBACKUP_SESSION_OUTPUT"),
    text_speedbackup_ssaid_selection: Result<String, std::env::VarError> = var("SPEEDBACKUP_SSAID_SELECTION"),
    text_speedbackup_stream_bench_color: Result<String, std::env::VarError> = var("SPEEDBACKUP_STREAM_BENCH_COLOR"),
    text_speedbackup_tar_progress_color: Result<String, std::env::VarError> = var("SPEEDBACKUP_TAR_PROGRESS_COLOR"),
    text_speedbackup_ui_language: Result<String, std::env::VarError> = var("SPEEDBACKUP_UI_LANGUAGE"),
    text_speedbackup_web_origin_socket: Result<String, std::env::VarError> = var("SPEEDBACKUP_WEB_ORIGIN_SOCKET"),
    text_speedbackup_web_ui_only: Result<String, std::env::VarError> = var("SPEEDBACKUP_WEB_UI_ONLY"),
    text_speedscan_fingerprint_map: Result<String, std::env::VarError> = var("SPEEDSCAN_FINGERPRINT_MAP"),
    text_user_id: Result<String, std::env::VarError> = var("USER_ID"),
}

fn parse_dav_cache(enabled: &str, ttl: &str) -> Option<u64> {
    matches!(enabled, "" | "1").then(|| ttl.parse().ok().filter(|n| *n > 0).unwrap_or(10000))
}
pub(crate) fn dav_cache_ms() -> Option<u64> {
    static TTL: OnceLock<Option<u64>> = OnceLock::new();
    let read = || parse_dav_cache(
        &std::env::var("SPEEDBACKUP_WEBDAV_DAEMON_READY_FAST_CACHE").unwrap_or_default(),
        &std::env::var("SPEEDBACKUP_WEBDAV_DAEMON_READY_FAST_TTL_MS").unwrap_or_default(),
    );
    if cfg!(test) { read() } else { *TTL.get_or_init(read) }
}
#[test]
fn dav_cache_options() {
    assert_eq!(parse_dav_cache("", "0"), Some(10000));
    assert_eq!(parse_dav_cache("1", "24"), Some(24));
    assert_eq!(parse_dav_cache("0", "1"), None);
}
