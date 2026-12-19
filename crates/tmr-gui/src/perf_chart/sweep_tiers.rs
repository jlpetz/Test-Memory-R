//! Lay out the measured tier points from a sweep as comparable horizontal rows.
use std::collections::{BTreeMap, BTreeSet};

use super::{Bar, BarOrder, ChartPoint, MeasurementMethod, Series, SweepGeometry};

pub(super) fn method_label(point: &ChartPoint) -> &str {
    use MeasurementMethod::*;
    match point.registered_method {
        Some(DependentReadV1) => "Read P50",
        Some(IndexedSequentialReadV1) => "Seq read",
        Some(IndexedSequentialWriteV1) => "Seq write",
        Some(IndexedSequentialCopyV1) => "Seq copy",
        Some(IndexedRandomReadV1) => "Shuffled read",
        Some(IndexedRandomWriteV1) => "Shuffled write",
        Some(IndexedRandomCopyV1) => "Shuffled copy",
        _ => point.method.as_deref().unwrap_or("Sweep"),
    }
}

type TierKey<'a> = (usize, &'a str, &'a str, Option<&'a str>);
type RunsByGeometry = Vec<BTreeMap<SweepGeometry, Bar>>;

/// Each tier can have a different resolved working set on each machine.
#[derive(Default)]
pub(super) struct TierRows<'a> {
    groups: BTreeMap<TierKey<'a>, RunsByGeometry>,
}

impl<'a> TierRows<'a> {
    pub fn insert(&mut self, key: (&'a str, &'a str, Option<&'a str>), geometry: SweepGeometry, slot: usize, count: usize, row: Bar) {
        let (tier, series, method) = key;
        let rank = ["L1", "L2", "L3", "DRAM", "DRAM-Full"].iter().position(|&t| t == tier).unwrap_or(usize::MAX);
        let runs =
            self.groups.entry((rank, tier, series, method)).or_insert_with(|| std::iter::repeat_with(BTreeMap::new).take(count).collect());
        runs[slot].insert(geometry, row);
    }

    /// DRAM and cache use independent axes so the DRAM bars remain readable beside L1.
    pub fn finish(self, series: &[Series<'_>], order: BarOrder) -> [Vec<Bar>; 2] {
        let mut result = [Vec::new(), Vec::new()];
        for ((_, tier, _, _), mut runs) in self.groups {
            let panel = &mut result[usize::from(matches!(tier, "L1" | "L2" | "L3"))];
            if runs.iter().any(|r| r.len() > 1) {
                // If a visit contains multiple geometries at one tier, pair only the same geometry across runs.
                let geometries: BTreeSet<_> = runs.iter().flat_map(|r| r.keys().copied()).collect();
                for geometry in geometries {
                    append_group(panel, runs.iter_mut().map(|r| r.remove(&geometry)).collect(), series, order);
                }
            } else {
                append_group(panel, runs.into_iter().map(|r| r.into_values().next()).collect(), series, order);
            }
        }
        result
    }
}

fn append_group(panel: &mut Vec<Bar>, group: Vec<Option<Bar>>, series: &[Series<'_>], order: BarOrder) {
    let label = group.iter().flatten().next().expect("a tier row created this group").label.clone();
    let mut rows: Vec<_> = group
        .into_iter()
        .zip(series)
        .map(|(row, run)| {
            row.unwrap_or_else(|| {
                let detail = format!("{} · {label} · Not recorded", run.label);
                Bar {
                    series: run.colour,
                    run: run.letter.into(),
                    hover: detail.clone(),
                    detail,
                    printed: "Not recorded".into(),
                    ..Default::default()
                }
            })
        })
        .collect();
    if order != BarOrder::Legend {
        rows.sort_by(|a, b| order.compare(a.value, b.value));
    }
    for (i, mut row) in rows.into_iter().enumerate() {
        row.label = if i == 0 { label.clone() } else { String::new() };
        panel.push(row);
    }
}
