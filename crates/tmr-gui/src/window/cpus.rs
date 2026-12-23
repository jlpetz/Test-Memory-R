use std::sync::Arc;

use tmr::frontend::preflight::{CpuInventory, CpuPreview, CpuSettings, MemoryEstimate, MemoryRequest, SetupFile, SetupSettings};
use tmr::manifest::Manifest;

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
    method: Option<String>,
    priority: Option<String>,
}

impl Input {
    fn of(args: &[String]) -> Self {
        let arg = |key| setting(args, key).map(str::to_owned);
        Self {
            file: arg("config"),
            method: arg("topology").filter(|s| s != "auto"),
            priority: arg("core-priority").filter(|s| s != "equal"),
        }
    }

    fn read(self, args: &[String], applied_draft: Option<Arc<Manifest>>) -> Source {
        let mut source = Source::default();
        if let Some(path) = self.file {
            let input = SetupFile::read(&path, args);
            source.manifest = input.manifest.map(|(path, recipe)| (path, Arc::new(recipe)));
            if source.manifest.is_some() {
                source.manifest_args = SetupFile::manifest_args(args);
            }
            source.settings = input.settings.map_err(|e| format!("Run settings from {path}: {e}"));
        } else if let Some(recipe) = applied_draft {
            source.manifest_args = SetupFile::manifest_args(args);
            source.settings = SetupFile::preview_manifest(&recipe, args);
        }
        if self.method.is_some() || self.priority.is_some() {
            source.topology = CpuInventory::detect(self.method.as_deref().unwrap_or("auto"), self.priority.as_deref().unwrap_or("equal"))
                .map(|topology| Some(Arc::new(topology)));
        }
        source
    }
}

pub(crate) struct Source {
    settings: Result<SetupSettings, String>,
    topology: Result<Option<Arc<CpuInventory>>, String>,
    manifest: Option<(PathBuf, Arc<Manifest>)>,
    manifest_args: Vec<String>,
}

impl Default for Source {
    fn default() -> Self {
        Self { settings: Ok(SetupSettings::default()), topology: Ok(None), manifest: None, manifest_args: Vec::new() }
    }
}

#[derive(Default)]
pub(super) struct Setup {
    pub(super) host: Option<CpuInventory>,
    pub(super) installed_bytes: Option<u64>,
    input: Input,
    applied: Option<Arc<Manifest>>,
    pub(super) generation: u64,
    source: Option<Source>,
    refreshing: bool,
    file_read: bool,
    requested_args: Vec<String>,
    settings: Option<CpuSettings>,
    worker_priorities: Option<Vec<ThreadPriority>>,
    memory: Option<Result<MemoryRequest, String>>,
    selected: Option<CpuPreview>,
    max_workers: Option<usize>,
    problem: Option<String>,
}

impl Setup {
    pub(super) fn receive(&mut self, source: Source) {
        self.requested_args.clone_from(&source.manifest_args);
        self.source = Some(source);
        self.refreshing = false;
        self.file_read = false;
    }

    pub(super) fn config_pending(&self) -> bool {
        self.input.file.is_some() && self.file_read
    }

    pub(super) fn active_manifest(&self) -> Option<(Option<&std::path::Path>, &Manifest)> {
        if let Some(recipe) = &self.applied {
            return Some((None, recipe));
        }
        let (path, recipe) = self.source.as_ref()?.manifest.as_ref()?;
        Some((Some(path.as_path()), recipe))
    }

    pub(super) fn manifest_for(&self, arg_file: Option<&str>) -> Option<&Manifest> {
        if self.input.file.as_deref() == arg_file { self.active_manifest().map(|(_, recipe)| recipe) } else { None }
    }

    /// CPU and memory controls update immediately. A manifest also checks those overrides across its blocks, on the preview worker.
    fn needs_manifest_preview(&self, args_key: &[String]) -> bool {
        !self.file_read && self.active_manifest().is_some() && args_key != self.requested_args
    }

    pub(super) fn manifest_preview(&self) -> Option<&[String]> {
        if self.refreshing {
            return None;
        }
        let lines = &self.source.as_ref()?.settings.as_ref().ok()?.manifest_preview;
        (!lines.is_empty()).then_some(lines)
    }

