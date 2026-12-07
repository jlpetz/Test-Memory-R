// Add this to your runner.rs file to centralize topology detection
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use raw_cpuid::CpuId;
use windows::Win32::System::SystemInformation::{
    GROUP_AFFINITY, GetLogicalProcessorInformationEx, GetSystemInfo, RelationCache, RelationNumaNode, RelationNumaNodeEx, SYSTEM_INFO,
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};

/// The detected topology, typed as the run's `topology=` and `core-priority=` say, with what typed it: detected at the first call, and
/// again when a later run types it otherwise (TODO 109). Each typing is leaked, as callers hold it for the run; a window's few runs each
/// have a typing at most.
static CPU_TOPOLOGY: std::sync::Mutex<Option<(Typing, &'static Vec<CpuTopologyInfo>)>> = std::sync::Mutex::new(None);

/// What types the cores: `topology=` and `core-priority=`
type Typing = (TopologyDetectionMethod, CorePriority);

#[derive(Debug, Clone)]
pub struct CpuTopologyInfo {
    pub logical_id: usize,
    pub physical_core_id: usize,
    pub numa_node: u32,
    pub core_type: CoreType,
    /// Windows' efficiency class, raw
    pub efficiency_class: u8,
    /// Windows' priority for this CPU, its CPU set's SchedulingClass (higher is preferred; 0 when Windows gives no CPU sets)
    pub priority: u8,
    /// The CPUs sharing its last-level cache: its CPU set's (processor group, LastLevelCacheIndex), the index being group-relative
    pub l3: L3Group,
}

/// A last-level cache's CPUs, as Windows' CPU sets name them: (processor group, LastLevelCacheIndex), as the index is group-relative
pub type L3Group = (u16, u8);
// Clean enum design for core types
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoreType {
    Performance(u8), // Performance tier (0 = highest)
    Efficiency(u8),  // Efficiency tier (0 = most efficient)
    Unknown,
}

impl CoreType {
    pub fn display_name(&self) -> String {
        match self {
            CoreType::Performance(0) => "P-core".to_string(),
            CoreType::Performance(tier) => format!("P-core{}", tier),
            CoreType::Efficiency(0) => "E-core".to_string(),
            CoreType::Efficiency(tier) => format!("E-core{}", tier),
            CoreType::Unknown => "Unknown".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct EnhancedCpuInfo {
    pub logical_processor_index: u32,
    pub scheduling_class: u8,
    /// The CPU set's (processor group, LastLevelCacheIndex)
    pub l3: L3Group,
}

// Modern NUMA information structure
#[derive(Debug, Clone)]
pub struct NumaTopology {
    pub cpu_to_node: HashMap<u32, u32>,
}

/// `topology=`: which core-type detector types the cores. Each reads one signal and stops at "no
/// hit" (every core the same type); Auto runs them as a cascade (`detect_cpu_topology_auto`). All type the same core list
/// (`detect_cpu_topology`), so picking one alone shows what its signal says on this CPU, for debugging it outside Auto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopologyDetectionMethod {
    /// `windows`: Windows' efficiency class (Intel's P-, E- and LP E-cores).
    WindowsApi,
    /// `windowsv2`: Windows' core priority, the scheduling class. A hybrid that reports nothing else (a Ryzen 8500G); on a uniform CPU it
    /// is only the preferred cores.
    WindowsApiV2,
    /// `cpuid`: each core's own L3 size. Not in Auto: a 7950X3D's CCD without the 3D V-Cache would read as E-cores, though both are full
    /// cores.
    CpuidBased,
    /// `amd`: AMD's CPUID 0x80000026 core type (Zen 5 with Zen 5c).
    AmdCpuid,
    /// `auto`, the default: efficiency class, then AMD's core type, then (only with
    /// `core-priority=hybrid`) the core priority.
    Auto,
}

impl TopologyDetectionMethod {
    pub const ALL: [TopologyDetectionMethod; 5] = [Self::WindowsApi, Self::WindowsApiV2, Self::CpuidBased, Self::AmdCpuid, Self::Auto];

    /// The `topology=` value.
    pub fn name(self) -> &'static str {
        match self {
            Self::WindowsApi => "windows",
            Self::WindowsApiV2 => "windowsv2",
            Self::CpuidBased => "cpuid",
            Self::AmdCpuid => "amd",
            Self::Auto => "auto",
        }
    }

    /// From a `topology=` value (with the old aliases windowsapi and v2).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "windows" | "windowsapi" => Some(Self::WindowsApi),
            "windowsv2" | "v2" => Some(Self::WindowsApiV2),
            "cpuid" => Some(Self::CpuidBased),
            "amd" => Some(Self::AmdCpuid),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}

/// `topology=`, the run's: the first set in a run holds (TODO 109)
static TOPOLOGY_METHOD: std::sync::Mutex<Option<TopologyDetectionMethod>> = std::sync::Mutex::new(None);

/// Set the detection method, before the topology is first wanted in the run
pub fn set_topology_detection_method(method: TopologyDetectionMethod) {
    lock(&TOPOLOGY_METHOD).get_or_insert(method);
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The typing back to a new process's, for a session after another (`session::reset_run`, TODO 109); the topology is typed again only
/// if the next run types it otherwise
pub(crate) fn reset_typing() {
    *lock(&TOPOLOGY_METHOD) = None;
    *lock(&CORE_PRIORITY) = None;
}

/// The run's typing, the defaults for what it didn't set
fn typing() -> Typing {
    (lock(&TOPOLOGY_METHOD).unwrap_or(TopologyDetectionMethod::Auto), lock(&CORE_PRIORITY).unwrap_or_default())
}

/// `core-priority=`: what Auto makes of Windows' core priority (the scheduling class) when
/// nothing else tells the cores apart (TODO 96).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CorePriority {
    /// The default: a priority ranking alone types nothing. On most CPUs it is only the preferred cores (a Ryzen 5 8600G ranks 2 of its 6
    /// identical cores above the rest).
    #[default]
    Equal,
    /// The higher-priority cores are P-cores and the rest E-cores, for a hybrid that reports no core types: a Ryzen 5 8500G's Zen 4 and Zen
    /// 4c cores show only as that ranking. Labels only: the threads take the cores in the priority's order either way (TODO 108).
    Hybrid,
}

impl CorePriority {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_lowercase().as_str() {
            "equal" => Ok(CorePriority::Equal),
            "hybrid" => Ok(CorePriority::Hybrid),
            other => Err(format!("core-priority '{other}': use equal or hybrid")),
        }
    }
}

/// `core-priority=`, the run's: the first set in a run holds (TODO 109)
static CORE_PRIORITY: std::sync::Mutex<Option<CorePriority>> = std::sync::Mutex::new(None);

/// Set before the topology is first wanted in the run; later calls in it change nothing.
pub fn set_core_priority(priority: CorePriority) {
    lock(&CORE_PRIORITY).get_or_insert(priority);
}

// Main wrapper function - all other functions should call this
pub fn get_cpu_topology() -> &'static Vec<CpuTopologyInfo> {
    let typing = typing();
    let mut cached = lock(&CPU_TOPOLOGY);
    if let Some((typed, topology)) = *cached
        && typed == typing
    {
        return topology;
    }
    let topology: &'static Vec<CpuTopologyInfo> = Box::leak(Box::new({
        let method = typing.0;

        log::debug!("Detecting CPU topology using method: {:?}", method);
        let start = std::time::Instant::now();

        let topology = detect_cpu_topology_with(method);

        let elapsed = start.elapsed();
        log::debug!("CPU topology detection completed in {:?}", elapsed);

        // Log summary
        let physical_cores = topology.iter().map(|cpu| cpu.physical_core_id).collect::<std::collections::HashSet<_>>().len();
        let p_cores = topology
            .iter()
            .filter(|cpu| matches!(cpu.core_type, CoreType::Performance(_)))
            .map(|cpu| cpu.physical_core_id)
            .collect::<std::collections::HashSet<_>>()
            .len();
        let e_cores = topology
            .iter()
            .filter(|cpu| matches!(cpu.core_type, CoreType::Efficiency(_)))
            .map(|cpu| cpu.physical_core_id)
            .collect::<std::collections::HashSet<_>>()
            .len();

        log::debug!(
            "Topology: {} physical cores ({} P-cores, {} E-cores, {} Unknown)",
            physical_cores,
            p_cores,
            e_cores,
            physical_cores - p_cores - e_cores
        );

        topology
    }));
    *cached = Some((typing, topology));
    topology
}

