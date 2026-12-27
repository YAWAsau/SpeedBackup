//! Selection preparation is read-only except for guarded list reconciliation.
//! Only the explicit save endpoint returns the execution receipt (20).
use super::*;

pub(super) fn flow() -> String {
    crate::session_config::inputs().text_speedbackup_selection_flow()
        .ok()
        .filter(|v| matches!(v.as_str(), "backup" | "restore" | "remote" | "media"))
        .unwrap_or_default()
}

pub(super) fn local_cancel_ack(flow: &str) -> bool {
    matches!(flow, "backup" | "restore" | "media")
        && crate::session_config::inputs().text_speedbackup_local_cancel_ack().as_deref() == Ok("1")
}

fn parse_rows(text: &str, kind: &str) -> io::Result<Vec<Row>> {
    if kind == "apps" {
        rows(text)
    } else {
        selection_rows(text, kind)
    }
}

#[cfg(test)]
fn merge(old: &str, fresh: &str, kind: &str) -> io::Result<String> {
    merge_format(old, fresh, kind, is_json_list(old) || is_json_list(fresh))
}

fn merge_format(old: &str, fresh: &str, kind: &str, as_json: bool) -> io::Result<String> {
    let previous = parse_rows(old, kind)?;
    let current = parse_rows(fresh, kind)?;
    fn key_of<'a>(r: &'a Row, kind: &str) -> &'a str {
        if kind == "apps" {
            &r.pkg
        } else {
            &r.label
        }
    }
    let key = |r| key_of(r, kind);
    let live: BTreeMap<_, _> = current.iter().map(|r| (key(r), r)).collect();
    let prior: BTreeSet<_> = previous.iter().map(&key).collect();
    if as_json {
        let mut merged = Vec::with_capacity(current.len());
        for old_row in &previous {
            if let Some(new_row) = live.get(key(old_row)) {
                merged.push(Row {
                    line: merged.len(),
                    pkg: if kind == "apps" {
                        old_row.pkg.clone()
                    } else {
                        format!("row-{}", merged.len())
                    },
                    label: if kind == "apps" {
                        new_row.label.clone()
                    } else {
                        old_row.label.clone()
                    },
                    enabled: old_row.enabled,
                    data_only: old_row.data_only,
                    prefix: 0,
                    marker: 0,
                    apk_start: 0,
                });
            }
        }
        for row in &current {
            if !prior.contains(key(row)) {
                merged.push(Row {
                    line: merged.len(),
                    pkg: if kind == "apps" {
                        row.pkg.clone()
                    } else {
                        format!("row-{}", merged.len())
                    },
                    label: row.label.clone(),
                    enabled: row.enabled,
                    data_only: row.data_only,
                    prefix: 0,
                    marker: 0,
                    apk_start: 0,
                });
            }
        }
        return serialize_json_rows(&merged, kind);
    }
    let indexed: BTreeMap<_, _> = previous.iter().map(|r| (r.line, r)).collect();
    let mut output = String::new();
    // Retain exact surviving rows, disabled markers, inline notes and prose.
    for (i, line) in old.split_inclusive('\n').enumerate() {
        match indexed.get(&i) {
            None if kind == "remote"
                && line
                    .trim_start()
                    .trim_start_matches(['#', '＃'])
                    .trim_start_matches(['!', '！'])
                    .split(" #")
                    .next()
                    .unwrap_or("")
                    .trim()
                    == RETIRED_REMOTE_PAIRING_ROW => {}
            None => output.push_str(line),
            Some(old) => {
                if let Some(new) = live.get(key(old)) {
                    if kind == "apps" && old.label != new.label {
                        output.push_str(&line.replacen(&old.label, &new.label, 1));
                    } else {
                        output.push_str(line);
                    }
                }
            }
        }
    }
    if !output.is_empty() && !output.ends_with('\n') {
        output.push('\n');
    }
    let lines: Vec<_> = fresh.split_inclusive('\n').collect();
    for row in &current {
        if !prior.contains(key(row)) {
            output.push_str(lines[row.line]);
            if !output.ends_with('\n') {
                output.push('\n');
            }
        }
    }
    parse_rows(&output, kind)?;
    Ok(output)
}

pub(crate) fn sync(args: &[String]) -> io::Result<()> {
    let [_, target, source, kind] = args else { return Err(err("sync LIST FRESH KIND")); };
    sync_files(Path::new(target), Path::new(source), kind)
}
pub(crate) fn sync_files(target: &Path, source: &Path, kind: &str) -> io::Result<()> {
    if !matches!(kind, "remote" | "media" | "apps") {
        return Err(err("sync LIST FRESH KIND"));
    }
    let fresh = read(source)?.0;
    if !target.is_absolute() {
        return Err(err("absolute list required"));
    }
    let as_json = target.extension().and_then(|e| e.to_str()) == Some("json");
    let _lock = editor_lock()?;
    match Session::new_kind(target, Some(kind)) {
        Ok(state) => state.save_text(&merge_format(
            &state.original,
            &fresh,
            kind,
            as_json || is_json_list(&state.original),
        )?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let payload = if as_json {
                let legacy = target.with_extension("txt");
                if legacy.try_exists()? {
                    let (old_txt, _) = read(&legacy)?;
                    merge_format(&old_txt, &fresh, kind, true)?
                } else {
                    serialize_json_rows(&parse_rows(&fresh, kind)?, kind)?
                }
            } else {
                parse_rows(&fresh, kind)?;
                fresh
            };
            super::super::publish_file::publish_bytes_guarded(
                payload.as_bytes(),
                target,
                Some(0o644),
                super::super::publish_file::auto_preserve(target)?,
                &mut || match fs::symlink_metadata(target) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                    _ => Err(err("list appeared during synchronization")),
                },
            )
            .map(|_| ())
        }
        Err(e) => Err(e),
    }
}

pub(crate) fn remote_app_lines(path: &Path) -> io::Result<String> {
    let (raw, _) = read(path)?;
    Ok(export_lines(&parse_rows(&raw, "remote")?, "remote", false))
}
pub(crate) fn backup_app_lines(path: &Path) -> io::Result<String> {
    let (raw, _) = read(path)?;
    Ok(export_lines(&parse_rows(&raw, "apps")?, "apps", false))
}
pub(crate) fn backup_media_lines(path: &Path) -> io::Result<String> {
    let (raw, _) = read(path)?;
    Ok(export_lines(&parse_rows(&raw, "media")?, "media", false))
}
pub(crate) fn restore_media_lines(path: &Path) -> io::Result<String> {
    let (raw, _) = read(path)?;
    Ok(export_lines(&parse_rows(&raw, "media")?, "media", true))
}

pub(super) fn export_list_lines(args: &[String]) -> io::Result<()> {
    if args.len() < 3 {
        return Err(err("missing list arguments"));
    }
    let path = Path::new(&args[1]);
    let kind = args[2].as_str();
    if !matches!(kind, "apps" | "remote" | "media" | "remote-delete") {
        return Err(err("export-lines kind invalid"));
    }
    let active_only = args.get(3).is_some_and(|v| v == "--active-only");
    let (raw, _) = read(path)?;
    let parsed = parse_rows(&raw, kind)?;
    print!("{}", export_lines(&parsed, kind, active_only));
    Ok(())
}

pub(super) fn export_list_indices(args: &[String]) -> io::Result<()> {
    if args.len() < 3 {
        return Err(err("missing list arguments"));
    }
    let path = Path::new(&args[1]);
    let kind = args[2].as_str();
    let (raw, _) = read(path)?;
    let parsed = parse_rows(&raw, kind)?;
    let mut out = String::new();
    for (idx, row) in parsed.iter().enumerate() {
        if row.enabled {
            out.push_str(&format!("{} ", idx + 1));
        }
    }
    println!("{out}");
    Ok(())
}

pub(super) fn from_tsv(args: &[String]) -> io::Result<()> {
    if args.len() < 4 {
        return Err(err("missing list arguments"));
    }
    let src = Path::new(&args[1]);
    let dst = Path::new(&args[2]);
    let kind = args[3].as_str();
    if kind != "remote-delete" {
        return Err(err("from-tsv supports remote-delete only"));
    }
    remote_delete_rows(src, dst)
}
pub(super) fn remote_delete_rows(src: &Path, dst: &Path) -> io::Result<()> {
    let kind = "remote-delete";
    let (raw, _) = read(src)?;
    let mut rows = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let name = line.split('\t').next().unwrap_or("");
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err(err("刪除清單來源格式無效"));
        }
        rows.push(Row {
            line: idx,
            pkg: format!("row-{idx}"),
            label: format!("{}. {}", idx + 1, name),
            enabled: false,
            data_only: false,
            prefix: 0,
            marker: 0,
            apk_start: 0,
        });
    }
    let json = serialize_json_rows(&rows, kind)?;
    super::super::publish_file::publish_bytes_guarded(
        json.as_bytes(),
        dst,
        Some(0o600),
        false,
        &mut || Ok(()),
    )?;
    Ok(())
}

