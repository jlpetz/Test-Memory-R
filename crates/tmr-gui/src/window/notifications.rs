//! Per-account notification settings. The window's gate controls current and queued work while the master preference waits for the final feed.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use tmr::frontend::RunStatus;
use tmr::notification_settings::{AUDIO_PICKER_PATTERN, NotificationSettings, SoundChoice};
use tmr::session::NotificationGate;

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SoundSlot {
    FirstError,
    End,
    Passed,
    Failed,
}

impl SoundSlot {
    fn title(self) -> P {
        match self {
            Self::FirstError => P::NotifyFirstError,
            Self::End => P::NotifyEnd,
            Self::Passed => P::Passed,
            Self::Failed => P::Failed,
        }
    }

    fn chosen(self, profile: &NotificationSettings) -> Option<&SoundChoice> {
        match self {
            Self::FirstError => Some(&profile.first_error.sound),
            Self::End => Some(&profile.end.sound),
            Self::Passed => profile.pass_sound.as_ref(),
            Self::Failed => profile.fail_sound.as_ref(),
        }
    }

    fn set(self, profile: &mut NotificationSettings, choice: Option<SoundChoice>) {
        match (self, choice) {
            (Self::FirstError, Some(sound)) => profile.first_error.sound = sound,
            (Self::End, Some(sound)) => profile.end.sound = sound,
            (Self::Passed, sound) => profile.pass_sound = sound,
            (Self::Failed, sound) => profile.fail_sound = sound,
            (Self::FirstError | Self::End, None) => (),
        }
    }

    fn preview(self, profile: &NotificationSettings) -> (&SoundChoice, Option<RunStatus>) {
        // An interrupted run always uses the common end sound, even with both verdicts customized.
        let status = match self {
            Self::FirstError => return (&profile.first_error.sound, None),
            Self::End => RunStatus::Interrupted,
            Self::Passed => RunStatus::Passed,
            Self::Failed => RunStatus::Failed,
        };
        (profile.end_sound(status), Some(status))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Sound(SoundSlot),
    FirstCommand,
    EndCommand,
}

impl Target {
    fn path(self, profile: &NotificationSettings) -> Option<&Path> {
        match self {
            Self::Sound(slot) => match slot.chosen(profile) {
                Some(SoundChoice::File(path)) => Some(path),
                _ => None,
            },
            Self::FirstCommand => profile.first_error.command.as_deref(),
            Self::EndCommand => profile.end.command.as_deref(),
        }
    }

    fn set_file(self, profile: &mut NotificationSettings, path: Option<PathBuf>) {
        match self {
            Self::Sound(slot) => slot.set(profile, Some(path.map_or(SoundChoice::Off, SoundChoice::File))),
            Self::FirstCommand => profile.first_error.command = path,
            Self::EndCommand => profile.end.command = path,
        }
    }
}

#[derive(Clone)]
pub(crate) enum Edit {
    Choose(SoundSlot, Option<SoundChoice>),
    Clear(Target),
    Browse(Target),
    Chosen(Target, Result<Vec<PathBuf>, String>),
    Play(SoundSlot),
    Played(Result<(), String>),
    Reset,
}

// The window and its owner share the last requested master value. Only the window edits or flushes it until the window is destroyed.
#[derive(Clone, Default)]
pub(crate) struct PendingMaster(Arc<Mutex<Option<MasterChange>>>);

struct MasterChange {
    enabled: bool,
    generation: Option<String>,
}

impl PartialEq for PendingMaster {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl PendingMaster {
    fn set(&self, enabled: bool, generation: Option<String>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(MasterChange { enabled, generation });
    }

    fn value(&self) -> Option<bool> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).as_ref().map(|change| change.enabled)
    }

    fn clear(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub(crate) fn flush(&self) -> Result<Option<NotificationSettings>, String> {
        self.flush_with(NotificationSettings::set_enabled_if_current)
    }

    fn flush_with<T>(&self, write: impl FnOnce(Option<&str>, bool) -> Result<T, String>) -> Result<Option<T>, String> {
        let mut pending = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(change) = pending.as_ref() else { return Ok(None) };
        let result = write(change.generation.as_deref(), change.enabled)?;
        *pending = None;
        Ok(Some(result))
    }
}

#[derive(Default)]
pub(super) struct Page {
    profile: Option<NotificationSettings>,
    error: Option<String>,
    picking: Option<Target>,
    playing: Option<SoundSlot>,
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
        self.pending.set(enabled, self.profile.as_ref().and_then(NotificationSettings::generation).map(str::to_owned));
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
                self.gate.set_enabled(profile.enabled);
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

    pub(super) fn preferences_restored(&mut self) {
        self.pending.clear();
        self.reload();
    }

