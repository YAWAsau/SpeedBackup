// One consumer per console. The same condition variable wakes output clients
// and the live publisher; binder calls and pipe writes never hold Output.
use super::*;

#[derive(Default)]
pub(super) struct Live {
    pub socket: String,
    pub detached: bool,
    pub background: bool,
    pub guardian_ready: bool,
    pub mode: String,
    pub success_mode: Option<String>,
    pub generation: u64,
    pub pill_job: String,
}
impl Live {
    pub fn begin(&mut self, kind: Option<&&str>) {
        self.background = false;
        self.success_mode = None;
        // Stable across Publisher replacement, fresh even when the same daemon is reused.
        self.pill_job = random_hex().unwrap_or_else(|_| format!("{:016x}{:016x}",
            std::process::id(), std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos() as u64));
        self.generation = self.generation.wrapping_add(1);
        self.mode = kind.copied().unwrap_or("").to_owned();
    }

    pub fn retire(&mut self) {
        // The guard-wait subscription (guardian_ready) belongs to the console,
        // not to one job. Keep that subscription and the review's job ID.
        // Clearing a review's outcome must never re-enable its publisher.
        self.mode.clear();
        self.socket.clear();
        self.background = false;
    }
}

pub(super) fn endpoint_suffix() -> String {
    crate::session_config::inputs().text_sb_root_socket().ok()
        .filter(|s| !s.is_empty() && !s.contains(['\t', '\r', '\n']))
        .map(|s| format!("\t{s}")).unwrap_or_default()
}

enum Publisher {
    Resident(UnixStream),
    Legacy(std::process::Child),
}
impl Publisher {
    fn connect(path: &str) -> io::Result<UnixStream> {
        let socket = Path::new(path);
        if socket.file_name() != Some(std::ffi::OsStr::new(".rd.sock")) {
            return Err(err("live endpoint"));
        }
        let _scope = crate::speedscan::run_scope::run_dir(socket.parent().ok_or_else(|| err("live scope"))?)?;
        let timeout = Some(Duration::from_millis(750));
        let mut stream = crate::unixsock::connect_unix_socket_timeout(path, timeout)?;
        if root_peer(&stream).is_none() {
            return Err(err("live peer"));
        }
        stream.set_write_timeout(timeout)?;
        stream.set_read_timeout(timeout)?;
        stream.write_all(b"live-stream-v1\n")?;
        let mut ack = [0; 3];
        stream.read_exact(&mut ack)?;
        if ack != *b"OK\n" {
            return Err(err("live handshake"));
        }
        Ok(stream)
    }

