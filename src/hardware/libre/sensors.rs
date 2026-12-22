use std::collections::HashMap;

use serde_json::Value;

use crate::hardware::integrations::SensorScope;
use crate::hardware::temperatures::{CpuTemperature, Temperature};
use crate::hardware::{Reading, label};

pub(super) struct Sensors {
    scope: SensorScope,
    // LHM identifiers can contain a NIC GUID, battery name, USB serial or a Windows device path. Only their run-local ordinal is exported.
    aliases: HashMap<String, usize>,
}

impl Sensors {
    pub(super) fn new(scope: SensorScope) -> Self {
        Self { scope, aliases: HashMap::new() }
    }

    fn device(&mut self, path: &str) -> Option<(String, String)> {
        let path_body = path.strip_prefix('/')?;
        let (family, address) = path_body.split_once('/').unwrap_or((path_body, ""));
        let title = match family {
            "amdcpu" | "intelcpu" => "CPU",
            "memory" if address.starts_with("dimm/") => "DIMM",
            "ram" => "RAM",
            "vram" => "Virtual memory",
            "gpu-amd" => "AMD GPU",
            "gpu-nvidia" => "NVIDIA GPU",
            "gpu-intel" | "gpu-intel-integrated" => "Intel GPU",
            "lpc" => "Motherboard",
            "nic" => "Network adapter",
            "battery" => "Battery",
            "nvme" => "NVMe",
            "ahci" => "AHCI",
            "hdd" => "Drive",
            _ => "Device",
        };
        if matches!(family, "ram" | "vram") && address.is_empty() {
            return Some((path.into(), title.into()));
        }
        let index = address.strip_prefix("dimm/").unwrap_or(address);
        if !matches!(family, "nic" | "battery") && title != "Device" && index.parse::<u32>().is_ok() {
            return Some((path.into(), format!("{title} #{index}")));
        }
        // LHM's /lpc/{Chip enum}/{index} identifies the Super I/O model (e.g. nct6687d), not the board or its serial.
        if family == "lpc"
            && let Some((chip, ordinal)) = address.split_once('/')
            && chip.len() <= 12
            && chip.bytes().all(|b| b.is_ascii_alphanumeric())
            && ordinal.parse::<u32>().is_ok()
        {
            return Some((path.into(), format!("{title} {} #{ordinal}", chip.to_ascii_uppercase())));
        }
        if family == "gpu-intel" && address.strip_prefix("0x").is_some_and(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Some((path.into(), format!("{title} {address}")));
        }
        let alias = match self.aliases.get(path) {
            Some(&existing) => existing,
            None => {
                let next = self.aliases.len();
                if next >= tmr_recorder::MAX_COLUMNS {
                    return None;
                }
                self.aliases.insert(path.into(), next);
                next
            }
        };
        Some((format!("/device/{alias}"), format!("{title} #{alias}")))
    }
}

