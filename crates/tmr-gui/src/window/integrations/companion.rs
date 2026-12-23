use tmr::frontend::{CompanionClass, CompanionPriority};

use super::*;

pub(crate) enum CompanionEdit {
    Start(bool),
    Close(bool),
    Priority(CompanionPriority),
    Refresh(Option<u32>),
}

impl CompanionEdit {
    pub(crate) fn apply(self, source: Companion, settings: &mut Integrations) {
        if !source.enabled(settings) {
            return;
        }
        let can_set_refresh = match source {
            Companion::Zen => settings.zen_sensors && settings.zen_transport == ZenTransport::NamedPipe,
            Companion::Libre => settings.lhm_start,
        };
        let (start, close, priority, refresh) = match source {
            Companion::Zen => {
                (&mut settings.zen_start, &mut settings.zen_close_on_exit, &mut settings.zen_priority, &mut settings.zen_interval_ms)
            }
            Companion::Libre => {
                (&mut settings.lhm_start, &mut settings.lhm_close_on_exit, &mut settings.lhm_priority, &mut settings.lhm_interval_ms)
            }
        };
        match self {
            Self::Start(on) => *start = on,
            Self::Close(on) if *start => *close = on,
            Self::Priority(class) if *start => *priority = class,
            Self::Refresh(ms) if can_set_refresh && ms.is_none_or(|value| source.valid_interval_ms(value)) => *refresh = ms,
            _ => {}
        }
    }
}

