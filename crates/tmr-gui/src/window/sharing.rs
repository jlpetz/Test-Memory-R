//! Only selected archives and the run currently open in the dashboard keep their private extraction directory alive.
use std::path::Path;

use super::*;
use crate::recording_sources::Transcript;
use crate::run_bundle::{self, Contents, Opened};

#[derive(Debug)]
pub(crate) struct ComparisonFile {
    result: PathBuf,
    archive: Option<Opened>,
    transcript: Option<Transcript>,
}

type ImportedFiles = Result<Vec<ComparisonFile>, String>;

fn import_comparison_file(path: PathBuf) -> Result<ComparisonFile, String> {
    if run_bundle::is_bundle(&path) {
        let opened = run_bundle::open(&path)?;
        Ok(ComparisonFile { result: opened.result.clone(), archive: Some(opened), transcript: None })
    } else if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("log")) {
        let (result, transcript) = crate::recording_sources::result_for_log(&path)?;
        Ok(ComparisonFile { result, archive: None, transcript: Some(transcript) })
    } else if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl")) {
        Err("To open a flight recording (.jsonl), use Menu → Flight recorder → Open recording…".into())
    } else {
        Ok(ComparisonFile { result: path, archive: None, transcript: None })
    }
}

pub(crate) enum Action {
    Run,
    Preview(u64, Result<Box<Contents>, String>),
    Sanitize(bool),
    Confirm(ContentDialogResult),
    Saved(Result<Option<PathBuf>, String>),
    Imported(u64, Option<Slot>, usize, ImportedFiles),
}

#[derive(Default)]
pub(super) struct Page {
    pub generation: u64,
    imports: Vec<Opened>,
    share_generation: u64,
    preview: Option<Contents>,
    result: Option<String>,
    preparing: bool,
    lease: Option<Opened>,
}

impl Window {
    pub(super) fn compare_source_path(&self, slot: Slot) -> Option<&Path> {
        self.model
            .compare
            .transcript(slot)
            .map(|s| s.path.as_path())
            .or_else(|| self.model.compare.path(slot).map(|path| self.source_path_for_result(path)))
    }

    pub(super) fn source_path_for_result<'a>(&'a self, path: &'a Path) -> &'a Path {
        self.sharing.imports.iter().find(|run| run.result == path).map_or(path, |run| &run.archive)
    }

    pub(super) fn archive_for_result(&self, path: &Path) -> Option<Opened> {
        self.sharing.imports.iter().find(|run| run.result == path).cloned()
    }

    pub(super) fn forget_closed_archives(&mut self) {
        self.sharing.imports.retain(|run| {
            Slot::ALL.into_iter().any(|slot| self.model.compare.path(slot) == Some(&run.result))
                || self.history.as_ref().is_some_and(|h| h.run.path == run.result)
        });
    }

    pub(super) fn archives_in_selection(&self) -> Vec<Opened> {
        self.sharing
            .imports
            .iter()
            .filter(|run| Slot::ALL.into_iter().any(|slot| self.model.compare.path(slot) == Some(&run.result)))
            .cloned()
            .collect()
    }

    pub(super) fn pick_comparison(&mut self, slot: Option<Slot>, paths: Vec<PathBuf>, context: &ComponentContext<Self>) {
        if paths.is_empty() {
            return;
        }
        let limit = if slot.is_some() { 1 } else { Slot::ALL.len() };
        let skipped = paths.len().saturating_sub(limit);
        if paths.iter().take(limit).all(|p| p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json"))) {
            self.apply_picked_selection(slot, paths, skipped);
            self.compare(context);
            return;
        }
        self.sharing.generation = self.sharing.generation.wrapping_add(1);
        let generation = self.sharing.generation;
        context.spawn_background(move |_| {
            let selected = paths.into_iter().take(limit).map(import_comparison_file).collect();
            Message::Share(Action::Imported(generation, slot, skipped, selected))
        });
    }

    fn apply_picked_selection(&mut self, slot: Option<Slot>, paths: Vec<PathBuf>, skipped: usize) {
        if let Some(slot) = slot {
            if let Some(path) = paths.into_iter().next() {
                self.model.compare.set(slot, path);
            }
        } else {
            self.model.compare.set_files(paths);
            self.model.compare.skipped = skipped;
        }
    }

    pub(super) fn share_compare_result(&mut self, slot: Slot, context: &ComponentContext<Self>) {
        if let Some(path) = self.model.compare.path(slot).cloned() {
            let source = self.model.compare.transcript(slot);
            self.prepare_share(path, source.map(|s| s.run_id.clone()), source.map(|s| s.path.clone()), context);
        }
    }

