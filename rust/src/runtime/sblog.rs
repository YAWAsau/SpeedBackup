//! Text diagnostics only. Protocols, raw evidence and console output bypass this sink.
use log::{Level, LevelFilter, Log, Metadata, Record};
use speedbackup_native_rs::{O_NOFOLLOW_NATIVE, O_NONBLOCK};
use std::{
    cell::Cell,
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};
const LIMIT: u64 = 4 * 1024 * 1024;
const HISTORY: usize = 256;

thread_local! {static CONTEXT:std::cell::RefCell<String>=const{std::cell::RefCell::new(String::new())};}
#[must_use]
pub(crate) struct Scope(String, std::marker::PhantomData<std::rc::Rc<()>>);
pub(crate) fn scope(pkg: &str, stage: &str) -> Scope {
    fn field(s: &str) -> &str {
        if s.len() <= 256
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            s
        } else {
            "?"
        }
    }
    let label = format!("[pkg={} stage={}] ", field(pkg), field(stage));
    Scope(
        CONTEXT.try_with(|c| c.replace(label)).unwrap_or_default(),
        std::marker::PhantomData,
    )
}
impl Drop for Scope {
    fn drop(&mut self) {
        let _ = CONTEXT.try_with(|c| c.replace(std::mem::take(&mut self.0)));
    }
}
fn context() -> String {
    CONTEXT
        .try_with(|c| c.try_borrow().map(|v| v.clone()).unwrap_or_default())
        .unwrap_or_default()
}

// Never enter the logger mutex or format a user-defined payload in the panic hook.
static EMERGENCY: Mutex<Option<(PathBuf, File)>> = Mutex::new(None);
pub(crate) fn panic_hook(info: &std::panic::PanicHookInfo<'_>) {
    let thread = std::thread::current();
    let (file, line) = info
        .location()
        .map(|l| (l.file(), l.line()))
        .unwrap_or(("?", 0));
    let msg = info.payload_as_str().unwrap_or("<non-string>");
    let record = format!(
        "[ERROR] {}PANIC thread={} at={file}:{line} message={}\n",
        context(),
        clean(thread.name().unwrap_or("unnamed")),
        clean(msg)
    );
    let record = continuations(record);
    android(Level::Error, "speednative", &record);
    if let Ok(mut guard) = EMERGENCY.try_lock() {
        if let Some((p, f)) = guard.as_mut() {
            let _ = append(f, p, record.as_bytes());
        }
    }
}

static LOGGER: OnceLock<SpeedLogger> = OnceLock::new();
struct SpeedLogger {
    level: LevelFilter,
    state: Mutex<State>,
}
#[derive(Default)]
struct State {
    main: Option<PathBuf>,
    files: VecDeque<(PathBuf, Arc<Mutex<Option<File>>>)>,
    recent: VecDeque<(Option<PathBuf>, String)>,
}
struct Route {
    path: PathBuf,
    create: bool,
    failed: Cell<bool>,
}
thread_local! {static DEST:Cell<Option<Route>>=const{Cell::new(None)};}

