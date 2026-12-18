//! Portable, single-file recipes for ordered plans and fixed-size sweeps (TODO 143).
mod preset;
mod resolve;
mod resources;
mod sweep;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

pub use resolve::Resolved;
use serde::{Deserialize, Serialize};
pub use sweep::Sweep;

pub use crate::config::ModernConfig;

const FORMAT: &str = "tmr-plan-manifest";
const fn one() -> u32 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub run: RunOptions,
    #[serde(deserialize_with = "unique_plans")]
    pub plans: BTreeMap<String, PlanDefinition>,
    /// Registration-owned schedules used by snapshotted presets. A new incompatible implementation must introduce a new revision.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub method_revisions: BTreeMap<String, u32>,
    pub blocks: Vec<Block>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<Report>,
}

fn unique_plans<'de, D: serde::Deserializer<'de>>(reader: D) -> Result<BTreeMap<String, PlanDefinition>, D::Error> {
    struct Plans;
    impl<'de> serde::de::Visitor<'de> for Plans {
        type Value = BTreeMap<String, PlanDefinition>;
        fn expecting(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            fmt.write_str("named embedded plans")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut plans = BTreeMap::new();
            while let Some((name, plan)) = map.next_entry::<String, PlanDefinition>()? {
                if plans.insert(name.clone(), plan).is_some() {
                    return Err(serde::de::Error::custom(format!("duplicate plan key {name}")));
                }
            }
            Ok(plans)
        }
    }
    reader.deserialize_map(Plans)
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum PlanDefinition {
    #[serde(rename = "tmr-config")]
    Config { config: Box<ModernConfig> },
    #[serde(rename = "size-sweep")]
    Sweep(Sweep),
}

/// Deserialize the embedded v2 config directly. Buffering it in serde's internally tagged enum representation changes the
/// arbitrary-precision JSON numbers used by TMR's result format into maps before their float fields can read them.
impl<'de> Deserialize<'de> for PlanDefinition {
    fn deserialize<D: serde::Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Definition {
            kind: String,
            config: Option<Box<ModernConfig>>,
            metrics: Option<Vec<String>>,
            min_per_worker: Option<String>,
            max_per_worker: Option<String>,
            points_per_doubling: Option<u32>,
            sample_seconds: Option<u32>,
            repeats: Option<u32>,
            measuring_threads: Option<u32>,
            resources: Option<BTreeMap<String, String>>,
        }
        let d = Definition::deserialize(reader)?;
        use serde::de::Error;
        match d.kind.as_str() {
            "tmr-config" => {
                if d.metrics.is_some()
                    || d.min_per_worker.is_some()
                    || d.max_per_worker.is_some()
                    || d.points_per_doubling.is_some()
                    || d.sample_seconds.is_some()
                    || d.repeats.is_some()
                    || d.measuring_threads.is_some()
                    || d.resources.is_some()
                {
                    return Err(D::Error::custom("tmr-config accepts only kind and config"));
                }
                Ok(Self::Config { config: d.config.ok_or_else(|| D::Error::missing_field("config"))? })
            }
            "size-sweep" => {
                if d.config.is_some() {
                    return Err(D::Error::custom("size-sweep cannot contain a v2 config"));
                }
                Ok(Self::Sweep(Sweep {
                    metrics: d.metrics.ok_or_else(|| D::Error::missing_field("metrics"))?,
                    min_per_worker: d.min_per_worker.ok_or_else(|| D::Error::missing_field("min_per_worker"))?,
                    max_per_worker: d.max_per_worker.ok_or_else(|| D::Error::missing_field("max_per_worker"))?,
                    points_per_doubling: d.points_per_doubling.ok_or_else(|| D::Error::missing_field("points_per_doubling"))?,
                    sample_seconds: d.sample_seconds.ok_or_else(|| D::Error::missing_field("sample_seconds"))?,
                    repeats: d.repeats.ok_or_else(|| D::Error::missing_field("repeats"))?,
                    measuring_threads: d.measuring_threads.ok_or_else(|| D::Error::missing_field("measuring_threads"))?,
                    resources: d.resources.unwrap_or_default(),
                }))
            }
            _ => Err(D::Error::unknown_variant(&d.kind, &["tmr-config", "size-sweep"])),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Allocation {
    #[default]
    Once,
    PerPlan,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RunOptions {
    pub cycles: u32,
    pub allocation: Allocation,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, String>,
}
impl Default for RunOptions {
    fn default() -> Self {
        Self { cycles: 1, allocation: Allocation::Once, settings: BTreeMap::new() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    pub id: String,
    pub label: String,
    pub plan: String,
    #[serde(default = "one")]
    pub passes: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub charts: Vec<Chart>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chart {
    pub view: String,
    pub blocks: Vec<String>,
}

/// One executed local cycle in the enclosing run. The stable block ID also selects its report charts.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Visit {
    pub outer_cycle: u32,
    pub block: String,
    pub pass: u32,
    pub local_cycle: u32,
    pub allocation_id: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AllocationRecord {
    pub id: u32,
    pub first_step: usize,
    pub setup_ms: u128,
    pub config: crate::run_context::RunConfigSnapshot,
}

pub(crate) fn is_manifest(bytes: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Header {
        format: Option<String>,
    }
    serde_json::from_slice::<Header>(bytes).is_ok_and(|h| h.format.as_deref() == Some(FORMAT))
}

impl Manifest {
    pub fn new(name: String) -> Self {
        Self {
            format: FORMAT.into(),
            version: 1,
            name,
            run: Default::default(),
            plans: BTreeMap::new(),
            method_revisions: BTreeMap::new(),
            blocks: Vec::new(),
            report: None,
        }
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let manifest: Self = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        self.validate()?;
        let mut bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        crate::atomic_file::write_export_atomically(path, &bytes)
    }

    pub fn add_plan(&mut self, label: String, definition: PlanDefinition) -> String {
        let mut n = 1;
        loop {
            let id = format!("block-{n}");
            if !self.plans.contains_key(&id) && !self.blocks.iter().any(|b| b.id == id) {
                self.plans.insert(id.clone(), definition);
                self.blocks.push(Block { id: id.clone(), label, plan: id.clone(), passes: 1 });
                return id;
            }
            n += 1;
        }
    }

    pub fn add_config(&mut self, path: &Path) -> Result<String, String> {
        let config = crate::config::load_config(path.to_str().ok_or("plan path is not UTF-8")?)?;
        Ok(self.add_plan(config.metadata.name.clone(), PlanDefinition::Config { config: Box::new(config) }))
    }

    pub fn add_preset(&mut self, name: &str) -> Result<String, String> {
        let config = preset::snapshot(name)?;
        for entry in config.test_sequence.iter().filter(|entry| crate::loaded::is_loaded(&entry.function)) {
            self.method_revisions.insert(entry.function.clone(), 1);
        }
        Ok(self.add_plan(name.into(), PlanDefinition::Config { config: Box::new(config) }))
    }

    pub fn validate(&self) -> Result<(), String> {
        for (method, revision) in &self.method_revisions {
            if !crate::loaded::is_loaded(method) || *revision != 1 {
                return Err(format!("unsupported registered method {method:?} revision {revision}"));
            }
        }
        if self.format != FORMAT || self.version != 1 {
            return Err(format!("unsupported plan format {} version {}", self.format, self.version));
        }
        if self.run.cycles == 0 || self.blocks.is_empty() {
            return Err("a manifest needs a positive cycle count and at least one block".into());
        }
        let mut ids = HashSet::new();
        for block in &self.blocks {
            if block.id.trim().is_empty() || block.label.trim().is_empty() || !ids.insert(&block.id) {
                return Err(format!("blank label, blank ID or repeated block ID {:?}", block.id));
            }
            if block.passes == 0 || !self.plans.contains_key(&block.plan) {
                return Err(format!("block {} needs positive passes and an embedded plan, got {:?}", block.id, block.plan));
            }
        }
        for (key, plan) in &self.plans {
            if key.trim().is_empty() {
                return Err("empty definition key".into());
            }
            let check = match plan {
                PlanDefinition::Sweep(s) => s.validate(),
                PlanDefinition::Config { config } => (|| {
                    config.validate_version()?;
                    config.validate_system()?;
                    config.system.memory_allocation.share_rounding()?;
                    if config.plan()?.steps.is_empty() {
                        return Err("no enabled steps".to_string());
                    }
                    crate::runner::create_test_definitions_from_config(config, &crate::cache::CacheInfo::default())?;
                    Ok(())
                })(),
            };
            check.map_err(|e| format!("plan {key}: {e}"))?;
        }
        if let Some(report) = &self.report {
            for chart in &report.charts {
                if !matches!(
                    chart.view.as_str(),
                    "latency-by-size" | "bandwidth-by-size" | "bandwidth-by-step" | "latency-by-step" | "turnaround"
                ) {
                    return Err(format!("unknown chart view {:?}", chart.view));
                }
                if chart.blocks.is_empty() || chart.blocks.iter().any(|id| !ids.contains(id)) {
                    return Err(format!("chart {} needs existing block IDs", chart.view));
                }
            }
        }
        validate_settings(&self.run.settings)
    }
}

fn validate_settings(settings: &BTreeMap<String, String>) -> Result<(), String> {
    let mut args = Vec::new();
    for (key, value) in settings {
        if !matches!(
            key.as_str(),
            "memory"
                | "cpus"
                | "cputype"
                | "skip-cores"
                | "cpu-stride"
                | "minpage"
                | "maxpage"
                | "hugechunk"
                | "largechunk"
                | "largefloor"
                | "blkroundtarget"
                | "blkround"
                | "priority"
                | "width"
                | "seal"
                | "seal-width"
                | "errors"
                | "record"
                | "seed"
                | "live"
                | "live-keep"
        ) {
            return Err(format!("unsupported manifest setting {key:?}"));
        }
        args.push(format!("{key}={value}"));
    }
    crate::params::parse_and_validate_args(&args).map(|_| ())
}

pub(crate) fn export(args: &[String]) -> Result<String, String> {
    let mut options = args.iter().skip(1);
    let mut path = None;
    let mut input = None;
    while let Some(arg) = options.next() {
        if arg == "--export-plan" && path.is_none() {
            path = Some(options.next().ok_or("--export-plan requires an output file")?);
        } else if (arg.starts_with("plan=") || arg.starts_with("config=")) && input.is_none() {
            input = arg.split_once('=');
        } else {
            return Err(format!("unexpected export argument {arg:?}; choose one plan=NAME or config=FILE"));
        }
    }
    let path = path.ok_or("--export-plan requires an output file")?;
    let (kind, source) = input.unwrap_or(("plan", crate::plans::DEFAULT));
    let mut manifest = Manifest::new(if kind == "config" {
        Path::new(source).file_stem().unwrap_or_default().to_string_lossy().into_owned()
    } else {
        source.into()
    });
    if kind == "plan" {
        manifest.add_preset(source)?;
    } else {
        let found = crate::home::config_path(source)?;
        if found.canonicalize().ok().zip(Path::new(path).canonicalize().ok()).is_some_and(|(a, b)| a == b) {
            return Err("choose an export path different from the source".into());
        }
        if let Some(existing) = Resolved::open(source, &[])? {
            manifest = existing.recipe;
        } else {
            manifest.add_config(&found)?;
        }
    }
    manifest.save(Path::new(path))?;
    Ok(path.clone())
}
