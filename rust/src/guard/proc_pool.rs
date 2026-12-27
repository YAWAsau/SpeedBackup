//! Bounded concurrent scans per guard. Only owned work may cross
//! the pool boundary. A controller borrow (e.g. PinGate) stays scoped.
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

type Work = Arc<dyn Fn() + Send + Sync>;

struct Job {
    owner: std::thread::ThreadId,
    work: Option<Work>,
    entered: u8,
    running: usize,
    failed: bool,
}

#[derive(Default)]
struct Queue {
    jobs: Vec<Job>,
    stopped: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
    drained: Condvar,
}

struct Pool {
    pid: u32,
    shared: Arc<Shared>,
    workers: Vec<std::thread::JoinHandle<()>>,
}

static POOL: OnceLock<Pool> = OnceLock::new();

pub(super) fn warm() {
    POOL.get_or_init(|| {
        // An Android 9 guard may only have two runnable big cores.
        // The caller also drains work after finishing enumeration.
        let readers = std::thread::available_parallelism().map_or(7, usize::from).clamp(2, 7);
        Pool::new(readers)
    });
}

impl Pool {
    fn new(count: usize) -> Self {
        let shared = Arc::new(Shared::default());
        let mut workers = Vec::new();
        for i in 0..count.min(8) {
            let state = Arc::clone(&shared);
            if let Ok(join) = std::thread::Builder::new()
                .name("sb-proc".into())
                .spawn(move || reader(state, 1 << i))
            {
                workers.push(join);
            }
        }
        Self { pid: std::process::id(), shared, workers }
    }

    fn run(&self, work: Work) -> Option<io::Result<()>> {
        self.run_with(work.clone(), || work())
    }

    fn run_with(&self, work: Work, caller: impl FnOnce()) -> Option<io::Result<()>> {
        // Never touch an inherited lock after fork. Do not queue behind
        // another caller which might itself be waiting on this scope.
        if self.pid != std::process::id() || self.workers.is_empty() {
            return None;
        }
        let owner = std::thread::current().id();
        if self.workers.iter().any(|w| w.thread().id() == owner) { return None; }
        let state = &self.shared;
        let mut queue = state.queue.lock().ok()?;
        if queue.stopped || queue.jobs.len() >= 8 || queue.jobs.iter().any(|j| j.owner == owner) {
            return None;
        }
        queue.jobs.push(Job {
            owner, work: Some(work.clone()), entered: 0, running: 0, failed: false,
        });
        drop(queue);
        state.ready.notify_all();
        // No job waits for another: even with all readers busy the
        // submitting thread can produce and drain its entire scan.
        let failed = catch_unwind(AssertUnwindSafe(caller)).is_err();
        let mut queue = state.queue.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            let index = queue.jobs.iter().position(|j| j.owner == owner).unwrap();
            let job = &mut queue.jobs[index];
            job.work = None;
            if job.running == 0 {
                let done = queue.jobs.remove(index);
                return Some(if failed || done.failed { Err(io::Error::other("scan worker")) } else { Ok(()) });
            }
            queue = state.drained.wait(queue).unwrap_or_else(|p| p.into_inner());
        }
    }
}

fn reader(state: Arc<Shared>, bit: u8) {
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    {
        if !crate::cpu_affinity::power_saving() {
            unsafe { let _ = libc::setpriority(libc::PRIO_PROCESS, 0, -10); }
        }
        super::scan_hint();
    }
    let mut queue = state.queue.lock().unwrap_or_else(|p| p.into_inner());
    while !queue.stopped {
        let Some(job) = queue.jobs.iter_mut().find(|j| j.work.is_some() && j.entered & bit == 0) else {
            queue = state.ready.wait(queue).unwrap_or_else(|p| p.into_inner());
            continue;
        };
        // One invocation per reader per job. Record participation before
        // releasing the queue. A draining job can no longer admit readers.
        let owner = job.owner;
        let work = Arc::clone(job.work.as_ref().unwrap());
        job.entered |= bit;
        job.running += 1;
        drop(queue);
        let failed = catch_unwind(AssertUnwindSafe(|| work())).is_err();
        drop(work);
        queue = state.queue.lock().unwrap_or_else(|p| p.into_inner());
        let job = queue.jobs.iter_mut().find(|j| j.owner == owner).unwrap();
        job.failed |= failed;
        job.running -= 1;
        if job.running == 0 { state.drained.notify_all(); }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        if self.pid != std::process::id() { return; }
        self.shared.queue.lock().unwrap_or_else(|p| p.into_inner()).stopped = true;
        self.shared.ready.notify_all();
        for t in self.workers.drain(..) { let _ = t.join(); }
    }
}

// No pool is created by one-shot tools or by a rescue process.
pub(super) fn run(work: impl Fn() + Send + Sync + 'static) -> Option<io::Result<()>> {
    POOL.get()?.run(Arc::new(work))
}

