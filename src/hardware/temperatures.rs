use std::collections::BTreeMap;

use super::{Companion, Reading};

/// Only actual temperatures contribute to the header. Thermal limits, distance to TjMax and voltage requests are different quantities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuTemperature {
    Core,
    Average,
    Hottest,
    Ccd(u32),
    CcdAverage,
    CcdMax,
    Die(&'static str),
}

impl CpuTemperature {
    /// Classify a lower-case temperature sensor name from a CPU device.
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "core average" => Self::Average,
            "core max" => Self::Hottest,
            "ccds average (tdie)" => Self::CcdAverage,
            "ccds max (tdie)" => Self::CcdMax,
            "core (tctl/tdie)" => Self::Die("Tctl/Tdie"),
            "core (tdie)" => Self::Die("Tdie"),
            "core (tctl)" => Self::Die("Tctl"),
            "cpu package" => Self::Die("package"),
            "cpu core" | "core" => Self::Core,
            _ if let Some(index) = name.trim_end_matches(" (tdie)").strip_prefix("ccd").and_then(|s| s.parse().ok()) => Self::Ccd(index),
            _ if name
                .split_once(" #")
                .is_some_and(|(kind, index)| matches!(kind, "cpu core" | "core" | "p-core" | "e-core") && index.parse::<u32>().is_ok()) =>
            {
                Self::Core
            }
            _ => return None,
        })
    }
}

#[derive(Debug, Clone)]
pub(super) enum Temperature {
    Cpu(u32, CpuTemperature),
    Dimm { index: u64, label: String, spd_hub: bool },
}

#[derive(Default)]
struct Cpu {
    average: Option<f64>,
    hottest: Option<f64>,
    cores: Vec<f64>,
    ccds: BTreeMap<u32, f64>,
    ccd_average: Option<f64>,
    ccd_max: Option<f64>,
    die: BTreeMap<&'static str, f64>,
}

impl Cpu {
    fn add(&mut self, metric: CpuTemperature, v: f64) {
        match metric {
            CpuTemperature::Core => self.cores.push(v),
            CpuTemperature::Average => self.average = Some(v),
            CpuTemperature::Hottest => self.hottest = Some(v),
            CpuTemperature::Ccd(index) => {
                self.ccds.insert(index, v);
            }
            CpuTemperature::CcdAverage => self.ccd_average = Some(v),
            CpuTemperature::CcdMax => self.ccd_max = Some(v),
            CpuTemperature::Die(label) => {
                self.die.insert(label, v);
            }
        }
    }

    fn summary(&self, name: &str, out: &mut Vec<String>) {
        let average = self.average.or_else(|| (!self.cores.is_empty()).then(|| self.cores.iter().sum::<f64>() / self.cores.len() as f64));
        let hottest = self.hottest.or_else(|| self.cores.iter().copied().reduce(f64::max));
        let metrics = if average.is_some() || hottest.is_some() {
            [("core avg", average), ("hotspot", hottest)]
        } else if self.ccd_average.is_some() || self.ccd_max.is_some() {
            [("CCD avg", self.ccd_average), ("CCD max", self.ccd_max)]
        } else {
            // Ryzen can expose just a die/control sensor, including a control temperature with a model-dependent offset.
            if let Some((label, v)) = ["Tdie", "Tctl/Tdie", "package", "Tctl"].iter().find_map(|k| Some((k, self.die.get(k)?))) {
                out.push(format!("{name} {label} {v:.1} °C"));
            } else {
                for (index, v) in &self.ccds {
                    out.push(format!("{name} CCD{index} {v:.1} °C"));
                }
            }
            return;
        };
        for (label, value) in metrics {
            if let Some(v) = value {
                out.push(format!("{name} {label} {v:.1} °C"));
            }
        }
    }
}

pub(super) fn summary(source: Companion, readings: &[Reading]) -> Vec<String> {
    let mut cpus = BTreeMap::<u32, Cpu>::new();
    let mut dimms = BTreeMap::new();
    for r in readings {
        let Some(v) = r.value else { continue };
        match &r.temperature {
            Some(Temperature::Cpu(cpu, metric)) => cpus.entry(*cpu).or_default().add(*metric, v),
            Some(Temperature::Dimm { index, label, spd_hub }) => {
                // Zen can report both a DIMM temperature and its SPD hub. Show one per provider-local module, preferring DIMM.
                let entry = dimms.entry(*index).or_insert((label, v));
                if !spd_hub {
                    *entry = (label, v);
                }
            }
            None => {}
        }
    }
    let mut out = Vec::new();
    for (index, cpu) in &cpus {
        let name = if cpus.len() == 1 && *index == 0 { "CPU".into() } else { format!("CPU #{index}") };
        cpu.summary(&name, &mut out);
    }
    let prefix = if source == Companion::Zen { "ZT" } else { "LHM" };
    for (label, v) in dimms.values() {
        out.push(format!("{prefix} DIMM {label} {v:.1} °C"));
    }
    out
}
