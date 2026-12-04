//! Per-account notification settings. The window's gate controls current and queued work while the master preference waits for the final feed.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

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

    pub(super) fn content(&self, language: Language, elevated: bool, on_edit: Callback<Edit>) -> View {
        let scope = language.text(if elevated { P::NotifyAdminProfile } else { P::NotifyAccountProfile });
        let mut rows = vec![(0u64, TextBlock::new().text(scope).text_wrapping(TextWrapping::Wrap).into())];
        if self.running {
            rows.push((7, TextBlock::new().text(language.text(P::NotifyRunning)).text_wrapping(TextWrapping::Wrap).into()));
        }
        if let Some(error) = &self.error {
            rows.push((1, selectable_dialog_text(error)));
        }
        if let Some(profile) = &self.profile {
            for (i, slot) in [SoundSlot::FirstError, SoundSlot::End, SoundSlot::Passed, SoundSlot::Failed].into_iter().enumerate() {
                rows.push((2 + i as u64, self.controls(slot, profile, language, &on_edit)));
            }
        } else {
            rows.push((
                6,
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

    fn controls(&self, slot: SoundSlot, profile: &NotificationSettings, language: Language, on_edit: &Callback<Edit>) -> View {
        let title = language.text(slot.title());
        let action = |label: P, enabled: bool, edit: Edit| {
            let on_edit = on_edit.clone();
            let text = language.text(label);
            Button::new()
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .automation_name(format!("{title} · {text}"))
                .is_enabled(enabled && self.picking.is_none())
                .on_click(move || {
                    let _ = on_edit.call(edit.clone());
                })
                .content(TextBlock::new().text(text).text_wrapping(TextWrapping::Wrap))
        };
        let pair = |left: View, right: View| {
            Grid::new()
                .columns([GridLength::STAR, GridLength::STAR])
                .column_spacing(6.)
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
                    let _ = change.call(Edit::Choose(slot, mode.clone()));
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
        let mut rows: Vec<(u64, View)> = vec![
            (0, TextBlock::new().font_size(17.).font_weight(FontWeight::SEMI_BOLD).text(title).into()),
            (
                1,
                pair(
                    TextBlock::new().text(language.text(sound_label)).vertical_alignment(VerticalAlignment::Center).into(),
                    selector.into(),
                ),
            ),
        ];
        if let SoundChoice::File(path) = effective {
            rows.push((2, selectable_dialog_text(&path.display().to_string())));
        }
        rows.push((
            3,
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
            rows.push((4, selectable_dialog_text(&format!("{} · {name}", language.text(P::NotifyCommand)))));
            rows.push((
                5,
                pair(
                    action(P::NotifyChooseCommand, true, Edit::Browse(command)),
                    action(P::NotifyCommandOff, path.is_some(), Edit::Clear(command)),
                ),
            ));
        }
        StackPanel::new().spacing(5.).keyed_children(rows)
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
        let open = self.settings_open && self.settings_page == P::RunNotifications && self.demo.is_none();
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
            self.language,
            demo.map(replay::Demo::notifications_enabled),
            compact.then(|| self.palette()),
            context.callback(move |on| Message::NotificationMaster(scope, on)),
        )
    }
}

impl Page {
    fn switch(&self, language: Language, demo: Option<bool>, compact: Option<&Palette>, change: impl IntoPayloadCallback<bool>) -> View {
        let label = language.text(if demo.is_some() { P::DemoNotifications } else { P::NotificationMaster });
        let enabled = demo.is_some() || self.running || self.profile.is_some();
        let on = demo.unwrap_or_else(|| self.gate.enabled());
        if let Some(p) = compact {
            let (mark, color, state) =
                if on { (resources::Dot::Solid, p.success, P::ToggleOn) } else { (resources::Dot::Hollow, p.text_secondary, P::NotifyOff) };
            let tip = format!("{label} · {}", language.text(state));
            resources::dot(language.text(P::NotifyShort), mark, color, tip, enabled.then(|| (on, change.into_payload_callback())))
        } else {
            switch_row(label, ToggleSwitch::new().is_enabled(enabled).is_on(on).on_toggled(change))
        }
    }
}

pub(super) fn notification_page(master: View, controls: View) -> View {
    Grid::new().rows([GridLength::Auto, GridLength::STAR]).row_spacing(8.).children((master, Border::new().grid_row(1).content(controls)))
}

/// Keep the tabs visible above the scrollable settings page.
pub(super) fn settings_pages(language: Language, selected: P, select: impl IntoPayloadCallback<Option<String>>, page: View) -> View {
    let items = [P::GeneralSettings, P::RunNotifications, P::Integrations]
        .into_iter()
        .enumerate()
        .map(|(i, key)| (i as u64, View::from(SelectorBarItem::new().text(language.text(key)).is_selected(key == selected))));
    let tabs = SelectorBar::new().on_selected_text_changed(select).collection_slot(SelectorBarSlot::Items, items);
    Grid::new().row_spacing(8.).rows([GridLength::Auto, GridLength::STAR]).children((tabs, Border::new().grid_row(1).content(page)))
}

#[cfg(test)]
mod tests {
    use tmr::notification_settings::EventSettings;
    use windows_reactor::test::{Command, EventId, EventPayload, PropertyId, PropertyValue, Pump, QueuedEvent, RecordingRuntime};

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
            let clicked = std::rc::Rc::new(std::cell::Cell::new(None));
            let toggle = |compact: bool| {
                let clicked = clicked.clone();
                page.switch(Language::English, demo, compact.then_some(&Palette::LIGHT), move |on| clicked.set(Some(on)))
            };
            let meters = resources::meter_controls(
                0,
                TextBlock::new().text("CPU / Free").into(),
                toggle(true),
                TextBlock::new().text("Rec").into(),
                TextBlock::new().text("LHM").into(),
            );
            let content = notification_page(toggle(false), TextBlock::new().text("Actions").into());
            let dialog =
                ContentDialog::new().is_open(true).content(settings_pages(Language::English, P::RunNotifications, |_| {}, content));
            let mut runtime = RecordingRuntime::default();
            runtime.record_commands(true);
            let mut pump = Pump::new(runtime);
            pump.mount_view(Grid::new().width(width).children((meters, dialog))).unwrap();
            let on = demo.unwrap_or(enabled);
            let mut commands = pump.runtime().commands().iter().flatten();
            assert!(commands.clone().any(|cmd| matches!(cmd, Command::SetProperty {
                property: PropertyId::ToggleSwitchIsOn, value: PropertyValue::Bool(value), ..
            } if *value == on)));
            let click = commands
                .find_map(|cmd| match *cmd {
                    Command::SubscribeEvent { node, event: EventId::ButtonClick, revision } => {
                        Some(QueuedEvent::new(node, EventId::ButtonClick, revision, EventPayload::Unit))
                    }
                    _ => None,
                })
                .expect("clickable Notify dot");
            pump.queue_event(click);
            pump.dispatch_events().unwrap();
            assert_eq!(clicked.get(), Some(!on));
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
            let pages = settings_pages(language, if page.is_some() { P::RunNotifications } else { P::GeneralSettings }, |_| {}, body);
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
            pass_sound: Some(SoundChoice::File(r"C:\TMR alerts\cheer.m4a".into())),
            fail_sound: None,
        });
        page.playing = Some(SoundSlot::Failed);
        pump.update_view(dialog(Language::English, Some(&page))).unwrap();
        page.profile = None;
        page.error = Some("The notification settings could not be read.".into());
        pump.update_view(dialog(Language::Japanese, Some(&page))).unwrap();
        pump.update_view(dialog(Language::Japanese, None)).unwrap();
    }
}
