//! Read-only machine information, CPU selection and memory sizing for the idle window.
use super::{CacheInfo, CpuInfo, MemoryModule};
use crate::config::MemoryAllocationConfig;
pub use crate::cpu_selection::CpuSettings;
use crate::cpu_selection::{self, Core};
use crate::cpu_topology::{CorePriority, TopologyDetectionMethod, detect_for};
pub use crate::memory::allocation_strategy::{AllocationMode, ReserveAmount, RoundDirection, ShareRounding};
use crate::memory::allocation_strategy::{AllocationResult, EnhancedMemoryStrategy, SystemMemoryInfo};
use crate::runner::ThreadPriority;
use crate::session::{CACHE_DEFAULTS, MODE_FLAGS, QUICK_DEFAULTS, RAM_DEFAULTS};

pub struct CpuInventory(Vec<Core>);

impl CpuInventory {
    pub fn detect(method: &str, priority: &str) -> Result<Self, String> {
        let method = TopologyDetectionMethod::parse(method).ok_or_else(|| format!("Unknown topology method '{method}'"))?;
        let topology = detect_for(method, CorePriority::parse(priority)?);
        Ok(Self(cpu_selection::cores(&topology)))
    }

    pub fn cores(&self) -> usize {
        self.0.len()
    }

    pub fn logical(&self) -> usize {
        self.0.iter().map(|core| core.cpus.len()).sum()
    }

    /// Physical core IDs in the order shown by the numbered-core slider.
    pub fn core_ids(&self) -> impl ExactSizeIterator<Item = usize> + '_ {
        self.0.iter().map(|core| core.id)
    }

    pub fn select(&self, settings: &CpuSettings) -> Result<CpuPreview, String> {
        let request = settings.request()?;
        let choice = cpu_selection::choose(&self.0, &request)?;
        Ok(CpuPreview {
            workers: choice.cpu_list.len(),
            available: choice.available,
            skipped: choice.skipped,
            logical_ids: choice.cpu_list,
        })
    }

    /// Largest exact worker request that can be placed. A numeric stride spaces primary cores before SMT siblings can be selected.
    pub fn max_workers(&self, settings: &CpuSettings) -> Result<usize, String> {
        let request = settings.request()?;
        let all = cpu_selection::choose(&self.0, &cpu_selection::Request { cpus: "100%", stride: None, ..request })?;
        let cores = self.cores() - all.skipped.len();
        match request.stride.and_then(|s| s.parse::<usize>().ok()) {
            Some(stride) if stride > 1 && cores > 1 => Ok(1 + (cores - 1) / stride),
            _ => Ok(all.cpu_list.len()),
        }
    }
}

pub struct CpuPreview {
    pub workers: usize,
    pub available: usize,
    pub skipped: Vec<usize>,
    pub logical_ids: Vec<usize>,
}

pub struct Host {
    pub cpu: CpuInfo,
    pub cache: CacheInfo,
    pub modules: Vec<MemoryModule>,
    pub ram_bytes: Option<u64>,
    pub installed_bytes: Option<u64>,
    pub inventory: CpuInventory,
}

impl Host {
    pub fn detect() -> Self {
        let inventory = CpuInventory(cpu_selection::cores(&detect_for(TopologyDetectionMethod::Auto, CorePriority::Equal)));
        let info = crate::cache::SystemInfo::with_caches(
            inventory.cores(),
            inventory.logical(),
            crate::cache::CacheInfo::sizes(inventory.cores()),
        );
        let (cpu, cache) = crate::reporting::system_info_builder::cpu_and_caches(&info, &crate::detect_simd_capabilities());
        Self {
            cpu,
            cache,
            modules: crate::smbios::preview_modules(),
            inventory,
            ram_bytes: crate::runner::memory_status().map(|m| m.total_phys),
            installed_bytes: SystemMemoryInfo::installed_bytes().ok(),
        }
    }
}

#[derive(Default)]
pub struct SetupSettings {
    pub manifest_preview: Vec<String>,
    pub cpu: CpuSettings,
    /// Active worker priorities in first-use order. An empty list inherits the account setting.
    pub(crate) plan_priorities: Vec<ThreadPriority>,
    pub(crate) memory: EnhancedMemoryStrategy,
    pub(crate) blocks: MemoryAllocationConfig,
}