/// Physical cores across every processor group. `num_cpus::get_physical()` sees only the calling thread's group on Windows (64 CPUs), so on
/// a 192-CPU m8a.48xlarge TMR started 64 threads.
pub fn physical_core_count() -> usize {
    get_cpu_topology().iter().map(|cpu| cpu.physical_core_id).collect::<HashSet<_>>().len()
}

/// Logical CPUs across every processor group, in TMR's numbering (group * 64 + bit), ascending.
pub fn logical_cpu_ids() -> Vec<usize> {
    let mut ids: Vec<usize> = get_cpu_topology().iter().map(|cpu| cpu.logical_id).collect();
    ids.sort_unstable();
    ids
}

/// Last resort when Windows provides no topology records. GetSystemInfo counts logical CPUs in the calling processor group.
fn fallback_cpu_count() -> u32 {
    let mut info = SYSTEM_INFO::default();
    // SAFETY: GetSystemInfo writes one SYSTEM_INFO into this live, aligned local.
    unsafe { GetSystemInfo(&mut info) };
    info.dwNumberOfProcessors
}

/// Physical-core id for a logical CPU, from the real detected topology (the same source the CPU Topology table uses). Replaces the old
/// `cpu_id / 2` approximation, which hardcoded 2-way SMT and mislabeled cores on non-SMT (e.g. AMD EPYC) or non-2-way-SMT parts.
/// Falls back to the logical id (a sane 1:1 default) if the CPU isn't found.
pub fn get_physical_core_for_cpu(cpu_id: usize) -> usize {
    get_cpu_topology().iter().find(|cpu| cpu.logical_id == cpu_id).map(|cpu| cpu.physical_core_id).unwrap_or(cpu_id)
}

pub fn get_numa_node_for_cpu(cpu_id: usize) -> u32 {
    static NUMA_TOPOLOGY: OnceLock<NumaTopology> = OnceLock::new();

    let topology = NUMA_TOPOLOGY.get_or_init(|| {
        discover_numa_topology().unwrap_or_else(|e| {
            log::warn!("Failed to discover NUMA topology: {}", e);
            NumaTopology { cpu_to_node: HashMap::new() }
        })
    });

    topology.cpu_to_node.get(&(cpu_id as u32)).copied().unwrap_or(0)
}

pub fn is_hybrid_cpu(topology: &[CpuTopologyInfo]) -> bool {
    // Note: This now takes topology as a parameter instead of detecting it
    let efficiency_classes: std::collections::HashSet<_> = topology.iter().map(|cpu| cpu.efficiency_class).collect();

    // Count cores by type
    let mut p_cores = 0;
    let mut e_cores = 0;
    let mut unknown_cores = 0;

    let mut counted_physical = std::collections::HashSet::new();
    for cpu in topology {
        if !counted_physical.contains(&cpu.physical_core_id) {
            counted_physical.insert(cpu.physical_core_id);
            match cpu.core_type {
                CoreType::Performance(_) => p_cores += 1,
                CoreType::Efficiency(_) => e_cores += 1,
                CoreType::Unknown => unknown_cores += 1,
            }
        }
    }

    log::debug!("Core type distribution: P-cores={}, E-cores={}, Unknown={}", p_cores, e_cores, unknown_cores);
    log::debug!("Efficiency classes found: {:?}", efficiency_classes);

    // Consider it hybrid if:
    // 1. We have more than one efficiency class (excluding 0xFF which means "not specified")
    // 2. OR we have both P and E cores identified
    let has_multiple_classes = efficiency_classes.len() > 1 && !efficiency_classes.iter().all(|&c| c == 0xFF);
    let has_both_core_types = p_cores > 0 && e_cores > 0;

    log::debug!("is_hybrid_cpu: multiple_classes={}, both_types={}", has_multiple_classes, has_both_core_types);

    has_multiple_classes || has_both_core_types
}

/// The cores from `detect_cpu_topology`, typed by `method`: Auto's cascade, or one detector alone, every core the same type when its signal
/// doesn't tell them apart.
pub fn detect_cpu_topology_with(method: TopologyDetectionMethod) -> Vec<CpuTopologyInfo> {
    let priority = lock(&CORE_PRIORITY).unwrap_or_default();
    detect_for(method, priority)
}

pub(crate) fn detect_for(method: TopologyDetectionMethod, priority: CorePriority) -> Vec<CpuTopologyInfo> {
    use TopologyDetectionMethod::*;
    if method == Auto {
        return detect_cpu_topology_auto(priority);
    }
    let mut topology = detect_cpu_topology();
    let (signal, types) = match method {
        WindowsApi => ("the efficiency class", types_from_efficiency(&efficiency_classes(&topology))),
        WindowsApiV2 => ("Windows' core priority", types_from_priority(&core_priorities(&topology))),
        CpuidBased => ("the L3 size", types_from_l3(&topology)),
        AmdCpuid => ("AMD's CPUID 0x80000026 core type", amd_cpuid_core_types(&topology).map(|amd| types_from_amd(&amd))),
        Auto => unreachable!("handled above"),
    };
    match &types {
        Some(_) => log::info!("Core types from {signal} alone (topology={})", method.name()),
        None => log::info!("topology={}: {signal} doesn't tell the cores apart, so every core is the same type", method.name()),
    }
    for cpu in &mut topology {
        cpu.core_type = match &types {
            Some(types) => types.get(&cpu.physical_core_id).copied().unwrap_or(CoreType::Unknown),
            None => CoreType::Performance(0),
        };
    }
    topology
}

