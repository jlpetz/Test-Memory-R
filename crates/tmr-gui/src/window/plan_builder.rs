//! A saved plan runs by name. Each window keeps its applied unsaved plan separately from the editable draft.
use std::path::Path;

use tmr::manifest::{Allocation, Block, Chart, Manifest, PlanDefinition, Report as PlanReport, Sweep};

use super::*;

const VIEWS: [(&str, &str); 7] = [
    ("latency-by-size", "Latency by size"),
    ("bandwidth-by-size", "Bandwidth by size"),
    ("latency-by-tier", "Latency by tier"),
    ("bandwidth-by-tier", "Bandwidth by tier"),
    ("latency-by-step", "Latency by step"),
    ("bandwidth-by-step", "Bandwidth by step"),
    ("turnaround", "Turnaround"),
];
const METHODS: [&str; 7] =
    ["dependent-read-latency", "sequential-read", "random-read", "sequential-write", "random-write", "sequential-copy", "random-copy"];

pub(super) struct Builder {
    pub open: bool,
    draft: Manifest,
    selection: Option<String>,
    dirty: bool,
    revision: u64,
    replacing: Option<Replacement>,
    source: Option<PathBuf>,
    editing_run_draft: bool,
    applied: Option<Arc<Manifest>>,
    notice: String,
    invalid: std::collections::HashMap<(Option<String>, Field), String>,
}
impl Default for Builder {
    fn default() -> Self {
        Self {
            open: false,
            draft: Manifest::new("Memory experiment".into()),
            selection: None,
            dirty: false,
            revision: 0,
            replacing: None,
            source: None,
            editing_run_draft: false,
            applied: None,
            notice: String::new(),
            invalid: Default::default(),
        }
    }
}

enum Replacement {
    Picker,
    RunPlan(Option<PathBuf>),
}

