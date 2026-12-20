//! Settings → Appearance. Edits take effect in this window immediately. Closing Settings flushes the last slider or picker position.

mod fonts;

use std::rc::Rc;

use self::fonts::Fonts;
use super::appearance_style::{Style, preview_backdrop};
use super::*;
use crate::chart::bars;
use crate::settings::{Appearance, AppearanceNumber, Skin, theme_file};

/// The order in the picker groups surfaces, type, run status, chart and progress. The settings file keeps its stable machine keys.
const COLOURS: &[(&str, P)] = &[
    ("window_background", P::ColourWindow),
    ("card_background", P::ColourCard),
    ("control_background", P::ColourControl),
    ("card_stroke", P::ColourBorder),
    ("stripe", P::ColourStripe),
    ("text_primary", P::ColourMainText),
    ("text_secondary", P::ColourMutedText),
    ("error", P::ColourError),
    ("critical", P::ColourCritical),
    ("warning", P::ColourWarning),
    ("success", P::ColourSuccess),
    ("neutral", P::ColourNeutral),
    ("on_status", P::ColourOnStatus),
    ("accent", P::ColourAccent),
    ("chart_seal", P::ColourSeal),
    ("chart_grid", P::ColourGrid),
    ("chart_transition", P::ColourTransition),
    ("chart_series_1", P::ColourChartCurrent),
    ("chart_series_2", P::ColourChartBaseline),
    ("chart_series_3", P::ChartReference1),
    ("chart_series_4", P::ChartReference2),
    ("chart_series_5", P::ChartReference3),
    ("chart_series_6", P::ChartReference4),
    ("chart_series_7", P::ChartReference5),
    ("chart_series_8", P::ChartReference6),
    ("progress_track", P::ColourTrack),
    ("progress_fill", P::ColourFill),
    ("progress_text", P::ColourPercentage),
];

#[derive(Clone, Copy)]
pub(crate) enum FontGroup {
    Interface,
    Mono,
}