/// Keep a valid source recipe available to edit even when its effective invocation cannot run.
pub struct SetupFile {
    pub manifest: Option<(std::path::PathBuf, crate::manifest::Manifest)>,
    pub settings: Result<SetupSettings, String>,
}

impl SetupFile {
    /// Only these invocation arguments can change the resolved manifest preview or make its setup invalid.
    pub fn manifest_args(args: &[String]) -> Vec<String> {
        args.iter()
            .filter(|arg| {
                matches!(arg.as_str(), "--disable-pinning" | "--ram-latency" | "--cache-latency")
                    || arg
                        .split_once('=')
                        .is_some_and(|(k, _)| matches!(k, "cycles" | "duration" | "test") || crate::manifest::setup_setting(k))
            })
            .cloned()
            .collect()
    }

    pub fn preview_manifest(recipe: &crate::manifest::Manifest, args: &[String]) -> Result<SetupSettings, String> {
        crate::manifest::Resolved::from_recipe(recipe.clone(), args).and_then(|resolved| resolved.setup_preview(args))
    }

    pub fn read(path: &str, args: &[String]) -> Self {
        match crate::manifest::selected_manifest(path) {
            Ok(Some((source, recipe))) => {
                let settings = crate::manifest::Resolved::from_validated_recipe(recipe.clone(), args)
                    .and_then(|resolved| resolved.setup_preview(args));
                Self { manifest: Some((source, recipe)), settings }
            }
            Ok(None) => Self { manifest: None, settings: crate::config::read_setup_settings(path) },
            Err(error) => Self { manifest: None, settings: Err(error) },
        }
    }
}

impl SetupSettings {
    pub fn worker_priorities(&self, args: &[String], saved: ThreadPriority) -> Result<Vec<ThreadPriority>, String> {
        if args.iter().any(|a| a.starts_with("priority=")) {
            let values = preview_params(args, |key| key == "priority")?;
            let (worker, _) = super::Priorities { worker: saved, window: None }.resolve(&values, None)?;
            return Ok(vec![worker]);
        }
        if self.plan_priorities.is_empty() { Ok(vec![saved]) } else { Ok(self.plan_priorities.clone()) }
    }

    pub fn from_file(path: &str) -> Result<Self, String> {
        Self::from_file_with_args(path, &[])
    }

    pub fn from_file_with_args(path: &str, args: &[String]) -> Result<Self, String> {
        SetupFile::read(path, args).settings
    }

    pub fn memory_request(&self, args: &[String]) -> Result<MemoryRequest, String> {
        let values = preview_params(args, |key| {
            matches!(key, "memory" | "minpage" | "maxpage") || MemoryAllocationConfig::BLOCK_PARAMS.contains(&key)
        })?;
        let mut blocks = self.blocks.clone();
        blocks.min_page_size = crate::params::get_string(&values, "minpage", &blocks.min_page_size);
        blocks.max_page_size = crate::params::get_string(&values, "maxpage", &blocks.max_page_size);
        for key in MemoryAllocationConfig::BLOCK_PARAMS {
            if let Some(crate::params::ParamValue::String(value)) = values.get(key) {
                blocks.set_block_param(key, value);
            }
        }
        let mode = match values.get("memory") {
            Some(crate::params::ParamValue::String(spec)) => AllocationMode::parse(spec)?,
            _ => self.memory.allocation_mode.clone(),
        };
        let (sizing, rounding) = blocks.block_and_share_sizing()?;
        Ok(MemoryRequest { mode, rounding, largest_request_bytes: sizing.largest_request() as u64 })
    }
}

pub struct MemoryRequest {
    mode: AllocationMode,
    rounding: ShareRounding,
    largest_request_bytes: u64,
}

/// Projected Windows headroom after allocating the rounded test size.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryHeadroom {
    Within,
    Low { remaining_bytes: u64 },
    Exceeds { shortfall_bytes: u64 },
}

impl MemoryHeadroom {
    pub fn projected(test_bytes: u64, available_bytes: u64, usable_bytes: u64) -> Self {
        if test_bytes > available_bytes {
            Self::Exceeds { shortfall_bytes: test_bytes - available_bytes }
        } else if test_bytes > 0 && available_bytes - test_bytes < usable_bytes.div_ceil(50) {
            Self::Low { remaining_bytes: available_bytes - test_bytes }
        } else {
            Self::Within
        }
    }
}