// The caller exclusively owns the directory stream. Readers receive
// short batches of numeric entries, never a DIR*, a borrowed fd or a
// permit to mutate anything. EOF and all reader results are mandatory.
pub(super) fn stream<T: Send + 'static, U: Send + 'static>(
    produce: impl FnOnce(&mut dyn FnMut(T)) -> io::Result<()>,
    visit: impl Fn(T) -> io::Result<Option<U>> + Send + Sync + 'static,
) -> Option<io::Result<(usize, u128, Vec<U>)>> {
    let pool = POOL.get()?;
    const BATCH: usize = 6;
    let (tx, rx) = std::sync::mpsc::channel::<(usize, [Option<T>; BATCH])>();
    let queue = Mutex::new(rx);
    let result = Arc::new(Mutex::new(Ok((0usize, Vec::new()))));
    let shared = result.clone();
    let read: Work = Arc::new(move || {
        let mut seen = 0;
        let mut hits = Vec::new();
        loop {
            // Drop the receiver lock before doing any I/O.
            let next = queue.lock().unwrap().recv();
            let Ok((base, batch)) = next else { break };
            for (offset, task) in batch.into_iter().flatten().enumerate() {
                match visit(task) {
                    Ok(Some(row)) => hits.push((base + offset, row)),
                    Ok(None) => (),
                    Err(e) => {
                        *shared.lock().unwrap() = Err(e);
                        return;
                    }
                }
                seen += 1;
            }
        }
        if let Ok((processed, rows)) = shared.lock().unwrap().as_mut() {
            *processed += seen;
            rows.extend(hits);
        }
    });
    let mut enumeration = Err(io::Error::other("incomplete enumeration"));
    let report = &mut enumeration;
    // The only Sender lives on the caller stack. Unwinding the producer
    // also closes the channel before run_with waits for running readers.
    let done = pool.run_with(read.clone(), move || {
        let start = std::time::Instant::now();
        let mut count = 0;
        let mut batch = [const { None }; BATCH];
        let end = produce(&mut |task| {
            batch[count % BATCH] = Some(task);
            count += 1;
            if count % BATCH == 0 {
                let full = std::mem::replace(&mut batch, [const { None }; BATCH]);
                let _ = tx.send((count - BATCH, full));
            }
        });
        let tail = count % BATCH;
        if tail > 0 { let _ = tx.send((count - tail, batch)); }
        drop(tx);
        *report = end.map(|_| (count, start.elapsed().as_micros()));
        read();
    })?;
    Some(done.and_then(|_| {
        let (total, us) = enumeration?;
        let (seen, mut rows) = Arc::try_unwrap(result).map_err(|_| io::ErrorKind::Other)?
            .into_inner().map_err(|_| io::ErrorKind::Other)??;
        if seen != total { return Err(io::ErrorKind::InvalidData.into()); }
        rows.sort_unstable_by_key(|x| x.0);
        Ok((total, us, rows.into_iter().map(|(_, v)| v).collect()))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[test]
    fn reader_error_drains_and_does_not_leak_into_next_job() {
        let pool = Pool::new(3);
        let caller = std::thread::current().id();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let entered = Arc::new(AtomicUsize::new(0));
        let state = Arc::clone(&entered);
        let result = pool.run(Arc::new(move || {
            if std::thread::current().id() == caller {
                barrier.wait();
            } else if state.fetch_add(1,Ordering::SeqCst) == 0 {
                barrier.wait();
                panic!("simulated reader failure");
            }
        })).unwrap();
        assert!(result.is_err());
        let cursor = Arc::new(AtomicUsize::new(0));
        for _ in 0..128 {
            let cursor2 = Arc::clone(&cursor);
            pool.run(Arc::new(move || { cursor2.fetch_add(1,Ordering::SeqCst); })).unwrap().unwrap();
        }
        assert!(cursor.load(Ordering::SeqCst) >= 128);
    }
    #[test]
    fn streaming_preserves_order_eof_and_reader_errors() {
        warm();
        for n in [0, 1, 5, 6, 7, 512, 1021] {
            let (seen, _, rows) = stream(|push| {
                for i in 0..n { push(i); }
                Ok(())
            }, |i| Ok((i % 3 == 0).then_some(i))).unwrap().unwrap();
            assert_eq!(seen, n);
            assert_eq!(rows, (0..n).step_by(3).collect::<Vec<_>>());
        }
        for fault in [0, 1, 2, 3] {
            let res = stream(|push| {
                for i in 0..391 { push(i); }
                if fault == 0 { panic!("producer"); }
                if fault == 1 { return Err(io::ErrorKind::PermissionDenied.into()); }
                Ok(())
            }, move |i| {
                if i == 17 {
                    if fault == 2 { panic!("reader"); }
                    if fault == 3 { return Err(io::ErrorKind::InvalidData.into()); }
                }
                Ok(Some(i))
            });
            assert!(res.unwrap().is_err());
        }
        assert_eq!(stream(|push| { push(1); Ok(()) }, |i| Ok(Some(i)))
            .unwrap().unwrap().2, [1]);
    }

    #[test]
    fn concurrent_submitters_keep_failures_separate() {
        let pool = Pool::new(4);
        for _ in 0..20 {
            let gate = std::sync::Barrier::new(6);
            std::thread::scope(|s| {
                for i in 0..6 {
                    let gate = &gate;
                    let pool = &pool;
                    s.spawn(move || {
                        let result = pool.run_with(Arc::new(|| {}), || {
                            gate.wait();
                            if i == 3 { panic!("only this scan"); }
                        }).unwrap();
                        assert_eq!(result.is_err(), i == 3);
                    });
                }
            });
        }
    }

    #[test]
    fn nested_admission_does_not_wait_for_itself() {
        let pool = Arc::new(Pool::new(2));
        let inside = Arc::clone(&pool);
        pool.run(Arc::new(move || {
            assert!(inside.run(Arc::new(|| panic!("nested job"))).is_none());
        })).unwrap().unwrap();
    }
}
