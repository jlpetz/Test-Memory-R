//! Resolve ZenTimings' file export at startup and rediscover a missing or stale automatic route. An explicit file stays selected.
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};

use windows::Win32::Data::Xml::XmlLite::{
    CreateXmlReader, CreateXmlReaderInputWithEncodingCodePage, DtdProcessing_Prohibit, IXmlReader, XmlNodeType_CDATA, XmlNodeType_Element,
    XmlNodeType_EndElement, XmlNodeType_None, XmlNodeType_Text, XmlNodeType_Whitespace, XmlReaderProperty_DtdProcessing,
    XmlReaderProperty_MaxElementDepth, XmlReaderProperty_XmlResolver,
};
use windows::Win32::Foundation::S_FALSE;
use windows::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{HSTRING, Interface, PCWSTR};

use super::poll::Diagnostics;
use super::{PollError, process, zen};

const BASE_NAME: &str = "live_snapshot_device_config";
const SETTINGS_NAME: &str = "settings_export.xml";
const MAX_SETTINGS: usize = 64 * 1024;

pub(super) const EXPORT_DISABLED: &str = "Enable Live Snapshot JSON in ZenTimings. Snapshot export is switched off.";

#[derive(Debug, Default)]
pub(super) struct Candidates {
    pub(super) paths: Vec<PathBuf>,
    pub(super) export_disabled: bool,
    marked_export: Option<(u32, PathBuf)>,
}

impl Candidates {
    pub(super) fn marker_closed(&self) -> bool {
        self.marked_export.as_ref().is_some_and(|(pid, _)| !file_export_active(*pid))
    }

    pub(super) fn select(&mut self, index: usize) {
        self.export_disabled = false;
        if self.paths.len() > 1 {
            let selected = self.paths.swap_remove(index);
            self.marked_export = self.marked_export.take().filter(|(_, path)| *path == selected);
            self.paths = vec![selected];
        }
    }
}

pub(super) fn paths() -> Result<Candidates, PollError> {
    let mut running = Vec::new();
    let _ = process::visit_named(&["ZenTimings.exe"], |pid| {
        if let Ok(image) = process::image_path(pid)
            && image.file_name().is_some_and(|name| name.eq_ignore_ascii_case("ZenTimings.exe"))
            && let Some(dir) = image.parent()
        {
            running.push((dir.to_owned(), file_export_active(pid).then_some(pid)));
        }
        Ok(())
    });
    let dirs = ["ProgramFiles", "LOCALAPPDATA", "ProgramData"].into_iter().filter_map(std::env::var_os).map(PathBuf::from);
    candidates(&running, std::iter::once(crate::home::dir().to_owned()).chain(dirs).map(|p| p.join("ZenTimings")))
}

fn file_export_active(pid: u32) -> bool {
    let name = HSTRING::from(format!(r"Global\ZenTimings.LiveSnapshot.File.{pid}"));
    // This hint only overrides the saved enabled bit for this running installation. The path, file, schema and timestamps are
    // checked as usual. No payload, waiting, or ownership. Unavailable markers leave older builds on their existing discovery path.
    // SAFETY: only synchronization access is requested. The handle returned on success is owned and closed here.
    unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &name) }.map(|handle| unsafe { OwnedHandle::from_raw_handle(handle.0) }).is_ok()
}

fn add_unique(paths: &mut Vec<PathBuf>, path: &Path) -> bool {
    // An export directory can use non-ASCII characters and either separator. Preserve the original spelling for the actual file open.
    let wide = |p: &Path| p.as_os_str().encode_wide().map(|c| if c == u16::from(b'/') { u16::from(b'\\') } else { c }).collect::<Vec<_>>();
    let key = wide(path);
    // SAFETY: CompareStringOrdinal reads the two counted UTF-16 slices only during this call.
    if paths.iter().any(|p| unsafe { CompareStringOrdinal(&wide(p), &key, true) == CSTR_EQUAL }) {
        return false;
    }
    paths.push(path.to_owned());
    true
}

