use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::Read;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, Prefix};

use chrono::{DateTime, Utc};
use serde_json::Value;
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, GetDriveTypeW, SECURITY_IDENTIFICATION,
};
use windows::core::HSTRING;

use super::integrations::SensorScope;
use super::poll::{Diagnostics, Outcome, ProviderRefresh, RefreshSource};
use super::{MAX_INPUT, PollError, Reading, label};
use crate::run_context::RunDifference;

pub(super) fn read(path: &Path, diagnostics: &mut Diagnostics) -> Result<Vec<u8>, PollError> {
    read_local(path, "json", MAX_INPUT, diagnostics)
}

pub(super) fn local_path(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        && !path.components().any(|component| match component {
            Component::ParentDir => true,
            Component::Normal(name) => name.to_string_lossy().contains(':'),
            _ => false,
        })
}

pub(super) fn read_local(path: &Path, extension: &str, max: usize, diagnostics: &mut Diagnostics) -> Result<Vec<u8>, PollError> {
    fn io_error(diagnostics: &mut Diagnostics, stage: &str, error: std::io::Error) -> PollError {
        diagnostics.os_error = error.raw_os_error();
        match diagnostics.os_error {
            Some(code) => format!("{stage} failed (Win32 {code})").into(),
            None => format!("{stage} failed ({})", error.kind()).into(),
        }
    }
    if !local_path(path) || !path.extension().is_some_and(|e| e.eq_ignore_ascii_case(extension)) {
        return Err(format!("expected an absolute local .{extension} file").into());
    }
    let parents: Vec<_> = path.ancestors().skip(1).collect();
    let root = parents.last().ok_or("expected a local drive")?;
    // SAFETY: the owned drive-root string lives through this call. 2, 3 and 6 are removable, fixed and RAM disks.
    if !matches!(unsafe { GetDriveTypeW(&HSTRING::from(root.as_os_str())) }, 2 | 3 | 6) {
        return Err("expected a local drive".into());
    }
    for parent in parents.into_iter().rev() {
        let meta = parent.symlink_metadata().map_err(|e| io_error(diagnostics, "read snapshot folder metadata", e))?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err("snapshot folder is a reparse point".into());
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .security_qos_flags(SECURITY_IDENTIFICATION.0)
        .open(path)
        .map_err(|e| io_error(diagnostics, "open snapshot", e))?;
    let meta = file.metadata().map_err(|e| io_error(diagnostics, "read snapshot metadata", e))?;
    if !crate::atomic_file::on_local_disk(&file)
        || !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
        || meta.len() > max as u64
    {
        return Err(format!("expected a regular file of at most {max} bytes").into());
    }
    diagnostics.outcome = Outcome::ReadFile;
    let mut bytes = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut bytes).map_err(|e| io_error(diagnostics, "read snapshot bytes", e))?;
    if bytes.len() > max {
        return Err(format!("file exceeds {max} bytes").into());
    }
    Ok(bytes)
}

fn timestamp(value: Option<&Value>) -> Option<DateTime<Utc>> {
    Some(DateTime::parse_from_rfc3339(value?.as_str()?).ok()?.to_utc())
}

pub(super) fn supported(doc: &Value) -> bool {
    doc["schema"] == "zentimings.snapshot" && matches!(doc["schema_version"].as_str(), Some("1.0" | "1.1"))
}

pub(super) fn refresh(value: &Value) -> Option<ProviderRefresh> {
    ProviderRefresh::checked(value["instance_id"].as_str()?, value["sequence"].as_i64()?, value["completed_at_unix_ms"].as_i64()?)
}

