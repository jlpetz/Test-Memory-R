use tmr::frontend::preflight::{AllocationMode, MemoryHeadroom, MemoryRequest, ReserveAmount, RoundDirection};

use super::*;
use crate::model::{args_of, args_text};

pub(super) const INHERIT: &str = "Use run default";

pub(super) fn setting<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.iter().rev().filter_map(|a| a.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| v)
}

/// Editing one preset preserves filters, quoted paths, absolute sizes and other advanced parameters.
pub(super) fn edit(text: &str, key: &str, value: Option<&str>) -> String {
    let mut args = args_of(text);
    args.retain(|a| {
        let name = a.split_once('=').map(|(k, _)| k);
        name != Some(key) && !(key == "plan" && (a == "--quick-test" || (value.is_some() && name == Some("config"))))
    });
    if let Some(value) = value {
        args.push(format!("{key}={value}"));
    }
    args_text(&args)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemoryMode {
    AvailablePercent,
    AvailableGiB,
    TotalPercent,
    TotalGiB,
    TargetPercent,
    TargetGiB,
}

impl MemoryMode {
    const ALL: [Self; 6] =
        [Self::AvailablePercent, Self::AvailableGiB, Self::TotalPercent, Self::TotalGiB, Self::TargetPercent, Self::TargetGiB];

    fn label(self) -> P {
        match self {
            Self::AvailablePercent => P::ReservePercentAvailable,
            Self::AvailableGiB => P::ReserveGiBAvailable,
            Self::TotalPercent => P::ReservePercentTotal,
            Self::TotalGiB => P::ReserveGiBTotal,
            Self::TargetPercent => P::TargetPercentTotal,
            Self::TargetGiB => P::TargetGiB,
        }
    }

    fn unit(self) -> &'static str {
        match self {
            Self::AvailablePercent | Self::TotalPercent | Self::TargetPercent => "%",
            _ => "GiB",
        }
    }

    fn slider_max(self, installed_gib: Option<f64>) -> Option<f64> {
        if self.unit() == "%" { Some(100.) } else { installed_gib }
    }

    fn readout(self, n: f64, installed_gib: Option<f64>, available_gib: Option<f64>) -> String {
        if self.unit() == "GiB" {
            return format!("{n} GiB");
        }
        let reference = if self == Self::AvailablePercent { available_gib } else { installed_gib };
        match reference {
            Some(reference) => format!("{n}% · {:.2} GiB", reference * n / 100.),
            None => format!("{n}%"),
        }
    }

    fn spec(self, n: f64) -> String {
        let suffix = match self {
            Self::AvailablePercent | Self::AvailableGiB => "from-available",
            Self::TotalPercent | Self::TotalGiB => "from-total",
            Self::TargetPercent | Self::TargetGiB => "target",
        };
        format!("{n}{}-{suffix}", self.unit())
    }

    fn choice(self, old: Option<(Self, f64)>) -> String {
        let default = match self {
            Self::TargetGiB => 8.,
            Self::TargetPercent => 50.,
            Self::AvailableGiB | Self::TotalGiB => 2.,
            Self::AvailablePercent | Self::TotalPercent => 10.,
        };
        let n = old.filter(|(mode, _)| mode.unit() == self.unit()).map_or(default, |(_, n)| n);
        self.spec(n)
    }
}

/// Decode the effective CLI units, including TM5's unsuffixed MB convention, with the engine's own parser.
/// Leave an inherited config or an invalid command-line edit untouched until the user chooses an explicit override.
fn memory_value(args: &[String], has_draft: bool) -> Option<(MemoryMode, f64)> {
    use MemoryMode::*;
    let Some(spec) = setting(args, "memory") else {
        if has_draft || setting(args, "config").is_some() {
            return None;
        }
        return Some((AvailablePercent, if args.iter().any(|a| a == "--quick-test") { 60. } else { 10. }));
    };
    let (percent, gib, amount) = match AllocationMode::parse(spec).ok()? {
        AllocationMode::ReserveFromAvailable { reserve } => (AvailablePercent, AvailableGiB, reserve),
        AllocationMode::ReserveFromTotal { reserve } => (TotalPercent, TotalGiB, reserve),
        AllocationMode::AllocateTarget { target } => (TargetPercent, TargetGiB, target),
        AllocationMode::LegacyTM5 { reserve_mb } => return Some((AvailableGiB, f64::from(reserve_mb) / 1024.)),
    };
    Some(match amount {
        ReserveAmount::Bytes(bytes) => (gib, bytes as f64 / (1u64 << 30) as f64),
        ReserveAmount::Percentage(n) => (percent, n),
    })
}