fn candidates(running: &[(PathBuf, Option<u32>)], known: impl Iterator<Item = PathBuf>) -> Result<Candidates, PollError> {
    let mut visited = Vec::new();
    let mut paths = Vec::new();
    let mut disabled = false;
    let mut enabled = false;
    let mut marked_export = None;
    // A cleanup process can briefly share an installation with a GUI. Inspect the live exporter before any unmarked duplicates.
    let running_dirs = running.iter().filter(|(_, pid)| pid.is_some()).chain(running.iter().filter(|(_, pid)| pid.is_none()));
    for (dir, active, marker_pid) in running_dirs.map(|(d, pid)| (d.clone(), true, *pid)).chain(known.map(|d| (d, false, None))) {
        if !add_unique(&mut visited, &dir) {
            continue;
        }
        let mut diag = Diagnostics::default();
        let path = match zen::read_local(&dir.join(SETTINGS_NAME), "xml", MAX_SETTINGS, &mut diag) {
            Ok(bytes) => match configured_export(&dir, &bytes, marker_pid.is_some()) {
                Some(Export::Json(path)) => {
                    enabled |= active || running.is_empty();
                    Some(path)
                }
                Some(Export::Disabled) => {
                    disabled |= active || running.is_empty();
                    None
                }
                None => None,
            },
            // The conventional name also works with older exports and when a companion has yet to start in a known directory.
            Err(_) if matches!(diag.os_error, Some(2 | 3)) => Some(dir.join(format!("{BASE_NAME}.json"))),
            Err(_) => None,
        };
        if let Some(path) = path {
            if let Some(pid) = marker_pid {
                marked_export = Some((pid, path.clone()));
            }
            add_unique(&mut paths, &path);
            if active && paths.len() > 1 {
                return Err(
                    "multiple running ZenTimings installations export to different paths; choose the snapshot file in Integrations".into(),
                );
            }
        }
    }
    // Settings from a running copy take precedence over those left by other installations.
    let export_disabled = disabled && !enabled;
    if paths.is_empty() && !export_disabled {
        return Err(
            "no enabled local ZenTimings JSON Live Snapshot found; check the export format or choose the snapshot file in Integrations"
                .into(),
        );
    }
    Ok(Candidates { paths, export_disabled, marked_export })
}

#[derive(Debug, PartialEq)]
enum Export {
    Disabled,
    Json(PathBuf),
}