pub(super) fn sampled_at(doc: &Value, now: DateTime<Utc>, diagnostics: &mut Diagnostics) -> Result<i64, &'static str> {
    diagnostics.outcome = Outcome::Validate;
    if !supported(doc) {
        return Err("unsupported ZenTimings snapshot schema");
    }
    let generated = timestamp(doc.get("generated_at"));
    diagnostics.generated_at_unix_ms = generated.map(|time| time.timestamp_millis());
    if let Some(stamp) = doc.get("refresh") {
        diagnostics.provider_refresh = Some(refresh(stamp).ok_or("invalid ZenTimings hardware refresh metadata")?);
    }
    let refresh = if let Some(stamp) = &diagnostics.provider_refresh {
        DateTime::from_timestamp_millis(stamp.completed_at_unix_ms).map(|time| (time, RefreshSource::HardwareRefresh))
    } else if doc.get("readings").is_none() && doc.pointer("/app/auto_refresh").and_then(Value::as_bool) == Some(true) {
        generated.map(|time| (time, RefreshSource::GeneratedAt))
    } else {
        timestamp(doc.pointer("/readings/sampled_at")).map(|time| (time, RefreshSource::SampledAt))
    };
    if let Some((time, source)) = refresh {
        diagnostics.refresh_at_unix_ms = Some(time.timestamp_millis());
        diagnostics.refresh_source = Some(source);
    }
    if doc.get("readings").is_some() && doc.pointer("/readings/stale").and_then(Value::as_bool) != Some(false) {
        diagnostics.outcome = Outcome::Stale;
        return Err("missing or stale readings");
    }
    let (time, _) = refresh.ok_or("invalid sample timestamp")?;
    if !(now - time).to_std().is_ok_and(|age| age <= diagnostics.zen_max_age()) {
        diagnostics.outcome = Outcome::Stale;
        return Err("reading is stale or its timestamp is in the future");
    }
    diagnostics.outcome = Outcome::Ok;
    Ok(time.timestamp_millis())
}

fn channels(doc: &Value) -> impl Iterator<Item = (u64, &serde_json::Map<String, Value>)> {
    doc.pointer("/config/timings/per_dct").and_then(Value::as_array).into_iter().flatten().filter_map(|row| {
        let timings = row["timings"].as_object()?;
        (!timings.is_empty()).then_some((row["dct"].as_u64()?, timings))
    })
}

pub(super) fn timing_line(doc: &Value) -> Result<String, &'static str> {
    let mut channels = channels(doc);
    let (dct, first) = channels.next().ok_or("no decoded channel timings in the snapshot")?;
    let mut seen = BTreeSet::from([dct]);
    if channels.any(|(dct, _)| !seen.insert(dct)) {
        return Err("duplicate timing channel in snapshot");
    }
    let rate = first.get("Frequency").and_then(Value::as_f64).map(|v| format!(" {v:.0} MT/s")).unwrap_or_default();
    let primaries = [first.get("CL"), first.get("RCDRD").or(first.get("RCD")), first.get("RP"), first.get("RAS")];
    let primaries = primaries.map(|v| v.and_then(Value::as_u64));
    let primary = match primaries {
        [Some(cl), Some(rcd), Some(rp), Some(ras)] => format!(" {cl}-{rcd}-{rp}-{ras}"),
        _ => String::new(),
    };
    Ok(format!("ZenTimings{rate} · DCT {dct}{primary}"))
}

pub(crate) fn private_hardware_field(key: &str) -> bool {
    let key = key.to_ascii_lowercase().replace('_', "");
    matches!(key.as_str(), "serialnumber" | "moduleserialnumber" | "rawspd" | "rawregisters" | "uuid" | "systemuuid")
}

/// Live Snapshot always omits serial numbers and raw dumps. Accepting a manual export with these sections would bypass TMR's sharing
/// preferences, including when a `--serials` run is sanitized afterwards.
pub(super) fn shareable(doc: &Value) -> bool {
    fn private_data(value: &Value) -> bool {
        match value {
            Value::Array(items) => items.iter().any(private_data),
            Value::Object(fields) => {
                fields.iter().any(|(key, v)| (private_hardware_field(key) && !v.is_null() && v.as_str() != Some("")) || private_data(v))
            }
            _ => false,
        }
    }
    doc.pointer("/export/serial_numbers").and_then(Value::as_str) == Some("omitted")
        && doc.pointer("/export/raw_dumps").and_then(Value::as_str) == Some("omitted")
        && !private_data(doc)
}

const DIMM_CHANNELS: &[(&str, &str, &str, f64)] = &[
    ("dimm_temp_c", "DIMM", "°C", 1.0),
    ("spd_hub_temp_c", "SPD hub", "°C", 1.0),
    ("pmic_temp_c", "PMIC", "°C", 1.0),
    ("vdd_mv", "VDD", "V", 0.001),
    ("vddq_mv", "VDDQ", "V", 0.001),
    ("vpp_mv", "VPP", "V", 0.001),
];