/// `topology=auto`, the default: the detectors as a cascade, stopping at the first that tells the
/// cores apart (`classify_core_types`): the efficiency class, then AMD's core type, then, only with `core-priority=hybrid`, Windows' core
/// priority; else every core the same type, with an info line when the priority alone tells them apart.
fn detect_cpu_topology_auto(core_priority: CorePriority) -> Vec<CpuTopologyInfo> {
    let mut topology = detect_cpu_topology();
    let efficiency = efficiency_classes(&topology);
    let amd = if classes_vary(&efficiency) { None } else { amd_cpuid_core_types(&topology) };
    let priority = core_priorities(&topology);
    let hybrid = core_priority == CorePriority::Hybrid;
    let types = classify_core_types(&efficiency, amd.as_ref(), hybrid.then_some(&priority));
    let ranked_only = ranked_only(&efficiency, amd.as_ref(), &priority);
    let source = if classes_vary(&efficiency) {
        "efficiency class"
    } else if amd.is_some() {
        "AMD CPUID 0x80000026 core type"
    } else if hybrid && ranked_only.is_some() {
        "Windows' core priority (core-priority=hybrid)"
    } else {
        "none: every core the same type"
    };
    log::info!("Core types from {source}");
    match (hybrid, ranked_only) {
        // Information only (TODO 108): the core order follows the priority with or without core-priority=hybrid, which only labels
        (false, Some(top)) => log::info!(
            "Windows ranks {} highest; the threads take the cores in Windows' order. Neither Windows nor the CPU reports core \
             types: on a hybrid that doesn't (a Ryzen 8500G's Zen 4 and Zen 4c cores, for one), core-priority=hybrid labels the \
             higher-priority cores P-cores and the rest E-cores.",
            crate::cpu_selection::core_list(&top)
        ),
        (true, None) if !classes_vary(&efficiency) && amd.is_none() => {
            log::warn!("core-priority=hybrid, but Windows gives every core the same priority: every core is typed the same")
        }
        _ => {}
    }
    for cpu in &mut topology {
        cpu.core_type = types.get(&cpu.physical_core_id).copied().unwrap_or(CoreType::Unknown);
    }
    topology
}

/// Each physical core's efficiency class, as Windows reports it.
fn efficiency_classes(topology: &[CpuTopologyInfo]) -> HashMap<usize, u8> {
    topology.iter().map(|cpu| (cpu.physical_core_id, cpu.efficiency_class)).collect()
}

/// Each physical core's priority (Windows' scheduling class), the highest of its logical CPUs (`CpuTopologyInfo::priority`), as the core
/// order ranks it (`cpu_selection::cores`)
fn core_priorities(topology: &[CpuTopologyInfo]) -> HashMap<usize, u8> {
    let mut priority: HashMap<usize, u8> = HashMap::new();
    for cpu in topology {
        let core = priority.entry(cpu.physical_core_id).or_insert(cpu.priority);
        *core = (*core).max(cpu.priority);
    }
    priority
}

/// The higher-priority cores, ascending, when the priority ranking is the only thing that tells the cores apart: efficiency classes
/// uniform, no AMD core types, and the priorities differ.
fn ranked_only(efficiency: &HashMap<usize, u8>, amd: Option<&HashMap<usize, u8>>, priority: &HashMap<usize, u8>) -> Option<Vec<usize>> {
    if classes_vary(efficiency) || amd.is_some() || !classes_vary(priority) {
        return None;
    }
    let top = priority.values().copied().max()?;
    let mut cores: Vec<usize> = priority.iter().filter(|&(_, &class)| class == top).map(|(&core, _)| core).collect();
    cores.sort_unstable();
    Some(cores)
}

/// Whether the classes Windows reports differ between cores (0xFF, "not specified", left out): the efficiency classes, or the scheduling
/// classes in `core_priorities`.
fn classes_vary(classes_by_core: &HashMap<usize, u8>) -> bool {
    classes_by_core.values().filter(|&&class| class != 0xFF).collect::<HashSet<_>>().len() > 1
}

/// Types from per-core classes that vary: the highest class is the performance cores, each lower one an efficiency tier, the lowest tier 0;
/// 0xFF ("not specified") is Unknown.
fn types_by_class(classes_by_core: &HashMap<usize, u8>) -> HashMap<usize, CoreType> {
    let mut classes: Vec<u8> = classes_by_core.values().copied().filter(|&class| class != 0xFF).collect();
    classes.sort_unstable();
    classes.dedup();
    let top = classes.last().copied();
    classes_by_core
        .iter()
        .map(|(&core, &class)| {
            let core_type = if class == 0xFF {
                CoreType::Unknown
            } else if Some(class) == top {
                CoreType::Performance(0)
            } else {
                CoreType::Efficiency(classes.iter().position(|&c| c == class).unwrap_or(0) as u8)
            };
            (core, core_type)
        })
        .collect()
}

/// Each physical core's type. From the efficiency class Windows reports when it varies (Intel's P- and E-cores, and any CPU Windows itself
/// treats as hybrid): the highest class is the performance cores, each lower one an efficiency tier, the lowest tier 0. Else from AMD's
/// CPUID core type (`amd`: 0 performance, 1 efficiency), given only when the CPU says its cores differ. Else, under `core-priority=hybrid`
/// (`priority` given), from Windows' core priority the same way as the efficiency class. Else every core is a performance core.
///
/// A priority ranking is not a core type by default. On a uniform AMD part it is the preferred-core (CPPC) ranking, and reading it as types
/// made a Ryzen 5 8600G "2 P-cores + 4 E-cores" and a Ryzen 7 5700X "2 + 6". A Ryzen 5 8500G's ranking looks the same and is its real Zen 4
/// and Zen 4c cores (cores 0 and 4 sustain 5.2 GHz, the rest 3.5), hence the opt-in.
pub fn classify_core_types(
    efficiency: &HashMap<usize, u8>, amd: Option<&HashMap<usize, u8>>, priority: Option<&HashMap<usize, u8>>,
) -> HashMap<usize, CoreType> {
    let hit = types_from_efficiency(efficiency).or_else(|| amd.map(types_from_amd)).or_else(|| priority.and_then(types_from_priority));
    efficiency
        .keys()
        .map(|&core| {
            let core_type = match &hit {
                Some(types) => types.get(&core).copied().unwrap_or(CoreType::Unknown),
                None => CoreType::Performance(0),
            };
            (core, core_type)
        })
        .collect()
}

/// The efficiency-class detector (`topology=windows`, Auto's first step): None when every core has the same class.
fn types_from_efficiency(classes: &HashMap<usize, u8>) -> Option<HashMap<usize, CoreType>> {
    classes_vary(classes).then(|| types_by_class(classes))
}

