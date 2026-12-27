//! Diagnostics are side effects only. Never serialize argv, URLs, IPC bodies or Error::Display.
use std::{
    io,
    path::Path,
};

pub(crate) trait IoTrace: Sized {
    fn trace(self, op: &'static str, target: &'static str) -> Self;
    fn at(self, op: &'static str, path: &Path) -> Self;
    fn optional_at(self, op: &'static str, path: &Path) -> Self;
}
impl<T> IoTrace for io::Result<T> {
    fn trace(self, op: &'static str, target: &'static str) -> Self {
        self.inspect_err(|e| report(op, target, e))
    }
    fn at(self, op: &'static str, path: &Path) -> Self {
        self.inspect_err(|e| report(op, &location(path), e))
    }
    fn optional_at(self, op: &'static str, path: &Path) -> Self {
        match &self {
            Err(e) if e.kind() == io::ErrorKind::NotFound => self,
            _ => self.at(op, path),
        }
    }
}

// Unknown components can contain credentials. Correlate paths within this process only.
fn location(path: &Path) -> String {
    use std::{
        hash::{BuildHasher, RandomState},
        sync::OnceLock,
    };
    static KEY: OnceLock<RandomState> = OnceLock::new();
    let name = match path.file_name().and_then(|n| n.to_str()) {
        Some(
            n @ ("app_details.json"
            | "appList.json"
            | ".deployed"
            | "classes.dex"
            | "speednative"
            | "tar"
            | "zstd"
            | "smbclient"
            | "journal"
            | ".restore-stream-cancel"
            | ".sb_download_txn"
            | "plan"
            | "media"
            | "apk.tar.zst"
            | "data.tar.zst"
            | "user.tar.zst"
            | "obb.tar.zst"
            | "media.tar.zst"),
        ) => n,
        _ => "path",
    };
    format!(
        "{name}#{:016x}",
        KEY.get_or_init(RandomState::new).hash_one(path)
    )
}
fn line(op: &str, target: &str, e: &io::Error) -> String {
    let errno = e
        .raw_os_error()
        .map_or_else(|| "none".to_string(), |n| n.to_string());
    format!(
        "IO op={op} target={target} kind={:?} raw_os_error={errno}\n",
        e.kind()
    )
}
pub(crate) fn report(op: &'static str, target: &str, e: &io::Error) {
    let record = line(op, target, e);
    #[cfg(test)]
    if RECORDS.with(|r| {
        if let Some(v) = r.borrow_mut().as_mut() {
            v.push(record.clone());
            true
        } else {
            false
        }
    }) {
        return;
    }
    if let Some(path) = crate::session_config::inputs().os_speed_debug_err_log() {
        let p = Path::new(&path);
        if p.is_absolute()
            && p.ends_with("stderr.log")
            && p.parent().is_some_and(|dir| {
                dir.file_name()
                    .is_some_and(|n| n.as_encoded_bytes().starts_with(b"run_"))
                    && dir
                        .parent()
                        .is_some_and(|base| base.ends_with(".speedbackup/debug"))
            })
        {
            return crate::sblog::at(p,false,||log::warn!("{record}"));
        }
    }
    log::warn!("{record}");
}
#[cfg(test)]
thread_local! {static RECORDS:std::cell::RefCell<Option<Vec<String>>>=const{std::cell::RefCell::new(None)};}
#[cfg(test)]
mod tests {
    #[test]
    fn only_optional_absence_is_quiet() {
        RECORDS.with(|r| r.replace(Some(Vec::new())));
        let p = Path::new("secret/app_details.json");
        let fail = |n| Err::<(), _>(io::Error::from_raw_os_error(n));
        let _ = fail(2).optional_at("optional", p);
        let _ = fail(13).optional_at("optional", p);
        let _ = fail(2).at("required", p);
        let _ = fail(5).trace("ipc.reply", "RootDaemon");
        let rows = RECORDS.with(|r| r.take()).unwrap_or_default();
        assert_eq!(rows.len(), 3);
        assert!(
            rows[0].contains("op=optional target=app_details.json#")
                && rows[0].contains("raw_os_error=13")
        );
        assert!(rows[1].contains("op=required") && rows[1].contains("raw_os_error=2"));
        assert!(rows[2].contains("target=RootDaemon") && rows[2].contains("raw_os_error=5"));
        assert!(!rows.join("").contains("secret"));
    }
    #[test]
    fn sink_rejects_links_and_does_not_create_missing_logs() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("io-trace-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        let p = dir.join("stderr.log");
        assert!(crate::sblog::open(&p, false).is_err());
        let link = dir.join("link");
        std::fs::File::create_new(&p)?;
        std::os::unix::fs::symlink(&p, &link)?;
        assert!(crate::sblog::open(&link, false).is_err());
        std::fs::hard_link(&p, dir.join("alias"))?;
        assert!(crate::sblog::open(&p, false).is_err());
        assert!(std::fs::read(&p)?.is_empty());
        std::fs::remove_dir_all(dir)
    }
    use super::*;
    #[test]
    fn diagnostics_never_copy_dynamic_secrets() {
        let p =
            Path::new("https://user:password@host/token?auth=secret\nAuthorization: Bearer abc");
        let record = line("read", &location(p), &io::Error::other("credential=secret"));
        assert_eq!(
            record,
            format!(
                "IO op=read target={} kind=Other raw_os_error=none\n",
                location(p)
            )
        );
        assert_eq!(location(p).len(), 21);
        assert!(location(Path::new("/private/secret/app_details.json"))
            .starts_with("app_details.json#"));
        assert_ne!(location(p), location(Path::new("/other")));
    }
    #[test]
    fn errno_and_error_kind_survive_diagnostics() {
        for n in [2, 5, 13, 18, 28, 30] {
            let err = io::Error::from_raw_os_error(n);
            let kind = err.kind();
            assert!(line("open", "fixture", &err).contains(&format!(" raw_os_error={n}\n")));
            let result: io::Result<()> = Err(err);
            let e = result
                .optional_at("open", Path::new("fixture"))
                .unwrap_err();
            assert_eq!((e.kind(), e.raw_os_error()), (kind, Some(n)));
        }
    }
}
