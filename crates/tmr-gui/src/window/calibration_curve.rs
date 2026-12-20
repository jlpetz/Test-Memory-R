//! Inspect the captured calibration independently of the active run and its flight recorder.

use tmr::frontend::calibration_curve::{Anchor, Capture, Phase, Probe};
use tmr::frontend::{CacheTier, CalibrationSnapshot};

use super::*;
use crate::chart::{bars, lines};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Slot {
    A = 0,
    B = 1,
}

impl Slot {
    fn name(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
        }
    }
}

pub(crate) enum Action {
    Open(Slot),
    Linked,
    Picked(u64, Slot, Result<Vec<PathBuf>, String>),
    Loaded(u64, Slot, Result<Box<Capture>, String>),
    Phase(Option<usize>),
    Probe(Slot, Option<usize>),
    RemoveB,
    Close,
}

#[derive(Default)]
pub(super) struct Page {
    open: bool,
    generation: u64,
    curves: [Option<Result<Box<Capture>, String>>; 2],
    loading: Option<Slot>,
    phase: usize,
    probes: [usize; 2],
}

impl Page {
    pub(super) fn reset(&mut self) {
        *self = Self { generation: self.generation.wrapping_add(1), ..Default::default() };
    }

    fn begin(&mut self, slot: Slot) {
        if slot == Slot::A {
            self.reset();
        } else {
            self.generation = self.generation.wrapping_add(1);
            self.curves[1] = None;
            self.loading = None;
            self.probes[1] = 0;
            if !self.curves[0].as_ref().is_some_and(|a| a.as_ref().is_ok_and(|a| self.phase < a.phases.len())) {
                self.phase = 0;
                self.probes[0] = 0;
            }
        }
        self.open = true;
    }
}

impl Window {
    pub(super) fn curve_action(&mut self, action: Action, context: &ComponentContext<Self>) {
        let page = &mut self.calibration_curve;
        match action {
            Action::Open(slot) => {
                let ask = Open {
                    title: if slot == Slot::A { "Open calibration curve" } else { "Compare calibration curve" },
                    folder: tmr::home::results(),
                    filters: vec![("TMR calibration curves", "*.calibration.json")],
                    multiple: false,
                };
                let generation = page.generation;
                dialogs::open(context, ask, move |files| Message::CalibrationCurve(Action::Picked(generation, slot, files)));
            }
            Action::Picked(generation, slot, files) if generation == page.generation => match files {
                Ok(files) => {
                    if let Some(path) = files.into_iter().next() {
                        self.load_curve(slot, path, None, context);
                    }
                }
                Err(error) => {
                    page.begin(slot);
                    page.curves[slot as usize] = Some(Err(error));
                }
            },
            Action::Linked => {
                page.begin(Slot::A);
                let id = self.display_model().calibration_profile.as_ref().and_then(|p| p.calibration_id.clone());
                if let Some(id) = id {
                    match Capture::path_for_id(&id) {
                        Ok(path) => {
                            // Imported results can carry their original curve alongside the results JSON.
                            let sibling =
                                self.history.as_ref().map(|h| h.run.path.with_file_name(path.file_name().expect("curve filename")));
                            self.load_curve(Slot::A, sibling.unwrap_or(path), Some(id), context);
                        }
                        Err(error) => self.calibration_curve.curves[0] = Some(Err(error)),
                    }
                }
            }
            Action::Loaded(generation, slot, curve) if generation == page.generation => {
                page.loading = None;
                page.curves[slot as usize] = Some(curve);
            }
            Action::Phase(Some(index)) if page.phase != index => {
                page.phase = index;
                page.probes = [0; 2];
            }
            Action::Probe(slot, Some(index)) => page.probes[slot as usize] = index,
            Action::RemoveB => page.begin(Slot::B),
            Action::Close => page.reset(),
            _ => {}
        }
    }

