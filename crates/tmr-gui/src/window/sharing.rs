//! Only selected archives and the run currently open in the dashboard keep their private extraction directory alive.
use std::path::Path;

use super::*;
use crate::run_bundle::{self, Contents, Opened};

type ImportedFiles = Result<Vec<(PathBuf, Option<Opened>)>, String>;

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
        if !paths.iter().take(limit).any(|p| run_bundle::is_bundle(p)) {
            self.apply_picked(slot, paths, skipped, context);
            return;
        }
        self.sharing.generation = self.sharing.generation.wrapping_add(1);
        let generation = self.sharing.generation;
        context.spawn_background(move |_| {
            let selected = paths
                .into_iter()
                .take(limit)
                .map(|path| {
                    if run_bundle::is_bundle(&path) {
                        let opened = run_bundle::open(&path)?;
                        Ok((opened.result.clone(), Some(opened)))
                    } else {
                        Ok((path, None))
                    }
                })
                .collect();
            Message::Share(Action::Imported(generation, slot, skipped, selected))
        });
    }

    fn apply_picked(&mut self, slot: Option<Slot>, paths: Vec<PathBuf>, skipped: usize, context: &ComponentContext<Self>) {
        if let Some(slot) = slot {
            if let Some(path) = paths.into_iter().next() {
                self.model.compare.set(slot, path);
            }
        } else {
            self.model.compare.set_files(paths);
            self.model.compare.skipped = skipped;
        }
        self.compare(context);
    }

    pub(super) fn share_compare_result(&mut self, slot: Slot, context: &ComponentContext<Self>) {
        if let Some(path) = self.model.compare.path(slot).cloned() {
            self.prepare_share(path, None, context);
        }
    }

    fn prepare_share(&mut self, path: PathBuf, expected: Option<String>, context: &ComponentContext<Self>) {
        self.sharing.share_generation = self.sharing.share_generation.wrapping_add(1);
        let generation = self.sharing.share_generation;
        self.sharing.preview = None;
        self.sharing.result = None;
        self.sharing.preparing = true;
        self.sharing.lease = self.archive_for_result(&path);
        let lease = self.sharing.lease.clone();
        context.spawn_background(move |_| {
            let _lease = lease;
            Message::Share(Action::Preview(generation, run_bundle::inspect(&path, expected.as_deref()).map(Box::new)))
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
                    self.prepare_share(path, id, context);
                }
            }
            Action::Imported(gen_id, slot, skipped, result) if gen_id == self.sharing.generation => match result {
                Ok(selected) => {
                    let paths = selected
                        .into_iter()
                        .map(|(path, archive)| {
                            self.sharing.imports.extend(archive);
                            path
                        })
                        .collect();
                    self.apply_picked(slot, paths, skipped, context);
                }
                Err(e) => self.sharing.result = Some(e),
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
