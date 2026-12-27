//! Admission of one immutable schedule generation. No wake before the final check.
use super::super::{
    command_lifecycle::parent_guard, publish_file::publish_bytes_guarded, remote_control,
    remote_health, remote_link, remote_probe,
};
use super::{parse_rule, schedule_lock, valid_id};
use crate::unixsock::root_daemon_client::Client;
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const INVALID: i32 = 65;
const SKIP: i32 = 75;
const CANCEL: i32 = 130;

#[derive(Debug, PartialEq)]
struct Rule {
    owner: String,
    extras: String,
    minimum: u32,
    charging: bool,
}
impl Rule {
    fn parse(line: &str) -> Option<Self> {
        // The UI tolerates incomplete drafts. Execution must not substitute defaults.
        let fields: Vec<_> = line.split_whitespace().collect();
        if !matches!(fields.len(), 5 | 6)
            || !matches!(fields[1], "0" | "1")
            || fields.get(5).is_some_and(|v| !matches!(*v, "0" | "1"))
            || fields[4].is_empty()
            || !fields[4].bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let (_, charging, minimum, extras, owner, _) = parse_rule(line)?;
        if fields[3] != extras {
            return None;
        }
        Some(Self {
            owner,
            extras,
            minimum,
            charging,
        })
    }
    fn check_power(&self, state: &str) -> Result<(), String> {
        let invalid = || "battery_invalid".to_owned();
        let (level, charging) = state.trim_end().split_once('\t').ok_or_else(invalid)?;
        let level = level
            .parse::<u32>()
            .ok()
            .filter(|v| *v <= 100)
            .ok_or_else(invalid)?;
        if !matches!(charging, "true" | "false") {
            return Err(invalid());
        }
        let unplugged = self.charging && charging == "false";
        if level <= self.minimum {
            let kind = if unplugged { "both" } else { "low" };
            return Err(format!("{kind}:{level}:{}", self.minimum));
        }
        if unplugged {
            return Err("charging".into());
        }
        Ok(())
    }
}
pub(super) fn read(path: &Path) -> io::Result<String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(speedbackup_native_rs::O_NOFOLLOW_NATIVE | speedbackup_native_rs::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut line = String::new();
    file.take(4097).read_to_string(&mut line)?;
    if line.len() > 4096 || line.lines().count() != 1 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(line)
}
fn rule(root: &Path, id: &str) -> Result<Rule, i32> {
    if !valid_id(id) {
        return Err(INVALID);
    }
    if !read(&root.join("current")).is_ok_and(|s| s.trim_end() == id) {
        return Err(CANCEL);
    }
    let dir = root.join(id);
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(INVALID);
    }
    Rule::parse(&read(&dir.join("rule")).map_err(|_| INVALID)?).ok_or(INVALID)
}
// Reuse exactly the same charging source and threshold as prepare-run.
pub(super) fn retry_power(line: &str) -> bool {
    let Some(rule) = Rule::parse(line) else {
        return false;
    };
    if let Some(state) = supply().or_else(||
        super::super::run_scope::schedule_socket().and_then(|p| daemon_battery(p.to_str()?).ok()))
    {
        return rule.check_power(&state).is_ok();
    }
    let Ok(charging) = android("/system/bin/dumpsys", &["deviceidle", "get", "charging"]) else {
        return false;
    };
    let Ok(data) = android("/system/bin/dumpsys", &["battery"]) else {
        return false;
    };
    let dump = String::from_utf8_lossy(&data);
    let Some(level) = battery_percent(&dump) else {
        return false;
    };
    rule.check_power(&format!(
        "{}\t{}",
        level,
        String::from_utf8_lossy(&charging).trim()
    ))
    .is_ok()
}
fn battery_percent(dump: &str) -> Option<u64> {
    let field = |key: &str| {
        dump.lines()
            .filter_map(|s| s.trim().split_once(':'))
            .find(|(name, _)| *name == key)?
            .1
            .trim()
            .parse::<u32>()
            .ok()
    };
    let level = field("level")?;
    let scale = field("scale")?;
    if scale == 0 || level > scale {
        return None;
    }
    Some(u64::from(level) * 100 / u64::from(scale))
}
#[test]
fn retry_battery_percent() {
    assert_eq!(battery_percent("level: 400\nscale: 1000"), Some(40));
    assert_eq!(battery_percent("level: 1\nscale: 0"), None);
    assert_eq!(battery_percent("level: 101\nscale: 100"), None);
}
fn supply_state(capacity:&str,status:&str)->Option<String>{
    let percent=capacity.trim().parse::<u8>().ok().filter(|v|*v<=100)?;
    let charging=match status.trim(){
        "Charging"|"Full"=>true,
        "Discharging"=>false,
        // Thermal and charging limits can leave a plugged device Not charging.
        _=>return None,
    };
    Some(format!("{percent}\t{charging}"))
}
fn supply_event(event: &str) -> Option<String> {
    let field = |key: &str| {
        let mut values = event.lines().filter_map(|line| line.strip_prefix(key));
        let value = values.next()?;
        values.next().is_none().then_some(value)
    };
    if field("POWER_SUPPLY_TYPE=")? != "Battery" { return None; }
    supply_state(field("POWER_SUPPLY_CAPACITY=")?, field("POWER_SUPPLY_STATUS=")?)
}
#[test]
fn supply_event_strict() {
    let raw = "POWER_SUPPLY_TYPE=Battery\nPOWER_SUPPLY_CAPACITY=40\nPOWER_SUPPLY_STATUS=Charging\n";
    assert_eq!(supply_event(raw).as_deref(),Some("40\ttrue"));
    for bad in [raw.repeat(2), raw.replace("40","101"),raw.replace("Charging","Unknown"),raw.replace("Battery","USB")] {
        assert_eq!(supply_event(&bad),None);
    }
}
fn supply_at(root: &Path) -> Option<String> {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
    fn node(dir: &Path, name: &str) -> Option<String> {
        let mut value = String::new();
        fs::OpenOptions::new().read(true)
            .custom_flags(speedbackup_native_rs::O_NOFOLLOW_NATIVE | speedbackup_native_rs::O_NONBLOCK)
            .open(dir.join(name)).ok()?.take(64).read_to_string(&mut value).ok()?;
        (value.len() < 64).then_some(value)
    }
    let state = |dir: &Path| supply_state(&node(dir, "capacity")?, &node(dir, "status")?);
    // Some vendor supplies only expose the fields together in uevent.
    let event = |dir: &Path| {
        let mut value = String::new();
        fs::OpenOptions::new().read(true)
            .custom_flags(speedbackup_native_rs::O_NOFOLLOW_NATIVE | speedbackup_native_rs::O_NONBLOCK)
            .open(dir.join("uevent")).ok()?.take(4096).read_to_string(&mut value).ok()?;
        if value.len() >= 4096 { return None; }
        supply_event(&value)
    };
    let battery = root.join("battery");
    if battery.try_exists().ok()? {
        return state(&battery).or_else(|| event(&battery));
    }
    // An ambiguous multi-pack device needs Android's aggregate reading.
    let mut candidate = None;
    for entry in fs::read_dir(root).ok()? {
        let dir = entry.ok()?.path();
        if node(&dir, "type")?.trim() != "Battery" { continue; }
        if candidate.is_some() || node(&dir, "scope").is_some_and(|v| v.trim() == "Device") {
            return None;
        }
        candidate = Some(dir);
    }
    let dir = candidate?;
    state(&dir).or_else(|| event(&dir))
}
fn supply() -> Option<String> {
    supply_at(Path::new("/sys/class/power_supply"))
}
#[test]
fn supply_alternate_and_ambiguous() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("supplies-{}",std::process::id()));
    fs::create_dir(&root)?;
    for name in ["BAT0", "BAT1"] {
        let dir = root.join(name);
        fs::create_dir(&dir)?;
        fs::write(dir.join("type"), "Battery")?;
        fs::write(dir.join("capacity"), "37")?;
        fs::write(dir.join("status"), "Charging")?;
        assert_eq!(supply_at(&root).as_deref(), (name == "BAT0").then_some("37\ttrue"));
    }
    fs::remove_dir_all(root)
}
#[test]
fn supply_fallback(){
    assert_eq!(supply_state("55\n","Charging\n").as_deref(),Some("55\ttrue"));
    assert_eq!(supply_state("100","Full").as_deref(),Some("100\ttrue"));
    assert_eq!(supply_state("0","Discharging").as_deref(),Some("0\tfalse"));
    for (cap,status) in [("101","Full"),("-1","Charging"),("","Full"),("20","Unknown"),("30","Not charging")]{
        assert!(supply_state(cap,status).is_none());
    }
}
fn battery(socket:&str)->Result<String,i32>{
    supply().map(Ok).unwrap_or_else(||daemon_battery(socket))
}
fn daemon_battery(socket: &str) -> Result<String, i32> {
    let reply = Client { socket }
        .args("hiddenapi", "backupBatteryState", &[])
        .map_err(|_| SKIP)?;
    if reply.code != 0 {
        return Err(SKIP);
    }
    String::from_utf8(reply.body).map_err(|_| SKIP)
}
pub(super) fn android(bin: &str, args: &[&str]) -> io::Result<Vec<u8>> {
    let mut cmd = Command::new(bin);
    cmd.args(args);
    parent_guard(&mut cmd);
    let (rc, data, complete, _) =
        crate::pm_process::capture_both(&mut cmd, Duration::from_secs(10))?;
    if rc != 0 || !complete {
        return Err(io::Error::other("schedule command failed"));
    }
    Ok(data)
}
fn sleeping(dump: &[u8]) -> bool {
    String::from_utf8_lossy(dump)
        .split_whitespace()
        .any(|v| matches!(v, "mWakefulness=Asleep" | "mWakefulness=Dozing"))
}
// Only prepare-run emits this code on exit 75. Success still returns just the four bits.
fn skip(code: &str) -> i32 {
    println!("{code}");
    SKIP
}
fn run(root: &Path, args: &[String]) -> Result<String, i32> {
    let [id, user, socket, location, protocol, url, conf] = args else {
        return Err(2);
    };
    let plan = rule(root, id)?;
    if &plan.owner != user {
        return Err(INVALID);
    }
    plan.check_power(&battery(socket).map_err(|_| skip("battery"))?)
        .map_err(|e| skip(&e))?;
    let enabled = matches!(protocol.as_str(), "smb" | "webdav") && !url.is_empty();
    if enabled || location == "remote" {
        if !enabled {
            return Err(skip("remote_missing"));
        }
        let (host, _) =
            remote_control::endpoint(protocol, url).map_err(|_| skip("invalid_address"))?;
        if !remote_link::key(&host).is_some_and(|(iface, _, _)| remote_link::lan(&iface)) {
            return Err(skip("lan"));
        }
        let health = crate::session_config::inputs().text_speedbackup_remote_health_dir().unwrap_or_default();
        let result = if health.is_empty() {
            // Standalone admission without a controller.
            remote_probe::probe(Path::new(conf), None)
        } else {
            let checked = remote_health::scheduled_probe(Path::new(conf), Path::new(&health), 60);
            log::log!(crate::sblog::optional(checked.is_ok()), "SCHEDULE_REMOTE source=monitor ready={}", checked.is_ok());
            checked
        };
        result.map_err(|e| {
            if e.len() <= 48 && e.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
                skip(&format!("probe:{e}"))
            } else {
                skip("probe")
            }
        })?;
    }
    // scheduleActivity checks isInteractive before the telephony/audio branches.
    let asleep = super::socket_activity(socket).map(|v|v != Some("亮屏使用中"))
        .unwrap_or_else(||android("/system/bin/dumpsys", &["power"]).is_ok_and(|v| sleeping(&v)));
    let dir = root.join(id);
    let lock = schedule_lock(root).map_err(|_| INVALID)?;
    if plan != rule(root, id)? {
        return Err(CANCEL);
    }
    if !dir
        .join("appList.json")
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() > 0)
    {
        return Err(INVALID);
    }
    if asleep {
        publish_bytes_guarded(
            b"",
            &dir.join("restore-sleep"),
            Some(0o600),
            false,
            &mut || Ok(()),
        )
        .map_err(|_| 1)?;
    }
    drop(lock);
    android("/system/bin/input", &["keyevent", "KEYCODE_WAKEUP"]).map_err(|_| 1)?;
    Ok(plan.extras)
}
pub(super) fn command(args: &[String]) -> i32 {
    let root = PathBuf::from(speedbackup_native_rs::host_path!("/.speedbackup/schedule"));
    let result = match args {
        [op, id] if op == "owner" => rule(&root, id).map(|r| r.owner),
        [op, rest @ ..] if op == "prepare-run" => run(&root, rest),
        _ => Err(2),
    };
    match result {
        Ok(value) => {
            println!("{value}");
            0
        }
        Err(rc) => rc,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_battery_boundary() -> io::Result<()> {
        let plan = Rule::parse("03:00 1 30 0101 10 0").ok_or(io::ErrorKind::InvalidData)?;
        assert_eq!(plan.check_power("30\ttrue"), Err("low:30:30".into()));
        assert_eq!(plan.check_power("17\tfalse"), Err("both:17:30".into()));
        assert_eq!(plan.check_power("31\tfalse"), Err("charging".into()));
        let any = Rule::parse("19:10 0 30 0111 0").ok_or(io::ErrorKind::InvalidData)?;
        assert_eq!(any.check_power("17\tfalse"), Err("low:17:30".into()));
        assert!(any.check_power("31\tfalse").is_ok());
        assert!(!plan.check_power("31\tfalse").is_ok());
        assert!(plan.check_power("31\ttrue\n").is_ok());
        assert!(!plan.check_power("101\ttrue").is_ok());
        assert!(!plan.check_power("31\tunknown").is_ok());
        assert!(Rule::parse("03:00 1 30 001 10 0").is_none());
        assert!(Rule::parse("03:00 1 30 0000 -1 0").is_none());
        assert!(sleeping(b"  mWakefulness=Dozing\n"));
        assert!(!sleeping(b"  mWakefulness=Awake\n"));
        Ok(())
    }
    #[test]
    fn only_selected_generation_runs() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("schedule-picker-{}", std::process::id()));
        let id = "01234567-89ab-cdef-0123-456789abcdef";
        fs::create_dir(&dir)?;
        fs::create_dir(dir.join(id))?;
        assert_eq!(rule(&dir, id), Err(CANCEL));
        fs::write(dir.join("current"), id)?;
        fs::write(dir.join(id).join("rule"), "03:00 0 30 0111 0\n")?;
        assert!(
            rule(&dir, id).is_ok_and(|r| r.extras == "0111" && r.check_power("31\tfalse").is_ok())
        );
        assert_eq!(rule(&dir, "../"), Err(INVALID));
        fs::remove_file(dir.join(id).join("rule"))?;
        fs::remove_dir(dir.join(id))?;
        fs::remove_file(dir.join("current"))?;
        fs::remove_dir(dir)
    }
}