/// The core-priority detector (`topology=windowsv2`, Auto's last step under
/// `core-priority=hybrid`): Windows' scheduling classes ranked as efficiency classes are. None
/// when every core has the same priority.
fn types_from_priority(priority: &HashMap<usize, u8>) -> Option<HashMap<usize, CoreType>> {
    classes_vary(priority).then(|| types_by_class(priority))
}

/// The AMD detector (`topology=amd`, Auto's second step): `amd_cpuid_core_types`'s 0 is performance, 1 efficiency.
fn types_from_amd(amd: &HashMap<usize, u8>) -> HashMap<usize, CoreType> {
    amd.iter()
        .map(|(&core, &t)| {
            let core_type = match t {
                0 => CoreType::Performance(0),
                1 => CoreType::Efficiency(0),
                _ => CoreType::Unknown,
            };
            (core, core_type)
        })
        .collect()
}

/// The L3 detector (`topology=cpuid`): the cores with the most L3 are P-cores, the rest E. None when every core has the same L3, or a core
/// can't be read.
fn types_from_l3(topology: &[CpuTopologyInfo]) -> Option<HashMap<usize, CoreType>> {
    let sizes = l3_sizes(topology)?;
    let mut distinct: Vec<usize> = sizes.values().flatten().copied().collect::<HashSet<_>>().into_iter().collect();
    distinct.sort_unstable();
    log::info!("L3 per core: {:?} MiB", distinct.iter().map(|s| *s as f64 / (1 << 20) as f64).collect::<Vec<_>>());
    types_by_l3(&sizes)
}

/// `types_from_l3`'s rule on per-core L3 sizes; a core that lists no L3 is Unknown.
fn types_by_l3(sizes: &HashMap<usize, Option<usize>>) -> Option<HashMap<usize, CoreType>> {
    let distinct: HashSet<usize> = sizes.values().flatten().copied().collect();
    let most = *distinct.iter().max()?;
    (distinct.len() > 1).then(|| {
        sizes
            .iter()
            .map(|(&core, &l3)| {
                let core_type = match l3 {
                    Some(l3) if l3 == most => CoreType::Performance(0),
                    Some(_) => CoreType::Efficiency(0),
                    None => CoreType::Unknown,
                };
                (core, core_type)
            })
            .collect()
    })
}

/// AMD's type for each physical core, from CPUID leaf 0x80000026 (Extended CPU Topology): EAX bit 30 (HeterogeneousCores) says the cores
/// differ, and EBX bits 31:28 are each core's type, 0 for performance and 1 for efficiency (Zen 5 with Zen 5c; whether Zen 4c parts set it
/// is unchecked). None unless the CPU is AMD, has the leaf, and sets that bit. Each core is read on its own CPU (`read_on_each_core`).
fn amd_cpuid_core_types(topology: &[CpuTopologyInfo]) -> Option<HashMap<usize, u8>> {
    use std::arch::x86_64::{__cpuid, __cpuid_count};

    if CpuId::new().get_vendor_info().is_none_or(|vendor| vendor.as_str() != "AuthenticAMD") {
        return None;
    }
    // Note: __cpuid and __cpuid_count are safe in edition 2024
    if __cpuid(0x8000_0000).eax < 0x8000_0026 || __cpuid_count(0x8000_0026, 0).eax & (1 << 30) == 0 {
        return None;
    }
    read_on_each_core(topology, "core type", || (__cpuid_count(0x8000_0026, 0).ebx >> 28) as u8)
}

/// `read()` once for each physical core, on that core's first logical CPU, from a short-lived thread pinned there by processor group: above
/// 64 CPUs too, and without touching the caller's affinity. None if a pin fails.
fn read_on_each_core<T: Send>(topology: &[CpuTopologyInfo], what: &str, read: impl Fn() -> T + Sync) -> Option<HashMap<usize, T>> {
    use windows::Win32::System::SystemInformation::GROUP_AFFINITY;
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadGroupAffinity};

    let mut first_cpu: HashMap<usize, usize> = HashMap::new();
    for cpu in topology {
        first_cpu.entry(cpu.physical_core_id).or_insert(cpu.logical_id);
    }
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let mut values = HashMap::new();
                for (&core, &logical) in &first_cpu {
                    let target = GROUP_AFFINITY { Mask: 1usize << (logical % 64), Group: (logical / 64) as u16, Reserved: [0; 3] };
                    // SAFETY: this thread's own pseudo-handle, and a GROUP_AFFINITY that outlives the call
                    if !unsafe { SetThreadGroupAffinity(GetCurrentThread(), &target, None) }.as_bool() {
                        log::warn!("Could not pin to logical CPU {logical} to read its {what}");
                        return None;
                    }
                    values.insert(core, read());
                }
                Some(values)
            })
            .join()
            .ok()
            .flatten()
    })
}

/// Each physical core's L3 in bytes, from its own CPUID cache parameters: ways x partitions x line size x sets, as `cache.rs` sizes it
/// (raw_cpuid gives the counts, not the fields' "minus one" encoding; adding 1 to each read a 16 MiB L3 as 34.5 MiB). None for a core that
/// lists no L3.
fn l3_sizes(topology: &[CpuTopologyInfo]) -> Option<HashMap<usize, Option<usize>>> {
    read_on_each_core(topology, "L3 size", || {
        CpuId::new()
            .get_cache_parameters()?
            .find(|cache| cache.level() == 3)
            .map(|c| c.associativity() * c.physical_line_partitions() * c.coherency_line_size() * c.sets())
    })
}