/// All permitted steps are whole MiB. Preserve non-power-of-two steps from a file or a manual edit exactly.
fn step_label(bytes: u64) -> String {
    if bytes.is_multiple_of(1 << 30) { format!("{} GiB", bytes >> 30) } else { format!("{} MiB", bytes >> 20) }
}

fn rounding_steps(request: Option<&MemoryRequest>) -> Vec<u64> {
    // Every permitted largefloor divides 1 GiB and every permitted hugechunk is at least 1 GiB.
    // This also gives an invalid hand-edited step a valid replacement before we have a complete request.
    let Some(request) = request else { return vec![1 << 30] };
    let rounding = request.rounding();
    let mut sizes: Vec<_> = std::iter::successors(Some(rounding.floor_bytes), |size| size.checked_mul(2))
        .take_while(|size| *size <= request.largest_request_bytes())
        .collect();
    if let Err(pos) = sizes.binary_search(&rounding.step_bytes) {
        sizes.insert(pos, rounding.step_bytes);
    }
    sizes
}

fn summary(args: &[String], manifest: Option<&tmr::manifest::Manifest>) -> String {
    let config = setting(args, "config");
    let mut parts = Vec::new();
    if let Some(recipe) = manifest {
        parts.push(recipe.name.clone());
        if config.is_none() {
            parts.push("Unsaved plan".into());
        }
        let cycles = setting(args, "cycles").map_or_else(|| recipe.run.cycles.to_string(), str::to_owned);
        parts.push(format!("cycles={cycles}"));
    } else if let Some(file) = config {
        parts.push(std::path::Path::new(file).file_name().map_or_else(|| file.to_owned(), |s| s.to_string_lossy().into_owned()));
    }
    if let Some(plan) = setting(args, "plan") {
        parts.push(format!("Plan {plan}"));
    } else if args.iter().any(|a| a == "--quick-test") {
        parts.push("Quick test".into());
    } else if let Some(mode) = args.iter().find(|a| matches!(a.as_str(), "--ram-latency" | "--cache-latency")) {
        parts.push(mode.trim_start_matches('-').into());
    } else if manifest.is_none() && config.is_none() && setting(args, "test").is_none() {
        parts.push("Plan stability".into());
    }
    for key in ["test", "memory", "cputype", "cpus", "skip-cores", "cycles", "duration", "errors"] {
        if let Some(value) = setting(args, key)
            && !(key == "cycles" && manifest.is_some())
        {
            let part = if key == "memory" {
                memory_value(args, manifest.is_some()).map(|(mode, n)| match mode {
                    MemoryMode::AvailablePercent | MemoryMode::AvailableGiB => format!("reserve {n}{} available", mode.unit()),
                    MemoryMode::TotalPercent | MemoryMode::TotalGiB => format!("reserve {n}{} of total", mode.unit()),
                    MemoryMode::TargetPercent => format!("target {n}% total"),
                    MemoryMode::TargetGiB => format!("target {n} GiB"),
                })
            } else {
                None
            };
            parts.push(part.unwrap_or_else(|| format!("{key}={value}")));
        }
    }
    parts.join(" · ")
}