#[derive(Clone, Copy, Hash, Eq, PartialEq)]
pub(crate) enum Field {
    Name,
    Label,
    Min,
    Max,
    Passes,
    Cycles,
    Density,
    Seconds,
    Repeats,
    Threads,
    RunSettings,
    SweepSettings,
}
pub(crate) enum Edit {
    Open,
    Close,
    Preset(&'static str),
    Sweep,
    Pick(bool),
    Replace,
    CancelReplace,
    Chosen(bool, Result<Vec<PathBuf>, String>),
    Save,
    Extract,
    Extracted(Result<Option<PathBuf>, String>),
    SaveAs,
    SavedAs(u64, Result<Option<PathBuf>, String>),
    Use,
    Allocation(Allocation),
    Select(String),
    Move(isize),
    Remove,
    Duplicate,
    Text(Field, String),
    Metric(&'static str),
    Chart(&'static str, Option<usize>),
    AutomaticCharts,
}

impl Builder {
    fn load(&mut self, source: Option<&Path>, recipe: Manifest) {
        self.selection = recipe.blocks.first().map(|b| b.id.clone());
        self.draft = recipe;
        self.editing_run_draft = source.is_none();
        self.source = source.map(Path::to_owned);
        self.dirty = false;
        self.invalid.clear();
        self.replacing = None;
        self.notice.clear();
        self.revision += 1;
    }

    fn open_for_run(&mut self, active: Option<(Option<&Path>, &Manifest)>) {
        self.open = true;
        self.replacing = None;
        let Some((path, recipe)) = active else { return };
        if self.editing_run_draft && path.is_none() {
            return;
        }
        if self.dirty {
            if path.is_none() || self.source.as_deref() != path {
                self.replacing = Some(Replacement::RunPlan(path.map(Path::to_owned)));
            }
        } else {
            let selection = self.selection.clone().filter(|_| self.source.as_deref() == path);
            self.load(path, recipe.clone());
            if let Some(id) = selection.filter(|id| self.draft.blocks.iter().any(|b| &b.id == id)) {
                self.selection = Some(id);
            }
        }
    }

    fn field_key(&self, field: Field) -> (Option<String>, Field) {
        (if matches!(field, Field::Name | Field::Cycles | Field::RunSettings) { None } else { self.selection.clone() }, field)
    }
    fn validate(&self) -> Result<(), String> {
        if !self.invalid.is_empty() {
            return Err("Finish editing the highlighted input before saving or using this plan.".into());
        }
        self.draft.validate()
    }
    fn use_for_run(&mut self) -> Result<Option<PathBuf>, String> {
        self.validate()?;
        if !self.dirty
            && let Some(source) = self.source.clone()
        {
            self.forget_run_draft();
            return Ok(Some(source));
        }
        self.applied = Some(Arc::new(self.draft.clone()));
        self.editing_run_draft = true;
        Ok(None)
    }

    pub(super) fn applied_draft(&self) -> Option<Arc<Manifest>> {
        self.applied.clone()
    }

    pub(super) fn forget_run_draft(&mut self) {
        self.applied = None;
        self.editing_run_draft = false;
    }
    fn selected(&self) -> Option<usize> {
        self.draft.blocks.iter().position(|b| Some(&b.id) == self.selection.as_ref())
    }

    fn saved_as(&mut self, revision: u64, path: PathBuf) {
        self.notice = format!("Saved {}", path.display());
        if self.revision == revision {
            self.source = Some(path);
            self.dirty = false;
        }
    }

    fn apply(&mut self, edit: Edit) -> Result<(), String> {
        let pos = self.selected();
        let selected = || pos.ok_or_else(|| "Select a block first".to_string());
        match edit {
            Edit::Preset(name) => self.selection = Some(self.draft.add_preset(name)?),
            Edit::Sweep => self.selection = Some(self.draft.add_plan("Working-set sweep".into(), PlanDefinition::Sweep(Sweep::default()))),
            Edit::Allocation(mode) if self.draft.run.allocation == mode => return Ok(()),
            Edit::Allocation(mode) => self.draft.run.allocation = mode,
            Edit::Select(id) => {
                self.selection = Some(id);
                return Ok(());
            }
            Edit::Move(delta) => {
                let i = selected()?;
                if let Some(j) = i.checked_add_signed(delta).filter(|j| *j < self.draft.blocks.len()) {
                    self.draft.blocks.swap(i, j);
                }
            }
            Edit::Duplicate => {
                let i = selected()?;
                let block = self.draft.blocks[i].clone();
                let existing = self.draft.plans[&block.plan].clone();
                let id = self.draft.add_plan(format!("{} (copy)", block.label), existing);
                let mut new = self.draft.blocks.pop().expect("add_plan appends a block");
                new.passes = block.passes;
                self.draft.blocks.insert(i + 1, new);
                self.selection = Some(id);
            }
            Edit::Remove => {
                let i = selected()?;
                let removed = self.draft.blocks.remove(i);
                self.invalid.retain(|(block, _), _| block.as_ref() != Some(&removed.id));
                if !self.draft.blocks.iter().any(|b| b.plan == removed.plan) {
                    self.draft.plans.remove(&removed.plan);
                }
                if let Some(report) = &mut self.draft.report {
                    for chart in &mut report.charts {
                        chart.blocks.retain(|id| id != &removed.id);
                    }
                    report.charts.retain(|c| !c.blocks.is_empty());
                }
                self.selection = self.draft.blocks.get(i).or_else(|| self.draft.blocks.last()).map(|b| b.id.clone());
            }
            Edit::AutomaticCharts if self.draft.report.is_none() => return Ok(()),
            Edit::AutomaticCharts => self.draft.report = None,
            Edit::Chart(view, index) => {
                let id = self.draft.blocks[selected()?].id.clone();
                let report = self.draft.report.get_or_insert_with(PlanReport::default);
                if let Some(i) = index {
                    let chart = report.charts.get_mut(i).filter(|c| c.view == view).ok_or("This chart has changed")?;
                    if chart.blocks.contains(&id) {
                        chart.blocks.retain(|b| b != &id);
                    } else {
                        chart.blocks.push(id);
                    }
                    if chart.blocks.is_empty() {
                        report.charts.remove(i);
                    }
                } else {
                    report.charts.push(Chart { view: view.into(), blocks: vec![id] });
                }
            }
            Edit::Metric(metric) => {
                let s = self.sweep_mut(selected()?)?;
                if s.metrics.iter().any(|m| m == metric) {
                    s.metrics.retain(|m| m != metric);
                } else {
                    s.metrics.push(metric.into());
                }
            }
            Edit::Text(field, text) => {
                let key = self.field_key(field);
                let parsed = (|| {
                    let num = || text.parse::<u32>().map_err(|_| "Enter a whole number".to_string());
                    match field {
                        Field::RunSettings => self.draft.run.settings = settings(&text)?,
                        Field::Name => self.draft.name = text.clone(),
                        Field::Cycles => self.draft.run.cycles = num()?,
                        Field::Label => self.draft.blocks[selected()?].label = text.clone(),
                        Field::Passes => self.draft.blocks[selected()?].passes = num()?,
                        other => {
                            let s = self.sweep_mut(selected()?)?;
                            match other {
                                Field::Min => s.min_per_worker = text.clone(),
                                Field::Max => s.max_per_worker = text.clone(),
                                Field::Density => s.points_per_doubling = num()?,
                                Field::SweepSettings => s.resources = settings(&text)?,
                                Field::Seconds => s.sample_seconds = num()?,
                                Field::Repeats => s.repeats = num()?,
                                Field::Threads => s.measuring_threads = num()?,
                                _ => unreachable!(),
                            }
                        }
                    }
                    Ok(())
                })();
                if let Err(e) = parsed {
                    self.invalid.insert(key, text);
                    self.dirty = true;
                    self.revision += 1;
                    return Err(e);
                }
                self.invalid.remove(&key);
            }
            _ => return Ok(()),
        }
        self.dirty = true;
        self.revision += 1;
        self.notice.clear();
        Ok(())
    }
    fn sweep_mut(&mut self, i: usize) -> Result<&mut Sweep, String> {
        let key = &self.draft.blocks[i].plan;
        match self.draft.plans.get_mut(key) {
            Some(PlanDefinition::Sweep(s)) => Ok(s),
            _ => Err("Selected block is not a sweep".into()),
        }
    }
}

fn settings(text: &str) -> Result<std::collections::BTreeMap<String, String>, String> {
    text.split_whitespace()
        .map(|item| {
            let (key, value) =
                item.split_once('=').filter(|(k, v)| !k.is_empty() && !v.is_empty()).ok_or("Use key=value for each setting")?;
            Ok((key.to_string(), value.to_string()))
        })
        .collect()
}
fn settings_text(settings: &std::collections::BTreeMap<String, String>) -> String {
    settings.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(" ")
}

impl Window {
    pub(super) fn edit_plan(&mut self, edit: Edit, context: &ComponentContext<Self>) {
        if !self.can_edit() {
            return;
        }
        let saving_active = self.cpu_setup.active_manifest().and_then(|(path, _)| path).is_some_and(|active| match &edit {
            Edit::Save => self.plan_builder.source.as_deref() == Some(active),
            Edit::SavedAs(_, Ok(Some(path))) => active == path.as_path(),
            _ => false,
        });
        if matches!(edit, Edit::Use) {
            match self.plan_builder.use_for_run() {
                Ok(path) => {
                    self.plan_builder.open = false;
                    self.next_plan_selected = true;
                    self.model.select_plan_file(path.as_deref());
                    self.plan_builder.replacing = None;
                    self.refresh_cpus(context, true);
                }
                Err(error) => self.plan_builder.notice = error,
            }
            return;
        }
        let builder = &mut self.plan_builder;
        let result = match edit {
            Edit::Open => {
                if !self.cpu_setup.config_pending() {
                    builder.open_for_run(self.cpu_setup.active_manifest());
                }
                return;
            }
            Edit::Close => {
                builder.open = false;
                builder.replacing = None;
                return;
            }
            Edit::Pick(true) if builder.dirty => {
                builder.replacing = Some(Replacement::Picker);
                return;
            }
            Edit::CancelReplace => {
                builder.replacing = None;
                return;
            }
            Edit::Replace if matches!(builder.replacing, Some(Replacement::RunPlan(_))) => {
                if let Some(Replacement::RunPlan(target)) = builder.replacing.take()
                    && let Some((path, recipe)) = self.cpu_setup.active_manifest()
                    && path == target.as_deref()
                {
                    builder.load(path, recipe.clone());
                }
                return;
            }
            Edit::Pick(_) | Edit::Replace => {
                let import = !matches!(edit, Edit::Pick(false));
                builder.replacing = None;
                let ask = Open {
                    title: if import { self.language.text(P::OpenTmrPlanTitle) } else { "Add a TMR or TM5 config" },
                    filters: if import {
                        vec![(self.language.text(P::TmrPlansFilter), "*.tmrplan.json")]
                    } else {
                        vec![
                            (self.language.text(P::AllSupportedFiles), "*.json;*.cfg"),
                            (self.language.text(P::TmrConfigsFilter), "*.json"),
                            (self.language.text(P::Tm5ConfigsFilter), "*.cfg"),
                        ]
                    },
                    folder: tmr::home::configs(),
                    multiple: false,
                };
                dialogs::open(context, ask, move |paths| Message::PlanBuilder(Edit::Chosen(import, paths)));
                return;
            }
            Edit::Chosen(import, paths) => paths.and_then(|paths| {
                let Some(path) = paths.first() else { return Ok(()) };
                if import {
                    let recipe = Manifest::open(path)?;
                    builder.load(Some(path), recipe);
                } else {
                    builder.selection = Some(builder.draft.add_config(path)?);
                    builder.dirty = true;
                    builder.revision += 1;
                    builder.notice.clear();
                }
                Ok(())
            }),
            Edit::Extract => match builder.selected().and_then(|i| builder.draft.plans.get(&builder.draft.blocks[i].plan)) {
                Some(PlanDefinition::Config { config }) => {
                    let config = config.clone();
                    dialogs::save(
                        context,
                        "Extract embedded TMR config",
                        (self.language.text(P::TmrConfigsFilter), "json"),
                        "embedded.json".into(),
                        move |path| {
                            let mut bytes = serde_json::to_vec_pretty(&config).map_err(|e| e.to_string())?;
                            bytes.push(b'\n');
                            tmr::atomic_file::write_export_atomically(path, &bytes)
                        },
                        |path| Message::PlanBuilder(Edit::Extracted(path)),
                    );
                    return;
                }
                _ => Err("Select an embedded TMR or TM5 config to extract".into()),
            },
            Edit::Extracted(path) => path.map(|p| {
                if let Some(p) = p {
                    builder.notice = format!("Extracted {}", p.display());
                }
            }),
            Edit::Save if let Some(path) = builder.source.as_ref() => builder.validate().and_then(|()| {
                builder.draft.save(path)?;
                builder.dirty = false;
                builder.notice = format!("Saved {}", path.display());
                Ok(())
            }),
            Edit::SaveAs | Edit::Save => match builder.validate() {
                Err(e) => Err(e),
                Ok(()) => {
                    let recipe = builder.draft.clone();
                    let revision = builder.revision;
                    let name = builder
                        .source
                        .as_deref()
                        .and_then(|p| p.file_name())
                        .and_then(|name| name.to_str())
                        .unwrap_or("experiment.tmrplan.json");
                    dialogs::save(
                        context,
                        self.language.text(P::SaveTmrPlanTitle),
                        (self.language.text(P::TmrPlansFilter), "tmrplan.json"),
                        name.into(),
                        move |path| recipe.save(path),
                        move |path| Message::PlanBuilder(Edit::SavedAs(revision, path)),
                    );
                    return;
                }
            },
            Edit::SavedAs(revision, path) => path.map(|path| {
                if let Some(path) = path {
                    builder.saved_as(revision, path);
                }
            }),
            other => builder.apply(other),
        };
        if let Err(e) = result {
            self.plan_builder.notice = e;
        } else if saving_active {
            self.next_plan_selected = true;
            self.refresh_cpus(context, true);
        }
    }

    pub(super) fn plan_editor(&self, row: i32, context: &ViewContext<Self>) -> View {
        let b = &self.plan_builder;
        let p = self.style();
        let width = self.width - 2. * p.appearance.outer_margin;
        let scale = p.appearance.ui_size / 14.;
        let spacing = p.appearance.item_spacing;
        let opening = action(p, context, "Open…", ButtonStyle::Default, || Edit::Pick(true)).tooltip("Open a saved experiment plan.");
        let mut files = vec![card_title("Plan builder".into(), p).vertical_alignment(VerticalAlignment::Center).into(), opening];
        let save = if b.source.is_some() { "Save" } else { "Save…" };
        files.push(action(p, context, save, ButtonStyle::Default, || Edit::Save).into());
        if b.source.is_some() {
            files.push(action(p, context, "Save as…", ButtonStyle::Default, || Edit::SaveAs).into());
        }
        let source = b.source.as_deref().and_then(|p| p.file_name()).and_then(|name| name.to_str()).unwrap_or("New plan");
        let filename = p
            .text()
            .text(if b.dirty { format!("{source} *") } else { source.into() })
            .foreground(brush(p.text_secondary))
            .text_trimming(TextTrimming::CharacterEllipsis)
            .grid_column(1)
            .vertical_alignment(VerticalAlignment::Center);
        let filename = if let Some(path) = &b.source { filename.tooltip(path.display().to_string()) } else { filename.into() };
        let use_plan = action(p, context, "Use in Run setup", ButtonStyle::Accent, || Edit::Use)
            .tooltip(if b.source.is_some() && !b.dirty { "Select the saved file for Start." } else { "Apply this draft to Run setup." });
        let back = action(p, context, "Back", ButtonStyle::Default, || Edit::Close).tooltip("Return to Run setup and keep this draft.");
        let files = line(p, files);
        let run_actions = line(p, (use_plan, back));
        let narrow = width < (if b.source.is_some() { 540. } else { 460. }) * scale + 6. * spacing;
        let toolbar = if narrow {
            Grid::new()
                .columns([GridLength::Auto, GridLength::STAR])
                .rows([GridLength::Auto, GridLength::Auto])
                .row_spacing(spacing)
                .column_spacing(spacing)
                .children((files, filename, run_actions.grid_row(1).grid_column_span(2).horizontal_alignment(HorizontalAlignment::Right)))
        } else {
            Grid::new().columns([GridLength::Auto, GridLength::STAR, GridLength::Auto]).column_spacing(spacing).children((
                files,
                filename,
                run_actions.grid_column(2),
            ))
        };
        let mut head = vec![keyed("toolbar", toolbar)];
        if let Some(replacement) = &b.replacing {
            let (prompt, confirm) = match replacement {
                Replacement::Picker => ("Replace unsaved changes?".to_owned(), "Replace and open…"),
                Replacement::RunPlan(Some(path)) => (
                    format!("Replace unsaved changes with {}?", path.file_name().unwrap_or_default().to_string_lossy()),
                    "Use selected plan",
                ),
                Replacement::RunPlan(None) => ("Replace unsaved changes with the plan selected for this run?".into(), "Use selected plan"),
            };
            let replace = line(
                p,
                (
                    action(p, context, confirm, ButtonStyle::Default, || Edit::Replace),
                    action(p, context, "Keep editing", ButtonStyle::Default, || Edit::CancelReplace),
                ),
            );
            head.push(keyed(
                "replace",
                StackPanel::new()
                    .spacing(spacing)
                    .orientation(if narrow { Orientation::Vertical } else { Orientation::Horizontal })
                    .children((
                        p.text().text(prompt).text_wrapping(TextWrapping::Wrap).vertical_alignment(VerticalAlignment::Center),
                        replace,
                    )),
            ));
        }
        if !b.notice.is_empty() {
            head.push(keyed("notice", p.text().text(&b.notice).text_wrapping(TextWrapping::Wrap)));
        }
        let details = card(0, p, card_title("Plan details".into(), p), b.plan_details(p, context));
        // Leave room for the scroll bar, card outline and the skin's padding when arranging the block editor.
        let card_width = width - 18. - 2. * p.appearance.group_spacing;
        let blocks = card(0, p, card_title("Plan blocks".into(), p), b.plan_blocks(p, context, card_width));
        let report = card(0, p, card_title("Report charts".into(), p), b.report_charts(p, context, card_width));
        let body = ScrollViewer::new()
            .grid_row(1)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(StackPanel::new().spacing(p.appearance.group_spacing).children((details, blocks, report)));
        Grid::new()
            .grid_row(row)
            .rows([GridLength::Auto, GridLength::STAR])
            .row_spacing(p.appearance.group_spacing)
            .children((StackPanel::new().spacing(p.appearance.item_spacing).keyed_children(head), body))
            .into()
    }
}

fn line(p: Style<'_>, items: impl IntoViews) -> StackPanel {
    StackPanel::new().orientation(Orientation::Horizontal).spacing(p.appearance.item_spacing).children(items)
}

fn action(p: Style<'_>, context: &ViewContext<Window>, label: &str, style: ButtonStyle, edit: impl Fn() -> Edit + 'static) -> Button {
    p.button(Button::new(), label, style).on_click(context.callback(move |()| Message::PlanBuilder(edit())))
}

fn choice_style(selected: bool) -> ButtonStyle {
    if selected { ButtonStyle::Accent } else { ButtonStyle::Default }
}

impl Builder {
    fn field(&self, p: Style<'_>, context: &ViewContext<Window>, label: &str, value: String, id: Field, width: f64) -> View {
        let invalid = self.invalid.get(&self.field_key(id));
        let mut title = p.text().text(label).text_wrapping(TextWrapping::Wrap);
        let mut input = p
            .field(TextBox::new())
            .width(width)
            .text(invalid.cloned().unwrap_or(value))
            .automation_name(label)
            .on_text_changed(context.callback(move |t: std::rc::Rc<str>| Message::PlanBuilder(Edit::Text(id, t.to_string()))));
        match id {
            Field::RunSettings => {
                title = title.automation_id("tmr-plan-overrides-label");
                input = input.automation_id("tmr-plan-overrides").placeholder_text("e.g. memory=2GiB-target cpus=4");
            }
            Field::SweepSettings => input = input.placeholder_text("e.g. memory=1GiB-target cpus=1"),
            _ => {}
        }
        if invalid.is_some() {
            title = title.foreground(brush(p.error));
        }
        StackPanel::new()
            .width(width)
            .horizontal_alignment(HorizontalAlignment::Left)
            .vertical_alignment(VerticalAlignment::Bottom)
            .children((title, p.native_surface(input)))
            .into()
    }

    fn plan_details(&self, p: Style<'_>, context: &ViewContext<Window>) -> StackPanel {
        let run = &self.draft.run;
        let allocation = run.allocation;
        let picker = ComboBox::new()
            .automation_name("Memory allocation")
            .items_source(["Once per run", "Each block pass"])
            .selected_index(usize::from(run.allocation == Allocation::PerPlan))
            .on_selection_changed(context.callback(move |index| {
                Message::PlanBuilder(Edit::Allocation(match index {
                    Some(0) => Allocation::Once,
                    Some(1) => Allocation::PerPlan,
                    _ => allocation,
                }))
            }));
        let allocation = StackPanel::new()
            .vertical_alignment(VerticalAlignment::Bottom)
            .children((p.text().text("Memory allocation"), p.native_surface(picker)));
        StackPanel::new().spacing(p.appearance.item_spacing).children((
            line(
                p,
                (
                    self.field(p, context, "Plan name", self.draft.name.clone(), Field::Name, 220.),
                    self.field(p, context, "Cycles", run.cycles.to_string(), Field::Cycles, 64.),
                    allocation,
                ),
            ),
            self.field(p, context, "Run overrides", settings_text(&run.settings), Field::RunSettings, 460.),
        ))
    }

    fn plan_blocks(&self, p: Style<'_>, context: &ViewContext<Window>, width: f64) -> StackPanel {
        let add = context.callback(|key: Key| {
            Message::PlanBuilder(
                tmr::frontend::plan_names()
                    .enumerate()
                    .find(|(i, _)| key == Key::from(*i as u64))
                    .map_or(Edit::Open, |(_, name)| Edit::Preset(name)),
            )
        });
        let commands = line(
            p,
            (
                p.button(Button::new(), "Add preset ▾", ButtonStyle::Default)
                    .menu(Menu::new(tmr::frontend::plan_names().enumerate().map(|(i, name)| MenuItem::item(i as u64, name)), add)),
                action(p, context, "Add config…", ButtonStyle::Default, || Edit::Pick(false)),
                action(p, context, "Add size sweep", ButtonStyle::Default, || Edit::Sweep),
            ),
        );
        let blocks = self.draft.blocks.iter().enumerate().map(|(i, Block { id, label, passes, .. })| {
            let selected = self.selection.as_ref() == Some(id);
            let block_id = id.clone();
            let button = action(p, context, &format!("{}  {label}  ·  ×{passes}", i + 1), choice_style(selected), move || {
                Edit::Select(block_id.clone())
            })
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .automation_help_text(if selected { "Selected block." } else { "Select this block to edit it." })
            .horizontal_content_alignment(HorizontalAlignment::Left);
            keyed(id.as_str(), button)
        });
        let order = StackPanel::new().spacing(p.appearance.item_spacing / 2.).keyed_children(blocks);
        let card = StackPanel::new().spacing(p.appearance.item_spacing);
        let Some(i) = self.selected() else { return card.children((commands,)) };
        let contents: View = if width < 920. * (p.appearance.ui_size / 14.).max(1.) {
            StackPanel::new().spacing(p.appearance.group_spacing).children((order, self.block_editor(p, context, i, width))).into()
        } else {
            let editor = self.block_editor(p, context, i, width - 220. - p.appearance.group_spacing);
            Grid::new()
                .columns([GridLength::Pixel(220.), GridLength::STAR])
                .column_spacing(p.appearance.group_spacing)
                .children((order, editor.grid_column(1)))
                .into()
        };
        card.children((commands, contents))
    }

    fn block_editor(&self, p: Style<'_>, context: &ViewContext<Window>, i: usize, width: f64) -> StackPanel {
        let block = &self.draft.blocks[i];
        let up = action(p, context, "↑", ButtonStyle::Default, || Edit::Move(-1))
            .automation_name("Move block up")
            .is_enabled(i > 0)
            .tooltip("Move block up");
        let down = action(p, context, "↓", ButtonStyle::Default, || Edit::Move(1))
            .automation_name("Move block down")
            .is_enabled(i + 1 < self.draft.blocks.len())
            .tooltip("Move block down");
        let actions = line(
            p,
            (
                up,
                down,
                action(p, context, "Duplicate", ButtonStyle::Default, || Edit::Duplicate),
                action(p, context, "Remove", ButtonStyle::Default, || Edit::Remove),
            ),
        )
        .vertical_alignment(VerticalAlignment::Bottom);
        let fields = line(
            p,
            (
                self.field(p, context, "Block label", block.label.clone(), Field::Label, 180.),
                self.field(p, context, "Passes", block.passes.to_string(), Field::Passes, 58.),
            ),
        );
        let needed = 238. + 260. * p.appearance.ui_size / 14. + 5. * p.appearance.item_spacing;
        let mut controls = vec![
            StackPanel::new()
                .spacing(p.appearance.item_spacing)
                .orientation(if width < needed { Orientation::Vertical } else { Orientation::Horizontal })
                .children((fields, actions))
                .into(),
        ];
        match &self.draft.plans[&block.plan] {
            PlanDefinition::Config { .. } => {
                controls.push(action(p, context, "Extract embedded config…", ButtonStyle::Default, || Edit::Extract).into());
            }
            PlanDefinition::Sweep(sweep) => {
                controls.push(self.field(p, context, "Sweep overrides", settings_text(&sweep.resources), Field::SweepSettings, 460.));
                controls.push(
                    line(
                        p,
                        (
                            self.field(p, context, "Minimum / worker", sweep.min_per_worker.clone(), Field::Min, 114.),
                            self.field(p, context, "Maximum / worker", sweep.max_per_worker.clone(), Field::Max, 114.),
                            self.field(p, context, "Points / doubling", sweep.points_per_doubling.to_string(), Field::Density, 108.),
                        ),
                    )
                    .into(),
                );
                controls.push(
                    line(
                        p,
                        (
                            self.field(p, context, "Seconds / point", sweep.sample_seconds.to_string(), Field::Seconds, 110.),
                            self.field(p, context, "Repeats", sweep.repeats.to_string(), Field::Repeats, 64.),
                            self.field(p, context, "Latency workers", sweep.measuring_threads.to_string(), Field::Threads, 110.),
                        ),
                    )
                    .into(),
                );
                controls.push(p.text().text("Measurements").into());
                let metrics = METHODS.map(|metric| {
                    let selected = sweep.metrics.iter().any(|m| m == metric);
                    action(p, context, metric, choice_style(selected), move || Edit::Metric(metric))
                        .automation_help_text(if selected { "Selected for this sweep." } else { "Include this measurement in the sweep." })
                        .into()
                });
                controls.push(wrapping_choices(p, Vec::from(metrics), 158.).into());
            }
        }
        StackPanel::new().spacing(p.appearance.item_spacing).children(controls)
    }

    fn report_charts(&self, p: Style<'_>, context: &ViewContext<Window>, width: f64) -> StackPanel {
        let automatic = self.draft.report.is_none();
        let all = action(p, context, "All charts", choice_style(automatic), || Edit::AutomaticCharts)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .vertical_alignment(VerticalAlignment::Stretch)
            .automation_id("tmr-plan-all-charts")
            .automation_help_text(if automatic {
                "Selected. Show every chart the plan measures."
            } else {
                "Show every chart the plan measures."
            })
            .tooltip("Use all measured charts from all blocks. This clears individual chart selections.");
        let mut choices = vec![all];
        let hint = if let Some(i) = self.selected() {
            let block = &self.draft.blocks[i];
            for (view, name) in VIEWS {
                let panels: Vec<_> =
                    self.draft.report.iter().flat_map(|r| r.charts.iter().enumerate()).filter(|(_, c)| c.view == view).collect();
                let chart_choice = |label: &str, index, selected| {
                    action(p, context, label, choice_style(selected), move || Edit::Chart(view, index))
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .vertical_alignment(VerticalAlignment::Stretch)
                        .automation_help_text(if selected { "Selected for this block." } else { "Add this block to the chart." })
                        .into()
                };
                if panels.is_empty() {
                    choices.push(chart_choice(name, None, false));
                }
                for (position, &(index, chart)) in panels.iter().enumerate() {
                    let label = if panels.len() > 1 { format!("{name} ({})", position + 1) } else { name.into() };
                    let selected = chart.blocks.contains(&block.id);
                    choices.push(chart_choice(&label, Some(index), selected));
                }
            }
            format!("All charts uses every block. Choose individual charts for block {} · {}.", i + 1, block.label)
        } else {
            "All charts uses every block. Add a block to select individual charts.".into()
        };
        StackPanel::new().spacing(p.appearance.item_spacing).children((
            p.text().text(hint).foreground(brush(p.text_secondary)).text_wrapping(TextWrapping::Wrap),
            report_choices(p, choices, width),
        ))
    }
}

fn report_choices(p: Style<'_>, choices: Vec<View>, width: f64) -> Grid {
    let spacing = p.appearance.item_spacing;
    let button_width = (152. * p.appearance.ui_size / 14.).min(width).max(1.);
    let columns = (((width + spacing) / (button_width + spacing)).floor() as usize).clamp(1, choices.len());
    let rows = choices.len().div_ceil(columns);
    let cells: Vec<View> = choices
        .into_iter()
        .enumerate()
        .map(|(i, button)| Border::new().grid_column((i % columns) as i32).grid_row((i / columns) as i32).content(button).into())
        .collect();
    // Each row fits its tallest caption, including numbered panels in an imported plan.
    Grid::new()
        .horizontal_alignment(HorizontalAlignment::Left)
        .columns(vec![GridLength::Pixel(button_width); columns])
        .rows(vec![GridLength::Auto; rows])
        .column_spacing(spacing)
        .row_spacing(spacing)
        .children(cells)
}

fn wrapping_choices(p: Style<'_>, choices: Vec<View>, width: f64) -> VariableSizedWrapGrid {
    let spacing = p.appearance.item_spacing;
    let choices: Vec<View> =
        choices.into_iter().map(|v| Border::new().margin(Thickness::new(0., 0., spacing, spacing)).content(v).into()).collect();
    VariableSizedWrapGrid::new()
        .orientation(Orientation::Horizontal)
        .item_width(width * p.appearance.ui_size / 14. + spacing)
        .children(choices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_the_selected_experiment_preserves_unrelated_unsaved_changes() {
        let source = Path::new("desktop.tmrplan.json");
        let other = Path::new("other.tmrplan.json");
        let mut recipe = Manifest::new("Desktop trials".into());
        let block = recipe.add_plan("Sweep".into(), PlanDefinition::Sweep(Sweep::default()));
        let mut b = Builder::default();
        b.open_for_run(Some((Some(source), &recipe)));
        assert_eq!(b.source.as_deref(), Some(source));
        assert_eq!(b.selection.as_ref(), Some(&block));
        b.apply(Edit::Text(Field::Name, "Unsaved".into())).unwrap();
        assert_eq!(b.use_for_run().unwrap(), None);
        let applied = b.applied_draft().unwrap();
        b.open_for_run(Some((None, &applied)));
        assert_eq!(b.source.as_deref(), Some(source));
        assert_eq!(b.draft.name, "Unsaved");
        assert!(b.dirty && b.replacing.is_none());
        b.open_for_run(Some((Some(other), &recipe)));
        assert!(matches!(&b.replacing, Some(Replacement::RunPlan(Some(path))) if path == other));
        assert_eq!(b.draft.name, "Unsaved");
        b.open_for_run(None);
        assert!(b.replacing.is_none());

        b.load(Some(other), recipe.clone());
        b.apply(Edit::Text(Field::Name, "Unrelated edit".into())).unwrap();
        b.open_for_run(Some((None, &applied)));
        assert!(matches!(b.replacing, Some(Replacement::RunPlan(None))));
        assert_eq!(b.draft.name, "Unrelated edit");
        b.load(None, (*applied).clone());
        assert_eq!(b.draft.name, "Unsaved");
        assert!(b.source.is_none());
        recipe.name = "Changed on disk".into();
        b.open_for_run(Some((Some(other), &recipe)));
        assert_eq!(b.source.as_deref(), Some(other));
        assert_eq!(b.draft.name, "Changed on disk");
    }

    #[test]
    fn save_as_forks_the_named_experiment_without_retargeting_run_setup() {
        let a = Path::new("selected.json");
        let b = Path::new("edited.tmrplan.json");
        let mut selected = Manifest::new("Selected".into());
        selected.add_plan("Sweep".into(), PlanDefinition::Sweep(Sweep::default()));
        let mut editor = Builder::default();
        editor.open_for_run(Some((Some(a), &selected)));
        editor.apply(Edit::Text(Field::Name, "Fork".into())).unwrap();
        editor.saved_as(editor.revision, b.to_owned());
        assert_eq!(editor.source.as_deref(), Some(b));
        editor.open_for_run(Some((Some(a), &selected)));
        assert_eq!(editor.source.as_deref(), Some(a));
        assert_eq!(editor.draft.name, "Selected");

        editor.saved_as(editor.revision, b.to_owned());
        editor.apply(Edit::Text(Field::Name, "Unsaved fork".into())).unwrap();
        editor.open_for_run(Some((Some(a), &selected)));
        assert!(matches!(&editor.replacing, Some(Replacement::RunPlan(Some(path))) if path == a));
        assert_eq!(editor.source.as_deref(), Some(b));
        assert_eq!(editor.draft.name, "Unsaved fork");
    }

    #[test]
    fn named_sources_and_window_local_drafts_keep_their_applied_cycles() {
        let home = tmr::test_support::test_home();
        let named = home.join("original.tmrplan.json");
        let mut recipe = Manifest::new("Desktop trials".into());
        recipe.add_plan("Sweep".into(), PlanDefinition::Sweep(Sweep::default()));
        recipe.save(&named).unwrap();
        let mut a = Builder::default();
        a.load(Some(&named), recipe);
        assert_eq!(a.use_for_run().unwrap().as_deref(), Some(named.as_path()));
        a.apply(Edit::Text(Field::Cycles, "5".into())).unwrap();
        assert_eq!(a.use_for_run().unwrap(), None);

        let mut b = Builder::default();
        b.apply(Edit::Sweep).unwrap();
        b.apply(Edit::Text(Field::Cycles, "9".into())).unwrap();
        assert_eq!(b.use_for_run().unwrap(), None);
        assert_eq!(a.applied_draft().unwrap().run.cycles, 5);
        assert_eq!(b.applied_draft().unwrap().run.cycles, 9);
        assert_eq!(Manifest::open(&named).unwrap().run.cycles, 1);
        for folder in [tmr::home::configs(), home.join(tmr::settings_file::FOLDER)] {
            if folder.exists() {
                let temporary_plan = |entry: std::fs::DirEntry| entry.file_name().to_string_lossy().ends_with(".tmrplan.json");
                assert!(!folder.read_dir().unwrap().map(Result::unwrap).any(temporary_plan));
            }
        }

        a.apply(Edit::Text(Field::Cycles, "7".into())).unwrap();
        a.draft.save(&named).unwrap();
        a.saved_as(a.revision, named.clone());
        assert_eq!(a.applied_draft().unwrap().run.cycles, 5);
        assert_eq!(Manifest::open(&named).unwrap().run.cycles, 7);
        assert_eq!(a.use_for_run().unwrap().as_deref(), Some(named.as_path()));
        assert!(a.applied_draft().is_none());
        b.forget_run_draft();
        assert!(b.applied_draft().is_none());
    }

    #[test]
    fn imported_duplicate_panels_can_be_edited_separately_and_empty_selection_persists() {
        let mut b = Builder::default();
        b.apply(Edit::Sweep).unwrap();
        let cold = b.selection.clone().unwrap();
        b.apply(Edit::Duplicate).unwrap();
        let warm = b.selection.clone().unwrap();
        b.draft.report = Some(PlanReport {
            charts: vec![Chart { view: "latency-by-size".into(), blocks: vec![cold.clone()] }, Chart {
                view: "latency-by-size".into(),
                blocks: vec![warm.clone()],
            }],
        });
        b.apply(Edit::Chart("latency-by-size", Some(1))).unwrap();
        assert_eq!(b.draft.report.as_ref().unwrap().charts[0].blocks.as_slice(), std::slice::from_ref(&cold));
        b.apply(Edit::Select(cold)).unwrap();
        b.apply(Edit::Chart("latency-by-size", Some(0))).unwrap();
        assert!(b.draft.report.as_ref().unwrap().charts.is_empty());
        b.apply(Edit::AutomaticCharts).unwrap();
        assert!(b.draft.report.is_none());
    }
    #[test]
    fn plan_builder_edits_keep_stable_chart_sources_and_invalid_text() {
        let mut builder = Builder::default();
        builder.apply(Edit::Sweep).unwrap();
        let first = builder.selection.clone().unwrap();
        builder.apply(Edit::Chart("latency-by-size", None)).unwrap();
        builder.apply(Edit::Duplicate).unwrap();
        let second = builder.selection.clone().unwrap();
        builder.apply(Edit::Text(Field::Label, "After soak".into())).unwrap();
        builder.apply(Edit::Move(-1)).unwrap();
        assert_eq!(builder.draft.blocks[0].id, second);
        assert_eq!(builder.draft.report.as_ref().unwrap().charts[0].blocks.as_slice(), std::slice::from_ref(&first));
        assert!(builder.apply(Edit::Text(Field::Repeats, "".into())).is_err());
        assert!(builder.validate().is_err());
        builder.apply(Edit::Select(first)).unwrap();
        builder.apply(Edit::Remove).unwrap();
        assert!(builder.draft.report.as_ref().unwrap().charts.is_empty());
        assert_eq!(builder.selection, Some(second));
        builder.apply(Edit::Text(Field::Repeats, "2".into())).unwrap();
        assert!(builder.validate().is_ok());
    }
}
