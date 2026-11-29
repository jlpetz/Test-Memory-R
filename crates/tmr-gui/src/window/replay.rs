use tmr::frontend::RunStatus;
use tmr::frontend::demo::Replay;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_NODEFAULT, SND_SYNC};
use windows::core::w;

use super::*;

const SPEEDS: [(&str, u8); 3] = [("1× · 60 seconds", 1), ("2× · 30 seconds", 2), ("4× · 15 seconds", 4)];

pub(super) struct Demo {
    pub(super) saved: Box<Model>,
    speed: u8,
    preview: Preview,
    /// At most two sound tasks per replay. Switching to quiet or exiting cancels any playback still queued.
    sounds: Vec<ComponentTask>,
}

#[derive(Default)]
struct Preview {
    replay: Replay,
    notifications: bool,
    latest: Option<Notice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice {
    FirstError,
    End(RunStatus),
}

impl Notice {
    fn text(self, language: Language) -> String {
        match self {
            Self::FirstError => language.text(P::DemoFirstErrorNotification).to_owned(),
            Self::End(status) => format!("{} · {}", language.text(P::DemoEndNotification), language.text(Status::of(status).phrase())),
        }
    }

    fn play_sound(self) -> bool {
        let alias = match self {
            Self::FirstError | Self::End(RunStatus::Failed) => w!("SystemHand"),
            Self::End(RunStatus::Passed) => w!("SystemAsterisk"),
            Self::End(RunStatus::Interrupted | RunStatus::NotRun) => w!("SystemExclamation"),
        };
        // Play the configured chime in TMR's audio session so it follows Remote Audio over RDP. Only the background task waits.
        // SAFETY: each alias is a static, nul-terminated UTF-16 string. SND_ALIAS takes no module handle.
        unsafe { PlaySoundW(alias, None, SND_ALIAS | SND_SYNC | SND_NODEFAULT).as_bool() }
    }
}

impl Demo {
    pub(super) fn change_speed(&mut self, choice: &str) {
        if let Some((_, speed)) = SPEEDS.iter().find(|(label, _)| *label == choice) {
            self.speed = *speed;
        }
    }

    pub(super) fn latest_notice(&self, language: Language) -> Option<String> {
        self.preview.latest.map(|notice| notice.text(language))
    }
}

impl Window {
    pub(super) fn can_edit(&self) -> bool {
        self.demo.is_none() && self.model.takes_parameters() && !self.model.calibrating()
    }

    pub(super) fn start_demo(&mut self, context: &ComponentContext<Self>) {
        let notifications = self.demo.as_ref().is_some_and(|demo| demo.preview.notifications);
        self.replay_demo(notifications, context);
    }

    pub(super) fn set_demo_notifications(&mut self, enabled: bool, context: &ComponentContext<Self>) {
        if self.demo.as_ref().is_some_and(|demo| demo.preview.notifications != enabled) {
            self.replay_demo(enabled, context);
        }
    }

    fn replay_demo(&mut self, notifications: bool, context: &ComponentContext<Self>) {
        self.start_after_recovery_check = false;
        let speed = self.demo.as_ref().map_or(2, |demo| demo.speed);
        self.exit_demo();
        let saved = std::mem::replace(&mut self.model, Model::new(&[]));
        self.model.start();
        for event in Replay::opening() {
            demo_event(&mut self.model, event);
        }
        let preview = Preview { notifications, ..Default::default() };
        self.demo = Some(Demo { saved: Box::new(saved), speed, preview, sounds: Vec::new() });
        self.tab = Tab::Run;
        self.demo_generation += 1;
        self.advance_demo(self.demo_generation, context);
    }

    pub(super) fn exit_demo(&mut self) {
        if let Some(demo) = self.demo.take() {
            for sound in demo.sounds {
                sound.cancel();
            }
            self.model = *demo.saved;
        }
    }

    pub(super) fn advance_demo(&mut self, generation: u64, context: &ComponentContext<Self>) {
        if generation != self.demo_generation {
            return;
        }
        let Some(demo) = &mut self.demo else { return };
        let mut notices = Vec::new();
        for _ in 0..demo.speed {
            if !demo.preview.advance_frame(&mut self.model, &mut notices) {
                break;
            }
        }
        if !notices.is_empty() {
            self.model.log.extend(notices.iter().map(|notice| notice.text(self.language)));
            demo.sounds.push(context.spawn_background(move |task| {
                let mut failed = false;
                for notice in notices {
                    if task.is_cancelled() {
                        break;
                    }
                    failed |= !notice.play_sound();
                }
                Message::DemoSoundsFinished { generation, failed }
            }));
        }
        if self.model.status == Status::Running {
            context.spawn_background(move |_| {
                std::thread::sleep(TICK);
                Message::DemoTick(generation)
            });
        }
    }