pub fn detect_cpu_topology() -> Vec<CpuTopologyInfo> {
    let mut topology = Vec::new();

    // SAFETY: the first call only writes the size. The second fills a u64-backed buffer of that many bytes, 8-aligned as the records'
    // KAFFINITY needs. The walk reads records only below the length Windows returned, each at the last one's `Size`, as it lays them end to
    // end.
    unsafe {
        use windows::Win32::System::SystemInformation::{
            GetLogicalProcessorInformationEx, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
        };

        // First get the buffer size
        let mut buffer_size = 0u32;
        let _ = GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut buffer_size);

        if buffer_size == 0 {
            log::warn!("GetLogicalProcessorInformationEx returned 0 buffer size");
            // Fallback for single core or error
            for i in 0..fallback_cpu_count() as usize {
                topology.push(CpuTopologyInfo {
                    logical_id: i,
                    physical_core_id: i,
                    numa_node: get_numa_node_for_cpu(i),
                    core_type: CoreType::Unknown,
                    efficiency_class: 0xFF,
                    priority: 0,
                    l3: ((i / 64) as u16, 0),
                });
            }
            add_cpu_sets(&mut topology);
            return topology;
        }

        // ALIGNMENT: u64-backed, not u8 — `SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX` contains `KAFFINITY` (u64) so it needs 8-byte
        // alignment, which `Vec<u8>` does not guarantee. See the same note in `memory/privileges.rs`. The walk below is still in BYTES, so
        // it takes an explicit `*const u8` base — do not call `.add(offset)` on the `*const u64`.
        let mut buffer = vec![0u64; (buffer_size as usize).div_ceil(std::mem::size_of::<u64>())];

        if GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            Some(buffer.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX),
            &mut buffer_size,
        )
        .is_ok()
        {
            let base = buffer.as_ptr() as *const u8;
            let mut offset = 0;
            let mut physical_core_id = 0;

            log::debug!("Processing CPU topology from Windows API...");

            while offset < buffer_size as usize {
                let info = &*(base.add(offset) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX);

                if info.Relationship == RelationProcessorCore {
                    let core_info = &info.Anonymous.Processor;
                    let group_count = core_info.GroupCount;
                    let efficiency_class = core_info.EfficiencyClass;

                    log::debug!("Physical Core {}: EfficiencyClass = {}", physical_core_id, efficiency_class);

                    // The cores only; a detector types them (`detect_cpu_topology_with`). Typing class 0 as E-cores here made every uniform
                    // CPU read as all E-cores.
                    let core_type = CoreType::Unknown;

                    let mut logical_processors = Vec::new();

                    // Collect all logical processors for this physical core
                    for group_mask in &core_info.GroupMask[..group_count as usize] {
                        let group = group_mask.Group;
                        let mask = group_mask.Mask;

                        for bit in 0..64 {
                            if (mask & (1u64 << bit) as usize) != 0 {
                                let logical_id = (group as usize * 64) + bit;
                                logical_processors.push(logical_id);
                            }
                        }
                    }

                    // Create topology entries for each logical processor
                    log::debug!(
                        "  Physical Core {} has {} logical processors, type: {:?}",
                        physical_core_id,
                        logical_processors.len(),
                        core_type
                    );

                    for logical_id in logical_processors {
                        topology.push(CpuTopologyInfo {
                            logical_id,
                            physical_core_id,
                            numa_node: get_numa_node_for_cpu(logical_id),
                            core_type,
                            efficiency_class,
                            priority: 0,
                            l3: ((logical_id / 64) as u16, 0),
                        });
                    }

                    physical_core_id += 1;
                }

                offset += info.Size as usize;
            }
        }
    }

    // Sort by logical ID for consistent display
    topology.sort_by_key(|cpu| cpu.logical_id);
    add_cpu_sets(&mut topology);
    add_l3_groups(&mut topology);

    // Log summary of efficiency classes found
    let efficiency_classes: std::collections::HashSet<_> = topology.iter().map(|cpu| cpu.efficiency_class).collect();
    log::debug!("Detected efficiency classes: {:?}", efficiency_classes);

    topology
}

/// Each CPU's priority and L3 group from Windows' CPU sets (TODO 108). A CPU they don't list keeps priority 0 and one L3 group per
/// processor group, as all do when Windows gives none.
fn add_cpu_sets(topology: &mut [CpuTopologyInfo]) {
    let sets = get_system_cpu_set_information().unwrap_or_else(|e| {
        log::warn!("No CPU sets ({e}): every core has the same priority, and each processor group one L3");
        Vec::new()
    });
    let by_cpu: HashMap<usize, &EnhancedCpuInfo> = sets.iter().map(|set| (set.logical_processor_index as usize, set)).collect();
    for cpu in topology {
        if let Some(set) = by_cpu.get(&cpu.logical_id) {
            (cpu.priority, cpu.l3) = (set.scheduling_class, set.l3);
        }
    }
}

/// Each CPU's L3 group from the OS's cache records where they cover it (`l3_groups_of`, TODO 119): an L3 that spans two processor groups
/// is one group, where the CPU sets' group-relative index made it two (the Xeon 8488C's 96 CPUs a socket, in a group of 64 and one of 32).
/// A CPU they don't cover keeps its CPU set's.
fn add_l3_groups(topology: &mut [CpuTopologyInfo]) {
    let groups = l3_groups_of(&l3_caches());
    for cpu in topology {
        if let Some(&group) = groups.get(&cpu.logical_id) {
            cpu.l3 = group;
        }
    }
}

/// Whether some L3 spans more than one processor group, where an L3 group taken from the CPU sets was half of one (TODO 119): a
/// calibration's anchor C measured that way counted half its sharers
pub fn l3_spans_groups() -> bool {
    static SPANS: OnceLock<bool> = OnceLock::new();
    *SPANS.get_or_init(|| l3_caches().iter().any(|cache| cache.iter().map(|&(group, _)| group).collect::<HashSet<_>>().len() > 1))
}

/// The OS's L3s (`RelationCache` records of level 3): each the (processor group, CPU mask) pairs it spans, `GroupCount` of them (one from
/// a Windows that gives no count). Empty where the records aren't there.
fn l3_caches() -> Vec<Vec<(u16, usize)>> {
    // SAFETY: as `discover_numa_topology`'s walk: the size first, then a u64-backed buffer that long, walked by each record's `Size` below
    // the length Windows returned. A cache record holds its `GroupCount` masks inside the record's `Size`.
    unsafe {
        let mut size = 0u32;
        let _ = GetLogicalProcessorInformationEx(RelationCache, None, &mut size);
        if size == 0 {
            return Vec::new();
        }
        // ALIGNMENT: u64-backed (see `memory/privileges.rs`); the walk below stays in BYTES via an explicit `*const u8` base.
        let mut buffer = vec![0u64; (size as usize).div_ceil(std::mem::size_of::<u64>())];
        let records = Some(buffer.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX);
        if let Err(e) = GetLogicalProcessorInformationEx(RelationCache, records, &mut size) {
            log::warn!("No cache records ({e:?}): L3 groups from the CPU sets");
            return Vec::new();
        }
        let base = buffer.as_ptr() as *const u8;
        let mut caches = Vec::new();
        let mut offset = 0usize;
        while offset < size as usize {
            let info = &*(base.add(offset) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX);
            if info.Relationship == RelationCache && info.Anonymous.Cache.Level == 3 {
                let cache = &info.Anonymous.Cache;
                let masks = &raw const cache.Anonymous.GroupMasks as *const GROUP_AFFINITY;
                caches.push(
                    (0..(cache.GroupCount as usize).max(1))
                        .map(|i| {
                            let mask = &*masks.add(i);
                            (mask.Group, mask.Mask)
                        })
                        .collect(),
                );
            }
            offset += info.Size as usize;
        }
        caches
    }
}

