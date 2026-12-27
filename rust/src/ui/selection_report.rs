//! One preparation report is owned by one picker. Approved selections and
//! timeline choices leave this directory only through Receipts::copy.
use super::*;
use std::os::unix::fs::MetadataExt;

pub(super) struct Report {
    dir: PathBuf,
    id: (u64, u64),
    mode: &'static str,
    stage: String,
    secrets: Vec<String>,
}
fn read_tail(path: &Path) -> Result<String> {
    use std::io::{Seek, SeekFrom};
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(speedbackup_native_rs::O_NOFOLLOW_NATIVE | speedbackup_native_rs::O_NONBLOCK)
        .open(path)?;
    let m = file.metadata()?;
    if !m.is_file() || m.nlink() != 1 {
        return Err(invalid());
    }
    let start = m.len().saturating_sub(65536);
    file.seek(SeekFrom::Start(start))?;
    let mut data = Vec::new();
    file.take(65536).read_to_end(&mut data)?;
    // Never log a fragment of a secret spanning the start of the retained tail.
    let first = if start == 0 {
        0
    } else {
        data.iter()
            .position(|b| *b == b'\n')
            .map_or(data.len(), |n| n + 1)
    };
    Ok(String::from_utf8_lossy(&data[first..]).into_owned())
}
fn sanitize(line: &str, secrets: &[String]) -> String {
    crate::speedscan::shell_helpers::redact_diag_line(line, secrets)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}
impl Report {
    pub(super) fn open(j: &Session, mode: &'static str, stage: &str) -> Result<Self> {
        let dir = PathBuf::from(crate::session_config::options().opt_speedbackup_selection_report().to_owned());
        list_session::report_dir(j, &dir)?;
        let m = dir.symlink_metadata()?;
        let mut secrets = vec![
            crate::native_ui::env("smb_remote_pass"),
            crate::native_ui::env("webdav_remote_pass"),
            Endpoint::snapshot()?.2,
        ];
        secrets.sort_by_key(|v| std::cmp::Reverse(v.len()));
        Ok(Self {
            dir,
            id: (m.dev(), m.ino()),
            mode,
            stage: tr(stage),
            secrets,
        })
    }
    pub(super) fn path(&self) -> &Path {
        &self.dir
    }
    fn owns(&self) -> bool {
        self.dir
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && (m.dev(), m.ino()) == self.id)
    }
    pub(super) fn failure(&self, rc: u8) -> Result {
        if !self.owns() {
            return Err(invalid());
        }
        let failure = crate::session_config::options().opt_ui_failure_file().to_owned();
        let mut reason = tr("此階段未完成；詳細錯誤已保留於除錯包。");
        if let Ok(body) = read_tail(&self.dir.join("prepare.log")) {
            for raw in body.lines() {
                let line = sanitize(raw, &self.secrets);
                crate::native_ui::record(&failure, &line);
                if let Some(s) = line.strip_prefix("APPLIST_ERROR ").or_else(|| {
                    line.strip_prefix("WEBUI_ERROR stage=")
                        .and_then(|v| v.split_once(" reason="))
                        .map(|(_, v)| v)
                }) {
                    reason = s.to_owned();
                }
            }
        }
        if let Ok(body) = read_tail(Path::new(&failure)) {
            if let Some(first) = body.lines().next() {
                reason = sanitize(first, &self.secrets);
            }
        }
        let reason: String = reason.chars().take(1024).collect();
        log(log::Level::Error, &format!(
            "SELECTION_FAILED phase={} rc={rc} reason={reason}",
            self.stage
        ))?;
        let detail = format!(
            "{}{}{}{}{}{rc}{}",
            tr("階段："),
            self.stage,
            tr("。原因："),
            reason.trim_end_matches(['。', '.']),
            tr("。退出碼："),
            tr("。尚未開始備份或恢復。")
        );
        let page = format!(
            "{}\nMODE\tprompt\t1\nDESCRIPTION\tdetail\t{detail}\nCHOICE\t0\t{}\nROLE\t0\tback\n",
            tr("清單準備失敗"),
            tr("返回")
        );
        let input = self.dir.join("failure");
        let output = self.dir.join("failure-result");
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&input)?
            .write_all(page.as_bytes())?;
        let _ = crate::speedscan::applist_web::prompt_menu(
            Path::new(text(&input)?), Path::new(text(&output)?), "--open",
            false, &[],
        );
        Ok(())
    }
    fn diagnostics(&self, name: &str) -> Result {
        let root = PathBuf::from(crate::session_config::inputs().text_speed_debug_run_dir().unwrap_or_default());
        if crate::session_config::current().speed_debug_enable != "1"
            || crate::session_config::options().opt_speed_debug_packed() == "1"
            || crate::session_config::options().opt_speed_debug_run_dir_removed() == "1"
            || !root.is_absolute()
            || !root.symlink_metadata()?.is_dir()
        {
            return Ok(());
        }
        let body = read_tail(&self.dir.join(name))?;
        let mut out = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(
                speedbackup_native_rs::O_NOFOLLOW_NATIVE | speedbackup_native_rs::O_NONBLOCK,
            )
            .open(root.join(format!("selection_{name}")))?;
        let m = out.metadata()?;
        if !m.is_file() || m.nlink() != 1 || m.uid() != 0 {
            return Err(invalid());
        }
        writeln!(
            out,
            "\n=== selection mode={} phase={} ===",
            self.mode, self.stage
        )?;
        for line in body.lines() {
            writeln!(out, "{}", sanitize(line, &self.secrets))?;
        }
        Ok(())
    }
}
impl Drop for Report {
    fn drop(&mut self) {
        if !self.owns() {
            return;
        }
        for name in ["prepare.log", "ui.log"] {
            let _ = self.diagnostics(name);
        }
        for name in [
            "cancel-read",
            "old",
            "inventory.log",
            "inventory",
            "prepare.log",
            "apps",
            "media",
            "preparing",
            "preparing-result",
            "opened",
            "state",
            "ui.log",
            "approved",
            "rescue-offers",
            "rescue-approved",
            "extras",
            "failure",
            "failure-result",
            "timeline-sources",
            "timeline-targets",
            "timeline.json",
            "timeline-error",
            "timeline.sbtimeline",
            "timeline-choice",
            "timeline-context",
            "timeline-metadata.json",
            "timeline-metadata-name",
        ] {
            let _ = fs::remove_file(self.dir.join(name));
        }
        // Leave unknown files in place. They veto the launcher's cancel ACK.
        let _ = fs::remove_dir(&self.dir);
    }
}
#[test]
fn report_rejects_symlinks_and_truncated_credentials() -> Result {
    let root = Scope::child(&std::env::temp_dir(), "report-tail")?;
    let file = root.0.join("log");
    fs::write(
        &file,
        format!("{}\nnext\ntoken=p$w\tbad\n", "a".repeat(70000)),
    )?;
    let body = read_tail(&file)?;
    assert_eq!(body, "next\ntoken=p$w\tbad\n");
    assert_eq!(sanitize("p$w\tbad", &["p$w".into()]), "[REDACTED] bad");
    let link = root.0.join("link");
    std::os::unix::fs::symlink(&file, &link)?;
    assert!(read_tail(&link).is_err());
    Ok(())
}