// SPD address offsets distinguish modules even when the firmware cannot pair them with named sockets.
fn spd_number(id: &str, slot: &str) -> Option<u8> {
    let module = id.strip_prefix("dimm/")?;
    let id_address = module.strip_prefix("spd-");
    let address = if let Some(address) = slot.strip_prefix("SPD 0x") {
        if id_address.is_some_and(|known| known != address) {
            return None;
        }
        address
    } else if slot.is_empty() || slot.strip_prefix('#').is_some_and(|n| n.parse::<u64>().is_ok()) {
        id_address?
    } else {
        return None;
    };
    match address.as_bytes() {
        [b'5', digit @ b'0'..=b'7'] => Some(digit - b'0'),
        _ => None,
    }
}

fn dimm_channel_label(slot: &str, name: &str) -> String {
    match (slot.starts_with('#'), name) {
        (true, "DIMM") => format!("DIMM {slot}"),
        (true, _) => format!("DIMM {slot} {name}"),
        (false, _) => format!("{slot} {name}"),
    }
}

/// Display the same address-based module number when opening a recording made by an earlier TMR.
pub fn recorded_zen_dimm_label(id: &str, label: &str) -> Option<String> {
    let (module, metric) = id.rsplit_once('/')?;
    let (_, name, _, _) = DIMM_CHANNELS.iter().find(|(key, ..)| *key == metric)?;
    let slot = label.strip_suffix(name).unwrap_or(label).trim_end();
    let number = spd_number(module, slot)?;
    Some(dimm_channel_label(&format!("#{number}"), name))
}

fn sensor_id(value: &Value) -> Option<&str> {
    value.as_str().filter(|id| !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control))
}

fn sensor_unit(value: &Value) -> Option<&str> {
    if value.is_null() {
        return Some("");
    }
    let unit = value.as_str()?.trim();
    (unit.len() <= 64 && !unit.chars().any(char::is_control)).then_some(if unit == "C" { "°C" } else { unit })
}

// A null observation still declares a channel. Booleans, text, module indexes and provider min/max history are not sensor samples.
fn numeric(value: &Value) -> bool {
    value.is_number() || value.is_null()
}

