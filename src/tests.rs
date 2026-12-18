use std::simd::cmp::SimdPartialEq;
use std::simd::num::SimdUint;
use std::simd::*; // Docs here https://doc.rust-lang.org/std/simd/index.html
use std::sync::OnceLock;

use crate::ErrorMode;
use crate::cache::{CacheInfo, SystemInfo};
use crate::constants::{KB, MB, MB_16, MB_32, MB_64, PAGE_SIZE_4KB};
use crate::memory::buffer::MemoryType;

const CACHE_BUSTING_STRIDE: usize = PAGE_SIZE_4KB;

// Test memory configuration enums (moved from layout.rs - these are test concerns, not allocation concerns)
#[derive(Debug, Clone)]
pub enum ExtentMode {
    /// Use the entire per-thread allocation (sweep all memory).
    FullAllocation,
    /// Tier-aware sizing. Target string parsed via `CacheTarget::parse()`
    /// (e.g. "L3/2", "L3*4", "DRAM*8"). Divides per-thread share for L3, per-SMT-sibling share for L1/L2. Calibration-aware when
    /// tmr-cfg.json data exists.
    Cache { target: CacheTarget },
    /// Coarse `(every core's L1d+L1i+L2, one L3) × fraction` working-set size. NOT tier-aware, NOT thread-aware. Originally designed as a
    /// "spill-the-whole-hierarchy" floor (multiplier > 1).
    /// Use `Cache` for precise tier targeting; this is for portable cross-machine ratios.
    CacheTotal { fraction: f64 },
    /// Hard-coded byte size. Replaces former FixedSize (MB) and FixedBytes.
    /// JSON: "absolute" mode with size string "880MB", "4GiB", "448B", etc.
    Absolute { size_bytes: usize },
}

impl ExtentMode {
    /// Get target level name for logging (e.g., "L1", "L2", "L3", "DRAM", "DRAM-Full", or "Memory")
    pub fn target_level_name(&self) -> &'static str {
        match self {
            ExtentMode::Cache { target } => target.level_name(),
            ExtentMode::FullAllocation => "DRAM",
            ExtentMode::Absolute { .. } => "Memory",
            ExtentMode::CacheTotal { .. } => "Cache",
        }
    }
}

/// Parse a size string like "880MB", "4GiB", "448B", "64KiB" into bytes.
///
/// Supported suffixes (case-insensitive):
/// - `B` — bytes
/// - `KB` = 1000 / `KiB` = 1024
/// - `MB` = 1000² / `MiB` = 1024²
/// - `GB` = 1000³ / `GiB` = 1024³
///
/// **Default for unsuffixed values is MB** (TM5 backward-compat: `testing_window_size_mb=64` becomes `"64"` which means 64 MiB). Pure
/// numeric strings should pass through cleanly.
///
/// Returns Err with a human-readable reason on malformed input.
pub fn parse_size_string(s: &str) -> Result<usize, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("empty size string".to_string());
    }

    // Find where the numeric prefix ends
    let split_idx = s.find(|c: char| !c.is_ascii_digit() && c != '.' && c != '_').unwrap_or(s.len());
    let (num_part, suffix) = s.split_at(split_idx);
    let num_part = num_part.replace('_', "");
    let suffix = suffix.trim().to_ascii_uppercase();

    let value: f64 = num_part.parse().map_err(|_| format!("invalid number in size string: '{}'", s))?;
    if value < 0.0 {
        return Err(format!("size cannot be negative: '{}'", s));
    }

    let multiplier: u64 = match suffix.as_str() {
        "" => 1024 * 1024, // unsuffixed defaults to MiB (TM5 compat)
        "B" => 1,
        "KB" => 1000,
        "KIB" | "K" => 1024,
        "MB" => 1000 * 1000,
        "MIB" | "M" => 1024 * 1024,
        "GB" => 1000 * 1000 * 1000,
        "GIB" | "G" => 1024 * 1024 * 1024,
        other => return Err(format!("unknown size suffix '{}' in '{}'", other, s)),
    };

    Ok((value * multiplier as f64) as usize)
}

/// Cache level targeting for extent/chunk sizing.
///
/// Each tier accepts a `scale: f64` interpreted relative to that tier's natural size:
/// - L1/L2: per-core size ÷ active SMT siblings × scale
/// - L3: per-thread share (one L3 group's L3 ÷ the run's threads in a group, `l3_sharers`) × scale; calibrated, `scale` of the
///   reach with that many sharing (TODO 22's curve), never inside the thread's L2 share
/// - DRAM: one L3 group's L3 × scale (no thread divisor — each thread independently spills)
///
/// `DRAMFull` is a sentinel meaning "use the full thread allocation" (no scale).
///
/// Sanity range for scale: 0.01..=100.0. Both `*N` and `/N` syntax accepted in parser (e.g. `L3/2` → scale 0.5; `L3*0.5` → scale 0.5;
/// `DRAM*8` → scale 8.0; `DRAM/2` → scale 0.5).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CacheTarget {
    /// Target L1 data cache (per-core, ÷ SMT siblings).
    L1 { scale: f64 },
    /// Target L2 cache (per-core, ÷ SMT siblings).
    L2 { scale: f64 },
    /// Target L3 cache (shared by an L3 group's threads, ÷ `l3_sharers`).
    L3 { scale: f64 },
    /// Target DRAM. Per-thread working set = one L3 group's L3 × scale (CPUID's one instance, or calibration A's).
    /// No thread divisor — sharing L3 across threads would shrink the per-thread region.
    Dram { scale: f64 },
    /// Sentinel: use the entire per-thread allocation.
    DRAMFull,
}

/// Minimum and maximum sanity bounds for cache target scale values.
const CACHE_SCALE_MIN: f64 = 0.01;
const CACHE_SCALE_MAX: f64 = 100.0;

impl CacheTarget {
    /// L1 with default scale 0.5 (50% of per-core L1).
    pub const L1_DEFAULT: Self = Self::L1 { scale: 0.5 };
    /// L2 with default scale 0.5 (50% of per-core L2).
    pub const L2_DEFAULT: Self = Self::L2 { scale: 0.5 };
    /// L3 with default scale 0.5 (50% of per-thread L3 share).
    pub const L3_DEFAULT: Self = Self::L3 { scale: 0.5 };
    /// DRAM with default scale 4.0 (per-thread = one L3 group's L3 × 4).
    pub const DRAM_DEFAULT: Self = Self::Dram { scale: 4.0 };
    /// DRAM-Full uses the entire thread allocation.
    pub const DRAM_FULL_DEFAULT: Self = Self::DRAMFull;

    /// The measured tier that supplies this target's size. DRAM scales the L3 edge.
    fn sizing_tier(self) -> Option<crate::calibration::CacheTier> {
        match self {
            CacheTarget::L1 { .. } => Some(crate::calibration::CacheTier::L1),
            CacheTarget::L2 { .. } => Some(crate::calibration::CacheTier::L2),
            CacheTarget::L3 { .. } | CacheTarget::Dram { .. } => Some(crate::calibration::CacheTier::L3),
            CacheTarget::DRAMFull => None, // Always uses full allocation
        }
    }

    /// The L3 a DRAM target is a multiple of, and whether it is the calibration's (TODO 119): one L3 instance as CPUID gives it, or the
    /// calibration's L3 edge where that is larger. The edge is where one thread's latency leaves the L3's, which on a CPU whose L3 latency
    /// climbs the whole way is far inside the cache: on the Xeon 6975P-C (TODO 22's 35-70 ns climb) 19.3 MiB of its 480 MiB, so four of
    /// them were 77 MiB a thread, 308 MiB on four threads, which the L3 held. Lat-DRAM-Read read 104 ns there against the whole memory's
    /// 138, and Spd-DRAMSmall's read 33% over Spd-DRAMFull's; on the desktops, where the edge is 68-90% of CPUID's, the two agree to 1%.
    fn dram_base(cal: Option<&crate::calibration::CalibrationResults>, cache_info: &CacheInfo) -> (f64, bool) {
        let cpuid = cache_info.l3_cache as f64;
        match cal.and_then(|c| c.tiers.get(&crate::calibration::CacheTier::L3)).map(|t| t.optimal_size as f64) {
            Some(edge) if edge > cpuid => (edge, true),
            _ => (cpuid, false),
        }
    }

    /// Calculate extent size using calibration data (measured tier boundaries).
    /// Returns None if calibration data is unavailable or missing the needed tier.
    fn calculate_from_calibration(
        &self, cal: &crate::calibration::CalibrationResults, cache_info: &CacheInfo, thread_count: usize, per_core: usize,
    ) -> Option<usize> {
        let tier = self.sizing_tier()?;
        let tier_result = cal.tiers.get(&tier)?;

        // The calibrated optimal_size: the largest working set that stays in this tier on one thread (anchor A). Each target scales its own
        // measured figure below (B's for a core's two threads, the A-C curve for L3); no CPUID heuristics. Final 64-byte alignment is
        // applied downstream in TestMemoryConfig::calculate_extent_size.
        let calibrated = tier_result.optimal_size as f64;

        let per_core = per_core.max(1);
        // A tier a thread has with its SMT sibling running too: measured (TODO 22's anchor B) when the run puts two threads on a core and
        // the calibration has it, else the single thread's split between them
        let shared_by_siblings = |tier: crate::calibration::CacheTier, single: f64| {
            let smt = cal.shared.as_ref().and_then(|shared| match tier {
                crate::calibration::CacheTier::L1 => shared.l1_smt,
                _ => shared.l2_smt,
            });
            match smt {
                Some(measured) if per_core >= 2 => measured as f64,
                _ => single / per_core as f64,
            }
        };

        let size = match self {
            CacheTarget::L1 { scale } | CacheTarget::L2 { scale } => (shared_by_siblings(tier, calibrated) * scale) as usize,
            CacheTarget::L3 { scale } => {
                // `scale` of what a thread reaches with the run's threads in its group running (TODO 22: the curve through anchors A and C,
                // `CalibrationResults::l3_reach`), and never inside the thread's L2 share, as the run shares it
                let reach = cal.l3_reach(l3_sharers(thread_count)).unwrap_or(calibrated);
                let l2 = cal.tiers.get(&crate::calibration::CacheTier::L2).map_or(cache_info.per_core_l2 as f64, |t| t.optimal_size as f64);
                let floor = shared_by_siblings(crate::calibration::CacheTier::L2, l2) + (64 * 1024) as f64;
                (reach * scale).max(floor) as usize
            }
            CacheTarget::Dram { scale } => {
                // DRAM: each thread's working set is a multiple of one group's L3, the larger of CPUID's and the calibrated edge
                // (`dram_base`). No thread divisor — sharing L3 across threads would make the per-thread region too small for a clean DRAM
                // measurement under multi-thread cache competition.
                (Self::dram_base(Some(cal), cache_info).0 * scale) as usize
            }
            CacheTarget::DRAMFull => return None, // Handled by sentinel
        };

        log::debug!(
            "Calibrated extent: {:?} → {} bytes (calibrated_optimal={}, threads={}, a group's={}, smt={})",
            tier,
            size,
            calibrated,
            thread_count,
            l3_sharers(thread_count),
            per_core
        );

        Some(size)
    }

    /// Calculate actual extent size in bytes based on cache info and thread count.
    /// Uses calibration data when available, falls back to CPUID heuristics.
    pub fn size_bytes(&self, cache_info: &CacheInfo, thread_count: usize) -> usize {
        self.size_bytes_sharing(cache_info, thread_count, get_active_threads_per_core())
    }

    /// `size_bytes` with `per_core` of a core's threads sharing its L1 and L2, where the run's threads a core is the usual count: a planned
    /// latency step's measurers, its siblings that sit out not counted (TODO 119, `measure::plan`)
    pub fn size_bytes_sharing(&self, cache_info: &CacheInfo, thread_count: usize, per_core: usize) -> usize {
        // Try calibrated sizing first
        if let Some(cal) = get_calibration_data()
            && let Some(size) = self.calculate_from_calibration(&cal, cache_info, thread_count, per_core)
        {
            return size;
        }

        // CPUID-based fallback
        self.size_bytes_cpuid(cache_info, thread_count, per_core.max(1))
    }

    /// CPUID-based extent sizing (original heuristic path)
    fn size_bytes_cpuid(&self, cache_info: &CacheInfo, thread_count: usize, per_core: usize) -> usize {
        match self {
            CacheTarget::L1 { scale } => {
                let per_thread = cache_info.per_core_l1d as f64 / per_core as f64;
                (per_thread * scale) as usize
            }
            CacheTarget::L2 { scale } => {
                let per_thread = cache_info.per_core_l2 as f64 / per_core as f64;
                (per_thread * scale) as usize
            }
            CacheTarget::L3 { scale } => {
                // For VMs: apply extra /2 factor because reported L3 is shared with other VMs
                let vm_factor = if cache_info.is_virtual_machine { 2.0 } else { 1.0 };
                let min_l3_size = cache_info.per_core_l2 + (64 * 1024);

                // CPUID's L3 is one instance's, an L3 group's (leaf 4, AMD's 0x8000001D)
                let per_thread = (cache_info.l3_cache as f64 / vm_factor) / l3_sharers(thread_count) as f64;
                ((per_thread * scale) as usize).max(min_l3_size)
            }
            CacheTarget::Dram { scale } => {
                // No thread divisor — each thread independently exceeds L3 (see calibration path)
                (cache_info.l3_cache as f64 * scale) as usize
            }
            CacheTarget::DRAMFull => usize::MAX,
        }
    }

    /// Format the scale fragment, choosing `*N` or `/N` based on which reads cleaner.
    /// Returns "" for scale = 1.0.
    fn format_scale(scale: f64) -> String {
        if (scale - 1.0).abs() < 1e-9 {
            return String::new();
        }
        if scale > 1.0 {
            format!("*{}", trim_float(scale))
        } else {
            // Prefer integer divisor when scale is exactly 1/N for small N
            let inv = 1.0 / scale;
            let inv_rounded = inv.round();
            if (inv - inv_rounded).abs() < 1e-6 && (2.0..=1024.0).contains(&inv_rounded) {
                format!("/{}", inv_rounded as u32)
            } else {
                format!("*{}", trim_float(scale))
            }
        }
    }

    /// Get a human-readable name for this target
    pub fn name(&self) -> String {
        match self {
            CacheTarget::L1 { scale } => format!("L1{}", Self::format_scale(*scale)),
            CacheTarget::L2 { scale } => format!("L2{}", Self::format_scale(*scale)),
            CacheTarget::L3 { scale } => format!("L3{}", Self::format_scale(*scale)),
            CacheTarget::Dram { scale } => format!("DRAM{}", Self::format_scale(*scale)),
            CacheTarget::DRAMFull => "DRAM-Full".to_string(),
        }
    }

    /// Get a human-readable name that reflects actual calculation with thread count and VM status. Shows `[cal]` suffix when calibration
    /// data is active for this tier.
    pub fn name_with_context(&self, thread_count: usize, is_vm: bool) -> String {
        let calibration = get_calibration_data();
        let has_cal = calibration.as_ref().is_some_and(|cal| self.sizing_tier().is_some_and(|tier| cal.tiers.contains_key(&tier)));
        let suffix = if has_cal { " [cal]" } else { "" };

        match self {
            CacheTarget::L1 { scale } => format!("L1{}{}", Self::format_scale(*scale), suffix),
            CacheTarget::L2 { scale } => format!("L2{}{}", Self::format_scale(*scale), suffix),
            CacheTarget::L3 { scale } => {
                if has_cal {
                    // Calibrated: `scale` of reach(k), what a thread reaches with k of the run's threads in its L3 group running
                    // (`CalibrationResults::l3_reach`), written L3(k): with anchor C it isn't the L3 divided by k
                    let scale_frag = Self::format_scale(*scale);
                    let sharers = l3_sharers(thread_count);
                    if sharers == 1 { format!("L3{} [cal]", scale_frag) } else { format!("L3({}){} [cal]", sharers, scale_frag) }
                } else {
                    let vm_factor = if is_vm { 2 } else { 1 };
                    let scale_frag = Self::format_scale(*scale);
                    let total_div = l3_sharers(thread_count) * vm_factor;
                    if total_div == 1 { format!("L3{}", scale_frag) } else { format!("L3/{}{}", total_div, scale_frag) }
                }
            }
            // `[cal]` only when the calibrated edge, not CPUID's L3, is what it is a multiple of (`dram_base`)
            CacheTarget::Dram { scale } => {
                let calibrated = Self::dram_base(calibration.as_deref(), get_cache_info()).1;
                format!("DRAM{}{}", Self::format_scale(*scale), if calibrated { " [cal]" } else { "" })
            }
            CacheTarget::DRAMFull => "DRAM-Full".to_string(),
        }
    }

    /// Get the base level name (without scale)
    pub fn level_name(&self) -> &'static str {
        match self {
            CacheTarget::L1 { .. } => "L1",
            CacheTarget::L2 { .. } => "L2",
            CacheTarget::L3 { .. } => "L3",
            CacheTarget::Dram { .. } => "DRAM",
            CacheTarget::DRAMFull => "DRAM-Full",
        }
    }

    /// Parse from string like "L1", "L1/2", "L2*0.8", "L3/4", "DRAM", "DRAM*8", "DRAM/2", "DRAM-FULL". Both `/N` and `*N` operators are
    /// accepted on every tier; values may be decimal. No scale means the tier default; a scale that is there but invalid is `None`, never
    /// the default.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_uppercase();

        // DRAM-FULL must come before DRAM (longer prefix first). It's scaleless.
        if s == "DRAM-FULL" || s == "DRAMFULL" || s == "RAM-FULL" || s == "RAMFULL" {
            return Some(CacheTarget::DRAMFull);
        }

        if let Some(rest) = s.strip_prefix("L1") {
            Some(CacheTarget::L1 { scale: Self::scale_or(rest, 0.5)? })
        } else if let Some(rest) = s.strip_prefix("L2") {
            Some(CacheTarget::L2 { scale: Self::scale_or(rest, 0.5)? })
        } else if let Some(rest) = s.strip_prefix("L3") {
            Some(CacheTarget::L3 { scale: Self::scale_or(rest, 0.5)? })
        } else if let Some(rest) = s.strip_prefix("DRAM") {
            Some(CacheTarget::Dram { scale: Self::scale_or(rest, 4.0)? })
        } else if s == "RAM" {
            // Alias for DRAM
            Some(CacheTarget::DRAM_DEFAULT)
        } else {
            None
        }
    }

    /// The scale in `rest`, or `default` when there is none. `None` when a scale is there but invalid: a bad operator, not a number, or out
    /// of range.
    fn scale_or(rest: &str, default: f64) -> Option<f64> {
        if rest.trim().is_empty() { Some(default) } else { Self::parse_scale(rest) }
    }

    /// Parse a scale fragment like `/2`, `*8`, `*0.8`. Empty string returns None (so caller can apply the tier-specific default). Returns
    /// None for out-of-range values (must be in CACHE_SCALE_MIN..=CACHE_SCALE_MAX) or unparseable input.
    fn parse_scale(s: &str) -> Option<f64> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        let (op, rest) = match s.chars().next()? {
            '/' => ('/', &s[1..]),
            '*' => ('*', &s[1..]),
            _ => return None,
        };
        let n: f64 = rest.trim().parse().ok()?;
        if !n.is_finite() || n <= 0.0 {
            return None;
        }
        let scale = if op == '/' { 1.0 / n } else { n };
        if (CACHE_SCALE_MIN..=CACHE_SCALE_MAX).contains(&scale) { Some(scale) } else { None }
    }
}

/// Format a float for display, trimming trailing zeros (e.g., 2.0 → "2", 0.5 → "0.5").
fn trim_float(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("{}", v.round() as i64)
    } else {
        // Use up to 4 decimal places, then trim trailing zeros
        let s = format!("{:.4}", v);
        let s = s.trim_end_matches('0').trim_end_matches('.');
        s.to_string()
    }
}

#[derive(Debug, Clone)]
pub enum ChunkMode {
    /// Per-test heuristic chunk sizing.
    Auto,
    /// One chunk, the whole extent (TODO 76): the latency and bandwidth tests, which walk their extent as one working set. Resolved before
    /// the minimum, which those names don't have.
    Whole,
    /// Tier-aware sizing — same target syntax as `ExtentMode::Cache`.
    /// L3/N keeps writes warm through verify; DRAM*N forces eviction (refresh stress).
    Cache { target: CacheTarget },
    /// `(every core's L1d+L1i+L2, one L3) × fraction`. NOT tier-aware. Coarse parity with `ExtentMode::CacheTotal`.
    CacheTotal { fraction: f64 },
    /// Hard-coded byte size. Replaces former FixedSize (MB).
    Absolute { size_bytes: usize },
    /// A TM5 `Test Block Size` code 0-3 (TODO 76): the smaller of the `.cfg`'s Testing Window Size and the extent, divided by `divisor`
    /// (code + 1). Codes 1-3 floor to `granularity` (the `.cfg`'s Lock Memory Granularity); code 0 keeps the whole size to avoid turning
    /// one full-extent chunk into two overlapping chunks. TM5's mapped-window sizing: `function.asm:497-506`, `MainThread.asm:624-661`.
    Tm5Block { window: usize, divisor: u32, granularity: usize },
}

/// A TM5 block over `base` bytes: fractions floor to `granularity`, at least one granule (`MainThread.asm:627-661`).
/// Code 0 (divisor 1) keeps `base`: flooring it can almost double traversal under TMR's full-sized overlapping chunks.
pub fn tm5_block_size(base: usize, divisor: u32, granularity: usize) -> usize {
    if divisor <= 1 {
        return base;
    }
    let granularity = granularity.max(1);
    (base / divisor as usize / granularity).max(1) * granularity
}

/// What a test's chunk spec asks for and the chunk it runs (TODO 76).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkResolution {
    /// The spec's size before the extent bounds it; a TM5 block code at the `.cfg`'s own window.
    pub requested: usize,
    /// The chunk the test runs: at least the test's minimum, at most the extent, a multiple of 4 KiB.
    pub resolved: usize,
}

impl ChunkResolution {
    /// The thread's memory made the chunk smaller than the spec asks for.
    pub fn shrunk_by_memory(&self) -> bool {
        self.resolved < self.requested.next_multiple_of(crate::test_memory::GRANULE)
    }
}

/// Controls error checking frequency within tests using power-of-2 intervals.
/// Only `PER_CHUNK` is constructed today, so the one `check_mask` path (the sequential SIMD positional verify: SimpleTest's modes 10 and
/// 11, and SimpleNT) never runs. Every other kernel, the native ones among them, checks once a chunk whatever it says, so constructing
/// another interval needs them taught it first.
#[derive(Debug, Clone, Copy)]
pub struct ErrorCheckInterval {
    /// Power-of-2 shift for check interval (0 = every op, 9 = every 512 ops, etc.)
    /// Special value: u32::MAX = check only at chunk boundaries
    pub power_of_two_shift: u32,
}

impl ErrorCheckInterval {
    /// Check only at chunk boundaries (shift = MAX, effectively never within chunk)
    pub const PER_CHUNK: Self = Self { power_of_two_shift: u32::MAX };

    /// Get the mask for bitwise AND checking in hot loops
    /// Returns None for PER_CHUNK mode (no checking within chunk)
    #[inline]
    pub fn get_check_mask(&self) -> Option<u32> {
        if self.power_of_two_shift >= 31 {
            None // No checking within chunk
        } else {
            Some((1u32 << self.power_of_two_shift) - 1)
        }
    }
}

// Global system info that gets detected once at runtime
static SYSTEM_INFO: OnceLock<SystemInfo> = OnceLock::new();

// The run's calibration data — from tmr-cfg.json as the session starts, used by CacheTarget sizing. Each run's own (TODO 109).
static CALIBRATION_DATA: std::sync::Mutex<Option<std::sync::Arc<crate::calibration::CalibrationResults>>> = std::sync::Mutex::new(None);

// Active SMT threads per physical core (1 if cputype=cores or no HT, 2 if cputype=threads with HT), set by the session after topology +
// cputype are resolved; 0 until then, which reads as 1. Each run's own (TODO 109).
static ACTIVE_THREADS_PER_CORE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Set the run's calibration data (as the session starts, from tmr-cfg.json)
pub fn set_calibration_data(data: Option<crate::calibration::CalibrationResults>) {
    *CALIBRATION_DATA.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = data.map(std::sync::Arc::new);
}

/// The run's calibration data, if it has any
pub fn get_calibration_data() -> Option<std::sync::Arc<crate::calibration::CalibrationResults>> {
    CALIBRATION_DATA.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

/// Set the active SMT threads per core (by the session, after topology detection)
/// - 2 if hyperthreading enabled AND cputype=threads (both siblings active)
/// - 1 if cputype=cores (only one thread per physical core) or no SMT
pub fn set_active_threads_per_core(count: usize) {
    ACTIVE_THREADS_PER_CORE.store(count, std::sync::atomic::Ordering::Relaxed);
}

/// Get the active SMT threads per core (1 if not set)
pub fn get_active_threads_per_core() -> usize {
    ACTIVE_THREADS_PER_CORE.load(std::sync::atomic::Ordering::Relaxed).max(1)
}

// The most threads the run puts in one L3 group (`cpu_selection::Choice::threads_per_l3`), set by the session with the threads a core;
// 0 until then. Each run's own (TODO 109).
static ACTIVE_THREADS_PER_L3: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Set the most threads the run puts in one L3 group (by the session, after the selection)
pub fn set_active_threads_per_l3(count: usize) {
    ACTIVE_THREADS_PER_L3.store(count, std::sync::atomic::Ordering::Relaxed);
}

/// The threads an L3-sized extent is shared by, for a test on `thread_count` threads: the most the run puts in one L3 group, since
/// each group has its own L3 (a single thread, calibrated or by CPUID, reaches one group's), and no more than the test's threads.
/// Before a session sets it, every thread shares one L3.
pub fn l3_sharers(thread_count: usize) -> usize {
    let thread_count = thread_count.max(1);
    match ACTIVE_THREADS_PER_L3.load(std::sync::atomic::Ordering::Relaxed) {
        0 => thread_count,
        n => n.min(thread_count),
    }
}

/// The run's calibration and threads a core back to a new process's, for a session after another (`session::reset_run`, TODO 109)
pub(crate) fn reset_run_settings() {
    set_calibration_data(None);
    ACTIVE_THREADS_PER_CORE.store(0, std::sync::atomic::Ordering::Relaxed);
    ACTIVE_THREADS_PER_L3.store(0, std::sync::atomic::Ordering::Relaxed);
}

pub fn get_system_info() -> &'static SystemInfo {
    SYSTEM_INFO.get_or_init(|| {
        let system_info = SystemInfo::detect();
        system_info.print_system_info();
        system_info
    })
}

pub fn get_cache_info() -> &'static CacheInfo {
    get_system_info().get_cache_info()
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub enum TestAction {
    Read,
    Write,
    ReadWrite,
    WriteVerify,
    Copy,
    Verify,
    WriteWaitVerify,
    CacheBusting,
    RandomAccess,
    StuckBitTest,
    Latency,
    Wait,
}

#[repr(C)]
#[derive(Debug, Clone)]
pub struct TestStats {
    pub name: &'static str,
    pub action: TestAction,
    pub bytes_processed: usize,
    /// The test's own time: its clock restarts after setup it leaves out, such as a Bench-Verify's fill (TODO 90). `None` when it didn't
    /// run.
    pub timed: Option<std::time::Duration>,
    pub thread_id: usize,
    pub error_count: u64,
    pub total_operations: u64,       // Total operation count (lightweight tracking)
    pub cycles_completed: u32,       // Actual cycles completed
    pub cycles_planned: Option<u32>, // Planned cycles (None = unlimited)
    pub stopped_by_time_limit: bool, // True if stopped due to time, false if stopped due to cycle limit
    /// Bad words the seal check before a chunk found (TODO 74): data the previous step left sealed went bad, so they aren't this test's
    /// errors. TM5 numbers them 0.
    pub seal_errors: u64,
    /// Checks that found a difference (TODO 27's first tier): each failed accumulator, the seal's included. `error_count` counts the bad
    /// words their rescans found instead.
    pub alarms: u64,
    /// Failed checks whose rescan found every word right (`alarms` minus the localised ones, when rescanning): each still counts one error.
    pub not_reproduced: u64,
    /// The work around the test sequence, by operation (TODO 90): the seal's fills and checks, a fill, a chain build. Left out of `timed`
    /// and `bytes_processed`.
    pub ops: crate::ops::OpTally,
}

impl TestStats {
    /// A test that didn't run: no memory, or a SIMD width the CPU lacks.
    pub fn not_run(name: &'static str, action: TestAction, thread_id: usize, cycles_planned: Option<u32>) -> Self {
        TestStats {
            name,
            action,
            bytes_processed: 0,
            timed: None,
            thread_id,
            error_count: 0,
            total_operations: 0,
            cycles_completed: 0,
            cycles_planned,
            stopped_by_time_limit: false,
            seal_errors: 0,
            alarms: 0,
            not_reproduced: 0,
            ops: Default::default(),
        }
    }
}

/// Optional progress reporting structure for tests
/// Allows tests to report progress back to the coordinator at checkpoints
///
/// One per worker, owned by the thread pool and read by the progress ticker. Each worker's slot is on its own cache line so workers
/// publishing never contend with one another.
#[derive(Debug)]
#[repr(align(64))]
pub struct TestProgress {
    pub cycles_completed: std::sync::atomic::AtomicU32,
    pub bytes_processed: std::sync::atomic::AtomicU64,
    /// The test's errors so far and the seal's, the checks before its chunks
    pub errors_found: std::sync::atomic::AtomicU64,
    /// The seal's part of `errors_found` (TODO 109)
    pub seal_errors_found: std::sync::atomic::AtomicU64,
    /// The test's own ms so far, the seal's work and setup inside it left out, or a seal stage's since it began; 0 = nothing published yet
    pub last_update_ms: std::sync::atomic::AtomicU64,
    /// What the worker is doing (`Stage as u8`), for the ticker (TODO 74). Set between chunks.
    pub stage: std::sync::atomic::AtomicU8,
    /// What's left of Mem-Refresh's wait, in ms, while it waits (`Stage::Waiting`, TODO 112); 0 otherwise
    pub wait_left_ms: std::sync::atomic::AtomicU64,
    /// That wait's length, in ms (`wait_ms`), while it waits
    pub wait_ms: std::sync::atomic::AtomicU64,
    /// The test's speed over the last seconds of its own time (TODO 109), bytes/s as `f64` bits, the window's chart's line; 0 when the
    /// worker publishes none (a seal stage's figures), where the speed since the start stands in
    pub recent_bytes_per_sec: std::sync::atomic::AtomicU64,
    /// The worker's pass wraps each chunk in the seal, in a step planned for more than one (TODO 109): the chart draws it apart
    pub sealed_pass: std::sync::atomic::AtomicBool,
    /// The test's last publishes, which `recent_bytes_per_sec` is taken from: its worker's alone, at a publish
    pub(crate) recent: crate::test_scaffolding::Recent,
}

/// What a worker is doing, as the progress ticker names it (TODO 74).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Stage {
    /// The test itself; the ticker shows no stage.
    Testing = 0,
    SealingMemory = 1,
    CheckingSeal = 2,
    Resealing = 3,
    FinalSealCheck = 4,
    FillingMemory = 5,
    BuildingPointerChain = 6,
    /// Mem-Refresh's three phases a pass (TODO 112): its write, its wait (with the time left, `TestProgress::wait_left_ms`), its check
    Writing = 7,
    Waiting = 8,
    Verifying = 9,
}

impl Stage {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Stage::SealingMemory,
            2 => Stage::CheckingSeal,
            3 => Stage::Resealing,
            4 => Stage::FinalSealCheck,
            5 => Stage::FillingMemory,
            6 => Stage::BuildingPointerChain,
            7 => Stage::Writing,
            8 => Stage::Waiting,
            9 => Stage::Verifying,
            _ => Stage::Testing,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Stage::Testing => "",
            Stage::SealingMemory => "Sealing memory",
            Stage::CheckingSeal => "Checking seal",
            Stage::Resealing => "Resealing",
            Stage::FinalSealCheck => "Final seal check",
            Stage::FillingMemory => "Filling memory",
            Stage::BuildingPointerChain => "Building pointer chain",
            Stage::Writing => "Writing",
            Stage::Waiting => "Waiting",
            Stage::Verifying => "Verifying",
        }
    }
}

impl Default for TestProgress {
    fn default() -> Self {
        Self::new()
    }
}

impl TestProgress {
    pub fn new() -> Self {
        use std::sync::atomic::{AtomicU32, AtomicU64};

        Self {
            cycles_completed: AtomicU32::new(0),
            bytes_processed: AtomicU64::new(0),
            errors_found: AtomicU64::new(0),
            seal_errors_found: AtomicU64::new(0),
            last_update_ms: AtomicU64::new(0),
            stage: std::sync::atomic::AtomicU8::new(Stage::Testing as u8),
            wait_left_ms: AtomicU64::new(0),
            wait_ms: AtomicU64::new(0),
            recent_bytes_per_sec: AtomicU64::new(0),
            sealed_pass: std::sync::atomic::AtomicBool::new(false),
            recent: crate::test_scaffolding::Recent::new(0),
        }
    }

    /// Name what the worker is doing now. A relaxed store, between chunks.
    pub fn set_stage(&self, stage: Stage) {
        self.stage.store(stage as u8, std::sync::atomic::Ordering::Relaxed);
    }

    /// Zero the slot for the next test. Only safe while its worker is idle between tests.
    pub fn reset(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        self.cycles_completed.store(0, Relaxed);
        self.bytes_processed.store(0, Relaxed);
        self.errors_found.store(0, Relaxed);
        self.seal_errors_found.store(0, Relaxed);
        self.wait_left_ms.store(0, Relaxed);
        self.wait_ms.store(0, Relaxed);
        self.last_update_ms.store(0, Relaxed);
        self.stage.store(Stage::Testing as u8, Relaxed);
        self.recent_bytes_per_sec.store(0, Relaxed);
        self.sealed_pass.store(false, Relaxed);
        self.recent.reset(0);
    }
}

// Test execution timing configuration
#[derive(Debug, Clone)]
pub struct TestTiming {
    pub cycles: Option<u32>,            // Number of times to repeat the test (None = unlimited)
    pub duration_secs: Option<u32>,     // Maximum time to run test (None = unlimited)
    pub min_duration_secs: Option<u32>, // Minimum time even if cycles complete
}

impl Default for TestTiming {
    fn default() -> Self {
        Self { cycles: Some(1), duration_secs: None, min_duration_secs: None }
    }
}

impl TestTiming {
    pub fn cycles_only(cycles: u32) -> Self {
        Self { cycles: Some(cycles), duration_secs: None, min_duration_secs: None }
    }

    pub fn duration_only(duration_secs: u32) -> Self {
        Self { cycles: None, duration_secs: Some(duration_secs), min_duration_secs: None }
    }

    pub fn hybrid(cycles: u32, max_duration_secs: u32) -> Self {
        Self { cycles: Some(cycles), duration_secs: Some(max_duration_secs), min_duration_secs: None }
    }

    pub fn should_continue(&self, current_cycle: u32, elapsed_secs: u32) -> bool {
        // Check minimum duration first
        if let Some(min_secs) = self.min_duration_secs
            && elapsed_secs < min_secs
        {
            return true;
        }

        // Check maximum duration
        if let Some(max_secs) = self.duration_secs
            && elapsed_secs >= max_secs
        {
            return false;
        }

        // Check cycle limit
        if let Some(max_cycles) = self.cycles
            && current_cycle >= max_cycles
        {
            return false;
        }

        // If no limits set, run forever (or until externally stopped)
        true
    }
}

// Three-stage memory configuration with corrected extent logic
#[derive(Debug, Clone)]
pub struct TestMemoryConfig {
    /// A sweep request that cannot fit in its actual allocation is left unmeasured. Symbolic tiers use the sweep's full interval.
    pub(crate) sweep_range: Option<(usize, usize)>,
    pub(crate) indexed_start: Option<std::sync::Arc<crate::bandwidth_tests::indexed::Start>>,
    pub extent_mode: ExtentMode,
    pub chunk_mode: ChunkMode,
    pub timing: TestTiming,
    pub pattern_mode: Option<u32>,   // TM5 pattern mode
    pub pattern_param0: Option<u64>, // TM5 pattern parameter 0
    pub pattern_param1: Option<u64>, // TM5 pattern parameter 1
    pub memory_type: Option<MemoryType>,
    pub error_check_interval: ErrorCheckInterval, // Controls error checking frequency
    pub tsc_frequency_ghz: f64,                   // TSC frequency detected at startup (for latency tests)
    pub thread_count: usize,                      // Total thread count for cache-aware extent calculations
    /// v2: Correctly interpreted TM5 parameter context (stride, subblocks, page stride). None for v1 tests or TMR-native configs that don't
    /// originate from TM5.
    pub parameter_context: Option<crate::config::TestParameterContext>,
    /// Cache line size in bytes (from CacheInfo, typically 64). Used by TM5-faithful pattern modes for cache-line-boundary complement
    /// toggle and page evolution.
    pub cache_line_bytes: usize,
    /// Number of verify passes per cycle (TM5 write-then-multi-read).
    /// TM5 typically uses dLoopCounter=5. Default 1 = single verify per cycle.
    pub verify_reps: u32,
    /// Number of test operation repetitions per cycle (e.g., MirrorMove mirror round-trips). Default 1 = single test op per cycle.
    pub test_reps: u32,
    /// Number of write+verify cycles per chunk. TM5 SimpleTest uses ST_WriteReadCycles=4: each chunk gets (1 write + 5 reads) × 4 = tight
    /// repeated access stress.
    /// Default 1 for non-TM5 tests. Set to 4 for TM5-faithful SimpleTest behavior.
    pub write_read_cycles: u32,
    /// Skip the init phase (dependent mode). When true, the harness assumes a prior test in the plan already wrote the expected patterns.
    /// The init_fn closure is still provided (for pattern knowledge / error repair) but not called at startup.
    /// Plan validation ensures the required pattern gen test appeared earlier.
    pub skip_init: bool,
    /// Flush each chunk out of the cache hierarchy (CLFLUSHOPT + MFENCE) between the write and verify phases, so the verify **round-trips
    /// through DRAM** instead of reading the still-hot copy the test just wrote (TODO #59).
    ///
    /// This is the user-mode replacement for UC/WC driver memory: without it, a flipped DRAM bit can be masked by a valid cached line, and
    /// whether a verify reaches DRAM at all is an accident of chunk-size-vs-cache rather than a guarantee. Costs real bandwidth (the reads
    /// become cold), which is the point — enable it on tests whose job is to prove what actually landed in DRAM.
    ///
    /// Default `false`: existing tests keep their current behaviour and timings.
    pub flush_before_verify: bool,

    /// Registration/display name for **logging only** — never for lookups.
    ///
    /// Test fns bake in their own hardcoded `$test_name` (e.g. `"Mem-StuckBit128"`), which is the key used for extent/chunk sizing and
    /// metadata lookups and must not change. But several registrations share one fn: `Mem-StuckBit-Flush128` and the auto-dispatch `_A`
    /// variants both run `stuck_bit_test_128_impl`. Logging the baked-in name therefore mislabels those runs (`Mem-StuckBit-Flush128` was
    /// logging as `Mem-StuckBit128`).
    ///
    /// When set, `TestRunner::new` logs this instead. `None` falls back to the baked-in name, so tests constructed outside the registry are
    /// unaffected.
    pub display_name: Option<String>,
    /// The seal as this step runs it (TODO 74), set per step by the runner.
    pub seal: crate::seal::SealStep,
    /// The native program a SimpleTest, Mem-Sequence or the page exchange runs (pattern spec v2, `crate::pattern`). `None` with no
    /// `pattern_mode` is the test's default program; a `pattern_mode` runs that TMR mode (spec 1).
    pub program: Option<crate::pattern::Program>,
    /// Mem-Sequence's passes (`crate::sequence`); `None` is its default, `W 5R`. Boxed: the registry builds a config per test by value, and
    /// 132 bytes more each made the release build 3x slower
    pub sequence: Option<Box<crate::sequence::Sequence>>,
    /// Where this step runs in the suite (run seed, suite cycle, step), for the native patterns' keys; set per dispatch by the runner, all
    /// zero outside a run and for the Bench pairs.
    pub epoch: crate::pattern::StepEpoch,
    /// The page exchange's step, which its workers share (TODO 28, `exchange::Step`): set per dispatch by the worker pool for the
    /// page exchange's tests, `None` for every other test and outside a run.
    pub exchange: Option<std::sync::Arc<crate::exchange::Step>>,
    /// The coherence storm's step, its shared lines (TODO 28, `storm::Step`): set per dispatch by the worker pool for
    /// Mem-CoherenceStorm, `None` for every other test and outside a run.
    pub storm: Option<std::sync::Arc<crate::storm::Step>>,
    /// The loaded latency tests' step (TODO 117, `loaded::Step`): the roles, the phase word and pace and the loaders' counts, set per
    /// dispatch by the worker pool for Lat-Loaded-DRAM and Lat-Turnaround-DRAM, `None` for every other test and outside a run.
    pub loaded: Option<std::sync::Arc<crate::loaded::Step>>,
    /// A latency read test's settings, which threads measure it (TODO 119, `measure::Settings`): `None` for every test that doesn't take
    /// them, which `latency-threads=` and its kind leave alone
    pub latency: Option<crate::measure::Settings>,
    /// What it measures, which decides who measures under its settings (`measure::Tier`): its registration's, never its extent's
    pub latency_tier: Option<crate::measure::Tier>,
    /// Its plan, which threads measure and over what, built once at the run's start when the settings ask for fewer than all
    /// (`measure::plan`); `None` otherwise, every thread measuring as ever
    pub measure: Option<std::sync::Arc<crate::measure::Plan>>,
}

impl TestMemoryConfig {
    pub fn new(extent_mode: ExtentMode, chunk_mode: ChunkMode) -> Self {
        Self {
            sweep_range: None,
            indexed_start: None,
            extent_mode,
            chunk_mode,
            timing: TestTiming::default(),
            pattern_mode: None,
            pattern_param0: None,
            pattern_param1: None,
            memory_type: None,
            error_check_interval: ErrorCheckInterval::PER_CHUNK, // Default: check at chunk boundaries
            tsc_frequency_ghz: 0.0,                              // MUST be set from detected CacheInfo before running latency tests
            thread_count: 1,                                     // Default to 1, should be set by runner for accurate cache calculations
            parameter_context: None,                             // v2: set by config loader for TM5-derived configs
            cache_line_bytes: 64,                                // Default 64, set from CacheInfo at startup
            verify_reps: 1,                                      // Default 1, set from TM5 config or CLI
            test_reps: 1,                                        // Default 1, set from TM5 config or CLI
            write_read_cycles: 1,                                // Default 1, TM5 SimpleTest uses 4
            skip_init: false,                                    // Default: always run init (independent mode)
            flush_before_verify: false,                          // Default: keep existing (cache-resident) verify behaviour
            display_name: None,                                  // Logging only; falls back to the test fn's baked-in name
            seal: crate::seal::SealStep::default(),              // Unsealed; the runner sets it per step
            program: None,                                       // The default program, or the pattern_mode if one is set
            sequence: None,                                      // Mem-Sequence's passes; its default when unset
            epoch: crate::pattern::StepEpoch::default(),         // Set per dispatch by the runner
            exchange: None,                                      // Set per dispatch by the worker pool, for the page exchange
            storm: None,                                         // Set per dispatch by the worker pool, for the coherence storm
            loaded: None,                                        // Set per dispatch by the worker pool, for the loaded latency tests
            latency: None,                                       // The latency read tests' own (`with_latency`)
            latency_tier: None,                                  // With them
            measure: None,                                       // Set at the run's start, for a latency step fewer threads measure
        }
    }

    /// Builder: a latency test's settings, which threads measure it, and the tier it measures, which decides who (TODO 119)
    pub fn with_latency(mut self, settings: crate::measure::Settings, tier: crate::measure::Tier) -> Self {
        self.latency = Some(settings);
        self.latency_tier = Some(tier);
        self
    }

    /// This config as `thread` runs it (TODO 119, `measure::Plan`): with its own block when its plan gives one, as it is otherwise; `None`
    /// when the thread sits the step out. The workers run it, and the step's line describes it.
    pub fn as_planned(&self, thread: usize) -> Option<std::borrow::Cow<'_, TestMemoryConfig>> {
        use crate::measure::Role;
        match self.measure.as_ref().map(|plan| plan.role(thread)) {
            Some(Role::SitsOut) => None,
            Some(Role::Measures { extent: Some(size_bytes) }) => {
                Some(std::borrow::Cow::Owned(TestMemoryConfig { extent_mode: ExtentMode::Absolute { size_bytes }, ..self.clone() }))
            }
            Some(Role::Measures { extent: None }) | None => Some(std::borrow::Cow::Borrowed(self)),
        }
    }

    /// The configuration used for the step report and the result file. A planned latency step reports the smallest measuring
    /// worker's working set and allocation, including when another worker with a smaller allocation sat out.
    pub(crate) fn report_layout(&self) -> (std::borrow::Cow<'_, Self>, Option<usize>) {
        if let Some(plan) = self.measure.as_ref()
            && let Some(thread) = plan.smallest_measurer()
            && let Some(config) = self.as_planned(thread)
        {
            return (config, plan.allocated.get(thread).copied());
        }
        (std::borrow::Cow::Borrowed(self), None)
    }

    /// Builder: Mem-Sequence's passes.
    pub fn with_sequence(mut self, sequence: crate::sequence::Sequence) -> Self {
        self.sequence = Some(Box::new(sequence));
        self
    }

    /// Mem-Sequence's passes: its own, or the default.
    pub fn sequence(&self) -> crate::sequence::Sequence {
        self.sequence.as_deref().copied().unwrap_or_default()
    }

    /// Builder: the native program this SimpleTest runs.
    pub fn with_program(mut self, program: crate::pattern::Program) -> Self {
        self.program = Some(program);
        self
    }

    /// The native program a SimpleTest with this config runs, or `None` when a `pattern_mode` selects a TMR mode instead.
    pub fn native_program(&self) -> Option<crate::pattern::Program> {
        match (self.program, self.pattern_mode) {
            (Some(program), _) => Some(program),
            (None, None) => Some(crate::pattern::Program::default_simple()),
            (None, Some(_)) => None,
        }
    }

    /// Builder: force the verify phase to read DRAM by flushing each chunk out of cache first (CLFLUSHOPT + MFENCE between write and
    /// verify). See `flush_before_verify`.
    pub fn with_flush_before_verify(mut self, flush: bool) -> Self {
        self.flush_before_verify = flush;
        self
    }

    /// Builder: set the name used in per-thread log lines. Logging only — sizing and metadata lookups still key off the test fn's baked-in
    /// name. See `display_name`.
    pub fn with_display_name(mut self, name: impl Into<String>) -> Self {
        self.display_name = Some(name.into());
        self
    }

    pub fn with_memory_type(mut self, memory_type: Option<MemoryType>) -> Self {
        self.memory_type = memory_type;
        self
    }

    pub fn with_timing(mut self, timing: TestTiming) -> Self {
        self.timing = timing;
        self
    }

    pub fn with_tsc(mut self, tsc_frequency_ghz: f64) -> Self {
        self.tsc_frequency_ghz = tsc_frequency_ghz;
        self
    }

    pub fn with_pattern_config(mut self, mode: Option<u32>, param0: Option<u64>, param1: Option<u64>) -> Self {
        self.pattern_mode = mode;
        self.pattern_param0 = param0;
        self.pattern_param1 = param1;
        self
    }

    pub fn with_parameter_context(mut self, ctx: crate::config::TestParameterContext) -> Self {
        self.parameter_context = Some(ctx);
        self
    }

    /// Builder: rounds per chunk per cycle (`write_read_cycles`).
    pub fn with_write_read_cycles(mut self, rounds: u32) -> Self {
        self.write_read_cycles = rounds;
        self
    }

    pub fn with_skip_init(mut self, skip: bool) -> Self {
        self.skip_init = skip;
        self
    }

    // Calculate extent size with corrected logic
    pub fn calculate_extent_size(&self, test_name: &str, allocated_size: usize) -> usize {
        let size = match &self.extent_mode {
            ExtentMode::FullAllocation => allocated_size,
            ExtentMode::Absolute { size_bytes } => (*size_bytes).min(allocated_size),
            ExtentMode::CacheTotal { fraction } => {
                let cache_info = get_cache_info();
                let cache_based_size = (cache_info.total_cache as f64 * fraction) as usize;
                cache_based_size.min(allocated_size)
            }
            ExtentMode::Cache { target } => {
                // Calculate extent size based on cache target using actual thread count
                let cache_info = get_cache_info();
                let calculated = target.size_bytes(cache_info, self.thread_count);
                // DRAMFull returns usize::MAX as sentinel to indicate "use full allocation"
                if calculated == usize::MAX { allocated_size } else { calculated.min(allocated_size) }
            }
        };

        // Round down to 64-byte boundary so SIMD operations (especially NT stores) don't fault. This is the single source of alignment for
        // all extent modes — calibrated values are raw measurements and topology divisions can produce non-aligned results, both expected.
        let aligned = (size / 64) * 64;
        if aligned != size {
            log::debug!(
                "{}: extent size {} bytes not 64-byte aligned ({:?}) — rounded down to {} bytes",
                test_name,
                size,
                self.extent_mode,
                aligned
            );
        }

        aligned
    }

    /// The chunk for a test whose extent is `extent_size` bytes, resolved once per test (TODO 76): the configured size, at least the test's
    /// minimum, at most the extent, rounded up to `test_memory::GRANULE`. Any such multiple works: no kernel needs a power of two (TODO
    /// 76's audit). A chunk bigger than the extent is the extent, as TM5 clamps its block to its memory.
    pub fn calculate_chunk_size(&self, test_name: &str, extent_size: usize) -> usize {
        self.resolve_chunk(test_name, extent_size).resolved
    }

    /// `calculate_chunk_size`, with the size the spec asks for, so the plan can say when the thread's memory shrank it.
    pub fn resolve_chunk(&self, test_name: &str, extent_size: usize) -> ChunkResolution {
        if let ChunkMode::Whole = self.chunk_mode {
            let whole = extent_size.next_multiple_of(crate::test_memory::GRANULE).max(crate::test_memory::GRANULE);
            return ChunkResolution { requested: whole, resolved: whole };
        }
        let cache_info = get_cache_info();

        let requested = match &self.chunk_mode {
            ChunkMode::Tm5Block { window, divisor, granularity } => tm5_block_size(*window, *divisor, *granularity),
            _ => 0,
        };
        let raw_chunk_size = match &self.chunk_mode {
            ChunkMode::Whole => extent_size,
            ChunkMode::Absolute { size_bytes } => *size_bytes,
            ChunkMode::Tm5Block { window, divisor, granularity } => tm5_block_size((*window).min(extent_size), *divisor, *granularity),
            ChunkMode::CacheTotal { fraction } => (cache_info.total_cache as f64 * fraction) as usize,
            ChunkMode::Auto => self.calculate_optimal_block_for_test(test_name, extent_size, cache_info),
            ChunkMode::Cache { target } => {
                // Reuse the calibration-aware sizing path. DRAMFull returns usize::MAX as a sentinel meaning "use the whole extent".
                let calculated = target.size_bytes(cache_info, self.thread_count);
                if calculated == usize::MAX { extent_size } else { calculated }
            }
        };

        // Calculate minimum chunk size considering SIMD operations and variant requirements Extract the relevant variant count from
        // parameter_context (stride_patterns, rng_sequences, subdivisions, copy_directions)
        let variant_count = self
            .parameter_context
            .as_ref()
            .map(|ctx| ctx.stride_patterns.or(ctx.rng_sequences).or(ctx.subdivisions).or(ctx.copy_directions).unwrap_or(1))
            .unwrap_or(1);
        let minimum_chunk_size = self.calculate_minimum_chunk_size(test_name, variant_count);
        let granule = crate::test_memory::GRANULE;

        // The minimum first, then the extent, which wins: a chunk never exceeds the extent.
        let sized = raw_chunk_size.max(minimum_chunk_size).min(extent_size);
        let final_chunk_size = sized.next_multiple_of(granule).max(granule);

        // Log corrections for user awareness
        if final_chunk_size != raw_chunk_size {
            let raw_mb = raw_chunk_size as f64 / MB as f64;
            let final_mb = final_chunk_size as f64 / MB as f64;

            if final_chunk_size > raw_chunk_size {
                log::debug!(
                    "🔧 Chunk size corrected for {}: {:.2}MB → {:.2}MB (minimum for {} variants, then a multiple of 4 KiB)",
                    test_name,
                    raw_mb,
                    final_mb,
                    variant_count
                );
            } else {
                log::debug!("🔧 Chunk size capped for {}: {:.2}MB → {:.2}MB (limited by extent size)", test_name, raw_mb, final_mb);
            }
        }

        ChunkResolution { requested: requested.max(raw_chunk_size), resolved: final_chunk_size }
    }

    fn calculate_minimum_chunk_size(&self, test_name: &str, variant_count: u32) -> usize {
        // SIMD operation size requirements - explicit for each test to catch missing implementations
        let simd_requirement = match test_name {
            "Mem-StuckBit128" | "Mem-StuckBit-Flush128" => 16, // 128-bit SIMD operations
            "Mem-StuckBit256" | "Mem-StuckBit-Flush256" => 32, // 256-bit SIMD operations
            "Mem-StuckBit512" | "Mem-StuckBit-Flush512" => 64, // 512-bit SIMD operations
            "Mem-SimpleNT-128" => 16,                          // 128-bit NT SIMD
            "Mem-SimpleNT-256" => 32,                          // 256-bit NT SIMD
            "Mem-SimpleNT-512" => 64,                          // 512-bit NT SIMD
            "Mem-SimpleNT-Auto" => 64,                         // Auto-dispatched NT SIMD
            "Mem-Refresh128" | "Mem-Refresh-Flush128" => 16,   // 128-bit SIMD operations
            "Mem-Refresh256" | "Mem-Refresh-Flush256" => 32,   // 256-bit SIMD operations
            "Mem-Refresh512" | "Mem-Refresh-Flush512" => 64,   // 512-bit SIMD operations
            "Mem-CacheBust" => 64,                             // Cache line operations
            "Mem-Random" => 8,                                 // Basic u64 operations
            "Mem-Stride" => 8,                                 // Basic u64 operations
            "Mem-BlockMove" => 64,                             // Block operations
            "Mem-MovingInv" => 32,                             // u64, which the AVX2 baseline vectorises
            "Mem-ModuloX" => 64,                               // Whole lines
            "Mem-Sequence" => 64,                              // Native lines at 256 or 512 bits
            "Mem-TileTransform" => 1024,                       // AMX tiles, 1 KiB each; a chunk's ends may cut a group (TODO 102)
            "Mem-PageExchange" | "Mem-PageExchange-Invert" | "Mem-PageExchange-Rewrite" => 4096, // Their tiles: whole pages (TODO 28)
            "Mem-CoherenceStorm" => 4096,                      // Its extent, which it leaves alone: one granule (TODO 28)
            // v2 tests
            "Mem-SimpleV2-128" => 16,  // u64x2 (128-bit)
            "Mem-SimpleV2-256" => 32,  // u64x4 (256-bit)
            "Mem-SimpleV2-512" => 64,  // u64x8 (512-bit)
            "Mem-SimpleV2-Auto" => 64, // Auto-dispatched, assume AVX-512 possible
            "Mem-MirrorV2-128" => 16,  // u64x2 (128-bit)
            "Mem-MirrorV2-256" => 32,  // u64x4 (256-bit)
            "Mem-MirrorV2-512" => 64,  // u64x8 (512-bit)
            "Mem-MirrorV2-Auto" => 64, // Auto-dispatched, assume AVX-512 possible
            // Bench-Init and Bench-Verify tests (all scalar u64)
            "Bench-Init-TM5-0"
            | "Bench-Init-TM5-1"
            | "Bench-Init-TM5-2"
            | "Bench-Init-TMR-10"
            | "Bench-Init-TMR-11"
            | "Bench-Init-TMR-13"
            | "Bench-Init-TMR-20"
            | "Bench-Init-TMR-30"
            | "Bench-Verify-TM5-0"
            | "Bench-Verify-TM5-1"
            | "Bench-Verify-TM5-2"
            | "Bench-Verify-TMR-10"
            | "Bench-Verify-TMR-11"
            | "Bench-Verify-TMR-13"
            | "Bench-Verify-TMR-20"
            | "Bench-Verify-TMR-30" => 8,
            // The seal kernels take 64 B-aligned ranges at every width (TODO 74)
            s if s.starts_with("Bench-Init-Seal-") || s.starts_with("Bench-Verify-Seal-") => 64,
            // The native Bench pairs run the native SimpleTest at the run's width (pattern spec v2)
            s if native_bench_tests().iter().any(|(init, verify, _, _)| s == *init || s == *verify) => 64,
            "Seal-Check" => 64,
            // Sequential bandwidth tests (all SIMD variants: 128/256/512/Auto)
            s if s.starts_with("Spd-") => 64,
            // Latency tests: one chunk, the extent, under the `whole` chunk mode they register with; the minimum only matters for a config
            // that gives them another one
            "ReadLatency" | "WriteLatency" | "CopyLatency" => 16,
            s if s.starts_with("Lat-") => 448,
            _ => panic!("Unknown test '{}' - add explicit SIMD requirement to calculate_minimum_chunk_size()", test_name),
        };

        // Variant division requirement: each variant needs at least simd_requirement bytes
        let variant_requirement = simd_requirement * variant_count.max(1) as usize;

        // Performance minimum: 64KB for reasonable cache behavior
        let performance_minimum = 64 * 1024; // 64KB

        // A multiple of the granule, like the chunk itself
        variant_requirement.max(performance_minimum).next_multiple_of(crate::test_memory::GRANULE)
    }

    fn calculate_optimal_block_for_test(&self, test_name: &str, extent_size: usize, cache_info: &CacheInfo) -> usize {
        match test_name {
            // SIMD tests need specific alignments
            "MirrorMove128" => {
                align_to_boundary(MB_16, 128 / 8) // 128-bit alignment
            }
            "MirrorMove256" => {
                align_to_boundary(MB_32, 256 / 8) // 256-bit alignment  
            }
            "MirrorMove512" => {
                align_to_boundary(MB_64, 512 / 8) // 512-bit alignment
            }

            // Full memory tests should use large blocks for efficiency
            "StuckBitTest" | "FullMemoryPattern" => align_to_boundary(extent_size / 16, cache_info.cache_line_size).max(MB),

            // Cache tests use cache-line aligned blocks
            "CacheBusting" => align_to_boundary(MB, cache_info.cache_line_size),

            // Small blocks for refresh testing
            "RefreshStable" => align_to_boundary(512 * KB, cache_info.cache_line_size),

            _ => align_to_boundary(8 * MB, cache_info.cache_line_size),
        }
    }
}

fn align_to_boundary(size: usize, alignment: usize) -> usize {
    size.div_ceil(alignment) * alignment
}

/// Flush a byte range out of the cache hierarchy so subsequent reads round-trip through DRAM. Issues CLFLUSHOPT over each cache line, then
/// a trailing MFENCE to drain all outstanding flushes before any later load can issue.
///
/// This is the user-mode equivalent of UC memory: it defeats cache masking (where a verify-load hits the still-hot L1/L2/L3 copy and
/// silently misses a DRAM bit error). Use it between a write phase and a verify phase whenever the verify must observe what actually landed
/// in DRAM — refresh/bit-fade tests, or any cache-resident working set. See `doc/cache_management.md`.
///
/// CLFLUSHOPT is emitted unconditionally: the CPUID check (`cpu_check`, which tmr.exe runs before anything else and `session::run` before
/// it starts) guarantees the feature, so there is no `_mm_clflush` fallback. The function carries `#[target_feature(enable = "clflushopt")]` (gated by the unstable
/// `clflushopt_target_feature`, landed in nightly via rustc PR #157098).
///
/// This flush-only loop uses the `_mm_clflushopt` intrinsic (stdarch PR #2141, now synced into nightly behind `simd_x86_clflushopt`,
/// tracking #157096), NOT inline `asm!`. The intrinsic lowers to a real LLVM `clflushopt` op, so LLVM can unroll and schedule the loop
/// freely; the asm form is an opaque `#APP` block LLVM cannot see through. The shipped binary unrolls it 8x plus a remainder loop (checked
/// 2026-10-03 in `tmr.exe`; the `--lib` asm is pre-LTO and shows a plain loop). The asm idiom is reserved for a *mixed*
/// flush + NT-store hot loop, where NT stores are themselves asm in stdarch (`doc/nt_stores.md`) and one consistent `#APP` boundary avoids
/// intrinsic→asm→intrinsic `#APP`/`#NO_APP` churn — we have no such loop today.
/// We do NOT use the SSE2 `_mm_clflush` — it emits the slow, globally-serialized CLFLUSH (~15× slower; see `../clflush-test`).
///
/// Not manually unrolled: clflushopt is throughput-bound on its own issue rate, so hand-unroll buys nothing (and is slightly worse at small
/// ranges — benchmarked in `../clflush-test`); LLVM unrolls the intrinsic loop as it sees fit. `cache_line_bytes` comes from the detected
/// `CacheInfo`
/// (e.g. `config.cache_line_bytes`) — do not hardcode 64.
///
/// # Safety
/// `base..base+len_bytes` must be a valid, mapped range for the duration of the call. `base` must be aligned to `cache_line_bytes`: lines
/// are counted from `base`, so an unaligned `base` leaves the last line its range touches cached (TODO 79 B3). Chunk starts satisfy this.
/// Checked by `debug_assert!` only, to keep the release loop free of it.
#[inline]
#[target_feature(enable = "clflushopt")]
pub unsafe fn flush_range_to_dram(base: *const u8, len_bytes: usize, cache_line_bytes: usize) {
    let line = cache_line_bytes.max(1);
    debug_assert!((base as usize).is_multiple_of(line), "flush_range_to_dram: base {base:p} not aligned to {line} B");
    let line_count = len_bytes.div_ceil(line);
    for i in 0..line_count {
        // SAFETY: `i * line` is below `len_bytes`, inside the range the caller vouches for
        let addr = unsafe { base.add(i * line) };
        // SAFETY: this fn's target feature (the startup gate checks it), on the caller's line
        unsafe {
            std::arch::x86_64::_mm_clflushopt(addr);
        }
    }
    // Mandatory: CLFLUSHOPT is weakly ordered. Without this fence a verify-load could issue while flushes are still draining and read stale
    // cached data.
    // SAFETY: MFENCE has no preconditions (SSE2, which every x86-64 CPU has)
    unsafe {
        std::arch::x86_64::_mm_mfence();
    }
}

/// Under `errors=halt`, ends a loop-owning test where it is once it has found errors (its own, or the seal check's before its chunk),
/// before it writes over them: the bad words stay in memory (TODO 27). `$ops` is the test's operation count so far. Expands to an early
/// return.
macro_rules! halt_here {
    ($runner:expr, $cycle_errors:expr, $ops:expr) => {
        if $runner.should_halt($cycle_errors) {
            let total_operations = $ops;
            return $runner.finish_aborted($cycle_errors, total_operations);
        }
    };
}

/// One contiguous piece of the extent a test runs on: `test_size` bytes from `ptr`.
/// The borrow ties it to the `AllocationBlock`s it lies in, which stay mapped for `'a`.
#[derive(Debug)]
pub struct TestBlock<'a> {
    pub ptr: *mut u8,
    /// How much to test, in bytes. Always derive loop bounds from this field.
    pub test_size: usize,
    _blocks: std::marker::PhantomData<&'a crate::runner::AllocationBlock>,
}

impl<'a> TestBlock<'a> {
    /// No memory: a thread without blocks.
    pub fn empty() -> Self {
        TestBlock { ptr: std::ptr::null_mut(), test_size: 0, _blocks: std::marker::PhantomData }
    }

    /// The extent at `ptr` inside `blocks` (it may span several of the span's blocks).
    pub fn in_blocks(blocks: &'a [crate::runner::AllocationBlock], ptr: *mut u8, test_size: usize) -> Self {
        debug_assert!(
            {
                let (start, end) = (ptr as usize, ptr as usize + test_size);
                let lo = blocks.iter().map(|b| b.buffer.as_mut_ptr() as usize).min().unwrap_or(0);
                let hi = blocks.iter().map(|b| b.buffer.as_mut_ptr() as usize + b.buffer.size()).max().unwrap_or(0);
                lo <= start && end <= hi
            },
            "piece outside its blocks"
        );
        TestBlock { ptr, test_size, _blocks: std::marker::PhantomData }
    }
}

// === NEW: Full Memory Stuck Bit Test ===
/// # Safety
/// Caller must ensure all blocks are valid for reads/writes.
///
/// StuckBit alternating-bit patterns.
///
/// NOTE (TODO #61): these must NOT be byte-uniform (all 8 bytes equal) or LLVM's LoopIdiomRecognize rewrites the fill loop into `memset`,
/// collapsing every SIMD-width variant to one identical libcall and erasing the width. `0xAA55...`/`0x55AA...` alternate the bytes while
/// staying exact bitwise complements of each other — every bit is still tested as both 1 and 0 across the two phases (the stuck-at coverage
/// is unchanged). The two constants XOR to all-ones (`P1 ^ P2 == !0`), i.e. P2 == !P1: a true inversion test.
pub const STUCKBIT_P1: u64 = 0xAA55AA55AA55AA55u64; // 10101010 01010101 ... (per byte)
pub const STUCKBIT_P2: u64 = 0x55AA55AA55AA55AAu64; // exact complement of P1

/// Generates a StuckBit `_impl` at a given SIMD width. The `_multi` runtime-gate wrapper stays hand-written (it returns zero-stats when the
/// feature is absent); this macro is the hot body it calls.
///
/// 3-phase alternating-bit test per chunk: write P1 → verify → write P2 → verify → write P1 → verify. Verify uses **4 independent
/// accumulator chains** (MLP — see `memory/simd-loop-optimization.md`: single-chain starves memory-level parallelism, worst on Intel
/// 256-bit; N=4 fixes it, free on 128/512). No intermediate `ErrorCheckInterval` mode — on error the chunk trips and TODO #27's two-tier
/// verifier does exact localization. The scaffolding (`TestRunner`) owns extent/timer/progress/stats/shutdown; the hot loop is
/// byte-identical across widths modulo the `$simd_type`.
macro_rules! stuck_bit_impl {
    ($fn_name:ident, $test_name:literal, $simd_type:ty, $tf:literal) => {
        #[doc = include_str!("test_fn_safety.md")]
        #[inline]
        #[target_feature(enable = $tf)]
        unsafe fn $fn_name(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            let test_name = $test_name;
            let lanes = std::mem::size_of::<$simd_type>();
            let (mut runner, extent) = crate::test_scaffolding::TestRunner::new(
                blocks,
                thread_id,
                error_mode,
                timing,
                config,
                progress,
                test_name,
                TestAction::StuckBitTest,
            );

            let p1 = <$simd_type>::splat(STUCKBIT_P1);
            let p2 = <$simd_type>::splat(STUCKBIT_P2);

            // Hoist config flags into locals — never read a struct field inside the hot loop.
            let flush_before_verify = config.flush_before_verify;
            let line_bytes = config.cache_line_bytes;

            loop {
                runner.begin_cycle();
                let mut cycle_errors = 0u64;

                let base = extent.ptr as *mut $simd_type;

                // Chunks of exactly the test's size, spread evenly over the extent (TODO 76)
                let spread = runner.chunks(extent.test_size);
                let chunk_size_operations = spread.chunk() / lanes;

                for k in 0..spread.count() {
                    let processed = spread.start(k) / lanes;
                    let chunk_end = processed + chunk_size_operations;

                    // Phase 1: write P1, verify. Phase 2: write P2, verify.
                    // Phase 3: write P1 again, verify (catches transition-induced flips).
                    runner.check_seal(spread.start(k), spread.chunk());
                    halt_here!(runner, cycle_errors, (runner.bytes_processed() / lanes) as u64);
                    stuck_bit_write_verify!(
                        $simd_type, base, processed, chunk_end, p1, &mut cycle_errors, test_name, thread_id, 1, flush_before_verify,
                        line_bytes
                    );
                    halt_here!(runner, cycle_errors, (runner.bytes_processed() / lanes) as u64);
                    stuck_bit_write_verify!(
                        $simd_type, base, processed, chunk_end, p2, &mut cycle_errors, test_name, thread_id, 2, flush_before_verify,
                        line_bytes
                    );
                    halt_here!(runner, cycle_errors, (runner.bytes_processed() / lanes) as u64);
                    stuck_bit_write_verify!(
                        $simd_type, base, processed, chunk_end, p1, &mut cycle_errors, test_name, thread_id, 3, flush_before_verify,
                        line_bytes
                    );
                    // Count the chunk when it is done; overlaps count each time
                    runner.add_bytes(spread.chunk() * 6);
                    halt_here!(runner, cycle_errors, (runner.bytes_processed() / lanes) as u64);
                    runner.reseal(spread.start(k), spread.chunk());

                    if runner.should_halt(cycle_errors) {
                        let total_operations = (runner.bytes_processed() / lanes) as u64;
                        return runner.finish_aborted(cycle_errors, total_operations);
                    }

                    if runner.shutdown_requested() {
                        let total_operations = (runner.bytes_processed() / lanes) as u64;
                        return runner.finish_aborted(cycle_errors, total_operations);
                    }
                    // The live display, throttled inside: a cycle can be the whole test (TODO 109)
                    runner.update_progress_in_cycle();
                }

                runner.commit_cycle_errors(cycle_errors);
                runner.update_progress();
                if !runner.should_continue() {
                    let total_operations = (runner.bytes_processed() / lanes) as u64;
                    return runner.finish_completed(total_operations);
                }
            }
        }
    };
}

/// One write+verify phase of StuckBit at a SIMD width. Writes `$pat` across the chunk, fences, then verifies with 4 independent XOR/OR
/// accumulator chains (MLP), merged once at the end. Adds each bad word to `$errs`, counted in a cold rescan when an accumulator trips.
/// Expanded inside the `#[target_feature]` fn so the SIMD width is honored (no fn-call boundary).
macro_rules! stuck_bit_write_verify {
    ($simd_type:ty, $base:expr, $start:expr, $end:expr, $pat:expr, $errs:expr, $test_name:expr, $thread_id:expr, $phase:literal, $flush:expr, $line_bytes:expr) => {{
        // Write phase.
        for i in $start..$end {
            *$base.add(i) = $pat;
        }
        // No fence (TODO 16): this thread reads its own cached writes in order; the optional flush ends in its own MFENCE

        // Optional flush phase (TODO #59): evict this chunk so the verify below round-trips through DRAM instead of reading the
        // cache-resident copy we just wrote. Without it, whether the verify reaches DRAM is an accident of chunk-size-vs-cache. Placed
        // after the fence (writes ordered) and before the reads; flush_range_to_dram ends in MFENCE so flushes drain before any verify load
        // issues.
        if $flush {
            let chunk_ptr = $base.add($start) as *const u8;
            let chunk_bytes = ($end - $start) * std::mem::size_of::<$simd_type>();
            flush_range_to_dram(chunk_ptr, chunk_bytes, $line_bytes);
        }

        // Verify phase — 4 independent accumulator chains (MLP).
        let mut a0 = <$simd_type>::splat(0);
        let mut a1 = <$simd_type>::splat(0);
        let mut a2 = <$simd_type>::splat(0);
        let mut a3 = <$simd_type>::splat(0);
        let mut i = $start;
        while i + 4 <= $end {
            a0 |= *$base.add(i) ^ $pat;
            a1 |= *$base.add(i + 1) ^ $pat;
            a2 |= *$base.add(i + 2) ^ $pat;
            a3 |= *$base.add(i + 3) ^ $pat;
            i += 4;
        }
        while i < $end {
            a0 |= *$base.add(i) ^ $pat;
            i += 1;
        }
        let acc = (a0 | a1) | (a2 | a3);
        if acc.simd_ne(<$simd_type>::splat(0)).any() {
            // Count and log each bad word, as every width does (TODO 89)
            let words = std::mem::size_of::<$simd_type>() / std::mem::size_of::<u64>();
            let pat = $pat.as_array()[0];
            let phase = format!("phase {}", $phase);
            *$errs += rescan_words_in($base as *const u64, $start * words, $end * words, $test_name, acc.reduce_or(), &phase, |_| pat);
        }
    }};
}

/// # Safety
/// Caller must ensure all blocks are valid for reads/writes.
///
/// StuckBitTest128 MultiBlock implementation (SSE2) - tests for stuck bits using alternating patterns. Preserves EXACT SSE2 algorithm from
/// old version.
/// StuckBitTest128 - SSE2 optimized - MultiBlock pattern
/// The CPU has SSE2: the run leaves out a test it can't run (`runner::leave_out_what_the_cpu_lacks`)
pub unsafe fn stuck_bit_test_128_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    stuck_bit_test_128_impl(blocks, thread_id, error_mode, timing, config, progress)
}

stuck_bit_impl!(stuck_bit_test_128_impl, "Mem-StuckBit128", u64x2, "sse4.2,sse4.1,ssse3,sse3,sse2,popcnt");

/// StuckBitTest256 - AVX2 optimized - MultiBlock pattern
/// The CPU has AVX2: the run leaves out a test it can't run (`runner::leave_out_what_the_cpu_lacks`)
#[allow(clippy::missing_safety_doc)]
pub unsafe fn stuck_bit_test_256_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    stuck_bit_test_256_impl(blocks, thread_id, error_mode, timing, config, progress)
}

stuck_bit_impl!(stuck_bit_test_256_impl, "Mem-StuckBit256", u64x4, "avx2,avx,fma,bmi1,bmi2");

/// StuckBitTest512 - AVX-512 optimized - MultiBlock pattern
/// The CPU has AVX-512: the run leaves out a test it can't run (`runner::leave_out_what_the_cpu_lacks`)
#[allow(clippy::missing_safety_doc)]
pub unsafe fn stuck_bit_test_512_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    stuck_bit_test_512_impl(blocks, thread_id, error_mode, timing, config, progress)
}

stuck_bit_impl!(stuck_bit_test_512_impl, "Mem-StuckBit512", u64x8, "avx512f,avx512bw,avx512cd,avx512dq,avx512vl,avx2,avx,fma,bmi1,bmi2");

// === STUCK BIT TEST SIMD VARIANTS ===

/// StuckBitTestAuto - MultiBlock dispatcher
/// The variant at the run's width (`crate::simd::test_width`: `width=`'s, else the widest the CPU has)
///
/// # Safety
/// Caller must ensure blocks contain valid, aligned memory
#[allow(clippy::missing_safety_doc)]
pub unsafe fn stuck_bit_test_auto_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    match crate::simd::test_width() {
        crate::simd::Width::W512 => crate::dispatched!(stuck_bit_test_512_multi)(blocks, thread_id, error_mode, timing, config, progress),
        crate::simd::Width::W256 => crate::dispatched!(stuck_bit_test_256_multi)(blocks, thread_id, error_mode, timing, config, progress),
        crate::simd::Width::W128 => crate::dispatched!(stuck_bit_test_128_multi)(blocks, thread_id, error_mode, timing, config, progress),
    }
}

// ================================================================================================
// RefreshStable MultiBlock Implementations
// ================================================================================================

/// Refresh fill pattern. Non-byte-uniform (0xA5/0x5A alternating) so the fill stays a real SIMD store loop instead of being rewritten to
/// `memset` by LoopIdiomRecognize (#61).
pub const REFRESH_PATTERN: u64 = 0xA55AA55AA55AA55Au64;

/// Mem-Refresh's wait between a pass's write and its check where its config gives no `wait_ms` (TODO 112): 500 ms, about 15 of DDR5's
/// 32 ms refresh windows (8 of DDR4's 64 ms), where it was 64 ms. In the built-in plans' 15 s step on the dev box that is 24 passes
/// instead of 71, each word untouched for 12 s of it instead of 4.5 s.
pub const REFRESH_WAIT_MS: u64 = 500;

/// Sleep in slices of at most 100 ms. Report the time remaining and return true if Stop or Ctrl+C interrupted the wait.
#[inline(never)]
fn interruptible_wait(runner: &mut crate::test_scaffolding::TestRunner<'_>, wait: std::time::Duration) -> bool {
    const SLICE: std::time::Duration = std::time::Duration::from_millis(100);
    let end = std::time::Instant::now() + wait;
    loop {
        if runner.shutdown_requested() {
            runner.set_wait(std::time::Duration::ZERO, wait);
            return true;
        }
        let left = end.saturating_duration_since(std::time::Instant::now());
        runner.set_wait(left, wait);
        if left.is_zero() {
            return false;
        }
        std::thread::sleep(left.min(SLICE));
        runner.update_progress_in_cycle();
    }
}

pub(crate) const SLEEP_TEST: &str = "Sleep";

/// A telemetry baseline. Workers sleep for one second per pass and report elapsed progress with zero memory traffic.
pub(crate) fn sleep_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    let (mut runner, _) =
        crate::test_scaffolding::TestRunner::new(blocks, thread_id, error_mode, timing, config, progress, SLEEP_TEST, TestAction::Wait);
    runner.set_stage(Stage::Waiting);
    while runner.should_continue() {
        if interruptible_wait(&mut runner, std::time::Duration::from_secs(1)) {
            return runner.finish_aborted(0, 0);
        }
        runner.begin_cycle();
        runner.update_progress();
    }
    runner.finish_completed(0)
}

/// Generates a Refresh `_impl` at a given SIMD width (the `_multi` runtime gate stays hand-written and calls this). A pass: every chunk
/// written with the pattern (each CLFLUSHOPTed to DRAM when asked, ending in an MFENCE), one wait (`wait_ms`, else 500 ms;
/// `interruptible_wait`), then every chunk verified (TODO 112: the wait was a chunk's until then, a minute a cycle for 1 MB chunks on the dev
/// box). The flush is what makes the post-wait verify actually read DRAM (defeats cache masking of bit-fade). Verify uses **4 independent
/// accumulator chains** (MLP; see `memory/simd-loop-optimization.md`) — this is the cold-DRAM regime where MLP mattered most in
/// benchmarking. A tripped accumulator rescans the chunk to count and log each bad word. `TestRunner` owns
/// extent/timer/progress/stats/shutdown.
macro_rules! refresh_impl {
    ($fn_name:ident, $test_name:literal, $simd_type:ty, $tf:literal) => {
        #[doc = include_str!("test_fn_safety.md")]
        #[inline]
        #[target_feature(enable = $tf)]
        unsafe fn $fn_name(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            let test_name = $test_name;
            let lanes = std::mem::size_of::<$simd_type>();
            let (mut runner, extent) = crate::test_scaffolding::TestRunner::new(
                blocks,
                thread_id,
                error_mode,
                timing,
                config,
                progress,
                test_name,
                TestAction::WriteWaitVerify,
            );

            let pattern = <$simd_type>::splat(REFRESH_PATTERN);
            // Hoisted out of the loops: never read a config field in the hot path.
            let flush_before_verify = config.flush_before_verify;
            let wait =
                std::time::Duration::from_millis(config.parameter_context.as_ref().and_then(|c| c.wait_ms).unwrap_or(REFRESH_WAIT_MS));

            loop {
                runner.begin_cycle();
                let mut cycle_errors = 0u64;

                let base = extent.ptr as *mut $simd_type;

                // Chunks of exactly the test's size, spread evenly over the extent (TODO 76)
                let spread = runner.chunks(extent.test_size);
                let chunk_size_vectors = spread.chunk() / lanes;

                // The seal over the whole extent first, and its reseal after the last check (TODO 112): the pass writes every word before
                // it checks any, and chunks spread evenly can overlap, so a chunk's own check or reseal would meet its neighbour's pattern
                runner.check_seal(0, extent.test_size);
                halt_here!(runner, cycle_errors, (runner.bytes_processed() / lanes) as u64);

                // Write every chunk: the pass's data all written before its one wait
                runner.set_stage(Stage::Writing);
                for k in 0..spread.count() {
                    let processed = spread.start(k) / lanes;
                    let chunk_end = processed + chunk_size_vectors;

                    for i in processed..chunk_end {
                        *base.add(i) = pattern;
                    }

                    // Optional flush (TODO #59, opt-in): evict this chunk so the post-wait verify reads DRAM rather than a cache-resident
                    // copy that would mask bit-fade. Writing the whole pass before the wait evicts most of it anyway when the extent is
                    // past the caches (Mem-RefreshAuto's is twice them), and the verify sweeps forward, as the write did, so what
                    // survives in cache is read last, after the verify's own reads have pulled most of an extent through. Turn it on to
                    // make the DRAM round-trip architecturally guaranteed instead of policy-dependent (shared virtualized L3,
                    // non-inclusive caches, prefetchers). Mem-Refresh-FlushAuto, the demo config's step and an imported RefreshStable
                    // do; the plans' Mem-RefreshAuto doesn't.
                    if flush_before_verify {
                        let chunk_ptr = base.add(processed) as *const u8;
                        let chunk_bytes = (chunk_end - processed) * lanes;
                        flush_range_to_dram(chunk_ptr, chunk_bytes, config.cache_line_bytes);
                    }
                    runner.add_bytes(spread.chunk());

                    if runner.shutdown_requested() {
                        let total_operations = (runner.bytes_processed() / lanes) as u64;
                        return runner.finish_aborted(cycle_errors, total_operations);
                    }
                    runner.update_progress_in_cycle();
                }

                // One wait a pass (TODO 112): each word waits at least this, plus the rest of the write and the verify up to it. No fence
                // (TODO 16): the flush, when on, ends in its own MFENCE; the sleep is the wait. Stopped during it, the pass goes unchecked:
                // the cycle's end check is skipped too
                runner.set_stage(Stage::Waiting);
                if interruptible_wait(&mut runner, wait) {
                    let total_operations = (runner.bytes_processed() / lanes) as u64;
                    return runner.finish_aborted(cycle_errors, total_operations);
                }

                // Verify every chunk — 4 independent accumulator chains (MLP)
                runner.set_stage(Stage::Verifying);
                for k in 0..spread.count() {
                    let processed = spread.start(k) / lanes;
                    let chunk_end = processed + chunk_size_vectors;

                    let mut a0 = <$simd_type>::splat(0);
                    let mut a1 = <$simd_type>::splat(0);
                    let mut a2 = <$simd_type>::splat(0);
                    let mut a3 = <$simd_type>::splat(0);
                    let mut i = processed;
                    while i + 4 <= chunk_end {
                        a0 |= *base.add(i) ^ pattern;
                        a1 |= *base.add(i + 1) ^ pattern;
                        a2 |= *base.add(i + 2) ^ pattern;
                        a3 |= *base.add(i + 3) ^ pattern;
                        i += 4;
                    }
                    while i < chunk_end {
                        a0 |= *base.add(i) ^ pattern;
                        i += 1;
                    }
                    let acc = (a0 | a1) | (a2 | a3);
                    if acc.simd_ne(<$simd_type>::splat(0)).any() {
                        // Count and log each bad word, as every width does (TODO 89)
                        let words = lanes / std::mem::size_of::<u64>();
                        cycle_errors +=
                            rescan_words(base as *const u64, processed * words, chunk_end * words, test_name, acc.reduce_or(), |_| {
                                REFRESH_PATTERN
                            });
                    }
                    // Count the chunk when it is done; overlaps count each time
                    runner.add_bytes(spread.chunk());
                    halt_here!(runner, cycle_errors, (runner.bytes_processed() / lanes) as u64);

                    if runner.should_halt(cycle_errors) {
                        let total_operations = (runner.bytes_processed() / lanes) as u64;
                        return runner.finish_aborted(cycle_errors, total_operations);
                    }

                    if runner.shutdown_requested() {
                        let total_operations = (runner.bytes_processed() / lanes) as u64;
                        return runner.finish_aborted(cycle_errors, total_operations);
                    }
                    // The live display, throttled inside: a cycle can be the whole test (TODO 109)
                    runner.update_progress_in_cycle();
                }
                runner.reseal(0, extent.test_size);
                runner.set_stage(Stage::Testing);

                runner.commit_cycle_errors(cycle_errors);
                runner.update_progress();
                if !runner.should_continue() {
                    let total_operations = (runner.bytes_processed() / lanes) as u64;
                    return runner.finish_completed(total_operations);
                }
            }
        }
    };
}

/// RefreshStable128 MultiBlock implementation (SSE2) - tests DRAM refresh stability.
///
/// # Safety
/// Caller must ensure blocks contain valid, aligned memory
#[allow(clippy::missing_safety_doc)]
/// RefreshStable128 - SSE2 optimized - MultiBlock pattern
/// The CPU has SSE2: the run leaves out a test it can't run (`runner::leave_out_what_the_cpu_lacks`)
pub unsafe fn refresh_stable_128_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    refresh_stable_128_impl(blocks, thread_id, error_mode, timing, config, progress)
}

refresh_impl!(refresh_stable_128_impl, "Mem-Refresh128", u64x2, "sse4.2,sse4.1,ssse3,sse3,sse2,popcnt");

/// RefreshStable256 - AVX2 optimized - MultiBlock pattern
/// The CPU has AVX2: the run leaves out a test it can't run (`runner::leave_out_what_the_cpu_lacks`)
///
/// # Safety
/// Caller must ensure blocks contain valid, aligned memory
#[allow(clippy::missing_safety_doc)]
pub unsafe fn refresh_stable_256_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    refresh_stable_256_impl(blocks, thread_id, error_mode, timing, config, progress)
}

refresh_impl!(refresh_stable_256_impl, "Mem-Refresh256", u64x4, "avx2,avx,fma,bmi1,bmi2");

/// RefreshStable512 - AVX-512 optimized - MultiBlock pattern
/// The CPU has AVX-512: the run leaves out a test it can't run (`runner::leave_out_what_the_cpu_lacks`)
///
/// # Safety
/// Caller must ensure blocks contain valid, aligned memory
#[allow(clippy::missing_safety_doc)]
pub unsafe fn refresh_stable_512_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    refresh_stable_512_impl(blocks, thread_id, error_mode, timing, config, progress)
}

refresh_impl!(refresh_stable_512_impl, "Mem-Refresh512", u64x8, "avx512f,avx512bw,avx512cd,avx512dq,avx512vl,avx2,avx,fma,bmi1,bmi2");

/// RefreshStableAuto - MultiBlock dispatcher
/// The variant at the run's width (`crate::simd::test_width`: `width=`'s, else the widest the CPU has)
///
/// # Safety
/// Caller must ensure blocks contain valid, aligned memory
#[allow(clippy::missing_safety_doc)]
pub unsafe fn refresh_stable_auto_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    match crate::simd::test_width() {
        crate::simd::Width::W512 => crate::dispatched!(refresh_stable_512_multi)(blocks, thread_id, error_mode, timing, config, progress),
        crate::simd::Width::W256 => crate::dispatched!(refresh_stable_256_multi)(blocks, thread_id, error_mode, timing, config, progress),
        crate::simd::Width::W128 => crate::dispatched!(refresh_stable_128_multi)(blocks, thread_id, error_mode, timing, config, progress),
    }
}

// ================================================================================================
// CacheBusting MultiBlock Implementation
// ================================================================================================

/// Mem-CacheBust's walk: a page apart, in words.
const CACHE_BUST_WORDS: usize = CACHE_BUSTING_STRIDE / std::mem::size_of::<u64>();

/// One Mem-CacheBust pass over a chunk: from each offset in its first page, every word a page on, each word its variant's pattern plus its
/// index. The variant follows from the word's index, a page round, so a word's value is position-pure. The write and the verify are
/// functions of their own so their loops keep every value in registers (TODO 99): in the test's function the write reloaded its pattern and
/// the verify a vector constant every iteration. A call a chunk.
///
/// Both walk a pointer, so each access is that register plus a fixed displacement. Every access misses L1 (a page apart, all in one set),
/// and there an index serving the address and the value too, one instruction fewer, ran 6% slower (TODO 99 round 2).
#[derive(Clone, Copy)]
struct CacheBustChunk {
    base: *mut u64,
    start: usize,
    end: usize,
    pattern_base: u64,
    stride_patterns: usize,
}

impl CacheBustChunk {
    /// The pattern of the variant word `i` is in (with one pattern, the base).
    #[inline(always)]
    fn pattern_at(self, i: usize) -> u64 {
        let variant = ((i % CACHE_BUST_WORDS) % self.stride_patterns) as u64;
        self.pattern_base.wrapping_add(variant.wrapping_mul(0x1111111111111111))
    }

    /// The words from offset `first` to the chunk's end, a page apart.
    #[inline(always)]
    fn walk_len(self, first: usize) -> usize {
        (self.end - first).div_ceil(CACHE_BUST_WORDS)
    }

    #[inline(never)]
    unsafe fn write(self) {
        for offset in 0..CACHE_BUST_WORDS.min(self.end - self.start) {
            let first = self.start + offset;
            let mut value = self.pattern_at(first).wrapping_add(first as u64);
            let mut p = self.base.add(first);
            for _ in 0..self.walk_len(first) {
                *p = value;
                value = value.wrapping_add(CACHE_BUST_WORDS as u64);
                p = p.wrapping_add(CACHE_BUST_WORDS);
            }
        }
    }

    /// The accumulators ORed: nonzero when a word differs. Each step reads 16 words a page apart, as four vectors of four, into four vector
    /// accumulators, and steps a vector of their expected values: the shape the compiler gave the inlined loop. Written as vectors because
    /// from four scalar chains the compiler vectorizes it itself, eight accumulators wide, and spills five of its constants.
    #[inline(never)]
    unsafe fn verify(self) -> u64 {
        const W: usize = CACHE_BUST_WORDS;
        let lanes = u64x4::from_array([0, W as u64, 2 * W as u64, 3 * W as u64]);
        let (quarter, step) = (u64x4::splat(4 * W as u64), u64x4::splat(16 * W as u64));
        let mut acc = [u64x4::splat(0); 4];
        let mut tail = 0u64;
        for offset in 0..W.min(self.end - self.start) {
            let first = self.start + offset;
            let mut value = self.pattern_at(first).wrapping_add(first as u64);
            let mut expected = u64x4::splat(value) + lanes;
            let mut p = self.base.add(first) as *const u64;
            let len = self.walk_len(first);
            for _ in 0..len / 16 {
                let mut e = expected;
                for (k, a) in acc.iter_mut().enumerate() {
                    let q = p.add(4 * k * W);
                    let words = u64x4::from_array([*q, *q.add(W), *q.add(2 * W), *q.add(3 * W)]);
                    *a |= words ^ e;
                    e += quarter;
                }
                expected += step;
                p = p.wrapping_add(16 * W);
            }
            value = value.wrapping_add((len / 16 * 16 * W) as u64);
            for _ in 0..len % 16 {
                tail |= *p ^ value;
                value = value.wrapping_add(W as u64);
                p = p.wrapping_add(W);
            }
        }
        ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or() | tail
    }
}

/// CacheBusting MultiBlock implementation - tests memory with stride-based cache-busting patterns.
///
/// Pattern per cycle:
/// - Writes with large strides (CACHE_BUSTING_STRIDE) to evict from cache
/// - Verifies the pattern
/// - Supports single stream and multi-stream modes
///
/// Tests blocks in interleaved fashion with shared timer to fix N×duration bug.
#[doc = include_str!("test_fn_safety.md")]
pub unsafe fn cache_busting_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    let test_name = "Mem-CacheBust";

    let stride_patterns =
        config.parameter_context.as_ref().and_then(|c| c.stride_patterns).expect("CacheBust requires stride_patterns in parameter_context")
            as usize;

    // Each word holds the constant plus its id (`pattern::word_base`), so no two threads' words
    // match (TODO 97)
    let thread_base = 0x0123456789ABCDEFu64.wrapping_add(crate::pattern::word_base(thread_id));

    let (mut runner, extent) = crate::test_scaffolding::TestRunner::new(
        blocks,
        thread_id,
        error_mode,
        timing,
        config,
        progress,
        test_name,
        TestAction::CacheBusting,
    );

    loop {
        let cycle = runner.begin_cycle();
        let mut cycle_errors = 0u64;
        // A cycle's values differ from the last's, so a write that didn't land shows even unsealed
        let pattern_base = thread_base.wrapping_add(u64::from(cycle));

        let base = extent.ptr as *mut u64;

        // Chunks of exactly the test's size, spread evenly over the extent (TODO 76)
        let spread = runner.chunks(extent.test_size);
        let chunk_size_operations = spread.chunk() / std::mem::size_of::<u64>();

        for k in 0..spread.count() {
            let processed = spread.start(k) / std::mem::size_of::<u64>();
            let chunk_end = processed + chunk_size_operations;

            runner.check_seal(spread.start(k), spread.chunk());
            halt_here!(runner, cycle_errors, (runner.bytes_processed() / std::mem::size_of::<u64>()) as u64);

            // Every word from each offset in the chunk's first page, a page apart, so each write and read lands in a different page; the
            // walks cover every word
            let chunk = CacheBustChunk { base, start: processed, end: chunk_end, pattern_base, stride_patterns };
            chunk.write();
            let seen = chunk.verify();
            if seen != 0 {
                let expected = |i: usize| chunk.pattern_at(i).wrapping_add(i as u64);
                cycle_errors += rescan_words(base, processed, chunk_end, test_name, seen, expected);
            }
            // Count the chunk when it is done; overlaps count each time
            runner.add_bytes(spread.chunk() * 2);
            halt_here!(runner, cycle_errors, (runner.bytes_processed() / std::mem::size_of::<u64>()) as u64);
            runner.reseal(spread.start(k), spread.chunk());

            // Handle errors if found
            if runner.should_halt(cycle_errors) {
                let total_operations = (runner.bytes_processed() / std::mem::size_of::<u64>()) as u64;
                return runner.finish_aborted(cycle_errors, total_operations);
            }

            // Check for shutdown request
            if runner.shutdown_requested() {
                let total_operations = (runner.bytes_processed() / std::mem::size_of::<u64>()) as u64;
                return runner.finish_aborted(cycle_errors, total_operations);
            }
            // The live display, throttled inside: a cycle can be the whole test (TODO 109)
            runner.update_progress_in_cycle();
        }

        runner.commit_cycle_errors(cycle_errors);
        runner.update_progress();

        // Check if should continue based on timing
        if !runner.should_continue() {
            let total_operations = (runner.bytes_processed() / std::mem::size_of::<u64>()) as u64;
            return runner.finish_completed(total_operations);
        }
    }
}

// ================================================================================================
// RandomTorture MultiBlock Implementation
// ================================================================================================

/// Mem-Random's extent as its reads see it: word `idx` holds `ids | idx`, its word id.
#[derive(Clone, Copy)]
struct RandomExtent {
    base: *const u64,
    len: usize,
    ids: u64,
}

/// Words a step of Mem-Random's sweep check: four vectors of four, one per accumulator.
const RANDOM_SWEEP_STEP: usize = 16;

impl RandomExtent {
    /// The RNG's next step and the index it picks: `rng * len >> 64`, uniform over any length, one multiply off the RNG's dependency chain
    /// (TODO 76; the old `& (len - 1)` needed a power of two). `random_replay` takes the same steps.
    #[inline(always)]
    fn pick(self, rng: &mut u64) -> usize {
        *rng ^= *rng << 13;
        *rng ^= *rng >> 17;
        *rng ^= *rng << 5;
        ((*rng as u128 * self.len as u128) >> 64) as usize
    }

    /// `n` random reads from RNG state `rng`, each word checked against its id. Returns the differences ORed, four reads a step into four
    /// accumulators, and the RNG's state after. A function of its own so its loop keeps every value in registers (TODO 99), called once a
    /// batch. The index is random, so each read is the base and an index, not a walked pointer.
    #[inline(never)]
    unsafe fn reads(self, mut rng: u64, n: usize) -> (u64, u64) {
        let RandomExtent { base, ids, .. } = self;
        let mut acc = [0u64; 4];
        for _ in 0..n / 4 {
            for a in acc.iter_mut() {
                let idx = self.pick(&mut rng);
                *a |= *base.add(idx) ^ (ids | idx as u64);
            }
        }
        for _ in 0..n % 4 {
            let idx = self.pick(&mut rng);
            acc[0] |= *base.add(idx) ^ (ids | idx as u64);
        }
        ((acc[0] | acc[1]) | (acc[2] | acc[3]), rng)
    }

    /// The final sweep's check of words `[from, to)`, in order: 16 words a step as four `u64x4` (the AVX2 baseline's width, which the
    /// compiler gave it) into four accumulators, on a walked pointer with the indices carried, then a word at a time. Returns the
    /// differences ORed. A function of its own (TODO 99): inlined, the compiler made five loops of it, reloading the lanes' offsets from
    /// the stack or shuffling the words into the accumulators' order.
    #[inline(never)]
    unsafe fn verify(self, from: usize, to: usize) -> u64 {
        let RandomExtent { base, ids, .. } = self;
        // The words past the whole steps are volatile, so they stay a word at a time: as a plain loop the compiler folded it into masked
        // vector loads (a sweep's pieces are whole steps)
        let (steps, rest) = ((to - from) / RANDOM_SWEEP_STEP, (to - from) % RANDOM_SWEEP_STEP);
        let ids_v = u64x4::splat(ids);
        let (q1, q2, q3, step) = (u64x4::splat(4), u64x4::splat(8), u64x4::splat(12), u64x4::splat(RANDOM_SWEEP_STEP as u64));
        let mut idx = u64x4::splat(from as u64) + u64x4::from_array([0, 1, 2, 3]);
        let mut acc = [u64x4::splat(0); 4];
        let mut p = base.add(from);
        for _ in 0..steps {
            let v = p as *const u64x4;
            let idxs = [idx, idx + q1, idx + q2, idx + q3];
            for (k, a) in acc.iter_mut().enumerate() {
                *a |= v.add(k).read_unaligned() ^ (ids_v | idxs[k]);
            }
            idx += step;
            p = p.wrapping_add(RANDOM_SWEEP_STEP);
        }
        let mut tail = 0u64;
        let whole = from + steps * RANDOM_SWEEP_STEP;
        for i in whole..whole + rest {
            tail |= p.read_volatile() ^ (ids | i as u64);
            p = p.wrapping_add(1);
        }
        ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or() | tail
    }
}

/// Cold path of Mem-Random: rerun one chunk's reads from its saved RNG state, counting and logging each mismatch. A fault that was gone by
/// the reread still counts once. Random reads can land on a word twice: a bad word counts once, and its repeat reads are counted in the
/// record.
#[cold]
#[inline(never)]
unsafe fn random_replay(
    extent: RandomExtent, mut rng_state: u64, iterations: std::ops::Range<usize>, seq: u32, test_name: &str, seen: u64,
) -> u64 {
    let RandomExtent { base, ids, .. } = extent;
    let (first, last) = (iterations.start, iterations.end);
    if !crate::pattern::rescan_enabled() {
        return unlocalised(found_by(test_name), format_args!("in rng_seq {seq}, iterations {first}..{last}"), seen);
    }
    let mut scan = Rescan::for_test(base, test_name).seen(seen);
    // The words found bad so far in this replay, and the reads of them since
    let mut found = std::collections::HashSet::new();
    let mut repeats = 0u64;
    for _ in iterations {
        let idx = extent.pick(&mut rng_state);
        if found.contains(&idx) {
            repeats += 1;
            continue;
        }
        let before = scan.found();
        // SAFETY: idx < len, inside the extent
        unsafe { scan.word(idx, ids | idx as u64) };
        if scan.found() > before {
            found.insert(idx);
        }
    }
    let repeats = match repeats {
        0 => String::new(),
        n => format!(" ({n} more reads of its bad words, not counted again)"),
    };
    scan.finish(format_args!("in rng_seq {seq}, iterations {first}..{last}{repeats}"))
}

/// Mem-Random's final sweep (TODO 97): every word of the extent read once in order, `piece` words a check, stopping when `stop(errors so
/// far)` says to. Returns the errors and the words it got through.
unsafe fn random_sweep(extent: RandomExtent, piece: usize, test_name: &str, mut stop: impl FnMut(u64) -> bool) -> (u64, usize) {
    let RandomExtent { base, len, ids } = extent;
    let mut errors = 0;
    let mut at = 0;
    while at < len {
        let end = (at + piece).min(len);
        let seen = extent.verify(at, end);
        if seen != 0 {
            errors += rescan_words_in(base, at, end, test_name, seen, "final sweep", |i| ids | i as u64);
        }
        at = end;
        if stop(errors) {
            break;
        }
    }
    (errors, at)
}

/// RandomTorture MultiBlock implementation - random access pattern testing.
///
/// Pattern per cycle:
/// - Initializes memory with each word's id (the thread's and its index, `pattern::word_base`)
/// - Performs random reads using XORshift RNG, as many a cycle as the extent holds words
/// - Verifies each random read matches expected value
/// - Supports multiple RNG sequences with different seeds
///
/// After the last cycle, a final sweep reads every word once in order (TODO 97).
///
/// Tests blocks in interleaved fashion with shared timer to fix N×duration bug.
#[doc = include_str!("test_fn_safety.md")]
pub unsafe fn random_torture_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    let test_name = "Mem-Random";

    let (mut runner, extent) = crate::test_scaffolding::TestRunner::new(
        blocks,
        thread_id,
        error_mode,
        timing,
        config,
        progress,
        test_name,
        TestAction::RandomAccess,
    );
    // A thread with no memory has an empty extent, and the reads below need at least one word
    if extent.test_size == 0 {
        return runner.finish_completed(0);
    }

    // Initialize the extent once, each word with its id: no two threads' words alike (TODO 97)
    let base = extent.ptr as *mut u64;
    let len = extent.test_size / std::mem::size_of::<u64>();
    let ids = crate::pattern::word_base(thread_id);
    let reads = RandomExtent { base, len, ids };

    for i in 0..len {
        *base.add(i) = ids | i as u64;
    }
    // Setup, not the test: its own record (TODO 90)
    runner.setup_done(crate::ops::Op::PatternFill, extent.test_size as u64);

    // A cycle reads as many random words as the extent holds, split over the RNG sequences (a power of two, checked with the plan), each a
    // batch of a chunk's words at a time for responsive shutdown (TODO 99; it read (len / 1000).clamp(5000, 50000) words a cycle before,
    // 50,000 at any extent over 400 MB)
    let rng_sequences =
        config.parameter_context.as_ref().and_then(|c| c.rng_sequences).expect("RandomTorture requires rng_sequences in parameter_context");
    let iterations_per_seq = (len >> rng_sequences.max(1).trailing_zeros()).max(1);
    let reads_per_cycle = iterations_per_seq as u64 * u64::from(rng_sequences);
    let chunk_size_operations = runner.chunk_bytes() / std::mem::size_of::<u64>();

    loop {
        let cycle = runner.begin_cycle();
        let mut cycle_errors = 0u64;

        // Process RNG sequences in chunks for responsive shutdown
        for seq in 0..rng_sequences {
            let mut rng_state = 0x123456789ABCDEFu64
                .wrapping_add(thread_id as u64)
                .wrapping_add(cycle as u64)
                .wrapping_add((seq as u64).wrapping_mul(0x8765432187654321u64));

            // Random read verification for this sequence - chunked for responsive shutdown (`RandomExtent::pick` picks each index).
            // Mismatches OR into the accumulators; a nonzero one replays the chunk to count and log each bad word, so the loop has no
            // branch and no logging.
            for chunk_start in (0..iterations_per_seq).step_by(chunk_size_operations) {
                let chunk_end = (chunk_start + chunk_size_operations).min(iterations_per_seq);
                let chunk_rng = rng_state;
                let acc;
                (acc, rng_state) = reads.reads(rng_state, chunk_end - chunk_start);

                if acc != 0 {
                    cycle_errors += random_replay(reads, chunk_rng, chunk_start..chunk_end, seq, test_name, acc);
                }
                // Count the batch when it is done, so a stop below reports what ran: a cycle can take seconds
                runner.add_bytes((chunk_end - chunk_start) * std::mem::size_of::<u64>());

                // An error under halt, or a shutdown: the reads done are the cycles completed and this cycle's so far, the sequences before
                // this one and this one's batches
                if runner.should_halt(cycle_errors) || runner.shutdown_requested() {
                    let this_cycle = seq as usize * iterations_per_seq + chunk_end;
                    let total_operations = u64::from(cycle - 1) * reads_per_cycle + this_cycle as u64;
                    debug_assert_eq!(total_operations * 8, runner.bytes_processed() as u64, "Mem-Random's reads and bytes");
                    return runner.finish_aborted(cycle_errors, total_operations);
                }
                runner.update_progress_in_cycle();
            }
        }

        runner.commit_cycle_errors(cycle_errors);
        runner.update_progress();

        // Check if should continue based on timing
        if !runner.should_continue() {
            let total_operations = u64::from(cycle) * reads_per_cycle;

            // The final sweep (TODO 97): the reads are drawn with replacement, so a cycle's reads leave about a third of the words unread
            // (1/e), and the fill has sat since the test began, so every word is read once, in order, a chunk at a time: a bad word the
            // reads missed shows, and one that decayed over the test
            let piece = (runner.chunk_bytes() / std::mem::size_of::<u64>()).max(1);
            let (sweep_errors, swept) =
                random_sweep(reads, piece, test_name, |errors| runner.should_halt(errors) || runner.shutdown_requested());
            if swept < len {
                // The words it got through count, as a completed sweep's do
                runner.add_bytes(swept * std::mem::size_of::<u64>());
                return runner.finish_aborted(sweep_errors, total_operations + swept as u64);
            }
            runner.add_bytes(extent.test_size);
            runner.commit_cycle_errors(sweep_errors);
            return runner.finish_completed(total_operations + len as u64);
        }
    }
}

// ================================================================================================
// StrideAccess, BandwidthSat, BlockMove MultiBlock Implementations
// ================================================================================================

/// One Mem-Stride pass over a chunk: each subdivision from its start, every `stride` words, each word the pattern plus its index. The write
/// and the verify are functions of their own so their loops keep every value in registers (TODO 99): in the test's function, with its
/// passes and chunks live too, the allocator kept the stride on the stack. A call a chunk, not a word.
///
/// Each loop walks a pointer, every access at it plus a fixed displacement, the expected value carried beside it, and runs while the
/// pointer is below its last step's start rather than for a count (TODO 99 round 3). With a count the compiler vectorizes the strided
/// verify itself, eight vector accumulators wide with five constants spilled, and turns the walks back into indexes.
#[derive(Clone, Copy)]
struct StrideWalk {
    base: *mut u64,
    chunk_start: usize,
    subdivisions: usize,
    elements_per_subdiv: usize,
    stride: usize,
    pattern: u64,
}

impl StrideWalk {
    /// Each of the test's strides a compile-time constant, as `verify`.
    #[inline]
    unsafe fn write(self) {
        match self.stride {
            1 => self.write_strided::<1>(),
            16 => self.write_strided::<16>(),
            64 => self.write_strided::<64>(),
            256 => self.write_strided::<256>(),
            1024 => self.write_strided::<1024>(),
            4096 => self.write_strided::<4096>(),
            _ => self.write_strided::<0>(),
        }
    }

    /// `write` at stride `S`, or at `self.stride` when `S` is 0: a word a step.
    #[inline(never)]
    unsafe fn write_strided<const S: usize>(self) {
        let StrideWalk { base, chunk_start, subdivisions, elements_per_subdiv, stride, pattern } = self;
        let stride = if S == 0 { stride } else { S };
        for subdiv in 0..subdivisions {
            let start = chunk_start + subdiv * elements_per_subdiv;
            let mut p = base.add(start);
            let stop = base.wrapping_add(start + elements_per_subdiv);
            let mut value = pattern.wrapping_add(start as u64);
            while p < stop {
                *p = value;
                p = p.wrapping_add(stride);
                value = value.wrapping_add(stride as u64);
            }
        }
    }

    /// The four accumulators ORed: nonzero when a word differs. Each of the test's strides is a compile-time constant here, so the four
    /// loads a stride apart are one pointer and fixed displacements, and the four expected values one value and fixed offsets: with the
    /// four accumulators, every value fits in registers (at a runtime stride two didn't).
    #[inline]
    unsafe fn verify(self) -> u64 {
        match self.stride {
            1 => self.verify_unit(),
            16 => self.verify_strided::<16>(),
            64 => self.verify_strided::<64>(),
            256 => self.verify_strided::<256>(),
            1024 => self.verify_strided::<1024>(),
            4096 => self.verify_strided::<4096>(),
            _ => self.verify_any(),
        }
    }

    /// `verify` at a stride the test doesn't use, so a runtime one: the strided accumulate.
    #[inline(never)]
    unsafe fn verify_any(self) -> u64 {
        let StrideWalk { base, chunk_start, subdivisions, elements_per_subdiv, stride, pattern } = self;
        let expected = move |pos: usize| pattern.wrapping_add(pos as u64);
        let mut acc = [0u64; 4];
        for subdiv in 0..subdivisions {
            let start = chunk_start + subdiv * elements_per_subdiv;
            accumulate_stride_4(&mut acc, base, start, start + elements_per_subdiv, stride, expected);
        }
        (acc[0] | acc[1]) | (acc[2] | acc[3])
    }

    /// `verify` at stride `S`: four words a stride apart a step, word `k` into accumulator `k`, then the rest into the first, as
    /// `accumulate_stride_4`.
    #[inline(never)]
    unsafe fn verify_strided<const S: usize>(self) -> u64 {
        let StrideWalk { base, chunk_start, subdivisions, elements_per_subdiv, pattern, .. } = self;
        let stride = S;
        let mut acc = [0u64; 4];
        for subdiv in 0..subdivisions {
            let start = chunk_start + subdiv * elements_per_subdiv;
            let mut p = base.add(start) as *const u64;
            let stop = base.wrapping_add(start + elements_per_subdiv) as *const u64;
            let last = base.wrapping_add(start + elements_per_subdiv.saturating_sub(3 * stride)) as *const u64;
            let mut value = pattern.wrapping_add(start as u64);
            while p < last {
                for (k, a) in acc.iter_mut().enumerate() {
                    *a |= *p.add(k * stride) ^ value.wrapping_add((k * stride) as u64);
                }
                p = p.wrapping_add(4 * stride);
                value = value.wrapping_add(4 * stride as u64);
            }
            while p < stop {
                acc[0] |= *p ^ value;
                p = p.wrapping_add(stride);
                value = value.wrapping_add(stride as u64);
            }
        }
        (acc[0] | acc[1]) | (acc[2] | acc[3])
    }

    /// `verify` at stride 1, where the words are contiguous: 16 a step, as four vectors of four, one into each accumulator, each against
    /// its own vector of expected values (so no constant is reloaded); then the rest a word at a time. Explicit vectors, at the baseline's
    /// 256 bits (Mem-Stride has no width variants): from four scalar chains the compiler built a mix of scalar and 128-bit loads through an
    /// index, four words a step.
    #[inline(never)]
    unsafe fn verify_unit(self) -> u64 {
        let StrideWalk { base, chunk_start, subdivisions, elements_per_subdiv, pattern, .. } = self;
        let step = u64x4::splat(16);
        let mut acc = [u64x4::splat(0); 4];
        let mut tail = 0u64;
        for subdiv in 0..subdivisions {
            let start = chunk_start + subdiv * elements_per_subdiv;
            let mut p = base.add(start) as *const u64;
            let stop = base.wrapping_add(start + elements_per_subdiv) as *const u64;
            let last = base.wrapping_add(start + elements_per_subdiv.saturating_sub(15)) as *const u64;
            let first = u64x4::splat(pattern.wrapping_add(start as u64)) + u64x4::from_array([0, 1, 2, 3]);
            let mut expected: [u64x4; 4] = std::array::from_fn(|k| first + u64x4::splat(4 * k as u64));
            while p < last {
                for (k, a) in acc.iter_mut().enumerate() {
                    *a |= std::ptr::read_unaligned(p.add(4 * k) as *const u64x4) ^ expected[k];
                    expected[k] += step;
                }
                p = p.wrapping_add(16);
            }
            let mut value = expected[0][0];
            while p < stop {
                tail |= *p ^ value;
                value = value.wrapping_add(1);
                p = p.wrapping_add(1);
            }
        }
        ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or() | tail
    }
}

/// StrideAccess MultiBlock implementation - tests various stride patterns.
#[doc = include_str!("test_fn_safety.md")]
pub unsafe fn stride_access_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    let test_name = "Mem-Stride";

    let subdivisions =
        config.parameter_context.as_ref().and_then(|c| c.subdivisions).expect("StrideAccess requires subdivisions in parameter_context")
            as usize;
    let subdiv_shift = subdivisions.trailing_zeros();

    let (mut runner, extent) =
        crate::test_scaffolding::TestRunner::new(blocks, thread_id, error_mode, timing, config, progress, test_name, TestAction::ReadWrite);
    let total_test_size = extent.test_size;

    loop {
        let cycle = runner.begin_cycle();
        let mut cycle_errors = 0u64;
        let strides = [1, 16, 64, 256, 1024, 4096];
        // Each word holds the constant plus its id (`pattern::word_base`), so no two threads' words
        // match (TODO 97), plus the cycle
        let pattern_base = 0xFEDCBA9876543210u64.wrapping_add(crate::pattern::word_base(thread_id)).wrapping_add(cycle as u64);

        let base = extent.ptr as *mut u64;
        let len = extent.test_size / std::mem::size_of::<u64>();
        // Chunks of exactly the test's size, spread evenly over the extent (TODO 76)
        let spread = runner.chunks(extent.test_size);
        let chunk_len = spread.chunk() / std::mem::size_of::<u64>();
        let elements_per_subdiv = chunk_len >> subdiv_shift;

        // Each stride pass sweeps the extent, so its strided traffic reaches DRAM. In a sealed step (TODO 74) the first pass checks each
        // chunk's seal, the part no earlier chunk of the pass has written (chunks may overlap), and the last pass reseals each chunk.
        let passes: Vec<usize> = strides.iter().copied().filter(|&stride| stride < len).collect();
        for (pass, &stride) in passes.iter().enumerate() {
            // Words written and read per chunk: each subdivision from its start, every stride
            let touched = subdivisions * elements_per_subdiv.div_ceil(stride);
            // A word's value depends on its index and the pass, not on the chunk: the pass in the top byte, above every thread's ids
            let pattern = pattern_base.wrapping_add((pass as u64 + 1) << 56);
            let mut checked_to = 0;

            for k in 0..spread.count() {
                let chunk_start = spread.start(k) / std::mem::size_of::<u64>();
                if pass == 0 {
                    let from = spread.start(k).max(checked_to);
                    runner.check_seal(from, spread.start(k) + spread.chunk() - from);
                    halt_here!(runner, cycle_errors, (runner.bytes_processed() / (2 * std::mem::size_of::<u64>())) as u64);
                    checked_to = spread.start(k) + spread.chunk();
                }

                let walk = StrideWalk { base, chunk_start, subdivisions, elements_per_subdiv, stride, pattern };
                walk.write();
                let seen = walk.verify();
                let expected = |pos: usize| pattern.wrapping_add(pos as u64);
                if seen != 0 {
                    let chunk_end = chunk_start + subdivisions * elements_per_subdiv;
                    cycle_errors += if crate::pattern::rescan_enabled() {
                        let mut scan = Rescan::for_test(base, test_name).seen(seen);
                        for subdiv in 0..subdivisions {
                            let subdiv_start = chunk_start + subdiv * elements_per_subdiv;
                            scan.stride(subdiv_start, subdiv_start + elements_per_subdiv, stride, expected);
                        }
                        scan.finish(format_args!("in idx {chunk_start}..{chunk_end} (stride {stride})"))
                    } else {
                        unlocalised(found_by(test_name), format_args!("in idx {chunk_start}..{chunk_end} (stride {stride})"), seen)
                    };
                }
                // Count the chunk when it is done (one write and one read per word touched)
                runner.add_bytes(touched * std::mem::size_of::<u64>() * 2);
                halt_here!(runner, cycle_errors, (runner.bytes_processed() / (2 * std::mem::size_of::<u64>())) as u64);
                if pass + 1 == passes.len() {
                    runner.reseal(spread.start(k), spread.chunk());
                }

                // A halt stops the test, not just this stride pass (the finish reseals the extent)
                if runner.should_halt(cycle_errors) || runner.shutdown_requested() {
                    let total_operations = (runner.bytes_processed() / (2 * std::mem::size_of::<u64>())) as u64;
                    return runner.finish_aborted(cycle_errors, total_operations);
                }
                // The live display, throttled inside: a cycle can be the whole test (TODO 109)
                runner.update_progress_in_cycle();
            }
        }

        runner.commit_cycle_errors(cycle_errors);
        runner.update_progress();

        if !runner.should_continue() {
            let strides = [1, 16, 64, 256, 1024, 4096];
            let mut total_elements_per_cycle = 0u64;
            for &stride in &strides {
                if stride < (total_test_size / std::mem::size_of::<u64>()) {
                    total_elements_per_cycle += ((total_test_size / std::mem::size_of::<u64>()) / stride) as u64;
                }
            }
            let total_operations: u64 = cycle as u64 * total_elements_per_cycle;
            return runner.finish_completed(total_operations);
        }
    }
}

/// How Mem-BlockMove's, Mem-MovingInv's and Mem-Sequence's kernels read and write test memory, so a unit test can see their accesses in
/// order (TODO 99): the image a kernel leaves doesn't show which way it went. Each access goes through an `Access`, which makes it and
/// reports it to `seen`. The test's is `Direct`, whose `seen` is nothing: the accesses as written, which inline to the loop they were (the
/// release asm is the same, instruction for instruction). A unit test runs the same code by `Recorded`. Mem-MovingInv's out-of-line
/// functions are its loops by `Direct`. Mem-BlockMove's copies and Mem-Sequence's passes take the access themselves, through the dispatch
/// that picks them, so a unit test's goes the way the test's does: the test's functions are their `Direct` instances.
///
/// A unit test that runs a test function itself, to see what the function's own dispatch gives its kernels, records `Direct`
/// (`record_direct`): in a unit test build `Direct` reports to the thread's tape while one runs. The binary has no tape, and its `Direct`
/// reports nothing.
///
/// A module of its own because a symbol names an impl by the number of impls before it in its module: `Direct`'s impl here leaves the
/// symbols of the impls below, and so the asm, as they were.
mod access {
    use std::simd::u64x4;

    pub(super) trait Access: Copy {
        /// An access made: a write or a read, at `at`, of `values`.
        #[inline(always)]
        fn seen(self, _write: bool, _at: *const u64, _values: &[u64]) {}

        /// A 32 B vector read.
        #[inline(always)]
        unsafe fn read(self, p: *const u64x4) -> u64x4 {
            let v = p.read_unaligned();
            self.seen(false, p.cast(), v.as_array());
            v
        }

        /// A 32 B vector written.
        #[inline(always)]
        unsafe fn write(self, p: *mut u64x4, v: u64x4) {
            self.seen(true, p.cast_const().cast(), v.as_array());
            p.write_unaligned(v);
        }

        /// A word read.
        #[inline(always)]
        unsafe fn read_word(self, p: *const u64) -> u64 {
            let v = *p;
            self.seen(false, p, &[v]);
            v
        }

        /// A word written.
        #[inline(always)]
        unsafe fn write_word(self, p: *mut u64, v: u64) {
            self.seen(true, p.cast_const(), &[v]);
            *p = v;
        }

        /// A word read, volatile (a plain loop of them can become masked vectors).
        #[inline(always)]
        unsafe fn read_volatile(self, p: *const u64) -> u64 {
            let v = p.read_volatile();
            self.seen(false, p, &[v]);
            v
        }

        /// A word written, volatile.
        #[inline(always)]
        unsafe fn write_volatile(self, p: *mut u64, v: u64) {
            self.seen(true, p.cast_const(), &[v]);
            p.write_volatile(v);
        }
    }

    /// The test's own access: each as written, reported to no one (in a unit test build, to the thread's tape while one runs:
    /// `record_direct`).
    #[derive(Clone, Copy)]
    pub(super) struct Direct;

    #[cfg(not(test))]
    impl Access for Direct {}

    #[cfg(test)]
    impl Access for Direct {
        fn seen(self, write: bool, at: *const u64, values: &[u64]) {
            TAPE.with_borrow_mut(|tape| {
                if let Some(tape) = tape {
                    tape.seen(write, at, values)
                }
            });
        }
    }

    /// One access a kernel made: its first word, from the recorder's base, and the words it read or wrote.
    #[cfg(test)]
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(super) enum Visit {
        Read(usize, Vec<u64>),
        Write(usize, Vec<u64>),
    }

    /// The access that records each access, in order, then makes it.
    #[cfg(test)]
    #[derive(Clone, Copy)]
    pub(super) struct Recorded<'a> {
        pub(super) base: *const u64,
        pub(super) visits: &'a std::cell::RefCell<Vec<Visit>>,
    }

    #[cfg(test)]
    impl Access for Recorded<'_> {
        fn seen(self, write: bool, at: *const u64, values: &[u64]) {
            let (at, values) = ((at.addr() - self.base.addr()) / size_of::<u64>(), values.to_vec());
            self.visits.borrow_mut().push(if write { Visit::Write(at, values) } else { Visit::Read(at, values) });
        }
    }

    /// A fault a tape makes (`record_direct`): once visit `after` (from 0) is reported, word `word` from the tape's base XORed with `flip`.
    /// A read is reported once made and a write before it is made, so the fault lands after the one and before the other.
    #[cfg(test)]
    #[derive(Clone, Copy, Debug)]
    pub(super) struct Fault {
        pub(super) after: usize,
        pub(super) word: usize,
        pub(super) flip: u64,
    }

    /// What a unit test build's `Direct` reports to on a thread while a test records it: the visits, their first words from `base`, and the
    /// faults to make.
    #[cfg(test)]
    struct Tape {
        base: *mut u64,
        visits: Vec<Visit>,
        faults: Vec<Fault>,
    }

    #[cfg(test)]
    impl Tape {
        fn seen(&mut self, write: bool, at: *const u64, values: &[u64]) {
            let (at, values) = ((at.addr() - self.base.addr()) / size_of::<u64>(), values.to_vec());
            self.visits.push(if write { Visit::Write(at, values) } else { Visit::Read(at, values) });
            for fault in self.faults.iter().filter(|f| f.after + 1 == self.visits.len()) {
                // SAFETY: the test that set the fault owns the memory from `base`, the word in it
                unsafe { *self.base.add(fault.word) ^= fault.flip };
            }
        }
    }

    #[cfg(test)]
    thread_local! {
        static TAPE: std::cell::RefCell<Option<Tape>> = const { std::cell::RefCell::new(None) };
    }

    /// Runs `f`, recording each access this thread's `Direct` makes in it, its first word from `base`, and making `faults`: a unit test
    /// runs a test function in `f`, and sees what its own dispatch did, through the kernels it called (TODO 99). Returns `f`'s value and
    /// the visits.
    #[cfg(test)]
    pub(super) fn record_direct<R>(base: *mut u64, faults: &[Fault], f: impl FnOnce() -> R) -> (R, Vec<Visit>) {
        /// Ends the tape however `f` ends, so a failed test leaves none on its thread
        struct Stop;
        impl Drop for Stop {
            fn drop(&mut self) {
                TAPE.with_borrow_mut(|tape| *tape = None);
            }
        }
        TAPE.with_borrow_mut(|tape| {
            assert!(tape.is_none(), "one tape a thread at a time");
            *tape = Some(Tape { base, visits: Vec::new(), faults: faults.to_vec() });
        });
        let stop = Stop;
        let value = f();
        let visits = TAPE.with_borrow_mut(Option::take).expect("the tape `f` ran with").visits;
        drop(stop);
        (value, visits)
    }

    /// Fails at the first of `got` that isn't `want`'s, or at a visit missing or extra.
    #[cfg(test)]
    pub(super) fn assert_visits(got: &[Visit], want: &[Visit], what: &str) {
        if let Some(i) = (0..got.len().min(want.len())).find(|&i| got[i] != want[i]) {
            panic!("{what}: visit {i} is {:x?}, not {:x?} (after {:x?})", got[i], want[i], &want[i.saturating_sub(2)..i]);
        }
        assert_eq!(got.len(), want.len(), "{what}: {} visits, not {}", got.len(), want.len());
    }
}
use access::{Access, Direct};

/// One Mem-BlockMove half-chunk: the source's words `[start, end)` copied to the same offsets of the destination half, in the test's
/// direction pattern, then checked there, each word the pattern plus its index. The copies and the verify are functions of their own so
/// their loops keep every value in registers (TODO 99): in the test's function a backward copy reloaded its bound, and the verify a vector
/// constant, every iteration. A call a half-chunk.
///
/// Each walks a pointer, every access at it plus a fixed displacement. The vector copies and the verify move 16 words a step as four 32 B
/// vectors, the shape the compiler gave the inlined loops at the `x86-64-v3` baseline; the strided copies move one word a step, as written.
#[derive(Clone, Copy)]
struct BlockMoveChunk {
    src: *mut u64,
    dst: *mut u64,
    start: usize,
    end: usize,
    pattern_base: u64,
}

impl BlockMoveChunk {
    /// Word `i`'s value in either half.
    #[inline(always)]
    fn expected(self, i: usize) -> u64 {
        self.pattern_base.wrapping_add(i as u64)
    }

    /// The copy of `[start, end)` for `dirs` directions: 1 up; 2 the first half up and the second down; 4 four quarters, up, down, even
    /// words then odd, up; any other count `dirs` interleaved strided passes, each up. Each access by `access`: the test's `Direct`, or a
    /// unit test's recorder through the same dispatch and the same functions (TODO 99).
    #[inline(always)]
    unsafe fn copy<A: Access>(self, dirs: u32, access: A) {
        let (start, end) = (self.start, self.end);
        match dirs {
            1 => self.copy_up(start, end, access),
            2 => {
                let mid = start + (end - start) / 2;
                self.copy_up(start, mid, access);
                self.copy_down(mid, end, access);
            }
            4 => {
                let block = (end - start) / 4;
                for stream in 0..4 {
                    let from = start + stream * block;
                    let to = (start + (stream + 1) * block).min(end);
                    if from < to {
                        match stream {
                            1 => self.copy_down(from, to, access),
                            2 => self.copy_strided::<2, A>(from, to, 2, access),
                            _ => self.copy_up(from, to, access),
                        }
                    }
                }
            }
            dirs => self.copy_strided::<0, A>(start, end, dirs as usize, access),
        }
    }

    /// Words `[from, to)` copied up, 16 a step: four vectors read, then the four written.
    #[inline(never)]
    unsafe fn copy_up<A: Access>(self, from: usize, to: usize, access: A) {
        let (mut s, mut d) = (self.src.add(from) as *const u64, self.dst.add(from));
        for _ in 0..(to - from) / 16 {
            let v0 = access.read(s.cast());
            let v1 = access.read(s.add(4).cast());
            let v2 = access.read(s.add(8).cast());
            let v3 = access.read(s.add(12).cast());
            access.write(d.cast(), v0);
            access.write(d.add(4).cast(), v1);
            access.write(d.add(8).cast(), v2);
            access.write(d.add(12).cast(), v3);
            s = s.wrapping_add(16);
            d = d.wrapping_add(16);
        }
        for _ in 0..(to - from) % 16 {
            access.write_word(d, access.read_word(s));
            s = s.wrapping_add(1);
            d = d.wrapping_add(1);
        }
    }

    /// Words `[from, to)` copied down from the top, 16 a step, the step's four vectors from its top too; the words below the last whole
    /// step one at a time, down.
    #[inline(never)]
    unsafe fn copy_down<A: Access>(self, from: usize, to: usize, access: A) {
        let (mut s, mut d) = (self.src.add(to) as *const u64, self.dst.add(to));
        for _ in 0..(to - from) / 16 {
            s = s.wrapping_sub(16);
            d = d.wrapping_sub(16);
            let v3 = access.read(s.add(12).cast());
            let v2 = access.read(s.add(8).cast());
            let v1 = access.read(s.add(4).cast());
            let v0 = access.read(s.cast());
            access.write(d.add(12).cast(), v3);
            access.write(d.add(8).cast(), v2);
            access.write(d.add(4).cast(), v1);
            access.write(d.cast(), v0);
        }
        for _ in 0..(to - from) % 16 {
            s = s.wrapping_sub(1);
            d = d.wrapping_sub(1);
            access.write_word(d, access.read_word(s));
        }
    }

    /// Words `[from, to)` copied in `stride` passes, pass `k` the words `from + k`, `from + k + stride`, ..., each pass up. The stride is
    /// `S`, or `stride` when `S` is 0: the 4-way copy's even-then-odd quarter is a constant 2, so its accesses are fixed displacements.
    #[inline(never)]
    unsafe fn copy_strided<const S: usize, A: Access>(self, from: usize, to: usize, stride: usize, access: A) {
        let stride = if S == 0 { stride } else { S };
        debug_assert!(stride > 0, "copy_directions is at least 1");
        for first in from..(from + stride).min(to) {
            let (mut s, mut d) = (self.src.add(first) as *const u64, self.dst.add(first));
            for _ in 0..(to - first).div_ceil(stride) {
                access.write_word(d, access.read_word(s));
                s = s.wrapping_add(stride);
                d = d.wrapping_add(stride);
            }
        }
    }

    /// The source's words written, each its value: a sealed step's setup for each half-chunk, an unsealed one's once for the half. Setup,
    /// so left to the vectorizer as written: in vectors of its own, the unroller gave each of 16 stores an offset and spilled two.
    #[inline(never)]
    unsafe fn fill(self) {
        let (mut p, mut value) = (self.src.add(self.start), self.expected(self.start));
        for _ in self.start..self.end {
            *p = value;
            value = value.wrapping_add(1);
            p = p.wrapping_add(1);
        }
    }

    /// The destination's words checked: the accumulators ORed, nonzero when a word differs. Each step reads 16 words as four vectors into
    /// four vector accumulators and steps a vector of their expected values; the words past the last whole step go to a scalar accumulator.
    #[inline(never)]
    unsafe fn verify(self) -> u64 {
        let lanes = u64x4::from_array([0, 1, 2, 3]);
        let (quarter, step) = (u64x4::splat(4), u64x4::splat(16));
        let mut acc = [u64x4::splat(0); 4];
        let len = self.end - self.start;
        let mut expected = u64x4::splat(self.expected(self.start)) + lanes;
        let mut p = self.dst.add(self.start) as *const u64;
        for _ in 0..len / 16 {
            let mut e = expected;
            for (k, a) in acc.iter_mut().enumerate() {
                *a |= p.add(4 * k).cast::<u64x4>().read_unaligned() ^ e;
                e += quarter;
            }
            expected += step;
            p = p.wrapping_add(16);
        }
        let mut value = self.expected(self.start + len / 16 * 16);
        let mut tail = 0u64;
        for _ in 0..len % 16 {
            tail |= *p ^ value;
            value = value.wrapping_add(1);
            p = p.wrapping_add(1);
        }
        ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or() | tail
    }
}

/// BlockMove MultiBlock - sequential block memory moves.
#[doc = include_str!("test_fn_safety.md")]
pub unsafe fn block_move_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    let test_name = "Mem-BlockMove";

    let copy_dirs =
        config.parameter_context.as_ref().and_then(|c| c.copy_directions).expect("BlockMove requires copy_directions in parameter_context");

    let (mut runner, extent) =
        crate::test_scaffolding::TestRunner::new(blocks, thread_id, error_mode, timing, config, progress, test_name, TestAction::ReadWrite);
    // A thread with no memory has an empty extent, which has no halves
    if extent.test_size == 0 {
        return runner.finish_completed(0);
    }
    let total_test_size = extent.test_size;

    // Initialize the source half, each word the constant plus its id (`pattern::word_base`), so no two threads' words match (TODO 97)
    let pattern_base = 0xDEADBEEFCAFEBABEu64.wrapping_add(crate::pattern::word_base(thread_id));
    // Divide the extent in half: first half = source, second half = destination
    let half_size = extent.test_size / 2;
    let src_base = extent.ptr as *mut u64;
    let len = half_size / std::mem::size_of::<u64>();

    // Initialize source with pattern; a sealed step fills each source piece after its seal check instead (TODO 74)
    let sealed = runner.seal_wrap();
    if !sealed {
        BlockMoveChunk { src: src_base, dst: src_base.wrapping_add(len), start: 0, end: len, pattern_base }.fill();
        // Setup, not the test: its own record (TODO 90)
        runner.setup_done(crate::ops::Op::PatternFill, (len * std::mem::size_of::<u64>()) as u64);
    }

    loop {
        let cycle = runner.begin_cycle();
        let mut cycle_errors = 0u64;

        // Divide the extent: source (first half) → destination (second half)
        let half_size = extent.test_size / 2;
        let src_base = extent.ptr as *mut u64;
        let dst_base = src_base.add(half_size / std::mem::size_of::<u64>());

        // Half-chunks of exactly half the test's chunk, spread evenly over the source half (TODO 76); each is copied to the same offset in
        // the destination half
        let spread = runner.half_chunks(extent.test_size);
        let chunk_size_operations = spread.chunk() / std::mem::size_of::<u64>();

        for k in 0..spread.count() {
            let processed = spread.start(k) / std::mem::size_of::<u64>();
            let chunk_end = processed + chunk_size_operations;

            // The source piece and its destination, each checked, then the source filled
            runner.check_seal(spread.start(k), spread.chunk());
            runner.check_seal(half_size + spread.start(k), spread.chunk());
            halt_here!(runner, cycle_errors, (runner.bytes_processed() / (3 * std::mem::size_of::<u64>())) as u64);
            let chunk = BlockMoveChunk { src: src_base, dst: dst_base, start: processed, end: chunk_end, pattern_base };
            if sealed {
                // Setup, as the unsealed fill (TODO 90)
                runner.untimed(crate::ops::Op::PatternFill, spread.chunk() as u64, || chunk.fill());
            }

            // Copy from source to destination in the direction pattern, then verify the copy (indices from the destination half's start)
            chunk.copy(copy_dirs, Direct);
            let seen = chunk.verify();
            if seen != 0 {
                cycle_errors += rescan_words(dst_base, processed, chunk_end, test_name, seen, |i| chunk.expected(i));
            }
            // Count the half-chunk when it is done: copy (read + write) and verify (read)
            runner.add_bytes(spread.chunk() * 3);
            halt_here!(runner, cycle_errors, (runner.bytes_processed() / (3 * std::mem::size_of::<u64>())) as u64);
            runner.reseal(spread.start(k), spread.chunk());
            runner.reseal(half_size + spread.start(k), spread.chunk());

            if runner.should_halt(cycle_errors) || runner.shutdown_requested() {
                let total_operations = (runner.bytes_processed() / (3 * std::mem::size_of::<u64>())) as u64;
                return runner.finish_aborted(cycle_errors, total_operations);
            }
            // The live display, throttled inside: a cycle can be the whole test (TODO 109)
            runner.update_progress_in_cycle();
        }

        runner.commit_cycle_errors(cycle_errors);
        runner.update_progress();

        // Check timing
        if !runner.should_continue() {
            let total_operations: u64 = cycle as u64 * (total_test_size / (std::mem::size_of::<u64>() * 2)) as u64;
            return runner.finish_completed(total_operations);
        }
    }
}

// ================================================================================================
// Moving inversions (TODO 97, TODO 19's order)
// ================================================================================================

/// `pattern::ident_word`'s `x` for word id `id` under `key`: the word is `ident_mix(x)`, and word id `id + n`'s `x` is `x + n * G`, so a
/// walk carries it and adds G a word instead of multiplying.
#[inline(always)]
fn ident_x(id: u64, key: u64) -> u64 {
    id.wrapping_mul(crate::pattern::G).wrapping_add(key)
}

/// `pattern::ident_word` from its `x`.
#[inline(always)]
fn ident_mix(x: u64) -> u64 {
    x ^ (x >> 32)
}

/// `ident_mix` on every lane.
#[inline(always)]
fn ident_mix_v(x: u64x4) -> u64x4 {
    x ^ (x >> u64x4::splat(32))
}

/// `n` steps of `ident_x`'s walk, `n * G`, in every lane.
#[inline(always)]
fn ident_steps(n: usize) -> u64x4 {
    u64x4::splat((n as u64).wrapping_mul(crate::pattern::G))
}

/// The `x`s of word ids `id .. id + 4` under `key`, a lane each.
#[inline(always)]
fn ident_x_v(id: u64, key: u64) -> u64x4 {
    let g = crate::pattern::G;
    u64x4::splat(ident_x(id, key)) + u64x4::from_array([0, g, g.wrapping_mul(2), g.wrapping_mul(3)])
}

/// Words a Mem-MovingInv step covers: four vectors of four, one per accumulator.
const MOVING_INV_STEP: usize = 16;

/// One Mem-MovingInv chunk, words `[start, end)` of `base`: word `i`'s P is `ident`'s word of its id `ids + i` under `key`. Each pass is a
/// function of its own, so its loop keeps every value in registers (TODO 99): in the test's function each word reloaded `ids` and `key`
/// through the closures' references and multiplied by G. Here each pass walks a pointer, 16 words a step as four `u64x4` (the AVX2
/// baseline's width, which the compiler gave the fill and the verify), with `ident_x` carried, and a word at a time for the rest. A call a
/// pass.
#[derive(Clone, Copy)]
struct MovingInvChunk {
    base: *mut u64,
    start: usize,
    end: usize,
    ids: u64,
    key: u64,
}

impl MovingInvChunk {
    /// The chunk's whole steps, and the words past them, which go a word at a time. Those are volatile so they stay that: as plain loops
    /// the compiler folded them into masked vector loads and stores. (A chunk is whole 4 KiB granules, so a test's never has them.)
    #[inline(always)]
    fn steps(self) -> (usize, usize) {
        let len = self.end - self.start;
        (len / MOVING_INV_STEP, len % MOVING_INV_STEP)
    }

    /// Writes P over the chunk, going up.
    #[inline(never)]
    unsafe fn fill(self) {
        self.fill_by(Direct)
    }

    /// `fill`'s loop, each access by `access`: `Direct` for `fill`, a recorder for a unit test (TODO 99). `pass_by` and `verify_by` are the
    /// same for theirs.
    #[inline(always)]
    unsafe fn fill_by<A: Access>(self, access: A) {
        let MovingInvChunk { base, start, ids, key, .. } = self;
        let (steps, rest) = self.steps();
        let (q1, q2, q3, step) = (ident_steps(4), ident_steps(8), ident_steps(12), ident_steps(MOVING_INV_STEP));
        let mut x = ident_x_v(ids.wrapping_add(start as u64), key);
        let mut p = base.add(start);
        for _ in 0..steps {
            let v = p as *mut u64x4;
            access.write(v, ident_mix_v(x));
            access.write(v.add(1), ident_mix_v(x + q1));
            access.write(v.add(2), ident_mix_v(x + q2));
            access.write(v.add(3), ident_mix_v(x + q3));
            x += step;
            p = p.wrapping_add(MOVING_INV_STEP);
        }
        let mut x = ident_x(ids.wrapping_add((start + steps * MOVING_INV_STEP) as u64), key);
        for _ in 0..rest {
            access.write_volatile(p, ident_mix(x));
            x = x.wrapping_add(crate::pattern::G);
            p = p.wrapping_add(1);
        }
    }

    /// A read-then-write pass: going up (`UP`), each word checked as P and written ~P; going down, checked as ~P and written P. Down starts
    /// with the words past the whole steps, from the top, then takes the steps from the top, their vectors from the top. Returns the
    /// differences ORed, in four accumulators as every verify keeps them.
    #[inline(never)]
    unsafe fn pass<const UP: bool>(self) -> u64 {
        self.pass_by::<UP, Direct>(Direct)
    }

    #[inline(always)]
    unsafe fn pass_by<const UP: bool, A: Access>(self, access: A) -> u64 {
        let MovingInvChunk { base, start, end, ids, key } = self;
        let (steps, rest) = self.steps();
        let whole = start + steps * MOVING_INV_STEP;
        let (q1, q2, q3, step) = (ident_steps(4), ident_steps(8), ident_steps(12), ident_steps(MOVING_INV_STEP));
        let ones = u64x4::splat(!0);
        let mut acc = [u64x4::splat(0); 4];
        let mut tail = 0u64;
        if UP {
            let mut x = ident_x_v(ids.wrapping_add(start as u64), key);
            let mut p = base.add(start);
            for _ in 0..steps {
                let v = p as *mut u64x4;
                let xs = [x, x + q1, x + q2, x + q3];
                for (k, a) in acc.iter_mut().enumerate() {
                    let e = ident_mix_v(xs[k]);
                    *a |= access.read(v.add(k)) ^ e;
                    access.write(v.add(k), e ^ ones);
                }
                x += step;
                p = p.wrapping_add(MOVING_INV_STEP);
            }
            let mut x = ident_x(ids.wrapping_add(whole as u64), key);
            for _ in 0..rest {
                let e = ident_mix(x);
                tail |= access.read_volatile(p) ^ e;
                access.write_volatile(p, !e);
                x = x.wrapping_add(crate::pattern::G);
                p = p.wrapping_add(1);
            }
        } else {
            let mut x = ident_x(ids.wrapping_add(end as u64), key);
            let mut p = base.wrapping_add(end);
            for _ in 0..rest {
                x = x.wrapping_sub(crate::pattern::G);
                p = p.wrapping_sub(1);
                let e = ident_mix(x);
                tail |= access.read_volatile(p) ^ !e;
                access.write_volatile(p, e);
            }
            let mut x = ident_x_v(ids.wrapping_add(whole as u64), key);
            for _ in 0..steps {
                x -= step;
                p = p.wrapping_sub(MOVING_INV_STEP);
                let v = p as *mut u64x4;
                let xs = [x, x + q1, x + q2, x + q3];
                for (k, a) in acc.iter_mut().enumerate().rev() {
                    let e = ident_mix_v(xs[k]);
                    *a |= access.read(v.add(k)) ^ (e ^ ones);
                    access.write(v.add(k), e);
                }
            }
        }
        ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or() | tail
    }

    /// The last pass: each word checked as P, going up. Returns the differences ORed.
    #[inline(never)]
    unsafe fn verify(self) -> u64 {
        self.verify_by(Direct)
    }

    #[inline(always)]
    unsafe fn verify_by<A: Access>(self, access: A) -> u64 {
        let MovingInvChunk { base, start, ids, key, .. } = self;
        let (steps, rest) = self.steps();
        let (q1, q2, q3, step) = (ident_steps(4), ident_steps(8), ident_steps(12), ident_steps(MOVING_INV_STEP));
        let mut acc = [u64x4::splat(0); 4];
        let mut x = ident_x_v(ids.wrapping_add(start as u64), key);
        let mut p = base.add(start) as *const u64;
        for _ in 0..steps {
            let v = p as *const u64x4;
            let xs = [x, x + q1, x + q2, x + q3];
            for (k, a) in acc.iter_mut().enumerate() {
                *a |= access.read(v.add(k)) ^ ident_mix_v(xs[k]);
            }
            x += step;
            p = p.wrapping_add(MOVING_INV_STEP);
        }
        let mut tail = 0u64;
        let mut x = ident_x(ids.wrapping_add((start + steps * MOVING_INV_STEP) as u64), key);
        for _ in 0..rest {
            tail |= access.read_volatile(p) ^ ident_mix(x);
            x = x.wrapping_add(crate::pattern::G);
            p = p.wrapping_add(1);
        }
        ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or() | tail
    }
}

/// The cold path of a read-then-write pass's failed check (Mem-Sequence's `RW`, Mem-MovingInv's middle passes). The pass kept no copy of
/// what it read, so first rescan what it wrote, `wrote`: a cell that didn't take the write shows. If every word holds it, the word that
/// read wrong may be a cell stuck at the value the pass then wrote over it, which it holds fine (the review): so write back what was read,
/// flush it to DRAM, and rescan for that. A cell stuck shows; a read that went wrong doesn't (not reproduced). Returns the errors, and
/// whether the chunk now holds `read`: the caller writes `wrote` again to go on, except under halt, which keeps what it found.
#[cold]
#[inline(never)]
unsafe fn rescan_read_write(
    ptr: *mut u64, range: std::ops::Range<usize>, test_name: &str, seen: u64, label: &str, read: &dyn Fn(usize) -> u64,
    wrote: &dyn Fn(usize) -> u64,
) -> (u64, bool) {
    let (start, end) = (range.start, range.end);
    if !crate::pattern::rescan_enabled() {
        return (unlocalised(found_by(test_name), format_args!("in idx {start}..{end} ({label})"), seen), false);
    }
    let mut scan = Rescan::for_test(ptr, test_name).seen(seen);
    for idx in start..end {
        scan.word(idx, wrote(idx));
    }
    if scan.found() > 0 {
        return (scan.finish(format_args!("in idx {start}..{end} ({label}: what it wrote, rescanned)")), false);
    }
    for idx in start..end {
        std::ptr::write_volatile(ptr.add(idx), read(idx));
    }
    // SAFETY: the CPU gate requires CLFLUSHOPT, and the chunk is whole lines of the extent
    flush_range_to_dram(ptr.add(start) as *const u8, (end - start) * std::mem::size_of::<u64>(), 64);
    for idx in start..end {
        scan.word(idx, read(idx));
    }
    (
        scan.finish(format_args!(
            "in idx {start}..{end} ({label}: what it wrote held, so what it read was written back, \
        flushed and rescanned)"
        )),
        true,
    )
}

/// Mem-MovingInv: memtest86's moving inversions, a March X over each chunk. The chunk is written with P going up; then each word is read as
/// P and written as ~P going up; then read as ~P and written as P going down; then read as P. So every word is checked just before it is
/// overwritten, while the words below it hold one value and those above the other: a write that disturbs other cells, or lands at another
/// address, shows. Chunks are twice the L3 by default, so each pass reaches DRAM and moves through its rows.
///
/// P is `ident`'s word of each word's id (`pattern::word_base`) under a key per step and cycle: position-unique, and new every cycle. The
/// read-then-write passes keep no copy of what a word read, so their failed checks go to `rescan_read_write`. The last pass only reads, and
/// its rescan is every verify's.
#[doc = include_str!("test_fn_safety.md")]
pub unsafe fn moving_inversions_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    let test_name = "Mem-MovingInv";
    let (mut runner, extent) =
        crate::test_scaffolding::TestRunner::new(blocks, thread_id, error_mode, timing, config, progress, test_name, TestAction::ReadWrite);
    let base = extent.ptr as *mut u64;
    // Word i's id is ids + i: the span holds fewer than 2^40 words, so the add is the OR
    let ids = crate::pattern::word_base(thread_id);
    // Words written or read a chunk: a write, two reads and writes, a read
    const PASSES: usize = 6;
    let ops = |runner: &crate::test_scaffolding::TestRunner| (runner.bytes_processed() / std::mem::size_of::<u64>()) as u64;

    loop {
        let cycle = runner.begin_cycle();
        let mut cycle_errors = 0u64;
        let key = crate::pattern::fmix(config.epoch.key().wrapping_add(u64::from(cycle)));
        let p = |i: usize| crate::pattern::ident_word(ids + i as u64, key);
        let not_p = |i: usize| !p(i);

        // Chunks of exactly the test's size, spread evenly over the extent (TODO 76)
        let spread = runner.chunks(extent.test_size);
        let words = spread.chunk() / std::mem::size_of::<u64>();
        for k in 0..spread.count() {
            let start = spread.start(k) / std::mem::size_of::<u64>();
            let end = start + words;
            runner.check_seal(spread.start(k), spread.chunk());
            halt_here!(runner, cycle_errors, ops(&runner));

            let chunk = MovingInvChunk { base, start, end, ids, key };
            chunk.fill();
            let seen = chunk.pass::<true>();
            if seen != 0 {
                let (errors, rewrote) = rescan_read_write(base, start..end, test_name, seen, "up: P read, ~P written", &p, &not_p);
                cycle_errors += errors;
                halt_here!(runner, cycle_errors, ops(&runner));
                if rewrote {
                    (start..end).for_each(|i| *base.add(i) = not_p(i));
                }
            }
            let seen = chunk.pass::<false>();
            if seen != 0 {
                let (errors, rewrote) = rescan_read_write(base, start..end, test_name, seen, "down: ~P read, P written", &not_p, &p);
                cycle_errors += errors;
                halt_here!(runner, cycle_errors, ops(&runner));
                if rewrote {
                    (start..end).for_each(|i| *base.add(i) = p(i));
                }
            }
            let seen = chunk.verify();
            if seen != 0 {
                cycle_errors += rescan_words_in(base, start, end, test_name, seen, "P read", p);
            }

            // Count the chunk when it is done; overlaps count each time
            runner.add_bytes(spread.chunk() * PASSES);
            halt_here!(runner, cycle_errors, ops(&runner));
            runner.reseal(spread.start(k), spread.chunk());
            if runner.should_halt(cycle_errors) || runner.shutdown_requested() {
                return runner.finish_aborted(cycle_errors, ops(&runner));
            }
            // The live display, throttled inside: a cycle can be the whole test (TODO 109)
            runner.update_progress_in_cycle();
        }

        runner.commit_cycle_errors(cycle_errors);
        runner.update_progress();
        if !runner.should_continue() {
            return runner.finish_completed(ops(&runner));
        }
    }
}

// ================================================================================================
// Protected victims: modulo-X (TODO 97)
// ================================================================================================

/// Mem-ModuloX's spacing: one victim line in every `MODULO_X`, memtest86's 20.
const MODULO_X: usize = 20;
/// The aggressor passes over a chunk between writing its victims and checking them.
const MODULO_PASSES: usize = 2;

/// Mem-ModuloX's victims and aggressors in lines `[start, end)` of the extent (line `l` from the extent's start): line `l` is a victim when
/// `l % MODULO_X == offset`. Calls `victim(line)` for each victim and `aggressors(lines)` for each run of the lines between them, so
/// neither has a branch a line.
#[inline(always)]
fn modulo_lines(
    start: usize, end: usize, offset: usize, mut victim: impl FnMut(usize), mut aggressors: impl FnMut(std::ops::Range<usize>),
) {
    let mut group = start / MODULO_X * MODULO_X;
    while group < end {
        let v = group + offset;
        let before = start.max(group)..end.min(v);
        let after = start.max(v + 1)..end.min(group + MODULO_X);
        if !before.is_empty() {
            aggressors(before);
        }
        if (start..end).contains(&v) {
            victim(v);
        }
        if !after.is_empty() {
            aggressors(after);
        }
        group += MODULO_X;
    }
}

/// Words from one Mem-ModuloX victim to the next.
const MODULO_APART: usize = MODULO_X * LINE_WORDS;

/// One Mem-ModuloX chunk, lines `[start, end)` of `base`: the victims and aggressors of `modulo_lines`, word `i`'s P `ident`'s word of its
/// id `ids + i` under `key`. The victims' write, the aggressors' pass and the victims' check are functions of their own, so their loops
/// keep every value in registers (TODO 99): in the test's function each aggressor store redid its run's bounds, and the victims' loops
/// reloaded G and their offsets. Each walks a pointer, a line as two `u64x4` (the AVX2 baseline's width, which the compiler gave them),
/// with `ident_x` carried. A call a pass.
#[derive(Clone, Copy)]
struct ModuloChunk {
    base: *mut u64,
    start: usize,
    end: usize,
    offset: usize,
    ids: u64,
    key: u64,
}

impl ModuloChunk {
    /// The first victim line at or after `start`, and the victims from it to `end`.
    #[inline(always)]
    fn victims(self) -> (usize, usize) {
        let first = self.start + (self.offset + MODULO_X - self.start % MODULO_X) % MODULO_X;
        (first, self.end.saturating_sub(first).div_ceil(MODULO_X))
    }

    /// The `x`s of line `line`'s first four words.
    #[inline(always)]
    fn line_x(self, line: usize) -> u64x4 {
        ident_x_v(self.ids.wrapping_add((line * LINE_WORDS) as u64), self.key)
    }

    /// Writes P over each victim line, going up: the first alone if their count is odd, then two a step.
    #[inline(never)]
    unsafe fn write_victims(self) {
        let (first, victims) = self.victims();
        let (half, apart, step) = (ident_steps(4), ident_steps(MODULO_APART), ident_steps(2 * MODULO_APART));
        let mut x = self.line_x(first);
        let mut p = self.base.wrapping_add(first * LINE_WORDS);
        if victims % 2 == 1 {
            let v = p as *mut u64x4;
            v.write_unaligned(ident_mix_v(x));
            v.add(1).write_unaligned(ident_mix_v(x + half));
            x += apart;
            p = p.wrapping_add(MODULO_APART);
        }
        for _ in 0..victims / 2 {
            let (v, w) = (p as *mut u64x4, p.add(MODULO_APART) as *mut u64x4);
            v.write_unaligned(ident_mix_v(x));
            v.add(1).write_unaligned(ident_mix_v(x + half));
            w.write_unaligned(ident_mix_v(x + apart));
            w.add(1).write_unaligned(ident_mix_v(x + apart + half));
            x += step;
            p = p.wrapping_add(2 * MODULO_APART);
        }
    }

    /// One aggressor pass: ~P over every line but the victims, going up, in `modulo_lines`'s order. Round 2's loop, inlined into the test
    /// and left to the compiler: written as a walk of its own (u64x4, a pointer, the pattern stepped), every value in registers, the test
    /// ran 7% slower; with this loop it runs 3% faster than round 2 (TODO 99 round 3b; the cause is unmeasured).
    #[inline(always)]
    unsafe fn aggress(self) {
        let ModuloChunk { base, start, end, offset, ids, key } = self;
        modulo_lines(
            start,
            end,
            offset,
            |_| {},
            |lines| {
                for i in lines.start * LINE_WORDS..lines.end * LINE_WORDS {
                    *base.add(i) = !crate::pattern::ident_word(ids + i as u64, key);
                }
            },
        );
    }

    /// Checks each victim line for P, going up: the first alone if their count is odd, then two a step, a vector each into the four
    /// accumulators. Returns the differences ORed.
    #[inline(never)]
    unsafe fn verify_victims(self) -> u64 {
        let (first, victims) = self.victims();
        let (half, apart, step) = (ident_steps(4), ident_steps(MODULO_APART), ident_steps(2 * MODULO_APART));
        let mut acc = [u64x4::splat(0); 4];
        let mut x = self.line_x(first);
        let mut p = self.base.wrapping_add(first * LINE_WORDS) as *const u64;
        if victims % 2 == 1 {
            let v = p as *const u64x4;
            acc[0] |= v.read_unaligned() ^ ident_mix_v(x);
            acc[1] |= v.add(1).read_unaligned() ^ ident_mix_v(x + half);
            x += apart;
            p = p.wrapping_add(MODULO_APART);
        }
        for _ in 0..victims / 2 {
            let (v, w) = (p as *const u64x4, p.add(MODULO_APART) as *const u64x4);
            acc[0] |= v.read_unaligned() ^ ident_mix_v(x);
            acc[1] |= v.add(1).read_unaligned() ^ ident_mix_v(x + half);
            acc[2] |= w.read_unaligned() ^ ident_mix_v(x + apart);
            acc[3] |= w.add(1).read_unaligned() ^ ident_mix_v(x + apart + half);
            x += step;
            p = p.wrapping_add(2 * MODULO_APART);
        }
        ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or()
    }
}

/// Mem-ModuloX: memtest86's modulo-20, protected victims. In each chunk one line in every `MODULO_X` is a victim: it is written with P,
/// then every other line is written with ~P, `MODULO_PASSES` times over the chunk, then the victims are read. So a victim holds still while
/// the lines around it are written again and again: a write that disturbs other cells, or lands at a victim's address, shows. Lines, not
/// words: the cache writes whole lines back. The offset moves on a line each cycle, from one each step picks, so every line is a victim in
/// turn. P is `ident`'s word of each word's id under a key per step and cycle, as in Mem-MovingInv.
#[doc = include_str!("test_fn_safety.md")]
pub unsafe fn modulo_x_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    let test_name = "Mem-ModuloX";
    let (mut runner, extent) =
        crate::test_scaffolding::TestRunner::new(blocks, thread_id, error_mode, timing, config, progress, test_name, TestAction::ReadWrite);
    let base = extent.ptr as *mut u64;
    // Word i's id is ids + i: the span holds fewer than 2^40 words, so the add is the OR
    let ids = crate::pattern::word_base(thread_id);
    let first_offset = (crate::pattern::fmix(config.epoch.key()) % MODULO_X as u64) as usize;
    let ops = |runner: &crate::test_scaffolding::TestRunner| (runner.bytes_processed() / std::mem::size_of::<u64>()) as u64;

    loop {
        let cycle = runner.begin_cycle();
        let mut cycle_errors = 0u64;
        let key = crate::pattern::fmix(config.epoch.key().wrapping_add(u64::from(cycle)));
        let offset = (first_offset + cycle as usize - 1) % MODULO_X;
        let p = |i: usize| crate::pattern::ident_word(ids + i as u64, key);

        // Chunks of exactly the test's size, spread evenly over the extent (TODO 76)
        let spread = runner.chunks(extent.test_size);
        for k in 0..spread.count() {
            let (start, end) = (spread.start(k) / 64, (spread.start(k) + spread.chunk()) / 64);
            runner.check_seal(spread.start(k), spread.chunk());
            halt_here!(runner, cycle_errors, ops(&runner));

            let chunk = ModuloChunk { base, start, end, offset, ids, key };
            chunk.write_victims();
            for _ in 0..MODULO_PASSES {
                chunk.aggress();
            }
            let seen = chunk.verify_victims();
            if seen != 0 {
                cycle_errors += if crate::pattern::rescan_enabled() {
                    let mut scan = Rescan::for_test(base, test_name).seen(seen);
                    modulo_lines(
                        start,
                        end,
                        offset,
                        |v| {
                            let words: [u64; LINE_WORDS] = std::array::from_fn(|j| p(v * LINE_WORDS + j));
                            scan.line(v * LINE_WORDS, &words);
                        },
                        |_| {},
                    );
                    scan.finish(format_args!("in idx {}..{} (victim lines {offset} mod {MODULO_X})", start * LINE_WORDS, end * LINE_WORDS))
                } else {
                    unlocalised(
                        found_by(test_name),
                        format_args!("in idx {}..{} (victim lines {offset} mod {MODULO_X})", start * LINE_WORDS, end * LINE_WORDS),
                        seen,
                    )
                };
            }

            // Count the chunk when it is done: the victims written and read, the rest written each pass; overlaps count each time
            let victims = spread.chunk() / MODULO_X;
            runner.add_bytes(2 * victims + MODULO_PASSES * (spread.chunk() - victims));
            halt_here!(runner, cycle_errors, ops(&runner));
            runner.reseal(spread.start(k), spread.chunk());
            if runner.should_halt(cycle_errors) || runner.shutdown_requested() {
                return runner.finish_aborted(cycle_errors, ops(&runner));
            }
            // The live display, throttled inside: a cycle can be the whole test (TODO 109)
            runner.update_progress_in_cycle();
        }

        runner.commit_cycle_errors(cycle_errors);
        runner.update_progress();
        if !runner.should_continue() {
            return runner.finish_completed(ops(&runner));
        }
    }
}

// ============================================================================
// Phased Test Implementations (run_phased_test harness)
// ============================================================================
//
// These use the run_phased_test harness for zero-cost orchestration of
// init → test × N → verify × M phases. Replaces duplicated boilerplate.
//
// Key improvements over v1 manual-loop tests:
// - Mode 2 is a real evolving chain (not a static seed), restarted per 4 KiB page
// - Parameter field correctly interpreted (stride, subblocks, page stride)
// - All tests use u64 lanes (v1 MirrorMove i32 removed)
// - Strided access support for SimpleTest
// - Configurable test_reps, verify_reps, write_read_cycles

use crate::config::MirrorMode;
use crate::pattern_gen;
use crate::pattern_gen::{LINE_WORDS, PAGE_WORDS};
use crate::test_harness::{ChunkCtx, run_phased_test};

// ─── Line patterns: modes 2 and 20 (TODO 76) ─────────────────────────────────
//
// Both write each 64 B line as `seed + j * step`. Mode 2 takes seed and step from TM5's chain, restarted at every 4 KiB page; mode 20
// hashes them from the line's address. Either way a word depends only on its address, so chunks may overlap and start on any page. These
// walks are each mode's definition for its rescan and the tests' reference image (`numbered_mode_image`); the writes and verifies are each
// width's (`simple_simd_loops!`), which SimpleV2 runs seeded with the cycle and Bench-Init/Verify with cycle 0, so a later Bench-Verify can
// check what Bench-Init wrote (TODO 99).

/// Mode 2 for one thread and cycle.
#[derive(Clone, Copy)]
struct Mode2 {
    thread_id: usize,
    cycle: u32,
    param0: u64,
    param1: u64,
}

impl Mode2 {
    /// Calls `line(word_offset, expected)` for each line of words `[start, end)` of `ptr`, which are whole 4 KiB pages.
    #[inline(always)]
    unsafe fn walk(self, ptr: *const u64, start: usize, end: usize, mut line: impl FnMut(usize, [u64; LINE_WORDS])) {
        debug_assert!(start.is_multiple_of(PAGE_WORDS) && end.is_multiple_of(PAGE_WORDS), "mode 2 needs whole pages: {start}..{end}");
        let mut page = start;
        while page < end {
            let (mut seed, mut step) = pattern_gen::mode2_page_start(ptr.add(page) as usize, self.thread_id, self.cycle);
            for offset in (page..page + PAGE_WORDS).step_by(LINE_WORDS) {
                line(offset, pattern_gen::line_words(seed, step));
                (seed, step) = pattern_gen::mode2_evolve(seed, step, self.param0, self.param1);
            }
            page += PAGE_WORDS;
        }
    }

    #[cold]
    #[inline(never)]
    unsafe fn rescan(self, ptr: *const u64, start: usize, end: usize, test_name: &str, seen: u64) -> u64 {
        if !crate::pattern::rescan_enabled() {
            return unlocalised(found_by(test_name), format_args!("in idx {start}..{end}"), seen);
        }
        let mut scan = Rescan::for_test(ptr, test_name).seen(seen);
        self.walk(ptr, start, end, |offset, words| scan.line(offset, &words));
        scan.finish(format_args!("in idx {start}..{end}"))
    }
}

/// Mode 20 for one thread and cycle.
#[derive(Clone, Copy)]
struct Mode20 {
    key: u64,
}

impl Mode20 {
    fn new(thread_id: usize, cycle: u32, param0: u64, param1: u64) -> Self {
        Self { key: pattern_gen::mode20_key(thread_id, cycle, param0, param1) }
    }

    /// Calls `line(word_offset, expected)` for each line of words `[start, end)` of `ptr`.
    #[inline(always)]
    unsafe fn walk(self, ptr: *const u64, start: usize, end: usize, mut line: impl FnMut(usize, [u64; LINE_WORDS])) {
        debug_assert!(start.is_multiple_of(LINE_WORDS) && end.is_multiple_of(LINE_WORDS), "mode 20 needs whole lines: {start}..{end}");
        for offset in (start..end).step_by(LINE_WORDS) {
            let (seed, step) = pattern_gen::mode20_line(ptr.add(offset) as usize, self.key);
            line(offset, pattern_gen::line_words(seed, step));
        }
    }

    #[cold]
    #[inline(never)]
    unsafe fn rescan(self, ptr: *const u64, start: usize, end: usize, test_name: &str, seen: u64) -> u64 {
        if !crate::pattern::rescan_enabled() {
            return unlocalised(found_by(test_name), format_args!("in idx {start}..{end}"), seen);
        }
        let mut scan = Rescan::for_test(ptr, test_name).seen(seen);
        self.walk(ptr, start, end, |offset, words| scan.line(offset, &words));
        scan.finish(format_args!("in idx {start}..{end}"))
    }
}

/// The bus beat mode 30 flips at: the transfer width (`beat=`, else the DIMMs' SMBIOS memory type, `crate::pattern::transfer_beat`), or
/// DDR5's 32 bits when neither gives one, as mode 30 always has (the native `switch` alternates 64 and 32 there instead).
fn bus_beat() -> pattern_gen::BusBeat {
    // The run's, resolved once a run, whose warning says what mode 30 assumes without one
    crate::pattern::transfer_beat().unwrap_or(pattern_gen::BusBeat::Bits32)
}

/// Mode 30 for one thread and cycle: the bus-flip lines (`pattern_gen::mode30_line`).
#[derive(Clone, Copy)]
struct Mode30 {
    key: u64,
    beat: pattern_gen::BusBeat,
}

/// Runs `$body` with `$line` the line function (`*const u64` to the line's words) for `$mode30`'s beat, matched once outside the body, so a
/// loop in it is compiled per beat with no branch on it.
macro_rules! with_mode30_line {
    ($mode30:expr, |$line:ident| $body:block) => {{
        let key = $mode30.key;
        match $mode30.beat {
            pattern_gen::BusBeat::Bits12 => {
                let $line = |line: *const u64| pattern_gen::mode30_line(line as usize, key, pattern_gen::BusBeat::Bits12);
                $body
            }
            pattern_gen::BusBeat::Bits16 => {
                let $line = |line: *const u64| pattern_gen::mode30_line(line as usize, key, pattern_gen::BusBeat::Bits16);
                $body
            }
            pattern_gen::BusBeat::Bits24 => {
                let $line = |line: *const u64| pattern_gen::mode30_line(line as usize, key, pattern_gen::BusBeat::Bits24);
                $body
            }
            pattern_gen::BusBeat::Bits32 => {
                let $line = |line: *const u64| pattern_gen::mode30_line(line as usize, key, pattern_gen::BusBeat::Bits32);
                $body
            }
            pattern_gen::BusBeat::Bits64 => {
                let $line = |line: *const u64| pattern_gen::mode30_line(line as usize, key, pattern_gen::BusBeat::Bits64);
                $body
            }
        }
    }};
}

impl Mode30 {
    fn new(thread_id: usize, cycle: u32, param0: u64, param1: u64) -> Self {
        Self { key: pattern_gen::mode20_key(thread_id, cycle, param0, param1), beat: bus_beat() }
    }

    /// Calls `line(word_offset, expected)` for each line of words `[start, end)` of `ptr`.
    #[inline(always)]
    unsafe fn walk(self, ptr: *const u64, start: usize, end: usize, mut line: impl FnMut(usize, [u64; LINE_WORDS])) {
        debug_assert!(start.is_multiple_of(LINE_WORDS) && end.is_multiple_of(LINE_WORDS), "mode 30 needs whole lines: {start}..{end}");
        with_mode30_line!(self, |expected| {
            for offset in (start..end).step_by(LINE_WORDS) {
                line(offset, expected(ptr.add(offset)));
            }
        })
    }

    #[cold]
    #[inline(never)]
    unsafe fn rescan(self, ptr: *const u64, start: usize, end: usize, test_name: &str, seen: u64) -> u64 {
        if !crate::pattern::rescan_enabled() {
            return unlocalised(found_by(test_name), format_args!("in idx {start}..{end}"), seen);
        }
        let mut scan = Rescan::for_test(ptr, test_name).seen(seen);
        self.walk(ptr, start, end, |offset, words| scan.line(offset, &words));
        scan.finish(format_args!("in idx {start}..{end}"))
    }
}

/// Verify for the per-word patterns (modes 0, 1, 10, 11, 13): XOR each word with `expected(idx)` and OR into 4 accumulators, then count and
/// log in a cold rescan only if one is set. A per-word branch and `log::error!` kept the log's arguments spilled to the stack on every
/// word, and cost Bench-Verify-TM5-0 30% when the harness around it changed (TODO 76).
// Test-only since TODO 99 round 3 (the kernels have their own): the tests' reference
#[cfg(test)]
#[inline(always)]
unsafe fn verify_words(ptr: *const u64, start: usize, end: usize, test_name: &str, expected: impl Fn(usize) -> u64 + Copy) -> u64 {
    verify_words_in(ptr, start, end, test_name, "", expected)
}

/// As `verify_words`, a failed check's record naming the region's `label` too (`rescan_words_in`).
#[cfg(test)]
#[inline(always)]
unsafe fn verify_words_in(
    ptr: *const u64, start: usize, end: usize, test_name: &str, label: &str, expected: impl Fn(usize) -> u64 + Copy,
) -> u64 {
    let mut acc = [0u64; 4];
    let mut idx = start;
    while idx + 4 <= end {
        for (k, a) in acc.iter_mut().enumerate() {
            *a |= *ptr.add(idx + k) ^ expected(idx + k);
        }
        idx += 4;
    }
    while idx < end {
        acc[0] |= *ptr.add(idx) ^ expected(idx);
        idx += 1;
    }
    let seen = (acc[0] | acc[1]) | (acc[2] | acc[3]);
    if seen == 0 {
        return 0;
    }
    rescan_words_in(ptr, start, end, test_name, seen, label, expected)
}

/// ORs the differences of words `start, start + stride, ...` below `end` into the 4 accumulators, 4 strides per step (TODO 89): the strided
/// twin of `verify_words`'s loop, for walks over a chunk that stays in cache (Mem-CacheBust's 1 MiB, Mem-Stride's 2 MiB), where the loop is
/// the limit. The caller checks them once and rescans on a hit. Measured on the dev box (2026-10-06): CacheBust 12% and Mem-Stride 5%
/// faster than one load per step.
#[inline(always)]
unsafe fn accumulate_stride_4(
    acc: &mut [u64; 4], ptr: *const u64, start: usize, end: usize, stride: usize, expected: impl Fn(usize) -> u64 + Copy,
) {
    let mut idx = start;
    while idx + 3 * stride < end {
        for (k, a) in acc.iter_mut().enumerate() {
            let at = idx + k * stride;
            *a |= *ptr.add(at) ^ expected(at);
        }
        idx += 4 * stride;
    }
    while idx < end {
        acc[0] |= *ptr.add(idx) ^ expected(idx);
        idx += stride;
    }
}

// ─── The cold path of every verify (TODO 27's second tier) ──────────────────────────────────────
//
// A verify ORs each word's difference into accumulators and branches once per chunk: the first tier, unchanged. When an accumulator is set,
// the region is rescanned before anything overwrites or reseals it. Each bad word is logged with its index, address, expected and actual
// values and their XOR, and the first few are reread: volatile loads, so each is a real load, then once more after flushing the word's
// line. A reread that still sees the wrong value may be reading a cached copy of a bad read, so neither result locates the fault; they are
// reported as seen. A rescan that finds every word right reports the check as not reproduced, and it still counts one error: the check saw
// a difference. `rescan=off` skips all of it and counts one error a failed check.

/// Bad words a rescan logs.
const RESCAN_LOGGED: u64 = 10;
/// Bad words a rescan rereads, and the rereads of each before the one after the flush.
const REREAD_WORDS: u64 = 4;
const REREADS: u32 = 4;
/// Rescans a test rereads in, so a run full of errors doesn't slow to the rereads' pace.
const REREAD_RESCANS: u32 = 16;

/// This thread's failed checks in the current test, for its `TestStats` (TODO 27).
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct RescanCounts {
    /// Checks that found a difference.
    pub alarms: u64,
    /// Of those, the ones whose rescan found every word right.
    pub not_reproduced: u64,
    /// Rescans that have reread, against `REREAD_RESCANS`.
    rereading: u32,
}

thread_local! {
    static RESCANS: std::cell::Cell<RescanCounts> =
        const { std::cell::Cell::new(RescanCounts { alarms: 0, not_reproduced: 0, rereading: 0 }) };
    /// This thread's failing bits since the last take: the worker sends them with each item's result (`thread_pool`)
    static BITS: std::cell::RefCell<crate::failing_bits::CheckBits> = std::cell::RefCell::default();
}

/// Starts a test's counts afresh (`TestRunner::new`), its failing bits too.
pub(crate) fn reset_rescan_counts() {
    RESCANS.with(|c| c.set(RescanCounts::default()));
    BITS.with_borrow_mut(|b| *b = Default::default());
}

/// This thread's failing bits since the last take or reset, leaving none.
pub(crate) fn take_failing_bits() -> crate::failing_bits::CheckBits {
    BITS.with_borrow_mut(std::mem::take)
}

/// A failed check's bits, the test's own (`count`) or the seal's.
fn note_bits(count: bool, bits: &crate::failing_bits::FailingBits) {
    BITS.with_borrow_mut(|b| if count { b.test.add(bits) } else { b.seal.add(bits) });
}

/// This thread's counts since the last reset.
pub(crate) fn rescan_counts() -> RescanCounts {
    RESCANS.with(|c| c.get())
}

fn found_by(test_name: &str) -> String {
    crate::error_context::found_by(test_name)
}

/// One rescan of a region a check found a difference in.
pub(crate) struct Rescan {
    ptr: *const u64,
    /// The start of each log line: who found it, and where in the run.
    lead: String,
    found: u64,
    reread: bool,
    /// The check's differences ORed over the region: which bits differed somewhere. The rescan's bad words are compared with it, so bits
    /// the check saw and the rescan didn't are kept.
    seen: u64,
    /// The rescan's bad words' differences, ORed
    found_xor: u64,
    /// In the test's alarms and not-reproduced counts (not the seal's own checks)
    count: bool,
    /// The first bad words, reread once the scan is done: a flush in mid-scan would make the rest of their line a fresh read
    suspects: [(usize, u64); REREAD_WORDS as usize],
    /// The bad words' bits, by the way each went
    words: crate::failing_bits::WordTally,
    /// The rescan's lines, its bad words', its rereads' and its record's, logged as one record when it finishes (`finish`): one take of
    /// the log file's lock and the console's a failed check, not one a line (TODO 105). Each line keeps its own prefix there
    /// (`logfile::prefixed`), so the log reads as it did.
    lines: String,
}

/// Adds a line to a rescan's `lines`
fn push_line(lines: &mut String, line: std::fmt::Arguments) {
    use std::fmt::Write;
    if !lines.is_empty() {
        lines.push('\n');
    }
    let _ = lines.write_fmt(line);
}

impl Rescan {
    /// A test's rescan, counted in its alarms.
    pub(crate) fn for_test(ptr: *const u64, test_name: &str) -> Self {
        Self::begin(ptr, found_by(test_name), true)
    }

    /// A rescan whose log lines start with `lead`; `count` puts it in the test's alarms (the seal's checks count apart, as seal errors).
    pub(crate) fn begin(ptr: *const u64, lead: String, count: bool) -> Self {
        crate::timeline::failed_check(count);
        let reread = RESCANS.with(|c| {
            let mut n = c.get();
            n.alarms += u64::from(count);
            c.set(n);
            n.rereading < REREAD_RESCANS
        });
        Rescan {
            ptr,
            lead,
            found: 0,
            reread,
            seen: 0,
            found_xor: 0,
            count,
            suspects: [(0, 0); REREAD_WORDS as usize],
            words: Default::default(),
            lines: String::new(),
        }
    }

    /// The bad words found so far.
    pub(crate) fn found(&self) -> u64 {
        self.found
    }

    /// The check's differences, ORed: 0 where the check didn't keep them.
    pub(crate) fn seen(mut self, mask: u64) -> Self {
        self.seen = mask;
        self
    }

    /// Checks word `idx` against `want`, with a volatile load.
    ///
    /// # Safety
    /// `ptr.add(idx)` must be valid for reads.
    #[inline(always)]
    pub(crate) unsafe fn word(&mut self, idx: usize, want: u64) {
        let actual = std::ptr::read_volatile(self.ptr.add(idx));
        if actual != want {
            self.bad(idx, want, actual);
        }
    }

    /// `word`, returning what it read: for a caller that also says what a run of bad words looks like (Mem-TileTransform's tiles, TODO 102),
    /// from the values this logged.
    ///
    /// # Safety
    /// As `word`.
    #[inline(always)]
    pub(crate) unsafe fn word_read(&mut self, idx: usize, want: u64) -> u64 {
        let actual = std::ptr::read_volatile(self.ptr.add(idx));
        if actual != want {
            self.bad(idx, want, actual);
        }
        actual
    }

    /// Checks the line of words `offset..offset + 8` against `words`.
    ///
    /// # Safety
    /// As `word`.
    #[inline(always)]
    pub(crate) unsafe fn line(&mut self, offset: usize, words: &[u64; LINE_WORDS]) {
        for (j, &want) in words.iter().enumerate() {
            self.word(offset + j, want);
        }
    }

    /// Checks the words `start, start + stride, ...` below `end` against `expected(idx)`.
    ///
    /// # Safety
    /// As `word`.
    pub(crate) unsafe fn stride(&mut self, start: usize, end: usize, stride: usize, expected: impl Fn(usize) -> u64) {
        let mut idx = start;
        while idx < end {
            self.word(idx, expected(idx));
            idx += stride;
        }
    }

    #[cold]
    #[inline(never)]
    unsafe fn bad(&mut self, idx: usize, want: u64, actual: u64) {
        self.found += 1;
        self.found_xor |= want ^ actual;
        self.words.add(want, actual);
        let at = self.ptr.add(idx);
        if self.found <= RESCAN_LOGGED {
            let diff = want ^ actual;
            push_line(
                &mut self.lines,
                format_args!(
                    "{}, idx {idx} (address {:#x}): expected {want:#x}, got {actual:#x}, XOR {diff:#018x} ({} bits)",
                    self.lead,
                    at as usize,
                    diff.count_ones()
                ),
            );
        }
        if self.reread && self.found <= REREAD_WORDS {
            self.suspects[(self.found - 1) as usize] = (idx, want);
        }
    }

    /// Rereads the first bad words, after the scan: `REREADS` times each, then once after flushing its line. Neither tells where the fault
    /// is: a reread can hit a cached copy of a bad read, and the flush writes back a dirty line first.
    unsafe fn reread(&mut self) {
        let suspects = &self.suspects[..self.found.min(REREAD_WORDS) as usize];
        RESCANS.with(|c| {
            let mut n = c.get();
            n.rereading += 1;
            c.set(n);
        });
        // Every suspect's rereads before any flush: a flush evicts the whole line, so a second suspect in it would be reread fresh from
        // DRAM
        let still: Vec<usize> = suspects
            .iter()
            .map(|&(idx, want)| (0..REREADS).filter(|_| std::ptr::read_volatile(self.ptr.add(idx)) != want).count())
            .collect();
        for &(idx, _) in suspects {
            // SAFETY: the CPU gate requires CLFLUSHOPT, and the line holds a valid word
            flush_range_to_dram((self.ptr.add(idx) as usize & !63) as *const u8, 64, 64);
        }
        for (&(idx, want), still) in suspects.iter().zip(still) {
            let after = std::ptr::read_volatile(self.ptr.add(idx));
            let after = if after == want { "right".to_string() } else { format!("wrong ({after:#x})") };
            push_line(
                &mut self.lines,
                format_args!("{}, idx {idx}: {still} of {REREADS} rereads still wrong; after flushing its line, {after}", self.lead),
            );
        }
    }

    /// The bad words found, which the caller counts as errors; or one if none was, since the check saw a difference. `what` names the
    /// region and the pattern (`in idx 0..512 (random-~P, ...)`). Every failed check leaves this one record, whatever the rescan found.
    pub(crate) fn finish(mut self, what: std::fmt::Arguments) -> u64 {
        if self.reread && self.found > 0 {
            // SAFETY: the suspects are words of the region the scan just read
            unsafe { self.reread() };
        }
        // The check's bits are those its differences had; where it kept none, the rescan's. A bit only the rescan found (the word changed
        // since) counts in its words alone.
        let mut bits = crate::failing_bits::FailingBits::default();
        bits.add_check(if self.seen != 0 { self.seen } else { self.found_xor });
        bits.add_words(&self.words);
        note_bits(self.count, &bits);
        push_line(&mut self.lines, format_args!("{} {what}: {}", self.lead, alarm_record(self.found, self.seen, self.found_xor)));
        // The whole rescan, as one record (`lines`)
        log::error!("{}", self.lines);
        if self.found > 0 {
            return self.found;
        }
        RESCANS.with(|c| {
            let mut n = c.get();
            n.not_reproduced += u64::from(self.count);
            c.set(n);
        });
        1
    }
}

/// A failed check's record: what its rescan found, the check's ORed differences, and the bits the check saw but no bad word of the rescan
/// had (gone by the rescan). An ORed mask names bit positions over the region, not which words, how many, or which way.
fn alarm_record(found: u64, seen: u64, found_xor: u64) -> String {
    let rescan = match found {
        0 => "not reproduced on rescan, every word read back right".to_string(),
        n if n > RESCAN_LOGGED => {
            format!("{n} bad words on rescan, the first {RESCAN_LOGGED} logged, their differences ORed {found_xor:#018x}")
        }
        n => format!("{n} bad words on rescan, their differences ORed {found_xor:#018x}"),
    };
    let gone = seen & !found_xor;
    let gone = if found > 0 && gone != 0 { format!("; the rescan didn't see bits {gone:#018x} again") } else { String::new() };
    format!("{rescan}; the check's differences, ORed: {seen:#018x} ({} bits){gone}", seen.count_ones())
}

/// Under `rescan=off`, a failed check: one error, and one alarm when `count` (as `Rescan::begin`), naming only the region.
#[cold]
#[inline(never)]
pub(crate) fn unlocalised_as(lead: String, what: std::fmt::Arguments, seen: u64, count: bool) -> u64 {
    crate::timeline::failed_check(count);
    RESCANS.with(|c| {
        let mut n = c.get();
        n.alarms += u64::from(count);
        c.set(n);
    });
    let mut bits = crate::failing_bits::FailingBits::default();
    bits.add_check(seen);
    note_bits(count, &bits);
    log::error!("{lead} {what} (rescan=off: not localised); the check's differences, ORed: {seen:#018x}");
    1
}

/// `unlocalised_as` for a test's own check: counted in its alarms.
pub(crate) fn unlocalised(lead: String, what: std::fmt::Arguments, seen: u64) -> u64 {
    unlocalised_as(lead, what, seen, true)
}

/// Counts and logs the words of `[start, end)` that differ from `expected(idx)`, once an accumulator has seen one.
#[cold]
#[inline(never)]
unsafe fn rescan_words(ptr: *const u64, start: usize, end: usize, test_name: &str, seen: u64, expected: impl Fn(usize) -> u64) -> u64 {
    rescan_words_in(ptr, start, end, test_name, seen, "", expected)
}

/// As `rescan_words`, the region also named by `label` when it isn't empty (StuckBit's phase), as a native kernel names its phase: `in idx
/// 0..512 (phase 2)`.
#[cold]
#[inline(never)]
unsafe fn rescan_words_in(
    ptr: *const u64, start: usize, end: usize, test_name: &str, seen: u64, label: &str, expected: impl Fn(usize) -> u64,
) -> u64 {
    let what = |f: &mut std::fmt::Formatter| {
        if label.is_empty() { write!(f, "in idx {start}..{end}") } else { write!(f, "in idx {start}..{end} ({label})") }
    };
    let what = Region(&what);
    if !crate::pattern::rescan_enabled() {
        return unlocalised(found_by(test_name), format_args!("{what}"), seen);
    }
    let mut scan = Rescan::for_test(ptr, test_name).seen(seen);
    for idx in start..end {
        scan.word(idx, expected(idx));
    }
    scan.finish(format_args!("{what}"))
}

/// A region's name for a record line, written by a closure
struct Region<'a>(&'a dyn Fn(&mut std::fmt::Formatter) -> std::fmt::Result);

impl std::fmt::Display for Region<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        (self.0)(f)
    }
}

/// TM5's strided walk (`mtests0.asm` ~336-394, TODO 93): runs `$body` once for each 64 B line of words `[$start, $end)` of `$ptr`, with
/// `$offset` its first word. TM5 writes or reads a whole line, then jumps `64 x (Channels x Parameter - 1)` bytes, so a period of `$period`
/// words (a line plus the jump) is touched one line at a time; each of its lines starts an interleave pass, the last line first, and a pass
/// steps a period at a time to the end. A macro, not a closure, so the SIMD variants' bodies keep their `#[target_feature]`.
///
/// What the walk is for: every access opens a new DRAM row, as many per second as the timings allow. So each step prefetches the line the
/// walk reaches `STRIDED_AHEAD` steps on, a period or more away and so in another row, keeping requests queued without fetching neighbours
/// together. TM5's descending order serves the same end: the L1's next-line prefetcher fetches the line above each one, which this order
/// has already done. With passes going up instead and the line above prefetched, the walk ran 1.2x faster over 1usmus_v3's seven shapes and
/// 1.9x at Test 13's, where a pass has 57 lines; likely in part by letting the hardware fetch neighbours together, fewer row openings per
/// line, so its speed was no measure of the stress. See TODO 93's detail file.
// Test-only since TODO 99 round 3: the reference the kernels' strided walk (`strided_walk!`) is tested against
#[cfg(test)]
macro_rules! for_each_strided_line {
    ($ptr:expr, $start:expr, $end:expr, $period:expr, |$offset:ident| $body:block) => {{
        let (ptr, start, end, period): (*const u64, usize, usize, usize) = ($ptr, $start, $end, $period);
        debug_assert!(period.is_multiple_of(LINE_WORDS) && start.is_multiple_of(LINE_WORDS) && end.is_multiple_of(LINE_WORDS),
                      "the strided walk needs whole lines: {start}..{end} by {period}");
        let ahead = strided_lookahead(start, end, period);
        let mut first = start + period;
        while first > start {
            first -= LINE_WORDS;
            let wrap = strided_wrap(first, end, period);
            let mut $offset = first;
            while $offset < end {
                // The walk's last steps prefetch off the chunk: a wasted prefetch, not a fault
                prefetch_line(ptr.wrapping_add(strided_ahead($offset, ahead, end, wrap)));
                $body
                $offset += period;
            }
        }
    }};
}

/// How many steps ahead the strided walk prefetches. TM5 prefetches 8 periods on in the same pass (`prefetchnta [edi+esi]`), which lands
/// outside the chunk once a pass has fewer than 8 lines. On 1usmus_v3's seven shapes (2026-10-08) the walk sped up to 64 steps and was flat
/// from there to 256 (about level: two shapes moved 8% and 16%, opposite ways); 128 is the middle of it.
const STRIDED_AHEAD: usize = 128;

mod grouped;
use grouped::grouped_walk;

/// The strided walk's lookahead in words: `STRIDED_AHEAD` steps, but no more than the shortest pass has lines, so a step past a pass's end
/// lands in the next pass.
#[inline(always)]
fn strided_lookahead(start: usize, end: usize, period: usize) -> usize {
    STRIDED_AHEAD.min((end - start) / period) * period
}

/// For the pass whose first line is `first`: how far `strided_ahead` steps back to go from past this pass's end into the next pass, a line
/// lower. The pass's lines, in words, plus one line.
#[inline(always)]
fn strided_wrap(first: usize, end: usize, period: usize) -> usize {
    end.saturating_sub(first).div_ceil(period) * period + LINE_WORDS
}

/// The line `ahead` words of steps on from `offset` in the strided walk: on in this pass, or past its end, on into the next.
#[cfg(test)]
#[inline(always)]
fn strided_ahead(offset: usize, ahead: usize, end: usize, wrap: usize) -> usize {
    let next = offset + ahead;
    if next < end { next } else { next.wrapping_sub(wrap) }
}

/// Prefetches the line at `line` into the L2 and below. `prefetcht1`, not `t0`: at 128 steps on, `t0` was 0.79x `t1` at 1usmus Test 6's
/// shape and 0.91x at Test 12's (likely the L1's few miss slots, which `t0` holds until the line arrives), and within 10% at the other
/// five.
#[inline(always)]
fn prefetch_line(line: *const u64) {
    // SAFETY: SSE is in the x86-64-v3 baseline, and a prefetch neither faults nor writes, at any address
    unsafe { core::arch::x86_64::_mm_prefetch::<{ core::arch::x86_64::_MM_HINT_T1 }>(line as *const i8) }
}

/// The strided walk's period in words: a line plus the jump, the stride rounded up to whole lines.
fn strided_period(stride: usize) -> usize {
    stride.next_multiple_of(LINE_WORDS) + LINE_WORDS
}

/// TM5's strided walk on a walked pointer, the one every strided kernel runs (TODO 99): native SimpleTest's, the numbered modes' and
/// Mem-Sequence's. It visits `for_each_strided_line!`'s lines (the reference, which the tests hold it to) in its order, each step
/// prefetching the same line, by `$prefetch` (`prefetch_line`, or a test's recorder). `$body` runs with `$p` the line's first word (`*mut
/// u64`) and, when asked for, the line's id: with `lid $lid0` its line id, a `u64`, `$lid0` at `$start` (native SimpleTest's and
/// Mem-Sequence's patterns); with `offset` its first word's index from `$base`, a `usize` (the numbered modes').
///
/// Each step is a register and a fixed displacement, not a base and an index: every access opens a new row, as in Mem-CacheBust, where the
/// index cost 6% (TODO 99 round 2). Each pass is two loops, split at the step where its prefetches go from on in the pass to on into the
/// next, so no step selects: in one loop with an index, its offset, end, step and the prefetch's two offsets didn't all fit in registers.
/// Each loop runs to a pointer bound: with a count, the compiler unrolled them, and the unrolled loops spilled. The pointer goes through
/// `opaque_ptr` at each step and the id comes from it, so a step carries one value: seen through, the pointer became an offset from the
/// pass's first line (every access `(%first,%offset)`), and an id stepped beside it put each value a pattern takes from the id on its own
/// induction variable.
///
/// The three walks this replaced (native SimpleTest's, which this is; Mem-Sequence's, which carried its pointer from pass to pass and
/// stepped its id; the numbered modes') visited the same lines by different loops. In the release asm, this one left native's loops as they
/// were, took Mem-Sequence's from 15 stack accesses to 7 and kept the numbered modes' clean. It spilled more with Mem-Sequence's id stepped
/// beside the pointer (111), and in two shapes without the pass's division (the second loop's target from where the first ended): the
/// register allocator spilled `ahead` in the first loop once the second stopped using it.
macro_rules! strided_walk {
    ($prefetch:expr, $base:expr, $start:expr, $end:expr, $period:expr, |$p:ident| $body:block) => {{
        let (base, start, end, period): (*mut u64, usize, usize, usize) = ($base, $start, $end, $period);
        debug_assert!(period.is_multiple_of(LINE_WORDS) && start.is_multiple_of(LINE_WORDS) && end.is_multiple_of(LINE_WORDS),
                      "the strided walk needs whole lines: {start}..{end} by {period}");
        let ahead = strided_lookahead(start, end, period);
        let stop = base.wrapping_add(end);
        // Each pass's first line, from the last line of the first period down
        // Empty offset passes above the chunk do no work. Skip them, retaining the original period and prefetch targets.
        let offsets = period.min(end - start);
        let mut first = base.wrapping_add(start + offsets);
        for _ in 0..offsets / LINE_WORDS {
            first = first.wrapping_sub(LINE_WORDS);
            let mut $p = first;
            // While the line `ahead` words on is in the chunk, `strided_ahead` takes it; from there it steps back `strided_wrap` words from
            // it, into the next pass
            while $p.wrapping_add(ahead) < stop {
                $prefetch($p.wrapping_add(ahead));
                $body
                $p = opaque_ptr($p.wrapping_add(period));
            }
            // The pass's words to the chunk's end, as `strided_wrap` takes them
            let left = (stop as usize).saturating_sub(first as usize) / std::mem::size_of::<u64>();
            let back = ahead.wrapping_sub(strided_wrap(0, left, period));
            while $p < stop {
                // The walk's last steps prefetch off the chunk: a wasted prefetch, not a fault
                $prefetch($p.wrapping_add(back));
                $body
                $p = opaque_ptr($p.wrapping_add(period));
            }
        }
    }};
    ($prefetch:expr, $base:expr, $start:expr, $end:expr, $period:expr, offset, |$p:ident, $offset:ident| $body:block) => {{
        let base: *mut u64 = $base;
        strided_walk!($prefetch, base, $start, $end, $period, |$p| {
            let $offset = ($p as usize).wrapping_sub(base as usize) / std::mem::size_of::<u64>();
            $body
        })
    }};
    ($prefetch:expr, $base:expr, $start:expr, $end:expr, $period:expr, lid $lid0:expr, |$p:ident, $lid:ident| $body:block) => {{
        let (base, start, end, lid0): (*mut u64, usize, usize, u64) = ($base, $start, $end, $lid0);
        // A line's id is its address's distance from `at` in lines: `lid0` at `start`, exact while ids are under 2^58 (thread ids under
        // 2^21, `pattern::line_base`)
        debug_assert!(lid0 + ((end - start) / LINE_WORDS) as u64 <= 1 << 58, "line ids from {lid0} past 2^58");
        let at = (base.wrapping_add(start) as u64).wrapping_sub(lid0 << 6);
        strided_walk!($prefetch, base, start, end, $period, |$p| {
            let $lid = ($p as u64).wrapping_sub(at) >> 6;
            $body
        })
    }};
}

// ─── SimpleTest v2 ───────────────────────────────────────────────────────────

/// Pattern-generation parameters for the SimpleTest v2 implementations.
/// Bundles the mode selector, its two free parameters, the access stride and the test it runs as, so the test functions keep to the
/// standard 6-arg test signature + this config.
#[derive(Clone, Copy)]
struct SimplePatternConfig {
    mode: u32,
    param0: u64,
    param1: u64,
    /// Element stride for strided access; `0` means sequential.
    stride: usize,
    /// The width's test, whose name its stats, sizing and error lines take.
    test_name: &'static str,
}

// ─── SimpleTest v2's shared strided loops (TODO 99) ─────────────────────────────────────────────
//
// The numbered modes' strided walks for modes 0, 1, 2, 13 and 30 run here, at every width: each width's dispatch sends them
// (`simple_test_v2_strided`). Each pattern's strided write and verify is a function of its own in `simple_test_v2_loops`, taking its chunk
// as a `Copy` struct by value and called once a chunk: in the test function, with every mode's closures and the harness's chunks, seal and
// stats live too, the loops reloaded their constants and spilled their accumulators. Each walks a pointer, the expected value computed from
// the word's index (or a line's address) beside it. Their width is the baseline's, 256 bits, written as `u64x4`, which the compiler leaves
// in that shape: four words a vector, a line two.
//
// Every numbered mode's sequential write and verify is the width's own (`simple_simd_loops!`), and Bench-Init/Verify run the same ones at
// the run's width (`bench_numbered!`, TODO 99).

/// The per-word patterns on words `[start, end)` of `ptr`: word `i` holds `expected(i)`, mode `MODE` (0, 1 or 13) from `seed` (the chunk's
/// seed for modes 0 and 1, the base for 13) and, for mode 1, `cl_shift`. The mode is a constant so each mode's loops are compiled with its
/// pattern inlined.
#[derive(Clone, Copy)]
struct SimpleWords<const MODE: u32> {
    ptr: *mut u64,
    start: usize,
    end: usize,
    seed: u64,
    cl_shift: u32,
}

impl<const MODE: u32> SimpleWords<MODE> {
    /// Word `idx`'s pattern.
    #[inline(always)]
    fn expected(self, idx: usize) -> u64 {
        const { assert!(matches!(MODE, 0 | 1 | 13), "the shared per-word loops take modes 0, 1 and 13") };
        match MODE {
            0 => pattern_gen::pattern_mode0(idx as u64, self.seed),
            1 => pattern_gen::pattern_mode1(idx as u64, self.seed, self.cl_shift),
            _ => pattern_gen::pattern_mode13(idx as u64, self.seed),
        }
    }

    /// Words `idx` to `idx + 3`'s patterns.
    #[inline(always)]
    fn expected4(self, idx: usize) -> u64x4 {
        u64x4::from_array([self.expected(idx), self.expected(idx + 1), self.expected(idx + 2), self.expected(idx + 3)])
    }

    /// The errors of a verify of the words that saw `seen` (its accumulators ORed): none, or each bad word counted and logged by the cold
    /// rescan.
    #[inline(always)]
    unsafe fn errors(self, seen: u64, test_name: &str) -> u64 {
        if seen == 0 {
            return 0;
        }
        rescan_words(self.ptr, self.start, self.end, test_name, seen, |idx| self.expected(idx))
    }

    /// The strided verify (the walk covers every word of the chunk, so a hit rescans it in order, TODO 89).
    #[inline(always)]
    unsafe fn check_strided(self, period: usize, test_name: &str) -> u64 {
        self.errors(simple_test_v2_loops::words_verify_str(self, period), test_name)
    }
}

/// Mode 2 on the whole pages of words `[start, end)` of `ptr`: TM5's evolving lines, the chain restarted at each page (`Mode2`).
#[derive(Clone, Copy)]
struct SimpleMode2 {
    ptr: *mut u64,
    start: usize,
    end: usize,
    mode2: Mode2,
}

impl SimpleMode2 {
    /// As `SimpleWords::errors`, the rescan the chain's.
    #[inline(always)]
    unsafe fn errors(self, seen: u64, test_name: &str) -> u64 {
        if seen == 0 {
            return 0;
        }
        self.mode2.rescan(self.ptr, self.start, self.end, test_name, seen)
    }
}

/// Mode 30 on the whole lines of words `[start, end)` of `ptr`: each line the bus-flip line of its address (`Mode30`).
#[derive(Clone, Copy)]
struct SimpleMode30 {
    ptr: *mut u64,
    start: usize,
    end: usize,
    mode30: Mode30,
}

impl SimpleMode30 {
    /// As `SimpleWords::errors`.
    #[inline(always)]
    unsafe fn errors(self, seen: u64, test_name: &str) -> u64 {
        if seen == 0 {
            return 0;
        }
        self.mode30.rescan(self.ptr, self.start, self.end, test_name, seen)
    }
}

/// The shared strided loops (mode 2's strided walk writes mode 20's lines, from a `SimpleMode20` as each width's own mode 20 does), and the
/// per-word loops' words outside their steps. Each verify returns its accumulators ORed, nonzero when a word differs; the caller rescans. A
/// strided verify takes a line at a time into one accumulator, whose four lanes take words `k` and `k + 4` of each line into the `k`th.
mod simple_test_v2_loops {
    use super::*;

    /// A mode 2 or 20 line, `seed + j * step` (`pattern_gen::line_words`), as its two halves.
    #[inline(always)]
    fn line_vectors(seed: u64, step: u64) -> (u64x4, u64x4) {
        let lo = u64x4::splat(seed) + u64x4::splat(step) * u64x4::from_array([0, 1, 2, 3]);
        (lo, lo + u64x4::splat(step.wrapping_mul(4)))
    }

    /// A line's words as its two halves.
    #[inline(always)]
    fn halves(w: [u64; LINE_WORDS]) -> (u64x4, u64x4) {
        (u64x4::from_array([w[0], w[1], w[2], w[3]]), u64x4::from_array([w[4], w[5], w[6], w[7]]))
    }

    /// Stores a line's halves.
    #[inline(always)]
    unsafe fn store_line(line: *mut u64, (lo, hi): (u64x4, u64x4)) {
        *(line as *mut u64x4) = lo;
        *(line.add(4) as *mut u64x4) = hi;
    }

    /// A line's differences from its halves, ORed: words `k` and `k + 4` into lane `k`.
    #[inline(always)]
    unsafe fn line_diff(line: *const u64, (lo, hi): (u64x4, u64x4)) -> u64x4 {
        (*(line as *const u64x4) ^ lo) | (*(line.add(4) as *const u64x4) ^ hi)
    }

    /// A per-word write's words `[from, to)` outside its steps (each width's `word_steps`): under a step at either end, none on chunks of
    /// whole pages. A word at a time, volatile, so the compiler makes no masked vector loop of them (Rule 6.9).
    #[cold]
    #[inline(never)]
    pub(super) unsafe fn words_write_rest<const MODE: u32>(c: SimpleWords<MODE>, from: usize, to: usize) {
        let mut p = c.ptr.add(from);
        for idx in from..to {
            p.write_volatile(c.expected(idx));
            p = p.wrapping_add(1);
        }
    }

    /// A per-word verify's words `[from, to)` outside its steps: their differences ORed.
    #[cold]
    #[inline(never)]
    pub(super) unsafe fn words_verify_rest<const MODE: u32>(c: SimpleWords<MODE>, from: usize, to: usize) -> u64 {
        let (mut p, mut seen) = (c.ptr.add(from) as *const u64, 0);
        for idx in from..to {
            seen |= p.read_volatile() ^ c.expected(idx);
            p = p.wrapping_add(1);
        }
        seen
    }

    /// The per-word write on TM5's strided walk (TODO 93): each line's words their patterns.
    #[inline(never)]
    pub(super) unsafe fn words_write_str<const MODE: u32>(c: SimpleWords<MODE>, period: usize) {
        strided_walk!(prefetch_line, c.ptr, c.start, c.end, period, offset, |line, offset| {
            store_line(line, (c.expected4(offset), c.expected4(offset + 4)));
        });
    }

    /// The per-word verify on the strided walk, a line at a time.
    #[inline(never)]
    pub(super) unsafe fn words_verify_str<const MODE: u32>(c: SimpleWords<MODE>, period: usize) -> u64 {
        let mut acc = u64x4::splat(0);
        strided_walk!(prefetch_line, c.ptr, c.start, c.end, period, offset, |line, offset| {
            acc |= line_diff(line, (c.expected4(offset), c.expected4(offset + 4)));
        });
        acc.reduce_or()
    }

    /// Mode 2's strided image (as `simple_test_v2_strided`'s doc says): mode 20's lines, each from its address's hash, on TM5's strided
    /// walk.
    #[inline(never)]
    pub(super) unsafe fn mode20_write_str(c: SimpleMode20, period: usize) {
        let SimpleMode20 { ptr, start, end, key } = c;
        strided_walk!(prefetch_line, ptr, start, end, period, |line| {
            let (seed, step) = pattern_gen::mode20_line(line as usize, key);
            store_line(line, line_vectors(seed, step));
        });
    }

    /// Its verify on the strided walk.
    #[inline(never)]
    pub(super) unsafe fn mode20_verify_str(c: SimpleMode20, period: usize) -> u64 {
        let SimpleMode20 { ptr, start, end, key } = c;
        let mut acc = u64x4::splat(0);
        strided_walk!(prefetch_line, ptr, start, end, period, |line| {
            let (seed, step) = pattern_gen::mode20_line(line as usize, key);
            acc |= line_diff(line, line_vectors(seed, step));
        });
        acc.reduce_or()
    }

    /// Mode 30's write on TM5's strided walk.
    #[inline(never)]
    pub(super) unsafe fn mode30_write_str(c: SimpleMode30, period: usize) {
        let SimpleMode30 { ptr, start, end, mode30 } = c;
        with_mode30_line!(mode30, |expected| {
            strided_walk!(prefetch_line, ptr, start, end, period, |line| {
                store_line(line, halves(expected(line)));
            });
        })
    }

    /// Mode 30's verify on the strided walk.
    #[inline(never)]
    pub(super) unsafe fn mode30_verify_str(c: SimpleMode30, period: usize) -> u64 {
        let SimpleMode30 { ptr, start, end, mode30 } = c;
        let mut acc = u64x4::splat(0);
        with_mode30_line!(mode30, |expected| {
            strided_walk!(prefetch_line, ptr, start, end, period, |line| {
                acc |= line_diff(line, halves(expected(line)));
            });
        });
        acc.reduce_or()
    }
}

impl SimplePatternConfig {
    /// A numbered-mode SimpleTest's pattern from its config, as the width's test `test_name`.
    fn of(config: &TestMemoryConfig, test_name: &'static str) -> Self {
        SimplePatternConfig {
            mode: config.pattern_mode.unwrap_or(0),
            param0: config.pattern_param0.unwrap_or(0xDEADBEEFDEADBEEF),
            param1: config.pattern_param1.unwrap_or(0xCAFEBABECAFEBABE),
            // The stride from parameter_context (v2 correct interpretation)
            stride: config.parameter_context.as_ref().and_then(|ctx| ctx.stride_elements).unwrap_or(0),
            test_name,
        }
    }
}

/// One numbered mode's sequential SimpleTest, `$args` the test function's six arguments: each chunk `$chunk(ctx)` (a mode's chunk struct),
/// written by `$write` at the init and every cycle, checked by `$verify` and, on a hit, the struct's `errors` (the cold rescan). The
/// kernels are a width's own (`simple_simd_loops!`), out of line, as Bench-Init/Verify's are (`bench_numbered!`).
macro_rules! simple_numbered_run {
    ($args:expr, $test_name:expr, $chunk:expr, $write:path, $verify:path) => {{
        let (blocks, thread_id, error_mode, timing, config, progress) = $args;
        let (test_name, chunk) = ($test_name, $chunk);
        run_phased_test(
            blocks,
            thread_id,
            error_mode,
            timing,
            config,
            progress,
            test_name,
            TestAction::WriteVerify,
            1,
            false,
            config.test_reps,
            config.verify_reps,
            |ctx: &ChunkCtx| $write(chunk(ctx)),
            |ctx: &ChunkCtx| $write(chunk(ctx)),
            |ctx: &ChunkCtx| -> u64 {
                let c = chunk(ctx);
                c.errors($verify(c), test_name)
            },
        )
    }};
}

/// Strided SimpleTest v2 (TODO 93): TM5's strided SimpleTest (`mtests0.asm` ~336-394), the `for_each_strided_line!` walk. Each step writes
/// or reads a whole 64 B line, then jumps the stride: TM5 Parameter 8 on 2 channels jumps 15 lines, so the period is 16 lines (1 KiB) and
/// each chunk takes 16 interleave passes. The image is the sequential test's: the per-word modes (0, 1, 13) compute each word from its
/// index, and mode 2 writes mode 20's lines, hashed from each line's address, as mode 2's chain runs a page in order (each width's mode 20
/// does too).
#[doc = include_str!("test_fn_safety.md")]
unsafe fn simple_test_v2_strided(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>, pattern: SimplePatternConfig,
) -> TestStats {
    let SimplePatternConfig { mode: pattern_mode, param0, param1, stride, test_name } = pattern;
    let period = strided_period(stride);
    let cl_shift = pattern_gen::cache_line_shift(config.cache_line_bytes);

    if pattern_mode == 2 {
        let mode20 = |ctx: &ChunkCtx| Mode20::new(ctx.thread_id, ctx.cycle, param0, param1);
        let chunk = |ctx: &ChunkCtx| SimpleMode20 { ptr: ctx.ptr, start: ctx.chunk_start, end: ctx.chunk_end, key: mode20(ctx).key };
        return run_phased_test(
            blocks,
            thread_id,
            error_mode,
            timing,
            config,
            progress,
            test_name,
            TestAction::WriteVerify,
            1,
            false,
            config.test_reps,
            config.verify_reps,
            |ctx: &ChunkCtx| simple_test_v2_loops::mode20_write_str(chunk(ctx), period),
            |ctx: &ChunkCtx| simple_test_v2_loops::mode20_write_str(chunk(ctx), period),
            |ctx: &ChunkCtx| -> u64 {
                let seen = simple_test_v2_loops::mode20_verify_str(chunk(ctx), period);
                if seen == 0 {
                    return 0;
                }
                mode20(ctx).rescan(ctx.ptr, ctx.chunk_start, ctx.chunk_end, test_name, seen)
            },
        );
    }
    if pattern_mode == 30 {
        let mode30 = |ctx: &ChunkCtx| Mode30::new(ctx.thread_id, ctx.cycle, param0, param1);
        let chunk = |ctx: &ChunkCtx| SimpleMode30 { ptr: ctx.ptr, start: ctx.chunk_start, end: ctx.chunk_end, mode30: mode30(ctx) };
        return run_phased_test(
            blocks,
            thread_id,
            error_mode,
            timing,
            config,
            progress,
            test_name,
            TestAction::WriteVerify,
            1,
            false,
            config.test_reps,
            config.verify_reps,
            |ctx: &ChunkCtx| simple_test_v2_loops::mode30_write_str(chunk(ctx), period),
            |ctx: &ChunkCtx| simple_test_v2_loops::mode30_write_str(chunk(ctx), period),
            |ctx: &ChunkCtx| -> u64 {
                let c = chunk(ctx);
                let seen = simple_test_v2_loops::mode30_verify_str(c, period);
                if seen == 0 {
                    return 0;
                }
                c.mode30.rescan(ctx.ptr, ctx.chunk_start, ctx.chunk_end, test_name, seen)
            },
        );
    }

    // One copy of the loops per pattern (`SimpleWords`'s mode is a constant), so each inlines its pattern function. A `fn` pointer picked
    // at run time was called once per element (`callq *%reg` in the release asm, 2026-10-03). `$seed` gives the chunk's seed for modes 0
    // and 1, the base for 13.
    macro_rules! run_strided {
        ($mode:literal, $seed:expr) => {{
            let seed_of = $seed;
            let words = |ctx: &ChunkCtx| SimpleWords::<$mode> {
                ptr: ctx.ptr,
                start: ctx.chunk_start,
                end: ctx.chunk_end,
                seed: seed_of(ctx),
                cl_shift,
            };
            run_phased_test(
                blocks,
                thread_id,
                error_mode,
                timing,
                config,
                progress,
                test_name,
                TestAction::WriteVerify,
                1,
                false,
                config.test_reps,
                config.verify_reps,
                |ctx: &ChunkCtx| simple_test_v2_loops::words_write_str(words(ctx), period),
                |ctx: &ChunkCtx| simple_test_v2_loops::words_write_str(words(ctx), period),
                // Verify: the same walk, a line at a time into 4 accumulators; the walk covers every word of the chunk, so a hit rescans it
                // in order (TODO 89)
                |ctx: &ChunkCtx| -> u64 { words(ctx).check_strided(period, test_name) },
            )
        }};
    }
    let chunk_seed = |ctx: &ChunkCtx| pattern_gen::block_seed(ctx.ptr as usize, ctx.thread_id, ctx.cycle);
    match pattern_mode {
        0 => run_strided!(0, chunk_seed),
        1 => run_strided!(1, chunk_seed),
        13 => run_strided!(13, |_: &ChunkCtx| param0),
        // Modes 10, 11 and 20 run each width's own kernel (`simple_test_v2_impl!`)
        mode => unreachable!("{test_name}: mode {mode} has its own kernel"),
    }
}

/// The image a sequential numbered-mode SimpleTest of `config` leaves on words `[0, words)` of `ptr`, its extent, in `cycle` of thread
/// `thread_id`, from each mode's definitions (`pattern_gen` and the `Mode2`, `Mode20` and `Mode30` walks): the tests' reference for every
/// width, which the scalar test was until TODO 99 removed it.
#[cfg(test)]
pub(crate) fn numbered_mode_image(config: &TestMemoryConfig, ptr: *const u64, words: usize, thread_id: usize, cycle: u32) -> Vec<u64> {
    let mode = config.pattern_mode.expect("a numbered mode");
    let param0 = config.pattern_param0.unwrap_or(0xDEADBEEFDEADBEEF);
    let param1 = config.pattern_param1.unwrap_or(0xCAFEBABECAFEBABE);
    let cl_shift = pattern_gen::cache_line_shift(config.cache_line_bytes);
    let seed = pattern_gen::block_seed(ptr as usize, thread_id, cycle);
    let mut image = vec![0u64; words];
    let mut put = |offset: usize, line: [u64; LINE_WORDS]| image[offset..offset + LINE_WORDS].copy_from_slice(&line);
    // SAFETY: the walks only take the lines' addresses from `ptr`; they read nothing
    unsafe {
        match mode {
            2 => Mode2 { thread_id, cycle, param0, param1 }.walk(ptr, 0, words, &mut put),
            20 => Mode20::new(thread_id, cycle, param0, param1).walk(ptr, 0, words, &mut put),
            30 => Mode30::new(thread_id, cycle, param0, param1).walk(ptr, 0, words, &mut put),
            _ => {
                for (i, word) in image.iter_mut().enumerate() {
                    let idx = i as u64;
                    *word = match mode {
                        0 => pattern_gen::pattern_mode0(idx, seed),
                        1 => pattern_gen::pattern_mode1(idx, seed, cl_shift),
                        11 => pattern_gen::pattern_mode11(idx, param0 ^ param1),
                        13 => pattern_gen::pattern_mode13(idx, param0),
                        _ => pattern_gen::pattern_mode10(idx, param0),
                    };
                }
            }
        }
    }
    image
}

// ─── MirrorMove v2 — u64 migration ──────────────────────────────────────────

/// The test's mirror mode, `Whole` when unset (TODO 85).
fn mirror_mode(config: &TestMemoryConfig) -> MirrorMode {
    config.parameter_context.as_ref().and_then(|c| c.mirror).unwrap_or_default()
}

// ─── MirrorMove v2: the swap kernels ─────────────────────────────────────────
//
// A mirror test's data is the seal (TODO 74, TM5's `Capable_UseTst0ForGenAndCheck`): it swaps the sealed words and puts them back, and the
// seal check after it is its verify. In an unsealed run it writes the seal first. These macros stamp the swaps per width;
// `mirror_move_v2_impl!` makes the test function.
//
// Each width's swaps are a function of their own (`mirror_swap_fn!`, TODO 99 round 3). The whole and jump mirrors walk two pointers, each
// access at one plus a fixed displacement, while the low end is below its last step's start: inlined into the test function they addressed
// every access through an index, and with a count instead of the bound the compiler unrolls them and addresses the leftover steps through
// one. The swap itself is a macro passed in (`$swap`), so the unit test can record each swap of the same walks.

/// The chunk a mirror swaps: words `start..end` from `ptr`, a test op's `ChunkCtx`.
#[derive(Clone, Copy)]
struct MirrorChunk {
    ptr: *mut u64,
    start: usize,
    end: usize,
}

/// Swap one `$t` at `$a` with one at `$b` (both `*mut u64`).
macro_rules! mirror_swap_pair {
    ($t:ty, $a:expr, $b:expr) => {{
        let (a, b) = ($a as *mut $t, $b as *mut $t);
        let x = *a;
        let y = *b;
        *a = y;
        *b = x;
    }};
}

/// Whole mirror, one `$w`-element vector per swap, four swaps a step. The two ends walk the whole chunk and cross the middle, so every pair
/// is swapped twice and the chunk ends as it began: one round trip, as one pass of TM5 MirrorMove (`mtests0.asm` ~1159-1218, 64 B per
/// step).
macro_rules! mirror_swap_whole {
    ($t:ty, $w:expr, $chunk:expr, $swap:ident) => {{
        let MirrorChunk { ptr, start, end } = $chunk;
        let mut lo = ptr.add(start);
        let mut hi = ptr.add(end - $w);
        let stop = ptr.wrapping_add(end);
        let last = ptr.wrapping_add(end.saturating_sub(3 * $w));
        while lo < last {
            $swap!($t, lo, hi);
            $swap!($t, lo.add($w), hi.sub($w));
            $swap!($t, lo.add(2 * $w), hi.sub(2 * $w));
            $swap!($t, lo.add(3 * $w), hi.sub(3 * $w));
            lo = lo.wrapping_add(4 * $w);
            hi = hi.wrapping_sub(4 * $w);
        }
        while lo < stop {
            $swap!($t, lo, hi);
            lo = lo.wrapping_add($w);
            hi = hi.wrapping_sub($w);
        }
    }};
}

/// Subblocks: the chunk in `$n` equal parts (a literal, 2 or 4), each mirrored as above, all `$n` in lockstep (TM5 MirrorMove Parameter 2
/// and 4, ~1224-1286 and ~1360-1435). A chunk is a multiple of 4 KiB, so a quarter is a whole number of vectors at any width. Still
/// indexed: the parts are a runtime length apart, and from a pointer for each end of each part the compiler makes bases and shared offsets
/// anyway, in more instructions than from these indexes.
macro_rules! mirror_swap_subblocks {
    ($t:ty, $w:expr, $chunk:expr, $n:literal, $swap:ident) => {{
        let MirrorChunk { ptr, start, end } = $chunk;
        let sub = (end - start) / $n;
        let mut lo = start;
        let mut hi = start + sub - $w;
        for _ in 0..sub / $w {
            for s in 0..$n {
                $swap!($t, ptr.add(lo + s * sub), ptr.add(hi + s * sub));
            }
            lo += $w;
            hi = hi.wrapping_sub($w);
        }
    }};
}

/// Jump: 128 B swaps every (jump + 1) x 128 B, the jump capped at a quarter of the chunk. Each pass starts 128 B further in, until every
/// 128 B has been visited, last pass first; each pass crosses the middle. TM5 MirrorMove128 (~1522-1676). A pass pairs 128 B units x and
/// n-1-x, so it either swaps its units with another pass's, which swaps them back, or with its own, twice: one round trip over all passes.
macro_rules! mirror_swap_jump {
    ($t:ty, $w:expr, $chunk:expr, $jump:expr, $swap:ident) => {{
        const UNIT: usize = 128 / std::mem::size_of::<u64>();
        let MirrorChunk { ptr, start, end } = $chunk;
        let len = end - start;
        // A chunk is a multiple of 4 KiB, so a quarter of it is a whole number of units
        let step = ($jump as usize * UNIT).min(len / 4) + UNIT;
        let stop = ptr.wrapping_add(end);
        for pass in (0..step / UNIT).rev() {
            let mut lo = ptr.add(start + pass * UNIT);
            let mut hi = ptr.add(end - pass * UNIT - UNIT);
            while lo < stop {
                for v in (0..UNIT).step_by($w) {
                    $swap!($t, lo.add(v), hi.add(v));
                }
                lo = lo.wrapping_add(step);
                hi = hi.wrapping_sub(step);
            }
        }
    }};
}

/// One mirror round trip over the chunk in the test's `MirrorMode`, each swap by `$swap`.
macro_rules! mirror_swap {
    ($t:ty, $w:expr, $chunk:expr, $mode:expr, $swap:ident) => {{
        match $mode {
            MirrorMode::Whole => mirror_swap_whole!($t, $w, $chunk, $swap),
            MirrorMode::Subblocks(2) => mirror_swap_subblocks!($t, $w, $chunk, 2, $swap),
            MirrorMode::Subblocks(n) => {
                debug_assert_eq!(n, 4, "MirrorMode parsing admits 2 or 4 subblocks");
                mirror_swap_subblocks!($t, $w, $chunk, 4, $swap)
            }
            MirrorMode::Jump(j) => mirror_swap_jump!($t, $w, $chunk, j, $swap),
        }
    }};
}

/// The function a mirror test calls for one round trip over a chunk: `mirror_swap!` at `$t`, `#[inline(never)]` so its loops are allocated
/// registers on their own, with the variant's target features (`$tf`) so the width holds.
macro_rules! mirror_swap_fn {
    ($name:ident, $t:ty, $w:expr, $tf:literal) => {
        #[inline(never)]
        #[target_feature(enable = $tf)]
        unsafe fn $name(chunk: MirrorChunk, mode: MirrorMode) {
            mirror_swap!($t, $w, chunk, mode, mirror_swap_pair);
        }
    };
}

/// Master macro: stamps out a complete MirrorMove v2 impl function for a given SIMD width. Generates an `unsafe fn` with
/// `#[target_feature]` that handles all swap modes.
macro_rules! mirror_move_v2_impl {
    (
        $fn_name:ident,
        $test_name:literal,
        $simd_type:ty,
        $simd_w:expr,
        $target_feature:literal
    ) => {
        #[target_feature(enable = $target_feature)]
        unsafe fn $fn_name(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            mirror_swap_fn!(swap, $simd_type, $simd_w, $target_feature);
            let test_name = $test_name;
            let mirror = mirror_mode(config);
            let seal = config.seal;
            run_phased_test(
                blocks,
                thread_id,
                error_mode,
                timing,
                config,
                progress,
                test_name,
                TestAction::WriteWaitVerify,
                4,                                // bytes_per_test_op: 2R + 2W per mirror round-trip
                seal.expects || config.skip_init, // a sealed step's memory holds the seal already
                config.test_reps,                 // test_reps: mirror round-trips before verify
                config.verify_reps,               // verify_reps: verification passes
                // Init: the seal, in an unsealed run
                |ctx: &ChunkCtx| seal.kernel.fill(ctx.ptr, ctx.chunk_start, ctx.chunk_end),
                // Test: one mirror round trip
                |ctx: &ChunkCtx| swap(MirrorChunk { ptr: ctx.ptr, start: ctx.chunk_start, end: ctx.chunk_end }, mirror),
                // Verify: the seal check, resealing the chunk if it failed (TM5's refill)
                |ctx: &ChunkCtx| -> u64 { mirror_seal_check(seal.kernel, ctx, error_mode) },
            )
        }
    };
}

/// A mirror test's verify (TODO 74): the seal check after the mirror, its errors the test's own (TM5 numbers them by the mirror step), and
/// the chunk resealed if it failed, unless the error halts the run: then the bad words stay in memory.
#[inline(always)]
unsafe fn mirror_seal_check(kernel: crate::seal::SealKernel, ctx: &ChunkCtx, error_mode: ErrorMode) -> u64 {
    let errors = kernel.verify(ctx.ptr, ctx.chunk_start, ctx.chunk_end, "seal check after");
    if errors > 0 && !matches!(error_mode, ErrorMode::Halt) {
        kernel.fill(ctx.ptr, ctx.chunk_start, ctx.chunk_end);
    }
    errors
}

/// MirrorMove v2 SSE2 (u64x2) — 128-bit SIMD with u64 lanes.
///
/// # Safety
/// Caller must ensure all blocks contain valid, aligned, writable memory, and that the CPU has the width's instructions (the run leaves out
/// a test it can't run, `runner::leave_out_what_the_cpu_lacks`).
pub unsafe fn mirror_move_v2_128_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    mirror_move_v2_128_impl(blocks, thread_id, error_mode, timing, config, progress)
}

mirror_move_v2_impl!(mirror_move_v2_128_impl, "Mem-MirrorV2-128", u64x2, 2, "sse4.2,sse4.1,ssse3,sse3,sse2,popcnt");

/// MirrorMove v2 AVX2 (u64x4) — 256-bit SIMD with u64 lanes.
///
/// # Safety
/// Caller must ensure all blocks contain valid, aligned, writable memory, and that the CPU has the width's instructions (the run leaves out
/// a test it can't run, `runner::leave_out_what_the_cpu_lacks`).
pub unsafe fn mirror_move_v2_256_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    mirror_move_v2_256_impl(blocks, thread_id, error_mode, timing, config, progress)
}

mirror_move_v2_impl!(mirror_move_v2_256_impl, "Mem-MirrorV2-256", u64x4, 4, "avx2,avx,fma,bmi1,bmi2");

/// MirrorMove v2 AVX-512 (u64x8) — 512-bit SIMD with u64 lanes.
///
/// # Safety
/// Caller must ensure all blocks contain valid, aligned, writable memory, and that the CPU has the width's instructions (the run leaves out
/// a test it can't run, `runner::leave_out_what_the_cpu_lacks`).
pub unsafe fn mirror_move_v2_512_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    mirror_move_v2_512_impl(blocks, thread_id, error_mode, timing, config, progress)
}

mirror_move_v2_impl!(mirror_move_v2_512_impl, "Mem-MirrorV2-512", u64x8, 8, "avx512f,avx512bw,avx512cd,avx512dq,avx512vl,avx2,avx,fma,bmi1,bmi2");

// MirrorMove v2 auto-dispatch — selects best SIMD variant at runtime.
crate::auto_dispatch!(
    pub mirror_move_v2_auto_multi,
    mirror_move_v2_128_multi,
    mirror_move_v2_256_multi,
    mirror_move_v2_512_multi
);

// ─── SIMD SimpleTest v2: the loops, a module a width (TODO 99) ──────────────────────────────────
//
// SimpleTest's SIMD paths are positional (modes 10 and 11, and SimpleNT) and mode 20, each sequential and strided. Each width's writes and
// verifies are functions of their own, stamped per width by `simple_simd_loops!` with the width's `#[target_feature]` (Rule 4), each taking
// its chunk as a `Copy` struct by value and called once a chunk. In the test functions, with the harness's chunks, seal and stats live too,
// the loops were indexed (`(%base,%index,8)`), and their verifies had one accumulator. Here each walks a pointer, addressing at fixed
// displacements from it, and each sequential verify keeps four accumulators. The master macro `simple_test_v2_impl!` makes the test
// functions.

/// SimpleTest's positional pattern on words `[start, end)` of `ptr` at a SIMD width (modes 10 and 11, and SimpleNT): word `i` holds `i ^
/// base`. The words are whole vectors.
#[derive(Clone, Copy)]
struct SimplePositional {
    ptr: *mut u64,
    start: usize,
    end: usize,
    base: u64,
}

impl SimplePositional {
    /// As `SimpleWords::errors`.
    #[inline(always)]
    unsafe fn errors(self, seen: u64, test_name: &str) -> u64 {
        if seen == 0 {
            return 0;
        }
        rescan_words(self.ptr, self.start, self.end, test_name, seen, |idx| pattern_gen::pattern_mode10(idx as u64, self.base))
    }
}

/// Mode 20 on the whole lines of words `[start, end)` of `ptr`: a line holds `seed + j * step` in word `j`, both hashed from its address
/// and `key` (`pattern_gen::mode20_line`).
#[derive(Clone, Copy)]
struct SimpleMode20 {
    ptr: *mut u64,
    start: usize,
    end: usize,
    key: u64,
}

impl SimpleMode20 {
    /// As `SimpleWords::errors`.
    #[inline(always)]
    unsafe fn errors(self, seen: u64, test_name: &str) -> u64 {
        if seen == 0 {
            return 0;
        }
        Mode20 { key: self.key }.rescan(self.ptr, self.start, self.end, test_name, seen)
    }
}

/// A width's sequential mode 20 loops, `m20_write` and `m20_verify`, inside its `simple_simd_loops!` module: `by_line` hashes each line in
/// scalar code (128 bits), `by_4lanes` four lines in the lanes of a `u64x4` (256 bits, whose 64-bit multiply AVX2 emulates; Bench-
/// Init/Verify-TMR-20's form since TODO 99 round 3b), `by_lanes` a vector of lines at once (512 bits, a line a vector).
macro_rules! simple_m20_seq_loops {
    (by_4lanes, $lane_offsets:expr, $target_feature:literal) => {
        /// Rows to columns: vector `l` of the result holds lane `l` of each row, in row order.
        #[inline(always)]
        fn transpose4(rows: [V; 4]) -> [V; 4] {
            let [r0, r1, r2, r3] = rows;
            let (t0, t1) = (simd_swizzle!(r0, r1, [0, 4, 2, 6]), simd_swizzle!(r0, r1, [1, 5, 3, 7]));
            let (t2, t3) = (simd_swizzle!(r2, r3, [0, 4, 2, 6]), simd_swizzle!(r2, r3, [1, 5, 3, 7]));
            [
                simd_swizzle!(t0, t2, [0, 1, 4, 5]),
                simd_swizzle!(t1, t3, [0, 1, 4, 5]),
                simd_swizzle!(t0, t2, [2, 3, 6, 7]),
                simd_swizzle!(t1, t3, [2, 3, 6, 7]),
            ]
        }

        /// Mode 20's four lines at the addresses in `addrs`, a lane a line, as eight vectors, each line's two halves in turn: each lane's
        /// seed and step (`pattern_gen::mode20_line`, whose definition it repeats; the loop tests check it against that), its line's words
        /// 0-3 (`line_words`) a vector each across the lanes, turned to a vector per line, and words 4-7 those plus four steps.
        #[inline(always)]
        fn mode20_lines4(addrs: V, key: V) -> [V; 8] {
            let seed = splitmix(addrs + key, splitmix_multipliers());
            let x = seed ^ key;
            let step = (((x << V::splat(29)) | (x >> V::splat(35))) * V::splat(0x9E3779B97F4A7C15)) | V::splat(1);
            let s2 = step + step;
            let w1 = seed + step;
            let [l0, l1, l2, l3] = transpose4([seed, w1, seed + s2, w1 + s2]);
            let s4 = s2 + s2;
            [
                l0,
                l0 + simd_swizzle!(s4, [0, 0, 0, 0]),
                l1,
                l1 + simd_swizzle!(s4, [1, 1, 1, 1]),
                l2,
                l2 + simd_swizzle!(s4, [2, 2, 2, 2]),
                l3,
                l3 + simd_swizzle!(s4, [3, 3, 3, 3]),
            ]
        }

        /// The step of four lines `m20_write` and `m20_verify` take in the whole lines `[start, end)` of `ptr`: `(steps_end, stop)`, the
        /// end of the last whole step and of the lines.
        #[inline(always)]
        fn m20_steps(ptr: *mut u64, start: usize, end: usize) -> (*mut u64, *mut u64) {
            const { assert!(W == 4, "four lines in the lanes of a vector of four") };
            debug_assert!(start.is_multiple_of(LINE_WORDS) && end.is_multiple_of(LINE_WORDS), "mode 20 needs whole lines: {start}..{end}");
            (ptr.wrapping_add(start + (end - start) / (4 * LINE_WORDS) * (4 * LINE_WORDS)), ptr.wrapping_add(end))
        }

        /// The mode 20 write: four lines a step, their hashes in the lanes of one vector (`mode20_lines4`) and stored as eight vectors at
        /// fixed offsets from a walked pointer; the lines past the last step, under four (none on chunks of whole pages), from the scalar
        /// hash.
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        pub(super) unsafe fn m20_write(c: SimpleMode20) {
            let SimpleMode20 { ptr, start, end, key } = c;
            let (steps_end, stop) = m20_steps(ptr, start, end);
            let mut line = ptr.add(start);
            let keys = V::splat(key);
            let mut addrs = V::splat(line as u64) + V::from_array([0, 64, 128, 192]);
            while line < steps_end {
                for (k, half) in mode20_lines4(addrs, keys).into_iter().enumerate() {
                    *(line.add(4 * k) as *mut V) = half;
                }
                addrs += V::splat(4 * 64);
                line = line.wrapping_add(4 * LINE_WORDS);
            }
            while line < stop {
                let (seed, step) = pattern_gen::mode20_line(line as usize, key);
                let lo = V::splat(seed) + V::splat(step) * V::from_array($lane_offsets);
                *(line as *mut V) = lo;
                *(line.add(W) as *mut V) = lo + V::splat(step.wrapping_mul(W as u64));
                line = line.wrapping_add(LINE_WORDS);
            }
        }

        /// The mode 20 verify: the write's four lines a step, their eight differences ORed and then into one accumulator, words k and k + 4
        /// of a line into lane k. It reloads two multiplier halves from the stack each step (AVX2's emulated 64-bit multiply needs more
        /// than its 16 registers), and computes the step's lines before it checks them: 14% faster in Bench-Verify-TMR-20 than the clean,
        /// line-at-a-time check (TODO 99 round 3b).
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        pub(super) unsafe fn m20_verify(c: SimpleMode20) -> u64 {
            let SimpleMode20 { ptr, start, end, key } = c;
            let (steps_end, stop) = m20_steps(ptr, start, end);
            let (mut line, steps_end, stop) = (ptr.add(start) as *const u64, steps_end as *const u64, stop as *const u64);
            let keys = V::splat(key);
            let mut addrs = V::splat(line as u64) + V::from_array([0, 64, 128, 192]);
            let mut acc = V::splat(0);
            while line < steps_end {
                let v = mode20_lines4(addrs, keys);
                let d: [V; 8] = std::array::from_fn(|k| *(line.add(4 * k) as *const V) ^ v[k]);
                acc |= ((d[0] | d[1]) | (d[2] | d[3])) | ((d[4] | d[5]) | (d[6] | d[7]));
                addrs += V::splat(4 * 64);
                line = line.wrapping_add(4 * LINE_WORDS);
            }
            while line < stop {
                let (seed, step) = pattern_gen::mode20_line(line as usize, key);
                let lo = V::splat(seed) + V::splat(step) * V::from_array($lane_offsets);
                acc |= (*(line as *const V) ^ lo) | (*(line.add(W) as *const V) ^ (lo + V::splat(step.wrapping_mul(W as u64))));
                line = line.wrapping_add(LINE_WORDS);
            }
            acc.reduce_or()
        }
    };
    (by_line, $lane_offsets:expr, $target_feature:literal) => {
        /// The mode 20 write: each line from its address's hash, in `W`-word stores.
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        pub(super) unsafe fn m20_write(c: SimpleMode20) {
            let SimpleMode20 { ptr, start, end, key } = c;
            let lanes = V::from_array($lane_offsets);
            let mut line = ptr.add(start);
            for _ in 0..(end - start) / LINE_WORDS {
                let (seed, step) = pattern_gen::mode20_line(line as usize, key);
                let advance = V::splat(step.wrapping_mul(W as u64));
                let mut words = V::splat(seed) + V::splat(step) * lanes;
                for j in 0..LINE_WORDS / W {
                    *(line.add(j * W) as *mut V) = words;
                    words += advance;
                }
                line = line.wrapping_add(LINE_WORDS);
            }
        }

        /// The mode 20 verify: four lines a step, each into its own accumulator, then the rest into the first.
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        pub(super) unsafe fn m20_verify(c: SimpleMode20) -> u64 {
            let SimpleMode20 { ptr, start, end, key } = c;
            let lanes = V::from_array($lane_offsets);
            let mut acc = [V::splat(0); 4];
            let mut line = ptr.add(start) as *const u64;
            let lines = (end - start) / LINE_WORDS;
            for _ in 0..lines / 4 {
                for (k, a) in acc.iter_mut().enumerate() {
                    let at = line.add(k * LINE_WORDS);
                    let (seed, step) = pattern_gen::mode20_line(at as usize, key);
                    let advance = V::splat(step.wrapping_mul(W as u64));
                    let mut words = V::splat(seed) + V::splat(step) * lanes;
                    for j in 0..LINE_WORDS / W {
                        *a |= *(at.add(j * W) as *const V) ^ words;
                        words += advance;
                    }
                }
                line = line.wrapping_add(4 * LINE_WORDS);
            }
            for _ in 0..lines % 4 {
                let (seed, step) = pattern_gen::mode20_line(line as usize, key);
                let advance = V::splat(step.wrapping_mul(W as u64));
                let mut words = V::splat(seed) + V::splat(step) * lanes;
                for j in 0..LINE_WORDS / W {
                    acc[0] |= *(line.add(j * W) as *const V) ^ words;
                    words += advance;
                }
                line = line.wrapping_add(LINE_WORDS);
            }
            ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or()
        }
    };
    (by_lanes, $lane_offsets:expr, $target_feature:literal) => {
        /// Mode 20's hash of a vector of lines at once (`pattern_gen::mode20_line`, whose definition it repeats; the loop tests check it
        /// against that): lane `l` of `at` is line `l`'s address plus the key, the hash's first sum; the lines' seeds and steps.
        #[inline(always)]
        fn mode20_lanes(at: V, key: V) -> (V, V) {
            let h = splitmix(at, splitmix_multipliers());
            let x = h ^ key;
            (h, ((x << V::splat(29)) | (x >> V::splat(35))) * V::splat(0x9E3779B97F4A7C15) | V::splat(1))
        }

        /// The mode 20 write at a line a vector: the hashes of `W` lines a step in one vector each (`mode20_lanes`), then each line from
        /// its lanes, in address order, to a bound pointer; the lines after the last step from the scalar hash.
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        pub(super) unsafe fn m20_write(c: SimpleMode20) {
            const { assert!(W == LINE_WORDS, "a line a vector") };
            let SimpleMode20 { ptr, start, end, key } = c;
            let lanes = V::from_array($lane_offsets);
            let lines = (end - start) / LINE_WORDS;
            let mut line = ptr.add(start);
            let steps_end = ptr.add(start + lines / W * W * LINE_WORDS);
            let stop = ptr.add(start + lines * LINE_WORDS);
            let keys = V::splat(key);
            let mut at = V::splat((line as usize as u64).wrapping_add(key)) + lanes * V::splat(8 * LINE_WORDS as u64);
            let step_bytes = V::splat((W * 8 * LINE_WORDS) as u64);
            while line < steps_end {
                let (seeds, steps) = mode20_lanes(at, keys);
                for j in 0..W {
                    *(line.add(j * LINE_WORDS) as *mut V) = V::splat(seeds[j]) + V::splat(steps[j]) * lanes;
                }
                at += step_bytes;
                line = line.wrapping_add(W * LINE_WORDS);
            }
            while line < stop {
                let (seed, step) = pattern_gen::mode20_line(line as usize, key);
                *(line as *mut V) = V::splat(seed) + V::splat(step) * lanes;
                line = line.wrapping_add(LINE_WORDS);
            }
        }

        /// The mode 20 verify at a line a vector: the hashes of `W` lines a step in one vector each, then each line built from its lanes
        /// and checked before the next (Rule 6.12), line `j` into accumulator `j % 4`, in address order, to a bound pointer; the lines
        /// after the last step from the scalar hash, into the first.
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        pub(super) unsafe fn m20_verify(c: SimpleMode20) -> u64 {
            const { assert!(W == LINE_WORDS, "a line a vector") };
            let SimpleMode20 { ptr, start, end, key } = c;
            let lanes = V::from_array($lane_offsets);
            let lines = (end - start) / LINE_WORDS;
            let mut line = ptr.add(start) as *const u64;
            let steps_end = ptr.add(start + lines / W * W * LINE_WORDS) as *const u64;
            let stop = ptr.add(start + lines * LINE_WORDS) as *const u64;
            let keys = V::splat(key);
            let mut at = V::splat((line as usize as u64).wrapping_add(key)) + lanes * V::splat(8 * LINE_WORDS as u64);
            let step_bytes = V::splat((W * 8 * LINE_WORDS) as u64);
            let mut acc = [V::splat(0); 4];
            while line < steps_end {
                let (seeds, steps) = mode20_lanes(at, keys);
                for j in 0..W {
                    acc[j % 4] |= *(line.add(j * LINE_WORDS) as *const V) ^ (V::splat(seeds[j]) + V::splat(steps[j]) * lanes);
                }
                at += step_bytes;
                line = line.wrapping_add(W * LINE_WORDS);
            }
            while line < stop {
                let (seed, step) = pattern_gen::mode20_line(line as usize, key);
                acc[0] |= *(line as *const V) ^ (V::splat(seed) + V::splat(step) * lanes);
                line = line.wrapping_add(LINE_WORDS);
            }
            ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or()
        }
    };
}

/// A width's sequential mode 30 loops, `m30_write` and `m30_verify`, inside its `simple_simd_loops!` module. `by_line` takes each line from
/// `pattern_gen::mode30_line`, its hash in scalar code, the beat matched once outside the loop (`with_mode30_line!`), and verifies four
/// lines a step, each into its own accumulator (128 bits). `by_lanes` hashes `W` lines in the lanes of a vector at the beats with a closed
/// form (64, 32 and 16 bits; 12 and 24 go a line at a time, as `by_line`), each line built from its lane and stored, or checked before the
/// next is built, a step's vectors into the accumulators in turn (256 and 512 bits). Round 2's check on `Mode30::walk`, which the compiler
/// vectorizes with gathers, was dropped: in lanes, mode 30 ran 1.06x faster at 256 bits (Intel) and 1.07x at 512 (AMD Zen 5), where the
/// walk lost; Intel at 512 favoured the walk, but its AVX-512 is server-only (TODO 99, 2026-10-20).
macro_rules! simple_m30_seq_loops {
    (by_line, $lane_offsets:expr, $target_feature:literal) => {
        simple_m30_seq_loops!(@line_vectors);
        simple_m30_seq_loops!(@write_lines);
        simple_m30_seq_loops!(@verify_lines);

        /// The mode 30 write, a line at a time (`m30_write_lines`).
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        pub(super) unsafe fn m30_write(c: SimpleMode30) {
            m30_write_lines(c)
        }

        /// The mode 30 verify, four lines a step (`m30_verify_lines`).
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        pub(super) unsafe fn m30_verify(c: SimpleMode30) -> u64 {
            m30_verify_lines(c)
        }
    };
    (by_lanes, $lane_offsets:expr, $target_feature:literal) => {
        simple_m30_seq_loops!(@line_vectors);
        simple_m30_seq_loops!(@write_lines);
        simple_m30_seq_loops!(@verify_lines);
        simple_m30_seq_loops!(@lanes, $lane_offsets);
        simple_m30_seq_loops!(@write_lanes, $target_feature);
        simple_m30_seq_loops!(@verify_lanes);

        /// The mode 30 verify: `W` lines a step at 64, 32 and 16 bits (`m30_verify_lanes`), a line at a time at 12 and 24.
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        pub(super) unsafe fn m30_verify(c: SimpleMode30) -> u64 {
            use pattern_gen::BusBeat;
            match c.mode30.beat {
                BusBeat::Bits64 => m30_verify_lanes::<64>(c),
                BusBeat::Bits32 => m30_verify_lanes::<32>(c),
                BusBeat::Bits16 => m30_verify_lanes::<16>(c),
                // The beat a constant, so each is compiled alone
                BusBeat::Bits12 => m30_verify_lines(m30_at_beat(c, BusBeat::Bits12)),
                BusBeat::Bits24 => m30_verify_lines(m30_at_beat(c, BusBeat::Bits24)),
            }
        }
    };
    // A line at a time, from `pattern_gen::mode30_line`: `by_line`'s loops, and the modelled beats'
    (@line_vectors) => {
        /// A mode 30 line's words as its vectors.
        #[inline(always)]
        fn m30_line_vectors(w: [u64; LINE_WORDS]) -> [V; LINE_WORDS / W] {
            std::array::from_fn(|j| V::from_array(std::array::from_fn(|l| w[j * W + l])))
        }
    };
    (@write_lines) => {
        /// The mode 30 write a line at a time, the beat matched once outside the loop. Each vector a volatile store: at 64, 32 and 16 bits
        /// a line is one or two values, and the compiler merged the 128-bit variant's equal 16 B stores into 32 B ones (Rule 6.11).
        #[inline(always)]
        unsafe fn m30_write_lines(c: SimpleMode30) {
            let SimpleMode30 { ptr, start, end, mode30 } = c;
            debug_assert!(start.is_multiple_of(LINE_WORDS) && end.is_multiple_of(LINE_WORDS), "mode 30 needs whole lines: {start}..{end}");
            let stop = ptr.wrapping_add(end);
            with_mode30_line!(mode30, |expected| {
                let mut line = ptr.add(start);
                while line < stop {
                    for (j, v) in m30_line_vectors(expected(line)).into_iter().enumerate() {
                        line.add(j * W).cast::<V>().write_volatile(v);
                    }
                    line = line.wrapping_add(LINE_WORDS);
                }
            })
        }
    };
    (@verify_lines) => {
        /// The mode 30 verify a line at a time, four lines a step, each into its own accumulator, to a bound pointer; the lines past the
        /// last step, under four, into the first.
        #[inline(always)]
        unsafe fn m30_verify_lines(c: SimpleMode30) -> u64 {
            let SimpleMode30 { ptr, start, end, mode30 } = c;
            debug_assert!(start.is_multiple_of(LINE_WORDS) && end.is_multiple_of(LINE_WORDS), "mode 30 needs whole lines: {start}..{end}");
            let steps_end = ptr.wrapping_add(start + (end - start) / (4 * LINE_WORDS) * (4 * LINE_WORDS)) as *const u64;
            let stop = ptr.wrapping_add(end) as *const u64;
            let mut acc = [V::splat(0); 4];
            with_mode30_line!(mode30, |expected| {
                let mut line = ptr.add(start) as *const u64;
                while line < steps_end {
                    for (k, a) in acc.iter_mut().enumerate() {
                        let at = line.add(k * LINE_WORDS);
                        for (j, v) in m30_line_vectors(expected(at)).into_iter().enumerate() {
                            *a |= *(at.add(j * W) as *const V) ^ v;
                        }
                    }
                    line = line.wrapping_add(4 * LINE_WORDS);
                }
                while line < stop {
                    for (j, v) in m30_line_vectors(expected(line)).into_iter().enumerate() {
                        acc[0] |= *(line.add(j * W) as *const V) ^ v;
                    }
                    line = line.wrapping_add(LINE_WORDS);
                }
            });
            ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or()
        }
    };
    // `W` lines in the lanes of a vector: the beats with a closed form
    (@lanes, $lane_offsets:expr) => {
        /// The lines' mode 30 words at `BITS` bits, 64, 32 or 16, a lane a line: the value of the line at the lane's address
        /// (`pattern_gen::mode30_line`'s `balanced_bytes` of its hash, whose definitions this repeats; the loop tests check it against
        /// them), `at` the address plus the key, the hash's first sum, then its line's first word (`bus_flip_line`'s closed forms), which
        /// at 32 and 16 bits is every word of the line.
        #[inline(always)]
        fn m30_words<const BITS: u32>(at: V, m: (V, V)) -> V {
            let low_nibbles = V::splat(0x0F0F_0F0F_0F0F_0F0F);
            let mut x = splitmix(at, m) & V::splat(0xFFFF_FFFF);
            x = (x | (x << V::splat(16))) & V::splat(0x0000_FFFF_0000_FFFF);
            x = (x | (x << V::splat(8))) & V::splat(0x00FF_00FF_00FF_00FF);
            x = (x | (x << V::splat(4))) & low_nibbles;
            let a = x | ((!x & low_nibbles) << V::splat(4));
            match BITS {
                64 => a,
                32 => (a & V::splat(0xFFFF_FFFF)) | (!a << V::splat(32)),
                16 => {
                    let half = V::splat(0xFFFF);
                    let pair = (a & half) | ((!a & half) << V::splat(16));
                    pair | (pair << V::splat(32))
                }
                _ => unreachable!("mode 30 has no closed form at {BITS} bits"),
            }
        }

        /// What a mode 30 line's vector at `BITS` bits holds over its first word in each lane: at 64 bits the odd words are its inverse, at
        /// 32 and 16 bits every word is the first.
        #[inline(always)]
        fn m30_inversion<const BITS: u32>() -> V {
            if BITS == 64 { V::from_array($lane_offsets.map(|l: u64| 0u64.wrapping_sub(l & 1))) } else { V::splat(0) }
        }

        /// The step of `W` lines the lanes loops take in the whole lines `[start, end)` of `ptr`: `(steps_end, stop)`, the end of the last
        /// whole step and of the lines.
        #[inline(always)]
        fn m30_steps(ptr: *mut u64, start: usize, end: usize) -> (*mut u64, *mut u64) {
            debug_assert!(start.is_multiple_of(LINE_WORDS) && end.is_multiple_of(LINE_WORDS), "mode 30 needs whole lines: {start}..{end}");
            (ptr.wrapping_add(start + (end - start) / (W * LINE_WORDS) * (W * LINE_WORDS)), ptr.wrapping_add(end))
        }

        /// The first sums of the hashes of the `W` lines from `line`, `key` added.
        #[inline(always)]
        fn m30_sums(line: *const u64, key: u64) -> V {
            V::splat((line as u64).wrapping_add(key)) + V::from_array($lane_offsets) * V::splat(8 * LINE_WORDS as u64)
        }

        /// The beat of `BITS` bits (64, 32 or 16), for the lines past a lanes loop's last step.
        #[inline(always)]
        fn m30_beat<const BITS: u32>() -> pattern_gen::BusBeat {
            match BITS {
                64 => pattern_gen::BusBeat::Bits64,
                32 => pattern_gen::BusBeat::Bits32,
                _ => pattern_gen::BusBeat::Bits16,
            }
        }

        /// `c` at the beat `beat`, which its own is: a constant, so the lines loops, which match the beat (`with_mode30_line!`), are
        /// compiled for it alone.
        #[inline(always)]
        fn m30_at_beat(c: SimpleMode30, beat: pattern_gen::BusBeat) -> SimpleMode30 {
            SimpleMode30 { mode30: Mode30 { beat, ..c.mode30 }, ..c }
        }
    };
    (@write_lanes, $target_feature:literal) => {
        /// The mode 30 write at `BITS` bits: `W` lines a step, hashed in the lanes of a vector, each line its lane's word, the inversion
        /// applied, in its vectors, in address order to a bound pointer; the lines past the last step from `pattern_gen::mode30_line`.
        #[inline(always)]
        unsafe fn m30_write_lanes<const BITS: u32>(c: SimpleMode30) {
            let SimpleMode30 { ptr, start, end, mode30 } = c;
            let (steps_end, stop) = m30_steps(ptr, start, end);
            let (m, inversion) = (splitmix_multipliers(), m30_inversion::<BITS>());
            let mut line = ptr.add(start);
            let mut at = m30_sums(line, mode30.key);
            while line < steps_end {
                let words = m30_words::<BITS>(at, m);
                for l in 0..W {
                    let v = V::splat(words[l]) ^ inversion;
                    for j in 0..LINE_WORDS / W {
                        *(line.add(l * LINE_WORDS + j * W) as *mut V) = v;
                    }
                }
                at += V::splat((W * 8 * LINE_WORDS) as u64);
                line = line.wrapping_add(W * LINE_WORDS);
            }
            while line < stop {
                for (j, v) in m30_line_vectors(pattern_gen::mode30_line(line as usize, mode30.key, m30_beat::<BITS>())).into_iter().enumerate() {
                    *(line.add(j * W) as *mut V) = v;
                }
                line = line.wrapping_add(LINE_WORDS);
            }
        }

        /// The mode 30 write: `W` lines a step at 64, 32 and 16 bits (`m30_write_lanes`), a line at a time at 12 and 24, the modelled
        /// beats, whose words each take their own shift of the line's value.
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        pub(super) unsafe fn m30_write(c: SimpleMode30) {
            use pattern_gen::BusBeat;
            match c.mode30.beat {
                BusBeat::Bits64 => m30_write_lanes::<64>(c),
                BusBeat::Bits32 => m30_write_lanes::<32>(c),
                BusBeat::Bits16 => m30_write_lanes::<16>(c),
                // The beat a constant, so each is compiled alone
                BusBeat::Bits12 => m30_write_lines(m30_at_beat(c, BusBeat::Bits12)),
                BusBeat::Bits24 => m30_write_lines(m30_at_beat(c, BusBeat::Bits24)),
            }
        }
    };
    (@verify_lanes) => {
        /// The mode 30 verify at `BITS` bits: the write's lines, each built from its lane and checked before the next (Rule 6.12), a step's
        /// vectors into the four accumulators in turn; the lines past the last step into the first.
        #[inline(always)]
        unsafe fn m30_verify_lanes<const BITS: u32>(c: SimpleMode30) -> u64 {
            let SimpleMode30 { ptr, start, end, mode30 } = c;
            let (steps_end, stop) = m30_steps(ptr, start, end);
            let (steps_end, stop) = (steps_end as *const u64, stop as *const u64);
            let (m, inversion) = (splitmix_multipliers(), m30_inversion::<BITS>());
            let mut line = ptr.add(start) as *const u64;
            let mut at = m30_sums(line, mode30.key);
            let mut acc = [V::splat(0); 4];
            while line < steps_end {
                let words = m30_words::<BITS>(at, m);
                for l in 0..W {
                    let v = V::splat(words[l]) ^ inversion;
                    for j in 0..LINE_WORDS / W {
                        acc[(l * (LINE_WORDS / W) + j) % 4] |= *(line.add(l * LINE_WORDS + j * W) as *const V) ^ v;
                    }
                }
                at += V::splat((W * 8 * LINE_WORDS) as u64);
                line = line.wrapping_add(W * LINE_WORDS);
            }
            while line < stop {
                for (j, v) in m30_line_vectors(pattern_gen::mode30_line(line as usize, mode30.key, m30_beat::<BITS>())).into_iter().enumerate() {
                    acc[0] |= *(line.add(j * W) as *const V) ^ v;
                }
                line = line.wrapping_add(LINE_WORDS);
            }
            ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or()
        }
    };
}

/// Stamps a width's SimpleTest loops into module `$module`: `$simd_type` vectors of `$w` words, lanes `$lane_offsets`, NT stores through
/// `$stream_fn` on `$arch_type`, the sequential mode 20 and 30 loops `$m20` and `$m30` (`simple_m20_seq_loops!`, `simple_m30_seq_loops!`).
/// Every numbered mode's sequential write and verify is here, one each a width, which SimpleTest runs at its width and Bench-Init/Verify at
/// the run's (TODO 99). Each verify returns its accumulators ORed, nonzero when a word differs; the caller rescans.
macro_rules! simple_simd_loops {
    ($module:ident, $simd_type:ty, $w:expr, $lane_offsets:expr, $arch_type:ty, $stream_fn:path, $m20:ident, $m30:ident, $target_feature:literal) => {
        mod $module {
            use super::*;

            type V = $simd_type;
            const W: usize = $w;

            /// Where the positional steps run in the whole vectors of words `[start, end)` (`start` on a vector, as every access is), which
            /// end at `whole`: `(first, last, whole)`, the steps `[first, last)` of four vectors each starting on a multiple of `4 * W`,
            /// the head `[start, first)` and the tail `[last, whole)` a vector at a time. A chunk of whole pages has neither.
            #[inline(always)]
            fn pos_steps(start: usize, end: usize) -> (usize, usize, usize) {
                debug_assert!(start.is_multiple_of(W), "chunk not aligned to SIMD width");
                let whole = start + (end - start) / W * W;
                let first = start.next_multiple_of(4 * W).min(whole);
                (first, first + (whole - first) / (4 * W) * (4 * W), whole)
            }

            /// Vector `k`'s value in a step is the step's first index XOR constant `k`: that index is a multiple of `4 * W`, so adding a
            /// word's offset in the step, `k * W + lane` (under `4 * W`), is XORing it, and `(at + offset) ^ base == at ^ (offset ^ base)`.
            #[inline(always)]
            fn pos_constants(base: u64) -> [V; 4] {
                std::array::from_fn(|k| (V::from_array($lane_offsets) + V::splat((k * W) as u64)) ^ V::splat(base))
            }

            /// The positional write of the head or tail, words `[from, to)` (whole vectors), a vector at a time, to a bound pointer (from a
            /// count the compiler unrolls it).
            #[target_feature(enable = $target_feature)]
            #[cold]
            #[inline(never)]
            unsafe fn pos_write_rest(ptr: *mut u64, from: usize, to: usize, base: u64) {
                let base = V::splat(base);
                let mut idx = V::splat(from as u64) + V::from_array($lane_offsets);
                let mut p = ptr.add(from) as *mut V;
                let stop = ptr.add(to) as *mut V;
                while p < stop {
                    *p = idx ^ base;
                    idx += V::splat(W as u64);
                    p = p.wrapping_add(1);
                }
            }

            /// The positional write: `i ^ base` to each word, four vectors a step in address order, each one XOR of the step's first index
            /// with its constant (`pos_constants`), run to a bound pointer (Rule 6.3); the head and tail a vector at a time.
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn pos_write(c: SimplePositional) {
                let SimplePositional { ptr, start, end, base } = c;
                debug_assert!((end - start).is_multiple_of(W), "chunk not aligned to SIMD width");
                let (first, last, whole) = pos_steps(start, end);
                if first > start {
                    pos_write_rest(ptr, start, first, base);
                }
                let k = pos_constants(base);
                let four = V::splat(4 * W as u64);
                let mut at = V::splat(first as u64);
                let mut p = ptr.add(first) as *mut V;
                let stop = ptr.add(last) as *mut V;
                while p < stop {
                    *p = at ^ k[0];
                    *p.add(1) = at ^ k[1];
                    *p.add(2) = at ^ k[2];
                    *p.add(3) = at ^ k[3];
                    at += four;
                    p = p.wrapping_add(4);
                }
                if last < whole {
                    pos_write_rest(ptr, last, whole, base);
                }
            }

            /// The positional write in non-temporal stores (SimpleNT), four a step (the manual unroll, `doc/nt_stores.md`), then the rest
            /// one at a time, and an SFENCE.
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn pos_write_nt(c: SimplePositional) {
                let SimplePositional { ptr, start, end, base } = c;
                let base = V::splat(base);
                let (w1, w2, w3, w4) = (V::splat(W as u64), V::splat(2 * W as u64), V::splat(3 * W as u64), V::splat(4 * W as u64));
                let mut idx = V::splat(start as u64) + V::from_array($lane_offsets);
                let mut p = ptr.add(start);
                let vectors = (end - start) / W;
                for _ in 0..vectors / 4 {
                    let (v0, v1, v2, v3) = (idx ^ base, (idx + w1) ^ base, (idx + w2) ^ base, (idx + w3) ^ base);
                    $stream_fn(p as *mut $arch_type, std::mem::transmute::<V, $arch_type>(v0));
                    $stream_fn(p.add(W) as *mut $arch_type, std::mem::transmute::<V, $arch_type>(v1));
                    $stream_fn(p.add(2 * W) as *mut $arch_type, std::mem::transmute::<V, $arch_type>(v2));
                    $stream_fn(p.add(3 * W) as *mut $arch_type, std::mem::transmute::<V, $arch_type>(v3));
                    idx += w4;
                    p = p.wrapping_add(4 * W);
                }
                for _ in 0..vectors % 4 {
                    $stream_fn(p as *mut $arch_type, std::mem::transmute::<V, $arch_type>(idx ^ base));
                    idx += w1;
                    p = p.wrapping_add(W);
                }
                std::arch::x86_64::_mm_sfence();
            }

            /// The positional verify of the head or tail, words `[from, to)` (whole vectors), a vector at a time to a bound pointer: its
            /// differences ORed.
            #[target_feature(enable = $target_feature)]
            #[cold]
            #[inline(never)]
            unsafe fn pos_verify_rest(ptr: *const u64, from: usize, to: usize, base: u64) -> u64 {
                let base = V::splat(base);
                let mut idx = V::splat(from as u64) + V::from_array($lane_offsets);
                let mut p = ptr.add(from) as *const V;
                let stop = ptr.add(to) as *const V;
                let mut acc = V::splat(0);
                while p < stop {
                    acc |= *p ^ (idx ^ base);
                    idx += V::splat(W as u64);
                    p = p.wrapping_add(1);
                }
                acc.reduce_or()
            }

            /// The positional verify: four vectors a step in address order, each XORed with the step's first index and its constant
            /// (`pos_constants`) into its own accumulator, run to a bound pointer (Rule 6.3); the head and tail a vector at a time.
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn pos_verify(c: SimplePositional) -> u64 {
                let SimplePositional { ptr, start, end, base } = c;
                debug_assert!((end - start).is_multiple_of(W), "chunk not aligned to SIMD width");
                let (first, last, whole) = pos_steps(start, end);
                let mut rest = 0;
                if first > start {
                    rest |= pos_verify_rest(ptr, start, first, base);
                }
                let k = pos_constants(base);
                let four = V::splat(4 * W as u64);
                let mut at = V::splat(first as u64);
                let mut p = ptr.add(first) as *const V;
                let stop = ptr.add(last) as *const V;
                let mut acc = [V::splat(0); 4];
                while p < stop {
                    acc[0] |= *p ^ (at ^ k[0]);
                    acc[1] |= *p.add(1) ^ (at ^ k[1]);
                    acc[2] |= *p.add(2) ^ (at ^ k[2]);
                    acc[3] |= *p.add(3) ^ (at ^ k[3]);
                    at += four;
                    p = p.wrapping_add(4);
                }
                if last < whole {
                    rest |= pos_verify_rest(ptr, last, whole, base);
                }
                ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or() | rest
            }

            /// The positional write on TM5's strided walk (TODO 93): each line `i ^ base` in `W`-word stores.
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn pos_write_str(c: SimplePositional, period: usize) {
                let SimplePositional { ptr, start, end, base } = c;
                let base = V::splat(base);
                // Each vector's lanes, from the line's first word
                let lanes: [V; LINE_WORDS / W] = std::array::from_fn(|j| V::from_array($lane_offsets) + V::splat((j * W) as u64));
                strided_walk!(prefetch_line, ptr, start, end, period, offset, |line, offset| {
                    let at = V::splat(offset as u64);
                    for (j, &lane) in lanes.iter().enumerate() {
                        *(line.add(j * W) as *mut V) = (at + lane) ^ base;
                    }
                });
            }

            /// The positional verify on the strided walk: a line a step, in the walk's order, its vectors into the accumulators in turn
            /// (four at 128 bits, two at 256, one at 512, where a line is one vector). Four lines a step would take the period, a run-time
            /// value, as an index register.
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn pos_verify_str(c: SimplePositional, period: usize) -> u64 {
                let SimplePositional { ptr, start, end, base } = c;
                let base = V::splat(base);
                let lanes: [V; LINE_WORDS / W] = std::array::from_fn(|j| V::from_array($lane_offsets) + V::splat((j * W) as u64));
                let mut acc = [V::splat(0); 4];
                strided_walk!(prefetch_line, ptr, start, end, period, offset, |line, offset| {
                    let at = V::splat(offset as u64);
                    for (j, &lane) in lanes.iter().enumerate() {
                        acc[j % 4] |= *(line.add(j * W) as *const V) ^ ((at + lane) ^ base);
                    }
                });
                ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or()
            }

            simple_m20_seq_loops!($m20, $lane_offsets, $target_feature);

            /// The mode 20 write on TM5's strided walk: the sequential write's lines.
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn m20_write_str(c: SimpleMode20, period: usize) {
                let SimpleMode20 { ptr, start, end, key } = c;
                let lanes = V::from_array($lane_offsets);
                strided_walk!(prefetch_line, ptr, start, end, period, |line| {
                    let (seed, step) = pattern_gen::mode20_line(line as usize, key);
                    let advance = V::splat(step.wrapping_mul(W as u64));
                    let mut words = V::splat(seed) + V::splat(step) * lanes;
                    for j in 0..LINE_WORDS / W {
                        *(line.add(j * W) as *mut V) = words;
                        words += advance;
                    }
                });
            }

            /// The mode 20 verify on the strided walk: a line a step, its vectors into the accumulators in turn, as `pos_verify_str`.
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn m20_verify_str(c: SimpleMode20, period: usize) -> u64 {
                let SimpleMode20 { ptr, start, end, key } = c;
                let lanes = V::from_array($lane_offsets);
                let mut acc = [V::splat(0); 4];
                strided_walk!(prefetch_line, ptr, start, end, period, |line| {
                    let (seed, step) = pattern_gen::mode20_line(line as usize, key);
                    let advance = V::splat(step.wrapping_mul(W as u64));
                    let mut words = V::splat(seed) + V::splat(step) * lanes;
                    for j in 0..LINE_WORDS / W {
                        acc[j % 4] |= *(line.add(j * W) as *const V) ^ words;
                        words += advance;
                    }
                });
                ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or()
            }

            simple_m30_seq_loops!($m30, $lane_offsets, $target_feature);

            // ── The per-word numbered modes (0, 1 and 13) and mode 2 ──────────────────────────

            /// The splitmix64 finalizer of each lane (`pattern_gen::pattern_mode13`, whose definition it repeats; the loop tests check it
            /// against that): `h` the sum of an index and the seed (mode 13) or of a line's address and the key (modes 20 and 30), `m` its
            /// two multipliers (`splitmix_multipliers`).
            #[inline(always)]
            fn splitmix(mut h: V, m: (V, V)) -> V {
                h ^= h >> V::splat(30);
                h *= m.0;
                h ^= h >> V::splat(27);
                h *= m.1;
                h ^ (h >> V::splat(31))
            }

            /// `splitmix`'s multipliers, a vector each.
            #[inline(always)]
            fn splitmix_multipliers() -> (V, V) {
                (V::splat(0xbf58476d1ce4e5b9), V::splat(0x94d049bb133111eb))
            }

            /// The steps of four vectors a per-word loop takes in words `[start, end)`: `(first, last)`, from the first multiple of `4 * W`
            /// to the end of the last whole step. The words either side, under a step each (none on chunks of whole pages), go a word at a
            /// time out of line (`simple_test_v2_loops::words_write_rest`).
            #[inline(always)]
            fn word_steps(start: usize, end: usize) -> (usize, usize) {
                let first = start.next_multiple_of(4 * W).min(end);
                (first, first + (end - first) / (4 * W) * (4 * W))
            }

            /// The indices of the words of the vector at word `first`.
            #[inline(always)]
            fn indices(first: usize) -> V {
                V::splat(first as u64) + V::from_array($lane_offsets)
            }

            /// Mode 0 at word `first` (`pattern_gen::pattern_mode0`: the seed XOR the index times the golden-ratio constant, inverted on
            /// odd 4 KiB pages): `seed` with `first`'s page's inversion folded in, the products of its vector, and a vector's product. Both
            /// constants come from `pattern_mode0` (the multiplier is word 1's value under a zero seed, the inversion word `first`'s less
            /// its product), so a change to its form fails the loop tests rather than going unseen.
            #[inline(always)]
            fn m0_start(seed: u64, first: usize) -> (V, V, V) {
                let golden = pattern_gen::pattern_mode0(1, 0);
                let inversion = pattern_gen::pattern_mode0(first as u64, 0) ^ (first as u64).wrapping_mul(golden);
                (V::splat(seed ^ inversion), indices(first) * V::splat(golden), V::splat(golden.wrapping_mul(W as u64)))
            }

            /// The end of the 4 KiB page word `first` of `ptr` is on.
            #[inline(always)]
            fn page_end(ptr: *mut u64, first: usize) -> *mut V {
                ptr.wrapping_add(first - first % PAGE_WORDS + PAGE_WORDS) as *mut V
            }

            /// The mode 0 write: a page at a time, the page's inversion folded into the seed, four vectors a step in address order, each
            /// one XOR of the seed and its product, the product stepped by an add a vector (Bench-Init-TM5-0's addition, TODO 99 round 3; a
            /// multiply a vector before), to bound pointers.
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn m0_write(c: SimpleWords<0>) {
                let SimpleWords { ptr, start, end, .. } = c;
                let (first, last) = word_steps(start, end);
                if start < first {
                    simple_test_v2_loops::words_write_rest(c, start, first);
                }
                let (mut seed, mut product, advance) = m0_start(c.seed, first);
                let mut p = ptr.add(first) as *mut V;
                let stop = ptr.add(last) as *mut V;
                let mut page = page_end(ptr, first);
                while p < stop {
                    let to = if page < stop { page } else { stop };
                    while p < to {
                        for k in 0..4 {
                            *p.add(k) = seed ^ product;
                            product += advance;
                        }
                        p = p.wrapping_add(4);
                    }
                    // The next page's inversion
                    seed = !seed;
                    page = page.wrapping_add(PAGE_WORDS / W);
                }
                if last < end {
                    simple_test_v2_loops::words_write_rest(c, last, end);
                }
            }

            /// The mode 0 verify: the write's values, each step's four vectors into four accumulators.
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn m0_verify(c: SimpleWords<0>) -> u64 {
                let SimpleWords { ptr, start, end, .. } = c;
                let (first, last) = word_steps(start, end);
                let (mut seed, mut product, advance) = m0_start(c.seed, first);
                let mut p = ptr.add(first) as *const V;
                let stop = ptr.add(last) as *const V;
                let mut page = page_end(ptr, first) as *const V;
                let mut acc = [V::splat(0); 4];
                while p < stop {
                    let to = if page < stop { page } else { stop };
                    while p < to {
                        for (k, a) in acc.iter_mut().enumerate() {
                            *a |= *p.add(k) ^ (seed ^ product);
                            product += advance;
                        }
                        p = p.wrapping_add(4);
                    }
                    seed = !seed;
                    page = page.wrapping_add(PAGE_WORDS / W);
                }
                let mut seen = ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or();
                if start < first {
                    seen |= simple_test_v2_loops::words_verify_rest(c, start, first);
                }
                if last < end {
                    seen |= simple_test_v2_loops::words_verify_rest(c, last, end);
                }
                seen
            }

            /// Mode 1's inversion of each lane's word (`pattern_gen::pattern_mode1`): all ones on the odd lines of `1 << cl_shift` words.
            #[inline(always)]
            fn m1_mask(idx: V, cl_shift: u32) -> V {
                V::splat(0) - ((idx >> V::splat(u64::from(cl_shift))) & V::splat(1))
            }

            /// Mode 1's value of each lane's word: the seed less three times its index, inverted (`m1_mask`).
            #[inline(always)]
            fn m1_word(idx: V, seed: V, cl_shift: u32) -> V {
                (seed - idx * V::splat(3)) ^ m1_mask(idx, cl_shift)
            }

            /// How the mode 1 loops take the inversion, from the line (`1 << cl_shift` words) against a step (`4 * W`): `Fixed` when two
            /// lines divide a step, so each of a step's vectors keeps its mask and only its value steps (two operations a vector rather
            /// than seven, Bench-Init-TM5-1's fill, TODO 99 round 3b); `Flip` when a line is a step (128 bits on 64 B lines), a step's
            /// vectors sharing one mask, inverted each step; else `Index`, each vector's from its indices.
            #[inline(always)]
            fn m1_shape(cl_shift: u32) -> M1Shape {
                let line = 1usize << cl_shift;
                if (4 * W).is_multiple_of(2 * line) {
                    M1Shape::Fixed
                } else if line == 4 * W {
                    M1Shape::Flip
                } else {
                    M1Shape::Index
                }
            }

            /// Mode 1's start at word `first`: the indices of the step's four vectors, the value of its first (the seed less three times
            /// the index), and a vector's step down.
            #[inline(always)]
            fn m1_start(seed: u64, first: usize) -> ([V; 4], V, V) {
                let idx: [V; 4] = std::array::from_fn(|k| indices(first + k * W));
                (idx, V::splat(seed) - idx[0] * V::splat(3), V::splat((3 * W) as u64))
            }

            /// The mode 1 write: four vectors a step, in address order, to bound pointers, the value stepped down by a subtraction a vector
            /// and the inversion as `m1_shape` gives it.
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn m1_write(c: SimpleWords<1>) {
                let SimpleWords { ptr, start, end, seed, cl_shift } = c;
                let (first, last) = word_steps(start, end);
                if start < first {
                    simple_test_v2_loops::words_write_rest(c, start, first);
                }
                let (idx, mut value, down) = m1_start(seed, first);
                let mut p = ptr.add(first) as *mut V;
                let stop = ptr.add(last) as *mut V;
                match m1_shape(cl_shift) {
                    M1Shape::Fixed => {
                        let mask = idx.map(|i| m1_mask(i, cl_shift));
                        while p < stop {
                            for (k, &mask) in mask.iter().enumerate() {
                                *p.add(k) = value ^ mask;
                                value -= down;
                            }
                            p = p.wrapping_add(4);
                        }
                    }
                    M1Shape::Flip => {
                        // A step is a line, so every lane of the step has the first one's mask
                        let mut mask = m1_mask(idx[0], cl_shift);
                        while p < stop {
                            for k in 0..4 {
                                *p.add(k) = value ^ mask;
                                value -= down;
                            }
                            mask = !mask;
                            p = p.wrapping_add(4);
                        }
                    }
                    M1Shape::Index => {
                        let (seed, mut at) = (V::splat(seed), idx[0]);
                        while p < stop {
                            for k in 0..4 {
                                *p.add(k) = m1_word(at, seed, cl_shift);
                                at += V::splat(W as u64);
                            }
                            p = p.wrapping_add(4);
                        }
                    }
                }
                if last < end {
                    simple_test_v2_loops::words_write_rest(c, last, end);
                }
            }

            /// The mode 1 verify: the write's values, each step's four vectors into four accumulators.
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn m1_verify(c: SimpleWords<1>) -> u64 {
                let SimpleWords { ptr, start, end, seed, cl_shift } = c;
                let (first, last) = word_steps(start, end);
                let (idx, mut value, down) = m1_start(seed, first);
                let mut p = ptr.add(first) as *const V;
                let stop = ptr.add(last) as *const V;
                let mut acc = [V::splat(0); 4];
                match m1_shape(cl_shift) {
                    M1Shape::Fixed => {
                        let mask = idx.map(|i| m1_mask(i, cl_shift));
                        while p < stop {
                            for (k, a) in acc.iter_mut().enumerate() {
                                *a |= *p.add(k) ^ (value ^ mask[k]);
                                value -= down;
                            }
                            p = p.wrapping_add(4);
                        }
                    }
                    M1Shape::Flip => {
                        let mut mask = m1_mask(idx[0], cl_shift);
                        while p < stop {
                            for (k, a) in acc.iter_mut().enumerate() {
                                *a |= *p.add(k) ^ (value ^ mask);
                                value -= down;
                            }
                            mask = !mask;
                            p = p.wrapping_add(4);
                        }
                    }
                    M1Shape::Index => {
                        let (seed, mut at) = (V::splat(seed), idx[0]);
                        while p < stop {
                            for (k, a) in acc.iter_mut().enumerate() {
                                *a |= *p.add(k) ^ m1_word(at, seed, cl_shift);
                                at += V::splat(W as u64);
                            }
                            p = p.wrapping_add(4);
                        }
                    }
                }
                let mut seen = ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or();
                if start < first {
                    seen |= simple_test_v2_loops::words_verify_rest(c, start, first);
                }
                if last < end {
                    seen |= simple_test_v2_loops::words_verify_rest(c, last, end);
                }
                seen
            }

            /// The mode 13 write (`pattern_gen::pattern_mode13`): four vectors a step, in address order, each the hash of its sums of index
            /// and seed, the sum stepped by an add a vector (Bench-Init-TMR-13's one running sum, which leaves the 256-bit verify's
            /// emulated multiplies their registers).
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn m13_write(c: SimpleWords<13>) {
                let SimpleWords { ptr, start, end, seed, .. } = c;
                let (first, last) = word_steps(start, end);
                if start < first {
                    simple_test_v2_loops::words_write_rest(c, start, first);
                }
                let (m, advance) = (splitmix_multipliers(), V::splat(W as u64));
                let mut sum = indices(first) + V::splat(seed);
                let mut p = ptr.add(first) as *mut V;
                let stop = ptr.add(last) as *mut V;
                while p < stop {
                    for k in 0..4 {
                        *p.add(k) = splitmix(sum, m);
                        sum += advance;
                    }
                    p = p.wrapping_add(4);
                }
                if last < end {
                    simple_test_v2_loops::words_write_rest(c, last, end);
                }
            }

            /// The mode 13 verify: each vector's hash checked as it is computed, into its own of four accumulators.
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn m13_verify(c: SimpleWords<13>) -> u64 {
                let SimpleWords { ptr, start, end, seed, .. } = c;
                let (first, last) = word_steps(start, end);
                let (m, advance) = (splitmix_multipliers(), V::splat(W as u64));
                let mut sum = indices(first) + V::splat(seed);
                let mut p = ptr.add(first) as *const V;
                let stop = ptr.add(last) as *const V;
                let mut acc = [V::splat(0); 4];
                while p < stop {
                    for (k, a) in acc.iter_mut().enumerate() {
                        *a |= *p.add(k) ^ splitmix(sum, m);
                        sum += advance;
                    }
                    p = p.wrapping_add(4);
                }
                let mut seen = ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or();
                if start < first {
                    seen |= simple_test_v2_loops::words_verify_rest(c, start, first);
                }
                if last < end {
                    seen |= simple_test_v2_loops::words_verify_rest(c, last, end);
                }
                seen
            }

            /// A mode 2 line, `seed + j * step` (`pattern_gen::line_words`), as its vectors.
            #[inline(always)]
            fn m2_line(seed: u64, step: u64) -> [V; LINE_WORDS / W] {
                let advance = V::splat(step.wrapping_mul(W as u64));
                let mut words = V::splat(seed) + V::splat(step) * V::from_array($lane_offsets);
                std::array::from_fn(|_| {
                    let line = words;
                    words += advance;
                    line
                })
            }

            /// The mode 2 write: each page's chain from the page's address, a line a link, its vectors stored at fixed offsets from a
            /// walked pointer, each page and line to a bound pointer (from 64 lines a page the compiler addressed each line through an
            /// offset register).
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn m2_write(c: SimpleMode2) {
                let SimpleMode2 { ptr, start, end, mode2 } = c;
                debug_assert!(
                    start.is_multiple_of(PAGE_WORDS) && end.is_multiple_of(PAGE_WORDS),
                    "mode 2 needs whole pages: {start}..{end}"
                );
                let mut line = ptr.add(start);
                let stop = ptr.add(end);
                while line < stop {
                    let (mut seed, mut step) = pattern_gen::mode2_page_start(line as usize, mode2.thread_id, mode2.cycle);
                    let page_end = line.wrapping_add(PAGE_WORDS);
                    while line < page_end {
                        for (j, v) in m2_line(seed, step).into_iter().enumerate() {
                            *(line.add(j * W) as *mut V) = v;
                        }
                        (seed, step) = pattern_gen::mode2_evolve(seed, step, mode2.param0, mode2.param1);
                        line = line.wrapping_add(LINE_WORDS);
                    }
                }
            }

            /// The mode 2 verify: the write's chain, four lines a step, each into its own accumulator (SimpleTest's since TODO 99 round 3;
            /// Bench-Verify-TM5-2's had one).
            #[target_feature(enable = $target_feature)]
            #[inline(never)]
            pub(super) unsafe fn m2_verify(c: SimpleMode2) -> u64 {
                let SimpleMode2 { ptr, start, end, mode2 } = c;
                debug_assert!(
                    start.is_multiple_of(PAGE_WORDS) && end.is_multiple_of(PAGE_WORDS),
                    "mode 2 needs whole pages: {start}..{end}"
                );
                let mut acc = [V::splat(0); 4];
                let mut line = ptr.add(start) as *const u64;
                let stop = ptr.add(end) as *const u64;
                while line < stop {
                    let (mut seed, mut step) = pattern_gen::mode2_page_start(line as usize, mode2.thread_id, mode2.cycle);
                    let page_end = line.wrapping_add(PAGE_WORDS);
                    while line < page_end {
                        for (k, a) in acc.iter_mut().enumerate() {
                            let at = line.add(k * LINE_WORDS);
                            for (j, v) in m2_line(seed, step).into_iter().enumerate() {
                                *a |= *(at.add(j * W) as *const V) ^ v;
                            }
                            (seed, step) = pattern_gen::mode2_evolve(seed, step, mode2.param0, mode2.param1);
                        }
                        line = line.wrapping_add(4 * LINE_WORDS);
                    }
                }
                ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or()
            }
        }
    };
}

/// How a width's mode 1 loops take the line inversion (`m1_shape`).
#[derive(Clone, Copy)]
enum M1Shape {
    Fixed,
    Flip,
    Index,
}

simple_simd_loops!(simple_test_v2_128_loops, u64x2, 2, [0, 1],
    std::arch::x86_64::__m128i, std::arch::x86_64::_mm_stream_si128, by_line, by_line,
    "sse4.2,sse4.1,ssse3,sse3,sse2,popcnt");
simple_simd_loops!(simple_test_v2_256_loops, u64x4, 4, [0, 1, 2, 3],
    std::arch::x86_64::__m256i, std::arch::x86_64::_mm256_stream_si256, by_4lanes, by_lanes,
    "avx2,avx,fma,bmi1,bmi2");
simple_simd_loops!(simple_test_v2_512_loops, u64x8, 8, [0, 1, 2, 3, 4, 5, 6, 7],
    std::arch::x86_64::__m512i, std::arch::x86_64::_mm512_stream_si512, by_lanes, by_lanes,
    "avx512f,avx512bw,avx512cd,avx512dq,avx512vl,avx2,avx,fma,bmi1,bmi2");

/// A positional verify of a chunk (modes 10 and 11, SimpleNT): the width's `$verify` on the chunk, or on each batch of `check_mask + 1`
/// vectors when an `ErrorCheckInterval` asks for one (none does yet), and the cold rescan of each chunk or batch whose accumulators saw a
/// difference.
macro_rules! simple_verify_positional {
    ($verify:path, $simd_w:expr, $ctx:expr, $base:expr, $test_name:expr) => {{
        let ctx: &ChunkCtx = $ctx;
        let base: u64 = $base;
        let mut total_errors = 0u64;
        let mut check = |start: usize, end: usize| {
            let seen = $verify(SimplePositional { ptr: ctx.ptr, start, end, base });
            if seen != 0 {
                total_errors += rescan_words(ctx.ptr, start, end, $test_name, seen, |idx| idx as u64 ^ base);
            }
        };
        match ctx.check_mask {
            Some(check_mask) => {
                let batch_elements = (check_mask as usize + 1) * $simd_w;
                let mut pos = ctx.chunk_start;
                let aligned_end = ctx.chunk_end - (ctx.chunk_end - ctx.chunk_start) % batch_elements;
                while pos < aligned_end {
                    check(pos, pos + batch_elements);
                    pos += batch_elements;
                }
                if pos < ctx.chunk_end {
                    check(pos, ctx.chunk_end);
                }
            }
            None => check(ctx.chunk_start, ctx.chunk_end),
        }
        total_errors
    }};
}

/// Master macro: stamps out a complete SIMD SimpleTest v2 function for a given width.
/// Three pattern paths: positional (idx^base, or idx^combined for mode 11), mode 20, and the other numbered modes (0, 1, 2, 13 and 30)
/// sequential, on the width's loops; strided, those run the shared loops (`simple_test_v2_strided`). Generates 5 specialized
/// `#[target_feature]` functions plus a lightweight dispatch function. This prevents LLVM from inlining all the code paths into one
/// mega-function, which caused 9K+ lines of assembly, 46 `vzeroupper` calls, and instruction cache pressure that made wider SIMD slower
/// than narrower.
///
/// Each specialized function contains one run_phased_test call with its closures (the numbered one a call a mode, its hot loops out of line
/// in the width's loops module), producing tight, focused assembly, and is `#[inline(never)]`: the 128-bit ones' features are the
/// baseline's, so the compiler inlined them all into the dispatch's caller. The dispatch
/// function has NO `#[target_feature]` so it compiles to a simple branch without pulling in SIMD register state.
macro_rules! simple_test_v2_impl {
    (
        $dispatch_fn:ident,
        $pos_seq_fn:ident,
        $pos_str_fn:ident,
        $m20_seq_fn:ident,
        $m20_str_fn:ident,
        $num_seq_fn:ident,
        $native_fn:ident,
        $test_name:literal,
        $simd_w:expr,
        $loops:ident,
        $target_feature:literal
    ) => {
        /// Modes 0, 1, 2, 13 and 30 sequential, on this width's own loops (`simple_simd_loops!`), which Bench-Init/Verify run at the run's
        /// width (TODO 99).
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        unsafe fn $num_seq_fn(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>, pattern: SimplePatternConfig,
        ) -> TestStats {
            let SimplePatternConfig { mode, param0, param1, test_name, .. } = pattern;
            let args = (blocks, thread_id, error_mode, timing, config, progress);
            let cl_shift = pattern_gen::cache_line_shift(config.cache_line_bytes);
            let seed = |ctx: &ChunkCtx| pattern_gen::block_seed(ctx.ptr as usize, ctx.thread_id, ctx.cycle);
            match mode {
                // Mode 0 (TM5-faithful): bit dispersion + branchless 4KB page complement
                0 => simple_numbered_run!(
                    args,
                    test_name,
                    |ctx: &ChunkCtx| SimpleWords::<0> {
                        ptr: ctx.ptr,
                        start: ctx.chunk_start,
                        end: ctx.chunk_end,
                        seed: seed(ctx),
                        cl_shift
                    },
                    $loops::m0_write,
                    $loops::m0_verify
                ),
                // Mode 1 (TM5-faithful): linear step + cache-line complement
                1 => simple_numbered_run!(
                    args,
                    test_name,
                    |ctx: &ChunkCtx| SimpleWords::<1> {
                        ptr: ctx.ptr,
                        start: ctx.chunk_start,
                        end: ctx.chunk_end,
                        seed: seed(ctx),
                        cl_shift
                    },
                    $loops::m1_write,
                    $loops::m1_verify
                ),
                // Mode 2 (TM5-faithful): TM5's evolving lines, the chain restarted per 4 KiB page
                2 => simple_numbered_run!(
                    args,
                    test_name,
                    |ctx: &ChunkCtx| SimpleMode2 {
                        ptr: ctx.ptr,
                        start: ctx.chunk_start,
                        end: ctx.chunk_end,
                        mode2: Mode2 { thread_id: ctx.thread_id, cycle: ctx.cycle, param0, param1 }
                    },
                    $loops::m2_write,
                    $loops::m2_verify
                ),
                // Mode 13 (TMR-native): a hash per word
                13 => simple_numbered_run!(
                    args,
                    test_name,
                    |ctx: &ChunkCtx| SimpleWords::<13> { ptr: ctx.ptr, start: ctx.chunk_start, end: ctx.chunk_end, seed: param0, cl_shift },
                    $loops::m13_write,
                    $loops::m13_verify
                ),
                // Mode 30 (TMR-native): each beat of a line the inverse of the one before
                30 => simple_numbered_run!(
                    args,
                    test_name,
                    |ctx: &ChunkCtx| SimpleMode30 {
                        ptr: ctx.ptr,
                        start: ctx.chunk_start,
                        end: ctx.chunk_end,
                        mode30: Mode30::new(ctx.thread_id, ctx.cycle, param0, param1)
                    },
                    $loops::m30_write,
                    $loops::m30_verify
                ),
                // Modes 10, 11 and 20 have functions of their own
                mode => unreachable!("{test_name}: mode {mode} has its own function"),
            }
        }

        /// Positional sequential — contiguous access with idx^base pattern.
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        unsafe fn $pos_seq_fn(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            let test_name = $test_name;
            let pattern_mode = config.pattern_mode.unwrap_or(0);
            let param0 = config.pattern_param0.unwrap_or(0xDEADBEEFDEADBEEF);
            let param1 = config.pattern_param1.unwrap_or(0xCAFEBABECAFEBABE);
            let base = match pattern_mode {
                1 | 11 => param0 ^ param1,
                _ => param0,
            };
            let chunk = |ctx: &ChunkCtx| SimplePositional { ptr: ctx.ptr, start: ctx.chunk_start, end: ctx.chunk_end, base };

            run_phased_test(
                blocks,
                thread_id,
                error_mode,
                timing,
                config,
                progress,
                test_name,
                TestAction::WriteVerify,
                1,
                false,
                config.test_reps,
                config.verify_reps,
                |ctx: &ChunkCtx| $loops::pos_write(chunk(ctx)),
                |ctx: &ChunkCtx| $loops::pos_write(chunk(ctx)),
                |ctx: &ChunkCtx| -> u64 { simple_verify_positional!($loops::pos_verify, $simd_w, ctx, base, test_name) },
            )
        }

        /// Positional strided — TM5's strided walk with the idx^base pattern (TODO 93).
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        unsafe fn $pos_str_fn(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            let test_name = $test_name;
            let pattern_mode = config.pattern_mode.unwrap_or(0);
            let param0 = config.pattern_param0.unwrap_or(0xDEADBEEFDEADBEEF);
            let param1 = config.pattern_param1.unwrap_or(0xCAFEBABECAFEBABE);
            let period = strided_period(config.parameter_context.as_ref().and_then(|ctx| ctx.stride_elements).unwrap_or(0));
            let base = match pattern_mode {
                1 | 11 => param0 ^ param1,
                _ => param0,
            };
            let chunk = |ctx: &ChunkCtx| SimplePositional { ptr: ctx.ptr, start: ctx.chunk_start, end: ctx.chunk_end, base };

            run_phased_test(
                blocks,
                thread_id,
                error_mode,
                timing,
                config,
                progress,
                test_name,
                TestAction::WriteVerify,
                1,
                false,
                config.test_reps,
                config.verify_reps,
                |ctx: &ChunkCtx| $loops::pos_write_str(chunk(ctx), period),
                |ctx: &ChunkCtx| $loops::pos_write_str(chunk(ctx), period),
                |ctx: &ChunkCtx| -> u64 {
                    let seen = $loops::pos_verify_str(chunk(ctx), period);
                    if seen == 0 {
                        return 0;
                    }
                    rescan_words(ctx.ptr, ctx.chunk_start, ctx.chunk_end, test_name, seen, |idx| idx as u64 ^ base)
                },
            )
        }

        /// Mode 20 sequential — contiguous access, each line hashed from its address.
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        unsafe fn $m20_seq_fn(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            let test_name = $test_name;
            let param0 = config.pattern_param0.unwrap_or(0xDEADBEEFDEADBEEF);
            let param1 = config.pattern_param1.unwrap_or(0xCAFEBABECAFEBABE);
            let mode20 = |ctx: &ChunkCtx| Mode20::new(ctx.thread_id, ctx.cycle, param0, param1);
            let chunk = |ctx: &ChunkCtx| SimpleMode20 { ptr: ctx.ptr, start: ctx.chunk_start, end: ctx.chunk_end, key: mode20(ctx).key };

            run_phased_test(
                blocks,
                thread_id,
                error_mode,
                timing,
                config,
                progress,
                test_name,
                TestAction::WriteVerify,
                1,
                false,
                config.test_reps,
                config.verify_reps,
                |ctx: &ChunkCtx| $loops::m20_write(chunk(ctx)),
                |ctx: &ChunkCtx| $loops::m20_write(chunk(ctx)),
                |ctx: &ChunkCtx| -> u64 {
                    let seen = $loops::m20_verify(chunk(ctx));
                    if seen == 0 {
                        return 0;
                    }
                    mode20(ctx).rescan(ctx.ptr, ctx.chunk_start, ctx.chunk_end, test_name, seen)
                },
            )
        }

        /// Mode 20 strided — TM5's strided walk, the same image as sequential (TODO 93).
        #[target_feature(enable = $target_feature)]
        #[inline(never)]
        unsafe fn $m20_str_fn(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            let test_name = $test_name;
            let param0 = config.pattern_param0.unwrap_or(0xDEADBEEFDEADBEEF);
            let param1 = config.pattern_param1.unwrap_or(0xCAFEBABECAFEBABE);
            let period = strided_period(config.parameter_context.as_ref().and_then(|ctx| ctx.stride_elements).unwrap_or(0));
            let mode20 = |ctx: &ChunkCtx| Mode20::new(ctx.thread_id, ctx.cycle, param0, param1);
            let chunk = |ctx: &ChunkCtx| SimpleMode20 { ptr: ctx.ptr, start: ctx.chunk_start, end: ctx.chunk_end, key: mode20(ctx).key };

            run_phased_test(
                blocks,
                thread_id,
                error_mode,
                timing,
                config,
                progress,
                test_name,
                TestAction::WriteVerify,
                1,
                false,
                config.test_reps,
                config.verify_reps,
                |ctx: &ChunkCtx| $loops::m20_write_str(chunk(ctx), period),
                |ctx: &ChunkCtx| $loops::m20_write_str(chunk(ctx), period),
                |ctx: &ChunkCtx| -> u64 {
                    let seen = $loops::m20_verify_str(chunk(ctx), period);
                    if seen == 0 {
                        return 0;
                    }
                    mode20(ctx).rescan(ctx.ptr, ctx.chunk_start, ctx.chunk_end, test_name, seen)
                },
            )
        }

        /// Dispatch — selects the right specialized function based on pattern mode and stride. No `#[target_feature]` so this compiles to a
        /// simple branch without SIMD register state.
        #[inline(always)]
        unsafe fn $dispatch_fn(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            // No pattern_mode: a native program, at this width
            if let Some(program) = config.native_program() {
                return $native_fn(blocks, thread_id, error_mode, timing, config, progress, NativeRun::simple(program, config));
            }
            // Modes 0, 1, 2, 13 and 30, each its own image (modes 0, 1, 2 and 13 used to write mode 10's here, TODO 3): sequential on this
            // width's loops, strided on the shared ones
            if matches!(config.pattern_mode, Some(0 | 1 | 2 | 13 | 30)) {
                let pattern = SimplePatternConfig::of(config, $test_name);
                return if pattern.stride > 0 {
                    simple_test_v2_strided(blocks, thread_id, error_mode, timing, config, progress, pattern)
                } else {
                    $num_seq_fn(blocks, thread_id, error_mode, timing, config, progress, pattern)
                };
            }
            let is_mode20 = config.pattern_mode.unwrap_or(0) == 20;
            let has_stride = config.parameter_context.as_ref().and_then(|ctx| ctx.stride_elements).map_or(false, |s| s > 0);

            match (is_mode20, has_stride) {
                (true, true) => $m20_str_fn(blocks, thread_id, error_mode, timing, config, progress),
                (true, false) => $m20_seq_fn(blocks, thread_id, error_mode, timing, config, progress),
                (false, true) => $pos_str_fn(blocks, thread_id, error_mode, timing, config, progress),
                (false, false) => $pos_seq_fn(blocks, thread_id, error_mode, timing, config, progress),
            }
        }
    };
}

// Stamp out SIMD SimpleTest v2 implementations for each width.
// Each invocation generates 4 specialized #[target_feature] functions + 1 dispatch.
simple_test_v2_impl!(simple_test_v2_128_impl,
    simple_test_v2_128_pos_seq, simple_test_v2_128_pos_str,
    simple_test_v2_128_m20_seq, simple_test_v2_128_m20_str, simple_test_v2_128_num_seq, simple_native_128,
    "Mem-SimpleV2-128", 2, simple_test_v2_128_loops,
    "sse4.2,sse4.1,ssse3,sse3,sse2,popcnt");
simple_test_v2_impl!(simple_test_v2_256_impl,
    simple_test_v2_256_pos_seq, simple_test_v2_256_pos_str,
    simple_test_v2_256_m20_seq, simple_test_v2_256_m20_str, simple_test_v2_256_num_seq, simple_native_256,
    "Mem-SimpleV2-256", 4, simple_test_v2_256_loops,
    "avx2,avx,fma,bmi1,bmi2");
simple_test_v2_impl!(simple_test_v2_512_impl,
    simple_test_v2_512_pos_seq, simple_test_v2_512_pos_str,
    simple_test_v2_512_m20_seq, simple_test_v2_512_m20_str, simple_test_v2_512_num_seq, simple_native_512,
    "Mem-SimpleV2-512", 8, simple_test_v2_512_loops,
    "avx512f,avx512bw,avx512cd,avx512dq,avx512vl,avx2,avx,fma,bmi1,bmi2");

/// SimpleTest v2 SSE2 (u64x2) — 128-bit SIMD.
///
/// # Safety
/// Caller must ensure all blocks contain valid, aligned, writable memory, and that the CPU has the width's instructions (the run leaves out
/// a test it can't run, `runner::leave_out_what_the_cpu_lacks`).
pub unsafe fn simple_test_v2_128_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    simple_test_v2_128_impl(blocks, thread_id, error_mode, timing, config, progress)
}

/// SimpleTest v2 AVX2 (u64x4) — 256-bit SIMD.
///
/// # Safety
/// Caller must ensure all blocks contain valid, aligned, writable memory, and that the CPU has the width's instructions (the run leaves out
/// a test it can't run, `runner::leave_out_what_the_cpu_lacks`).
pub unsafe fn simple_test_v2_256_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    simple_test_v2_256_impl(blocks, thread_id, error_mode, timing, config, progress)
}

/// SimpleTest v2 AVX-512 (u64x8) — 512-bit SIMD.
///
/// # Safety
/// Caller must ensure all blocks contain valid, aligned, writable memory, and that the CPU has the width's instructions (the run leaves out
/// a test it can't run, `runner::leave_out_what_the_cpu_lacks`).
pub unsafe fn simple_test_v2_512_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    simple_test_v2_512_impl(blocks, thread_id, error_mode, timing, config, progress)
}

// SimpleTest v2 auto-dispatch — selects best SIMD variant at runtime.
// SIMD variants handle both sequential and strided access (TM5's strided walk, TODO 93).
crate::auto_dispatch!(
    pub simple_test_v2_auto_multi,
    simple_test_v2_128_multi,
    simple_test_v2_256_multi,
    simple_test_v2_512_multi
);

// ─── SimpleTest on the native patterns (pattern spec v2, `crate::pattern`) ──────────────────────
//
// A SimpleTest whose config names no `pattern_mode` runs a native program: each write round writes one phase of it (a family, its pair's
// key, the polarity) and its verifies check that phase. Each width's kernel takes each line from the line functions' vector forms at its
// width (`with_phase_vectors!`, so the 128-bit variant stays 128-bit); tests check every width writes the same image. Per chunk the phase
// is
// computed once and its family matched once, outside the loops, and the accumulators are checked once, at the chunk's end:
// `ErrorCheckInterval` isn't read.

/// How a native SimpleTest runs: its program, and SimpleTest's write-and-verify or one side of a Bench pair.
#[derive(Clone, Copy)]
struct NativeRun {
    program: crate::pattern::Program,
    action: TestAction,
    test_reps: u32,
    verify_reps: u32,
    /// Every round is round 0 (pair 0's P), whatever the cycle: a Bench pair's image
    pinned: bool,
}

impl NativeRun {
    fn simple(program: crate::pattern::Program, config: &TestMemoryConfig) -> Self {
        NativeRun { program, action: TestAction::WriteVerify, test_reps: config.test_reps, verify_reps: config.verify_reps, pinned: false }
    }
}

/// One native SimpleTest walk over a chunk: words `[start, end)` of `base`, in whole lines, its first line line id `lid0`, each line
/// `phase`'s. Sequential, or TM5's strided walk (`strided_walk!`) when `period`, its period in words, isn't 0. Each walk at each width is a
/// function of its own (`native_simple_impl!`'s walks module), called once a chunk, so its loops keep every value in registers (TODO 99):
/// in the per-chunk closures, with both walks of every family and beat in one function, values spilled to the stack in loops of a dozen
/// instructions. The page exchange's kernels walk their tiles with the sequential walks (`exchange::kernels`).
#[derive(Clone, Copy)]
pub(crate) struct NativeChunk {
    pub(crate) base: *mut u64,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) lid0: u64,
    pub(crate) period: usize,
    pub(crate) group: usize,
    pub(crate) phase: crate::pattern::Phase,
}

/// `p` as it went in, through an optimisation barrier: TODO 99's one helper for it, with `opaque_u64` its form for an integer (Rule 6.14 of
/// `doc/simd_codegen_rules.md`; the owner accepted it, 2026-10-20).
///
/// What it does: nothing at run time. It is an empty `asm!` (the template a comment) that takes the value in a register the compiler picks
/// and gives it back unchanged, so it emits no instruction and forces no move. But the compiler doesn't look inside an `asm!`, so it knows
/// nothing of the value that comes out, and loop strength reduction (LLVM rewriting a loop's values as induction variables, each stepped by
/// a constant of its own) can neither merge it with another value (a walked pointer turned into a base and an index) nor split it into
/// several (one id turned into a counter for each value taken from it). Passed through it at each step, a value stays the one value the
/// source steps.
///
/// Why (TODO 99): seen through, native SimpleTest's strided walk had its pointer and line id as four induction variables (a prefetch
/// pointer, an offset from a base, the id and the id times 8), each with its step in a register, and the lines that hash with 64-bit
/// constants spilled; its 512-bit `random` verify loaded every word as `(%base,%index,8)` (round 3). With the pointer through it, the walks
/// that use it (`strided_walk!`, which every strided kernel runs, `native_write_seq!` and `native_differs_seq!`) address each access at a
/// fixed displacement from the one pointer they step (Rule 6.3). With `header`'s line id through `opaque_u64`, its ident words stayed one
/// value where they had been eight counters at 512 bits: Bench-Verify-Header +42% (round 3b, measured with the change that also ran the
/// group loop to a bound, which gave Bench-Verify-Quiet its +78%: quiet's id isn't hidden). It can lose: hiding every family's id cost
/// `linepair` and the one-line-a-step loops instructions (`native_differs_seq!`). Use it where the asm shows a value merged into an index
/// or split into counters, and measure.
///
/// The options. `pure`: the output is the input's alone, so the compiler may drop an unused one or merge two with the same input (a walk's
/// input changes every step). `nostack`: it pushes nothing. `preserves_flags`: it leaves the flags as they were, so no compare is redone
/// after it. And `pure` needs one of `nomem` (the asm touches no memory, so any load or store may move across it) and `readonly` (it may
/// read memory and writes none, so loads may move across it and stores may not). An asm handed a pointer is taken to use it, and a pointer
/// in a `nomem` block trips `clippy::pointers_in_nomem_asm_block`, which TMR fixes rather than allows: the pointer form says `readonly`. An
/// integer gives the asm nothing to read, so the integer form says `nomem`. Each is the form the gains above were measured with; the other
/// changes the code (2026-10-20): `nomem` on the pointer reorders four native loops (the same counts and stack accesses), and `readonly` on
/// the integer takes 11 of 144 instructions off `header`'s 256-bit verify at the DDR6 model's 24-bit beat (unmeasured).
///
/// Its effect is the compiler's, not a promise: a new toolchain may see through it, or schedule around it differently. On a toolchain
/// update, re-read the release asm of the walks above (`tools/hot_loop_spills.py`, Rule 6).
#[inline(always)]
pub(crate) fn opaque_ptr(mut p: *mut u64) -> *mut u64 {
    // SAFETY: the template is a comment: the register comes out as it went in
    unsafe { std::arch::asm!("/* {0} */", inout(reg) p, options(pure, readonly, nostack, preserves_flags)) };
    p
}

/// `x` as it went in, through `opaque_ptr`'s barrier: its form for an integer, `nomem` as an integer gives the asm nothing to read (see
/// `opaque_ptr`). `header`'s line id at each group step of the sequential verify (`native_differs_seq!`), and Mem-TileTransform's rotation
/// in W (`xform::write_tiles`), whose sum of two terms LLVM kept as both, re-adding them for each tile, one register more and a reload a
/// group (TODO 102).
#[inline(always)]
pub(crate) fn opaque_u64(mut x: u64) -> u64 {
    // SAFETY: the template is a comment: the register comes out as it went in
    unsafe { std::arch::asm!("/* {0} */", inout(reg) x, options(pure, nomem, nostack, preserves_flags)) };
    x
}

/// The line type of a native walk at a width, `[u64xN, N]`: a line's vectors.
macro_rules! native_line_ty {
    ([$simd:ty, $w:tt]) => {
        [$simd; LINE_WORDS / $w]
    };
}

/// Runs `$body` with `$line` the line function of `$phase` at a width (`with_phase_vectors!` at `N` lanes for `[u64xN, N]`): its family and
/// beat matched once, outside the walk.
macro_rules! native_with_line {
    ([$simd:ty, $w:tt], $phase:expr, |$line:ident| $body:block) => {
        crate::pattern::with_phase_vectors!($w, $phase, |$line| $body)
    };
}

/// The sequential write of `$c`, a `NativeChunk`, each line `$line`'s: from the chunk's start, a pointer walked a line a step, to the
/// chunk's end as the old loop ran (with a count, the compiler vectorized the scalar walks across lines, and spilled their constants), each
/// line stored as vectors of the width `[u64xN, N]`.
macro_rules! native_write_seq {
    ([$simd:ty, $w:tt], $c:expr, $line:expr) => {{
        let (NativeChunk { base, start, end, lid0, .. }, line) = ($c, $line);
        let (mut p, stop) = (base.add(start), base.wrapping_add(end));
        let mut lid = lid0;
        while p < stop {
            for (v, x) in line(lid).into_iter().enumerate() {
                *(p.add(v * $w) as *mut $simd) = x;
            }
            lid += 1;
            p = opaque_ptr(p.wrapping_add(LINE_WORDS));
        }
    }};
}

pub(crate) use native_write_seq;

/// The strided write of `$c` (see `native_write_seq`): TM5's walk, `strided_walk!`.
macro_rules! native_write_strided {
    ([$simd:ty, $w:tt], $c:expr, $line:expr) => {{
        let (NativeChunk { base, start, end, lid0, period, .. }, line) = ($c, $line);
        strided_walk!(prefetch_line, base, start, end, period, lid lid0, |p, lid| {
            for (v, x) in line(lid).into_iter().enumerate() {
                *(p.add(v * $w) as *mut $simd) = x;
            }
        });
    }};
}

/// The differences of `$c`'s words from `$line`'s on the sequential walk (see `native_write_seq`), ORed: 0 when every word holds. Each
/// word's difference goes into 4 accumulators, one branch at the end. The SIMD walk takes 4 vectors a step (a group of lines), so the 4
/// accumulators are independent chains at every width, and the lines past the last whole group one at a time.
///
/// With `$hide`, the line id goes through `opaque_u64` at each group step, for `header` where a step takes more than one line (256 and 512
/// bits; TODO 99 round 3b). Seen through, each word a `header` line takes from `ident` (`(lid << 3) * G + key`, words 0 and 4 of each line
/// of a group) became an induction variable of its own, stepped by a 64-bit constant: eight at 512 bits, four at 256, and with the hash's
/// constants they spilled. Hidden, each is an add to one product. Elsewhere hiding loses: `linepair` recomputed each line's polarity, which
/// seen through it knew from the first (the group's step is even), and a line a step (the writes, the 128-bit verify) two induction
/// variables were clean and 2-4 instructions shorter than the product.
macro_rules! native_differs_seq {
    ([$simd:ty, $w:tt], $c:expr, $line:expr, $hide:expr) => {{
        // Vectors a line, and lines a group of 4 vectors
        const VPL: usize = LINE_WORDS / $w;
        const LPG: usize = if VPL >= 4 { 1 } else { 4 / VPL };
        let (NativeChunk { base, start, end, lid0, .. }, line) = ($c, $line);
        let mut acc = [<$simd>::splat(0); 4];
        let (mut p, stop) = (base.add(start), base.wrapping_add(end));
        // The last group's first word: the bound the group loop runs to, so the pointer is one register (compared as `p + group <= stop`,
        // it and its sum were both live). Test memory sits far above address 0, so this never wraps.
        let last = stop.wrapping_sub(LPG * LINE_WORDS);
        let mut lid = lid0;
        while p <= last {
            // Each line computed and checked before the next, the group's vector `k` into accumulator `k`. Computing the group's lines
            // first and checking them after had the same instructions and ran 2.1x slower for `random` at 512 bits (Rule 6.12, TODO 99)
            for l in 0..LPG {
                let words = line(lid + l as u64);
                for v in 0..VPL {
                    let k = l * VPL + v;
                    acc[k] |= *(p.add(k * $w) as *const $simd) ^ words[v];
                }
            }
            lid = if $hide && LPG > 1 { opaque_u64(lid + LPG as u64) } else { lid + LPG as u64 };
            p = opaque_ptr(p.wrapping_add(LPG * LINE_WORDS));
        }
        while p < stop {
            let words = line(lid);
            for v in 0..VPL {
                acc[v % 4] |= *(p.add(v * $w) as *const $simd) ^ words[v];
            }
            lid += 1;
            p = opaque_ptr(p.wrapping_add(LINE_WORDS));
        }
        ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or()
    }};
}

/// The differences of `$c`'s words from `$line`'s on the strided walk (see `native_differs_seq`).
macro_rules! native_differs_strided {
    ([$simd:ty, $w:tt], $c:expr, $line:expr) => {{
        const VPL: usize = LINE_WORDS / $w;
        let (NativeChunk { base, start, end, lid0, period, .. }, line) = ($c, $line);
        let mut acc = [<$simd>::splat(0); 4];
        strided_walk!(prefetch_line, base, start, end, period, lid lid0, |p, lid| {
            let words = line(lid);
            for v in 0..VPL {
                acc[v % 4] |= *(p.add(v * $w) as *const $simd) ^ words[v];
            }
        });
        ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or()
    }};
}

/// A shared bounded body at one SIMD width, repeated within each group: one line at 128 bits, two at 256/512.
/// Four accumulators stay independent; the narrower body avoids a SIMD spill at 128 bits.
macro_rules! native_grouped_fns {
    ($write:ident, $differs:ident, [$($kind:tt)*], $simd:ty, $w:tt, $tf:literal, [$($j:literal),+]) => {
        #[inline(never)]
        #[target_feature(enable = $tf)]
        unsafe fn $write<L: Fn(u64) -> native_line_ty!([$($kind)*])>(c: NativeChunk, line: L) {
            let NativeChunk { base, start, end, period, lid0, .. } = c;
            grouped_walk!(prefetch_line, base, start, end, period, lid0, c.group, [$($j),+], |p, lid, _j| {
                for (v, x) in line(opaque_u64(lid)).into_iter().enumerate() {
                    *(p.add(v * $w) as *mut $simd) = x;
                }
            });
        }

        #[inline(never)]
        #[target_feature(enable = $tf)]
        unsafe fn $differs<L: Fn(u64) -> native_line_ty!([$($kind)*])>(c: NativeChunk, line: L) -> u64 {
            const VPL: usize = LINE_WORDS / $w;
            const TILE: usize = [$($j),+].len();
            let NativeChunk { base, start, end, period, lid0, .. } = c;
            let mut acc = [<$simd>::splat(0); 4];
            grouped_walk!(prefetch_line, base, start, end, period, lid0, c.group, [$($j),+], |p, lid, j| {
                let words = line(opaque_u64(lid));
                for v in 0..VPL {
                    acc[(j * VPL + v) % 4] |= *(p.add(v * $w) as *const $simd) ^ words[v];
                }
                // At 512 bits a tile supplies two vectors; alternate the two pairs of chains between tiles.
                if j + 1 == TILE {
                    acc.rotate_left((TILE * VPL) % 4);
                }
            });
            ((acc[0] | acc[1]) | (acc[2] | acc[3])).reduce_or()
        }
    };
}

/// The cold path of a native verify: rescan the chunk against its phase (TODO 27).
#[cold]
#[inline(never)]
unsafe fn native_rescan(ctx: &ChunkCtx, lid0: u64, phase: crate::pattern::Phase, test_name: &str, seen: u64) -> u64 {
    let (ptr, start, end) = (ctx.ptr as *const u64, ctx.chunk_start, ctx.chunk_end);
    let label = format!("{}, key {:#018x}, round {}", phase.label(), phase.key, ctx.round);
    if !crate::pattern::rescan_enabled() {
        return unlocalised(found_by(test_name), format_args!("in idx {start}..{end} ({label})"), seen);
    }
    let mut scan = Rescan::for_test(ptr, test_name).seen(seen);
    let mut off = start;
    while off < end {
        scan.line(off, &phase.line(lid0 + ((off - start) / LINE_WORDS) as u64));
        off += LINE_WORDS;
    }
    scan.finish(format_args!("in idx {start}..{end} ({label})"))
}

/// A native SimpleTest at one width, `[u64xN, N]`, and its walks module `$walks`.
macro_rules! native_simple_impl {
    ($fn_name:ident, $walks:ident, $test_name:literal, [$simd:ty, $w:tt], $tf:literal, $tile:tt) => {
        /// The native SimpleTest's walks at this width, called once a chunk (`NativeChunk`). The phase's family and beat are matched once a
        /// chunk, here, and each walk is generic over the line function it gets, so each family and beat has its own function of each walk,
        /// `#[inline(never)]` with the width's target features: in one function holding every family's walk, what the walks share was kept
        /// across all of them, and values spilled in walks that had registers free (TODO 99).
        mod $walks {
            use super::*;

            /// Writes `c`'s phase over its words, on its walk.
            #[inline]
            #[target_feature(enable = $tf)]
            pub(super) unsafe fn write(c: NativeChunk) {
                native_with_line!([$simd, $w], c.phase, |line| {
                    match c.group {
                        2 | 4 | 8 | 16 => write_grouped(c, line),
                        _ if c.period == 0 => write_seq(c, line),
                        _ => write_strided(c, line),
                    }
                })
            }

            /// The differences of `c`'s words from its phase, ORed: 0 when every word holds.
            #[inline]
            #[target_feature(enable = $tf)]
            pub(super) unsafe fn differs(c: NativeChunk) -> u64 {
                // `header`'s line id hidden from loop strength reduction (`opaque_u64`); the family is known in each arm, so each arm keeps
                // one of the two
                let hide = c.phase.family == crate::pattern::Family::Header;
                native_with_line!([$simd, $w], c.phase, |line| {
                    match c.group {
                        2 | 4 | 8 | 16 => differs_grouped(c, line),
                        _ if c.period != 0 => differs_strided(c, line),
                        _ if hide => differs_seq::<_, true>(c, line),
                        _ => differs_seq::<_, false>(c, line),
                    }
                })
            }

            #[inline(never)]
            #[target_feature(enable = $tf)]
            unsafe fn write_seq<L: Fn(u64) -> native_line_ty!([$simd, $w])>(c: NativeChunk, line: L) {
                native_write_seq!([$simd, $w], c, line)
            }

            #[inline(never)]
            #[target_feature(enable = $tf)]
            unsafe fn write_strided<L: Fn(u64) -> native_line_ty!([$simd, $w])>(c: NativeChunk, line: L) {
                native_write_strided!([$simd, $w], c, line)
            }

            /// `HIDE_LID`: the line id hidden from loop strength reduction (`opaque_u64`)
            #[inline(never)]
            #[target_feature(enable = $tf)]
            unsafe fn differs_seq<L: Fn(u64) -> native_line_ty!([$simd, $w]), const HIDE_LID: bool>(c: NativeChunk, line: L) -> u64 {
                native_differs_seq!([$simd, $w], c, line, HIDE_LID)
            }

            #[inline(never)]
            #[target_feature(enable = $tf)]
            unsafe fn differs_strided<L: Fn(u64) -> native_line_ty!([$simd, $w])>(c: NativeChunk, line: L) -> u64 {
                native_differs_strided!([$simd, $w], c, line)
            }

            native_grouped_fns!(write_grouped, differs_grouped, [$simd, $w], $simd, $w, $tf, $tile);
        }

        /// A native SimpleTest (pattern spec v2) at this width; see the section comment.
        #[target_feature(enable = $tf)]
        unsafe fn $fn_name(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>, run: NativeRun,
        ) -> TestStats {
            let test_name = $test_name;
            let program = run.program;
            let (epoch, wrc) = (config.epoch, config.write_read_cycles);
            let beat = crate::pattern::transfer_beat();
            // Line ids count from the thread's span: the extent starts there (TODO 76)
            let lid_base = crate::pattern::line_base(thread_id);
            let stride = config.parameter_context.as_ref().and_then(|c| c.stride_elements).unwrap_or(0);
            // TM5's strided walk's period, or 0 for the sequential walk
            let period = if stride > 0 { strided_period(stride) } else { 0 };
            let group = config.parameter_context.as_ref().and_then(|c| c.access).map_or(1, |a| a.group_lines);
            let pinned = run.pinned;
            // A step that verifies its fill writes one image a suite cycle, so its pairs span two; a Bench pair is pinned to pair 0's P,
            // its Init's and its Verify's alike
            let schedule = match (pinned, run.test_reps) {
                (false, 0) => crate::pattern::Schedule::OncePerRun,
                _ => crate::pattern::Schedule::Rounds,
            };
            let phase_of = move |ctx: &ChunkCtx| program.phase(&epoch, wrc, if pinned { 0 } else { ctx.round }, schedule, beat);
            let chunk = move |ctx: &ChunkCtx| NativeChunk {
                base: ctx.ptr,
                start: ctx.chunk_start,
                end: ctx.chunk_end,
                lid0: lid_base + (ctx.chunk_start / LINE_WORDS) as u64,
                period,
                group,
                phase: phase_of(ctx),
            };
            let write = |ctx: &ChunkCtx| $walks::write(chunk(ctx));
            run_phased_test(
                blocks,
                thread_id,
                error_mode,
                timing,
                config,
                progress,
                test_name,
                run.action,
                1,
                config.skip_init,
                run.test_reps,
                run.verify_reps,
                write,
                write,
                |ctx: &ChunkCtx| -> u64 {
                    let c = chunk(ctx);
                    let seen = $walks::differs(c);
                    if seen != 0 { native_rescan(ctx, c.lid0, c.phase, test_name, seen) } else { 0 }
                },
            )
        }
    };
}

native_simple_impl!(simple_native_128, simple_native_128_walks, "Mem-SimpleV2-128", [u64x2, 2], "sse4.2,sse4.1,ssse3,sse3,sse2,popcnt", [0]);
native_simple_impl!(simple_native_256, simple_native_256_walks, "Mem-SimpleV2-256", [u64x4, 4], "avx2,avx,fma,bmi1,bmi2", [0, 1]);
native_simple_impl!(simple_native_512, simple_native_512_walks, "Mem-SimpleV2-512", [u64x8, 8], "avx512f,avx512bw,avx512cd,avx512dq,avx512vl,avx2,avx,fma,bmi1,bmi2", [0, 1]);

// ─── Mem-Sequence (TODO 97) ──────────────────────────────────────────────────────────────────────
//
// A configurable sequence of passes over each chunk (`crate::sequence`): writes, reads and read-then-writes, each in an order. A write
// writes the program's next phase; a read checks the phase last written; a read-then-write checks it and writes its inverse in the same
// visit, so reads and writes alternate line by line. Each pass is one loop, its family, beat, operation and order matched once outside it.
// A separate test from SimpleTest, to bench against it before it replaces anything (the owner's call, 2026-10-16).

/// One vector of a Mem-Sequence visit at `$at`, each access by `$access` (`access::Access`): `write` stores `$want`, `read` ORs its
/// difference into `$acc`, `rw` does both and stores the inverse. Each evaluates its operands in the order the plain visit did (`*$at =
/// $want`: the value first), and `Direct`'s `seen` is nothing, so the test's passes compile as they did.
macro_rules! sequence_visit {
    (write, $access:ident, $at:expr, $want:expr, $acc:expr, $ones:expr) => {{
        let want = $want;
        let at = $at;
        $access.seen(true, at.cast_const().cast(), want.as_array());
        *at = want;
    }};
    (read, $access:ident, $at:expr, $want:expr, $acc:expr, $ones:expr) => {{
        let at = $at;
        let got = *at;
        $access.seen(false, at.cast_const().cast(), got.as_array());
        $acc |= got ^ $want;
    }};
    (rw, $access:ident, $at:expr, $want:expr, $acc:expr, $ones:expr) => {{
        let (at, want) = ($at, $want);
        let got = *at;
        $access.seen(false, at.cast_const().cast(), got.as_array());
        $acc |= got ^ want;
        let inverse = want ^ $ones;
        $access.seen(true, at.cast_const().cast(), inverse.as_array());
        *at = inverse;
    }};
}

/// A Mem-Sequence line `$lid` under `$key` as vectors of `$n` lanes, before the phase's polarity: `pattern::with_phase_vectors!`'s lines,
/// each named by its family and beat (`[$kind]`, from `sequence_families!`), so each family's walks can be functions of their own (TODO
/// 99).
macro_rules! sequence_line {
    ($n:tt, [ident], $lid:expr, $key:expr) => {
        crate::pattern::ident_line_v::<$n, { LINE_WORDS / $n }>($lid, $key)
    };
    ($n:tt, [random], $lid:expr, $key:expr) => {
        crate::pattern::random_line_v::<$n, { LINE_WORDS / $n }>($lid, $key)
    };
    ($n:tt, [lines], $lid:expr, $key:expr) => {
        crate::pattern::lines_line_v::<$n, { LINE_WORDS / $n }>($lid, $key)
    };
    ($n:tt, [linepair], $lid:expr, $key:expr) => {
        crate::pattern::linepair_line_v::<$n, { LINE_WORDS / $n }>($lid, $key)
    };
    ($n:tt, [switch Bits24], $lid:expr, $key:expr) => {{
        let hash = crate::pattern::fmix(($lid).wrapping_add($key));
        crate::pattern_switch24::vectors!($n, hash)
    }};
    ($n:tt, [switch $beat:ident], $lid:expr, $key:expr) => {
        crate::pattern::switch_line_v::<$n, { LINE_WORDS / $n }>($lid, $key, crate::pattern_gen::BusBeat::$beat)
    };
    ($n:tt, [quiet $beat:ident], $lid:expr, $key:expr) => {
        crate::pattern::quiet_line_v::<$n, { LINE_WORDS / $n }>($lid, $key, crate::pattern_gen::BusBeat::$beat)
    };
    ($n:tt, [header $beat:ident], $lid:expr, $key:expr) => {
        crate::pattern::header_line_v::<$n, { LINE_WORDS / $n }>($lid, $key, crate::pattern_gen::BusBeat::$beat)
    };
}

/// `$m!($($args)* [kind])` for the family and beat of `$phase`, `kind` its line's name in `sequence_line!`: the arms of
/// `pattern::with_phase_vectors!`, one each.
macro_rules! sequence_families {
    ($phase:expr, $m:ident!($($args:tt)*)) => {{
        use crate::pattern::Family;
        use crate::pattern_gen::BusBeat;
        match ($phase.family, $phase.beat) {
            (Family::Ident, _) => $m!($($args)* [ident]),
            (Family::Random, _) => $m!($($args)* [random]),
            (Family::Lines, _) => $m!($($args)* [lines]),
            (Family::Linepair, _) => $m!($($args)* [linepair]),
            (Family::Switch, BusBeat::Bits12) => $m!($($args)* [switch Bits12]),
            (Family::Switch, BusBeat::Bits16) => $m!($($args)* [switch Bits16]),
            (Family::Switch, BusBeat::Bits24) => $m!($($args)* [switch Bits24]),
            (Family::Switch, BusBeat::Bits32) => $m!($($args)* [switch Bits32]),
            (Family::Switch, BusBeat::Bits64) => $m!($($args)* [switch Bits64]),
            (Family::Quiet, BusBeat::Bits12) => $m!($($args)* [quiet Bits12]),
            (Family::Quiet, BusBeat::Bits16) => $m!($($args)* [quiet Bits16]),
            (Family::Quiet, BusBeat::Bits24) => $m!($($args)* [quiet Bits24]),
            (Family::Quiet, BusBeat::Bits32) => $m!($($args)* [quiet Bits32]),
            (Family::Quiet, BusBeat::Bits64) => $m!($($args)* [quiet Bits64]),
            (Family::Header, BusBeat::Bits12) => $m!($($args)* [header Bits12]),
            (Family::Header, BusBeat::Bits16) => $m!($($args)* [header Bits16]),
            (Family::Header, BusBeat::Bits24) => $m!($($args)* [header Bits24]),
            (Family::Header, BusBeat::Bits32) => $m!($($args)* [header Bits32]),
            (Family::Header, BusBeat::Bits64) => $m!($($args)* [header Bits64]),
        }
    }};
}

/// A Mem-Sequence walk's accumulators (`init`), for the operations that read, and its value (`result`): the differences the reads found,
/// ORed (0 for a write). A read-then-write's `ones` inverts what it writes.
macro_rules! sequence_acc {
    (init write, $acc:ident, $ones:ident, $simd:ty) => {};
    (init read, $acc:ident, $ones:ident, $simd:ty) => {
        let mut $acc = [<$simd>::splat(0); 4];
    };
    (init rw, $acc:ident, $ones:ident, $simd:ty) => {
        let mut $acc = [<$simd>::splat(0); 4];
        let $ones = <$simd>::splat(!0);
    };
    (result write, $acc:ident) => {
        0u64
    };
    (result $op:tt, $acc:ident) => {
        (($acc[0] | $acc[1]) | ($acc[2] | $acc[3])).reduce_or()
    };
    // The next line's vectors to the next accumulators: line `j`'s vector `v` is always accumulator `(j * VPL + v) % 4`'s, as in a step of
    // lines
    (rotate write, $acc:ident, $n:expr) => {};
    (rotate $op:tt, $acc:ident, $n:expr) => {
        $acc = std::array::from_fn(|k| $acc[(k + $n) % 4]);
    };
}

/// Mem-Sequence's step: `[line: [vector accumulator, ...], ...]`, the lines it visits, in order, each vector of each and the accumulator
/// its difference goes to. A step is four vectors, one an accumulator, as every verify's: two lines at 256 bits, four at 512. Checked when
/// it compiles: each line once, each of its vectors `0..VPL` once, each to the old walk's `(l * VPL + v) % 4`.
macro_rules! sequence_step_check {
    ($w:tt, [$($l:literal: [$($v:literal $a:literal),*]),*]) => {
        const _: () = {
            const VPL: usize = LINE_WORDS / $w;
            assert!([$($l),*].len() * VPL == 4 && 0 $(| 1u64 << $l)* == (1u64 << (4 / VPL)) - 1, "a step is four vectors, each line once");
            $(assert!([$($v),*].len() == VPL && 0 $(| 1u64 << $v)* == (1u64 << VPL) - 1 $(&& $a == ($l * VPL + $v) % 4)*, "each vector once, its accumulator");)*
        };
    };
}

/// One step of Mem-Sequence's forward, reverse or random walk at its width's step: `[line: [vector accumulator, ...] => (its first word,
/// its id), ...]` (`sequence_step_check!`). Each line is computed and visited before the next, as `sequence_line!` gives it; but at 512
/// bits a line whose words come from one scalar hash (`switch`, `quiet` and `header` at 16, 32 and 64 bits) takes `sequence_hashed_step!`,
/// the step's four hashes as one vector. Each vector's visit is `sequence_visit!`, by the pass's `$access`.
macro_rules! sequence_step {
    (@lines $op:tt, $simd:ty, $w:tt, $kind:tt, $pkey:ident, $mask:ident, $acc:ident, $ones:ident, $access:ident,
     [$($l:literal: [$($v:literal $a:literal),*] => $line:expr),*]) => {
        $({
            let (at, id): (*mut u64, u64) = $line;
            let words = sequence_line!($w, $kind, id, $pkey).map(|x| x ^ $mask);
            $(sequence_visit!($op, $access, at.add($v * $w) as *mut $simd, words[$v], $acc[$a], $ones);)*
        })*
    };
    ($op:tt, $simd:ty, 8, [$family:ident $beat:ident], $($rest:tt)*) => {
        sequence_hashed_step!($op, $simd, [$family $beat], $($rest)*)
    };
    ($op:tt, $simd:ty, $w:tt, $kind:tt, $($rest:tt)*) => {
        sequence_step!(@lines $op, $simd, $w, $kind, $($rest)*)
    };
}

/// A 512-bit Mem-Sequence step of four lines whose words come from one scalar hash a line, at a beat that divides a word (TODO 99 round
/// 3b): the four hashes, `switch`'s words and `header`'s ident words computed as vectors of the four lines (`sequence_hashed`), then each
/// line a permute of them (`@line`), visited before the next is permuted. A line at a time, the 512-bit walks hashed each line's word in
/// some 35 general-purpose instructions, about 54 a line with its check, and at a step of four lines the heavier families' values went to
/// the stack. Every other family and beat takes the step a line at a time (`sequence_step!`).
macro_rules! sequence_hashed_step {
    ($op:tt, $simd:ty, [switch Bits16], $($rest:tt)*) => { sequence_hashed_step!(@step $op, splat, switch_word, Bits16, $($rest)*) };
    ($op:tt, $simd:ty, [switch Bits32], $($rest:tt)*) => { sequence_hashed_step!(@step $op, splat, switch_word, Bits32, $($rest)*) };
    ($op:tt, $simd:ty, [switch Bits64], $($rest:tt)*) => { sequence_hashed_step!(@step $op, alt, switch_alt, Bits64, $($rest)*) };
    ($op:tt, $simd:ty, [quiet Bits16], $($rest:tt)*) => { sequence_hashed_step!(@step $op, splat, quiet_word, Bits16, $($rest)*) };
    ($op:tt, $simd:ty, [quiet Bits32], $($rest:tt)*) => { sequence_hashed_step!(@step $op, splat, quiet_word, Bits32, $($rest)*) };
    ($op:tt, $simd:ty, [quiet Bits64], $($rest:tt)*) => { sequence_hashed_step!(@step $op, alt, quiet_alt, Bits64, $($rest)*) };
    ($op:tt, $simd:ty, [header Bits16], $($rest:tt)*) => { sequence_hashed_step!(@step $op, header, header_word, Bits16, $($rest)*) };
    ($op:tt, $simd:ty, [header Bits32], $($rest:tt)*) => { sequence_hashed_step!(@step $op, header, header_word, Bits32, $($rest)*) };
    ($op:tt, $simd:ty, [header Bits64], $($rest:tt)*) => { sequence_hashed_step!(@step $op, header64, header_alt, Bits64, $($rest)*) };
    (@step $op:tt, $shape:ident, $parts:ident, $beat:ident, $pkey:ident, $mask:ident, $acc:ident, $ones:ident, $access:ident,
     [$($l:literal: [$v:literal $a:literal] => $line:expr),*]) => {{
        let lines: [(*mut u64, u64); 4] = [$($line),*];
        let ids = u64x4::from_array([lines[0].1, lines[1].1, lines[2].1, lines[3].1]);
        let parts = sequence_hashed::$parts(ids, $pkey, crate::pattern_gen::BusBeat::$beat);
        $(sequence_visit!($op, $access, lines[$l].0.add($v * 8) as *mut u64x8, sequence_hashed_step!(@line $shape, parts, $l) ^ $mask, $acc[$a], $ones);)*
    }};
    // Line `l` of the four: `splat` its word in every lane; `alt` its word and the word's inverse in turn (64 bits); `header` its ident
    // words 0 and 4 and its word in the rest, `header64` its ident words, then its word in even lanes and the inverse in odd
    (@line splat, $parts:ident, $l:literal) => { simd_swizzle!($parts.0, [$l; 8]) };
    (@line alt, $parts:ident, $l:literal) => { simd_swizzle!($parts.0, [$l, 4 + $l, $l, 4 + $l, $l, 4 + $l, $l, 4 + $l]) };
    (@line header, $parts:ident, $l:literal) => {
        simd_swizzle!($parts.0, $parts.1, [$l, 8 + $l, 8 + $l, 8 + $l, 4 + $l, 8 + $l, 8 + $l, 8 + $l])
    };
    (@line header64, $parts:ident, $l:literal) => {
        simd_swizzle!($parts.0, $parts.1, [$l, 12 + $l, 8 + $l, 12 + $l, 4 + $l, 12 + $l, 8 + $l, 12 + $l])
    };
    // `switch` at 12 and 24 bits (not a word a line), `quiet` and `header` at 12 and 24
    ($op:tt, $simd:ty, $kind:tt, $($rest:tt)*) => { sequence_step!(@lines $op, $simd, 8, $kind, $($rest)*) };
}

/// What four Mem-Sequence lines are permutes of (`sequence_hashed_step!`), `ids` their ids a lane each: `pattern`'s `switch_line`,
/// `quiet_line` and `header_line` at 16, 32 and 64 bits, computed for four lines at once. Each returns two vectors, the parts its lines'
/// permutes take; the beat is a constant where they are inlined.
mod sequence_hashed {
    use std::simd::{simd_swizzle, u64x4, u64x8};

    use crate::pattern_gen::BusBeat;

    /// Each line's hash and `switch`'s value `a` from it (`pattern_gen::balanced_bytes`: the hash's low 32 bits a nibble to a byte, each
    /// byte's high nibble the inverse of its low).
    #[inline(always)]
    fn hash(ids: u64x4, key: u64) -> (u64x4, u64x4) {
        const LOW_NIBBLES: u64 = 0x0F0F_0F0F_0F0F_0F0F;
        let s = u64x4::splat;
        let h = crate::pattern::fmix_v::<4>(ids + s(key));
        let mut x = h & s(0xFFFF_FFFF);
        x = (x | (x << s(16))) & s(0x0000_FFFF_0000_FFFF);
        x = (x | (x << s(8))) & s(0x00FF_00FF_00FF_00FF);
        x = (x | (x << s(4))) & s(LOW_NIBBLES);
        (h, x | ((!x & s(LOW_NIBBLES)) << s(4)))
    }

    /// `switch`'s word at 16 or 32 bits from `a` (`pattern_gen::bus_flip_line`), every word of its line.
    #[inline(always)]
    fn word(a: u64x4, beat: BusBeat) -> u64x4 {
        let s = u64x4::splat;
        debug_assert!(matches!(beat, BusBeat::Bits16 | BusBeat::Bits32), "{beat:?}");
        if beat == BusBeat::Bits32 {
            (a & s(0xFFFF_FFFF)) | (!a << s(32))
        } else {
            let pair = (a & s(0xFFFF)) | ((!a & s(0xFFFF)) << s(16));
            pair | (pair << s(32))
        }
    }

    /// `quiet`'s held pin's bits from the hash, the same in every word of the line at 16, 32 and 64 bits: `pattern_gen::pin_mask`'s first
    /// word for `pattern::quiet_pin`, each transfer's bit 0 shifted to the pin.
    #[inline(always)]
    fn held(h: u64x4, beat: BusBeat) -> u64x4 {
        let s = u64x4::splat;
        let pin = ((h >> s(32)) * s(u64::from(beat.bits()))) >> s(32);
        s(crate::pattern_gen::pin_mask(0, beat)[0]) << pin
    }

    /// The four lines' `ident` words 0 and 4 (`header_line`'s), line `l`'s at lanes `l` and `4 + l`.
    #[inline(always)]
    fn ident(ids: u64x4, key: u64) -> u64x8 {
        let s = u64x4::splat;
        let x0 = (ids << s(3)) * s(crate::pattern::G) + s(key);
        let x4 = x0 + s(4u64.wrapping_mul(crate::pattern::G));
        let x = simd_swizzle!(x0, x4, [0, 1, 2, 3, 4, 5, 6, 7]);
        x ^ (x >> u64x8::splat(32))
    }

    #[inline(always)]
    fn cat(lo: u64x4, hi: u64x4) -> u64x8 {
        simd_swizzle!(lo, hi, [0, 1, 2, 3, 4, 5, 6, 7])
    }

    /// `switch` at 16 and 32 bits: each line's word, at lane `l` (`splat`).
    #[inline(always)]
    pub(super) fn switch_word(ids: u64x4, key: u64, beat: BusBeat) -> (u64x8, u64x8) {
        let w = cat(word(hash(ids, key).1, beat), u64x4::splat(0));
        (w, w)
    }

    /// `switch` at 64 bits: each line's `a` at lane `l`, `!a` at `4 + l` (`alt`).
    #[inline(always)]
    pub(super) fn switch_alt(ids: u64x4, key: u64, _beat: BusBeat) -> (u64x8, u64x8) {
        let a = hash(ids, key).1;
        (cat(a, !a), cat(a, !a))
    }

    /// `quiet` at 16 and 32 bits: `switch`'s word with the held pin's bits set (`splat`).
    #[inline(always)]
    pub(super) fn quiet_word(ids: u64x4, key: u64, beat: BusBeat) -> (u64x8, u64x8) {
        let (h, a) = hash(ids, key);
        let w = cat(word(a, beat) | held(h, beat), u64x4::splat(0));
        (w, w)
    }

    /// `quiet` at 64 bits: `a` and `!a` with the held pin's bits set (`alt`).
    #[inline(always)]
    pub(super) fn quiet_alt(ids: u64x4, key: u64, beat: BusBeat) -> (u64x8, u64x8) {
        let (h, a) = hash(ids, key);
        let held = held(h, beat);
        (cat(a | held, !a | held), cat(a | held, !a | held))
    }

    /// `header` at 16 and 32 bits: the ident words, then `switch`'s word at lane `l` (`header`).
    #[inline(always)]
    pub(super) fn header_word(ids: u64x4, key: u64, beat: BusBeat) -> (u64x8, u64x8) {
        (ident(ids, key), cat(word(hash(ids, key).1, beat), u64x4::splat(0)))
    }

    /// `header` at 64 bits: the ident words, then `a` at lane `l` and `!a` at `4 + l` (`header64`).
    #[inline(always)]
    pub(super) fn header_alt(ids: u64x4, key: u64, _beat: BusBeat) -> (u64x8, u64x8) {
        let a = hash(ids, key).1;
        (ident(ids, key), cat(a, !a))
    }
}

/// Mem-Sequence's forward walk (`$rev` false) or reverse (true) of `$op` over the chunk of `$walk`, its family's line `[$kind]`: a pointer
/// walked from the chunk's first line or its last, each line and vector at a fixed displacement from it, the line's id beside it. One loop
/// to a function (`sequence_orders!`), so its values stay in registers. In the width's form: `steps` a step's lines an iteration
/// (`sequence_step!`), `rotate` a line an iteration with the accumulators rotated (both widths). Two lines' words at once spilled at 256
/// bits for the heavier families; at 512, four lines a step kept two id-derived values a line stepped beside the pointer, and `header`'s
/// step stored up to 25 of its values to the stack and reloaded them, with the four lines' scalar hashes first and their checks after (Rule
/// 6.12; TODO 99 round 3b).
macro_rules! sequence_linear {
    (rotate, $op:tt, $access:ident, $simd:ty, $w:tt, [$l0:literal: [$($v:literal $a:literal),*] $(, $l:literal: $rest:tt)*], $kind:tt, $walk:ident, $rev:literal) => {{
        sequence_step_check!($w, [$l0: [$($v $a),*] $(, $l: $rest)*]);
        let SequenceWalk { ptr, start, end, lid0, pkey, mask, .. } = $walk;
        let mask = <$simd>::splat(mask);
        sequence_acc!(init $op, acc, ones, $simd);
        let lines = (end - start) / LINE_WORDS;
        let first = if $rev { lines - 1 } else { 0 };
        let mut p = ptr.add(start + first * LINE_WORDS);
        let mut lid = lid0 + first as u64;
        for _ in 0..lines {
            let words = sequence_line!($w, $kind, lid, pkey).map(|x| x ^ mask);
            $(sequence_visit!($op, $access, p.add($v * $w) as *mut $simd, words[$v], acc[$a], ones);)*
            sequence_acc!(rotate $op, acc, LINE_WORDS / $w);
            // The last step lands off the chunk
            p = if $rev { p.wrapping_sub(LINE_WORDS) } else { p.wrapping_add(LINE_WORDS) };
            lid = if $rev { lid.wrapping_sub(1) } else { lid.wrapping_add(1) };
        }
        sequence_acc!(result $op, acc)
    }};
    (steps, $op:tt, $access:ident, $simd:ty, $w:tt, [$($l:literal: [$($v:literal $a:literal),*]),*], $kind:tt, $walk:ident, $rev:literal) => {{
        sequence_step_check!($w, [$($l: [$($v $a),*]),*]);
        const LPG: usize = [$($l),*].len();
        let SequenceWalk { ptr, start, end, lid0, pkey, mask, .. } = $walk;
        let mask = <$simd>::splat(mask);
        sequence_acc!(init $op, acc, ones, $simd);
        let lines = (end - start) / LINE_WORDS;
        // A chunk is whole 4 KiB pages: whole steps
        debug_assert!(lines.is_multiple_of(LPG), "{lines} lines");
        let first = if $rev { lines - 1 } else { 0 };
        let mut p = ptr.add(start + first * LINE_WORDS);
        let mut lid = lid0 + first as u64;
        for _ in 0..lines / LPG {
            sequence_step!($op, $simd, $w, $kind, pkey, mask, acc, ones, $access, [$($l: [$($v $a),*] => if $rev {
                (p.sub($l * LINE_WORDS), lid.wrapping_sub($l))
            } else {
                (p.add($l * LINE_WORDS), lid.wrapping_add($l))
            }),*]);
            // The last step lands off the chunk
            p = if $rev { p.wrapping_sub(LPG * LINE_WORDS) } else { p.wrapping_add(LPG * LINE_WORDS) };
            lid = if $rev { lid.wrapping_sub(LPG as u64) } else { lid.wrapping_add(LPG as u64) };
        }
        sequence_acc!(result $op, acc)
    }};
}

/// Mem-Sequence's random walk of `$op` over the chunk of `$walk`: each power-of-two block of the chunk's lines in its own scrambled order
/// (`sequence::random_line`; a chunk is whole 4 KiB pages, so every block is 64 lines or more). Its lines are where the scramble puts them,
/// so each is addressed from the block's first by its index. `j` counts from `-n` up to 0, so the loop needs no bound: `random_line` masks
/// `j` to the block first, and `-n` is 0 there.
///
/// `steps` visits a step's lines an iteration (`$step`, `sequence_step!`): at 512 bits the compiler vectorizes their four scrambles, so 512
/// keeps it here. `rotate` visits a line an iteration and rotates the accumulators by its vectors, so each vector's difference goes to the
/// accumulator it would in a step: at 256 bits the scrambles are scalar, and two lines' at once (and their hashes) didn't fit in the
/// registers.
macro_rules! sequence_random {
    (steps, $op:tt, $access:ident, $simd:ty, $w:tt, [$($l:literal: [$($v:literal $a:literal),*]),*], $kind:tt, $walk:ident) => {{
        sequence_step_check!($w, [$($l: [$($v $a),*]),*]);
        const LPG: usize = [$($l),*].len();
        let SequenceWalk { ptr, start, end, lid0, key, pkey, mask, .. } = $walk;
        let mask = <$simd>::splat(mask);
        sequence_acc!(init $op, acc, ones, $simd);
        let lines = (end - start) / LINE_WORDS;
        // Whole 4 KiB pages (`test_memory::GRANULE`): every block whole steps, so `j` lands on 0
        debug_assert!(lines.is_multiple_of(64), "{lines} lines");
        let mut s = 0;
        while s < lines {
            let bits = (lines - s).ilog2();
            let n = 1usize << bits;
            let (block, block_lid) = (ptr.add(start + s * LINE_WORDS), lid0 + s as u64);
            let mut j = n.wrapping_neg();
            while j != 0 {
                sequence_step!($op, $simd, $w, $kind, pkey, mask, acc, ones, $access, [$($l: [$($v $a),*] => {
                    let i = crate::sequence::random_line(j.wrapping_add($l) as u64, bits, key) as usize;
                    (block.add(i * LINE_WORDS), block_lid + i as u64)
                }),*]);
                j = j.wrapping_add(LPG);
            }
            s += n;
        }
        sequence_acc!(result $op, acc)
    }};
    (rotate, $op:tt, $access:ident, $simd:ty, $w:tt, [$l0:literal: [$($v:literal $a:literal),*] $(, $l:literal: $rest:tt)*], $kind:tt, $walk:ident) => {{
        sequence_step_check!($w, [$l0: [$($v $a),*] $(, $l: $rest)*]);
        let SequenceWalk { ptr, start, end, lid0, key, pkey, mask, .. } = $walk;
        let mask = <$simd>::splat(mask);
        sequence_acc!(init $op, acc, ones, $simd);
        let lines = (end - start) / LINE_WORDS;
        let mut s = 0;
        while s < lines {
            let bits = (lines - s).ilog2();
            let n = 1usize << bits;
            let (block, block_lid) = (ptr.add(start + s * LINE_WORDS), lid0 + s as u64);
            let mut j = n.wrapping_neg();
            while j != 0 {
                let i = crate::sequence::random_line(j as u64, bits, key) as usize;
                let words = sequence_line!($w, $kind, block_lid + i as u64, pkey).map(|x| x ^ mask);
                let at = block.add(i * LINE_WORDS);
                $(sequence_visit!($op, $access, at.add($v * $w) as *mut $simd, words[$v], acc[$a], ones);)*
                sequence_acc!(rotate $op, acc, LINE_WORDS / $w);
                j = j.wrapping_add(1);
            }
            s += n;
        }
        sequence_acc!(result $op, acc)
    }};
}

/// Mem-Sequence's strided walk of `$op` over the chunk of `$walk`: `for_each_strided_line!`'s lines and prefetches, a line a step, on a
/// walked pointer: each pass from its first line, a period at a time, each vector of the line `acc[v % 4]`'s as the old walk's (at 512 bits
/// one). The pointer goes from pass to pass (back `wrap`), so a pass keeps nothing else live: at TM5's large strides a pass is a line or
/// two. Each pass is two loops, the steps whose prefetch lands in the pass and those whose lands in the next, so neither picks its target,
/// and each line's id goes through `opaque_u64`. Not the shared `strided_walk!`: its counted pass, with a division and setup a pass, ran
/// Parameter 16384 (passes of 2 lines) at 0.645x on AMD Zen 5 (TODO 99,
/// 2026-10-20).
macro_rules! sequence_strided {
    ($op:tt, $access:ident, $simd:ty, $w:tt, [$($l:literal: [$($v:literal $a:literal),*]),*], $kind:tt, $walk:ident) => {
        sequence_strided!(@line $op, $access, $simd, $w, $kind, $walk, [$($l: [$($v $a),*]),*])
    };
    (@line $op:tt, $access:ident, $simd:ty, $w:tt, $kind:tt, $walk:ident, [$l0:literal: [$($v:literal $a:literal),*] $(, $l:literal: $rest:tt)*]) => {{
        let SequenceWalk { ptr, start, end, lid0, period, pkey, mask, .. } = $walk;
        debug_assert!(period.is_multiple_of(LINE_WORDS) && start.is_multiple_of(LINE_WORDS) && end.is_multiple_of(LINE_WORDS),
                      "the strided walk needs whole lines: {start}..{end} by {period}");
        let mask = <$simd>::splat(mask);
        sequence_acc!(init $op, acc, ones, $simd);
        let ahead = strided_lookahead(start, end, period);
        let (bottom, stop, lid_step) = (ptr.wrapping_add(start), ptr.add(end), (period / LINE_WORDS) as u64);
        // The first pass's first line: the last of the chunk's first period
        let mut p = bottom.wrapping_add(period.min(end - start) - LINE_WORDS);
        loop {
            // `strided_wrap` in bytes, from the pointers: a pass can be a line or two, so its start keeps no more than the walk does
            let wrap = sequence_wrap(p, stop, period);
            let mut lid = lid0 + ((p.addr() - bottom.addr()) / 64) as u64;
            // `strided_ahead`'s targets, a loop each: the steps whose line `ahead` on is in this pass, then the rest, whose is in the next
            let near = stop.wrapping_sub(ahead);
            while p < near {
                prefetch_line(p.wrapping_add(ahead));
                let words = sequence_line!($w, $kind, opaque_u64(lid), pkey).map(|x| x ^ mask);
                $(sequence_visit!($op, $access, p.add($v * $w) as *mut $simd, words[$v], acc[$v % 4], ones);)*
                p = p.wrapping_add(period);
                lid = lid.wrapping_add(lid_step);
            }
            while p < stop {
                // The walk's last steps prefetch off the chunk: a wasted prefetch, not a fault
                prefetch_line(p.wrapping_add(ahead).wrapping_byte_sub(wrap));
                let words = sequence_line!($w, $kind, opaque_u64(lid), pkey).map(|x| x ^ mask);
                $(sequence_visit!($op, $access, p.add($v * $w) as *mut $simd, words[$v], acc[$v % 4], ones);)*
                p = p.wrapping_add(period);
                lid = lid.wrapping_add(lid_step);
            }
            // Back `wrap` from past the pass's end is the next pass's first line, a line below
            p = p.wrapping_byte_sub(wrap);
            if p < bottom {
                break;
            }
        }
        sequence_acc!(result $op, acc)
    }};
}

/// `strided_wrap` for the pass from `p` in bytes, from the pointers: the pass's lines rounded up to whole periods, plus a line. Back this
/// from past the pass's end is the next pass's first line.
#[inline(always)]
fn sequence_wrap(p: *const u64, stop: *const u64, period: usize) -> usize {
    let step = period * std::mem::size_of::<u64>();
    stop.addr().saturating_sub(p.addr()).div_ceil(step) * step + LINE_WORDS * std::mem::size_of::<u64>()
}

/// One Mem-Sequence pass of `$op` (`write`, `read` or `rw`) over `$walk`'s chunk in `$order`, its family's line `[$kind]`, each access by
/// `$access`; returns the differences the reads found, ORed (0 for a write). Each order's loop is a function of its own, with the width's
/// features, taking the walk by value (TODO 99): in one function for every family and order, the loops kept their bounds, keys and at 512
/// bits their accumulators on the stack. Each takes the access too, so a unit test's recorder runs the pass the test does (`access`).
macro_rules! sequence_grouped {
    ($name:ident, $op:tt, $access:ident, $simd:ty, $w:tt, $tf:literal, $kind:tt, $walk:ident, [$($j:literal),+]) => {{
        #[target_feature(enable = $tf)]
        #[inline(never)]
        unsafe fn $name<A: Access>(walk: SequenceWalk, access: A) -> u64 {
            const TILE: usize = [$($j),+].len();
            const VPL: usize = LINE_WORDS / $w;
            let SequenceWalk { ptr, start, end, lid0, period, pkey, mask, .. } = walk;
            let mask = <$simd>::splat(mask);
            sequence_acc!(init $op, acc, ones, $simd);
            grouped_walk!(prefetch_line, ptr, start, end, period, lid0, walk.group, [$($j),+], |p, lid, j| {
                let words = sequence_line!($w, $kind, opaque_u64(lid), pkey).map(|x| x ^ mask);
                for v in 0..VPL {
                    sequence_visit!($op, access, p.add(v * $w) as *mut $simd, words[v], acc[(j * VPL + v) % 4], ones);
                }
                if j + 1 == TILE {
                    sequence_acc!(rotate $op, acc, (TILE * VPL) % 4);
                }
            });
            sequence_acc!(result $op, acc)
        }
        $name($walk, $access)
    }};
}

macro_rules! sequence_orders {
    ($op:tt, $access:ident, $simd:ty, $w:tt, $tf:literal, $step:tt, $lform:ident, $rform:ident, $walk:ident, $order:expr, $kind:tt) => {
        match $order {
            crate::sequence::Order::Forward => {
                #[target_feature(enable = $tf)]
                #[inline(never)]
                unsafe fn forward<A: Access>(walk: SequenceWalk, access: A) -> u64 {
                    sequence_linear!($lform, $op, access, $simd, $w, $step, $kind, walk, false)
                }
                forward($walk, $access)
            }
            crate::sequence::Order::Reverse => {
                #[target_feature(enable = $tf)]
                #[inline(never)]
                unsafe fn reverse<A: Access>(walk: SequenceWalk, access: A) -> u64 {
                    sequence_linear!($lform, $op, access, $simd, $w, $step, $kind, walk, true)
                }
                reverse($walk, $access)
            }
            crate::sequence::Order::Random => {
                #[target_feature(enable = $tf)]
                #[inline(never)]
                unsafe fn random<A: Access>(walk: SequenceWalk, access: A) -> u64 {
                    sequence_random!($rform, $op, access, $simd, $w, $step, $kind, walk)
                }
                random($walk, $access)
            }
            crate::sequence::Order::Stride => {
                #[target_feature(enable = $tf)]
                #[inline(never)]
                unsafe fn stride<A: Access>(walk: SequenceWalk, access: A) -> u64 {
                    sequence_strided!($op, access, $simd, $w, $step, $kind, walk)
                }
                match $walk.group {
                    2 | 4 | 8 | 16 => sequence_grouped!(grouped, $op, $access, $simd, $w, $tf, $kind, $walk, [0, 1]),
                    _ => stride($walk, $access),
                }
            }
        }
    };
}

/// The cold path of a Mem-Sequence read: rescan the chunk against `phase` (TODO 27). A read-then-write's goes to `rescan_read_write`.
#[cold]
#[inline(never)]
unsafe fn sequence_rescan(
    ptr: *const u64, range: std::ops::Range<usize>, lid0: u64, phase: crate::pattern::Phase, pass: &str, test_name: &str, seen: u64,
) -> u64 {
    let (start, end) = (range.start, range.end);
    let label = format!("{pass}, {}, key {:#018x}", phase.label(), phase.key);
    if !crate::pattern::rescan_enabled() {
        return unlocalised(found_by(test_name), format_args!("in idx {start}..{end} ({label})"), seen);
    }
    let mut scan = Rescan::for_test(ptr, test_name).seen(seen);
    let mut off = start;
    while off < end {
        scan.line(off, &phase.line(lid0 + ((off - start) / LINE_WORDS) as u64));
        off += LINE_WORDS;
    }
    scan.finish(format_args!("in idx {start}..{end} ({label})"))
}

/// Where a Mem-Sequence pass runs: words `[start, end)` of the extent at `ptr`, the first line's id, and TM5's stride period in words (0
/// when the test has none).
#[derive(Clone, Copy)]
struct SequenceChunk {
    ptr: *mut u64,
    start: usize,
    end: usize,
    lid0: u64,
    period: usize,
    group: usize,
}

/// What one Mem-Sequence pass's walk takes, by value (TODO 99): its chunk, the random order's key, and the phase's key and polarity (its
/// family and beat pick the walk).
#[derive(Clone, Copy)]
struct SequenceWalk {
    ptr: *mut u64,
    start: usize,
    end: usize,
    lid0: u64,
    period: usize,
    group: usize,
    key: u64,
    pkey: u64,
    mask: u64,
}

impl SequenceWalk {
    fn new(c: SequenceChunk, key: u64, phase: crate::pattern::Phase) -> Self {
        let SequenceChunk { ptr, start, end, lid0, period, group } = c;
        SequenceWalk { ptr, start, end, lid0, period, group, key, pkey: phase.key, mask: phase.mask }
    }
}

/// Mem-Sequence at one width: the test, and a function per operation for its passes, each picking its family's walk in its order
/// (`sequence_orders!`), each access by `access`: the test's `Direct`, or a unit test's recorder (TODO 99). `$step` is the width's step
/// (`sequence_step_check!`), `$lform` its forward and reverse walks' form (`sequence_linear!`) and `$rform` its random walk's
/// (`sequence_random!`).
macro_rules! sequence_impl {
    ($fn_name:ident, $write:ident, $read:ident, $rw:ident, $simd:ty, $w:tt, $step:tt, $lform:ident, $rform:ident, $tf:literal) => {
        #[target_feature(enable = $tf)]
        #[inline(never)]
        unsafe fn $write<A: Access>(
            c: SequenceChunk, order: crate::sequence::Order, key: u64, phase: crate::pattern::Phase, access: A,
        ) -> u64 {
            let walk = SequenceWalk::new(c, key, phase);
            sequence_families!(phase, sequence_orders!(write, access, $simd, $w, $tf, $step, $lform, $rform, walk, order,))
        }

        #[target_feature(enable = $tf)]
        #[inline(never)]
        unsafe fn $read<A: Access>(
            c: SequenceChunk, order: crate::sequence::Order, key: u64, phase: crate::pattern::Phase, access: A,
        ) -> u64 {
            let walk = SequenceWalk::new(c, key, phase);
            sequence_families!(phase, sequence_orders!(read, access, $simd, $w, $tf, $step, $lform, $rform, walk, order,))
        }

        #[target_feature(enable = $tf)]
        #[inline(never)]
        unsafe fn $rw<A: Access>(
            c: SequenceChunk, order: crate::sequence::Order, key: u64, phase: crate::pattern::Phase, access: A,
        ) -> u64 {
            let walk = SequenceWalk::new(c, key, phase);
            sequence_families!(phase, sequence_orders!(rw, access, $simd, $w, $tf, $step, $lform, $rform, walk, order,))
        }

        /// Mem-Sequence at this width; see the section comment.
        #[target_feature(enable = $tf)]
        unsafe fn $fn_name(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            use crate::sequence::Op;
            let test_name = "Mem-Sequence";
            debug_assert!(config.pattern_mode.is_none(), "Mem-Sequence runs native patterns only (the config check)");
            let program = config.native_program().unwrap_or_else(crate::pattern::Program::default_simple);
            let seq = config.sequence();
            let reps = config.write_read_cycles.max(1);
            // Program rounds a chunk writes a cycle: the phases go by them, as SimpleTest's
            let writes = seq.rounds(reps);
            let (reads, written) = seq.visits(reps);
            let (epoch, beat) = (config.epoch, crate::pattern::transfer_beat());
            let schedule = crate::pattern::Schedule::Rounds;
            // Line ids count from the thread's span: the extent starts there (TODO 76)
            let lid_base = crate::pattern::line_base(thread_id);
            // A stride of 0 (a parameter of 1 on one channel) is TM5's jump 0: in order, as SimpleTest
            let stride = config.parameter_context.as_ref().and_then(|c| c.stride_elements).unwrap_or(0);
            let period = if stride > 0 { strided_period(stride) } else { 0 };
            let group = config.parameter_context.as_ref().and_then(|c| c.access).map_or(1, |a| a.group_lines);
            let (mut runner, extent) = crate::test_scaffolding::TestRunner::new(
                blocks,
                thread_id,
                error_mode,
                timing,
                config,
                progress,
                test_name,
                TestAction::WriteVerify,
            );
            let base = extent.ptr as *mut u64;
            let ops = |runner: &crate::test_scaffolding::TestRunner| (runner.bytes_processed() / std::mem::size_of::<u64>()) as u64;

            loop {
                let cycle = runner.begin_cycle();
                let mut cycle_errors = 0u64;
                // Chunks of exactly the test's size, spread evenly over the extent (TODO 76)
                let spread = runner.chunks(extent.test_size);
                for k in 0..spread.count() {
                    let start = spread.start(k) / std::mem::size_of::<u64>();
                    let end = start + spread.chunk() / std::mem::size_of::<u64>();
                    let lid0 = lid_base + (start / LINE_WORDS) as u64;
                    let chunk = SequenceChunk { ptr: base, start, end, lid0, period, group };
                    runner.check_seal(spread.start(k), spread.chunk());
                    halt_here!(runner, cycle_errors, ops(&runner));

                    // The round the chunk holds, and the next a W writes (`sequence::round_after`)
                    let first = u64::from(cycle - 1) * u64::from(writes);
                    let (mut current, mut next) = (first, first);
                    let mut phase = program.phase(&epoch, writes, current, schedule, beat);
                    // A sequence that reads first reads a fill: one write pass before its steps, through the same loops (each pass's loops
                    // are compiled once a function)
                    let fill = crate::sequence::Step { op: Op::Write, count: 1, order: Some(crate::sequence::Order::Forward) };
                    let fill = if seq.reads_first() { std::slice::from_ref(&fill) } else { &[] };
                    // Each pass's random order its own: from the step's key, the cycle, the chunk and the pass
                    let mut pass = 0u64;
                    for rep in 0..reps {
                        let steps = if rep == 0 { fill } else { &[] }.iter().chain(seq.steps());
                        for step in steps {
                            let order = match seq.order_of(step) {
                                crate::sequence::Order::Stride if period == 0 => crate::sequence::Order::Forward,
                                order => order,
                            };
                            for _ in 0..step.count {
                                pass += 1;
                                let key = crate::pattern::fmix(epoch.key() ^ (u64::from(cycle) << 44) ^ ((k as u64) << 24) ^ pass);
                                let read = phase;
                                (current, next) = crate::sequence::round_after(step.op, current, next);
                                phase = program.phase(&epoch, writes, current, schedule, beat);
                                let (seen, name) = match step.op {
                                    Op::Write => ($write(chunk, order, key, phase, Direct), "W"),
                                    Op::Read => ($read(chunk, order, key, phase, Direct), "R"),
                                    Op::ReadWrite => {
                                        // It writes the inverse of what it read, round `current`
                                        debug_assert_eq!(phase, crate::pattern::Phase { mask: !read.mask, ..read });
                                        ($rw(chunk, order, key, read, Direct), "RW")
                                    }
                                };
                                if seen != 0 {
                                    let what = format!("pass {pass}: {name}@{}", order.name());
                                    if step.op == Op::ReadWrite {
                                        let line = |p: crate::pattern::Phase| {
                                            move |idx: usize| p.line(lid0 + ((idx - start) / LINE_WORDS) as u64)[idx % LINE_WORDS]
                                        };
                                        let (errors, rewrote) =
                                            rescan_read_write(base, start..end, test_name, seen, &what, &line(read), &line(phase));
                                        cycle_errors += errors;
                                        halt_here!(runner, cycle_errors, ops(&runner));
                                        if rewrote {
                                            $write(chunk, crate::sequence::Order::Forward, key, phase, Direct);
                                        }
                                    } else {
                                        cycle_errors += sequence_rescan(base, start..end, lid0, phase, &what, test_name, seen);
                                        halt_here!(runner, cycle_errors, ops(&runner));
                                    }
                                }
                            }
                        }
                    }

                    // Count the chunk when it is done: each pass's reads and writes, the fill's
                    runner.add_bytes(spread.chunk() * (reads + written) as usize);
                    halt_here!(runner, cycle_errors, ops(&runner));
                    runner.reseal(spread.start(k), spread.chunk());
                    if runner.shutdown_requested() {
                        return runner.finish_aborted(cycle_errors, ops(&runner));
                    }
                    // The live display, throttled inside: a cycle can be the whole test (TODO 109)
                    runner.update_progress_in_cycle();
                }

                runner.commit_cycle_errors(cycle_errors);
                runner.update_progress();
                if !runner.should_continue() {
                    return runner.finish_completed(ops(&runner));
                }
            }
        }
    };
}

sequence_impl!(sequence_256, sequence_write_256, sequence_read_256, sequence_rw_256, u64x4, 4, [0: [0 0, 1 1], 1: [0 2, 1 3]], rotate, rotate,
               "avx2,avx,fma,bmi1,bmi2");
sequence_impl!(sequence_512, sequence_write_512, sequence_read_512, sequence_rw_512, u64x8, 8, [0: [0 0], 1: [0 1], 2: [0 2], 3: [0 3]], rotate, steps,
               "avx512f,avx512bw,avx512cd,avx512dq,avx512vl,avx2,avx,fma,bmi1,bmi2");

/// The width Mem-Sequence runs at for the run's `width`: that one, but 256 for 128, which it has no kernel for (`sequence_impl!` is stamped
/// at 256 and 512).
pub(crate) fn sequence_width(width: crate::simd::Width) -> crate::simd::Width {
    width.max(crate::simd::Width::W256)
}

/// Mem-Sequence at `width` (at `sequence_width`'s).
pub(crate) fn sequence_at(width: crate::simd::Width) -> crate::runner::TestFunctionMultiBlock {
    match sequence_width(width) {
        crate::simd::Width::W512 => sequence_512,
        _ => sequence_256,
    }
}

/// Mem-Sequence at the run's width (`crate::simd::test_width`: `width=`'s, else the widest this CPU has, 512 bits or 256; the CPU gate
/// requires AVX2).
#[doc = include_str!("test_fn_safety.md")]
pub unsafe fn sequence_auto_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    crate::dispatched!(sequence_at(crate::simd::test_width()))(blocks, thread_id, error_mode, timing, config, progress)
}

/// A native SimpleTest at one width (`native_simple_impl!`).
type SimpleNativeFn = unsafe fn(
    &[crate::runner::AllocationBlock],
    usize,
    ErrorMode,
    &TestTiming,
    &TestMemoryConfig,
    Option<&TestProgress>,
    NativeRun,
) -> TestStats;

/// The native SimpleTest at `width`.
fn simple_native_at(width: crate::simd::Width) -> SimpleNativeFn {
    match width {
        crate::simd::Width::W512 => simple_native_512,
        crate::simd::Width::W256 => simple_native_256,
        crate::simd::Width::W128 => simple_native_128,
    }
}

/// A native SimpleTest at the run's width (`crate::simd::test_width`: `width=`'s, else the widest this CPU has).
///
/// # Safety
/// As every test function: `blocks` hold valid, aligned, writable memory.
unsafe fn simple_native_auto(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>, run: NativeRun,
) -> TestStats {
    crate::dispatched!(simple_native_at(crate::simd::test_width()))(blocks, thread_id, error_mode, timing, config, progress, run)
}

/// Bench-Init-<family> and Bench-Verify-<family>: one native family's write or verify alone, at the run's width, every cycle on its own
/// (`write_read_cycles` 1). Both are pinned to pair 0's P image under a zero epoch, so the Init writes what the Verify expects; the Verify
/// checks its own fill and doesn't count it in its time or bytes (TODO 90).
macro_rules! native_bench {
    ($init:ident, $verify:ident, $family:expr) => {
        #[doc = include_str!("test_fn_safety.md")]
        pub unsafe fn $init(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            let mut config = config.clone();
            (config.epoch, config.write_read_cycles) = (crate::pattern::StepEpoch::default(), 1);
            let run = NativeRun {
                program: crate::pattern::Program::single($family),
                action: TestAction::Write,
                test_reps: 1,
                verify_reps: 0,
                pinned: true,
            };
            simple_native_auto(blocks, thread_id, error_mode, timing, &config, progress, run)
        }

        #[doc = include_str!("test_fn_safety.md")]
        pub unsafe fn $verify(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            let mut config = config.clone();
            (config.epoch, config.write_read_cycles) = (crate::pattern::StepEpoch::default(), 1);
            let run = NativeRun {
                program: crate::pattern::Program::single($family),
                action: TestAction::Verify,
                test_reps: 0,
                verify_reps: 1,
                pinned: true,
            };
            simple_native_auto(blocks, thread_id, error_mode, timing, &config, progress, run)
        }
    };
}

native_bench!(bench_init_ident, bench_verify_ident, crate::pattern::Family::Ident);
native_bench!(bench_init_random, bench_verify_random, crate::pattern::Family::Random);
native_bench!(bench_init_switch, bench_verify_switch, crate::pattern::Family::Switch);
native_bench!(bench_init_lines, bench_verify_lines, crate::pattern::Family::Lines);
native_bench!(bench_init_linepair, bench_verify_linepair, crate::pattern::Family::Linepair);
native_bench!(bench_init_quiet, bench_verify_quiet, crate::pattern::Family::Quiet);
native_bench!(bench_init_header, bench_verify_header, crate::pattern::Family::Header);

/// The native Bench pairs' names and functions: `Bench-Init-Ident`, `Bench-Verify-Ident`, ...
pub(crate) fn native_bench_tests()
-> [(&'static str, &'static str, crate::runner::TestFunctionMultiBlock, crate::runner::TestFunctionMultiBlock); 7] {
    [
        ("Bench-Init-Ident", "Bench-Verify-Ident", bench_init_ident, bench_verify_ident),
        ("Bench-Init-Random", "Bench-Verify-Random", bench_init_random, bench_verify_random),
        ("Bench-Init-Switch", "Bench-Verify-Switch", bench_init_switch, bench_verify_switch),
        ("Bench-Init-Lines", "Bench-Verify-Lines", bench_init_lines, bench_verify_lines),
        ("Bench-Init-Linepair", "Bench-Verify-Linepair", bench_init_linepair, bench_verify_linepair),
        ("Bench-Init-Quiet", "Bench-Verify-Quiet", bench_init_quiet, bench_verify_quiet),
        ("Bench-Init-Header", "Bench-Verify-Header", bench_init_header, bench_verify_header),
    ]
}
// =============================================================================
// SimpleTestNT — Non-Temporal SIMD Bandwidth Tests
// =============================================================================
//
// Uses streaming stores (_mm_stream_si128 / _mm256_stream_si256 / _mm512_stream_si512) which bypass the CPU cache, writing directly to
// DRAM. This eliminates the read-for-ownership (RFO) traffic that normal stores incur, roughly doubling write bandwidth. Verify uses
// regular loads (reads through cache as normal).
//
// Compare Mem-SimpleNT-* against Mem-SimpleV2-* to see the impact of NT stores vs regular (temporal) stores on the same positional pattern.
//
// WHY MANUAL UNROLL (not LLVM-driven):
//
// There is no way in current Rust/LLVM (as of LLVM 22.1, rustc 1.95-nightly) to get both correct non-temporal stores AND LLVM-driven loop
// optimization. We tested every available approach in an isolated benchmark (see ../nt-test/):
//
// 1. core::intrinsics::nontemporal_store — LLVM beautifully unrolls the loop but STRIPS the !nontemporal metadata during optimization
//    passes. All stores become regular vmovdqa64/vmovaps. Tested on scalar u64, u64x8 constant, u64x8 with compute pattern — NT metadata is
//    lost in every case. LLVM bug #56703 fixed ArgumentPromotionPass but other passes still strip it.
//
// 2. std::arch intrinsics (_mm512_stream_si512 etc.) — emit correct vmovntdq but as inline asm (#APP/#NO_APP blocks). LLVM treats these as
//    opaque and will NOT unroll the loop automatically. Each iteration does only 1 store.
//
// 3. Manual asm!("vmovntdq ...") — same as #2, correct NT but no auto-unroll.
//
// 4. LLVM flag -C llvm-args=-unroll-count=4 — forces LLVM to unroll even with inline asm, but produces suboptimal code (extra leaq address
//    calculations between each #APP/#NO_APP block). Also a global flag affecting ALL loops.
//
// SOLUTION: Manual 4x unroll using std::arch intrinsics (each width's `pos_write_nt`, `simple_simd_loops!`). This gives us:
//   - Correct NT stores (vmovntdq confirmed in assembly output)
//   - 4 stores per loop iteration (amortizes loop overhead)
//   - Clean address offsets (ptr+0, ptr+w, ptr+2w, ptr+3w)
//
// UNROLL FACTOR: 4x was chosen after benchmarking 1x/2x/4x/8x/16x across all three widths (128/256/512). On a single thread, all factors
// hit the same ~24 GiB/s memory bandwidth ceiling. In multi-threaded TMR with interleaved compute+verify, 4x provides enough pipeline depth
// without excessive code bloat. Going higher (8x/16x) showed no benefit and risks instruction cache pressure.
//
// SIMD WIDTH PERFORMANCE: 128-bit ≈ 256-bit >> 512-bit for NT stores.
// 512-bit stores fill write-combine buffers faster (64B = 1 full cache line per store) creating back-pressure when the memory controller
// can't drain fast enough.
// This is a hardware characteristic, not fixable in software.
//
// WHY MACROS (not generic traits):
// #[target_feature] does not propagate through generic function call boundaries.
// A generic fn<T: SimdOps>() called from a #[target_feature(enable = "avx512f")] function does NOT inherit AVX-512. The inner function
// compiles at baseline ISA.
// Macros physically expand the code at the call site, guaranteeing correct codegen.
//
// =============================================================================

/// Stamps out a complete SimpleTestNT implementation for a given SIMD width.
/// Generates one #[target_feature] impl function + one public wrapper. The NT write and the verify are the width's `pos_write_nt` and
/// `pos_verify` (`simple_simd_loops!`, TODO 99).
macro_rules! simple_test_nt_impl {
    (
        $impl_fn:ident,
        $pub_fn:ident,
        $test_name:literal,
        $simd_w:expr,
        $loops:ident,
        $target_feature:literal
    ) => {
        #[target_feature(enable = $target_feature)]
        unsafe fn $impl_fn(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            let test_name = $test_name;
            let base = 0xDEADBEEFDEADBEEF_u64 ^ thread_id as u64;
            let chunk = |ctx: &ChunkCtx| SimplePositional { ptr: ctx.ptr, start: ctx.chunk_start, end: ctx.chunk_end, base };

            run_phased_test(
                blocks,
                thread_id,
                error_mode,
                timing,
                config,
                progress,
                test_name,
                TestAction::WriteVerify,
                1,
                false,
                1,
                1,
                // Init: NT write (fill memory with pattern, bypassing cache)
                |ctx: &ChunkCtx| $loops::pos_write_nt(chunk(ctx)),
                // Test: NT write (re-write same pattern via streaming stores)
                |ctx: &ChunkCtx| $loops::pos_write_nt(chunk(ctx)),
                // Verify: regular loads into four accumulators
                |ctx: &ChunkCtx| -> u64 { simple_verify_positional!($loops::pos_verify, $simd_w, ctx, base, test_name) },
            )
        }

        #[doc = include_str!("test_fn_safety.md")]
        pub unsafe fn $pub_fn(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            $impl_fn(blocks, thread_id, error_mode, timing, config, progress)
        }
    };
}

// Stamp out NT implementations for each SIMD width.
simple_test_nt_impl!(
    simple_test_nt_128_impl, simple_test_nt_128_multi, "Mem-SimpleNT-128", 2, simple_test_v2_128_loops,
    "sse4.2,sse4.1,ssse3,sse3,sse2,popcnt"
);

simple_test_nt_impl!(
    simple_test_nt_256_impl, simple_test_nt_256_multi, "Mem-SimpleNT-256", 4, simple_test_v2_256_loops, "avx2,avx,fma,bmi1,bmi2"
);

simple_test_nt_impl!(
    simple_test_nt_512_impl,
    simple_test_nt_512_multi,
    "Mem-SimpleNT-512",
    8,
    simple_test_v2_512_loops,
    "avx512f,avx512bw,avx512cd,avx512dq,avx512vl,avx2,avx,fma,bmi1,bmi2"
);

// SimpleTestNT auto-dispatch — selects best SIMD variant at runtime.
crate::auto_dispatch!(
    pub simple_test_nt_auto_multi,
    simple_test_nt_128_multi,
    simple_test_nt_256_multi,
    simple_test_nt_512_multi
);

// ─── SimpleTest v2's loops: tests (TODO 99) ──────────────────────────────────────────────────────

#[cfg(test)]
mod simple_loops_tests {
    use super::*;

    /// What a word outside the loops' range holds, and must still hold after a write.
    const GUARD: u64 = 0x6A09_E667_F3BC_C908;
    /// The bit each check flips.
    const BIT: u64 = 1 << 40;

    /// 64-byte-aligned words, every one `GUARD`, as the extent's are aligned.
    struct Mem(Vec<u64x8>);

    impl Mem {
        fn new(words: usize) -> Self {
            Mem(vec![u64x8::splat(GUARD); words.div_ceil(8)])
        }
        fn ptr(&mut self) -> *mut u64 {
            self.0.as_mut_ptr() as *mut u64
        }
        fn words(&mut self) -> &mut [u64] {
            let n = self.0.len() * 8;
            // SAFETY: the vectors' words, as long as the borrow of `self`
            unsafe { std::slice::from_raw_parts_mut(self.ptr(), n) }
        }
        fn reset(&mut self) {
            self.words().fill(GUARD);
        }
        /// Every word of `[start, end)` is `expected(i)` and every other one is `GUARD`.
        fn assert_image(&mut self, start: usize, end: usize, expected: impl Fn(usize) -> u64, what: &str) {
            for (i, &word) in self.words().iter().enumerate() {
                let want = if (start..end).contains(&i) { expected(i) } else { GUARD };
                assert_eq!(word, want, "{what}: word {i} of {start}..{end}");
            }
        }
        /// `verify` sees `BIT` flipped in each of `words`, and nothing once it's back.
        fn assert_sees(&mut self, words: impl IntoIterator<Item = usize>, verify: impl Fn() -> u64, what: &str) {
            assert_eq!(verify(), 0, "{what}: clean");
            for i in words {
                self.words()[i] ^= BIT;
                assert_ne!(verify() & BIT, 0, "{what}: missed word {i}");
                self.words()[i] ^= BIT;
            }
            assert_eq!(verify(), 0, "{what}: clean again");
        }
    }

    /// The first `head` words of `[start, end)`, its last `tail`, and every 13th between.
    fn flips(start: usize, end: usize, head: usize, tail: usize) -> Vec<usize> {
        (start..start + head).chain((start..end).step_by(13)).chain(end - tail..end).collect()
    }

    /// The strided chunks the walk tests take: a pass shorter than the lookahead (TM5 Parameter 8 on 2 channels, its period 16 lines), one
    /// longer (two-line periods, 300 of them), and a period of 64 lines off a page.
    const WALKS: [(usize, usize, usize); 3] = [(0, 4096, 15 * 8), (0, 300 * 16, 8), (64, 64 + 4096 + 40, 63 * 8)];

    /// Mode 20's words, from the definition: a line `seed + j * step`, both hashed from its address.
    fn mode20_word(ptr: *mut u64, key: u64, i: usize) -> u64 {
        let line = ptr.wrapping_add(i - i % LINE_WORDS);
        let (seed, step) = pattern_gen::mode20_line(line as usize, key);
        pattern_gen::line_words(seed, step)[i % LINE_WORDS]
    }

    /// One width's loops (`simple_simd_loops!`): each write leaves its pattern on its words and no other, the NT write the cached one's
    /// image and each strided write the sequential one's; each verify reads clean and sees a bad word in every lane of every accumulator
    /// and in each tail.
    macro_rules! check_simd_loops {
        ($loops:ident, $w:expr) => {{
            const W: usize = $w;
            let base = 0x5A5A_0000_0000_1234u64;
            let mut mem = Mem::new(8192);
            let ptr = mem.ptr();
            let what = stringify!($loops);
            // Four steps of four vectors and three more: the first step's words are every lane of every accumulator, the last three vectors
            // the tail
            let (start, end) = (64, 64 + 19 * W);
            let pos = SimplePositional { ptr, start, end, base };
            unsafe { $loops::pos_write(pos) };
            mem.assert_image(start, end, |i| i as u64 ^ base, what);
            mem.reset();
            unsafe { $loops::pos_write_nt(pos) };
            mem.assert_image(start, end, |i| i as u64 ^ base, what);
            mem.assert_sees(flips(start, end, 16 * W, 3 * W), || unsafe { $loops::pos_verify(pos) }, what);
            // A step starts on a multiple of four vectors: every head (from 3 vectors to none) and every tail (none to 3) around four
            // steps, and a range shorter than a step
            for skip in 0..4 {
                for rest in 0..4 {
                    let (start, end) = (64 + skip * W, 64 + (20 + rest) * W);
                    let pos = SimplePositional { ptr, start, end, base };
                    let what = format!("{what}: {start}..{end}");
                    mem.reset();
                    unsafe { $loops::pos_write(pos) };
                    mem.assert_image(start, end, |i| i as u64 ^ base, &what);
                    mem.assert_sees(flips(start, end, 8 * W, 4 * W), || unsafe { $loops::pos_verify(pos) }, &what);
                }
                let (start, end) = (64 + skip * W, 64 + (skip + 2) * W);
                let pos = SimplePositional { ptr, start, end, base };
                mem.reset();
                unsafe { $loops::pos_write(pos) };
                mem.assert_image(start, end, |i| i as u64 ^ base, what);
                mem.assert_sees(start..end, || unsafe { $loops::pos_verify(pos) }, what);
            }
            // Mode 20 in steps of four lines (by line) or eight (512 bits, by lanes): fifteen lines (a tail of three or seven), steps and
            // no tail, one line over, and under a step
            let key = Mode20::new(3, 1, 0xDEADBEEFDEADBEEF, 0xCAFEBABECAFEBABE).key;
            for lines in [15, 16, 17, 3, 8] {
                let (start, end) = (64, 64 + lines * LINE_WORDS);
                let m20 = SimpleMode20 { ptr, start, end, key };
                let what = format!("{what}: mode 20, {lines} lines");
                mem.reset();
                unsafe { $loops::m20_write(m20) };
                mem.assert_image(start, end, |i| mode20_word(ptr, key, i), &what);
                // Every word of the first step (each accumulator's lines) and of the tail
                let len = end - start;
                mem.assert_sees(
                    flips(start, end, (8 * LINE_WORDS).min(len), (7 * LINE_WORDS).min(len)),
                    || unsafe { $loops::m20_verify(m20) },
                    &what,
                );
            }
            for (start, end, stride) in WALKS {
                let period = strided_period(stride);
                let pos = SimplePositional { ptr, start, end, base };
                mem.reset();
                unsafe { $loops::pos_write_str(pos, period) };
                mem.assert_image(start, end, |i| i as u64 ^ base, what);
                mem.assert_sees(flips(start, end, 2 * LINE_WORDS, 2 * LINE_WORDS), || unsafe { $loops::pos_verify_str(pos, period) }, what);
                let m20 = SimpleMode20 { ptr, start, end, key };
                mem.reset();
                unsafe { $loops::m20_write_str(m20, period) };
                mem.assert_image(start, end, |i| mode20_word(ptr, key, i), what);
                mem.assert_sees(flips(start, end, 2 * LINE_WORDS, 2 * LINE_WORDS), || unsafe { $loops::m20_verify_str(m20, period) }, what);
            }
        }};
    }

    /// TODO 99: the SIMD loops at each width the CPU has (`check_simd_loops!`).
    #[test]
    fn simd_loops_write_their_patterns_and_see_every_bad_word() {
        check_simd_loops!(simple_test_v2_128_loops, 2);
        check_simd_loops!(simple_test_v2_256_loops, 4);
        if is_x86_feature_detected!("avx512f")
            && is_x86_feature_detected!("avx512bw")
            && is_x86_feature_detected!("avx512cd")
            && is_x86_feature_detected!("avx512dq")
            && is_x86_feature_detected!("avx512vl")
        {
            check_simd_loops!(simple_test_v2_512_loops, 8);
        }
    }

    /// One per-word mode's shared strided loops (`SimpleWords`): the image; the verify sees a bad word in every lane of every line it
    /// reads.
    macro_rules! check_words {
        ($mode:literal, $definition:expr) => {{
            let definition = $definition;
            let what = concat!("mode ", $mode);
            let seed = 0x0123_4567_89AB_CDEFu64;
            let mut mem = Mem::new(8192);
            let ptr = mem.ptr();
            for (start, end, stride) in WALKS {
                let period = strided_period(stride);
                let c = SimpleWords::<$mode> { ptr, start, end, seed, cl_shift: 3 };
                mem.reset();
                unsafe { simple_test_v2_loops::words_write_str(c, period) };
                mem.assert_image(start, end, |i| definition(i as u64, seed), what);
                mem.assert_sees(
                    flips(start, end, 2 * LINE_WORDS, 2 * LINE_WORDS),
                    || unsafe { simple_test_v2_loops::words_verify_str(c, period) },
                    what,
                );
            }
        }};
    }

    /// TODO 99: the shared strided loops' per-word modes, each from its `pattern_gen` definition (mode 1's lines are 64 B, `cl_shift` 3).
    #[test]
    fn shared_word_loops_write_their_patterns_and_see_every_bad_word() {
        check_words!(0, pattern_gen::pattern_mode0);
        check_words!(1, |i, seed| pattern_gen::pattern_mode1(i, seed, 3));
        check_words!(13, pattern_gen::pattern_mode13);
    }

    /// Mode 2's chain from the definitions (`pattern_gen`): each page of `[start, end)` of `ptr` from its address, a line a link, as `Mode2
    /// { thread_id: 3, cycle: 1, param0: 0x5DEECE66D, param1: 0xB }` writes it; the words outside the range 0.
    fn mode2_chain(ptr: *mut u64, start: usize, end: usize) -> Vec<u64> {
        let mut chain = vec![0u64; end];
        for page in (start..end).step_by(PAGE_WORDS) {
            let (mut seed, mut step) = pattern_gen::mode2_page_start(ptr.wrapping_add(page) as usize, 3, 1);
            for line in (page..page + PAGE_WORDS).step_by(LINE_WORDS) {
                chain[line..line + LINE_WORDS].copy_from_slice(&pattern_gen::line_words(seed, step));
                (seed, step) = pattern_gen::mode2_evolve(seed, step, 0x5DEECE66D, 0xB);
            }
        }
        chain
    }

    /// Mode 30's word `i` of `ptr` from the definition, at `mode30`'s key and beat.
    fn mode30_word(ptr: *mut u64, mode30: Mode30, i: usize) -> u64 {
        pattern_gen::mode30_line(ptr.wrapping_add(i - i % LINE_WORDS) as usize, mode30.key, mode30.beat)[i % LINE_WORDS]
    }

    /// The words of `[start, end)` a verify test flips: every word of the first and last `edge` (heads and tails, and every lane of every
    /// accumulator of the steps there), every 4 KiB page's first and last words, and every 13th between.
    fn flips_and_pages(start: usize, end: usize, edge: usize) -> Vec<usize> {
        let edge = edge.min(end - start);
        let pages = (start..end).filter(|i| i % PAGE_WORDS == 0 || i % PAGE_WORDS == PAGE_WORDS - 1);
        flips(start, end, edge, edge).into_iter().chain(pages).collect()
    }

    /// The ranges the per-word loops are tested on at width `w`: whole pages; a head and a tail of every length under a step, across two
    /// page edges; inside a page; shorter than a step.
    fn word_ranges(w: usize) -> Vec<(usize, usize)> {
        let mut ranges = vec![(512, 512 + 3 * PAGE_WORDS)];
        ranges.extend((0..4 * w).map(|k| (1024 - k, 2048 + 3 * k + 1)));
        ranges.extend([(1024 + 3, 1024 + 9 * w + 2), (1536 + 1, 1536 + 4 * w - 1), (1536, 1536 + w)]);
        ranges
    }

    /// One per-word mode's loops at a width of `$w` words, mode `$mode` at line shift `$cl_shift`, against `$definition` (word index to
    /// value), on `$mem`, as `check_numbered_loops!` says.
    macro_rules! check_word_loops {
        ($mem:ident, $w:expr, $mode:literal, $cl_shift:expr, $write:path, $verify:path, $definition:expr) => {{
            let (w, definition, seed) = ($w, $definition, 0x0123_4567_89AB_CDEFu64);
            let ptr = $mem.ptr();
            for (start, end) in word_ranges(w) {
                let c = SimpleWords::<$mode> { ptr, start, end, seed, cl_shift: $cl_shift };
                let what = format!("{}: mode {} at line shift {}, {start}..{end}", stringify!($write), $mode, $cl_shift);
                $mem.reset();
                unsafe { $write(c) };
                $mem.assert_image(start, end, |i| definition(i as u64, seed), &what);
                $mem.assert_sees(flips_and_pages(start, end, 12 * w), || unsafe { $verify(c) }, &what);
            }
            let c = SimpleWords::<$mode> { ptr, start: 512, end: 2048, seed, cl_shift: $cl_shift };
            unsafe { $write(c) };
            $mem.words()[1300] ^= BIT;
            assert_eq!(unsafe { c.errors($verify(c), "test") }, 1, "{}: one bad word counted once", stringify!($verify));
        }};
    }

    /// One width's numbered-mode loops (`simple_simd_loops!`): modes 0, 1 (at every inversion shape, `m1_shape`), 2, 13 and 30 (at every
    /// beat) each write their definition's image (`pattern_gen`) on their words and no other, in whole pages, in ranges with a head and a
    /// tail of each length under a step, inside a page, and shorter than a step; each verify reads clean and sees a bad word in every lane
    /// of every accumulator, at the page edges and in the heads and tails; and the chunk's `errors` counts one bad word once (the rescan's
    /// wiring). Modes 10, 11 and 20 are `check_simd_loops!`'s.
    macro_rules! check_numbered_loops {
        ($loops:ident, $w:expr) => {{
            const W: usize = $w;
            let what = stringify!($loops);
            let mut mem = Mem::new(8192);
            let ptr = mem.ptr();
            check_word_loops!(mem, W, 0, 3, $loops::m0_write, $loops::m0_verify, pattern_gen::pattern_mode0);
            // Lines of 1 to 64 words: every shape at every width
            check_word_loops!(mem, W, 1, 0, $loops::m1_write, $loops::m1_verify, |i, seed| pattern_gen::pattern_mode1(i, seed, 0));
            check_word_loops!(mem, W, 1, 1, $loops::m1_write, $loops::m1_verify, |i, seed| pattern_gen::pattern_mode1(i, seed, 1));
            check_word_loops!(mem, W, 1, 2, $loops::m1_write, $loops::m1_verify, |i, seed| pattern_gen::pattern_mode1(i, seed, 2));
            check_word_loops!(mem, W, 1, 3, $loops::m1_write, $loops::m1_verify, |i, seed| pattern_gen::pattern_mode1(i, seed, 3));
            check_word_loops!(mem, W, 1, 4, $loops::m1_write, $loops::m1_verify, |i, seed| pattern_gen::pattern_mode1(i, seed, 4));
            check_word_loops!(mem, W, 1, 5, $loops::m1_write, $loops::m1_verify, |i, seed| pattern_gen::pattern_mode1(i, seed, 5));
            check_word_loops!(mem, W, 1, 6, $loops::m1_write, $loops::m1_verify, |i, seed| pattern_gen::pattern_mode1(i, seed, 6));
            check_word_loops!(mem, W, 13, 3, $loops::m13_write, $loops::m13_verify, pattern_gen::pattern_mode13);

            // Mode 2: three pages, each chain from its address
            let (start, end) = (512, 512 + 3 * PAGE_WORDS);
            let chain = mode2_chain(ptr, start, end);
            let c = SimpleMode2 { ptr, start, end, mode2: Mode2 { thread_id: 3, cycle: 1, param0: 0x5DEECE66D, param1: 0xB } };
            mem.reset();
            unsafe { $loops::m2_write(c) };
            mem.assert_image(start, end, |i| chain[i], &format!("{what}: mode 2"));
            mem.assert_sees(flips_and_pages(start, end, 8 * LINE_WORDS), || unsafe { $loops::m2_verify(c) }, &format!("{what}: mode 2"));
            mem.words()[1300] ^= BIT;
            assert_eq!(unsafe { c.errors($loops::m2_verify(c), "test") }, 1, "{what}: mode 2: one bad word counted once");

            // Mode 30 at each beat: steps of four lines (by line) or `W` (by lanes), with a tail of every length under eight, steps and no
            // tail, one line, and under a step
            use pattern_gen::BusBeat;
            let key = Mode20::new(3, 1, 0xDEADBEEFDEADBEEF, 0xCAFEBABECAFEBABE).key;
            for beat in [BusBeat::Bits12, BusBeat::Bits16, BusBeat::Bits24, BusBeat::Bits32, BusBeat::Bits64] {
                let mode30 = Mode30 { key, beat };
                for lines in [64, 15, 17, 18, 19, 20, 21, 22, 23, 16, 1, 3, 7] {
                    let (start, end) = (512, 512 + lines * LINE_WORDS);
                    let c = SimpleMode30 { ptr, start, end, mode30 };
                    let what = format!("{what}: mode 30 at {} bits, {lines} lines", beat.bits());
                    mem.reset();
                    unsafe { $loops::m30_write(c) };
                    mem.assert_image(start, end, |i| mode30_word(ptr, mode30, i), &what);
                    mem.assert_sees(
                        flips(start, end, (8 * LINE_WORDS).min(end - start), (8 * LINE_WORDS).min(end - start)),
                        || unsafe { $loops::m30_verify(c) },
                        &what,
                    );
                }
                let c = SimpleMode30 { ptr, start: 512, end: 512 + 64 * LINE_WORDS, mode30 };
                unsafe { $loops::m30_write(c) };
                mem.words()[700] ^= BIT;
                assert_eq!(unsafe { c.errors($loops::m30_verify(c), "test") }, 1, "{what}: mode 30: one bad word counted once");
            }
        }};
    }

    /// TODO 99: the numbered-mode loops at each width the CPU has (`check_numbered_loops!`), which SimpleTest runs at each width and
    /// Bench-Init/Verify at the run's.
    #[test]
    fn numbered_loops_write_their_patterns_and_see_every_bad_word() {
        check_numbered_loops!(simple_test_v2_128_loops, 2);
        check_numbered_loops!(simple_test_v2_256_loops, 4);
        if is_x86_feature_detected!("avx512f")
            && is_x86_feature_detected!("avx512bw")
            && is_x86_feature_detected!("avx512cd")
            && is_x86_feature_detected!("avx512dq")
            && is_x86_feature_detected!("avx512vl")
        {
            check_numbered_loops!(simple_test_v2_512_loops, 8);
        }
    }

    /// TODO 99: the shared strided loops' line modes write what the definitions give (mode 2's strided image mode 20's lines), mode 30 at
    /// every beat; the verifies see a bad word in every lane of every line they read.
    #[test]
    fn shared_line_loops_write_their_patterns_and_see_every_bad_word() {
        let mut mem = Mem::new(8192);
        let ptr = mem.ptr();
        // Mode 2's strided walk: mode 20's lines
        let mode20 = Mode20::new(3, 1, 0xDEADBEEFDEADBEEF, 0xCAFEBABECAFEBABE);
        for (start, end, stride) in WALKS {
            let period = strided_period(stride);
            let c = SimpleMode20 { ptr, start, end, key: mode20.key };
            mem.reset();
            unsafe { simple_test_v2_loops::mode20_write_str(c, period) };
            mem.assert_image(start, end, |i| mode20_word(ptr, mode20.key, i), "mode 20 strided");
            mem.assert_sees(
                flips(start, end, 2 * LINE_WORDS, 2 * LINE_WORDS),
                || unsafe { simple_test_v2_loops::mode20_verify_str(c, period) },
                "mode 20 strided",
            );
        }

        // Mode 30 at each beat
        use pattern_gen::BusBeat;
        for beat in [BusBeat::Bits12, BusBeat::Bits16, BusBeat::Bits24, BusBeat::Bits32, BusBeat::Bits64] {
            let mode30 = Mode30 { key: mode20.key, beat };
            let what = format!("mode 30 at {} bits", beat.bits());
            for (start, end, stride) in WALKS {
                let period = strided_period(stride);
                let c = SimpleMode30 { ptr, start, end, mode30 };
                mem.reset();
                unsafe { simple_test_v2_loops::mode30_write_str(c, period) };
                mem.assert_image(start, end, |i| mode30_word(ptr, mode30, i), &what);
                mem.assert_sees(
                    flips(start, end, 2 * LINE_WORDS, 2 * LINE_WORDS),
                    || unsafe { simple_test_v2_loops::mode30_verify_str(c, period) },
                    &what,
                );
            }
        }
    }
}

// v1 stream2/stream4/streamN variants removed — replaced by v2 stride + SimpleTestNT.
// See git history for the original implementations.

// ============================================================================
// Bench-Init: Standalone pattern generation benchmarks (TODO #17)
// Measures raw INIT/write throughput per pattern mode with no-op test/verify.
// ============================================================================

/// Seal-Check: TM5's test 0 as a step (TODO 74), the seal check of every chunk, resealing a chunk that failed (TM5's refill). Its errors
/// are its own, and TM5 numbers them 0. In an unsealed run it seals its extent first.
#[doc = include_str!("test_fn_safety.md")]
pub unsafe fn seal_check_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    let seal = config.seal;
    run_phased_test(
        blocks,
        thread_id,
        error_mode,
        timing,
        config,
        progress,
        "Seal-Check",
        TestAction::Verify,
        0,
        seal.expects || config.skip_init,
        0,
        1,
        |ctx: &ChunkCtx| seal.kernel.fill(ctx.ptr, ctx.chunk_start, ctx.chunk_end),
        |_ctx: &ChunkCtx| {},
        |ctx: &ChunkCtx| -> u64 {
            let errors = seal.kernel.verify(ctx.ptr, ctx.chunk_start, ctx.chunk_end, "seal check at");
            // The refill, unless the error halts the run: then the bad words stay in memory
            if errors > 0 && !matches!(error_mode, ErrorMode::Halt) {
                seal.kernel.fill(ctx.ptr, ctx.chunk_start, ctx.chunk_end);
            }
            errors
        },
    )
}

/// The kernel a Bench-*-Seal-* test measures: its pattern at its width (`bench_seal_width`).
fn bench_seal_kernel(pattern: crate::seal::SealPattern, width: crate::seal::SealWidth, test_name: &str) -> crate::seal::SealKernel {
    let measured = bench_seal_width(width)
        .unwrap_or_else(|e| panic!("bug: {test_name} reached the run, but {e}: the choice of tests should have left it out"));
    crate::seal::SealKernel::new(pattern, measured)
}

/// The width a Bench-*-Seal-* test measures at: the one it names or, for one that names none (`Auto`), the run's `width=` or else the
/// seal's auto; or why the CPU can't. It measures no other width in place of one the CPU lacks: the run leaves that test out
/// (`runner::leave_out_what_the_cpu_lacks`, TODO 99).
fn bench_seal_width(width: crate::seal::SealWidth) -> Result<crate::seal::SealWidth, String> {
    let width = match (width, crate::simd::width_given()) {
        (crate::seal::SealWidth::Auto, Some((given, _))) => given.seal(),
        _ => width,
    };
    width.resolve()
}

/// The width a test runs at where its name doesn't say it (TODO 99): Mem-Sequence at the run's (`crate::simd::test_width`), or 256 for 128
/// (`sequence_width`), the numbered and native Bench pairs at the run's, Bench-{Init,Verify}-Seal-{TMR,TM5} at theirs (`bench_seal_width`).
/// `None` for any other test: its name says its width, or it has none. An `-Auto` test is resolved by name to the test named for the run's
/// width (`runner::TestDefinition::simd_width`).
pub(crate) fn picked_width(test_name: &str) -> Option<crate::simd::Width> {
    let numbered = ["Bench-Init-TM5-", "Bench-Init-TMR-", "Bench-Verify-TM5-", "Bench-Verify-TMR-"];
    match test_name {
        "Mem-Sequence" => Some(sequence_width(crate::simd::test_width())),
        // Their loaders' kernels (TODO 117)
        s if crate::loaded::is_loaded(s) => Some(crate::simd::test_width()),
        "Bench-Init-Seal-TMR" | "Bench-Verify-Seal-TMR" | "Bench-Init-Seal-TM5" | "Bench-Verify-Seal-TM5" => {
            bench_seal_width(crate::seal::SealWidth::Auto).ok().and_then(crate::simd::Width::of_seal)
        }
        s if numbered.iter().any(|n| s.starts_with(n))
            || native_bench_tests().iter().any(|(init, verify, _, _)| s == *init || s == *verify) =>
        {
            Some(crate::simd::test_width())
        }
        _ => None,
    }
}

#[cfg(test)]
thread_local! {
    /// The kernel the last Bench-*-Seal-* test on this thread measured with, as its body took it (`bench_init_seal`, `bench_verify_seal`):
    /// a unit test sees the width the test ran at. The binary keeps no record.
    static SEAL_MEASURED: std::cell::Cell<Option<crate::seal::SealKernel>> = const { std::cell::Cell::new(None) };
}

/// Bench-Init-Seal-*: the seal's fill alone (TODO 74), one non-temporal write pass per chunk per cycle.
#[allow(clippy::too_many_arguments)]
unsafe fn bench_init_seal(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>, test_name: &'static str, kernel: crate::seal::SealKernel,
) -> TestStats {
    #[cfg(test)]
    SEAL_MEASURED.set(Some(kernel));
    run_phased_test(
        blocks,
        thread_id,
        error_mode,
        timing,
        config,
        progress,
        test_name,
        TestAction::Write,
        1,
        config.skip_init,
        1,
        0,
        |ctx: &ChunkCtx| kernel.fill(ctx.ptr, ctx.chunk_start, ctx.chunk_end),
        |ctx: &ChunkCtx| kernel.fill(ctx.ptr, ctx.chunk_start, ctx.chunk_end),
        |_ctx: &ChunkCtx| -> u64 { 0 },
    )
}

/// Bench-Verify-Seal-*: the seal's check alone (TODO 74), one read pass per chunk per cycle, after one fill unless it follows its
/// Bench-Init-Seal-* (`skip_init`).
#[allow(clippy::too_many_arguments)]
unsafe fn bench_verify_seal(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>, test_name: &'static str, kernel: crate::seal::SealKernel,
) -> TestStats {
    #[cfg(test)]
    SEAL_MEASURED.set(Some(kernel));
    // The fill is setup: the checks alone are timed and counted (TODO 90, the harness)
    run_phased_test(
        blocks,
        thread_id,
        error_mode,
        timing,
        config,
        progress,
        test_name,
        TestAction::Verify,
        1,
        config.skip_init,
        0,
        1,
        |ctx: &ChunkCtx| kernel.fill(ctx.ptr, ctx.chunk_start, ctx.chunk_end),
        |_ctx: &ChunkCtx| {},
        |ctx: &ChunkCtx| -> u64 { kernel.verify(ctx.ptr, ctx.chunk_start, ctx.chunk_end, "seal check of") },
    )
}

/// One Bench-Init-Seal-* and its Bench-Verify-Seal-* for a seal pattern and width.
macro_rules! bench_seal_fns {
    ($init:ident, $init_name:literal, $verify:ident, $verify_name:literal, $pattern:ident, $width:ident) => {
        #[doc = include_str!("test_fn_safety.md")]
        pub unsafe fn $init(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            let kernel = bench_seal_kernel(crate::seal::SealPattern::$pattern, crate::seal::SealWidth::$width, $init_name);
            bench_init_seal(blocks, thread_id, error_mode, timing, config, progress, $init_name, kernel)
        }

        #[doc = include_str!("test_fn_safety.md")]
        pub unsafe fn $verify(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            let kernel = bench_seal_kernel(crate::seal::SealPattern::$pattern, crate::seal::SealWidth::$width, $verify_name);
            bench_verify_seal(blocks, thread_id, error_mode, timing, config, progress, $verify_name, kernel)
        }
    };
}

bench_seal_fns!(bench_init_seal_tmr_128_multi, "Bench-Init-Seal-TMR-128", bench_verify_seal_tmr_128_multi, "Bench-Verify-Seal-TMR-128", Tmr, W128);
bench_seal_fns!(bench_init_seal_tmr_256_multi, "Bench-Init-Seal-TMR-256", bench_verify_seal_tmr_256_multi, "Bench-Verify-Seal-TMR-256", Tmr, W256);
bench_seal_fns!(bench_init_seal_tmr_512_multi, "Bench-Init-Seal-TMR-512", bench_verify_seal_tmr_512_multi, "Bench-Verify-Seal-TMR-512", Tmr, W512);
bench_seal_fns!(bench_init_seal_tmr_widest_multi, "Bench-Init-Seal-TMR", bench_verify_seal_tmr_widest_multi, "Bench-Verify-Seal-TMR", Tmr, Auto);
bench_seal_fns!(bench_init_seal_tm5_128_multi, "Bench-Init-Seal-TM5-128", bench_verify_seal_tm5_128_multi, "Bench-Verify-Seal-TM5-128", Tm5, W128);
bench_seal_fns!(bench_init_seal_tm5_256_multi, "Bench-Init-Seal-TM5-256", bench_verify_seal_tm5_256_multi, "Bench-Verify-Seal-TM5-256", Tm5, W256);
bench_seal_fns!(bench_init_seal_tm5_512_multi, "Bench-Init-Seal-TM5-512", bench_verify_seal_tm5_512_multi, "Bench-Verify-Seal-TM5-512", Tm5, W512);
bench_seal_fns!(bench_init_seal_tm5_widest_multi, "Bench-Init-Seal-TM5", bench_verify_seal_tm5_widest_multi, "Bench-Verify-Seal-TM5", Tm5, Auto);

/// The Bench-*-Seal-* tests: (name, function), Init before its Verify, per pattern and width.
pub fn bench_seal_tests() -> [(&'static str, crate::runner::TestFunction); 16] {
    use crate::runner::TestFunction::MultiBlock;
    [
        ("Bench-Init-Seal-TMR", MultiBlock(bench_init_seal_tmr_widest_multi)),
        ("Bench-Verify-Seal-TMR", MultiBlock(bench_verify_seal_tmr_widest_multi)),
        ("Bench-Init-Seal-TMR-128", MultiBlock(bench_init_seal_tmr_128_multi)),
        ("Bench-Verify-Seal-TMR-128", MultiBlock(bench_verify_seal_tmr_128_multi)),
        ("Bench-Init-Seal-TMR-256", MultiBlock(bench_init_seal_tmr_256_multi)),
        ("Bench-Verify-Seal-TMR-256", MultiBlock(bench_verify_seal_tmr_256_multi)),
        ("Bench-Init-Seal-TMR-512", MultiBlock(bench_init_seal_tmr_512_multi)),
        ("Bench-Verify-Seal-TMR-512", MultiBlock(bench_verify_seal_tmr_512_multi)),
        ("Bench-Init-Seal-TM5", MultiBlock(bench_init_seal_tm5_widest_multi)),
        ("Bench-Verify-Seal-TM5", MultiBlock(bench_verify_seal_tm5_widest_multi)),
        ("Bench-Init-Seal-TM5-128", MultiBlock(bench_init_seal_tm5_128_multi)),
        ("Bench-Verify-Seal-TM5-128", MultiBlock(bench_verify_seal_tm5_128_multi)),
        ("Bench-Init-Seal-TM5-256", MultiBlock(bench_init_seal_tm5_256_multi)),
        ("Bench-Verify-Seal-TM5-256", MultiBlock(bench_verify_seal_tm5_256_multi)),
        ("Bench-Init-Seal-TM5-512", MultiBlock(bench_init_seal_tm5_512_multi)),
        ("Bench-Verify-Seal-TM5-512", MultiBlock(bench_verify_seal_tm5_512_multi)),
    ]
}

// ─── Bench-Init and Bench-Verify (TODO 99) ──────────────────────────────────────────────────────
//
// Each numbered mode's write or verify alone, at the run's width (`width=`'s, else the widest this CPU has), as the native Bench pairs run
// (`simple_native_auto`): the very kernels
// SimpleTest runs at that width (`simple_simd_loops!`), so a Bench number stands for SimpleTest's pattern cost there. Both sides take cycle
// 0's pattern, so a Bench-Verify checks what a Bench-Init wrote, whatever cycle it ran.

/// A Bench-Init-* (`Write`) or Bench-Verify-* (`Verify`) of one numbered mode, `$args` the test function's six arguments: each chunk
/// `$chunk(ctx)` (a mode's chunk struct), written by `$write` and, for a Bench-Verify, checked by `$verify` and, on a hit, the struct's
/// `errors` (the cold rescan). A Bench-Verify's fill is setup: its verifies alone are timed and counted (TODO 90, the harness). `skip_init`
/// skips the fill, when the Bench-Init before it wrote the chunks.
macro_rules! bench_numbered_run {
    (Write, $args:expr, $test_name:expr, $chunk:expr, $write:path, $verify:path) => {{
        let (blocks, thread_id, error_mode, timing, config, progress) = $args;
        let chunk = $chunk;
        run_phased_test(
            blocks,
            thread_id,
            error_mode,
            timing,
            config,
            progress,
            $test_name,
            TestAction::Write,
            1,
            config.skip_init,
            1,
            0,
            |ctx: &ChunkCtx| $write(chunk(ctx)),
            |ctx: &ChunkCtx| $write(chunk(ctx)),
            |_ctx: &ChunkCtx| -> u64 { 0 },
        )
    }};
    (Verify, $args:expr, $test_name:expr, $chunk:expr, $write:path, $verify:path) => {{
        let (blocks, thread_id, error_mode, timing, config, progress) = $args;
        let (test_name, chunk) = ($test_name, $chunk);
        run_phased_test(
            blocks,
            thread_id,
            error_mode,
            timing,
            config,
            progress,
            test_name,
            TestAction::Verify,
            1,
            config.skip_init,
            0,
            1,
            |ctx: &ChunkCtx| $write(chunk(ctx)),
            |_ctx: &ChunkCtx| {},
            |ctx: &ChunkCtx| -> u64 {
                let c = chunk(ctx);
                c.errors($verify(c), test_name)
            },
        )
    }};
}

/// The Bench pair's name of numbered mode `mode`: its Bench-Init's, or with `verify` its Bench-Verify's.
fn bench_numbered_name(mode: u32, verify: bool) -> &'static str {
    match (mode, verify) {
        (0, false) => "Bench-Init-TM5-0",
        (1, false) => "Bench-Init-TM5-1",
        (2, false) => "Bench-Init-TM5-2",
        (10, false) => "Bench-Init-TMR-10",
        (11, false) => "Bench-Init-TMR-11",
        (13, false) => "Bench-Init-TMR-13",
        (20, false) => "Bench-Init-TMR-20",
        (30, false) => "Bench-Init-TMR-30",
        (_, false) => "Bench-Init-Unknown",
        (0, true) => "Bench-Verify-TM5-0",
        (1, true) => "Bench-Verify-TM5-1",
        (2, true) => "Bench-Verify-TM5-2",
        (10, true) => "Bench-Verify-TMR-10",
        (11, true) => "Bench-Verify-TMR-11",
        (13, true) => "Bench-Verify-TMR-13",
        (20, true) => "Bench-Verify-TMR-20",
        (30, true) => "Bench-Verify-TMR-30",
        (_, true) => "Bench-Verify-Unknown",
    }
}

/// A Bench-Init-* (`$action` `Write`) or Bench-Verify-* (`Verify`, `$verify` true) at one width, `$fn`, on width `$loops`'s kernels, the
/// mode its config's (`config::bench_mode`, from the name).
macro_rules! bench_numbered {
    ($fn:ident, $action:ident, $verify:literal, $loops:ident) => {
        #[doc = include_str!("test_fn_safety.md")]
        unsafe fn $fn(
            blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming,
            config: &TestMemoryConfig, progress: Option<&TestProgress>,
        ) -> TestStats {
            let mode = config.pattern_mode.unwrap_or(10);
            let param0 = config.pattern_param0.unwrap_or(0xDEADBEEFDEADBEEF);
            let param1 = config.pattern_param1.unwrap_or(0xCAFEBABECAFEBABE);
            let cl_shift = pattern_gen::cache_line_shift(config.cache_line_bytes);
            let args = (blocks, thread_id, error_mode, timing, config, progress);
            let test_name = bench_numbered_name(mode, $verify);
            // Cycle 0, not ctx.cycle: the pattern stays the same every cycle, so a Bench-Verify knows what a Bench-Init wrote last
            let seed = |ctx: &ChunkCtx| pattern_gen::block_seed(ctx.ptr as usize, ctx.thread_id, 0);
            match mode {
                // Mode 0: bit dispersion + branchless 4KB page complement
                0 => bench_numbered_run!(
                    $action,
                    args,
                    test_name,
                    |ctx: &ChunkCtx| SimpleWords::<0> {
                        ptr: ctx.ptr,
                        start: ctx.chunk_start,
                        end: ctx.chunk_end,
                        seed: seed(ctx),
                        cl_shift
                    },
                    $loops::m0_write,
                    $loops::m0_verify
                ),
                // Mode 1: linear step + cache-line complement
                1 => bench_numbered_run!(
                    $action,
                    args,
                    test_name,
                    |ctx: &ChunkCtx| SimpleWords::<1> {
                        ptr: ctx.ptr,
                        start: ctx.chunk_start,
                        end: ctx.chunk_end,
                        seed: seed(ctx),
                        cl_shift
                    },
                    $loops::m1_write,
                    $loops::m1_verify
                ),
                // Mode 2: TM5's evolving lines, the chain restarted per 4 KiB page
                2 => {
                    let mode2 = Mode2 { thread_id, cycle: 0, param0, param1 };
                    bench_numbered_run!(
                        $action,
                        args,
                        test_name,
                        |ctx: &ChunkCtx| SimpleMode2 { ptr: ctx.ptr, start: ctx.chunk_start, end: ctx.chunk_end, mode2 },
                        $loops::m2_write,
                        $loops::m2_verify
                    )
                }
                // Modes 10 and 11: the index XOR a base, mode 10's fixed, mode 11's the two parameters XORed
                10 | 11 => {
                    let base = if mode == 10 { 0xDEADBEEFDEADBEEF_u64 } else { param0 ^ param1 };
                    bench_numbered_run!(
                        $action,
                        args,
                        test_name,
                        |ctx: &ChunkCtx| SimplePositional { ptr: ctx.ptr, start: ctx.chunk_start, end: ctx.chunk_end, base },
                        $loops::pos_write,
                        $loops::pos_verify
                    )
                }
                // Mode 13: a hash per word (splitmix64), each from its index and the seed alone
                13 => bench_numbered_run!(
                    $action,
                    args,
                    test_name,
                    |ctx: &ChunkCtx| SimpleWords::<13> { ptr: ctx.ptr, start: ctx.chunk_start, end: ctx.chunk_end, seed: param0, cl_shift },
                    $loops::m13_write,
                    $loops::m13_verify
                ),
                // Mode 30: the bus-flip lines
                30 => {
                    let mode30 = Mode30::new(thread_id, 0, param0, param1);
                    bench_numbered_run!(
                        $action,
                        args,
                        test_name,
                        |ctx: &ChunkCtx| SimpleMode30 { ptr: ctx.ptr, start: ctx.chunk_start, end: ctx.chunk_end, mode30 },
                        $loops::m30_write,
                        $loops::m30_verify
                    )
                }
                // Mode 20 (and any unknown mode): mode 2's lines, hashed from each line's address
                _ => {
                    let key = Mode20::new(thread_id, 0, param0, param1).key;
                    bench_numbered_run!(
                        $action,
                        args,
                        test_name,
                        |ctx: &ChunkCtx| SimpleMode20 { ptr: ctx.ptr, start: ctx.chunk_start, end: ctx.chunk_end, key },
                        $loops::m20_write,
                        $loops::m20_verify
                    )
                }
            }
        }
    };
}

bench_numbered!(bench_init_128, Write, false, simple_test_v2_128_loops);
bench_numbered!(bench_init_256, Write, false, simple_test_v2_256_loops);
bench_numbered!(bench_init_512, Write, false, simple_test_v2_512_loops);
bench_numbered!(bench_verify_128, Verify, true, simple_test_v2_128_loops);
bench_numbered!(bench_verify_256, Verify, true, simple_test_v2_256_loops);
bench_numbered!(bench_verify_512, Verify, true, simple_test_v2_512_loops);

/// A numbered Bench-Init at `width`.
pub(crate) fn bench_init_at(width: crate::simd::Width) -> crate::runner::TestFunctionMultiBlock {
    match width {
        crate::simd::Width::W512 => bench_init_512,
        crate::simd::Width::W256 => bench_init_256,
        crate::simd::Width::W128 => bench_init_128,
    }
}

/// A numbered Bench-Verify at `width`.
pub(crate) fn bench_verify_at(width: crate::simd::Width) -> crate::runner::TestFunctionMultiBlock {
    match width {
        crate::simd::Width::W512 => bench_verify_512,
        crate::simd::Width::W256 => bench_verify_256,
        crate::simd::Width::W128 => bench_verify_128,
    }
}

/// Bench-Init-TM5-* and Bench-Init-TMR-*: a numbered mode's write alone, every cycle, at the run's width (`crate::simd::test_width`:
/// `width=`'s, else the widest this CPU has). Each test sets its `pattern_mode`, then calls this.
#[doc = include_str!("test_fn_safety.md")]
pub unsafe fn bench_init_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    crate::dispatched!(bench_init_at(crate::simd::test_width()))(blocks, thread_id, error_mode, timing, config, progress)
}

/// Bench-Verify-TM5-* and Bench-Verify-TMR-*: a numbered mode's verify alone, at the run's width. It fills its extent first, untimed,
/// unless `skip_init` has it follow its Bench-Init-*, which wrote the same pattern.
#[doc = include_str!("test_fn_safety.md")]
pub unsafe fn bench_verify_multi(
    blocks: &[crate::runner::AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    crate::dispatched!(bench_verify_at(crate::simd::test_width()))(blocks, thread_id, error_mode, timing, config, progress)
}

#[cfg(test)]
mod width_dispatch_tests {
    use std::ptr::fn_addr_eq;

    use super::*;
    use crate::seal::{SealPattern, SealWidth};
    use crate::simd::{TestWidth, Width};
    type Multi = crate::runner::TestFunctionMultiBlock;

    /// TODO 99: the tests that pick their width at run time and aren't resolved by name dispatch to that width's function: the native and
    /// numbered Bench pairs at each width, Mem-Sequence at 256 for 128, which it lacks. The run's width reaches them through
    /// `crate::simd::test_width`.
    #[test]
    fn the_bench_pairs_and_mem_sequence_dispatch_to_the_widths_function() {
        assert!(fn_addr_eq(simple_native_at(Width::W128), simple_native_128 as SimpleNativeFn));
        assert!(fn_addr_eq(simple_native_at(Width::W256), simple_native_256 as SimpleNativeFn));
        assert!(fn_addr_eq(simple_native_at(Width::W512), simple_native_512 as SimpleNativeFn));
        assert!(fn_addr_eq(bench_init_at(Width::W128), bench_init_128 as Multi));
        assert!(fn_addr_eq(bench_init_at(Width::W256), bench_init_256 as Multi));
        assert!(fn_addr_eq(bench_init_at(Width::W512), bench_init_512 as Multi));
        assert!(fn_addr_eq(bench_verify_at(Width::W128), bench_verify_128 as Multi));
        assert!(fn_addr_eq(bench_verify_at(Width::W256), bench_verify_256 as Multi));
        assert!(fn_addr_eq(bench_verify_at(Width::W512), bench_verify_512 as Multi));
        assert!(fn_addr_eq(sequence_at(Width::W128), sequence_256 as Multi));
        assert!(fn_addr_eq(sequence_at(Width::W256), sequence_256 as Multi));
        assert!(fn_addr_eq(sequence_at(Width::W512), sequence_512 as Multi));
        // Each width its own function
        assert!(!fn_addr_eq(simple_native_at(Width::W128), simple_native_at(Width::W256)));
        assert!(!fn_addr_eq(bench_init_at(Width::W128), bench_init_at(Width::W256)));
        assert!(!fn_addr_eq(bench_verify_at(Width::W256), bench_verify_at(Width::W512)));
        assert!(!fn_addr_eq(sequence_at(Width::W256), sequence_at(Width::W512)));
    }

    /// TODO 99: a Bench-*-Seal-* test that names no width measures the run's `width=`, else the seal's auto; one that names a width keeps
    /// it.
    #[test]
    fn the_seal_bench_pairs_without_a_width_take_the_runs() {
        let width = |name_width| bench_seal_kernel(SealPattern::Tmr, name_width, "test").width;
        let auto = SealWidth::Auto.resolve().unwrap();
        assert_eq!(width(SealWidth::Auto), auto);
        assert_eq!(width(SealWidth::W128), SealWidth::W128);
        for w in [Width::W128, Width::W256, Width::W512].into_iter().filter(|w| w.check().is_ok()) {
            let _width = TestWidth::set(Some(w));
            assert_eq!(width(SealWidth::Auto), w.seal());
            assert_eq!(width(SealWidth::W128), SealWidth::W128);
            assert_eq!(width(SealWidth::W256), SealWidth::W256);
        }
    }

    /// TODO 99: every test function that picks its width as it runs calls the function of the run's width, as its own dispatch calls it
    /// (`crate::dispatched!`, recorded by `crate::simd::dispatches`), at each width the CPU has and under auto: each `-Auto` test's
    /// dispatcher the function its name resolves to, which the run runs in its place, Mem-Sequence its width's (256 for 128), the numbered
    /// and native Bench pairs theirs. And each test says so (`TestDefinition::simd_width`, what the results file records). The tests above
    /// check the mapping functions alone, which a dispatcher reading another width than the run's passed: `bench_init_multi` at
    /// `Width::widest()`, or `auto_dispatch!`'s 128-bit arm calling the AVX2 function.
    #[test]
    fn every_dispatcher_calls_the_function_of_the_runs_width() {
        use crate::runner::TestFunction;
        let span = super::heap_span::HeapSpan::new(256 * 1024, 0);
        let cache_info = get_cache_info();
        let address = |f: &TestFunction| match f {
            TestFunction::MultiBlock(f) => *f as *const (),
            TestFunction::Latency(f) => *f as *const (),
        };
        let forced = [Width::W128, Width::W256, Width::W512].into_iter().filter(|w| w.check().is_ok()).map(|w| (w, Some(w)));
        for (width, given) in forced.chain([(Width::widest(), None)]) {
            let _width = TestWidth::set(given);
            let definitions = crate::runner::create_test_definitions(cache_info);
            let mut checked = 0;
            for (name, function, mut config) in crate::runner::registered_tests(cache_info) {
                let what = format!("{name} at {width:?} (given {given:?})");
                let is = |f: Multi| matches!(function, TestFunction::MultiBlock(g) if fn_addr_eq(f, g));
                let (want, ran_at) = match crate::runner::resolve_auto_dispatch_test_at(name, width) {
                    Some((_, resolved)) => (address(&resolved), width),
                    None if is(sequence_auto_multi) => (sequence_at(width) as *const (), sequence_width(width)),
                    None if is(bench_init_multi) => (bench_init_at(width) as *const (), width),
                    None if is(bench_verify_multi) => (bench_verify_at(width) as *const (), width),
                    None if native_bench_tests().into_iter().any(|(_, _, init, verify)| is(init) || is(verify)) => {
                        (simple_native_at(width) as *const (), width)
                    }
                    None => continue,
                };
                (config.timing, config.thread_count, config.tsc_frequency_ghz) = (TestTiming::cycles_only(1), 1, 1.0);
                config.cache_line_bytes = cache_info.cache_line_size;
                if matches!(config.chunk_mode, ChunkMode::Absolute { .. }) {
                    config.chunk_mode = ChunkMode::Absolute { size_bytes: 64 * 1024 };
                }
                // SAFETY: the span is live, 64-byte aligned and the test's alone, and each width runs on a CPU that has it
                let ((), called) = crate::simd::dispatches(|| unsafe {
                    match function {
                        TestFunction::MultiBlock(f) => {
                            let _ = f(&span.blocks, 0, ErrorMode::Log, &config.timing, &config, None);
                        }
                        TestFunction::Latency(f) => {
                            let _ = f(&span.blocks, 0, ErrorMode::Log, &config.timing, &config, None);
                        }
                    }
                });
                assert!(called == [want], "{what}: its dispatch called {called:?}, not its width's function {want:?}");
                let definition = definitions
                    .iter()
                    .find(|d| d.original_name == Some(name) || (d.original_name.is_none() && d.actual_name == name))
                    .unwrap_or_else(|| panic!("{what}: no definition"));
                assert_eq!(definition.simd_width(), Some(ran_at), "{what}: the width recorded");
                checked += 1;
            }
            // 63 -Auto tests, Mem-Sequence, 8 numbered and 7 native Bench pairs
            assert!(checked >= 94, "only {checked} dispatchers at {width:?}");
            assert_eq!(sequence_width(Width::W128), Width::W256);
        }
    }

    /// TODO 99: the width a test records (`TestDefinition::simd_width`, the results file's) for the tests whose width the dispatch test
    /// above can't see: a Bench-*-Seal-* naming no width the width its kernel measures at, the run's given or else the seal's auto; and
    /// none for a test that runs at the width it is named for (a Bench-*-Seal-* at 128, 256 or 512 among them, and the 512-bit tests, which
    /// no longer step down) or has none.
    #[test]
    fn the_seal_pairs_record_their_width_and_the_rest_none() {
        let cache_info = get_cache_info();
        let forced = [Width::W128, Width::W256, Width::W512].into_iter().filter(|w| w.check().is_ok()).map(Some);
        let auto = Width::of_seal(SealWidth::Auto.resolve().unwrap()).unwrap();
        for given in forced.chain([None]) {
            let _width = TestWidth::set(given);
            let definitions = crate::runner::create_test_definitions(cache_info);
            let recorded =
                |name: &str| definitions.iter().find(|d| d.display_name == name).unwrap_or_else(|| panic!("no {name}")).simd_width();
            let seal = Width::of_seal(bench_seal_kernel(SealPattern::Tmr, SealWidth::Auto, "test").width);
            assert_eq!(seal, Some(given.unwrap_or(auto)));
            for name in ["Bench-Init-Seal-TMR", "Bench-Verify-Seal-TMR", "Bench-Init-Seal-TM5", "Bench-Verify-Seal-TM5"] {
                assert_eq!(recorded(name), seal, "{name} under {given:?}");
            }
            for name in [
                "Bench-Init-Seal-TMR-128", "Bench-Verify-Seal-TM5-256", "Bench-Init-Seal-TMR-512", "Bench-Verify-Seal-TM5-512",
                "Mem-StuckBit128", "Mem-StuckBit512", "Mem-SimpleV2-256", "Mem-SimpleV2-512", "Mem-MirrorV2-256", "Mem-MirrorV2-512",
                "Mem-SimpleNT-512", "Mem-Random", "Mem-MovingInv",
            ] {
                assert_eq!(recorded(name), None, "{name} under {given:?}");
            }
        }
    }

    /// TODO 99: each Bench-*-Seal-* test measures with its pattern at the width the results file records for it: one naming no width the
    /// run's given, else the seal's auto; one at 128, 256 or 512, which records none, that width (one the CPU lacks isn't run: a run leaves
    /// it out, `runner::leave_out_what_the_cpu_lacks`). Each is run, and the kernel its body took noted (`SEAL_MEASURED`): the
    /// record is worked out apart from the kernel (`picked_width` calls `bench_seal_width` itself), so the test above passed a pair built
    /// at another width than it records.
    #[test]
    fn the_seal_pairs_measure_at_the_width_they_record() {
        use crate::runner::TestFunction;
        let span = super::heap_span::HeapSpan::new(256 * 1024, 0);
        let cache_info = get_cache_info();
        let registered = crate::runner::registered_tests(cache_info);
        let forced = [Width::W128, Width::W256, Width::W512].into_iter().filter(|w| w.check().is_ok()).map(Some);
        for given in forced.chain([None]) {
            let _width = TestWidth::set(given);
            let definitions = crate::runner::create_test_definitions(cache_info);
            for (name, function) in bench_seal_tests() {
                let what = format!("{name} under {given:?}");
                let definition = definitions.iter().find(|d| d.display_name == name).unwrap_or_else(|| panic!("{what}: no definition"));
                if definition.width().is_some_and(|w| w.check().is_err()) {
                    continue;
                }
                let (_, _, config) = registered.iter().find(|(n, ..)| *n == name).unwrap_or_else(|| panic!("{what}: not registered"));
                let mut config = config.clone();
                (config.timing, config.thread_count, config.tsc_frequency_ghz) = (TestTiming::cycles_only(1), 1, 1.0);
                (config.cache_line_bytes, config.chunk_mode) = (cache_info.cache_line_size, ChunkMode::Absolute { size_bytes: 64 * 1024 });
                let TestFunction::MultiBlock(f) = function else { panic!("{what}: not a block test") };
                SEAL_MEASURED.set(None);
                // SAFETY: the span is live, 64-byte aligned and the test's alone, and its width is one the CPU has (above)
                let _ = unsafe { f(&span.blocks, 0, ErrorMode::Log, &config.timing, &config, None) };
                let measured = SEAL_MEASURED.take().unwrap_or_else(|| panic!("{what}: measured with no kernel"));

                let recorded = definition.simd_width();
                let named = ["128", "256", "512"]
                    .into_iter()
                    .find(|bits| name.ends_with(&format!("-{bits}")))
                    .map(|bits| SealWidth::parse(bits).unwrap());
                let width = match (recorded, named) {
                    (Some(recorded), _) => recorded.seal(),
                    (None, Some(named)) => named,
                    (None, None) => panic!("{what}: names no width and records none"),
                };
                let pattern = if name.contains("-TM5") { SealPattern::Tm5 } else { SealPattern::Tmr };
                assert_eq!((measured.pattern, measured.width), (pattern, width), "{what}: measured with, not its record's");
            }
        }
    }
}

/// Memory for a unit test that runs a test function itself (TODO 99): a heap buffer of whole lines, 64-byte aligned, as the one block of
/// thread 0's span, as runner.rs's tests run them (over guarded regions of several blocks there).
#[cfg(test)]
mod heap_span {
    use std::simd::u64x8;

    use crate::memory::backend::{AllocError, Backend, BackendAllocation};

    /// The block's backend: the buffer is the test's, so nothing to allocate or free.
    #[derive(Debug)]
    struct Owned;
    impl Backend for Owned {
        fn allocate(&self, _: &crate::memory::allocator::AllocationConfig) -> Result<BackendAllocation, AllocError> {
            unreachable!("the block is built directly")
        }
        fn free(&self, _: BackendAllocation) -> Result<(), String> {
            Ok(())
        }
        fn name(&self) -> &'static str {
            "heap"
        }
    }

    pub(super) struct HeapSpan {
        /// The buffer, which the block and `ptr` point into: never touched again but to drop it
        _lines: Vec<u64x8>,
        ptr: *mut u64,
        pub(super) blocks: Vec<crate::runner::AllocationBlock>,
    }

    impl HeapSpan {
        /// `bytes` of whole lines, every word `fill`.
        pub(super) fn new(bytes: usize, fill: u64) -> Self {
            assert!(bytes.is_multiple_of(64), "whole lines");
            let mut lines = vec![u64x8::splat(fill); bytes / 64];
            let ptr = lines.as_mut_ptr().cast::<u64>();
            let block = crate::runner::AllocationBlock {
                buffer: crate::memory::MemoryBuffer::new(BackendAllocation { ptr: ptr.cast(), size: bytes }, std::sync::Arc::new(Owned)),
            };
            HeapSpan { _lines: lines, ptr, blocks: vec![block] }
        }

        /// The span's first word.
        pub(super) fn ptr(&self) -> *mut u64 {
            self.ptr
        }
    }
}

#[cfg(test)]
mod refresh_wait_tests {
    use super::*;

    /// Mem-Refresh waits between a pass's write and its check for its `wait_ms`, else 500 ms (`REFRESH_WAIT_MS`): one cycle takes at least
    /// that, and checks clean after it.
    #[test]
    fn mem_refresh_waits_its_wait_ms() {
        let span = super::heap_span::HeapSpan::new(64 * 1024, 0);
        let cache_info = get_cache_info();
        let registered = crate::runner::registered_tests(cache_info);
        let (_, _, base) = registered.iter().find(|(n, ..)| *n == "Mem-Refresh256").expect("Mem-Refresh256 is registered");
        for wait_ms in [None, Some(0), Some(250)] {
            let mut config = base.clone();
            (config.timing, config.thread_count, config.cache_line_bytes) = (TestTiming::cycles_only(1), 1, cache_info.cache_line_size);
            config.chunk_mode = ChunkMode::Whole;
            config.parameter_context = wait_ms.map(|ms| crate::config::TestParameterContext { wait_ms: Some(ms), ..Default::default() });
            let start = std::time::Instant::now();
            // SAFETY: the span is live, 64-byte aligned and the test's alone; the startup gate gives AVX2
            let stats = unsafe { refresh_stable_256_multi(&span.blocks, 0, ErrorMode::Log, &config.timing, &config, None) };
            let took = start.elapsed();
            let wait = std::time::Duration::from_millis(wait_ms.unwrap_or(REFRESH_WAIT_MS));
            assert!(took >= wait, "wait_ms {wait_ms:?}: took {took:?}");
            assert_eq!((stats.cycles_completed, stats.error_count), (1, 0), "wait_ms {wait_ms:?}");
        }

        // TODO 112: one wait a pass, whatever its chunks: 16 chunks of 4 KiB wait 200 ms once, not 16 times (3.2 s)
        let mut config = base.clone();
        (config.timing, config.thread_count, config.cache_line_bytes) = (TestTiming::cycles_only(1), 1, cache_info.cache_line_size);
        config.chunk_mode = ChunkMode::Absolute { size_bytes: 4 * 1024 };
        config.parameter_context = Some(crate::config::TestParameterContext { wait_ms: Some(200), ..Default::default() });
        let start = std::time::Instant::now();
        // SAFETY: as above
        let stats = unsafe { refresh_stable_256_multi(&span.blocks, 0, ErrorMode::Log, &config.timing, &config, None) };
        let took = start.elapsed();
        assert!((200..1000).contains(&took.as_millis()), "16 chunks took {took:?}");
        assert_eq!((stats.cycles_completed, stats.error_count), (1, 0));
    }
}

#[cfg(test)]
mod bench_move_tests {
    use super::BlockMoveChunk;

    /// Mem-BlockMove's copy loops before TODO 99, as they were: the image the new copies must leave.
    unsafe fn old_copy(src_base: *const u64, dst_base: *mut u64, processed: usize, chunk_end: usize, copy_dirs: u32) {
        match copy_dirs {
            1 => {
                for i in processed..chunk_end {
                    *dst_base.add(i) = *src_base.add(i);
                }
            }
            2 => {
                let mid = processed + (chunk_end - processed) / 2;
                for i in processed..mid {
                    *dst_base.add(i) = *src_base.add(i);
                }
                for i in 0..(chunk_end - mid) {
                    let idx = chunk_end - 1 - i;
                    *dst_base.add(idx) = *src_base.add(idx);
                }
            }
            4 => {
                let block_size = (chunk_end - processed) / 4;
                for stream in 0..4 {
                    let start_idx = processed + stream * block_size;
                    let end_idx = (processed + (stream + 1) * block_size).min(chunk_end);
                    if start_idx < end_idx {
                        match stream & 3 {
                            0 | 3 => {
                                for i in start_idx..end_idx {
                                    *dst_base.add(i) = *src_base.add(i);
                                }
                            }
                            1 => {
                                for i in 0..(end_idx - start_idx) {
                                    let idx = end_idx - 1 - i;
                                    *dst_base.add(idx) = *src_base.add(idx);
                                }
                            }
                            _ => {
                                for i in (start_idx..end_idx).step_by(2) {
                                    *dst_base.add(i) = *src_base.add(i);
                                }
                                for i in ((start_idx + 1)..end_idx).step_by(2) {
                                    *dst_base.add(i) = *src_base.add(i);
                                }
                            }
                        }
                    }
                }
            }
            _ => {
                let dirs = copy_dirs as usize;
                for dir in 0..dirs {
                    for i in (processed + dir..chunk_end).step_by(dirs) {
                        *dst_base.add(i) = *src_base.add(i);
                    }
                }
            }
        }
    }

    /// TODO 99: Mem-BlockMove's half-chunk kernels. The fill writes each source word the pattern plus its index and nothing else; each
    /// direction pattern's copy leaves the image the old loops left (the 4-way's quarters too, which miss the last words of a half-chunk
    /// that isn't a multiple of 4); a whole copy reads clean, and a bad word is seen in each lane of each accumulator and in the tail.
    #[test]
    fn block_move_copies_as_before_and_sees_every_bad_word() {
        let pattern_base = 0xDEADBEEFCAFEBABEu64;
        // Whole steps; a start off the step with a tail and quarters of 85 words and 3 over; a short one
        for (start, len) in [(256usize, 512usize), (300, 16 * 21 + 7), (40, 16 * 3 + 2)] {
            for dirs in [1u32, 2, 4, 3, 5, 8] {
                let half = start + len + 64;
                let mut mem = vec![!0u64; 2 * half];
                let base = mem.as_mut_ptr();
                let chunk = BlockMoveChunk { src: base, dst: base.wrapping_add(half), start, end: start + len, pattern_base };
                unsafe { chunk.fill() };
                for (i, &word) in mem.iter().enumerate() {
                    let want = if (start..start + len).contains(&i) { pattern_base.wrapping_add(i as u64) } else { !0 };
                    assert_eq!(word, want, "fill: word {i}");
                }
                let mut old = mem.clone();
                let old_base = old.as_mut_ptr();
                unsafe {
                    old_copy(old_base, old_base.add(half), start, start + len, dirs);
                    chunk.copy(dirs, super::Direct);
                }
                assert_eq!(mem, old, "{dirs} directions, words {start} + {len}: the copy's image");
                let whole = (start..start + len).all(|i| mem[half + i] == pattern_base.wrapping_add(i as u64));
                assert_eq!(unsafe { chunk.verify() } == 0, whole, "{dirs} directions, words {start} + {len}: the verify");
                assert!(whole || dirs == 4, "{dirs} directions copy every word");
            }
            // The check, on a whole copy: each word of the first step (every lane of the four accumulators), each of the tail, and a spread
            let half = start + len + 64;
            let mut mem = vec![!0u64; 2 * half];
            let base = mem.as_mut_ptr();
            let chunk = BlockMoveChunk { src: base, dst: base.wrapping_add(half), start, end: start + len, pattern_base };
            unsafe {
                chunk.fill();
                chunk.copy(1, super::Direct);
            }
            assert_eq!(unsafe { chunk.verify() }, 0, "words {start} + {len}: clean");
            let end = start + len;
            let words = (start..start + 16).chain(end - len % 16..end).chain((start..end).step_by(37));
            for word in words {
                mem[half + word] ^= 1 << 40;
                assert_ne!(unsafe { chunk.verify() }, 0, "words {start} + {len}: missed word {word}");
                mem[half + word] ^= 1 << 40;
            }
        }
    }

    /// Mem-BlockMove's accesses copying words `[start, end)` for `dirs` directions, in order, from each pattern's definition: each word
    /// read from the source, where it holds `value`, and written to the same offset of the destination, `half` words on. A whole step is 16
    /// words, its four vectors read, then the four written. Up takes the steps from the bottom, their vectors from the bottom, then the
    /// words past them, up; down the steps from the top, their vectors from the top, then the words below them, down; a strided pass goes a
    /// word at a time, up. 1 direction is up; 2 the first half up and the second down; 4 the quarters up, down, even words then odd, up
    /// (the last `len % 4` words left); any other count that many strided passes, pass `k` from word `start + k`.
    fn copy_visits(start: usize, end: usize, half: usize, dirs: u32, value: &dyn Fn(usize) -> u64) -> Vec<super::access::Visit> {
        use super::access::Visit;
        let read = |v: &mut Vec<Visit>, at: usize, n: usize| v.push(Visit::Read(at, (at..at + n).map(value).collect()));
        let write = |v: &mut Vec<Visit>, at: usize, n: usize| v.push(Visit::Write(half + at, (at..at + n).map(value).collect()));
        let step = |v: &mut Vec<Visit>, at: usize, vectors: [usize; 4]| {
            vectors.iter().for_each(|k| read(v, at + 4 * k, 4));
            vectors.iter().for_each(|k| write(v, at + 4 * k, 4));
        };
        let word = |v: &mut Vec<Visit>, at: usize| {
            read(v, at, 1);
            write(v, at, 1);
        };
        let up = |v: &mut Vec<Visit>, from: usize, to: usize| {
            let past = from + (to - from) / 16 * 16;
            (from..past).step_by(16).for_each(|at| step(v, at, [0, 1, 2, 3]));
            (past..to).for_each(|at| word(v, at));
        };
        let down = |v: &mut Vec<Visit>, from: usize, to: usize| {
            let below = to - (to - from) / 16 * 16;
            (below..to).step_by(16).rev().for_each(|at| step(v, at, [3, 2, 1, 0]));
            (from..below).rev().for_each(|at| word(v, at));
        };
        let strided = |v: &mut Vec<Visit>, from: usize, to: usize, stride: usize| {
            for first in from..(from + stride).min(to) {
                (first..to).step_by(stride).for_each(|at| word(v, at));
            }
        };
        let mut visits = Vec::new();
        let v = &mut visits;
        match dirs {
            1 => up(v, start, end),
            2 => {
                let mid = start + (end - start) / 2;
                up(v, start, mid);
                down(v, mid, end);
            }
            4 => {
                let quarter = |q: usize| start + q * ((end - start) / 4);
                up(v, quarter(0), quarter(1));
                down(v, quarter(1), quarter(2));
                strided(v, quarter(2), quarter(3), 2);
                up(v, quarter(3), quarter(4));
            }
            dirs => strided(v, start, end, dirs as usize),
        }
        visits
    }

    /// TODO 99: Mem-BlockMove's copies go in their pattern's order, `copy_visits`': which source word goes to which destination word, in
    /// what sequence, each read before it is written. The image test above can't see it: copying the second half up, or the even-then-odd
    /// quarter straight, leaves the same image.
    #[test]
    fn block_move_copies_in_their_patterns_order() {
        use super::access::{Recorded, assert_visits};
        let pattern_base = 0xDEADBEEFCAFEBABEu64;
        let value = |i: usize| pattern_base.wrapping_add(i as u64);
        // Whole steps; a start off the step with tails and quarters of 85 words and 3 over; a short one
        for (start, len) in [(256usize, 512usize), (300, 16 * 21 + 7), (40, 16 * 3 + 2)] {
            for dirs in [1u32, 2, 4, 3, 5, 8] {
                let half = start + len + 64;
                let mut mem = vec![!0u64; 2 * half];
                let base = mem.as_mut_ptr();
                let chunk = BlockMoveChunk { src: base, dst: base.wrapping_add(half), start, end: start + len, pattern_base };
                let visits = std::cell::RefCell::new(Vec::new());
                unsafe {
                    chunk.fill();
                    chunk.copy(dirs, Recorded { base: base.cast_const(), visits: &visits });
                }
                let want = copy_visits(start, start + len, half, dirs, &value);
                assert_visits(&visits.into_inner(), &want, &format!("{dirs} directions, words {start} + {len}"));
            }
        }
    }

    /// TODO 99: Mem-BlockMove's test function copies in the pattern its `copy_directions` asks for. Run on a span of its own, its copies,
    /// recorded as its own dispatch makes them, are `copy_visits`' for that count, half-chunk by half-chunk, each word the value its fill
    /// wrote. The test above runs `BlockMoveChunk::copy` itself, so it passes whatever count the test function gives it (a review's change
    /// gave it 1 and every test passed), and the image can't tell: each count copies every word. A 192 KiB extent in chunks of 128 KiB:
    /// half-chunks of 64 KiB over the 96 KiB source half, at 0 and 32 KiB, overlapping.
    #[test]
    fn block_move_copies_as_its_directions_ask() {
        use super::access::{assert_visits, record_direct};
        use crate::tests::{ChunkMode, ExtentMode, TestMemoryConfig, TestTiming};
        const KIB: usize = 1024;
        let span = super::heap_span::HeapSpan::new(192 * KIB, !0);
        let (half, piece) = (96 * KIB / 8, 64 * KIB / 8);
        // Thread 0's source words: the test's constant plus each word's id
        let pattern_base = 0xDEADBEEFCAFEBABEu64.wrapping_add(crate::pattern::word_base(0));
        let value = |i: usize| pattern_base.wrapping_add(i as u64);
        for dirs in [1u32, 2, 4, 3, 8] {
            let context = crate::config::TestParameterContext { copy_directions: Some(dirs), ..Default::default() };
            let config = TestMemoryConfig::new(ExtentMode::FullAllocation, ChunkMode::Absolute { size_bytes: 128 * KIB })
                .with_timing(TestTiming::cycles_only(1))
                .with_parameter_context(context);
            // SAFETY: the span is live, 64-byte aligned and the test's alone
            let (stats, visits) = record_direct(span.ptr(), &[], || unsafe {
                super::block_move_multi(&span.blocks, 0, crate::ErrorMode::Log, &config.timing, &config, None)
            });
            let what = format!("{dirs} directions");
            assert_eq!(stats.error_count, 0, "{what}: a clean copy");
            let want: Vec<_> =
                [0, 32 * KIB / 8].into_iter().flat_map(|start| copy_visits(start, start + piece, half, dirs, &value)).collect();
            assert_visits(&visits, &want, &what);
        }
    }
}

// ============================================================================
// Test Registry - Maps config test names to actual function implementations
// ============================================================================

/// The per-chunk loop a test that runs through `run_phased_test` actually runs, as (`write_read_cycles`, `test_reps`, `verify_reps`): the
/// config's where the test reads them, its own where it fixes them. `None` for Tier 2, bandwidth and latency tests, which ignore all three
/// (`doc/test_harness_tiers.md`). A new Tier 1 test family adds itself here.
pub fn effective_reps(actual_name: &str, config: &TestMemoryConfig) -> Option<(u32, u32, u32)> {
    let wrc = config.write_read_cycles;
    let native_bench = |name: &str| native_bench_tests().iter().any(|(i, v, _, _)| *i == name || *v == name);
    match actual_name {
        n if n.starts_with("Mem-SimpleV2") || n.starts_with("Mem-MirrorV2") => Some((wrc, config.test_reps, config.verify_reps)),
        n if n.starts_with("Mem-SimpleNT") => Some((wrc, 1, 1)),
        "Seal-Check" => Some((wrc, 0, 1)),
        n if native_bench(n) => Some((1, u32::from(n.starts_with("Bench-Init-")), u32::from(n.starts_with("Bench-Verify-")))),
        n if n.starts_with("Bench-Init-") => Some((wrc, 1, 0)),
        n if n.starts_with("Bench-Verify-") => Some((wrc, 0, 1)),
        _ => None,
    }
}

/// Map test name (from config or CLI) to its function implementation.
/// This is the single source of truth for test name → function mapping.
pub fn get_test_function_by_name(name: &str) -> Option<crate::runner::TestFunction> {
    use crate::runner::TestFunction;

    match name {
        // Stuck Bit Tests
        "Mem-StuckBit128" => Some(TestFunction::MultiBlock(stuck_bit_test_128_multi)),
        "Mem-StuckBit256" => Some(TestFunction::MultiBlock(stuck_bit_test_256_multi)),
        "Mem-StuckBit512" => Some(TestFunction::MultiBlock(stuck_bit_test_512_multi)),
        "Mem-StuckBitAuto" => Some(TestFunction::MultiBlock(stuck_bit_test_auto_multi)),
        // CLFLUSHOPT-verify variants (#59). These map to the SAME functions — flushing is driven by `TestMemoryConfig.flush_before_verify`,
        // not by the function. The hardcoded registrations set it via `.with_flush_before_verify(true)`; JSON configs set the per-test
        // `flush_before_verify` field (so any test can opt in, not just these names).
        "Mem-StuckBit-FlushAuto" => Some(TestFunction::MultiBlock(stuck_bit_test_auto_multi)),
        "Mem-StuckBit-Flush128" => Some(TestFunction::MultiBlock(stuck_bit_test_128_multi)),
        "Mem-StuckBit-Flush256" => Some(TestFunction::MultiBlock(stuck_bit_test_256_multi)),
        "Mem-StuckBit-Flush512" => Some(TestFunction::MultiBlock(stuck_bit_test_512_multi)),

        // Mirror Move Tests (v1)

        // Mirror Move Tests (v2 — u64 lanes)
        "Mem-MirrorV2-128" => Some(TestFunction::MultiBlock(mirror_move_v2_128_multi)),
        "Mem-MirrorV2-256" => Some(TestFunction::MultiBlock(mirror_move_v2_256_multi)),
        "Mem-MirrorV2-512" => Some(TestFunction::MultiBlock(mirror_move_v2_512_multi)),
        "Mem-MirrorV2-Auto" => Some(TestFunction::MultiBlock(mirror_move_v2_auto_multi)),

        // SimpleTest NT (non-temporal stores — manual 4x unroll, std::arch intrinsics)
        "Mem-SimpleNT-128" => Some(TestFunction::MultiBlock(simple_test_nt_128_multi)),
        "Mem-SimpleNT-256" => Some(TestFunction::MultiBlock(simple_test_nt_256_multi)),
        "Mem-SimpleNT-512" => Some(TestFunction::MultiBlock(simple_test_nt_512_multi)),
        "Mem-SimpleNT-Auto" => Some(TestFunction::MultiBlock(simple_test_nt_auto_multi)),

        // Simple Test (v2 — correct LCG + strided access)
        "Mem-SimpleV2-128" => Some(TestFunction::MultiBlock(simple_test_v2_128_multi)),
        "Mem-SimpleV2-256" => Some(TestFunction::MultiBlock(simple_test_v2_256_multi)),
        "Mem-SimpleV2-512" => Some(TestFunction::MultiBlock(simple_test_v2_512_multi)),
        "Mem-SimpleV2-Auto" => Some(TestFunction::MultiBlock(simple_test_v2_auto_multi)),

        // Refresh Tests
        // Flush variant (#59): auto-dispatch fn; flushing is driven by
        // `flush_before_verify`, which the hardcoded registration sets.
        "Mem-Refresh-Flush128" => Some(TestFunction::MultiBlock(refresh_stable_128_multi)),
        "Mem-Refresh-Flush256" => Some(TestFunction::MultiBlock(refresh_stable_256_multi)),
        "Mem-Refresh-Flush512" => Some(TestFunction::MultiBlock(refresh_stable_512_multi)),
        "Mem-Refresh-FlushAuto" => Some(TestFunction::MultiBlock(refresh_stable_auto_multi)),
        "Mem-Refresh128" => Some(TestFunction::MultiBlock(refresh_stable_128_multi)),
        "Mem-Refresh256" => Some(TestFunction::MultiBlock(refresh_stable_256_multi)),
        "Mem-Refresh512" => Some(TestFunction::MultiBlock(refresh_stable_512_multi)),
        "Mem-RefreshAuto" => Some(TestFunction::MultiBlock(refresh_stable_auto_multi)),

        // Performance & Stress Tests
        "Mem-CacheBust" => Some(TestFunction::MultiBlock(cache_busting_multi)),
        "Mem-Random" => Some(TestFunction::MultiBlock(random_torture_multi)),
        "Mem-Stride" => Some(TestFunction::MultiBlock(stride_access_multi)),
        "Mem-BlockMove" => Some(TestFunction::MultiBlock(block_move_multi)),
        "Mem-MovingInv" => Some(TestFunction::MultiBlock(moving_inversions_multi)),
        "Mem-ModuloX" => Some(TestFunction::MultiBlock(modulo_x_multi)),
        "Mem-Sequence" => Some(TestFunction::MultiBlock(sequence_auto_multi)),
        "Mem-TileTransform" => Some(TestFunction::MultiBlock(crate::xform::tile_transform_multi)),
        "Mem-PageExchange" => Some(TestFunction::MultiBlock(crate::exchange::page_exchange_multi)),
        "Mem-PageExchange-Invert" => Some(TestFunction::MultiBlock(crate::exchange::page_exchange_invert_multi)),
        "Mem-PageExchange-Rewrite" => Some(TestFunction::MultiBlock(crate::exchange::page_exchange_rewrite_multi)),
        "Mem-CoherenceStorm" => Some(TestFunction::MultiBlock(crate::storm::coherence_storm_multi)),

        // Sequential Bandwidth Tests (Spd-*-Auto → auto-dispatched)
        // Cached (L1/L2/L3) variants
        "Spd-L1-Read-Auto" | "Spd-L2-Read-Auto" | "Spd-L3-Read-Auto" => {
            Some(TestFunction::MultiBlock(crate::bandwidth_tests::spd_read_auto_multi))
        }
        "Spd-L1-Write-Auto" | "Spd-L2-Write-Auto" | "Spd-L3-Write-Auto" => {
            Some(TestFunction::MultiBlock(crate::bandwidth_tests::spd_write_auto_multi))
        }
        "Spd-L1-Copy-Auto" | "Spd-L2-Copy-Auto" | "Spd-L3-Copy-Auto" => {
            Some(TestFunction::MultiBlock(crate::bandwidth_tests::spd_copy_auto_multi))
        }
        // DRAM variants (NT writes)
        "Spd-DRAMSmall-Read-Auto" | "Spd-DRAMFull-Read-Auto" => Some(TestFunction::MultiBlock(crate::bandwidth_tests::spd_read_auto_multi)),
        "Spd-DRAMSmall-Write-Auto" | "Spd-DRAMFull-Write-Auto" => {
            Some(TestFunction::MultiBlock(crate::bandwidth_tests::spd_write_nt_auto_multi))
        }
        "Spd-DRAMSmall-Copy-Auto" | "Spd-DRAMFull-Copy-Auto" => {
            Some(TestFunction::MultiBlock(crate::bandwidth_tests::spd_copy_nt_auto_multi))
        }

        s if s.starts_with("Spd-Indexed-") => crate::bandwidth_tests::indexed::TESTS
            .iter()
            .find(|(registered, _)| *registered == s)
            .map(|(_, kernel)| TestFunction::MultiBlock(*kernel)),
        // The same at one width (TODO 94), as the -Auto names resolve: Spd-{tier}-{op}-{128,256,512}
        s if s.starts_with("Spd-") && (s.ends_with("-128") || s.ends_with("-256") || s.ends_with("-512")) => {
            use crate::bandwidth_tests::*;
            let dram = s.starts_with("Spd-DRAM");
            let width = &s[s.len() - 3..];
            // These have no runtime feature check of their own: a width the CPU lacks isn't a test
            if (width == "512" && !is_x86_feature_detected!("avx512f")) || (width == "256" && !is_x86_feature_detected!("avx2")) {
                return None;
            }
            let op = s.trim_end_matches(&s[s.len() - 4..]).rsplit('-').next()?;
            let f: crate::runner::TestFunctionMultiBlock = match (op, dram, width) {
                ("Read", _, "128") => spd_read_128_multi,
                ("Read", _, "256") => spd_read_256_multi,
                ("Read", _, _) => spd_read_512_multi,
                ("Write", false, "128") => spd_write_128_multi,
                ("Write", false, "256") => spd_write_256_multi,
                ("Write", false, _) => spd_write_512_multi,
                ("Write", true, "128") => spd_write_nt_128_multi,
                ("Write", true, "256") => spd_write_nt_256_multi,
                ("Write", true, _) => spd_write_nt_512_multi,
                ("Copy", false, "128") => spd_copy_128_multi,
                ("Copy", false, "256") => spd_copy_256_multi,
                ("Copy", false, _) => spd_copy_512_multi,
                ("Copy", true, "128") => spd_copy_nt_128_multi,
                ("Copy", true, "256") => spd_copy_nt_256_multi,
                ("Copy", true, _) => spd_copy_nt_512_multi,
                _ => return None,
            };
            Some(TestFunction::MultiBlock(f))
        }

        // Bench-Init: Pattern generation throughput benchmarks
        "Bench-Init-TM5-0" | "Bench-Init-TM5-1" | "Bench-Init-TM5-2" | "Bench-Init-TMR-10" | "Bench-Init-TMR-11" | "Bench-Init-TMR-13"
        | "Bench-Init-TMR-20" | "Bench-Init-TMR-30" => Some(TestFunction::MultiBlock(bench_init_multi)),

        // Bench-Verify: Pattern verification throughput benchmarks
        // Can run independently (writes patterns first) or dependently (skip_init in config)
        "Bench-Verify-TM5-0"
        | "Bench-Verify-TM5-1"
        | "Bench-Verify-TM5-2"
        | "Bench-Verify-TMR-10"
        | "Bench-Verify-TMR-11"
        | "Bench-Verify-TMR-13"
        | "Bench-Verify-TMR-20"
        | "Bench-Verify-TMR-30" => Some(TestFunction::MultiBlock(bench_verify_multi)),

        // The native families' write and verify alone (pattern spec v2)
        s if native_bench_tests().iter().any(|(init, verify, _, _)| s == *init || s == *verify) => {
            native_bench_tests().into_iter().find_map(|(init, verify, fi, fv)| {
                if s == init {
                    Some(TestFunction::MultiBlock(fi))
                } else if s == verify {
                    Some(TestFunction::MultiBlock(fv))
                } else {
                    None
                }
            })
        }

        // TM5's test 0 as a step: the seal check (TODO 74)
        "Seal-Check" => Some(TestFunction::MultiBlock(seal_check_multi)),

        // The seal's fill and check, per pattern and width (TODO 74)
        s if s.starts_with("Bench-Init-Seal-") || s.starts_with("Bench-Verify-Seal-") => {
            bench_seal_tests().into_iter().find(|(n, _)| *n == s).map(|(_, f)| f)
        }

        _ => None,
    }
}

#[cfg(test)]
mod random_replay_tests {
    use super::{
        CACHE_BUST_WORDS, CacheBustChunk, Mode2, Mode20, Rescan, STRIDED_AHEAD, StrideWalk, accumulate_stride_4, prefetch_line,
        random_replay, rescan_words, strided_ahead, strided_lookahead, strided_period, strided_wrap, verify_words,
    };
    use crate::pattern_gen::{LINE_WORDS, PAGE_WORDS};

    /// TODO 93: TM5's strided walk touches each line once, in TM5's order: the period's last line first, each pass a period at a time.
    /// Parameter 8 on 2 channels is 15 lines of stride. Each step prefetches the line the walk reaches `STRIDED_AHEAD` steps on, or as many
    /// as the shortest pass has lines.
    #[test]
    fn the_strided_walk_is_tm5s() {
        let mem = [0u64; 1];
        let walk = |start: usize, end: usize, stride: usize| {
            let mut lines = Vec::new();
            for_each_strided_line!(mem.as_ptr(), start, end, strided_period(stride), |offset| {
                lines.push(offset);
            });
            lines
        };
        // The prefetch targets, by the walk's own loops
        let targets = |start: usize, end: usize, stride: usize| {
            let period = strided_period(stride);
            let ahead = strided_lookahead(start, end, period);
            let mut targets = Vec::new();
            let mut first = start + period;
            while first > start {
                first -= LINE_WORDS;
                let wrap = strided_wrap(first, end, period);
                let mut offset = first;
                while offset < end {
                    targets.push(strided_ahead(offset, ahead, end, wrap));
                    offset += period;
                }
            }
            (targets, ahead / period)
        };
        assert_eq!(walk(0, 6 * LINE_WORDS, 2 * LINE_WORDS), [16, 40, 8, 32, 0, 24]);
        for (start, end, stride) in
            [(0, 4096, 15 * 8), (512, 4096 + 512, 15 * 8), (0, 4096 + 40, 15 * 8), (0, 4096, 63 * 8), (0, 512, 4095 * 8), (64, 128, 0)]
        {
            let lines = walk(start, end, stride);
            let period = strided_period(stride);
            let mut sorted = lines.clone();
            sorted.sort();
            assert_eq!(sorted, (start..end).step_by(LINE_WORDS).collect::<Vec<_>>(), "{start}..{end} by {stride}: each line once");
            // The last line of the first period, or of the chunk when the period is longer
            assert_eq!(lines[0], (start + period - LINE_WORDS).min(end - LINE_WORDS), "{start}..{end} by {stride}: the first line");
            let (targets, steps) = targets(start, end, stride);
            assert_eq!(steps, STRIDED_AHEAD.min((end - start) / period), "{start}..{end} by {stride}: the lookahead");
            for i in 0..lines.len().saturating_sub(steps) {
                assert_eq!(targets[i], lines[i + steps], "{start}..{end} by {stride}: step {i} prefetches {steps} on");
            }
        }
    }

    /// A failed check's record keeps the bits the check saw that the rescan didn't see again (Astra's review: a partly vanished failure
    /// lost its bit-47 evidence).
    #[test]
    fn the_alarm_record_keeps_what_the_rescan_lost() {
        let partly = super::alarm_record(1, 0x0000_8000_0000_0001, 0x1);
        assert!(
            partly.contains("1 bad words on rescan")
                && partly.contains("0x0000800000000001")
                && partly.contains("didn't see bits 0x0000800000000000 again"),
            "{partly}"
        );
        let all = super::alarm_record(2, 0x3, 0x3);
        assert!(!all.contains("didn't see"), "{all}");
        let none = super::alarm_record(0, 0x80, 0);
        assert!(none.contains("not reproduced") && none.contains("0x0000000000000080"), "{none}");
    }

    /// TODO 99: Mem-Stride's write and verify at each of its strides as a constant, and at one that isn't (the runtime fallback): a clean
    /// pass reads clean, and a bad word is seen in each of the four accumulators' lanes and in the tail.
    #[test]
    fn stride_walks_see_a_bad_word_in_every_lane_at_every_stride() {
        let (subdivisions, elements_per_subdiv) = (4usize, 4 * 4096 + 5);
        let mut mem = vec![0u64; subdivisions * elements_per_subdiv];
        for stride in [1, 16, 64, 256, 1024, 4096, 7] {
            let walk = StrideWalk {
                base: mem.as_mut_ptr(),
                chunk_start: 0,
                subdivisions,
                elements_per_subdiv,
                stride,
                pattern: 0x5A5A_0000_0000_1234,
            };
            unsafe { walk.write() };
            assert_eq!(unsafe { walk.verify() }, 0, "stride {stride}: clean");
            // The last subdivision's walk: its first four words (one per accumulator) and its last
            let start = 3 * elements_per_subdiv;
            let visits: Vec<usize> = (start..start + elements_per_subdiv).step_by(stride).collect();
            for &word in visits.iter().take(4).chain(visits.last()) {
                mem[word] ^= 1 << 40;
                assert_ne!(unsafe { walk.verify() }, 0, "stride {stride}: missed word {word}");
                mem[word] ^= 1 << 40;
            }
        }
    }

    /// TODO 99 round 3: Mem-Stride's walked pointers write each subdivision's words from its start, every stride, the pattern plus the
    /// index, and nothing else; read clean; and see a bad word in each lane of each accumulator (the first 16 words a subdivision visits)
    /// and in the tails (its last 20), in every subdivision, with a tail and without, at each stride and the fallback's. And with each
    /// subdivision a word short of the verify's next whole step (round 3's review): 15 mod 16 words at stride 1, whose steps are 16 words;
    /// elsewhere 3 mod 4 visits, the subdivision a whole number of strides long, so a fourth would be the word after it. A main loop's
    /// bound a step long reads that word: in the chunk, the next subdivision's first, which holds what the walk expects, so it shows only
    /// past the last subdivision, at the chunk's end.
    #[test]
    fn stride_walks_write_their_words_and_see_every_lane_and_tail() {
        const UNTOUCHED: u64 = 0xDEAD_0000_0000_0000;
        let pattern = 0x5A5A_0000_0000_1234u64;
        let short_of_a_step = |stride: usize| if stride == 1 { 4 * 4096 + 15 } else { 4 * 4096 / stride * stride + 3 * stride };
        let shapes = [1usize, 16, 64, 256, 1024, 4096, 7]
            .into_iter()
            .flat_map(|stride| [(64usize, 4 * 4096 + 5, stride), (0, 4 * 4096, stride), (0, short_of_a_step(stride), stride)]);
        for (chunk_start, elements_per_subdiv, stride) in shapes {
            let subdivisions = 4;
            let mut mem = vec![UNTOUCHED; chunk_start + subdivisions * elements_per_subdiv + 64];
            let walk = StrideWalk { base: mem.as_mut_ptr(), chunk_start, subdivisions, elements_per_subdiv, stride, pattern };
            unsafe { walk.write() };
            let visits: Vec<Vec<usize>> = (0..subdivisions)
                .map(|s| {
                    let start = chunk_start + s * elements_per_subdiv;
                    (start..start + elements_per_subdiv).step_by(stride).collect()
                })
                .collect();
            let mut want = vec![UNTOUCHED; mem.len()];
            for &i in visits.iter().flatten() {
                want[i] = pattern.wrapping_add(i as u64);
            }
            let what = format!("stride {stride}, {elements_per_subdiv} a subdivision");
            assert!(mem == want, "{what}: not the walk's image");
            assert_eq!(unsafe { walk.verify() }, 0, "{what}: clean");
            // Through the walk's own pointer, which a write through `mem` would invalidate
            for visits in &visits {
                let ends = visits.iter().take(16).chain(visits.iter().rev().take(20));
                for &word in ends {
                    unsafe { *walk.base.add(word) ^= 1 << 40 };
                    assert_eq!(unsafe { walk.verify() }, 1 << 40, "{what}: missed word {word}");
                    unsafe { *walk.base.add(word) ^= 1 << 40 };
                }
            }
        }
    }

    /// TODO 99: Mem-CacheBust's chunk walks write each word its variant's pattern plus its index and nothing outside the chunk, read clean,
    /// and see a bad word in each lane of each accumulator and in the tails, with one pattern and with four.
    #[test]
    fn cache_bust_walks_write_their_pattern_and_see_every_bad_word() {
        // Walks of 22 and 21 words (a vector step and a tail), then of 32 (two steps, no tail)
        for (start, len) in [(300usize, CACHE_BUST_WORDS * 21 + 37), (0, CACHE_BUST_WORDS * 32)] {
            for stride_patterns in [1usize, 4] {
                let mut mem = vec![0u64; start + len + 64];
                let chunk = CacheBustChunk {
                    base: mem.as_mut_ptr(),
                    start,
                    end: start + len,
                    pattern_base: 0x5A5A_0000_0000_1234,
                    stride_patterns,
                };
                unsafe { chunk.write() };
                for (i, &word) in mem.iter().enumerate() {
                    let want = if (start..start + len).contains(&i) { chunk.pattern_at(i).wrapping_add(i as u64) } else { 0 };
                    assert_eq!(word, want, "{stride_patterns} patterns: word {i}");
                }
                assert_eq!(unsafe { chunk.verify() }, 0, "{stride_patterns} patterns: clean");
                // Every word of the first and the last offset's walks, and a spread over the rest
                let last = start + CACHE_BUST_WORDS - 1;
                let words = (start..start + len)
                    .step_by(CACHE_BUST_WORDS)
                    .chain((last..start + len).step_by(CACHE_BUST_WORDS))
                    .chain((start..start + len).step_by(97));
                for word in words {
                    mem[word] ^= 1 << 40;
                    assert_ne!(unsafe { chunk.verify() }, 0, "{stride_patterns} patterns: missed word {word}");
                    mem[word] ^= 1 << 40;
                }
            }
        }
    }

    /// TODO 99: the strided walk on a pointer, every strided kernel's (`strided_walk!`), is `for_each_strided_line!`'s: the same lines in
    /// the same order, each with its id as each caller takes it (none, a line id, a word offset), and the same line prefetched at each
    /// step, in both of a pass's loops (on in the pass, then on into the next). The shapes put a pass's lines in the first loop only (a
    /// period longer than the chunk: a line a pass, or none), in the second only (passes as long as the lookahead), and in both (passes a
    /// line longer, and passes longer than `STRIDED_AHEAD`).
    #[test]
    fn the_pointer_walk_is_tm5s() {
        use super::opaque_ptr;
        let mut mem = [0u64; 1];
        let base = mem.as_mut_ptr();
        // A pointer's word offset from `base`; a prefetch's may be off the chunk, either side
        let at = |q: *const u64| ((q as usize).wrapping_sub(base as usize) as isize) / 8;
        let shapes = [
            (0, 4096, 15 * 8),
            (512, 4096 + 512, 15 * 8),
            (0, 4096 + 40, 15 * 8),
            (0, 4096, 63 * 8),
            (0, 512, 4095 * 8),
            (64, 128, 0),
            (0, 6 * LINE_WORDS, 2 * LINE_WORDS),
            (0, 344, 15 * 8),
            (0, 300 * 16, 8),
            (64, 64 + 4096 + 40, 63 * 8),
            (8, 8 + 200 * 24, 16),
        ];
        for (start, end, stride) in shapes {
            let period = strided_period(stride);
            let what = format!("{start}..{end} by {stride}");
            let mut old = Vec::new();
            for_each_strided_line!(base as *const u64, start, end, period, |offset| {
                old.push(offset as isize);
            });
            // The reference's prefetch targets, by its own loops (`the_strided_walk_is_tm5s`)
            let ahead = strided_lookahead(start, end, period);
            let mut targets = Vec::new();
            let mut first = start + period;
            while first > start {
                first -= LINE_WORDS;
                let wrap = strided_wrap(first, end, period);
                let mut offset = first;
                while offset < end {
                    targets.push(strided_ahead(offset, ahead, end, wrap) as isize);
                    offset += period;
                }
            }
            let (mut lines, mut prefetched) = (Vec::new(), Vec::new());
            let mut prefetch = |q: *mut u64| prefetched.push(at(q));
            strided_walk!(prefetch, base, start, end, period, |p| {
                lines.push(at(p));
            });
            assert_eq!(lines, old, "{what}: the lines");
            assert_eq!(prefetched, targets, "{what}: the prefetches");
            // With a line id (native SimpleTest's, Mem-Sequence's), from a thread's span
            let lid0 = crate::pattern::line_base(7) + (start / LINE_WORDS) as u64;
            let (mut lines, mut prefetched) = (Vec::new(), Vec::new());
            let mut prefetch = |q: *mut u64| prefetched.push(at(q));
            strided_walk!(prefetch, base, start, end, period, lid lid0, |p, lid| { lines.push((at(p), lid)); });
            assert_eq!(lines.iter().map(|&(offset, _)| offset).collect::<Vec<_>>(), old, "{what}: the lines, with ids");
            for &(offset, lid) in &lines {
                assert_eq!(lid, lid0 + (offset as usize - start) as u64 / LINE_WORDS as u64, "{what}: line {offset}'s id");
            }
            assert_eq!(prefetched, targets, "{what}: the prefetches, with ids");
            // With a word offset (the numbered modes')
            let (mut lines, mut prefetched) = (Vec::new(), Vec::new());
            let mut prefetch = |q: *mut u64| prefetched.push(at(q));
            strided_walk!(prefetch, base, start, end, period, offset, |p, offset| {
                lines.push((at(p), offset));
            });
            assert!(lines.iter().all(|&(word, offset)| word as usize == offset), "{what}: the offsets");
            assert_eq!(lines.iter().map(|&(offset, _)| offset).collect::<Vec<_>>(), old, "{what}: the lines, with offsets");
            assert_eq!(prefetched, targets, "{what}: the prefetches, with offsets");
        }
    }

    /// TODO 99: the native SimpleTest's walks at every width this CPU has, for every family and beat and both polarities, sequential and
    /// strided (passes of 2 or 3 lines, and passes of one line, the period longer than the chunk), from an even and an odd line id: the
    /// write leaves each word of the chunk its phase's (`Phase::line`, the spec's) and nothing outside it, a verify reads that clean, and a
    /// flipped bit is seen in each word of the first 4 lines (every lane of every accumulator), of the last 3 (the lines past the last
    /// whole group: 3 at 512 bits, 1 at 256), in a word of every line (every strided pass, round 3b) and in a spread. Strided, in every
    /// word: at a period of 16 lines, a word of every line is the same word of each line of a pass, so a strided verify that skipped
    /// another vector of a pass passed (round 3's review had found passes with no flip at all; TODO 99).
    #[test]
    fn native_walks_write_their_phase_and_see_every_bad_word() {
        use crate::pattern::{Family, Phase};
        use crate::pattern_gen::BusBeat;
        type Walks = (unsafe fn(super::NativeChunk), unsafe fn(super::NativeChunk) -> u64);
        let mut widths: Vec<(&str, Walks)> = vec![
            ("128", (super::simple_native_128_walks::write, super::simple_native_128_walks::differs)),
            ("256", (super::simple_native_256_walks::write, super::simple_native_256_walks::differs)),
        ];
        if is_x86_feature_detected!("avx512f")
            && is_x86_feature_detected!("avx512bw")
            && is_x86_feature_detected!("avx512cd")
            && is_x86_feature_detected!("avx512dq")
            && is_x86_feature_detected!("avx512vl")
        {
            widths.push(("512", (super::simple_native_512_walks::write, super::simple_native_512_walks::differs)));
        }
        const UNTOUCHED: u64 = 0x0DD0_F00D_0DD0_F00D;
        // 43 lines from line 8 of the buffer (64 B aligned), so whole groups and a tail at 512 and 256 bits
        let (start, lines) = (64usize, 43usize);
        let end = start + lines * LINE_WORDS;
        let mut buf = vec![std::simd::u64x8::splat(UNTOUCHED); end / 8 + 8];
        let base = buf.as_mut_ptr() as *mut u64;
        let total = buf.len() * 8;
        let flips: Vec<usize> = (start..start + 4 * LINE_WORDS)
            .chain(end - 3 * LINE_WORDS..end)
            .chain((0..lines).map(|l| start + l * LINE_WORDS + l % LINE_WORDS))
            .chain((start..end).step_by(37))
            .collect();
        let every_word: Vec<usize> = (start..end).collect();
        let mut ran = 0;
        for (width, (write, differs)) in &widths {
            for family in Family::ALL {
                let beats = if family.uses_beat() {
                    &[BusBeat::Bits12, BusBeat::Bits16, BusBeat::Bits24, BusBeat::Bits32, BusBeat::Bits64][..]
                } else {
                    &[BusBeat::Bits64][..]
                };
                for &beat in beats {
                    for (mask, lid0) in [(0, 1000), (!0, 1000), (0, 1001), (!0, 1001)] {
                        let (phase, lid0) = (Phase { family, key: 0x5A5A_1234_C0FF_EE00, mask, beat }, (3u64 << 37) + lid0);
                        for period in [0, strided_period(15 * 8), strided_period(4095 * 8)] {
                            let what = format!("{width} {} lid0 {lid0:#x} period {period}", phase.label());
                            let c = super::NativeChunk { base, start, end, lid0, period, group: 1, phase };
                            for i in 0..total {
                                unsafe { *base.add(i) = UNTOUCHED };
                            }
                            unsafe { write(c) };
                            for i in 0..total {
                                let want = if (start..end).contains(&i) {
                                    phase.line(lid0 + ((i - start) / LINE_WORDS) as u64)[(i - start) % LINE_WORDS]
                                } else {
                                    UNTOUCHED
                                };
                                assert_eq!(unsafe { *base.add(i) }, want, "{what}: word {i}");
                            }
                            assert_eq!(unsafe { differs(c) }, 0, "{what}: clean");
                            for &word in if period == 0 { &flips } else { &every_word } {
                                let bit = 1u64 << (word % 64);
                                unsafe { *base.add(word) ^= bit };
                                assert_ne!(unsafe { differs(c) }, 0, "{what}: missed word {word}");
                                unsafe { *base.add(word) ^= bit };
                            }
                            ran += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(ran, widths.len() * 19 * 4 * 3);
    }

    /// TODO 126: constant groups preserve the address-derived image and detect corruption, including in overlapping chunks and when the
    /// requested period exceeds the chunk. All families/beat profiles/polarities run at every available width; ident checks every word.
    #[test]
    fn native_grouped_images_overlap_and_detect_corruption() {
        type Walks = (unsafe fn(super::NativeChunk), unsafe fn(super::NativeChunk) -> u64);
        let mut widths: Vec<(usize, Walks)> = vec![
            (128, (super::simple_native_128_walks::write, super::simple_native_128_walks::differs)),
            (256, (super::simple_native_256_walks::write, super::simple_native_256_walks::differs)),
        ];
        if sequence_widths().contains(&512) {
            widths.push((512, (super::simple_native_512_walks::write, super::simple_native_512_walks::differs)));
        }
        const GUARD: u64 = 0xA55A_F00D_CAFE_0123;
        let (pad, lines) = (3, 64);
        let mut memory = vec![std::simd::u64x8::splat(GUARD); pad + lines + 32 + pad];
        let base = memory.as_mut_ptr().cast::<u64>();
        let (start, end) = (pad * LINE_WORDS, (pad + lines) * LINE_WORDS);
        for (width, (write, differs)) in widths {
            for group in [2, 4, 8, 16] {
                for period in [group, 3 * group, 128] {
                    for phase in sequence_kinds().into_iter().flat_map(|p| [p, crate::pattern::Phase { mask: !p.mask, ..p }]) {
                        memory.fill(std::simd::u64x8::splat(GUARD));
                        let chunk = super::NativeChunk {
                            base,
                            start,
                            end,
                            lid0: crate::pattern::line_base(7) + pad as u64,
                            period: period * LINE_WORDS,
                            group,
                            phase,
                        };
                        let what = format!("{width}/{period}/{group}, {phase:?}");
                        unsafe { write(chunk) };
                        for i in 0..memory.len() * LINE_WORDS {
                            let want = if (start..end).contains(&i) {
                                phase.line(chunk.lid0 + ((i - start) / LINE_WORDS) as u64)[(i - start) % LINE_WORDS]
                            } else {
                                GUARD
                            };
                            assert_eq!(unsafe { *base.add(i) }, want, "{what}, word {i}");
                        }
                        assert_eq!(unsafe { differs(chunk) }, 0, "{what}, clean");
                        let faults: Vec<_> = if phase.family == crate::pattern::Family::Ident {
                            (start..end).collect()
                        } else {
                            (0..lines).map(|line| start + line * LINE_WORDS + line % LINE_WORDS).collect()
                        };
                        for word in faults {
                            let flip = 1u64 << (word % 64);
                            unsafe { *base.add(word) ^= flip };
                            assert_eq!(unsafe { differs(chunk) }, flip, "{what}, word {word}");
                            unsafe { *base.add(word) ^= flip };
                        }
                        // Equal differences on two different lanes must not cancel in the reduction.
                        unsafe {
                            *base.add(start) ^= 1 << 31;
                            *base.add(end - 1) ^= 1 << 31;
                        }
                        assert_eq!(unsafe { differs(chunk) }, 1 << 31, "{what}, two errors");
                        unsafe { write(chunk) };
                        let overlap = super::NativeChunk {
                            start: start + 32 * LINE_WORDS,
                            end: end + 32 * LINE_WORDS,
                            lid0: chunk.lid0 + 32,
                            ..chunk
                        };
                        unsafe { write(overlap) };
                        assert_eq!(unsafe { differs(chunk) }, 0, "{what}, overlapping write");
                        assert_eq!(unsafe { differs(overlap) }, 0, "{what}, overlapping verify");
                    }
                }
            }
        }
    }

    /// TODO 89: the strided accumulate sees a bad word wherever its walk passes, at any stride and remainder; the rescans count each bad
    /// word exactly, the strided one only on its walk.
    #[test]
    fn strided_verify_finds_and_counts_each_bad_word() {
        let len = 1000usize;
        let expected = |i: usize| (i as u64).wrapping_mul(0x9E3779B97F4A7C15);
        let mut mem: Vec<u64> = (0..len).map(expected).collect();
        let p = mem.as_mut_ptr();
        let clean = |stride: usize| unsafe {
            let mut acc = [0u64; 4];
            for offset in 0..stride.min(len) {
                accumulate_stride_4(&mut acc, p, offset, len, stride, expected);
            }
            (acc[0] | acc[1]) | (acc[2] | acc[3]) == 0
        };
        unsafe {
            for stride in [1, 3, 7, 64, 999, 1000, 4096] {
                assert!(clean(stride), "stride {stride} on clean memory");
            }
            *p.add(0) ^= 1;
            *p.add(997) ^= 1 << 63;
            *p.add(500) = 0;
            for stride in [1, 3, 7, 64, 999, 1000, 4096] {
                assert!(!clean(stride), "stride {stride} missed a bad word");
            }
            assert_eq!(rescan_words(p, 0, len, "test", 1, expected), 3);
            assert_eq!(verify_words(p, 0, len, "test", expected), 3);
            // A stride-3 walk from 1 visits 997 (= 1 + 3 x 332) and 500 is off it (500 % 3 = 2)
            let strided = |from: usize| {
                let mut scan = Rescan::for_test(p, "test");
                scan.stride(from, len, 3, expected);
                scan.found
            };
            assert_eq!([strided(1), strided(2), strided(0)], [1, 1, 1]);
        }
    }

    /// TODO 76: modes 2 and 20 depend only on the address, so writing a range in overlapping pieces, in any order, gives the image one pass
    /// gives. The verify finds nothing on it and counts each bad word exactly (the 256-bit loops, which every CPU TMR runs on has, TODO
    /// 99).
    #[test]
    fn line_patterns_are_position_pure_and_count_exactly() {
        use super::{SimpleMode2, SimpleMode20, simple_test_v2_256_loops as loops};
        let words = 6 * PAGE_WORDS;
        let mut buf = vec![std::simd::u64x8::splat(0); words / 8];
        let p = buf.as_mut_ptr() as *mut u64;
        let mode2 = SimpleMode2 { ptr: p, start: 0, end: words, mode2: Mode2 { thread_id: 3, cycle: 1, param0: 0x5DEECE66D, param1: 0xB } };
        let mode20 = SimpleMode20 { ptr: p, start: 0, end: words, key: Mode20::new(3, 1, 0x5DEECE66D, 0xB).key };
        let fill2 = |start: usize, end: usize| unsafe { loops::m2_write(SimpleMode2 { start, end, ..mode2 }) };
        let fill20 = |start: usize, end: usize| unsafe { loops::m20_write(SimpleMode20 { start, end, ..mode20 }) };
        let check2 = |start: usize| unsafe {
            let c = SimpleMode2 { start, ..mode2 };
            c.errors(loops::m2_verify(c), "test")
        };
        let check20 = || unsafe { mode20.errors(loops::m20_verify(mode20), "test") };
        let image = |p: *mut u64| unsafe { std::slice::from_raw_parts(p, words).to_vec() };
        unsafe {
            fill2(0, words);
            let one_pass = image(p);
            fill20(0, words);
            for (s, e) in [(4, 6), (0, 3), (2, 5)] {
                fill2(s * PAGE_WORDS, e * PAGE_WORDS);
            }
            assert_eq!(image(p), one_pass);
            assert_eq!(check2(0), 0);
            *p.add(700) ^= 1;
            *p.add(2 * PAGE_WORDS + 9) ^= 1 << 63;
            assert_eq!(check2(0), 2);
            assert_eq!(check2(3 * PAGE_WORDS), 0);
            assert!(check20() > 0);

            fill20(0, words);
            let one_pass = image(p);
            fill2(0, words);
            for (s, e) in [(5 * PAGE_WORDS, words), (8, 3 * PAGE_WORDS + 64), (0, 5 * PAGE_WORDS + 8)] {
                fill20(s, e);
            }
            assert_eq!(image(p), one_pass);
            assert_eq!(check20(), 0);
            *p.add(5 * PAGE_WORDS + 511) = 0;
            assert_eq!(check20(), 1);
        }
    }

    /// A failed check counts the bits its differences had; a bit only the rescan found (the word changed since) counts in the words alone.
    /// Under rescan=off a check counts its bits, with no words (TODO 97, the second review).
    #[test]
    fn failing_bits_count_what_the_check_saw() {
        let mut mem = [0u64; 8];
        mem[3] = 1 << 7 | 1 << 9;
        crate::tests::reset_rescan_counts();
        let mut scan = Rescan::for_test(mem.as_ptr(), "test").seen(1 << 7);
        unsafe { scan.line(0, &[0; 8]) };
        assert_eq!(scan.finish(format_args!("in idx 0..8")), 1);
        assert_eq!(crate::tests::take_failing_bits().test.detail(), "7: 1 / 1 (1 + 0), 9: 0 / 1 (1 + 0)");
        assert_eq!(super::unlocalised_as(String::from("test"), format_args!("in idx 0..8"), 1 << 9, false), 1);
        let bits = crate::tests::take_failing_bits();
        assert!(bits.test.is_empty() && bits.seal.detail() == "9: 1 / 0", "{bits:?}");
    }

    /// TODO 99 (and TODO 97): Mem-MovingInv's passes over a chunk write `ident`'s word of each word's id (P, then ~P going up, then P going
    /// down) and nothing outside the chunk, read clean, and see a bad word wherever it is: in each lane of each accumulator and in the
    /// words past the whole steps, going up and going down.
    #[test]
    fn moving_inversions_passes_write_their_images_and_see_every_bad_word() {
        const UNTOUCHED: u64 = 0x0BAD_F00D_DEAD_BEEF;
        let (ids, key) = (crate::pattern::word_base(3), 0x1234_5678_9ABC_DEF1u64);
        let p = |i: usize| crate::pattern::ident_word(ids + i as u64, key);
        // Steps and the rest, steps alone, the rest alone, nothing
        for (start, len) in [(0usize, 16 * 5 + 7), (37, 16 * 3), (3, 5), (8, 0)] {
            let mut mem = vec![UNTOUCHED; start + len + 8];
            let chunk = super::MovingInvChunk { base: mem.as_mut_ptr(), start, end: start + len, ids, key };
            let image = |mem: &[u64], inverse: bool| {
                mem.iter()
                    .enumerate()
                    .all(|(i, &w)| w == if (start..start + len).contains(&i) { if inverse { !p(i) } else { p(i) } } else { UNTOUCHED })
            };
            unsafe {
                chunk.fill();
                assert!(image(&mem, false), "{start}+{len}: the fill wrote P");
                assert_eq!(chunk.verify(), 0, "{start}+{len}: P reads clean");
                assert_eq!(chunk.pass::<true>(), 0, "{start}+{len}: up reads P clean");
                assert!(image(&mem, true), "{start}+{len}: up wrote ~P");
                assert_eq!(chunk.pass::<false>(), 0, "{start}+{len}: down reads ~P clean");
                assert!(image(&mem, false), "{start}+{len}: down wrote P");
                for word in start..start + len {
                    let bit = 1u64 << (word % 64);
                    mem[word] ^= bit;
                    assert_eq!(chunk.verify(), bit, "{start}+{len}: the verify missed word {word}");
                    assert_eq!(chunk.pass::<true>(), bit, "{start}+{len}: up missed word {word}");
                    assert!(image(&mem, true), "{start}+{len}: up wrote ~P over word {word} too");
                    mem[word] ^= bit;
                    assert_eq!(chunk.pass::<false>(), bit, "{start}+{len}: down missed word {word}");
                    assert!(image(&mem, false), "{start}+{len}: down wrote P over word {word} too");
                }
            }
        }
    }

    /// TODO 99: Mem-MovingInv's passes visit a chunk in March X's order, a 32 B vector at a time in the whole steps and a word at a time
    /// past them. The fill writes P going up. The up pass reads each vector (P), then writes it (~P), from the bottom; the down pass reads
    /// each (~P), then writes it (P), from the top: the words past the whole steps first, then the steps, their vectors from the top. The
    /// verify reads P going up. So each vector is read just before it is written, while the vectors below it hold one value and those above
    /// the other.
    #[test]
    fn moving_inversions_passes_visit_in_march_order() {
        use super::access::{Recorded, Visit, assert_visits};
        let (ids, key) = (crate::pattern::word_base(3), 0x1234_5678_9ABC_DEF1u64);
        let p = |i: usize| crate::pattern::ident_word(ids + i as u64, key);
        // Steps and the rest, steps alone, the rest alone, nothing, a 4 KiB chunk
        for (start, len) in [(0usize, 16 * 5 + 7), (37, 16 * 3), (3, 5), (8, 0), (512, 512)] {
            let mut mem = vec![0u64; start + len + 8];
            let base = mem.as_mut_ptr();
            let chunk = super::MovingInvChunk { base, start, end: start + len, ids, key };
            // What a pass visits, going up, as (first word, words): each whole step's four vectors, then each word past them
            let past = start + len / 16 * 16;
            let units: Vec<(usize, usize)> =
                (start..past).step_by(4).map(|at| (at, 4)).chain((past..start + len).map(|at| (at, 1))).collect();
            let words = |(at, n): (usize, usize), inverse: bool| (at..at + n).map(|i| if inverse { !p(i) } else { p(i) }).collect();
            let read = |unit: (usize, usize), inverse: bool| Visit::Read(unit.0, words(unit, inverse));
            let write = |unit: (usize, usize), inverse: bool| Visit::Write(unit.0, words(unit, inverse));
            let fill: Vec<_> = units.iter().map(|&u| write(u, false)).collect();
            let up: Vec<_> = units.iter().flat_map(|&u| [read(u, false), write(u, true)]).collect();
            let down: Vec<_> = units.iter().rev().flat_map(|&u| [read(u, true), write(u, false)]).collect();
            let verify: Vec<_> = units.iter().map(|&u| read(u, false)).collect();
            let visits = std::cell::RefCell::new(Vec::new());
            let by = Recorded { base: base.cast_const(), visits: &visits };
            unsafe {
                chunk.fill_by(by);
                assert_visits(&visits.take(), &fill, &format!("{start}+{len}: the fill"));
                assert_eq!(chunk.pass_by::<true, _>(by), 0, "{start}+{len}: up reads P clean");
                assert_visits(&visits.take(), &up, &format!("{start}+{len}: up"));
                assert_eq!(chunk.pass_by::<false, _>(by), 0, "{start}+{len}: down reads ~P clean");
                assert_visits(&visits.take(), &down, &format!("{start}+{len}: down"));
                assert_eq!(chunk.verify_by(by), 0, "{start}+{len}: the verify reads P clean");
                assert_visits(&visits.take(), &verify, &format!("{start}+{len}: the verify"));
            }
        }
    }

    /// Modulo-X's lines: in any range, one victim in every `MODULO_X` at the offset, and the runs between them the aggressors, each line
    /// exactly once (TODO 97).
    #[test]
    fn modulo_lines_split_victims_from_aggressors() {
        for (start, end) in [(0usize, 100usize), (7, 93), (40, 41), (19, 21), (0, 0)] {
            for offset in [0, 5, super::MODULO_X - 1] {
                let seen = std::cell::RefCell::new(vec![0u8; end]);
                let mut victims = Vec::new();
                let mut runs = 0;
                super::modulo_lines(
                    start,
                    end,
                    offset,
                    |v| {
                        victims.push(v);
                        seen.borrow_mut()[v] += 1
                    },
                    |lines| {
                        runs += 1;
                        lines.for_each(|l| seen.borrow_mut()[l] += 1);
                    },
                );
                let seen = seen.into_inner();
                assert!(seen[start..].iter().all(|&n| n == 1) && seen[..start].iter().all(|&n| n == 0), "{start}..{end} at {offset}");
                assert!(victims.iter().all(|v| v % super::MODULO_X == offset));
                assert_eq!(victims.len(), (start..end).filter(|l| l % super::MODULO_X == offset).count());
                assert!(runs <= 2 * end.div_ceil(super::MODULO_X).max(1), "{runs} runs");
            }
        }
    }

    /// TODO 99: Mem-ModuloX's passes over a chunk write P over its victim lines and ~P over the rest (`ident`'s word of each word's id),
    /// and nothing outside the chunk; the victims' check reads clean and sees a bad word in every victim line, an even count of them and an
    /// odd. The offsets give aggressor runs of 1, 2, 5, 9, 10, 14, 17 and 19 lines, odd and even.
    #[test]
    fn modulo_x_passes_write_their_images_and_see_every_bad_victim_word() {
        use super::{LINE_WORDS, MODULO_X};
        const UNTOUCHED: u64 = 0x0BAD_F00D_DEAD_BEEF;
        let (ids, key) = (crate::pattern::word_base(2), 0x0FED_CBA9_8765_4321u64);
        let p = |i: usize| crate::pattern::ident_word(ids + i as u64, key);
        for (start, end) in [(0usize, 100usize), (7, 93), (7, 113), (40, 41), (19, 21), (5, 5), (0, 3 * MODULO_X)] {
            for offset in [0, 2, 5, 10, MODULO_X - 1] {
                let mut mem = vec![UNTOUCHED; (end + 2) * LINE_WORDS];
                let chunk = super::ModuloChunk { base: mem.as_mut_ptr(), start, end, offset, ids, key };
                let victim = |i: usize| (i / LINE_WORDS) % MODULO_X == offset;
                let inside = |i: usize| (start * LINE_WORDS..end * LINE_WORDS).contains(&i);
                unsafe {
                    chunk.write_victims();
                    for (i, &w) in mem.iter().enumerate() {
                        assert_eq!(
                            w,
                            if inside(i) && victim(i) { p(i) } else { UNTOUCHED },
                            "{start}..{end} at {offset}: victims, word {i}"
                        );
                    }
                    for _ in 0..super::MODULO_PASSES {
                        chunk.aggress();
                    }
                    for (i, &w) in mem.iter().enumerate() {
                        let want = if !inside(i) {
                            UNTOUCHED
                        } else if victim(i) {
                            p(i)
                        } else {
                            !p(i)
                        };
                        assert_eq!(w, want, "{start}..{end} at {offset}: word {i}");
                    }
                    assert_eq!(chunk.verify_victims(), 0, "{start}..{end} at {offset}: clean");
                    for word in (0..mem.len()).filter(|&i| inside(i) && victim(i)) {
                        let bit = 1u64 << (word % 64);
                        mem[word] ^= bit;
                        assert_eq!(chunk.verify_victims(), bit, "{start}..{end} at {offset}: missed word {word}");
                        mem[word] ^= bit;
                    }
                }
            }
        }
    }

    /// Mem-Sequence's passes at 256 bits: a write in any order and a read in any order agree; a read in each order sees a flipped bit at a
    /// block's edges and inside them; a read-then-write sees it and leaves the inverse in every line, the bad word's too. The walk is
    /// shared by every operation, so the write's and the read-then-write's full coverage is the read's (TODO 97).
    #[test]
    fn sequence_passes_find_a_bad_word_in_every_order() {
        use crate::sequence::Order;
        #[target_feature(enable = "avx2,avx,fma,bmi1,bmi2")]
        unsafe fn pass(op: u8, ptr: *mut u64, words: usize, order: Order, key: u64, phase: crate::pattern::Phase) -> u64 {
            let chunk = super::SequenceChunk { ptr, start: 0, end: words, lid0: 0, period: super::strided_period(15 * 8), group: 1 };
            match op {
                0 => super::sequence_write_256(chunk, order, key, phase, super::Direct),
                1 => super::sequence_read_256(chunk, order, key, phase, super::Direct),
                _ => super::sequence_rw_256(chunk, order, key, phase, super::Direct),
            }
        }
        let words = 768 * LINE_WORDS; // 768 lines: blocks of 512 and 256 in random order
        let mut mem = vec![std::simd::u64x8::splat(0); words / 8];
        let p = mem.as_mut_ptr() as *mut u64;
        let program = crate::pattern::Program::single(crate::pattern::Family::Random);
        let phase =
            program.phase(&crate::pattern::StepEpoch { seed: 4, suite_cycle: 1, step: 0 }, 2, 0, crate::pattern::Schedule::Rounds, None);
        let orders = [Order::Forward, Order::Reverse, Order::Random, Order::Stride];
        for write_order in orders {
            for read_order in orders {
                unsafe {
                    std::slice::from_raw_parts_mut(p, words).fill(0x5A5A);
                    pass(0, p, words, write_order, 11, phase);
                    assert_eq!(pass(1, p, words, read_order, 12, phase), 0, "{write_order:?} then {read_order:?}");
                    for (n, bad) in [0usize, 3001, 512 * LINE_WORDS - 1, 512 * LINE_WORDS, words - 1].into_iter().enumerate() {
                        pass(0, p, words, write_order, 11, phase);
                        *p.add(bad) ^= 1 << (21 + n);
                        assert_eq!(pass(1, p, words, read_order, 13, phase), 1 << (21 + n), "{read_order:?} read, word {bad}");
                        assert_eq!(pass(2, p, words, read_order, 14, phase), 1 << (21 + n), "{read_order:?} read-then-write");
                        // It wrote the inverse over every word, the bad one's too: all ~P now
                        let inverse = crate::pattern::Phase { mask: !phase.mask, ..phase };
                        assert_eq!(pass(1, p, words, Order::Forward, 15, inverse), 0, "{read_order:?}, word {bad}");
                    }
                }
            }
        }
    }

    /// The Mem-Sequence widths this CPU runs: 256 bits, and 512 with AVX-512.
    fn sequence_widths() -> Vec<usize> {
        let avx512 = std::arch::is_x86_feature_detected!("avx512f")
            && std::arch::is_x86_feature_detected!("avx512bw")
            && std::arch::is_x86_feature_detected!("avx512cd")
            && std::arch::is_x86_feature_detected!("avx512dq")
            && std::arch::is_x86_feature_detected!("avx512vl");
        if avx512 { vec![256, 512] } else { vec![256] }
    }

    /// One Mem-Sequence pass at `width` bits: `op` 0 a write, 1 a read, 2 a read-then-write.
    fn sequence_walk(
        width: usize, op: u8, chunk: super::SequenceChunk, order: crate::sequence::Order, key: u64, phase: crate::pattern::Phase,
    ) -> u64 {
        sequence_walk_by(width, op, chunk, order, key, phase, super::Direct)
    }

    /// `sequence_walk`, each access by `access`: the test's own functions, by a recorder.
    fn sequence_walk_by<A: super::Access>(
        width: usize, op: u8, chunk: super::SequenceChunk, order: crate::sequence::Order, key: u64, phase: crate::pattern::Phase, access: A,
    ) -> u64 {
        // SAFETY: the chunk is in a live, 64-byte aligned buffer, and 512 bits run only on a CPU with AVX-512 (`sequence_widths`)
        unsafe {
            match (width, op) {
                (256, 0) => super::sequence_write_256(chunk, order, key, phase, access),
                (256, 1) => super::sequence_read_256(chunk, order, key, phase, access),
                (256, _) => super::sequence_rw_256(chunk, order, key, phase, access),
                (_, 0) => super::sequence_write_512(chunk, order, key, phase, access),
                (_, 1) => super::sequence_read_512(chunk, order, key, phase, access),
                _ => super::sequence_rw_512(chunk, order, key, phase, access),
            }
        }
    }

    /// A chunk's lines in the order a Mem-Sequence pass visits them, from each order's definition: up; down; each power-of-two block in
    /// `sequence::random_line`'s order, `j` from 0; TM5's strided passes, the period's last line first, each a period at a time.
    fn sequence_visits(order: crate::sequence::Order, lines: usize, period_lines: usize, key: u64) -> Vec<usize> {
        use crate::sequence::Order;
        match order {
            Order::Forward => (0..lines).collect(),
            Order::Reverse => (0..lines).rev().collect(),
            Order::Random => {
                let (mut visits, mut s) = (Vec::new(), 0);
                while s < lines {
                    let bits = (lines - s).ilog2();
                    visits.extend((0..1u64 << bits).map(|j| s + crate::sequence::random_line(j, bits, key) as usize));
                    s += 1 << bits;
                }
                visits
            }
            Order::Stride => (0..period_lines).rev().flat_map(|first| (first..lines).step_by(period_lines)).collect(),
        }
    }

    /// The orders a Mem-Sequence test runs, each with a stride: the strided walk at a period shorter than the 192 lines of these tests'
    /// chunks (16 lines, passes of 12) and at one longer (4096, passes of one line or none). Neither has a pass take steps in both of its
    /// loops: at 16 lines the lookahead is the whole chunk, so every step is the second loop's (its prefetch in the next pass); at 4096 it
    /// is 0, so every step is the first's. At periods that don't divide the chunk (5, 7 and 101 lines: 2, 3 and 91 passes) a pass steps in
    /// the first loop, then on in the second from where it left off, as every pass does in a chunk of 128 periods or more (TODO 99 round
    /// 3's review).
    const SEQUENCE_ORDERS: [(crate::sequence::Order, usize); 8] = [
        (crate::sequence::Order::Forward, 15 * 8),
        (crate::sequence::Order::Reverse, 15 * 8),
        (crate::sequence::Order::Random, 15 * 8),
        (crate::sequence::Order::Stride, 15 * 8),
        (crate::sequence::Order::Stride, 4095 * 8),
        (crate::sequence::Order::Stride, 4 * 8),
        (crate::sequence::Order::Stride, 6 * 8),
        (crate::sequence::Order::Stride, 100 * 8),
    ];

    /// TODO 99: Mem-Sequence's walks, a function each per width, operation, order and family. At each width, in every order, for every
    /// family and beat in both polarities: a write leaves each line of the chunk its words by the scalar definition (`Phase::line`) and
    /// nothing outside it; a read of that is clean; a read-then-write is clean and leaves the inverse in every word, so it visited each
    /// once.
    #[test]
    fn sequence_walks_write_every_family_in_every_order() {
        use crate::pattern::{Family, Phase};
        use crate::pattern_gen::BusBeat;
        const SENTINEL: u64 = 0x5A5A_0F0F_C3C3_9696;
        // The chunk 64 lines into its buffer, 192 lines: random blocks of 128 and 64
        let (pad, lines) = (64usize, 192usize);
        let lid_base = crate::pattern::line_base(3);
        let beats = [BusBeat::Bits12, BusBeat::Bits16, BusBeat::Bits24, BusBeat::Bits32, BusBeat::Bits64];
        let mut kinds = 0;
        for family in Family::ALL {
            for &beat in if family.uses_beat() { &beats[..] } else { &beats[..1] } {
                kinds += 1;
                for mask in [0, !0] {
                    let phase = Phase { family, key: 0x0123_4567_89AB_CDEF, mask, beat };
                    let inverse = Phase { mask: !mask, ..phase };
                    for width in sequence_widths() {
                        for (order, stride) in SEQUENCE_ORDERS {
                            let mut mem = vec![std::simd::u64x8::splat(SENTINEL); 2 * pad + lines];
                            let ptr = mem.as_mut_ptr() as *mut u64;
                            let chunk = super::SequenceChunk {
                                ptr,
                                start: pad * LINE_WORDS,
                                end: (pad + lines) * LINE_WORDS,
                                lid0: lid_base + pad as u64,
                                period: strided_period(stride),
                                group: 1,
                            };
                            let what = format!("{width} bits, {} {order:?} by {}", phase.label(), chunk.period);
                            // The first word that differs from the image of `p`: its index, what it holds, what it should
                            let differs = |p: Phase| {
                                // SAFETY: the buffer is live, and no pass runs while this reads it
                                let words = unsafe { std::slice::from_raw_parts(ptr, (2 * pad + lines) * LINE_WORDS) };
                                (0..words.len()).find_map(|i| {
                                    let line = i / LINE_WORDS;
                                    let want = if (pad..pad + lines).contains(&line) {
                                        p.line(lid_base + line as u64)[i % LINE_WORDS]
                                    } else {
                                        SENTINEL
                                    };
                                    (words[i] != want).then_some((i, words[i], want))
                                })
                            };
                            sequence_walk(width, 0, chunk, order, 77, phase);
                            assert_eq!(differs(phase), None, "{what}: the write");
                            assert_eq!(sequence_walk(width, 1, chunk, order, 78, phase), 0, "{what}: a clean read");
                            assert_eq!(sequence_walk(width, 2, chunk, order, 79, phase), 0, "{what}: a clean read-then-write");
                            assert_eq!(differs(inverse), None, "{what}: the read-then-write's inverse");
                        }
                    }
                }
            }
        }
        assert_eq!(kinds, 19, "every family and beat `sequence_families!` has");
    }

    /// TODO 99: Mem-Sequence's reads and read-then-writes, at each width and in every order, report exactly a bit flipped in any lane of
    /// any accumulator and at each walk's edges: every word of the first and last four lines visited (a step is two lines at 256 bits, four
    /// at 512, each vector its own accumulator), of each random block's first and last, and of each strided pass's. `ident`'s lines are
    /// vector arithmetic; `switch`, `quiet` and `header` hash a scalar word a line, at each beat a 512-bit step can take as one vector of
    /// four (16, 32 and 64 bits), and `quiet` at 24 bits and `header` at 12, the heaviest lines (TODO 99 round 3b).
    #[test]
    fn sequence_walks_see_a_bad_word_in_every_lane() {
        use crate::pattern::{Family, Phase};
        use crate::pattern_gen::BusBeat;
        use crate::sequence::Order;
        let (pad, lines) = (64usize, 192usize);
        let lid_base = crate::pattern::line_base(5);
        for (family, beat, mask) in [
            (Family::Ident, BusBeat::Bits64, 0),
            (Family::Switch, BusBeat::Bits16, 0),
            (Family::Switch, BusBeat::Bits32, !0),
            (Family::Switch, BusBeat::Bits64, 0),
            (Family::Quiet, BusBeat::Bits16, !0),
            (Family::Quiet, BusBeat::Bits24, 0),
            (Family::Quiet, BusBeat::Bits32, 0),
            (Family::Quiet, BusBeat::Bits64, !0),
            (Family::Header, BusBeat::Bits12, !0),
            (Family::Header, BusBeat::Bits16, 0),
            (Family::Header, BusBeat::Bits32, !0),
            (Family::Header, BusBeat::Bits64, 0),
        ] {
            let phase = Phase { family, key: 0x7E57_0000_0000_0099, mask, beat };
            for width in sequence_widths() {
                for (order, stride) in SEQUENCE_ORDERS {
                    let mut mem = vec![std::simd::u64x8::splat(0); 2 * pad + lines];
                    let ptr = mem.as_mut_ptr() as *mut u64;
                    let chunk = super::SequenceChunk {
                        ptr,
                        start: pad * LINE_WORDS,
                        end: (pad + lines) * LINE_WORDS,
                        lid0: lid_base + pad as u64,
                        period: strided_period(stride),
                        group: 1,
                    };
                    let period_lines = chunk.period / LINE_WORDS;
                    let visits = sequence_visits(order, lines, period_lines, 77);
                    let mut edges: Vec<usize> = visits[..4].iter().chain(&visits[lines - 4..]).copied().collect();
                    match order {
                        // Each block's first and last: the blocks are 128 and 64 lines
                        Order::Random => edges.extend([visits[127], visits[128]]),
                        // Each pass's first and last line
                        Order::Stride if period_lines < lines => edges
                            .extend((0..period_lines).flat_map(|first| [first, first + (lines - 1 - first) / period_lines * period_lines])),
                        _ => {}
                    }
                    let what = format!("{width} bits, {} {order:?} by {}", phase.label(), chunk.period);
                    sequence_walk(width, 0, chunk, order, 77, phase);
                    for (n, &line) in edges.iter().enumerate() {
                        for word in 0..LINE_WORDS {
                            let bit = 1u64 << ((n * LINE_WORDS + word) % 64);
                            // SAFETY: the word is in the chunk, and no pass runs while this writes it
                            let at = unsafe { ptr.add((pad + line) * LINE_WORDS + word) };
                            unsafe { *at ^= bit };
                            assert_eq!(sequence_walk(width, 1, chunk, order, 77, phase), bit, "{what}: a read, line {line} word {word}");
                            if n < 4 {
                                // It writes the inverse over every word, the bad one's too; then the line again
                                assert_eq!(
                                    sequence_walk(width, 2, chunk, order, 77, phase),
                                    bit,
                                    "{what}: a read-then-write, line {line} word {word}"
                                );
                                assert_eq!(
                                    sequence_walk(width, 1, chunk, Order::Forward, 77, Phase { mask: !mask, ..phase }),
                                    0,
                                    "{what}: inverted"
                                );
                                sequence_walk(width, 0, chunk, order, 77, phase);
                            } else {
                                unsafe { *at ^= bit };
                            }
                        }
                    }
                    assert_eq!(sequence_walk(width, 1, chunk, order, 77, phase), 0, "{what}: clean again");
                }
            }
        }
    }

    /// Every family and beat `sequence_families!` has, a phase each, the polarities in turn.
    fn sequence_kinds() -> Vec<crate::pattern::Phase> {
        use crate::pattern::{Family, Phase};
        use crate::pattern_gen::BusBeat;
        let beats = [BusBeat::Bits12, BusBeat::Bits16, BusBeat::Bits24, BusBeat::Bits32, BusBeat::Bits64];
        let kinds: Vec<Phase> = Family::ALL
            .into_iter()
            .flat_map(|family| beats[..if family.uses_beat() { beats.len() } else { 1 }].iter().map(move |&beat| (family, beat)))
            .enumerate()
            .map(|(n, (family, beat))| Phase { family, key: 0x0BAD_5EED_0000_0042 ^ n as u64, mask: if n % 2 == 0 { 0 } else { !0 }, beat })
            .collect();
        assert_eq!(kinds.len(), 19, "every family and beat `sequence_families!` has");
        kinds
    }

    /// One pass of `op` at `width` bits through the test's own functions, by a recorder: what it returned, and each access it made, in
    /// order, its first word from the chunk's.
    fn sequence_recorded(
        width: usize, op: crate::sequence::Op, chunk: super::SequenceChunk, order: crate::sequence::Order, key: u64,
        phase: crate::pattern::Phase,
    ) -> (u64, Vec<super::access::Visit>) {
        use crate::sequence::Op;
        let visits = std::cell::RefCell::new(Vec::new());
        let by = super::access::Recorded { base: chunk.ptr.wrapping_add(chunk.start).cast_const(), visits: &visits };
        let op = match op {
            Op::Write => 0,
            Op::Read => 1,
            Op::ReadWrite => 2,
        };
        let seen = sequence_walk_by(width, op, chunk, order, key, phase, by);
        (seen, visits.into_inner())
    }

    /// A write, a read and a read-then-write of `phase` over `chunk` at `width` bits, each through the test's own functions, by a recorder,
    /// visit the lines `lines(key)` gives for the pass's key (the chunk's, from its first), in that order: each line's vectors in turn, the
    /// write writing its line's words, the read reading them, the read-then-write reading them and writing their inverse. The reads read
    /// clean.
    fn check_sequence_visits(
        width: usize, chunk: super::SequenceChunk, order: crate::sequence::Order, phase: crate::pattern::Phase,
        lines: impl Fn(u64) -> Vec<usize>, what: &str,
    ) {
        use super::access::{Visit, assert_visits};
        use crate::sequence::Op;
        let lanes = width / 64;
        let image: Vec<_> = (0..(chunk.end - chunk.start) / LINE_WORDS).map(|line| phase.line(chunk.lid0 + line as u64)).collect();
        for (n, op) in [Op::Write, Op::Read, Op::ReadWrite].into_iter().enumerate() {
            // Each pass its own random order, from a key with its high half set (`random_line` adds it)
            let key = 0x9E37_79B9_0000_0000 + 0x101 * n as u64;
            let (seen, visits) = sequence_recorded(width, op, chunk, order, key, phase);
            let what = format!("{what}, {op:?}");
            assert_eq!(seen, 0, "{what}: a clean pass");
            let mut want = Vec::new();
            for line in lines(key) {
                for word in (0..LINE_WORDS).step_by(lanes) {
                    let (at, words) = (line * LINE_WORDS + word, image[line][word..word + lanes].to_vec());
                    match op {
                        Op::Write => want.push(Visit::Write(at, words)),
                        Op::Read => want.push(Visit::Read(at, words)),
                        Op::ReadWrite => {
                            let inverse = words.iter().map(|w| !w).collect();
                            want.extend([Visit::Read(at, words), Visit::Write(at, inverse)]);
                        }
                    }
                }
            }
            assert_visits(&visits, &want, &what);
        }
    }

    /// TODO 99: Mem-Sequence's forward, reverse and random walks visit their lines in their order, which the image and detection tests
    /// can't see (any order that visits each line once passes them). At each width, for a write, a read and a read-then-write of every
    /// family and beat: forward up from the chunk's first line, reverse down from its last, random each power-of-two block in
    /// `sequence::random_line`'s scramble under the pass's key (`sequence_visits`); each line's vectors in turn, each with its own line's
    /// words. At 512 bits the random walk takes four lines a step, `switch`, `quiet` and `header` at 16, 32 and 64 bits as one hashed step.
    #[test]
    fn sequence_walks_visit_their_orders_lines() {
        use crate::sequence::Order;
        // 192 lines are random blocks of 128 and 64, 448 of 256, 128 and 64
        for (pad, lines) in [(64usize, 192usize), (0, 448)] {
            let mut mem = vec![std::simd::u64x8::splat(0); 2 * pad + lines];
            let ptr = mem.as_mut_ptr() as *mut u64;
            let chunk = super::SequenceChunk {
                ptr,
                start: pad * LINE_WORDS,
                end: (pad + lines) * LINE_WORDS,
                lid0: crate::pattern::line_base(6) + pad as u64,
                period: 0,
                group: 1,
            };
            for phase in sequence_kinds() {
                for width in sequence_widths() {
                    for order in [Order::Forward, Order::Reverse, Order::Random] {
                        let what = format!("{width} bits, {} {order:?}, {lines} lines", phase.label());
                        check_sequence_visits(width, chunk, order, phase, |key| sequence_visits(order, lines, 0, key), &what);
                    }
                }
            }
        }
    }

    /// TODO 99: Mem-Sequence's strided walks visit TM5's lines in TM5's order, as `for_each_strided_line!` gives them, at each width, for a
    /// write, a read and a read-then-write of every family and beat: each line's vectors in turn, each with its own line's words. A pass is
    /// two loops, the lines whose prefetch lands in the pass, then those whose lands in the next, so the shapes put lines in each, and in
    /// both in one pass where the period doesn't divide the chunk: `(pad, lines, period in lines, lines in the first loop)`.
    #[test]
    fn sequence_strided_walks_visit_tm5s_lines() {
        use crate::sequence::Order;
        let shapes = [
            (64usize, 192usize, 16usize, 0usize), // passes of 12 lines, 12 ahead: all in the second loop
            (64, 192, 5, 2),                      // passes of 38 and 39 lines, 38 ahead: the 39s' first in the first
            (0, 448, 3, 64),                      // passes of 149 and 150, 128 ahead: 21 or 22 each in the first
            (0, 448, 2, 192),                     // TM5's shortest period: passes of 224, 96 each in the first
            (0, 448, 101, 44),                    // passes of 4 and 5, 4 ahead: the 5s' first in the first
            (64, 192, 4096, 192),                 // longer than the chunk: a line a pass or none, 0 ahead
        ];
        for (pad, lines, period_lines, near) in shapes {
            let mut mem = vec![std::simd::u64x8::splat(0); 2 * pad + lines];
            let ptr = mem.as_mut_ptr() as *mut u64;
            let (start, end, period) = (pad * LINE_WORDS, (pad + lines) * LINE_WORDS, period_lines * LINE_WORDS);
            let chunk = super::SequenceChunk { ptr, start, end, lid0: crate::pattern::line_base(7) + pad as u64, period, group: 1 };
            // The first loop's lines: those whose line `ahead` on is in the chunk
            let ahead = strided_lookahead(start, end, period);
            let first_loop = (0..lines).filter(|line| line * LINE_WORDS + ahead < lines * LINE_WORDS).count();
            assert_eq!(first_loop, near, "{lines} lines by {period_lines}: the first loop's lines");
            let mut tm5 = Vec::new();
            for_each_strided_line!(ptr as *const u64, start, end, period, |offset| {
                tm5.push((offset - start) / LINE_WORDS);
            });
            for phase in sequence_kinds() {
                for width in sequence_widths() {
                    let what = format!("{width} bits, {} by {period_lines} lines, {lines} lines", phase.label());
                    check_sequence_visits(width, chunk, Order::Stride, phase, |_| tm5.clone(), &what);
                }
            }
        }
    }

    /// TODO 126: grouped Sequence reads, writes and moving inversions use exactly the requested visits. The independent reference sorts
    /// all line numbers, rather than reproducing the kernel's pointer loops. Corruption is checked through both read-bearing operations.
    #[test]
    fn sequence_grouped_order_images_and_detection() {
        use crate::sequence::Order;
        for group in [2, 4, 8, 16] {
            for (lines, period) in [(64, group), (192, 3 * group), (192, 512)] {
                let pad = 3;
                let guard = std::simd::u64x8::splat(0xA55A_0123_F00D_5678);
                let mut memory = vec![guard; pad + lines + pad];
                let ptr = memory.as_mut_ptr().cast::<u64>();
                let chunk = super::SequenceChunk {
                    ptr,
                    start: pad * LINE_WORDS,
                    end: (pad + lines) * LINE_WORDS,
                    lid0: crate::pattern::line_base(5) + pad as u64,
                    period: period * LINE_WORDS,
                    group,
                };
                let mut order: Vec<_> = (0..lines).collect();
                order.sort_unstable_by_key(|&line| (std::cmp::Reverse((line % period) / group), line / period, line % group));
                for phase in sequence_kinds().into_iter().flat_map(|p| [p, crate::pattern::Phase { mask: !p.mask, ..p }]) {
                    for width in sequence_widths() {
                        let what = format!("{width}/{lines}/{period}/{group}, {phase:?}");
                        check_sequence_visits(width, chunk, Order::Stride, phase, |_| order.clone(), &what);
                        for op in [1, 2] {
                            sequence_walk(width, 0, chunk, Order::Stride, 42, phase);
                            // One bit per vector position within a group; spread the faults over the entire chunk.
                            for word in (chunk.start..chunk.end).step_by(width / 64) {
                                unsafe { *ptr.add(word) ^= 1 << (word % 64) };
                            }
                            let want = (chunk.start..chunk.end).step_by(width / 64).fold(0, |bits, word| bits | (1 << (word % 64)));
                            assert_eq!(sequence_walk(width, op, chunk, Order::Stride, 42, phase), want, "{what}, op {op}");
                        }
                        if phase.family == crate::pattern::Family::Ident && phase.mask == 0 {
                            for op in [1, 2] {
                                let mut current = phase;
                                sequence_walk(width, 0, chunk, Order::Stride, 42, current);
                                for word in chunk.start..chunk.end {
                                    let flip = 1 << (word % 64);
                                    unsafe { *ptr.add(word) ^= flip };
                                    assert_eq!(
                                        sequence_walk(width, op, chunk, Order::Stride, 42, current),
                                        flip,
                                        "{what}, op {op}, isolated word {word}",
                                    );
                                    if op == 1 {
                                        unsafe { *ptr.add(word) ^= flip };
                                    } else {
                                        // RW writes the expected inverse, repairing the injected error while changing polarity.
                                        current.mask = !current.mask;
                                    }
                                }
                            }
                        }
                        assert!(memory[..pad].iter().chain(&memory[pad + lines..]).all(|&v| v == guard), "{what}, guards");
                    }
                }
            }
        }
    }

    /// A read-then-write's rescan: a word that didn't take the write is found against what was written; if every word took it, what was
    /// read is written back, flushed and rescanned, so a read that went wrong is not reproduced and the chunk is left holding what was read
    /// (TODO 97, the review: a cell stuck at the written value read back right).
    #[test]
    fn a_read_then_writes_rescan_writes_back_what_it_read() {
        let mut mem = vec![std::simd::u64x8::splat(0); 16];
        let p = mem.as_mut_ptr() as *mut u64;
        let (read, wrote) = (|i: usize| i as u64, |i: usize| !(i as u64));
        crate::tests::reset_rescan_counts();
        unsafe {
            (0..128).for_each(|i| *p.add(i) = wrote(i));
            *p.add(70) ^= 1 << 9;
            assert_eq!(super::rescan_read_write(p, 0..128, "test", 1 << 9, "RW", &read, &wrote), (1, false));
            assert_eq!(*p.add(70), wrote(70) ^ (1 << 9), "found on the first rescan: left as found");
            *p.add(70) = wrote(70);
            assert_eq!(super::rescan_read_write(p, 0..128, "test", 1 << 9, "RW", &read, &wrote), (1, true));
            assert!((0..128).all(|i| *p.add(i) == read(i)), "left holding what was read");
        }
        let counts = crate::tests::rescan_counts();
        assert_eq!((counts.alarms, counts.not_reproduced), (2, 1));
    }

    /// Mem-Sequence's config for a test on a span of its own: one cycle, one chunk (the extent), `sequence` in `order` where a step names
    /// none, `wrc` runs of it, and a stride of `stride` words (0 is TM5's jump 0: none).
    fn sequence_config(sequence: &str, order: crate::sequence::Order, wrc: u32, stride: usize) -> crate::tests::TestMemoryConfig {
        use crate::tests::{ChunkMode, ExtentMode, TestMemoryConfig, TestTiming};
        let context = crate::config::TestParameterContext { stride_elements: Some(stride), ..Default::default() };
        TestMemoryConfig::new(ExtentMode::FullAllocation, ChunkMode::Whole)
            .with_timing(TestTiming::cycles_only(1))
            .with_parameter_context(context)
            .with_write_read_cycles(wrc)
            .with_sequence(crate::sequence::Sequence::parse(sequence, order).unwrap())
    }

    /// Mem-Sequence's test function at `width` bits, run on `span` under `config`: its stats, and its accesses as its own dispatch makes
    /// them (`access::record_direct`), `faults` made among them.
    fn sequence_run(
        width: usize, span: &super::heap_span::HeapSpan, config: &crate::tests::TestMemoryConfig, faults: &[super::access::Fault],
    ) -> (crate::tests::TestStats, Vec<super::access::Visit>) {
        super::access::record_direct(span.ptr(), faults, || {
            // SAFETY: the span is live, 64-byte aligned and the test's alone, and 512 bits run only on a CPU with AVX-512
            // (`sequence_widths`)
            unsafe {
                if width == 256 {
                    super::sequence_256(&span.blocks, 0, crate::ErrorMode::Log, &config.timing, config, None)
                } else {
                    super::sequence_512(&span.blocks, 0, crate::ErrorMode::Log, &config.timing, config, None)
                }
            }
        })
    }

    /// The lines one pass of `op` at `width` bits visited, in order, from its `visits` (words from the span's first, where the chunk
    /// starts). Fails unless each line's vectors are visited in turn, each written by a write, read by a read, and read then written with
    /// the inverse by a read-then-write.
    fn sequence_pass_lines(visits: &[super::access::Visit], op: crate::sequence::Op, width: usize, what: &str) -> Vec<usize> {
        use super::access::Visit;
        use crate::sequence::Op;
        let lanes = width / 64;
        let per_vector = if op == Op::ReadWrite { 2 } else { 1 };
        visits
            .chunks(LINE_WORDS / lanes * per_vector)
            .map(|line| {
                let (Visit::Read(first, _) | Visit::Write(first, _)) = line[0];
                assert!(first.is_multiple_of(LINE_WORDS), "{what}: a line's visits from word {first}");
                for (v, vector) in line.chunks(per_vector).enumerate() {
                    let at = first + v * lanes;
                    let whole = match (op, vector) {
                        (Op::Write, [Visit::Write(a, w)]) => *a == at && w.len() == lanes,
                        (Op::Read, [Visit::Read(a, r)]) => *a == at && r.len() == lanes,
                        (Op::ReadWrite, [Visit::Read(a, r), Visit::Write(b, w)]) => {
                            (*a, *b) == (at, at) && r.len() == lanes && w.iter().zip(r).all(|(w, r)| *w == !r)
                        }
                        _ => false,
                    };
                    assert!(whole, "{what}: line {} vector {v} is {vector:x?}", first / LINE_WORDS);
                }
                first / LINE_WORDS
            })
            .collect()
    }

    /// Checks that a run of Mem-Sequence's test function over a chunk of `lines` lines made `passes`, each `(op, order)` in turn, by its
    /// `visits`: each pass all of its op (`sequence_pass_lines`), over every line in its order (`sequence_visits`, TM5's stride at
    /// `period_lines`), a random pass each power-of-two block's lines in a scramble of its own: not in order, and not another random
    /// pass's. Returns where each pass's visits start.
    fn check_sequence_passes(
        visits: &[super::access::Visit], passes: &[(crate::sequence::Op, crate::sequence::Order)], width: usize, lines: usize,
        period_lines: usize, what: &str,
    ) -> Vec<usize> {
        use crate::sequence::{Op, Order};
        let vectors = lines * LINE_WORDS / (width / 64);
        let (mut starts, mut at, mut randoms) = (Vec::new(), 0, Vec::<Vec<usize>>::new());
        for (n, &(op, order)) in passes.iter().enumerate() {
            let what = format!("{what}, pass {n} ({op:?}, {order:?})");
            let len = vectors * if op == Op::ReadWrite { 2 } else { 1 };
            assert!(at + len <= visits.len(), "{what}: the visits end at {}", visits.len());
            let got = sequence_pass_lines(&visits[at..at + len], op, width, &what);
            starts.push(at);
            at += len;
            if order == Order::Random {
                let mut s = 0;
                while s < lines {
                    let size = 1 << (lines - s).ilog2();
                    let mut block = got[s..s + size].to_vec();
                    block.sort_unstable();
                    assert!(block.iter().copied().eq(s..s + size), "{what}: block {s}..{} isn't its own lines, once each", s + size);
                    s += size;
                }
                assert!(!got.iter().copied().eq(0..lines), "{what}: in order");
                assert!(!randoms.contains(&got), "{what}: another random pass's scramble");
                randoms.push(got);
            } else {
                let want = sequence_visits(order, lines, period_lines, 0);
                if let Some(i) = (0..lines).find(|&i| got[i] != want[i]) {
                    panic!("{what}: visit {i} is line {}, not {}", got[i], want[i]);
                }
            }
        }
        assert_eq!(at, visits.len(), "{what}: visits past the last pass");
        starts
    }

    /// TODO 99: Mem-Sequence's test function runs each step as its pass. At each width, its passes, recorded as its own dispatch makes
    /// them, are the steps' in turn: each `count` passes of its op in its order, the sequence's where it names none, `write_read_cycles`
    /// runs of them, a forward fill first when the sequence reads first; with no stride (TM5's jump 0) a stride step's passes go forward,
    /// with one TM5's strided walk. Each op runs in every order. Each read finds what the last write left. The walk tests run the passes
    /// themselves, so they pass whatever op and order the test function gives them, and runner.rs's
    /// `mem_sequence_runs_every_order_and_step` runs the test function by its image, which every order leaves the same, always with a
    /// stride.
    #[test]
    fn sequence_runs_each_step_as_its_pass() {
        use crate::sequence::Op::{Read as R, ReadWrite as RW, Write as W};
        use crate::sequence::Order::{Forward as F, Random, Reverse, Stride};
        // Random blocks of 128 and 64 lines
        let lines = 192;
        let span = super::heap_span::HeapSpan::new(lines * 64, 0x5A5A_0F0F_C3C3_9696);
        // No stride: a stride step forward. It reads first: a fill, then two runs
        let run = [(R, F), (W, F), (R, Random), (RW, F), (R, Reverse), (R, Reverse), (RW, Random), (W, F), (R, F)];
        let unstrided: Vec<_> = std::iter::once((W, F)).chain(run.iter().copied().cycle().take(2 * run.len())).collect();
        // A stride of 15 lines, 120 words: a period of 16 lines
        let strided = [(W, Stride), (RW, Stride), (R, Stride), (W, F), (R, Stride), (RW, Reverse), (R, Random)];
        // The writes in the other orders, each read back in another
        let writes = [(W, Random), (R, Reverse), (W, Reverse), (R, Random), (RW, F), (W, Reverse), (R, F)];
        for (sequence, order, wrc, stride, passes) in [
            ("R@stride W@stride R@random RW@stride 2R RW@random W@stride R@forward", Reverse, 2, 0, &unstrided[..]),
            ("W@stride RW R@stride W@forward R RW@reverse R@random", Stride, 1, 120, &strided[..]),
            ("W@random R W R@random RW@forward W@reverse R@forward", Reverse, 1, 0, &writes[..]),
        ] {
            let config = sequence_config(sequence, order, wrc, stride);
            let period_lines = if stride == 0 { 0 } else { strided_period(stride) / LINE_WORDS };
            for width in sequence_widths() {
                let what = format!("{width} bits, '{sequence}' order {order:?}, stride {stride}");
                let (stats, visits) = sequence_run(width, &span, &config, &[]);
                assert_eq!(stats.error_count, 0, "{what}: each read finds what the last write left");
                check_sequence_passes(&visits, passes, width, lines, period_lines, &what);
            }
        }
    }

    /// TODO 99: after a read-then-write whose check failed, Mem-Sequence's test function writes the chunk again, forward whatever the
    /// pass's order, with what the pass wrote, when the rescan wrote back what was read (`rescan_read_write`: every word took the write, so
    /// the read went wrong); and not when the rescan found a word that didn't take it, which the next read then finds too. At each width,
    /// `W RW@reverse R`, the read-then-write from the last line: a word of the first line flipped once it starts, before it reaches it (one
    /// error, from one failed check not reproduced); then that and a word of the last line flipped once the pass has written it (two errors
    /// and two failed checks, the rescan's and the read's, each localised). No test made a read-then-write's check fail inside the test
    /// function.
    #[test]
    fn sequence_rewrites_a_chunk_its_rescan_wrote_back() {
        use super::access::{Fault, Visit};
        use crate::sequence::Op::{Read as R, ReadWrite as RW, Write as W};
        use crate::sequence::Order::{Forward as F, Reverse};
        let lines = 192;
        let span = super::heap_span::HeapSpan::new(lines * 64, 0);
        let config = sequence_config("W RW@reverse R", F, 1, 0);
        // Where a visit starts
        let at = |v: &Visit| match v {
            Visit::Read(at, _) | Visit::Write(at, _) => *at,
        };
        /// The first read among `visits` of the vector of `lanes` words a fault's word is in: that word of it.
        fn read_of(visits: &mut [Visit], fault: Fault, lanes: usize) -> &mut u64 {
            let vector = fault.word / lanes * lanes;
            match visits.iter_mut().find(|v| matches!(v, Visit::Read(at, _) if *at == vector)) {
                Some(Visit::Read(_, words)) => &mut words[fault.word - vector],
                _ => panic!("{} lanes: no read of word {}", lanes, fault.word),
            }
        }
        for width in sequence_widths() {
            let (lanes, line_vectors) = (width / 64, LINE_WORDS / (width / 64));
            // The read-then-write's first visit, after the write's, and its first of its second line
            let rw = lines * line_vectors;
            let read_wrong = Fault { after: rw, word: 5, flip: 1 << 29 };
            let not_taken = Fault { after: rw + 2 * line_vectors, word: (lines - 1) * LINE_WORDS + 3, flip: 1 << 41 };
            for (faults, counts, passes) in [
                (&[read_wrong][..], (1, 1, 1), &[(W, F), (RW, Reverse), (W, F), (R, F)][..]),
                (&[read_wrong, not_taken][..], (2, 2, 0), &[(W, F), (RW, Reverse), (R, F)][..]),
            ] {
                let what = format!("{width} bits, {faults:?}");
                let (stats, mut visits) = sequence_run(width, &span, &config, faults);
                assert_eq!(
                    (stats.error_count, stats.alarms, stats.not_reproduced),
                    counts,
                    "{what}: the errors, the failed checks and those not reproduced"
                );
                // The read-then-write read the flipped word and wrote the inverse of what it should have read: its read as it should have
                // been, for the passes' check
                *read_of(&mut visits[rw..], read_wrong, lanes) ^= read_wrong.flip;
                let starts = check_sequence_passes(&visits, passes, width, lines, 0, &what);
                // What the read-then-write wrote, forward, as the rewrite writes it and the read reads it
                let mut wrote: Vec<Visit> =
                    visits[starts[1]..starts[2]].iter().filter(|v| matches!(v, Visit::Write(..))).cloned().collect();
                wrote.sort_by_key(at);
                let mut read: Vec<Visit> = wrote
                    .iter()
                    .map(|v| match v {
                        Visit::Write(at, words) => Visit::Read(*at, words.clone()),
                        Visit::Read(..) => unreachable!(),
                    })
                    .collect();
                if faults.len() == 1 {
                    super::access::assert_visits(&visits[starts[2]..starts[3]], &wrote, &format!("{what}: the rewrite"));
                } else {
                    *read_of(&mut read, not_taken, lanes) ^= not_taken.flip;
                }
                super::access::assert_visits(&visits[starts[passes.len() - 1]..], &read, &format!("{what}: the read"));
            }
        }
    }

    /// Mem-Random's final sweep reads every word, finds a bad one the random reads would miss, and stops where it is told (TODO 97).
    #[test]
    fn the_final_sweep_reads_every_word() {
        let ids = crate::pattern::word_base(2);
        let mut mem: Vec<u64> = (0..1000u64).map(|i| ids | i).collect();
        let extent = super::RandomExtent { base: mem.as_ptr(), len: mem.len(), ids };
        assert_eq!(unsafe { super::random_sweep(extent, 64, "test", |_| false) }, (0, 1000));
        mem[999] ^= 1 << 63;
        let extent = super::RandomExtent { base: mem.as_ptr(), ..extent };
        assert_eq!(unsafe { super::random_sweep(extent, 64, "test", |_| false) }, (1, 1000));
        // Under halt it stops after the piece that failed
        assert_eq!(unsafe { super::random_sweep(extent, 64, "test", |errors| errors > 0) }, (1, 1000));
        mem[100] ^= 1;
        let extent = super::RandomExtent { base: mem.as_ptr(), ..extent };
        assert_eq!(unsafe { super::random_sweep(extent, 64, "test", |errors| errors > 0) }, (1, 128));
    }

    /// TODO 99: Mem-Random's reads take xorshift's steps and `rng * len >> 64`'s indices, as a plain loop does, and leave the RNG where it
    /// does; they read clean, and see a bad word at the read of each accumulator and of the reads past the last step of four.
    #[test]
    fn random_reads_take_the_rngs_steps_and_see_every_bad_word() {
        let (ids, len) = (crate::pattern::word_base(5), 1000usize);
        let mut mem: Vec<u64> = (0..len as u64).map(|i| ids | i).collect();
        let start = 0x123456789ABCDEFu64;
        // The plain loop's indices and state after each read
        let plain = |n: usize| {
            let (mut rng, mut picks) = (start, Vec::new());
            for _ in 0..n {
                rng ^= rng << 13;
                rng ^= rng >> 17;
                rng ^= rng << 5;
                picks.push(((rng as u128 * len as u128) >> 64) as usize);
            }
            (picks, rng)
        };
        for n in [0usize, 1, 3, 4, 5, 8, 1003] {
            let extent = super::RandomExtent { base: mem.as_ptr(), len, ids };
            let (picks, rng) = plain(n);
            assert_eq!(unsafe { extent.reads(start, n) }, (0, rng), "{n} reads: clean, and the RNG after");
            // The reads of each accumulator in the first step, the second step's first, and the last
            for k in [0, 1, 2, 3, 4, n.saturating_sub(1)].into_iter().filter(|&k| k < n) {
                let (word, bit) = (picks[k], 1u64 << (k % 64));
                mem[word] ^= bit;
                let extent = super::RandomExtent { base: mem.as_ptr(), len, ids };
                assert_eq!(unsafe { extent.reads(start, n) }, (bit, rng), "{n} reads: missed read {k}, word {word}");
                mem[word] ^= bit;
            }
        }
    }

    /// TODO 99: Mem-Random's sweep check reads each word of its range against its id and nothing outside it: clean, it reads clean, and it
    /// sees a bad word in each lane of each accumulator and in the words past the whole steps.
    #[test]
    fn the_sweep_check_sees_every_bad_word_of_its_range() {
        let ids = crate::pattern::word_base(7);
        let mut mem: Vec<u64> = (0..300u64).map(|i| ids | i).collect();
        // Steps and the rest, steps alone, the rest alone, nothing
        for (from, to) in [(0usize, 16 * 5 + 7), (37, 37 + 16 * 3), (3, 10), (9, 9)] {
            let extent = super::RandomExtent { base: mem.as_ptr(), len: mem.len(), ids };
            assert_eq!(unsafe { extent.verify(from, to) }, 0, "{from}..{to}: clean");
            for word in from.saturating_sub(2)..to + 2 {
                let bit = 1u64 << (word % 64);
                mem[word] ^= bit;
                let extent = super::RandomExtent { base: mem.as_ptr(), len: mem.len(), ids };
                let want = if (from..to).contains(&word) { bit } else { 0 };
                assert_eq!(unsafe { extent.verify(from, to) }, want, "{from}..{to}: word {word}");
                mem[word] ^= bit;
            }
        }
    }

    /// TODO 76: Mem-Random's replay counts the bad words the hot loop's reads saw, each once however often they were read (TODO 97), on a
    /// length that isn't a power of two, and every index stays below it. Their bits are counted by the way each went.
    #[test]
    fn replay_counts_each_bad_word_a_plain_loop_reads_once() {
        use crate::failing_bits::BitFailures;
        let len = 1000usize;
        let mut mem: Vec<u64> = (0..len as u64).collect();
        mem[123] ^= 1;
        mem[999] ^= 1 << 40;
        let start = 0x123456789ABCDEFu64;

        let (mut rng, mut bad, mut reads, mut seen) = (start, std::collections::BTreeSet::new(), 0, 0);
        for _ in 0..20_000 {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            let idx = ((rng as u128 * len as u128) >> 64) as usize;
            assert!(idx < len);
            if mem[idx] != idx as u64 {
                bad.insert(idx);
                reads += 1;
            }
            seen |= mem[idx] ^ idx as u64;
        }
        assert!(bad.len() == 2 && reads > 2, "each bad word read, and read again");
        crate::tests::reset_rescan_counts();
        let extent = super::RandomExtent { base: mem.as_ptr(), len, ids: 0 };
        let counted = unsafe { random_replay(extent, start, 0..20_000, 0, "test", seen) };
        assert_eq!(counted, 2);
        // 123 is odd, so its bit 0 went 1 to 0; 999's bit 40 went 0 to 1
        let bits = crate::tests::take_failing_bits();
        assert!(bits.seal.is_empty());
        assert_eq!(
            serde_json::to_value(&bits.test).unwrap(),
            serde_json::to_value([BitFailures { bit: 0, checks: 1, words_0to1: 0, words_1to0: 1 }, BitFailures {
                bit: 40,
                checks: 1,
                words_0to1: 1,
                words_1to0: 0
            },])
            .unwrap()
        );

        // A fault gone by the reread still counts once
        mem[123] ^= 1;
        mem[999] ^= 1 << 40;
        assert_eq!(unsafe { random_replay(extent, start, 0..20_000, 0, "test", 1) }, 1);
    }
}

#[cfg(test)]
mod mirror_tests {
    use std::simd::{u64x2, u64x4, u64x8};

    use super::{MirrorChunk, MirrorMode};

    /// The swaps of one round trip as the index loops before TODO 99 made them, in their order: element pairs from the chunk's start, from
    /// each mode's definition.
    fn index_swaps(mode: MirrorMode, w: usize, start: usize, end: usize) -> Vec<(usize, usize)> {
        let (len, mut swaps) = (end - start, Vec::new());
        match mode {
            MirrorMode::Whole => swaps.extend((0..len / w).map(|i| (start + i * w, end - w - i * w))),
            MirrorMode::Subblocks(n) => {
                let sub = len / n as usize;
                for i in 0..sub / w {
                    swaps.extend((0..n as usize).map(|s| (start + s * sub + i * w, start + s * sub + sub - w - i * w)));
                }
            }
            MirrorMode::Jump(j) => {
                let step = (j as usize * 16).min(len / 4) + 16;
                for pass in (0..step / 16).rev() {
                    let (mut lo, mut hi) = (start + pass * 16, end - pass * 16 - 16);
                    while lo < end {
                        swaps.extend((0..16).step_by(w).map(|v| (lo + v, hi + v)));
                        lo += step;
                        hi = hi.wrapping_sub(step);
                    }
                }
            }
        }
        swaps
    }

    /// TODO 99: a swap exchanges two vectors, at every width (a round trip would hide one that didn't), and touches nothing else.
    #[test]
    fn a_mirror_swap_exchanges_its_two_vectors() {
        let mut buf = vec![u64x8::splat(0); 6];
        let base = buf.as_mut_ptr() as *mut u64;
        for w in [2usize, 4, 8] {
            for i in 0..48 {
                unsafe { *base.add(i) = i as u64 };
            }
            let (a, b) = unsafe { (base.add(8), base.add(32)) };
            unsafe {
                match w {
                    2 => mirror_swap_pair!(u64x2, a, b),
                    4 => mirror_swap_pair!(u64x4, a, b),
                    _ => mirror_swap_pair!(u64x8, a, b),
                }
            }
            for i in 0..48 {
                let want = match i {
                    8..=15 if i - 8 < w => i + 24,
                    32..=39 if i - 32 < w => i - 24,
                    _ => i,
                };
                assert_eq!(unsafe { *base.add(i) }, want as u64, "{w} words: word {i}");
            }
        }
    }

    /// TODO 85: one test op of every mirror mode, at every width, visits each vector of the chunk in exactly two swaps, swaps it only with
    /// its mirror image (in its own subblock; 128 B units for a jump), and leaves the chunk as it began. TODO 99: the walked pointers swap
    /// the pairs the index loops did, in their order.
    #[test]
    fn mirror_modes_swap_mirror_pairs_twice_and_round_trip() {
        let modes = [
            MirrorMode::Whole,
            MirrorMode::Subblocks(2),
            MirrorMode::Subblocks(4),
            MirrorMode::Jump(0),
            MirrorMode::Jump(1),
            MirrorMode::Jump(2),
            MirrorMode::Jump(510),
        ];
        // 4, 68 and 100 KiB chunks, at an offset into the buffer
        for pages in [1usize, 17, 25] {
            let (start, len) = (512, pages * 512);
            let mut buf = vec![u64x8::splat(0); (start + len + 512) / 8];
            let base = buf.as_mut_ptr() as *mut u64;
            for mode in modes {
                for w in [2usize, 4, 8] {
                    for i in 0..start + len + 512 {
                        unsafe { *base.add(i) = i as u64 };
                    }
                    // Each swap the walks make, by element, then made
                    let seen = std::cell::RefCell::new(Vec::new());
                    macro_rules! record_swap {
                        ($t:ty, $a:expr, $b:expr) => {{
                            let (a, b): (*mut u64, *mut u64) = ($a, $b);
                            seen.borrow_mut().push((a.offset_from(base) as usize, b.offset_from(base) as usize));
                            mirror_swap_pair!($t, a, b);
                        }};
                    }
                    let chunk = MirrorChunk { ptr: base, start, end: start + len };
                    unsafe {
                        match w {
                            2 => mirror_swap!(u64x2, 2, chunk, mode, record_swap),
                            4 => mirror_swap!(u64x4, 4, chunk, mode, record_swap),
                            _ => mirror_swap!(u64x8, 8, chunk, mode, record_swap),
                        }
                    }
                    let what = format!("{mode} at {w} words, {pages} pages");
                    for i in 0..start + len + 512 {
                        assert_eq!(unsafe { *base.add(i) }, i as u64, "{what}: word {i} moved");
                    }
                    let seen = seen.into_inner();
                    assert_eq!(seen, index_swaps(mode, w, start, start + len), "{what}: not the index loops' swaps");
                    assert_eq!(seen.len(), len / w, "{what}: not two swaps per vector");
                    let mut count = vec![0u8; len / w];
                    for &(a, b) in &seen {
                        let (a, b) = (a - start, b - start);
                        assert!(a % w == 0 && b % w == 0, "{what}: misaligned {a} {b}");
                        let mirrored = match mode {
                            MirrorMode::Whole => a + b == len - w,
                            MirrorMode::Subblocks(n) => {
                                let sub = len / n as usize;
                                a / sub == b / sub && a % sub + b % sub == sub - w
                            }
                            MirrorMode::Jump(_) => a / 16 + b / 16 == len / 16 - 1 && a % 16 == b % 16,
                        };
                        assert!(mirrored, "{what}: swapped {a} with {b}");
                        count[a / w] += 1;
                        count[b / w] += 1;
                    }
                    assert!(count.iter().all(|&c| c == 2), "{what}: a vector not in exactly two swaps");
                }
            }
        }
    }

    /// TODO 99 round 3: the whole mirror's swaps after its steps of four (`mirror_swap_whole!`'s second loop). A test op's chunk is whole 4
    /// KiB pages, a multiple of four vectors at every width, so that loop never runs there, nor in the test above (round 3's review).
    /// Chunks of 1 to 13 vectors run it for 1, 2 and 3 swaps, after none to three steps: each walk swaps the index loop's pairs in its
    /// order, and round trips. A chunk must be whole vectors: of `len` words at `w` lanes the walk swaps `len.div_ceil(w)` times, where the
    /// index loop swapped `len / w`, the last swap across the chunk's ends.
    #[test]
    fn a_whole_mirror_swaps_past_its_last_step() {
        for w in [2usize, 4, 8] {
            for vectors in 1..=13usize {
                // The chunk a line into its buffer, a line after it
                let (start, len) = (8, vectors * w);
                let total = start + len + 8;
                let mut buf = vec![u64x8::splat(0); total.div_ceil(8)];
                let base = buf.as_mut_ptr() as *mut u64;
                for i in 0..total {
                    unsafe { *base.add(i) = i as u64 };
                }
                let seen = std::cell::RefCell::new(Vec::new());
                macro_rules! record_swap {
                    ($t:ty, $a:expr, $b:expr) => {{
                        let (a, b): (*mut u64, *mut u64) = ($a, $b);
                        seen.borrow_mut().push((a.offset_from(base) as usize, b.offset_from(base) as usize));
                        mirror_swap_pair!($t, a, b);
                    }};
                }
                let chunk = MirrorChunk { ptr: base, start, end: start + len };
                unsafe {
                    match w {
                        2 => mirror_swap!(u64x2, 2, chunk, MirrorMode::Whole, record_swap),
                        4 => mirror_swap!(u64x4, 4, chunk, MirrorMode::Whole, record_swap),
                        _ => mirror_swap!(u64x8, 8, chunk, MirrorMode::Whole, record_swap),
                    }
                }
                let what = format!("{vectors} vectors of {w} words");
                assert_eq!(seen.into_inner(), index_swaps(MirrorMode::Whole, w, start, start + len), "{what}: not the index loop's swaps");
                for i in 0..total {
                    assert_eq!(unsafe { *base.add(i) }, i as u64, "{what}: word {i} moved");
                }
            }
        }
    }
}

#[cfg(test)]
mod l3_share {
    use super::*;

    /// The run's settings these tests set are the process's: held by each, as `cargo test` runs a crate's tests on threads of one process
    static RUN_SETTINGS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// An L3-sized extent is one L3 group's L3 over the run's threads in a group, calibrated or by CPUID: on an m8a.4xlarge-like CPU
    /// (two groups of 32 MiB, 8 threads in each) each of 16 threads gets 32 MiB / 8 x 0.5 = 2 MiB, not 32 MiB / 16 x 0.5 = 1 MiB. A test
    /// on fewer threads than a group runs shares among its own; before a session sets the groups, every thread shares one L3.
    #[test]
    fn an_l3_extent_is_one_groups_share() {
        let _settings = RUN_SETTINGS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        const MIB: usize = 1 << 20;
        let cache_info = CacheInfo { l3_cache: 32 * MIB, per_core_l2: MIB / 2, ..Default::default() };
        let l3 = CacheTarget::L3_DEFAULT;
        reset_run_settings();
        assert_eq!(l3.size_bytes(&cache_info, 16), MIB, "no session: all 16 share one L3");
        set_active_threads_per_l3(8);
        assert_eq!(l3.size_bytes(&cache_info, 16), 2 * MIB, "by CPUID");
        assert_eq!(l3.size_bytes(&cache_info, 4), 4 * MIB, "a test on 4 threads");
        assert_eq!(l3.name_with_context(16, false), "L3/8/2");
        let mut cal = crate::calibration::CalibrationResults::new(crate::calibration::CpuSignature::default());
        cal.add_tier_result(crate::calibration::TierCalibrationResult {
            tier: crate::calibration::CacheTier::L3,
            optimal_size: 24 * MIB,
            median_latency_ns: 30.0,
            spread_ratio: 1.1,
            probes_attempted: 1,
            converged: true,
            fallback_used: false,
        });
        set_calibration_data(Some(cal));
        assert_eq!(l3.size_bytes(&cache_info, 16), 24 * MIB / 8 / 2, "calibrated");
        // Never inside the thread's L2 (CPUID's 512 KiB, none calibrated): 24 MiB over 8 at a tenth is under it
        assert_eq!(CacheTarget::L3 { scale: 0.1 }.size_bytes(&cache_info, 16), MIB / 2 + 64 * 1024, "the floor");
        assert_eq!(l3.name_with_context(16, false), "L3(8)/2 [cal]");
        // With anchor C the L3 doesn't split evenly (doc/extent_chunk_modes.md): A 24 MiB, C 6 MiB with 8 sharing, so a thread of 8 in its
        // group reaches C's 6 MiB, and the default half of it is 3 MiB, where 24 MiB over 8 at a half would be 1.5 MiB
        let mut cal = (*get_calibration_data().expect("set above")).clone();
        cal.shared = Some(crate::calibration::SharedReach {
            l1_smt: None,
            l2_smt: None,
            l3_loaded: Some(6 * MIB),
            l3_loaded_ns: 40.0,
            l3_sharers: 8,
            os_l3_groups: true,
        });
        set_calibration_data(Some(cal));
        let curve = l3.size_bytes(&cache_info, 16);
        assert!(curve.abs_diff(3 * MIB) <= 2, "on the curve: {curve}");
        reset_run_settings();
    }

    /// TODO 119: a calibrated DRAM extent is a multiple of the larger of CPUID's L3 and the calibrated L3 edge: the Xeon 6975P-C's edge,
    /// 19.3 MiB of its 480 MiB, made `DRAM*4` 77 MiB, which four threads' L3 held; now 1.875 GiB. A desktop's edge below its L3, the
    /// L3's; an edge past it, the edge's, labelled `[cal]`
    #[test]
    fn a_dram_extent_is_past_the_l3_whatever_the_calibrated_edge() {
        let _settings = RUN_SETTINGS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        const MIB: usize = 1 << 20;
        reset_run_settings();
        let calibrated = |l3_edge: usize| {
            let mut cal = crate::calibration::CalibrationResults::new(crate::calibration::CpuSignature::default());
            // A partial calibration has an L3 edge even when its DRAM probe was skipped.
            cal.add_tier_result(crate::calibration::TierCalibrationResult {
                tier: crate::calibration::CacheTier::L3,
                optimal_size: l3_edge,
                median_latency_ns: 30.0,
                spread_ratio: 1.1,
                probes_attempted: 1,
                converged: true,
                fallback_used: false,
            });
            set_calibration_data(Some(cal));
        };
        let xeon = CacheInfo { l3_cache: 480 * MIB, ..Default::default() };
        calibrated(20_221_726);
        assert_eq!(CacheTarget::DRAM_DEFAULT.size_bytes(&xeon, 4), 1920 * MIB, "4 of CPUID's 480 MiB, not of the 19.3 MiB edge");
        let desktop = CacheInfo { l3_cache: 16 * MIB, ..Default::default() };
        calibrated(11_410_029);
        assert_eq!(CacheTarget::DRAM_DEFAULT.size_bytes(&desktop, 6), 64 * MIB, "petz007: 4 of its 16 MiB L3");
        calibrated(40 * MIB);
        assert_eq!(CacheTarget::DRAM_DEFAULT.size_bytes(&desktop, 6), 160 * MIB, "an edge past CPUID's L3, the edge's");
        // The label says which: an edge past any CPU's L3 is the calibration's, one under any isn't
        calibrated(1 << 40);
        assert_eq!(CacheTarget::DRAM_DEFAULT.name_with_context(6, false), "DRAM*4 [cal]");
        calibrated(MIB);
        assert_eq!(CacheTarget::DRAM_DEFAULT.name_with_context(6, false), "DRAM*4");
        set_calibration_data(None);
        reset_run_settings();
    }

    /// A DRAM-sized extent is one L3 group's L3 times its scale, not every L3's, whatever the threads: on two groups of 32 MiB, `DRAM*4`
    /// is 128 MiB a thread
    #[test]
    fn a_dram_extent_is_one_groups_l3_times_its_scale() {
        let _settings = RUN_SETTINGS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        const MIB: usize = 1 << 20;
        let cache_info = CacheInfo { l3_cache: 32 * MIB, ..Default::default() };
        reset_run_settings();
        for per_l3 in [1, 8, 16] {
            set_active_threads_per_l3(per_l3);
            assert_eq!(CacheTarget::DRAM_DEFAULT.size_bytes(&cache_info, 16), 128 * MIB, "{per_l3} a group");
        }
        reset_run_settings();
    }
}
