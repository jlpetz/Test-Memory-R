//! The Run notifications page edits the active account's profile. Only its sound preview runs here. Real runs take a snapshot at start.

use tmr::frontend::RunStatus;
use tmr::notification_settings::{EventSettings, NotificationSettings, SoundChoice};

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

#[derive(Default)]
pub(super) struct Page {
    pub(super) active: bool,
    profile: Option<NotificationSettings>,
    error: Option<String>,
    picking: Option<(Trigger, Target)>,
    playing: Option<Trigger>,
}

impl Page {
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
        let open = self.settings_open && self.notifications.active;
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
            Edit::Reset if open && page.profile.is_none() => match NotificationSettings::default().save() {
                Ok(()) => page.reload(),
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
                    Target::Sound => (P::NotifyChooseSound, "*.wav;*.mp3", match &event.sound {
                        SoundChoice::File(path) => Some(path),
                        _ => None,
                    }),
                    Target::Command => (P::NotifyChooseCommand, "*.exe;*.ps1", event.command.as_ref()),
                };
                let title = self.language.text(title);
                let folder = previous.and_then(|path| path.parent()).unwrap_or_else(|| tmr::home::dir()).to_owned();
                let ask = Open { title, filter: (title, pattern), folder, multiple: false };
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
    use windows_reactor::test::{Pump, RecordingRuntime};

    use super::*;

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