pub(super) fn convert_to_json(args: &[String]) -> io::Result<()> {
    if args.len() < 4 {
        return Err(err("missing list arguments"));
    }
    let src = Path::new(&args[1]);
    let dst = Path::new(&args[2]);
    let kind = args[3].as_str();
    if !matches!(kind, "apps" | "remote" | "media" | "remote-delete") {
        return Err(err("convert-json kind invalid"));
    }
    let (raw, _) = read(src)?;
    let parsed = parse_rows(&raw, kind)?;
    let json = serialize_json_rows(&parsed, kind)?;
    let preserve = super::super::publish_file::auto_preserve(dst)?;
    super::super::publish_file::publish_bytes_guarded(
        json.as_bytes(),
        dst,
        Some(0o644),
        preserve,
        &mut || Ok(()),
    )?;
    Ok(())
}

pub(super) fn prune_list(args: &[String]) -> io::Result<()> {
    if args.len() < 4 {
        return Err(err("missing list arguments"));
    }
    let list_path = Path::new(&args[1]);
    let drop_path = Path::new(&args[2]);
    let kind = args[3].as_str();
    if !matches!(kind, "apps" | "remote" | "media") {
        return Err(err("prune kind invalid"));
    }
    let (drop_raw, _) = read(drop_path)?;
    let drops: BTreeSet<&str> = drop_raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    prune_keys(list_path, kind, &drops)
}

pub(crate) fn prune_keys(list_path: &Path, kind: &str, drops: &BTreeSet<&str>) -> io::Result<()> {
    if drops.is_empty() {
        return Ok(());
    }
    let _lock = editor_lock()?;
    let state = Session::new_kind(list_path, if kind == "apps" { None } else { Some(kind) })?;
    let kept: Vec<Row> = state
        .rows
        .iter()
        .filter(|r| {
            let key = if kind == "apps" {
                r.pkg.as_str()
            } else {
                r.label.as_str()
            };
            !drops.contains(key)
        })
        .enumerate()
        .map(|(idx, r)| Row {
            line: idx,
            pkg: if kind == "apps" {
                r.pkg.clone()
            } else {
                format!("row-{idx}")
            },
            label: r.label.clone(),
            enabled: r.enabled,
            data_only: r.data_only,
            prefix: 0,
            marker: 0,
            apk_start: 0,
        })
        .collect();
    let output = if is_json_list(&state.original)
        || list_path.extension().and_then(|e| e.to_str()) == Some("json")
    {
        serialize_json_rows(&kept, kind)?
    } else {
        export_lines(&kept, kind, false)
    };
    state.save_text(&output)
}

// Project the explicit remote receipt onto downloaded local lists. Old payloads
// may coexist in the destination; they must never become implicit selections.
pub(super) fn project(args: &[String]) -> io::Result<()> {
    if args.len() != 3 {
        return Err(err("project REMOTE_LIST LOCAL_ROOT"));
    }
    let plan = project_download(Path::new(&args[1]), Path::new(&args[2]))?;
    if args[0] == "--project-plan" {
        println!(
            "{} {} {} {}",
            plan.apps,
            plan.media,
            u8::from(plan.messages),
            u8::from(plan.calls)
        );
    }
    Ok(())
}

pub(crate) struct DownloadPlan {
    pub wifi: bool,
    pub apps: bool,
    pub media: bool,
    pub messages: bool,
    pub calls: bool,
}

