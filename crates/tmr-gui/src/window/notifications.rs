//! Per-account notification settings. The window's gate controls current and queued work while the master preference waits for the final feed.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use tmr::frontend::RunStatus;
use tmr::notification_settings::{AUDIO_PICKER_PATTERN, NotificationSettings, SoundChoice};
use tmr::power_actions::{PowerAction, UefiArm};
use tmr::session::NotificationGate;

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SoundSlot {
    AppStart,
    TestStart,
    FirstError,
    End,
    Passed,
    Failed,
}

impl SoundSlot {
    fn title(self) -> P {
        match self {
            Self::AppStart => P::NotifyAppStart,
            Self::TestStart => P::NotifyTestStart,
            Self::FirstError => P::NotifyFirstError,
            Self::End => P::NotifyEnd,
            Self::Passed => P::Passed,
            Self::Failed => P::Failed,
        }
    }

    fn chosen(self, profile: &NotificationSettings) -> Option<&SoundChoice> {
        match self {
            Self::AppStart => Some(&profile.app_start.sound),
            Self::TestStart => Some(&profile.test_start.sound),
            Self::FirstError => Some(&profile.first_error.sound),
            Self::End => Some(&profile.end.sound),
            Self::Passed => profile.pass_sound.as_ref(),
            Self::Failed => profile.fail_sound.as_ref(),
        }
    }

    fn set(self, profile: &mut NotificationSettings, choice: Option<SoundChoice>) {
        match (self, choice) {
            (Self::AppStart, Some(sound)) => profile.app_start.sound = sound,
            (Self::TestStart, Some(sound)) => profile.test_start.sound = sound,
            (Self::FirstError, Some(sound)) => profile.first_error.sound = sound,
            (Self::End, Some(sound)) => profile.end.sound = sound,
            (Self::Passed, sound) => profile.pass_sound = sound,
            (Self::Failed, sound) => profile.fail_sound = sound,
            (Self::AppStart | Self::TestStart | Self::FirstError | Self::End, None) => (),
        }
    }

    fn preview(self, profile: &NotificationSettings) -> (&SoundChoice, Option<RunStatus>) {
        // An interrupted run always uses the common end sound, even with both verdicts customized.
        let status = match self {
            Self::AppStart => return (&profile.app_start.sound, Some(RunStatus::Passed)),
            Self::TestStart => return (&profile.test_start.sound, Some(RunStatus::Passed)),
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
    AppCommand,
    TestCommand,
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
            Self::AppCommand => profile.app_start.command.as_deref(),
            Self::TestCommand => profile.test_start.command.as_deref(),
            Self::FirstCommand => profile.first_error.command.as_deref(),
            Self::EndCommand => profile.end.command.as_deref(),
        }
    }

    fn set_file(self, profile: &mut NotificationSettings, path: Option<PathBuf>) {
        match self {
            Self::Sound(slot) => slot.set(profile, Some(path.map_or(SoundChoice::Off, SoundChoice::File))),
            Self::AppCommand => profile.app_start.command = path,
            Self::TestCommand => profile.test_start.command = path,
            Self::FirstCommand => profile.first_error.command = path,
            Self::EndCommand => profile.end.command = path,
        }
    }
}

#[derive(Clone)]
pub(crate) enum Edit {
    Choose(SoundSlot, Option<SoundChoice>),
    Power(SoundSlot, PowerAction),
    NextBoot(SoundSlot, UefiArm),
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
    unavailable: Vec<(PowerAction, String)>,
    uefi_unavailable: Option<String>,
    picking: Option<Target>,
    playing: Option<SoundSlot>,
    gate: NotificationGate,
    running: bool,
    pending: PendingMaster,
}

impl Page {
    pub(super) fn open(&mut self) {
        self.reload();
        if !cfg!(test) {
            self.unavailable = PowerAction::ALL
                .into_iter()
                .filter_map(|action| tmr::power_actions::availability(action).err().map(|reason| (action, reason)))
                .collect();
            self.uefi_unavailable = tmr::power_actions::firmware_availability().err();
        }
    }

    pub(super) fn app_started(&self) -> tmr::session::AppNotifications {
        tmr::session::app_started(self.gate.clone())
    }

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