    fn start(path: &str) -> io::Result<Self> {
        match Self::connect(path) {
            Ok(stream) => {
                console_diagnostic(format_args!("LIVE_UPDATE resident"));
                return Ok(Self::Resident(stream));
            }
            Err(e) => console_diagnostic(format_args!("LIVE_UPDATE legacy {e}")),
        }
        let dex = std::env::current_exe()?.with_file_name("classes.dex");
        let child = Command::new("/system/bin/app_process")
            .current_dir("/")
            .env("CLASSPATH", dex)
            .args(["/system/bin", "com.xayah.dex.RootLiveUpdates"])
            .arg(speedbackup_native_rs::host_user().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        Ok(Self::Legacy(child))
    }
    fn send(&mut self, frame: &str) -> io::Result<()> {
        match self {
            Self::Resident(stream) => {
                if frame.len() > 512 * 1024 { return Err(err("live size")); }
                stream.write_all(&(frame.len() as u32).to_be_bytes())?;
                stream.write_all(frame.as_bytes())
            }
            Self::Legacy(child) => {
                let pipe = child.stdin.as_mut().ok_or_else(|| err("live pipe"))?;
                pipe.write_all(frame.as_bytes())?;
                pipe.write_all(b"\n")
            }
        }
    }
}
impl Drop for Publisher {
    fn drop(&mut self) {
        // Closing stdin also cleans up the notification if the supervisor dies.
        if let Self::Legacy(child) = self {
            drop(child.stdin.take());
            let _ = child.wait();
        }
    }
}

fn key(o: &Output) -> (u64, u64, Option<i32>) {
    (o.end, o.revision, o.rc)
}

pub(super) fn run(state: Arc<Shared>) {
    run_with(state, Publisher::start)
}

fn run_with(state: Arc<Shared>, mut start: impl FnMut(&str) -> io::Result<Publisher>) {
    let schedule_live = crate::session_config::inputs().os_speedbackup_schedule_id().is_none()
        || crate::session_config::inputs().text_speedbackup_schedule_live().as_deref() != Ok("0");
    let mut seen = None;
    let mut generation = 0;
    let mut publisher: Option<Publisher> = None;
    let mut previous = String::new();
    let mut last: Option<Instant> = None;
    let mut icon = None;
    loop {
        let mut o = state
            .output
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while seen == Some(key(&o)) && o.rc.is_none() {
            o = state
                .wake
                .wait(o)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        let end = o.rc.is_some();
        let active = o.live_active();
        if generation != o.live.generation || !active {
            // Finish only a stream that actually published this job. A late
            // handshake, a terminal page, or a new generation cannot create one.
            let completed = o.live.success_mode.as_ref().filter(|_| {
                generation == o.live.generation && !active && !end && !previous.is_empty()
            }).map(|mode| format!(
                r#"{{"pillJob":"{}","mode":{},"completed":true,"data":{{"pct":100}}}}"#,
                o.live.pill_job, json(mode)
            ));
            generation = o.live.generation;
            seen = (!active).then(|| key(&o));
            drop(o);
            if let (Some(current), Some(frame)) = (&mut publisher, completed) {
                if current.send(&frame).is_ok() {
                    // Keep only the publisher open. The task, guard and UI never
                    // wait here. Handoff and console shutdown interrupt the dwell.
                    let o = state.output.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    drop(state.wake.wait_timeout_while(o, Duration::from_millis(1500), |x| {
                        x.rc.is_none() && x.live.generation == generation && x.live.success_mode.is_some()
                    }).unwrap_or_else(std::sync::PoisonError::into_inner));
                }
            }
            publisher = None;
            previous.clear();
            last = None;
            icon = None;
            if end {
                return;
            }
            continue;
        }
        // Leading edge is immediate. Coalesce a burst into its latest value,
        // waking early for completion and for a change of job.
        if let Some(t) = last {
            let remaining = Duration::from_millis(350).saturating_sub(t.elapsed());
            if !remaining.is_zero() {
                drop(
                    state
                        .wake
                        .wait_timeout_while(o, remaining, |x| {
                            x.live_active() && x.live.generation == generation
                        })
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                );
                continue;
            }
        }
        seen = Some(key(&o));
        let Some(current) = publisher.as_mut() else {
            let endpoint = o.live.socket.clone();
            drop(o);
            match start(&endpoint) {
                Ok(p) => {
                    publisher = Some(p);
                    // A handshake or process launch can outlive the job. Recheck
                    // ownership and visibility before sending the first frame.
                    seen = None;
                }
                Err(e) => {
                    console_diagnostic(format_args!("LIVE_UPDATE_WRITE {e}"));
                    last = Some(Instant::now());
                }
            }
            continue;
        };
        let current_icon = o.tracker.icon_revision;
        let telemetry = o.tracker.snapshot_json(
            console_progress::proc_uptime_secs(),
            icon != Some(current_icon),
        );
        let remote = matches!(crate::session_config::inputs().text_remote_type().as_deref(), Ok("webdav" | "smb"))
            && crate::session_config::inputs().text_backup_location().as_deref() != Ok("local");
        let frame = format!(
            r#"{{"pillJob":"{}","mode":{},"remote":{remote},"scheduleLive":{schedule_live},"detached":{},"pillBackground":{},"stopping":{},"data":{telemetry}}}"#,
            o.live.pill_job,
            json(&o.live.mode),
            o.live.detached,
            o.live.background,
            o.stop_status == "stopping"
        );
        drop(o);
        if previous == frame {
            continue;
        }
        last = Some(Instant::now());
        match current.send(&frame) {
            Ok(()) => {
                previous = frame;
                icon = Some(current_icon);
            }
            Err(e) => {
                console_diagnostic(format_args!("LIVE_UPDATE_WRITE {e}"));
                publisher = None;
                icon = None;
                previous.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pill_identity_is_per_operation_not_per_transport() {
        let mut live = Live::default();
        live.begin(Some(&"backup"));
        let first = live.pill_job.clone();
        assert!(!first.is_empty() && first.bytes().all(|b| b.is_ascii_hexdigit()));
        live.detached = true;
        live.socket.clear();
        assert_eq!(first, live.pill_job);
        live.begin(Some(&"backup"));
        assert_ne!(first, live.pill_job);
    }

    #[test]
    fn live_resident_frames_are_bounded_and_close_on_drop() {
        let (tx, mut rx) = UnixStream::pair().unwrap();
        let mut publisher = Publisher::Resident(tx);
        assert!(publisher.send(&"x".repeat(512 * 1024 + 1)).is_err());
        publisher.send("a\nb").unwrap();
        publisher.send("ok").unwrap();
        drop(publisher);
        let mut bytes = Vec::new();
        rx.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"\0\0\0\x03a\nb\0\0\0\x02ok");
    }

    #[test]
    fn live_late_handshake_cannot_publish_after_a_fast_job_switch() {
        use super::super::notification_tests::{rpc, state};
        let s = state();
        s.output.lock().unwrap().live.guardian_ready = true;
        assert_eq!(rpc(&s, "RESULT\tbegin\tbackup\told"), "OK");
        let worker = s.clone();
        let (tx, rx) = mpsc::channel();
        let timeout = Duration::from_secs(3);
        let handle = std::thread::spawn(move || {
            run_with(worker.clone(), |endpoint| {
                let (stream, peer) = UnixStream::pair()?;
                peer.set_read_timeout(Some(timeout))?;
                tx.send((endpoint.to_owned(), peer)).unwrap();
                if endpoint == "old" {
                    assert_eq!(rpc(&worker, "RESULT\tsuccess"), "OK");
                    assert_eq!(rpc(&worker, "RESULT\tbegin\trestore\tnew"), "OK");
                }
                Ok(Publisher::Resident(stream))
            });
        });
        let (endpoint, mut old) = rx.recv_timeout(timeout).unwrap();
        assert_eq!(endpoint, "old");
        assert_eq!(old.read(&mut [0]).unwrap(), 0);
        let (endpoint, mut new) = rx.recv_timeout(timeout).unwrap();
        assert_eq!(endpoint, "new");
        let mut size = [0; 4];
        new.read_exact(&mut size).unwrap();
        let mut frame = vec![0; u32::from_be_bytes(size) as usize];
        new.read_exact(&mut frame).unwrap();
        let data: serde_json::Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(data["mode"], "restore");
        assert_eq!(data["pillJob"], s.output.lock().unwrap().live.pill_job);
        assert_eq!(rpc(&s, "RESULT\tpartial\t74\tguard"), "OK");
        assert_eq!(new.read(&mut [0]).unwrap(), 0);
        s.output.lock().unwrap().rc = Some(0);
        s.wake.notify_all();
        handle.join().unwrap();
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn live_success_finishes_only_the_published_job() {
        use super::super::notification_tests::{rpc, state};
        fn receive(peer: &mut UnixStream) -> serde_json::Value {
            let mut size = [0; 4];
            peer.read_exact(&mut size).unwrap();
            let mut data = vec![0; u32::from_be_bytes(size) as usize];
            peer.read_exact(&mut data).unwrap();
            serde_json::from_slice(&data).unwrap()
        }
        let s = state();
        s.output.lock().unwrap().live.guardian_ready = true;
        let worker = s.clone();
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn(move || run_with(worker, |_| {
            let (stream, peer) = UnixStream::pair()?;
            peer.set_read_timeout(Some(Duration::from_secs(3)))?;
            tx.send(peer).unwrap();
            Ok(Publisher::Resident(stream))
        }));
        assert_eq!(rpc(&s, "RESULT	begin	backup"), "OK");
        let mut first = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let live = receive(&mut first);
        assert_eq!(rpc(&s, "RESULT	success"), "OK");
        let last = receive(&mut first);
        assert_eq!(last["completed"], true);
        assert_eq!(last["pillJob"], live["pillJob"]);
        assert_eq!(last["mode"], "backup");
        assert_eq!(last["data"]["pct"], 100);
        assert_eq!(rpc(&s, "RESULT	begin	restore"), "OK");
        assert_eq!(first.read(&mut [0]).unwrap(), 0);
        let mut second = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_ne!(receive(&mut second)["pillJob"], live["pillJob"]);
        assert_eq!(rpc(&s, "RESULT	cancelled"), "OK");
        assert_eq!(second.read(&mut [0]).unwrap(), 0);
        s.output.lock().unwrap().rc = Some(0);
        s.wake.notify_all();
        handle.join().unwrap();
    }

    #[test]
    fn live_resident_rejects_non_run_sockets() {
        for path in ["", "/tmp/.rd.sock", "/tmp/.run_fake/.rd.sock", "../.rd.sock"] {
            assert!(Publisher::connect(path).is_err());
        }
    }
}