pub(crate) fn project_download(source: &Path, root: &Path) -> io::Result<DownloadPlan> {
    let _lock = editor_lock()?;
    let remote = Session::new_kind(source, Some("remote"))?;
    let apk_modes: BTreeMap<_, _> = remote
        .rows
        .iter()
        .filter(|r| r.enabled)
        .map(|r| (r.label.as_str(), r.data_only))
        .collect();
    let selected: BTreeSet<_> = remote
        .rows
        .iter()
        .filter(|r| r.enabled)
        .map(|r| r.label.as_str())
        .collect();
    let media_all = selected.contains("Media")
        && !selected
            .iter()
            .any(|n| remote_item_kind(n) == RemoteItemKind::MediaArchive);
    // The new remote catalog always lists exact media payloads. A legacy all marker
    // cannot prove which files in an existing download directory came from this run.
    if media_all {
        return Err(err("請重新同步遠端清單並選擇具體媒體項目"));
    }
    if !root.is_absolute() || !fs::symlink_metadata(root)?.is_dir() {
        return Err(err("download destination"));
    }
    let mut plans = Vec::new();
    for (json_name, txt_name, kind) in [
        ("appList.json", "appList.txt", "apps"),
        ("mediaList.json", "mediaList.txt", "media"),
    ] {
        let path = if root.join(json_name).exists() {
            root.join(json_name)
        } else {
            root.join(txt_name)
        };
        if !path.exists() {
            continue;
        }
        let state = Session::new_kind(&path, Some(kind))?;
        let body = state
            .rows
            .iter()
            .map(|r| {
                format!(
                    "{}\t{}\t{}",
                    r.pkg,
                    usize::from(
                        selected.contains(r.label.as_str()) || (kind == "media" && media_all)
                    ),
                    usize::from(
                        kind == "apps"
                            && apk_modes
                                .get(r.label.as_str())
                                .copied()
                                .unwrap_or(r.data_only)
                    )
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let output = edit(
            &state.original,
            &state.rows,
            &body,
            state.selection_kind.as_deref(),
        )?;
        plans.push((state, output));
    }
    // Validate every selected app against the downloaded list before writing.
    let available: BTreeSet<_> = plans
        .iter()
        .flat_map(|(s, _)| s.rows.iter().map(|r| r.label.as_str()))
        .collect();
    for name in &selected {
        if matches!(
            remote_item_kind(name),
            RemoteItemKind::App | RemoteItemKind::MediaArchive
        ) && !available.contains(name)
        {
            return Err(err("selected download missing from local lists"));
        }
    }
    if selected.contains("Media")
        && !plans
            .iter()
            .any(|(s, _)| s.selection_kind.as_deref() == Some("media") && !s.rows.is_empty())
    {
        return Err(err("selected Media has no downloaded items"));
    }
    remote.unchanged()?;
    for (state, _) in &plans {
        state.unchanged()?;
    }
    for (state, output) in plans {
        state.save_text(&output)?;
    }
    let includes = |kind| selected.iter().any(|name| remote_item_kind(name) == kind);
    Ok(DownloadPlan {
        wifi: includes(RemoteItemKind::Wifi),
        apps: includes(RemoteItemKind::App),
        media: includes(RemoteItemKind::MediaArchive),
        messages: includes(RemoteItemKind::Messages),
        calls: includes(RemoteItemKind::Calls),
    })
}

pub(super) fn emit_selected(path: &Path) -> io::Result<()> {
    let _lock = editor_lock()?;
    let state = Session::new_kind(path, Some("remote"))?;
    let selected: Vec<_> = state
        .rows
        .iter()
        .filter(|r| r.enabled)
        .map(|r| r.label.as_str())
        .collect();
    if selected.is_empty() {
        return Err(err("empty selection"));
    }
    state.unchanged()?;
    for name in selected {
        println!("{name}");
    }
    Ok(())
}

fn picker_choices(body: &str, layout: &str) -> io::Result<(String, [u8; 4])> {
    let mut choices = [b'-'; 4];
    let mut app_lines = Vec::new();
    for line in body.lines() {
        let mut fields = line.split('\t');
        let index = match fields.next() {
            Some("@picker:calls") => 0,
            Some("@picker:messages") => 1,
            Some("@picker:media") => 2,
            Some("@picker:wifi") => 3,
            _ => {
                app_lines.push(line);
                continue;
            }
        };
        if !matches!(layout.as_bytes().get(index), Some(b'0' | b'1')) || choices[index] != b'-' {
            return Err(err("無效的備份或恢復選項"));
        }
        choices[index] = match (fields.next(), fields.next(), fields.next()) {
            (Some("0"), Some("0"), None) => b'0',
            (Some("1"), Some("0"), None) => b'1',
            _ => return Err(err("無效的選取狀態")),
        };
    }
    for (index, present) in layout.bytes().enumerate() {
        if present != b'-' && choices.get(index).copied().unwrap_or(b'-') == b'-' {
            return Err(err("清單選項不完整"));
        }
    }
    Ok((app_lines.join("\n"), choices))
}

// Receipt comes from the exact edited snapshot, never a reread after HTTP save.
impl Session {
    fn blocked(&self, pkg: &str) -> bool {
        self.picker_facts
            .get(pkg)
            .is_some_and(|(_, reason)| !reason.is_empty())
    }
}
pub(super) fn save_confirmed(session: &Session, body: &str) -> io::Result<()> {
    if flow().is_empty() {
        return session.save(body);
    }
    let layout = crate::session_config::options().opt_speedbackup_picker_extras().to_owned();
    let (app_body, choices) = picker_choices(body, &layout)?;
    let (app_body, manual, doc) = rescue_media::split(&app_body, &flow())?;
    let body = app_body.as_str();
    let mut complete = body.to_owned();
    if let Some(allowed) = &session.ssaid_packages {
        if body
            .lines()
            .any(|line| !allowed.contains(line.split('\t').next().unwrap_or("")))
        {
            return Err(err("所選項目沒有 SSAID 備份"));
        }
        for row in session.rows.iter().filter(|r| !allowed.contains(&r.pkg)) {
            complete.push_str(&format!(
                "\n{}\t{}\t{}",
                row.pkg,
                u8::from(row.enabled),
                u8::from(row.data_only)
            ));
        }
    }
    // Keep temporary exclusions out of the user's editable document. Validate
    // the complete submitted key set before constructing either projection.
    let masked = !session.picker_facts.is_empty();
    let output = edit_with_locks(
        &session.original,
        &session.rows,
        &complete,
        session.selection_kind.as_deref(),
        |pkg| masked && session.blocked(pkg),
    )?;
    let mut selected = if let Some(k) = session.selection_kind.as_deref() {
        selection_rows(&output, k)?
    } else {
        rows(&output)?
    };
    if let Some(allowed) = &session.ssaid_packages {
        selected.retain(|r| allowed.contains(&r.pkg));
    }
    if masked {
        selected.retain(|r| !session.blocked(&r.pkg));
    }
    let missing = missing_restore_labels(session)?;
    if selected
        .iter()
        .any(|r| r.enabled && missing.contains(&r.label))
    {
        return Err(err("缺少清冊，請重新選擇還原項目"));
    }
    if flow() == "media" && !rescue_media::offers("media").is_empty() {
        let mut checked = selected
            .iter()
            .filter(|r| r.enabled)
            .map(|r| r.label.clone())
            .collect::<Vec<_>>();
        checked.sort();
        let mut expected = manual.clone();
        expected.sort();
        if checked != expected {
            return Err(err("請先選擇恢復路徑"));
        }
    }
    if manual.is_empty() && !choices.contains(&b'1') && !selected.iter().any(|r| r.enabled) {
        return Err(err("請至少選擇一個項目"));
    }
    let root = PathBuf::from(
        crate::session_config::inputs().os_speedbackup_selection_report()
            .ok_or_else(|| err("selection report missing"))?,
    );
    let meta = fs::symlink_metadata(&root)?;
    if !root.is_absolute()
        || !meta.is_dir()
        || meta.uid() != 0
        || meta.mode() & 0o777 != 0o700
        || !speedbackup_native_rs::host_identity(&root)?
    {
        return Err(err("selection report identity"));
    }
    let receipt: std::borrow::Cow<'_, str> = if session.ssaid_packages.is_some() {
        selected
            .iter()
            .filter(|r| r.enabled)
            .map(|r| {
                format!(
                    "{}{} {}\n",
                    if r.data_only { "!" } else { "" },
                    r.label,
                    r.pkg
                )
            })
            .collect::<String>()
            .into()
    } else if session.selection_kind.as_deref() == Some("remote") {
        selected
            .iter()
            .filter(|r| r.enabled)
            .map(|r| format!("{}{}\n", if r.data_only { "!" } else { "" }, r.label))
            .collect::<String>()
            .into()
    } else if masked || is_json_list(&output) {
        export_lines(
            &selected,
            session.selection_kind.as_deref().unwrap_or("apps"),
            false,
        )
        .into()
    } else {
        output.as_str().into()
    };
    if masked {
        fs::write(root.join("picker-filtered"), b"1")?;
    }
    let target = root.join("approved");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(speedbackup_native_rs::O_NOFOLLOW_NATIVE)
        .open(&target)?;
    let mut own_recovery = false;
    let result = (|| {
        file.write_all(receipt.as_bytes())?;
        if !manual.is_empty() {
            if flow() == "remote" {
                if !receipt.is_empty() && !receipt.ends_with('\n') {
                    file.write_all(b"\n")?
                }
                for name in &manual {
                    writeln!(file, "{name}")?;
                }
            }
            let sidecar = fs::File::create_new(root.join("rescue-approved"))?;
            own_recovery = true;
            serde_json::to_writer(sidecar, &doc)?;
            if flow() == "media" {
                session.unchanged()?;
                return file.sync_all();
            }
        }
        file.sync_all()?;
        let extras = root.join("extras");
        let previous = if choices != [b'-'; 4] {
            let prior = match super::open(&extras) {
                Ok(mut f) => {
                    let mut data = Vec::new();
                    std::io::Read::read_to_end(&mut f, &mut data)?;
                    Some(data)
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            };
            crate::speedscan::publish_file::publish_bytes_guarded(
                &choices,
                &extras,
                Some(0o600),
                false,
                &mut || Ok(()),
            )?;
            Some(prior)
        } else {
            None
        };
        if let Err(e) = session.save_text(&output) {
            match previous {
                Some(Some(data)) => {
                    crate::speedscan::publish_file::publish_bytes_guarded(
                        &data,
                        &extras,
                        Some(0o600),
                        false,
                        &mut || Ok(()),
                    )?;
                }
                Some(None) => fs::remove_file(extras)?,
                None => {}
            }
            return Err(e);
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&target);
        if own_recovery {
            let _ = fs::remove_file(root.join("rescue-approved"));
        }
    }
    result
}

fn default_roles(inventory: &str) -> BTreeMap<String, Vec<&'static str>> {
    let mut installed = BTreeSet::new();
    let mut roles = BTreeMap::<String, Vec<&'static str>>::new();
    for line in inventory.lines() {
        let f = line.split('\t').collect::<Vec<_>>();
        if f.len() == 3 && f[0] == "#META" && f[1] == "installed" {
            installed.insert(f[2]);
        }
        if f.len() == 5 && f[0] == "#META" && package(f[2]) {
            let label = match f[1] {
                "defaultHome" => "預設桌面",
                "defaultIme" => "預設輸入法",
                _ => continue,
            };
            let labels = roles.entry(f[2].into()).or_default();
            if !labels.contains(&label) {
                labels.push(label);
            }
        }
    }
    roles.retain(|pkg, _| installed.contains(pkg.as_str()));
    roles
}

// One serializer owns every row variant; optional metadata remains optional.
struct SelectionViewRow<'a> {
    pkg: std::borrow::Cow<'a, str>,
    label: &'a str,
    selected: bool,
    apk: bool,
    display_package: &'a str,
    apk_supported: bool,
    installed_at: u64,
    blocked: &'static str,
    missing_metadata: bool,
    badge: Option<String>,
    removed: Option<bool>,
    apk_bytes: Option<u64>,
    data_bytes: Option<u64>,
}
impl<'a> SelectionViewRow<'a> {
    fn mark_missing(&mut self, missing: bool) {
        if missing {
            self.selected = false;
            self.apk = false;
            self.apk_supported = false;
            self.missing_metadata = true;
            self.badge = Some("缺少清冊".into());
        }
    }
    fn new(row: &'a Row, display_package: &'a str, kind: Option<&str>) -> Self {
        Self {
            pkg: std::borrow::Cow::Borrowed(&row.pkg),
            label: &row.label,
            installed_at: 0,
            blocked: "",
            selected: row.enabled,
            apk: row.data_only,
            display_package,
            apk_supported: kind == Some("remote") && remote_apk_supported(&row.label),
            missing_metadata: false,
            badge: None,
            removed: None,
            apk_bytes: None,
            data_bytes: None,
        }
    }
}
impl serde::Serialize for SelectionViewRow<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let archive_name = self
            .display_package
            .strip_prefix("@manage:media:")
            .unwrap_or(self.label);
        let archive_stem = super::super::restore_item::archive_stem(archive_name);
        let mut row = serializer.serialize_struct(
            "SelectionViewRow",
            6 + usize::from(self.installed_at > 0)
                + usize::from(!self.blocked.is_empty())
                + usize::from(self.missing_metadata)
                + usize::from(archive_stem.is_some())
                + usize::from(self.badge.is_some())
                + usize::from(self.removed.is_some())
                + usize::from(self.apk_bytes.is_some())
                + usize::from(self.data_bytes.is_some()),
        )?;
        if let Some(stem) = archive_stem {
            row.serialize_field("archiveStem", stem)?;
        }
        if self.installed_at > 0 {
            row.serialize_field("installedAt", &self.installed_at)?;
        }
        if !self.blocked.is_empty() {
            row.serialize_field("blocked", &self.blocked)?;
        }
        row.serialize_field("pkg", &self.pkg)?;
        row.serialize_field("label", self.label)?;
        row.serialize_field("selected", &self.selected)?;
        row.serialize_field("apk", &self.apk)?;
        row.serialize_field("displayPackage", &self.display_package)?;
        row.serialize_field("apkSupported", &self.apk_supported)?;
        if self.missing_metadata {
            row.serialize_field("missingMetadata", &true)?;
        }
        if let Some(v) = &self.badge {
            row.serialize_field("badge", v)?;
        }
        if let Some(v) = self.removed {
            row.serialize_field("removed", &v)?;
        }
        if let Some(v) = self.apk_bytes {
            row.serialize_field("apkBytes", &v)?;
        }
        if let Some(v) = self.data_bytes {
            row.serialize_field("dataBytes", &v)?;
        }
        row.end()
    }
}
fn serialize_rows(rows: &[SelectionViewRow<'_>]) -> io::Result<String> {
    serde_json::to_string(rows).map_err(io::Error::other)
}

use crate::speedscan::picker_scan;

fn package_bytes(
    pkg: &str,
    user: &str,
    cancel: &std::sync::atomic::AtomicBool,
    costs: &mut [u64; 5],
    scans: &picker_scan::Readers,
) -> Option<u64> {
    let android = format!("/data/media/{user}/Android");
    let ce = format!("/data/user/{user}");
    let de = format!("/data/user_de/{user}");
    let mut total = None;
    for (&entry, cost) in crate::speedscan::APP_ENTRIES.iter().zip(costs) {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        let path = crate::speedscan::path_for_backup_entry(entry, &android, &ce, &de, pkg);
        let external = crate::speedscan::external_entry(entry);
        if let Some(bytes) = picker_scan::measure_with(Path::new(&path), external, cancel, scans) {
            *cost = bytes;
            total = Some(total.unwrap_or(0u64).saturating_add(bytes));
        }
    }
    total
}

fn index_apk_dirs() -> BTreeMap<String, PathBuf> {
    let mut map = BTreeMap::new();
    let Ok(rd) = fs::read_dir("/data/app") else {
        return map;
    };
    for e1 in rd.flatten() {
        let p1 = e1.path();
        let Ok(m1) = fs::symlink_metadata(&p1) else {
            continue;
        };
        if !m1.is_dir() || m1.file_type().is_symlink() {
            continue;
        }
        let n1 = e1.file_name().to_string_lossy().into_owned();
        if let Some((pkg, _)) = n1.split_once('-') {
            if package(pkg) {
                map.entry(pkg.to_owned()).or_insert(p1);
                continue;
            }
        }
        if let Ok(rd2) = fs::read_dir(&p1) {
            for e2 in rd2.flatten() {
                let p2 = e2.path();
                let Ok(m2) = fs::symlink_metadata(&p2) else {
                    continue;
                };
                if !m2.is_dir() || m2.file_type().is_symlink() {
                    continue;
                }
                let n2 = e2.file_name().to_string_lossy().into_owned();
                if let Some((pkg, _)) = n2.split_once('-') {
                    if package(pkg) {
                        map.entry(pkg.to_owned()).or_insert(p2);
                    }
                }
            }
        }
    }
    map
}

fn sum_apk_files(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let rd = fs::read_dir(dir).ok()?;
    let mut total = 0u64;
    let mut found = false;
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|ext| ext == "apk")
            && !e.file_name().as_bytes().starts_with(b".")
        {
            if let Ok(m) = fs::symlink_metadata(&p) {
                if m.is_file() {
                    total = total.saturating_add(m.len());
                    found = true;
                }
            }
        }
    }
    found.then_some(total)
}

