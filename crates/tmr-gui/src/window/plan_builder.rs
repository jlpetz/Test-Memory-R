//! A portable experiment is edited in memory. Only Use or Export writes a complete validated manifest.
use tmr::manifest::{Allocation, Block, Chart, Manifest, PlanDefinition, Report as PlanReport, Sweep};

use super::*;

const VIEWS: [&str; 5] = ["latency-by-size", "bandwidth-by-size", "latency-by-step", "bandwidth-by-step", "turnaround"];
const METHODS: [&str; 7] =
    ["dependent-read-latency", "sequential-read", "random-read", "sequential-write", "random-write", "sequential-copy", "random-copy"];

pub(super) struct Builder {
    pub open: bool,
    draft: Manifest,
    selection: Option<String>,
    dirty: bool,
    revision: u64,
    replacing: bool,
    source: Option<PathBuf>,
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
            replacing: false,
            source: None,
            notice: String::new(),
            invalid: Default::default(),
        }
    }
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
    Export,
    Exported(u64, Result<Option<PathBuf>, String>),
    Use,
    Allocation,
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
    fn field_key(&self, field: Field) -> (Option<String>, Field) {
        (if matches!(field, Field::Name | Field::Cycles | Field::RunSettings) { None } else { self.selection.clone() }, field)
    }
    fn validate(&self) -> Result<(), String> {
        if !self.invalid.is_empty() {
            return Err("Finish editing the highlighted input before using or exporting this experiment.".into());
        }
        self.draft.validate()
    }
    fn snapshot(&self) -> Result<PathBuf, String> {
        use std::hash::{DefaultHasher, Hasher};
        self.validate()?;
        let folder = tmr::home::configs();
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let bytes = serde_json::to_vec(&self.draft).map_err(|e| e.to_string())?;
        let mut fingerprint = DefaultHasher::new();
        fingerprint.write(&bytes);
        let path = folder.join(format!("experiment-{:016x}.tmrplan.json", fingerprint.finish()));
        self.draft.save(&path)?;
        Ok(path)
    }
    fn selected(&self) -> Option<usize> {
        self.draft.blocks.iter().position(|b| Some(&b.id) == self.selection.as_ref())
    }

    fn apply(&mut self, edit: Edit) -> Result<(), String> {
        let pos = self.selected();
        let selected = || pos.ok_or_else(|| "Select a block first".to_string());
        match edit {
            Edit::Preset(name) => self.selection = Some(self.draft.add_preset(name)?),
            Edit::Sweep => self.selection = Some(self.draft.add_plan("Working-set sweep".into(), PlanDefinition::Sweep(Sweep::default()))),
            Edit::Allocation => {
                self.draft.run.allocation = match self.draft.run.allocation {
                    Allocation::Once => Allocation::PerPlan,
                    Allocation::PerPlan => Allocation::Once,
                }
            }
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
                let mut new = self.draft.blocks.pop().unwrap();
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

#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!(b.draft.report.as_ref().unwrap().charts[0].blocks, [cold.clone()]);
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
        assert_eq!(builder.draft.report.as_ref().unwrap().charts[0].blocks, [first.clone()]);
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

impl Window {
    pub(super) fn edit_plan(&mut self, edit: Edit, context: &ComponentContext<Self>) {
        if !self.can_edit() {
            return;
        }
        if matches!(edit, Edit::Use) {
            match self.plan_builder.snapshot() {
                Ok(path) => {
                    self.plan_builder.open = false;
                    self.plan_builder.dirty = false;
                    self.model.set_config(&path);
                    self.refresh_cpus(context, true);
                }
                Err(error) => self.plan_builder.notice = error,
            }
            return;
        }
        let builder = &mut self.plan_builder;
        let result = match edit {
            Edit::Open => {
                builder.open = true;
                return;
            }
            Edit::Close => {
                builder.open = false;
                return;
            }
            Edit::Pick(true) if builder.dirty => {
                builder.replacing = true;
                return;
            }
            Edit::CancelReplace => {
                builder.replacing = false;
                return;
            }
            Edit::Pick(_) | Edit::Replace => {
                let import = !matches!(edit, Edit::Pick(false));
                builder.replacing = false;
                let ask = Open {
                    title: if import { "Import plan manifest" } else { "Add a TMR or TM5 plan" },
                    filter: if import { ("TMR plan manifest", "*.json") } else { ("TMR or TM5 config", "*.json;*.cfg") },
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
                    builder.selection = recipe.blocks.first().map(|b| b.id.clone());
                    builder.draft = recipe;
                    builder.source = Some(path.clone());
                    builder.dirty = false;
                    builder.invalid.clear();
                } else {
                    builder.selection = Some(builder.draft.add_config(path)?);
                    builder.dirty = true;
                }
                builder.revision += 1;
                builder.notice.clear();
                Ok(())
            }),
            Edit::Extract => match builder.selected().and_then(|i| builder.draft.plans.get(&builder.draft.blocks[i].plan)) {
                Some(PlanDefinition::Config { config }) => {
                    let config = config.clone();
                    dialogs::save(
                        context,
                        "Extract embedded TMR config",
                        "TMR v2 configuration",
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
            Edit::Save if builder.source.is_some() => builder.validate().and_then(|()| {
                let path = builder.source.as_ref().unwrap();
                builder.draft.save(path)?;
                builder.dirty = false;
                builder.notice = format!("Saved {}", path.display());
                Ok(())
            }),
            Edit::Export | Edit::Save => match builder.validate() {
                Err(e) => Err(e),
                Ok(()) => {
                    let recipe = builder.draft.clone();
                    let revision = builder.revision;
                    dialogs::save(
                        context,
                        "Export plan manifest",
                        "TMR plan manifest",
                        "experiment.tmrplan.json".into(),
                        move |path| recipe.save(path),
                        move |path| Message::PlanBuilder(Edit::Exported(revision, path)),
                    );
                    return;
                }
            },
            Edit::Exported(revision, path) => path.map(|path| {
                if let Some(path) = path {
                    if builder.revision == revision {
                        builder.dirty = false;
                        builder.source = Some(path.clone());
                    }
                    builder.notice = format!("Saved {}", path.display());
                }
            }),
            other => builder.apply(other),
        };
        if let Err(e) = result {
            self.plan_builder.notice = e;
        }
    }

    pub(super) fn plan_editor(&self, row: i32, context: &ViewContext<Self>) -> View {
        let b = &self.plan_builder;
        let s = self.style();
        let line =
            |items: Vec<View>| StackPanel::new().orientation(Orientation::Horizontal).spacing(s.appearance.item_spacing).children(items);
        let button = |text: &str, action: fn() -> Edit| -> View {
            s.button(Button::new(), text, ButtonStyle::Default).on_click(context.callback(move |()| Message::PlanBuilder(action()))).into()
        };
        let field = |name: &str, value: String, id: Field, width: f64| -> View {
            let invalid = b.invalid.get(&b.field_key(id));
            let input = s
                .field(TextBox::new())
                .width(width)
                .text(invalid.cloned().unwrap_or(value))
                .automation_name(name)
                .on_text_changed(context.callback(move |t: std::rc::Rc<str>| Message::PlanBuilder(Edit::Text(id, t.to_string()))));
            let title = s.text().text(name);
            StackPanel::new()
                .children((if invalid.is_some() { title.foreground(brush(s.error)) } else { title }, s.native_surface(input)))
                .into()
        };
        let mut rows: Vec<View> = vec![
            line(vec![
                s.text().text("Plan builder").vertical_alignment(VerticalAlignment::Center).into(),
                button("Import…", || Edit::Pick(true)),
                button("Save", || Edit::Save),
                button("Export…", || Edit::Export),
                button("Use in Run", || Edit::Use),
                button("Back", || Edit::Close),
            ])
            .into(),
        ];
        if b.replacing {
            rows.push(
                line(vec![
                    s.text().text("Replace unsaved changes?").into(),
                    button("Replace and import…", || Edit::Replace),
                    button("Keep editing", || Edit::CancelReplace),
                ])
                .into(),
            );
        }
        if !b.notice.is_empty() {
            rows.push(s.text().text(&b.notice).text_wrapping(TextWrapping::Wrap).into());
        }
        rows.push(
            line(vec![
                field("Experiment", b.draft.name.clone(), Field::Name, 220.),
                field("Cycles", b.draft.run.cycles.to_string(), Field::Cycles, 64.),
                button(if b.draft.run.allocation == Allocation::Once { "Allocation · once" } else { "Allocation · per plan" }, || {
                    Edit::Allocation
                }),
            ])
            .into(),
        );
        rows.push(field("Run overrides (e.g. memory=2GiB-target cpus=4)", settings_text(&b.draft.run.settings), Field::RunSettings, 460.));
        let add = context.callback(|key: Key| {
            Message::PlanBuilder(
                tmr::frontend::plan_names()
                    .enumerate()
                    .find(|(i, _)| key == Key::from(*i as u64))
                    .map_or(Edit::Open, |(_, name)| Edit::Preset(name)),
            )
        });
        rows.push(
            line(vec![
                s.button(Button::new(), "Add preset ▾", ButtonStyle::Default)
                    .menu(Menu::new(tmr::frontend::plan_names().enumerate().map(|(i, name)| MenuItem::item(i as u64, name)), add))
                    .into(),
                button("Add config…", || Edit::Pick(false)),
                button("Add size sweep", || Edit::Sweep),
            ])
            .into(),
        );
        for (i, Block { id, label, passes, .. }) in b.draft.blocks.iter().enumerate() {
            let id = id.clone();
            rows.push(
                s.button(
                    Button::new(),
                    format!("{}  {}  ·  ×{passes}", i + 1, label),
                    if b.selection.as_ref() == Some(&id) { ButtonStyle::Accent } else { ButtonStyle::Default },
                )
                .on_click(context.callback(move |()| Message::PlanBuilder(Edit::Select(id.clone()))))
                .into(),
            );
        }
        if let Some(i) = b.selected() {
            let block = &b.draft.blocks[i];
            rows.push(
                line(vec![
                    field("Block label", block.label.clone(), Field::Label, 230.),
                    field("Passes", block.passes.to_string(), Field::Passes, 64.),
                    button("↑", || Edit::Move(-1)),
                    button("↓", || Edit::Move(1)),
                    button("Duplicate", || Edit::Duplicate),
                    button("Remove", || Edit::Remove),
                ])
                .into(),
            );
            if let PlanDefinition::Sweep(sweep) = &b.draft.plans[&block.plan] {
                rows.push(field(
                    "Sweep overrides (e.g. memory=1GiB-target cpus=1)",
                    settings_text(&sweep.resources),
                    Field::SweepSettings,
                    460.,
                ));
                rows.push(
                    line(vec![
                        field("Minimum / worker", sweep.min_per_worker.clone(), Field::Min, 110.),
                        field("Maximum / worker", sweep.max_per_worker.clone(), Field::Max, 110.),
                        field("Points / doubling", sweep.points_per_doubling.to_string(), Field::Density, 100.),
                        field("Seconds / point", sweep.sample_seconds.to_string(), Field::Seconds, 100.),
                        field("Repeats", sweep.repeats.to_string(), Field::Repeats, 64.),
                        field("Latency workers", sweep.measuring_threads.to_string(), Field::Threads, 96.),
                    ])
                    .into(),
                );
                for metrics in METHODS.chunks(4) {
                    rows.push(
                        line(
                            metrics
                                .iter()
                                .map(|&metric| {
                                    s.button(
                                        Button::new(),
                                        metric,
                                        if sweep.metrics.iter().any(|m| m == metric) { ButtonStyle::Accent } else { ButtonStyle::Default },
                                    )
                                    .on_click(context.callback(move |()| Message::PlanBuilder(Edit::Metric(metric))))
                                    .into()
                                })
                                .collect(),
                        )
                        .into(),
                    );
                }
            }
            if let PlanDefinition::Config { .. } = &b.draft.plans[&block.plan] {
                rows.push(button("Extract embedded config…", || Edit::Extract));
            }
            let status = match &b.draft.report {
                None => "Plan report · all measured charts",
                Some(report) if report.charts.is_empty() => "Plan report · no charts selected",
                Some(_) => "Plan report · selected charts",
            };
            rows.push(
                line(vec![
                    s.text().text(status).vertical_alignment(VerticalAlignment::Center).into(),
                    button("Use all charts", || Edit::AutomaticCharts),
                ])
                .into(),
            );
            rows.push(s.text().text("Include this block in").into());
            let mut buttons: Vec<View> = Vec::new();
            for view in VIEWS {
                let panels =
                    b.draft.report.iter().flat_map(|r| r.charts.iter().enumerate()).filter(|(_, c)| c.view == view).collect::<Vec<_>>();
                let mut chart_button = |index, label: String, selected: bool| {
                    buttons.push(
                        s.button(Button::new(), label, if selected { ButtonStyle::Accent } else { ButtonStyle::Default })
                            .on_click(context.callback(move |()| Message::PlanBuilder(Edit::Chart(view, index))))
                            .into(),
                    );
                };
                if panels.is_empty() {
                    chart_button(None, view.into(), false);
                }
                for (position, &(index, chart)) in panels.iter().enumerate() {
                    let label = if panels.len() > 1 { format!("{view} ({})", position + 1) } else { view.into() };
                    chart_button(Some(index), label, chart.blocks.contains(&block.id));
                }
            }
            let mut controls = buttons.into_iter();
            while controls.len() > 0 {
                rows.push(line(controls.by_ref().take(3).collect()).into());
            }
        }
        ScrollViewer::new()
            .grid_row(row)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(StackPanel::new().spacing(s.appearance.group_spacing).children(rows))
            .into()
    }
}