/// Each CPU's L3 group, numbered as the CPU sets number them within a processor group but an L3 spanning groups once: (the lowest group
/// it spans, its order among the L3s starting in that group), the L3s ordered by their first CPU. TMR numbers CPUs group * 64 + index.
fn l3_groups_of(caches: &[Vec<(u16, usize)>]) -> HashMap<usize, L3Group> {
    let first_cpu = |cache: &Vec<(u16, usize)>| cache.iter().filter(|&&(_, mask)| mask != 0).map(|&(g, m)| (g, m.trailing_zeros())).min();
    let mut ordered: Vec<&Vec<(u16, usize)>> = caches.iter().filter(|cache| first_cpu(cache).is_some()).collect();
    ordered.sort_by_key(|cache| first_cpu(cache));
    let mut starting: HashMap<u16, u8> = HashMap::new();
    let mut by_cpu = HashMap::new();
    for cache in ordered {
        let Some((first, _)) = first_cpu(cache) else { continue };
        let order = starting.entry(first).or_insert(0);
        let group = (first, *order);
        *order = order.saturating_add(1);
        for &(processor_group, mask) in cache {
            for bit in (0..usize::BITS as usize).filter(|bit| mask & (1 << bit) != 0) {
                by_cpu.insert(processor_group as usize * 64 + bit, group);
            }
        }
    }
    by_cpu
}

pub fn get_system_cpu_set_information() -> Result<Vec<EnhancedCpuInfo>, String> {
    // SAFETY: as `detect_cpu_topology`'s: the size first, then a u64-backed buffer that long, walked by each record's `Size` below the
    // length Windows returned
    unsafe {
        use windows::Win32::System::SystemInformation::{GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION};

        let mut buffer_length = 0u32;

        // First call to get required buffer size
        let _ = GetSystemCpuSetInformation(None, 0, &mut buffer_length, None, None);

        if buffer_length == 0 {
            return Err("Failed to get buffer size for CPU set information".to_string());
        }

        // Allocate buffer. ALIGNMENT: u64-backed (see `memory/privileges.rs`); the walk below stays in BYTES via an explicit `*const u8`
        // base.
        let mut buffer = vec![0u64; (buffer_length as usize).div_ceil(std::mem::size_of::<u64>())];

        // Second call to get actual data
        let status = GetSystemCpuSetInformation(
            Some(buffer.as_mut_ptr() as *mut SYSTEM_CPU_SET_INFORMATION),
            buffer_length,
            &mut buffer_length,
            None,
            None,
        );

        if !status.as_bool() {
            return Err("GetSystemCpuSetInformation failed".to_string());
        }

        // Parse the buffer
        let base = buffer.as_ptr() as *const u8;
        let mut cpu_infos = Vec::new();
        let mut offset = 0usize;

        while offset < buffer_length as usize {
            let info = &*(base.add(offset) as *const SYSTEM_CPU_SET_INFORMATION);

            // Per logical CPU; a CPU's physical core comes from `detect_cpu_topology`, not from here (dividing by 2 assumed 2-way SMT,
            // wrong on CPUs without it)
            cpu_infos.push(EnhancedCpuInfo {
                // Group-relative in the API; TMR numbers CPUs group * 64 + index
                logical_processor_index: info.Anonymous.CpuSet.Group as u32 * 64 + info.Anonymous.CpuSet.LogicalProcessorIndex as u32,
                scheduling_class: info.Anonymous.CpuSet.Anonymous2.SchedulingClass,
                l3: (info.Anonymous.CpuSet.Group, info.Anonymous.CpuSet.LastLevelCacheIndex),
            });

            offset += info.Size as usize;
        }

        Ok(cpu_infos)
    }
}

// Modern NUMA topology discovery
pub fn discover_numa_topology() -> Result<NumaTopology, String> {
    // SAFETY: as `detect_cpu_topology`'s walk. A node record holds its `GroupCount` masks (one when the older request gives 0), inside the
    // record's `Size`.
    unsafe {
        // RelationNumaNodeEx: each node with every processor group it spans (GroupCount masks). RelationNumaNode gives only a node's
        // primary group, so on a node over 64 CPUs (an m8a.48xlarge: 96 per node, group 1 split between both) the rest defaulted to node 0.
        let mut relation = RelationNumaNodeEx;
        let mut buffer_size = 0u32;

        let _ = GetLogicalProcessorInformationEx(relation, None, &mut buffer_size);
        if buffer_size == 0 {
            // Before RelationNumaNodeEx existed: primary groups only
            relation = RelationNumaNode;
            let _ = GetLogicalProcessorInformationEx(relation, None, &mut buffer_size);
        }

        if buffer_size == 0 {
            return Ok(NumaTopology { cpu_to_node: (0..fallback_cpu_count()).map(|cpu| (cpu, 0)).collect() });
        }

        // ALIGNMENT: u64-backed (see `memory/privileges.rs`); the walk below stays in BYTES via an explicit `*const u8` base.
        let mut buffer = vec![0u64; (buffer_size as usize).div_ceil(std::mem::size_of::<u64>())];

        GetLogicalProcessorInformationEx(
            relation,
            Some(buffer.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX),
            &mut buffer_size,
        )
        .map_err(|e| format!("Failed to get NUMA topology: {:?}", e))?;

        let base = buffer.as_ptr() as *const u8;
        let mut cpu_to_node = HashMap::new();
        let mut offset = 0;

        while offset < buffer_size as usize {
            let info = &*(base.add(offset) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX);

            // Both requests return their nodes as RelationNumaNode records
            if info.Relationship == RelationNumaNode {
                let numa_info = &info.Anonymous.NumaNode;
                let node_id = numa_info.NodeNumber;
                // GroupCount masks follow in the record (0 from the older request: one mask)
                let masks = &raw const numa_info.Anonymous.GroupMasks as *const GROUP_AFFINITY;
                for i in 0..(numa_info.GroupCount as usize).max(1) {
                    let group_affinity = &*masks.add(i);
                    for bit in 0..64 {
                        if (group_affinity.Mask & (1usize << bit)) != 0 {
                            cpu_to_node.insert(group_affinity.Group as u32 * 64 + bit, node_id);
                        }
                    }
                }
            }

            offset += info.Size as usize;
        }

        Ok(NumaTopology { cpu_to_node })
    }
}