fn custom_paths_from_config(cfg: &Path) -> Vec<PathBuf> {
    let Ok(text) = fs::read_to_string(cfg) else {
        return Vec::new();
    };
    let mut raw: Vec<String> = Vec::new();
    if cfg.extension().and_then(|s| s.to_str()) == Some("json") {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(cp) = v.get("settings").and_then(|s| s.get("Custom_path")) {
                if let Some(arr) = cp.as_array() {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            raw.push(s.to_owned());
                        }
                    }
                } else if let Some(s) = cp.as_str() {
                    raw.extend(s.lines().map(str::to_owned));
                }
            }
        }
    } else if let Some(pos) = text.find("Custom_path=\"") {
        let rest = &text[pos + "Custom_path=\"".len()..];
        if let Some(end) = rest.find('"') {
            raw.extend(rest[..end].lines().map(str::to_owned));
        }
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for line in raw {
        let trimmed = line.trim().trim_end_matches('/');
        if trimmed.is_empty() || trimmed.starts_with('#') || !trimmed.starts_with('/') {
            continue;
        }
        let p = PathBuf::from(trimmed);
        let resolved = fs::canonicalize(&p).unwrap_or(p);
        if seen.insert(resolved.clone()) {
            out.push(resolved);
        }
    }
    out
}

fn sum_named_files(dir: &Path, names: &[&str]) -> Option<u64> {
    let mut total = 0u64;
    let mut found = false;
    for name in names {
        if let Ok(m) = fs::symlink_metadata(dir.join(name)) {
            if m.is_file() {
                total = total.saturating_add(m.len());
                found = true;
            }
        }
    }
    found.then_some(total)
}

fn backup_picker_bytes(
    scans: &picker_scan::Readers,
    id: &str,
    user: &str,
    cfg: Option<&Path>,
    cancel: &std::sync::atomic::AtomicBool,
) -> Option<u64> {
    match id {
        "@picker:media" => {
            let paths = cfg.map(custom_paths_from_config).unwrap_or_default();
            let mut total = 0u64;
            for p in paths {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                crate::cpu_affinity::work_event();
                let lower = p
                    .to_str()
                    .and_then(crate::speedscan::backup_storage::lower)
                    .map(PathBuf::from)
                    .filter(|x| x.is_dir());
                if let Some(b) =
                    picker_scan::measure_with(lower.as_deref().unwrap_or(&p), true, cancel, scans)
                {
                    total = total.saturating_add(b);
                }
            }
            Some(total)
        }
        "@picker:messages" => {
            let de_base = PathBuf::from(format!(
                "/data/user_de/{user}/com.android.providers.telephony"
            ));
            let ce_base =
                PathBuf::from(format!("/data/user/{user}/com.android.providers.telephony"));
            let db_names = &["mmssms.db", "mmssms.db-wal", "mmssms.db-shm"];
            let mut total = 0u64;
            if let Some(b) = sum_named_files(&de_base.join("databases"), db_names)
                .or_else(|| sum_named_files(&ce_base.join("databases"), db_names))
            {
                total = total.saturating_add(b);
            }
            if let Some(b) = scans
                .preview(&de_base.join("app_parts"), false, cancel)
                .or_else(|| scans.preview(&ce_base.join("app_parts"), false, cancel))
            {
                total = total.saturating_add(b);
            }
            Some(total)
        }
        "@picker:calls" => {
            let de_db = PathBuf::from(format!(
                "/data/user_de/{user}/com.android.providers.contacts/databases"
            ));
            let ce_db = PathBuf::from(format!(
                "/data/user/{user}/com.android.providers.contacts/databases"
            ));
            let db_names = &["calllog.db", "calllog.db-wal", "calllog.db-shm"];
            let total = sum_named_files(&de_db, db_names)
                .or_else(|| sum_named_files(&ce_db, db_names))
                .unwrap_or(0);
            Some(total)
        }
        "@picker:wifi" => {
            let apex = Path::new("/data/misc/apexdata/com.android.wifi");
            let legacy = Path::new("/data/misc/wifi");
            let total =
                sum_named_files(apex, &["WifiConfigStore.xml", "WifiConfigStoreSoftAp.xml"])
                    .or_else(|| {
                        sum_named_files(legacy, &["WifiConfigStore.xml", "wpa_supplicant.conf"])
                    })
                    .unwrap_or(0);
            Some(total)
        }
        _ => None,
    }
}

fn restore_picker_bytes(id: &str, parent: &Path) -> Option<u64> {
    match id {
        "@picker:media" => {
            let dir = parent.join("Media");
            let Ok(rd) = fs::read_dir(&dir) else {
                return Some(0);
            };
            let mut total = 0u64;
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let lower = name.to_ascii_lowercase();
                if lower == "app_details.json" || lower.starts_with("medialist.") {
                    continue;
                }
                let Ok(m) = fs::symlink_metadata(e.path()) else {
                    continue;
                };
                if m.is_file()
                    && (lower.contains(".tar")
                        || lower.ends_with(".zst")
                        || lower.ends_with(".lz4")
                        || lower.ends_with(".gz")
                        || lower.ends_with(".xz"))
                {
                    total = total.saturating_add(m.len());
                }
            }
            Some(total)
        }
        "@picker:messages" | "@picker:calls" => {
            let kind = if id == "@picker:messages" {
                "messages"
            } else {
                "calls"
            };
            let dir = parent.join("communications");
            if let Ok(ptr) = fs::read_to_string(dir.join(format!("{kind}.current"))) {
                let gen = ptr.trim();
                if !gen.is_empty() && !gen.contains(['/', '\\']) && gen != "." && gen != ".." {
                    if let Ok(m) = fs::symlink_metadata(dir.join(gen)) {
                        if m.is_file() {
                            return Some(m.len());
                        }
                    }
                }
            }
            let Ok(rd) = fs::read_dir(&dir) else {
                return Some(0);
            };
            let mut total = 0u64;
            let prefix = format!("{kind}.");
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with(&prefix) && name.ends_with(".sbcomm") {
                    if let Ok(m) = fs::symlink_metadata(e.path()) {
                        if m.is_file() {
                            total = total.saturating_add(m.len());
                        }
                    }
                }
            }
            Some(total)
        }
        "@picker:wifi" => {
            let dir = parent.join("wifi");
            if let Ok(m) = fs::symlink_metadata(dir.join("wifi.json")) {
                if m.is_file() {
                    return Some(m.len());
                }
            }
            let Ok(rd) = fs::read_dir(&dir) else {
                return Some(0);
            };
            let mut total = 0u64;
            for e in rd.flatten() {
                if let Ok(m) = fs::symlink_metadata(e.path()) {
                    if m.is_file() {
                        total = total.saturating_add(m.len());
                    }
                }
            }
            Some(total)
        }
        _ => None,
    }
}

fn offered_pickers_from_layout(layout: &str) -> Vec<String> {
    let slots = [
        "@picker:calls",
        "@picker:messages",
        "@picker:media",
        "@picker:wifi",
    ];
    layout
        .bytes()
        .enumerate()
        .filter_map(|(i, b)| {
            if i < slots.len() && b != b'-' {
                Some(slots[i].to_owned())
            } else {
                None
            }
        })
        .collect()
}