    fn load_curve(&mut self, slot: Slot, path: PathBuf, expected: Option<String>, context: &ComponentContext<Self>) {
        self.calibration_curve.begin(slot);
        self.calibration_curve.loading = Some(slot);
        let generation = self.calibration_curve.generation;
        let bundle = self.history.as_ref().is_some_and(|h| crate::run_bundle::is_staged_result(&h.run.path));
        context.spawn_background(move |_| {
            let path = match &expected {
                Some(_) if bundle && !path.exists() => {
                    return Message::CalibrationCurve(Action::Loaded(
                        generation,
                        slot,
                        Err("This run bundle does not include its calibration curve.".into()),
                    ));
                }
                Some(id) if !path.exists() => Capture::path_for_id(id).unwrap_or(path),
                _ => path,
            };
            let result = Capture::load(&path).and_then(|curve| {
                if expected.as_ref().is_some_and(|id| id != &curve.calibration_id) {
                    Err("This file's calibration ID differs from the run's recorded ID.".into())
                } else {
                    Ok(Box::new(curve))
                }
            });
            Message::CalibrationCurve(Action::Loaded(generation, slot, result))
        });
    }

    pub(super) fn system_with_calibration(&self, row: i32, context: &ViewContext<Self>) -> View {
        let p = self.style();
        let profile = self.display_model().calibration_profile.as_ref();
        let linked = self.calibration_curve.open;
        let button = |title: &'static str, action: fn() -> Action| {
            p.button(Button::new(), title, ButtonStyle::Default).on_click(context.callback(move |()| Message::CalibrationCurve(action())))
        };
        let mut actions: Vec<View> = vec![button("Open calibration curve…", || Action::Open(Slot::A)).into()];
        let page = &self.calibration_curve;
        if matches!(page.curves[0], Some(Ok(_))) {
            let has_b = page.curves[1].is_some() || page.loading == Some(Slot::B);
            actions.push(button(if has_b { "Replace B…" } else { "Compare curve…" }, || Action::Open(Slot::B)).into());
            if has_b {
                actions.push(button("Remove B", || Action::RemoveB).into());
            }
        }
        if linked {
            actions.push(button("System information", || Action::Close).into());
        } else if let Some(profile) = profile {
            let title = if profile.calibration_id.is_some() { "Run calibration" } else { "Calibrated tiers" };
            actions.push(button(title, || Action::Linked).into());
        }
        let heading = StackPanel::new().orientation(Orientation::Horizontal).spacing(p.appearance.item_spacing).children(actions);
        let body = if linked {
            let mut content: Vec<View> = Vec::new();
            if let Some(slot) = page.loading {
                content.push(p.text().text(format!("Loading curve {}…", slot.name())).into());
            }
            for (slot, data) in [Slot::A, Slot::B].into_iter().zip(&page.curves) {
                if let Some(Err(error)) = data {
                    content.push(p.text().text(format!("{} · {error}", slot.name())).text_wrapping(TextWrapping::Wrap).into());
                }
            }
            if let Some(Ok(a)) = &page.curves[0] {
                self.curve_body(a, page.curves[1].as_ref().and_then(|b| b.as_ref().ok()).map(Box::as_ref), &mut content, context);
            } else if let Some(profile) = profile {
                content.push(tier_bars(profile, p));
            }
            ScrollViewer::new()
                .grid_row(1)
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .content(StackPanel::new().spacing(p.appearance.item_spacing).children(content))
                .into()
        } else {
            let (title, blocks) = self.startup_section().expect("system section");
            section_card(1, title, &blocks, p, self.report_mode(context))
        };
        Grid::new()
            .grid_row(row)
            .rows([GridLength::Auto, GridLength::STAR])
            .row_spacing(p.appearance.item_spacing)
            .children((heading, body))
            .into()
    }

    fn curve_body(&self, a: &Capture, b: Option<&Capture>, content: &mut Vec<View>, context: &ViewContext<Self>) {
        let p = self.style();
        let page = &self.calibration_curve;
        let caption = |text: String| p.text().text(text).is_text_selection_enabled(true).text_wrapping(TextWrapping::Wrap);
        let phases = paired_phases(&a.phases, b.map(|b| &b.phases[..]).unwrap_or_default());
        let Some(pair) = phases.get(page.phase) else {
            content.push(caption("No measured phases in these captures.".into()).into());
            return;
        };
        let picker = ComboBox::new()
            .automation_name("Calibration sweep phase")
            .items_source(phases.iter().filter_map(|pair| pair.iter().flatten().next().map(|p| p.label.clone())))
            .selected_index(page.phase)
            .on_selection_changed(context.callback(|i| Message::CalibrationCurve(Action::Phase(i))));
        content.push(p.native_surface(picker).into());

        let mut series = Vec::new();
        let mut inspections = Vec::new();
        let mut guides = std::collections::BTreeMap::<usize, Vec<String>>::new();
        for (slot, curve) in [(Slot::A, Some(a)), (Slot::B, b)] {
            let Some(curve) = curve else { continue };
            let id = slot.name();
            content.push(
                caption(format!(
                    "{id} · {} · {} · {} pages · NUMA {} · {} · {}",
                    curve.cpu.brand,
                    curve.started_at.format("%Y-%m-%d %H:%M UTC"),
                    curve.page_size,
                    curve.placement.node,
                    curve.status.label(),
                    curve.calibration_id,
                ))
                .into(),
            );
            if let Some(error) = &curve.error {
                content.push(caption(error.clone()).into());
            }
            let Some(phase) = pair[slot as usize] else {
                content.push(caption(format!("{id} · This phase was not recorded.")).into());
                continue;
            };
            let cpus = match phase.anchor {
                Anchor::Alone => format!("CPU {}", curve.placement.single),
                Anchor::Siblings => curve.placement.pair.map_or_else(|| "CPUs unrecorded".into(), |pair| format!("CPUs {pair:?}")),
                Anchor::Loaded => format!("{} CPUs {:?}", curve.placement.all.len(), curve.placement.all),
            };
            content.push(
                caption(format!(
                    "{id} · {} · {cpus}{}",
                    phase.anchor.label(),
                    if phase.anchor == Anchor::Alone { "" } else { " · median of each statistic across workers" }
                ))
                .into(),
            );

            let index = page.probes[slot as usize];
            let (layers, picks) = phase_layers(curve, phase, slot, index);
            series.extend(layers);
            if !picks.is_empty() {
                content.push(caption(format!("{id} · {}", picks.join("    "))).into());
            }
            if is_broad(phase) {
                let caches = [("L1D", curve.cpu.l1d_size), ("L2", curve.cpu.l2_size), ("L3", curve.cpu.l3_size)];
                for (name, bytes) in caches {
                    if bytes > 0 {
                        let labels = guides.entry(bytes).or_default();
                        labels.push(format!("{id} {name}"));
                    }
                }
                content.push(
                    caption(format!(
                        "{id} nominal capacity (dashed) · L1D {} · L2 {} · L3 {}",
                        size(caches[0].1),
                        size(caches[1].1),
                        size(caches[2].1)
                    ))
                    .into(),
                );
            }
            if let Some(probe) = phase.probes.get(index) {
                let name = format!("Inspect {id} probe");
                let selector = ComboBox::new()
                    .automation_name(&name)
                    .items_source(phase.probes.iter().map(|p| {
                        format!(
                            "{id} · {} · repeat {}",
                            size(p.statistics.as_ref().map_or(p.requested_bytes, |s| s.working_set_bytes)),
                            p.repeat
                        )
                    }))
                    .selected_index(index)
                    .on_selection_changed(context.callback(move |i| Message::CalibrationCurve(Action::Probe(slot, i))));
                inspections.push(p.native_surface(selector).into());
                inspections.push(caption(probe_detail(slot, phase, probe)).into());
                let mut medians = phase
                    .probes
                    .iter()
                    .filter(|p| p.requested_bytes == probe.requested_bytes)
                    .filter_map(|p| p.statistics.as_ref().map(|s| s.median_ns));
                if let Some(first) = medians.next() {
                    let (lo, hi, n) = medians.fold((first, first, 1), |(lo, hi, n), ns| (lo.min(ns), hi.max(ns), n + 1));
                    if n > 1 {
                        inspections.push(caption(format!("{id} repeat medians · {lo:.2}–{hi:.2} ns ({n} repeats)")).into());
                    }
                }
            }
        }
        let captions: Vec<_> = guides.into_iter().map(|(bytes, labels)| (labels.join("/"), bytes)).collect();
        let guides: Vec<_> = captions.iter().map(|(label, bytes)| (label.as_str(), *bytes)).collect();
        content.push(lines::guided_sizes_panel(
            "Working-set calibration",
            "Dependent read latency (ns)",
            &series,
            (self.width - 2. * p.appearance.outer_margin - 24.).max(1.),
            p,
            &guides,
        ));
        content.extend(inspections);
    }
}

