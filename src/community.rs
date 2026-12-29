//! Ephemeral summaries. Private contacts and the public network use separate hubs.
//! The wire type has no free-form fields and cannot carry URLs, track IDs or credentials.
use super::sources::Outcome;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
const PUBLIC: usize = 4;
const MAX_SAMPLES: usize = 64;
const LOCAL_TTL: Duration = Duration::from_secs(30 * 60);
const PEER_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Stat {
    attempts: u8,
    ok: u8,
    // Mean time to playable data rounded to 250ms and capped at one minute.
    ticks: u8,
}
impl Stat {
    fn valid(self) -> bool {
        self == Self::default()
            || (3..=MAX_SAMPLES as u8).contains(&self.attempts)
                && self.ok <= self.attempts
                && self.ticks <= 240
                && (self.ok > 0 || self.ticks == 0)
    }
}
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Report {
    sources: [Stat; PUBLIC],
}
#[derive(Default)]
struct State {
    enabled: bool,
    local: [VecDeque<(Instant, Option<u64>)>; PUBLIC],
    received: BTreeMap<[u8; 32], (Instant, Report)>,
}
#[derive(Default)]
pub(crate) struct Hub(Mutex<State>);
pub(crate) static GLOBAL: LazyLock<Arc<Hub>> = LazyLock::new(Default::default);

