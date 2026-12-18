//! Versioned working-set probes. Shared probes summarize each worker percentile by its median across workers.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{CacheTier, CalibrationCpus, CalibrationResults, CpuSignature, ProbeStatistics};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    Alone,
    Siblings,
    Loaded,
}

impl Anchor {
    pub fn label(self) -> &'static str {
        match self {
            Self::Alone => "One thread",
            Self::Siblings => "Two threads on one core",
            Self::Loaded => "Every CPU on the node",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Probe {
    pub requested_bytes: usize,
    pub repeat: u32,
    pub statistics: Option<ProbeStatistics>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Phase {
    pub anchor: Anchor,
    pub label: String,
    pub probes: Vec<Probe>,
}

impl Phase {
    pub(super) fn new(anchor: Anchor, label: &str) -> Self {
        Self { anchor, label: label.to_owned(), probes: Vec::new() }
    }

    pub(super) fn record(&mut self, requested_bytes: usize, repeat: u32, statistics: &Option<ProbeStatistics>) {
        self.probes.push(Probe { requested_bytes, repeat, statistics: statistics.clone() });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Complete,
    Stopped,
    Failed,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Complete => "Complete",
            Self::Stopped => "Stopped",
            Self::Failed => "Failed",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Capture {
    format: String,
    version: u32,
    pub calibration_id: String,
    pub started_at: DateTime<Utc>,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub cpu: CpuSignature,
    pub placement: CalibrationCpus,
    pub page_size: String,
    pub phases: Vec<Phase>,
    pub selected: Option<CalibrationResults>,
}

const FORMAT: &str = "tmr-calibration-curve";

impl Capture {
    pub(super) fn new(
        id: &str, started_at: DateTime<Utc>, cpu: CpuSignature, placement: CalibrationCpus, page_size: String, phases: Vec<Phase>,
        result: &Result<CalibrationResults, String>,
    ) -> Self {
        let (status, error, selected) = match result {
            Ok(value) => {
                let mut selected = value.clone();
                selected.calibration_id = Some(id.into());
                (Status::Complete, None, Some(selected))
            }
            Err(error) if error == super::STOPPED => (Status::Stopped, None, None),
            Err(error) => (Status::Failed, Some(error.clone()), None),
        };
        Self {
            format: FORMAT.into(),
            version: 1,
            calibration_id: id.into(),
            started_at,
            status,
            error,
            cpu,
            placement,
            page_size,
            phases,
            selected,
        }
    }

    pub fn path_for_id(id: &str) -> Result<PathBuf, String> {
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Invalid calibration ID".into());
        }
        Ok(crate::home::results().join(format!("{id}.calibration.json")))
    }

    pub(super) fn save(&self) -> Result<PathBuf, String> {
        let path = Self::path_for_id(&self.calibration_id)?;
        std::fs::create_dir_all(crate::home::results()).map_err(|error| error.to_string())?;
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        crate::atomic_file::write_atomically(&path, &bytes)?;
        Ok(path)
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|error| format!("Could not open {}: {error}", path.display()))?;
        let curve: Self = serde_json::from_reader(std::io::BufReader::new(file)).map_err(|error| format!("{}: {error}", path.display()))?;
        if curve.format != FORMAT || curve.version != 1 {
            return Err(format!("Unsupported calibration curve format in {}", path.display()));
        }
        Ok(curve)
    }

    /// Locate the sweep and repeat used by the tier picker, which takes the upper median across repeats for that requested size.
    pub fn pick(&self, tier: CacheTier) -> Option<(&Phase, &Probe)> {
        let selected = self.selected.as_ref()?.tiers.get(&tier)?;
        let label = match tier {
            _ if selected.fallback_used => "Sweep, one thread",
            CacheTier::L1 => "L1→L2",
            CacheTier::L2 => "L2→L3",
            CacheTier::L3 => "L3→DRAM",
            CacheTier::Dram | CacheTier::FullDram => "Sweep, one thread",
        };
        let phase = self.phases.iter().find(|p| p.anchor == Anchor::Alone && p.label == label)?;
        let mut probes: Vec<_> = phase
            .probes
            .iter()
            .filter(|p| p.requested_bytes == selected.optimal_size)
            .filter_map(|p| Some((p, p.statistics.as_ref()?.median_ns)))
            .collect();
        probes.sort_by(|a, b| a.1.total_cmp(&b.1));
        probes.get(probes.len() / 2).map(|(probe, _)| (phase, *probe))
    }

    pub fn write_report(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(out, "Calibration {} · {} · {}", self.calibration_id, self.status.label(), self.started_at)?;
        writeln!(
            out,
            "{} · {} pages · NUMA {} · single CPU {} · siblings {:?} · loaded CPUs {:?}",
            self.cpu.brand, self.page_size, self.placement.node, self.placement.single, self.placement.pair, self.placement.all
        )?;
        if let Some(error) = &self.error {
            writeln!(out, "{error}")?;
        }
        for tier in CacheTier::all_tiers() {
            if let Some((phase, probe)) = self.pick(*tier)
                && let Some(s) = &probe.statistics
            {
                writeln!(
                    out,
                    "Selected {tier}: {} B/worker · {:.2} ns · {} · repeat {}",
                    s.working_set_bytes, s.median_ns, phase.label, probe.repeat
                )?;
            }
        }
        for phase in &self.phases {
            writeln!(out, "\n{} · {}", phase.label, phase.anchor.label())?;
            if phase.anchor != Anchor::Alone {
                writeln!(out, "Each statistic is the median across workers.")?;
            }
            writeln!(out, "{:>16} {:>6} {:>10} {:>10} {:>10} {:>8}", "Bytes/worker", "Repeat", "P5 ns", "P50 ns", "P95 ns", "Spread")?;
            for probe in &phase.probes {
                if let Some(s) = &probe.statistics {
                    writeln!(
                        out,
                        "{:>16} {:>6} {:>10.2} {:>10.2} {:>10.2} {:>7.2}x",
                        s.working_set_bytes, probe.repeat, s.p5_ns, s.median_ns, s.p95_ns, s.spread_ratio
                    )?;
                } else {
                    writeln!(out, "{:>16} {:>6}    unavailable (requested bytes)", probe.requested_bytes, probe.repeat)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calibration::{StatisticsAnalyzer, TierCalibrationResult};

    #[test]
    fn curve_round_trip_has_exact_refinement_pick_and_partial_keeps_no_tiers() {
        let placement = CalibrationCpus { single: 2, node: 0, nodes: 1, pair: Some([2, 3]), all: vec![0, 1, 2, 3], per_l3: 4 };
        let id = crate::run_context::new_calibration_id();
        let now = Utc::now();
        let phases = || {
            let mut broad = Phase::new(Anchor::Alone, "Sweep, one thread");
            broad.record(13 << 20, 1, &None);
            let mut fine = Phase::new(Anchor::Alone, "L3→DRAM");
            for (i, median) in [10., 9., 8.].into_iter().enumerate() {
                let mut stats = StatisticsAnalyzer::analyze(&[median - 1., median, median + 1.]);
                stats.working_set_bytes = 12 << 20;
                fine.record((12 << 20) + 3, i as u32 + 1, &Some(stats));
            }
            vec![broad, fine]
        };
        let mut profile = CalibrationResults::new(CpuSignature::default());
        profile.add_tier_result(TierCalibrationResult {
            tier: CacheTier::L3,
            optimal_size: (12 << 20) + 3,
            median_latency_ns: 9.,
            spread_ratio: 1.25,
            probes_attempted: 3,
            converged: true,
            fallback_used: false,
        });
        let full = Capture::new(&id, now, CpuSignature::default(), placement.clone(), "large".into(), phases(), &Ok(profile));
        let dir = crate::results::TempDir::new("calibration-curve");
        let path = PathBuf::from(dir.file("measured.calibration.json"));
        crate::atomic_file::write_atomically(&path, &serde_json::to_vec(&full).unwrap()).unwrap();
        let restored = Capture::load(&path).unwrap();
        let (phase, probe) = restored.pick(CacheTier::L3).unwrap();
        assert_eq!(restored.calibration_id, id);
        assert_eq!(restored.selected.as_ref().unwrap().calibration_id.as_deref(), Some(id.as_str()));
        assert_eq!((phase.anchor, probe.repeat), (Anchor::Alone, 2));
        let s = probe.statistics.as_ref().unwrap();
        assert_eq!((s.working_set_bytes, s.median_ns), (12 << 20, 9.));
        assert!((s.p5_ns - 8.1).abs() < 1e-9 && (s.p95_ns - 9.9).abs() < 1e-9);
        let mut text = Vec::new();
        restored.write_report(&mut text).unwrap();
        assert!(String::from_utf8(text).unwrap().contains("Selected L3: 12582912 B/worker · 9.00 ns"));
        let partial =
            Capture::new(&id, now, CpuSignature::default(), placement, "large".into(), phases(), &Err(super::super::STOPPED.into()));
        assert_eq!(partial.status, Status::Stopped);
        assert!(partial.selected.is_none());
        assert_eq!(partial.phases[1].probes.len(), 3);
        assert!(Capture::path_for_id("../elsewhere").is_err());
    }
}
