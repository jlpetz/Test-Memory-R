use super::*;
use crate::model::{args_of, args_text};

pub(super) const INHERIT: &str = "Use run default";
const RESERVE: &str = "Reserve % of available";
const TARGET: &str = "Target % of total";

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

/// The slider edits only whole percentages it can represent exactly. All other CLI settings remain editable in the text box.
fn percentage(args: &[String]) -> Option<(&'static str, u8)> {
    let Some(value) = setting(args, "memory") else {
        if setting(args, "config").is_some() {
            return None;
        }
        return Some((RESERVE, if args.iter().any(|a| a == "--quick-test") { 60 } else { 10 }));
    };
    let value = value.to_ascii_lowercase();
    let (n, mode) = value.split_once('%')?;
    let kind = match mode {
        "" | "-from-available" => RESERVE,
        "-target" => TARGET,
        _ => return None,
    };
    n.parse::<u8>().ok().filter(|n| *n <= 100).map(|n| (kind, n))
}

fn summary(text: &str) -> String {
    let args = args_of(text);
    let config = setting(&args, "config");
    let mut parts = Vec::new();
    if let Some(file) = config {
        parts.push(std::path::Path::new(file).file_name().map_or_else(|| file.to_owned(), |s| s.to_string_lossy().into_owned()));
    }
    if let Some(plan) = setting(&args, "plan") {
        parts.push(format!("Plan {plan}"));
    } else if args.iter().any(|a| a == "--quick-test") {
        parts.push("Quick test".into());
    } else if let Some(mode) = args.iter().find(|a| matches!(a.as_str(), "--ram-latency" | "--cache-latency")) {
        parts.push(mode.trim_start_matches('-').into());
    } else if config.is_none() && setting(&args, "test").is_none() {
        parts.push("Plan stability".into());
    }
    for key in ["test", "memory", "cputype", "cpus", "skip-cores", "cycles", "duration", "errors"] {
        if let Some(value) = setting(&args, key) {
            let part = if key == "memory" {
                percentage(&args).map(|(mode, n)| if mode == RESERVE { format!("reserve {n}% free") } else { format!("target {n}% total") })
            } else {
                None
            };
            parts.push(part.unwrap_or_else(|| format!("{key}={value}")));
        }
    }
    parts.join(" · ")
}

impl Window {
    pub(super) fn preset_menu(&self, context: &ViewContext<Self>, parameter: &'static str, label: String, choices: &[&str]) -> View {
        let items = std::iter::once(INHERIT).chain(choices.iter().copied()).map(|value| MenuItem::item(value, value));
        let select = context.callback(move |key: Key| Message::Preset(parameter, key.as_str().expect("preset menu uses text keys").into()));
        self.style().button_when(Button::new(), format!("{label} ▾"), ButtonStyle::Default, self.can_edit()).menu(Menu::new(items, select))
    }

    pub(super) fn apply_preset(&mut self, key: &'static str, value: &str) {
        if let Some(value) = self.cpu_setup.preset_value(key, value) {
            self.model.args = edit(&self.model.args, key, Some(&value));
        } else if key == "memory" && matches!(value, RESERVE | TARGET) {
            let args = args_of(&self.model.args);
            let percent = percentage(&args).map_or(if value == TARGET { 50 } else { 10 }, |(_, n)| n);
            self.set_memory(value, percent);
        } else {
            self.model.args = edit(&self.model.args, key, (value != INHERIT).then_some(value));
        }
    }

    fn set_memory(&mut self, mode: &str, n: u8) {
        let suffix = if mode == TARGET { "target" } else { "from-available" };
        self.model.args = edit(&self.model.args, "memory", Some(&format!("{n}%-{suffix}")));
    }

    pub(super) fn memory_percent(&mut self, n: u8) -> bool {
        if let Some((mode, old)) = percentage(&args_of(&self.model.args))
            && old != n
        {
            self.set_memory(mode, n);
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
            .on_click(context.callback(|()| Message::ToggleConfig))
            .into()
    }

    pub(super) fn config_caption(&self) -> View {
        let text = if self.demo.is_some() {
            format!("{} · {}: 3 · {}: 1", self.tr(P::Simulated), self.tr(P::Steps), self.tr(P::Cycles))
        } else {
            let caption = summary(self.model.started_args.as_deref().unwrap_or(&self.model.args));
            if self.model.session_over() { format!("{} · {caption}", self.tr(P::LastRun)) } else { caption }
        };
        self.style()
            .text()
            .text(&text)
            .text_trimming(TextTrimming::CharacterEllipsis)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(1)
            .tooltip(text)
    }

    pub(super) fn config_panel(&self, context: &ViewContext<Self>) -> View {
        if !self.config_open || self.demo.is_some() {
            return Border::new().into();
        }
        let args = args_of(&self.model.args);
        let s = self.style();
        let takes = self.can_edit();
        let plan_name = setting(&args, "plan").unwrap_or_else(|| {
            if setting(&args, "config").is_some() {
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
                .on_click(context.callback(|()| Message::LoadConfig)),
            self.preset_menu(context, "cycles", preset("cycles", self.tr(P::Cycles)), &["1", "3", "5", "10"]),
            self.preset_menu(context, "errors", preset("errors", self.tr(P::Errors)), &["log", "halt", "halt:10", "halt:100"]),
        ));
        let pct = percentage(&args);
        let memory = pct
            .map_or_else(|| format!("Memory: {}", setting(&args, "memory").unwrap_or("run default")), |(mode, n)| format!("{mode}: {n}%"));
        let label = self.preset_menu(context, "memory", memory, &[RESERVE, TARGET]);
        let mut items = vec![keyed(0u64, label)];
        if let Some((mode, n)) = pct {
            items.push(keyed(
                1u64,
                s.native_surface(
                    Slider::new()
                        .minimum(0.)
                        .maximum(100.)
                        .step_frequency(1.)
                        .value(f64::from(n))
                        .is_enabled(takes)
                        .automation_name(mode)
                        .on_value_changed(context.callback(|n: f64| Message::MemoryPercent(n.round() as u8))),
                )
                .grid_column(1),
            ));
        }
        if takes && let Some(estimate) = self.cpu_setup.memory_estimate(self.load) {
            let (text, colour) = match estimate {
                Ok(estimate) => {
                    (self.language.memory_estimate(&estimate), if estimate.shortfall_bytes > 0 { s.error } else { s.text_secondary })
                }
                Err(reason) => (reason.to_owned(), s.error),
            };
            items.push(keyed(
                2u64,
                s.text().text(text).text_wrapping(TextWrapping::Wrap).foreground(brush(colour)).grid_row(1).grid_column_span(2),
            ));
        }
        let memory = Grid::new()
            .column_spacing(s.appearance.item_spacing)
            .columns([GridLength::Auto, GridLength::STAR])
            .rows([GridLength::Auto, GridLength::Auto])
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
        assert_eq!(summary(text), "overnight.cfg · test=Mem-* · reserve 50% free · cycles=3");
        assert_eq!(edit(text, "cycles", Some("10")), r#""config=C:\My plans\overnight.cfg" memory=50% test=Mem-* seed=9 cycles=10"#);
        let plan = edit(text, "plan", Some("quick"));
        assert_eq!(summary(&plan), "Plan quick · test=Mem-* · reserve 50% free · cycles=3");
        assert_eq!(summary(&edit(&plan, "memory", Some("50%-target"))), "Plan quick · test=Mem-* · target 50% total · cycles=3");
        for spec in ["8GiB-target", "12.5%-target", "20%-from-total"] {
            assert_eq!(percentage(&[format!("memory={spec}")]), None);
        }
    }
}