    pub(super) fn content(&self, s: Style<'_>, width: f64, language: Language, elevated: bool, on_edit: Callback<Edit>) -> View {
        let scope = language.text(if elevated { P::NotifyAdminProfile } else { P::NotifyAccountProfile });
        // Allow the longest translated sound selector, file picker and preview button to share a row.
        let inner_width = width - 2. * (s.appearance.outer_margin + s.appearance.group_spacing) - 18.;
        let wide = inner_width >= 550. * s.appearance.ui_size / 14. + 3. * s.appearance.item_spacing;
        let mut rows = vec![keyed(0u64, s.text().text(scope).text_wrapping(TextWrapping::Wrap))];
        if self.running {
            rows.push(keyed(7u64, s.text().text(language.text(P::NotifyRunning)).text_wrapping(TextWrapping::Wrap)));
        }
        if let Some(error) = &self.error {
            rows.push(keyed(1u64, selectable_dialog_text(s, error)));
        }
        let mut reasons: Vec<_> =
            self.unavailable.iter().map(|(action, reason)| format!("{} · {reason}", language.text(power_label(*action)))).collect();
        if let Some(reason) = &self.uefi_unavailable
            && !self.unavailable.iter().any(|(action, message)| *action == PowerAction::Firmware && message == reason)
        {
            reasons.push(format!("{} · {reason}", language.text(P::NotifyNextBoot)));
        }
        if !reasons.is_empty() {
            rows.push(keyed(10u64, selectable_dialog_text(s, &reasons.join("\n"))));
        }
        if let Some(profile) = &self.profile {
            for (key, slot) in [
                (8, SoundSlot::AppStart),
                (9, SoundSlot::TestStart),
                (2, SoundSlot::FirstError),
                (3, SoundSlot::End),
                (4, SoundSlot::Passed),
                (5, SoundSlot::Failed),
            ] {
                rows.push(keyed(key as u64, self.controls(s, slot, profile, language, wide, &on_edit)));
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
        &self, s: Style<'_>, slot: SoundSlot, profile: &NotificationSettings, language: Language, wide: bool, on_edit: &Callback<Edit>,
    ) -> View {
        let title = language.text(slot.title());
        let action = |caption: P, description: P, enabled: bool, edit: Edit| -> View {
            let on_edit = on_edit.clone();
            let name = format!("{title} · {}", language.text(description));
            s.button_when(Button::new(), language.text(caption), ButtonStyle::Default, enabled && self.picking.is_none())
                .padding(Thickness::xy(8., 2.))
                .horizontal_alignment(HorizontalAlignment::Right)
                .automation_name(&name)
                .on_click(move || {
                    on_edit.call(edit.clone());
                })
                .tooltip(name)
        };
        let actions = |items: Vec<View>| {
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .horizontal_alignment(HorizontalAlignment::Right)
                .spacing(s.appearance.item_spacing)
                .children(items)
        };
        let label =
            |phrase| s.text().text(language.text(phrase)).text_wrapping(TextWrapping::Wrap).vertical_alignment(VerticalAlignment::Center);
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
            .max_width(235. * s.appearance.ui_size / 14.)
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
        let sound_actions = actions(vec![
            action(P::Choose, P::NotifyChooseSound, true, Edit::Browse(Target::Sound(slot))),
            action(preview, preview, self.playing.is_none() && *effective != SoundChoice::Off, Edit::Play(slot)),
        ]);
        let mut rows = Vec::new();
        if wide {
            let tools = StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(s.appearance.item_spacing)
                .children((s.native_surface(selector), sound_actions));
            rows.push(keyed(1u64, settings_row(s, label(sound_label), tools)));
        } else {
            rows.push(keyed(1u64, settings_row(s, label(sound_label), s.native_surface(selector))));
            rows.push(keyed(3u64, sound_actions));
        }
        if let SoundChoice::File(path) = effective {
            let path = path.display().to_string();
            rows.push(keyed(2u64, notification_path(s, &path, &path)));
        }
        let command = match slot {
            SoundSlot::AppStart => Some(Target::AppCommand),
            SoundSlot::TestStart => Some(Target::TestCommand),
            SoundSlot::FirstError => Some(Target::FirstCommand),
            SoundSlot::End => Some(Target::EndCommand),
            _ => None,
        };
        if let Some(command) = command {
            let path = command.path(profile);
            let mut buttons = vec![action(P::Choose, P::NotifyChooseCommand, true, Edit::Browse(command))];
            let command_label = if let Some(path) = path {
                buttons.push(action(P::ClearFile, P::NotifyCommandOff, true, Edit::Clear(command)));
                let path = path.display().to_string();
                notification_path(s, &format!("{} · {path}", language.text(P::NotifyCommand)), &path)
            } else {
                s.text().text(format!("{} · {}", language.text(P::NotifyCommand), language.text(P::NotifyOff))).into()
            };
            let command_actions = actions(buttons);
            if wide {
                rows.push(keyed(4u64, settings_row(s, command_label, command_actions)));
            } else {
                rows.push(keyed(4u64, command_label));
                rows.push(keyed(5u64, command_actions));
            }
        }
        let power = match slot {
            SoundSlot::FirstError => Some(profile.first_error_power),
            SoundSlot::Passed => Some(profile.pass_power),
            SoundSlot::Failed => Some(profile.fail_power),
            _ => None,
        };
        if let Some(power) = power {
            let options = PowerAction::ALL
                .into_iter()
                .filter(|p| *p == power || !self.unavailable.iter().any(|(blocked, _)| p == blocked))
                .map(|p| (p, power_label(p)))
                .collect();
            let change = on_edit.clone();
            let selector = system_selector(s, language, slot, P::NotifyPower, power, options, move |p| {
                change.call(Edit::Power(slot, p));
            });
            rows.push(keyed(6u64, settings_row(s, label(P::NotifyPower), selector)));
        }
        if matches!(slot, SoundSlot::AppStart | SoundSlot::TestStart) {
            let (mode, scoped) =
                if slot == SoundSlot::AppStart { (profile.app_uefi, P::UefiAppScoped) } else { (profile.test_uefi, P::UefiTestScoped) };
            let change = on_edit.clone();
            let options = [(UefiArm::Off, P::NotifyOff), (UefiArm::Scoped, scoped), (UefiArm::Keep, P::UefiKeep)]
                .into_iter()
                .filter(|(option, _)| *option == UefiArm::Off || *option == mode || self.uefi_unavailable.is_none())
                .collect();
            let selector =
                system_selector(s, language, slot, P::NotifyNextBoot, mode, options, move |m| change.call(Edit::NextBoot(slot, m)));
            rows.push(keyed(6u64, settings_row(s, label(P::NotifyNextBoot), selector)));
        }
        settings_section(s, title, StackPanel::new().spacing(s.appearance.item_spacing).keyed_children(rows))
    }
}

fn notification_path(s: Style<'_>, text: &str, path: &str) -> View {
    s.text().text(text).text_trimming(TextTrimming::CharacterEllipsis).is_text_selection_enabled(true).tooltip(path)
}

pub(super) fn power_label(action: PowerAction) -> P {
    match action {
        PowerAction::Off => P::NotifyOff,
        PowerAction::Shutdown => P::PowerShutdown,
        PowerAction::Restart => P::PowerRestart,
        PowerAction::Sleep => P::PowerSleep,
        PowerAction::Hibernate => P::PowerHibernate,
        PowerAction::Firmware => P::PowerFirmware,
    }
}

fn system_selector<T: Copy + Eq + 'static>(
    style: Style<'_>, lang: Language, slot: SoundSlot, label: P, current: T, options: Vec<(T, P)>, select: impl Fn(T) + 'static,
) -> View {
    let labels = options.iter().map(|(_, phrase)| lang.text(*phrase).to_owned()).collect::<Vec<_>>();
    let index = options.iter().position(|(option, _)| *option == current).expect("all action modes are listed");
    style
        .native_surface(
            ComboBox::new()
                .max_width(235. * style.appearance.ui_size / 14.)
                .horizontal_alignment(HorizontalAlignment::Right)
                .automation_name(format!("{} · {}", lang.text(slot.title()), lang.text(label)))
                .is_enabled(options.len() > 1)
                .items_source(labels)
                .selected_index(index)
                .on_selection_changed(move |chosen: Option<usize>| {
                    if let Some((value, _)) = chosen.and_then(|i| options.get(i))
                        && *value != current
                    {
                        select(*value);
                    }
                }),
        )
        .into()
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
            Edit::Power(slot, power) => match tmr::power_actions::availability(power) {
                Ok(()) => page.save(|profile| match slot {
                    SoundSlot::FirstError => profile.first_error_power = power,
                    SoundSlot::Passed => profile.pass_power = power,
                    SoundSlot::Failed => profile.fail_power = power,
                    _ => (),
                }),
                Err(error) => {
                    page.open();
                    page.error = Some(error);
                }
            },
            Edit::NextBoot(slot, mode) => {
                if mode != UefiArm::Off
                    && let Err(error) = tmr::power_actions::firmware_availability()
                {
                    page.open();
                    page.error = Some(error);
                } else {
                    page.save(|profile| match slot {
                        SoundSlot::AppStart => profile.app_uefi = mode,
                        SoundSlot::TestStart => profile.test_uefi = mode,
                        _ => (),
                    });
                }
            }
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
                let ask = Open { title, filters: vec![(filter, pattern)], folder, multiple: false };
                page.picking = Some(target);
                dialogs::open(context, ask, move |paths| Message::Notification(Edit::Chosen(target, paths)));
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
    // The fixture hosts its controls inside a compact ContentDialog.
    page.content(s, 400., Language::English, true, Callback::new(|_| {}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_start_events_have_independent_commands_and_sound_previews() {
        let mut profile = NotificationSettings::default();
        let sound = SoundChoice::File(r"C:\sounds\ready.wav".into());
        Target::AppCommand.set_file(&mut profile, Some(r"C:\hooks\open.exe".into()));
        Target::TestCommand.set_file(&mut profile, Some(r"C:\hooks\run.ps1".into()));
        SoundSlot::AppStart.set(&mut profile, Some(sound.clone()));
        SoundSlot::TestStart.set(&mut profile, Some(SoundChoice::BuiltIn));
        assert_eq!(SoundSlot::AppStart.preview(&profile), (&sound, Some(RunStatus::Passed)));
        assert_eq!(SoundSlot::TestStart.preview(&profile), (&SoundChoice::BuiltIn, Some(RunStatus::Passed)));
        Target::TestCommand.set_file(&mut profile, None);
        assert_eq!(Target::AppCommand.path(&profile), Some(Path::new(r"C:\hooks\open.exe")));
        assert_eq!(Target::TestCommand.path(&profile), None);
        assert_eq!(Target::FirstCommand.path(&profile), None);
        assert_eq!(Target::EndCommand.path(&profile), None);
    }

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