impl FontGroup {
    fn name(self, appearance: &Appearance) -> &str {
        match self {
            Self::Interface => &appearance.ui_font,
            Self::Mono => &appearance.mono_font,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum BarOption {
    LabelsOutside,
    EdgeHighlight,
}

const BAR_CHOICES: [Option<bool>; 3] = [None, Some(true), Some(false)];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThemeFile {
    Load,
    Save,
}

impl ThemeFile {
    fn feedback(self, ok: bool) -> P {
        match (self, ok) {
            (Self::Load, true) => P::ThemeLoaded,
            (Self::Load, false) => P::ThemeLoadFailed,
            (Self::Save, true) => P::ThemeSaved,
            (Self::Save, false) => P::ThemeSaveFailed,
        }
    }
}

struct ThemeRequest {
    id: u64,
    task: ThemeFile,
    load_skin: Option<Skin>,
}

pub(crate) enum Edit {
    FontsLoaded(Result<Fonts, String>),
    Skin(Option<usize>),
    DisplayMode(Option<usize>),
    Vibrance(f64),
    ThemeFile(ThemeFile),
    ThemeChosen(u64, Result<Option<PathBuf>, String>),
    ThemeLoaded(u64, Result<(String, Box<Appearance>), String>),
    Font(FontGroup, Option<usize>),
    Number(AppearanceNumber, f64),
    BarOption(BarOption, Option<usize>),
    Section(usize, bool),
    Role(Option<usize>),
    Colour { dark: bool, key: &'static str, value: Option<Color> },
    Restore,
}

pub(super) struct Page {
    role: usize,
    loading_fonts: bool,
    fonts: Option<FontChoices>,
    expanded: [bool; 3],
    theme_generation: u64,
    pending_theme: Option<ThemeRequest>,
    theme_feedback: Option<(ThemeFile, Result<String, String>)>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            role: 0,
            loading_fonts: false,
            fonts: None,
            expanded: [true, false, false],
            theme_generation: 0,
            pending_theme: None,
            theme_feedback: None,
        }
    }
}

#[derive(Default)]
struct FontChoices {
    all: Vec<Rc<str>>,
    mono: Vec<Rc<str>>,
}

impl Page {
    pub(super) fn open(&mut self, context: &ComponentContext<Window>) {
        self.supersede_load();
        self.theme_feedback = None;
        if self.fonts.is_none() && !self.loading_fonts {
            self.loading_fonts = true;
            context.spawn_background(|_| Message::Appearance(Edit::FontsLoaded(Fonts::installed())));
        }
    }

    fn supersede_load(&mut self) {
        if let Some(request) = &mut self.pending_theme
            && request.task == ThemeFile::Load
        {
            request.load_skin = None;
        }
    }

    fn names(&self, group: FontGroup) -> &[Rc<str>] {
        let Some(fonts) = &self.fonts else { return &[] };
        match group {
            FontGroup::Interface => &fonts.all,
            FontGroup::Mono => &fonts.mono,
        }
    }
}

impl Window {
    pub(super) fn edit_appearance(&mut self, edit: Edit, context: &ComponentContext<Self>) {
        if let Edit::FontsLoaded(result) = edit {
            match result {
                Ok(fonts) => {
                    self.appearance_page.fonts = Some(FontChoices {
                        all: fonts.all.into_iter().map(Rc::from).collect(),
                        mono: fonts.mono.into_iter().map(Rc::from).collect(),
                    })
                }
                // Leave the inventory absent so opening Appearance again retries enumeration.
                Err(error) => self.model.errors.push(format!("Windows fonts: {error}")),
            }
            self.appearance_page.loading_fonts = false;
            return;
        }
        let editing = self.panel == Some(Panel::Settings) && self.settings_page == P::Appearance;
        match edit {
            Edit::ThemeChosen(generation, choice) => {
                let page = &mut self.appearance_page;
                let Some(request) = page.pending_theme.as_mut().filter(|request| request.id == generation) else { return };
                if request.task == ThemeFile::Load && (!editing || request.load_skin != Some(self.settings.skin)) {
                    page.pending_theme = None;
                    return;
                }
                let task = request.task;
                if task == ThemeFile::Save {
                    page.pending_theme = None;
                    let saved = choice.transpose().map(|result| result.map(|path| path.display().to_string()));
                    if !editing && let Some(Err(error)) = &saved {
                        self.model.errors.push(format!("{} · {error}", self.language.text(P::ThemeSaveFailed)));
                    }
                    page.theme_feedback = saved.map(|result| (task, result));
                } else if let Ok(Some(path)) = choice {
                    context.spawn_background(move |_| {
                        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                        let result =
                            theme_file::load(&path).map_err(|error| format!("{name} — {error}")).map(|loaded| (name, Box::new(loaded)));
                        Message::Appearance(Edit::ThemeLoaded(generation, result))
                    });
                } else {
                    page.pending_theme = None;
                    page.theme_feedback = choice.err().map(|error| (task, Err(error)));
                }
                return;
            }
            Edit::ThemeLoaded(generation, result) => {
                let page = &mut self.appearance_page;
                let Some(request) = page.pending_theme.take_if(|request| request.id == generation) else { return };
                if !editing || request.load_skin != Some(self.settings.skin) {
                    return;
                }
                page.theme_feedback = Some((
                    request.task,
                    result.map(|(name, loaded)| {
                        self.settings.replace_custom(*loaded);
                        self.settings_pending = true;
                        name
                    }),
                ));
                return;
            }
            _ if !editing => return,
            _ => {}
        }
        let appearance = self.settings.active_appearance();
        match edit {
            Edit::ThemeFile(task) => {
                if self.appearance_page.pending_theme.is_none() {
                    self.choose_theme(task, context);
                }
                return;
            }
            Edit::Skin(Some(index)) => {
                let Some(&skin) = Skin::ALL.get(index) else { return };
                if self.settings.skin == skin {
                    return;
                }
                self.settings.select_skin(skin);
            }
            Edit::DisplayMode(Some(index @ 0..=2)) => {
                let mode = Theme::at(index);
                if self.settings.theme != mode {
                    self.settings.theme = mode;
                    // Explicit choices apply to the editor and window together. Reactor reports the effective Windows mode.
                    self.dark = match mode {
                        Theme::Dark => true,
                        Theme::Light => false,
                        Theme::System => self.dark,
                    };
                    self.save_settings();
                }
                return;
            }
            Edit::Vibrance(value) => {
                if value.is_finite() {
                    let level = value.round().clamp(0., 100.) as u8;
                    if self.settings.vibrance != level {
                        self.settings.vibrance = level;
                        self.settings_pending = true;
                    }
                }
                return;
            }
            Edit::Font(group, Some(index)) => {
                let name = match index.checked_sub(1) {
                    None => "",
                    Some(i) => {
                        let Some(name) = self.appearance_page.names(group).get(i) else { return };
                        name.as_ref()
                    }
                };
                if group.name(appearance) == name {
                    return;
                }
                let appearance = self.settings.edit_custom();
                match group {
                    FontGroup::Interface => name.clone_into(&mut appearance.ui_font),
                    FontGroup::Mono => name.clone_into(&mut appearance.mono_font),
                }
            }
            Edit::Number(number, value) => {
                if !value.is_finite() || number.get(appearance) == value.round() {
                    return;
                }
                number.set(self.settings.edit_custom(), value.round());
            }
            Edit::BarOption(option, Some(index)) => {
                let Some(&choice) = BAR_CHOICES.get(index) else { return };
                let setting = match option {
                    BarOption::LabelsOutside => &mut self.settings.bar_labels_outside,
                    BarOption::EdgeHighlight => &mut self.settings.bar_edge_highlight,
                };
                if *setting != choice {
                    *setting = choice;
                    self.settings_pending = true;
                }
                return;
            }
            Edit::Section(section, expanded) => {
                if let Some(state) = self.appearance_page.expanded.get_mut(section) {
                    *state = expanded;
                }
                return;
            }
            Edit::Role(Some(index)) if index < COLOURS.len() => {
                self.appearance_page.role = index;
                return;
            }
            Edit::Colour { dark, key, value } => {
                // An old control can finish dispatching after the user switches roles or palettes.
                if self.dark != dark || COLOURS[self.appearance_page.role].0 != key {
                    return;
                }
                let palette = appearance.palettes.get(dark);
                if value.is_some() && palette.colour(key) == value || value.is_none() && !palette.is_overridden(key) {
                    return;
                }
                self.settings.edit_custom().palettes.set_colour(dark, key, value);
            }
            Edit::Restore => self.settings.reset_appearance(),
            _ => return,
        }
        // An edit made while a file is being read takes precedence over its eventual result.
        self.appearance_page.supersede_load();
        self.appearance_page.theme_feedback = None;
        self.settings_pending = true;
    }

    fn choose_theme(&mut self, task: ThemeFile, context: &ComponentContext<Self>) {
        let page = &mut self.appearance_page;
        page.theme_generation += 1;
        let id = page.theme_generation;
        page.pending_theme = Some(ThemeRequest { id, task, load_skin: (task == ThemeFile::Load).then_some(self.settings.skin) });
        page.theme_feedback = None;
        let complete = move |choice| Message::Appearance(Edit::ThemeChosen(id, choice));
        if task == ThemeFile::Save {
            let snapshot = self.settings.active_appearance().clone();
            dialogs::save(
                context,
                self.tr(P::SaveTheme),
                (self.tr(P::ThemeFiles), "json"),
                format!("tmr-{}.theme.json", if self.settings.skin == Skin::Custom { "custom-1" } else { self.settings.skin.id() }),
                move |path| theme_file::export(path, &snapshot),
                complete,
            );
            return;
        }
        let ask = Open {
            title: self.tr(P::LoadTheme),
            filters: vec![(self.tr(P::ThemeFiles), "*.json")],
            folder: tmr::home::dir().join(tmr::settings_file::FOLDER),
            multiple: false,
        };
        dialogs::open(context, ask, move |paths| complete(paths.map(|paths| paths.into_iter().next())));
    }

    fn skin_controls(&self, context: &ViewContext<Self>) -> View {
        let style = self.style();
        let skin_name = |skin: Skin| match skin {
            Skin::Custom => self.tr(P::CustomSkin1),
            Skin::Custom2 => self.tr(P::CustomSkin2),
            Skin::Custom3 => self.tr(P::CustomSkin3),
            Skin::Default => self.tr(P::TmrDefaultSkin),
            Skin::DefaultNarrow => self.tr(P::TmrDefaultNarrowSkin),
            _ => skin.name(),
        };
        let skin = ComboBox::new()
            .automation_id("tmr-appearance-skin")
            .automation_name(self.tr(P::Skin))
            .header(style.text().text(self.tr(P::Skin)))
            .items_source(Skin::ALL.iter().copied().map(skin_name))
            .selected_index(Skin::ALL.iter().position(|s| *s == self.settings.skin).expect("selectable skin"))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .on_selection_changed(context.callback(|index| Message::Appearance(Edit::Skin(index))))
            .tooltip(self.tr(P::SkinHint));
        let available = self.appearance_page.pending_theme.is_none();
        let load = style
            .button_when(Button::new(), self.tr(P::LoadTheme), ButtonStyle::Default, available)
            .automation_id("tmr-appearance-load")
            .on_click(context.callback(|()| Message::Appearance(Edit::ThemeFile(ThemeFile::Load))))
            .tooltip(self.tr(P::SkinHint));
        let save = style
            .button_when(Button::new(), self.tr(P::SaveTheme), ButtonStyle::Default, available)
            .automation_id("tmr-appearance-save")
            .on_click(context.callback(|()| Message::Appearance(Edit::ThemeFile(ThemeFile::Save))));
        let mode = ComboBox::new()
            .automation_id("tmr-appearance-display-mode")
            .automation_name(self.tr(P::DisplayMode))
            .header(style.text().text(self.tr(P::DisplayMode)))
            .items_source([P::AsWindows, P::Light, P::Dark].map(|phrase| self.tr(phrase)))
            .selected_index(self.settings.theme.index())
            .on_selection_changed(context.callback(|index| Message::Appearance(Edit::DisplayMode(index))));
        let appearance = style.appearance;
        let spacing = appearance.item_spacing;
        let wrap_files = self.appearance_editor_width() < 560. * appearance.ui_size / 14. + 3. * spacing;
        let grid = if wrap_files {
            Grid::new().columns([GridLength::STAR, GridLength::Auto]).rows([GridLength::Auto, GridLength::Auto])
        } else {
            Grid::new().columns([GridLength::STAR, GridLength::Auto, GridLength::Auto])
        };
        let files = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(spacing)
            .horizontal_alignment(HorizontalAlignment::Right)
            .vertical_alignment(VerticalAlignment::Bottom)
            .grid_row(i32::from(wrap_files))
            .grid_column(if wrap_files { 0 } else { 2 })
            .grid_column_span(if wrap_files { 2 } else { 1 })
            .children((load, save));
        let row = grid.column_spacing(spacing).row_spacing(spacing).children((
            style.native_surface(skin),
            style.native_surface(mode).grid_column(1),
            files,
        ));
        let level = self.settings.vibrance;
        let vibrance = Slider::new()
            .automation_id("tmr-appearance-vibrance")
            .automation_name(self.tr(P::Vibrance))
            .minimum(0.)
            .maximum(100.)
            .step_frequency(1.)
            .value(f64::from(level))
            .on_value_changed(context.callback(|value| Message::Appearance(Edit::Vibrance(value))))
            .tooltip(self.tr(P::VibranceHint));
        let vibrance = appearance_field(style, &format!("{} · {level}%", self.tr(P::Vibrance)), style.native_surface(vibrance));
        let mut parts = vec![keyed("choose", row), keyed("vibrance", vibrance)];
        if let Some((task, feedback)) = &self.appearance_page.theme_feedback {
            let phrase = task.feedback(feedback.is_ok());
            let (detail, colour) = match feedback {
                Ok(name) => (name, style.text_secondary),
                Err(error) => (error, style.error),
            };
            parts.push(keyed(
                "status",
                style
                    .text()
                    .automation_id("tmr-appearance-theme-status")
                    .text(format!("{} · {detail}", self.tr(phrase)))
                    .foreground(brush(colour))
                    .text_wrapping(TextWrapping::Wrap),
            ));
        }
        settings_section(style, self.tr(P::SkinAndDisplay), StackPanel::new().spacing(spacing).keyed_children(parts))
    }

    pub(super) fn appearance_settings(&self, context: &ViewContext<Self>) -> View {
        let style = self.style();
        let section = |index: usize, id, title, content: View| {
            Expander::new()
                .automation_id(id)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .is_expanded(self.appearance_page.expanded[index])
                .on_is_expanded_changed(context.callback(move |expanded| Message::Appearance(Edit::Section(index, expanded))))
                .header(
                    style
                        .text()
                        .text(self.tr(title))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .automation_heading_level(AutomationHeadingLevel::Level2),
                )
                .content(content)
        };
        let layout = StackPanel::new().spacing(style.appearance.item_spacing).children((
            self.appearance_slider(context, AppearanceNumber::OuterMargin, P::OuterMargin),
            self.appearance_slider(context, AppearanceNumber::GroupSpacing, P::SectionSpacing),
            self.appearance_slider(context, AppearanceNumber::ItemSpacing, P::ItemSpacing),
        ));
        let fonts = StackPanel::new().spacing(style.appearance.item_spacing).children((
            self.font_picker(context, FontGroup::Interface, P::InterfaceFont),
            self.appearance_slider(context, AppearanceNumber::UiSize, P::InterfaceSize),
            self.font_picker(context, FontGroup::Mono, P::MonoFont),
            self.appearance_slider(context, AppearanceNumber::MonoSize, P::ReportSize),
            self.appearance_slider(context, AppearanceNumber::TimerSize, P::TimerSize),
        ));
        let restore = style.button(
            Button::new().automation_id("tmr-appearance-restore").on_click(context.callback(|()| Message::Appearance(Edit::Restore))),
            self.tr(P::RestoreAppearance),
            ButtonStyle::Default,
        );
        let mut sections = vec![keyed("skin", self.skin_controls(context))];
        // The chart follows the colour picker while editing, or the skin picker while browsing presets.
        if !self.appearance_page.expanded[2] {
            sections.push(keyed("chart", self.chart_sample(context)));
        }
        sections.extend([
            keyed("spacing", section(0, "tmr-appearance-layout", P::AppearanceSpacing, layout.into())),
            keyed("fonts", section(1, "tmr-appearance-fonts", P::AppearanceFonts, fonts.into())),
            keyed("colours", section(2, "tmr-appearance-colours", P::AppearanceColours, self.colour_controls(context))),
            keyed("restore", restore.horizontal_alignment(HorizontalAlignment::Right)),
        ]);
        let controls = StackPanel::new().spacing(style.appearance.group_spacing).keyed_children(sections);
        Grid::new()
            .row_spacing(style.appearance.group_spacing)
            .rows([GridLength::Auto, GridLength::STAR])
            .children((
                self.appearance_sample(),
                ScrollViewer::new().grid_row(1).vertical_scroll_bar_visibility(ScrollBarVisibility::Auto).content(controls),
            ))
            .into()
    }

    fn appearance_editor_width(&self) -> f64 {
        let a = self.settings.active_appearance();
        self.width - 2. * a.outer_margin - 4. * a.group_spacing
    }

    fn appearance_slider(&self, context: &ViewContext<Self>, setting: AppearanceNumber, phrase: P) -> View {
        let style = self.style();
        let label = self.tr(phrase);
        let value = setting.get(style.appearance);
        let (minimum, maximum) = setting.bounds();
        let slider = Slider::new()
            .automation_id(setting.key())
            .automation_name(label)
            .minimum(minimum)
            .maximum(maximum)
            .step_frequency(1.)
            .value(value)
            .on_value_changed(context.callback(move |v| Message::Appearance(Edit::Number(setting, v))));
        appearance_field(style, &format!("{label} · {value}"), style.native_surface(slider))
    }

    fn font_picker(&self, context: &ViewContext<Self>, group: FontGroup, phrase: P) -> View {
        let style = self.style();
        let label = self.tr(phrase);
        let names = self.appearance_page.names(group);
        let selected = group.name(style.appearance);
        let mut items: Vec<Rc<str>> = Vec::with_capacity(names.len() + 2);
        items.push(Rc::from(self.tr(P::DefaultFont)));
        items.extend_from_slice(names);
        let index = if selected.is_empty() {
            0
        } else if let Some(i) = names.iter().position(|name| name.eq_ignore_ascii_case(selected)) {
            i + 1
        } else {
            // While the list loads, and if a hand-edited face disappeared, keep its saved name until the user deliberately replaces it.
            let name = if self.appearance_page.loading_fonts {
                selected.to_owned()
            } else {
                format!("{selected} · {}", self.tr(P::FontUnavailable))
            };
            items.push(Rc::from(name));
            items.len() - 1
        };
        let enabled = self.appearance_page.fonts.is_some();
        let picker = ComboBox::new()
            .automation_name(label)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .items_source(items)
            .selected_index(index)
            .is_enabled(enabled)
            .on_selection_changed(context.callback(move |index| Message::Appearance(Edit::Font(group, index))));
        appearance_field(style, label, style.native_surface(picker))
    }

    fn colour_controls(&self, context: &ViewContext<Self>) -> View {
        let style = self.style();
        let page = &self.appearance_page;
        let dark = self.dark;
        let (key, role) = COLOURS[page.role];
        let palette = style.appearance.palettes.get(dark);
        let roles = ComboBox::new()
            .header(style.text().text(self.tr(P::ColourRole)))
            .automation_name(self.tr(P::ColourRole))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .items_source(COLOURS.iter().map(|(_, role)| self.tr(*role)))
            .selected_index(page.role)
            .on_selection_changed(context.callback(|i| Message::Appearance(Edit::Role(i))));
        let picker = ColorPicker::new()
            .automation_name(self.tr(role))
            .is_alpha_enabled(true)
            .is_hex_input_visible(true)
            .color(palette.colour(key).expect("every picker role is a palette key"))
            .on_color_changed(context.callback(move |color| Message::Appearance(Edit::Colour { dark, key, value: Some(color) })));
        let reset = style.button_when(
            Button::new().on_click(context.callback(move |()| Message::Appearance(Edit::Colour { dark, key, value: None }))),
            self.tr(P::RestoreColour),
            ButtonStyle::Default,
            palette.is_overridden(key),
        );
        let spacing = style.appearance.item_spacing;
        let role = Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .column_spacing(spacing)
            .children((style.native_surface(roles), reset.grid_column(1).vertical_alignment(VerticalAlignment::Bottom)));
        // Leave the native picker its natural width and give the chart enough space for the scaled labels.
        let side_by_side = self.appearance_editor_width() >= 360. + 560. * style.appearance.ui_size / 14.;
        let mut editor = vec![keyed("picker", style.native_surface(picker))];
        if page.expanded[2] {
            let chart =
                Border::new().grid_column(i32::from(side_by_side)).grid_row(i32::from(!side_by_side)).content(self.chart_sample(context));
            editor.push(keyed("chart", chart));
        }
        let grid = if side_by_side {
            Grid::new().columns([GridLength::Auto, GridLength::STAR])
        } else {
            Grid::new().rows([GridLength::Auto, GridLength::Auto])
        };
        let editor = grid.column_spacing(spacing).row_spacing(spacing).keyed_children(editor);
        StackPanel::new().spacing(spacing).children((role, editor)).into()
    }

    fn chart_sample(&self, context: &ViewContext<Self>) -> View {
        let style = self.style();
        let rows = [
            (P::ThisRun, 72),
            (P::Baseline, 64),
            (P::ChartReference1, 84),
            (P::ChartReference2, 56),
            (P::ChartReference3, 80),
            (P::ChartReference4, 95),
            (P::ChartReference5, 61),
            (P::ChartReference6, 89),
        ]
        .into_iter()
        .enumerate()
        .map(|(series, (label, value))| bars::Bar {
            series,
            label: self.tr(label).to_owned(),
            value: Some(f64::from(value)),
            printed: value.to_string(),
            ..Default::default()
        })
        .collect::<Vec<_>>();
        let chart = bars::panel(self.tr(P::ChartPreview), "GiB/s", false, &rows, &[], style);
        let preview = Border::new()
            .automation_id("tmr-appearance-chart-preview")
            .background(brush(preview_backdrop(self.dark)))
            .content(Border::new().background(brush(style.window_background)).content(chart));
        let picker = |option: BarOption, id, phrase, preference, skin_default| {
            let label = self.tr(phrase);
            let on = self.tr(P::ToggleOn);
            let off = self.tr(P::NotifyOff);
            let follow = format!("{} ({})", self.tr(P::FollowSkin), if skin_default { on } else { off });
            let control = ComboBox::new()
                .automation_id(id)
                .automation_name(label)
                .header(style.text().text(label).text_wrapping(TextWrapping::Wrap))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .items_source([follow.as_str(), on, off])
                .selected_index(BAR_CHOICES.iter().position(|&choice| choice == preference).expect("all three bar choices"))
                .on_selection_changed(context.callback(move |index| Message::Appearance(Edit::BarOption(option, index))));
            style.native_surface(control)
        };
        let placement = picker(
            BarOption::LabelsOutside,
            "tmr-appearance-bar-labels-outside",
            P::BarLabelsOutside,
            self.settings.bar_labels_outside,
            style.appearance.bar_labels_outside,
        );
        let highlight = picker(
            BarOption::EdgeHighlight,
            "tmr-appearance-bar-edge-highlight",
            P::BarEdgeHighlight,
            self.settings.bar_edge_highlight,
            style.appearance.bar_edge_highlight,
        );
        let options = Grid::new()
            .columns([GridLength::STAR, GridLength::STAR])
            .column_spacing(style.appearance.group_spacing)
            .children((placement, highlight.grid_column(1)));
        StackPanel::new().spacing(style.appearance.item_spacing).children((options, preview)).into()
    }

    fn appearance_sample(&self) -> View {
        let style = self.style();
        let appearance = style.appearance;
        let clock = style.mono(TextBlock::new().text("00:12:48"), appearance.timer_size).foreground(brush(style.text_primary));
        let digits = style
            .mono(TextBlock::new().text("CPU    62.4 °C\nDIMM   48.0 °C"), appearance.mono_size)
            .foreground(brush(style.text_secondary));
        let metrics = Grid::new().column_spacing(appearance.group_spacing).columns([GridLength::STAR, GridLength::Auto]).children((
            StackPanel::new().children((style.text().text(self.tr(P::Runtime)).foreground(brush(style.text_primary)), clock)),
            digits.vertical_alignment(VerticalAlignment::Center).grid_column(1),
        ));
        let mut sample = vec![keyed("fonts", metrics)];
        if self.appearance_page.expanded[2] {
            let (key, role) = COLOURS[self.appearance_page.role];
            sample.push(keyed("colour", self.colour_sample(style, key, role)));
        }
        let card = Border::new()
            .border_thickness(1.)
            .border_brush(brush(style.card_stroke))
            .background(brush(style.card_background))
            .corner_radius(8.)
            .padding(appearance.item_spacing)
            .content(StackPanel::new().spacing(appearance.item_spacing).keyed_children(sample));
        Border::new()
            .background(brush(preview_backdrop(self.dark)))
            .content(Border::new().background(brush(style.window_background)).padding(appearance.outer_margin).content(card))
            .into()
    }

    /// One selected colour, at its real opacity, next to its use on the chosen palette. Only occupies a row while Colours is expanded.
    fn colour_sample(&self, style: Style<'_>, key: &str, role: P) -> View {
        let colour = style.colour(key).expect("every picker role is a palette key");
        let label = self.tr(role);
        let text = |label: &str, fg| style.text().text(label).foreground(brush(fg)).text_trimming(TextTrimming::CharacterEllipsis);
        let chip = |fg, bg, label| -> View {
            Border::new().background(brush(bg)).corner_radius(4.).padding(Thickness::xy(5., 1.)).content(text(label, fg)).into()
        };
        let example: View = match role {
            P::ColourTrack | P::ColourFill | P::ColourPercentage => {
                super::progress_bar(&Bar { fraction: 0.5, percent: 50, about: label }, false, 120., style, None)
            }
            P::ColourCritical => chip(style.on_status, colour, self.tr(P::Failed)),
            P::ColourSuccess => chip(style.on_status, colour, self.tr(P::Passed)),
            P::ColourNeutral | P::ColourOnStatus => chip(style.on_status, style.neutral, self.tr(P::Ready)),
            _ if key.starts_with("chart_") || matches!(role, P::ColourAccent | P::ColourBorder) => {
                Border::new().height(3.).background(brush(colour)).vertical_alignment(VerticalAlignment::Center).into()
            }
            P::ColourWindow | P::ColourCard | P::ColourControl | P::ColourStripe => chip(style.text_primary, colour, "Aa 123"),
            _ => text("Aa 123", colour).into(),
        };
        let swatch = Border::new()
            .width(18.)
            .height(18.)
            .corner_radius(3.)
            .border_thickness(1.)
            .border_brush(brush(style.text_secondary))
            .background(brush(colour))
            .vertical_alignment(VerticalAlignment::Center);
        Grid::new()
            .columns([GridLength::Auto, GridLength::Star(2.), GridLength::STAR])
            .column_spacing(6.)
            .children((
                swatch,
                text(label, style.text_primary).grid_column(1).vertical_alignment(VerticalAlignment::Center),
                Border::new().grid_column(2).content(example),
            ))
            .into()
    }
}

/// Give adjustable values and font families a common control column, keeping the full label readable at larger font sizes.
fn appearance_field(style: Style<'_>, label: &str, control: impl Into<View>) -> View {
    Grid::new()
        .columns([GridLength::Star(2.), GridLength::Star(3.)])
        .column_spacing(style.appearance.item_spacing)
        .children((
            style.text().text(label).text_wrapping(TextWrapping::Wrap).vertical_alignment(VerticalAlignment::Center),
            Border::new().grid_column(1).content(control),
        ))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_editor_lists_every_palette_role_once() {
        let mut offered: Vec<_> = COLOURS.iter().map(|(key, _)| *key).collect();
        let mut supported: Vec<_> = crate::palette::KEYS.iter().map(|(key, _)| *key).collect();
        offered.sort_unstable();
        supported.sort_unstable();
        assert_eq!(offered, supported);
    }
}