/// `--debug-topology`: every detector alone, then Auto's cascade, each core's type under each, and the signals they read, so a platform's
/// detectors can be checked one by one.
pub fn debug_topology_detection(out: &mut dyn std::io::Write) -> std::io::Result<()> {
    writeln!(out, "\n=== CPU Topology Detection Debug ===")?;
    let mut cores: Vec<usize> = Vec::new();
    for method in TopologyDetectionMethod::ALL {
        let topology = detect_cpu_topology_with(method);
        let mut by_core: HashMap<usize, (CoreType, Vec<usize>)> = HashMap::new();
        for cpu in &topology {
            by_core.entry(cpu.physical_core_id).or_insert((cpu.core_type, Vec::new())).1.push(cpu.logical_id);
        }
        let count = |pred: fn(&CoreType) -> bool| by_core.values().filter(|(t, _)| pred(t)).count();
        writeln!(out, "\n--- topology={} ---", method.name())?;
        writeln!(
            out,
            "  {} logical CPUs, {} cores: P={}, E={}, Unknown={}",
            topology.len(),
            by_core.len(),
            count(|t| matches!(t, CoreType::Performance(_))),
            count(|t| matches!(t, CoreType::Efficiency(_))),
            count(|t| matches!(t, CoreType::Unknown))
        )?;
        cores = by_core.keys().copied().collect();
        cores.sort_unstable();
        for core in &cores {
            let (core_type, cpus) = &by_core[core];
            writeln!(out, "    Core {core}: {} -> CPUs {cpus:?}", core_type.display_name())?;
        }
    }

    // The signals the detectors read, per core
    let topology = detect_cpu_topology();
    let (efficiency, priority) = (efficiency_classes(&topology), core_priorities(&topology));
    let l3 = l3_sizes(&topology).unwrap_or_default();
    writeln!(out, "\n--- Signals per core ---")?;
    writeln!(out, "  {:>5} {:>17} {:>14} {:>9}", "Core", "Efficiency class", "Core priority", "L3 MiB")?;
    for core in &cores {
        let l3 = l3.get(core).copied().flatten().map_or("-".to_string(), |b| format!("{:.1}", b as f64 / (1 << 20) as f64));
        writeln!(
            out,
            "  {:>5} {:>17} {:>14} {:>9}",
            core,
            efficiency.get(core).map_or("-".to_string(), |c| c.to_string()),
            priority.get(core).map_or("-".to_string(), |c| c.to_string()),
            l3
        )?;
    }
    writeln!(out, "\n=== End Debug ===")?;
    Ok(())
}

