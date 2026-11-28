//! Keep file-only JSON when the corresponding setting survives a save. Comparing with the old typed value distinguishes an unknown
//! property from a known one that TMR deliberately removed, such as a cache tier absent from a fresh calibration.

use serde_json::Value;

pub(super) fn restore(source: &Value, known: &Value, updated: &mut Value, field: &str) -> bool {
    let mut kept = false;
    match (source, known, updated) {
        (Value::Object(source), Value::Object(known), Value::Object(updated)) => {
            for (key, value) in source {
                match (known.get(key), updated.get_mut(key)) {
                    (Some(old), Some(new)) => kept |= restore(value, old, new, key),
                    (None, None) => {
                        updated.insert(key.clone(), value.clone());
                        kept = true;
                    }
                    _ => {}
                }
            }
        }
        (Value::Array(source), Value::Array(known), Value::Array(updated)) => {
            if known == updated {
                for ((value, old), new) in source.iter().zip(known).zip(updated) {
                    kept |= restore(value, old, new, field);
                }
            } else {
                // New measurements may reorder or remove rows. Only carry a tag if that row can be identified uniquely on both sides.
                for (value, old) in source.iter().zip(known) {
                    let same = |row: &Value| same_row(field, old, row);
                    if known.iter().filter(|row| same(row)).count() != 1 {
                        continue;
                    }
                    let mut matches = updated.iter_mut().filter(|row| same(row));
                    if let Some(new) = matches.next()
                        && matches.next().is_none()
                    {
                        kept |= restore(value, old, new, field);
                    }
                }
            }
        }
        _ => {}
    }
    kept
}

fn same_row(field: &str, old: &Value, new: &Value) -> bool {
    match field {
        "widths" => old["bits"].is_u64() && old["bits"] == new["bits"],
        "memory_modules" => {
            let named = ["slot", "locator", "serial_number"].iter().any(|key| old[key].as_str().is_some_and(|v| !v.is_empty()));
            named && ["slot", "locator", "serial_number", "part_number"].iter().all(|key| old[key] == new[key])
        }
        _ => false,
    }
}
