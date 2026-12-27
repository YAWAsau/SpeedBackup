"""Host regression for app outcomes, including real worker receipt and reduction code."""

from pathlib import Path
import subprocess
import tempfile
import unittest

SRC = Path(__file__).resolve().parents[1] / 'rust' / 'src'


def block(source, start, end):
    a = source.index(start)
    return source[a:source.index(end, a)]


class BackupSummary(unittest.TestCase):
    def test_terminal_rows_only(self):
        backup = (SRC / 'tasks/backup.rs').read_text(encoding='utf8')
        ledger = (SRC / 'tasks/ledger.rs').read_text(encoding='utf8')
        pool = (SRC / 'storage/backup_pool.rs').read_text(encoding='utf8')
        self.assertNotIn('failed_n = 1', backup)
        self.assertIn('let summary = j.accounting.begin_apps(n);', backup)
        self.assertIn('j.accounting.collapsed_apps(n, remaining)?;', backup)
        self.assertIn('complete && indexed && uploaded', backup)
        # Replace Android filesystem flags and unrelated log concatenation only.
        program = r'''
#![allow(dead_code)]
use std::{cell::Cell, fs::{self,File},io::{self,Read,Write},path::{Path,PathBuf}};
type Result<T=()> = io::Result<T>;
fn invalid() -> io::Error { io::Error::other("invalid") }
fn read_regular(p: &Path) -> Result<File> { File::open(p) }
fn check_pool(p: &Path) -> Result<PathBuf> { Ok(p.join("local-backup")) }
const LOGS: [&str;6] = ["unused";6];
fn append(_: &Path,_: &Path,_: &str,_: &mut Option<(File,u64)>) -> Result { Ok(()) }
#[macro_export] macro_rules! quiet { ($($t:tt)*) => {{ let _ = format_args!($($t)*); }} }
mod log { pub use crate::quiet as error; pub enum Level { Error } }
mod native_ui {
    thread_local! { pub static ROWS: std::cell::RefCell<String> = Default::default(); }
    pub fn archive_event(s: &str) { ROWS.with(|v| v.borrow_mut().push_str(s)); }
    pub fn take() -> String { ROWS.with(|v| v.take()) }
}
mod pool {
    use super::*;
''' + block(pool, 'fn invalid()', 'fn create(') + block(
            pool, '#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]', 'fn snapshot('
        ) + r'''
}
use pool::{AppOutcome, FingerprintStats};
thread_local! { static FP_STATS:Cell<Option<FingerprintStats>>=const{Cell::new(None)}; }
mod backup {
use super::*;
mod ledger {
use super::*;
''' + block(ledger, '#[derive(Default)]\npub(in super::super) struct Accounting',
            '    pub(in super::super) fn add_audio(') + block(
            ledger, '    pub(super) fn valid(', '#[test]\nfn pool_flags'
        ).replace('.mode(0o600)', '') + r'''
}
use ledger::Accounting;
''' + block(backup, 'fn app_outcome(', '#[derive(Debug, PartialEq)]') + r'''
struct Session { accounting: Accounting, interrupted: Cell<bool> }
impl Session {
    fn transfer_reason(&self) -> &'static str {
        if self.interrupted.get() { "stream_interrupted" } else { "" }
    }
    fn failed_transfer(&self) -> Result<bool> { Ok(self.interrupted.get()) }
}
#[derive(Copy, Clone)] struct Volume;
impl Volume { fn verify(&self, _: &Path) -> Result { Ok(()) } }
struct Run { stream:bool, volume:Option<Volume>, backup:&'static Path }
struct Row { label:&'static str, package:&'static str }
fn stopped(j:&Session,_:&str,_:&str)->Result<bool> { j.failed_transfer() }
fn log(_:log::Level,_:&str) {}
fn tr(s:&str)->&str {s}
fn ui_raw(_:&str,_:&str) {}
impl Run {
    fn one(&self,j:&Session,_:&str,pkg:&str,_:usize)->Result<AppOutcome> {
        match pkg {
            "excluded" => Ok(app_outcome(true,false,false,false)),
            "fast" => Ok(app_outcome(false,true,true,false)),
            "failure" => Ok(app_outcome(false,false,false,false)),
            "error" => Err(invalid()),
            "stop" => { j.interrupted.set(true); Ok(app_outcome(false,false,false,true)) },
            "abort" => Err(io::ErrorKind::Interrupted.into()),
            "full" => Err(io::ErrorKind::StorageFull.into()),
            "never" => panic!("dispatch after stop"),
            _ => Ok(app_outcome(false,false,true,false)),
        }
    }
}
fn dispatch(j:&Session, job:Run, names:&[&'static str])->Result<Option<io::Error>> {
    let start=1;
    let rows=names.iter().map(|p|Row{label:"test",package:p});
''' + block(backup, '    let mut first_error = None;\n    for (offset, row)', 'pub(super) fn run(j:') + r'''
fn batch(names:&[&'static str], collapsed:usize) -> Result {
    let j=Session { accounting:Default::default(),interrupted:Cell::new(false) };
    let n=names.len()+collapsed;
    let _summary=j.accounting.begin_apps(n);
    j.accounting.collapsed_apps(n,names.len())?;
    let job=Run { stream:true,volume:None,backup:Path::new(".") };
    dispatch(&j,job,names)?;
    Err(io::Error::other("batch cleanup"))
}
#[test] fn app_error_and_interrupted_stream_do_not_complete_following_rows() {
    batch(&["ok","failure","error","excluded","fast","stop","never"],2).unwrap_err();
    assert_eq!(native_ui::take(),"WEBUI_EVENT RUN_SUMMARY succeeded=1 failed=2 skipped=4 total=9\n");
    batch(&["ok","abort","never"],0).unwrap_err();
    assert_eq!(native_ui::take(),"WEBUI_EVENT RUN_SUMMARY succeeded=1 failed=0 skipped=0 total=3\n");
}
#[test] fn committed_fast_skip_and_undispatched_are_distinct() {
    assert_eq!(app_outcome(false,true,true,false), AppOutcome::Skipped);
    assert_eq!(app_outcome(false,true,false,false), AppOutcome::Failed);
    batch(&["ok","stop","never"],0).unwrap_err();
    assert_eq!(native_ui::take(),"WEBUI_EVENT RUN_SUMMARY succeeded=1 failed=0 skipped=0 total=3\n");
    batch(&["ok","full","never"],0).unwrap_err();
    assert_eq!(native_ui::take(),"WEBUI_EVENT RUN_SUMMARY succeeded=1 failed=1 skipped=0 total=3\n");
}
#[test] fn unrelated_batch_failure_does_not_manufacture_an_app_error() {
    batch(&["ok","ok"],0).unwrap_err();
    assert_eq!(native_ui::take(),"WEBUI_EVENT RUN_SUMMARY succeeded=2 failed=0 skipped=0 total=2\n");
    batch(&[],3).unwrap_err();
    assert_eq!(native_ui::take(),"WEBUI_EVENT RUN_SUMMARY succeeded=0 failed=0 skipped=3 total=3\n");
    batch(&[],0).unwrap_err();
    assert_eq!(native_ui::take(),"");
}
#[test] fn pool_counts_only_sealed_workers_once() -> Result {
    let root=Path::new(".");
    let j=Session { accounting:Default::default(),interrupted:Cell::new(false) };
    let summary=j.accounting.begin_apps(8);
    for (i, state) in [AppOutcome::Succeeded,AppOutcome::Skipped,AppOutcome::Failed,
                       AppOutcome::Succeeded,AppOutcome::Unfinished,AppOutcome::Succeeded,
                       AppOutcome::Succeeded].into_iter().enumerate() {
        let path=root.join("local-backup").join((i+1).to_string());
        fs::create_dir_all(&path)?;
        let worker=Accounting::default();
        worker.count_app(state);
        if i==0 { FP_STATS.set(Some(FingerprintStats::default())); } else { FP_STATS.set(None); }
        worker.commit_worker(&path)?;
        if i!=3 { File::create(path.join("backup-reaped"))?; }
        if i==2 { File::create(path.join("backup-partial"))?; }
        if i==5 { fs::write(path.join("backup-counts"),"0\t0\t0\t0\t0\t0\n")?; }
        if i==6 { fs::write(path.join("backup-counts"),"0\t0\t0\t0\t0\t0\tapp1\tbad\n")?; }
    }
    let report=pool::collect(root,1,7)?;
    assert!(report.incomplete && report.partial);
    assert_eq!(report.measured,1);
''' + block(backup, '        for outcome in report.app_outcomes {', '        update_fp(') + r'''
    drop(summary);
    assert_eq!(native_ui::take(),"WEBUI_EVENT RUN_SUMMARY succeeded=1 failed=1 skipped=1 total=8\n");
    Ok(())
}
}
mod cpu_affinity { pub fn work_event() {} }
'''
        with tempfile.TemporaryDirectory() as temp:
            exe = Path(temp) / 'backup-summary.exe'
            subprocess.run(['rustc', '--edition=2021', '--test', '-', '-o', exe],
                           cwd=temp, input=program.encode(), check=True, timeout=60)
            subprocess.run([exe], cwd=temp, check=True, timeout=20)


if __name__ == '__main__':
    unittest.main()
