use tmr::frontend::preflight::{CpuInventory, CpuPreview, CpuSettings, MemoryEstimate, MemoryRequest, SetupSettings};

use super::configuration::{edit, setting};
use super::*;
use crate::model::args_of;

const SHARE: &str = "Percentage";
const COUNT: &str = "Exact count";
const SKIP_COUNT: &str = "Core count";
const SKIP_ID: &str = "By core ID";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SliderKind {
    Share,
    Workers,
    Skip,
    CoreId,
}

/// Only changing one of these needs a background read. Typing or dragging cpus= reuses the same topology and config.
#[derive(Default, Clone, PartialEq, Eq)]
struct Input {
    file: Option<String>,
    filter: Option<String>,
    width: Option<String>,
    method: Option<String>,
    priority: Option<String>,
}

impl Input {
    fn of(args: &[String]) -> Self {
        let arg = |key| setting(args, key).map(str::to_owned);
        Self {
            file: arg("config"),
            filter: tmr::session::test_filter(args).map(str::to_owned),
            width: arg("width"),
            method: arg("topology").filter(|s| s != "auto"),
            priority: arg("core-priority").filter(|s| s != "equal"),
        }
    }

    fn read(self, args: &[String]) -> Result<Source, String> {
        let settings = match self.file {
            Some(path) => SetupSettings::from_file_with_args(&path, args).map_err(|e| format!("Run settings from {path}: {e}"))?,
            None => SetupSettings::default(),
        };
        let topology = if self.method.is_some() || self.priority.is_some() {
            Some(CpuInventory::detect(self.method.as_deref().unwrap_or("auto"), self.priority.as_deref().unwrap_or("equal"))?)
        } else {
            None
        };
        Ok(Source { settings, topology })
    }
}

#[derive(Default)]
pub(crate) struct Source {
    settings: SetupSettings,
    topology: Option<CpuInventory>,
}

#[derive(Default)]
pub(super) struct Setup {
    pub(super) host: Option<CpuInventory>,
    pub(super) installed_bytes: Option<u64>,
    input: Input,
    pub(super) generation: u64,
    pub(super) source: Option<Result<Source, String>>,
    settings: Option<CpuSettings>,
    memory: Option<Result<MemoryRequest, String>>,
    selected: Option<CpuPreview>,
    max_workers: Option<usize>,
    problem: Option<String>,
}

impl Setup {
    pub(super) fn manifest_preview(&self) -> Option<&[String]> {
        self.source.as_ref()?.as_ref().ok().map(|s| s.settings.manifest_preview.as_slice()).filter(|lines| !lines.is_empty())
    }

    pub(super) fn memory_estimate(&self, load: tmr::system_load::SystemLoad) -> Option<Result<MemoryEstimate, &str>> {
        match self.memory.as_ref()? {
            Ok(request) => request.estimate(self.selected.as_ref()?.workers, self.installed_bytes?, load).map(Ok),
            Err(e) => Some(Err(e)),
        }
    }

    fn inventory(&self) -> Option<&CpuInventory> {
        self.source.as_ref().and_then(|r| r.as_ref().ok()).and_then(|s| s.topology.as_ref()).or(self.host.as_ref())
    }

    fn update(&mut self, args: &[String]) {
        self.settings = None;
        self.memory = None;
        self.selected = None;
        self.max_workers = None;
        self.problem = None;
        let Some(source) = &self.source else { return };
        self.memory = source.as_ref().ok().map(|s| s.settings.memory_request(args));
        let settings = match source.as_ref().map_err(Clone::clone).and_then(|s| s.settings.cpu.with_args(args)) {
            Ok(settings) => settings,
            Err(e) => {
                self.problem = Some(e);
                return;
            }
        };
        if let Some(inventory) = self.inventory() {
            let max = inventory.max_workers(&settings);
            let choice = inventory.select(&settings);
            self.max_workers = max.ok();
            match choice {
                Ok(choice) => self.selected = Some(choice),
                Err(e) => self.problem = Some(e),
            }
        }
        self.settings = Some(settings);
    }
}

impl Window {
    pub(super) fn refresh_cpus(&mut self, context: &ComponentContext<Self>, reopen: bool) {
        if (!self.config_open && self.tab != Tab::Plan) || self.demo.is_some() {
            return;
        }
        let args = args_of(&self.model.args);
        let input = Input::of(&args);
        let setup = &mut self.cpu_setup;
        if input != setup.input || (reopen && (input.file.is_some() || setup.source.is_none())) {
            setup.input = input;
            setup.generation += 1;
            setup.source = None;
            if setup.input != Input::default() {
                let id = setup.generation;
                context.spawn_background(move |_| {
                    std::thread::sleep(Duration::from_millis(300));
                    Message::ReadCpuSource(id)
                });
            }
        }
        if setup.input == Input::default() && setup.source.is_none() {
            setup.source = Some(Ok(Source::default()));
        }
        setup.update(&args);
    }

