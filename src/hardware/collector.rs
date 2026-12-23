use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tmr_recorder::{Column, FeedTime, MAX_COLUMNS};

use super::poll::{Diagnostics, Outcome, ProviderClock, ProviderRefresh, Refresh, RefreshSource, micros};
use super::{
    Companion, Coverage, FeedData, FeedStatus, HardwareView, Integrations, LIBRE, Poll, PollError, ZEN, ZenFile, ZenTransport, libre,
    remove_ambiguous, zen_pipe,
};
use crate::progress::ProgressTracker;
use crate::runner::ThreadPriority;
use crate::timeline::{Place, Stamp, Timeline};

mod readiness;

pub(crate) const READER_BUDGET: Duration = Duration::from_millis(500);
pub(crate) const LHM_RUN_READER_BUDGET: Duration = Duration::from_millis(900);
const MAX_RETRY_TICKS: u8 = 3;
const LHM_RESPONSE_TIMEOUT_RETRIES: u8 = 3;
pub(crate) type Frame = tmr_recorder::Frame<FrameDetails>;

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct FrameDetails {
    #[serde(default)]
    feed_steps: Vec<FeedStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lhm_poll: Option<Diagnostics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    zen_poll: Option<Diagnostics>,
}

#[derive(Debug, Serialize, Deserialize)]
struct FeedStep {
    feed: usize,
    #[serde(flatten)]
    place: Place,
}

impl FrameDetails {
    pub(crate) fn retain_step_changes(&mut self, cycle: u32, step: Option<u64>, name: &str) {
        self.feed_steps.retain(|s| s.place.cycle != cycle || s.place.step != step || s.place.name != name);
    }

    fn poll_for(&mut self, source: &str) -> Option<&mut Option<Diagnostics>> {
        match source {
            ZEN => Some(&mut self.zen_poll),
            LIBRE => Some(&mut self.lhm_poll),
            _ => None,
        }
    }
}

struct Reply {
    observed: Instant,
    time: Stamp,
    place: Place,
    data: FeedData,
}

struct ReadBatch {
    frame: Frame,
    replies: Vec<Option<Result<Reply, PollError>>>,
    no_reply: Vec<Option<&'static str>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PollPhase {
    Discovery,
    BeforeWorkload,
    Runtime(Instant),
}

struct Request {
    phase: PollPhase,
    live_needed: bool,
    capture_start: Instant,
    deadline: Instant,
    dispatched: Instant,
    reply: mpsc::Sender<(Result<Reply, PollError>, Diagnostics)>,
}

impl Request {
    fn lhm_http_deadline(&self, reader_start: Instant) -> Instant {
        match self.phase {
            PollPhase::Discovery | PollPhase::BeforeWorkload => reader_start + libre::DISCOVERY_HTTP_BUDGET,
            PollPhase::Runtime(_) => self.capture_start + libre::RUN_HTTP_BUDGET,
        }
    }
}

struct Feed {
    name: &'static str,
    discovery: &'static str,
    requests: Option<mpsc::SyncSender<Request>>,
    consecutive_misses: u8,
    ticks_to_skip: u8,
    columns: BTreeMap<String, usize>,
    refresh: Option<i64>,
    accepted_refresh: Option<i64>,
    opening_observed: Option<Instant>,
    // Clock comparison includes fresh backwards observations even though numeric de-duplication keeps its high-water mark.
    previous_zen_stamp: Option<(RefreshSource, i64)>,
    accepted_batch: Option<ProviderRefresh>,
    /// Preserved across allocation and any slow recorder acknowledgement for the opt-in preflight only.
    preflight: Option<readiness::LiveDiscovery>,
    coverage: Coverage,
}

impl Feed {
    fn unavailable(&self, cache: &mut super::Cache, runtime: bool, stale: bool) {
        let now = Instant::now();
        let source = if self.name == ZEN { Companion::Zen } else { Companion::Libre };
        if runtime {
            cache.view.live_mut(source).check_time(now);
        }
        cache.update(self.name, &[]);
        cache.view.unavailable(source);
        if runtime {
            cache.view.live_mut(source).record_poll(false, None, stale, now);
        }
    }

    fn start(
        name: &'static str, timeline: Arc<Timeline>, priority: ThreadPriority,
        mut poll: impl FnMut(&Request, &mut Diagnostics) -> Result<FeedData, PollError> + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::sync_channel::<Request>(1);
        let worker = thread::Builder::new().name(format!("tmr-{name}")).spawn(move || {
            if let Err(e) = priority.apply() {
                log::debug!("{name} reader priority: {e}");
            }
            for req in rx {
                let started = Instant::now();
                if started < req.deadline {
                    let mut diagnostics = Diagnostics { reader_wait_us: Some(micros(started - req.dispatched)), ..Default::default() };
                    let reply = poll(&req, &mut diagnostics)
                        .map(|data| {
                            let observed = Instant::now();
                            let (time, place) = timeline.observation();
                            Reply { observed, time, place, data }
                        })
                        .map_err(|reason| format!("{reason} after {:.2} ms", started.elapsed().as_secs_f64() * 1000.0).into());
                    if Instant::now() <= req.deadline {
                        let _ = req.reply.send((reply, diagnostics));
                    }
                }
            }
        });
        // Dropping the request sender ends this worker. A late OS read owns no writer, cache or result handle.
        let requests = match worker {
            Ok(_) => Some(tx),
            Err(e) => {
                log::warn!("Could not start {name} reader: {e}");
                None
            }
        };
        Self {
            name,
            discovery: "unavailable",
            requests,
            consecutive_misses: 0,
            ticks_to_skip: 0,
            columns: BTreeMap::new(),
            refresh: None,
            accepted_refresh: None,
            opening_observed: None,
            previous_zen_stamp: None,
            accepted_batch: None,
            preflight: None,
            coverage: Coverage::default(),
        }
    }

    fn schedule_retry(&mut self, lhm_poll: Option<&Diagnostics>) -> u8 {
        self.consecutive_misses = self.consecutive_misses.saturating_add(1);
        let response_timeout = self.name == LIBRE
            && matches!(
                lhm_poll,
                Some(Diagnostics { timed_out: true, outcome: Outcome::ReadHeaders | Outcome::ReadFrameLength | Outcome::ReadBody, .. })
            );
        let ticks = if response_timeout && self.consecutive_misses <= LHM_RESPONSE_TIMEOUT_RETRIES {
            1
        } else {
            self.consecutive_misses.min(MAX_RETRY_TICKS)
        };
        self.ticks_to_skip = ticks - 1;
        ticks
    }

