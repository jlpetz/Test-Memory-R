use super::*;
use crate::hardware::Reading;

const RETRY_PERIOD: Duration = Duration::from_millis(500);
const CANCEL_CHECK: Duration = Duration::from_millis(50);

enum ProviderClock {
    Batch(ProviderRefresh),
    LegacyZen(i64),
    StockLibre,
}

impl ProviderClock {
    fn from_reply(source: &str, data: &FeedData, diag: &Diagnostics) -> Option<Self> {
        if let Some(stamp) = &diag.provider_refresh {
            Some(Self::Batch(stamp.clone()))
        } else if source == ZEN {
            data.sampled_at_unix_ms.map(Self::LegacyZen)
        } else if !diag.refresh_advertised {
            Some(Self::StockLibre)
        } else {
            None
        }
    }

    fn change_since(&self, last: &Self) -> Refresh {
        match (self, last) {
            (Self::Batch(now), Self::Batch(last)) => now.change_since(Some(last)),
            (Self::LegacyZen(now), Self::LegacyZen(last)) if now > last => Refresh::Advanced,
            (Self::LegacyZen(now), Self::LegacyZen(last)) if now < last => Refresh::Backwards,
            (Self::LegacyZen(_), Self::LegacyZen(_)) | (Self::StockLibre, Self::StockLibre) => Refresh::Repeated,
            _ => Refresh::Restarted,
        }
    }
}

/// The full supported descriptor set before applying the shared JSONL column cap. Readings have already been sorted and de-duplicated.
pub(super) struct LiveDiscovery {
    sensors: Vec<(String, &'static str)>,
    clock: ProviderClock,
}

impl LiveDiscovery {
    fn new(readings: &[Reading], clock: ProviderClock) -> Self {
        Self { sensors: readings.iter().map(|r| (r.id.clone(), r.unit)).collect(), clock }
    }

    fn matches(&self, readings: &[Reading]) -> bool {
        self.sensors.iter().map(|(id, unit)| (id.as_str(), *unit)).eq(readings.iter().map(|r| (r.id.as_str(), r.unit)))
    }

    fn revalidate(&mut self, source: &str, reply: &mut Reply, diag: &Diagnostics) -> Result<(), PollError> {
        if !reply.data.fresh {
            return Err("stale snapshot".into());
        }
        remove_ambiguous(&mut reply.data.readings);
        if !self.matches(&reply.data.readings) {
            return Err("sensor IDs or units changed after the feed wait".into());
        }
        let clock = ProviderClock::from_reply(source, &reply.data, diag).ok_or("missing completed hardware refresh")?;
        if matches!(clock.change_since(&self.clock), Refresh::Restarted | Refresh::Backwards) {
            return Err("provider restarted or its refresh clock changed after the feed wait".into());
        }
        self.clock = clock;
        Ok(())
    }
}

/// The two ZenTimings inputs share one read, but either can become ready without the other.
struct Readiness {
    timings: bool,
    live: bool,
    snapshot: Option<(String, serde_json::Value)>,
    sample: Option<Reply>,
    discovery: Option<LiveDiscovery>,
    refresh_advertised: bool,
    diagnostics: Option<Diagnostics>,
    reason: Option<PollError>,
}

impl Readiness {
    fn new(source: &str, settings: &Integrations) -> Self {
        Self {
            timings: source == ZEN && settings.zen_timings,
            live: if source == ZEN { settings.zen_sensors } else { settings.libre_sensors },
            snapshot: None,
            sample: None,
            discovery: None,
            refresh_advertised: false,
            diagnostics: None,
            reason: None,
        }
    }

    fn pending(&self) -> bool {
        (self.timings && self.snapshot.is_none()) || (self.live && self.sample.is_none())
    }

    fn observe(&mut self, source: &str, reply: Result<Reply, PollError>, diagnostics: Diagnostics) {
        self.refresh_advertised |= diagnostics.refresh_advertised || diagnostics.provider_refresh.is_some();
        let mut reply = match reply {
            Ok(reply) => reply,
            Err(reason) => {
                self.reason = Some(reason);
                if self.sample.is_none() {
                    self.discovery = None;
                    self.diagnostics = Some(diagnostics);
                }
                return;
            }
        };
        self.reason = diagnostics
            .provider_error
            .as_ref()
            .map(|error| format!("ZenTimings: {error}").into())
            .or_else(|| (!reply.data.fresh).then_some("stale snapshot".into()));
        if self.timings && self.snapshot.is_none() && reply.data.fresh {
            self.snapshot = reply.data.timings.take();
        }
        if self.sample.is_none() {
            remove_ambiguous(&mut reply.data.readings);
            if self.live && reply.data.fresh && reply.data.readings.iter().any(|r| r.value.is_some()) {
                let clock = ProviderClock::from_reply(source, &reply.data, &diagnostics)
                    .filter(|clock| !self.refresh_advertised || matches!(clock, ProviderClock::Batch(_)));
                if let Some(clock) = clock {
                    let consistent = self
                        .discovery
                        .as_ref()
                        .is_some_and(|last| last.matches(&reply.data.readings) && clock.change_since(&last.clock) == Refresh::Advanced);
                    let ready = matches!(clock, ProviderClock::StockLibre) || consistent;
                    self.discovery = Some(LiveDiscovery::new(&reply.data.readings, clock));
                    if ready {
                        self.sample = Some(reply);
                    }
                } else {
                    self.discovery = None;
                    self.reason = Some("waiting for a completed hardware refresh".into());
                }
            } else {
                self.discovery = None;
            }
            self.diagnostics = Some(diagnostics);
        }
    }