    fn prepare_share(&mut self, path: PathBuf, expected: Option<String>, log: Option<PathBuf>, context: &ComponentContext<Self>) {
        self.sharing.share_generation = self.sharing.share_generation.wrapping_add(1);
        let generation = self.sharing.share_generation;
        self.sharing.preview = None;
        self.sharing.result = None;
        self.sharing.preparing = true;
        self.sharing.lease = self.archive_for_result(&path);
        let lease = self.sharing.lease.clone();
        context.spawn_background(move |_| {
            let _lease = lease;
            Message::Share(Action::Preview(
                generation,
                run_bundle::inspect_with_log(&path, expected.as_deref(), log.as_deref()).map(Box::new),
            ))
        });
    }

    pub(super) fn share_action(&mut self, action: Action, context: &ComponentContext<Self>) {
        match action {
            Action::Run => {
                if let Some(path) = self.recorded_result_path().map(Path::to_owned) {
                    let id = match &self.history {
                        Some(history) => history.run.run_id.clone(),
                        None => self.live_recording.as_ref().map(|(id, _)| id.clone()),
                    };
                    let log = self.history.as_ref().and_then(|history| history.run.model.log_path.clone());
                    self.prepare_share(path, id, log, context);
                }
            }
            Action::Imported(gen_id, slot, skipped, result) if gen_id == self.sharing.generation => match result {
                Ok(selected) => {
                    let mut paths = Vec::new();
                    let mut transcripts = Vec::new();
                    for (position, file) in Slot::ALL.into_iter().zip(selected) {
                        self.sharing.imports.extend(file.archive);
                        if let Some(source) = file.transcript {
                            transcripts.push((slot.unwrap_or(position), source));
                        }
                        paths.push(file.result);
                    }
                    self.apply_picked_selection(slot, paths, skipped);
                    for (position, source) in transcripts {
                        self.model.compare.set_transcript(position, source);
                    }
                    self.compare(context);
                }
                Err(error) => {
                    self.history_load.cancel();
                    self.history_load.error = Some(error);
                }
            },
            Action::Preview(gen_id, preview) if gen_id == self.sharing.share_generation => {
                self.sharing.preparing = false;
                match preview {
                    Ok(files) => self.sharing.preview = Some(*files),
                    Err(e) => self.sharing.result = Some(e),
                }
            }
            Action::Sanitize(on) if self.sharing.preview.is_some() && self.settings.sanitize_bundles != on => {
                self.settings.sanitize_bundles = on;
                self.save_settings();
            }
            Action::Confirm(choice) => {
                self.sharing.share_generation = self.sharing.share_generation.wrapping_add(1);
                self.sharing.preparing = false;
                self.sharing.result = None;
                let files = self.sharing.preview.take();
                let lease = self.sharing.lease.take();
                if choice == ContentDialogResult::Primary
                    && let Some(files) = files
                {
                    let sanitize = self.settings.sanitize_bundles;
                    let source = self.source_path_for_result(&files.result);
                    let name = source.file_stem().unwrap_or_default().to_string_lossy();
                    // Use a distinct output name when re-sharing an imported bundle.
                    let suffix = if lease.is_some() { "-shared" } else { "" };
                    let name = format!("{}{suffix}.tmrrun.zip", name.trim_end_matches(".tmrrun"));
                    dialogs::save(
                        context,
                        self.tr(P::ShareRun),
                        (self.tr(P::BundleFileType), "tmrrun.zip"),
                        name,
                        move |destination| {
                            let _lease = lease;
                            run_bundle::export(&files, destination, sanitize)
                        },
                        |result| Message::Share(Action::Saved(result)),
                    );
                }
            }
            Action::Saved(result) => {
                self.sharing.result = match result {
                    Ok(Some(path)) => Some(format!("{} {}", self.tr(P::BundleSaved), path.display())),
                    Ok(None) => None,
                    Err(e) => Some(e),
                }
            }
            _ => {}
        }
    }

