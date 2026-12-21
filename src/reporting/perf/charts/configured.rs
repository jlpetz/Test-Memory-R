//! Chart measurements joined to the registered kernel and actual geometry of each step.
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::{ChartPanel, ChartPoint, Steps};

/// A declared series, requested working set per worker, and one-based repeat. Actual bytes are saved separately.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepSample {
    pub series: String,
    pub label: String,
    pub requested_bytes: u64,
    pub repeat: u32,
    /// Symbolic tier resolved on this allocation. Nominal bytes are zero until the actual step is sized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
}

/// Revision one counts read + written bytes for copies and payload bytes for reads and writes.
/// New methods/revisions can load in older builds and leave their primary figures in the step report.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MeasurementMethod {
    DependentReadV1,
    FencedLineWriteV1,
    SequentialReadV1,
    SequentialCachedWriteV1,
    SequentialStreamingWriteV1,
    SequentialCachedCopyV1,
    SequentialStreamingCopyV1,
    IndexedSequentialReadV1,
    IndexedSequentialWriteV1,
    IndexedSequentialCopyV1,
    IndexedRandomReadV1,
    IndexedRandomWriteV1,
    IndexedRandomCopyV1,
    PairedTurnaroundV1,
    #[serde(other)]
    Unknown,
}

impl MeasurementMethod {
    /// Use only the actual registered function from the resolved step. An author can freely name a plan, block or local test.
    pub(crate) fn registered(function: &str) -> Option<Self> {
        use MeasurementMethod::*;
        match function {
            "Lat-L1-Read"
            | "Lat-L2-Read"
            | "Lat-L3-Read"
            | "Lat-L3-Read-Clean"
            | "Lat-DRAM-Read"
            | "Lat-DRAM-Read-Clean"
            | "Lat-DRAMFull-Read" => return Some(DependentReadV1),
            super::super::WRITE_LATENCY_TEST => return Some(FencedLineWriteV1),
            super::super::TURNAROUND_TEST => return Some(PairedTurnaroundV1),
            _ => {}
        }
        let parts = function.strip_prefix("Spd-")?;
        if let Some(indexed) = parts.strip_prefix("Indexed-") {
            return match indexed {
                "Seq-Read-256" => Some(IndexedSequentialReadV1),
                "Seq-Write-256" => Some(IndexedSequentialWriteV1),
                "Seq-Copy-256" => Some(IndexedSequentialCopyV1),
                "Rand-Read-256" => Some(IndexedRandomReadV1),
                "Rand-Write-256" => Some(IndexedRandomWriteV1),
                "Rand-Copy-256" => Some(IndexedRandomCopyV1),
                _ => None,
            };
        }
        let (tier, rest) = parts.split_once('-')?;
        let (operation, width) = rest.split_once('-')?;
        if !matches!(width, "128" | "256" | "512") {
            return None;
        }
        let streaming = match tier {
            "L1" | "L2" | "L3" => false,
            "DRAMSmall" | "DRAMFull" => true,
            _ => return None,
        };
        Some(match (operation, streaming) {
            ("Read", _) => SequentialReadV1,
            ("Write", false) => SequentialCachedWriteV1,
            ("Write", true) => SequentialStreamingWriteV1,
            ("Copy", false) => SequentialCachedCopyV1,
            ("Copy", true) => SequentialStreamingCopyV1,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        use MeasurementMethod::*;
        match self {
            DependentReadV1 => "Dependent read P50",
            FencedLineWriteV1 => "Fenced write P50 / 64 B",
            SequentialReadV1 => "Sequential read",
            SequentialCachedWriteV1 => "Sequential cached write",
            SequentialStreamingWriteV1 => "Sequential streaming write",
            SequentialCachedCopyV1 => "Sequential cached copy",
            SequentialStreamingCopyV1 => "Sequential streaming copy",
            IndexedSequentialReadV1 => "Indexed sequential read",
            IndexedSequentialWriteV1 => "Indexed sequential cached write",
            IndexedSequentialCopyV1 => "Indexed sequential cached copy",
            IndexedRandomReadV1 => "Indexed random read",
            IndexedRandomWriteV1 => "Indexed random cached write",
            IndexedRandomCopyV1 => "Indexed random cached copy",
            PairedTurnaroundV1 => "Paired read/write turnaround",
            Unknown => "Unknown",
        }
    }
}

use crate::results::{TestResult, TestRunResult};
use crate::run_context::{TestConfigSnapshot, ThreadSnapshot};

struct Observation {
    speed: Option<f64>,
    p5: Option<f64>,
    p50: Option<f64>,
    p95: Option<f64>,
    p99: Option<f64>,
    stopped: bool,
}

impl Observation {
    fn recorded(test: Option<&TestResult>) -> Self {
        let ran = test.filter(|t| t.stopped_by.as_deref() != Some("index_unavailable") && (t.duration_ms > 0 || t.bytes_processed > 0));
        Self {
            speed: ran.map(|t| t.throughput_mib_s),
            p5: ran.and_then(|t| t.latency_p5_ns),
            p50: ran.and_then(|t| t.latency_p50_ns),
            p95: ran.and_then(|t| t.latency_p95_ns),
            p99: ran.and_then(|t| t.latency_p99_ns),
            stopped: ran.is_some_and(|t| t.stopped_by.as_deref() == Some("stopped")),
        }
    }
}

struct StepInfo<'a> {
    config: &'a TestConfigSnapshot,
    method: MeasurementMethod,
    threads: &'a ThreadSnapshot,
    label: String,
    key: (Option<String>, String, usize),
    visit: Option<(u32, u32, u32)>,
}

impl StepInfo<'_> {
    fn observation(&self, obs: Observation) -> Option<ChartPoint> {
        let config = self.config;
        let latency = matches!(self.method, MeasurementMethod::DependentReadV1 | MeasurementMethod::FencedLineWriteV1);
        let panel = match (config.sweep.is_some(), latency) {
            (true, true) => ChartPanel::SweepLatency,
            (true, false) => ChartPanel::SweepBandwidth,
            (false, true) => ChartPanel::ConfiguredLatency,
            (false, false) => ChartPanel::ConfiguredBandwidth,
        };
        let value = if latency { obs.p50 } else { obs.speed };
        let figure = value
            .filter(|v| v.is_finite() && *v >= 0.)
            .map_or(super::Figure::NotReached, |v| super::Figure::Measured { value: v, cut_short: obs.stopped });
        let mut point = super::configured_point(
            panel,
            String::new(),
            Some(config),
            self.threads.thread_count,
            figure,
            if latency { 1. } else { 1024. },
        );
        // A kernel name alone says nothing about the size a configurable test actually exercised.
        point.extent_bytes?;
        let names = [&config.name, &config.test, &config.function];
        point.label = names.into_iter().find(|s| !s.is_empty()).unwrap_or(&self.label).clone();
        let local = &self.key.1;
        if !local.is_empty() && !names.contains(&local) {
            point.step_alias = Some(local.clone());
        }
        point.step_label = Some(self.label.clone());
        point.step_key = Some(self.key.clone());
        point.visit = self.visit;
        point.p5_ns = obs.p5;
        point.p95_ns = obs.p95;
        point.p99_ns = obs.p99;
        point.method = Some(self.method.label().into());
        point.registered_method = Some(self.method);
        point.width_bits = point.width_bits.or_else(|| config.function.rsplit('-').next()?.parse().ok());
        point.sweep = config.sweep.clone();
        if let (Some(s), Some((outer, pass, cycle))) = (&mut point.sweep, self.visit) {
            s.series = format!("{outer}:{pass}:{cycle}:{}", s.series);
            s.label = format!("{} · {outer}/{pass}/{cycle}", s.label);
        }
        Some(point)
    }