    fn status(&self, source: &str, entries: &mut Vec<String>) -> usize {
        let mut ready = 0;
        let mut describe = |label, present, missing| {
            let state = if present {
                ready += 1;
                "ready"
            } else {
                self.reason.as_deref().unwrap_or(missing)
            };
            entries.push(format!("{label} {state}"));
        };
        if self.timings {
            describe("ZT-T", self.snapshot.is_some(), "waiting for shareable applied timings");
        }
        if self.live {
            let pending = if self.discovery.is_some() {
                "1/2 refreshes · waiting for the same sensor IDs and units on the next update"
            } else {
                "waiting for a numeric sensor reading"
            };
            describe(if source == ZEN { "ZT-S" } else { "LHM" }, self.sample.is_some(), pending);
        }
        ready
    }

    fn show(&self, source: &str, view: &mut HardwareView) {
        if self.timings {
            view.timings = if let Some((line, _)) = &self.snapshot {
                view.timing_line.clone_from(line);
                FeedStatus::Captured
            } else {
                FeedStatus::Waiting
            };
        }
        if self.live {
            let source = if source == ZEN { Companion::Zen } else { Companion::Libre };
            view.live_mut(source).missing(if self.sample.is_some() { FeedStatus::Ready } else { FeedStatus::Waiting });
        }
    }
}

impl Monitor {
    /// After allocation, check only the live readers admitted by the wait. A one-shot timings snapshot stays captured.
    pub(crate) fn revalidate_live(&mut self, progress: &ProgressTracker, mut report: impl FnMut(&str)) -> Result<(), String> {
        if !self.has_live_readers() {
            return Ok(());
        }
        let ReadBatch { mut frame, replies, no_reply } = self.poll_readers(PollPhase::BeforeWorkload, None, |_| Some(true));
        let mut missing = Vec::new();
        // Samples obtained during setup establish connectivity. Only the last boundary observation contributes to saved run statistics.
        progress.hardware.lock().unwrap_or_else(PoisonError::into_inner).sensors.clear();
        for (index, (feed, reply)) in self.feeds.iter_mut().zip(replies).enumerate() {
            if feed.requests.is_none() {
                // No request at the boundary. Retain the original diagnostic for this missing or timings-only source.
                if let Some(initial) = self.initial.as_mut()
                    && let Some(slot) = frame.details.poll_for(feed.name)
                {
                    *slot = initial.details.poll_for(feed.name).and_then(Option::take);
                }
                continue;
            }
            feed.coverage = Coverage::default();
            feed.accepted_refresh = None;
            feed.accepted_batch = None;
            let reply = reply.unwrap_or_else(|| Err(no_reply[index].unwrap_or("reader unavailable").into())).and_then(|mut reply| {
                if let Some(proof) = &mut feed.preflight {
                    let diag = frame.details.poll_for(feed.name).and_then(|slot| slot.as_ref()).expect("dispatched a registered reader");
                    proof.revalidate(feed.name, &mut reply, diag)?;
                }
                Ok(reply)
            });
            let reason: PollError = match reply {
                Ok(mut reply) => {
                    let fresh = reply.data.fresh;
                    reply.data.timings = None;
                    feed.accept(index, reply, PollPhase::BeforeWorkload, &mut self.columns, &mut frame, progress);
                    // accept has removed ambiguous IDs, mismatched units and readings outside the fixed catalog.
                    if feed.columns.values().any(|&col| frame.values[col].is_some()) {
                        continue;
                    }
                    if fresh { "no numeric reading for the registered sensors".into() } else { "stale snapshot".into() }
                }
                Err(reason) => reason,
            };
            feed.requests = None;
            feed.discovery = "unavailable_before_workload";
            feed.unavailable(progress);
            missing.push(format!("{}: {reason}", if feed.name == ZEN { "ZT-S" } else { "LHM" }));
        }
        self.initial = Some(frame);
        if !missing.is_empty() {
            let reason = format!("Live feeds unavailable before the workload · {}", missing.join(" · "));
            if self.settings.fail_startup() {
                return Err(reason);
            }
            report(&format!("{reason} · continuing without these live feeds"));
        }
        Ok(())
    }

