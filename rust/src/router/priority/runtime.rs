use super::*;

struct State {
    active: Option<Node>,
    selected_at: u64,
    switches: Vec<u64>,
    failures: u32,
    delays: Vec<u64>,
    retained: &'static str,
    choice: &'static str,
    health: Health,
    next: u64,
    recovery: u64,
    pending: recovery::Recovery<String>,
    fastest: u64,
}
impl State {
    fn new(g: &Group, time: u64) -> Self {
        Self {
            active: None,
            selected_at: 0,
            switches: vec![],
            failures: 0,
            delays: Vec::with_capacity(3),
            retained: "",
            choice: "",
            health: Health::default(),
            next: time,
            recovery: time.saturating_add(g.recovery),
            pending: Default::default(),
            fastest: time.saturating_add(g.fastest),
        }
    }
    fn tag(&self) -> &str {
        self.active.as_ref().map_or("", |n| n.tag.as_str())
    }
    fn level(&self) -> usize {
        self.active.as_ref().map_or(0, |n| n.level)
    }
    fn switch(
        &mut self,
        g: &Group,
        probes: &mut impl Probes,
        time: u64,
        selected: Option<Node>,
        reason: &'static str,
    ) -> bool {
        let Some(node) = selected else { return false };
        if self.tag() != node.tag {
            if !probes.switch(&g.tag, &node.tag) {
                report(
                    "warn",
                    &format!("failed to switch {} to {}", g.tag, node.tag),
                );
                return false;
            }
            if g.policy().is_some() && self.active.is_some() {
                self.switches.push(time)
            }
            self.pending.reset();
            self.selected_at = time;
            self.choice = reason;
            self.retained = "";
            self.failures = 0;
            self.delays.clear();
        }
        self.active = Some(node);
        true
    }
    fn measure(
        &mut self,
        g: &Group,
        tag: &str,
        probes: &mut impl Probes,
        time: u64,
        fallback: &mut Option<Node>,
    ) -> Option<u64> {
        let result = self.health.check(g, tag, probes, time);
        if g.policy().is_none() || tag == self.tag() {
            return result;
        }
        let v = &self.health.observations[tag];
        if result.is_some() && v["app_check"] == "success" {
            return result;
        }
        if fallback.is_none() && (result.is_some() || v["reason"] == "app_check_failed") {
            if let Some(level) = g.levels.iter().position(|l| l.iter().any(|n| n == tag)) {
                *fallback = Some(Node {
                    tag: tag.into(),
                    delay: v.number("delay", 0) as u64,
                    level,
                })
            }
        }
        None
    }
    fn limit(&mut self, g: &Group, time: u64) -> &'static str {
        let Some(policy) = g.policy() else { return "" };
        self.switches.retain(|at| time.saturating_sub(*at) < 3600);
        if time.saturating_sub(self.selected_at) < policy.number("hold", 300) as u64 {
            "minimum_hold"
        } else if self.switches.len() >= policy.number("switches", 3) as usize {
            "switch_limit"
        } else {
            ""
        }
    }
    fn tick(&mut self, g: &Group, probes: &mut impl Probes, time: u64) {
        let limited = self.limit(g, time);
        let policy = g.policy().is_some();
        let mut fallback = None;
        if time >= self.next {
            self.next = time.saturating_add(g.active);
            if self.active.is_none() {
                let selected = g.select(0..=usize::MAX, "", |tag| {
                    self.measure(g, tag, probes, time, &mut fallback)
                });
                let reason = if selected.is_some() {
                    "initial"
                } else {
                    "transport_fallback"
                };
                self.switch(g, probes, time, selected.or(fallback), reason);
                return;
            }
            let tag = self.tag().to_string();
            let delay = self.health.check(g, &tag, probes, time);
            self.retained = "";
            if policy
                && delay.is_none()
                && self.health.observations[&tag]["reason"] == "app_check_failed"
            {
                self.failures = 0;
                if !self
                    .health
                    .app
                    .get(&tag)
                    .is_some_and(|v| v["status"] == "failure")
                {
                    self.retained = "awaiting_recovery";
                    return;
                }
                if !limited.is_empty() {
                    self.retained = limited;
                    return;
                }
                let candidate = g.select(0..=usize::MAX, &tag, |t| {
                    self.measure(g, t, probes, time, &mut fallback)
                });
                let why = if candidate.is_some() {
                    "switch_failed"
                } else {
                    "no_verified_alternative"
                };
                if !self.switch(g, probes, time, candidate, "app_degraded") {
                    self.retained = why
                }
                return;
            }
            if let Some(delay) = delay {
                self.failures = 0;
                if self.delays.len() == 3 {
                    self.delays.remove(0);
                }
                self.delays.push(delay);
                let mut sorted = self.delays.clone();
                sorted.sort_unstable();
                if let Some(active) = &mut self.active {
                    active.delay = sorted[sorted.len() / 2]
                }
            } else {
                self.failures = self.failures.saturating_add(1);
                if self.failures >= 2 {
                    self.pending.reset();
                    let start = if policy || g.recovery_threshold > 1 {
                        0
                    } else {
                        self.level()
                    };
                    let selected = g.select(start..=usize::MAX, &tag, |t| {
                        self.measure(g, t, probes, time, &mut fallback)
                    });
                    let reason = if selected.is_some() {
                        "transport_failed"
                    } else {
                        "transport_fallback"
                    };
                    if self.switch(g, probes, time, selected.or(fallback.take()), reason) {
                        self.recovery = time.saturating_add(g.recovery);
                        self.fastest = time.saturating_add(g.fastest)
                    } else if policy {
                        self.retained = "no_available_alternative"
                    } else {
                        self.active = None
                    }
                }
            }
        }
        if policy
            && (!limited.is_empty()
                || self.failures != 0
                || !self.retained.is_empty()
                || self.selected_at == time)
        {
            return;
        }
        if self.level() > 0 && time >= self.recovery {
            let selected = g.select(0..=self.level() - 1, "", |t| {
                self.measure(g, t, probes, time, &mut fallback)
            });
            // Selection performs a fresh transport probe. Only the winner of
            // this scheduled cycle counts, regardless of cached app verdicts.
            let candidate = selected.as_ref().map(|node| node.tag.clone());
            if self.pending.ready(candidate, g.recovery_threshold)
                && self.switch(g, probes, time, selected, "higher_priority")
            {
                self.fastest = time.saturating_add(g.fastest)
            }
            self.recovery = time.saturating_add(g.recovery)
        }
        if self.active.is_some() && self.failures == 0 && g.faster && time >= self.fastest {
            let tag = self.tag().to_string();
            let selected = g.faster(self.level(), &tag, |t| {
                self.measure(g, t, probes, time, &mut fallback)
            });
            if let (Some(current), Some(node)) = (&self.active, selected) {
                if current.delay.saturating_sub(node.delay) >= 50
                    && u128::from(node.delay) * 5 <= u128::from(current.delay) * 4
                {
                    self.switch(g, probes, time, Some(node), "faster");
                }
            }
            self.fastest = time.saturating_add(g.fastest)
        }
    }
}
pub(super) fn worker(mut router: &Router) -> u8 {
    let mut items: Vec<_> = groups()
        .into_iter()
        .map(|g| {
            let state = State::new(&g, uptime());
            (g, state)
        })
        .collect();
    if items.is_empty() {
        return 0;
    }
    let mut last = 0;
    loop {
        let mut changed = false;
        for (g, state) in &mut items {
            let time = uptime();
            if time >= state.next
                || (state.level() > 0 && time >= state.recovery)
                || (g.faster && time >= state.fastest)
            {
                let previous = state.selected_at;
                let active = state.active.is_some();
                state.tick(g, &mut router, time);
                if active && state.selected_at != previous {
                    diagnostics::Controller::Priority.record(state.choice);
                }
                changed = true
            }
        }
        // The dashboard considers health older than 30 seconds stale.
        // Heartbeats keep it fresh without rewriting a large unchanged
        // per-node report on every second between measurements.
        let time = uptime();
        if changed || time.saturating_sub(last) >= 10 {
            let mut report = json!({});
            for (g, state) in &items {
                report[&g.tag] = json!({"active":state.tag(),"failures":state.failures,"choice":state.choice,
                    "selected_uptime":state.selected_at,"retained":state.retained,"nodes":state.health.observations});
                if let Some(status) = state.pending.status(g.recovery_threshold) {
                    report[&g.tag]["recovery"] = status;
                }
            }
            let _ = private_json(health_file(), &json!({"uptime":time,"groups":report}));
            last = time;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Probe {
        a: Option<u64>,
        b: Option<u64>,
        r: Option<u64>,
        status: [&'static str; 2],
        attempts: usize,
        switches: Vec<String>,
    }
    impl Default for Probe {
        fn default() -> Self {
            Self {
                a: Some(300),
                b: Some(100),
                r: None,
                status: ["success", "inconclusive"],
                attempts: 0,
                switches: vec![],
            }
        }
    }
    impl Probes for Probe {
        fn delay(&mut self, _: &Group, tag: &str) -> Option<u64> {
            match tag {
                "A" => self.a,
                "B" => self.b,
                "R" => self.r,
                _ => None,
            }
        }
        fn payload(&mut self, _: &Group, _: &str) -> bool {
            true
        }
        fn app(&mut self, _: &Group, tag: &str) -> Value {
            self.attempts += 1;
            json!({"status":self.status[usize::from(tag=="B")],"bytes":500,"seconds":1.5})
        }
        fn switch(&mut self, _: &str, tag: &str) -> bool {
            self.switches.push(tag.to_owned());
            true
        }
    }
    fn fastest() -> (Group, State, Probe) {
        let group = Group::new(
            &json!({"levels":[{"outbounds":["A","B"]}],"switch_to_faster_same_priority":true,"fastest_check_interval":"5s"}),
            "test",
        );
        let mut state = State::new(&group, 0);
        let mut probes = Probe::default();
        state.tick(&group, &mut probes, 0);
        assert_eq!(state.tag(), "A");
        (group, state, probes)
    }

    #[test]
    fn scheduled_failures_are_independent_of_latency_scans() {
        let (g, mut s, mut p) = fastest();
        p.a = None;
        s.tick(&g, &mut p, 5);
        assert_eq!((s.tag(), s.failures), ("A", 1));
        s.tick(&g, &mut p, 10);
        assert_eq!((s.tag(), s.failures), ("B", 0));
        assert_eq!(p.switches, ["A", "B"]);
        let (g, mut s, mut p) = fastest();
        s.next = 10;
        p.a = None;
        s.tick(&g, &mut p, 5);
        assert_eq!((s.tag(), s.failures), ("A", 0));
        s.tick(&g, &mut p, 10);
        assert_eq!((s.tag(), s.failures), ("A", 1));
        p.a = Some(300);
        s.tick(&g, &mut p, 15);
        assert_eq!((s.tag(), s.failures, s.choice), ("B", 0, "faster"));
    }
    #[test]
    fn latency_requires_both_fifty_ms_and_twenty_percent() {
        for (a, b, tag) in [
            (300, 270, "A"),
            (300, 245, "A"),
            (300, 240, "B"),
            (150, 115, "A"),
            (150, 100, "B"),
        ] {
            let (g, mut s, mut p) = fastest();
            p.a = Some(a);
            p.b = Some(b);
            s.tick(&g, &mut p, 5);
            assert_eq!(s.tag(), tag, "active {a} alternative {b}");
        }
    }
    #[test]
    fn recovery_can_preempt_a_degraded_transport() {
        let (mut g, mut s, mut p) = fastest();
        g.levels.insert(0, vec!["R".into()]);
        s.active.as_mut().unwrap().level = 1;
        p.a = None;
        p.r = Some(350);
        s.tick(&g, &mut p, 15);
        assert_eq!(
            (s.tag(), s.level(), s.failures, s.choice),
            ("R", 0, 0, "higher_priority")
        );
    }
    #[test]
    fn stable_health_requires_distinct_fresh_verdicts() {
        let mut g = Group::new(
            &json!({"app_check":{"url":"https://test.example/data","mode":"enforce","stable":{"failures":2,"recovery":2,"interval":30,"quarantine":60,"switches":1,"hold":100}},"probe_port":1234,"probe_tag":"test","levels":[{"outbounds":["A"]},{"outbounds":["B"]}]}),
            "test",
        );
        let mut s = State::new(&g, 0);
        let mut p = Probe::default();
        s.tick(&g, &mut p, 0);
        p.status[0] = "failure";
        s.tick(&g, &mut p, 30);
        s.tick(&g, &mut p, 35);
        assert_eq!(p.attempts, 2);
        assert_eq!(s.health.app["A"]["failures"], 1);
        s.tick(&g, &mut p, 60);
        assert_eq!((s.tag(), s.retained), ("A", "minimum_hold"));
        s.tick(&g, &mut p, 100);
        assert_eq!(s.retained, "no_verified_alternative");
        p.status[1] = "success";
        s.tick(&g, &mut p, 130);
        assert_eq!((s.tag(), s.choice), ("B", "app_degraded"));
        assert_eq!(s.health.observations["A"]["app_bytes"], 500);
        assert_eq!(s.health.observations["A"]["app_seconds"], 1.5);
        p.status[0] = "success";
        s.tick(&g, &mut p, 240);
        assert_eq!(s.tag(), "B");
        p.b = None;
        s.tick(&g, &mut p, 245);
        s.tick(&g, &mut p, 250);
        assert_eq!((s.tag(), s.choice), ("A", "transport_fallback"));
        p.b = Some(100);
        s.tick(&g, &mut p, 280);
        assert_eq!(s.health.app["A"]["blocked"], false);
        assert_eq!(s.health.app["A"]["successes"], 2);
        p.status[0] = "failure";
        s.tick(&g, &mut p, 310);
        p.status[0] = "inconclusive";
        s.tick(&g, &mut p, 340);
        assert_eq!(s.health.app["A"]["failures"], 0);
        g.app["mode"] = "observe".into();
        p.status[0] = "failure";
        s.tick(&g, &mut p, 370);
        s.tick(&g, &mut p, 400);
        assert_eq!(s.tag(), "A");
        assert_eq!(s.health.app["A"]["blocked"], false);
        assert_eq!(s.health.app["A"]["failures"], 2);
    }

    fn standby(mode: &str) -> (Group, State, Probe) {
        let mut cfg = json!({"active_check_interval":"5s","recovery_check_interval":"10s",
            "recovery_success_threshold":"2","levels":[{"outbounds":["A","R"]},{"outbounds":["B"]}]});
        if mode != "off" {
            cfg["probe_port"] = 1234.into();
            cfg["probe_tag"] = "test".into();
            cfg["app_check"] = json!({"mode":mode,"url":"https://test.example/data"});
        }
        let g = Group::new(&cfg, "test");
        let mut s = State::new(&g, 0);
        let mut p = Probe {
            status: ["success", "success"],
            ..Probe::default()
        };
        s.tick(&g, &mut p, 0);
        p.a = None;
        s.tick(&g, &mut p, 5);
        s.tick(&g, &mut p, 10);
        assert_eq!((s.tag(), s.choice), ("B", "transport_failed"));
        (g, s, p)
    }

    #[test]
    fn recovery_requires_consecutive_cycles_on_one_node() {
        for mode in ["off", "observe", "enforce"] {
            let (g, mut s, mut p) = standby(mode);
            p.a = Some(110);
            s.tick(&g, &mut p, 20);
            assert_eq!(s.tag(), "B", "first success in {mode}");
            assert_eq!(
                s.pending.status(g.recovery_threshold),
                Some(json!({
                    "reason":"awaiting_recovery", "candidate":"A", "successes":1, "threshold":2
                }))
            );
            s.tick(&g, &mut p, 20);
            s.tick(&g, &mut p, 25);
            assert_eq!(s.tag(), "B");
            p.a = None;
            s.tick(&g, &mut p, 30);
            p.a = Some(110);
            s.tick(&g, &mut p, 40);
            assert_eq!(s.tag(), "B");
            s.tick(&g, &mut p, 50);
            assert_eq!((s.tag(), s.choice), ("A", "higher_priority"));
            assert_eq!(p.switches, ["A", "B", "A"]);
        }
    }

    #[test]
    fn recovery_cannot_combine_candidates_or_delay_emergency() {
        let (g, mut s, mut p) = standby("off");
        p.r = Some(200);
        s.tick(&g, &mut p, 20);
        p.a = Some(100);
        s.tick(&g, &mut p, 30);
        assert_eq!(s.tag(), "B");
        p.b = None;
        s.tick(&g, &mut p, 35);
        s.tick(&g, &mut p, 40);
        assert_eq!((s.tag(), s.choice), ("A", "transport_failed"));
        assert_eq!(p.switches, ["A", "B", "A"]);
    }
}
