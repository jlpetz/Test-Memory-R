//! Prepare the private staging copies of a run for sharing. Keep measurement and pairing IDs across artifacts.
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Write};

use serde_json::{Value, json};

use super::*;

/// Scrub files inside a fresh, private export directory. The caller discards the directory if any operation fails.
/// These paths must be disposable copies, because a later artifact can fail after the result has been rewritten.
pub fn bundle_files(result: &Path, log: Option<&Path>, recording: Option<&Path>, calibration: Option<&Path>) -> Result<(), String> {
    let result_text = read(result)?;
    let (original, mut json) = results_of(result, &result_text)?;
    let id = original.metadata.run_id;
    let log_text = log.map(read).transpose()?;
    if log_text.as_deref().is_some_and(|text| id.is_none() || crate::logfile::run_id_of(text) != id.as_deref()) {
        return Err(LOST_RUN_ID.into());
    }
    let scrubber = Scrubber::of_pair(&json, &result_text, log_text.as_deref().unwrap_or_default());
    let mut replaced = BTreeMap::new();
    if let Some(doc) = json.get_mut("zen_timings") {
        *doc = measured_timings(doc);
    }
    json["metadata"]["filename"] = json!("results/run.json");
    redact_identifiers(&mut json);
    let cleaned = scrubber.json(&json.to_string(), &mut replaced)?;
    if read_back(&cleaned)?.metadata.run_id != id {
        return Err(LOST_RUN_ID.into());
    }
    let write = |path: &Path, text: &str| fs::write(path, text).map_err(|err| format!("{}: {err}", path.display()));
    write(result, &cleaned)?;
    if let (Some(path), Some(text)) = (log, log_text) {
        let clean = scrubber.log(&text, &mut replaced);
        write(
            path,
            &by_line(&clean, |line| {
                line.starts_with("# paired result file: ").then(|| {
                    let ending = if line.ends_with("\r\n") {
                        "\r\n"
                    } else if line.ends_with('\n') {
                        "\n"
                    } else {
                        ""
                    };
                    format!("# paired result file: results/run.json{ending}")
                })
            }),
        )?;
    }
    if let Some(path) = recording {
        scrub_recording(path, id.as_deref().ok_or(LOST_RUN_ID)?, &scrubber)?;
    }
    if let Some(path) = calibration {
        // Round-trip only the documented curve fields. The optional failure text can contain arbitrary OS or provider details.
        let mut curve = crate::calibration::curve::Capture::load(path)?;
        if curve.error.is_some() {
            curve.error = Some(REMOVED.into());
        }
        let text = serde_json::to_string(&curve).map_err(|e| e.to_string())?;
        write(path, &clean_strings(&scrubber, &text, &mut replaced)?)?;
    }
    Ok(())
}

/// The analyser and Compare use decoded timings. Exclude vendor data such as the original SPD, serial numbers and register dumps
/// even if their schema gains fields a version of TMR has never seen.
fn measured_timings(doc: &Value) -> Value {
    let Some(rows) = doc.pointer("/config/timings/per_dct").and_then(Value::as_array) else { return Value::Null };
    let rows: Vec<_> = rows
        .iter()
        .filter_map(|row| {
            let mut timings = serde_json::Map::new();
            for (name, value) in row["timings"].as_object()? {
                if sensitive_key(name) {
                    continue;
                }
                let value = match value {
                    Value::String(_) | Value::Number(_) | Value::Bool(_) => value.clone(),
                    Value::Object(v) if v.get("raw").is_some_and(Value::is_number) => {
                        let mut decoded = json!({"raw":v["raw"]});
                        if let Some(label) = v.get("text").and_then(Value::as_str) {
                            decoded["text"] = Value::String(label.into());
                        }
                        decoded
                    }
                    _ => continue,
                };
                timings.insert(name.clone(), value);
            }
            Some(json!({"dct":row["dct"].as_u64()?, "timings":timings}))
        })
        .collect();
    json!({"config":{"timings":{"per_dct":rows}}})
}

fn sensitive_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase().replace(['_', '-'], "");
    crate::hardware::zen::private_hardware_field(&key)
        || matches!(
            key.as_str(),
            "serial" | "systemid" | "machineid" | "memoryid" | "hostname" | "computername" | "machinefingerprint" | "assettag"
        )
}

fn redact_identifiers(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if sensitive_key(key) {
                    if !value.is_null() && value.as_str() != Some("") {
                        *value = if value.is_string() { Value::String(REMOVED.into()) } else { Value::Null };
                    }
                } else {
                    redact_identifiers(value);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_identifiers),
        _ => {}
    }
}

fn clean_strings(scrubber: &Scrubber, json: &str, counts: &mut BTreeMap<Kind, usize>) -> Result<String, String> {
    json_strings(json, |keys, value| {
        if matches!(keys.last(), Some(&"run_id") | Some(&"calibration_id")) {
            return value.into();
        }
        let free = matches!(keys.last(), Some(&"name" | &"label" | &"stage" | &"message" | &"provider_error" | &"text"));
        let text = if free { scrubber.values(value, counts) } else { value.into() };
        scrubber.rest(&text, counts, free)
    })
}

fn scrub_recording(path: &Path, id: &str, scrubber: &Scrubber) -> Result<(), String> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut original = BufReader::new(File::open(path).map_err(error)?);
    let tmp = path.with_extension("scrub");
    let mut output = BufWriter::new(File::create_new(&tmp).map_err(error)?);
    let mut bytes = Vec::new();
    let mut header = true;
    let mut counts = BTreeMap::new();
    loop {
        let limit = if header { tmr_recorder::MAX_HEADER } else { tmr_recorder::MAX_RECORD };
        // A frozen process can leave a partial final row containing unsanitized text. The viewer also reads only complete rows.
        if !tmr_recorder::read_line(&mut original, limit, &mut bytes).map_err(error)? {
            break;
        }
        let mut row: Value = serde_json::from_slice(&bytes).map_err(|e| format!("Invalid flight recording: {e}"))?;
        if row["run_id"].as_str() != Some(id) {
            return Err("Flight recording and result have different run IDs.".into());
        }
        if header {
            if row["format"] != "tmr.live" || !matches!(row["version"].as_u64(), Some(1..=3)) {
                return Err("Unsupported flight recording format for sharing.".into());
            }
            if let Some(doc) = row.get_mut("startup_timings") {
                *doc = measured_timings(doc);
            }
            if let Some(stem) = row.get_mut("run_stem") {
                *stem = json!("run");
            }
            header = false;
        }
        redact_identifiers(&mut row);
        let clean = clean_strings(scrubber, &row.to_string(), &mut counts)?;
        writeln!(output, "{clean}").map_err(error)?;
    }
    if header {
        return Err("Missing flight recording header.".into());
    }
    output.flush().map_err(error)?;
    drop(output);
    drop(original);
    fs::rename(tmp, path).map_err(error)
}
