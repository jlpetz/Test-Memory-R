//! Resolve resource defaults before allocation. Later visits repeat the same CPU selection and sample then-available physical memory.

use std::collections::BTreeMap;

use super::resolve::BlockPlan;
use super::{Allocation, PlanDefinition, Resolved};
use crate::config::{MemoryAllocationConfig, ModernConfig};
use crate::cpu_selection::CpuSettings;
use crate::memory::allocation_strategy::{AllocationMode, EnhancedMemoryStrategy};
use crate::memory::allocator::{PageSizeLevel, RegularPages};
use crate::params::{self, ParamValue};
use crate::priorities::Priorities;
use crate::runner::ThreadPriority;

pub(super) const ALLOCATION_KEYS: &[&str] = &[
    "memory", "cpus", "cputype", "skip-cores", "cpu-stride", "minpage", "maxpage", "hugechunk", "largechunk", "largefloor",
    "blkroundtarget", "blkround", "priority",
];

pub(super) struct Settings {
    strategy: EnhancedMemoryStrategy,
    cpu: CpuSettings,
    allocator: MemoryAllocationConfig,
    priority: ThreadPriority,
    /// These command-line defaults fill only unspecified invocation options for the first, normal session setup.
    defaults: BTreeMap<String, String>,
}

impl Settings {
    pub(super) fn new(
        config: &ModernConfig, definition: &PlanDefinition, global: &BTreeMap<String, String>, args: &[String], priorities: Priorities,
    ) -> Result<Self, String> {
        let mut defaults = match definition {
            PlanDefinition::Sweep(sweep) => sweep.resources.clone(),
            PlanDefinition::Config { .. } => BTreeMap::new(),
        };
        defaults.extend(global.clone());
        let mut args_for_allocation: Vec<_> = defaults
            .iter()
            .filter(|(key, _)| ALLOCATION_KEYS.contains(&key.as_str()))
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        args_for_allocation.extend(
            args.iter()
                .filter(|arg| {
                    arg.as_str() == "--disable-pinning" || arg.split_once('=').is_some_and(|(key, _)| ALLOCATION_KEYS.contains(&key))
                })
                .cloned(),
        );
        let parsed = params::parse_and_validate_args(&args_for_allocation)?;
        let strategy = match parsed.get("memory") {
            Some(ParamValue::String(spec)) => EnhancedMemoryStrategy { allocation_mode: AllocationMode::parse(spec)? },
            _ => config.to_memory_strategy(),
        };
        let cpu = config.system.cpu_settings().overridden(&parsed);
        cpu.request()?;
        let mut allocator = config.system.memory_allocation.clone();
        allocator.min_page_size = params::get_string(&parsed, "minpage", &allocator.min_page_size);
        allocator.max_page_size = params::get_string(&parsed, "maxpage", &allocator.max_page_size);
        for key in MemoryAllocationConfig::BLOCK_PARAMS {
            if let Some(ParamValue::String(value)) = parsed.get(key) {
                allocator.set_block_param(key, value);
            }
        }
        allocator.share_rounding()?;
        let min = PageSizeLevel::from_config_str(&allocator.min_page_size);
        let max = PageSizeLevel::from_config_str(&allocator.max_page_size);
        if min > max
            || (max == PageSizeLevel::Regular
                && RegularPages::from_config_str(&allocator.min_page_size) != RegularPages::from_config_str(&allocator.max_page_size))
        {
            return Err(format!("incompatible page range {} to {}", allocator.min_page_size, allocator.max_page_size));
        }
        let (priority, _) = priorities.resolve(&parsed, config.system.thread_priority.as_deref())?;
        Ok(Self { strategy, cpu, allocator, priority, defaults })
    }

