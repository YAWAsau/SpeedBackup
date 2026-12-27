//! Private menu-to-worker receipts. The menu computes the same gross, cache,
// archive and stat-v1 values as the full walk. Revalidate a receipt with pinned
//! lookups, not by trusting an old total or just the top directory timestamp.
use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::AtomicBool;

const LIMIT: usize = 8 * 1024 * 1024;
const PER_ROOT: usize = 1024 * 1024;
// root, external policy, depth-first lookup names, gross/cache/code-cache/TAR/files,
// stat-v1, metadata and receipt checksum. Only trusted root-private files are read.
pub(super) type Row = (String, bool, String, [u64; 5], String, u64);
#[derive(Default)]
pub(super) struct Batch {
    rows: Vec<Row>,
    used: usize,
}
pub(super) type Shared = Arc<Mutex<Batch>>;

pub(super) struct Trace {
    names: String,
    hash: DefaultHasher,
    cutoff: i64,
    valid: bool,
}
fn stamp(h: &mut DefaultHasher, m: &fs::Metadata) {
    [
        m.dev(),
        m.ino(),
        m.mode() as u64,
        m.nlink(),
        m.len(),
        m.mtime() as u64,
        m.mtime_nsec() as u64,
        m.ctime() as u64,
        m.ctime_nsec() as u64,
    ]
    .hash(h);
}
// A receipt is private to a single run and one build of speednative.
// DefaultHasher::new is consistent within that build. A different format or
// algorithm must miss and fall back to the normal scan, never trust old totals.
fn seal(mut h: DefaultHasher, r: &Row) -> u64 {
    (&r.0, r.1, &r.2, r.3, &r.4).hash(&mut h);
    h.finish()
}
impl Trace {
    fn new(meta: &fs::Metadata) -> Self {
        let mut hash = DefaultHasher::new();
        stamp(&mut hash, meta);
        // Never depend on dir timestamps in the current filesystem clock tick.
        let cutoff = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64
            - 1;
        Self {
            hash,
            cutoff,
            valid: meta.ctime() < cutoff,
            names: String::new(),
        }
    }
    pub(super) fn leave(&mut self) {
        if self.valid {
            self.names.push('/');
        }
    }
    pub(super) fn keep_entry(&mut self, name: &std::ffi::OsStr, m: &fs::Metadata) -> bool {
        self.entry(name, m);
        if !self.valid {
            self.names = String::new();
        }
        self.valid
    }
    fn entry(&mut self, name: &std::ffi::OsStr, m: &fs::Metadata) {
        if !self.valid {
            return;
        }
        let Some(s) = name.to_str() else {
            self.valid = false;
            return;
        };
        if self.names.len() + s.len() + 2 > PER_ROOT || (m.is_dir() && m.ctime() >= self.cutoff) {
            self.valid = false;
            return;
        }
        self.names.push(if m.is_dir() { 'd' } else { 'f' });
        self.names.push_str(s);
        self.names.push('/');
        stamp(&mut self.hash, m);
    }
}

// The menu never needs to wait for a worker that is still producing a root.
#[derive(Clone)]
pub(super) struct Readers {
    store: Shared,
    queue: prescan_read::Queue,
    #[cfg(test)]
    parallel: bool,
}
impl Readers {
    pub(super) fn new(store: Shared, _fast_cpus: usize) -> Self {
        Self {
            store,
            queue: prescan_read::pool(0).0,
            #[cfg(test)]
            parallel: crate::cpu_affinity::parallel_ready(_fast_cpus),
        }
    }
    pub(super) fn preview(&self, root: &Path, external: bool, cancel: &AtomicBool) -> Option<u64> {
        preview_with_queue(root, external, cancel, &self.queue)
    }
    pub(super) fn assist_worker(self, seed: &crate::cpu_affinity::Seed) {
        if seed.parallel_event() {
            self.queue.assist_picker();
        }
    }
    #[cfg(test)]
    pub(super) fn assist(self) {
        if self.parallel {
            self.queue.assist_picker();
        }
    }
}
#[cfg(test)]
impl Default for Readers {
    fn default() -> Self {
        Self::new(Shared::default(), 0)
    }
}
#[cfg(test)]
pub(super) fn measure(
    root: &Path,
    external: bool,
    cancel: &AtomicBool,
    store: &Shared,
) -> Option<u64> {
    measure_with(root, external, cancel, &Readers::new(store.clone(), 0))
}

