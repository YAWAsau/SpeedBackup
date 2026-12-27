//! Remote connection policy. Transport/payload execution remains with existing adapters.
use std::{
    collections::BTreeMap,
    io::{self, Read},
    path::Path,
};
pub fn endpoint(protocol: &str, url: &str) -> io::Result<(String, u16)> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| io::Error::other("invalid remote URL"))?;
    if !matches!(
        (protocol, scheme),
        ("smb", "smb") | ("webdav", "http") | ("webdav", "https")
    ) || url.len() > 4096
        || url.chars().any(|c| c.is_control())
    {
        return Err(io::Error::other("invalid remote protocol"));
    }
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains(['@', '?', '#', '\\']) {
        return Err(io::Error::other("invalid remote authority"));
    }
    let default = match scheme {
        "https" => 443,
        "http" => 80,
        _ => 445,
    };
    let (host, port) = if let Some(v) = authority.strip_prefix('[') {
        let (h, t) = v
            .split_once(']')
            .ok_or_else(|| io::Error::other("invalid IPv6 authority"))?;
        h.parse::<std::net::Ipv6Addr>()
            .map_err(|_| io::Error::other("invalid IPv6 host"))?;
        (
            h,
            if t.is_empty() {
                None
            } else {
                Some(
                    t.strip_prefix(':')
                        .ok_or_else(|| io::Error::other("invalid port"))?,
                )
            },
        )
    } else {
        if authority.matches(':').count() > 1 {
            return Err(io::Error::other("IPv6 requires brackets"));
        }
        authority
            .split_once(':')
            .map_or((authority, None), |(h, p)| (h, Some(p)))
    };
    let port = match port {
        Some(p) => p
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| io::Error::other("invalid port"))?,
        None => default,
    };
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return Err(io::Error::other("invalid host"));
    }
    Ok((host.into(), port))
}
pub(super) fn settings(path: &Path) -> io::Result<BTreeMap<String, String>> {
    Ok(
        super::web_settings::parse_runtime(&super::runtime_conf::read(path)?)?
            .into_iter()
            .map(|f| (f.key, f.value))
            .collect(),
    )
}
fn editor(
    _conf: &Path,
    root: &Path,
    user: &str,
    kind: super::applist_web::Setup,
) -> io::Result<bool> {
    let mode = if matches!(
        crate::session_config::inputs().text_speedbackup_entry_mode().as_deref(),
        Ok("2" | "3")
    ) {
        "restore"
    } else {
        "backup"
    };
    let applist = if root.join("appList.json").exists() {
        root.join("appList.json")
    } else {
        root.join("appList.txt")
    };
    super::applist_web::connection_editor(&applist, root, user, mode, kind)
}
fn notice(text: &str) {
    eprintln!("{}", super::applist_web::terminal_text(text));
}
pub fn auth(args: &[String]) -> i32 {
    if args.len() != 4 {
        return 2;
    }
    if matches!(args[3].as_str(), "1" | "true" | "True" | "TRUE") {
        notice("認證失敗，請前往設定修正帳密後重試");
        return 1;
    }
    match editor(
        Path::new(&args[0]),
        Path::new(&args[1]),
        &args[2],
        super::applist_web::Setup::Auth,
    ) {
        Ok(true) => 10,
        Ok(false) => 130,
        Err(e) => {
            eprintln!("REMOTE_AUTH_FAILED {e}");
            1
        }
    }
}
pub(crate) struct AddressRequest<'a>{
    pub conf:&'a str,
    pub root:&'a Path,
    pub user:&'a str,
}
pub(crate) fn resolve_address(req: AddressRequest<'_>) -> io::Result<String> {
    let conf=Path::new(req.conf);
    let root=req.root;
    let mut configured = false;
    loop {
        let c = settings(conf)?;
        let get = |k: &str| c.get(k).map(String::as_str).unwrap_or("");
        let protocol = get("remote_type");
        if protocol.is_empty() || get("backup_location") == "local" {
            return Ok(String::new());
        }
        if !matches!(protocol, "smb" | "webdav") {
            return Err(io::Error::other("invalid remote type"));
        }
        let url = get(if protocol == "smb" {
            "smb_url"
        } else {
            "webdav_url"
        });
        if get("remote_address_mode") != "auto" {
            endpoint(protocol, url)?;
            return Ok(url.into());
        }
        let id = get(if protocol == "smb" {
            "remote_smb_identity"
        } else {
            "remote_webdav_identity"
        });
        if !id.is_empty() && endpoint(protocol, url).is_ok() {
            notice("正在尋找原先選定的設備…");
            let resolved = super::applist_web::lan_discovery::resolve_endpoint(
                id, url, Some((req.conf, protocol)), false,
            );
            if resolved
                .as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::AddrNotAvailable)
            {
                return resolved;
            }
            if let Ok(next) = resolved {
                endpoint(protocol, &next)?;
                if next != url {
                    eprintln!(
                        "{}{next}",
                        super::applist_web::terminal_text("已找到原設備，地址已更新：")
                    );
                }
                return Ok(next);
            }
        }
        if configured {
            return Err(io::Error::other("未找到原設備，已停止本次操作"));
        }
        notice(if id.is_empty() {
            "首次使用自動地址：請選擇設備並填寫連線資料"
        } else {
            "未找到原設備，請選擇要使用的設備"
        });
        if !editor(conf, root, req.user, super::applist_web::Setup::Discovery)? {
            return Err(io::Error::other("連線設定未完成，已取消本次操作"));
        }
        configured = true;
    }
}
pub fn address(args: &[String]) -> i32 {
    if args.len() != 3 {
        return 2;
    }
    match resolve_address(AddressRequest{conf:&args[0],root:Path::new(&args[1]),user:&args[2]}) {
        Ok(url) => {
            println!("{url}");
            0
        }
        Err(e) => {
            eprintln!(
                "REMOTE_ADDRESS_FAILED {}",
                super::applist_web::terminal_text(&e.to_string())
            );
            1
        }
    }
}
pub fn smb_reason(text: &str) -> &'static str {
    let t = text.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    // A named login mapped to Guest is not an authenticated session. Never
    // suggest deleting the credentials or fall back to an anonymous retry.
    if has(&["nt_status_account_locked_out", "nt_status_account_disabled",
        "nt_status_account_expired", "nt_status_password_expired",
        "nt_status_password_must_change", "nt_status_invalid_logon_hours",
        "nt_status_invalid_workstation", "nt_status_account_restriction",
        "nt_status_logon_type_not_granted"]) {
        "account_unavailable"
    } else if text.lines().any(|line| line.trim() == "SB_SMB_GUEST_REJECTED")
        || has(&["nt_status_logon_failure", "nt_status_wrong_password", "nt_status_no_such_user",
                 "nt_status_invalid_account_name", "nt_status_no_such_domain",
                 "session setup failed: nt_status_access_denied"]) {
        "auth_failed"
    } else if has(&["bad_network_name", "nt_status_bad_network_path"]) {
        "share_missing"
    } else if has(&["object_name_not_found", "object_path_not_found", "nt_status_no_such_file",
                     "nt_status_not_a_directory", "errbadpath", "does not exist"]) {
        "path_missing"
    } else if has(&["nt_status_disk_full", "nt_status_quota_exceeded", "no space left on device"]) {
        "storage_full"
    } else if has(&["nt_status_access_denied", "access_denied", "permission denied",
                     "nt_status_media_write_protected", "nt_status_network_access_denied",
                     "nt_status_privilege_not_held", "read-only file system"]) {
        "access_denied"
    } else if has(&["timed out", "nt_status_io_timeout", "nt_status_timeout", "connection timeout"])
        || t.trim() == "timeout" {
        "timeout"
    } else if has(&["nt_status_connection_refused", "connection refused", "no route to host",
                     "network is unreachable", "nt_status_network_unreachable",
                     "nt_status_host_unreachable", "nt_status_connection_reset",
                     "connection reset by peer", "nt_status_connection_disconnected"]) {
        "connection_failed"
    } else if has(&["nt_status_insufficient_resources", "nt_status_server_unavailable",
                     "nt_status_internal_error", "nt_status_sharing_violation", "nt_status_device_busy"]) {
        "server_error"
    } else if has(&["signature verification failed", "invalid signature", "bad smb signature",
                     "signing required", "signing is mandatory", "nt_status_invalid_signature",
                     "protocol negotiation failed", "nt_status_not_supported",
                     "nt_status_revision_mismatch", "nt_status_downgrade_detected"]) {
        "protocol_error"
    } else {
        "connection_failed"
    }
}
// Show an exact server result only for allowlisted codes. Never echo
// arbitrary server strings, user names, paths or credential diagnostics.
pub fn smb_class(text: &str) -> (&'static str, String, &'static str) {
    let reason = smb_reason(text);
    let (auth, message, hint) = smb_reason_class(reason);
    let codes: &[&str] = match reason {
        "account_unavailable" => &["NT_STATUS_ACCOUNT_LOCKED_OUT", "NT_STATUS_ACCOUNT_DISABLED",
            "NT_STATUS_ACCOUNT_EXPIRED", "NT_STATUS_PASSWORD_EXPIRED", "NT_STATUS_PASSWORD_MUST_CHANGE",
            "NT_STATUS_INVALID_LOGON_HOURS", "NT_STATUS_INVALID_WORKSTATION",
            "NT_STATUS_ACCOUNT_RESTRICTION", "NT_STATUS_LOGON_TYPE_NOT_GRANTED"],
        "auth_failed" => &["NT_STATUS_WRONG_PASSWORD", "NT_STATUS_NO_SUCH_USER",
            "NT_STATUS_NO_SUCH_DOMAIN", "NT_STATUS_INVALID_ACCOUNT_NAME"],
        "access_denied" => &["NT_STATUS_MEDIA_WRITE_PROTECTED", "NT_STATUS_PRIVILEGE_NOT_HELD",
            "NT_STATUS_NETWORK_ACCESS_DENIED"],
        "storage_full" => &["NT_STATUS_QUOTA_EXCEEDED", "NT_STATUS_DISK_FULL"],
        "server_error" => &["NT_STATUS_SHARING_VIOLATION", "NT_STATUS_DEVICE_BUSY",
            "NT_STATUS_INSUFFICIENT_RESOURCES", "NT_STATUS_SERVER_UNAVAILABLE", "NT_STATUS_INTERNAL_ERROR"],
        "protocol_error" => &["NT_STATUS_INVALID_SIGNATURE", "NT_STATUS_NOT_SUPPORTED",
            "NT_STATUS_REVISION_MISMATCH", "NT_STATUS_DOWNGRADE_DETECTED"],
        "connection_failed" => &["NT_STATUS_CONNECTION_REFUSED", "NT_STATUS_NETWORK_UNREACHABLE",
            "NT_STATUS_HOST_UNREACHABLE", "NT_STATUS_CONNECTION_RESET", "NT_STATUS_CONNECTION_DISCONNECTED"],
        _ => &[],
    };
    let detail = codes.iter().find(|code| text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|token| token.eq_ignore_ascii_case(code)));
    let message = match detail {
        Some(code) => format!("{} ({code})", super::applist_web::terminal_text(message)),
        None => message.to_owned(),
    };
    (auth, message, hint)
}
pub fn smb_reason_class(reason: &str) -> (&'static str, &'static str, &'static str) {
    match reason {
        "account_missing" => ("1", "未設定帳號，伺服器要求驗證", ""),
        "password_missing" => ("1", "未設定密碼，伺服器要求驗證", ""),
        "guest_rejected" | "auth_failed" => (
            "1",
            "SMB 帳號或密碼錯誤",
            "請確認 SMB 帳號與密碼；Windows Hello PIN 不能用於 SMB 登入",
        ),
        "account_unavailable" => (
            "1",
            "SMB 帳戶已鎖定、停用或密碼已過期",
            "請在伺服器確認帳戶狀態",
        ),
        "access_denied" => ("0", "SMB 伺服器拒絕存取", "請檢查分享及檔案系統權限"),
        "path_missing" => ("0", "遠端路徑不存在", "請確認 smb://IP/分享名稱/路徑"),
        "storage_full" => ("0", "空間不足", "儲存空間不足；請確認本機及遠端可用空間，釋放空間後重試。"),
        "smb_identity_changed" => ("0", "SMB 伺服器識別碼已變更，請確認是原設備後重新驗證。", "請確認 smb://IP/分享名稱/路徑"),
        "invalid_address" => ("0", "位址格式錯誤", "請確認 smb://IP/分享名稱/路徑"),
        "share_required" => ("0", "未指定分享名稱", "請確認 smb://IP/分享名稱/路徑"),
        "address_changed" => ("0", "設備位址已變更，請重新選擇並確認連線設定", "請確認 smb://IP/分享名稱/路徑"),
        "account_unverified" => ("1", "請為目前帳號重新選擇並驗證設備。", "請確認 SMB 帳號與密碼；Windows Hello PIN 不能用於 SMB 登入"),
        "trust_required" => ("0", "缺少伺服器信任紀錄，請在功能頁點選連線狀態並確認地址", "請確認 smb://IP/分享名稱/路徑"),
        "local_error" => ("0", "本機連線元件初始化失敗", ""),
        "invalid_config" => ("0", "設定無法讀取或格式錯誤", ""),
        "discovery_failed" => ("0", "無法找到已選定的遠端設備", ""),
        "discovery_unconfigured" => ("0", "尚未設定連線設備，請選擇設備並設定帳密", ""),
        "no_lan" => ("0", "未連接區域網路", ""),
        "wrong_lan" => ("0", "目前網路無法連到已設定的設備", ""),
        "server_error" => ("0", "伺服器發生錯誤", "請確認位址、網路、伺服器與防火牆；詳細原因請查看日誌"),
        "share_missing" => (
            "0",
            "SMB 分享名稱或路徑不存在",
            "請確認 smb://IP/分享名稱/路徑",
        ),
        "timeout" => ("0", "SMB 連線逾時", "請檢查網路、伺服器與防火牆"),
        "protocol_error" => ("0", "SMB 協定或簽章驗證失敗", "請檢查伺服器協定與簽章設定"),
        _ => (
            "0",
            "SMB 無法連線至伺服器",
            "請確認位址、網路、伺服器與防火牆；詳細原因請查看日誌",
        ),
    }
}