pub(super) struct AsyncSizeScanner {
    scans: picker_scan::Shared,
    costs: std::sync::Arc<std::sync::Mutex<Vec<(String, [u64; 5])>>>,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    revision: std::sync::Arc<std::sync::atomic::AtomicU64>,
    entries: std::sync::Arc<std::sync::Mutex<BTreeMap<String, (Option<u64>, Option<u64>)>>>,
}
impl Drop for AsyncSizeScanner {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Release);
    }
}
impl AsyncSizeScanner {
    pub(super) fn start(
        session: Option<&Session>,
        kind: Option<&str>,
        shared_config: Option<&Path>,
        wake: std::sync::Arc<std::os::unix::net::UnixDatagram>,
    ) -> Option<Self> {
        if kind.is_some() {
            return None;
        }
        let sess = session?;
        let pickers = offered_pickers_from_layout(
            crate::session_config::options().opt_speedbackup_picker_extras(),
        );
        if sess.rows.is_empty() && pickers.is_empty() {
            return None;
        }
        let mode = flow();
        if mode != "backup" && mode != "restore" {
            return None;
        }
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let revision = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let entries = std::sync::Arc::new(std::sync::Mutex::new(BTreeMap::new()));
        let done_c = done.clone();
        let cancel_c = cancel.clone();
        let rev_c = revision.clone();
        let ent_c = entries.clone();
        let costs = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let scans = picker_scan::Shared::default();
        let scans_c = scans.clone();
        let costs_c = costs.clone();
        if mode == "restore" {
            let parent = sess.parent.clone();
            let mut items: Vec<(String, String)> =
                pickers.into_iter().map(|p| (p, String::new())).collect();
            items.extend(
                sess.rows
                    .iter()
                    .filter(|r| !sess.blocked(&r.pkg))
                    .map(|r| (r.pkg.clone(), r.label.clone())),
            );
            if std::thread::Builder::new()
                .name("sb-size-restore".into())
                .spawn(move || {
                    crate::cpu_affinity::worker(crate::cpu_affinity::Job::Guard);
                    for (pkg, label) in items {
                        if cancel_c.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                        crate::cpu_affinity::work_event();
                        if pkg.starts_with("@picker:") {
                            if let Some(b) = restore_picker_bytes(&pkg, &parent) {
                                if let Ok(mut g) = ent_c.lock() {
                                    g.insert(pkg, (None, Some(b)));
                                }
                                rev_c.fetch_add(1, std::sync::atomic::Ordering::Release);
                                let _ = wake.send(&[1]);
                            }
                            continue;
                        }
                        if label.contains(['/', '\\']) || matches!(label.as_str(), "." | "..") {
                            continue;
                        }
                        let dir = parent.join(&label);
                        if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
                            continue;
                        }
                        let Ok(rd) = fs::read_dir(&dir) else {
                            continue;
                        };
                        let mut apk = 0u64;
                        let mut data = 0u64;
                        let mut has_apk = false;
                        let mut has_data = false;
                        for e in rd.flatten() {
                            let name = e.file_name().to_string_lossy().into_owned();
                            if name == "app_details.json" {
                                continue;
                            }
                            let Ok(m) = fs::symlink_metadata(e.path()) else {
                                continue;
                            };
                            if !m.is_file() {
                                continue;
                            }
                            let lower = name.to_ascii_lowercase();
                            if lower.ends_with(".apk") || lower.starts_with("apk.") {
                                apk = apk.saturating_add(m.len());
                                has_apk = true;
                            } else if lower.contains(".tar")
                                || lower.ends_with(".zst")
                                || lower.ends_with(".lz4")
                                || lower.ends_with(".gz")
                                || lower.ends_with(".xz")
                            {
                                data = data.saturating_add(m.len());
                                has_data = true;
                            }
                        }
                        if has_apk || has_data {
                            if let Ok(mut g) = ent_c.lock() {
                                g.insert(pkg, (has_apk.then_some(apk), has_data.then_some(data)));
                            }
                            rev_c.fetch_add(1, std::sync::atomic::Ordering::Release);
                            let _ = wake.send(&[1]);
                        }
                    }
                    done_c.store(true, std::sync::atomic::Ordering::Release);
                    let _ = wake.send(&[1]);
                })
                .is_err()
            {
                return None;
            }
        } else {
            let host_user = crate::session_config::inputs().text_speedbackup_host_user()
                .ok()
                .filter(|v| v.bytes().all(|b| b.is_ascii_digit()) && !v.is_empty())
                .unwrap_or_else(|| "0".into());
            let cfg_owned = shared_config.map(Path::to_path_buf);
            // Prioritize: 1) fast @picker:* items (wifi/calls/messages) + media, 2) first 20 visible rows, 3) selected rows, 4) remaining rows.
            let mut seen = BTreeSet::new();
            let mut pkgs = Vec::with_capacity(sess.rows.len());
            for r in sess.rows.iter().take(20) {
                if !sess.blocked(&r.pkg) && package(&r.pkg) && seen.insert(r.pkg.clone()) {
                    pkgs.push(r.pkg.clone());
                }
            }
            for r in sess.rows.iter().filter(|r| r.enabled) {
                if !sess.blocked(&r.pkg) && package(&r.pkg) && seen.insert(r.pkg.clone()) {
                    pkgs.push(r.pkg.clone());
                }
            }
            for r in &sess.rows {
                if !sess.blocked(&r.pkg) && package(&r.pkg) && seen.insert(r.pkg.clone()) {
                    pkgs.push(r.pkg.clone());
                }
            }
            if std::thread::Builder::new()
                .name("sb-size-coord".into())
                .spawn(move || {
                    let width = crate::cpu_affinity::worker_width(crate::cpu_affinity::Job::Guard);
                    let readers = picker_scan::Readers::new(scans_c, width);
                    let apk_dirs = std::sync::Arc::new(index_apk_dirs());
                    crate::cpu_affinity::work_event();
                    let pkgs = std::sync::Arc::new(pkgs);
                    let next_idx = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
                    // Affinity narrows available_parallelism, but these I/O workers
                    // can overlap stat calls on the same fast CPUs.
                    let workers = if crate::cpu_affinity::parallel_ready(width) {
                        crate::cpu_affinity::PREFERRED_LANES
                    } else {
                        std::thread::available_parallelism()
                            .map(|n| n.get().clamp(4, 8))
                            .unwrap_or(6)
                    };
                    let mut handles = Vec::with_capacity(workers + 1);
                    if !pickers.is_empty() {
                        let wake = wake.clone();
                        let cancel_p = cancel_c.clone();
                        let ent_p = ent_c.clone();
                        let rev_p = rev_c.clone();
                        let user_p = host_user.clone();
                        let cfg_p = cfg_owned.clone();
                        let scans_p = readers.clone();
                        let seed = crate::cpu_affinity::inherit();
                        if let Ok(h) = std::thread::Builder::new()
                            .name("sb-size-picker".into())
                            .spawn(move || {
                                // Scan instant DB/XML pickers first, then potentially large custom media folders.
                                let (media, fast): (Vec<_>, Vec<_>) =
                                    pickers.into_iter().partition(|id| id == "@picker:media");
                                for id in fast.into_iter().chain(media) {
                                    if cancel_p.load(std::sync::atomic::Ordering::Relaxed) {
                                        break;
                                    }
                                    seed.event();
                                    if let Some(b) = backup_picker_bytes(
                                        &scans_p,
                                        &id,
                                        &user_p,
                                        cfg_p.as_deref(),
                                        &cancel_p,
                                    ) {
                                        if !cancel_p.load(std::sync::atomic::Ordering::Relaxed) {
                                            if let Ok(mut g) = ent_p.lock() {
                                                g.insert(id, (None, Some(b)));
                                            }
                                            rev_p
                                                .fetch_add(1, std::sync::atomic::Ordering::Release);
                                            let _ = wake.send(&[1]);
                                        }
                                    }
                                }
                            })
                        {
                            handles.push(h);
                        }
                    }
                    for _ in 0..workers {
                        let apk_ref = apk_dirs.clone();
                        let pkgs_ref = pkgs.clone();
                        let idx_ref = next_idx.clone();
                        let wake = wake.clone();
                        let cancel_w = cancel_c.clone();
                        let ent_w = ent_c.clone();
                        let rev_w = rev_c.clone();
                        let user_w = host_user.clone();
                        let costs_w = costs_c.clone();
                        let scans_w = readers.clone();
                        let seed = crate::cpu_affinity::inherit();
                        if let Ok(h) =
                            std::thread::Builder::new()
                                .name("sb-size-w".into())
                                .spawn(move || {
                                    loop {
                                        if cancel_w.load(std::sync::atomic::Ordering::Relaxed) {
                                            break;
                                        }
                                        let i = idx_ref
                                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                        let Some(pkg) = pkgs_ref.get(i) else {
                                            break;
                                        };
                                        seed.event();
                                        let apk_b = apk_ref.get(pkg).and_then(|d| sum_apk_files(d));
                                        let mut cost = [0u64; 5];
                                        let data = package_bytes(
                                            pkg, &user_w, &cancel_w, &mut cost, &scans_w,
                                        );
                                        if data.is_some_and(|v| v > 0) {
                                            if let Ok(mut hints) = costs_w.lock() {
                                                hints.push((pkg.clone(), cost));
                                            }
                                        }
                                        if cancel_w.load(std::sync::atomic::Ordering::Relaxed) {
                                            break;
                                        }
                                        if apk_b.is_some() || data.is_some() {
                                            if let Ok(mut g) = ent_w.lock() {
                                                g.insert(pkg.clone(), (apk_b, data));
                                            }
                                            rev_w
                                                .fetch_add(1, std::sync::atomic::Ordering::Release);
                                            let _ = wake.send(&[1]);
                                        }
                                    }
                                    if !cancel_w.load(std::sync::atomic::Ordering::Relaxed) {
                                        scans_w.assist_worker(&seed);
                                    }
                                })
                        {
                            handles.push(h);
                        }
                    }
                    drop(readers);
                    for h in handles {
                        let _ = h.join();
                    }
                    done_c.store(true, std::sync::atomic::Ordering::Release);
                    let _ = wake.send(&[1]);
                })
                .is_err()
            {
                return None;
            }
        }
        Some(Self {
            scans,
            costs,
            done,
            cancel,
            revision,
            entries,
        })
    }
    // A selection can close while workers are still scanning. Never wait for them.
    // Once submission succeeds, hand off completed roots only. The formal
    // scanner verifies them and walks every missing root without joining workers.
    pub(super) fn finish_for_backup(&self) -> Option<()> {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Release);
        use std::os::unix::fs::OpenOptionsExt;
        let dir = PathBuf::from(crate::session_config::inputs().os_speedbackup_selection_report()?);
        let _ = picker_scan::save(&dir, &self.scans);
        let costs = std::mem::take(&mut *self.costs.try_lock().ok()?);
        if costs.is_empty() {
            return None;
        }
        let bytes = serde_json::to_vec(&costs).ok()?;
        if bytes.len() > crate::speedscan::MAX_COSTS {
            return None;
        }
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join(".picker-costs"))
            .ok()?
            .write_all(&bytes)
            .ok()
    }
    pub(super) fn publish_due(&self, known: u64, elapsed: Duration) -> bool {
        self.done.load(std::sync::atomic::Ordering::Acquire)
            || (self.revision.load(std::sync::atomic::Ordering::Acquire) != known
                && elapsed >= Duration::from_millis(220))
            || elapsed >= Duration::from_secs(8)
    }
    pub(super) fn snapshot_json(&self, known_revision: Option<u64>, event_wait: bool) -> String {
        let done = self.done.load(std::sync::atomic::Ordering::Acquire);
        let rev = self.revision.load(std::sync::atomic::Ordering::Acquire);
        if known_revision == Some(rev) {
            return format!("{{\"eventWait\":{event_wait},\"done\":{done},\"revision\":{rev}}}");
        }
        let mut out =
            format!("{{\"eventWait\":{event_wait},\"done\":{done},\"revision\":{rev},\"sizes\":{{");
        if let Ok(g) = self.entries.lock() {
            for (i, (pkg, (apk, data))) in g.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&json(pkg));
                out.push_str(":{");
                let mut first = true;
                if let Some(v) = apk {
                    out.push_str(&format!("\"apkBytes\":{v}"));
                    first = false;
                }
                if let Some(v) = data {
                    if !first {
                        out.push(',');
                    }
                    out.push_str(&format!("\"dataBytes\":{v}"));
                }
                out.push('}');
            }
        }
        out.push_str("}}");
        out
    }
}