    fn turnaround(&self, out: &mut Vec<ChartPoint>, summaries: &[&crate::loaded::LoadedSummary]) {
        let table = super::super::measured_load(summaries, self.threads);
        let record = super::PerfRecord::from(&super::PerfSummary { grid: None, under_load: Some(table) });
        let Some(load) = record.under_load else { return };
        let from = out.len();
        super::turnaround_points(out, &load, summaries);
        for point in &mut out[from..] {
            point.step_key = Some(self.key.clone());
            point.step_label = Some(self.label.clone());
            point.visit = self.visit;
        }
    }
}

fn recognized(c: &TestConfigSnapshot) -> Option<MeasurementMethod> {
    c.measurement.or_else(|| MeasurementMethod::registered(&c.function)).filter(|m| *m != MeasurementMethod::Unknown)
}

fn outer_cycles(result: &TestRunResult, manifest: &crate::manifest::Manifest) -> u32 {
    let run = &result.run_config.execution;
    // Older per-plan files copied both timing limits from the first allocation into the top-level snapshot.
    let copied_local = manifest.run.allocation == crate::manifest::Allocation::PerPlan
        && result.allocations.first().is_some_and(|a| {
            let local = &a.config.execution;
            local.cycles_requested == run.cycles_requested && local.duration_secs_requested == run.duration_secs_requested
        });
    if !copied_local {
        return run.cycles_requested.unwrap_or(manifest.run.cycles);
    }
    let args = &result.run_config.command_line;
    if let Some(cycles) = args.iter().rev().find_map(|arg| arg.strip_prefix("cycles=")).and_then(|value| value.parse().ok()) {
        return cycles;
    }
    // A targeted invocation defaults to one cycle unless duration= was given. A named preset and a manifest are mutually exclusive.
    if crate::session::test_filter(args).is_some() && !args.iter().any(|arg| arg.starts_with("duration=")) {
        return 1;
    }
    manifest.run.cycles
}

