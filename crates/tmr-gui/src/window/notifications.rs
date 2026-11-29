//! Per-account notification settings. The window's gate controls current and queued work while the master preference waits for the final feed.

use std::sync::{Mutex, MutexGuard, PoisonError};

use tmr::frontend::RunStatus;
use tmr::notification_settings::{AUDIO_PICKER_PATTERN, EventSettings, NotificationSettings, SoundChoice};
use tmr::session::NotificationGate;

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trigger {
    FirstError,
    End,
}

impl Trigger {
    fn title(self) -> P {
        match self {
            Self::FirstError => P::NotifyFirstError,
            Self::End => P::NotifyEnd,
        }
    }

    fn settings(self, profile: &NotificationSettings) -> &EventSettings {
        match self {
            Self::FirstError => &profile.first_error,
            Self::End => &profile.end,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Sound,
    Command,
}

enum Change {
    Sound(SoundChoice),
    Command(Option<PathBuf>),
}

pub(crate) enum Edit {
    BuiltIn(Trigger),
    TurnOff(Trigger, Target),
    Browse(Trigger, Target),
    Chosen(Trigger, Target, Result<Vec<PathBuf>, String>),
    Play(Trigger),
    Played(Result<(), String>),
    Reset,
}

// The window and its owner share the last requested master value. Only the window edits or flushes it until the window is destroyed.
#[derive(Clone, Default)]
pub(crate) struct PendingMaster(Arc<Mutex<Option<bool>>>);

impl PartialEq for PendingMaster {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl PendingMaster {
    fn set(&self, enabled: bool) {
        *self.value() = Some(enabled);
    }

    fn value(&self) -> MutexGuard<'_, Option<bool>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn clear(&self) {
        *self.value() = None;
    }

    pub(crate) fn flush(&self) -> Result<Option<NotificationSettings>, String> {
        self.flush_with(|on| NotificationSettings::update(|profile| profile.enabled = on))
    }

    fn flush_with<T>(&self, write: impl FnOnce(bool) -> Result<T, String>) -> Result<Option<T>, String> {
        let Some(on) = *self.value() else { return Ok(None) };
        let result = write(on)?;
        self.clear();
        Ok(Some(result))
    }
}

#[derive(Default)]
pub(super) struct Page {
    pub(super) active: bool,
    profile: Option<NotificationSettings>,
    error: Option<String>,
    picking: Option<(Trigger, Target)>,
    playing: Option<Trigger>,
    gate: NotificationGate,
    running: bool,
    pending: PendingMaster,
}

impl Page {
    pub(super) fn load(pending: PendingMaster) -> Self {
        let mut page = Self { pending, ..Default::default() };
        page.reload();
        page
    }

    pub(super) fn set_master(&mut self, enabled: bool) {
        if (self.profile.is_none() && !self.running) || enabled == self.gate.enabled() {
            return;
        }
        self.gate.set_enabled(enabled);
        self.pending.set(enabled);
        if !self.running {
            self.flush_master();
        }
    }

    pub(super) fn start_run(&mut self) -> NotificationGate {
        self.reload();
        self.running = true;
        self.gate.clone()
    }

    pub(super) fn run_ended(&mut self) {
        self.running = false;
        self.reload();
    }

    fn flush_master(&mut self) {
        match self.pending.flush() {
            Ok(Some(profile)) => {
                self.profile = Some(profile);
                self.error = None;
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!("Could not save the notifications switch: {error}");
                self.error = Some(error);
            }
        }
    }

    pub(super) fn reload(&mut self) {
        match NotificationSettings::load() {
            Ok(profile) => {
                self.profile = Some(profile);
                self.error = None;
            }
            Err(error) => {
                self.profile = None;
                self.error = Some(error);
            }
        }
        if !self.running {
            self.flush_master();
            self.gate.set_enabled(self.pending.value().unwrap_or_else(|| self.profile.as_ref().is_some_and(|p| p.enabled)));
        }
    }

    fn save(&mut self, trigger: Trigger, change: Change) {
        match NotificationSettings::update(|profile| {
            let event = match trigger {
                Trigger::FirstError => &mut profile.first_error,
                Trigger::End => &mut profile.end,
            };
            match change {
                Change::Sound(sound) => event.sound = sound,
                Change::Command(path) => event.command = path,
            }
        }) {
            Ok(profile) => {
                if !self.running && self.pending.value().is_none() {
                    self.gate.set_enabled(profile.enabled);
                }
                self.profile = Some(profile);
                self.error = None;
            }
            Err(error) => {
                self.reload();
                self.error = Some(error);
            }
        }
    }

    pub(super) fn content(&self, language: Language, elevated: bool, on_edit: Callback<Edit>) -> View {
        let scope = language.text(if elevated { P::NotifyAdminProfile } else { P::NotifyAccountProfile });
        let mut rows = vec![(0u64, TextBlock::new().text(scope).text_wrapping(TextWrapping::Wrap).into())];
        if self.running {
            rows.push((5, TextBlock::new().text(language.text(P::NotifyRunning)).text_wrapping(TextWrapping::Wrap).into()));
        }
        if let Some(error) = &self.error {
            rows.push((1, selectable_dialog_text(error)));
        }
        if let Some(profile) = &self.profile {
            for (i, trigger) in [Trigger::FirstError, Trigger::End].into_iter().enumerate() {
                rows.push((2 + i as u64, self.event_controls(trigger, trigger.settings(profile), language, &on_edit)));
            }
        } else {
            rows.push((
                4,
                Button::new()
                    .is_enabled(!self.running)
                    .on_click(move || {
                        let _ = on_edit.call(Edit::Reset);
                    })
                    .content(language.text(P::NotifyReset)),
            ));
        }
        ScrollViewer::new()
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(StackPanel::new().spacing(12.).keyed_children(rows))
    }

    fn event_controls(&self, trigger: Trigger, event: &EventSettings, language: Language, on_edit: &Callback<Edit>) -> View {
        let title = language.text(trigger.title());
        let action = |label: P, enabled: bool, edit: fn(Trigger) -> Edit| {
            let on_edit = on_edit.clone();
            let text = language.text(label);
            Button::new()
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .automation_name(format!("{title} · {text}"))
                .is_enabled(enabled && self.picking.is_none())
                .on_click(move || {
                    let _ = on_edit.call(edit(trigger));
                })
                .content(TextBlock::new().text(text).text_wrapping(TextWrapping::Wrap))
        };
        let pair = |left: View, right: View| {
            Grid::new()
                .columns([GridLength::STAR, GridLength::STAR])
                .column_spacing(6.)
                .children((left, Border::new().grid_column(1).content(right)))
        };
        let off = language.text(P::NotifyOff);
        let sound = match &event.sound {
            SoundChoice::Off => off.into(),
            SoundChoice::BuiltIn => language.text(P::NotifyBuiltIn).into(),
            SoundChoice::File(path) => path.display().to_string(),
        };
        let command = event.command.as_ref().map_or_else(|| off.to_owned(), |path| path.display().to_string());
        let heading = TextBlock::new().font_size(17.).font_weight(FontWeight::SEMI_BOLD).text(title);
        let label = |key: P, value: &str| selectable_dialog_text(&format!("{} · {value}", language.text(key)));
        let mut rows: Vec<(u64, View)> = vec![
            (0, heading.into()),
            (1, label(P::NotifySound, &sound)),
            (
                2,
                pair(
                    action(P::NotifyBuiltIn, event.sound != SoundChoice::BuiltIn, Edit::BuiltIn),
                    action(P::NotifyChooseSound, true, |t| Edit::Browse(t, Target::Sound)),
                ),
            ),
        ];
        if event.sound != SoundChoice::Off {
            let play = match (self.playing, trigger) {
                (Some(active), _) if active == trigger => P::NotifyPlaying,
                (_, Trigger::FirstError) => P::NotifyPlay,
                (_, Trigger::End) if event.sound == SoundChoice::BuiltIn => P::NotifyPlayPass,
                (_, Trigger::End) => P::NotifyPlay,
            };
            rows.push((
                3,
                pair(
                    action(P::NotifySoundOff, true, |t| Edit::TurnOff(t, Target::Sound)),
                    action(play, self.playing.is_none(), Edit::Play),
                ),
            ));
        }
        rows.push((4, label(P::NotifyCommand, &command)));
        rows.push((
            5,
            pair(
                action(P::NotifyChooseCommand, true, |t| Edit::Browse(t, Target::Command)),
                action(P::NotifyCommandOff, event.command.is_some(), |t| Edit::TurnOff(t, Target::Command)),
            ),
        ));
        StackPanel::new().spacing(5.).keyed_children(rows)
    }
}

impl Window {
    pub(super) fn edit_notification(&mut self, edit: Edit, context: &ComponentContext<Self>) {
        let open = self.settings_open && self.notifications.active && self.demo.is_none();
        let page = &mut self.notifications;
        match edit {
            Edit::Played(result) => {
                page.playing = None;
                if let Err(error) = result {
                    if !open {
                        self.model.errors.push(error.clone());
                    }
                    page.error = Some(error);
                }
            }
            Edit::Chosen(trigger, target, result) => {
                if page.picking != Some((trigger, target)) {
                    return;
                }
                page.picking = None;
                if open {
                    match result {
                        Ok(paths) => {
                            if let Some(path) = paths.into_iter().next() {
                                let change = match target {
                                    Target::Sound => Change::Sound(SoundChoice::File(path)),
                                    Target::Command => Change::Command(Some(path)),
                                };
                                page.save(trigger, change);
                            }
                        }
                        Err(error) => page.error = Some(error),
                    }
                }
            }
            Edit::Reset if open && !page.running && page.profile.is_none() => match NotificationSettings::default().save() {
                Ok(()) => {
                    page.pending.clear();
                    page.gate.set_enabled(false);
                    page.reload();
                }
                Err(error) => page.error = Some(error),
            },
            _ if !open || page.profile.is_none() || page.picking.is_some() => {}
            Edit::BuiltIn(trigger) => page.save(trigger, Change::Sound(SoundChoice::BuiltIn)),
            Edit::TurnOff(trigger, target) => page.save(trigger, match target {
                Target::Sound => Change::Sound(SoundChoice::Off),
                Target::Command => Change::Command(None),
            }),
            Edit::Browse(trigger, target) => {
                let event = trigger.settings(page.profile.as_ref().expect("profile is loaded while editing"));
                let (title, pattern, previous) = match target {
                    Target::Sound => (P::NotifyChooseSound, AUDIO_PICKER_PATTERN, match &event.sound {
                        SoundChoice::File(path) => Some(path),
                        _ => None,
                    }),
                    Target::Command => (P::NotifyChooseCommand, "*.exe;*.ps1", event.command.as_ref()),
                };
                let title = self.language.text(title);
                let folder = previous.and_then(|path| path.parent()).unwrap_or_else(|| tmr::home::dir()).to_owned();
                let filter = if target == Target::Sound { self.language.text(P::NotifyAudioFiles) } else { title };
                let ask = Open { title, filter: (filter, pattern), folder, multiple: false };
                page.picking = Some((trigger, target));
                let owner = dialogs::owner();
                context.spawn_background(move |_| Message::Notification(Edit::Chosen(trigger, target, dialogs::open(owner, ask))));
            }
            Edit::Play(trigger) if page.playing.is_none() => {
                let sound = &trigger.settings(page.profile.as_ref().expect("profile is loaded while editing")).sound;
                if *sound != SoundChoice::Off {
                    let sound = sound.clone();
                    page.playing = Some(trigger);
                    page.error = None;
                    context.spawn_background(move |_| {
                        let status = (trigger == Trigger::End).then_some(RunStatus::Passed);
                        Message::Notification(Edit::Played(tmr::frontend::preview_notification_sound(sound, status)))
                    });
                }
            }
            Edit::Play(_) | Edit::Reset => {}
        }
    }

    pub(super) fn notification_switch(&self, context: &ViewContext<Self>, compact: bool) -> View {
        let demo = self.demo.as_ref();
        let scope = demo.map(|_| self.demo_generation);
        self.notifications.switch(
            self.language,
            demo.map(replay::Demo::notifications_enabled),
            compact,
            context.callback(move |on| Message::NotificationMaster(scope, on)),
        )
    }
}

impl Page {
    fn switch(&self, language: Language, demo: Option<bool>, compact: bool, change: impl IntoPayloadCallback<bool>) -> View {
        let label = language.text(if demo.is_some() { P::DemoNotifications } else { P::NotificationMaster });
        let switch = ToggleSwitch::new()
            .is_enabled(demo.is_some() || self.running || self.profile.is_some())
            .is_on(demo.unwrap_or_else(|| self.gate.enabled()))
            .on_toggled(change);
        if compact {
            StackPanel::new()
                .max_width(108.)
                .children((TextBlock::new().text(label).font_size(12.).text_wrapping(TextWrapping::Wrap), switch.automation_name(label)))
        } else {
            switch_row(label, switch)
        }
    }
}

pub(super) fn notification_page(master: View, controls: View) -> View {
    Grid::new().rows([GridLength::Auto, GridLength::STAR]).row_spacing(8.).children((master, Border::new().grid_row(1).content(controls)))
}

/// Keep both tabs visible above the scrollable page, including in a short window.
pub(super) fn settings_pages(
    language: Language, notifications: bool, select: impl IntoPayloadCallback<Option<String>>, page: View,
) -> View {
    let items = [P::GeneralSettings, P::RunNotifications]
        .into_iter()
        .enumerate()
        .map(|(i, key)| (i as u64, View::from(SelectorBarItem::new().text(language.text(key)).is_selected((i == 1) == notifications))));
    let tabs = SelectorBar::new().on_selected_text_changed(select).collection_slot(SelectorBarSlot::Items, items);
    Grid::new().row_spacing(8.).rows([GridLength::Auto, GridLength::STAR]).children((tabs, Border::new().grid_row(1).content(page)))
}

#[cfg(test)]
mod tests {
    use windows_reactor::test::{Command, PropertyId, PropertyValue, Pump, RecordingRuntime};

    use super::*;

    #[test]
    fn flips_affect_the_run_immediately_and_the_last_one_survives_close_and_save_failure() {
        let mut page = Page { profile: Some(NotificationSettings::default()), running: true, ..Default::default() };
        let runtime = page.gate.clone();
        let close = page.pending.clone();
        for enabled in [true, false, true] {
            page.set_master(enabled);
            assert_eq!(runtime.enabled(), enabled);
            assert_eq!(*close.value(), Some(enabled));
            assert!(!page.profile.as_ref().unwrap().enabled);
        }
        drop(page);
        assert!(close.flush_with::<()>(|_| Err("disk full".into())).is_err());
        assert_eq!(close.flush_with(Ok), Ok(Some(true)));
        assert_eq!(close.flush_with::<()>(|_| panic!("already saved")), Ok(None));
    }

    #[test]
    fn header_and_settings_share_the_switch_in_compact_and_wide_windows_and_the_demo_has_its_own_state() {
        let mut page = Page { profile: Some(NotificationSettings::default()), running: true, ..Default::default() };
        for (width, enabled, demo) in [(720., false, None), (1200., true, None), (720., true, Some(false)), (1200., false, Some(true))] {
            page.set_master(enabled);
            let toggle = |compact| page.switch(Language::English, demo, compact, |_| {});
            let meters = resources::meter_controls(0, TextBlock::new().text("CPU / Free").into(), toggle(true));
            let content = notification_page(toggle(false), TextBlock::new().text("Actions").into());
            let dialog = ContentDialog::new().is_open(true).content(settings_pages(Language::English, true, |_| {}, content));
            let mut runtime = RecordingRuntime::default();
            runtime.record_commands(true);
            let mut pump = Pump::new(runtime);
            pump.mount_view(Grid::new().width(width).children((meters, dialog))).unwrap();
            let switches: Vec<_> = pump
                .runtime()
                .commands()
                .iter()
                .flatten()
                .filter_map(|command| match command {
                    Command::SetProperty { property: PropertyId::ToggleSwitchIsOn, value: PropertyValue::Bool(on), .. } => Some(*on),
                    _ => None,
                })
                .collect();
            assert_eq!(switches, [demo.unwrap_or(enabled); 2]);
            assert_eq!(page.gate.enabled(), enabled);
        }
    }

    // Dialog content has stricter structural limits than a normal Reactor view. Exercise switching pages while the native dialog is open.
    #[test]
    fn settings_opens_run_notifications_and_shows_saved_actions_and_preview_state() {
        let dialog = |language, page: Option<&Page>| {
            let body = match page {
                None => TextBlock::new().text("General preferences").into(),
                Some(page) => page.content(language, true, Callback::new(|_| {})),
            };
            let pages = settings_pages(language, page.is_some(), |_| {}, body);
            Grid::new().children((ContentDialog::new().is_open(true).content(pages),))
        };
        let mut pump = Pump::new(RecordingRuntime::default());
        pump.mount_view(dialog(Language::English, None)).unwrap();
        let mut page = Page { profile: Some(NotificationSettings::default()), ..Default::default() };
        pump.update_view(dialog(Language::English, Some(&page))).unwrap();
        page.profile = Some(NotificationSettings {
            enabled: true,
            first_error: EventSettings {
                sound: SoundChoice::File(r"C:\TMR alerts\alarm.mp3".into()),
                command: Some(r"C:\Hooks\first.ps1".into()),
            },
            end: EventSettings { sound: SoundChoice::BuiltIn, command: None },
        });
        page.playing = Some(Trigger::End);
        pump.update_view(dialog(Language::English, Some(&page))).unwrap();
        page.profile = None;
        page.error = Some("The notification settings could not be read.".into());
        pump.update_view(dialog(Language::Japanese, Some(&page))).unwrap();
        pump.update_view(dialog(Language::Japanese, None)).unwrap();
    }
}