fn guard_owner() -> io::Result<()> {
    unsafe extern "C" {
        fn getppid() -> i32;
        fn prctl(
            option: i32,
            a: std::os::raw::c_ulong,
            b: std::os::raw::c_ulong,
            c: std::os::raw::c_ulong,
            d: std::os::raw::c_ulong,
        ) -> i32;
    }
    let parent = unsafe { getppid() };
    if parent <= 1 || unsafe { prctl(1, 9, 0, 0, 0) } != 0 || unsafe { getppid() } != parent {
        return Err(io::Error::other("remote owner unavailable"));
    }
    Ok(())
}
pub fn command(args: &[String]) -> i32 {
    if matches!(args.first().map(String::as_str), Some("auth" | "address"))
        && guard_owner().is_err()
    {
        return 1;
    }
    match args.first().map(String::as_str) {
        Some("endpoint") if args.len() == 3 => match endpoint(&args[1], &args[2]) {
            Ok((h, p)) => {
                println!("{h}\t{p}");
                0
            }
            Err(e) => {
                eprintln!("REMOTE_ENDPOINT_FAILED {e}");
                1
            }
        },
        Some("smb-error") if args.len() == 1 => {
            let mut text = String::new();
            if io::stdin().take(1048577).read_to_string(&mut text).is_err() || text.len() > 1048576
            {
                return 1;
            }
            let (a, b, c) = smb_class(&text);
            println!("{a}\n{b}\n{c}\n{}", smb_reason(&text));
            0
        }
        Some("webdav-reason") if args.len() == 4 => {
            println!(
                "{}",
                super::remote_probe::webdav_reason(
                    args[1].parse().unwrap_or(0),
                    if args[2] == "1" { "set" } else { "" },
                    if args[3] == "1" { "set" } else { "" }
                )
            );
            0
        }
        Some("auth") => auth(&args[1..]),
        Some("address") => address(&args[1..]),
        _ => 2,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authorities() {
        assert_eq!(
            endpoint("webdav", "https://[::1]:8765/x").unwrap(),
            ("::1".into(), 8765)
        );
        assert_eq!(
            endpoint("smb", "smb://nas/share").unwrap(),
            ("nas".into(), 445)
        );
        for u in [
            "http://a:0/",
            "http://a:bad/",
            "http://user@a/",
            "http://::1/",
        ] {
            assert!(endpoint("webdav", u).is_err());
        }
    }
    #[test]
    fn specific_reason_precedes_generic_failure() {
        assert_eq!(
            smb_reason("tree connect failed: NT_STATUS_ACCESS_DENIED"),
            "access_denied"
        );
        assert_eq!(smb_reason("NT_STATUS_BAD_NETWORK_NAME"), "share_missing");
        assert_eq!(
            smb_reason("session setup failed: NT_STATUS_LOGON_FAILURE"),
            "auth_failed"
        );
        assert_eq!(
            smb_reason("NT_STATUS_ACCOUNT_LOCKED_OUT"),
            "account_unavailable"
        );
        assert_eq!(smb_reason("SB_SMB_GUEST_REJECTED\nNT_STATUS_LOGON_FAILURE"), "auth_failed");
        assert_eq!(smb_class("SB_SMB_GUEST_REJECTED").1, "SMB 帳號或密碼錯誤");
        for (text, expected) in [
            ("NT_STATUS_PASSWORD_MUST_CHANGE", "account_unavailable"),
            ("session setup failed: NT_STATUS_ACCESS_DENIED", "auth_failed"),
            ("NT_STATUS_OBJECT_NAME_NOT_FOUND", "path_missing"),
            ("NT_STATUS_DISK_FULL", "storage_full"),
            ("NT_STATUS_MEDIA_WRITE_PROTECTED", "access_denied"),
            ("NT_STATUS_INVALID_SIGNATURE", "protocol_error"),
            ("client signing = default\nConnection refused", "connection_failed"),
            ("NT_STATUS_INSUFFICIENT_RESOURCES", "server_error"),
        ] {
            assert_eq!(smb_reason(text), expected);
        }
        assert_eq!(smb_reason("NT_STATUS_IO_TIMEOUT"), "timeout");
    }
    #[test]
    fn auth_vs_permissions() {
        assert_eq!(smb_class("NT_STATUS_LOGON_FAILURE").0, "1");
        let detail = smb_class("NT_STATUS_ACCOUNT_LOCKED_OUT unrelated-server-output").1;
        assert!(detail.contains("NT_STATUS_ACCOUNT_LOCKED_OUT"));
        assert!(!detail.contains("unrelated-server-output"));
        assert_eq!(smb_class("NT_STATUS_ACCESS_DENIED").0, "0");
        assert_eq!(smb_class("protocol negotiation failed").0, "0");
    }
}
