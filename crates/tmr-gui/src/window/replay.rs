use tmr::frontend::demo::Replay;

use super::*;

const SPEEDS: [(&str, u8); 3] = [("1× · 60 seconds", 1), ("2× · 30 seconds", 2), ("4× · 15 seconds", 4)];

pub(super) struct Demo {
    pub(super) saved: Box<Model>,
    replay: Replay,
    speed: u8,
}

impl Demo {
    pub(super) fn change_speed(&mut self, choice: &str) {
        if let Some((_, speed)) = SPEEDS.iter().find(|(label, _)| *label == choice) {
            self.speed = *speed;
        }
    }
}

impl Window {
    pub(super) fn can_edit(&self) -> bool {
        self.demo.is_none() && self.model.takes_parameters() && !self.model.calibrating()
    }

    pub(super) fn start_demo(&mut self, context: &ComponentContext<Self>) {
        self.start_after_recovery_check = false;
        self.exit_demo();
        let saved = std::mem::replace(&mut self.model, Model::new(&[]));
        self.model.start();
        for event in Replay::opening() {
            demo_event(&mut self.model, event);
        }
        self.demo = Some(Demo { saved: Box::new(saved), replay: Replay::default(), speed: 2 });
        self.tab = Tab::Run;
        self.demo_generation += 1;
        self.advance_demo(self.demo_generation, context);
    }

    pub(super) fn exit_demo(&mut self) {
        if let Some(demo) = self.demo.take() {
            self.model = *demo.saved;
        }
    }

    pub(super) fn advance_demo(&mut self, generation: u64, context: &ComponentContext<Self>) {
        if generation != self.demo_generation {
            return;
        }
        let Some(demo) = &mut self.demo else { return };
        for _ in 0..demo.speed {
            if !advance_frame(&mut demo.replay, &mut self.model) {
                return;
            }
        }
        context.spawn_background(move |_| {
            std::thread::sleep(TICK);
            Message::DemoTick(generation)
        });
    }

    pub(super) fn demo_controls(&self, context: &ViewContext<Self>) -> View {
        let speed = self.demo.as_ref().map_or(2, |demo| demo.speed);
        let items = SPEEDS.iter().enumerate().map(|(i, (label, _))| MenuItem::item(i, *label));
        Button::new()
            .content(format!("{} · {speed}× ▾", self.tr(P::DemoSpeed)))
            .menu(Menu::new(items, context.callback(Message::DemoSpeed)))
    }
}

fn demo_event(model: &mut Model, event: Event) {
    let text = tmr_cli::transcript(&event);
    model.log.extend(text.lines().map(str::to_owned));
    model.apply(event);
}

fn advance_frame(replay: &mut Replay, model: &mut Model) -> bool {
    let Some(frame) = replay.advance() else { return false };
    if let Some(text) = frame.observation {
        model.logged(vec![LogLine { text, alarm: true }], 0);
    }
    model.tick(Some(frame.snapshot), Vec::new());
    for run in frame.events {
        demo_event(model, Event::Run(run));
    }
    true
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
        let mut replay = Replay::default();
        for _ in 0..79 {
            assert!(advance_frame(&mut replay, &mut model));
        }
        assert!(model.errors.total() >= 4 && model.failing_bits.is_empty());
        assert!(advance_frame(&mut replay, &mut model)); // The second step publishes the first bit report.
        assert_eq!(model.failing_bits.brief(), " (bits 31, 47)");
        assert_eq!(std::iter::from_fn(|| advance_frame(&mut replay, &mut model).then_some(())).count(), 40);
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
}