pub(super) fn measure_with(
    root: &Path,
    external: bool,
    cancel: &AtomicBool,
    readers: &Readers,
) -> Option<u64> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let meta = fs::symlink_metadata(root).ok()?;
    if !meta.is_dir()
        || root
            .file_name()
            .is_none_or(|n| tar_input::excluded_component(n.as_bytes(), false, external))
    {
        return preview_with_queue(root, external, cancel, &readers.queue);
    }
    let trace = Trace::new(&meta);
    if !trace.valid {
        return preview_with_queue(root, external, cancel, &readers.queue);
    }
    measure_traced(
        root,
        external,
        cancel,
        readers,
        &meta,
        trace,
        &mut DirSizeScanStats::default(),
    )
}

fn measure_traced(
    root: &Path,
    external: bool,
    cancel: &AtomicBool,
    readers: &Readers,
    meta: &fs::Metadata,
    mut trace: Trace,
    stats: &mut DirSizeScanStats,
) -> Option<u64> {
    let mut tar = DirTar {
        prefix: FilePrefix::Outside,
        idx: 0,
        root: root.to_path_buf(),
        external,
        no_excludes: false,
        math: Default::default(),
        fingerprint: Default::default(),
        valid: true,
        member: Vec::new(),
    };
    tar.add(root, meta);
    let mut sums = [0; 3];
    let dirs = HashMap::from([
        (root.join("cache"), vec![1]),
        (root.join("code_cache"), vec![2]),
    ]);
    let mut view = Preview {
        root,
        external,
        cancel,
        seen: Default::default(),
        bytes: 0,
        trace: Some(&mut trace),
    };
    scan_dirsize_tree::<true>(
        root,
        prescan_read::Directory::root(root, meta),
        &readers.queue,
        &[0],
        &dirs,
        &HashMap::new(),
        &mut sums,
        stats,
        std::slice::from_mut(&mut tar),
        Some(&mut view),
    );
    if cancel.load(Ordering::Relaxed) || stats.errors != 0 {
        return None;
    }
    if view.trace.is_none() {
        return Some(view.bytes);
    }
    let bytes = tar.math.payload;
    if trace.valid && tar.valid && tar.math.bytes > 0 && trace.names.len() <= PER_ROOT {
        let mut row = (
            root.to_str()?.to_owned(),
            external,
            trace.names,
            [
                sums[0],
                sums[1],
                sums[2],
                tar_input::finish(tar.math.bytes),
                stats.files,
            ],
            tar.fingerprint.text(),
            0,
        );
        row.5 = seal(trace.hash, &row);
        if let Ok(mut batch) = readers.store.lock() {
            let cost = row.0.len() + row.2.len() + 256;
            if batch.used + cost <= LIMIT && batch.rows.len() < 4096 {
                batch.used += cost;
                batch.rows.push(row);
            }
        }
    }
    Some(bytes)
}

pub(super) fn save(dir: &Path, store: &Shared) -> Option<()> {
    let batch = std::mem::take(&mut *store.try_lock().ok()?);
    if batch.rows.is_empty() {
        return None;
    }
    let raw = serde_json::to_vec(&batch.rows).ok()?;
    if raw.len() > LIMIT {
        return None;
    }
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dir.join(".picker-scan"))
        .ok()?
        .write_all(&raw)
        .ok()
}