pub struct MemoryEstimate {
    pub test_bytes: u64,
    pub used_bytes: u64,
    pub headroom_bytes: u64,
    pub headroom: MemoryHeadroom,
    pub(crate) allocation: AllocationResult,
}

impl MemoryRequest {
    pub fn rounding(&self) -> ShareRounding {
        self.rounding
    }

    pub fn largest_request_bytes(&self) -> u64 {
        self.largest_request_bytes
    }

    pub fn estimate(&self, workers: usize, installed: u64, load: crate::system_load::SystemLoad) -> Option<MemoryEstimate> {
        let used_bytes = load.used_bytes()?;
        let (available, usable) = load.memory?;
        if workers == 0 || installed == 0 {
            return None;
        }
        let allocation = self.mode.estimate_allocation(installed, available, workers, self.rounding);
        let test_bytes = allocation.allocation_bytes;
        Some(MemoryEstimate {
            test_bytes,
            used_bytes,
            headroom_bytes: available.saturating_sub(test_bytes),
            headroom: MemoryHeadroom::projected(test_bytes, available, usable),
            allocation,
        })
    }
}

fn preview_params(
    args: &[String], takes: impl Fn(&str) -> bool,
) -> Result<std::collections::HashMap<String, crate::params::ParamValue>, String> {
    let selected: Vec<_> = args.iter().filter(|arg| arg.split_once('=').is_some_and(|(key, _)| takes(key))).cloned().collect();
    let mut values = crate::params::parse_and_validate_args(&selected)?;
    for (flag, defaults) in MODE_FLAGS.into_iter().zip([RAM_DEFAULTS, CACHE_DEFAULTS, QUICK_DEFAULTS]) {
        if args.iter().any(|arg| arg == flag) {
            for &(key, value) in defaults {
                if takes(key) {
                    values.entry(key.into()).or_insert_with(|| crate::params::ParamValue::String(value.into()));
                }
            }
        }
    }
    Ok(values)
}

impl CpuSettings {
    pub fn from_file(path: &str) -> Result<Self, String> {
        Ok(SetupSettings::from_file(path)?.cpu)
    }