/// Preserve source phase order and keep unmatched phases visible from either capture. Matching an ordinal alone
/// would overlay a sibling sweep with a loaded sweep on a machine that did not record the sibling phase.
fn paired_phases<'a>(a: &'a [Phase], b: &'a [Phase]) -> Vec<[Option<&'a Phase>; 2]> {
    let mut pairs: Vec<_> = a.iter().map(|phase| [Some(phase), None]).collect();
    for phase in b {
        if let Some(pair) = pairs
            .iter_mut()
            .find(|pair| pair[1].is_none() && pair[0].is_some_and(|other| other.anchor == phase.anchor && other.label == phase.label))
        {
            pair[1] = Some(phase);
        } else {
            pairs.push([None, Some(phase)]);
        }
    }
    pairs
}

fn is_broad(phase: &Phase) -> bool {
    phase.anchor == Anchor::Alone && phase.label == "Sweep, one thread"
}

fn phase_layers(curve: &Capture, phase: &Phase, slot: Slot, inspect: usize) -> (Vec<lines::Series>, Vec<String>) {
    let n = slot as usize;
    let colour = if slot == Slot::A { 1 } else { 0 };
    let id = slot.name();
    let mut series = vec![lines::Series {
        id: n,
        colour,
        label: format!("{id} · {}", phase.label),
        points: phase.probes.iter().map(|p| point(slot, phase, p, String::new(), false)).collect(),
    }];
    if let Some(probe) = phase.probes.get(inspect) {
        series.push(lines::Series {
            id: 2 + n,
            colour,
            label: format!("{id} · inspected probe · P5–P95"),
            points: vec![point(slot, phase, probe, String::new(), true)],
        });
    }
    let mut points = Vec::new();
    let mut picks = Vec::new();
    for &tier in CacheTier::all_tiers() {
        if let Some((source, probe)) = curve.pick(tier)
            && (is_broad(phase) || std::ptr::eq(phase, source))
            && let Some(stats) = &probe.statistics
        {
            points.push(lines::Point { x: None, y: None, whisker: None, label: String::new(), detail: String::new() });
            points.push(point(slot, source, probe, format!("{id} {}", tier.name()), true));
            picks.push(format!("{tier} {} · {:.2} ns", size(stats.working_set_bytes), stats.median_ns));
        }
    }
    if !points.is_empty() {
        series.push(lines::Series { id: 3 - n, colour, label: format!("{id} · selected tiers"), points });
    }
    (series, picks)
}

