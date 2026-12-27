//! ETA only. This ledger has no effect on archive receipts, percent or success.
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Default)]
struct Throughput {
    streams: usize,
    at: f64,
    seconds: f64,
    bytes: f64,
    recent: VecDeque<(f64, f64)>,
}

impl Throughput {
    // Wall-clock union, not the sum of overlapping worker lifetimes.
    fn tick(&mut self, now: f64) {
        if self.streams > 0 {
            self.seconds += (now - self.at).max(0.0);
        }
        self.at = now.max(self.at);
    }
    fn record(&mut self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        self.bytes += bytes as f64;
        let p = (self.seconds, self.bytes);
        if self.recent.len() > 1 && self.recent[self.recent.len() - 2].0 + 0.25 > p.0 {
            self.recent.pop_back();
        }
        self.recent.push_back(p);
        while self.recent.len() > 128
            || (self.recent.len() > 2 && self.recent[1].0 < self.seconds - 45.0)
        {
            self.recent.pop_front();
        }
    }
    fn rate(&self) -> Option<f64> {
        if self.seconds < 0.01 || self.bytes <= 0.0 {
            return None;
        }
        let all = self.bytes / self.seconds;
        if let Some(&(t, bytes)) = self.recent.front() {
            let dt = self.seconds - t;
            if dt >= 1.0 && self.bytes > bytes {
                return Some(0.4 * all + 0.6 * (self.bytes - bytes) / dt);
            }
        }
        Some(all)
    }
}

struct Stream {
    key: String,
    attempt: i64,
    projected: bool,
    begin: f64,
    bytes: u64,
    total: u64,
}
struct Item {
    name: String,
    budget: u64,
    begin: f64,
    io: f64,
    overlapped: bool,
    last_io: Option<f64>,
    stream: Option<Stream>,
    committed: HashMap<String, u64>,
}
impl Item {
    fn non_io(&self, now: f64) -> f64 {
        let open = self
            .stream
            .as_ref()
            .map_or(0.0, |s| (now - s.begin).max(0.0));
        (now - self.begin - self.io - open).max(0.0)
    }
    fn live(&self) -> u64 {
        let in_flight = self.stream.as_ref().map_or(0, |s| s.bytes);
        self.committed
            .values()
            .fold(in_flight, |acc, n| acc.saturating_add(*n))
            .min(self.budget)
    }
}