fn selection_key(row: &Row, by_label: bool) -> &str {
    if by_label {
        &row.label
    } else {
        &row.pkg
    }
}
fn display_package<'a>(
    row: &'a Row,
    packages: &'a BTreeMap<String, String>,
    kind: Option<&str>,
) -> &'a str {
    packages
        .get(&row.pkg)
        .map(String::as_str)
        .unwrap_or_else(|| {
            if kind.is_none() && package(&row.pkg) {
                &row.pkg
            } else {
                ""
            }
        })
}
pub(super) fn list_data(
    session: Option<&Session>,
    kind: Option<&str>,
    facts: &mut BTreeMap<String, (u64, &'static str)>,
) -> io::Result<String> {
    let current = session.map(|s| s.rows.as_slice()).unwrap_or(&[]);
    // Metadata is display-only: retain the synthetic selection IDs used by save/draft.
    let packages = session.map(|s| icon_package_names(s)).unwrap_or_default();
    let missing = session
        .map(missing_restore_labels)
        .transpose()?
        .unwrap_or_default();
    let Some(root) = crate::session_config::inputs().os_speedbackup_selection_report() else {
        return serialize_rows(
            &current
                .iter()
                .map(|r| {
                    let mut row =
                        SelectionViewRow::new(r, display_package(r, &packages, kind), kind);
                    row.mark_missing(missing.contains(&r.label));
                    row
                })
                .collect::<Vec<_>>(),
        );
    };
    let root = PathBuf::from(root);
    if !root.is_absolute() || !speedbackup_native_rs::host_identity(&root)? {
        return Err(err("selection report path"));
    }
    let meta = fs::symlink_metadata(&root)?;
    if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o777 != 0o700 {
        return Err(err("selection report identity"));
    }
    let old = read(&root.join("old"))?.0;
    let previous = if let Some(k) = kind {
        selection_rows(&old, k)?
    } else {
        rows(&old)?
    };
    let prior: BTreeSet<_> = previous
        .iter()
        .map(|r| selection_key(r, kind.is_some()))
        .collect();
    let live: BTreeSet<_> = current
        .iter()
        .map(|r| selection_key(r, kind.is_some()))
        .collect();
    let mut picker = std::collections::HashMap::new();
    let mut xposed = BTreeSet::new();
    let mut roles = BTreeMap::new();
    if let Ok((inventory, _)) = read(&root.join("inventory")) {
        roles = default_roles(&inventory);
        let collect = matches!(flow().as_str(), "backup" | "restore" | "remote");
        for line in inventory.lines() {
            if let Some(tail) = line.strip_prefix("#META\tpicker\t") {
                if collect {
                    let mut parts = tail.split('\t');
                    if let (Some(pkg), Some(time), Some(state), None) =
                        (parts.next(), parts.next(), parts.next(), parts.next())
                    {
                        let reason = match state {
                            "playing" => "playing",
                            "running" => "running",
                            "-" => "",
                            _ => continue,
                        };
                        picker.insert(pkg.to_owned(), (time.parse::<u64>().unwrap_or(0), reason));
                    }
                }
                continue;
            }
            if line.starts_with("#META\t") {
                continue;
            }
            let f: Vec<_> = line.split_whitespace().collect();
            if f.len() == 3 && package(f[1]) && f[2].split('|').any(|v| v == "xposed") {
                xposed.insert(f[1].to_owned());
            }
        }
    }
    let by_label: BTreeMap<_, _> = current
        .iter()
        .map(|r| (r.label.as_str(), r.pkg.as_str()))
        .collect();
    let mut modules = BTreeSet::new();
    if let Some(session) = session {
        for row in current {
            if packages.get(&row.pkg).is_some_and(|p| xposed.contains(p)) {
                modules.insert(row.pkg.as_str());
            }
        }
        if session.selection {
            if let Ok(path) = icon_map_path(&session.path) {
                if let Ok((text, _)) = read(&path) {
                    for line in text.lines() {
                        let f = line.split('\t').collect::<Vec<_>>();
                        if f.len() == 4 && f[3] == "1" {
                            if let Some(pkg) = by_label.get(f[0]) {
                                modules.insert(*pkg);
                            }
                        }
                    }
                }
            }
        } else if flow() == "restore" {
            for row in current {
                if row.label.contains(['/', '\\']) || matches!(row.label.as_str(), "." | "..") {
                    continue;
                }
                let path = session.parent.join(&row.label).join("app_details.json");
                if let Ok((body, _)) = read(&path) {
                    if super::super::profile::module_metadata(&body, &row.pkg) {
                        modules.insert(row.pkg.as_str());
                    }
                }
            }
        }
    }
    let mut output = Vec::with_capacity(current.len() + previous.len().saturating_sub(live.len()));
    for r in current {
        if session
            .and_then(|s| s.ssaid_packages.as_ref())
            .is_some_and(|allowed| !allowed.contains(&r.pkg))
        {
            continue;
        }
        let display = display_package(r, &packages, kind);
        let mut badge = roles.get(display).cloned().unwrap_or_default();
        if xposed.contains(&r.pkg) || modules.contains(r.pkg.as_str()) {
            badge.push("Xposed");
        }
        if !prior.contains(&selection_key(r, kind.is_some())) {
            badge.push(if kind.is_some() {
                "新增項目"
            } else {
                "新增應用"
            });
        }
        let mut row = SelectionViewRow::new(r, display, kind);
        if let Some(&(time, reason)) = picker.get(display) {
            if !reason.is_empty() {
                facts.insert(r.pkg.clone(), (time, reason));
            }
            row.installed_at = time;
            row.blocked = reason;
            if !reason.is_empty() {
                row.selected = false;
                row.apk = false;
            }
        }
        row.badge = Some(badge.join(" · "));
        row.removed = Some(false);
        row.mark_missing(missing.contains(&r.label));
        output.push(row);
    }
    for r in previous.iter().filter(|r| {
        session.and_then(|s| s.ssaid_packages.as_ref()).is_none()
            && !live.contains(&selection_key(r, kind.is_some()))
    }) {
        let mut row = SelectionViewRow::new(
            r,
            if kind.is_none() && package(&r.pkg) {
                r.pkg.as_str()
            } else {
                ""
            },
            kind,
        );
        row.pkg = std::borrow::Cow::Owned(format!("removed:{}", r.pkg));
        row.selected = false;
        row.apk = false;
        row.apk_supported = false;
        row.removed = Some(true);
        row.badge = Some(
            if kind.is_some() {
                "遠端已不存在 · 已移除列表"
            } else {
                "無此應用 · 已刪除列表"
            }
            .into(),
        );
        output.push(row);
    }
    serialize_rows(&output)
}

#[cfg(test)]
mod tests {
    #[test]
    fn picker_locks_preserve_preferences_and_reject_partial_updates() {
        let original = "A org.test.a\nB org.test.b\n";
        let parsed = rows(original).unwrap();
        let lock = |pkg: &str| pkg == "org.test.a";
        let body = "org.test.a\t0\t1\norg.test.b\t1\t0\n";
        let saved = edit_with_locks(original, &parsed, body, None, lock).unwrap();
        let view = rows(&saved).unwrap();
        assert!(view[0].enabled && !view[0].data_only && view[1].enabled);
        assert!(edit_with_locks(original, &parsed, "org.test.b\t1\t0", None, lock).is_err());
    }

    #[test]
    fn remote_refresh_drops_stale_media_with_missing_index() {
        for json in [false, true] {
            let next =
                super::merge_format("App\nMedia\nA.tar.zst\n", "App\n", "remote", json).unwrap();
            let rows = super::parse_rows(&next, "remote").unwrap();
            assert_eq!(rows.len(), 1);
            assert!(rows[0].enabled && rows[0].label == "App");
        }
    }

    #[test]
    fn early_backup_does_not_wait_for_producers() {
        let scanner = super::AsyncSizeScanner {
            scans: Default::default(),
            costs: Default::default(),
            done: Default::default(),
            cancel: Default::default(),
            revision: Default::default(),
            entries: Default::default(),
        };
        // A busy producer must never block admission or mark incomplete data done.
        {
            let _receipts = scanner.scans.lock().unwrap();
            let _costs = scanner.costs.lock().unwrap();
            let _ = scanner.finish_for_backup();
            assert!(scanner.cancel.load(std::sync::atomic::Ordering::Acquire));
            assert!(!scanner.done.load(std::sync::atomic::Ordering::Acquire));
        }
    }

    #[test]
    fn sizes_conditional_snapshot() {
        let scanner = super::AsyncSizeScanner {
            scans: Default::default(),
            costs: Default::default(),
            done: Default::default(),
            cancel: Default::default(),
            revision: Default::default(),
            entries: Default::default(),
        };
        for i in 0..180 {
            scanner
                .entries
                .lock()
                .unwrap()
                .insert(format!("com.example.app{i}"), (Some(i), Some(i * 2)));
        }
        scanner
            .revision
            .store(180, std::sync::atomic::Ordering::Release);
        assert!(!scanner.publish_due(180, std::time::Duration::from_secs(2)));
        assert!(!scanner.publish_due(179, std::time::Duration::from_millis(10)));
        assert!(scanner.publish_due(179, std::time::Duration::from_millis(220)));
        let full = scanner.snapshot_json(None, true);
        let brief = scanner.snapshot_json(Some(180), true);
        assert!(scanner
            .snapshot_json(Some(180), false)
            .contains(r#""eventWait":false"#));
        assert_eq!(scanner.snapshot_json(Some(179), true), full);
        let parsed: serde_json::Value = serde_json::from_str(&full).unwrap();
        assert_eq!(parsed["sizes"].as_object().unwrap().len(), 180);
        assert_eq!(parsed["sizes"]["com.example.app179"]["dataBytes"], 358);
        assert_eq!(brief, r#"{"eventWait":true,"done":false,"revision":180}"#);
        scanner
            .done
            .store(true, std::sync::atomic::Ordering::Release);
        assert!(scanner.publish_due(180, std::time::Duration::ZERO));
        assert_eq!(
            scanner.snapshot_json(Some(180), true),
            r#"{"eventWait":true,"done":true,"revision":180}"#
        );
        println!(
            "sizes response: full={} conditional={} bytes",
            full.len(),
            brief.len()
        );
    }

    use super::*;
    #[test]
    fn picker_choices_are_complete_and_scoped_to_the_offered_rows() {
        let body = "org.example.app\t0\t0\n@picker:calls\t0\t0\n@picker:messages\t0\t0\n@picker:media\t1\t0";
        assert_eq!(
            picker_choices(body, "110").unwrap(),
            ("org.example.app\t0\t0".into(), *b"001-")
        );
        assert_eq!(
            picker_choices(&format!("{body}\n@picker:wifi\t0\t0"), "1101")
                .unwrap()
                .1,
            *b"0010"
        );
        assert!(picker_choices(body, "1101").is_err());
        for invalid in [
            body.replace("@picker:calls\t0\t0\n", ""),
            body.replace("messages", "calls"),
            body.replace("media\t1\t0", "media\t1\t1"),
        ] {
            assert!(picker_choices(&invalid, "110").is_err());
        }
        assert!(picker_choices(body, "11-").is_err());
        assert_eq!(
            picker_choices("@picker:messages\t1\t0", "-0-").unwrap().1,
            *b"-1--"
        );
    }
    #[test]
    fn view_borrows_identity_and_display_and_removed_owns_only_override() {
        let rows = selection_rows("App\n", "remote").unwrap();
        let packages = BTreeMap::from([(rows[0].pkg.clone(), "org.test.app".into())]);
        let mut view = SelectionViewRow::new(
            &rows[0],
            display_package(&rows[0], &packages, Some("remote")),
            Some("remote"),
        );
        assert!(matches!(view.pkg, std::borrow::Cow::Borrowed(_)));
        assert_eq!(view.display_package, "org.test.app");
        assert_eq!(selection_key(&rows[0], true), "App");
        assert_eq!(selection_key(&rows[0], false), rows[0].pkg);
        view.pkg = std::borrow::Cow::Owned(format!("removed:{}", rows[0].pkg));
        view.removed = Some(true);
        view.selected = false;
        let json: serde_json::Value =
            serde_json::from_str(&serialize_rows(&[view]).unwrap()).unwrap();
        assert_eq!(json[0]["pkg"], format!("removed:{}", rows[0].pkg));
        assert_eq!(json[0]["removed"], true);
    }
    #[test]
    fn unavailable_restore_row_clears_old_apk_choice_and_keeps_identity() {
        let parsed = selection_rows("！Missing\n", "remote").unwrap();
        let mut row = SelectionViewRow::new(&parsed[0], "", Some("remote"));
        row.mark_missing(true);
        let value: serde_json::Value =
            serde_json::from_str(&serialize_rows(&[row]).unwrap()).unwrap();
        assert_eq!(value[0]["pkg"], parsed[0].pkg);
        assert_eq!(value[0]["badge"], "缺少清冊");
        assert_eq!(value[0]["missingMetadata"], true);
        for key in ["selected", "apk", "apkSupported"] {
            assert_eq!(value[0][key], false);
        }
    }
    #[test]
    fn row_serialization_preserves_optional_fields_and_escaping() {
        let parsed = selection_rows("!測試應用\n", "remote").unwrap();
        let mut row = SelectionViewRow::new(&parsed[0], "org.test.app", Some("remote"));
        let v: serde_json::Value =
            serde_json::from_str(&serialize_rows(std::slice::from_ref(&row)).unwrap()).unwrap();
        assert_eq!(v[0]["apk"], true);
        assert_eq!(v[0]["apkSupported"], true);
        assert!(v[0].get("badge").is_none());
        row.badge = Some("quoted \"value\"\nnext".into());
        row.removed = Some(false);
        let v: serde_json::Value = serde_json::from_str(&serialize_rows(&[row]).unwrap()).unwrap();
        assert_eq!(v[0]["badge"], "quoted \"value\"\nnext");
        assert_eq!(v[0]["removed"], false);
    }
    #[test]
    fn retired_remote_rows_and_archive_icons() {
        let legacy = "@bluetooth:pairs # 舊項目\nPictures.tar.zst\n";
        let fresh = "Pictures.tar.zst\n";
        assert_eq!(merge(legacy, fresh, "remote").unwrap(), fresh);
        let json = r#"{"schema":"speedbackup.list.v1","kind":"remote","items":[{"label":"@bluetooth:pairs","enabled":true},{"label":"Pictures.tar.zst","enabled":false}]}"#;
        let rows = parse_json_rows(json, "remote").unwrap();
        assert_eq!(rows.len(), 1);
        let view = SelectionViewRow::new(&rows[0], "", Some("remote"));
        let value = serde_json::to_value(view).unwrap();
        assert_eq!(value["archiveStem"], "Pictures");
        assert_eq!(value["selected"], false);
    }
    #[test]
    fn remote_apk_roundtrip_preserves_comments_and_identity() {
        let input = "# note\n  #！應用 A # note\nApp B\nwifi\nDCIM.tar.zst\n#@telephony:calls\n";
        let rows = selection_rows(input, "remote").unwrap();
        assert!(rows[0].data_only);
        assert_eq!(rows[0].label, "應用 A");
        let body = rows
            .iter()
            .map(|r| format!("{}\t1\t{}", r.pkg, usize::from(r.label == "App B")))
            .collect::<Vec<_>>()
            .join("\n");
        let out = edit(input, &rows, &body, Some("remote")).unwrap();
        assert_eq!(
            out,
            "# note\n  應用 A # note\n!App B\nwifi\nDCIM.tar.zst\n@telephony:calls\n"
        );
        assert_eq!(
            merge(
                &out,
                "應用 A\nApp B\nwifi\nDCIM.tar.zst\n@telephony:calls\nNew\n",
                "remote"
            )
            .unwrap(),
            out + "New\n"
        );
        assert!(selection_rows("!App\nApp\n", "remote").is_err());
    }
    #[test]
    fn remote_non_app_rows_reject_apk_mode() {
        for name in [
            "wifi",
            "Media",
            "@telephony:messages",
            "@telephony:calls",
            "photo.tar.zst",
        ] {
            assert!(selection_rows(&format!("!{name}\n"), "remote").is_err());
            let text = format!("{name}\n");
            let rows = selection_rows(&text, "remote").unwrap();
            assert!(edit(&text, &rows, "row-0\t1\t1", Some("remote")).is_err());
        }
        let rows = selection_rows("photo.tar\n", "media").unwrap();
        assert!(edit("photo.tar\n", &rows, "row-0\t1\t1", Some("media")).is_err());
        let rows = selection_rows("1. App\n", "remote-delete").unwrap();
        assert!(edit("1. App\n", &rows, "row-0\t1\t1", Some("remote-delete")).is_err());
    }
    #[test]
    fn default_badges_require_installed_package() {
        let data="#META\tinstalled\tcom.test.home\n#META\tdefaultHome\tcom.test.home\tHome\tpm\n#META\tdefaultIme\tcom.test.home\tHome\tsettings\n";
        assert_eq!(
            default_roles(data).get("com.test.home").unwrap(),
            &vec!["預設桌面", "預設輸入法"]
        );
        assert!(default_roles(
            &data.replace("installed\tcom.test.home", "installed\tcom.other.app")
        )
        .is_empty());
    }
    #[test]
    fn remote_sync_preserves_exact_choices_and_notes() {
        let old = "# personal note\n#App A # keep disabled\nApp B # keep selected\n#Gone\n";
        let fresh = "# server header\nApp A\nApp B\nNew\n";
        assert_eq!(
            merge(old, fresh, "remote").unwrap(),
            "# personal note\n#App A # keep disabled\nApp B # keep selected\nNew\n"
        );
    }
    #[test]
    fn app_identity_survives_rename_without_reusing_another_package() {
        assert_eq!(
            merge(
                "!Old org.test.same\n#Reuse org.test.gone\n",
                "New org.test.same\nReuse org.test.new\n",
                "apps"
            )
            .unwrap(),
            "!New org.test.same\nReuse org.test.new\n"
        );
    }
    #[test]
    fn invalid_refresh_never_produces_output() {
        assert!(merge("App\n", "../escape\n", "remote").is_err());
    }
    #[test]
    fn picker_size_helpers_cover_backup_config_and_restore_layout() {
        let base = std::env::temp_dir().join(format!("sb_picker_sz_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("Media")).unwrap();
        fs::create_dir_all(base.join("communications")).unwrap();
        fs::create_dir_all(base.join("wifi")).unwrap();
        fs::write(base.join("Media/DCIM.tar.zst"), vec![0u8; 1234]).unwrap();
        fs::write(base.join("Media/app_details.json"), vec![0u8; 999]).unwrap();
        fs::write(
            base.join("communications/messages.current"),
            "messages.1.2.3.sbcomm\n",
        )
        .unwrap();
        fs::write(
            base.join("communications/messages.1.2.3.sbcomm"),
            vec![0u8; 456],
        )
        .unwrap();
        fs::write(
            base.join("communications/calls.1.2.3.sbcomm"),
            vec![0u8; 78],
        )
        .unwrap();
        fs::write(base.join("wifi/wifi.json"), vec![0u8; 321]).unwrap();
        assert_eq!(
            offered_pickers_from_layout("1111"),
            vec![
                "@picker:calls",
                "@picker:messages",
                "@picker:media",
                "@picker:wifi"
            ]
        );
        assert_eq!(
            offered_pickers_from_layout("-1--"),
            vec!["@picker:messages"]
        );
        assert!(offered_pickers_from_layout("----").is_empty());
        assert_eq!(restore_picker_bytes("@picker:media", &base), Some(1234));
        assert_eq!(restore_picker_bytes("@picker:messages", &base), Some(456));
        assert_eq!(restore_picker_bytes("@picker:calls", &base), Some(78));
        assert_eq!(restore_picker_bytes("@picker:wifi", &base), Some(321));
        let cfg = base.join("backup_settings.json");
        let media_dir = base.join("Media");
        fs::write(
            &cfg,
            format!(
                "{{\"settings\":{{\"Custom_path\":[\"{}\",\"#ignored\",\"relative/bad\"]}}}}",
                media_dir.display()
            ),
        )
        .unwrap();
        let paths = custom_paths_from_config(&cfg);
        assert_eq!(paths.len(), 1);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        assert_eq!(
            backup_picker_bytes(
                &Default::default(),
                "@picker:media",
                "0",
                Some(&cfg),
                &cancel
            ),
            Some(1234 + 999)
        );
        let _ = fs::remove_dir_all(&base);
    }
}

pub(super) fn timeline_metadata(args: &[String]) -> io::Result<()> {
    if args.len() != 3 {
        return Err(err("timeline metadata arguments"));
    }
    if let Some((name, path)) = timeline_entry(Path::new(&args[1]), &args[2])? {
        println!("{}\t{}", name, path.display());
    }
    Ok(())
}
pub(crate) fn timeline_entry(list: &Path, mode: &str) -> io::Result<Option<(String, PathBuf)>> {
    let remote = mode == "remote";
    let kind = Some(if remote { "remote" } else { "apps" });
    let state = Session::new_kind(list, kind)?;
    let packages = icon_package_names(&state);
    for row in &state.rows {
        if packages
            .get(&row.pkg)
            .map(String::as_str)
            .unwrap_or(&row.pkg)
            != "com.google.android.apps.maps"
        {
            continue;
        }
        if row.label.contains(['/', '\\', '\t', '\n', '\r'])
            || matches!(row.label.as_str(), "." | "..")
        {
            return Err(err("Maps backup name"));
        }
        let root = if remote {
            PathBuf::from(crate::session_config::inputs().os_tmpdir().ok_or_else(|| err("TMPDIR"))?)
                .join(".stream_appdetails_bundle")
        } else {
            state.parent.clone()
        };
        let path = root.join(&row.label).join("app_details.json");
        return Ok(Some((row.label.clone(), path)));
    }
    Ok(None)
}

// Use the same parser and JSON encoder as the interactive editor. Never replace
// a list another process created between detection and conversion.
fn promote_text(src: &Path, dst: &Path, kind: &str) -> io::Result<()> {
    let (raw, meta) = read(src)?;
    let json = serialize_json_rows(&parse_rows(&raw, kind)?, kind)?;
    let preserve = super::super::publish_file::auto_preserve(dst)?;
    super::super::publish_file::publish_bytes_guarded(
        json.as_bytes(),
        dst,
        Some(0o644),
        preserve,
        &mut || {
            if dst.try_exists()?
                || dst.is_symlink()
                || stamp(&src.symlink_metadata()?) != stamp(&meta)
            {
                return Err(err("application list changed"));
            }
            Ok(())
        },
    )?;
    Ok(())
}
pub(crate) fn resolve_list(root: &Path, configured: &str) -> io::Result<PathBuf> {
    let mut path = root.join(if configured.is_empty() {
        "appList.json"
    } else {
        configured
    });
    if path.is_dir() && !path.is_symlink() {
        path.push("appList.json")
    }
    if !matches!(
        path.extension().and_then(|v| v.to_str()),
        Some("json" | "txt")
    ) {
        return Ok(path);
    }
    let json = path.with_extension("json");
    let txt = path.with_extension("txt");
    if json.is_symlink() {
        return Err(err("application JSON path is a symlink"));
    }
    if json.try_exists()? {
        return if json.is_file() {
            Ok(json)
        } else {
            Err(err("invalid application JSON path"))
        };
    }
    if txt.is_symlink() {
        return Err(err("legacy list is a symlink"));
    }
    if txt.is_file() && !txt.is_symlink() {
        if promote_text(&txt, &json, "apps").is_err() {
            return Ok(txt);
        }
    } else if txt.exists() || txt.is_symlink() {
        return Ok(path);
    }
    Ok(json)
}
pub(super) fn path_command(args: &[String]) -> io::Result<()> {
    let [op, root, configured, schedule] = args else {
        return Err(err("list path arguments"));
    };
    let dir = Path::new(root);
    if op == "--migrate-lists" {
        for (base, kind) in [
            ("appList", "apps"),
            ("appList_network", "apps"),
            ("mediaList", "media"),
            ("remote_delete", "apps"),
        ] {
            let src = dir.join(format!("{base}.txt"));
            let dst = src.with_extension("json");
            if src.is_file() && !src.is_symlink() && !dst.exists() && !dst.is_symlink() {
                let _ = promote_text(&src, &dst, kind);
            }
        }
        if !configured.is_empty() && schedule.is_empty() {
            let _ = resolve_list(dir, configured);
        }
        return Ok(());
    }
    let path = if schedule.is_empty() {
        resolve_list(dir, configured)?
    } else {
        PathBuf::from(schedule)
    };
    let value = path.to_str().ok_or_else(|| err("list path encoding"))?;
    if value.is_empty() || value.contains(['\n', '\r', '\x1c']) {
        return Err(err("invalid list path"));
    }
    writeln!(io::stdout().lock(), "{value}")
}