    /// An override is validated by the same parameter registry as Start, even while it is being typed.
    pub fn with_args(&self, args: &[String]) -> Result<Self, String> {
        let keys = ["cpus", "cputype", "skip-cores", "cpu-stride"];
        let values = preview_params(args, |key| keys.contains(&key))?;
        Ok(self.clone().overridden(&values))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_counts_workers_after_the_reserve_and_file_smt_policy() {
        let host = CpuInventory(cpu_selection::synthetic(&[0; 4], 4, 4, true));
        let settings = CpuSettings::default();
        let pick =
            |base: &CpuSettings, args: &[&str]| host.select(&base.with_args(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())?);
        let half = pick(&settings, &["cpus=50%"]).unwrap();
        assert_eq!((half.available, half.workers, half.skipped), (6, 3, vec![3]));
        let cores = pick(&settings, &["cputype=cores", "skip-cores=0", "cpus=3"]).unwrap();
        assert_eq!((cores.available, cores.workers), (4, 3));
        let mut file = settings.clone();
        file.pinning.avoid_smt_doubling = true;
        let limited = pick(&file, &["skip-cores=1-2"]).unwrap();
        assert_eq!((limited.available, limited.workers, limited.skipped), (4, 2, vec![1, 2]));
        assert_eq!(pick(&settings, &["--cache-latency"]).unwrap().workers, 1);
        assert_eq!(pick(&settings, &["--ram-latency", "cpus=2"]).unwrap().workers, 2);
        assert!(pick(&settings, &["cpu-stride=2"]).is_err());
        assert!(pick(&settings, &["cpus=oops"]).is_err());
    }

    #[test]
    fn exact_slider_limit_is_placeable_with_a_stride_or_an_idle_smt_sibling() {
        let host = CpuInventory(cpu_selection::synthetic(&[0; 4], 4, 4, true));
        for (args, max) in [("cpu-stride=2", 2), ("cpu-stride=even", 6), ("skip-cores=3 cpu-stride=9", 2), ("cputype=cores", 3)] {
            let settings = CpuSettings::default().with_args(&args.split_whitespace().map(str::to_owned).collect::<Vec<_>>()).unwrap();
            assert_eq!(host.max_workers(&settings).unwrap(), max);
            assert_eq!(host.select(&settings.with_args(&[format!("cpus={max}")]).unwrap()).unwrap().workers, max);
        }
    }

    #[test]
    fn memory_estimate_uses_installed_for_targets_and_available_for_reserves() {
        let gib = 1u64 << 30;
        // 2 GiB hardware-reserved. Windows offers 25 of its 62 GiB for testing.
        let load = crate::system_load::SystemLoad { memory: Some((25 * gib, 62 * gib)), ..Default::default() };
        let settings = SetupSettings::default();
        let estimate = |args: &[&str]| {
            let args = args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            let e = settings.memory_request(&args).unwrap().estimate(4, 64 * gib, load).unwrap();
            (e.test_bytes, e.used_bytes, e.headroom_bytes, e.headroom)
        };
        use MemoryHeadroom::{Exceeds, Low, Within};
        let half_available = 25 * gib / 2;
        assert_eq!(estimate(&["memory=50%"]), (half_available, 37 * gib, half_available, Within));
        assert_eq!(estimate(&["memory=50%-target"]), (32 * gib, 37 * gib, 0, Exceeds { shortfall_bytes: 7 * gib }));
        assert_eq!(estimate(&["memory=8GiB-target"]), (8 * gib, 37 * gib, 17 * gib, Within));
        assert_eq!(estimate(&["memory=8GiB-from-total"]), (56 * gib, 37 * gib, 0, Exceeds { shortfall_bytes: 31 * gib }));
        assert_eq!(estimate(&["memory=50%", "blkround=down", "blkroundtarget=1GiB"]), (12 * gib, 37 * gib, 13 * gib, Within));
        assert_eq!(estimate(&["--quick-test"]), (10 * gib, 37 * gib, 15 * gib, Within));
        assert_eq!(estimate(&["memory=0%-target"]), (0, 37 * gib, 25 * gib, Within));
        assert_eq!(estimate(&["memory=0%"]), (25 * gib, 37 * gib, 0, Low { remaining_bytes: 0 }));
        assert!(settings.memory_request(&["blkround=sideways".into()]).is_err());
        assert!(settings.memory_request(&[]).unwrap().estimate(0, 64 * gib, load).is_none());
    }

    #[test]
    fn fourteen_worker_target_uses_the_effective_floor_including_huge_only() {
        let mib = 1u64 << 20;
        let gib = 1u64 << 30;
        let estimate = |spec: &str, installed| {
            let args: Vec<_> = spec.split_whitespace().map(str::to_owned).collect();
            let load = crate::system_load::SystemLoad { memory: Some((installed, installed)), ..Default::default() };
            SetupSettings::default().memory_request(&args).unwrap().estimate(14, installed, load).unwrap().allocation
        };
        for (spec, share_mib, step_mib) in [
            ("memory=8GiB-target", 592, 16),
            ("memory=8GiB-target maxpage=huge", 592, 16),
            ("memory=8GiB-target minpage=large maxpage=large", 592, 16),
            ("memory=8GiB-target largefloor=32MiB", 608, 32),
            ("memory=8GiB-target minpage=large maxpage=huge blkroundtarget=32MiB", 608, 32),
            ("memory=8GiB-target minpage=huge maxpage=huge", 1024, 1024),
            ("memory=8GiB-target blkroundtarget=1GiB", 1024, 1024),
        ] {
            let plan = estimate(spec, 32 * gib);
            assert_eq!(plan.per_thread_bytes, share_mib * mib, "{spec}");
            assert_eq!(plan.allocation_bytes, 14 * share_mib * mib, "{spec}");
            assert_eq!(plan.rounding_step_bytes, step_mib * mib, "{spec}");
        }
        // Fourteen 2 GiB shares would exceed installed memory. The only smaller usable share is one huge page.
        let capped = estimate("memory=15GiB-target minpage=huge maxpage=huge", 20 * gib);
        assert_eq!(capped.per_thread_bytes, gib);
        assert_eq!(capped.rounding_step_bytes, gib);
        assert_eq!(capped.allocation_bytes, 14 * gib);
        let invalid = ["minpage=huge".into(), "maxpage=huge".into(), "blkroundtarget=16MiB".into()];
        assert!(SetupSettings::default().memory_request(&invalid).is_err());
    }

    #[test]
    fn memory_headroom_uses_rounded_allocation_and_two_percent_of_usable_ram() {
        let gib = 1u64 << 30;
        let settings = SetupSettings::default();
        let estimate = |spec: &str, available: u64| {
            settings
                .memory_request(&[format!("memory={spec}")])
                .unwrap()
                .estimate(4, 64 * gib, crate::system_load::SystemLoad { memory: Some((available, 50 * gib)), ..Default::default() })
                .unwrap()
        };
        // Four workers round 2044 MiB up to 2 GiB each. Exactly 1 GiB free is 2% of 50 GiB usable.
        assert_eq!(estimate("8176MiB-target", 9 * gib).headroom, MemoryHeadroom::Within);
        let below = estimate("8176MiB-target", 9 * gib - 1);
        assert_eq!(below.headroom, MemoryHeadroom::Low { remaining_bytes: gib - 1 });
        assert_eq!(below.test_bytes, 8 * gib);
        let english = crate::language::Language::English;
        assert!(english.memory_estimate(&below).contains("Reserve below 2%"));
        assert_eq!(estimate("0%-from-available", 8 * gib).headroom, MemoryHeadroom::Low { remaining_bytes: 0 });
        let short = estimate("8GiB-target", 7 * gib);
        assert_eq!(short.headroom, MemoryHeadroom::Exceeds { shortfall_bytes: gib });
        assert!(english.memory_estimate(&short).contains("Exceeds available by"));
        assert!(english.memory_estimate(&estimate("0GiB-target", 7 * gib)).contains("Zero allocation"));
        let request = settings.memory_request(&["memory=8GiB-target".into()]).unwrap();
        assert!(request.estimate(4, 64 * gib, Default::default()).is_none());
    }

    #[test]
    fn estimate_explains_per_worker_rounding_and_uses_the_raw_allocation_for_the_delta() {
        let gib = 1_u64 << 30;
        let mib = 1_u64 << 20;
        let lang = crate::language::Language::English;
        let preview = |args: &str, workers, installed, available| {
            let args = args.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
            let request = SetupSettings::default().memory_request(&args).unwrap();
            let load = crate::system_load::SystemLoad { memory: Some((available, installed)), ..Default::default() };
            let estimate = request.estimate(workers, installed, load).unwrap();
            let plain = |line: String| line.replace(['\u{2068}', '\u{2069}'], "");
            (plain(lang.memory_estimate(&estimate)), plain(lang.memory_rounding_details(&estimate)))
        };
        let (line, details) = preview("memory=8GiB-target", 6, 64 * gib, 40 * gib);
        assert!(line.contains("Rounding +64 MiB"));
        assert!(details.contains("Before rounding 8 GiB · 6 × 1376 MiB = 8256 MiB"));
        assert!(details.contains("blkround=up · blkroundtarget=16 MiB"));
        let (line, _) = preview("memory=8GiB-target blkround=down", 6, 64 * gib, 40 * gib);
        assert!(line.contains("Rounding −32 MiB"));
        // Raw allocation is based on available memory after the reserve (5 GiB), not the reserve argument itself (3 GiB).
        let (line, details) = preview("memory=3GiB blkroundtarget=1GiB", 2, 64 * gib, 8 * gib);
        assert!(line.contains("Rounding +1 GiB"));
        assert!(details.contains("Before rounding 5 GiB"));
        // The installed-capacity clamp is distinct from rounding; an oversized target can still be divided exactly.
        let (line, details) = preview("memory=40GiB-target", 8, 32 * gib, 29 * gib);
        assert!(!line.contains("Rounding"));
        assert!(details.contains("Before rounding 32 GiB"));
        // Up would cross the reference, even at the floor. Keep both the effective and configured rules visible.
        let (line, details) = preview("memory=0%", 3, 8 * gib, 3 * gib - 1);
        assert!(line.contains("Rounding −48 MiB"));
        assert!(details.contains("blkround=down · blkroundtarget=16 MiB"));
        assert!(details.contains("Configured up / 16 MiB"));
        let (line, _) = preview("memory=0%", 1, 8 * gib, 16 * mib + 1);
        assert!(line.contains("Rounding −1 B"));
    }

    #[test]
    fn idle_file_preview_and_run_agree_for_tm5_and_native_files() {
        let dir = crate::results::TempDir::new("gui-cpu-setup");
        let tm5 = dir.file("import.cfg");
        std::fs::write(&tm5, "[Main Section]\nCores=3\nTests=2\nTest Sequence=1\n[Test1]\nFunction=SimpleTest").unwrap();
        let native = dir.file("native.json");
        let mut plan = crate::config::ModernConfig::create_demo_config();
        plan.system.cpu_config.count = Some(2);
        plan.system.thread_priority = Some("high".into());
        plan.system.cpu_pinning.skip_spec = "25%".into();
        plan.system.cpu_pinning.avoid_smt_doubling = true;
        std::fs::write(&native, serde_json::to_string(&plan).unwrap()).unwrap();
        for (path, expected) in [(tm5, ("threads", "3", "0")), (native, ("cores", "2", "25%"))] {
            let source = SetupFile::read(&path, &[]);
            assert!(source.manifest.is_none());
            let setup = source.settings.unwrap();
            let config = crate::config::load_config(&path).unwrap();
            let saved = crate::frontend::Priorities { worker: ThreadPriority::Normal, window: None };
            let effective = saved.resolve(&Default::default(), config.system.thread_priority.as_deref()).unwrap().0;
            assert_eq!(setup.worker_priorities(&[], saved.worker).unwrap(), [effective]);
            assert_eq!(setup.worker_priorities(&["priority=realtime".into()], saved.worker).unwrap(), [ThreadPriority::Realtime]);
            assert!(setup.worker_priorities(&["priority=incomplete".into()], saved.worker).is_err());
            let request = setup.memory_request(&[]).unwrap();
            assert_eq!(request.mode.describe_spec(), config.to_memory_strategy().describe_spec());
            assert_eq!(request.rounding(), config.system.memory_allocation.share_rounding().unwrap());
            assert_eq!(request.largest_request_bytes(), config.system.memory_allocation.block_sizing().unwrap().largest_request() as u64);
            let preview = setup.cpu;
            let run = config.system.cpu_settings();
            let fields = |s: &CpuSettings| (s.cpu_type.clone(), s.cpus.clone(), s.skip().to_owned(), s.pinning.avoid_smt_doubling);
            assert_eq!(fields(&preview), fields(&run));
            assert_eq!((preview.cpu_type.as_str(), preview.cpus.as_str(), preview.skip()), expected);
        }
    }

    #[test]
    fn renamed_experiment_remains_editable_when_run_overrides_reject_it() {
        let dir = crate::results::TempDir::new("gui-source-recipe");
        let file = dir.file("desktop.json");
        let path = std::path::Path::new(&file);
        let mut recipe = crate::manifest::Manifest::new("Desktop trials".into());
        recipe.add_preset("perf").unwrap();
        recipe.save(path).unwrap();
        let source = SetupFile::read(&file, &["cycles=nonsense".into()]);
        assert!(source.settings.is_err());
        let (found, draft) = source.manifest.unwrap();
        assert_eq!(found, path);
        assert_eq!(draft.name, recipe.name);
        assert_eq!(draft.blocks[0].id, recipe.blocks[0].id);
    }

    #[test]
    fn idle_detection_can_show_this_host_without_starting_a_session() {
        let host = Host::detect();
        assert_eq!(host.cpu.physical_cores, host.inventory.cores());
        assert_eq!(host.cpu.logical_cores, host.inventory.logical());
        assert!(!host.cpu.brand.is_empty() && host.cpu.logical_cores >= 1);
        assert!(host.modules.iter().all(|m| m.serial_number.is_empty()));
        let all = host.inventory.select(&CpuSettings::default().with_args(&["skip-cores=0".into()]).unwrap()).unwrap();
        assert_eq!(all.workers, host.cpu.logical_cores);
    }
}