    fn difference(&self, other: &Self) -> Result<Option<&'static str>, String> {
        let a = &self.cpu;
        let b = &other.cpu;
        let pages = |raw: &str| (PageSizeLevel::from_config_str(raw), RegularPages::from_config_str(raw));
        let (aa, bb) = (&self.allocator, &other.allocator);
        let (a_blocks, b_blocks) = (aa.block_sizing()?, bb.block_sizing()?);
        let (a_share, b_share) = (aa.share_rounding()?, bb.share_rounding()?);
        Ok([
            ("memory", self.strategy.describe_spec() != other.strategy.describe_spec()),
            ("cputype", a.cpu_type != b.cpu_type),
            ("cpus", a.cpus != b.cpus),
            ("skip-cores", a.request()?.skip != b.request()?.skip),
            ("cpu-stride", a.pinning.stride_spec != b.pinning.stride_spec),
            ("enable_pinning", a.pinning.enable_pinning != b.pinning.enable_pinning),
            ("avoid_smt_doubling", a.request()?.one_per_core != b.request()?.one_per_core),
            ("priority", self.priority != other.priority),
            ("minpage", pages(&aa.min_page_size) != pages(&bb.min_page_size)),
            ("maxpage", pages(&aa.max_page_size) != pages(&bb.max_page_size)),
            ("hugechunk", a_blocks.huge_chunk != b_blocks.huge_chunk),
            ("largechunk", a_blocks.large_chunk != b_blocks.large_chunk),
            ("largefloor", a_blocks.large_floor != b_blocks.large_floor),
            ("blkround", a_share.direction != b_share.direction),
            ("blkroundtarget", a_share.step_bytes != b_share.step_bytes),
        ]
        .into_iter()
        .find(|(_, different)| *different)
        .map(|(field, _)| field))
    }
}

pub(super) fn check_shared(
    blocks: &[BlockPlan], policy: Allocation, global: &BTreeMap<String, String>, args: &[String],
) -> Result<(), String> {
    let first = &blocks[0];
    let setting = |key: &str| {
        args.iter()
            .rev()
            .filter_map(|a| a.split_once('='))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v)
            .or_else(|| global.get(key).map(String::as_str))
    };
    let width = setting("width");
    for other in &blocks[1..] {
        let (a, b) = (&first.config.system, &other.config.system);
        let conflict = |key: &str| {
            format!(
                "blocks {:?} and {:?} have conflicting {key}; set a common run setting or align the embedded definitions",
                first.id, other.id
            )
        };
        if policy == Allocation::Once
            && let Some(key) = first.resources.difference(&other.resources)?
        {
            return Err(format!("{} or select allocation=per_plan", conflict(key)));
        }
        for (key, diff) in [
            ("errors", first.config.to_error_mode() != other.config.to_error_mode()),
            ("record", !a.record.as_deref().unwrap_or("full").eq_ignore_ascii_case(b.record.as_deref().unwrap_or("full"))),
            ("seal", !a.seal.as_deref().unwrap_or("tmr").eq_ignore_ascii_case(b.seal.as_deref().unwrap_or("tmr"))),
            ("width", !a.width.as_deref().unwrap_or("auto").eq_ignore_ascii_case(b.width.as_deref().unwrap_or("auto"))),
            (
                "seal-width",
                !a.seal_width
                    .as_deref()
                    .or(width)
                    .or(a.width.as_deref())
                    .unwrap_or("auto")
                    .eq_ignore_ascii_case(b.seal_width.as_deref().or(width).or(b.width.as_deref()).unwrap_or("auto")),
            ),
            ("live", a.live != b.live),
            ("live-keep", a.live_keep != b.live_keep),
        ] {
            if diff && setting(key).is_none() {
                return Err(conflict(key));
            }
        }
    }
    Ok(())
}

impl Resolved {
    pub(crate) fn setup_preview(&self, args: &[String]) -> Result<crate::frontend::preflight::SetupSettings, String> {
        self.setup_preview_with(args, |need| need.check().is_ok())
    }

    fn setup_preview_with(
        &self, args: &[String], supports: impl Fn(crate::simd::Need) -> bool,
    ) -> Result<crate::frontend::preflight::SetupSettings, String> {
        // Sliders apply the live argument string on top of this file's defaults, including after removing an override.
        let ordinal = self.first_block();
        let first = &self.blocks[ordinal];
        let intrinsic = Settings::new(
            &first.config,
            &self.recipe.plans[&self.recipe.blocks[ordinal].plan],
            &self.recipe.run.settings,
            &[],
            self.priorities,
        )
        .ok();
        let settings = intrinsic.as_ref().unwrap_or(&first.resources);
        // The unfiltered run resolves resource settings before ISA pruning. Show only the pools that can actually start on this CPU.
        let available;
        let active = if crate::session::test_filter(args).is_some() {
            &self.active
        } else {
            available = super::resolve::runnable_blocks(&self.blocks, &self.recipe, args, "*", supports)?;
            if available.is_empty() {
                return Err("No runnable step in this experiment is supported on this CPU".into());
            }
            &available
        };
        let mut plan_priorities = Vec::new();
        for &ordinal in active {
            let priority = self.blocks[ordinal].resources.priority;
            if !plan_priorities.contains(&priority) {
                plan_priorities.push(priority);
            }
        }
        Ok(crate::frontend::preflight::SetupSettings {
            cpu: settings.cpu.clone(),
            plan_priorities,
            memory: settings.strategy.clone(),
            blocks: settings.allocator.clone(),
            manifest_preview: self.preview_lines(),
        })
    }