    pub(super) fn share_dialog(&self, context: &ViewContext<Self>) -> ContentDialog {
        let page = &self.sharing;
        let idle = self.panel.is_none()
            && self.sanitized.is_none()
            && !self.model.large_pages_pending()
            && self.admin_answer.is_none()
            && self.calibration_question.is_none();
        let dialog = ContentDialog::new()
            .title(self.tr(P::ShareRun))
            .close_button_text(self.tr(P::Close))
            .is_open(idle && (page.preparing || page.preview.is_some() || page.result.is_some()))
            .on_closed(context.callback(|value| Message::Share(Action::Confirm(value))));
        let style = self.style();
        if let Some(files) = &page.preview {
            let mut roles = vec![self.tr(P::BundleResult)];
            if files.log.is_some() {
                roles.push(self.tr(P::TabLog));
            }
            if files.recording.is_some() {
                roles.push(self.tr(P::LiveHistory));
            }
            if files.calibration.is_some() {
                roles.push(self.tr(P::CalibrationCurve));
            }
            let toggle = ToggleSwitch::new()
                .is_on(self.settings.sanitize_bundles)
                .on_toggled(context.callback(|on| Message::Share(Action::Sanitize(on))));
            let body = StackPanel::new().spacing(style.appearance.group_spacing).children((
                selectable_dialog_text(style, &format!("{}\n{}", self.source_path_for_result(&files.result).display(), roles.join(" · "))),
                switch_row(style, self.tr(P::BundleSanitize), toggle),
                style
                    .text()
                    .text(self.tr(if self.settings.sanitize_bundles { P::BundleSanitizedHint } else { P::BundleOriginalHint }))
                    .text_wrapping(TextWrapping::Wrap),
            ));
            return dialog
                .primary_button_text(self.tr(P::BundleSaveZip))
                .close_button_text(self.tr(P::Cancel))
                .content(style.surface(body));
        }
        dialog
            .content(style.surface(selectable_dialog_text(style, page.result.as_deref().unwrap_or_else(|| self.tr(P::BundleFindingFiles)))))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_picked_transcript_opens_the_saved_report_and_its_verified_recording() {
        let saved = tmr::test_support::results_file_performance();
        let result = PathBuf::from(&saved.path);
        let id = tmr::commands::result_file_identity(&result, &|| false).unwrap().run_id;
        let log = result.with_file_name("renamed.log");
        let name = result.file_name().unwrap().to_str().unwrap();
        fs::write(&log, format!("# paired result file: results/{name}\n# run id: {id}\n")).unwrap();
        let capture = log.with_extension("live.jsonl");
        let header = serde_json::json!({"format":"tmr.live","version":3,"run_id":id,"sample_period_ms":1000});
        let sample = serde_json::json!({"kind":"sample","run_id":id,"seq":1,"run_ms":0,"at_unix_ms":1000,"ended":true});
        fs::write(&capture, format!("{header}\n{sample}\n")).unwrap();

        let ComparisonFile { result: selected, archive, transcript } = import_comparison_file(log.clone()).unwrap();
        let source = transcript.unwrap();
        assert_eq!(selected, result);
        assert!(archive.is_none());
        let mut tab = crate::model::CompareTab::default();
        let read = |tab: &mut crate::model::CompareTab, source: Transcript| {
            tab.set(Slot::Baseline, selected.clone());
            tab.set_transcript(Slot::Baseline, source);
            let (gen_id, selection) = tab.next().unwrap();
            tab.finished(gen_id, crate::model::compare(&selection));
        };
        read(&mut tab, source.clone());
        assert!(tab.chart(Slot::Baseline).is_some());
        let recording =
            crate::recording_sources::load_with_log(Some((&selected, Some(&source.run_id))), None, Some(&source.path), &|| false).unwrap();
        assert_eq!((recording.path, recording.log_path), (capture.clone(), Some(log.clone())));
        let share = crate::run_bundle::inspect_with_log(&selected, Some(&source.run_id), Some(&source.path)).unwrap();
        assert_eq!((share.log, share.recording), (Some(log.clone()), Some(capture.clone())));
        assert_eq!(HistoricalRun::load_with_log(selected.clone(), Some(&source)).unwrap().model.log_path, Some(log));
        assert!(import_comparison_file(capture).unwrap_err().contains("Flight recorder"));

        let mut replacement: serde_json::Value = serde_json::from_slice(&fs::read(&selected).unwrap()).unwrap();
        replacement["metadata"]["run_id"] = "new-run".into();
        fs::write(&selected, replacement.to_string()).unwrap();
        read(&mut tab, source.clone());
        assert!(tab.result().unwrap().as_ref().unwrap_err().contains("no longer matches"));
        assert!(HistoricalRun::load_with_log(selected.clone(), Some(&source)).is_err());
        assert!(crate::run_bundle::inspect_with_log(&selected, Some(&source.run_id), Some(&source.path)).is_err());
        assert!(
            crate::recording_sources::load_with_log(Some((&selected, Some(&source.run_id))), None, Some(&source.path), &|| false).is_err()
        );
    }
}