fn size(bytes: usize) -> String {
    if bytes >= 1 << 30 {
        format!("{:.2} GiB", bytes as f64 / (1u64 << 30) as f64)
    } else if bytes >= 1 << 20 {
        format!("{:.2} MiB", bytes as f64 / (1 << 20) as f64)
    } else {
        format!("{:.2} KiB", bytes as f64 / 1024.)
    }
}

fn probe_detail(slot: Slot, phase: &Phase, probe: &Probe) -> String {
    let id = slot.name();
    match &probe.statistics {
        Some(s) => format!(
            "{id} · {} · {} B/worker · repeat {} · P5 {:.2} ns · P50 {:.2} ns · P95 {:.2} ns · spread {:.2}×",
            phase.label, s.working_set_bytes, probe.repeat, s.p5_ns, s.median_ns, s.p95_ns, s.spread_ratio
        ),
        None => format!("{id} · {} · {} B requested · repeat {} · unavailable", phase.label, probe.requested_bytes, probe.repeat),
    }
}

fn point(slot: Slot, phase: &Phase, probe: &Probe, label: String, whisker: bool) -> lines::Point {
    let stats = probe.statistics.as_ref();
    lines::Point {
        x: Some(stats.map_or(probe.requested_bytes, |s| s.working_set_bytes) as f64),
        y: stats.map(|s| s.median_ns),
        whisker: stats.filter(|_| whisker).map(|s| (s.p5_ns, s.p95_ns)),
        detail: if label.is_empty() {
            probe_detail(slot, phase, probe)
        } else {
            format!("{label} selected · {}", probe_detail(slot, phase, probe))
        },
        label,
    }
}