    pub(crate) fn first_args(&self, invocation: &[String]) -> Vec<String> {
        self.blocks[self.first_block()]
            .resources
            .defaults
            .iter()
            .filter(|(k, _)| !invocation.iter().any(|arg| arg.split_once('=').is_some_and(|(key, _)| key == *k)))
            .map(|(k, v)| format!("{k}={v}"))
            .collect()
    }

    pub(crate) fn wants_large_pages(&self) -> bool {
        self.active
            .iter()
            .any(|&i| PageSizeLevel::from_config_str(&self.blocks[i].resources.allocator.max_page_size) > PageSizeLevel::Regular)
    }

    pub(crate) fn worker_priority(&self, block: usize) -> ThreadPriority {
        self.blocks[block].resources.priority
    }

    /// Invoke after dropping the last allocation and before constructing this visit's workers and cache-sized tests.
    pub(crate) fn allocation(
        &self, index: usize, initial: &crate::RuntimeConfig,
    ) -> Result<(crate::layout::EnhancedMemoryLayout, crate::RuntimeConfig), String> {
        let block = self.blocks.get(index).ok_or("unknown allocation block")?;
        let resources = &block.resources;
        let cpu =
            crate::cpu_selection::choose(&crate::cpu_selection::cores(crate::cpu_topology::get_cpu_topology()), &resources.cpu.request()?)?;
        let mut allocator = resources.allocator.clone();
        if self.regular_pages {
            allocator.min_page_size = "reg-page".into();
            allocator.max_page_size = "reg-page".into();
        }
        let layout = resources.strategy.create_layout(cpu.cpu_list.len(), allocator.share_rounding()?)?;
        let runtime = crate::RuntimeConfig {
            memory_backend: initial.memory_backend,
            large_pages_available: initial.large_pages_available,
            cpu_list: Some(cpu.cpu_list),
            pin_threads: resources.cpu.pinning.enable_pinning,
            thread_priority: resources.priority,
            enhanced_memory_strategy: resources.strategy.clone(),
            memory_allocation: allocator,
        };
        crate::set_active_threads_per_core(cpu.threads_per_core);
        crate::tests::set_active_threads_per_l3(cpu.threads_per_l3);
        Ok((layout, runtime))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{Manifest, Sweep};

    fn recipe() -> Manifest {
        let mut recipe = Manifest::new("Resources".into());
        for n in [1, 2] {
            let mut sweep = Sweep::default();
            sweep.resources.extend([("memory".into(), format!("{n}GiB-target")), ("cpus".into(), n.to_string())]);
            recipe.add_plan(format!("Sweep {n}"), PlanDefinition::Sweep(sweep));
        }
        recipe
    }

    #[test]
    fn loading_shipped_tmr_config_and_plan_uses_native_rounding() {
        use crate::memory::allocation_strategy::RoundDirection;
        let check = |allocation: &MemoryAllocationConfig| {
            let rounding = allocation.share_rounding().unwrap();
            assert_eq!((rounding.step_bytes, rounding.direction), (16 * crate::constants::BYTES_PER_MIB, RoundDirection::Up));
        };
        let config = crate::config::load_config(concat!(env!("CARGO_MANIFEST_DIR"), "/dist/configs/access_geometry.json")).unwrap();
        check(&config.system.memory_allocation);
        let manifest = serde_json::from_str(include_str!("../../dist/configs/cold-warm.tmrplan.json")).unwrap();
        let plan = Resolved::from_recipe(manifest, &[]).unwrap();
        for block in &plan.blocks {
            check(&block.resources.allocator);
        }
    }

    #[test]
    fn allocation_validates_resolved_resources_and_first_sweep_honours_cli() {
        let mut recipe = recipe();
        assert!(Resolved::from_recipe(recipe.clone(), &[]).err().unwrap().contains("memory"));
        recipe.run.settings.insert("memory".into(), "3GiB-target".into());
        assert!(Resolved::from_recipe(recipe.clone(), &[]).err().unwrap().contains("cpus"));
        let args = vec!["tmr".into(), "cpus=1".into()];
        let shared = Resolved::from_recipe(recipe.clone(), &args).unwrap();
        assert_eq!(shared.first_args(&args), ["memory=3GiB-target"]);
        assert!(shared.blocks.iter().all(|b| b.resources.strategy.describe_spec() == "3GiB-target" && b.resources.cpu.cpus == "1"));
        recipe.run.allocation = Allocation::PerPlan;
        recipe.run.settings.clear();
        let separate = Resolved::from_recipe(recipe, &[]).unwrap();
        assert_eq!(separate.first_args(&[]), ["cpus=1", "memory=1GiB-target"]);
        assert_eq!(separate.blocks[1].resources.strategy.describe_spec(), "2GiB-target");
        assert_eq!(separate.blocks[1].resources.cpu.cpus, "2");
    }

    #[test]
    fn huge_only_step_validation_uses_manifest_settings_and_invocation_overrides() {
        let mut config = ModernConfig::create_demo_config();
        config.system.memory_allocation.min_page_size = "huge".into();
        config.system.memory_allocation.set_block_param("blkroundtarget", "16MiB");
        let mut recipe = Manifest::new("Huge pages".into());
        recipe.add_plan("Test".into(), PlanDefinition::Config { config: Box::new(config.clone()) });
        let step = |recipe: &Manifest, args: &[String]| -> Result<u64, String> {
            let resolved = Resolved::from_recipe(recipe.clone(), args)?;
            Ok(resolved.blocks[0].resources.allocator.share_rounding()?.step_bytes)
        };
        assert!(step(&recipe, &[]).unwrap_err().contains("blkroundtarget=16MiB cannot be used with minpage=huge maxpage=huge"));
        assert_eq!(step(&recipe, &["minpage=large".into()]).unwrap(), 16 * crate::constants::BYTES_PER_MIB);
        recipe.run.settings.insert("blkroundtarget".into(), "1GiB".into());
        assert_eq!(step(&recipe, &[]).unwrap(), crate::constants::BYTES_PER_GIB);
        assert!(step(&recipe, &["blkroundtarget=32MiB".into()]).unwrap_err().contains("blkroundtarget=32MiB"));

        config.system.memory_allocation.set_block_param("largefloor", "32MiB");
        recipe.plans.insert("unused".into(), PlanDefinition::Config { config: Box::new(config) });
        let error = recipe.validate().unwrap_err();
        assert!(error.contains("plan unused") && error.contains("multiple of largefloor"), "{error}");
    }

    #[test]
    fn manifest_workers_use_the_saved_priority_unless_the_plan_or_invocation_overrides_it() {
        use ThreadPriority::{AboveNormal, High, Normal, Realtime};

        let config = ModernConfig::create_demo_config();
        let mut recipe = Manifest::new("Priorities".into());
        recipe.add_plan("First".into(), PlanDefinition::Config { config: Box::new(config.clone()) });
        let second = recipe.add_plan("Second".into(), PlanDefinition::Config { config: Box::new(config) });
        let saved = Priorities { worker: Normal, window: Some(Realtime) };
        let resolve = |recipe: &Manifest, saved, args: &[String]| Resolved::resolve_with_priorities(recipe.clone(), args, saved);
        let worker_priorities = |plan: &Resolved| plan.blocks.iter().map(|b| b.resources.priority).collect::<Vec<_>>();
        for policy in [Allocation::Once, Allocation::PerPlan] {
            recipe.run.allocation = policy;
            assert_eq!(worker_priorities(&resolve(&recipe, Priorities::default(), &[]).unwrap()), [AboveNormal; 2]);
            assert_eq!(worker_priorities(&resolve(&recipe, saved, &[]).unwrap()), [Normal; 2]);
        }

        let PlanDefinition::Config { config } = recipe.plans.get_mut(&second).unwrap() else { unreachable!() };
        config.system.thread_priority = Some("high".into());
        assert_eq!(worker_priorities(&resolve(&recipe, saved, &[]).unwrap()), [Normal, High]);
        assert_eq!(resolve(&recipe, saved, &[]).unwrap().setup_preview(&[]).unwrap().plan_priorities, [Normal, High]);
        recipe.run.allocation = Allocation::Once;
        assert!(resolve(&recipe, saved, &[]).err().unwrap().contains("conflicting priority"));
        assert_eq!(worker_priorities(&resolve(&recipe, Priorities { worker: High, ..saved }, &[]).unwrap()), [High; 2]);

        recipe.run.settings.insert("priority".into(), "above-normal".into());
        for (args, expected) in [(vec![], AboveNormal), (vec!["priority=realtime".into()], Realtime)] {
            let plan = resolve(&recipe, saved, &args).unwrap();
            assert_eq!(worker_priorities(&plan), [expected; 2]);
            assert_eq!(plan.setup_preview(&args).unwrap().plan_priorities, [expected]);
            let defaults = plan.first_args(&args);
            let parsed = params::parse_and_validate_args(&[args, defaults].concat()).unwrap();
            assert_eq!(plan.priorities.resolve(&parsed, plan.setup.system.thread_priority.as_deref()).unwrap(), (expected, Realtime));
        }
    }

    #[test]
    fn unfiltered_worker_preview_skips_only_the_blocks_the_cpu_cannot_run() {
        use ThreadPriority::{High, Normal};

        use crate::simd::{Need, Width};

        let mut recipe = Manifest::new("Different worker priorities".into());
        recipe.run.allocation = Allocation::PerPlan;
        for (name, priority) in [("Mem-StuckBit512", High), ("Mem-StuckBit256", Normal)] {
            let mut config = ModernConfig::create_demo_config();
            config.system.thread_priority = Some(priority.to_string());
            config.cycle_order = None;
            config.test_sequence = vec![crate::config::TestConfig { function: name.into(), enabled: true, ..Default::default() }];
            recipe.add_plan(name.into(), PlanDefinition::Config { config: Box::new(config) });
        }
        let plan = Resolved::resolve_with_priorities(recipe, &[], Priorities::default()).unwrap();
        let preview = |supports: fn(Need) -> bool| plan.setup_preview_with(&[], supports).map(|s| s.plan_priorities);
        assert_eq!(preview(|_| true).unwrap(), [High, Normal]);
        assert_eq!(preview(|need| need != Need::Width(Width::W512)).unwrap(), [Normal]);
        assert!(preview(|_| false).is_err());
        assert_eq!(plan.first_block(), 0, "the run's resource preflight still uses the configured first block");
    }

    #[test]
    fn filtered_allocation_preflights_the_first_surviving_block() {
        let mut recipe = recipe();
        let first = recipe.blocks[0].plan.clone();
        let second = recipe.blocks[1].plan.clone();
        let PlanDefinition::Sweep(omitted) = recipe.plans.get_mut(&first).unwrap() else { unreachable!() };
        omitted.resources.insert("skip-cores".into(), "999".into());
        omitted.resources.insert("priority".into(), "realtime".into());
        let PlanDefinition::Sweep(chosen) = recipe.plans.get_mut(&second).unwrap() else { unreachable!() };
        chosen.metrics = vec!["random-read".into()];
        chosen.resources.extend([("minpage".into(), "reg-page".into()), ("maxpage".into(), "reg-page".into())]);
        let args = vec!["test=Lat-*".into(), "test=Spd-Indexed-Rand-*".into()];
        recipe.run.allocation = Allocation::PerPlan;
        let filtered = Resolved::resolve_with_priorities(recipe.clone(), &args, Priorities::default()).unwrap();
        assert_eq!(filtered.first_block(), 1);
        assert_eq!(filtered.first_args(&args), ["cpus=2", "maxpage=reg-page", "memory=2GiB-target", "minpage=reg-page"]);
        assert!(!filtered.wants_large_pages());
        let preview = filtered.setup_preview(&args).unwrap();
        assert_eq!(preview.plan_priorities, [ThreadPriority::AboveNormal]);
        assert_eq!(preview.cpu.cpus, "2");
        assert_eq!(preview.memory.describe_spec(), "2GiB-target");
        assert_eq!(filtered.setup.test_sequence[0].function, "Spd-Indexed-Rand-Read-256");
        let mut steps = filtered.definitions(&crate::cache::CacheInfo::default()).unwrap();
        crate::runner::retain_matching(&mut steps, crate::session::test_filter(&args).unwrap());
        assert_eq!(filtered.ranges(&steps), [None, Some(0..steps.len())]);

        recipe.run.allocation = Allocation::Once;
        // Shared allocations must still agree across the full recipe. Give both blocks the same physical resource settings.
        let PlanDefinition::Sweep(chosen) = &recipe.plans[&second] else { unreachable!() };
        let shared_resources = chosen.resources.clone();
        let PlanDefinition::Sweep(omitted) = recipe.plans.get_mut(&first).unwrap() else { unreachable!() };
        omitted.resources = shared_resources;
        let shared = Resolved::from_recipe(recipe, &args).unwrap();
        assert_eq!(shared.first_block(), 1);
        assert_eq!(shared.first_args(&args), filtered.first_args(&args));
        assert_eq!(shared.setup.test_sequence[0].function, "Spd-Indexed-Rand-Read-256");
    }
}