/// `--show-topology`: each physical core's type, scheduling class, NUMA node and logical CPUs.
pub fn show_complete_topology_mapping(out: &mut dyn std::io::Write) -> std::io::Result<()> {
    let topology = get_cpu_topology();

    writeln!(out, "\n=== Complete CPU Topology Mapping ===")?;
    writeln!(out, "Physical → Type      → Sched → NUMA → Logical CPUs")?;
    writeln!(out, "-------------------------------------------------------")?;

    // Group by physical core
    let mut cores_map: HashMap<usize, (CoreType, Vec<usize>)> = HashMap::new();
    for cpu in topology {
        cores_map.entry(cpu.physical_core_id).or_insert((cpu.core_type, Vec::new())).1.push(cpu.logical_id);
    }

    // Scheduling classes by CPU (a core's first CPU stands for it)
    let mut cpu_sched_map: HashMap<usize, u8> = HashMap::new();
    if let Ok(cpu_sets) = get_system_cpu_set_information() {
        for cpu_set in &cpu_sets {
            cpu_sched_map.insert(cpu_set.logical_processor_index as usize, cpu_set.scheduling_class);
        }
    }

    // Sort by physical core ID
    let mut sorted_cores: Vec<_> = cores_map.into_iter().collect();
    sorted_cores.sort_by_key(|(id, _)| *id);

    for (phys_core, (core_type, mut logicals)) in sorted_cores {
        logicals.sort();
        let logical_str = logicals.iter().map(|l| l.to_string()).collect::<Vec<_>>().join(",");

        let sched_class = cpu_sched_map.get(&logicals[0]).map(|s| s.to_string()).unwrap_or_else(|| "?".to_string());

        let numa_node = get_numa_node_for_cpu(logicals[0]);

        writeln!(out, "Core {} → {:9} →   {}   →  {}  → [{}]", phys_core, core_type.display_name(), sched_class, numa_node, logical_str)?;
    }

    writeln!(out, "\nLegend:")?;
    writeln!(out, "  Sched: Scheduling class (higher = performance priority)")?;
    writeln!(out, "  NUMA: Non-Uniform Memory Access node")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{
        CorePriority, CoreType, TopologyDetectionMethod, classify_core_types, detect_cpu_topology, detect_cpu_topology_with, l3_caches,
        l3_groups_of, l3_sizes, ranked_only, types_by_l3,
    };

    fn by_core(values: &[u8]) -> HashMap<usize, u8> {
        values.iter().copied().enumerate().collect()
    }

    fn types(efficiency: &[u8], amd: Option<&[u8]>) -> Vec<CoreType> {
        types_ranked(efficiency, amd, None)
    }

    /// As `types`, with `core-priority=hybrid`'s per-core priorities when `priority` is given.
    fn types_ranked(efficiency: &[u8], amd: Option<&[u8]>, priority: Option<&[u8]>) -> Vec<CoreType> {
        let (amd, priority) = (amd.map(by_core), priority.map(by_core));
        let types = classify_core_types(&by_core(efficiency), amd.as_ref(), priority.as_ref());
        (0..efficiency.len()).map(|core| types[&core]).collect()
    }

    /// TODO 96: under `core-priority=hybrid` Windows' core priority types the cores when nothing else does, as the efficiency class would;
    /// anything the OS or CPU reports wins over it. Under `equal` the ranking only earns the info line (TODO 108), which names the
    /// higher-priority cores.
    #[test]
    fn core_priority_types_cores_only_when_asked() {
        use CoreType::{Efficiency as E, Performance as P};
        // The 8500G: cores 0 and 4 (Zen 4) rank above the four Zen 4c cores
        let r8500g = [1, 0, 0, 0, 1, 0];
        assert_eq!(types_ranked(&[0; 6], None, Some(&r8500g)), [P(0), E(0), E(0), E(0), P(0), E(0)]);
        // Equal priorities type nothing, even when asked
        assert_eq!(types_ranked(&[0; 6], None, Some(&[0; 6])), [P(0); 6]);
        // The efficiency class and AMD's core types win
        assert_eq!(types_ranked(&[1, 0], None, Some(&[0, 1])), [P(0), E(0)]);
        assert_eq!(types_ranked(&[0, 0], Some(&[1, 0]), Some(&[1, 0])), [E(0), P(0)]);

        let (e, p) = (by_core(&[0; 6]), by_core(&r8500g));
        assert_eq!(ranked_only(&e, None, &p), Some(vec![0, 4]));
        assert_eq!(ranked_only(&e, None, &by_core(&[0; 6])), None, "no ranking, no warning");
        assert_eq!(ranked_only(&by_core(&[1, 0, 0, 0, 0, 0]), None, &p), None, "the efficiency class types the cores");
        assert_eq!(ranked_only(&e, Some(&by_core(&[0; 6])), &p), None, "AMD's CPUID types the cores");

        assert_eq!(CorePriority::parse("Hybrid"), Ok(CorePriority::Hybrid));
        assert_eq!(CorePriority::parse("equal"), Ok(CorePriority::Equal));
        assert!(CorePriority::parse("on").is_err());
        assert_eq!(CorePriority::default(), CorePriority::Equal);
    }

    /// TODO 96: a core's type comes from the efficiency class when it varies, else from AMD's CPUID core type, else every core is a
    /// performance core; never from a scheduling class unless `core-priority=hybrid` asks (above).
    #[test]
    fn core_types_come_from_efficiency_class_or_amd_cpuid() {
        use CoreType::{Efficiency as E, Performance as P};
        // Uniform: the 8600G, the 5700X, an EPYC VM all report efficiency class 0 on every core
        assert_eq!(types(&[0; 6], None), [P(0); 6]);
        // Intel hybrid: P-cores 1, E-cores 0
        assert_eq!(types(&[1, 1, 0, 0, 0, 0], None), [P(0), P(0), E(0), E(0), E(0), E(0)]);
        // Three classes (Meteor Lake's LP E-cores): the lowest is efficiency tier 0
        assert_eq!(types(&[2, 1, 0], None), [P(0), E(1), E(0)]);
        // "Not specified" is Unknown, and doesn't make the classes vary
        assert_eq!(types(&[0xFF, 1, 0], None), [CoreType::Unknown, P(0), E(0)]);
        assert_eq!(types(&[0xFF, 0, 0], None), [P(0); 3]);
        // AMD heterogeneous (Zen 5 + Zen 5c), efficiency classes uniform
        assert_eq!(types(&[0; 4], Some(&[0, 0, 1, 1])), [P(0), P(0), E(0), E(0)]);
        // Varying efficiency classes win over AMD's core types
        assert_eq!(types(&[1, 0], Some(&[0, 0])), [P(0), E(0)]);
    }

    /// TODO 96: on the machine running the tests every detector, alone and as Auto's cascade, gives every core a type, one entry per
    /// logical CPU in every processor group.
    #[test]
    fn detection_types_every_core_here() {
        use windows::Win32::System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount};
        // SAFETY: a plain query
        let cpus = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) } as usize;
        for method in TopologyDetectionMethod::ALL {
            let topology = detect_cpu_topology_with(method);
            assert_eq!(topology.len(), cpus, "topology={}", method.name());
            assert!(topology.iter().all(|cpu| cpu.core_type != CoreType::Unknown), "topology={}: {topology:?}", method.name());
            assert_eq!(TopologyDetectionMethod::parse(method.name()), Some(method));
        }
        assert_eq!(TopologyDetectionMethod::parse("v2"), Some(TopologyDetectionMethod::WindowsApiV2));
        assert_eq!(TopologyDetectionMethod::parse("l3"), None);
    }

    /// TODO 108: on the machine running the tests, Windows' CPU sets list every logical CPU, and a core's CPUs share their L3 group and
    /// priority, which the core order ranks by (the group-relative LastLevelCacheIndex keyed with its processor group).
    #[test]
    fn cpu_sets_give_every_cpu_its_l3_here() {
        let topology = detect_cpu_topology();
        let sets = super::get_system_cpu_set_information().expect("Windows' CPU sets");
        let listed: std::collections::HashSet<usize> = sets.iter().map(|set| set.logical_processor_index as usize).collect();
        assert!(topology.iter().all(|cpu| listed.contains(&cpu.logical_id)), "CPU sets {listed:?}");
        for core in crate::cpu_selection::cores(&topology) {
            let cpus: Vec<_> = topology.iter().filter(|cpu| cpu.physical_core_id == core.id).collect();
            assert!(cpus.iter().all(|cpu| cpu.l3 == core.l3 && cpu.priority == core.priority), "core {}: {cpus:?}", core.id);
        }
    }

    /// TODO 96: the L3 detector's rule. A 7950X3D-like split types the larger L3's cores P (the reason it isn't in Auto's cascade); one
    /// size types nothing; an unread core is Unknown.
    #[test]
    fn l3_sizes_type_cores_only_when_they_differ() {
        use CoreType::{Efficiency as E, Performance as P};
        let mib = |n: usize| Some(n << 20);
        let x3d: HashMap<usize, Option<usize>> = (0..4).map(|c| (c, mib(if c < 2 { 96 } else { 32 }))).collect();
        let types = types_by_l3(&x3d).expect("two sizes");
        assert_eq!((0..4).map(|c| types[&c]).collect::<Vec<_>>(), [P(0), P(0), E(0), E(0)]);
        assert_eq!(types_by_l3(&(0..4).map(|c| (c, mib(16))).collect()), None);
        let partial: HashMap<usize, Option<usize>> = [(0, mib(16)), (1, mib(8)), (2, None)].into();
        assert_eq!(types_by_l3(&partial).expect("two sizes")[&2], CoreType::Unknown);
    }

    /// TODO 96: each core's own L3, as the L3 detector reads it, is the size the cache detection (`cache.rs`) reports. The detector once
    /// added 1 to each of its four factors and read the 8500G's 16 MiB as 34.5 MiB.
    #[test]
    fn per_core_l3_is_what_the_cache_detection_reports() {
        let topology = detect_cpu_topology();
        let sizes = l3_sizes(&topology).expect("pinned to every core");
        let reported = crate::cache::CacheInfo::detect().l3_cache;
        assert!(reported > 0, "the cache detection found no L3");
        assert!(sizes.values().all(|&s| s == Some(reported)), "per core {sizes:?}, cache.rs {reported}");
    }

    /// TODO 119: an L3 spanning two processor groups is one L3 group (the Xeon 8488C: a socket's 96 CPUs in a group of 64 and one of 32,
    /// which the CPU sets' group-relative index made two); two L3s in one group stay two (a 2-CCD Ryzen); a group's L3s numbered by their
    /// first CPU
    #[test]
    fn an_l3_spanning_processor_groups_is_one_group() {
        let all = usize::MAX;
        let xeon = [vec![(2, all), (3, 0xFFFF_FFFF)], vec![(0, all), (1, 0xFFFF_FFFF)]];
        let groups = l3_groups_of(&xeon);
        assert_eq!(groups.len(), 192);
        assert!((0..96).all(|cpu| groups[&cpu] == (0, 0)), "socket 0: groups 0 and 1 (CPUs 64-95)");
        assert!((128..224).all(|cpu| groups[&cpu] == (2, 0)), "socket 1: groups 2 and 3 (CPUs 192-223)");
        let two_ccds = [vec![(0, 0xFFFF_0000)], vec![(0, 0xFFFF)]];
        let groups = l3_groups_of(&two_ccds);
        assert!((0..16).all(|cpu| groups[&cpu] == (0, 0)) && (16..32).all(|cpu| groups[&cpu] == (0, 1)), "{groups:?}");
        assert!(l3_groups_of(&[vec![(0, 0)]]).is_empty(), "a record with no CPUs names none");
    }

    /// This machine's cache records name every CPU's L3 group, and each core's CPUs share theirs
    #[test]
    fn the_cache_records_cover_every_cpu() {
        let groups = l3_groups_of(&l3_caches());
        let topology = detect_cpu_topology();
        assert!(topology.iter().all(|cpu| groups.get(&cpu.logical_id) == Some(&cpu.l3)), "{groups:?}");
    }
}