    /// Wait before allocation. Reuse the accepted snapshot and readers when starting the recorder, including after a partial timeout.
    pub(crate) fn wait_for_feeds(
        progress: &ProgressTracker, priority: ThreadPriority, settings: Integrations, cancelled: impl Fn() -> bool,
        report: impl FnMut(&str),
    ) -> Result<Self, String> {
        if cancelled() {
            return Err("Cancelled while waiting for enabled feeds".into());
        }
        let feeds = Self::start_feeds(progress, priority, &settings, true);
        let timeout = Duration::from_secs(settings.wait_seconds.into());
        Self { feeds, priority, settings, ..Self::default() }.await_inputs(progress, timeout, cancelled, report)
    }

    fn await_inputs(
        mut self, progress: &ProgressTracker, timeout: Duration, cancelled: impl Fn() -> bool, mut report: impl FnMut(&str),
    ) -> Result<Self, String> {
        progress.hardware.lock().unwrap_or_else(PoisonError::into_inner).view = HardwareView::waiting(&self.settings);
        let mut states: Vec<_> = self.feeds.iter().map(|f| Readiness::new(f.name, &self.settings)).collect();
        if states.is_empty() {
            self.initial = Some(self.empty_frame());
            return Ok(self);
        }
        let status = |states: &[Readiness], feeds: &[Feed]| {
            let mut entries = Vec::new();
            let ready: usize = states.iter().zip(feeds).map(|(s, f)| s.status(f.name, &mut entries)).sum();
            let pending_second = states.iter().filter(|s| s.sample.is_none() && s.discovery.is_some()).count();
            ((ready, pending_second), format!("{ready}/{} feeds ready · {}", entries.len(), entries.join(" · ")))
        };
        let started = Instant::now();
        let deadline = started + timeout;
        let (mut count, initial_status) = status(&states, &self.feeds);
        report(&initial_status);
        let (final_status, fail) = loop {
            if cancelled() {
                return Err("Cancelled while waiting for enabled feeds".into());
            }
            let attempt = Instant::now();
            let ReadBatch { mut frame, replies, no_reply } = self.poll_readers(PollPhase::Discovery, Some(deadline), |i| {
                states[i].pending().then_some(states[i].live && states[i].sample.is_none())
            });
            for (i, (state, reply)) in states.iter_mut().zip(replies).enumerate() {
                if state.pending() {
                    let diagnostic = frame.details.poll_for(self.feeds[i].name).and_then(Option::take).unwrap_or_default();
                    let reply = reply.unwrap_or_else(|| Err(no_reply[i].unwrap_or("reader unavailable").into()));
                    state.observe(self.feeds[i].name, reply, diagnostic);
                }
            }
            if cancelled() {
                return Err("Cancelled while waiting for enabled feeds".into());
            }
            let (ready, message) = status(&states, &self.feeds);
            if !states.iter().any(Readiness::pending) {
                break (message, false);
            }
            if ready != count {
                let mut cache = progress.hardware.lock().unwrap_or_else(PoisonError::into_inner);
                for (state, feed) in states.iter().zip(&self.feeds) {
                    state.show(feed.name, &mut cache.view);
                }
                drop(cache);
                report(&message);
                count = ready;
            }
            let next = (attempt + RETRY_PERIOD).min(deadline);
            while let Some(remaining) = next.checked_duration_since(Instant::now()) {
                if cancelled() {
                    return Err("Cancelled while waiting for enabled feeds".into());
                }
                thread::sleep(remaining.min(CANCEL_CHECK));
            }
            if Instant::now() >= deadline {
                let fail = self.settings.fail_on_timeout;
                let action = if fail { "stopping before startup" } else { "continuing with the ready feeds" };
                break (format!("Feed wait timed out after {:.1} s · {message} · {action}", started.elapsed().as_secs_f64()), fail);
            }
        };
        if cancelled() {
            return Err("Cancelled while waiting for enabled feeds".into());
        }

        let mut frame = self.empty_frame();
        let mut remaining_live = states.iter().filter(|state| state.sample.is_some()).count();
        for (i, (feed, state)) in self.feeds.iter_mut().zip(states).enumerate() {
            if let Some(slot) = frame.details.poll_for(feed.name) {
                *slot = state.diagnostics;
            }
            if let Some(mut sample) = state.sample {
                feed.preflight = state.discovery;
                // Keep at least one numeric column for every provider that passed the wait, even at the shared column limit.
                remaining_live -= 1;
                let room = MAX_COLUMNS - self.columns.len() - remaining_live;
                let readings = &mut sample.data.readings;
                if readings.len() > room {
                    log::warn!(target: crate::logfile::SHOWN_TARGET,
                        "{} omitted {} sensors to fit the shared {MAX_COLUMNS}-sensor recording limit", feed.name, readings.len() - room);
                    let numeric = readings.iter().position(|r| r.value.is_some()).expect("accepted live sample");
                    if numeric >= room {
                        readings.swap(room - 1, numeric);
                    }
                    readings.truncate(room);
                }
                sample.data.timings = state.snapshot;
                feed.accept(i, sample, PollPhase::Discovery, &mut self.columns, &mut frame, progress);
                debug_assert_eq!(feed.discovery, "registered");
            } else {
                feed.requests = None;
                let mut cache = progress.hardware.lock().unwrap_or_else(PoisonError::into_inner);
                cache.view.unavailable(if feed.name == ZEN { Companion::Zen } else { Companion::Libre });
                if let Some((text, doc)) = state.snapshot {
                    cache.document = Some(doc);
                    cache.view.timing_line = text;
                    cache.view.timings = FeedStatus::Captured;
                    feed.discovery = "timings_only";
                }
            }
        }
        self.initial = Some(frame);
        if fail {
            // The frontend presents the returned reason as the terminal startup event.
            return Err(final_status);
        }
        report(&final_status);
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

    use super::*;
    use crate::hardware::Reading;

    fn zen_or_lhm_data(value: Option<f64>, snapshot: bool) -> FeedData {
        let timings = snapshot.then(|| ("CL34".into(), serde_json::json!({"CL":34})));
        let readings = vec![Reading::new("sensor".into(), "DIMM".into(), "°C", value)];
        FeedData { fresh: true, sampled_at_unix_ms: None, timings, readings }
    }

    fn advancing_zen_data(value: Option<f64>, snapshot: bool) -> FeedData {
        static LAST_STAMP: AtomicI64 = AtomicI64::new(0);
        let now = chrono::Utc::now().timestamp_millis();
        let last = LAST_STAMP.update(Ordering::Relaxed, Ordering::Relaxed, |last| now.max(last + 1));
        FeedData { sampled_at_unix_ms: Some(now.max(last + 1)), ..zen_or_lhm_data(value, snapshot) }
    }

    fn observe_batch(state: &mut Readiness, source: &str, instance: &str, seq: i64, sensors: &[(&str, &'static str, Option<f64>)]) {
        let mut data = zen_or_lhm_data(None, false);
        data.readings = sensors.iter().map(|&(id, unit, value)| Reading::new(id.into(), id.into(), unit, value)).collect();
        let reply = Reply { time: Stamp { at_unix_ms: 100, run_ms: None }, place: Place::default(), data };
        let stamp = ProviderRefresh { instance_id: instance.into(), sequence: seq, completed_at_unix_ms: 100 };
        state.observe(source, Ok(reply), Diagnostics { provider_refresh: Some(stamp), ..Default::default() });
    }

    #[test]
    fn two_distinct_updates_must_agree_on_supported_ids_and_units_including_null_channels() {
        for source in [ZEN, LIBRE] {
            let mut state = Readiness::new(source, &Integrations { zen_timings: false, ..Default::default() });
            let cpu = ("cpu", "°C", Some(0.));
            let dimm = ("dimm", "°C", None);
            observe_batch(&mut state, source, "A", 3, &[cpu]);
            observe_batch(&mut state, source, "A", 4, &[dimm, cpu]); // New catalog.
            observe_batch(&mut state, source, "A", 4, &[cpu, dimm]); // Same provider pass.
            observe_batch(&mut state, source, "B", 1, &[cpu, dimm]); // New instance, same catalog.
            assert!(state.pending());
            observe_batch(&mut state, source, "B", 2, &[("cpu", "V", Some(1.)), dimm]); // Unit changed.
            assert!(state.pending());
            observe_batch(&mut state, source, "B", 3, &[("cpu", "V", None), dimm]); // All null breaks the streak.
            assert!(state.discovery.is_none());
            observe_batch(&mut state, source, "B", 4, &[cpu, dimm]);
            state.observe(source, Err("reader unavailable".into()), Diagnostics::default());
            assert!(state.discovery.is_none());
            observe_batch(&mut state, source, "B", 5, &[cpu, dimm]);
            observe_batch(&mut state, source, "B", 3, &[cpu, dimm]); // Backwards observation starts a new pair.
            assert!(state.pending());
            // Only completed observations need to advance. A skipped pass, equal completion milliseconds, and reversed order are valid.
            observe_batch(&mut state, source, "B", 7, &[("dimm", "°C", Some(42.)), ("cpu", "°C", None)]);
            assert!(!state.pending());
            let readings = state.sample.unwrap().data.readings;
            assert_eq!(readings.len(), 2);
            assert_eq!((&*readings[0].id, readings[0].value), ("cpu", None));
        }
    }

    #[test]
    fn lhm_announcing_refresh_metadata_must_complete_two_attributable_updates() {
        let mut state = Readiness::new(LIBRE, &Default::default());
        let raw =
            || Reply { time: Stamp { at_unix_ms: 100, run_ms: None }, place: Place::default(), data: zen_or_lhm_data(Some(0.), false) };
        state.observe(LIBRE, Ok(raw()), Diagnostics { refresh_advertised: true, ..Default::default() });
        assert!(state.pending() && state.discovery.is_none());
        state.observe(LIBRE, Ok(raw()), Diagnostics::default());
        assert!(state.pending());
        observe_batch(&mut state, LIBRE, "A", 3, &[("sensor", "°C", Some(0.))]);
        assert!(state.pending() && state.discovery.is_some());
        observe_batch(&mut state, LIBRE, "A", 4, &[("sensor", "°C", Some(0.))]);
        assert!(!state.pending());

        let mut stock = Readiness::new(LIBRE, &Default::default());
        stock.observe(LIBRE, Ok(raw()), Diagnostics::default());
        assert!(!stock.pending());
    }

    #[test]
    fn preworkload_recheck_retains_known_null_columns_and_applies_policy_if_the_validated_catalog_changes() {
        for (changed, fail) in [(false, false), (true, false), (true, true)] {
            let progress = ProgressTracker::new();
            let feed = Feed::start(LIBRE, progress.timeline.clone(), ThreadPriority::Normal, move |req, _| {
                let boundary = req.phase == PollPhase::BeforeWorkload;
                let mut data = zen_or_lhm_data(if boundary { None } else { Some(60.) }, false);
                let id = if boundary && changed { "different" } else { "dimm" };
                data.readings.push(Reading::new(id.into(), "DIMM".into(), "°C", boundary.then_some(41.)));
                if matches!(req.phase, PollPhase::Runtime(_)) {
                    data.readings.push(Reading::new("late".into(), "Late DIMM".into(), "°C", Some(32.)));
                }
                Ok(data)
            });
            let settings = Integrations { wait_for_feeds: true, fail_on_timeout: fail, ..Default::default() };
            let monitor = Monitor { feeds: vec![feed], settings, ..Default::default() };
            let mut monitor = monitor.await_inputs(&progress, Duration::from_secs(1), || false, |_| {}).unwrap();
            let mut messages = Vec::new();
            let result = monitor.revalidate_live(&progress, |msg| messages.push(msg.to_owned()));
            assert_eq!(result.is_err(), fail);
            if changed {
                let message = result.err().or_else(|| messages.pop()).unwrap();
                assert!(message.contains("sensor IDs or units changed"), "{message}");
            }
            assert_eq!(monitor.has_live_readers(), !changed);
            assert_eq!(monitor.columns.iter().map(|col| col.id.as_str()).collect::<Vec<_>>(), ["dimm", "sensor"]);
            let boundary = monitor.sample_due(&progress, Instant::now());
            assert_eq!(boundary.values, [(!changed).then_some(41.), None]);
            let runtime = monitor.sample_due(&progress, Instant::now());
            assert_eq!(runtime.values, [None, (!changed).then_some(60.)]);
            assert_eq!(runtime.details.lhm_poll.is_some(), !changed);
        }
    }

    #[test]
    fn boundary_parks_a_lost_feed_and_uses_only_the_final_live_values_and_original_timings() {
        for strict in [false, true] {
            let progress = ProgressTracker::new();
            let zen_calls = Arc::new(AtomicUsize::new(0));
            let calls = zen_calls.clone();
            let zen = Feed::start(ZEN, progress.timeline.clone(), ThreadPriority::Normal, move |req, _| {
                calls.fetch_add(1, Ordering::Relaxed);
                match req.phase {
                    PollPhase::Discovery => Ok(zen_or_lhm_data(Some(99.), true)),
                    PollPhase::BeforeWorkload => Err("file unavailable".into()),
                    PollPhase::Runtime(_) => panic!("parked reader was polled again"),
                }
            });
            let lhm = Feed::start(LIBRE, progress.timeline.clone(), ThreadPriority::Normal, |req, _| {
                assert_eq!(
                    req.deadline - req.capture_start,
                    if matches!(req.phase, PollPhase::Runtime(_)) { LHM_RUN_READER_BUDGET } else { READER_BUDGET }
                );
                Ok(zen_or_lhm_data(Some(if req.phase == PollPhase::Discovery { 80. } else { 0. }), false))
            });
            let settings = Integrations { wait_for_feeds: true, fail_on_timeout: strict, ..Default::default() };
            let mut monitor = Monitor::register(vec![zen, lhm], &progress, ThreadPriority::Normal, settings);
            let mut messages = vec![];
            let result = monitor.revalidate_live(&progress, |msg| messages.push(msg.to_owned()));
            let message = if strict {
                assert!(messages.is_empty());
                result.unwrap_err()
            } else {
                result.unwrap();
                messages.pop().unwrap()
            };
            assert!(message.contains("ZT-S") && message.contains("file unavailable"));
            assert_eq!(monitor.discovery()[ZEN], "unavailable_before_workload");
            assert!(monitor.feeds[0].requests.is_none() && monitor.feeds[1].requests.is_some());
            {
                let cache = progress.hardware.lock().unwrap();
                assert_eq!(cache.document, Some(serde_json::json!({"CL":34})));
                assert_eq!(cache.view.timings, FeedStatus::Captured);
                assert_eq!(cache.view.zen.status(Instant::now()), FeedStatus::Unavailable);
                assert!(!cache.sensors.contains_key(ZEN));
                let sensor = &cache.sensors[LIBRE]["sensor"];
                assert_eq!((sensor.min.value, sensor.max.value, sensor.observations), (0., 0., 1));
            }
            let boundary = monitor.sample_due(&progress, Instant::now());
            assert_eq!(boundary.values, [None, Some(0.)]);
            assert!(boundary.details.zen_poll.is_some() && boundary.details.lhm_poll.is_some());
            if !strict {
                let runtime = monitor.sample_due(&progress, Instant::now());
                assert!(runtime.details.zen_poll.is_none() && runtime.details.lhm_poll.is_some());
                assert_eq!(zen_calls.load(Ordering::Relaxed), 2);
            }
        }
    }

    #[test]
    fn boundary_accepts_a_fresh_repeat_preserves_timing_capture_and_rejects_stale_or_nonmatching_readings() {
        for kind in ["repeat", "stale", "different ID", "different unit", "ambiguous", "null"] {
            let progress = ProgressTracker::new();
            let stamp = chrono::Utc::now().timestamp_millis();
            let zen = Feed::start(ZEN, progress.timeline.clone(), ThreadPriority::Normal, move |req, diag| {
                let mut reply = zen_or_lhm_data(Some(0.), req.phase == PollPhase::Discovery);
                reply.sampled_at_unix_ms = Some(stamp);
                diag.refresh_source = Some(RefreshSource::SampledAt);
                if req.phase == PollPhase::BeforeWorkload {
                    match kind {
                        "repeat" => {}
                        "stale" => reply.fresh = false,
                        "different ID" => reply.readings[0].id = "other".into(),
                        "different unit" => reply.readings[0].unit = "V",
                        "ambiguous" => reply.readings.push(reply.readings[0].clone()),
                        "null" => reply.readings[0].value = None,
                        _ => unreachable!(),
                    }
                    // A future provider could include timings as a side effect. Only the preflight snapshot belongs to the run.
                    reply.timings = Some(("wrong".into(), serde_json::json!({"CL":99})));
                }
                Ok(reply)
            });
            let mut monitor = Monitor::register(vec![zen], &progress, ThreadPriority::Normal, Default::default());
            let mut messages = vec![];
            monitor.revalidate_live(&progress, |msg| messages.push(msg.to_owned())).unwrap();
            assert_eq!(monitor.has_live_readers(), kind == "repeat");
            assert_eq!(messages.is_empty(), kind == "repeat");
            assert_eq!(progress.hardware.lock().unwrap().document, Some(serde_json::json!({"CL":34})));
            let first = monitor.sample_due(&progress, Instant::now());
            assert_eq!(first.values, [if kind == "repeat" { Some(0.) } else { None }]);
            if kind == "repeat" {
                assert_eq!(first.details.zen_poll.unwrap().refresh, Some(Refresh::Repeated));
                assert_eq!(progress.hardware.lock().unwrap().sensors[ZEN]["sensor"].observations, 1);
            }
        }
    }

    #[test]
    fn a_slow_recorder_ack_rechecks_live_feeds_once_and_a_fast_ack_keeps_the_boundary_sample() {
        use crate::live_history::{Recorder, Retention};
        use crate::results::Record;

        crate::test_support::test_home();
        for (delayed, strict) in [(false, false), (true, false), (true, true)] {
            let progress = Arc::new(ProgressTracker::new());
            let calls = Arc::new(AtomicUsize::new(0));
            let observed = calls.clone();
            let lhm = Feed::start(LIBRE, progress.timeline.clone(), ThreadPriority::Normal, move |req, _| {
                observed.fetch_add(1, Ordering::Relaxed);
                if req.phase == PollPhase::Discovery {
                    Ok(zen_or_lhm_data(Some(21.), false))
                } else {
                    Err("offline after discovery".into())
                }
            });
            let settings = Integrations { wait_for_feeds: true, fail_on_timeout: strict, sample_seconds: 10, ..Default::default() };
            let since = if delayed { Instant::now() - settings.period() } else { Instant::now() };
            let monitor = Monitor::register(vec![lhm], &progress, ThreadPriority::Normal, settings);
            progress.prepare_suite(Some(1), None, 1, false, Arc::from([]));
            let mut messages = vec![];
            let started = Recorder::start(
                Record::Off,
                Some(true),
                Some(Retention::Latest),
                &progress,
                None,
                monitor,
                (since, |s: &str| messages.push(s.to_owned())),
            );
            if strict {
                assert!(started.err().unwrap().contains("LHM"));
                assert!(messages.is_empty());
            } else {
                let recorder = started.unwrap().unwrap();
                assert_eq!(messages.is_empty(), !delayed);
                assert_eq!(calls.load(Ordering::Relaxed), 1 + usize::from(delayed));
                progress.finish();
                recorder.finish();
            }
            assert_eq!(calls.load(Ordering::Relaxed), 1 + usize::from(delayed));
            assert_eq!(progress.hardware.lock().unwrap().sensors.contains_key(LIBRE), !delayed);
        }
    }

    #[test]
    fn ready_providers_each_register_a_numeric_column_when_the_catalog_is_full() {
        let p = ProgressTracker::new();
        let reader = |name, empty: usize, value| {
            Feed::start(name, p.timeline.clone(), ThreadPriority::Normal, move |_, _| {
                let mut sample = if name == ZEN { advancing_zen_data(Some(value), false) } else { zen_or_lhm_data(Some(value), false) };
                // These null fields sort before the one usable sensor from this provider.
                sample.readings.extend((0..empty).map(|n| Reading::new(format!("empty/{n}"), format!("Empty {n}"), "°C", None)));
                Ok(sample)
            })
        };
        let mut monitor = Monitor {
            feeds: vec![reader(ZEN, MAX_COLUMNS, 41.5), reader(LIBRE, 1, 0.0)],
            settings: Integrations { zen_timings: false, fail_on_timeout: true, ..Default::default() },
            ..Default::default()
        }
        .await_inputs(&p, Duration::from_secs(4), || false, |_| {})
        .unwrap();
        assert_eq!(monitor.columns.len(), MAX_COLUMNS);
        let frame = monitor.sample_due(&p, Instant::now());
        let registered: Vec<_> =
            monitor.columns.iter().zip(frame.values).filter_map(|(c, value)| Some((c.source.as_str(), c.id.as_str(), value?))).collect();
        assert_eq!(registered, [(ZEN, "sensor", 41.5), (LIBRE, "sensor", 0.0)]);
        assert!(monitor.feeds.iter().all(|f| f.discovery == "registered" && f.requests.is_some()));
    }

    #[test]
    fn an_unavailable_feed_is_parked_until_the_next_run_but_a_registered_feed_retries() {
        for wait in [false, true] {
            for null_only in [false, true] {
                let online = Arc::new(AtomicBool::new(false));
                let attempts = Arc::new(AtomicUsize::new(0));
                let start = |progress: &ProgressTracker| {
                    let (online, attempts) = (online.clone(), attempts.clone());
                    let zen = Feed::start(ZEN, progress.timeline.clone(), ThreadPriority::Normal, move |req, _| {
                        attempts.fetch_add(1, Ordering::Relaxed);
                        if online.load(Ordering::Relaxed) {
                            Ok(advancing_zen_data(Some(0.), req.phase == PollPhase::Discovery))
                        } else if null_only {
                            Ok(zen_or_lhm_data(None, req.phase == PollPhase::Discovery))
                        } else {
                            Err("provider unavailable".into())
                        }
                    });
                    // Keep the collector active even when it parks the Zen reader.
                    let lhm =
                        Feed::start(LIBRE, progress.timeline.clone(), ThreadPriority::Normal, |_, _| Ok(zen_or_lhm_data(Some(61.), false)));
                    let feeds = vec![zen, lhm];
                    let settings = Integrations { wait_for_feeds: wait, ..Default::default() };
                    if wait {
                        Monitor { feeds, settings, ..Default::default() }
                            .await_inputs(progress, Duration::from_secs(1), || false, |_| {})
                            .unwrap()
                    } else {
                        Monitor::register(feeds, progress, ThreadPriority::Normal, settings)
                    }
                };
                let progress = ProgressTracker::new();
                let mut first = start(&progress);
                assert!(first.feeds[0].requests.is_none() && first.feeds[1].requests.is_some());
                assert_eq!(progress.hardware.lock().unwrap().document.is_some(), null_only);
                let at_start = attempts.load(Ordering::Relaxed);
                assert!(at_start > 0);
                online.store(true, Ordering::Relaxed);
                if wait {
                    first.revalidate_live(&progress, |_| {}).unwrap();
                }
                let _startup = first.sample_due(&progress, Instant::now());
                for _ in 0..3 {
                    let tick = first.sample_due(&progress, Instant::now());
                    assert!(tick.details.zen_poll.is_none() && tick.details.lhm_poll.is_some());
                }
                assert_eq!(attempts.load(Ordering::Relaxed), at_start);
                drop(first);

                let progress = ProgressTracker::new();
                let mut next = start(&progress);
                assert_eq!(next.discovery()[ZEN], "registered");
                if wait {
                    next.revalidate_live(&progress, |_| {}).unwrap();
                }
                assert_eq!(next.sample_due(&progress, Instant::now()).values[0], Some(0.));
                online.store(false, Ordering::Relaxed);
                let lost = next.sample_due(&progress, Instant::now());
                assert!(lost.details.zen_poll.is_some() && lost.values[0].is_none());
                online.store(true, Ordering::Relaxed);
                assert_eq!(next.sample_due(&progress, Instant::now()).values[0], Some(0.));
                assert_eq!(attempts.load(Ordering::Relaxed), at_start + 3 + 2 * usize::from(wait));
            }
        }
    }

    #[test]
    fn wait_keeps_partial_zen_inputs_and_only_repolls_an_unready_provider() {
        let p = ProgressTracker::new();
        let lhm_calls = Arc::new(AtomicUsize::new(0));
        let counter = lhm_calls.clone();
        let lhm = Feed::start(LIBRE, p.timeline.clone(), ThreadPriority::Normal, move |_, _| {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(zen_or_lhm_data(Some(0.0), false))
        });
        let mut first = true;
        let zen = Feed::start(ZEN, p.timeline.clone(), ThreadPriority::Normal, move |_, _| {
            let timings = std::mem::take(&mut first);
            Ok(advancing_zen_data((!timings).then_some(41.), timings))
        });
        let mut lines = vec![];
        let mut views = vec![];
        let monitor = Monitor { feeds: vec![zen, lhm], ..Default::default() };
        let mut monitor = monitor
            .await_inputs(
                &p,
                Duration::from_secs(4),
                || false,
                |s| {
                    lines.push(s.to_owned());
                    let view = p.hardware_view();
                    views.push((view.timings, view.zen.status(Instant::now()), view.libre.status(Instant::now())));
                },
            )
            .unwrap();
        assert_eq!(lhm_calls.load(Ordering::Relaxed), 1);
        assert!(lines.iter().any(|s| s.contains("2/3 feeds ready") && s.contains("ZT-T ready") && s.contains("LHM ready")));
        assert!(lines.iter().any(|s| s.contains("ZT-S 1/2 refreshes")));
        assert!(lines.last().unwrap().contains("3/3 feeds ready"));
        use FeedStatus::{Captured, Ready, Receiving, Waiting};
        assert_eq!(views, [
            (Waiting, Waiting, Waiting),
            (Captured, Waiting, Ready),
            (Captured, Waiting, Ready),
            (Captured, Receiving, Receiving)
        ]);
        assert_eq!(p.hardware.lock().unwrap().document, Some(serde_json::json!({"CL":34})));
        assert_eq!(monitor.sample_due(&p, Instant::now()).values, [Some(41.), Some(0.)]);
        assert_eq!(lhm_calls.load(Ordering::Relaxed), 1);
        assert_eq!(monitor.columns.iter().map(|c| c.source.as_str()).collect::<Vec<_>>(), [ZEN, LIBRE]);
    }

    #[test]
    fn timeout_parks_missing_zen_inputs_independently_and_reports_the_action() {
        for (timing, live) in [(true, false), (false, true)] {
            let p = ProgressTracker::new();
            let calls = Arc::new(AtomicUsize::new(0));
            let count = calls.clone();
            let zen = Feed::start(ZEN, p.timeline.clone(), ThreadPriority::Normal, move |req, _| {
                count.fetch_add(1, Ordering::Relaxed);
                Ok(advancing_zen_data(live.then_some(42.), timing && req.phase == PollPhase::Discovery))
            });
            let monitor =
                Monitor { feeds: vec![zen], settings: Integrations { libre_sensors: false, ..Default::default() }, ..Default::default() };
            let mut lines = vec![];
            let mut monitor = monitor.await_inputs(&p, Duration::from_millis(900), || false, |s| lines.push(s.to_owned())).unwrap();
            assert!(lines.last().unwrap().contains("continuing with the ready feeds"));
            assert!(lines.last().unwrap().contains(if timing { "ZT-S waiting for a numeric" } else { "ZT-T waiting for shareable" }));
            assert_eq!(p.hardware.lock().unwrap().document.is_some(), timing);
            assert_eq!(monitor.has_live_readers(), live);
            let after_wait = calls.load(Ordering::Relaxed);
            let _initial = monitor.sample_due(&p, Instant::now());
            let _runtime = monitor.sample_due(&p, Instant::now());
            assert_eq!(calls.load(Ordering::Relaxed), after_wait + usize::from(live));
            assert_eq!(p.hardware.lock().unwrap().document.is_some(), timing);
        }
    }

    #[test]
    fn blocked_reader_and_cancellation_are_bounded_and_missing_input_can_fail_startup() {
        for cancel in [false, true] {
            let p = ProgressTracker::new();
            let (allow, wait) = mpsc::channel::<()>();
            let contacted = Arc::new(AtomicBool::new(false));
            let seen = contacted.clone();
            let lhm = Feed::start(LIBRE, p.timeline.clone(), ThreadPriority::Normal, move |_, _| {
                seen.store(true, Ordering::Relaxed);
                let _ = wait.recv();
                Ok(zen_or_lhm_data(Some(60.), false))
            });
            let settings = Integrations { zen_timings: false, zen_sensors: false, fail_on_timeout: true, ..Default::default() };
            let monitor = Monitor { feeds: vec![lhm], settings, ..Default::default() };
            let timeout = if cancel { Duration::from_secs(30) } else { Duration::from_millis(100) };
            let started = Instant::now();
            let error = monitor.await_inputs(&p, timeout, || cancel && contacted.load(Ordering::Relaxed), |_| {}).err().unwrap();
            assert!(started.elapsed() < Duration::from_secs(2));
            assert!(error.contains(if cancel { "Cancelled" } else { "stopping before startup" }), "{error}");
            if !cancel {
                assert!(error.contains("LHM no reader reply"), "{error}");
            }
            drop(allow);
        }
    }
}
