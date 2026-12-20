//! Selected-file controls for the Compare tab. A letter anchors its file details and file commands.
use std::path::Path;

use super::*;

#[derive(Clone, Copy)]
pub(crate) enum PathPart {
    Name,
    Folder,
    Full,
}

impl PathPart {
    pub(super) fn value(self, path: &Path) -> Option<String> {
        let name = match self {
            Self::Name => path.file_name()?,
            Self::Folder => path.parent()?.as_os_str(),
            Self::Full => path.as_os_str(),
        };
        (!name.is_empty()).then(|| name.to_string_lossy().into_owned())
    }
}

impl Window {
    pub(super) fn report_copy_feedback(&mut self, result: P, context: &ComponentContext<Self>) {
        self.copy_feedback = Some((result, context.set_timeout(Duration::from_secs(3), Message::ClearCopyFeedback)));
    }

    fn compare_file_badge(&self, slot: Slot, baseline: Slot, row: i32, context: &ViewContext<Self>) -> View {
        let p = self.style();
        let letter = slot.letter();
        let tab = &self.model.compare;
        let file = tab.path(slot).map(|path| self.source_path_for_result(path));
        let role = self.compare_role(slot, baseline);
        let label = if role == letter { letter.to_owned() } else { format!("{letter} · {role}") };
        let mut details = format!("{label}\n{}", file.map_or_else(|| self.tr(P::NoSelection).into(), |path| path.display().to_string()));
        if let Some(chart) = tab.chart(slot) {
            details.push_str(&format!(
                "\n{}\n{} · {} {}",
                chart.context,
                chart.started,
                self.tr(P::Runtime),
                crate::model::hms(Duration::from_secs(chart.elapsed_secs))
            ));
            if !chart.system.is_empty() {
                details.push('\n');
                details.push_str(&chart.system);
            }
        }

        let command = |key, phrase, enabled| {
            if enabled { MenuItem::item(key, self.tr(phrase)) } else { MenuItem::disabled(key, self.tr(phrase)) }
        };
        let commands = Menu::new(
            [
                command("this-run", P::ThisRun, self.display_model().results_path().is_some()),
                MenuItem::separator(1usize),
                command("name", P::CopyFileName, file.and_then(Path::file_name).is_some()),
                command("folder", P::CopyFolderPath, file.and_then(Path::parent).is_some_and(|path| !path.as_os_str().is_empty())),
                command("full", P::CopyFullPath, file.is_some()),
            ],
            context.callback(move |key: Key| match key.as_str() {
                Some("this-run") => Message::ThisRun(slot),
                Some("name") => Message::CopyComparePath(slot, PathPart::Name),
                Some("folder") => Message::CopyComparePath(slot, PathPart::Folder),
                Some("full") => Message::CopyComparePath(slot, PathPart::Full),
                _ => unreachable!("only selectable file commands invoke the menu callback"),
            }),
        );
        let mut letter_label = p.label().text(format!("{letter} ▾")).font_weight(FontWeight::SEMI_BOLD);
        if !crate::placement::high_contrast() {
            letter_label = letter_label.foreground(brush(if file.is_some() { p.text_primary } else { p.text_secondary }));
        }
        let content: View = if file.is_some() {
            let colour = p.chart_series()[slot.chart_colour(baseline)];
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(3.)
                .children((
                    Ellipse::new().width(7.).height(7.).vertical_alignment(VerticalAlignment::Center).fill(brush(colour)),
                    letter_label,
                ))
                .into()
        } else {
            letter_label.into()
        };
        let badge = Button::new()
            .style(ButtonStyle::Subtle)
            .content(content)
            .padding(Thickness::xy(5., 2.))
            .automation_id(format!("tmr-compare-path-{}", letter.to_ascii_lowercase()))
            .automation_name(&label)
            .automation_help_text(&details)
            .tooltip_with(chart::chart_tooltip(&details))
            .menu(commands.clone());
        // A Reactor button opens its attached menu on click or Enter. A non-button parent supplies the native right-click menu.
        Border::new().grid_row(row).grid_column(0).content(badge).menu(commands)
    }