    fn save(&mut self, change: impl FnOnce(&mut NotificationSettings)) {
        match NotificationSettings::update(change) {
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

    pub(super) fn content(&self, s: Style<'_>, language: Language, elevated: bool, on_edit: Callback<Edit>) -> View {
        let scope = language.text(if elevated { P::NotifyAdminProfile } else { P::NotifyAccountProfile });
        let mut rows = vec![keyed(0u64, s.text().text(scope).text_wrapping(TextWrapping::Wrap))];
        if self.running {
            rows.push(keyed(7u64, s.text().text(language.text(P::NotifyRunning)).text_wrapping(TextWrapping::Wrap)));
        }
        if let Some(error) = &self.error {
            rows.push(keyed(1u64, selectable_dialog_text(s, error)));
        }
        if let Some(profile) = &self.profile {
            for (i, slot) in [SoundSlot::FirstError, SoundSlot::End, SoundSlot::Passed, SoundSlot::Failed].into_iter().enumerate() {
                rows.push(keyed(2 + i as u64, self.controls(s, slot, profile, language, &on_edit)));
            }
        } else {
            rows.push(keyed(
                6u64,
                s.button_when(Button::new(), language.text(P::NotifyReset), ButtonStyle::Default, !self.running).on_click(move || {
                    on_edit.call(Edit::Reset);
                }),
            ));
        }
        ScrollViewer::new()
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(StackPanel::new().spacing(s.appearance.group_spacing).keyed_children(rows))
            .into()
    }

    fn controls(
        &self, s: Style<'_>, slot: SoundSlot, profile: &NotificationSettings, language: Language, on_edit: &Callback<Edit>,
    ) -> View {
        let title = language.text(slot.title());
        let action = |label: P, enabled: bool, edit: Edit| -> View {
            let on_edit = on_edit.clone();
            let text = language.text(label);
            s.button_when(Button::new(), text, ButtonStyle::Default, enabled && self.picking.is_none())
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .automation_name(format!("{title} · {text}"))
                .on_click(move || {
                    on_edit.call(edit.clone());
                })
                .into()
        };
        let pair = |left: View, right: View| {
            Grid::new()
                .columns([GridLength::STAR, GridLength::STAR])
                .column_spacing(s.appearance.item_spacing)
                .children((left, Border::new().grid_column(1).content(right)))
        };
        let chosen = slot.chosen(profile);
        let mut modes = vec![Some(SoundChoice::BuiltIn), Some(SoundChoice::Off)];
        if matches!(slot, SoundSlot::Passed | SoundSlot::Failed) {
            modes.insert(0, None);
        }
        if let Some(file @ SoundChoice::File(_)) = chosen {
            modes.push(Some(file.clone()));
        }
        let selected = modes.iter().position(|mode| mode.as_ref() == chosen).expect("the current sound choice is listed");
        let labels = modes
            .iter()
            .map(|mode| match mode {
                None => language.text(P::NotifyUseEndSound).to_owned(),
                Some(SoundChoice::BuiltIn) => language.text(P::NotifyBuiltIn).to_owned(),
                Some(SoundChoice::Off) => language.text(P::NotifyOff).to_owned(),
                Some(SoundChoice::File(path)) => path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            })
            .collect::<Vec<_>>();
        let sound_label = if slot == SoundSlot::End { P::NotifyCommonEndSound } else { P::NotifySound };
        let change = on_edit.clone();
        let selector = ComboBox::new()
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .automation_name(format!("{title} · {}", language.text(sound_label)))
            .is_enabled(self.picking.is_none())
            .items_source(labels)
            .selected_index(selected)
            .on_selection_changed(move |index: Option<usize>| {
                if let Some(index) = index
                    && index != selected
                    && let Some(mode) = modes.get(index)
                {
                    change.call(Edit::Choose(slot, mode.clone()));
                }
            });
        let (effective, _) = slot.preview(profile);
        let preview = if self.playing == Some(slot) {
            P::NotifyPlaying
        } else if slot == SoundSlot::End && *effective == SoundChoice::BuiltIn {
            P::NotifyPlayStop
        } else {
            P::NotifyPlay
        };
        let mut rows = vec![
            keyed(0u64, s.text_at(17.).font_weight(FontWeight::SEMI_BOLD).text(title)),
            keyed(
                1u64,
                pair(
                    s.text().text(language.text(sound_label)).vertical_alignment(VerticalAlignment::Center).into(),
                    s.native_surface(selector).into(),
                ),
            ),
        ];
        if let SoundChoice::File(path) = effective {
            rows.push(keyed(2u64, selectable_dialog_text(s, &path.display().to_string())));
        }
        rows.push(keyed(
            3u64,
            pair(
                action(P::NotifyChooseSound, true, Edit::Browse(Target::Sound(slot))),
                action(preview, self.playing.is_none() && *effective != SoundChoice::Off, Edit::Play(slot)),
            ),
        ));
        let command = match slot {
            SoundSlot::FirstError => Some(Target::FirstCommand),
            SoundSlot::End => Some(Target::EndCommand),
            _ => None,
        };
        if let Some(command) = command {
            let path = command.path(profile);
            let name = path.map_or_else(|| language.text(P::NotifyOff).to_owned(), |p| p.display().to_string());
            rows.push(keyed(4u64, selectable_dialog_text(s, &format!("{} · {name}", language.text(P::NotifyCommand)))));
            rows.push(keyed(
                5u64,
                pair(
                    action(P::NotifyChooseCommand, true, Edit::Browse(command)),
                    action(P::NotifyCommandOff, path.is_some(), Edit::Clear(command)),
                ),
            ));
        }
        StackPanel::new().spacing(s.appearance.item_spacing).keyed_children(rows).into()
    }
}

fn picker_folder(previous: Option<&Path>, audio: bool) -> PathBuf {
    if let Some(folder) = previous.and_then(Path::parent) {
        return folder.to_owned();
    }
    if audio
        && let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let sounds = parent.join("sounds");
        if sounds.is_dir() {
            return sounds;
        }
    }
    tmr::home::dir().to_owned()
}

impl Window {
    pub(super) fn edit_notification(&mut self, edit: Edit, context: &ComponentContext<Self>) {
        let open = self.panel == Some(Panel::Settings) && self.settings_page == P::RunNotifications && self.demo.is_none();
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
            Edit::Chosen(target, result) => {
                if page.picking != Some(target) {
                    return;
                }
                page.picking = None;
                if open {
                    match result {
                        Ok(paths) => {
                            if let Some(path) = paths.into_iter().next() {
                                page.save(|profile| target.set_file(profile, Some(path)));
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
            Edit::Choose(slot, sound) => page.save(|profile| slot.set(profile, sound)),
            Edit::Clear(target) => page.save(|profile| target.set_file(profile, None)),
            Edit::Browse(target) => {
                let profile = page.profile.as_ref().expect("profile is loaded while editing");
                let audio = matches!(target, Target::Sound(_));
                let (title, filter, pattern) = if audio {
                    (P::NotifyChooseSound, P::NotifyAudioFiles, AUDIO_PICKER_PATTERN)
                } else {
                    (P::NotifyChooseCommand, P::NotifyChooseCommand, "*.exe;*.ps1")
                };
                let title = self.language.text(title);
                let filter = self.language.text(filter);
                let folder = picker_folder(target.path(profile), audio);
                let ask = Open { title, filter: (filter, pattern), folder, multiple: false };
                page.picking = Some(target);
                let owner = dialogs::owner();
                context.spawn_background(move |_| Message::Notification(Edit::Chosen(target, dialogs::open(owner, ask))));
            }
            Edit::Play(slot) if page.playing.is_none() => {
                let (sound, status) = slot.preview(page.profile.as_ref().expect("profile is loaded while editing"));
                if *sound != SoundChoice::Off {
                    let sound = sound.clone();
                    page.playing = Some(slot);
                    page.error = None;
                    context.spawn_background(move |_| {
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
            self.style(),
            self.language,
            demo.map(replay::Demo::notifications_enabled),
            compact,
            context.callback(move |on| Message::NotificationMaster(scope, on)),
        )
    }
}

impl Page {
    fn switch(&self, s: Style<'_>, language: Language, demo: Option<bool>, compact: bool, change: impl IntoPayloadCallback<bool>) -> View {
        let label = language.text(if demo.is_some() { P::DemoNotifications } else { P::NotificationMaster });
        let enabled = demo.is_some() || self.running || self.profile.is_some();
        let on = demo.unwrap_or_else(|| self.gate.enabled());
        if compact {
            let (mark, color, state) =
                if on { (resources::Dot::Solid, s.success, P::ToggleOn) } else { (resources::Dot::Hollow, s.text_secondary, P::NotifyOff) };
            let tip = format!("{label} · {}", language.text(state));
            resources::dot(s, language.text(P::NotifyShort), mark, color, tip, enabled.then(|| (on, change.into_payload_callback())))
        } else {
            switch_row(s, label, ToggleSwitch::new().is_enabled(enabled).is_on(on).on_toggled(change))
        }
    }
}

pub(super) fn notification_page(s: Style<'_>, master: View, controls: View) -> View {
    Grid::new()
        .rows([GridLength::Auto, GridLength::STAR])
        .row_spacing(s.appearance.group_spacing)
        .children((master, Border::new().grid_row(1).content(controls)))
        .into()
}

/// Keep the tabs visible above the scrollable settings page.
pub(super) fn settings_pages(
    s: Style<'_>, language: Language, selected: P, select: impl IntoPayloadCallback<Option<std::rc::Rc<str>>>, page: View,
) -> View {
    let items = super::SETTINGS_PAGES
        .into_iter()
        .enumerate()
        .map(|(i, key)| keyed(i, SelectorBarItem::new().text(language.text(key)).is_selected(key == selected)));
    let tabs = SelectorBar::new().on_selected_text_changed(select).keyed_items(items);
    let tabs = ScrollViewer::new()
        .horizontal_scroll_bar_visibility(ScrollBarVisibility::Auto)
        .vertical_scroll_bar_visibility(ScrollBarVisibility::Disabled)
        .content(s.native_surface(tabs));
    Grid::new()
        .row_spacing(s.appearance.group_spacing)
        .rows([GridLength::Auto, GridLength::STAR])
        .children((tabs, Border::new().grid_row(1).content(page)))
        .into()
}

#[cfg(test)]
pub(super) fn fixture_control(s: Style<'_>, on: bool, demo: Option<bool>, compact: bool, change: Callback<bool>) -> View {
    let mut page = Page { profile: Some(NotificationSettings::default()), running: true, ..Default::default() };
    page.set_master(on);
    page.switch(s, Language::English, demo, compact, change)
}

#[cfg(test)]
pub(super) fn fixture_actions(s: Style<'_>, revision: usize) -> View {
    use tmr::notification_settings::EventSettings;
    let mut page = Page { profile: Some(NotificationSettings::default()), ..Default::default() };
    if revision == 1 {
        page.profile.as_mut().unwrap().first_error =
            EventSettings { sound: SoundChoice::File(r"C:\TMR alerts\alarm.mp3".into()), command: Some(r"C:\Hooks\first.ps1".into()) };
        page.playing = Some(SoundSlot::Failed);
    } else if revision > 1 {
        page.profile = None;
        page.error = Some("Fixture settings error".into());
    }
    page.content(s, Language::English, true, Callback::new(|_| {}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_previews_use_the_matching_chime_or_file_and_keep_the_end_command() {
        let mut profile = NotificationSettings::default();
        let alarm = SoundChoice::File(r"C:\sounds\alarm.flac".into());
        let cheer = SoundChoice::File(r"C:\sounds\cheer.m4a".into());
        Target::EndCommand.set_file(&mut profile, Some(r"C:\hooks\done.exe".into()));
        SoundSlot::End.set(&mut profile, Some(alarm.clone()));
        assert_eq!(SoundSlot::Passed.preview(&profile), (&alarm, Some(RunStatus::Passed)));
        SoundSlot::Passed.set(&mut profile, Some(cheer.clone()));
        SoundSlot::Failed.set(&mut profile, Some(SoundChoice::Off));
        assert_eq!(SoundSlot::Passed.preview(&profile), (&cheer, Some(RunStatus::Passed)));
        assert_eq!(SoundSlot::Failed.preview(&profile), (&SoundChoice::Off, Some(RunStatus::Failed)));
        assert_eq!(SoundSlot::End.preview(&profile), (&alarm, Some(RunStatus::Interrupted)));
        SoundSlot::Failed.set(&mut profile, None);
        assert_eq!(SoundSlot::Failed.preview(&profile), (&alarm, Some(RunStatus::Failed)));
        assert_eq!(Target::EndCommand.path(&profile), Some(Path::new(r"C:\hooks\done.exe")));
        assert_eq!(picker_folder(Target::Sound(SoundSlot::Passed).path(&profile), true), Path::new(r"C:\sounds"));
    }

    #[test]
    fn flips_affect_the_run_immediately_and_the_last_one_survives_close_and_save_failure() {
        tmr::test_support::test_home();
        NotificationSettings::default().save().unwrap();
        let profile = NotificationSettings::load().unwrap();
        let generation = profile.generation().expect("reset profile has an ID").to_owned();
        let mut page = Page { profile: Some(profile), running: true, ..Default::default() };
        let runtime = page.gate.clone();
        let close = page.pending.clone();
        for enabled in [true, false, true] {
            page.set_master(enabled);
            assert_eq!(runtime.enabled(), enabled);
            assert_eq!(close.value(), Some(enabled));
            assert!(!page.profile.as_ref().unwrap().enabled);
        }
        drop(page);
        assert!(close.flush_with::<()>(|_, _| Err("disk full".into())).is_err());
        assert_eq!(
            close.flush_with(|at_toggle, enabled| {
                assert_eq!(at_toggle, Some(generation.as_str()));
                Ok(enabled)
            }),
            Ok(Some(true))
        );
        assert_eq!(close.flush_with::<()>(|_, _| panic!("already saved")), Ok(None));
    }
}
