//! One metadata-only inventory for local, SMB and WebDAV reports.
//! Payload contents and JSON validity never determine the visible totals.
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::Path,
    time::Instant,
};

#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct BackupStatsSummary {
    pub app_count: u64,
    pub app_bytes: u64,
    pub custom_count: u64,
    pub custom_bytes: u64,
    pub total_bytes: u64,
    pub size_incomplete: bool,
    pub set_count: u64,
}

#[derive(Default)]
pub(crate) struct Inventory {
    pub summary: BackupStatsSummary,
    pub apps: HashSet<String>,
    pub files: u64,
    pub media_index: bool,
    pub bundle: bool,
    pub legacy: bool,
    directories: HashMap<String, u64>,
    folders: HashSet<String>,
    archives: u64,
}

pub(crate) fn ignored(name: &str) -> bool {
    name.is_empty()
        || name.starts_with('.')
        || name.ends_with('~')
        || matches!(name, "tmp" | "temp" | "__MACOSX")
        || [".tmp", ".temp", ".partial", ".part", ".uploading"]
            .iter()
            .any(|s| name.ends_with(s))
}
pub(crate) fn app_dir(name: &str) -> bool {
    !ignored(name) && !is_reserved_non_app_dir(name)
}
impl Inventory {
    pub fn add_webdav(&mut self, rel: &str, raw: &str) {
        let size = raw.parse::<u64>().ok();
        let before = self.files;
        self.add(rel, size.unwrap_or(0));
        self.summary.size_incomplete |= size.is_none() && self.files != before;
    }

    pub fn add(&mut self, rel: &str, size: u64) {
        let rel = rel.trim_start_matches('/');
        if rel.split('/').any(ignored) {
            return;
        }
        self.files += 1;
        let sum = &mut self.summary;
        sum.total_bytes = sum.total_bytes.saturating_add(size);
        sum.set_count = 1;
        let Some((top, tail)) = rel.split_once('/') else {
            self.bundle |= rel == "app_details_bundle.tar.zst";
            self.legacy |= rel == "app_details_bundle.tar";
            return;
        };
        if top == "Media" {
            if tail == "app_details.json" {
                self.media_index = true;
                sum.custom_count = sum.custom_count.max(1);
                return;
            }
            if let Some((folder, _)) = tail.split_once('/') {
                self.folders.insert(folder.to_owned());
            } else if is_custom_archive_name(tail) {
                self.archives += 1;
            } else {
                return;
            }
            sum.custom_count = self.archives + self.folders.len() as u64;
            sum.custom_bytes = sum.custom_bytes.saturating_add(size);
        } else if app_dir(top) {
            let prior = self.directories.entry(top.to_owned()).or_default();
            if self.apps.contains(top) {
                sum.app_bytes = sum.app_bytes.saturating_add(size);
            } else if !tail.contains('/') && is_app_payload_name(tail) {
                self.apps.insert(top.to_owned());
                sum.app_count += 1;
                sum.app_bytes = sum.app_bytes.saturating_add(*prior).saturating_add(size);
            }
            *prior = prior.saturating_add(size);
        }
    }
}

pub(crate) fn local(root: &Path, deadline: Option<Instant>) -> io::Result<Inventory> {
    let mut result = Inventory::default();
    let mut dirs = vec![root.to_owned()];
    let check = || {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            Err(io::Error::from(io::ErrorKind::TimedOut))
        } else {
            Ok(())
        }
    };
    while let Some(dir) = dirs.pop() {
        check()?;
        if !dir.symlink_metadata()?.is_dir() {
            return Err(io::Error::other("invalid backup directory"));
        }
        for entry in fs::read_dir(&dir)? {
            check()?;
            let entry = entry?;
            if ignored(&entry.file_name().to_string_lossy()) {
                continue;
            }
            let meta = entry.metadata()?;
            let path = entry.path();
            if meta.is_dir() {
                dirs.push(path);
            } else if meta.is_file() {
                result.add(
                    &path
                        .strip_prefix(root)
                        .map_err(io::Error::other)?
                        .to_string_lossy(),
                    meta.len(),
                );
            }
        }
    }
    check()?;
    Ok(result)
}
pub(crate) fn is_custom_archive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".tar")
        || lower.ends_with(".tar.zst")
        || lower.ends_with(".tar.lz4")
        || lower.ends_with(".zst")
        || lower.ends_with(".lz4")
        || lower.ends_with(".gz")
        || lower.ends_with(".xz")
        || lower.ends_with(".tgz")
}

fn is_reserved_non_app_dir(name: &str) -> bool {
    name.is_empty()
        || name.starts_with('.')
        || matches!(
            name,
            "Media"
                | "tools"
                | "wifi"
                | "telephony"
                | "communications"
                | "log"
                | "contacts"
                | "sms"
                | "calllog"
        )
}

fn is_app_archive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".apk")
        || lower.starts_with("apk.")
        || lower.starts_with("user.")
        || lower.starts_with("user_de.")
        || lower.starts_with("data.")
        || lower.starts_with("obb.")
        || lower.starts_with("external.")
}

pub(crate) fn is_app_payload_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "app_details_bundle.tar" | "app_details_bundle.tar.zst"
    ) {
        return false;
    }
    lower == "app_details.json"
        || is_app_archive_name(name)
        || lower.contains(".tar")
        || lower.ends_with(".zst")
        || lower.ends_with(".lz4")
}
