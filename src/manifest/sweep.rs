use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::config::{ChunkSpec, ExtentSpec, ModernConfig, TestConfig};
use crate::reporting::perf::charts::SweepSample;
use crate::tests::parse_size_string;

const GRANULE: usize = 4096;
pub(super) const TIERS: [(&str, &str); 5] =
    [("L1", "L1/2"), ("L2", "L2/2"), ("L3", "L3/2"), ("DRAM", "DRAM*4"), ("DRAM-Full", "DRAM-Full")];
pub const METRICS: [(&str, &str); 7] = [
    ("dependent-read-latency", "Lat-DRAM-Read"),
    ("sequential-read", "Spd-Indexed-Seq-Read-256"),
    ("sequential-write", "Spd-Indexed-Seq-Write-256"),
    ("sequential-copy", "Spd-Indexed-Seq-Copy-256"),
    ("random-read", "Spd-Indexed-Rand-Read-256"),
    ("random-write", "Spd-Indexed-Rand-Write-256"),
    ("random-copy", "Spd-Indexed-Rand-Copy-256"),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sweep {
    pub metrics: Vec<String>,
    pub min_per_worker: String,
    pub max_per_worker: String,
    pub points_per_doubling: u32,
    pub sample_seconds: u32,
    pub repeats: u32,
    pub measuring_threads: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resources: BTreeMap<String, String>,
}

impl Default for Sweep {
    fn default() -> Self {
        Self {
            metrics: vec![METRICS[0].0.into()],
            min_per_worker: "32KiB".into(),
            max_per_worker: "32MiB".into(),
            points_per_doubling: 1,
            sample_seconds: 1,
            repeats: 3,
            measuring_threads: 1,
            resources: BTreeMap::new(),
        }
    }
}

impl Sweep {
    pub(super) fn range(&self) -> Result<(usize, usize), String> {
        let min = parse_size_string(&self.min_per_worker)?.div_ceil(GRANULE).checked_mul(GRANULE).ok_or("minimum size is too large")?;
        let max = parse_size_string(&self.max_per_worker)? / GRANULE * GRANULE;
        if min < GRANULE || max < min {
            return Err("sweep range must contain at least one positive 4 KiB working set".into());
        }
        if !(1..=64).contains(&self.points_per_doubling) {
            return Err("points_per_doubling must be 1–64".into());
        }
        Ok((min, max))
    }

    /// All requests use the same whole-page sizes on every host. Keep both endpoints, including a non-power-of-two maximum.
    pub(super) fn sizes(&self) -> Result<Vec<usize>, String> {
        let (min, max) = self.range()?;
        let mut sizes = vec![min];
        for i in 1.. {
            let bytes = min as f64 * 2.0_f64.powf(f64::from(i) / f64::from(self.points_per_doubling));
            if bytes >= max as f64 {
                break;
            }
            let pages = (bytes / GRANULE as f64).round() as usize;
            let bytes = pages.saturating_mul(GRANULE).min(max);
            if sizes.last() != Some(&bytes) {
                sizes.push(bytes);
            }
        }
        if sizes.last() != Some(&max) {
            sizes.push(max);
        }
        Ok(sizes)
    }

    pub fn validate(&self) -> Result<(), String> {
        let sizes = self.sizes()?;
        if self.repeats == 0 || self.sample_seconds == 0 || self.measuring_threads == 0 {
            return Err("sweep repeats, sample_seconds and measuring_threads must be positive".into());
        }
        let mut seen = BTreeSet::new();
        for metric in &self.metrics {
            if !METRICS.iter().any(|(name, _)| name == metric) || !seen.insert(metric) {
                return Err(format!("unknown or duplicate sweep metric {metric:?}"));
            }
        }
        if seen.is_empty() || ((sizes.len() + TIERS.len()) * seen.len()) as u64 * u64::from(self.repeats) > 65_536 {
            return Err("a sweep must expand to 1–65536 measured steps".into());
        }
        if let Some(key) = self.resources.keys().find(|k| !super::resources::ALLOCATION_KEYS.contains(&k.as_str())) {
            return Err(format!("unsupported sweep resource {key:?}"));
        }
        super::validate_settings(&self.resources)
    }

    pub(crate) fn config(&self, defaults: &ModernConfig) -> Result<ModernConfig, String> {
        self.validate()?;
        let mut cfg = defaults.clone();
        cfg.test_sequence.clear();
        cfg.cycle_order = None;
        cfg.legacy_metadata = None;
        cfg.system.timing.global_cycles = Some(1);
        cfg.system.timing.global_duration_secs = None;
        cfg.system.timing.default_test_cycles = None;
        cfg.system.timing.default_test_duration_secs = Some(self.sample_seconds);
        // Alternate the order between repeats so the same method does not always run on the colder cache.
        let sizes = self.sizes()?;
        let mut points: Vec<_> = sizes.iter().map(|bytes| (bytes.to_string(), ExtentSpec::absolute(&format!("{bytes}B")))).collect();
        points.extend(
            TIERS.map(|(tier, target)| {
                (tier.into(), ExtentSpec { mode: "cache".into(), target: Some(target.into()), ..Default::default() })
            }),
        );
        for repeat in 1..=self.repeats {
            for position in 0..points.len() {
                let (size, extent) = &points[if repeat % 2 == 1 { position } else { points.len() - 1 - position }];
                for n in 0..self.metrics.len() {
                    let metric = &self.metrics[if repeat % 2 == 1 { n } else { self.metrics.len() - 1 - n }];
                    let (_, method) =
                        METRICS.iter().find(|(k, _)| k == metric).ok_or_else(|| format!("unknown sweep metric {metric:?}"))?;
                    cfg.test_sequence.push(TestConfig {
                        id: Some(format!("{metric}.{size}.{repeat}")),
                        enabled: true,
                        function: (*method).into(),
                        duration_secs: Some(self.sample_seconds),
                        extent: Some(extent.clone()),
                        chunk: Some(ChunkSpec { mode: "whole".into(), ..Default::default() }),
                        latency_threads: (metric == METRICS[0].0).then(|| self.measuring_threads.to_string()),
                        ..Default::default()
                    });
                }
            }
        }
        Ok(cfg)
    }

    pub fn sample_for(&self, entry: &TestConfig, series: &str, label: &str) -> Option<SweepSample> {
        let mut fields = entry.id.as_deref()?.rsplitn(3, '.');
        let repeat = fields.next()?.parse().ok()?;
        let size = fields.next()?;
        let tier = TIERS.iter().find(|(name, _)| *name == size).map(|(name, _)| name.to_string());
        let requested_bytes = if tier.is_some() { 0 } else { size.parse().ok()? };
        let metric = fields.next()?;
        METRICS.iter().find(|(k, f)| *k == metric && *f == entry.function)?;
        Some(SweepSample { series: format!("{series}/{metric}"), label: format!("{label} · {metric}"), requested_bytes, repeat, tier })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sweep_orders_page_aligned_points_and_includes_both_endpoints() {
        let sweep = Sweep { min_per_worker: "4KiB".into(), max_per_worker: "20KiB".into(), points_per_doubling: 64, ..Default::default() };
        assert_eq!(sweep.sizes().unwrap(), [4096, 8192, 12288, 16384, 20480]);
        let fractional = Sweep { min_per_worker: "4097B".into(), max_per_worker: "13KiB".into(), ..sweep.clone() };
        assert_eq!(fractional.sizes().unwrap(), [8192, 12288]);
        let bad = Sweep { repeats: u32::MAX, ..sweep };
        assert!(bad.validate().is_err());
    }
}