// Explicit destinations are synchronous and thread-local, never global redirects.
pub(crate) fn at(path: &Path, create: bool, f: impl FnOnce()) {
    let _ = checked(path, create, f);
}
pub(crate) fn checked(path: &Path, create: bool, f: impl FnOnce()) -> io::Result<()> {
    struct Restore<'a>(&'a Cell<Option<Route>>, Option<Route>);
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            self.0.set(self.1.take());
        }
    }
    DEST.try_with(|slot| {
        let _restore = Restore(
            slot,
            slot.replace(Some(Route {
                path: path.into(),
                create,
                failed: Cell::new(false),
            })),
        );
        f();
        if slot.take().is_some_and(|r| r.failed.get()) {
            Err(io::Error::other("diagnostic unavailable"))
        } else {
            Ok(())
        }
    })
    .unwrap_or_else(|_| Err(io::Error::other("diagnostic unavailable")))
}
pub(crate) fn init() {
    let level = std::env::var("SPEEDBACKUP_LOG_LEVEL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(LevelFilter::Info);
    let logger = LOGGER.get_or_init(|| SpeedLogger {
        level,
        state: Mutex::default(),
    });
    if log::set_logger(logger).is_ok() {
        log::set_max_level(level.max(LevelFilter::Debug));
        if crate::session_config::inputs().text_speed_debug_enable().unwrap_or_default() == "1"
            && crate::session_config::inputs().text_speed_debug_packed().unwrap_or_default() != "1"
            && crate::session_config::inputs().text_speed_debug_run_dir_removed().unwrap_or_default() != "1"
        {
            let run = PathBuf::from(crate::session_config::inputs().text_speed_debug_run_dir().unwrap_or_default());
            if run.join("main.log") == Path::new(&crate::session_config::inputs().text_speed_debug_main_log().unwrap_or_default()) {
                bind(Some(&run));
            }
        }
    }
}
pub(crate) fn bind(run: Option<&Path>) {
    if let Some(logger) = LOGGER.get() {
        let mut s = State::default();
        if let Some(dir) = run.filter(|dir| {
            dir.is_absolute()
                && dir.parent()
                    == Some(Path::new(speedbackup_native_rs::host_path!(
                        "/.speedbackup/debug"
                    )))
                && dir
                    .file_name()
                    .is_some_and(|n| n.as_encoded_bytes().starts_with(b"run_"))
                && dir
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir() && m.uid() == 0 && m.mode() & 0o7777 == 0o700)
                && speedbackup_native_rs::host_identity(dir).unwrap_or(false)
        }) {
            s.main = Some(dir.join("main.log"));
        }
        let emergency = s
            .main
            .as_ref()
            .and_then(|p| open(p, false).ok().map(|f| (p.clone(), f)));
        let mut state = logger.state.lock().unwrap_or_else(|e| e.into_inner());
        *EMERGENCY.lock().unwrap_or_else(|e| e.into_inner()) = emergency;
        *state = s;
    }
}
fn valid(m: &fs::Metadata) -> bool {
    m.is_file() && m.uid() == 0 && m.nlink() == 1 && m.mode() & 0o7777 == 0o600
}
pub(crate) fn open(path: &Path, create: bool) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let f = OpenOptions::new()
        .append(true)
        .create(create)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW_NATIVE | O_NONBLOCK)
        .open(path)?;
    if !valid(&f.metadata()?) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(f)
}
fn same(file: &File, path: &Path) -> io::Result<fs::Metadata> {
    let m = file.metadata()?;
    let p = path.symlink_metadata()?;
    if !valid(&m) || !valid(&p) || (m.dev(), m.ino()) != (p.dev(), p.ino()) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(m)
}
fn append(file: &mut File, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let size = same(file, path)?.len();
    // Only coordinate writers near rollover. Retain the live inode for inherited writers.
    if size.saturating_add(65536) < LIMIT {
        return file.write_all(bytes);
    }
    file.try_lock().map_err(io::Error::from)?;
    let result = (|| {
        if same(file, path)?.len().saturating_add(bytes.len() as u64) > LIMIT {
            let mut name = path.as_os_str().to_owned();
            name.push(".1");
            let old = PathBuf::from(name);
            if old.try_exists()? && !valid(&old.symlink_metadata()?) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let mut src = OpenOptions::new()
                .read(true)
                .custom_flags(O_NOFOLLOW_NATIVE | O_NONBLOCK)
                .open(path)?;
            same(&src, path)?;
            let tmp = old.with_added_extension(format!("{}.tmp", std::process::id()));
            let mut dst = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(O_NOFOLLOW_NATIVE | O_NONBLOCK)
                .open(&tmp)?;
            let publish = (|| {
                same(&dst, &tmp)?;
                io::copy(&mut io::Read::take(&mut src, LIMIT), &mut dst)?;
                same(file, path)?;
                same(&dst, &tmp)?;
                fs::rename(&tmp, &old)
            })();
            if publish.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            publish?;
            file.set_len(0)?;
        }
        file.write_all(bytes)
    })();
    let _ = file.unlock();
    result
}
impl State {
    fn sink(&mut self, path: &Path) -> Arc<Mutex<Option<File>>> {
        if let Some((_, sink)) = self.files.iter().find(|(p, _)| p == path) {
            return sink.clone();
        }
        if self.files.len() >= 8 {
            self.files.pop_back();
        }
        let sink = Arc::new(Mutex::new(None));
        self.files.push_front((path.into(), sink.clone()));
        sink
    }
}
fn write(slot: &mut Option<File>, path: &Path, create: bool, line: &str) -> io::Result<()> {
    if slot.is_none() {
        *slot = Some(open(path, create)?)
    }
    let file = slot.as_mut().ok_or(io::ErrorKind::NotFound)?;
    let result = append(file, path, line.as_bytes());
    if result.is_err() {
        *slot = None;
    }
    result
}
pub(crate) fn clean(text: &str) -> String {
    if text.len() > 16384 {
        return "[oversized diagnostic omitted]".into();
    }
    let lower = text.to_ascii_lowercase();
    if [
        "password",
        "passwd",
        "pwd=",
        "pwd:",
        "credential",
        "authorization",
        "bearer ",
        "cookie",
        "secret",
        "api_key",
        "api-key",
        "apikey",
        "private key",
        "username=",
        "auth=",
        "密碼",
        "密码",
        "憑證",
        "凭证",
    ]
    .iter()
    .any(|key| lower.contains(key))
        || lower.match_indices("token").any(|(i, _)| {
            lower[i + 5..]
                .trim_start_matches([' ', '\t', '"', '\'', '\r', '\n'])
                .starts_with(['=', ':'])
        })
    {
        // Keep a static event identifier, never any of its arguments.
        let event = text.trim_start().split_once(' ').map(|x| x.0).unwrap_or("");
        if event.contains('_')
            && event.len() <= 80
            && event.bytes().all(|v| v.is_ascii_uppercase() || v == b'_')
        {
            return format!("{event} [REDACTED]");
        }
        return "[REDACTED]".into();
    }
    crate::speedscan::shell_helpers::redact_diag_line(text, &[]).replace('\0', " ")
}
fn android(level: Level, target: &str, line: &str) {
    #[cfg(target_os = "android")]
    {
        #[link(name = "log")]
        unsafe extern "C" {
            fn __android_log_write(
                priority: i32,
                tag: *const libc::c_char,
                text: *const libc::c_char,
            ) -> i32;
        }
        let priority = match level {
            Level::Error => 6,
            Level::Warn => 5,
            Level::Info => 4,
            Level::Debug => 3,
            Level::Trace => 2,
        };
        let tag = match target {
            "speednative::cpu_affinity" => c"SpeedBackupCPU",
            "speednative::io_trace" => c"SpeedBackupIO",
            "speednative::guard" => c"SpeedBackupGuard",
            _ => c"SpeedBackup",
        };
        if let Ok(message) = std::ffi::CString::new(line) {
            unsafe {
                __android_log_write(priority, tag.as_ptr(), message.as_ptr());
            }
        }
    }
    #[cfg(not(target_os = "android"))]
    let _ = (level, target, line);
}
// Only these files have a producer-side severity contract. Raw receipts,
// stderr, and machine-readable reports must not gain headers.
pub(crate) fn graded_file(name: &str) -> bool {
    matches!(name, "main.log" | "main.log.1" | "daemon_health.log"
        | "root_daemon_diagnostic.log" | "developer_policy.log" | "ssaid_watch.log" | "webdav_diagnostic.log")
}

