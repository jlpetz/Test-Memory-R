use std::path::PathBuf;

use super::*;
use crate::cache::CacheInfo;
use crate::priorities::Priorities;
use crate::runner::TestDefinition;

/// The run loader and editor recognise the same document, even when it has an ordinary JSON filename.
pub(crate) fn selected_manifest(path: &str) -> Result<Option<(PathBuf, Manifest)>, String> {
    let path = crate::home::config_path(path)?;
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("cfg")) {
        return Ok(None);
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !is_manifest(&bytes) {
        return Ok(None);
    }
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    manifest.validate()?;
    let absolute = std::path::absolute(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Some((absolute, manifest)))
}

pub(crate) struct BlockPlan {
    pub id: String,
    pub label: String,
    pub config: ModernConfig,
    pub passes: u32,
    pub(super) resources: super::resources::Settings,
}

pub struct Resolved {
    pub(crate) recipe: Manifest,
    pub(crate) blocks: Vec<BlockPlan>,
    pub(crate) setup: ModernConfig,
    /// All allocations and the initial window selection use the same snapshot of the account's priority preferences.
    pub(crate) priorities: Priorities,
    /// Original block ordinals that can participate in this invocation. Step IDs always use recipe ordinals.
    pub(super) active: Vec<usize>,
    /// The session's explicit choice to use pageable 4 KiB for this run.
    pub(crate) regular_pages: bool,
}

/// Check the selected cycle steps against the requested dispatch width and CPU requirements without changing the live SIMD dispatch.
pub(super) fn runnable_blocks(
    blocks: &[BlockPlan], recipe: &Manifest, args: &[String], filter: &str, supports: impl Fn(crate::simd::Need) -> bool,
) -> Result<Vec<usize>, String> {
    let matches = crate::runner::test_name_matcher(filter);
    let width = args
        .iter()
        .rev()
        .find_map(|a| a.strip_prefix("width="))
        .or_else(|| recipe.run.settings.get("width").map(String::as_str))
        .or(blocks[0].config.system.width.as_deref())
        .map(crate::simd::Width::parse)
        .transpose()?
        .flatten()
        .unwrap_or_else(crate::simd::Width::widest);
    let mut active = Vec::new();
    // Names can recur across sweep points, cycles and blocks. Resolve each once.
    let mut names = BTreeMap::new();
    for (ordinal, b) in blocks.iter().enumerate() {
        let plan = b.config.plan()?;
        if plan.steps.iter().any(|&i| {
            let name = plan.tests[i].function;
            *names.entry(name).or_insert_with(|| {
                if let Some((actual, _)) = crate::runner::resolve_auto_dispatch_test_at(name, width) {
                    matches(&format!("{actual}_A"), actual, Some(name)) && crate::runner::test_needs(actual, Some(width)).all(&supports)
                } else {
                    matches(name, name, None) && crate::runner::test_needs(name, crate::simd::Width::of_name(name)).all(&supports)
                }
            })
        }) {
            active.push(ordinal);
        }
    }
    Ok(active)
}