fn configured_export(dir: &Path, bytes: &[u8], file_on: bool) -> Option<Export> {
    // Zen writes UTF-8 XML, including older versions whose StringWriter incorrectly declared UTF-16. Input is bounded before parsing.
    // SAFETY: SHCreateMemStream copies the supplied bytes into a new stream. The size is bounded by MAX_SETTINGS.
    let stream = unsafe { SHCreateMemStream(Some(bytes)) }?;
    // SAFETY: XmlLite takes references to the owned stream and input. They live through the last read and carry no file or base URI.
    let input = unsafe { CreateXmlReaderInputWithEncodingCodePage(&stream, None, 65001, false, PCWSTR::null()) }.ok()?;
    let mut object = std::ptr::null_mut();
    // SAFETY: the output slot receives an owned reference to precisely the requested IXmlReader interface on success.
    let reader = unsafe {
        CreateXmlReader(&IXmlReader::IID, &mut object, None).ok()?;
        IXmlReader::from_raw(object)
    };
    // SAFETY: these properties take integer values or a null resolver. The input is a live XmlLite input object backed by stream.
    unsafe {
        reader.SetProperty(XmlReaderProperty_DtdProcessing.0 as u32, Some(DtdProcessing_Prohibit.0 as isize)).ok()?;
        reader.SetProperty(XmlReaderProperty_XmlResolver.0 as u32, None).ok()?;
        reader.SetProperty(XmlReaderProperty_MaxElementDepth.0 as u32, Some(16)).ok()?;
        reader.SetInput(&input).ok()?;
    }
    let names = ["LiveSnapshotEnabled", "LiveSnapshotFormat", "LiveSnapshotDirectory", "LiveSnapshotFileName"];
    let mut fields: [Option<String>; 4] = Default::default();
    let mut current = None;
    loop {
        let mut kind = XmlNodeType_None;
        // SAFETY: kind is writable and no view of the previous node survives this advance.
        let result = unsafe { reader.Read(Some(&mut kind)) };
        if result == S_FALSE {
            break;
        }
        result.ok().ok()?;
        // SAFETY: a successful Read positioned this reader on a node.
        let depth = unsafe { reader.GetDepth() }.ok()?;
        if kind == XmlNodeType_Element {
            if current.is_some() {
                return None;
            }
            if depth > 1 {
                continue;
            }
            let name = xml_text(&reader, true)?;
            if depth == 0 && name != "ExportSettings" {
                return None;
            }
            if depth == 1
                && let Some(index) = names.iter().position(|&n| n == name)
            {
                if fields[index].replace(String::new()).is_some() {
                    return None;
                }
                // SAFETY: kind identifies the current node as a start element and the reader has not advanced.
                current = (!unsafe { reader.IsEmptyElement() }.as_bool()).then_some(index);
            }
        } else if kind == XmlNodeType_EndElement {
            current = None;
        } else if let Some(i) = current
            && [XmlNodeType_Text, XmlNodeType_CDATA, XmlNodeType_Whitespace].contains(&kind)
        {
            fields[i].as_mut()?.push_str(&xml_text(&reader, false)?);
        }
    }
    let [enabled, format, directory, name] = fields;
    match enabled.as_deref().map(str::trim) {
        Some("false" | "0") if !file_on => return Some(Export::Disabled),
        Some("true" | "1" | "false" | "0") if format.as_deref().is_none_or(|s| s.trim() == "Json") => {}
        _ => return None,
    }
    let dir = directory.as_deref().filter(|d| !d.trim().is_empty()).map_or(dir, Path::new);
    if !zen::local_path(dir) {
        return None;
    }
    let base = clean_basename(name.as_deref().unwrap_or_default());
    Some(Export::Json(dir.join(format!("{base}.json"))))
}

fn xml_text(reader: &IXmlReader, name: bool) -> Option<String> {
    let mut text = PCWSTR::null();
    let mut len = 0;
    // SAFETY: XmlLite owns this string until the next Read. Copy it before advancing; an empty value need not have a pointer.
    unsafe {
        if name { reader.GetQualifiedName(&mut text, Some(&mut len)) } else { reader.GetValue(&mut text, Some(&mut len)) }.ok()?;
        if len == 0 {
            return Some(String::new());
        }
        String::from_utf16(std::slice::from_raw_parts(text.0, len as usize)).ok()
    }
}