/// Keep a legacy step's original report accessible when the saved file cannot identify a benchmark curve.
pub(super) fn notes(result: &TestRunResult) -> Vec<String> {
    let mut notes = Vec::new();
    if let Some(m) = &result.manifest {
        if let Some(reason) = &result.manifest_setup_failure {
            notes.push(format!("Allocation setup failed · {reason}"));
        }
        let outer = outer_cycles(result, m);
        let mut visits = HashMap::<&str, HashSet<(u32, u32)>>::new();
        for v in result.cycles.iter().filter_map(|c| c.visit.as_ref()) {
            visits.entry(&v.block).or_default().insert((v.outer_cycle, v.pass));
        }
        for block in &m.blocks {
            let expected = u64::from(outer) * u64::from(block.passes);
            let observed = visits.get(block.id.as_str()).map_or(0, |v| v.len() as u64);
            if observed < expected {
                notes.push(format!("{} [{}] · {observed} of {expected} planned block visits recorded", block.label, block.id));
            }
        }
    } else if result.run_config.config_name.is_none() {
        return notes;
    }
    for (i, c) in result.run_config.tests.iter().enumerate() {
        // An unentered per-plan allocation never had a working set to save.
        if c.manifest_block.is_some() {
            continue;
        }
        let reason = if recognized(c).is_some_and(|m| m != MeasurementMethod::PairedTurnaroundV1)
            && c.extent_bytes == 0
            && c.measure.as_ref().and_then(|m| m.block_bytes).is_none()
        {
            "the result did not record its working set"
        } else if recognized(c).is_none()
            && (c.measurement == Some(MeasurementMethod::Unknown) || MeasurementMethod::registered(c.name.trim_end_matches("_A")).is_some())
        {
            "the result does not identify a supported measurement method"
        } else {
            continue;
        };
        notes.push(format!("Step {} ({}) is available in its step report; {reason}.", i + 1, c.label));
    }
    notes
}