pub(super) fn load(dir: &Path) -> Option<HashMap<PathBuf, Row>> {
    let m = dir.symlink_metadata().ok()?;
    if !m.is_dir() || m.uid() != 0 || m.mode() & 0o777 != 0o700 {
        return None;
    }
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(".picker-scan"))
        .ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file()
        || m.uid() != 0
        || m.mode() & 0o077 != 0
        || m.nlink() != 1
        || m.len() > LIMIT as u64
    {
        return None;
    }
    let mut buf = Vec::with_capacity(m.len() as usize);
    f.take(LIMIT as u64 + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 != m.len() {
        return None;
    }
    let rows: Vec<Row> = serde_json::from_slice(&buf).ok()?;
    if rows.len() > 4096 {
        return None;
    }
    let mut map = HashMap::new();
    for row in rows {
        if row.2.len() > PER_ROOT || map.insert(PathBuf::from(&row.0), row).is_some() {
            return None;
        }
    }
    Some(map)
}

type Stamp = [u64; 9];
fn stat_component(dir: &File, kind: u8, raw: &[u8], name: &mut Vec<u8>) -> Option<Stamp> {
    if !matches!(kind, b'd' | b'f')
        || raw.is_empty()
        || raw == b"."
        || raw == b".."
        || raw.len() > 255
        || raw.contains(&0)
    {
        return None;
    }
    name.clear();
    name.extend_from_slice(raw);
    name.push(0);

    let mut st = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: name is a single NUL-terminated component, the fd remains
    // pinned and the kernel initializes st on success.
    if unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr().cast(),
            st.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return None;
    }
    let m = unsafe { st.assume_init() };
    if (m.st_mode & libc::S_IFMT == libc::S_IFDIR) != (kind == b'd') {
        return None;
    }
    Some([
        m.st_dev as u64,
        m.st_ino as u64,
        m.st_mode as u64,
        m.st_nlink as u64,
        m.st_size as u64,
        m.st_mtime as u64,
        m.st_mtime_nsec as u64,
        m.st_ctime as u64,
        m.st_ctime_nsec as u64,
    ])
}
// Consume in trace order even when lookups finish out of order.
type Flight = (Vec<Stamp>, prescan_read::Ticket<Option<Vec<Stamp>>>);
fn consume(h: &mut DefaultHasher, (prior, ticket): Flight) -> Option<()> {
    for item in prior.into_iter().chain(ticket.take().ok()??) {
        item.hash(h);
    }
    Some(())
}
#[cfg(test)]
fn verify(root: &Path, row: &Row) -> Option<()> {
    verify_using(root, row, &prescan_read::pool(0).0)
}
fn verify_using(root: &Path, row: &Row, queue: &prescan_read::Queue) -> Option<()> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(root)
        .ok()?;
    let mut h = DefaultHasher::new();
    stamp(&mut h, &file.metadata().ok()?);
    let mut stack = vec![Arc::new(file)];
    let mut name = Vec::with_capacity(256);
    let mut pending = std::collections::VecDeque::<Flight>::new();
    let mut prior = Vec::new();
    let mut parts = row.2.split_terminator('/').peekable();
    while let Some(part) = parts.next() {
        if part.is_empty() {
            if stack.len() == 1 {
                return None;
            }
            stack.pop();
            continue;
        }
        let (&kind, raw) = part.as_bytes().split_first()?;

        let dir = stack.last()?;
        if kind == b'f' && row.2.len() >= 2048 && parts.peek().is_some_and(|v| v.starts_with('f')) {
            let mut batch = String::from(part);
            let mut count = 1;
            while count < 128 && parts.peek().is_some_and(|v| v.starts_with('f')) {
                batch.push('/');
                batch.push_str(parts.next()?);
                count += 1;
            }
            if count >= 16 {
                if let Some(permit) = queue.reserve() {
                    let parent = dir.clone();
                    let ticket = queue.submit(permit, move || {
                        let mut buf = Vec::with_capacity(256);
                        batch
                            .split('/')
                            .map(|v| stat_component(&parent, b'f', &v.as_bytes()[1..], &mut buf))
                            .collect::<Option<Vec<_>>>()
                    });
                    pending.push_back((std::mem::take(&mut prior), ticket));
                    continue;
                }
            }
            for v in batch.split('/') {
                let item = stat_component(dir, b'f', &v.as_bytes()[1..], &mut name)?;
                if pending.is_empty() {
                    item.hash(&mut h)
                } else {
                    prior.push(item)
                }
            }
            if let Some(job) = pending.pop_front() {
                consume(&mut h, job)?;
            }
            if pending.is_empty() {
                for item in prior.drain(..) {
                    item.hash(&mut h);
                }
            }
            continue;
        }
        let item = stat_component(dir, kind, raw, &mut name)?;
        if pending.is_empty() {
            item.hash(&mut h)
        } else {
            prior.push(item)
        }
        if prior.len() >= 128 {
            while let Some(job) = pending.pop_front() {
                consume(&mut h, job)?;
            }
            for item in prior.drain(..) {
                item.hash(&mut h);
            }
        }
        if kind == b'd' {
            if stack.len() >= 128 {
                return None;
            }
            let child =
                external_tree::open_scan_directory(dir, &std::ffi::CString::new(raw).ok()?).ok()?;
            let opened = child.metadata().ok()?;
            if opened.ino() != item[1] || opened.dev() != item[0] {
                return None;
            }
            stack.push(Arc::new(child));
        }
    }
    for job in pending {
        consume(&mut h, job)?;
    }
    for item in prior {
        item.hash(&mut h);
    }
    (stack.len() == 1 && seal(h, row) == row.5).then_some(())
}