/// Match LiveSnapshot.CleanFileName, including its 100 UTF-16 code unit limit and device-name fallback.
fn clean_basename(value: &str) -> String {
    let mut base = value.trim();
    if let Some((stem, extension)) = base.rsplit_once('.')
        && ["json", "txt", "html"].iter().any(|ext| extension.eq_ignore_ascii_case(ext))
    {
        base = stem;
    }
    let clean = base.chars().filter(|&c| c >= ' ' && !r#"<>:"/\|?*"#.contains(c)).collect::<String>();
    let clean = clean.trim_matches([' ', '.']);
    let mut units = 0;
    let clean: String = clean
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 100
        })
        .collect();
    let clean = clean.trim_matches([' ', '.']);
    let first = clean.split('.').next().unwrap_or_default().to_ascii_uppercase();
    if clean.is_empty()
        || matches!(first.as_str(), "CON" | "NUL" | "PRN" | "AUX")
        || first.strip_prefix("COM").or_else(|| first.strip_prefix("LPT")).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
    {
        BASE_NAME.into()
    } else {
        clean.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(dir: &Path, xml: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(SETTINGS_NAME), xml).unwrap();
    }

    #[test]
    fn settings_xml_follows_zen_filename_and_decodes_xml_without_expanding_external_entities() {
        let dir = Path::new(r"C:\ZenTimings");
        let parse = |fragment: &str, declaration: &str| {
            configured_export(dir, format!("{declaration}<ExportSettings>{fragment}</ExportSettings>").as_bytes(), false)
        };
        let enabled = "<LiveSnapshotEnabled>true</LiveSnapshotEnabled>";
        assert_eq!(parse(enabled, r#"<?xml version="1.0" encoding="utf-16"?>"#), Some(Export::Json(dir.join(format!("{BASE_NAME}.json")))));
        let fields = format!(
            "{enabled}<LiveSnapshotFormat>Json</LiveSnapshotFormat><LiveSnapshotDirectory>C:\\logs &amp; data</LiveSnapshotDirectory><LiveSnapshotFileName>....ca&lt;p*t ure &amp; 天.TXT</LiveSnapshotFileName>"
        );
        assert_eq!(parse(&fields, ""), Some(Export::Json(PathBuf::from(r"C:\logs & data\capt ure & 天.json"))));
        assert_eq!(clean_basename(" NUL.txt "), BASE_NAME);
        assert_eq!(clean_basename("LPT1.other"), BASE_NAME);
        assert_eq!(clean_basename(&"🟢".repeat(51)), "🟢".repeat(50));
        assert!(parse(enabled, r#"<!DOCTYPE ExportSettings [<!ENTITY hidden "hidden">]>"#).is_none());
        assert!(parse(enabled, r#"<!DOCTYPE ExportSettings SYSTEM "file:///C:/missing.dtd">"#).is_none());
        for field in [
            "<LiveSnapshotFormat>Text</LiveSnapshotFormat>",
            "<LiveSnapshotFormat>Html</LiveSnapshotFormat>",
            "<LiveSnapshotEnabled>true</LiveSnapshotEnabled>",
            "<LiveSnapshotDirectory>C:\\exports\\..\\other</LiveSnapshotDirectory>",
            "<LiveSnapshotDirectory>relative</LiveSnapshotDirectory>",
            r"<LiveSnapshotDirectory>\\remote\share</LiveSnapshotDirectory>",
            "<LiveSnapshotDirectory>C:\\file:stream</LiveSnapshotDirectory>",
            "<LiveSnapshotFileName><nested>fake</nested></LiveSnapshotFileName>",
            "<broken",
        ] {
            assert!(parse(&format!("{enabled}{field}"), "").is_none(), "{field}");
        }
        assert_eq!(parse("<LiveSnapshotEnabled>false</LiveSnapshotEnabled>", ""), Some(Export::Disabled));
        assert!(parse("", "").is_none());
    }

    #[test]
    fn multiple_portable_installations_require_the_same_export_and_known_directories_are_deduplicated() {
        let temp = crate::results::TempDir::new("zenportable");
        let a = PathBuf::from(temp.file("portable A"));
        let b = PathBuf::from(temp.file("portable B"));
        let legacy = PathBuf::from(temp.file("legacy"));
        let output = PathBuf::from(temp.file("exports"));
        let xml = format!(
            "<ExportSettings><LiveSnapshotEnabled>true</LiveSnapshotEnabled><LiveSnapshotDirectory>{}</LiveSnapshotDirectory><LiveSnapshotFileName>per system</LiveSnapshotFileName></ExportSettings>",
            output.display()
        );
        settings(&a, &xml);
        settings(&b, &xml);
        let mut spellings = Vec::new();
        assert!(add_unique(&mut spellings, Path::new(r"C:\Télémétrie\enregistrements")));
        assert!(!add_unique(&mut spellings, Path::new("c:/TÉLÉMÉTRIE/enregistrements")));
        let running = [(a.clone(), None), (b.clone(), None)];
        let fallback = legacy.join(format!("{BASE_NAME}.json"));
        assert_eq!(candidates(&running, [a.clone(), legacy.clone(), legacy.clone()].into_iter()).unwrap().paths, [
            output.join("per system.json"),
            fallback.clone()
        ]);
        settings(&b, &xml.replace("per system", "another output"));
        assert!(candidates(&running, std::iter::empty()).unwrap_err().contains("choose the snapshot file"));
        settings(&b, "<ExportSettings><LiveSnapshotEnabled>false</LiveSnapshotEnabled></ExportSettings>");
        let mixed = candidates(&running, std::iter::once(legacy.clone())).unwrap();
        assert!(!mixed.export_disabled);
        assert_eq!(mixed.paths, [output.join("per system.json"), fallback.clone()]);
        settings(&a, &"x".repeat(MAX_SETTINGS + 1));
        assert_eq!(candidates(&running, std::iter::once(legacy)).unwrap().paths, [fallback]);
    }

    #[test]
    fn disabled_export_explains_missing_snapshots_and_a_working_fallback_still_wins() {
        use super::super::{Integrations, ZenFile};

        let temp = crate::results::TempDir::new("zen-export-disabled");
        let running = PathBuf::from(temp.file("portable"));
        let legacy = PathBuf::from(temp.file("legacy"));
        settings(&running, "<ExportSettings><LiveSnapshotEnabled>false</LiveSnapshotEnabled></ExportSettings>");

        let mut reader = ZenFile::new(&Integrations::default(), false);
        reader.candidates = candidates(&[(running, None)], std::iter::once(legacy.clone())).unwrap();
        assert_eq!(reader.poll(true).err().unwrap(), EXPORT_DISABLED);
        let snapshot = legacy.join(format!("{BASE_NAME}.json"));
        std::fs::create_dir(&legacy).unwrap();
        std::fs::write(&snapshot, "{").unwrap();
        assert!(reader.poll(true).err().unwrap().contains("invalid JSON"));
        let doc = serde_json::json!({"schema":"zentimings.snapshot","schema_version":"1.0",
            "readings":{"stale":false,"sampled_at":chrono::Utc::now(),"cpu_tdie_c":48.5}});
        std::fs::write(&snapshot, doc.to_string()).unwrap();
        assert!(reader.poll(true).unwrap().fresh);
        std::fs::remove_file(&snapshot).unwrap();
        assert!(!reader.poll(false).err().unwrap().contains(EXPORT_DISABLED));

        let mut explicit = ZenFile::new(&Integrations { zen_file: Some(snapshot.clone()), ..Default::default() }, false);
        let message = explicit.poll(true).err().unwrap();
        assert!(message.contains(&*snapshot.to_string_lossy()) && !message.contains(EXPORT_DISABLED), "{message}");
    }

    #[test]
    fn live_marker_uses_the_active_json_export_while_the_saved_file_switch_is_off() {
        use windows::Win32::System::Threading::CreateMutexW;

        use super::super::{Integrations, ZenFile};

        let temp = crate::results::TempDir::new("zen-active-file");
        let dir = PathBuf::from(temp.file("zen"));
        let output = PathBuf::from(temp.file("export"));
        let xml = format!(
            concat!(
                "<ExportSettings><LiveSnapshotEnabled>false</LiveSnapshotEnabled><LiveSnapshotFormat>Json</LiveSnapshotFormat>",
                "<LiveSnapshotDirectory>{}</LiveSnapshotDirectory><LiveSnapshotFileName>snapshot</LiveSnapshotFileName></ExportSettings>"
            ),
            output.display()
        );
        let pid = std::process::id();
        let name = HSTRING::from(format!(r"Global\ZenTimings.LiveSnapshot.File.{pid}"));
        let resolve = || candidates(&[(dir.clone(), None), (dir.clone(), file_export_active(pid).then_some(pid))], std::iter::empty());
        settings(&dir, &xml);
        assert!(resolve().unwrap().export_disabled);
        // SAFETY: this test process's own marker is created without initial ownership and held only for the discovery check.
        let marker = unsafe { OwnedHandle::from_raw_handle(CreateMutexW(None, false, &name).unwrap().0) };
        assert_eq!(resolve().unwrap().paths, [output.join("snapshot.json")]);
        let mut reader = ZenFile::new(&Integrations::default(), false);
        std::fs::create_dir(&output).unwrap();
        let json = serde_json::json!({"schema":"zentimings.snapshot","schema_version":"1.0",
            "readings":{"stale":false,"sampled_at":chrono::Utc::now(),"cpu_tdie_c":48.5}});
        let file = output.join("snapshot.json");
        std::fs::write(&file, json.to_string()).unwrap();
        assert!(reader.poll_with_discovery(false, &mut Diagnostics::default(), resolve).unwrap().fresh);
        settings(&dir, &xml.replace(">Json<", ">Html<"));
        assert!(resolve().is_err());
        settings(&dir, &xml.replace(output.to_str().unwrap(), r"\\remote\share"));
        assert!(resolve().is_err());
        settings(&dir, &xml);
        drop(marker);
        let result = resolve().unwrap();
        assert!(result.paths.is_empty() && result.export_disabled);
        assert_eq!(reader.poll_with_discovery(false, &mut Diagnostics::default(), resolve).err().unwrap(), EXPORT_DISABLED);
        assert!(file.exists(), "turning off a file export can leave its most recent snapshot on disk");
    }

    #[test]
    fn missing_automatic_exports_are_rediscovered_and_an_explicit_file_stays_selected() {
        use std::time::Instant;

        use super::super::{Integrations, ZenFile};

        let temp = crate::results::TempDir::new("zen-moved-export");
        let missing = PathBuf::from(temp.file("before.json"));
        let moved = PathBuf::from(temp.file("after.json"));
        let mut reader = ZenFile::new(&Integrations::default(), false);
        let routes = |path: &Path| Ok(Candidates { paths: vec![path.to_owned()], ..Default::default() });
        let mut diag = Diagnostics::default();
        assert!(reader.poll_with_discovery(true, &mut diag, || routes(&missing)).is_err());
        let no_scan = || panic!("unexpected automatic discovery");
        assert!(reader.poll_with_discovery(true, &mut diag, no_scan).is_err());

        let json = serde_json::json!({"schema":"zentimings.snapshot","schema_version":"1.0",
            "readings":{"stale":false,"sampled_at":chrono::Utc::now(),"cpu_tdie_c":48.5}});
        std::fs::write(&moved, json.to_string()).unwrap();
        reader.rediscover_at = Some(Instant::now());
        assert!(reader.poll_with_discovery(true, &mut diag, || routes(&moved)).unwrap().fresh);
        assert!(reader.poll_with_discovery(false, &mut diag, no_scan).unwrap().fresh);
        std::fs::rename(&moved, &missing).unwrap();
        assert!(reader.poll_with_discovery(false, &mut diag, no_scan).is_err());
        reader.rediscover_at = Some(Instant::now());
        assert!(reader.poll_with_discovery(false, &mut diag, || routes(&missing)).unwrap().fresh);
        let mut explicit = ZenFile::new(&Integrations { zen_file: Some(moved), ..Default::default() }, false);
        assert!(explicit.poll_with_discovery(false, &mut diag, no_scan).is_err());
        assert!(explicit.rediscover_at.is_none());
    }

    #[test]
    fn windows_process_discovery_opens_the_matching_image_and_an_explicit_file_skips_automatic_resolution() {
        let path = std::env::current_exe().unwrap();
        let name = path.file_name().unwrap().to_str().unwrap();
        let mut found = false;
        process::visit_named(&[name], |pid| {
            if pid == std::process::id() {
                assert_eq!(process::image_path(pid)?.file_name(), path.file_name());
                found = true;
            }
            Ok(())
        })
        .unwrap();
        assert!(found);
        let path = PathBuf::from(r"C:\my snapshots\chosen.json");
        let reader = super::super::ZenFile::new(&super::super::Integrations { zen_file: Some(path.clone()), ..Default::default() }, false);
        assert_eq!(reader.candidates.paths, [path]);
    }
}