/// Ordinary named configs keep their existing cycle-average semantics. Comparison identity uses the local ID and occurrence.
pub(super) fn points(steps: &Steps<'_>, configured: bool) -> Vec<ChartPoint> {
    let mut out = Vec::new();
    let stopped: HashSet<_> =
        steps.result.cycles.iter().flat_map(|c| &c.tests).filter(|t| t.stopped_by.as_deref() == Some("stopped")).map(|t| t.step).collect();
    let mut occurrences = HashMap::new();
    let unavailable: HashSet<_> = steps
        .result
        .cycles
        .iter()
        .flat_map(|c| &c.tests)
        .filter(|t| t.stopped_by.as_deref() == Some("index_unavailable"))
        .map(|t| t.step)
        .collect();
    for step in &steps.steps {
        let config = step.config;
        let Some(method) = recognized(config) else { continue };
        if !configured && !config.function.starts_with("Spd-Indexed-") {
            continue;
        }
        let local = config.id.as_deref().unwrap_or(&config.test);
        let count = occurrences.entry(local).or_insert(0_usize);
        *count += 1;
        let info = StepInfo {
            config,
            method,
            threads: &steps.result.run_config.threads,
            label: format!("Step {}", step.average.step),
            key: (config.manifest_block.clone(), local.into(), *count),
            visit: None,
        };
        if method == MeasurementMethod::PairedTurnaroundV1 {
            let levels = steps
                .result
                .cycles
                .iter()
                .flat_map(|c| &c.tests)
                .filter(|t| t.step == step.average.step)
                .filter_map(|t| t.loaded.as_deref())
                .collect::<Vec<_>>();
            info.turnaround(&mut out, &levels);
        } else {
            let a = step.average;
            let obs = Observation {
                speed: (a.runs > 0 && !unavailable.contains(&a.step)).then_some(a.avg_throughput_mib_s),
                p5: a.latency_p5_ns,
                p50: a.latency_p50_ns,
                p95: a.latency_p95_ns,
                p99: a.latency_p99_ns,
                stopped: stopped.contains(&a.step),
            };
            out.extend(info.observation(obs));
        }
    }
    out
}

/// A visit has one local cycle's observations and the allocator snapshot active at that time. An interrupted sweep retains its holes.
pub(super) fn visits(result: &TestRunResult) -> Vec<ChartPoint> {
    let mut out = Vec::new();
    let blocks = result
        .manifest
        .as_ref()
        .map(|m| m.blocks.iter().map(|b| (b.id.as_str(), b.label.as_str())).collect::<HashMap<_, _>>())
        .unwrap_or_default();
    let allocations: HashMap<_, _> = result.allocations.iter().map(|a| (a.id, a)).collect();
    for cycle in &result.cycles {
        let Some(v) = &cycle.visit else { continue };
        let (first, plan) = match allocations.get(&v.allocation_id) {
            Some(a) => (a.first_step, &a.config),
            None if result.allocations.is_empty() && v.allocation_id == 1 => (1, &result.run_config),
            None => continue,
        };
        let name = blocks.get(v.block.as_str()).copied().unwrap_or(&v.block);
        let tests: HashMap<_, _> = cycle.tests.iter().map(|t| (t.step, t)).collect();
        let mut occurrences = HashMap::new();
        for (n, c) in plan.tests.iter().enumerate().filter(|(_, c)| c.manifest_block.as_deref() == Some(&v.block)) {
            let Some(method) = recognized(c) else { continue };
            let step = first + n;
            let local = c.id.as_deref().and_then(|id| id.split_once(':').map(|(_, id)| id)).unwrap_or(&c.test);
            let count = occurrences.entry(local).or_insert(0_usize);
            *count += 1;
            let obs = tests.get(&step).copied();
            if obs.is_some_and(|t| t.name != c.name) {
                continue;
            }
            let info = StepInfo {
                config: c,
                method,
                threads: &plan.threads,
                label: format!("{name} · {}/{}/{} · step {step}", v.outer_cycle, v.pass, v.local_cycle),
                key: (Some(v.block.clone()), local.into(), *count),
                visit: Some((v.outer_cycle, v.pass, v.local_cycle)),
            };
            let from = out.len();
            if method == MeasurementMethod::PairedTurnaroundV1 {
                let summary = obs.and_then(|t| t.loaded.as_deref());
                info.turnaround(&mut out, summary.as_slice());
            } else {
                out.extend(info.observation(Observation::recorded(obs)));
            }
            for point in &mut out[from..] {
                point.allocation_id = Some(v.allocation_id);
            }
        }
    }
    out
}