// Keep nested lines under the originating record, even if a remote file
// name or an exception includes a forged header. Leave protocol files intact.
fn continuations(line: String) -> String {
    let line = if line.contains("\r\n") { line.replace("\r\n", "\n") } else { line };
    let body = line.strip_suffix('\n').unwrap_or(&line);
    if !body.contains(['\n', '\r']) {
        return line;
    }
    let mut out = String::with_capacity(line.len());
    for (i, part) in body.split(['\n', '\r']).enumerate() {
        if i != 0 {
            out.push_str("\n    ");
        }
        out.push_str(part);
    }
    out.push('\n');
    out
}

impl Log for SpeedLogger {
    fn enabled(&self, m: &Metadata<'_>) -> bool {
        let own = matches!(
            m.target().split("::").next(),
            Some("speednative" | "speedbackup_native_rs")
        );
        m.level()
            <= if own && self.level == LevelFilter::Info {
                LevelFilter::Debug
            } else if own {
                self.level
            } else {
                self.level.min(LevelFilter::Warn)
            }
    }
    fn log(&self, r: &Record<'_>) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let mut text = String::new();
        if std::fmt::write(&mut text, *r.args()).is_err() {
            return;
        }
        let mut line = context();
        line.push_str(&clean(&text));
        if !line.ends_with('\n') {
            line.push('\n')
        }
        let route = DEST.try_with(Cell::take).ok().flatten();
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let path = route
            .as_ref()
            .map(|v| v.path.clone())
            .or_else(|| s.main.clone());
        let graded = path.as_deref().and_then(Path::file_name).and_then(|n| n.to_str()).is_some_and(graded_file);
        if graded {
            line = continuations(line);
        }
        if r.level() == Level::Debug && self.level == LevelFilter::Info {
            if s.recent.len() >= HISTORY {
                s.recent.pop_front();
            }
            s.recent.push_back((path, format!("[DEBUG] {line}")));
        } else {
            let sink = path.as_ref().map(|p| s.sink(p));
            // One global bound. Preserve other destinations and their FIFO order.
            let mut recent = VecDeque::new();
            if r.level() <= Level::Warn {
                s.recent.retain_mut(|(dest, msg)| {
                    if *dest != path {
                        return true;
                    }
                    recent.push_back(std::mem::take(msg));
                    false
                });
            }
            drop(s);
            let mut guard = sink
                .as_ref()
                .map(|f| f.lock().unwrap_or_else(|e| e.into_inner()));
            let mut emit = |level: Level, msg: &str| {
                if let (Some(p), Some(slot)) = (&path, &mut guard) {
                    if write(slot, p, route.as_ref().is_some_and(|d| d.create), msg).is_ok() {
                        return;
                    }
                }
                if let Some(d) = &route {
                    d.failed.set(true);
                }
                android(level, r.target(), msg);
            };
            for ctx in recent {
                emit(Level::Debug, &ctx);
            }
            if graded {
                let prefix = match r.level() {
                    Level::Error => "[ERROR] ",
                    Level::Warn => "[WARN] ",
                    Level::Info => "[INFO] ",
                    Level::Debug => "[DEBUG] ",
                    Level::Trace => "[TRACE] ",
                };
                line.insert_str(0, prefix);
            }
            emit(r.level(), &line);
        }
        let _ = DEST.try_with(|cell| cell.set(route));
    }
    fn flush(&self) {} // unbuffered O_APPEND
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    fn logger() -> SpeedLogger {
        SpeedLogger {
            level: LevelFilter::Info,
            state: Mutex::default(),
        }
    }
    fn send(logger: &SpeedLogger, level: Level, msg: &str) {
        logger.log(
            &Record::builder()
                .target("speednative::test")
                .level(level)
                .args(format_args!("{msg}"))
                .build(),
        );
    }
    fn fixture(name: &str) -> io::Result<PathBuf> {
        let dir = std::env::temp_dir().join(format!("sblog-{}-{name}", std::process::id()));
        fs::create_dir(&dir)?;
        Ok(dir)
    }
    #[test]
    fn levels_and_secrets() {
        let mut logger = logger();
        let allowed = |l: &SpeedLogger, name, level| {
            l.enabled(&Metadata::builder().target(name).level(level).build())
        };
        assert!(allowed(&logger, "speednative::test", Level::Info));
        assert!(!allowed(&logger, "speednativeX", Level::Info));
        assert!(allowed(&logger, "mdns_sd", Level::Warn));
        assert!(!allowed(&logger, "mdns_sd", Level::Info));
        assert!(!allowed(&logger, "speednative", Level::Trace));
        logger.level = LevelFilter::Trace;
        assert!(allowed(&logger, "speednative", Level::Trace));
        assert!(!allowed(&logger, "mdns_sd", Level::Debug));
        for input in [
            "cookie: private",
            "PASSWORD = private",
            "https://user:private@host",
            "Token=private",
            "Authorization: Basic private",
            "passwd=private",
            "api_key=private",
            "密碼 private",
        ] {
            assert!(!clean(input).contains("private"));
        }
    }
    #[test]
    fn token_events_and_assignments() {
        for event in ["freezer token acquired", "token journal saved"] {
            assert_eq!(clean(event), event);
        }
        for value in [
            "token=abc123",
            "TOKEN : abc123",
            r#"{"access_token":"abc123"}"#,
        ] {
            assert_eq!(clean(value), "[REDACTED]");
        }
    }
    #[test]
    fn debug_history_is_destination_local() -> io::Result<()> {
        let dir = fixture("routes")?;
        let a = dir.join("a.log");
        let b = dir.join("b.log");
        let main = dir.join("main.log");
        let l = logger();
        drop(open(&main, true)?);
        l.state.lock().unwrap().main = Some(main.clone());
        send(&l, Level::Debug, "main context");
        at(&a, true, || send(&l, Level::Debug, "a context"));
        at(&b, true, || send(&l, Level::Debug, "b context"));
        at(&b, true, || send(&l, Level::Warn, "b warning"));
        send(&l, Level::Error, "main error");
        at(&a, true, || send(&l, Level::Error, "a error"));
        assert_eq!(fs::read_to_string(b)?, "[DEBUG] b context\nb warning\n");
        assert_eq!(fs::read_to_string(a)?, "[DEBUG] a context\na error\n");
        assert_eq!(
            fs::read_to_string(main)?,
            "[DEBUG] main context\n[ERROR] main error\n"
        );
        fs::remove_dir_all(dir)
    }
    #[test]
    fn crlf_continuations() {
        assert_eq!(continuations("first\r\n[ERROR] text\rnext\r\n".into()), "first\n    [ERROR] text\n    next\n");
        assert_eq!(continuations("first\n\nlast\n".into()), "first\n    \n    last\n");
    }