impl Resolved {
    /// A duration-limited embedded plan can stop between any two cycles. Its total cannot be known before it runs.
    pub(crate) fn cycle_limit(&self, ranges: &[Option<std::ops::Range<usize>>], outer: Option<u32>) -> Option<u32> {
        let local = self.blocks.iter().zip(ranges).filter(|(_, r)| r.is_some()).try_fold(0u32, |sum, (b, _)| {
            let t = b.config.to_test_suite_timing();
            if t.global_duration_secs.is_some() {
                return None;
            }
            sum.checked_add(b.passes.checked_mul(t.global_cycles?)?)
        })?;
        outer?.checked_mul(local)
    }
    /// The same recipe outline for the Plan tab, config check and startup report. Live placement decides which tier anchors fit.
    pub(crate) fn preview_lines(&self) -> Vec<String> {
        let allocation = match self.recipe.run.allocation {
            Allocation::Once => "allocate once",
            Allocation::PerPlan => "allocate per plan",
        };
        let timing = &self.setup.system.timing;
        let cycles = timing.global_cycles.expect("validated manifest cycle count");
        let limit = timing.global_duration_secs.map_or_else(String::new, |s| format!(" · {s} s run limit"));
        let mut lines = vec![format!("{} · {cycles} outer cycle(s){limit} · {allocation}", self.recipe.name)];
        for (index, block) in self.blocks.iter().enumerate() {
            let definition = &self.recipe.blocks[index].plan;
            let timing = block.config.to_test_suite_timing();
            let cycles = timing.global_cycles.map_or_else(|| "unlimited cycles".into(), |n| format!("{n} local cycle(s)"));
            let time = timing.global_duration_secs.map_or_else(String::new, |s| format!(" · {s} s limit"));
            lines.push(format!("{}. {} [{}] · {} pass(es) · {cycles}{time}", index + 1, block.label, block.id, block.passes));
            match &self.recipe.plans[definition] {
                PlanDefinition::Config { config } => {
                    if let Ok(plan) = config.plan() {
                        lines.push(format!(
                            "{} steps · {}",
                            plan.steps.len(),
                            plan.steps.iter().map(|&i| plan.tests[i].id.unwrap_or(plan.tests[i].function)).collect::<Vec<_>>().join(", ")
                        ));
                    }
                }
                PlanDefinition::Sweep(sweep) => {
                    if let Ok(sizes) = sweep.sizes() {
                        let seconds_per_size = u64::from(sweep.sample_seconds) * u64::from(sweep.repeats) * sweep.metrics.len() as u64;
                        let fixed_budget = sizes.len() as u64 * seconds_per_size;
                        let tier_budget = super::sweep::TIERS.len() as u64 * seconds_per_size;
                        lines.push(format!(
                            "{} · {} s/sample · {} repeat(s) · {} latency measuring thread(s)",
                            sweep.metrics.join(", "),
                            sweep.sample_seconds,
                            sweep.repeats,
                            sweep.measuring_threads
                        ));
                        lines.push(format!(
                            "{} fixed working sets per worker · {}",
                            sizes.len(),
                            sizes
                                .into_iter()
                                .map(|bytes| crate::formatting::ByteSize::from(bytes).to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                        lines.push(format!("Estimated sampling per pass · {fixed_budget} s at the requested sizes + up to {tier_budget} s for tier anchors (setup excluded)."));
                        lines.push("Tier anchors within the range are resolved against each worker's allocation and calibration.".into());
                    }
                }
            }
        }
        if let Some(report) = &self.recipe.report {
            if report.charts.is_empty() {
                lines.push("Plan report · no charts selected".into());
            }
            for chart in &report.charts {
                lines.push(format!("{} · {}", chart.view, chart.blocks.join(", ")));
            }
        } else {
            lines.push("Plan report · all measured charts".into());
        }
        lines
    }

    pub(crate) fn ranges(&self, defs: &[TestDefinition]) -> Vec<Option<std::ops::Range<usize>>> {
        let mut ranges = vec![None::<std::ops::Range<usize>>; self.blocks.len()];
        for (ordinal, def) in defs.iter().enumerate() {
            let block = def
                .id
                .as_deref()
                .and_then(|id| id.strip_prefix('b'))
                .and_then(|s| s.split_once('.'))
                .and_then(|(n, _)| n.parse::<usize>().ok());
            if let Some(range) = block.and_then(|b| ranges.get_mut(b)) {
                range.get_or_insert(ordinal..ordinal + 1).end = ordinal + 1;
            }
        }
        ranges
    }
    pub fn open(path: &str, args: &[String]) -> Result<Option<Self>, String> {
        selected_manifest(path)?.map(|(_, recipe)| Self::from_validated_recipe(recipe, args)).transpose()
    }

    pub fn from_recipe(recipe: Manifest, args: &[String]) -> Result<Self, String> {
        recipe.validate()?;
        Self::from_validated_recipe(recipe, args)
    }

    pub(crate) fn from_validated_recipe(recipe: Manifest, args: &[String]) -> Result<Self, String> {
        Self::resolve_with_priorities(recipe, args, Priorities::saved())
    }

    pub(super) fn resolve_with_priorities(recipe: Manifest, args: &[String], priorities: Priorities) -> Result<Self, String> {
        let defaults = recipe
            .blocks
            .iter()
            .find_map(|b| match &recipe.plans[&b.plan] {
                PlanDefinition::Config { config } => Some((**config).clone()),
                _ => None,
            })
            .unwrap_or_else(ModernConfig::create_demo_config);
        let mut blocks = Vec::new();
        let timing_options: Vec<_> = args.iter().filter(|a| a.starts_with("cycles=") || a.starts_with("duration=")).cloned().collect();
        let timing_options = crate::params::parse_and_validate_args(&timing_options)?;
        let outer_cycles = crate::params::get_u32(&timing_options, "cycles", recipe.run.cycles);
        for (ordinal, block) in recipe.blocks.iter().enumerate() {
            let config = match &recipe.plans[&block.plan] {
                PlanDefinition::Config { config } => (**config).clone(),
                PlanDefinition::Sweep(s) => s.config(&defaults)?,
            };
            let timing = config.to_test_suite_timing();
            if timing.global_cycles.is_none()
                && timing.global_duration_secs.is_none()
                && (ordinal + 1 < recipe.blocks.len() || block.passes > 1 || outer_cycles > 1)
            {
                return Err(format!("block {:?} has unlimited local cycles and would prevent the next visit from starting", block.id));
            }
            let resources = super::resources::Settings::new(&config, &recipe.plans[&block.plan], &recipe.run.settings, args, priorities)
                .map_err(|e| format!("block {:?}: {e}", block.id))?;
            blocks.push(BlockPlan { id: block.id.clone(), label: block.label.clone(), config, passes: block.passes, resources });
        }
        super::resources::check_shared(&blocks, recipe.run.allocation, &recipe.run.settings, args)?;
        let active = if let Some(filter) = crate::session::test_filter(args) {
            let active = runnable_blocks(&blocks, &recipe, args, filter, |need| need.check().is_ok())?;
            if active.is_empty() {
                return Err(format!("No runnable step in this experiment matches test={filter}"));
            }
            active
        } else {
            (0..blocks.len()).collect()
        };
        let mut setup = blocks[active[0]].config.clone();
        setup.metadata.name = recipe.name.clone();
        setup.system.timing.global_cycles = Some(outer_cycles);
        setup.system.timing.global_duration_secs =
            timing_options.contains_key("duration").then(|| crate::params::get_u32(&timing_options, "duration", 0));
        Ok(Self { recipe, blocks, setup, priorities, active, regular_pages: false })
    }

    pub(crate) fn first_block(&self) -> usize {
        self.active[0]
    }

    pub(crate) fn definitions(&self, info: &CacheInfo) -> Result<Vec<TestDefinition>, String> {
        let mut out = Vec::new();
        for (n, b) in self.blocks.iter().enumerate() {
            let (steps, _) = crate::runner::create_test_definitions_from_config(&b.config, info)?;
            let sweep_range = match &self.recipe.plans[&self.recipe.blocks[n].plan] {
                PlanDefinition::Sweep(s) => Some(s.range()?),
                _ => None,
            };
            for (local, mut step) in steps.into_iter().enumerate() {
                step.config.sweep_range = sweep_range.map(|range| match step.config.extent_mode {
                    crate::tests::ExtentMode::Absolute { size_bytes } => (size_bytes, size_bytes),
                    _ => range,
                });
                step.test_index = out.len();
                // Registration and local config IDs may repeat. This ID also survives filtering for unsupported CPU features.
                step.id = Some(format!("b{n}.{}:{}", local + 1, step.id.as_deref().unwrap_or(step.actual_name)));
                out.push(step);
            }
        }
        Ok(out)
    }

    pub(crate) fn annotate(&self, steps: &mut [crate::run_context::TestConfigSnapshot], channels: Option<u32>) {
        for step in steps {
            let Some(id) = step.id.as_deref() else { continue };
            let Some((group, local_id)) = id.split_once(':') else { continue };
            let Some((n, local)) = group
                .strip_prefix('b')
                .and_then(|s| s.split_once('.'))
                .and_then(|(b, i)| Some((b.parse::<usize>().ok()?, i.parse::<usize>().ok()?.checked_sub(1)?)))
            else {
                continue;
            };
            let block = &self.blocks[n];
            step.manifest_block = Some(block.id.clone());
            step.manifest_channels = Some(channels.unwrap_or_else(|| block.config.channels()));
            let local_label = if block.config.legacy_metadata.is_some() { format!("Test {local_id}") } else { local_id.to_owned() };
            step.label = format!("{} · {} ({})", block.label, step.name, local_label);
            if let PlanDefinition::Sweep(sweep) = &self.recipe.plans[&self.recipe.blocks[n].plan]
                && let Some(entry) = block.config.test_sequence.get(local).filter(|e| e.id.as_deref() == Some(local_id))
            {
                step.sweep = sweep.sample_for(entry, &block.id, &block.label);
            }
        }
    }
}
