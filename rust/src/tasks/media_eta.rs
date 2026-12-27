//! Custom-folder progress. Never walk a tree or fetch an archive to estimate it.
use crate::native_ui::archive_event;

pub(super) fn tar_inputs(rows: &str) -> std::collections::HashMap<&str, Option<u64>> {
    let mut results = std::collections::HashMap::new();
    for row in rows.lines() {
        let mut cols = row.split('\t');
        if let (Some("__speedbackup_custom_media__"), Some(key), Some(_), Some(bytes), None) = (
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
        ) {
            results
                .entry(key)
                .and_modify(|old| *old = None)
                .or_insert_with(|| bytes.parse().ok().filter(|&n| n > 0));
        }
    }
    results
}

pub(super) fn cached_size(
    cache: &super::Sizes,
    tar: &std::collections::HashMap<&str, Option<u64>>,
    path: &str,
) -> Option<u64> {
    // The backup prescan stores lower paths when available. Its cache-exclusion
    // rows have already been filtered out of Sizes::custom.
    let lower = crate::speedscan::backup_storage::lower(path);
    let key = lower
        .as_ref()
        .and_then(|p| cache.custom.get(p))
        .or_else(|| cache.custom.get(path))?;
    if let Some(&Some(bytes)) = tar.get(key.as_str()) {
        return Some(bytes);
    }
    let values = cache
        .values
        .get(&("__speedbackup_custom_media__".into(), key.clone()))?;
    match values.as_slice() {
        [n] if *n > 0 => Some(*n),
        _ => None,
    }
}

pub(crate) fn restore_size(size: &str, input: &str) -> Option<u64> {
    // Standard Media metadata stores expanded bytes in Size, unlike rescue
    // documents, where Size is the compressed length and is never passed here.
    let bytes = if input.is_empty() { size } else { input };
    if !bytes.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    bytes.parse().ok().filter(|&v| v > 0)
}

// A media-only remote selection can have stored lengths only. Read the
// already staged inventory once. An ambiguous name is not a measurement.
pub(crate) fn stored_sizes(raw: &str) -> std::collections::HashMap<&str, Option<u64>> {
    let mut sizes = std::collections::HashMap::new();
    for row in raw.lines() {
        let mut fields = row.split('\t');
        let (Some(a), Some(b)) = (fields.next(), fields.next()) else {
            continue;
        };
        let c = fields.next().unwrap_or("");
        let path = match a {
            "F" | "FILE" => c,
            "D" | "DIR" => continue,
            _ if matches!(c, "D" | "DIR") => continue,
            _ => a,
        };
        let Some(name) = path
            .rsplit('/')
            .next()
            .filter(|n| n.ends_with(".tar") || n.ends_with(".tar.zst"))
        else {
            continue;
        };
        let size = b.parse::<u64>().ok().filter(|n| *n > 0);
        sizes
            .entry(name)
            .and_modify(|old| *old = None)
            .or_insert(size);
    }
    sizes
}

#[test]
fn media_eta_uses_stored_media_only_once() {
    let sizes =
        stored_sizes("F\t77\tMedia/A.tar.zst\nMedia/B.tar\t30\tFILE\nD\t1\tC.tar\nA.tar.zst\t66");
    assert_eq!(sizes["A.tar.zst"], None);
    assert_eq!(sizes["B.tar"], Some(30));
    assert!(!sizes.contains_key("C.tar"));
}

fn amount(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| "-".into(), |v| v.to_string())
}

pub(crate) struct Plan {
    kind: &'static str,
    sizes: Vec<Option<u64>>,
}
impl Plan {
    pub(crate) fn start(
        kind: &'static str,
        remote: bool,
        sizes: impl Iterator<Item = Option<u64>>,
    ) -> Self {
        let plan = Self {
            kind,
            sizes: sizes.collect(),
        };
        archive_event(&plan.line(remote));
        plan
    }

    fn line(&self, remote: bool) -> String {
        let total = self
            .sizes
            .iter()
            .try_fold(0u64, |sum, &n| sum.checked_add(n?));
        let location = if remote { "remote" } else { "local" };
        format!(
            "WEBUI_EVENT ETA_PLAN\t{}\t{}\t{}\t{location}\n",
            self.kind,
            self.sizes.len(),
            amount(total)
        )
    }

    pub(crate) fn begin(&self, index: usize) -> Item {
        let bytes = index
            .checked_sub(1)
            .and_then(|i| self.sizes.get(i))
            .copied()
            .flatten();
        let item = Item {
            kind: self.kind,
            index,
            bytes,
        };
        archive_event(&item.line("begin"));
        item
    }
}

// A skipped item and an early return both retire the selection. Only the tar
// progress feed supplies measured work; the plan is never a byte counter.
pub(crate) struct Item {
    kind: &'static str,
    index: usize,
    bytes: Option<u64>,
}
impl Item {
    fn line(&self, phase: &str) -> String {
        format!(
            "WEBUI_EVENT ETA_ITEM\t{}\t{}\t{}\t{phase}\n",
            self.kind,
            self.index,
            amount(self.bytes)
        )
    }
}
impl Drop for Item {
    fn drop(&mut self) {
        archive_event(&self.line("end"));
    }
}

#[test]
fn media_eta_uses_prescan_only_and_omits_partial_totals() {
    let cache = super::Sizes::load(
        "__speedbackup_custom_media__\tmedia_1\t50\n__speedbackup_custom_media__\tmedia_1_exclude_cache\t9",
        "__speedbackup_custom_media__\tmedia_1_exclude_cache\tfp\t/images\n__speedbackup_custom_media__\tmedia_1\tfp\t/images".into(),
    );
    let tar = tar_inputs("__speedbackup_custom_media__\tmedia_1\t/images\t512");
    assert_eq!(cached_size(&cache, &tar, "/images"), Some(512));
    let tar = tar_inputs("");
    let sizes = [
        cached_size(&cache, &tar, "/images"),
        cached_size(&cache, &tar, "/unknown"),
    ];
    assert_eq!(sizes, [Some(50), None]);
    let plan = Plan {
        kind: "media_backup",
        sizes: sizes.into(),
    };
    assert_eq!(
        plan.line(false),
        "WEBUI_EVENT ETA_PLAN\tmedia_backup\t2\t-\tlocal\n"
    );
    assert_eq!(
        plan.begin(1).line("begin"),
        "WEBUI_EVENT ETA_ITEM\tmedia_backup\t1\t50\tbegin\n"
    );
    assert_eq!(
        plan.begin(2).line("end"),
        "WEBUI_EVENT ETA_ITEM\tmedia_backup\t2\t-\tend\n"
    );
}

#[test]
fn media_eta_prefers_archive_input_and_checks_overflow() {
    let mut plan = Plan {
        kind: "media_restore",
        sizes: vec![restore_size("5", "10"), restore_size("20", "")],
    };
    assert_eq!(
        plan.line(true),
        "WEBUI_EVENT ETA_PLAN\tmedia_restore\t2\t30\tremote\n"
    );
    for value in ["", "0", "20KB", "-1", "18446744073709551616"] {
        assert_eq!(restore_size(value, ""), None);
    }
    plan.sizes[1] = Some(u64::MAX);
    assert_eq!(
        plan.line(true),
        "WEBUI_EVENT ETA_PLAN\tmedia_restore\t2\t-\tremote\n"
    );
}
