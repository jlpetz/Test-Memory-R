//! Read-only machine information and CPU selection for the idle window. A preview does not change the live session's typing or settings.
use super::{CacheInfo, CpuInfo, MemoryModule};
pub use crate::cpu_selection::CpuSettings;
use crate::cpu_selection::{self, Core};
use crate::cpu_topology::{CorePriority, TopologyDetectionMethod, detect_for};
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
        }
    }
}

impl CpuSettings {
    pub fn from_file(path: &str) -> Result<Self, String> {
        crate::config::read_cpu_settings(path)
    }

    /// An override is validated by the same parameter registry as Start, even while it is being typed.
    pub fn with_args(&self, args: &[String]) -> Result<Self, String> {
        let keys = ["cpus", "cputype", "skip-cores", "cpu-stride"];
        let cpu_args: Vec<_> = args.iter().filter(|arg| arg.split_once('=').is_some_and(|(key, _)| keys.contains(&key))).cloned().collect();
        let mut values = crate::params::parse_and_validate_args(&cpu_args)?;
        for (flag, defaults) in MODE_FLAGS.into_iter().zip([RAM_DEFAULTS, CACHE_DEFAULTS, QUICK_DEFAULTS]) {
            if args.iter().any(|arg| arg == flag) {
                for &(key, value) in defaults {
                    if keys.contains(&key) {
                        values.entry(key.into()).or_insert_with(|| crate::params::ParamValue::String(value.into()));
                    }
                }
            }
        }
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
    fn idle_file_preview_and_run_agree_for_tm5_and_native_files() {
        let dir = crate::results::TempDir::new("gui-cpu-setup");
        let tm5 = dir.file("import.cfg");
        std::fs::write(&tm5, "[Main Section]\nCores=3\nTests=2\nTest Sequence=1\n[Test1]\nFunction=SimpleTest").unwrap();
        let native = dir.file("native.json");
        let mut plan = crate::config::ModernConfig::create_demo_config();
        plan.system.cpu_config.count = Some(2);
        plan.system.cpu_pinning.skip_spec = "25%".into();
        plan.system.cpu_pinning.avoid_smt_doubling = true;
        std::fs::write(&native, serde_json::to_string(&plan).unwrap()).unwrap();
        for (path, expected) in [(tm5, ("threads", "3", "0")), (native, ("cores", "2", "25%"))] {
            let preview = CpuSettings::from_file(&path).unwrap();
            let run = crate::config::load_config(&path).unwrap().system.cpu_settings();
            let fields = |s: &CpuSettings| (s.cpu_type.clone(), s.cpus.clone(), s.skip().to_owned(), s.pinning.avoid_smt_doubling);
            assert_eq!(fields(&preview), fields(&run));
            assert_eq!((preview.cpu_type.as_str(), preview.cpus.as_str(), preview.skip()), expected);
        }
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