    fn accept(
        &mut self, index: usize, reply: Reply, phase: PollPhase, catalog: &mut Vec<Column>, frame: &mut Frame, cache: &mut super::Cache,
    ) {
        let Reply { observed, time, place, data } = reply;
        let FeedData { mut readings, sampled_at_unix_ms, fresh, timings } = data;
        let startup = phase == PollPhase::Discovery;
        let runtime = matches!(phase, PollPhase::Runtime(_));
        if !runtime {
            self.opening_observed = Some(observed);
        }
        remove_ambiguous(&mut readings);
        if startup {
            let room = MAX_COLUMNS - catalog.len();
            if readings.len() > room {
                log::warn!(target: crate::logfile::SHOWN_TARGET,
                    "{} reported {} more sensors than fit in TMR's {MAX_COLUMNS}-sensor recording limit. Those sensors are omitted for this run.",
                    self.name, readings.len() - room);
            }
            let registered = &readings[..readings.len().min(room)];
            for r in registered {
                self.columns.insert(r.id.clone(), catalog.len());
                catalog.push(Column { source: self.name.into(), id: r.id.clone(), label: r.label.clone(), unit: r.unit.clone() });
            }
            frame.values.resize(catalog.len(), None);
            self.discovery = if !fresh {
                "stale"
            } else if registered.iter().any(|r| r.value.is_some()) {
                "registered"
            } else if timings.is_some() {
                "timings_only"
            } else if registered.is_empty() {
                "no_sensors"
            } else {
                "no_numeric_readings"
            };
        }
        self.refresh = sampled_at_unix_ms.or(self.refresh);
        frame.feeds[index] = FeedTime(time.run_ms, Some(time.at_unix_ms), self.refresh);
        let mut change =
            sampled_at_unix_ms.zip(self.accepted_refresh).map_or(Refresh::First, |(now, last)| Refresh::from_counters(now, last));
        let mut numeric = false;
        if fresh {
            if let Some(Some(diag)) = frame.details.poll_for(self.name) {
                if let Some(batch) = &diag.provider_refresh {
                    let update = batch.change_since(self.accepted_batch.as_ref());
                    if self.name == ZEN {
                        change = update;
                        if change == Refresh::Advanced
                            && let Some(last) = &self.accepted_batch
                        {
                            let skipped = batch.sequence - last.sequence - 1;
                            diag.refresh_skipped = (skipped > 0).then_some(skipped);
                        }
                        self.previous_zen_stamp = None;
                        diag.refresh = Some(change);
                    } else if update == Refresh::Backwards {
                        // LHM records usable values on every poll, including repeats. A regression within one instance is out of order.
                        change = update;
                    }
                    if update.advances() {
                        self.accepted_batch = Some(batch.clone());
                    }
                } else if self.name == ZEN {
                    if self.accepted_batch.take().is_some() {
                        change = Refresh::First;
                    }
                    diag.refresh = diag
                        .refresh_source
                        .zip(sampled_at_unix_ms)
                        .map(|(source, stamp)| Refresh::observe(&mut self.previous_zen_stamp, source, stamp));
                }
            }
            readings.retain_mut(|r| {
                if let Some(&col) = self.columns.get(&r.id)
                    && r.unit == catalog[col].unit
                {
                    if change.advances() {
                        r.label.clone_from(&catalog[col].label);
                        frame.values[col] = r.value;
                    }
                    true
                } else {
                    false
                }
            });
            numeric = readings.iter().any(|r| r.value.is_some());
            if self.name == ZEN
                && let Some(diag) = &mut frame.details.zen_poll
            {
                diag.numeric = Some(numeric);
            }
        }
        if fresh && change.advances() {
            self.accepted_refresh = sampled_at_unix_ms;
        } else {
            readings.clear();
        }
        frame.details.feed_steps.push(FeedStep { feed: index, place: place.clone() });
        let poll = Poll { source: self.name, time, place, sampled_at_unix_ms, readings };
        if let Some((text, doc)) = timings {
            cache.view.timing_line = text;
            cache.document = Some(doc);
            cache.view.timings = FeedStatus::Captured;
        } else if startup && self.name == ZEN && cache.view.timings == FeedStatus::Waiting {
            cache.view.timings = FeedStatus::Unavailable;
        }
        if fresh && numeric && change.advances() {
            self.coverage.observe(&mut cache.sensors, &poll);
        }
        if !fresh || change.advances() {
            cache.update(poll.source, &poll.readings);
        }
        let source = if self.name == ZEN { Companion::Zen } else { Companion::Libre };
        let live = cache.view.live_mut(source);
        if runtime {
            live.check_time(observed);
        }
        if fresh {
            live.receive_batch(
                source,
                &poll.readings,
                sampled_at_unix_ms,
                time.at_unix_ms,
                observed,
                frame.details.zen_poll.as_ref().filter(|_| self.name == ZEN),
            );
        } else {
            live.missing(if startup { FeedStatus::Unavailable } else { FeedStatus::Delayed });
        }
        if runtime && let Some(Some(diag)) = frame.details.poll_for(self.name) {
            let clock = ProviderClock::from_sample(self.name, sampled_at_unix_ms, diag);
            live.record_poll(fresh && numeric && change != Refresh::Backwards, clock, !fresh && diag.outcome == Outcome::Stale, observed);
        }
    }
}

#[derive(Default)]
pub(crate) struct Monitor {
    feeds: Vec<Feed>,
    pub(crate) columns: Vec<Column>,
    pub(crate) priority: ThreadPriority,
    pub(crate) settings: Integrations,
    initial: Option<Frame>,
}

impl Monitor {
    #[cfg(test)]
    pub(crate) fn discover(progress: &ProgressTracker, priority: ThreadPriority) -> Self {
        Self::discover_with(progress, priority, Integrations::saved())
    }

    pub(crate) fn discover_with(progress: &ProgressTracker, priority: ThreadPriority, settings: Integrations) -> Self {
        let feeds = Self::start_feeds(progress, priority, &settings, false);
        Self::register(feeds, progress, priority, settings)
    }

    fn start_feeds(progress: &ProgressTracker, priority: ThreadPriority, settings: &Integrations, waiting: bool) -> Vec<Feed> {
        let mut feeds = Vec::new();
        if Companion::Zen.enabled(settings) {
            let feed = match settings.zen_transport {
                ZenTransport::File => {
                    // The readiness loop reports the last failure once at the shared deadline. Suppress per-attempt warnings.
                    let mut zen = ZenFile::new(settings, !waiting);
                    Feed::start(ZEN, progress.timeline.clone(), priority, move |req, diagnostics| {
                        let discover = req.phase == PollPhase::Discovery;
                        let data = zen.poll_measured(discover, diagnostics);
                        if waiting && discover && !zen.explicit && !data.as_ref().is_ok_and(|data| data.fresh) {
                            // A newly launched portable provider can introduce a new location while the user is waiting before allocation.
                            zen.candidates.paths.clear();
                        }
                        data
                    })
                }
                ZenTransport::NamedPipe => {
                    let mut zen = zen_pipe::Reader::new(settings);
                    Feed::start(ZEN, progress.timeline.clone(), priority, move |req, diagnostics| {
                        zen.poll(req.phase == PollPhase::Discovery, req.live_needed, false, req.deadline, diagnostics)
                    })
                }
            };
            feeds.push(feed);
        }
        if Companion::Libre.enabled(settings) {
            let mut reader = libre::Reader::new(settings.lhm_transport, settings.sensor_scope);
            feeds.push(Feed::start(LIBRE, progress.timeline.clone(), priority, move |req, diagnostics| {
                reader.poll(req.lhm_http_deadline(Instant::now()), !matches!(req.phase, PollPhase::Runtime(_)), diagnostics)
            }));
        }
        feeds
    }

    fn register(feeds: Vec<Feed>, progress: &ProgressTracker, priority: ThreadPriority, settings: Integrations) -> Self {
        progress.hardware.lock().unwrap_or_else(PoisonError::into_inner).view = HardwareView::waiting(&settings);
        let mut monitor = Self { feeds, priority, settings, ..Self::default() };
        let initial = monitor.capture(progress, PollPhase::Discovery);
        monitor.initial = Some(initial);
        monitor
    }