    #[test]
    fn explicit_severity_round_trip() -> io::Result<()> {
        let dir = fixture("severity")?;
        let path = dir.join("main.log");
        let l = logger();
        drop(open(&path, true)?);
        l.state.lock().unwrap().main = Some(path.clone());
        let _scope = scope("app.test", "restore");
        send(&l, outcome(true), "JOB_FAILED ok=false [ERROR] rc=1\n[ERROR] injected");
        send(&l, optional(false), "rc=1 recovered");
        send(&l, outcome(false), "rc=1\n[INFO] continuation");
        send(&l, Level::Error, "password=private");
        let text = fs::read_to_string(&path)?;
        assert!(!text.contains("private"));
        for file in ["main.log", "main.log.1"] {
            let rows = |level| crate::speedscan::diagnostic_session::view_file(file, &text, level, false)["records"].clone();
            let errors = rows("ERROR");
            assert_eq!(errors.as_array().unwrap().len(), 3);
            assert!(errors[0]["text"].as_str().unwrap().contains("stage=restore] rc=1"));
            assert!(errors[2]["text"].as_str().unwrap().contains("[REDACTED]"));
            assert_eq!(rows("WARN").as_array().unwrap().len(), 1);
            assert_eq!(rows("INFO").as_array().unwrap().len(), 2);
        }
        fs::remove_dir_all(dir)
    }
    #[test]
    fn nested_scope() {
        assert_eq!(context(), "");
        {
            let _a = scope("app.one", "backup");
            {
                let _b = scope("app.two", "freeze");
                assert_eq!(context(), "[pkg=app.two stage=freeze] ");
            }
            assert_eq!(context(), "[pkg=app.one stage=backup] ");
            assert_eq!(std::thread::spawn(context).join().unwrap(), "");
        }
        assert!(context().is_empty());
    }
    #[test]
    fn links_mode_and_rotation() -> io::Result<()> {
        let dir = fixture("links")?;
        let p = dir.join("main.log");
        let alias = dir.join("other");
        let mut f = open(&p, true)?;
        symlink(&p, &alias)?;
        assert!(open(&alias, true).is_err());
        fs::remove_file(&alias)?;
        fs::hard_link(&p, &alias)?;
        assert!(open(&p, true).is_err());
        assert!(append(&mut f, &p, b"bad").is_err());
        fs::remove_file(&alias)?;
        f.set_permissions(fs::Permissions::from_mode(0o644))?;
        assert!(open(&p, false).is_err());
        f.set_permissions(fs::Permissions::from_mode(0o600))?;
        f.set_len(LIMIT - 1)?;
        append(&mut f, &p, b"ok\n")?;
        assert_eq!(fs::read(&p)?, b"ok\n");
        assert_eq!(dir.join("main.log.1").metadata()?.len(), LIMIT - 1);
        fs::rename(&p, &alias)?;
        symlink(&alias, &p)?;
        assert!(append(&mut f, &p, b"bad").is_err());
        fs::remove_dir_all(dir)
    }
    #[test]
    fn debug_dump() -> io::Result<()> {
        let dir = fixture("ring")?;
        let p = dir.join("main.log");
        let l = logger();
        l.state.lock().unwrap().main = Some(p.clone());
        drop(open(&p, true)?);
        for n in 0..258 {
            send(&l, Level::Debug, &format!("item={n}"));
        }
        assert!(fs::read(&p)?.is_empty());
        send(&l, Level::Warn, "warning");
        send(&l, Level::Debug, "token=private");
        send(&l, Level::Error, "error");
        let text = fs::read_to_string(&p)?;
        assert!(text.starts_with("[DEBUG] item=2\n"));
        assert!(text.ends_with("item=257\n[WARN] warning\n[DEBUG] [REDACTED]\n[ERROR] error\n"));
        assert_eq!(text.lines().count(), 259);
        fs::remove_dir_all(dir)
    }
    #[test]
    fn panic_sink_sync() -> io::Result<()> {
        let dir = fixture("panic")?;
        let path = dir.join("main.log");
        *EMERGENCY.lock().unwrap() = Some((path.clone(), open(&path, true)?));
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(panic_hook));
        let caught = std::panic::catch_unwind(|| {
            let _guard = scope("app.test", "freeze");
            panic!("probe cookie=hidden");
        });
        std::panic::set_hook(previous);
        EMERGENCY.lock().unwrap().take();
        let line = fs::read_to_string(&path)?;
        assert!(
            caught.is_err()
                && line.starts_with("[ERROR] ") && line.contains("PANIC thread=")
                && line.contains("sblog.rs:")
                && line.contains("pkg=app.test")
                && !line.contains("hidden")
        );
        fs::remove_dir_all(dir)
    }
    #[test]
    fn concurrent_records() -> io::Result<()> {
        let dir = fixture("concurrent")?;
        let p = dir.join("main.log");
        let l = &logger();
        let path = &p;
        std::thread::scope(|s| {
            for i in 0..8 {
                s.spawn(move || {
                    let _guard = scope(&format!("app.{i}"), "restore");
                    for j in 0..128 {
                        at(path, true, || {
                            send(l, Level::Info, &format!("item={i}-{j}"))
                        });
                    }
                });
            }
        });
        let data = fs::read_to_string(&p)?;
        let lines: std::collections::HashSet<_> = data.lines().collect();
        assert_eq!(lines.len(), 1024);
        for i in 0..8 {
            for j in 0..128 {
                assert!(
                    lines.contains(format!("[INFO] [pkg=app.{i} stage=restore] item={i}-{j}").as_str())
                );
            }
        }
        assert_eq!(l.state.lock().unwrap().files.len(), 1);
        fs::remove_dir_all(dir)
    }
}

#[inline]
pub(crate) const fn summary(failed: bool, warnings: bool) -> Level {
    if failed { Level::Error } else { optional(!warnings) }
}

// The operation owns the result. Never infer severity from translated or untrusted text.
#[inline]
pub(crate) const fn outcome(ok: bool) -> Level {
    if ok { Level::Info } else { Level::Error }
}
#[inline]
pub(crate) const fn optional(ok: bool) -> Level {
    if ok { Level::Info } else { Level::Warn }
}