    pub(super) fn read_cpu_source(&self, id: u64, context: &ComponentContext<Self>) {
        if self.cpu_setup.generation == id && (self.config_open || self.tab == Tab::Plan) && self.can_edit() {
            let input = self.cpu_setup.input.clone();
            let args = args_of(&self.model.args);
            context.spawn_background(move |_| Message::CpuSource(id, Box::new(input.read(&args))));
        }
    }
}

impl Setup {
    pub(super) fn preset_value(&self, key: &str, value: &str) -> Option<String> {
        let choice = self.selected.as_ref();
        match (key, value) {
            ("cpus", SHARE) => {
                if let Some(pct) = self.settings.as_ref().and_then(|s| s.cpus.strip_suffix('%')?.parse::<usize>().ok())
                    && (1..=100).contains(&pct)
                {
                    return Some(format!("{pct}%"));
                }
                let percent = choice.map_or(100, |c| (100 * c.workers + c.available / 2) / c.available);
                Some(format!("{}%", percent.clamp(1, 100)))
            }
            ("cpus", COUNT) => Some(choice.map_or(1, |c| c.workers).to_string()),
            ("skip-cores", SKIP_COUNT) => Some(choice.map_or(0, |c| c.skipped.len()).to_string()),
            ("skip-cores", SKIP_ID) => {
                let id = choice.and_then(|c| c.skipped.first().copied()).or_else(|| self.inventory()?.core_ids().last());
                Some(id.map_or_else(|| "0".into(), |id| format!("{id}-{id}")))
            }
            _ => None,
        }
    }

    pub(super) fn move_slider(&self, text: &mut String, kind: SliderKind, n: usize) {
        let Some(settings) = &self.settings else { return };
        let (key, old, max) = match kind {
            SliderKind::Share => ("cpus", settings.cpus.strip_suffix('%'), Some(100)),
            SliderKind::Workers => ("cpus", Some(settings.cpus.as_str()), self.max_workers),
            SliderKind::Skip => ("skip-cores", Some(settings.skip()), self.inventory().and_then(|i| i.cores().checked_sub(1))),
            SliderKind::CoreId => {
                if let Ok(tmr::frontend::SkipSpec::Range(lo, hi)) = tmr::frontend::SkipSpec::parse(settings.skip())
                    && lo == hi
                    && let Some(id) = self.inventory().and_then(|i| i.core_ids().nth(n))
                    && lo != id
                {
                    *text = edit(text, "skip-cores", Some(&format!("{id}-{id}")));
                }
                return;
            }
        };
        let min = usize::from(kind != SliderKind::Skip);
        if let Some(old) = old.and_then(|n| n.parse::<usize>().ok())
            && let Some(max) = max
            && (min..=max).contains(&n)
            && old != n
        {
            let value = if kind == SliderKind::Share { format!("{n}%") } else { n.to_string() };
            *text = edit(text, key, Some(&value));
        }
    }
}

