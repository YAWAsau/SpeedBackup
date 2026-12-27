"""Exercise restore result accounting and the actual post-flush event on the host."""

import pathlib
import subprocess
import tempfile
import unittest

TASKS = pathlib.Path(__file__).resolve().parents[1] / 'rust/src/tasks'


class RestoreSummary(unittest.TestCase):
    def test_serial_and_worker_results(self):
        source = (TASKS / 'restore.rs').read_text(encoding='utf-8')
        pool = (TASKS / 'restore_pool.rs').read_text(encoding='utf-8')
        first = source.index('enum AppOutcome {')
        model = source[source.rindex('#[derive(', 0, first):source.index('struct RestoreApps<', first)]
        apps = source[source.index('fn apps(job:'):source.index('mod app_tests {')]
        tail = apps[apps.index('let flushed = pool.flush(job);'):apps.rindex('}')]
        self.assertNotIn('RUN_SUMMARY', apps)
        self.assertIn('pool.results.record(index,', apps)
        finalized = pool[pool.index('let ok = match finalized'):pool.index('drop(row.eta)')]
        record = finalized[finalized.index('self.results.record('):].strip()
        code = model + r'''
type Result = std::io::Result<()>;
mod native_ui {
    thread_local! { pub static OUTPUT: std::cell::RefCell<String> = Default::default(); }
    pub fn archive_event(s: &str) { OUTPUT.with(|v| v.borrow_mut().push_str(s)); }
    pub fn take() -> String { OUTPUT.with(|v| v.take()) }
}
struct Pool { results: AppResults, pending: Vec<(usize,bool)> }
impl Pool {
    fn flush(&mut self, error: bool) -> Result {
        for (index, ok) in std::mem::take(&mut self.pending) {
''' + record + r'''
        }
        if error { Err(std::io::Error::other("worker")) } else { Ok(()) }
    }
    fn end(&mut self, _: bool) -> Result { Ok(()) }
}
fn finish(mut pool: Pool, job: bool, result: Result, start: usize) -> Result {
''' + tail + r'''
}
#[test]
fn last_worker_changes_the_result_before_the_event() {
    let mut results = AppResults::new(6);
    results.record(1, AppOutcome::Rejected);
    results.record(2, AppOutcome::Skipped);
    results.record(3, AppOutcome::completed(true));
    results.record(4, AppOutcome::Pending);
    results.record(5, AppOutcome::Pending);
    results.record(6, AppOutcome::Failed);
    let pool = Pool { results, pending: vec![(4,true), (5,false), (6,true)] };
    finish(pool, true, Ok(()), 1).unwrap_err();
    assert_eq!(native_ui::take(), "WEBUI_EVENT RUN_SUMMARY succeeded=2 failed=3 skipped=1 total=6\n");
}
#[test]
fn interrupted_subrange_never_promotes_unvisited_rows() {
    let mut results = AppResults::new(9);
    results.record(1, AppOutcome::Succeeded);
    results.record(3, AppOutcome::Failed);
    results.record(4, AppOutcome::Skipped);
    results.record(5, AppOutcome::completed(false));
    let pool = Pool { results, pending: vec![(6,true)] };
    finish(pool, false, Err(std::io::Error::other("interrupted")), 3).unwrap_err();
    assert_eq!(native_ui::take(), "WEBUI_EVENT RUN_SUMMARY succeeded=1 failed=2 skipped=1 total=7\n");
}
#[test]
fn skipped_and_empty_ranges() {
    let mut results = AppResults::new(2);
    results.record(1, AppOutcome::Skipped);
    results.record(2, AppOutcome::Skipped);
    assert!(results.event(3).is_none());
    let pool = Pool { results, pending: vec![] };
    finish(pool, false, Ok(()), 1).unwrap();
    assert_eq!(native_ui::take(), "WEBUI_EVENT RUN_SUMMARY succeeded=0 failed=0 skipped=2 total=2\n");
}
'''
        with tempfile.TemporaryDirectory() as temp:
            exe = pathlib.Path(temp) / 'restore_summary.exe'
            subprocess.run(['rustc', '--edition=2021', '--test', '-', '-o', exe],
                           input=code.encode(), check=True, cwd=temp)
            subprocess.run([exe], check=True, cwd=temp, timeout=20)


if __name__ == '__main__':
    unittest.main()