fn priority_label(lang: Language, choice: CompanionPriority, workers: Option<&[ThreadPriority]>) -> String {
    let class_name = |class| {
        lang.text(match class {
            CompanionClass::Idle => P::IdleProcess,
            CompanionClass::BelowNormal => P::BelowNormalProcess,
            CompanionClass::Normal => P::PriorityNormal,
            CompanionClass::AboveNormal => P::PriorityAboveNormal,
            CompanionClass::High => P::PriorityHigh,
            CompanionClass::Realtime => P::RealtimeProcess,
        })
    };
    if !choice.is_relative() {
        return class_name(choice.resolve(ThreadPriority::Normal)).to_owned();
    }
    let relative = format!("TMR {}", choice.as_str().trim_start_matches("tmr"));
    let mut names = Vec::new();
    for &worker in workers.unwrap_or_default() {
        let name = class_name(choice.resolve(worker));
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.is_empty() { relative } else { format!("{relative} ({})", names.join(", ")) }
}

pub(super) fn controls(
    s: Style<'_>, lang: Language, source: Companion, settings: &Integrations, workers: Option<&[ThreadPriority]>, editable: bool,
    edit: &Callback<Edit>,
) -> View {
    let (id, start, close, priority) = match source {
        Companion::Zen => ("zen", settings.zen_start, settings.zen_close_on_exit, settings.zen_priority),
        Companion::Libre => ("lhm", settings.lhm_start, settings.lhm_close_on_exit, settings.lhm_priority),
    };
    let enabled = editable && source.enabled(settings);
    let label = |phrase| s.text().text(lang.text(phrase)).text_wrapping(TextWrapping::Wrap);
    let switch = |key, name, checked, available, change: fn(bool) -> CompanionEdit| {
        let edit = edit.clone();
        switch_row(
            s,
            lang.text(name),
            ToggleSwitch::new()
                .automation_id(format!("tmr-{id}-{key}"))
                .is_on(checked)
                .is_enabled(available)
                .on_toggled(move |on| edit.call(Edit::Companion(source, change(on)))),
        )
    };
    let mut rows = vec![keyed("start", switch("start", P::StartWithTmr, start, enabled, CompanionEdit::Start))];
    if start {
        rows.push(keyed("close", switch("close", P::CloseOnTmrExit, close, enabled, CompanionEdit::Close)));
        let edit = edit.clone();
        let combo = ComboBox::new()
            .automation_id(format!("tmr-{id}-priority"))
            .automation_name(lang.text(P::CompanionPriority))
            .is_enabled(enabled)
            .items_source(CompanionPriority::OPTIONS.map(|choice| priority_label(lang, choice, workers)))
            .selected_index(CompanionPriority::OPTIONS.iter().position(|&choice| choice == priority).expect("listed priority"))
            .on_selection_changed(move |i: Option<usize>| {
                if let Some(&priority) = i.and_then(|index| CompanionPriority::OPTIONS.get(index)) {
                    edit.call(Edit::Companion(source, CompanionEdit::Priority(priority)));
                }
            });
        rows.push(keyed("priority", settings_row(s, label(P::CompanionPriority), s.native_surface(combo))));
        let help = match priority {
            choice if choice.is_relative() => Some(P::RelativePriorityHelp),
            CompanionPriority::Realtime => Some(P::RealtimeProcessHelp),
            _ => None,
        };
        if let Some(help) = help {
            rows.push(keyed("priority-help", label(help)));
        }
    }
    match source {
        Companion::Zen if settings.zen_transport == ZenTransport::NamedPipe => {
            let editable_rate = enabled && settings.zen_sensors;
            let custom = settings.zen_interval_ms;
            let default_ms = settings.sample_seconds as u32 * 1000;
            let changed = edit.clone();
            let selector = ComboBox::new()
                .automation_name(lang.text(P::ProviderRefresh))
                .automation_id("tmr-zen-refresh")
                .is_enabled(editable_rate)
                .items_source([lang.text(P::MatchTmrInterval), lang.text(P::CustomRefresh)])
                .selected_index(usize::from(custom.is_some()))
                .on_selection_changed(move |index: Option<usize>| {
                    let value = match index {
                        Some(0) => None,
                        Some(1) => Some(custom.unwrap_or(default_ms)),
                        _ => return,
                    };
                    changed.call(Edit::Companion(source, CompanionEdit::Refresh(value)));
                });
            rows.push(keyed("refresh", settings_row(s, label(P::ProviderRefresh), s.native_surface(selector))));
            if let Some(ms) = custom {
                let changed = edit.clone();
                let interval = NumberBox::new()
                    .automation_name(lang.text(P::RefreshMilliseconds))
                    .automation_id("tmr-zen-refresh-ms")
                    .is_enabled(editable_rate)
                    .minimum(1000.)
                    .maximum(60000.)
                    .small_change(100.)
                    .spin_button_placement_mode(NumberBoxSpinButtonPlacementMode::Inline)
                    .value(f64::from(ms))
                    .on_value_changed(move |value: Option<f64>| {
                        if let Some(ms) = value.filter(|n| n.is_finite()) {
                            changed.call(Edit::Companion(source, CompanionEdit::Refresh(Some(ms.round() as u32))));
                        }
                    });
                rows.push(keyed("milliseconds", settings_row(s, label(P::RefreshMilliseconds), s.native_surface(interval))));
            }
        }
        Companion::Libre if start => {
            let changed = edit.clone();
            let selector = ComboBox::new()
                .automation_name(lang.text(P::ProviderRefresh))
                .automation_id("tmr-lhm-refresh")
                .is_enabled(enabled)
                .items_source(
                    std::iter::once(lang.text(P::MatchTmrInterval).to_owned())
                        .chain(Integrations::LHM_INTERVALS_MS.map(|ms| format!("{ms} ms")))
                        .collect::<Vec<_>>(),
                )
                .selected_index(
                    settings
                        .lhm_interval_ms
                        .and_then(|ms| Integrations::LHM_INTERVALS_MS.iter().position(|&t| t == ms))
                        .map_or(0, |i| i + 1),
                )
                .on_selection_changed(move |index: Option<usize>| match index {
                    Some(0) => changed.call(Edit::Companion(source, CompanionEdit::Refresh(None))),
                    Some(i) => {
                        if let Some(&ms) = Integrations::LHM_INTERVALS_MS.get(i - 1) {
                            changed.call(Edit::Companion(source, CompanionEdit::Refresh(Some(ms))));
                        }
                    }
                    None => {}
                });
            rows.push(keyed("refresh", settings_row(s, label(P::ProviderRefresh), s.native_surface(selector))));
            rows.push(keyed("refresh-help", label(P::LhmLaunchIntervalHelp)));
        }
        _ => {}
    }
    StackPanel::new().spacing(s.appearance.item_spacing).keyed_children(rows).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_priority_labels_follow_the_plan_and_preserve_the_choice_when_preview_expires() {
        use ThreadPriority::{AboveNormal, High, Normal};
        let mut settings = Integrations { lhm_start: true, ..Default::default() };
        let chosen = CompanionPriority::OPTIONS.iter().position(|&v| v == CompanionPriority::TwoAbove).unwrap();
        CompanionEdit::Priority(CompanionPriority::OPTIONS[chosen]).apply(Companion::Libre, &mut settings);
        let labels = |workers| CompanionPriority::OPTIONS.map(|choice| priority_label(Language::English, choice, workers));
        assert_eq!(labels(Some(&[Normal]))[chosen], "TMR +2 (High)");
        assert_eq!(labels(Some(&[Normal, High]))[chosen], "TMR +2 (High)");
        let choice = CompanionPriority::OneAbove;
        assert_eq!(priority_label(Language::English, choice, Some(&[Normal, AboveNormal, High])), "TMR +1 (Above normal, High)");
        assert_eq!(labels(None)[chosen], "TMR +2");
        assert_eq!(settings.lhm_priority, CompanionPriority::TwoAbove);
        assert_eq!(priority_label(Language::English, CompanionPriority::Realtime, None), "Realtime");
    }

    #[test]
    fn only_an_active_launch_or_pipe_session_accepts_its_refresh_controls() {
        let mut settings = Integrations { zen_transport: ZenTransport::NamedPipe, ..Default::default() };
        CompanionEdit::Refresh(Some(1250)).apply(Companion::Zen, &mut settings);
        assert_eq!(settings.zen_interval_ms, Some(1250));
        settings.zen_transport = ZenTransport::File;
        CompanionEdit::Refresh(None).apply(Companion::Zen, &mut settings);
        assert_eq!(settings.zen_interval_ms, Some(1250), "switching to file keeps the saved pipe interval");

        CompanionEdit::Refresh(Some(250)).apply(Companion::Libre, &mut settings);
        assert_eq!(settings.lhm_interval_ms, None);
        CompanionEdit::Start(true).apply(Companion::Libre, &mut settings);
        CompanionEdit::Refresh(Some(250)).apply(Companion::Libre, &mut settings);
        CompanionEdit::Refresh(Some(3000)).apply(Companion::Libre, &mut settings);
        assert_eq!(settings.lhm_interval_ms, Some(250), "an unsupported update interval preserves the previous choice");
        CompanionEdit::Close(false).apply(Companion::Libre, &mut settings);
        CompanionEdit::Start(false).apply(Companion::Libre, &mut settings);
        assert!(!settings.lhm_close_on_exit);
        assert!(settings.zen_close_on_exit);
    }
}