impl Window {
    pub(super) fn cpu_controls(&self, args: &[String], context: &ViewContext<Self>) -> View {
        let s = self.style();
        let setup = &self.cpu_setup;
        let settings = setup.settings.as_ref();
        let display = |key, resolved| setting(args, key).or(resolved).unwrap_or("…").to_owned();
        let cpu_type = display("cputype", settings.map(|s| s.cpu_type.as_str()));
        let cpus = display("cpus", settings.map(|s| s.cpus.as_str()));
        let skip = display("skip-cores", settings.map(CpuSettings::skip));
        let pair = |left: View, right: View| {
            Grid::new()
                .columns([GridLength::Pixel(145. * s.appearance.ui_size / 14.), GridLength::STAR])
                .column_spacing(s.appearance.group_spacing)
                .children((left, Border::new().grid_column(1).vertical_alignment(VerticalAlignment::Center).content(right)))
        };
        let (caption, tip) = match (&setup.problem, &setup.selected) {
            (Some(problem), _) => (problem.clone(), problem.clone()),
            (_, Some(selection)) => {
                let host = setup.inventory().expect("a selection has a topology");
                let workers = selection.workers;
                let caption = format!(
                    "{workers} worker{} · {} eligible · {} cores / {} threads",
                    if workers == 1 { "" } else { "s" },
                    selection.available,
                    host.cores(),
                    host.logical()
                );
                let mut tip = format!("Selected logical CPU IDs: {:?}", selection.logical_ids);
                if !selection.skipped.is_empty() {
                    tip.push_str(&format!("\nReserved {}", tmr::frontend::core_list(&selection.skipped)));
                }
                (caption, tip)
            }
            _ => ("Reading CPU settings…".into(), String::new()),
        };
        let heading = pair(
            self.preset_menu(context, "cputype", format!("CPU: {cpu_type}"), &["cores", "threads"]),
            s.text()
                .text(caption)
                .foreground(brush(if setup.problem.is_some() { s.error } else { s.text_secondary }))
                .text_trimming(TextTrimming::CharacterEllipsis)
                .tooltip(tip),
        );
        let slider = |kind: SliderKind, name: &str, value: Option<usize>, min: usize, max: Option<usize>| -> View {
            match (value, max) {
                (Some(value), Some(max)) if min < max && (min..=max).contains(&value) => {
                    let callback = match kind {
                        SliderKind::Share => context.callback(|n: f64| Message::CpuSlider(SliderKind::Share, n.round() as usize)),
                        SliderKind::Workers => context.callback(|n: f64| Message::CpuSlider(SliderKind::Workers, n.round() as usize)),
                        SliderKind::Skip => context.callback(|n: f64| Message::CpuSlider(SliderKind::Skip, n.round() as usize)),
                        SliderKind::CoreId => context.callback(|n: f64| Message::CpuSlider(SliderKind::CoreId, n.round() as usize)),
                    };
                    s.native_surface(
                        Slider::new()
                            .minimum(min as f64)
                            .maximum(max as f64)
                            .step_frequency(1.)
                            .value(value as f64)
                            .is_enabled(self.can_edit() && settings.is_some())
                            .automation_name(name)
                            .on_value_changed(callback),
                    )
                    .into()
                }
                _ => Border::new().into(),
            }
        };
        let worker_slider = if let Some(n) = cpus.strip_suffix('%') {
            slider(SliderKind::Share, "Share of eligible CPUs", n.parse().ok(), 1, Some(100))
        } else {
            slider(SliderKind::Workers, "Worker count", cpus.parse().ok(), 1, setup.max_workers)
        };
        let workers = pair(self.preset_menu(context, "cpus", format!("{}: {cpus}", self.tr(P::Workers)), &[SHARE, COUNT]), worker_slider);
        let host = setup.inventory();
        let last = host.and_then(|i| i.cores().checked_sub(1));
        let reserve_menu: &[&str] = if last.is_some_and(|n| n > 0) { &["0", SKIP_COUNT, SKIP_ID] } else { &["0", SKIP_COUNT] };
        let (label, control) = match tmr::frontend::SkipSpec::parse(&skip) {
            Ok(tmr::frontend::SkipSpec::Range(lo, hi)) if lo == hi => (
                format!("{}: {lo}", self.tr(P::SkipId)),
                slider(SliderKind::CoreId, "Physical core ID to reserve", host.and_then(|i| i.core_ids().position(|id| id == lo)), 0, last),
            ),
            _ => (
                format!("{}: {skip}", self.tr(P::SkipCores)),
                slider(SliderKind::Skip, "Physical cores to reserve", skip.parse().ok(), 0, last),
            ),
        };
        let reserve = pair(self.preset_menu(context, "skip-cores", label, reserve_menu), control);
        StackPanel::new().spacing(s.appearance.item_spacing).children((heading, workers, reserve)).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn showing_an_inherited_share_preserves_it_and_dragging_overrides_only_cpus() {
        let mut source = Source::default();
        source.settings.cpu = CpuSettings::default().with_args(&["cpus=51%".into()]).unwrap();
        let mut setup = Setup { source: Some(Ok(source)), ..Default::default() };
        let typed = r#""config=C:\My plans\TM5.cfg" skip-cores=2-4 cycles=5"#;
        let mut text = typed.to_owned();
        setup.update(&args_of(&text));
        assert_eq!(setup.preset_value("cpus", SHARE).as_deref(), Some("51%"));
        setup.move_slider(&mut text, SliderKind::Share, 51);
        assert_eq!(text, typed);
        setup.move_slider(&mut text, SliderKind::Share, 75);
        assert_eq!(text, format!("{typed} cpus=75%"));
        assert_eq!(edit(&text, "cpus", None), typed);
        setup.move_slider(&mut text, SliderKind::Skip, 0);
        assert!(text.contains("skip-cores=2-4"));
    }
}