impl Window {
    fn rounding_controls(&self, args: &[String], context: &ViewContext<Self>) -> View {
        let s = self.style();
        let request = self.cpu_setup.memory_request();
        let rounding = request.map(MemoryRequest::rounding);
        let menu = |key: &'static str, id, title, effective: Option<String>, choices: Vec<(String, String)>| {
            let explicit = setting(args, key);
            let label = effective.as_deref().or(explicit).unwrap_or("—");
            let items =
                std::iter::once((INHERIT.to_owned(), self.tr(P::UseRunDefault).to_owned())).chain(choices).map(|(value, caption)| {
                    let checked = explicit.map_or(value == INHERIT, |raw| caption == label || raw.eq_ignore_ascii_case(&value));
                    MenuItem::item(value, if checked { format!("✓ {caption}") } else { caption })
                });
            let pick =
                context.callback(move |value: Key| Message::Preset(key, value.as_str().expect("rounding menu uses text keys").into()));
            title_button(s.button(Button::new(), format!("{} · {label} ▾", self.tr(title)), ButtonStyle::Default))
                .automation_id(id)
                .menu(Menu::new(items, pick))
        };
        let direction_phrase = |d| match d {
            RoundDirection::Up => self.tr(P::RoundUp),
            RoundDirection::Down => self.tr(P::RoundDown),
            RoundDirection::Nearest => self.tr(P::RoundNearest),
        };
        let directions = [RoundDirection::Up, RoundDirection::Down, RoundDirection::Nearest]
            .into_iter()
            .map(|d| (d.to_string(), direction_phrase(d).to_owned()))
            .collect();
        let sizes = rounding_steps(request)
            .into_iter()
            .map(|bytes| {
                let label = step_label(bytes);
                (label.replace(' ', ""), label)
            })
            .collect();
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(s.appearance.item_spacing)
            .children((
                menu(
                    "blkround",
                    "tmr-rounding-direction",
                    P::RoundingDirection,
                    rounding.map(|r| direction_phrase(r.direction).to_owned()),
                    directions,
                ),
                menu("blkroundtarget", "tmr-rounding-step", P::RoundingStep, rounding.map(|r| step_label(r.step_bytes)), sizes),
            ))
            .into()
    }

    pub(super) fn preset_menu(&self, context: &ViewContext<Self>, parameter: &'static str, label: String, choices: &[&str]) -> View {
        let items = std::iter::once(INHERIT).chain(choices.iter().copied()).map(|value| MenuItem::item(value, value));
        let select = context.callback(move |key: Key| Message::Preset(parameter, key.as_str().expect("preset menu uses text keys").into()));
        self.style().button_when(Button::new(), format!("{label} ▾"), ButtonStyle::Default, self.can_edit()).menu(Menu::new(items, select))
    }

    pub(super) fn apply_preset(&mut self, key: &'static str, value: &str) {
        if key == "plan" && self.plan_builder.applied_draft().is_some() {
            self.plan_builder.forget_run_draft();
            self.next_plan_selected = true;
        }
        if let Some(value) = self.cpu_setup.preset_value(key, value) {
            self.model.args = edit(&self.model.args, key, Some(&value));
        } else {
            self.model.args = edit(&self.model.args, key, (value != INHERIT).then_some(value));
        }
    }

    pub(super) fn memory_mode(&mut self, mode: Option<MemoryMode>) {
        let old = memory_value(&args_of(&self.model.args), self.plan_builder.applied_draft().is_some());
        let spec = mode.map(|m| m.choice(old));
        self.model.args = edit(&self.model.args, "memory", spec.as_deref());
    }

    pub(super) fn memory_amount(&mut self, mode: MemoryMode, n: f64) -> bool {
        if let Some((active, old)) = memory_value(&args_of(&self.model.args), self.plan_builder.applied_draft().is_some())
            && active == mode
            && old != n
            && n.is_finite()
            && n >= 0.
        {
            self.model.args = edit(&self.model.args, "memory", Some(&mode.spec(n)));
            return true;
        }
        false
    }

    pub(super) fn config_button(&self, context: &ViewContext<Self>) -> View {
        if self.demo.is_some() {
            return self.demo_controls(context);
        }
        let arrow = if self.config_open && self.tab == Tab::Run { "▾" } else { "▸" };
        self.style()
            .button(Button::new(), format!("{arrow} {}", self.tr(P::RunSetup)), ButtonStyle::Default)
            .automation_id("tmr-run-setup")
            .on_click(context.callback(|()| Message::ToggleConfig))
            .into()
    }

    pub(super) fn config_caption(&self) -> View {
        let mut selected_file = None;
        let text = if self.demo.is_some() {
            format!("{} · {}: 3 · {}: 1", self.tr(P::Simulated), self.tr(P::Steps), self.tr(P::Cycles))
        } else {
            let next = self.model.session_over()
                && (self.next_plan_selected || self.model.started_args.as_ref().is_some_and(|started| started != &self.model.args));
            let text = if next { &self.model.args } else { self.model.started_args.as_ref().unwrap_or(&self.model.args) };
            let args = args_of(text);
            let config = setting(&args, "config");
            let manifest = self.cpu_setup.manifest_for(config);
            if manifest.is_some() {
                selected_file = config.map(str::to_owned);
            }
            let caption = summary(&args, manifest);
            if self.model.session_over() {
                format!("{} · {caption}", self.tr(if next { P::NextRun } else { P::LastRun }))
            } else {
                caption
            }
        };
        let tip = selected_file.map_or_else(|| text.clone(), |file| format!("{text}\n{file}"));
        self.style()
            .text()
            .text(&text)
            .automation_id("tmr-run-config-caption")
            .text_trimming(TextTrimming::CharacterEllipsis)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(1)
            .tooltip(tip)
    }

    pub(super) fn config_panel(&self, context: &ViewContext<Self>) -> View {
        if !self.config_open || self.demo.is_some() {
            return Border::new().into();
        }
        let args = args_of(&self.model.args);
        let s = self.style();
        let takes = self.can_edit();
        let active = self.cpu_setup.active_manifest();
        let pending = self.cpu_setup.config_pending();
        let builder_help = match active {
            Some((_, recipe)) => format!("Active experiment: {}. Open Plan builder to edit it.", recipe.name),
            None if pending => "Reading the selected config…".to_owned(),
            None => "Build an experiment plan.".to_owned(),
        };
        let plan_name = setting(&args, "plan").unwrap_or_else(|| {
            if self.plan_builder.applied_draft().is_some() {
                "unsaved"
            } else if setting(&args, "config").is_some() {
                "from file"
            } else if args.iter().any(|a| a == "--quick-test") {
                "quick"
            } else {
                "default"
            }
        });
        let preset = |key, label| format!("{label}: {}", setting(&args, key).unwrap_or("default"));
        let primary = StackPanel::new().orientation(Orientation::Horizontal).spacing(s.appearance.item_spacing).children((
            self.preset_menu(
                context,
                "plan",
                format!("{}: {plan_name}", self.tr(P::Plan)),
                &tmr::frontend::plan_names().collect::<Vec<_>>(),
            ),
            s.button_when(Button::new(), self.tr(P::LoadConfig), ButtonStyle::Default, takes)
                .automation_id("tmr-load-config")
                .on_click(context.callback(|()| Message::LoadConfig))
                .tooltip(self.tr(P::ConfigFileTypes)),
            s.button_when(
                Button::new(),
                if active.is_some() { "✓ Plan builder…" } else { "Plan builder…" },
                if active.is_some() { ButtonStyle::Accent } else { ButtonStyle::Default },
                takes && !pending,
            )
            .automation_id("tmr-plan-builder")
            .automation_help_text(&builder_help)
            .on_click(context.callback(|()| Message::PlanBuilder(plan_builder::Edit::Open)))
            .tooltip(builder_help),
            self.preset_menu(context, "cycles", preset("cycles", self.tr(P::Cycles)), &["1", "3", "5", "10"]),
            self.preset_menu(context, "errors", preset("errors", self.tr(P::Errors)), &["log", "halt", "halt:10", "halt:100"]),
        ));
        let current = memory_value(&args, self.plan_builder.applied_draft().is_some());
        let caption = current.map_or_else(
            || format!("{} · {}", self.tr(P::Memory), setting(&args, "memory").unwrap_or(self.tr(P::UseRunDefault))),
            |(mode, _)| self.tr(mode.label()).to_owned(),
        );
        let items = std::iter::once(MenuItem::item(INHERIT, self.tr(P::UseRunDefault)))
            .chain(MemoryMode::ALL.into_iter().enumerate().map(|(i, mode)| MenuItem::item(i as u64, self.tr(mode.label()))));
        let pick = context.callback(move |key: Key| {
            Message::MemoryMode(MemoryMode::ALL.into_iter().enumerate().find(|(i, _)| key == Key::from(*i as u64)).map(|(_, m)| m))
        });
        let label = s
            .button_when(Button::new(), format!("{caption} ▾"), ButtonStyle::Default, takes)
            .automation_id("tmr-memory-mode")
            .menu(Menu::new(items, pick));
        let mut items = vec![keyed(0u64, label)];
        let installed_gib = self.cpu_setup.installed_bytes.filter(|b| *b > 0).map(|bytes| bytes as f64 / (1u64 << 30) as f64);
        if let Some((mode, n)) = current {
            if let Some(maximum) = mode.slider_max(installed_gib) {
                let shown = n.min(maximum);
                let slider = Slider::new()
                    .minimum(0.)
                    .maximum(maximum)
                    .step_frequency(maximum.min(if mode.unit() == "%" { 1. } else { 0.25 }))
                    .value(shown)
                    .is_enabled(takes)
                    .automation_id("tmr-memory-amount")
                    .automation_name(self.tr(mode.label()))
                    // An out-of-range command-line target stays intact when mounting the capped slider.
                    .on_value_changed(context.callback(move |value| Message::MemoryAmount(mode, (value != shown).then_some(value))));
                items.push(keyed(1u64, s.native_surface(slider).grid_column(1)));
            }
            items.push(keyed(
                2u64,
                s.text()
                    .text(mode.readout(n, installed_gib, self.load.available_gib()))
                    .vertical_alignment(VerticalAlignment::Center)
                    .automation_id("tmr-memory-value")
                    .grid_column(2),
            ));
        }
        if takes {
            let estimate = self.cpu_setup.memory_estimate(self.load);
            let (mut text, mut colour) = match &estimate {
                Some(Ok(estimate)) => {
                    let warning = estimate.test_bytes == 0 || estimate.headroom != MemoryHeadroom::Within;
                    (self.language.memory_estimate(estimate), if warning { s.error } else { s.text_secondary })
                }
                Some(Err(reason)) => ((*reason).to_owned(), s.error),
                None if installed_gib.is_none() => (self.tr(P::InstalledCapacityUnavailable).into(), s.text_secondary),
                None if self.load.used_bytes().is_none() => (self.tr(P::AvailableMemoryUnknown).into(), s.text_secondary),
                None => (String::new(), s.text_secondary),
            };
            if let (Some((MemoryMode::TargetGiB, n)), Some(installed)) = (current, installed_gib)
                && n > installed
            {
                if !text.is_empty() {
                    text.push_str(" · ");
                }
                text.push_str(self.tr(P::TargetAboveInstalled));
                colour = s.error;
            }
            let arrow = if self.rounding_open { "▾" } else { "▸" };
            let toggle = title_button(s.button(Button::new(), format!("{arrow} {}", self.tr(P::Rounding)), ButtonStyle::Default))
                .automation_id("tmr-rounding-toggle")
                .grid_column(1)
                .on_click(context.callback(|()| Message::ToggleRounding));
            let estimate_line = Grid::new()
                .grid_row(1)
                .grid_column_span(3)
                .columns([GridLength::STAR, GridLength::Auto])
                .column_spacing(s.appearance.item_spacing)
                .children((
                    s.text().text(text).automation_id("tmr-memory-estimate").text_wrapping(TextWrapping::Wrap).foreground(brush(colour)),
                    toggle,
                ));
            items.push(keyed(3u64, estimate_line));
            if self.rounding_open {
                items.push(keyed(4u64, Border::new().grid_row(2).grid_column_span(3).content(self.rounding_controls(&args, context))));
                if let Some(Ok(estimate)) = estimate {
                    items.push(keyed(
                        5u64,
                        s.text()
                            .text(self.language.memory_rounding_details(&estimate))
                            .automation_id("tmr-rounding-details")
                            .text_wrapping(TextWrapping::Wrap)
                            .foreground(brush(s.text_secondary))
                            .grid_row(3)
                            .grid_column_span(3),
                    ));
                }
            }
        }
        let memory = Grid::new()
            .column_spacing(s.appearance.item_spacing)
            .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
            .rows([GridLength::Auto; 4])
            .keyed_children(items);
        let parameters = s
            .field(TextBox::new())
            .text(self.model.args.clone())
            .is_enabled(takes)
            .automation_name(self.tr(P::CliArgs))
            .placeholder_text(self.tr(P::Parameters))
            .on_text_changed(context.callback(|text: std::rc::Rc<str>| Message::Args(text.to_string())));
        let title = if self.model.session_over() { self.tr(P::NextRun) } else { self.tr(P::CliArgs) };
        StackPanel::new()
            .spacing(s.appearance.item_spacing)
            .children((primary, memory, self.cpu_controls(&args, context), s.text().text(title), s.native_surface(parameters)))
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn presets_keep_advanced_options_and_display_the_actual_memory_meaning() {
        let text = r#""config=C:\My plans\overnight.cfg" memory=50% test=Mem-* cycles=3 seed=9"#;
        assert_eq!(summary(&args_of(text), None), "overnight.cfg · test=Mem-* · reserve 50% available · cycles=3");
        assert_eq!(edit(text, "cycles", Some("10")), r#""config=C:\My plans\overnight.cfg" memory=50% test=Mem-* seed=9 cycles=10"#);
        let plan = edit(text, "plan", Some("quick"));
        assert_eq!(summary(&args_of(&plan), None), "Plan quick · test=Mem-* · reserve 50% available · cycles=3");
        assert_eq!(
            summary(&args_of(&edit(&plan, "memory", Some("50%-target"))), None),
            "Plan quick · test=Mem-* · target 50% total · cycles=3"
        );
    }

    #[test]
    fn manifest_caption_shows_the_plan_name_and_effective_cycles() {
        let mut recipe = tmr::manifest::Manifest::new("Cache tuning".into());
        recipe.run.cycles = 7;
        let text = "config=experiment-c9064dfa3973fa2a.tmrplan.json";
        assert_eq!(summary(&args_of(text), Some(&recipe)), "Cache tuning · cycles=7");
        assert_eq!(summary(&args_of(&edit(text, "cycles", Some("3"))), Some(&recipe)), "Cache tuning · cycles=3");
        assert_eq!(summary(&args_of("memory=8GiB-target"), Some(&recipe)), "Cache tuning · Unsaved plan · cycles=7 · target 8 GiB");
    }

    #[test]
    fn setup_memory_controls_round_trip_every_basis_and_unit() {
        use MemoryMode::*;
        for (spec, mode, n) in [
            ("20%", AvailablePercent, 20.),
            ("2GiB", AvailableGiB, 2.),
            ("2048MB", AvailableGiB, 2.),
            ("10%-from-available", AvailablePercent, 10.),
            ("8GiB-from-total", TotalGiB, 8.),
            ("64GiB-target", TargetGiB, 64.),
            ("12.5%-target", TargetPercent, 12.5),
            ("20%-from-total", TotalPercent, 20.),
            ("1000MB-from-available", AvailableGiB, 1e9 / (1u64 << 30) as f64),
        ] {
            let read = |value| memory_value(&[format!("memory={value}")], false);
            assert_eq!(read(spec), Some((mode, n)), "{spec}");
            assert_eq!(read(&mode.spec(n)), Some((mode, n)), "{spec}");
        }
        let inherited = r#""config=C:\My plans\overnight.cfg" cpus=4"#;
        assert_eq!(memory_value(&args_of(inherited), false), None);
        assert_eq!(memory_value(&[], true), None);
        let explicit = edit(inherited, "memory", Some(&TargetGiB.choice(None)));
        assert_eq!(memory_value(&args_of(&explicit), false), Some((TargetGiB, 8.)));
        assert_eq!(edit(&explicit, "memory", None), inherited);
        assert_eq!(TotalGiB.choice(Some((TargetGiB, 1.5))), "1.5GiB-from-total");
        assert_eq!(TargetPercent.choice(Some((TotalPercent, 12.5))), "12.5%-target");
        assert_eq!(memory_value(&[String::from("memory=typing")], false), None);
    }

    #[test]
    fn memory_slider_shows_exact_targets_and_uses_the_active_percentage_basis() {
        use MemoryMode::*;
        assert_eq!(TargetGiB.slider_max(Some(64.)), Some(64.));
        assert_eq!(AvailableGiB.slider_max(None), None);
        assert_eq!(TargetPercent.slider_max(None), Some(100.));
        assert_eq!(TargetGiB.readout(96.125, Some(64.), None), "96.125 GiB");
        assert_eq!(AvailablePercent.readout(12.5, Some(64.), Some(40.)), "12.5% · 5.00 GiB");
        assert_eq!(AvailablePercent.readout(12.5, Some(64.), None), "12.5%");
        assert_eq!(TargetPercent.readout(12.5, Some(64.), Some(40.)), "12.5% · 8.00 GiB");
    }

    #[test]
    fn rounding_menu_respects_block_limits_and_preserves_an_exact_custom_step() {
        let settings = tmr::frontend::preflight::SetupSettings::default();
        let args = args_of("largefloor=128MiB hugechunk=2GiB blkroundtarget=1920MiB");
        let request = settings.memory_request(&args).unwrap();
        let choices: Vec<_> = rounding_steps(Some(&request)).into_iter().map(step_label).collect();
        assert_eq!(choices, ["128 MiB", "256 MiB", "512 MiB", "1 GiB", "1920 MiB", "2 GiB"]);

        let invalid = "largefloor=128MiB blkroundtarget=32MiB";
        assert!(settings.memory_request(&args_of(invalid)).is_err());
        let repair = rounding_steps(None)[0];
        let repaired = edit(invalid, "blkroundtarget", Some(&step_label(repair).replace(' ', "")));
        assert_eq!(settings.memory_request(&args_of(&repaired)).unwrap().rounding().step_bytes, repair);
    }
}