pub(super) fn readings(doc: &Value, scope: SensorScope) -> Vec<Reading> {
    let full = scope == SensorScope::Full;
    let mut out = Vec::new();
    if let Some(raw) = doc.pointer("/readings/cpu_tdie_c").filter(|v| numeric(v)) {
        let mut reading = Reading::new("cpu/tdie".into(), "CPU (Tctl/Tdie)".into(), "°C", raw.as_f64());
        reading.temperature = Some(super::temperatures::Temperature::Cpu(0, super::temperatures::CpuTemperature::Die("Tctl/Tdie")));
        out.push(reading);
    }
    if let Some(power) = doc.pointer("/readings/power_table").and_then(Value::as_object) {
        for (key, raw) in power {
            if numeric(raw) && key.len() <= 64 && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
                let (name, unit) = if let Some(name) = key.strip_suffix("_v") {
                    (name, "V")
                } else if full && let Some(name) = key.strip_suffix("_mhz") {
                    (name, "MHz")
                } else {
                    continue;
                };
                let reading = Reading::new(format!("power_table/{key}"), name.to_ascii_uppercase(), unit, raw.as_f64());
                out.push(if unit == "V" { reading } else { reading.record_only() });
            }
        }
    }
    for dimm in doc.pointer("/readings/dimm").and_then(Value::as_array).into_iter().flatten() {
        let Some(index) = dimm["module_index"].as_u64() else { continue };
        // Schema 1.1 uses the SPD address for stable identity when the export order changes. Older files have only a module index.
        let id = dimm["id"]
            .as_str()
            .filter(|id| {
                id.strip_prefix("dimm/spd-").is_some_and(|address| address.len() == 2 && address.bytes().all(|b| b.is_ascii_hexdigit()))
            })
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| format!("dimm/{index}"));
        let slot = dimm["slot"].as_str().map(label).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("#{index}"));
        let slot = spd_number(&id, &slot).map_or(slot, |n| format!("#{n}"));
        for &(key, name, unit, scale) in DIMM_CHANNELS {
            if let Some(raw) = dimm.get(key).filter(|v| numeric(v)) {
                let mut reading =
                    Reading::new(format!("{id}/{key}"), dimm_channel_label(&slot, name), unit, raw.as_f64().map(|v| v * scale));
                if matches!(key, "dimm_temp_c" | "spd_hub_temp_c") {
                    reading.temperature =
                        Some(super::temperatures::Temperature::Dimm { index, label: slot.clone(), spd_hub: key == "spd_hub_temp_c" });
                }
                out.push(reading);
            }
        }
        if full && let Some(fields) = dimm.as_object() {
            for (key, raw) in fields {
                if !numeric(raw) || DIMM_CHANNELS.iter().any(|c| c.0 == key) {
                    continue;
                }
                // Zen's DIMM catalog specifies the unit in the field suffix; compact pipe replies carry the same keys.
                let Some((name, unit)) = key.rsplit_once('_') else { continue };
                let unit = match unit {
                    "c" => "°C",
                    "mv" => "mV",
                    "w" => "W",
                    _ => continue,
                };
                if key.len() <= 64 && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
                    out.push(
                        Reading::new(format!("{id}/{key}"), dimm_channel_label(&slot, &name.replace('_', " ")), unit, raw.as_f64())
                            .record_only(),
                    );
                }
            }
        }
    }
    if !full {
        return out;
    }
    for item in doc.pointer("/readings/sensors/items").and_then(Value::as_array).into_iter().flatten() {
        let Some(raw) = item.get("value").filter(|v| numeric(v)) else { continue };
        let Some(unit) = sensor_unit(&item["unit"]) else { continue };
        let name = item["name"].as_str().unwrap_or("");
        let group = item["group"].as_str().unwrap_or("");
        let id = if let Some(id) = sensor_id(&item["id"]) {
            id.to_owned()
        } else if item["id"].is_null() && !name.is_empty() {
            // Legacy snapshots can omit IDs. Escape each component independently so order and embedded slashes cannot alias devices.
            let escape = |part: &str| part.replace('~', "~0").replace('/', "~1");
            let id = format!("sensor/{}/{}/{}", escape(group), escape(item["type"].as_str().unwrap_or("")), escape(name));
            if id.len() > 512 || id.chars().any(char::is_control) {
                continue;
            }
            id
        } else {
            continue;
        };
        let title = match (group, name) {
            (_, "") => label(&id),
            ("", name) => label(name),
            (group, name) => label(&format!("{group} / {name}")),
        };
        out.push(Reading::new(id, title, unit, raw.as_f64()).record_only());
    }
    // Decode the same sensor fields for compact and full snapshots. Directory pointers in an imported file can also name private metadata.
    out
}

pub(crate) fn differences(before: Option<&Value>, after: Option<&Value>) -> Vec<RunDifference> {
    fn timings(doc: &Value) -> BTreeMap<(u64, &str), &Value> {
        channels(doc).flat_map(|(dct, row)| row.iter().map(move |(k, v)| ((dct, k.as_str()), v))).collect()
    }
    let (Some(before), Some(after)) = (before, after) else {
        let status = |doc: Option<&Value>| if doc.is_some() { "captured" } else { "unavailable" };
        return if before.is_some() == after.is_some() {
            vec![]
        } else {
            vec![RunDifference::new("ZenTimings", status(before), status(after), false)]
        };
    };
    let (before, after) = (timings(before), timings(after));
    let mut changes = Vec::new();
    for key in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
        let (old, new) = (before.get(key), after.get(key));
        let numeric = old.and_then(|v| v.as_f64()).zip(new.and_then(|v| v.as_f64()));
        // Frequency is calculated from the live clock. The exported nanosecond conversions inherit its small measurement jitter.
        let equivalent = numeric.is_some_and(|(a, b)| match key.1 {
            "Frequency" => a.round() == b.round(),
            k if k.ends_with("ns") => (a * 100.0).round() == (b * 100.0).round(),
            _ => a == b,
        });
        if old != new && !equivalent {
            let show = |v: Option<&&Value>| v.map_or_else(|| String::from("absent"), |v| v.to_string().chars().take(160).collect());
            changes.push(RunDifference::new(&format!("ZenTimings DCT {} {}", key.0, label(key.1)), show(old), show(new), false));
        }
    }
    changes
}