    pub(super) fn demo_controls(&self, context: &ViewContext<Self>) -> View {
        let demo = self.demo.as_ref().expect("controls are shown in the demo");
        let items = SPEEDS.iter().enumerate().map(|(i, (label, _))| MenuItem::item(i, *label));
        let speed = Button::new()
            .content(format!("{} · {}× ▾", self.tr(P::DemoSpeed), demo.speed))
            .menu(Menu::new(items, context.callback(Message::DemoSpeed)));
        let notifications = switch_row(
            self.tr(P::DemoNotifications),
            ToggleSwitch::new().is_on(demo.preview.notifications).on_toggled(context.callback(Message::DemoNotifications)),
        );
        StackPanel::new().orientation(Orientation::Horizontal).spacing(10.).children((speed, notifications))
    }
}

fn demo_event(model: &mut Model, event: Event) {
    let text = tmr_cli::transcript(&event);
    model.log.extend(text.lines().map(str::to_owned));
    model.apply(event);
}

impl Preview {
    fn advance_frame(&mut self, model: &mut Model, notices: &mut Vec<Notice>) -> bool {
        let Some(frame) = self.replay.advance() else { return false };
        let mut errors = frame.snapshot.errors().total();
        if let Some(text) = frame.observation {
            model.logged(vec![LogLine { text, alarm: true }], 0);
        }
        model.tick(Some(frame.snapshot), Vec::new());
        let mut verdict = None;
        for run in frame.events {
            if let Run::SuiteEnded { status, errors: final_errors, .. } = &run {
                errors = errors.max(final_errors.total());
                verdict = Some(*status);
            }
            demo_event(model, Event::Run(run));
        }
        if self.notifications {
            if errors > 0 && self.latest.is_none() {
                notices.push(Notice::FirstError);
                self.latest = Some(Notice::FirstError);
            }
            if let Some(status) = verdict {
                let notice = Notice::End(status);
                notices.push(notice);
                self.latest = Some(notice);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_sequence_reaches_the_same_verdict_in_the_real_window_model() {
        let mut model = Model::new(&[]);
        model.start();
        for event in Replay::opening() {
            demo_event(&mut model, event);
        }
        let mut preview = Preview::default();
        let mut notices = Vec::new();
        for _ in 0..79 {
            assert!(preview.advance_frame(&mut model, &mut notices));
        }
        assert!(model.errors.total() >= 4 && model.failing_bits.is_empty());
        assert!(preview.advance_frame(&mut model, &mut notices));
        assert_eq!(model.failing_bits.brief(), " (bits 31, 47)");
        assert_eq!(std::iter::from_fn(|| preview.advance_frame(&mut model, &mut notices).then_some(())).count(), 40);
        assert!(notices.is_empty());
        assert_eq!(model.status, Status::Failed);
        assert_eq!(model.runtime.as_secs(), 60);
        assert_eq!(model.rows.len(), 3);
        assert!(model.system.is_some() && model.ram_bytes == Some(32 << 30));
        assert_eq!(model.error_count.as_ref().unwrap().text, "⚠️ 6 errors (4 test + 1 seal + 1 WHEA 1C/0UC)");
        assert!(model.summary.is_some() && model.log.total() > 10 && model.results_path().is_none());
        let counts: Vec<_> = model.failing_bits.entries().iter().map(|b| (b.bit, b.checks, b.words_0to1)).collect();
        assert_eq!(counts, [(31, 4, 4), (47, 1, 1), (63, 1, 1)]);
        assert_eq!(model.series.marks().count(), 6);
    }

    #[test]
    fn replay_notifies_once_for_the_first_of_six_errors_then_for_the_verdict_only_when_enabled() {
        let mut preview = Preview { notifications: true, ..Default::default() };
        let mut model = Model::new(&[]);
        let mut notices = Vec::new();
        for frame in 1..=120 {
            assert!(preview.advance_frame(&mut model, &mut notices));
            match frame {
                48 => assert_eq!(notices, [Notice::FirstError]),
                120 => assert_eq!(notices, [Notice::End(RunStatus::Failed)]),
                _ => assert!(notices.is_empty()),
            }
            notices.clear();
        }
        assert_eq!(model.status, Status::Failed);
        assert_eq!(preview.latest, Some(Notice::End(RunStatus::Failed)));
        assert!(!preview.advance_frame(&mut model, &mut notices) && notices.is_empty());
    }
}