fn tier_bars(profile: &CalibrationSnapshot, p: Style<'_>) -> View {
    let rows: Vec<_> = CacheTier::all_tiers()
        .iter()
        .filter_map(|tier| {
            let saved = profile.tiers.iter().find(|s| s.tier.eq_ignore_ascii_case(tier.name()))?;
            Some(bars::Bar {
                series: *tier as usize,
                label: tier.name().into(),
                value: Some(saved.median_latency_ns),
                printed: format!("{:.2}", saved.median_latency_ns),
                hover: saved.optimal_size.to_string(),
                detail: saved.optimal_size.to_string(),
                ..Default::default()
            })
        })
        .collect();
    bars::panel("Selected cache and memory tiers", "ns", false, &rows, &[], p)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn curve(bytes: usize, ns: f64) -> Capture {
        let cpu = json!({"vendor":"AMD","brand":"lab","l1d_size":32768,"l2_size":524288,"l3_size":33554432});
        let probe = json!({"requested_bytes":bytes,"repeat":1,"statistics":{"working_set_bytes":bytes,
            "p5_ns":ns-1., "median_ns":ns, "p95_ns":ns+1., "spread_ratio":1.1}});
        let now = "2026-12-17T01:02:03Z";
        serde_json::from_value(json!({
            "format":"tmr-calibration-curve","version":1,"calibration_id":"demo","started_at":now,"status":"complete",
            "cpu":cpu,"page_size":"large","placement":{"single":0,"node":0,"nodes":1,"all":[0,1],"per_l3":2},
            "phases":[{"anchor":"alone","label":"Sweep, one thread","probes":[probe]},
                      {"anchor":"alone","label":"L1→L2","probes":[probe]}],
            "selected":{"timestamp":now,"cpu_signature":cpu,"tiers":{"L1":{"tier":"L1","optimal_size":bytes,"median_latency_ns":ns,
                "spread_ratio":1.1,"probes_attempted":1,"converged":true,"fallback_used":false}}}
        }))
        .unwrap()
    }

    #[test]
    fn calibration_overlay_pairs_phases_by_method_and_anchor_and_keeps_gaps() {
        let a = curve(16384, 3.);
        let mut b = curve(32768, 4.);
        b.phases.reverse();
        b.phases[0].anchor = Anchor::Siblings;
        let phases = paired_phases(&a.phases, &b.phases);
        assert_eq!(phases.len(), 3);
        assert!(std::ptr::eq(phases[0][1].unwrap(), &b.phases[1]));
        assert!(phases[1][1].is_none() && phases[2][0].is_none());
    }

    #[test]
    fn calibration_overlay_keeps_actual_probe_sizes_tier_picks_and_run_labelled_tooltips() {
        for (slot, bytes, ns) in [(Slot::A, 16384, 3.), (Slot::B, 32768, 4.)] {
            let c = curve(bytes, ns);
            let (series, picks) = phase_layers(&c, &c.phases[0], slot, 0);
            assert_eq!(series.len(), 3);
            let colour = if slot == Slot::A { 1 } else { 0 };
            assert!(series.iter().all(|s| s.colour == colour && s.label.starts_with(slot.name())));
            assert_eq!((series[0].points[0].x, series[0].points[0].y), (Some(bytes as f64), Some(ns)));
            assert_eq!(series[1].points[0].whisker, Some((ns - 1., ns + 1.)));
            let tier = series[2].points.last().unwrap();
            assert_eq!(tier.label, format!("{} L1", slot.name()));
            assert!(tier.detail.contains("L1→L2") && tier.detail.contains("repeat 1"));
            assert!(picks[0].contains("L1"));
        }
    }
}