impl Hub {
    pub fn enable(&self, on: bool) {
        let mut s = self.0.lock().unwrap();
        if !on {
            *s = State::default()
        } else {
            s.enabled = true
        }
    }
    pub fn enabled(&self) -> bool {
        self.0.lock().unwrap().enabled
    }
    pub fn forget(&self, peer: &[u8; 32]) {
        self.0.lock().unwrap().received.remove(peer);
    }
    pub(super) fn record(&self, id: usize, outcome: Outcome, start: Instant, ready: Instant) {
        if id >= PUBLIC || !matches!(outcome, Outcome::Failed | Outcome::Success) {
            return;
        }
        let mut s = self.0.lock().unwrap();
        if !s.enabled {
            return;
        }
        let q = &mut s.local[id];
        if q.len() >= MAX_SAMPLES {
            q.pop_front();
        }
        let ms = ready
            .saturating_duration_since(start)
            .as_millis()
            .min(60000) as u64;
        q.push_back((ready, (outcome == Outcome::Success).then_some(ms)))
    }
    pub fn report(&self, now: Instant) -> Option<Report> {
        let mut s = self.0.lock().unwrap();
        if !s.enabled {
            return None;
        }
        let mut report = Report::default();
        for (q, stat) in s.local.iter_mut().zip(&mut report.sources) {
            q.retain(|(at, _)| now.saturating_duration_since(*at) < LOCAL_TTL);
            if q.len() < 3 {
                continue;
            }
            let ok = q.iter().filter_map(|(_, n)| *n);
            let count = ok.clone().count();
            let ticks = if count == 0 {
                0
            } else {
                (ok.sum::<u64>() / count as u64 + 125) / 250
            };
            *stat = Stat {
                attempts: q.len() as u8,
                ok: count as u8,
                ticks: ticks as u8,
            };
        }
        Some(report)
    }
    pub fn accept(&self, peer: [u8; 32], report: Report, now: Instant) -> bool {
        if !report.sources.iter().all(|s| s.valid()) {
            return false;
        }
        let mut s = self.0.lock().unwrap();
        if !s.enabled {
            return false;
        }
        s.received
            .retain(|_, (at, _)| now.saturating_duration_since(*at) < PEER_TTL);
        if !s.received.contains_key(&peer) && s.received.len() >= 32 {
            return false;
        }
        s.received.insert(peer, (now, report));
        true
    }
    // One vote per device, irrespective of the number of tracks it played.
    fn summary(&self, id: usize, now: Instant) -> Option<(usize, u32, u32)> {
        if id >= PUBLIC {
            return None;
        }
        let mut s = self.0.lock().unwrap();
        if !s.enabled {
            return None;
        }
        s.received
            .retain(|_, (at, _)| now.saturating_duration_since(*at) < PEER_TTL);
        let mut rates = Vec::new();
        let mut speeds = Vec::new();
        for (_, r) in s.received.values() {
            let st = r.sources[id];
            if st.attempts == 0 {
                continue;
            }
            rates.push(u32::from(st.ok) * 100 / u32::from(st.attempts));
            if st.ok > 0 {
                speeds.push(u32::from(st.ticks) * 250)
            }
        }
        if rates.is_empty() {
            return None;
        }
        rates.sort_unstable();
        speeds.sort_unstable();
        Some((
            rates.len(),
            rates[rates.len() / 2],
            speeds.get(speeds.len() / 2).copied().unwrap_or(0),
        ))
    }
    // Small tie breaker only. Never overrides a track preference, disables a
    // source, starts an extra probe or removes a locally usable fallback.
    // Only prefer another default gateway on a substantial consensus.
    // Requires the same minimum sample count on both sides; missing data
    // cannot make a gateway look reliable.
    pub fn prefer(&self, candidate: usize, current: usize, now: Instant) -> bool {
        let (Some((a, good, fast)), Some((b, old, slow))) =
            (self.summary(candidate, now), self.summary(current, now))
        else {
            return false;
        };
        a >= 2 && b >= 2 && good >= 60 && (good >= old + 20 || (good >= old && fast + 500 < slow))
    }
    pub fn penalty(&self, id: usize, now: Instant) -> u64 {
        let Some((peers, rate, ms)) = self.summary(id, now) else {
            return 0;
        };
        let cap = if peers >= 3 { 1250 } else { 500 };
        u64::from(((100 - rate) * 10 + ms / 8).min(cap))
    }
    // Public feedback is only comparative: unknown routes cannot jump
    // ahead of a working route simply because they lack measurements.
    pub fn comparative_penalty(&self, id: usize, now: Instant) -> u64 {
        let Some((_, rate, ms)) = self.summary(id, now) else {
            return 0;
        };
        if rate >= 80 && ms <= 2000 {
            return 0;
        }
        self.penalty(id, now)
    }
    pub fn label(&self, id: usize, now: Instant) -> String {
        match self.summary(id, now) {
            None => String::new(),
            Some((n, 0, _)) => format!(" · 社区 {n} 台 · 暂无成功"),
            Some((n, rate, ms)) => format!(" · 社区 {n} 台 · {rate}% · {ms} ms"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opt_in_threshold_expiry_and_no_library_metadata() {
        let a = Hub::default();
        let b = Hub::default();
        let now = Instant::now();
        assert!(a.report(now).is_none());
        a.enable(true);
        for i in 0..7 {
            for _ in 0..4 {
                a.record(i, Outcome::NoMatch, now, now);
                a.record(i, Outcome::Neutral, now, now);
            }
        }
        for i in 4..7 {
            for _ in 0..4 {
                a.record(i, Outcome::Success, now, now)
            }
        }
        for _ in 0..2 {
            a.record(1, Outcome::Failed, now, now)
        }
        assert_eq!(a.report(now).unwrap().sources, [Stat::default(); 4]);
        a.record(1, Outcome::Success, now - Duration::from_millis(960), now);
        let payload = a.report(now).unwrap();
        assert_eq!(
            payload.sources[1],
            Stat {
                attempts: 3,
                ok: 1,
                ticks: 4
            }
        );
        assert!(!b.accept([1; 32], payload.clone(), now));
        b.enable(true);
        for _ in 0..8 {
            assert!(b.accept([1; 32], payload.clone(), now))
        }
        assert_eq!(b.summary(1, now), Some((1, 33, 1000)));
        assert_eq!(b.report(now).unwrap().sources, [Stat::default(); 4]);
        assert_eq!(b.penalty(1, now), 500);
        assert_eq!(b.penalty(1, now + PEER_TTL), 0);
        assert_eq!(
            a.report(now + LOCAL_TTL).unwrap().sources,
            [Stat::default(); 4]
        );
        a.enable(false);
        assert!(a.report(now).is_none());
        let mut invalid = payload;
        invalid.sources[0] = Stat {
            ok: 4,
            attempts: 3,
            ticks: 5,
        };
        assert!(!b.accept([2; 32], invalid.clone(), now));
        assert!(serde_json::from_value::<Report>(
            serde_json::json!({"sources":invalid.sources,"song":"x"})
        )
        .is_err());
    }
    #[test]
    fn peer_reports_are_revocable_and_cannot_accumulate() {
        let a = Hub::default();
        let b = Hub::default();
        let now = Instant::now();
        a.enable(true);
        b.enable(true);
        for _ in 0..128 {
            a.record(0, Outcome::Failed, now, now)
        }
        let p = a.report(now).unwrap();
        assert_eq!(p.sources[0].attempts, 64);
        for i in 1..4 {
            assert!(b.accept([i; 32], p.clone(), now))
        }
        assert_eq!(b.penalty(0, now), 1000);
        b.forget(&[1; 32]);
        assert_eq!(b.summary(0, now).unwrap().0, 2);
        b.enable(false);
        b.enable(true);
        assert!(b.summary(0, now).is_none());
    }
}