    pub(crate) fn sources(&self) -> Vec<&'static str> {
        self.feeds.iter().map(|f| f.name).collect()
    }

    pub(crate) fn discovery(&self) -> BTreeMap<&'static str, &'static str> {
        self.feeds.iter().map(|f| (f.name, f.discovery)).collect()
    }

    pub(crate) fn has_live_readers(&self) -> bool {
        self.feeds.iter().any(|feed| feed.requests.is_some())
    }

    pub(crate) fn sample_due(&mut self, progress: &ProgressTracker, due: Instant) -> Frame {
        if let Some(mut first) = self.initial.take() {
            // A recorder startup recheck replaces its opening sample. Readiness probes and time spent in startup calibration are excluded.
            let mut cache = progress.hardware.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            for feed in &self.feeds {
                let source = match feed.name {
                    ZEN => Companion::Zen,
                    LIBRE => Companion::Libre,
                    _ => continue,
                };
                let clock = first
                    .details
                    .poll_for(feed.name)
                    .and_then(|slot| slot.as_ref())
                    .and_then(|diag| ProviderClock::from_sample(feed.name, feed.accepted_refresh, diag));
                let opening = feed.opening_observed.filter(|_| feed.requests.is_some());
                cache.view.live_mut(source).begin_sampling(opening, clock, now);
            }
            return first;
        }
        if progress.is_finished() || !self.has_live_readers() {
            return self.empty_frame();
        }
        self.capture(progress, PollPhase::Runtime(due))
    }

    fn empty_frame(&self) -> Frame {
        Frame {
            feeds: self.feeds.iter().map(|f| FeedTime(None, None, f.refresh)).collect(),
            values: vec![None; self.columns.len()],
            details: FrameDetails::default(),
        }
    }

    fn poll_readers(
        &mut self, phase: PollPhase, wait_deadline: Option<Instant>, mut live_needed: impl FnMut(usize) -> Option<bool>,
    ) -> ReadBatch {
        let due = match phase {
            PollPhase::Runtime(due) => Some(due),
            _ => None,
        };
        let capture_start = Instant::now();
        let mut frame = self.empty_frame();
        let mut pending = Vec::with_capacity(self.feeds.len());
        // Keep the failed dispatch or timeout reason until all readers have had an opportunity to answer.
        let mut no_reply = vec![None; self.feeds.len()];
        for (index, feed) in self.feeds.iter_mut().enumerate() {
            let Some(live_needed) = live_needed(index) else { continue };
            if feed.ticks_to_skip > 0 {
                feed.ticks_to_skip -= 1;
                continue;
            }
            if let Some(requests) = &feed.requests {
                let dispatch_at = chrono::Utc::now().timestamp_millis();
                let dispatched = Instant::now();
                let extended = due.is_some() && feed.name == LIBRE;
                let cutoff = capture_start + if extended { LHM_RUN_READER_BUDGET } else { READER_BUDGET };
                let deadline = wait_deadline.map_or(cutoff, |end| end.min(cutoff));
                let (reply, receive) = mpsc::channel();
                let request = Request { phase, live_needed, capture_start, deadline, dispatched, reply };
                let (outcome, reason) = match requests.try_send(request) {
                    Ok(()) => {
                        pending.push((index, deadline, receive));
                        (Outcome::CollectorDeadline, "no reader reply within its deadline")
                    }
                    Err(mpsc::TrySendError::Full(_)) => (Outcome::QueueFull, "reader queue full"),
                    Err(mpsc::TrySendError::Disconnected(_)) => (Outcome::ReaderDisconnected, "reader disconnected"),
                };
                no_reply[index] = Some(reason);
                if let Some(slot) = frame.details.poll_for(feed.name) {
                    *slot = Some(Diagnostics {
                        outcome,
                        dispatch_at_unix_ms: Some(dispatch_at),
                        dispatch_late_us: due.map(|tick| micros(dispatched.saturating_duration_since(tick))),
                        ..Default::default()
                    });
                }
            } else if phase == PollPhase::Discovery
                && let Some(slot) = frame.details.poll_for(feed.name)
            {
                *slot = Some(Diagnostics { outcome: Outcome::ReaderUnavailable, ..Default::default() });
            }
        }
        let mut replies: Vec<_> = self.feeds.iter().map(|_| None).collect();
        // Dispatch all readers first. Each has its own tick-scoped reply and absolute cutoff, even if another reader blocks.
        for (index, deadline, receive) in pending {
            if let Ok((reply, mut diagnostics)) = receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                if let Some(Some(dispatch)) = frame.details.poll_for(self.feeds[index].name) {
                    diagnostics.dispatch_at_unix_ms = dispatch.dispatch_at_unix_ms;
                    diagnostics.dispatch_late_us = dispatch.dispatch_late_us;
                    *dispatch = diagnostics;
                }
                replies[index] = Some(reply);
            }
        }
        ReadBatch { frame, replies, no_reply }
    }

    fn capture(&mut self, progress: &ProgressTracker, phase: PollPhase) -> Frame {
        let startup = phase == PollPhase::Discovery;
        let ReadBatch { mut frame, replies, no_reply } = self.poll_readers(phase, None, |_| Some(true));
        // Publish the completed round together so a suite finishing between two callbacks observes both sources at the same boundary.
        let mut cache = progress.hardware.lock().unwrap_or_else(PoisonError::into_inner);
        if !startup && progress.is_finished() {
            return self.empty_frame();
        }
        // Registration follows source order even if the HTTP response beats the file read.
        for (index, (feed, reply)) in self.feeds.iter_mut().zip(replies).enumerate() {
            if let Some(Ok(reply)) = reply {
                if feed.consecutive_misses != 0 {
                    log::info!(target: crate::logfile::FILE_ONLY_TARGET, "{} reader responded again", feed.name);
                    feed.consecutive_misses = 0;
                }
                feed.accept(index, reply, phase, &mut self.columns, &mut frame, &mut cache);
            } else if no_reply[index].is_some() || startup {
                if startup && no_reply[index].is_some() && reply.is_none() {
                    feed.discovery = "timeout";
                    log::warn!(target: crate::logfile::SHOWN_TARGET, "{} did not reply within the 500 ms discovery window. Its sensors will be checked again next run.", feed.name);
                }
                if startup {
                    if let Some(Err(reason)) = &reply {
                        log::debug!(target: crate::logfile::FILE_ONLY_TARGET, "{} discovery poll failed: {reason}", feed.name);
                    }
                } else {
                    let level = if feed.consecutive_misses == 0 { log::Level::Info } else { log::Level::Debug };
                    let retry_ticks = feed.schedule_retry(frame.details.lhm_poll.as_ref());
                    let reason = reply.and_then(Result::err).unwrap_or_else(|| no_reply[index].unwrap_or("reader unavailable").into());
                    log::log!(target: crate::logfile::FILE_ONLY_TARGET, level, "{} poll failed: {reason}, retry in {retry_ticks} collector tick(s)", feed.name);
                }
                let stale =
                    frame.details.poll_for(feed.name).and_then(|slot| slot.as_ref()).is_some_and(|diag| diag.outcome == Outcome::Stale);
                feed.unavailable(&mut cache, !startup, stale);
            }
            // Discovery can describe columns even for a stale or null-only feed. Only a numeric registered reading keeps its reader.
            if startup && feed.discovery != "registered" {
                feed.requests = None;
            }
        }
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::Reading;

    fn data(clock: Option<i64>, values: &[(&str, Option<f64>)]) -> FeedData {
        let readings = values.iter().map(|(id, v)| Reading::new((*id).into(), "DIMM".into(), "°C", *v)).collect();
        FeedData { readings, sampled_at_unix_ms: clock, fresh: true, timings: None }
    }

    #[test]
    fn zen_sequence_distinguishes_repeats_skips_and_process_restarts_even_on_the_same_millisecond() {
        let p = ProgressTracker::new();
        let now = chrono::Utc::now().timestamp_millis();
        let mut batches = [("a", 10, 40.), ("a", 10, 41.), ("a", 13, 42.), ("a", 12, 43.), ("b", 1, 44.)].into_iter();
        let reader = Feed::start(ZEN, p.timeline.clone(), ThreadPriority::Normal, move |_, diag| {
            let (id, seq, temp) = batches.next().unwrap();
            diag.provider_refresh = Some(ProviderRefresh { instance_id: id.into(), sequence: seq, completed_at_unix_ms: now });
            diag.refresh_source = Some(RefreshSource::HardwareRefresh);
            Ok(data(Some(now), &[("cpu_tdie_c", Some(temp))]))
        });
        let mut monitor = Monitor::register(vec![reader], &p, ThreadPriority::Normal, Integrations::default());
        for (change, skipped, value) in [
            (Refresh::First, None, Some(40.)),
            (Refresh::Repeated, None, None),
            (Refresh::Advanced, Some(2), Some(42.)),
            (Refresh::Backwards, None, None),
            (Refresh::Restarted, None, Some(44.)),
        ] {
            let frame = monitor.sample_due(&p, Instant::now());
            assert_eq!(frame.values, [value]);
            let diag = frame.details.zen_poll.unwrap();
            assert_eq!(diag.refresh, Some(change));
            assert_eq!(diag.refresh_skipped, skipped);
        }
        let cache = p.hardware.lock().unwrap();
        let summary = &cache.sensors[ZEN]["cpu_tdie_c"];
        assert_eq!((summary.min.value, summary.max.value, summary.observations), (40., 44., 3));
        assert_eq!(cache.view.zen.status(Instant::now()), FeedStatus::Receiving);
        let totals = cache.view.zen.reliability().unwrap();
        assert_eq!((totals.successful(), totals.attempted, totals.failure_episodes), (4, 5, 1));
        assert_eq!((totals.distinct_refreshes, totals.repeated_refreshes), (Some(3), Some(1)));
    }

    #[test]
    fn stamped_lhm_keeps_repeats_rejects_regressions_and_measures_gaps_on_the_reader_clock() {
        let progress = ProgressTracker::new();
        let stamp = |sequence| ProviderRefresh { instance_id: "a".into(), sequence, completed_at_unix_ms: 100 };
        let reader = Feed::start(LIBRE, progress.timeline.clone(), ThreadPriority::Normal, move |_, diag| {
            diag.provider_refresh = Some(stamp(10));
            Ok(data(None, &[("cpu", Some(40.0))]))
        });
        let mut monitor = Monitor::register(vec![reader], &progress, ThreadPriority::Normal, Integrations::default());
        let first = monitor.feeds[0].opening_observed.unwrap();
        assert_eq!(monitor.sample_due(&progress, first).values, [Some(40.0)]);
        let mut cache = progress.hardware.lock().unwrap();
        for (ms, sequence, value, accepted) in
            [(1000, 11, 41.0, Some(41.0)), (1200, 10, 99.0, None), (1400, 11, 41.0, Some(41.0)), (1700, 12, 42.0, Some(42.0))]
        {
            let observed = first + Duration::from_millis(ms);
            let mut frame = monitor.empty_frame();
            frame.details.lhm_poll = Some(Diagnostics { provider_refresh: Some(stamp(sequence)), ..Default::default() });
            let (time, place) = progress.timeline.observation();
            let reply = Reply { time, place, observed, data: data(None, &[("cpu", Some(value))]) };
            monitor.feeds[0].accept(0, reply, PollPhase::Runtime(observed), &mut monitor.columns, &mut frame, &mut cache);
            assert_eq!(frame.values, [accepted]);
        }
        assert_eq!(cache.sensors[LIBRE]["cpu"].max.value, 42.0);
        let ended = cache.view.at_end(first + Duration::from_millis(3200));
        let totals = ended.libre.reliability().unwrap();
        assert_eq!((totals.successful(), totals.attempted, totals.failure_episodes), (4, 5, 1));
        assert_eq!((totals.distinct_refreshes, totals.repeated_refreshes, totals.longest_refresh_gap_ms), (Some(3), Some(1), Some(1500)));
    }

    #[test]
    fn zen_repeats_reach_the_cadence_indicator_without_duplicating_numeric_samples() {
        let p = ProgressTracker::new();
        let first = chrono::Utc::now().timestamp_millis();
        let mut snapshots =
            [(first, true), (first, true), (first - 2, true), (first - 1, true), (first, false), (first + 1, true), (first + 2, true)]
                .into_iter();
        let reader = Feed::start(ZEN, p.timeline.clone(), ThreadPriority::Normal, move |_, diagnostics| {
            let (stamp, fresh) = snapshots.next().unwrap();
            diagnostics.refresh_at_unix_ms = Some(stamp);
            let timings_only_doc = stamp == first + 2;
            diagnostics.refresh_source = Some(if timings_only_doc { RefreshSource::GeneratedAt } else { RefreshSource::SampledAt });
            diagnostics.outcome = if fresh { Outcome::Ok } else { Outcome::Stale };
            let value = (!timings_only_doc).then_some(42.0);
            Ok(FeedData { fresh, ..data(Some(stamp), &[("a", value)]) })
        });
        let mut monitor = Monitor::register(vec![reader], &p, ThreadPriority::Normal, Integrations::default());
        let mut discovery = true;
        let mut record = |refresh, numeric| {
            let row = monitor.sample_due(&p, Instant::now());
            let diag = row.details.zen_poll.unwrap();
            assert_eq!((diag.refresh, diag.numeric), (refresh, numeric));
            assert!(diag.reader_wait_us.is_some() && diag.dispatch_at_unix_ms.is_some());
            assert_eq!(diag.dispatch_late_us.is_none(), discovery);
            discovery = false;
            row.values
        };
        let status = || {
            let view = p.hardware_view();
            let cadence = view.zen.cadence().unwrap();
            (view.zen.status(Instant::now()), cadence.new, cadence.repeated)
        };
        assert_eq!(record(Some(Refresh::First), Some(true)), [Some(42.0)]);
        assert_eq!(record(Some(Refresh::Repeated), Some(true)), [None]);
        assert_eq!(status(), (FeedStatus::Receiving, 1, 1));
        assert_eq!(record(Some(Refresh::Backwards), Some(true)), [None]);
        // The source advanced relative to the previous poll, but has not passed the last accepted value's clock.
        assert_eq!(record(Some(Refresh::Advanced), Some(true)), [None]);
        assert_eq!(status(), (FeedStatus::Receiving, 1, 1));
        assert_eq!(record(None, None), [None]); // Stale source.
        assert_eq!(status(), (FeedStatus::Delayed, 1, 1));
        assert_eq!(record(Some(Refresh::Advanced), Some(true)), [Some(42.0)]);
        assert_eq!(status(), (FeedStatus::Receiving, 2, 1));
        // A config-only export has its own clock; equal or larger numbers cannot be compared across timestamp kinds.
        assert_eq!(record(Some(Refresh::First), Some(false)), [None]);
        let cache = p.hardware.lock().unwrap();
        assert_eq!(cache.sensors[ZEN]["a"].observations, 2);
        let totals = cache.view.zen.reliability().unwrap();
        assert_eq!((totals.successful(), totals.attempted, totals.failed, totals.failure_episodes), (3, 7, 4, 2));
    }

    #[test]
    fn reliability_counts_a_delayed_run_of_successful_repeats_and_freezes_it_in_the_result() {
        use crate::results::TestRunResult;

        crate::test_support::test_home();
        let progress = ProgressTracker::new();
        let base = chrono::Utc::now().timestamp_millis() - 14_000;
        // The first stamp has a 30 s grace. The second establishes a 2 s cadence but is already 12 s old.
        let mut stamps = [base, base + 2000, base + 2000, base + 4000, base + 4000, base + 14_000, base + 14_000].into_iter();
        let reader = Feed::start(ZEN, progress.timeline.clone(), ThreadPriority::Normal, move |_, _| {
            Ok(data(stamps.next(), &[("dimm", Some(42.0))]))
        });
        let mut monitor = Monitor::register(vec![reader], &progress, ThreadPriority::Normal, Integrations::default());
        for _ in 0..5 {
            monitor.sample_due(&progress, Instant::now());
        }
        let delayed = progress.hardware_view();
        assert_eq!(delayed.zen.status(Instant::now()), FeedStatus::Delayed);
        let totals = delayed.zen.reliability().unwrap();
        assert_eq!((totals.successful(), totals.failed, totals.failure_episodes, totals.delayed_episodes), (5, 0, 0, 1));
        assert_eq!((totals.distinct_refreshes, totals.repeated_refreshes), (Some(3), Some(2)));
        monitor.sample_due(&progress, Instant::now());
        let recovered = progress.hardware_view();
        assert_eq!(recovered.zen.status(Instant::now()), FeedStatus::Receiving);
        let later = Instant::now() + Duration::from_secs(35);
        let ended = recovered.at_end(later);
        let final_totals = ended.zen.reliability().unwrap();
        assert_eq!(final_totals.delayed_episodes, 2);
        assert!(final_totals.longest_refresh_gap_ms.unwrap() >= 35_000);
        assert_eq!(ended.at_end(later + Duration::from_secs(60)).zen.reliability(), Some(final_totals));

        progress.finish();
        // Simulate a poll already in flight when the tracker froze the indicator.
        let late = monitor.capture(&progress, PollPhase::Runtime(Instant::now()));
        assert!(late.details.zen_poll.is_none() && late.values == [None]);
        let mut result = TestRunResult::new(Default::default());
        progress.save_observations(&mut result);
        assert_eq!(result.feed_reliability[ZEN].attempted, 6);
        let raw = serde_json::to_value(&result).unwrap();
        assert_eq!(raw["feed_reliability"][ZEN]["delayed_episodes"], 1);
        assert_eq!(serde_json::from_value::<TestRunResult>(raw.clone()).unwrap().feed_reliability, result.feed_reliability);
        let mut older = raw;
        older.as_object_mut().unwrap().remove("feed_reliability");
        assert!(serde_json::from_value::<TestRunResult>(older).unwrap().feed_reliability.is_empty());
    }

    #[test]
    fn lhm_diagnostics_survive_discovery_and_misses_without_attaching_a_late_reply_to_the_next_tick() {
        let progress = ProgressTracker::new();
        let (release, wait) = mpsc::channel();
        let mut polls = 0;
        let reader = Feed::start(LIBRE, progress.timeline.clone(), ThreadPriority::Normal, move |_, diagnostics| {
            polls += 1;
            diagnostics.http_us = Some(polls);
            if polls == 2 {
                diagnostics.outcome = Outcome::ReadBody;
                return Err("body read failed".into());
            }
            if polls == 3 {
                let _ = wait.recv();
            }
            diagnostics.parse_us = Some(2);
            Ok(data(None, &[("slot", Some(polls as f64))]))
        });
        let mut monitor = Monitor::register(vec![reader], &progress, ThreadPriority::Normal, Integrations::default());
        let tick = || Instant::now() - Duration::from_millis(3);
        let discovery = monitor.sample_due(&progress, tick()).details.lhm_poll.unwrap();
        assert_eq!(discovery.outcome, Outcome::Ok);
        assert!(discovery.dispatch_at_unix_ms.is_some() && discovery.dispatch_late_us.is_none());
        assert!(discovery.reader_wait_us.is_some() && discovery.http_us.is_some() && discovery.parse_us.is_some());
        let failed = monitor.sample_due(&progress, tick());
        assert_eq!(failed.values, [None]);
        let json = serde_json::to_value(&failed).unwrap();
        assert_eq!(json["lhm_poll"]["outcome"], "read_body");
        assert!(json["lhm_poll"].get("parse_us").is_none());
        let failed = failed.details.lhm_poll.unwrap();
        assert!(failed.dispatch_late_us.unwrap() >= 3000 && failed.reader_wait_us.is_some());
        assert_eq!(failed.http_us, Some(2));
        let late = monitor.sample_due(&progress, tick()).details.lhm_poll.unwrap();
        assert_eq!(late.outcome, Outcome::CollectorDeadline);
        assert!(late.reader_wait_us.is_none() && late.http_us.is_none() && late.parse_us.is_none());
        release.send(()).unwrap();
        assert!(monitor.sample_due(&progress, tick()).details.lhm_poll.is_none()); // Backoff after the second consecutive miss.
        let recovery = monitor.sample_due(&progress, tick());
        assert_eq!(recovery.values, [Some(4.0)]);
        assert_eq!(recovery.details.lhm_poll.unwrap().http_us, Some(4));
        progress.finish();
        let final_row = serde_json::to_value(monitor.sample_due(&progress, tick())).unwrap();
        assert!(final_row.get("lhm_poll").is_none());
        let older: Frame = serde_json::from_value(serde_json::json!({"feeds": [], "values": []})).unwrap();
        assert!(older.details.lhm_poll.is_none() && older.details.zen_poll.is_none());
    }

    #[test]
    fn a_late_lhm_reader_keeps_its_discovery_transfer_budget_within_the_collectors_acceptance_window() {
        let capture_start = Instant::now();
        let reader_start = capture_start + Duration::from_millis(150);
        let mut req = Request {
            phase: PollPhase::Discovery,
            live_needed: true,
            capture_start,
            dispatched: capture_start,
            deadline: capture_start + READER_BUDGET,
            reply: mpsc::channel().0,
        };
        assert_eq!(req.lhm_http_deadline(reader_start) - reader_start, Duration::from_millis(400));
        assert_eq!(req.deadline - reader_start, Duration::from_millis(350));
        req.phase = PollPhase::BeforeWorkload;
        assert_eq!(req.lhm_http_deadline(reader_start) - reader_start, Duration::from_millis(400));
        req.phase = PollPhase::Runtime(capture_start);
        req.deadline = capture_start + LHM_RUN_READER_BUDGET;
        assert_eq!(req.lhm_http_deadline(reader_start) - reader_start, Duration::from_millis(650));
        assert_eq!(req.deadline - reader_start, Duration::from_millis(750));
    }

    #[test]
    fn registered_lhm_can_finish_after_500_ms_without_extending_a_blocked_zen_read() {
        use std::io::{Read, Write};
        use std::net::{Ipv4Addr, TcpListener};

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for delay in [0, 620, 0] {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0u8];
                    socket.read_exact(&mut byte).unwrap();
                    request.extend(byte);
                    assert!(request.len() < 1024);
                }
                assert!(request.starts_with(b"GET /data.json HTTP/1.0\r\n"));
                thread::sleep(Duration::from_millis(delay));
                let body =
                    r#"{"Children":[{"SensorId":"/amdcpu/0/temperature/0","Text":"CPU Package","Type":"Temperature","RawValue":42}]}"#;
                write!(socket, "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let progress = ProgressTracker::new();
        let (release, blocked) = mpsc::channel::<()>();
        let zen = Feed::start(ZEN, progress.timeline.clone(), ThreadPriority::Normal, move |req, _| {
            assert_eq!(req.deadline - req.capture_start, READER_BUDGET);
            if req.phase != PollPhase::Discovery {
                let _ = blocked.recv();
            }
            Ok(data(None, &[("zen", Some(40.0))]))
        });
        let lhm = Feed::start(LIBRE, progress.timeline.clone(), ThreadPriority::Normal, move |req, diagnostics| {
            assert_eq!((req.deadline - req.capture_start).as_millis(), if req.phase == PollPhase::Discovery { 500 } else { 900 });
            libre::poll_at(address, req.lhm_http_deadline(Instant::now()), diagnostics)
        });
        let mut monitor = Monitor::register(vec![zen, lhm], &progress, ThreadPriority::Normal, Integrations::default());
        assert_eq!(monitor.sample_due(&progress, Instant::now()).values, [Some(40.0), Some(42.0)]);
        for delayed in [true, false] {
            let start = Instant::now();
            let row = monitor.sample_due(&progress, start);
            assert_eq!(row.values, [None, Some(42.0)]);
            assert_eq!(row.details.zen_poll.unwrap().outcome, Outcome::CollectorDeadline);
            let lhm = row.details.lhm_poll.unwrap();
            assert_eq!(lhm.outcome, Outcome::Ok);
            if delayed {
                assert!(lhm.http_us.unwrap() >= 600_000);
            } else {
                // A quick LHM reply leaves only the 500 ms Zen deadline outstanding.
                assert!(start.elapsed() < Duration::from_millis(850));
            }
        }
        drop(release);
        server.join().unwrap();
    }

    #[test]
    fn lhm_response_timeouts_retry_on_normal_ticks_then_cap_until_success() {
        use Outcome::{Connect, Ok as Received, ReadBody, ReadHeaders};

        let progress = ProgressTracker::new();
        let mut attempts = [
            (Received, false), // Register the source.
            (ReadHeaders, true),
            (ReadBody, true),
            (ReadHeaders, true),
            (ReadBody, true),
            (ReadHeaders, true),
            (Received, false), // Recovery resets the miss count.
            (ReadBody, true),
            (ReadHeaders, true),
            (Connect, true), // A connection timeout takes the normal backoff for the third consecutive miss.
            (Received, false),
            (ReadBody, true),
            (ReadHeaders, false), // Non-timeout header error on the second miss waits two ticks.
            (Received, false),
        ]
        .into_iter();
        let reader = Feed::start(LIBRE, progress.timeline.clone(), ThreadPriority::Normal, move |_, diagnostics| {
            (diagnostics.outcome, diagnostics.timed_out) = attempts.next().unwrap();
            if diagnostics.outcome == Received { Ok(data(None, &[("cpu", Some(40.0))])) } else { Err("read failed".into()) }
        });
        let mut monitor = Monitor::register(vec![reader], &progress, ThreadPriority::Normal, Integrations::default());
        let on_tick = [
            Some(Received),
            Some(ReadHeaders),
            Some(ReadBody),
            Some(ReadHeaders),
            Some(ReadBody),
            None,
            None,
            Some(ReadHeaders),
            None,
            None,
            Some(Received),
            Some(ReadBody),
            Some(ReadHeaders),
            Some(Connect),
            None,
            None,
            Some(Received),
            Some(ReadBody),
            Some(ReadHeaders),
            None,
            Some(Received),
        ];
        for expected in on_tick {
            let row = monitor.sample_due(&progress, Instant::now());
            assert_eq!(row.details.lhm_poll.map(|p| p.outcome), expected);
        }
    }

    #[test]
    fn fixed_catalog_keeps_both_sources_in_one_tick_through_gaps_and_reconnection() {
        let p = ProgressTracker::new();
        let first_clock = chrono::Utc::now().timestamp_millis() - 20;
        let next_clock = first_clock + 10;
        let mut zen = [
            Some(data(Some(first_clock), &[("b", None), ("a", Some(38.25))])),
            Some(data(Some(first_clock), &[("a", Some(38.25)), ("b", Some(40.0))])),
            None,
            Some(data(Some(next_clock), &[("b", Some(0.0)), ("new", Some(99.0)), ("a", Some(39.0)), ("a", Some(40.0))])),
        ]
        .into_iter();
        let feeds = vec![
            Feed::start(ZEN, p.timeline.clone(), ThreadPriority::Normal, move |_, _| zen.next().unwrap().ok_or("read failed".into())),
            Feed::start(LIBRE, p.timeline.clone(), ThreadPriority::Normal, |_, _| Ok(data(None, &[("a", Some(42.0))]))),
        ];
        let mut monitor = Monitor::register(feeds, &p, ThreadPriority::Normal, Integrations::default());
        assert_eq!(monitor.sources(), [ZEN, LIBRE]);
        assert_eq!(monitor.columns.iter().map(|c| (c.source.as_str(), c.id.as_str())).collect::<Vec<_>>(), [
            (ZEN, "a"),
            (ZEN, "b"),
            (LIBRE, "a")
        ]);
        p.timeline.begin(Instant::now());
        let mut first = monitor.sample_due(&p, Instant::now());
        assert_eq!(first.values, [Some(38.25), None, Some(42.0)]);
        assert!(first.feeds[0].0.is_none() && first.feeds[0].1.is_some());
        first.details.retain_step_changes(1, Some(1), "Read");
        assert_eq!(first.details.feed_steps.len(), 2); // Discovery was during setup, even if first progress is already in step 1.
        let mut duplicate = monitor.sample_due(&p, Instant::now());
        assert_eq!(duplicate.values, [None, None, Some(42.0)]);
        assert!(duplicate.feeds[0].0.is_some() && duplicate.feeds[0].1.is_some());
        assert_eq!(duplicate.feeds[0].2, Some(first_clock));
        assert!(duplicate.feeds[1].2.is_none());
        let view = p.hardware_view();
        let now = Instant::now();
        assert_eq!(view.zen.status(now), FeedStatus::Receiving);
        assert_eq!(view.zen.status(now + Duration::from_secs(30)), FeedStatus::Delayed);
        assert_eq!(view.libre.status(now + Duration::from_secs(6)), FeedStatus::Delayed);
        let ended = view.at_end(now + Duration::from_secs(6));
        let later = now + Duration::from_secs(60);
        assert_eq!((ended.zen.status(later), ended.libre.status(later)), (FeedStatus::Receiving, FeedStatus::Delayed));
        duplicate.details.retain_step_changes(0, None, "");
        assert!(duplicate.details.feed_steps.is_empty());
        let missing = monitor.sample_due(&p, Instant::now());
        assert_eq!(missing.values, [None, None, Some(42.0)]);
        assert!(missing.feeds[0].1.is_none());
        assert_eq!(missing.feeds[0].2, Some(first_clock));
        assert_eq!(p.hardware_view().zen.status(Instant::now()), FeedStatus::Unavailable);
        assert_eq!(monitor.sample_due(&p, Instant::now()).values, [None, Some(0.0), Some(42.0)]);
        assert_eq!(p.hardware_view().zen.status(Instant::now()), FeedStatus::Receiving);
        let cache = p.hardware.lock().unwrap();
        assert_eq!(cache.sensors[ZEN]["a"].observations, 1);
        assert_eq!(cache.sensors[ZEN]["b"].min.value, 0.0);
        assert!(!cache.sensors[ZEN].contains_key("new"));
        assert_eq!(cache.sensors[LIBRE]["a"].observations, 4);
        drop(cache);
        p.finish();
        assert_eq!(monitor.sample_due(&p, Instant::now()).values, [None; 3]);
        // A late reply from a poll already in flight and time spent on the results screen cannot change the final feed dot.
        // The independent writer can still report a failed sync.
        p.hardware.lock().unwrap().view.unavailable(Companion::Libre);
        p.set_history_status(crate::hardware::HistoryStatus::Failed);
        p.finish();
        let final_view = p.hardware_view();
        assert_eq!(final_view.libre.status(Instant::now() + Duration::from_secs(60)), FeedStatus::Receiving);
        assert_eq!(final_view.history, crate::hardware::HistoryStatus::Failed);
    }

    #[test]
    fn registered_feed_retries_after_one_two_then_three_ticks_and_resets_on_reply() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let progress = ProgressTracker::new();
        let polls = Arc::new(AtomicUsize::new(0));
        let worker_polls = Arc::clone(&polls);
        let first_stamp = chrono::Utc::now().timestamp_millis() - 100;
        let mut responses = [Some(1.0), None, None, None, None, Some(2.0), None, Some(3.0)].into_iter();
        let feed = Feed::start(ZEN, progress.timeline.clone(), ThreadPriority::Normal, move |_, diagnostics| {
            let count = worker_polls.fetch_add(1, Ordering::Relaxed);
            diagnostics.file_us = Some(87);
            let Some(value) = responses.next().unwrap() else {
                diagnostics.outcome = Outcome::OpenFile;
                diagnostics.os_error = Some(32);
                return Err("file was locked".into());
            };
            let stamp = first_stamp + count as i64;
            diagnostics.refresh_source = Some(RefreshSource::SampledAt);
            diagnostics.refresh_at_unix_ms = Some(stamp);
            diagnostics.parse_us = Some(33);
            Ok(data(Some(stamp), &[("dimm", Some(value))]))
        });
        let mut monitor = Monitor::register(vec![feed], &progress, ThreadPriority::Normal, Integrations::default());
        let expected = [
            (1, Some(1.0)), // Discovery.
            (2, None),
            (3, None), // First miss is retried on the next tick.
            (3, None),
            (4, None), // Second miss waits two ticks.
            (4, None),
            (4, None),
            (5, None),
            (5, None),
            (5, None),
            (6, Some(2.0)), // Both later retries took three ticks.
            (7, None),
            (8, Some(3.0)), // The next isolated miss again costs one tick.
        ];
        let mut previous_polls = 0;
        for (expected_polls, value) in expected {
            let row = monitor.sample_due(&progress, Instant::now());
            assert_eq!(row.values, [value]);
            assert_eq!(polls.load(Ordering::Relaxed), expected_polls);
            if previous_polls == expected_polls {
                assert!(row.details.zen_poll.is_none());
            } else {
                let diag = row.details.zen_poll.unwrap();
                assert_eq!(diag.file_us, Some(87));
                if value.is_some() {
                    assert_eq!((diag.outcome, diag.parse_us), (Outcome::Ok, Some(33)));
                    assert!(diag.os_error.is_none());
                } else {
                    assert_eq!((diag.outcome, diag.os_error), (Outcome::OpenFile, Some(32)));
                    assert!(diag.parse_us.is_none() && diag.refresh_at_unix_ms.is_none() && diag.numeric.is_none());
                }
            }
            previous_polls = expected_polls;
        }
        let view = progress.hardware_view();
        let totals = view.zen.reliability().unwrap();
        assert_eq!((totals.attempted, totals.failed, totals.failure_episodes, totals.delayed_episodes), (8, 5, 2, 0));
    }

    #[test]
    fn stale_discovery_preserves_the_catalog_without_polling_again_or_starting_a_live_only_sampler() {
        use crate::live_history::Recorder;
        use crate::results::Record;

        let progress = Arc::new(ProgressTracker::new());
        let reader = Feed::start(ZEN, progress.timeline.clone(), ThreadPriority::Normal, |req, diagnostics| {
            assert!(req.phase == PollPhase::Discovery);
            diagnostics.outcome = Outcome::Stale;
            Ok(FeedData { fresh: false, ..data(Some(123), &[("dimm", Some(39.0))]) })
        });
        let mut monitor = Monitor::register(vec![reader], &progress, ThreadPriority::Normal, Integrations::default());
        assert_eq!(monitor.discovery()[ZEN], "stale");
        assert_eq!(progress.hardware_view().zen.status(Instant::now()), FeedStatus::Unavailable);
        assert_eq!(monitor.columns[0].id, "dimm");
        assert!(!monitor.has_live_readers());
        let discovery = monitor.sample_due(&progress, Instant::now());
        assert_eq!(discovery.details.zen_poll.unwrap().outcome, Outcome::Stale);
        assert_eq!(discovery.values, [None]);
        let next = monitor.sample_due(&progress, Instant::now());
        assert!(next.details.zen_poll.is_none() && next.feeds[0].1.is_none());
        assert_eq!(next.values, [None]);
        assert!(Recorder::start(Record::Off, Some(false), None, &progress, None, monitor, (Instant::now(), |_| {})).unwrap().is_none());
        assert_eq!(progress.hardware_view().zen.reliability(), Some(&super::super::FeedReliability::default()));
    }

    #[test]
    fn discovery_uses_the_saved_switches_and_releases_a_timings_only_reader_after_capture() {
        let home = crate::test_support::test_home();
        let path = crate::settings_file::path(&crate::home::window_settings_name());
        let snapshot = home.join("timings.json");
        let doc = serde_json::json!({
            "schema": "zentimings.snapshot", "schema_version": "1.0", "export": {"serial_numbers":"omitted","raw_dumps":"omitted"},
            "config": {"timings":{"per_dct":[{"dct":0,"timings":{"CL":30}}]}},
            "readings": {"stale":false,"sampled_at": chrono::Utc::now().to_rfc3339(), "dimm":[{"module_index":0,"dimm_temp_c":41}]}
        });
        std::fs::write(&snapshot, doc.to_string()).unwrap();
        let save = |settings: &Integrations| {
            crate::settings_file::save(&path, &serde_json::to_vec(&serde_json::json!({"integrations":settings})).unwrap()).unwrap();
        };
        let mut settings = Integrations {
            auto_detect: false,
            zen_sensors: false,
            libre_sensors: false,
            zen_file: Some(snapshot),
            sample_seconds: 5,
            ..Default::default()
        };
        save(&settings);
        let p = ProgressTracker::new();
        let disabled = Monitor::discover(&p, ThreadPriority::Normal);
        assert!(disabled.sources().is_empty());
        assert_eq!(disabled.settings.period(), Duration::from_secs(5));
        assert_eq!(p.hardware_view().timings, FeedStatus::Off);
        settings.auto_detect = true;
        save(&settings);
        let mut monitor = Monitor::discover(&p, ThreadPriority::Normal);
        assert_eq!(monitor.sources(), [ZEN]);
        assert!(monitor.feeds[0].requests.is_none());
        assert_eq!(monitor.discovery()[ZEN], "timings_only");
        let first = monitor.sample_due(&p, Instant::now());
        assert!(monitor.columns.is_empty() && first.values.is_empty());
        let diag = first.details.zen_poll.unwrap();
        assert_eq!((diag.outcome, diag.numeric, diag.refresh), (Outcome::Ok, Some(false), Some(Refresh::First)));
        assert_eq!(diag.refresh_at_unix_ms, first.feeds[0].2);
        assert!(diag.file_us.is_some() && diag.parse_us.is_some());
        let next = monitor.sample_due(&p, Instant::now());
        assert!(next.feeds[0].1.is_none() && next.details.zen_poll.is_none());
        let view = p.hardware_view();
        assert_eq!((view.timings, view.zen.status(Instant::now())), (FeedStatus::Captured, FeedStatus::Off));
    }

    #[test]
    fn a_failed_writer_is_visible_while_the_sensor_summary_still_updates() {
        use crate::live_history::{Recorder, Retention};
        use crate::results::Record;
        crate::test_support::test_home();
        crate::logfile::create_dir().unwrap();
        let id = crate::run_context::run_id();
        let name = crate::home::logs().join(format!("{}.{id}.cli.live.jsonl", crate::run_context::run_file_stem()));
        std::fs::write(&name, b"existing history").unwrap();
        let p = Arc::new(ProgressTracker::new());
        let reader = Feed::start(LIBRE, p.timeline.clone(), ThreadPriority::Normal, |_, _| Ok(data(None, &[("slot", Some(41.0))])));
        let monitor = Monitor::register(vec![reader], &p, ThreadPriority::Normal, Integrations::default());
        p.begin_suite(Instant::now(), Some(1), None, 1, false, Arc::from([]));
        Recorder::start(Record::Off, Some(true), Some(Retention::Paired), &p, None, monitor, (Instant::now(), |_| {}))
            .unwrap()
            .unwrap()
            .finish();
        assert_eq!(std::fs::read(&name).unwrap(), b"existing history");
        let cache = p.hardware.lock().unwrap();
        assert_eq!(cache.view.history, super::super::HistoryStatus::Failed);
        assert!(cache.sensors[LIBRE]["slot"].observations >= 2);
        assert_eq!(cache.view.libre.status(Instant::now()), FeedStatus::Receiving);
    }

    #[test]
    fn discovery_deadline_freezes_the_available_catalog_and_ignores_a_late_reply() {
        let p = ProgressTracker::new();
        let (release, blocked) = mpsc::channel();
        let feeds = vec![
            Feed::start(ZEN, p.timeline.clone(), ThreadPriority::Normal, move |_, _| {
                let _ = blocked.recv();
                Ok(data(Some(20), &[("late", Some(90.0))]))
            }),
            Feed::start(LIBRE, p.timeline.clone(), ThreadPriority::Normal, |_, _| Ok(data(None, &[("dimm", Some(41.0))]))),
            Feed::start("absent", p.timeline.clone(), ThreadPriority::Normal, |_, _| Err("absent".into())),
        ];
        let mut monitor = Monitor::register(feeds, &p, ThreadPriority::Normal, Integrations::default());
        let _ = release.send(());
        assert_eq!(monitor.columns.len(), 1);
        assert_eq!(monitor.discovery(), BTreeMap::from([(ZEN, "timeout"), (LIBRE, "registered"), ("absent", "unavailable")]));
        for start in [true, false] {
            let row = monitor.sample_due(&p, Instant::now());
            assert_eq!(row.values, [Some(41.0)]);
            assert!(row.feeds[0].1.is_none() && row.feeds[1].1.is_some());
            assert_eq!(row.details.lhm_poll.unwrap().outcome, Outcome::Ok);
            if start {
                let diag = row.details.zen_poll.unwrap();
                assert_eq!(diag.outcome, Outcome::CollectorDeadline);
                assert!(diag.dispatch_at_unix_ms.is_some() && diag.dispatch_late_us.is_none());
                assert!(diag.reader_wait_us.is_none() && diag.file_us.is_none());
            } else {
                assert!(row.details.zen_poll.is_none());
            }
        }
    }

    #[test]
    fn the_recording_limit_counts_registered_sensors_across_sources() {
        let p = ProgressTracker::new();
        let feeds = vec![
            Feed::start(ZEN, p.timeline.clone(), ThreadPriority::Normal, |_, _| {
                let readings = (0..MAX_COLUMNS - 1).map(|n| Reading::new(format!("sensor/{n}"), "DIMM".into(), "°C", None)).collect();
                Ok(FeedData { readings, sampled_at_unix_ms: None, fresh: true, timings: None })
            }),
            Feed::start(LIBRE, p.timeline.clone(), ThreadPriority::Normal, |_, _| Ok(data(None, &[("a", Some(0.0)), ("b", Some(42.5))]))),
        ];
        let mut monitor = Monitor::register(feeds, &p, ThreadPriority::Normal, Integrations::default());
        assert_eq!(monitor.columns.len(), MAX_COLUMNS);
        assert_eq!(monitor.discovery()[ZEN], "no_numeric_readings");
        assert!(monitor.feeds[0].requests.is_none() && monitor.feeds[1].requests.is_some());
        let last = monitor.columns.last().unwrap();
        assert_eq!((last.source.as_str(), last.id.as_str()), (LIBRE, "a"));
        let row = monitor.sample_due(&p, Instant::now());
        assert_eq!(row.values.len(), MAX_COLUMNS);
        assert_eq!(row.values[MAX_COLUMNS - 1], Some(0.0));
    }

    #[test]
    fn recorder_and_live_off_update_the_same_sensor_summary() {
        use crate::hardware::poll::ProviderRefresh;
        use crate::live_history::{LATEST_FILE, Recorder};
        use crate::results::Record;

        const INSTANCE: &str = "d563f583-cbba-4cf4-8b41-80d8327ae77f";
        const COMPLETED: i64 = 1_797_551_720_348;
        crate::test_support::test_home();
        let path = crate::home::logs().join(LATEST_FILE);
        for (live, stamped) in [(false, false), (true, false), (true, true)] {
            // The stamped run observes the same completed hardware update on discovery and on the final poll.
            let final_value = if stamped { 40.0 } else { 42.0 };
            let p = Arc::new(ProgressTracker::new());
            let reader = Feed::start(LIBRE, p.timeline.clone(), ThreadPriority::Normal, move |req, diagnostics| {
                diagnostics.http_us = Some(35);
                diagnostics.parse_us = Some(7);
                diagnostics.provider_refresh =
                    stamped.then(|| ProviderRefresh { instance_id: INSTANCE.into(), sequence: 42, completed_at_unix_ms: COMPLETED });
                Ok(data(None, &[("slot", Some(if req.phase == PollPhase::Discovery { 40.0 } else { final_value }))]))
            });
            let settings = Integrations { sample_seconds: 5, ..Default::default() };
            let monitor = Monitor::register(vec![reader], &p, ThreadPriority::Normal, settings);
            p.begin_suite(Instant::now(), Some(1), None, 1, false, Arc::from([]));
            p.start_new_cycle(1);
            p.start_test(1, "Read", Instant::now(), None, true);
            Recorder::start(Record::Off, Some(live), None, &p, None, monitor, (Instant::now(), |_| {})).unwrap().unwrap().finish();
            let cache = p.hardware.lock().unwrap();
            let sensor = &cache.sensors[LIBRE]["slot"];
            assert_eq!((sensor.min.value, sensor.max.value), (40.0, final_value));
            assert!(sensor.observations >= 2);
            let totals = cache.view.libre.reliability().unwrap();
            assert_eq!((totals.attempted, totals.failed), (sensor.observations, 0));
            assert_eq!(
                (totals.distinct_refreshes, totals.repeated_refreshes),
                (stamped.then_some(1), stamped.then_some(totals.attempted - 1))
            );
            assert_eq!(totals.longest_refresh_gap_ms.is_some(), stamped);
            assert_eq!(path.is_file(), live);
            assert_eq!(cache.view.history, if live { super::super::HistoryStatus::Finished } else { super::super::HistoryStatus::Off });
            if live {
                let file = std::fs::read_to_string(&path).unwrap();
                let rows: Vec<serde_json::Value> = file.lines().map(|s| serde_json::from_str(s).unwrap()).collect();
                assert_eq!(rows[0]["discovery"][LIBRE], "registered");
                assert_eq!(rows[0]["sample_period_ms"], 5000);
                assert_eq!(rows[0]["sensors"][0]["id"], "slot");
                assert_eq!(rows[1]["values"][0], 40.0);
                assert_eq!(rows[1]["lhm_poll"]["outcome"], "ok");
                assert_eq!(rows[1]["lhm_poll"]["http_us"], 35);
                assert!(rows[1]["lhm_poll"].get("dispatch_late_us").is_none());
                assert_eq!(rows[1]["feed_steps"][0]["cycle"], 0);
                let last = rows.last().unwrap();
                assert_eq!(last["ended"], true);
                assert_eq!(last["values"][0], final_value);
                assert_eq!(last["lhm_poll"]["parse_us"], 7);
                assert_eq!(last["feed_steps"], serde_json::json!([]));
                let stamp = serde_json::json!({"instance_id": INSTANCE, "sequence": 42, "completed_at_unix_ms": COMPLETED});
                assert_ne!(rows[1]["seq"], last["seq"]);
                for row in [&rows[1], last] {
                    assert_eq!(row["lhm_poll"].get("provider_refresh"), stamped.then_some(&stamp));
                    assert!(row["feeds"][0][2].is_null());
                }
            }
        }
    }
}