pub(super) fn reading(node: &Value, sensors: &mut Sensors) -> Option<Reading> {
    let id = node["SensorId"].as_str()?;
    let (path, index) = id.rsplit_once('/')?;
    let (device, tag) = path.rsplit_once('/')?;
    let index = index.parse::<u32>().ok()?;
    let kind = node["Type"].as_str()?;
    if id.len() > 2048
        || kind.len() > 48
        || kind.is_empty()
        || !kind.bytes().all(|b| b.is_ascii_alphanumeric())
        || !tag.eq_ignore_ascii_case(kind)
    {
        return None;
    }
    let name = label(node["Text"].as_str()?);
    let cpu = device.strip_prefix("/amdcpu/").or_else(|| device.strip_prefix("/intelcpu/")).and_then(|i| i.parse::<u32>().ok());
    let dimm = device.strip_prefix("/memory/dimm/").and_then(|i| i.parse::<u32>().ok());
    let lower = name.to_ascii_lowercase();
    let cpu_temperature = cpu.and_then(|_| CpuTemperature::named(&lower));
    let light = id.len() <= 96
        && match (tag, kind) {
            ("temperature", "Temperature") if dimm.is_some() => index == 0,
            ("temperature", "Temperature") if cpu.is_some() => {
                cpu_temperature.is_some() || ["package", "tctl", "tdie", "ccd"].iter().any(|s| lower.contains(s))
            }
            ("voltage", "Voltage") if cpu.is_some() && device.starts_with("/amdcpu/") => {
                index <= 1 && lower.contains("svi") && !lower.contains("vid")
            }
            _ => false,
        };
    if !light && sensors.scope == SensorScope::Light {
        return None;
    }
    let (device_id, prefix) = sensors.device(device)?;
    let unit = match kind {
        "Voltage" => "V",
        "Current" => "A",
        "Power" => "W",
        "Clock" => "MHz",
        "Temperature" => "°C",
        "Load" | "Control" | "Level" | "Humidity" => "%",
        "Frequency" => "Hz",
        "Fan" => "RPM",
        "Flow" => "L/h",
        "Factor" => "×",
        "Data" | "SmallData" => "B",
        "Throughput" if name == "Connection Speed" => "bit/s",
        "Throughput" => "B/s",
        "TimeSpan" => "s",
        "Timing" => "ns",
        "Energy" => "mWh",
        "Noise" => "dBA",
        "Conductivity" => "µS/cm",
        _ => "raw",
    };
    let mut display = if name == prefix || name.is_empty() { prefix } else { format!("{prefix} {name}") };
    // Intel's CPU voltage sensors and the AMD per-core voltage channels report requests even if the sensor was renamed.
    if unit == "V" && cpu.is_some() && (device.starts_with("/intelcpu/") || index >= 2) && !lower.contains("vid") {
        display.push_str(" (VID request)");
    } else if unit == "raw" {
        display.push_str(&format!(" ({kind})"));
    }
    let value = raw_value(node, kind, unit);
    let mut r = Reading::new(format!("{device_id}/{tag}/{index}"), display, unit, value);
    if unit == "°C" {
        if let Some(cpu) = cpu {
            r.temperature = cpu_temperature.map(|metric| Temperature::Cpu(cpu, metric));
        } else if index == 0
            && let Some(dimm) = dimm
        {
            r.temperature = Some(Temperature::Dimm { index: dimm.into(), label: format!("#{dimm}"), spd_hub: false });
        }
    }
    Some(if light { r } else { r.record_only() })
}

fn decimal(text: &str) -> Option<f64> {
    text.trim().replace(',', ".").parse().ok()
}

/// LHM uses binary prefixes for storage, including when its formatted unit says MB or GB.
fn bytes(text: &str) -> Option<f64> {
    let (n, u) = text.trim().rsplit_once(char::is_whitespace)?;
    let power = match u {
        "B" => 0,
        "KB" | "KiB" => 1,
        "MB" | "MiB" => 2,
        "GB" | "GiB" => 3,
        "TB" | "TiB" => 4,
        "PB" | "PiB" => 5,
        _ => return None,
    };
    Some(decimal(n)? * 1024_f64.powi(power))
}

fn raw_value(node: &Value, kind: &str, unit: &str) -> Option<f64> {
    const GIB: f64 = 1_073_741_824.0;
    let raw = &node["RawValue"];
    if let Some(value) = raw.as_f64() {
        if kind == "SmallData" {
            return Some(value * 1_048_576.0);
        }
        // Earlier numeric providers display Data as "{0:F1} GB" even below one GiB. Current providers scale byte counts to KB/MB/GB/TB.
        if kind == "Data"
            && let Some(display) = node["Value"].as_str()
            && let Some(gib) = display.trim().strip_suffix(" GB").and_then(decimal)
            && (value < GIB || (gib - value).abs() < (gib - value / GIB).abs())
        {
            return Some(value * GIB);
        }
        return Some(value);
    }
    let text = raw.as_str()?.trim();
    if unit == "B"
        && let Some(value) = bytes(text)
    {
        return Some(value);
    }
    if unit == "V"
        && let Some(mv) = text.strip_suffix("mV")
    {
        return decimal(mv).map(|v| v * 0.001);
    }
    // v0.9.5/v0.9.6 format RawValue itself. Connection Speed's raw number is in bits/s despite the throughput format's B/s suffix.
    let suffix = if unit == "bit/s" { "B/s" } else { unit };
    decimal(text.strip_suffix(suffix).unwrap_or(text))
}