    pub(super) fn worker_priorities(&self) -> Option<&[ThreadPriority]> {
        self.worker_priorities.as_deref()
    }

    pub(super) fn memory_estimate(&self, load: tmr::system_load::SystemLoad) -> Option<Result<MemoryEstimate, &str>> {
        match self.memory.as_ref()? {
            Ok(request) => request.estimate(self.selected.as_ref()?.workers, self.installed_bytes?, load).map(Ok),
            Err(e) => Some(Err(e)),
        }
    }

    pub(super) fn memory_request(&self) -> Option<&MemoryRequest> {
        self.memory.as_ref()?.as_ref().ok()
    }

    fn inventory(&self) -> Option<&CpuInventory> {
        self.source.as_ref().and_then(|s| s.topology.as_ref().ok()?.as_deref()).or(self.host.as_ref())
    }

    fn update(&mut self, args: &[String], saved_worker: ThreadPriority) {
        self.settings = None;
        self.worker_priorities = None;
        self.memory = None;
        self.selected = None;
        self.max_workers = None;
        self.problem = None;
        let Some(source) = self.source.as_ref().filter(|_| !self.file_read) else { return };
        let file = source.settings.as_ref().and_then(|settings| source.topology.as_ref().map(|_| settings));
        if !self.refreshing {
            self.worker_priorities = file.ok().and_then(|s| s.worker_priorities(args, saved_worker).ok());
        }
        self.memory = file.ok().map(|s| s.memory_request(args));
        let settings = match file.map_err(Clone::clone).and_then(|s| s.cpu.with_args(args)) {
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
        if self.demo.is_some() {
            return;
        }
        let args = args_of(&self.model.args);
        let input = Input::of(&args);
        if tmr::session::has_plan_selector(&args) {
            self.plan_builder.forget_run_draft();
        }
        let applied = self.plan_builder.applied_draft();
        let editable = self.can_edit();
        let setup = &mut self.cpu_setup;
        let draft_changed = applied.as_ref().map(Arc::as_ptr) != setup.applied.as_ref().map(Arc::as_ptr);
        let args_key = if input.file.is_some() || applied.is_some() { SetupFile::manifest_args(&args) } else { Vec::new() };
        let read_source = draft_changed
            || input != setup.input
            || (reopen && editable && (input.file.is_some() || applied.is_some()))
            || (setup.source.is_none() && !setup.refreshing);
        let new_args = setup.needs_manifest_preview(&args_key);
        if read_source || new_args {
            if read_source {
                setup.source = None;
            }
            setup.input = input;
            setup.applied = applied;
            setup.generation += 1;
            setup.refreshing = setup.input != Input::default() || setup.applied.is_some();
            setup.file_read = setup.refreshing && read_source;
            setup.requested_args = args_key;
            if setup.refreshing {
                let id = setup.generation;
                context.spawn_background(move |_| {
                    std::thread::sleep(Duration::from_millis(300));
                    Message::ReadCpuSource(id)
                });
            }
        }
        if !setup.refreshing && setup.source.is_none() {
            setup.receive(Source::default());
        }
        setup.update(&args, self.settings.priorities.worker);
    }

    pub(super) fn read_cpu_source(&self, id: u64, context: &ComponentContext<Self>) {
        if self.cpu_setup.generation == id && self.demo.is_none() {
            let input = self.cpu_setup.input.clone();
            let args = args_of(&self.model.args);
            if !self.cpu_setup.file_read
                && let Some(source) = &self.cpu_setup.source
                && let Some((path, recipe)) = source.manifest.clone()
            {
                let topology = source.topology.clone();
                context.spawn_background(move |_| {
                    let settings = SetupFile::preview_manifest(&recipe, &args);
                    let manifest_args = SetupFile::manifest_args(&args);
                    Message::CpuSource(id, Box::new(Source { settings, manifest: Some((path, recipe)), manifest_args, topology }))
                });
                return;
            }
            let draft = self.cpu_setup.applied.clone();
            context.spawn_background(move |_| Message::CpuSource(id, Box::new(input.read(&args, draft))));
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
    fn applied_draft_previews_its_own_recipe_without_a_file() {
        let args = args_of("cycles=3");
        let mut first = Manifest::new("First window".into());
        first.add_preset("quick").unwrap();
        first.run.settings.insert("priority".into(), "high".into());
        let first = Arc::new(first);
        let preview = Input::of(&args).read(&args, Some(Arc::clone(&first)));
        assert!(preview.manifest.is_none());
        let mut setup = Setup { applied: Some(Arc::clone(&first)), ..Default::default() };
        setup.receive(preview);
        assert!(setup.active_manifest().unwrap().0.is_none());
        assert!(std::ptr::eq(setup.manifest_for(None).unwrap(), first.as_ref()));
        assert!(setup.manifest_for(Some("other.json")).is_none());
        assert!(setup.manifest_preview().unwrap()[0].contains("First window · 3 outer cycle(s)"));
        setup.update(&args, ThreadPriority::Normal);
        assert_eq!(setup.worker_priorities(), Some([ThreadPriority::High].as_slice()));
        setup.refreshing = true;
        setup.update(&args, ThreadPriority::Normal);
        assert_eq!(setup.worker_priorities(), None);
        setup.receive(Source { settings: Err("Unreadable config".into()), ..Default::default() });
        setup.update(&args_of("priority=normal"), ThreadPriority::Normal);
        assert_eq!(setup.worker_priorities(), None);
    }

    #[test]
    fn cached_experiment_rechecks_cycle_and_resource_overrides_without_rereading_the_file() {
        let mut recipe = Manifest::new("Overridden resources".into());
        for workers in ["1", "2"] {
            let mut sweep = tmr::manifest::Sweep::default();
            sweep.resources.insert("cpus".into(), workers.into());
            recipe.add_plan(format!("{workers} workers"), tmr::manifest::PlanDefinition::Sweep(sweep));
        }
        let recipe = Arc::new(recipe);
        let mut setup = Setup { input: Input { file: Some("desk.json".into()), ..Default::default() }, ..Default::default() };
        let preview = |args: &[String]| Source {
            settings: SetupFile::preview_manifest(&recipe, args),
            manifest: Some(("desk.json".into(), Arc::clone(&recipe))),
            manifest_args: SetupFile::manifest_args(args),
            ..Default::default()
        };
        setup.receive(preview(&[]));
        setup.update(&[], ThreadPriority::default());
        assert!(setup.problem.as_deref().unwrap().contains("cpus"));
        for (raw, headline) in [
            ("cpus=2 cycles=3 duration=42", Some("3 outer cycle(s) · 42 s run limit")),
            ("cpus=2 cycles=nonsense", None),
            ("cpus=2", Some("1 outer cycle(s)")),
            ("", None),
        ] {
            let args = args_of(raw);
            assert!(setup.needs_manifest_preview(&SetupFile::manifest_args(&args)));
            setup.receive(preview(&args));
            setup.update(&args, ThreadPriority::default());
            if let Some(expected) = headline {
                assert!(setup.problem.is_none());
                assert!(setup.manifest_preview().unwrap()[0].contains(expected));
            } else {
                assert!(setup.problem.is_some());
                assert!(setup.manifest_preview().is_none());
            }
            let mut unrelated = args;
            unrelated.push("--startup-debug".into());
            assert!(!setup.needs_manifest_preview(&SetupFile::manifest_args(&unrelated)));
        }
    }

    #[test]
    fn showing_an_inherited_share_preserves_it_and_dragging_overrides_only_cpus() {
        let mut source = Source::default();
        source.settings.as_mut().unwrap().cpu = CpuSettings::default().with_args(&["cpus=51%".into()]).unwrap();
        let mut setup = Setup { source: Some(source), ..Default::default() };
        let typed = r#""config=C:\My plans\TM5.cfg" skip-cores=2-4 cycles=5"#;
        let mut text = typed.to_owned();
        setup.update(&args_of(&text), ThreadPriority::default());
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