#[derive(Default)]
pub(super) struct Estimate {
    count: u32,
    total: u64,
    settled: HashSet<u32>,
    finished_bytes: u64,
    active: HashMap<u32, Item>,
    peak: usize,
    overhead: f64,
    limit: f64,
    rate: Throughput,
    received: bool,
    pub local_decoder: bool,
    invalid: bool,
}
impl Estimate {
    pub fn plan(count: u32, total: u64, restore: bool, remote: bool) -> Self {
        Self {
            count,
            total,
            overhead: if restore {
                1.8
            } else if remote {
                0.8
            } else {
                0.25
            },
            limit: if restore { 20.0 } else { 8.0 },
            ..Self::default()
        }
    }
    pub fn begin(&mut self, index: u32, budget: u64, name: &str, now: f64) {
        if index == 0
            || index > 1_000_000
            || self.active.len() + self.settled.len() >= self.count as usize
            || self.settled.contains(&index)
            || self.active.contains_key(&index)
            || self.active.len() >= 16
        {
            return;
        }
        if budget > self.total {
            self.invalid = true;
            return;
        }
        let overlapped = !self.active.is_empty();
        for peer in self.active.values_mut() {
            peer.overlapped = true;
        }
        self.active.insert(
            index,
            Item {
                name: name.to_owned(),
                budget,
                begin: now,
                io: 0.0,
                overlapped,
                last_io: None,
                stream: None,
                committed: HashMap::new(),
            },
        );
        self.peak = self.peak.max(self.active.len());
    }
    pub fn serial_app(&mut self, index: u32, name: &str, now: f64) {
        if let Some(&prior) = self.active.keys().next() {
            if index <= prior {
                return;
            }
            self.finish(prior, now);
        }
        self.begin(index, 0, name, now);
    }
    pub fn app_index(&self, pkg: &str) -> Option<u32> {
        self.active
            .iter()
            .find_map(|(&id, item)| (item.name == pkg).then_some(id))
    }
    pub fn finish(&mut self, index: u32, now: f64) {
        let Some(item) = self.active.remove(&index) else {
            return;
        };
        if item.stream.is_some() {
            self.rate.tick(now);
            self.rate.streams = self.rate.streams.saturating_sub(1);
        }
        // A skipped item, a prefetch hit or a failed open is not an I/O sample.
        // In a pool we may wait for an entire wave before the owner finalizes
        // the row. Never learn that wait as per-app installation time.
        if let Some(last) = item.last_io {
            let until = if item.overlapped { last } else { now };
            let observed = item.non_io(until).clamp(0.05, self.limit);
            self.overhead = self.overhead * 0.8 + observed * 0.2;
        }
        self.settled.insert(index);
        self.finished_bytes = self.finished_bytes.saturating_add(item.budget);
        self.invalid |= self.finished_bytes > self.total;
    }
    pub fn items(&self) -> u32 {
        self.count
    }
    pub fn live_bytes(&self) -> u64 {
        self.active
            .values()
            .fold(0u64, |sum, i| sum.saturating_add(i.live()))
    }
    pub fn archive_live(&self) -> u64 {
        self.active
            .values()
            .filter_map(|i| i.stream.as_ref())
            .fold(0u64, |sum, s| sum.saturating_add(s.bytes))
    }
    pub fn warming(&self) -> bool {
        self.total > self.finished_bytes && !self.invalid && self.rate.rate().is_none()
    }
    pub fn awaiting_interval(&self) -> bool {
        // The initial decoder read includes startup. A single small read
        // cannot establish a transfer rate. Wait for a measured interval
        // or a completed stream with representative input.
        !self.received
            && !self.invalid
            && self.total > self.finished_bytes
            && self.rate.recent.front().zip(self.rate.recent.back()).is_none_or(
                |(first, last)| last.0 <= first.0,
            )
    }
    pub fn ready(&self) -> bool {
        self.total > 0 && self.rate.rate().is_some() && !self.invalid
    }
    // A serial final archive can run for seconds between receipt and commit
    // without emitting a tar sample. Count down its own estimated I/O only
    // when less than one displayed second remains in other archives.
    pub fn unreported_io(&self, now: f64, remaining: u64, attempt: i64) -> f64 {
        if self.peak != 1 {
            return 0.0;
        }
        let Some(stream) = self.active.values().next().and_then(|item| item.stream.as_ref()) else {
            return 0.0;
        };
        if stream.attempt != attempt || stream.bytes != 0 {
            return 0.0;
        }
        let Some(rate) = self.rate.rate() else {
            return 0.0;
        };
        if stream.total > remaining || (remaining - stream.total) as f64 >= rate {
            return 0.0;
        }
        (now - stream.begin).max(0.0).min(stream.total as f64 / rate)
    }
    // For a mixed serial job, tar reading the first APK can outrun the
    // compressor and filesystem. Use the completed archive duration, not
    // that burst, as the initial sample. A long APK still gets a live ETA.
    pub fn initial_apk(&self, now: f64) -> bool {
        self.active.values().next().and_then(|i| i.stream.as_ref())
            .is_some_and(|s| s.key == "apk" && now - s.begin < 6.0)
    }
    pub fn mixed_io_reserve(&self, remaining: u64) -> f64 {
        let Some(item) = self.active.values().next() else { return 0.0; };
        let Some(&apk) = item.committed.get("apk") else { return 0.0; };
        if apk == 0 || item.committed.len() != 1 || self.peak != 1 { return 0.0; }
        // Local mixed runs measured 1.5–1.8x the time per byte packing
        // app data vs an APK. Apply a conservative seed only to remaining
        // I/O. It expires as soon as an APK's worth of real data arrives.
        let weight = (1.0 - self.archive_live() as f64 / apk as f64).max(0.0);
        self.rate.rate().map_or(0.0, |r| 0.6 * weight * remaining as f64 / r)
    }
    pub fn archive_event(&mut self, key: &str, attempt: i64, stage: &str, budget: u64, now: f64) {
        let Some((pkg, entry)) = key.split_once('/') else {
            return;
        };
        if let Some(idx) = self.app_index(pkg) {
            let action = if stage == "success" { "end" } else { stage };
            self.stream(idx, entry, attempt, action, 0, budget, now);
        }
    }
    pub fn fallback_rate(&self, done: f64, time: f64, completed: u32) -> Option<f64> {
        if done <= 0.0 || time <= 0.0 {
            return None;
        }
        let fixed = self.overhead * completed as f64 / self.peak.max(1) as f64;
        Some(done / (time - fixed.min(time * 0.8)))
    }
    pub fn fixed(&self, completed: u32) -> f64 {
        self.count.saturating_sub(completed) as f64 * self.overhead / self.peak.max(1) as f64
    }
    pub fn stream(
        &mut self,
        index: u32,
        key: &str,
        attempt: i64,
        stage: &str,
        bytes: u64,
        total: u64,
        now: f64,
    ) -> bool {
        let Some(item) = self.active.get_mut(&index) else {
            return false;
        };
        if key.is_empty()
            || key.len() > 128
            || total == 0
            || bytes > total
            || (item.budget > 0 && total > item.budget)
            || item.committed.contains_key(key)
        {
            return false;
        }
        if matches!(stage, "begin" | "stream") {
            if item.stream.is_some() || item.committed.len() >= 256 {
                return false;
            }
            self.rate.tick(now);
            self.rate.streams += 1;
            item.stream = Some(Stream {
                key: key.into(),
                attempt,
                projected: stage == "stream",
                begin: now,
                total,
                bytes: 0,
            });
            return true;
        }
        let Some(active) = item.stream.as_mut() else {
            return false;
        };
        if active.key != key
            || active.total != total
            || active.attempt != attempt
            || !matches!(stage, "progress" | "failed" | "end")
        {
            return false;
        }
        let pos = match stage {
            "end" => total,
            "failed" => active.bytes,
            _ if bytes <= active.bytes => return false,
            _ => bytes,
        };
        // A decoded percentage estimates the remaining fraction, not the
        // actual compressed throughput. Only completed input trains that rate.
        if !active.projected {
            self.rate.tick(now);
            // The local decoder can prefetch a pipeful and then wait for
            // admission/clear. Start its first measured interval at that
            // sample, charging the startup gap to the item instead of I/O.
            let first_read = self.local_decoder && self.peak == 1 && !self.received
                && self.rate.recent.is_empty() && self.rate.bytes == 0.0 && active.bytes == 0;
            // A small leading app may fit entirely in one read per archive.
            // Its admission wait would be extrapolated over 100x across the
            // batch. Commit the bytes normally and charge that wait to setup.
            if first_read && pos == total && self.count > 1 && item.budget > 0
                && self.finished_bytes.saturating_add(item.budget) <= self.total / 100
            {
                self.rate.seconds = 0.0;
                active.begin = now;
            } else if first_read && stage == "progress" && pos <= total / 100
                && now - active.begin >= 0.2 {
                self.rate.seconds = 0.0;
                self.rate.recent.push_back((0.0, 0.0));
                active.begin = now;
            } else {
                self.rate.record(pos - active.bytes);
            }
        } else if stage != "progress" {
            self.rate.tick(now);
            if stage == "end" {
                self.rate.record(total);
            }
        }
        active.bytes = pos;
        if stage != "progress" {
            item.io += (now - active.begin).max(0.0);
            item.stream = None;
            self.rate.streams = self.rate.streams.saturating_sub(1);
            if stage == "end" {
                self.received |= self.rate.bytes > 0.0;
                item.last_io = Some(now);
                item.committed.insert(key.to_owned(), total);
            }
        }
        true
    }
    pub fn archive_progress(&mut self, idx: u32, key: &str, bytes: u64, now: f64) {
        let Some(stream) = self.active.get(&idx).and_then(|i| i.stream.as_ref()) else {
            return;
        };
        self.stream(
            idx,
            key,
            stream.attempt,
            "progress",
            bytes,
            stream.total,
            now,
        );
    }
    pub fn decoder_fraction(&mut self, percent: f64, now: f64) {
        if self.active.len() != 1 || !(0.0..100.0).contains(&percent) {
            return;
        }
        let Some((&index, item)) = self.active.iter().next() else {
            return;
        };
        let Some(stream) = item.stream.as_ref().filter(|s| s.projected) else {
            return;
        };
        let bytes = ((percent / 100.0) * stream.total as f64) as u64;
        let key = stream.key.clone();
        self.archive_progress(index, &key, bytes, now);
    }
    pub fn media_io(&mut self, phase: &str, now: f64) -> bool {
        let Some((&idx, item)) = self.active.iter().next() else {
            return false;
        };
        self.stream(idx, "media", 0, phase, 0, item.budget, now)
    }
    pub fn media_progress(&mut self, bytes: u64, now: f64) {
        let Some((&idx, item)) = self.active.iter().next() else {
            return;
        };
        let total = item.budget;
        if total == 0 || bytes == 0 || bytes > total.saturating_add(total / 10) {
            return;
        }
        self.stream(idx, "media", 0, "progress", bytes.min(total), total, now);
    }
    pub fn item_event(&mut self, index: u32, budget: u64, stage: &str, now: f64) {
        match stage {
            "begin" => self.begin(index, budget, "", now),
            "end" if self.active.get(&index).is_some_and(|i| i.budget == budget) => {
                self.finish(index, now);
            }
            _ => (),
        }
    }
    pub fn estimate(&self, now: f64, tail: f64, backup: Option<(u64, u32)>) -> Option<f64> {
        if self.invalid || self.count == 0 || self.total == 0 {
            return None;
        }
        let (remaining, completed) = backup.unwrap_or_else(|| {
            (
                self.total
                    .saturating_sub(self.finished_bytes)
                    .saturating_sub(self.live_bytes()),
                self.settled.len() as u32,
            )
        });
        let left = self.count.saturating_sub(completed);
        if left == 0 && remaining == 0 {
            return Some(tail.max(1.0));
        }
        let lanes = self.peak.max(1).min(left.max(1) as usize) as f64;
        let paid = self
            .active
            .values()
            .map(|i| i.non_io(now).min(self.overhead))
            .sum::<f64>();
        let fixed = (left as f64 * self.overhead - paid).max(0.0) / lanes;
        let io = if remaining == 0 {
            0.0
        } else {
            remaining as f64 / self.rate.rate()?
        };
        let seconds = io + fixed + tail;
        (seconds.is_finite() && seconds < u64::MAX as f64).then_some(seconds.max(1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tiny_local_restore_prefix_waits_for_an_actual_transfer_interval() {
        let mut e = Estimate::plan(4, 672_490_260, true, false);
        e.local_decoder = true;
        e.begin(1, 1_809_144, "", 0.0);
        e.stream(1, "user", 1, "begin", 0, 1_809_044, 0.69);
        e.stream(1, "user", 1, "progress", 1_809_044, 1_809_044, 5.51);
        assert!(e.warming());
        e.stream(1, "user", 1, "end", 1_809_044, 1_809_044, 5.6);
        e.stream(1, "user_de", 2, "begin", 0, 100, 5.78);
        e.stream(1, "user_de", 2, "end", 100, 100, 6.32);
        assert_eq!(e.live_bytes(), 1_809_144);
        e.finish(1, 6.45);
        assert_eq!(e.finished_bytes, 1_809_144);
        assert!(e.warming() && e.estimate(6.45, 1.0, None).is_none());
        e.begin(2, 437_994_583, "", 6.45);
        e.stream(2, "user", 3, "begin", 0, 437_994_313, 6.98);
        e.stream(2, "user", 3, "progress", 1_966_125, 437_994_313, 9.50);
        assert!(e.awaiting_interval());
        e.stream(2, "user", 3, "progress", 27_918_975, 437_994_313, 9.75);
        assert!(!e.awaiting_interval());
        assert_eq!(e.rate.rate(), Some(103_811_400.0));
        assert!(e.estimate(9.75, 1.0, None).is_some_and(|v| (10.0..16.0).contains(&v)));
    }
    #[test]
    fn tiny_prefix_filter_only_applies_to_serial_local_decoding() {
        for (local, parallel, bytes) in [(false, false, 1), (true, true, 1), (true, false, 11)] {
            let mut e = Estimate::plan(2, 1000, true, !local);
            e.local_decoder = local;
            e.begin(1, bytes, "", 0.0);
            if parallel {
                e.begin(2, 1000 - bytes, "", 0.0);
            }
            e.stream(1, "user", 1, "begin", 0, bytes, 1.0);
            e.stream(1, "user", 1, "end", bytes, bytes, 2.0);
            assert_eq!(e.rate.rate(), Some(bytes as f64));
            assert!(!e.awaiting_interval());
        }
    }
    #[test]
    fn unreported_time_is_bounded_to_the_current_final_serial_archive() {
        let mut e = Estimate::plan(2, 10_000, false, false);
        e.serial_app(1, "com.a", 1.0);
        e.archive_event("com.a/apk", 1, "begin", 1000, 1.0);
        assert_eq!(e.unreported_io(3.0, 1000, 1), 0.0); // no measured rate
        e.archive_event("com.a/apk", 1, "success", 1000, 11.0);
        e.archive_event("com.a/user", 2, "begin", 1000, 12.0);
        assert_eq!(e.unreported_io(15.0, 9000, 2), 0.0); // more I/O after this item
        assert_eq!(e.unreported_io(15.0, 1001, 1), 0.0);
        assert_eq!(e.unreported_io(15.0, 1001, 2), 3.0);
        assert_eq!(e.unreported_io(99.0, 1001, 2), 10.0);
        assert_eq!(e.archive_live(), 0); // projection never credits actual throughput
        e.archive_progress(1, "user", 10, 15.0);
        assert_eq!(e.unreported_io(16.0, 1001, 2), 0.0);
    }

    #[test]
    fn eta_overhead_defaults_and_bounded_learning() {
        let mut e = Estimate::plan(3, 3000, false, true);
        assert_eq!(e.fixed(2), 0.8);
        assert_eq!(Estimate::plan(2, 2000, false, false).fixed(1), 0.25);
        assert_eq!(Estimate::plan(2, 2000, true, false).fixed(1), 1.8);
        e.begin(1, 1000, "a", 1.0);
        e.stream(1, "data", 1, "begin", 0, 1000, 201.0);
        e.stream(1, "data", 1, "end", 1000, 1000, 211.0);
        e.finish(1, 211.0);
        assert!((e.fixed(2) - 2.24).abs() < 1e-6);
        assert_eq!(e.rate.rate(), Some(100.0));
    }
    #[test]
    fn eta_wave_wait_is_not_setup_and_failed_input_never_commits() {
        let mut e = Estimate::plan(4, 4000, true, false);
        for id in 1..=2 {
            e.begin(id, 1000, "", 1.0);
            e.stream(id, "data", 1, "begin", 0, 1000, 2.8);
        }
        e.stream(1, "data", 1, "end", 1000, 1000, 3.8);
        e.stream(2, "data", 1, "progress", 500, 1000, 32.8);
        e.stream(2, "data", 1, "failed", 0, 1000, 42.8);
        assert_eq!(e.live_bytes(), 1000);
        e.stream(2, "data", 2, "begin", 0, 1000, 42.8);
        e.stream(2, "data", 2, "end", 1000, 1000, 62.8);
        e.finish(1, 62.8);
        e.finish(2, 62.8);
        assert!((e.overhead - 1.8).abs() < 1e-6);
        assert_eq!(e.finished_bytes, 2000);
        assert!((e.rate.seconds - 60.0).abs() < 1e-6);
    }

    #[test]
    fn eta_projection_never_trains_byte_rate() {
        let mut e = Estimate::plan(2, 2000, true, true);
        e.begin(1, 1000, "", 1.0);
        e.stream(1, "data", 2, "stream", 0, 1000, 2.0);
        e.decoder_fraction(95.0, 2.5);
        assert_eq!(e.live_bytes(), 950);
        assert_eq!(e.rate.rate(), None);
        e.stream(1, "data", 2, "end", 1000, 1000, 12.0);
        assert_eq!(e.rate.rate(), Some(100.0));
    }
}
