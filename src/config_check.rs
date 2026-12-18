//! A read-only check of one named JSON file. It doesn't consult backups, update settings or start a session's memory tests.
mod fields;

use std::io::{self, Write};

use crate::app_config::AppConfig;
use crate::config::ModernConfig;
use crate::runner::RunStatus;

const USAGE: &str = "tmr --check-config <settings|plan> <file> [unknown=accept|warn|halt]";

fn check(kind: &str, path: &str) -> Result<(Vec<String>, Vec<String>), String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if bytes.iter().copied().find(|b| !b.is_ascii_whitespace()) != Some(b'{') {
        return Err("expected a JSON object".into());
    }
    let mut unknown = Vec::new();
    match kind {
        "settings" => {
            fields::decode::<AppConfig>(&bytes, &mut unknown).map_err(|e| e.to_string())?;
        }
        "plan" => {
            if crate::manifest::is_manifest(&bytes) {
                let manifest = fields::decode(&bytes, &mut unknown).map_err(|e| e.to_string())?;
                let plan = crate::manifest::Resolved::from_recipe(manifest, &[])?;
                unknown.sort_unstable();
                unknown.dedup();
                return Ok((unknown, plan.preview_lines()));
            }
            let config: ModernConfig = fields::decode(&bytes, &mut unknown).map_err(|e| e.to_string())?;
            config.validate_version()?;
            config.validate_system()?;
            config.system.memory_allocation.share_rounding()?;
            config.get_default_extent_mode()?;
            config.get_default_chunk_mode()?;
            crate::runner::create_test_definitions_from_config(&config, &crate::cache::CacheInfo::default())?;
        }
        _ => return Err(USAGE.into()),
    }
    unknown.sort_unstable();
    unknown.dedup();
    Ok((unknown, Vec::new()))
}