    /// Keep A and B available for a new selection. Extra letters occupy space only while their file is selected.
    pub(super) fn compare_files_panel(&self, context: &ViewContext<Self>) -> View {
        let p = self.style();
        let tab = &self.model.compare;
        let baseline = Slot::ALL.into_iter().find(|&slot| tab.path(slot).is_some()).unwrap_or(Slot::Baseline);
        let mut cells = Vec::new();
        let mut rows = 0;
        for slot in Slot::ALL {
            let selected = tab.path(slot).is_some();
            if !selected && slot.index() >= 2 {
                continue;
            }
            let row = rows;
            rows += 1;
            let letter = slot.letter();
            let id = letter.to_ascii_lowercase();
            let key = |column: u64| slot.index() as u64 * 10 + column;
            let button = |col, phrase, enabled| {
                p.button_when(Button::new(), self.tr(phrase), ButtonStyle::Default, enabled)
                    .grid_row(row)
                    .grid_column(col)
                    .padding(Thickness::xy(8., 3.))
            };
            cells.extend([
                keyed(key(0), self.compare_file_badge(slot, baseline, row, context)),
                keyed(
                    key(1),
                    button(1, P::Choose, true)
                        .automation_id(format!("tmr-compare-choose-{id}"))
                        .on_click(context.callback(move |()| Message::Choose(slot))),
                ),
                keyed(
                    key(2),
                    button(2, P::ViewSavedRun, selected && !self.history_load.loading)
                        .automation_id(match slot {
                            Slot::Baseline => "tmr-baseline-inspect".into(),
                            Slot::Compared => "tmr-current-inspect".into(),
                            _ => format!("tmr-compare-inspect-{id}"),
                        })
                        .on_click(context.callback(move |()| Message::InspectFile(slot))),
                ),
                keyed(
                    key(3),
                    button(3, P::LiveHistory, selected)
                        .automation_id(format!("tmr-compare-recording-{id}"))
                        .on_click(context.callback(move |()| Message::Recording(recording_viewer::Action::Compare(slot)))),
                ),
                keyed(
                    key(4),
                    button(4, P::ShareRun, selected)
                        .automation_id(format!("tmr-compare-share-{id}"))
                        .on_click(context.callback(move |()| Message::ShareCompareResult(slot))),
                ),
                keyed(
                    key(6),
                    p.button_when(Button::new(), "×", ButtonStyle::Subtle, selected)
                        .grid_row(row)
                        .grid_column(6)
                        .horizontal_alignment(HorizontalAlignment::Right)
                        .automation_id(format!("tmr-compare-clear-{id}"))
                        .automation_name(format!("{} · {letter}", self.tr(P::ClearFile)))
                        .on_click(context.callback(move |()| Message::ClearSlot(slot)))
                        .tooltip(self.tr(P::ClearFile)),
                ),
            ]);
            if slot != Slot::Baseline && selected {
                cells.push(keyed(
                    key(5),
                    button(5, P::MakeA, true)
                        .automation_id(format!("tmr-compare-promote-{id}"))
                        .automation_name(format!("{} · {letter}", self.tr(P::MakeA)))
                        .on_click(context.callback(move |()| Message::MakeBaseline(slot)))
                        .tooltip(self.tr(P::MakeBaseline)),
                ));
            }
        }
        let files = Grid::new()
            .column_spacing(p.appearance.item_spacing)
            .row_spacing(p.appearance.item_spacing)
            .columns([GridLength::Auto; 6].into_iter().chain([GridLength::STAR]))
            .rows(std::iter::repeat_n(GridLength::Auto, rows as usize))
            .keyed_children(cells);
        if rows > 4 {
            // Keep the chart visible while scrolling the file list at the minimum window height.
            ScrollViewer::new()
                .automation_id("tmr-compare-files")
                .max_height(3.5 * (32. * p.appearance.ui_size / 14. + p.appearance.item_spacing))
                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .content(files)
                .into()
        } else {
            files.into()
        }
    }
}
