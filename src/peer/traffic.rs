//! P2P payload accounting and a shared, per-direction transmission schedule.
//! A new connection never gets a separate bandwidth allowance. HTTP playback,
//! discovery and protocol frames are intentionally outside these counters.
use super::*;
use std::collections::VecDeque;

#[derive(Serialize, Deserialize, Default, Copy, Clone, PartialEq)]
pub(super) struct Counters {
    pub sent: u64,
    pub received: u64,
}
impl Counters {
    fn add(&mut self, upload: bool, bytes: u64) {
        let value = if upload {
            &mut self.sent
        } else {
            &mut self.received
        };
        *value = value.saturating_add(bytes);
    }
}
#[derive(Default)]
pub(super) struct Window(VecDeque<(Instant, Counters)>);
impl Window {
    fn add(&mut self, now: Instant, upload: bool, bytes: u64) {
        while self
            .0
            .front()
            .is_some_and(|(t, _)| now.saturating_duration_since(*t) >= Duration::from_secs(1))
        {
            self.0.pop_front();
        }
        if self
            .0
            .back()
            .is_none_or(|(t, _)| now.saturating_duration_since(*t) >= Duration::from_millis(50))
        {
            self.0.push_back((now, Counters::default()));
        }
        if let Some((_, counter)) = self.0.back_mut() {
            counter.add(upload, bytes)
        }
    }
    pub fn rate(&self, now: Instant) -> Counters {
        let mut counter = Counters::default();
        for (time, c) in &self.0 {
            if now.saturating_duration_since(*time) < Duration::from_secs(1) {
                counter.add(true, c.sent);
                counter.add(false, c.received);
            }
        }
        counter
    }
}
#[derive(Default)]
struct Schedule {
    next: Option<Instant>,
    limit: u32,
}
impl Schedule {
    fn deadline(&mut self, now: Instant, bytes: usize, limit: u32) -> Instant {
        if limit != self.limit {
            self.limit = limit;
            self.next = None;
        }
        if limit == 0 || bytes == 0 {
            return now;
        }
        let spacing =
            Duration::from_nanos((bytes as u64 * 1_000_000_000).div_ceil(limit as u64 * 1024));
        let due = self.next.unwrap_or(now).max(now) + spacing;
        self.next = Some(due);
        due
    }
}
pub(super) struct Traffic {
    total: Counters,
    current: Counters,
    saved: Counters,
    last: Instant,
    window: Window,
    up: Schedule,
    down: Schedule,
}
impl Traffic {
    pub fn load(dir: &Path) -> Self {
        let total = library::bytes_limited(&dir.join("traffic.json"), 512)
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or_default();
        Self {
            total,
            current: Counters::default(),
            saved: total,
            last: Instant::now(),
            window: Window::default(),
            up: Schedule::default(),
            down: Schedule::default(),
        }
    }
    pub fn summary(&self, now: Instant) -> Value {
        let r = self.window.rate(now);
        json!({"up":self.total.sent,"down":self.total.received,
            "session_up":self.current.sent,"session_down":self.current.received,
            "up_rate":r.sent,"down_rate":r.received})
    }
}
impl Node {
    fn access(&self, s: &State, peer: &str, upload: Option<&str>, tag: u64) -> Result<u32> {
        if let Some(file) = upload {
            if !s.allowed(peer, true)
                || !s.cfg.shared.contains_key(file)
                || self.epoch.load(Ordering::Acquire) != tag
            {
                return Err(DENIED);
            }
            Ok(s.cfg.up_limit)
        } else {
            if !s.allowed(peer, false)
                || s.progress.as_ref().is_none_or(|p| {
                    p.task != tag
                        || p.generation
                            .is_some_and(|g| !super::super::sources::current(g))
                })
            {
                return Err(OFF);
            }
            Ok(s.cfg.down_limit)
        }
    }
    fn throttle(&self, peer: &str, upload: Option<&str>, bytes: usize, tag: u64) -> Result<()> {
        // Recheck permissions while sleeping and before each encrypted block.
        // No mutex is held while waiting or accessing a socket.
        let mut reservation = None;
        loop {
            let now = Instant::now();
            let due = {
                let mut s = self.state.lock().unwrap();
                let limit = self.access(&s, peer, upload, tag)?;
                if bytes == 0 {
                    return Ok(());
                }
                if let Some((_, due)) = reservation.filter(|(old, _)| *old == limit) {
                    due
                } else {
                    let queue = if upload.is_some() {
                        &mut s.traffic.up
                    } else {
                        &mut s.traffic.down
                    };
                    let due = queue.deadline(now, bytes, limit);
                    reservation = Some((limit, due));
                    due
                }
            };
            if due <= now {
                return Ok(());
            }
            thread::sleep((due - now).min(Duration::from_millis(60)));
        }
    }
    pub(super) fn allow_send(&self, peer: &str, id: &str, bytes: usize, epoch: u64) -> Result<()> {
        self.throttle(peer, Some(id), bytes, epoch)
    }
    pub(super) fn allow_receive(&self, peer: &str, bytes: usize, task: u64) -> Result<()> {
        self.throttle(peer, None, bytes, task)
    }
    pub(super) fn count(&self, peer: &str, sent: bool, n: usize) {
        let now = Instant::now();
        let n = n as u64;
        let due = {
            let mut s = self.state.lock().unwrap();
            if !s.trusted(peer) {
                return;
            }
            let p = s.presence.entry(peer.into()).or_default();
            if sent {
                p.up = p.up.saturating_add(n)
            } else {
                p.down = p.down.saturating_add(n)
            }
            p.window.add(now, sent, n);
            p.seen = Some(now);
            s.traffic.total.add(sent, n);
            s.traffic.current.add(sent, n);
            s.traffic.window.add(now, sent, n);
            s.traffic.last.elapsed() >= Duration::from_secs(10)
        };
        if due {
            let _ = self.flush_counters();
        }
    }
    fn store_counters(&self, c: Counters) -> Result<()> {
        fs::create_dir_all(&self.dir).map_err(|_| IO)?;
        atomic(
            &self.dir.join("traffic.json"),
            &serde_json::to_vec(&c).map_err(|_| IO)?,
        )
        .map_err(|_| IO)?;
        let mut s = self.state.lock().unwrap();
        s.traffic.saved = c;
        s.traffic.last = Instant::now();
        Ok(())
    }
    pub(super) fn flush_counters(&self) -> Result<()> {
        let _guard = self.counters_io.lock().unwrap();
        let c = {
            let s = self.state.lock().unwrap();
            if s.traffic.total == s.traffic.saved {
                return Ok(());
            }
            s.traffic.total
        };
        self.store_counters(c)
    }
    pub(super) fn reset_counters(&self) -> Result<()> {
        let _guard = self.counters_io.lock().unwrap();
        {
            let mut s = self.state.lock().unwrap();
            for p in s.presence.values_mut() {
                p.up = 0;
                p.down = 0;
                p.window = Window::default()
            }
            s.traffic.window = Window::default();
            s.traffic.total = Counters::default();
            s.traffic.current = Counters::default();
        }
        self.store_counters(Counters::default())?;
        self.notice("已清零互联流量，文件与限速设置不变");
        Ok(())
    }
    pub(super) fn limit(&self, id: &str, value: u64) -> Result<()> {
        let v = u32::try_from(value).map_err(|_| BAD)?;
        self.edit(|c| {
            match id {
                "up_limit" | "down_limit" => {
                    if v != 0 && !(64..=65536).contains(&v) {
                        return Err("限速应为 64 至 65536 KiB/s，0 表示不限");
                    }
                    if id == "up_limit" {
                        c.up_limit = v
                    } else {
                        c.down_limit = v
                    }
                }
                "connections" if (1..=12).contains(&v) => c.connections = v as usize,
                "quota" if [0, 1, 2, 4, 8, 16].contains(&v) => {
                    c.quota = v;
                    library::check_space(c, 0)?;
                }
                _ => return Err("传输参数超出范围"),
            }
            Ok(())
        })?;
        if id == "connections" {
            self.notice("连接数设置已保存，已有连接完成后生效")
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_directions_are_independent_and_connections_share_one_rate() {
        let now = Instant::now();
        let mut up = Schedule::default();
        let mut down = Schedule::default();
        assert_eq!(
            up.deadline(now, 32 * 1024, 64) - now,
            Duration::from_millis(500)
        );
        assert_eq!(
            up.deadline(now, 32 * 1024, 64) - now,
            Duration::from_secs(1)
        );
        assert_eq!(
            down.deadline(now, 32 * 1024, 256) - now,
            Duration::from_millis(125)
        );
        assert_eq!(up.deadline(now, 32 * 1024, 0), now);
        assert_eq!(
            up.deadline(now, 32 * 1024, 512) - now,
            Duration::from_micros(62500)
        );
    }
    #[test]
    fn rolling_rates_decay_and_do_not_retain_history() {
        let now = Instant::now();
        let mut window = Window::default();
        for ms in 0..1000 {
            window.add(now + Duration::from_millis(ms), ms % 2 == 0, 5);
        }
        assert!(window.0.len() <= 20);
        assert_eq!(window.rate(now + Duration::from_millis(999)).sent, 2500);
        assert_eq!(window.rate(now + Duration::from_millis(999)).received, 2500);
        assert_eq!(window.rate(now + Duration::from_secs(2)).sent, 0);
    }
}