pub(crate) fn run(args: &[String], out: &mut dyn Write) -> io::Result<RunStatus> {
    let [_, _, kind, path, options @ ..] = args else {
        writeln!(out, "{USAGE}")?;
        return Ok(RunStatus::NotRun);
    };
    let policy = match options {
        [] => Some("accept"),
        [one] => one.strip_prefix("unknown="),
        _ => None,
    };
    let Some(policy @ ("accept" | "warn" | "halt")) = policy.filter(|_| matches!(kind.as_str(), "settings" | "plan")) else {
        writeln!(out, "{USAGE}")?;
        return Ok(RunStatus::NotRun);
    };
    match check(kind, path) {
        Err(reason) => {
            writeln!(out, "Invalid {kind} file {path}: {reason}")?;
            Ok(RunStatus::NotRun)
        }
        Ok((fields, preview)) => {
            if policy != "accept" && !fields.is_empty() {
                writeln!(out, "{} unknown fields in {path}:", fields.len())?;
                for field in fields {
                    // JSON quoting keeps even a key containing a newline or terminal escape on one output line.
                    writeln!(out, "  {}", serde_json::Value::String(field))?;
                }
                if policy == "halt" {
                    return Ok(RunStatus::NotRun);
                }
            }
            writeln!(out, "Valid {kind} file: {path} (unknown={policy}).")?;
            for line in preview {
                writeln!(out, "{line}")?;
            }
            Ok(RunStatus::Passed)
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::commands::{self, Command};

    fn invoke(kind: &str, path: &str, options: &[&str]) -> (RunStatus, String) {
        let args: Vec<_> = ["tmr", "--check-config", kind, path].into_iter().chain(options.iter().copied()).map(str::to_owned).collect();
        assert!(!crate::logfile::wanted(&args));
        let command = Command::parse(&args).unwrap();
        let mut out = Vec::new();
        let status = commands::run(&command, &mut out, &mut |_| panic!("unexpected prompt"), &|_| panic!("unexpected run")).unwrap();
        (status, String::from_utf8(out).unwrap())
    }

    #[test]
    fn manifest_config_check_and_gui_preview_agree_on_the_expanded_recipe() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("dist/configs/cold-warm.tmrplan.json");
        let path = path.to_str().unwrap();
        let (status, cli) = invoke("plan", path, &[]);
        assert_eq!(status, RunStatus::Passed, "{cli}");
        let gui = crate::frontend::preflight::SetupSettings::from_file(path).unwrap();
        assert!(gui.manifest_preview.iter().all(|line| cli.contains(line)));
        assert!(cli.contains("11 fixed working sets per worker · 32 KiB, 64 KiB"));
        assert!(cli.contains("33 s at the requested sizes + up to 15 s for tier anchors"));
        assert!(cli.contains("bits, inversions"));
        let gui =
            crate::frontend::preflight::SetupSettings::from_file_with_args(path, &["cycles=3".into(), "duration=120".into()]).unwrap();
        assert!(gui.manifest_preview[0].contains("3 outer cycle(s) · 120 s run limit"));
    }

    #[test]
    fn both_files_take_the_same_unknown_policies_and_keep_the_source_untouched() {
        let dir = crate::results::TempDir::new("check-config-policies");
        let path = dir.file("check.json");
        let mut plan = serde_json::to_value(ModernConfig::create_demo_config()).unwrap();
        plan["test_sequence"][0]["vendor/tag~1"] = json!({"private": "never print this"});
        let settings = json!({"machine_identity": {"vendor/tag~1": ["never print this"]}});
        for (kind, doc, pointer) in
            [("plan", plan, "/test_sequence/0/vendor~1tag~01"), ("settings", settings, "/machine_identity/vendor~1tag~01")]
        {
            let bytes = serde_json::to_vec(&doc).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            for (opts, describes, expected) in [
                (&[][..], false, RunStatus::Passed),
                (&["unknown=accept"][..], false, RunStatus::Passed),
                (&["unknown=warn"][..], true, RunStatus::Passed),
                (&["unknown=halt"][..], true, RunStatus::NotRun),
            ] {
                let (status, text) = invoke(kind, &path, opts);
                assert_eq!(status, expected, "{text}");
                assert_eq!(text.contains(pointer), describes, "{text}");
                assert!(!text.contains("never print this"));
            }
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            if kind == "plan" {
                assert!(ModernConfig::load_from_file(&path).is_err(), "a real run still rejects the typo");
            }
        }
        assert_eq!(std::fs::read_dir(std::path::Path::new(&path).parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn policies_never_hide_known_errors_or_rescue_a_file_from_its_backup() {
        let dir = crate::results::TempDir::new("check-config-invalid");
        let path = dir.file("file.json");
        std::fs::write(format!("{path}.bak"), "{}").unwrap();
        for bytes in [r#"{"machine_id":12}"#, r#"{"machine_id":null,"machine_id":"again"}"#, "{} {}", "{", "[]"] {
            std::fs::write(&path, bytes).unwrap();
            for policy in ["unknown=accept", "unknown=warn", "unknown=halt"] {
                assert_eq!(invoke("settings", &path, &[policy]).0, RunStatus::NotRun, "{bytes}");
            }
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bytes);
        }
        let good = serde_json::to_value(ModernConfig::create_demo_config()).unwrap();
        for (pointer, bad) in [
            ("/config_format_version", json!("99")),
            ("/system/error_mode", json!("haalt")),
            ("/test_sequence/0/function", json!("UnknownTest")),
            ("/cycle_order", json!(["no-such-id"])),
            ("/system/memory_strategy/default_extent", json!({"mode":"wrong"})),
        ] {
            let mut plan = good.clone();
            *plan.pointer_mut(pointer).unwrap() = bad;
            std::fs::write(&path, serde_json::to_vec(&plan).unwrap()).unwrap();
            assert_eq!(invoke("plan", &path, &[]).0, RunStatus::NotRun, "{pointer}");
        }
        for opts in [&["unknown=typo"][..], &["unknown=warn", "unused"][..]] {
            assert_eq!(invoke("settings", &path, opts).0, RunStatus::NotRun);
        }
        assert_eq!(invoke("other", &path, &[]).0, RunStatus::NotRun);
    }

    #[test]
    fn future_tier_keys_are_reported_but_typed_values_still_fail() {
        let mut settings = json!({"calibration":{"timestamp":"2026-01-01T00:00:00Z",
            "cpu_signature":{"vendor":"v","brand":"b","l1d_size":1,"l2_size":2,"l3_size":3},
            "tiers":{"FutureTier":{"reading":null}}}});
        let mut unknown = Vec::new();
        fields::decode::<AppConfig>(&serde_json::to_vec(&settings).unwrap(), &mut unknown).unwrap();
        assert_eq!(unknown, ["/calibration/tiers/FutureTier"]);
        settings["calibration"]["tiers"]["L1"] = Value::Bool(true);
        assert!(fields::decode::<AppConfig>(&serde_json::to_vec(&settings).unwrap(), &mut Vec::new()).is_err());
    }
}