pub(super) fn reuse(
    row: &Row,
    group: &DirSizeRootGroup,
    tar: &[DirTar],
    queue: &prescan_read::Queue,
) -> Option<(Vec<(usize, u64)>, DirSizeScanStats)> {
    let [acc] = tar else { return None };
    let root = &group.root;
    if acc.root != *root
        || acc.external != row.1
        || acc.no_excludes
        || root.to_str() != Some(row.0.as_str())
    {
        return None;
    }
    let mut vals = Vec::with_capacity(group.targets.len());
    for (idx, path) in &group.targets {
        let n = if path == root {
            0
        } else if path == &root.join("cache") {
            1
        } else if path == &root.join("code_cache") {
            2
        } else {
            return None;
        };
        vals.push((*idx, row.3[n]));
    }
    verify_using(root, row, queue)?;
    Some((
        vals,
        DirSizeScanStats {
            files: row.3[4],
            bytes: row.3[0],
            direct_root_targets: 1,
            nested_targets: (group.targets.len() - 1) as u64,
            ..Default::default()
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wait_readers(readers: &Readers) {
        let start = Instant::now();
        while readers.queue.reader_count() != 7 {
            assert!(start.elapsed().as_secs() < 5);
            std::thread::yield_now();
        }
    }

    #[test]
    fn picker_retires_idle_workers_and_preserves_receipt() -> io::Result<()> {
        for width in 0..3 {
            let r = Readers::new(Shared::default(), width);
            assert!(!r.parallel);
            r.clone().assist();
            assert_eq!(r.queue.reader_count(), 0);
        }
        let root = env::temp_dir().join(format!("shared-picker-{}", std::process::id()));
        fs::create_dir(&root)?;
        for sub in ["a", "b", "c", "d", "cache", "code_cache"] {
            let d = root.join(sub);
            fs::create_dir(&d)?;
            for n in 0..160 {
                fs::write(d.join(n.to_string()), b"abc")?;
            }
        }
        fs::hard_link(root.join("a/0"), root.join("d/link"))?;
        std::thread::sleep(std::time::Duration::from_millis(2100));
        let cancel = AtomicBool::new(false);
        let store = Shared::default();
        let bytes = measure(&root, false, &cancel, &store);
        assert_eq!(bytes, Some(1920));
        let r = Readers::new(store.clone(), 4);
        std::thread::scope(|scope| {
            for _ in 0..9 {
                let idle = r.clone();
                scope.spawn(move || idle.assist());
            }
            wait_readers(&r);
            assert_eq!(measure_with(&root, false, &cancel, &r), bytes);
            assert_eq!(r.preview(&root, false, &cancel), bytes);
            assert_eq!(r.queue.reader_count(), 7);
            assert!(r.queue.reader_stats().1 > 0);
            cancel.store(true, Ordering::Release);
            assert_eq!(measure_with(&root, false, &cancel, &r), None);
            drop(r);
        });
        let batch = store.lock().unwrap();
        assert_eq!(batch.rows.len(), 2);
        assert_eq!(batch.rows[0], batch.rows[1]);
        fs::remove_dir_all(root)
    }

    #[test]
    fn expired_trace_prunes_caches_and_keeps_payload() -> io::Result<()> {
        let root = env::temp_dir().join(format!("pruned-receipt-{}", std::process::id()));
        fs::create_dir(&root)?;
        for name in ["cache", "code_cache"] {
            let child = root.join(name);
            fs::create_dir(&child)?;
            fs::write(child.join("ignored"), b"cache")?;
        }
        fs::write(root.join("data"), b"abc")?;
        fs::hard_link(root.join("data"), root.join("link"))?;
        let cancel = AtomicBool::new(false);
        let cache = Shared::default();
        let meta = fs::symlink_metadata(&root)?;
        let mut trace = Trace::new(&meta);
        trace.valid = true;
        trace.cutoff = i64::MAX;
        trace.names = "x".repeat(PER_ROOT);
        let mut stats = DirSizeScanStats::default();
        let actual = measure_traced(
            &root,
            false,
            &cancel,
            &Readers::new(cache.clone(), 0),
            &meta,
            trace,
            &mut stats,
        );
        assert_eq!(actual, Some(3));
        assert_eq!(actual, preview_bytes(&root, false, &cancel));
        assert_eq!(stats.dir_entries, 4);
        assert!(cache.lock().unwrap().rows.is_empty());
        assert!(!root.join(".picker-scan").exists());
        let mut acc = tar_input::Accumulator::default();
        let m = fs::metadata(root.join("data"))?;
        acc.add(b"data", b'f', m.len(), m.dev(), m.ino(), m.nlink());
        let (bytes, mut seen) = acc.into_preview();
        let link = fs::metadata(root.join("link"))?;
        assert_eq!(bytes, 3);
        assert!(!seen.insert((link.dev(), link.ino())));
        // Enter cache with a live trace and exhaust its allowance on its
        // first child. The rest of that excluded subtree must not be counted.
        let nested = root.join("only");
        fs::create_dir_all(nested.join("cache"))?;
        for name in ["a", "b", "c"] {
            fs::write(nested.join("cache").join(name), b"ignored")?;
        }
        let meta = fs::symlink_metadata(&nested)?;
        let mut trace = Trace::new(&meta);
        trace.valid = true;
        trace.cutoff = i64::MAX;
        trace.names = "x".repeat(PER_ROOT - 7);
        let mut stats = DirSizeScanStats::default();
        assert_eq!(
            measure_traced(
                &nested,
                false,
                &cancel,
                &Readers::new(cache.clone(), 0),
                &meta,
                trace,
                &mut stats
            ),
            Some(0)
        );
        assert_eq!(stats.dir_entries, 2);
        assert!(cache.lock().unwrap().rows.is_empty());
        fs::remove_dir_all(root)
    }

    #[test]
    fn parallel_leaf_batches_preserve_order_and_detect_changes() -> io::Result<()> {
        let root = env::temp_dir().join(format!("parallel-receipt-{}", std::process::id()));
        fs::create_dir(&root)?;
        for i in 0..4 {
            let child = root.join(i.to_string());
            fs::create_dir(&child)?;
            for j in 0..145 {
                fs::write(child.join(format!("file-{j}")), b"1234")?;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(2050));
        let cache = Shared::default();
        assert_eq!(
            measure(&root, false, &AtomicBool::new(false), &cache),
            Some(4 * 145 * 4)
        );
        let row = cache.lock().unwrap().rows[0].clone();
        assert!(verify(&root, &row).is_some());
        let (q, helpers) = prescan_read::pool(3);
        assert!(verify_using(&root, &row, &q).is_some());
        fs::write(root.join("1/file-23"), b"abcd")?;
        assert!(verify_using(&root, &row, &q).is_none());
        fs::remove_file(root.join("0/file-1"))?;
        assert!(verify_using(&root, &row, &q).is_none());
        drop(q);
        assert!((1..=3).contains(&helpers.join().unwrap()));
        fs::remove_dir_all(root)
    }
    #[test]
    fn receipt_across_processes() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        const CHILD: &str = "SB_TEST_RECEIPT_DIR";
        if let Some(dir) = env::var_os(CHILD) {
            let dir = PathBuf::from(dir);
            let root = dir.join("tree");
            let row = if unsafe { libc::getuid() } == 0 {
                load(&dir).unwrap().remove(&root).unwrap()
            } else {
                // A non-root CI job must still exercise serialization and
                // verification across exec, without changing production trust.
                assert!(load(&dir).is_none());
                let rows: Vec<Row> = serde_json::from_slice(&fs::read(dir.join(".picker-scan"))?)?;
                assert_eq!(rows.len(), 1);
                rows.into_iter().next().unwrap()
            };
            assert_eq!(row.3[0], 4);
            assert_eq!(
                verify(&root, &row).is_some(),
                env::var_os("SB_TEST_STALE").is_none()
            );
            return Ok(());
        }
        let dir = env::temp_dir().join(format!("picker-process-{}", std::process::id()));
        fs::create_dir(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        let root = dir.join("tree");
        fs::create_dir(&root)?;
        fs::write(root.join("data"), b"data")?;
        std::thread::sleep(std::time::Duration::from_millis(2050));
        let cache = Shared::default();
        assert_eq!(
            measure(&root, false, &AtomicBool::new(false), &cache),
            Some(4)
        );
        save(&dir, &cache).unwrap();
        for stale in [false, true] {
            let mut cmd = std::process::Command::new(env::current_exe()?);
            cmd.arg("::receipt_across_processes")
                .env(CHILD, &dir)
                .env_remove("SB_TEST_STALE");
            if stale {
                fs::write(root.join("data"), b"edit")?;
                cmd.env("SB_TEST_STALE", "1");
            }
            let output = cmd.output()?;
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{output:?}"
            );
        }
        fs::remove_dir_all(dir)
    }

    #[test]
    fn stale_or_partial_never_reuses() -> io::Result<()> {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let tmp = env::temp_dir().join(format!("picker-proof-{}", std::process::id()));
        fs::create_dir(&tmp)?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o700))?;
        let root = tmp.join("org.example");
        fs::create_dir_all(root.join("a/b"))?;
        fs::create_dir(root.join("cache"))?;
        fs::write(root.join("a/b/data"), b"data")?;
        fs::hard_link(root.join("a/b/data"), root.join("hard"))?;
        fs::write(root.join("cache/tmp"), b"xx")?;
        symlink("a/b/data", root.join("sym"))?;
        let cache = Shared::default();
        let cancel = AtomicBool::new(false);
        // Cross the filesystem tick used for conservative admission.
        std::thread::sleep(std::time::Duration::from_millis(2050));
        assert_eq!(measure(&root, false, &cancel, &cache), Some(4));
        let row = cache.lock().unwrap().rows[0].clone();
        assert_eq!(row.3[..3], [10, 2, 0]);
        assert!(verify(&root, &row).is_some());
        let mut invalid = row.clone();
        invalid.3[0] += 1;
        assert!(verify(&root, &invalid).is_none());
        invalid.2 = "d../".into();
        assert!(verify(&root, &invalid).is_none());
        if unsafe { libc::getuid() } == 0 {
            save(&tmp, &cache).unwrap();
            assert_eq!(load(&tmp).unwrap()[&root], row);
            fs::write(tmp.join(".picker-scan"), b"[")?;
            assert!(load(&tmp).is_none());
        }
        fs::write(root.join("a/b/data"), b"edit")?;
        assert!(verify(&root, &row).is_none());
        fs::rename(root.join("a"), root.join("z"))?;
        symlink("z", root.join("a"))?;
        assert!(verify(&root, &row).is_none());
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(measure(&root, false, &cancel, &cache), None);
        fs::remove_dir_all(tmp)
    }
    #[test]
    #[ignore = "isolated Android menu latency comparison with a prebuilt large tree"]
    fn early_submit_large_tree() -> io::Result<()> {
        let dir = PathBuf::from(env::var_os("SPEEDBACKUP_MODULE_FACTS").unwrap());
        assert!(
            dir.parent() == Some(Path::new("/data/local/tmp"))
                && dir.file_name().unwrap().as_bytes().starts_with(b"sb1684-")
        );
        let root = dir.join("large");
        fs::create_dir(&root)?;
        for i in 0..100 {
            let sub = root.join(i.to_string());
            fs::create_dir(&sub)?;
            for j in 0..1000 {
                fs::write(sub.join(format!("entry_test_file_{j}")), b"a")?;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(2100));
        let cache = Shared::default();
        let cancel = AtomicBool::new(false);
        crate::cpu_affinity::worker(crate::cpu_affinity::Job::Guard);
        let width = crate::cpu_affinity::worker_width(crate::cpu_affinity::Job::Guard);
        let readers = Readers::new(cache.clone(), width);
        let seed = crate::cpu_affinity::inherit();
        std::thread::scope(|scope| {
            for _ in 0..7 {
                let idle = readers.clone();
                let child = seed.clone();
                scope.spawn(move || idle.assist_worker(&child));
            }
            let start = Instant::now();
            assert_eq!(measure_with(&root, false, &cancel, &readers), Some(100000));
            let (batches, dirs) = readers.queue.reader_stats();
            eprintln!(
                "width={width} helpers={} batches={batches} dirs={dirs} us={}",
                readers.queue.reader_count(),
                start.elapsed().as_micros()
            );
            let helpers = readers.queue.reader_count();
            assert!(helpers == 0 || (3..=7).contains(&helpers));
            assert_eq!(batches + dirs > 0, helpers > 0);
            drop(readers);
        });
        let full = || {
            let start = Instant::now();
            let bytes = measure(&root, false, &cancel, &cache);
            assert_eq!(bytes, Some(100000));
            assert!(cache.lock().unwrap().rows.is_empty());
            start.elapsed().as_micros()
        };
        let baseline = full();
        let begin = Instant::now();
        let (submit, stopped) = std::thread::scope(|scope| {
            let worker = scope.spawn(|| measure(&root, false, &cancel, &cache));
            std::thread::sleep(std::time::Duration::from_millis(20));
            cancel.store(true, Ordering::Release);
            assert!(save(&dir, &cache).is_none());
            let admitted = begin.elapsed().as_micros();
            assert_eq!(worker.join().unwrap(), None);
            (admitted, begin.elapsed().as_micros())
        });
        assert!(cache.lock().unwrap().rows.is_empty());
        println!("full_us={baseline} submit_us={submit} stopped_us={stopped}");
        cancel.store(false, Ordering::Release);
        // Alternate all orders on the same tree and mask. No runtime override.
        for lanes in [
            [1, 4, 8],
            [8, 4, 1],
            [4, 8, 1],
            [1, 8, 4],
            [8, 1, 4],
            [4, 1, 8],
        ]
        .into_iter()
        .flatten()
        {
            let (queue, helpers) = prescan_read::pool(0);
            let r = Readers {
                store: cache.clone(),
                queue,
                parallel: true,
            };
            let ready = std::sync::Barrier::new(lanes);
            std::thread::scope(|scope| {
                for _ in 1..lanes {
                    scope.spawn(|| helpers.serve_ready(&ready));
                }
                ready.wait();
                let mask = crate::cpu_affinity::console_summary();
                let t = Instant::now();
                assert_eq!(measure_with(&root, false, &cancel, &r), Some(100000));
                println!("lanes={lanes} us={} mask={mask}", t.elapsed().as_micros());
                drop(r);
            });
        }
        fs::remove_dir_all(root)
    }

    #[test]
    #[ignore = "isolated Android comparison with private output paths"]
    fn paired_prescan() -> io::Result<()> {
        let dir = PathBuf::from(env::var_os("SPEEDBACKUP_MODULE_FACTS").unwrap());
        assert!(
            dir.starts_with("/data/local/tmp")
                && dir.file_name().unwrap().as_bytes().starts_with(b"sb1684-")
        );
        assert_eq!(
            std::env::var_os("SPEEDSCAN_FINGERPRINT_MAP").unwrap(),
            dir.join("fp")
        );
        let manifest = dir.join("manifest");
        let tar = dir.join("tar");
        let stats = dir.join("stats");
        let cache = Shared::default();
        let cancel = AtomicBool::new(false);
        crate::cpu_affinity::worker(crate::cpu_affinity::Job::Guard);
        let t = Instant::now();
        let input = fs::read_to_string(&manifest)?;
        let mut roots = 0;
        for line in input.lines() {
            let parts: Vec<_> = line.split('\t').collect();
            if parts[1].contains("_exclude_") {
                continue;
            }
            let path = Path::new(parts[2]);
            assert!(path.starts_with("/data/user/0") || path.starts_with(&dir));
            measure(path, parts[1] != "user", &cancel, &cache);
            roots += 1;
        }
        save(&dir, &cache).unwrap();
        println!(
            "MENU roots={} ms={} receipt={}",
            roots,
            t.elapsed().as_millis(),
            fs::metadata(dir.join(".picker-scan"))?.len()
        );
        let run = |reuse: bool| -> io::Result<_> {
            let opts = [
                ("SPEEDSCAN_DIRSIZE_STATS_FILE", stats.to_str().unwrap()),
                (
                    "SPEEDSCAN_DIRSIZE_TAR_INPUT_MAP_FILE",
                    tar.to_str().unwrap(),
                ),
            ];
            let mut data = Vec::new();
            let mut flow = ScanIo {
                input: None,
                options: if reuse { &opts } else { &[] },
                output: &mut data,
            };
            let t = Instant::now();
            assert_eq!(cmd_dir_size_map(&mut flow, manifest.to_str().unwrap()), 0);
            let us = t.elapsed().as_micros();
            let metrics = fs::read_to_string(&stats)?;
            let hits = metrics
                .lines()
                .find_map(|l| l.strip_prefix("pickerReusedRoots\t"))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            if !reuse {
                assert_eq!(hits, 0);
            }
            println!("PAIR reuse={reuse} hits={hits} us={us}");
            Ok((data, fs::read(&tar)?, fs::read(dir.join("fp"))?, hits))
        };
        for i in 0..7 {
            let a = run(i % 2 == 0)?;
            let b = run(i % 2 != 0)?;
            assert!(a.3 + b.3 > 0);
            println!(
                "PARITY size={} tar={} fp={}",
                a.0 == b.0,
                a.1 == b.1,
                a.2 == b.2
            );
            if roots == 1 {
                assert!(a.0 == b.0 && a.1 == b.1 && a.2 == b.2);
            }
        }
        if roots == 1 {
            let root = dir.join("tree");
            assert!(root.is_dir());
            fs::write(root.join("nested/new-file"), b"added")?;
            let a = run(true)?;
            let b = run(false)?;
            assert!(a.3 == 0 && a.0 == b.0 && a.1 == b.1 && a.2 == b.2);
        }
        Ok(())
    }
}
