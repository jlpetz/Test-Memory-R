use std::collections::HashMap;
use std::fs;

use serde::{Deserialize, Serialize};

use crate::ErrorMode;
use crate::constants::{BYTES_PER_MIB, gib_to_bytes};
use crate::memory::allocation_strategy::{AllocationMode, EnhancedMemoryStrategy, ReserveAmount, RoundDirection, ShareRounding};
use crate::memory::allocator::{BlockSizing, DEFAULT_LARGE_CHUNK, PageSizeLevel};
use crate::runner::TestSuiteTiming;
use crate::tests::{CacheTarget, ChunkMode, ExtentMode, TestMemoryConfig, TestTiming, parse_size_string};

// Application constants
pub const APP_NAME: &str = "Test Memory R";
pub const APP_SHORT_NAME: &str = "TMR";
pub const APP_VERSION: &str = crate::BUILD.version;
pub const CONFIG_VERSION: &str = "2.0";

// Modern JSON configuration format v2.0 (simplified)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModernConfig {
    pub config_format_version: String,
    pub application_name: String,
    pub metadata: ConfigMetadata,
    pub system: SystemConfig,
    pub test_sequence: Vec<TestConfig>,
    /// What one cycle runs, as test `id`s in order; an id may repeat (TODO 74). Unset is every enabled test once, in file order. A disabled
    /// test listed here is skipped.
    #[serde(default)]
    pub cycle_order: Option<Vec<String>>,
    pub legacy_metadata: Option<LegacyMetadata>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyMetadata {
    pub tm5_cycles: u32,
    pub tm5_time_percent: u32,
    /// Memory channel count from TM5 .cfg (default 2). Used in stride formula.
    #[serde(default = "default_channels")]
    pub tm5_channels: u32,
    /// The `.cfg`'s Testing Window Size and Lock Memory Granularity (MiB): they size block codes 0-3 and cap larger blocks, nothing else
    /// (TODO 76). Shown in the plan.
    #[serde(default)]
    pub tm5_window_mb: u32,
    #[serde(default)]
    pub tm5_lock_mb: u32,
    /// The `.cfg`'s Interleave Type (TM5: 0-1, default 1): 0 walks each SimpleTest as TM5's 128-bit mode does (`interleave_0_walk`)
    #[serde(default = "default_interleave_type")]
    pub tm5_interleave_type: u32,
}

/// The original SimpleTest fields, retained only for import reporting. They never supply a native generator's inputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tm5PatternSource {
    pub mode: u32,
    pub param0: u64,
    pub param1: u64,
    /// Parameter spellings from the .cfg, including wide values. Older exports have only the numeric fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<[String; 2]>,
    /// This import selected TM5's 32-bit parameter arithmetic. The source spelling and number still describe the original .cfg.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_inputs: bool,
}

fn default_channels() -> u32 {
    2
}

fn default_interleave_type() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigMetadata {
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: Option<String>,
    pub created: Option<String>,
    pub tested_with_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SystemConfig {
    pub memory_strategy: MemoryStrategyConfig,
    pub cpu_config: CpuConfig,
    pub error_mode: String,
    pub timing: TimingConfig,
    pub large_pages: bool,
    #[serde(default)]
    pub cpu_pinning: CpuPinningConfig,
    #[serde(default)]
    pub memory_allocation: MemoryAllocationConfig,
    /// TM5-style stride multiplier (default 2): `channels * parameter` lines between visits. This does not determine the controller's
    /// channel mapping. Explicit `period_lines` is independent of it (TODO 126).
    #[serde(default = "default_channels")]
    pub channels: u32,
    /// The seal (TODO 74, `seal.rs`): `"tmr"` (the default), `"tm5"`, or `"off"` to run without it. The mirror tests' data is the seal
    /// pattern either way.
    #[serde(default)]
    pub seal: Option<String>,
    /// What the run records (`record=`, TODO 105): `"full"` (the default), `"compact"` or `"off"`
    #[serde(default)]
    pub record: Option<String>,
    /// Enable whole-run live history for a recorded suite. When absent, use the saved application preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_keep: Option<crate::live_history::Retention>,
    /// The seal kernels' SIMD width: `"auto"` (this machine's `--calibrate-seal` width, else the seal's rule, 256 with AVX2), `"128"`,
    /// `"256"`, `"512"`; unset, `width`'s when that is set, else `"auto"`.
    #[serde(default)]
    pub seal_width: Option<String>,
    /// The SIMD width of every test that picks its width at run time, and of the seal unless `seal_width` sets its own (TODO 99,
    /// `crate::simd::Width`): `"auto"` (the default, the widest the CPU has), `"128"`, `"256"`, `"512"`; `width=` overrides it.
    #[serde(default)]
    pub width: Option<String>,
    /// Worker priority override for this plan. Without an override, runs use the saved worker priority (above normal by default).
    #[serde(default)]
    pub thread_priority: Option<String>,
}

// The CPU selection's settings (`cpu_selection`, TODO 108): the cores ranked, `skip_spec` leaving some out, then `cpus=` (the
// `cpu_config`'s share) from the front of the rest, or by core number at `stride_spec`'s spacing when it is given. `cpus=` percentages
// are relative to the cores left, so any value <= 100% is always valid: that keeps configs portable across 4/6/8/16-core machines.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CpuPinningConfig {
    pub enable_pinning: bool,
    /// Read by nothing: `skip_spec` decides (TODO 108). Kept so the JSON configs that have it still load.
    #[serde(default = "default_cpus_to_skip")]
    pub cpus_to_skip: usize,
    #[serde(default = "default_avoid_smt_doubling")]
    pub avoid_smt_doubling: bool,
    /// `skip-cores=`: "N" (the last N cores in the order) | "N%" (a share of the cores, from the end) | "A-B" (the cores numbered A-B).
    #[serde(default = "default_skip_spec")]
    pub skip_spec: String,
    /// `cpu-stride=`, when given: the cores by number, spaced "1" (packed) | "N" (every Nth) | "even" (spread over them); unset, the
    /// ranked order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stride_spec: Option<String>,
}

fn default_cpus_to_skip() -> usize {
    1
}
fn default_avoid_smt_doubling() -> bool {
    false
}
fn default_skip_spec() -> String {
    "1".to_string()
}

// Define MemoryAllocationConfig
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryAllocationConfig {
    // Page size constraints (using your existing system)
    #[serde(default = "default_min_page_size")]
    pub min_page_size: String, // "reg-lock" (the default), "reg-page", "large", "huge" (`allocator::PAGE_SETTINGS`)

    #[serde(default = "default_max_page_size")]
    pub max_page_size: String, // as `min_page_size`; "huge" the default

    // Block sizes, checked by `block_sizing` (see `BlockSizing`). Sizes as `parse_size_string`.
    #[serde(default = "default_huge_chunk")]
    pub huge_chunk: String, // `hugechunk`: first size of each 1 GiB-page request
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub large_chunk: Option<String>, // `largechunk`: first size of each 2 MiB-page request; unset = 128 MiB
    #[serde(default = "default_large_floor")]
    pub large_floor: String, // `largefloor`: smallest 2 MiB-page request

    // Per-thread share rounding before any allocator runs, checked by `share_rounding`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_round_step: Option<String>, // `blkroundtarget`: unset follows the allocation floor and minimum page size
    #[serde(default = "default_share_round")]
    pub share_round: String, // `blkround`: "up", "down", "nearest"
}

/// Large pages, and locked 4 KiB pages where they run short (TODO 131)
fn default_min_page_size() -> String {
    crate::memory::allocator::RegularPages::Locked.label().to_string()
}
fn default_max_page_size() -> String {
    "huge".to_string()
}
fn default_huge_chunk() -> String {
    "1GiB".to_string()
}
fn default_large_floor() -> String {
    "16MiB".to_string()
}
fn default_share_round() -> String {
    "up".to_string()
}

impl Default for MemoryAllocationConfig {
    fn default() -> Self {
        Self {
            min_page_size: default_min_page_size(),
            max_page_size: default_max_page_size(),
            huge_chunk: default_huge_chunk(),
            large_chunk: None,
            large_floor: default_large_floor(),
            share_round_step: None,
            share_round: default_share_round(),
        }
    }
}

impl MemoryAllocationConfig {
    /// The command-line keys `set_block_param` takes.
    pub const BLOCK_PARAMS: [&'static str; 5] = ["hugechunk", "largechunk", "largefloor", "blkroundtarget", "blkround"];

    /// Sets the field a `BLOCK_PARAMS` key names. Returns false for any other key.
    pub fn set_block_param(&mut self, key: &str, value: &str) -> bool {
        match key {
            "hugechunk" => self.huge_chunk = value.to_string(),
            "largechunk" => self.large_chunk = Some(value.to_string()),
            "largefloor" => self.large_floor = value.to_string(),
            "blkroundtarget" => self.share_round_step = Some(value.to_string()),
            "blkround" => self.share_round = value.to_string(),
            _ => return false,
        }
        true
    }

    /// `hugechunk`, `largechunk` and `largefloor`, parsed and checked. An unset `largechunk` is `DEFAULT_LARGE_CHUNK`, never below
    /// `largefloor`.
    pub fn block_sizing(&self) -> Result<BlockSizing, String> {
        let size = |key: &str, value: &str| parse_size_string(value).map_err(|e| format!("{key}={value}: {e}"));
        let large_floor = size("largefloor", &self.large_floor)?;
        let large_chunk = match &self.large_chunk {
            Some(value) => size("largechunk", value)?,
            None => DEFAULT_LARGE_CHUNK.max(large_floor),
        };
        BlockSizing::new(size("hugechunk", &self.huge_chunk)?, large_chunk, large_floor)
    }

    /// `blkroundtarget` and `blkround`, parsed and checked. The step must be a multiple of `largefloor`, so the smallest request can fill a
    /// share exactly, and no bigger than the largest request (`hugechunk` or `largechunk`). With no explicit step, use the smallest
    /// permitted allocation. Huge-page-only shares and their fallback steps must also be whole 1 GiB pages.
    pub fn share_rounding(&self) -> Result<ShareRounding, String> {
        self.block_and_share_sizing().map(|(_, rounding)| rounding)
    }

    pub(crate) fn block_and_share_sizing(&self) -> Result<(BlockSizing, ShareRounding), String> {
        let (sizing, mut rounding) = self.configured_sizing()?;
        let huge_only = PageSizeLevel::from_config_str(&self.min_page_size) == PageSizeLevel::Huge
            && PageSizeLevel::from_config_str(&self.max_page_size) == PageSizeLevel::Huge;
        if huge_only {
            let page = PageSizeLevel::Huge.bytes() as u64;
            if let Some(value) = &self.share_round_step
                && !rounding.step_bytes.is_multiple_of(page)
            {
                return Err(format!(
                    "blkroundtarget={value} cannot be used with minpage=huge maxpage=huge. \
                     Choose a whole multiple of 1 GiB, or omit blkroundtarget to use 1 GiB."
                ));
            }
            rounding.step_bytes = rounding.step_bytes.max(page);
            rounding.floor_bytes = page;
        }
        Ok((sizing, rounding))
    }

    /// Validate block sizes and rounding independently of the page range. A manifest can override an embedded plan's page policy.
    pub(crate) fn configured_sizing(&self) -> Result<(BlockSizing, ShareRounding), String> {
        let sizing = self.block_sizing()?;
        let step = match &self.share_round_step {
            Some(value) => parse_size_string(value).map_err(|e| format!("blkroundtarget={value}: {e}"))?,
            None => sizing.large_floor,
        };
        let mib = |b: usize| b / BYTES_PER_MIB as usize;
        let top = sizing.largest_request();
        if step < sizing.large_floor || !step.is_multiple_of(sizing.large_floor) || step > top {
            return Err(format!(
                "blkroundtarget={} MiB must be a multiple of largefloor ({} MiB) and at most the largest request, hugechunk or largechunk ({} MiB)",
                mib(step),
                mib(sizing.large_floor),
                mib(top)
            ));
        }
        let direction: RoundDirection = self.share_round.parse()?;
        Ok((sizing, ShareRounding { step_bytes: step as u64, direction, floor_bytes: sizing.large_floor as u64 }))
    }
}

impl Default for CpuPinningConfig {
    fn default() -> Self {
        Self { enable_pinning: true, cpus_to_skip: 1, avoid_smt_doubling: false, skip_spec: default_skip_spec(), stride_spec: None }
    }
}

impl ExtentSpec {
    pub fn full_allocation() -> Self {
        ExtentSpec { mode: "full_allocation".to_string(), ..Default::default() }
    }
    pub fn cache_total(fraction: f64) -> Self {
        ExtentSpec { mode: "cache_total".to_string(), fraction: Some(fraction), ..Default::default() }
    }
    pub fn absolute(size: &str) -> Self {
        ExtentSpec { mode: "absolute".to_string(), size: Some(size.to_string()), ..Default::default() }
    }
}

impl ChunkSpec {
    pub fn auto() -> Self {
        ChunkSpec { mode: "auto".to_string(), ..Default::default() }
    }
    pub fn absolute(size: &str) -> Self {
        ChunkSpec { mode: "absolute".to_string(), size: Some(size.to_string()), ..Default::default() }
    }
    /// A TM5 block code 0-3 over a `.cfg` window of `window_mb`: see `ChunkMode::Tm5Block`.
    pub fn tm5_block(window_mb: u64, divisor: u32, granularity_mb: u64) -> Self {
        ChunkSpec {
            mode: "tm5_block".to_string(),
            size: Some(format!("{window_mb}MiB")),
            divisor: Some(divisor),
            granularity: Some(format!("{granularity_mb}MiB")),
            ..Default::default()
        }
    }
}

/// Per-chunk repetition for one test: its own `verify_reps` / `write_read_cycles` / `test_reps` when set, else the test's default.
/// SimpleTest defaults to TM5's loop at 100 % / 100 %: 4 x (1 fill + 5 verifies) per chunk (`mtests0.asm` ST_Check :298-308).
fn apply_repetition(test: &TestConfig, config: &mut TestMemoryConfig) {
    let simple = test.function.starts_with("Mem-SimpleV2") || test.function == "Mem-Simple" || test.function == "SimpleTest";
    if simple {
        config.verify_reps = 5;
        config.write_read_cycles = 4;
    } else if test.function == "Mem-Sequence" {
        // Two runs: `W 5R`'s P, then its ~P, as SimpleTest's pairs
        config.write_read_cycles = 2;
    } else if test.function.starts_with("Mem-SimpleNT") {
        // SimpleTest's four rounds; it runs one write and one verify a round whatever the knobs say
        config.write_read_cycles = 4;
    }
    if let Some(reps) = test.verify_reps {
        config.verify_reps = reps;
    }
    if let Some(cycles) = test.write_read_cycles {
        config.write_read_cycles = cycles;
    }
    if let Some(reps) = test.test_reps {
        config.test_reps = reps;
    }
}

/// Mem-Sequence's `sequence` and `order`, on it alone. A strided step needs `parameter` or explicit geometry; a write no read checks is
/// allowed (write stress), with a warning.
fn parse_sequence(test: &TestConfig, config: &TestMemoryConfig) -> Result<Option<crate::sequence::Sequence>, String> {
    if test.function != "Mem-Sequence" {
        if test.sequence.is_some() || test.order.is_some() {
            return Err("only Mem-Sequence reads \"sequence\" and \"order\"".to_string());
        }
        return Ok(None);
    }
    let order = match test.order.as_deref() {
        None => crate::sequence::Order::Forward,
        Some(o) => crate::sequence::Order::parse(o).ok_or_else(|| format!("order '{o}': forward, reverse, random or stride"))?,
    };
    let sequence = match test.sequence.as_deref() {
        None => crate::sequence::Sequence::default().with_order(order),
        Some(text) => crate::sequence::Sequence::parse(text, order)?,
    };
    check_sequence(&sequence, config)?;
    Ok(Some(sequence))
}

/// A sequence's needs of its test: the stride, if a step walks it. Warns of writes no read checks.
pub fn check_sequence(sequence: &crate::sequence::Sequence, config: &TestMemoryConfig) -> Result<(), String> {
    // A stride of 0 (parameter 1 on one channel) is TM5's jump 0: in order, as SimpleTest's
    let stride = config.parameter_context.as_ref().and_then(|c| c.stride_elements);
    if sequence.strides() && stride.is_none() {
        return Err(format!(
            "'{}' walks a stride, which needs \"period_lines\" or the test's \"parameter\" (the legacy stride is channels x \
            parameter - 1 lines), so a config entry",
            sequence.name()
        ));
    }
    if !sequence.strides() && config.parameter_context.as_ref().is_some_and(|c| c.access.is_some()) {
        return Err("\"period_lines\" requires a strided pass in Mem-Sequence".to_string());
    }
    if sequence.unread_writes() {
        log::warn!(
            "Mem-Sequence '{}': some writes are never read back (two writes in a row, or a write last), so \
            they stress the bus but find nothing",
            sequence.name()
        );
    }
    Ok(())
}

/// The numbered mode a Bench pair's name gives: 30 for `Bench-Init-TMR-30` or `Bench-Verify-TMR-30`, 2 for `Bench-Init-TM5-2`.
fn bench_mode(function: &str) -> Option<u32> {
    let rest = function.strip_prefix("Bench-Init-").or_else(|| function.strip_prefix("Bench-Verify-"))?;
    let n = rest.strip_prefix("TM5-").or_else(|| rest.strip_prefix("TMR-"))?.parse().ok()?;
    crate::pattern_gen::MODES.contains(&n).then_some(n)
}

/// The most any repetition knob may be: a `.cfg`'s `Time (%)` gives at most a few hundred.
const MAX_REPS: u32 = 10_000;

/// The repetition knobs as the test reads them must make it test something (the audit's verification-free settings): a correctness test
/// with no verify reports nothing, and one with no rounds neither writes nor verifies. Explicit write-only and read-only roles stay valid:
/// the Bench pairs set their own, and a SimpleTest with `test_reps` 0 verifies the fill. A knob the test doesn't read is reported, not
/// refused.
fn validate_repetition(test: &TestConfig, config: &TestMemoryConfig) -> Result<(), String> {
    let f = test.function.as_str();
    let (simple, mirror) = (f.starts_with("Mem-SimpleV2") || f == "Mem-Simple" || f == "SimpleTest", f.starts_with("Mem-MirrorV2"));
    // `run_phased_test` reads write_read_cycles; only SimpleV2 and MirrorV2 pass it the other two
    let native_bench = crate::tests::native_bench_tests().iter().any(|(init, verify, _, _)| f == *init || f == *verify);
    let rounds = simple
        || mirror
        || f.starts_with("Mem-SimpleNT")
        || f == "Seal-Check"
        || f == "Mem-Sequence"
        || (f.starts_with("Bench-") && !native_bench);
    for (name, set, value, read) in [
        ("verify_reps", test.verify_reps.is_some(), config.verify_reps, simple || mirror),
        ("test_reps", test.test_reps.is_some(), config.test_reps, simple || mirror),
        ("write_read_cycles", test.write_read_cycles.is_some(), config.write_read_cycles, rounds),
    ] {
        if read && value > MAX_REPS {
            return Err(format!("{name} {value} is above {MAX_REPS}"));
        }
        if set && !read {
            log::warn!("{f} doesn't read {name}; its {value} has no effect");
        }
    }
    if (simple || mirror) && config.verify_reps == 0 {
        return Err("verify_reps 0 never verifies: a correctness test must check what it writes".to_string());
    }
    if rounds && config.write_read_cycles == 0 {
        return Err("write_read_cycles 0 runs no rounds: the test would neither write nor verify".to_string());
    }
    if mirror && config.test_reps == 0 {
        return Err("test_reps 0 never mirrors: the test would only check the seal".to_string());
    }
    if simple && config.test_reps == 0 && matches!(config.pattern_mode, Some(0 | 1 | 2 | 20 | 30)) {
        return Err(format!(
            "test_reps 0 verifies the fill alone, but pattern_mode {} keys its image by the cycle, which \
            the fill and the verifies don't share, so every word would fail; use a native program, or mode 10, 11 or 13",
            config.pattern_mode.unwrap_or(0)
        ));
    }
    Ok(())
}

/// Convert a ExtentSpec into a runtime ExtentMode. Returns Err with a human-readable reason on malformed input. Mode names are
/// case-insensitive.
pub fn spec_to_extent_mode(spec: &ExtentSpec) -> Result<ExtentMode, String> {
    match spec.mode.to_ascii_lowercase().as_str() {
        "full_allocation" | "full-allocation" | "full" => Ok(ExtentMode::FullAllocation),
        "cache" => {
            let target_str = spec
                .target
                .as_deref()
                .ok_or_else(|| "extent mode 'cache' requires 'target' field (e.g. \"L3/2\", \"DRAM*4\")".to_string())?;
            let target = CacheTarget::parse(target_str).ok_or_else(|| {
                format!(
                    "invalid cache target '{}' (L1, L2, L3, DRAM or DRAM-FULL, optionally /N or *N with a scale of 0.01-100)",
                    target_str
                )
            })?;
            Ok(ExtentMode::Cache { target })
        }
        "cache_total" | "cache-total" => {
            let fraction = spec.fraction.ok_or_else(|| "extent mode 'cache_total' requires 'fraction' field".to_string())?;
            if fraction <= 0.0 {
                return Err(format!("cache_total fraction must be > 0 (got {})", fraction));
            }
            Ok(ExtentMode::CacheTotal { fraction })
        }
        "absolute" => {
            let size_str = spec
                .size
                .as_deref()
                .ok_or_else(|| "extent mode 'absolute' requires 'size' field (e.g. \"880MB\", \"4GiB\")".to_string())?;
            let size_bytes = parse_size_string(size_str)?;
            if size_bytes == 0 {
                return Err("extent size must be above 0".to_string());
            }
            Ok(ExtentMode::Absolute { size_bytes })
        }
        other => Err(format!("unknown extent mode '{}'; valid: full_allocation, cache, cache_total, absolute", other)),
    }
}

/// Convert a ChunkSpec into a runtime ChunkMode. Same conventions as spec_to_extent_mode.
pub fn spec_to_chunk_mode(spec: &ChunkSpec) -> Result<ChunkMode, String> {
    match spec.mode.to_ascii_lowercase().as_str() {
        "auto" => Ok(ChunkMode::Auto),
        "whole" => Ok(ChunkMode::Whole),
        "cache" => {
            let target_str = spec
                .target
                .as_deref()
                .ok_or_else(|| "chunk mode 'cache' requires 'target' field (e.g. \"L3/2\", \"DRAM*4\")".to_string())?;
            let target = CacheTarget::parse(target_str).ok_or_else(|| {
                format!(
                    "invalid cache target '{}' (L1, L2, L3, DRAM or DRAM-FULL, optionally /N or *N with a scale of 0.01-100)",
                    target_str
                )
            })?;
            Ok(ChunkMode::Cache { target })
        }
        "cache_total" | "cache-total" => {
            let fraction = spec.fraction.ok_or_else(|| "chunk mode 'cache_total' requires 'fraction' field".to_string())?;
            if fraction <= 0.0 {
                return Err(format!("cache_total fraction must be > 0 (got {})", fraction));
            }
            Ok(ChunkMode::CacheTotal { fraction })
        }
        "absolute" => {
            let size_str =
                spec.size.as_deref().ok_or_else(|| "chunk mode 'absolute' requires 'size' field (e.g. \"16MB\", \"64KiB\")".to_string())?;
            let size_bytes = parse_size_string(size_str)?;
            if size_bytes == 0 {
                return Err("chunk size must be above 0".to_string());
            }
            Ok(ChunkMode::Absolute { size_bytes })
        }
        "tm5_block" => {
            let size = |field: &Option<String>, name: &str| -> Result<usize, String> {
                let text = field.as_deref().ok_or_else(|| format!("chunk mode 'tm5_block' requires '{name}'"))?;
                match parse_size_string(text)? {
                    0 => Err(format!("tm5_block {name} must be above 0")),
                    bytes => Ok(bytes),
                }
            };
            let divisor = spec.divisor.ok_or_else(|| "chunk mode 'tm5_block' requires 'divisor' (a TM5 code + 1, 1-4)".to_string())?;
            if !(1..=4).contains(&divisor) {
                return Err(format!("tm5_block divisor must be 1-4 (got {divisor})"));
            }
            Ok(ChunkMode::Tm5Block { window: size(&spec.size, "size")?, divisor, granularity: size(&spec.granularity, "granularity")? })
        }
        other => Err(format!("unknown chunk mode '{}'; valid: auto, whole, cache, cache_total, absolute, tm5_block", other)),
    }
}

/// Extent specification — nested JSON shape: `{ "mode": "...", ... }`.
/// See `doc/extent_chunk_modes.md` for full syntax.
///
/// Modes:
/// - `full_allocation` — use entire per-thread allocation (no other fields needed)
/// - `cache` — tier-aware sizing; requires `target` (e.g. `"L3/2"`, `"DRAM*4"`)
/// - `cache_total` — coarse `(every core's L1d+L1i+L2, one L3) × fraction`; requires `fraction`
/// - `absolute` — hard byte size; requires `size` (string like `"880MB"`, `"4GiB"`)
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ExtentSpec {
    pub mode: String,
    /// CacheTarget string for `cache` mode (e.g. `"L3/2"`, `"DRAM*4"`).
    #[serde(default)]
    pub target: Option<String>,
    /// Fraction for `cache_total` mode.
    #[serde(default)]
    pub fraction: Option<f64>,
    /// Size string for `absolute` mode (`"880MB"`, `"4GiB"`, etc.).
    #[serde(default)]
    pub size: Option<String>,
}

/// Chunk specification — same nested shape as ExtentSpec.
///
/// Modes:
/// - `auto` — per-test heuristic
/// - `whole` — one chunk, the whole extent
/// - `cache` — tier-aware; requires `target`
/// - `cache_total` — coarse cache fraction; requires `fraction`
/// - `absolute` — hard byte size; requires `size`
/// - `tm5_block` — a TM5 block code 0-3 (what a `.cfg` import makes): the smaller of `size` (the `.cfg`'s Testing Window Size) and the
///   extent, / `divisor`; divisors 2-4 floor to `granularity`, while divisor 1 keeps the whole size
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ChunkSpec {
    pub mode: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub fraction: Option<f64>,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divisor: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granularity: Option<String>,
}

// Simplified memory strategy configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryStrategyConfig {
    // Stage 1: Allocation strategy
    pub allocation_mode: String,      // "max_available", "percentage_reserve", "fixed_reserve"
    pub reserve_mb: Option<u32>,      // For max_available mode
    pub reserve_percent: Option<f64>, // For percentage_reserve mode
    pub reserve_gib: Option<f64>,     // For fixed_reserve mode

    /// Default extent spec — applied when a test does not override it.
    pub default_extent: ExtentSpec,
    /// Default chunk spec — applied when a test does not override it.
    pub default_chunk: ChunkSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimingConfig {
    // Global test suite timing
    pub global_cycles: Option<u32>,
    pub global_duration_secs: Option<u32>,

    // Default per-test timing (can be overridden per test)
    pub default_test_cycles: Option<u32>,
    pub default_test_duration_secs: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CpuConfig {
    #[serde(rename = "type")]
    pub cpu_type: String, // "threads", "cores"
    pub usage_percent: u32, // 1-100
    /// An absolute count instead of `usage_percent`, subject to the same available-CPU limit as `cpus=N`. TM5's nonzero Cores imports here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}

impl SystemConfig {
    pub(crate) fn cpu_settings(&self) -> crate::cpu_selection::CpuSettings {
        crate::cpu_selection::CpuSettings {
            cpu_type: self.cpu_config.cpu_type.clone(),
            cpus: self.cpu_config.cpus(),
            pinning: self.cpu_pinning.clone(),
        }
    }
}

impl CpuConfig {
    /// The config's CPU request, before a command-line `cpus=` override.
    pub(crate) fn cpus(&self) -> String {
        self.count.map_or_else(|| format!("{}%", self.usage_percent), |count| count.to_string())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestConfig {
    /// The name `cycle_order` lists this test by; unique in the config (TODO 74). A TM5 import gives each `[TestN]` the id `"N"`.
    #[serde(default)]
    pub id: Option<String>,
    pub enabled: bool,
    pub function: String,
    /// A Bench-Init writes its own image. A dependent Bench-Verify needs the matching producer in this local cycle.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_init: bool,
    /// `false` runs this correctness test without the seal around its chunks (TODO 74). Bandwidth, latency, Bench and Mem-Random tests
    /// never take it.
    #[serde(default)]
    pub seal: Option<bool>,

    // Per-test timing overrides
    pub cycles: Option<u32>,
    pub duration_secs: Option<u32>,
    pub min_duration_secs: Option<u32>,

    /// Per-test extent spec override. Same shape as `system.memory_strategy.default_extent`.
    #[serde(default)]
    pub extent: Option<ExtentSpec>,
    /// Per-test chunk spec override. Same shape as `system.memory_strategy.default_chunk`.
    #[serde(default)]
    pub chunk: Option<ChunkSpec>,

    /// Flush each chunk out of cache (CLFLUSHOPT + MFENCE) between the write and verify phases, so the verify round-trips through DRAM
    /// instead of reading the just-written cached copy (#59). Defaults to false. Only meaningful where the extent/chunk would otherwise
    /// stay cache-resident — at large chunks natural eviction already forces DRAM reads, so enabling it there costs bandwidth without
    /// changing what is tested.
    #[serde(default)]
    pub flush_before_verify: Option<bool>,

    // TMR-native test parameters (each used by specific tests, see doc/test_parameters.md)
    pub stride_patterns: Option<u32>, // CacheBust: number of interleaved stride pattern variants
    pub rng_sequences: Option<u32>,   // RandomTorture: number of independent RNG sequences
    pub subdivisions: Option<u32>,    // StrideAccess: number of chunk subdivisions
    pub copy_directions: Option<u32>, // BlockMove: number of copy direction patterns
    /// Mem-MirrorV2-*: `"whole"` (the default), `"subblocks:2"`, `"subblocks:4"` or `"jump:N"` (`MirrorMode`). Mirror tests take this, not
    /// `parameter`.
    #[serde(default)]
    pub mirror: Option<MirrorMode>,
    /// Mem-Refresh*: how long a pass waits between its write and its check, in milliseconds (TODO 112: once a pass, not a chunk). Unset is
    /// 500 (`tests::REFRESH_WAIT_MS`). A bit fade is minutes of it. Another test doesn't read it, and says so (`validate_repetition`'s rule
    /// for a knob the test doesn't read).
    #[serde(default)]
    pub wait_ms: Option<u64>,
    /// Mem-TileTransform: patterns a set, 16 (the built-in set, the default), 32 or 64: a group of that many KiB holds each once (TODO 102).
    #[serde(default)]
    pub tile_patterns: Option<u32>,
    /// Mem-TileTransform: extra multiplies a tile in its check, 0 (the default) to 65534: the matrix unit's load, every product checked
    /// (TODO 102).
    #[serde(default)]
    pub tile_load: Option<u32>,
    /// The page exchange's tests: whose tiles a thread claims, `any` (every thread's, the default), `node` (its own node's threads') or
    /// `cross` (the other nodes', so every claim crosses a link) (TODO 28).
    #[serde(default)]
    pub exchange_share: Option<String>,
    /// The page exchange's tests: how a claim stores, `cached` (the copy's and the invert's default, as GSAT's) or `nt` (the rewrite's)
    /// (TODO 28).
    #[serde(default)]
    pub exchange_stores: Option<String>,
    /// Mem-PageExchange: the share of its threads that invert while the rest copy, in percent, 0 (the default) to 100: GSAT's copy and
    /// invert threads at once (TODO 28).
    #[serde(default)]
    pub exchange_invert: Option<u32>,
    /// Mem-CoherenceStorm: the shared structures its threads bump bytes of, 1 to 4096, 2 by default (GSAT's `--cc_line_count`) (TODO 28).
    #[serde(default)]
    pub storm_lines: Option<u32>,
    /// Mem-CoherenceStorm: a thread's bumps between its checks, 1 to 16777216, 1000 by default (GSAT's `--cc_inc_count`) (TODO 28).
    #[serde(default)]
    pub storm_increments: Option<u32>,
    /// Lat-Turnaround-DRAM: its matched levels, comma-separated, each a share of the lower flat-out peak (`25%`) or MiB/s pinned
    /// (`8058`), 1 to 8 of them; `25%,50%,75%` by default (TODO 117, `loaded::Level`).
    #[serde(default)]
    pub load_levels: Option<String>,
    /// The loaded latency tests (Lat-Loaded-DRAM, Lat-Turnaround-DRAM): their ABBA pairs at each load, 1 to 50 (3 and 5 by default),
    /// and each window's timed length in ms, 10 to 60000 (1000 by default) (TODO 117).
    #[serde(default)]
    pub load_pairs: Option<u32>,
    #[serde(default)]
    pub load_window_ms: Option<u32>,
    /// The tests that take latency settings (TODO 119, `measure::Settings`: Lat-L1/L2/L3/DRAM/DRAMFull-Read, the `-Clean` ones and
    /// Lat-DRAM-NTStore-SFence): which threads measure, `"all"`, `"clean"` or a count; clean's target, a share (`"88%"`); which cores,
    /// `"ranked"`, `"performance"` or `"efficiency"`. Unset is the test's own (every thread; clean for the `-Clean` tests and the write);
    /// the command line's `latency-threads=`, `latency-hits=` and `latency-cores=` override them. Another test refuses them.
    #[serde(default)]
    pub latency_threads: Option<String>,
    #[serde(default)]
    pub latency_hits: Option<String>,
    #[serde(default)]
    pub latency_cores: Option<String>,

    // Per-chunk repetition: how long each chunk is worked (TODO 79 B2). Unset is the test's own default; loading a TM5 `.cfg` fills them
    // from `Time (%)`.
    #[serde(default)]
    pub verify_reps: Option<u32>, // Verify passes after each fill
    #[serde(default)]
    pub write_read_cycles: Option<u32>, // Fill + verify rounds per chunk
    #[serde(default)]
    pub test_reps: Option<u32>, // Test-op repetitions before verifying (MirrorMove: round trips)

    /// Mem-SimpleV2 and Mem-Sequence: the native pattern program (pattern spec v2, `crate::pattern`), family names in order, e.g.
    /// `["ident", "switch", "random", "switch"]`; each runs as a P/~P pair. Unset with no `pattern_mode` is the default program; a TM5
    /// import sets it from the `.cfg`'s mode.
    #[serde(default)]
    pub program: Option<Vec<String>>,

    /// Mem-Sequence: its passes, e.g. `"W 2R RW 2R@random"` (`crate::sequence`), and the order the steps that name none take (`forward`,
    /// `reverse`, `random` or `stride`). Unset: `W 5R`, forward. `write_read_cycles` is how many times the sequence runs a chunk.
    #[serde(default)]
    pub sequence: Option<String>,
    #[serde(default)]
    pub order: Option<String>,

    /// TMR's numbered pattern modes (pattern spec 1, `pattern_gen::MODES`): 0-2 TM5-derived; 10, 11, 13, 20 and 30 TMR's. A native family's
    /// number (`pattern::Family::number`) runs it alone.
    pub pattern_mode: Option<u32>,
    pub pattern_param0: Option<u64>,
    pub pattern_param1: Option<u64>,
    /// Original TM5 SimpleTest fields, independent of the effective program/mode above; survives exporting an import to JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tm5_pattern: Option<Tm5PatternSource>,
    pub parameter: Option<u32>, // Raw TM5 parameter — interpreted via TestParameterContext
    /// Explicit distance between visit starts in 64-byte lines, independent of `channels` (TODO 126).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_lines: Option<usize>,
    /// Adjacent lines per strided visit. Requires `period_lines`; defaults to one (TODO 126).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_lines: Option<usize>,
}

/// Explicit software access geometry, in 64-byte lines. It does not identify hardware channels or a DRAM transfer width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessGeometry {
    pub period_lines: usize,
    pub group_lines: usize,
}

impl AccessGeometry {
    // Leave room for a period beyond the allocation and the prefetch's wrap; reject overflow before allocating test memory.
    pub const MAX_PERIOD: usize = isize::MAX as usize / 128;

    pub fn new(period_lines: usize, group_lines: usize) -> Result<Self, String> {
        if period_lines == 0 || period_lines > Self::MAX_PERIOD {
            return Err(format!("\"period_lines\" must be 1 to {}", Self::MAX_PERIOD));
        }
        if !matches!(group_lines, 1 | 2 | 4 | 8 | 16) {
            return Err("\"group_lines\" supports 1, 2, 4, 8 or 16".to_string());
        }
        if period_lines < group_lines || !period_lines.is_multiple_of(group_lines) {
            return Err("\"period_lines\" must be at least \"group_lines\" and divisible by it".to_string());
        }
        Ok(Self { period_lines, group_lines })
    }
}

/// Grouped walks only have native kernels. Recheck after command-line pattern overrides too.
pub(crate) fn validate_access(config: &TestMemoryConfig) -> Result<(), String> {
    if let Some(access) = config.parameter_context.as_ref().and_then(|c| c.access) {
        AccessGeometry::new(access.period_lines, access.group_lines)?;
        if access.group_lines > 1 && config.native_program().is_none() {
            return Err("\"group_lines\" greater than 1 requires native patterns; numbered legacy modes have no grouped kernel".to_string());
        }
        if config.sequence.is_some() {
            check_sequence(&config.sequence(), config)?;
        }
    }
    Ok(())
}

fn explicit_access(test: &TestConfig) -> Result<Option<AccessGeometry>, String> {
    let Some(period) = test.period_lines else {
        return if test.group_lines.is_some() { Err("\"group_lines\" requires \"period_lines\"".to_string()) } else { Ok(None) };
    };
    if !(test.function.starts_with("Mem-SimpleV2") || matches!(test.function.as_str(), "SimpleTest" | "Mem-Simple" | "Mem-Sequence")) {
        return Err("only SimpleTest and Mem-Sequence read \"period_lines\" and \"group_lines\"".to_string());
    }
    if test.parameter.is_some() {
        return Err("use \"period_lines\" or \"parameter\", not both".to_string());
    }
    AccessGeometry::new(period, test.group_lines.unwrap_or(1)).map(Some)
}

/// How a Mem-MirrorV2 test walks each chunk (TODO 85). Written `whole`, `subblocks:N` or `jump:N` in JSON (`"mirror"`) and on the command
/// line (`mirror=`). Every mode is a round trip per test op: the two ends walk toward each other, swapping, and cross the middle, so each
/// pair is swapped twice and the chunk ends as it began (TM5 `MirrorMove_Check`/`MirrorMove128_Check`, `mtests0.asm` ~1159-1435,
/// ~1593-1676).
/// - `Whole`: one mirror over the chunk, one vector per step (TM5 MirrorMove, any Parameter but
///   2-4).
/// - `Subblocks(n)`, n = 2 or 4: the chunk in n equal parts, each mirrored, all n in lockstep (TM5 MirrorMove Parameter = n).
/// - `Jump(j)`: 128 B swaps every (j + 1) x 128 B, the jump capped at a quarter of the chunk, then again from 128 B further in, until every
///   128 B has been visited (TM5 MirrorMove128 Parameter = j).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MirrorMode {
    #[default]
    Whole,
    Subblocks(u32),
    Jump(u32),
}

impl MirrorMode {
    /// Why TM5's three-subblock mirror is refused: it is the one split that doesn't divide a 4 KiB-multiple chunk into vector-aligned
    /// parts.
    pub const THREE_SUBBLOCKS: &'static str = "three subblocks are not supported: a third of a \
        chunk isn't a whole number of vectors, and TM5 rounds each third down to 128 B and leaves \
        the tail unmirrored; no shipped TM5 config uses it";
}

impl std::str::FromStr for MirrorMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if s == "whole" {
            return Ok(MirrorMode::Whole);
        }
        if let Some(n) = s.strip_prefix("subblocks:") {
            return match n.parse::<u32>() {
                Ok(n @ (2 | 4)) => Ok(MirrorMode::Subblocks(n)),
                Ok(3) => Err(format!("mirror '{s}': {}. Use subblocks:2, subblocks:4 or whole", MirrorMode::THREE_SUBBLOCKS)),
                _ => Err(format!("mirror '{s}': subblocks:N takes 2 or 4")),
            };
        }
        if let Some(n) = s.strip_prefix("jump:") {
            return n
                .parse::<u32>()
                .map(MirrorMode::Jump)
                .map_err(|_| format!("mirror '{s}': jump:N takes a whole number of 128 B steps (0 or more)"));
        }
        Err(format!("mirror '{s}': use whole, subblocks:2, subblocks:4 or jump:N"))
    }
}

impl std::fmt::Display for MirrorMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MirrorMode::Whole => write!(f, "whole"),
            MirrorMode::Subblocks(n) => write!(f, "subblocks:{n}"),
            MirrorMode::Jump(j) => write!(f, "jump:{j}"),
        }
    }
}

impl Serialize for MirrorMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for MirrorMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// Correctly interpreted TM5 parameter context for v2 tests.
///
/// TM5's `Parameter` field means different things per test type:
/// - **SimpleTest**: stride in cache lines. TM5 formula: `Channels * Parameter - 1` cache lines. Converted to u64 elements:
///   `stride_cachelines * (cache_line_bytes / 8)`.
/// - **MirrorMove**, **MirrorMove128**: the importer turns it into a `MirrorMode`, which TMR's mirror tests take instead of `parameter`.
///
/// The v1 code incorrectly funneled all of these into a single field.
#[derive(Debug, Clone, Default)]
pub struct TestParameterContext {
    /// Explicit geometry. The legacy stride fields below carry its group-1 period too; `channels=` must not change it, but for
    /// `interleave_0`'s.
    pub access: Option<AccessGeometry>,
    /// A TM5 import's SimpleTest under Interleave Type 0: its walk follows the channels and the patterns (`interleave_0_walk`), so the
    /// command line's `channels=` and `pattern-mode=` pick it again
    pub interleave_0: bool,
    /// Raw TM5 parameter value, preserved for debugging.
    pub raw_parameter: u32,
    /// SimpleTest: stride in cache lines (64-byte units).
    /// TM5: `Channels * Parameter - 1`. Explicit geometry: `period_lines - 1`.
    /// 0 or None means sequential (no striding).
    pub stride_cachelines: Option<usize>,
    /// SimpleTest: stride in u64 elements (derived from stride_cachelines at runtime). `stride_cachelines * (cache_line_bytes / 8)`.
    pub stride_elements: Option<usize>,
    /// Mem-MirrorV2-*: how each chunk is mirrored. Unset is `Whole`.
    pub mirror: Option<MirrorMode>,
    /// CacheBust: number of interleaved stride pattern variants (default 4).
    pub stride_patterns: Option<u32>,
    /// RandomTorture: number of independent RNG sequences (default 8).
    pub rng_sequences: Option<u32>,
    /// StrideAccess: number of chunk subdivisions (default 4).
    pub subdivisions: Option<u32>,
    /// BlockMove: number of copy direction patterns (default 1).
    pub copy_directions: Option<u32>,
    /// Mem-Refresh*: a pass's wait between its write and its check, in ms (default 500).
    pub wait_ms: Option<u64>,
    /// Mem-TileTransform: patterns a set, 16 (the built-in set, the default), 32 or 64; a group of that many KiB holds each once (TODO 102).
    pub tile_patterns: Option<u32>,
    /// Mem-TileTransform: extra multiplies a tile in its check, the matrix unit's load, 0 (the default) to 65534 (TODO 102).
    pub tile_load: Option<u32>,
    /// The page exchange's tests: whose tiles a thread claims (TODO 28); `None` is `any`.
    pub exchange_share: Option<crate::exchange::Share>,
    /// The page exchange's tests: how a claim stores (TODO 28); `None` is the operation's default.
    pub exchange_stores: Option<crate::exchange::Stores>,
    /// Mem-PageExchange: the share of its threads that invert, in percent (TODO 28); `None` is none.
    pub exchange_invert: Option<u32>,
    /// Mem-CoherenceStorm: its shared structures and a thread's bumps a check (TODO 28); `None` is GSAT's default.
    pub storm_lines: Option<u32>,
    pub storm_increments: Option<u32>,
    /// The loaded latency tests: Lat-Turnaround-DRAM's matched levels, their ABBA pairs at each load, and each window's timed length
    /// in ms (TODO 117, `loaded::Params`); `None` is the test's default
    pub load_levels: Option<Vec<crate::loaded::Level>>,
    pub load_pairs: Option<u32>,
    pub load_window_ms: Option<u32>,
}

/// TM5's SimpleTest stride in lines, `Channels * Parameter - 1` (`JumpStep = BlkSize * (Channels * Parameter - 1)`), capped at
/// `AccessGeometry::MAX_PERIOD` so the period in words can't overflow: a `.cfg`'s Channels, as the command line's, has no ceiling.
/// The product can't overflow: two u32 fit in a 64-bit usize.
pub fn tm5_stride_lines(channels: u32, parameter: u32) -> usize {
    (channels as usize * parameter as usize).saturating_sub(1).min(AccessGeometry::MAX_PERIOD)
}

/// A SimpleTest's walk under a TM5 import's Interleave Type 0 (`mtests0.asm` ST_Check ~244-288 and ~1787-1797), from `ctx`'s
/// `raw_parameter`. On two channels or more TM5's bus is 128 bits, so a visit is 128 B, two lines, and the jump 128 B x (Parameter - 1)
/// whatever the Channels: explicit geometry (TODO 126) of a 2 x Parameter-line period, Parameter 1 or less sequential. On one channel it
/// is Interleave Type 1's walk. TMR's numbered modes have no grouped walk, so under one (`native` false) a visit is one line. Set when
/// the test is built and again after the command line's `channels=` and `pattern-mode=` (`runner`).
pub(crate) fn interleave_0_walk(ctx: &mut TestParameterContext, channels: u32, native: bool) {
    let parameter = ctx.raw_parameter;
    let (access, stride) = match () {
        _ if channels < 2 => (None, (parameter > 0).then(|| tm5_stride_lines(channels, parameter))),
        _ if parameter <= 1 => (None, None),
        _ => {
            // At most 2^33 lines, far below `AccessGeometry::MAX_PERIOD`, and even, so whole groups
            let period_lines = 2 * parameter as usize;
            (Some(AccessGeometry { period_lines, group_lines: if native { 2 } else { 1 } }), Some(period_lines - 1))
        }
    };
    ctx.interleave_0 = true;
    ctx.access = access;
    ctx.stride_cachelines = stride;
    ctx.stride_elements = stride.map(|lines| lines * 8);
}

/// Interpret TM5 Parameter correctly based on test function name.
///
/// This replaces the old parameter mapping which incorrectly treated all
/// parameters as stream counts.
///
/// `channels`: memory channel count (default 2 for DDR5 dual-channel).
/// TM5 SimpleTest stride formula: `JumpStep = BlkSize * (Channels * Parameter - 1)` where BlkSize=64 bytes (cache line). In cache line
/// units: `Channels * Parameter - 1`.
pub fn interpret_tm5_parameter_with_channels(function: &str, parameter: u32, channels: u32) -> TestParameterContext {
    match function {
        // Every width: Mem-SimpleV2-128/256/512/Auto stride too (TODO 93)
        f if f == "SimpleTest" || f == "Mem-Simple" || f.starts_with("Mem-SimpleV2") || f == "Mem-Sequence" => {
            if parameter == 0 {
                TestParameterContext { raw_parameter: parameter, ..Default::default() }
            } else {
                let stride_cl = tm5_stride_lines(channels, parameter);
                TestParameterContext {
                    raw_parameter: parameter,
                    stride_cachelines: Some(stride_cl),
                    stride_elements: Some(stride_cl * 8), // 64-byte cache line / 8 bytes per u64
                    ..Default::default()
                }
            }
        }
        _ => {
            // Unknown test type — preserve raw parameter, no interpretation
            TestParameterContext { raw_parameter: parameter, ..Default::default() }
        }
    }
}

// Legacy config parser (v1.0 - TestMem5 format) - unchanged structure
#[derive(Debug, Clone)]
pub struct LegacyConfig {
    pub main_section: LegacyMainSection,
    pub memory_setup: LegacyMemorySetup,
    pub tests: Vec<LegacyTest>,
}

#[derive(Debug, Clone)]
pub struct LegacyMainSection {
    pub config_name: String,
    pub config_author: String,
    pub cores: u32,
    /// `Tests` (TM5: 2-16, default 6; TMR takes 1-16): TM5 reads `[Test0]` to `[Test(Tests-1)]` only, and skips a `Test Sequence`
    /// entry at or above it (`mt_ini.asm` ~338-340, `MainThread.asm` ~577-587)
    pub tests: u32,
    pub time_percent: u32,
    pub cycles: u32,
    /// `None` when the `.cfg` has no `Test Sequence`: TM5's default sequence (`TM5_DEFAULT_SEQUENCE`) then runs
    pub test_sequence: Option<Vec<u32>>,
}

#[derive(Debug, Clone)]
pub struct LegacyMemorySetup {
    pub testing_window_size_mb: u32,
    pub reserved_memory_mb: u32,
    /// Memory channel count from .cfg (TM5: 1-3, default 2; TMR takes any from 1).
    /// Used in SimpleTest stride formula: `Channels * Parameter - 1` cache lines.
    pub channels: u32,
    /// `Interleave Type` (TM5: 0-1, default 1). 0 on two channels or more walks a SimpleTest in 128 B visits (`interleave_0_walk`).
    pub interleave_type: u32,
    /// `Lock Memory Granularity (Mb)` (TM5: 1-512, TMR: 1-1024, default 16). TM5 floors a fractional block size to it (`MainThread.asm`
    /// ~627-650).
    pub lock_granularity_mb: u32,
}

#[derive(Debug, Clone)]
pub struct LegacyTest {
    pub id: u32,
    pub enabled: bool,
    pub time_percent: u32,
    pub function: String,
    pub pattern_mode: u32,
    pub pattern_param0: u64,
    pub pattern_param1: u64,
    pub written_params: Option<[String; 2]>,
    pub parameter: u32,
    pub test_chunk_size_mb: u32,
}

// TM5's own per-slot defaults (`TM5/bin/DefTestParam.inc`), applied to a field a present `[TestN]` omits. `Enable` has no table
// (every slot's `TableEnableTst` entry is 1) and `Time (%)` has no per-slot table either (TM5's own default is a flat 100 for every
// test, `DefTestingLength`, which TMR already used); both are handled directly at the call site instead of a 16-entry table of one
// repeated value. Cross-checked against the TM5 author's own notes (`TM5/TM5_Author_website_notes.txt`): Test1's default Pattern
// Param0 0x1E5F is exactly this table's 7775 decimal.
const TM5_DEFAULT_FUNCTION: [&str; 16] = [
    "RefreshStable", "SimpleTest", "SimpleTest", "MirrorMove", "MirrorMove128", "MirrorMove", "SimpleTest", "SimpleTest", "SimpleTest",
    "SimpleTest", "SimpleTest", "SimpleTest", "SimpleTest", "SimpleTest", "SimpleTest", "SimpleTest",
];
const TM5_DEFAULT_PARAMETER: [u32; 16] = [0, 0, 254, 1, 510, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const TM5_DEFAULT_PATTERN_MODE: [u32; 16] = [0, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const TM5_DEFAULT_PATTERN_PARAM0: [u64; 16] = [0, 7775, 1_354_423, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const TM5_DEFAULT_PATTERN_PARAM1: [u64; 16] = [0, 0x4535_7354, 0x6E72_A941, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const TM5_DEFAULT_BLOCK_SIZE_MB: [u32; 16] = [0, 16, 32, 0, 0, 0, 1, 2, 0, 16, 16, 16, 16, 16, 16, 16];
/// TM5's `Test Sequence` when a `.cfg` has none (`mt_ini.inc` `szDefTestSequence`; the 0.12.3 binary holds the same text). Its entries
/// at or above `Tests` are skipped, so with TM5's default 6 it runs 2, 5, 1, 4, 3, 0, 1.
const TM5_DEFAULT_SEQUENCE: [u32; 17] = [6, 12, 14, 2, 15, 10, 5, 1, 4, 3, 0, 13, 9, 7, 8, 1, 11];

/// A negative `Test Block Size (Mb)` (its two's complement) as TM5 runs it, in MiB (`mt_ini.asm` ~287-303, `MainThread.asm` ~644-650):
/// the shift to bytes in 32 bits keeps its low 12 bits, a 0 there is 1 MiB, and 2048 or more is negative again, which the signed cap
/// keeps and the unsigned one makes the window: `None`. So -1 to -2048 run the window, -3584 512 MiB and -4096 1 MiB.
fn tm5_negative_block_mib(raw: u32) -> Option<u32> {
    match raw & 0xFFF {
        0 => Some(1),
        low if low >= 2048 => None,
        low => Some(low),
    }
}

/// One enabled test of a config, as a cycle plan holds it (TODO 74).
pub struct ConfigTest<'a> {
    pub function: &'a str,
    pub config: TestMemoryConfig,
    /// Its `id`; for a TM5 import, the `.cfg`'s test number.
    pub id: Option<&'a str>,
    /// `seal: false` on the test.
    pub seal_opt_out: bool,
    pub tm5_pattern: Option<Tm5PatternSource>,
    /// Its own latency settings (TODO 119), over its registration's (`runner::create_test_definitions_from_config`)
    pub latency: crate::measure::Overrides,
}

/// What one cycle of a config runs (TODO 74).
pub struct CyclePlan<'a> {
    /// The enabled tests, in file order.
    pub tests: Vec<ConfigTest<'a>>,
    /// The cycle's steps, as indices into `tests`.
    pub steps: Vec<usize>,
    /// `cycle_order` as written, each id with whether it runs (a disabled test's doesn't); `None` without one.
    pub order: Option<Vec<(String, bool)>>,
}

impl ModernConfig {
    /// Check the system fields with the parsers the CLI uses for the same settings, so a typo in a JSON config stops the run instead of
    /// quietly becoming a default (an unknown `error_mode` used to mean `log`, an unknown page size `regular`).
    pub fn validate_system(&self) -> Result<(), String> {
        let registry = crate::params::get_registry();
        let sys = &self.system;
        let checks = [
            ("errors", "error_mode", sys.error_mode.as_str()),
            ("cputype", "cpu_config.cpu_type", sys.cpu_config.cpu_type.as_str()),
            ("minpage", "memory_allocation.min_page_size", sys.memory_allocation.min_page_size.as_str()),
            ("maxpage", "memory_allocation.max_page_size", sys.memory_allocation.max_page_size.as_str()),
            ("skip-cores", "cpu_pinning.skip_spec", sys.cpu_pinning.skip_spec.as_str()),
            ("cpu-stride", "cpu_pinning.stride_spec", sys.cpu_pinning.stride_spec.as_deref().unwrap_or("1")),
            ("seal", "seal", sys.seal.as_deref().unwrap_or("tmr")),
            ("record", "record", sys.record.as_deref().unwrap_or("full")),
            ("seal-width", "seal_width", sys.seal_width.as_deref().unwrap_or("auto")),
            ("width", "width", sys.width.as_deref().unwrap_or("auto")),
        ];
        for (cli_key, json_key, value) in checks {
            registry.parse_arg(&format!("{cli_key}={value}")).map_err(|e| format!("system.{json_key}: {e}"))?;
        }
        if let Some(priority) = &sys.thread_priority {
            registry.parse_arg(&format!("priority={priority}")).map_err(|e| format!("system.thread_priority: {e}"))?;
        }
        if sys.cpu_config.count == Some(0) {
            return Err("system.cpu_config.count: must be at least 1; omit it to use usage_percent".to_string());
        }
        match sys.memory_strategy.allocation_mode.as_str() {
            "max_available" | "percentage_reserve" | "fixed_reserve" => Ok(()),
            other => Err(format!(
                "system.memory_strategy.allocation_mode: unknown mode '{other}'; \
                valid: max_available, percentage_reserve, fixed_reserve"
            )),
        }
    }

    pub fn load_from_file(path: &str) -> Result<Self, String> {
        let content = fs::read_to_string(path).map_err(|e| format!("Failed to read config file: {}", e))?;

        let config: ModernConfig = serde_json::from_str(&content).map_err(|e| format!("Failed to parse JSON config: {}", e))?;

        config.validate_version()?;
        Ok(config)
    }

    pub(crate) fn validate_version(&self) -> Result<(), String> {
        match self.config_format_version.as_str() {
            "2.0" => Ok(()),
            "1.0" => Err("Config format version 1.0 detected - please use legacy .cfg format or upgrade to v2.0".to_string()),
            version => Err(format!("Unsupported config format version '{}' - TMR {} supports v2.0", version, APP_VERSION)),
        }
    }

    pub fn save_to_file(&self, path: &str) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|e| format!("Failed to serialize config: {}", e))?;

        crate::atomic_file::write(std::path::Path::new(path), json.as_bytes()).map(drop)
    }

    // Convert to runtime allocation strategy (extent/chunk modes are now test-specific)
    pub fn to_memory_strategy(&self) -> EnhancedMemoryStrategy {
        let allocation_mode = match self.system.memory_strategy.allocation_mode.as_str() {
            "max_available" => AllocationMode::ReserveFromAvailable {
                reserve: ReserveAmount::Bytes((self.system.memory_strategy.reserve_mb.unwrap_or(128) as u64) * BYTES_PER_MIB),
            },
            "percentage_reserve" => AllocationMode::ReserveFromAvailable {
                reserve: ReserveAmount::Percentage(self.system.memory_strategy.reserve_percent.unwrap_or(10.0)),
            },
            "fixed_reserve" => AllocationMode::ReserveFromAvailable {
                reserve: ReserveAmount::Bytes(gib_to_bytes(self.system.memory_strategy.reserve_gib.unwrap_or(2.0))),
            },
            _ => AllocationMode::ReserveFromAvailable { reserve: ReserveAmount::Percentage(10.0) },
        };

        EnhancedMemoryStrategy { allocation_mode }
    }

    // Parse default extent spec into runtime ExtentMode. An invalid spec is an error, not a fallback: the run stops rather than test
    // something the config didn't ask for.
    pub fn get_default_extent_mode(&self) -> Result<ExtentMode, String> {
        spec_to_extent_mode(&self.system.memory_strategy.default_extent).map_err(|e| format!("invalid default extent spec: {e}"))
    }

    // Parse default chunk spec into runtime ChunkMode. Invalid is an error, as above.
    pub fn get_default_chunk_mode(&self) -> Result<ChunkMode, String> {
        spec_to_chunk_mode(&self.system.memory_strategy.default_chunk).map_err(|e| format!("invalid default chunk spec: {e}"))
    }

    /// The error mode `error_mode` names (`ErrorMode::parse`), which `validate_system` checked; `Log` when it names none
    pub fn to_error_mode(&self) -> ErrorMode {
        ErrorMode::parse(&self.system.error_mode).unwrap_or(ErrorMode::Log)
    }

    pub fn to_test_suite_timing(&self) -> TestSuiteTiming {
        TestSuiteTiming { global_cycles: self.system.timing.global_cycles, global_duration_secs: self.system.timing.global_duration_secs }
    }

    /// The enabled tests, in file order, each with its runtime config.
    #[cfg(test)]
    pub fn get_test_configs(&self) -> Result<Vec<(&str, TestMemoryConfig)>, String> {
        self.test_sequence
            .iter()
            .enumerate()
            .filter(|(_, t)| t.enabled)
            .map(|(i, test)| Ok((test.function.as_str(), self.build_test(i, test)?)))
            .collect()
    }

    /// What one cycle runs (TODO 74): the enabled tests, validated, and the steps, as indices into them, in `cycle_order` or else each test
    /// once in file order.
    pub fn plan(&self) -> Result<CyclePlan<'_>, String> {
        let mut ids = HashMap::new();
        for (i, test) in self.test_sequence.iter().enumerate() {
            if let Some(id) = &test.id
                && ids.insert(id.as_str(), i).is_some()
            {
                return Err(format!("test_sequence[{i}] ('{}'): id \"{id}\" is used twice", test.function));
            }
        }
        let mut tests = Vec::new();
        let mut at_entry = HashMap::new();
        for (i, test) in self.test_sequence.iter().enumerate().filter(|(_, t)| t.enabled) {
            at_entry.insert(i, tests.len());
            tests.push(ConfigTest {
                function: test.function.as_str(),
                config: self.build_test(i, test)?,
                id: test.id.as_deref(),
                seal_opt_out: test.seal == Some(false),
                tm5_pattern: test.tm5_pattern.clone(),
                latency: Self::latency_settings(i, test)?,
            });
        }
        let Some(order) = &self.cycle_order else {
            let steps = (0..tests.len()).collect();
            return Ok(CyclePlan { tests, steps, order: None });
        };
        let mut steps = Vec::new();
        let mut listed = Vec::new();
        for id in order {
            let entry = *ids.get(id.as_str()).ok_or_else(|| format!("cycle_order: no test has the id \"{id}\""))?;
            match at_entry.get(&entry) {
                Some(&t) => {
                    steps.push(t);
                    listed.push((id.clone(), true));
                }
                None => listed.push((id.clone(), false)),
            }
        }
        Ok(CyclePlan { tests, steps, order: Some(listed) })
    }

    /// Entry `i`'s own latency settings (TODO 119), each parsed; refused on a test that takes none, where they would change nothing
    fn latency_settings(i: usize, test: &TestConfig) -> Result<crate::measure::Overrides, String> {
        let field = |e: String| Self::test_error(i, test, e);
        let settings = crate::measure::Overrides {
            threads: test.latency_threads.as_deref().map(crate::measure::LatencyThreads::parse).transpose().map_err(field)?,
            hits: test.latency_hits.as_deref().map(crate::measure::parse_hits).transpose().map_err(field)?,
            cores: test.latency_cores.as_deref().map(crate::measure::LatencyCores::parse).transpose().map_err(field)?,
        };
        if !settings.is_empty() && !crate::runner::takes_latency_settings(&test.function) {
            return Err(Self::test_error(
                i,
                test,
                "takes no \"latency_threads\", \"latency_hits\" or \"latency_cores\": the Lat-*-Read tests and \
                 Lat-DRAM-NTStore-SFence do"
                    .to_string(),
            ));
        }
        Ok(settings)
    }

    /// The channels the SimpleTest stride takes: `system.channels`, else the legacy TM5 metadata's, else 2
    pub(crate) fn channels(&self) -> u32 {
        if self.system.channels > 0 { self.system.channels } else { self.legacy_metadata.as_ref().map_or(2, |m| m.tm5_channels) }
    }

    /// One test's runtime config from its entry `i` in `test_sequence`.
    fn build_test(&self, i: usize, test: &TestConfig) -> Result<TestMemoryConfig, String> {
        if test.skip_init && !test.function.starts_with("Bench-Init-") && !test.function.starts_with("Bench-Verify-") {
            return Err(Self::test_error(i, test, "skip_init applies to Bench-Init and Bench-Verify steps".into()));
        }
        let channels = self.channels();
        let extent_mode = self.parse_test_extent_mode(test).map_err(|e| Self::test_error(i, test, e))?;
        let chunk_mode = self.parse_test_chunk_mode(test).map_err(|e| Self::test_error(i, test, e))?;
        if let Some(mode) = test.pattern_mode
            && !crate::pattern::is_pattern_mode(mode)
        {
            return Err(Self::test_error(
                i,
                test,
                format!(
                    "pattern_mode {mode} is not a mode{}; valid: {}",
                    crate::pattern::renumbered(mode),
                    crate::pattern::pattern_modes()
                ),
            ));
        }
        // A native family's number is a program of the family alone, not a numbered mode. A Bench pair of a numbered mode runs the one its
        // name gives, `Bench-Init-TMR-30` mode 30, when the entry names none
        let native = test.pattern_mode.and_then(crate::pattern::Family::from_number);
        let pattern_mode = if native.is_some() { None } else { test.pattern_mode.or_else(|| bench_mode(&test.function)) };
        let native_only = test.function == "Mem-Sequence" || crate::exchange::is_exchange(&test.function);
        let native_test = test.function.starts_with("Mem-SimpleV2") || native_only;
        if native_only && pattern_mode.is_some() {
            return Err(Self::test_error(
                i,
                test,
                format!(
                    "{} runs native patterns only: give it a \"program\", or a native family's number as its pattern_mode",
                    test.function
                ),
            ));
        }
        let program = match &test.program {
            None => match native {
                Some(_) if !native_test => {
                    return Err(Self::test_error(
                        i,
                        test,
                        format!(
                            "only the Mem-SimpleV2 tests, Mem-Sequence and the page exchange's tests run \
                        native patterns (pattern_mode {})",
                            test.pattern_mode.unwrap_or(0)
                        ),
                    ));
                }
                native => native.map(crate::pattern::Program::single),
            },
            Some(_) if !native_test => {
                return Err(Self::test_error(
                    i,
                    test,
                    "only the Mem-SimpleV2 tests, Mem-Sequence and the page exchange's tests read \"program\"".to_string(),
                ));
            }
            Some(_) if test.pattern_mode.is_some() => {
                return Err(Self::test_error(
                    i,
                    test,
                    "a test takes \"program\" (native patterns) or \"pattern_mode\" (TMR's numbered modes), not both".to_string(),
                ));
            }
            Some(names) => Some(crate::pattern::Program::parse(names).map_err(|e| Self::test_error(i, test, e))?),
        };
        let is_mirror = test.function.starts_with("Mem-MirrorV2");
        if is_mirror && test.parameter.is_some() {
            return Err(Self::test_error(
                i,
                test,
                "a mirror test takes \"mirror\" (whole, subblocks:2, subblocks:4 or jump:N), not \"parameter\"".to_string(),
            ));
        }
        if !is_mirror && test.mirror.is_some() {
            return Err(Self::test_error(i, test, "only the Mem-MirrorV2 tests read \"mirror\"".to_string()));
        }
        if test.function != crate::xform::TEST_NAME && (test.tile_patterns.is_some() || test.tile_load.is_some()) {
            return Err(Self::test_error(i, test, format!("only {} reads \"tile_patterns\" and \"tile_load\"", crate::xform::TEST_NAME)));
        }
        if let Some(x) = test.tile_patterns
            && !matches!(x, 16 | 32 | 64)
        {
            return Err(Self::test_error(i, test, format!("\"tile_patterns\" is 16, 32 or 64, not {x}")));
        }
        if let Some(r) = test.tile_load
            && r > crate::xform::MAX_R
        {
            return Err(Self::test_error(i, test, format!("\"tile_load\" is at most {}, not {r}", crate::xform::MAX_R)));
        }
        let exchange = crate::exchange::is_exchange(&test.function);
        for (set, field) in [(test.exchange_share.is_some(), "exchange_share"), (test.exchange_stores.is_some(), "exchange_stores")] {
            if set && !exchange {
                let names = crate::exchange::NAMES.join(", ");
                return Err(Self::test_error(i, test, format!("only the page exchange's tests ({names}) read \"{field}\"")));
            }
        }
        if test.exchange_invert.is_some() && test.function != crate::exchange::TEST_NAME {
            return Err(Self::test_error(i, test, format!("only {} reads \"exchange_invert\"", crate::exchange::TEST_NAME)));
        }
        if let Some(p) = test.exchange_invert
            && p > 100
        {
            return Err(Self::test_error(i, test, format!("\"exchange_invert\" is a share of the threads, 0 to 100 (percent), not {p}")));
        }
        for (value, field, max) in [
            (test.storm_lines, "storm_lines", crate::storm::MAX_LINES),
            (test.storm_increments, "storm_increments", crate::storm::MAX_INCREMENTS),
        ] {
            match value {
                Some(_) if test.function != crate::storm::TEST_NAME => {
                    return Err(Self::test_error(i, test, format!("only {} reads \"{field}\"", crate::storm::TEST_NAME)));
                }
                Some(n) if n == 0 || n > max => return Err(Self::test_error(i, test, format!("\"{field}\" is 1 to {max}, not {n}"))),
                _ => {}
            }
        }
        let loaded = crate::loaded::is_loaded(&test.function);
        let loaded_names = crate::loaded::NAMES.join(" and ");
        for (value, field, (min, max)) in [
            (test.load_pairs, "load_pairs", (1, crate::loaded::MAX_PAIRS)),
            (test.load_window_ms, "load_window_ms", (crate::loaded::MIN_WINDOW_MS, crate::loaded::MAX_WINDOW_MS)),
        ] {
            match value {
                Some(_) if !loaded => return Err(Self::test_error(i, test, format!("only {loaded_names} read \"{field}\""))),
                Some(n) if !(min..=max).contains(&n) => {
                    return Err(Self::test_error(i, test, format!("\"{field}\" is {min} to {max}, not {n}")));
                }
                _ => {}
            }
        }
        // A loaded test's extent is its chain's and its schedule sets its length: its registration's, which the run takes whatever the
        // config's defaults say (`runner::create_test_definitions_from_config`), so its figures don't move with memory= or the threads
        for (given, field) in [
            (test.extent.is_some(), "extent"),
            (test.chunk.is_some(), "chunk"),
            (test.cycles.is_some(), "cycles"),
            (test.duration_secs.is_some(), "duration_secs"),
            (test.min_duration_secs.is_some(), "min_duration_secs"),
        ] {
            if given && loaded {
                return Err(Self::test_error(
                    i,
                    test,
                    format!(
                        "takes no \"{field}\": its chain is 32 L3s, 1 GiB at least, and its schedule (\"load_pairs\", \"load_window_ms\") \
                         sets its length"
                    ),
                ));
            }
        }
        if test.load_levels.is_some() && test.function != crate::loaded::TURNAROUND_NAME {
            return Err(Self::test_error(i, test, format!("only {} reads \"load_levels\"", crate::loaded::TURNAROUND_NAME)));
        }
        let load_levels = test
            .load_levels
            .as_deref()
            .map(crate::loaded::Level::parse_list)
            .transpose()
            .map_err(|e| Self::test_error(i, test, format!("\"load_levels\": {e}")))?;
        let exchange_share =
            test.exchange_share.as_deref().map(crate::exchange::Share::parse).transpose().map_err(|e| Self::test_error(i, test, e))?;
        let exchange_stores =
            test.exchange_stores.as_deref().map(crate::exchange::Stores::parse).transpose().map_err(|e| Self::test_error(i, test, e))?;
        if let ChunkMode::Absolute { size_bytes } = chunk_mode
            && !size_bytes.is_multiple_of(crate::test_memory::GRANULE)
        {
            log::info!(
                "test_sequence[{i}] ('{}'): chunk {} bytes -> {} KiB (chunks are multiples of 4 KiB, rounded up; then at least the test's minimum and at most the extent)",
                test.function,
                size_bytes,
                size_bytes.next_multiple_of(crate::test_memory::GRANULE) / 1024
            );
        }
        let timing = TestTiming {
            cycles: test.cycles.or(self.system.timing.default_test_cycles),
            duration_secs: test.duration_secs.or(self.system.timing.default_test_duration_secs),
            min_duration_secs: test.min_duration_secs,
        };

        let mut config = TestMemoryConfig::new(extent_mode, chunk_mode)
            .with_skip_init(test.skip_init)
            .with_timing(timing)
            .with_pattern_config(pattern_mode, test.pattern_param0, test.pattern_param1)
            // #59: CLFLUSHOPT-verify, opt-in per test from the config
            .with_flush_before_verify(test.flush_before_verify.unwrap_or(false));
        if let Some(program) = program {
            config = config.with_program(program);
        }

        // v2: Attach correctly interpreted parameter context
        if let Some(param) = test.parameter {
            let mut ctx = interpret_tm5_parameter_with_channels(&test.function, param, channels);
            if self.legacy_metadata.as_ref().is_some_and(|m| m.tm5_interleave_type == 0) && test.function.starts_with("Mem-SimpleV2") {
                interleave_0_walk(&mut ctx, channels, config.native_program().is_some());
            }
            config = config.with_parameter_context(ctx);
        }
        if let Some(access) = explicit_access(test).map_err(|e| Self::test_error(i, test, e))? {
            config = config.with_parameter_context(TestParameterContext {
                access: Some(access),
                stride_cachelines: Some(access.period_lines - 1),
                stride_elements: Some((access.period_lines - 1) * 8),
                ..Default::default()
            });
        }

        // Fold TMR-native test parameters into parameter_context
        if test.stride_patterns.is_some()
            || test.rng_sequences.is_some()
            || test.subdivisions.is_some()
            || test.copy_directions.is_some()
            || test.mirror.is_some()
            || test.wait_ms.is_some()
            || test.tile_patterns.is_some()
            || test.tile_load.is_some()
            || exchange_share.is_some()
            || exchange_stores.is_some()
            || test.exchange_invert.is_some()
            || test.storm_lines.is_some()
            || test.storm_increments.is_some()
            || load_levels.is_some()
            || test.load_pairs.is_some()
            || test.load_window_ms.is_some()
        {
            let ctx = config.parameter_context.get_or_insert(TestParameterContext::default());
            if let Some(v) = test.stride_patterns {
                ctx.stride_patterns = Some(v);
            }
            if let Some(v) = test.rng_sequences {
                ctx.rng_sequences = Some(v);
            }
            if let Some(v) = test.subdivisions {
                ctx.subdivisions = Some(v);
            }
            if let Some(v) = test.copy_directions {
                ctx.copy_directions = Some(v);
            }
            if let Some(v) = test.mirror {
                ctx.mirror = Some(v);
            }
            if let Some(v) = test.wait_ms {
                ctx.wait_ms = Some(v);
            }
            ctx.tile_patterns = test.tile_patterns.or(ctx.tile_patterns);
            ctx.tile_load = test.tile_load.or(ctx.tile_load);
            ctx.exchange_share = exchange_share.or(ctx.exchange_share);
            ctx.exchange_stores = exchange_stores.or(ctx.exchange_stores);
            ctx.exchange_invert = test.exchange_invert.or(ctx.exchange_invert);
            ctx.storm_lines = test.storm_lines.or(ctx.storm_lines);
            ctx.storm_increments = test.storm_increments.or(ctx.storm_increments);
            ctx.load_levels = load_levels.or(ctx.load_levels.take());
            ctx.load_pairs = test.load_pairs.or(ctx.load_pairs);
            ctx.load_window_ms = test.load_window_ms.or(ctx.load_window_ms);
        }
        if let Some(ms) = test.wait_ms
            && !(test.function.starts_with("Mem-Refresh") || test.function == "RefreshStable")
        {
            log::warn!("{} doesn't read wait_ms; its {ms} has no effect", test.function);
        }

        if let Some(sequence) = parse_sequence(test, &config).map_err(|e| Self::test_error(i, test, e))? {
            config = config.with_sequence(sequence);
        }
        apply_repetition(test, &mut config);
        validate_repetition(test, &config).map_err(|e| Self::test_error(i, test, e))?;
        validate_access(&config).map_err(|e| Self::test_error(i, test, e))?;

        Ok(config)
    }

    /// Which entry an error belongs to: its `test_sequence` index and function, since a config can repeat a function (a TM5 import has
    /// eleven `Mem-SimpleV2`).
    fn test_error(index: usize, test: &TestConfig, e: String) -> String {
        format!("test_sequence[{index}] ('{}'): {e}", test.function)
    }

    fn parse_test_extent_mode(&self, test: &TestConfig) -> Result<ExtentMode, String> {
        match test.extent {
            Some(ref spec) => spec_to_extent_mode(spec).map_err(|e| format!("invalid extent spec: {e}")),
            None => self.get_default_extent_mode(),
        }
    }

    fn parse_test_chunk_mode(&self, test: &TestConfig) -> Result<ChunkMode, String> {
        match test.chunk {
            Some(ref spec) => spec_to_chunk_mode(spec).map_err(|e| format!("invalid chunk spec: {e}")),
            None => self.get_default_chunk_mode(),
        }
    }

    pub fn create_demo_config() -> Self {
        ModernConfig {
            config_format_version: CONFIG_VERSION.to_string(),
            application_name: format!("{} ({})", APP_NAME, APP_SHORT_NAME),
            metadata: ConfigMetadata {
                name: "TMR Quick Demo Test".to_string(),
                author: "tmr_user".to_string(),
                version: "1.0".to_string(),
                description: Some("Quick 1-cycle demo showcasing each test with optimal configurations".to_string()),
                created: Some("2025-01-03".to_string()),
                tested_with_version: APP_VERSION.to_string(),
            },
            system: SystemConfig {
                memory_strategy: MemoryStrategyConfig {
                    allocation_mode: "percentage_reserve".to_string(),
                    reserve_mb: None,
                    reserve_percent: Some(10.0), // Reserve 10% for OS
                    reserve_gib: None,
                    default_extent: ExtentSpec::full_allocation(),
                    default_chunk: ChunkSpec::auto(),
                },
                cpu_config: CpuConfig { cpu_type: "cores".to_string(), usage_percent: 100, count: None },
                error_mode: "log".to_string(),
                timing: TimingConfig {
                    global_cycles: Some(1), // Just 1 global cycle for demo
                    global_duration_secs: None,
                    default_test_cycles: Some(1), // Default 1 cycle per test
                    default_test_duration_secs: None,
                },
                large_pages: true,
                cpu_pinning: CpuPinningConfig::default(),
                memory_allocation: MemoryAllocationConfig::default(),
                channels: 2,
                seal: None,
                record: None,
                live: None,
                live_keep: None,
                seal_width: None,
                width: None,
                thread_priority: None,
            },
            test_sequence: vec![
                // Critical: Full memory stuck bit test
                TestConfig {
                    enabled: true,
                    function: "Mem-StuckBitAuto".to_string(),
                    cycles: Some(1),                             // 1 cycle is thorough enough
                    extent: Some(ExtentSpec::full_allocation()), // Must test ALL memory
                    chunk: Some(ChunkSpec::absolute("512MiB")),  // Above a desktop L3; capped per block piece
                    ..Default::default()
                },
                // Mem-RefreshAuto - needs small extent for refresh timing
                TestConfig {
                    enabled: true,
                    function: "Mem-RefreshAuto".to_string(),
                    cycles: Some(1),
                    extent: Some(ExtentSpec::cache_total(2.0)), // 2x cache for refresh testing
                    chunk: Some(ChunkSpec::absolute("1MB")),    // Small 1MB blocks
                    // A 1 MB chunk is written, slept on and verified inside the caches unless it is flushed first, as the scalar
                    // Mem-Refresh this step ran until TODO 99 always was
                    flush_before_verify: Some(true),
                    ..Default::default()
                },
                // Mem-SimpleV2-Auto - general pattern test with TM5 compatibility
                TestConfig {
                    enabled: true,
                    function: "Mem-SimpleV2-Auto".to_string(),
                    cycles: Some(1),
                    extent: Some(ExtentSpec::absolute("880MB")), // a fixed extent
                    chunk: Some(ChunkSpec::absolute("16MB")),    // TM5 typical block size
                    pattern_mode: Some(1),
                    pattern_param0: Some(0x1E5F),
                    pattern_param1: Some(0x45357354),
                    ..Default::default()
                },
                // Mem-MirrorV2-128 - SIMD test with optimal locality
                TestConfig {
                    enabled: true,
                    function: "Mem-MirrorV2-128".to_string(),
                    cycles: Some(1),
                    extent: Some(ExtentSpec::absolute("64MB")), // Good SIMD locality
                    chunk: Some(ChunkSpec::absolute("16MB")),   // 16MB for 128-bit alignment
                    ..Default::default()
                },
                // Mem-MirrorV2-256 - AVX2 with dual subblocks
                TestConfig {
                    enabled: true,
                    function: "Mem-MirrorV2-256".to_string(),
                    cycles: Some(1),
                    extent: Some(ExtentSpec::absolute("128MB")), // Larger for AVX2
                    chunk: Some(ChunkSpec::absolute("32MB")),    // 32MB for 256-bit alignment
                    ..Default::default()
                },
                // Mem-CacheBust - specifically sized for cache stress
                TestConfig {
                    enabled: true,
                    function: "Mem-CacheBust".to_string(),
                    cycles: Some(1),
                    extent: Some(ExtentSpec::cache_total(0.5)), // Half total cache to ensure busting
                    chunk: Some(ChunkSpec::absolute("1MB")),    // 1MB blocks for cache lines
                    stride_patterns: Some(4),                   // 4 interleaved stride patterns
                    ..Default::default()
                },
                // Mem-Random - full memory random access
                TestConfig {
                    enabled: true,
                    function: "Mem-Random".to_string(),
                    cycles: Some(1),
                    extent: Some(ExtentSpec::full_allocation()), // Need full memory
                    chunk: Some(ChunkSpec::absolute("8MB")),     // 8MB blocks
                    rng_sequences: Some(8),                      // 8 independent RNG sequences
                    ..Default::default()
                },
                // Mem-Stride - test various stride patterns
                TestConfig {
                    enabled: true,
                    function: "Mem-Stride".to_string(),
                    cycles: Some(1),
                    extent: Some(ExtentSpec::full_allocation()),
                    chunk: Some(ChunkSpec::auto()), // Let TMR optimize
                    subdivisions: Some(4),          // 4 chunk subdivisions
                    ..Default::default()
                },
                // Mem-BlockMove - memory copy test
                TestConfig {
                    enabled: true,
                    function: "Mem-BlockMove".to_string(),
                    cycles: Some(1),
                    extent: Some(ExtentSpec::full_allocation()), // Need src+dst space
                    chunk: Some(ChunkSpec::absolute("16MB")),    // 16MB blocks
                    copy_directions: Some(2),                    // Forward + backward copy
                    ..Default::default()
                },
                // Legacy TM5-style test with one large block
                TestConfig {
                    enabled: true,
                    function: "Mem-SimpleV2-Auto".to_string(),
                    cycles: Some(1),
                    chunk: Some(ChunkSpec::absolute("512MiB")),
                    pattern_mode: Some(0),
                    pattern_param0: Some(0),
                    pattern_param1: Some(0),
                    ..Default::default()
                },
            ],
            cycle_order: None,
            legacy_metadata: None,
        }
    }

    pub fn create_tm5_compatible_config() -> Self {
        ModernConfig {
            config_format_version: CONFIG_VERSION.to_string(),
            application_name: format!("{} ({})", APP_NAME, APP_SHORT_NAME),
            metadata: ConfigMetadata {
                name: "TM5-Compatible Memory Test".to_string(),
                author: "tmr_user".to_string(),
                version: "1.0".to_string(),
                description: Some("TM5-compatible configuration: maximum memory allocation, every test over all of it".to_string()),
                created: Some("2025-06-29".to_string()),
                tested_with_version: APP_VERSION.to_string(),
            },
            system: SystemConfig {
                memory_strategy: MemoryStrategyConfig {
                    allocation_mode: "max_available".to_string(),
                    reserve_mb: Some(128), // TM5-style fixed reserve
                    reserve_percent: None,
                    reserve_gib: None,
                    default_extent: ExtentSpec::full_allocation(), // as a TM5 .cfg import
                    default_chunk: ChunkSpec::auto(),
                },
                cpu_config: CpuConfig { cpu_type: "cores".to_string(), usage_percent: 100, count: None },
                error_mode: "log".to_string(),
                timing: TimingConfig {
                    global_cycles: Some(3),
                    global_duration_secs: None,
                    default_test_cycles: Some(1), // TM5-style single runs
                    default_test_duration_secs: None,
                },
                large_pages: true,
                cpu_pinning: CpuPinningConfig::default(),
                memory_allocation: MemoryAllocationConfig::default(),
                channels: 2,
                seal: None,
                record: None,
                live: None,
                live_keep: None,
                seal_width: None,
                width: None,
                thread_priority: None,
            },
            test_sequence: vec![
                TestConfig {
                    enabled: true,
                    function: "Mem-StuckBitAuto".to_string(),
                    cycles: Some(1),
                    extent: Some(ExtentSpec::full_allocation()), // Override to test all memory
                    ..Default::default()
                },
                TestConfig {
                    enabled: true,
                    function: "Mem-SimpleV2-Auto".to_string(),
                    cycles: Some(1),
                    chunk: Some(ChunkSpec::absolute("16MB")), // TM5-style block size
                    pattern_mode: Some(1),
                    pattern_param0: Some(0x1E5F),
                    pattern_param1: Some(0x45357354),
                    ..Default::default()
                },
            ],
            cycle_order: None,
            legacy_metadata: None,
        }
    }
}

/// The first size of an imported `.cfg`'s 2 MiB-page requests (`largechunk=`), half TMR's own default (`DEFAULT_LARGE_CHUNK`, 128 MiB):
/// TMR's choice, not TM5's, which has no such setting (TODO 131, the owner). Threads end about one request apart when 2 MiB pages
/// run out, and a TM5 setup's shares are often small (2.22 GiB on a 12-thread, 32 GiB box), so their 4 KiB tails come out more even.
const IMPORT_LARGE_CHUNK: &str = "64MiB";

/// Test numbers, sorted, runs of three or more written as a range: `1, 3-15`
fn id_ranges(mut ids: Vec<u32>) -> String {
    ids.sort_unstable();
    ids.dedup();
    let mut parts: Vec<String> = Vec::new();
    let mut i = 0;
    while i < ids.len() {
        let mut j = i;
        while j + 1 < ids.len() && ids[j + 1] == ids[j] + 1 {
            j += 1;
        }
        match j - i {
            0 => parts.push(ids[i].to_string()),
            1 => parts.extend([ids[i].to_string(), ids[j].to_string()]),
            _ => parts.push(format!("{}-{}", ids[i], ids[j])),
        }
        i = j + 1;
    }
    parts.join(", ")
}

/// A structural problem in a TM5 `.cfg` (`LegacyConfig::parse_reporting`). Never an error: TM5 reads such a file, and community configs
/// must keep loading. But a crash can damage a `.cfg` with no visible sign, and each of these changes what the file runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CfgWarning {
    /// From 1, as an editor counts
    pub line: usize,
    pub message: String,
}

/// How many of a `.cfg`'s warnings are logged one by one; one line counts the rest (a file of garbage would fill the window's errors list)
const MAX_CFG_WARNINGS: usize = 20;

/// The keys TM5 reads in each of its `.cfg` sections (`TM5/mt_ini.inc`), lowercase, as TMR looks them up; TMR reads some of them
const TM5_MAIN_KEYS: &[&str] = &["config name", "config author", "cores", "tests", "time (%)", "cycles", "language", "test sequence"];
const TM5_MEMORY_KEYS: &[&str] = &[
    "channels", "interleave type", "single dimm width, bits", "operation block, byts", "testing window size (mb)",
    "lock memory granularity (mb)", "reserved memory for windows (mb)", "capable", "debug level",
];
const TM5_WINDOW_KEYS: &[&str] = &["windowposx", "windowposy"];
const TM5_TEST_KEYS: &[&str] = &[
    "enable", "time (%)", "function", "dll name", "pattern mode", "pattern param0", "pattern param1", "parameter", "test block size (mb)",
];

/// The keys TM5 reads in `section` (lowercase), `None` for a section it doesn't read. `[Test0]` to `[Test15]`, as TM5 names them
/// (`Test%li`), so not `[Test05]`.
fn tm5_section_keys(section: &str) -> Option<&'static [&'static str]> {
    match section {
        "main section" => Some(TM5_MAIN_KEYS),
        "global memory setup" => Some(TM5_MEMORY_KEYS),
        "window position" => Some(TM5_WINDOW_KEYS),
        _ => {
            let n = section.strip_prefix("test")?;
            n.parse::<u32>().is_ok_and(|i| i < 16 && i.to_string() == n).then_some(TM5_TEST_KEYS)
        }
    }
}

/// `text` trimmed as `GetPrivateProfileString` trims a line, a section's name, a key and a value: every character from NUL to the space
/// at both ends (measured, review of the `.cfg` warnings: a crash's run of NULs before a header or a key, or after a value, is read past),
/// not Unicode's other spaces, nor DEL
fn ini_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c <= ' ')
}

/// A value, `ini_trim`med, as TM5 0.12.3 takes it: one pair of matching quotes around it dropped, `"` or `'` (`GetPrivateProfileString`
/// does, measured: `"4"` is 4, an unmatched `"8` stays), then cut at its first `;`, an inline comment (0.12.3, `tm5.cpp` ~998-1008, for
/// every value; `TM5.asm`'s note of 2018-05-31 adds the comments, in an ini reader newer than the tree's `ini.asm`), and trimmed again.
/// A value that is only a comment is then empty, the key's default.
fn cfg_value(value: &str) -> &str {
    let unquoted = match value.as_bytes() {
        [quote @ (b'"' | b'\''), .., last] if last == quote => &value[1..value.len() - 1],
        _ => value,
    };
    ini_trim(unquoted.split_once(';').map_or(unquoted, |(before, _)| before))
}

/// A `.cfg` number as TM5 reads it (`tm5_number`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tm5Number {
    /// Its low 32 bits, negated (two's complement) when it has a `-`, as TM5's register holds it
    value: u32,
    source: u64,
    negative: bool,
    /// Written in hex, so said in hex
    hex: bool,
    /// More than 32 bits were written: TM5 keeps the low 32 (`shl eax,4` in its hex loop, `atodw` in decimal)
    wide: bool,
}

/// `text` as TM5 reads a number (`ini.asm` LoadIniSettingEx ~110-236; 0.12.3, `tm5.cpp` ~1009-1060, is the same): hex with a `0x`
/// (TM5's is lowercase; TMR takes `0X` too), with an `h` or `H` after its digits, or with a letter A-F among them; otherwise decimal,
/// after an optional `-` (TMR takes a `+` too). A `.` and the digits after it are dropped: TM5 scales the fraction only to divide it
/// away, so 100.5 is 100. `None` for text TM5 reads only by accident, which TMR refuses: a word ("eight" is 0xE to TM5), a sign on hex,
/// text after the number, `0x` alone. Any number of digits; only the low 32 bits count.
fn tm5_number(text: &str) -> Option<Tm5Number> {
    let (negative, unsigned) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let (digits, fraction, marked) = match unsigned.strip_prefix("0x").or_else(|| unsigned.strip_prefix("0X")) {
        Some(digits) => (digits, "", true),
        None => {
            let (body, suffixed) = unsigned.strip_suffix(['h', 'H']).map_or((unsigned, false), |body| (body, true));
            let (digits, fraction) = body.split_once('.').unwrap_or((body, ""));
            (digits, fraction, suffixed)
        }
    };
    let hex = marked || digits.chars().chain(fraction.chars()).any(|c| c.is_ascii_alphabetic());
    let radix = if hex { 16 } else { 10 };
    let all_digits = |s: &str| s.chars().all(|c| c.is_digit(radix));
    if digits.is_empty() || !all_digits(digits) || !all_digits(fraction) || (hex && unsigned.len() != text.len()) {
        return None;
    }
    let (mut value, mut wide) = (0u64, false);
    for d in digits.chars().filter_map(|c| c.to_digit(radix)) {
        value = value.wrapping_mul(radix as u64).wrapping_add(d as u64);
        if value > u32::MAX as u64 {
            wide = true;
        }
    }
    let source = if negative { value.wrapping_neg() } else { value };
    let value = if negative { (value as u32).wrapping_neg() } else { value as u32 };
    Some(Tm5Number { value, source, negative: negative && value != 0, hex, wide })
}

/// TM5's `Test Sequence` buffer, 128 bytes with its NUL (`mt_ini.inc` `szTestSequenceBuff`), and its table of steps (`TstSequencySize`)
const TM5_SEQUENCE_TEXT: usize = 127;
const TM5_SEQUENCE_ENTRIES: usize = 32;

/// `Test Sequence` read as TM5 reads it (`mt_ini.asm` SearchDigital and GetNumber ~352-423, the same in 0.12.3): its first 127 characters,
/// each run of digits a test number and anything between them a separator, and the first 32 numbers. A number keeps its low byte, as
/// TM5 stores it (`mov [edi],al`), so 258 is test 2, warned. A letter is refused: TM5 skips it as a separator, but it is a typo, not a
/// list. A separator other than commas and spaces, and anything TM5 doesn't read, is warned on `line`. TM5's own bug at exactly 32
/// entries (no end mark, so it runs two bytes after them as steps) isn't copied.
fn tm5_sequence(text: &str, line: usize, warnings: &mut Vec<CfgWarning>) -> Result<Vec<u32>, String> {
    let mut warn = |message: String| warnings.push(CfgWarning { line, message });
    let length = text.chars().count();
    if text.chars().skip(TM5_SEQUENCE_TEXT).any(|c| c.is_ascii_digit()) {
        warn(format!("[Main Section] Test Sequence is {length} characters; TM5 reads only the first {TM5_SEQUENCE_TEXT}, and so does TMR"));
    }
    let read: Vec<char> = text.chars().take(TM5_SEQUENCE_TEXT).collect();
    let (mut numbers, mut odd, mut wide, mut i) = (Vec::new(), None, Vec::new(), 0);
    while i < read.len() {
        let start = i;
        if read[i].is_ascii_digit() {
            while read.get(i).is_some_and(char::is_ascii_digit) {
                i += 1;
            }
            let digits: String = read[start..i].iter().collect();
            // The number mod 256: TM5's 32-bit sum, then its low byte
            let byte = digits.bytes().fold(0u8, |n, d| n.wrapping_mul(10).wrapping_add(d - b'0'));
            let significant = digits.trim_start_matches('0');
            if significant.len() > 3 || significant.parse::<u16>().is_ok_and(|n| n > 255) {
                wide.push(format!("{digits} as {byte}"));
            }
            numbers.push(byte as u32);
        } else if read[i].is_alphanumeric() {
            while read.get(i).is_some_and(|c| c.is_alphanumeric()) {
                i += 1;
            }
            let word: String = read[start..i].iter().collect();
            return Err(format!("TM5 config [Main Section] Test Sequence: '{}' is not a test number", cfg_quoted(&word)));
        } else {
            if read[i] != ',' && !read[i].is_whitespace() {
                odd.get_or_insert(read[i]);
            }
            i += 1;
        }
    }
    if let Some(c) = odd {
        warn(format!(
            "[Main Section] Test Sequence separates its numbers with '{}'; TM5 reads anything that isn't a digit as a separator, and \
             so does TMR",
            c.escape_debug()
        ));
    }
    if !wide.is_empty() {
        warn(format!(
            "[Main Section] Test Sequence: TM5 keeps only the low byte of each number, so reads {}, and so does TMR",
            wide.join(", ")
        ));
    }
    // A number of 16 or more ends the list (`to_modern_config`), so entries after one are no loss
    if numbers.len() > TM5_SEQUENCE_ENTRIES && !numbers[..TM5_SEQUENCE_ENTRIES].iter().any(|&n| n >= 16) {
        warn(format!(
            "[Main Section] Test Sequence has {} entries; TM5 runs only the first {TM5_SEQUENCE_ENTRIES}, and so does TMR",
            numbers.len()
        ));
    }
    numbers.truncate(TM5_SEQUENCE_ENTRIES);
    Ok(numbers)
}

/// A `.cfg`'s bytes as text, and the line of the first that isn't UTF-8, if any. `GetPrivateProfileStringA` reads any bytes, so they
/// must load, as an error stopped them: UTF-16 with its BOM (Notepad's "Unicode"), else UTF-8, a byte that isn't read as `�`, which a
/// file saved as ANSI (a comment in another script) has, or garbage a crash left.
fn cfg_text(bytes: &[u8]) -> (String, Option<usize>) {
    let utf16 =
        |pairs: &[[u8; 2]], unit: fn([u8; 2]) -> u16| String::from_utf16_lossy(&pairs.iter().map(|&pair| unit(pair)).collect::<Vec<_>>());
    match bytes {
        [0xFF, 0xFE, rest @ ..] => (utf16(rest.as_chunks::<2>().0, u16::from_le_bytes), None),
        [0xFE, 0xFF, rest @ ..] => (utf16(rest.as_chunks::<2>().0, u16::from_be_bytes), None),
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => (text.to_string(), None),
            Err(e) => {
                let line = bytes[..e.valid_up_to()].iter().filter(|&&b| b == b'\n').count() + 1;
                (String::from_utf8_lossy(bytes).into_owned(), Some(line))
            }
        },
    }
}

/// `warnings` logged as `<path>, line N: ...`, the first `MAX_CFG_WARNINGS`, then a count
fn log_cfg_warnings(path: &str, warnings: &[CfgWarning]) {
    for CfgWarning { line, message } in warnings.iter().take(MAX_CFG_WARNINGS) {
        log::warn!("{path}, line {line}: {message}");
    }
    if warnings.len() > MAX_CFG_WARNINGS {
        log::warn!("{path}: {} more warnings like these, not listed", warnings.len() - MAX_CFG_WARNINGS);
    }
}

/// A `.cfg` line as a warning quotes it: control characters escaped, so a crash's NULs show, and cut at 40 characters
fn cfg_quoted(text: &str) -> String {
    let mut quoted = String::new();
    for c in text.chars().take(40) {
        if c.is_control() {
            quoted.extend(c.escape_debug());
        } else {
            quoted.push(c);
        }
    }
    if text.chars().nth(40).is_some() {
        quoted.push_str("...");
    }
    quoted
}

/// One `.cfg` section as TM5 reads it: each key, lowercase, with its value and line, the first of a repeated key
#[derive(Default)]
struct CfgSection {
    /// As its header writes it
    name: String,
    keys: HashMap<String, (String, usize)>,
    /// Its header's
    line: usize,
}

impl CfgSection {
    fn get(&self, key: &str) -> Option<&String> {
        self.keys.get(&key.to_ascii_lowercase()).map(|(value, _)| value)
    }

    /// `key`'s line, the header's when it isn't there
    fn line_of(&self, key: &str) -> usize {
        self.keys.get(&key.to_ascii_lowercase()).map_or(self.line, |(_, line)| *line)
    }
}

impl LegacyConfig {
    /// A `.cfg` loaded, its warnings logged with its path and line (`read_file`). They are logged when the load then fails too: a
    /// damaged header can be why `[Main Section]` is missing.
    pub fn load_from_file(path: &str) -> Result<Self, String> {
        let (parsed, warnings) = Self::read_file(path)?;
        log_cfg_warnings(path, &warnings);
        parsed
    }

    /// The `.cfg` at `path` read (`cfg_text`, a line that isn't UTF-8 warned) and parsed (`parse_reporting`), with its warnings, not
    /// logged; or why it couldn't be read. `load_config` names the file in either error.
    fn read_file(path: &str) -> Result<(Result<Self, String>, Vec<CfgWarning>), String> {
        let bytes = fs::read(path).map_err(|e| format!("Failed to read legacy config file: {e}"))?;
        let (content, not_utf8) = cfg_text(&bytes);
        let mut warnings = Vec::new();
        if let Some(line) = not_utf8 {
            let message = "isn't UTF-8 text (a file saved as ANSI, or damage): TMR reads each byte that isn't as �".to_string();
            warnings.push(CfgWarning { line, message });
        }
        let parsed = Self::parse_reporting(&content, &mut warnings, crate::pattern::legacy_import());
        Ok((parsed, warnings))
    }

    /// `parse_reporting` without its warnings, for a test that checks only what a `.cfg`'s text loads as
    #[cfg(test)]
    pub(crate) fn parse_legacy_format(content: &str) -> Result<Self, String> {
        Self::parse_reporting(content, &mut Vec::new(), false)
    }

    /// A `.cfg`'s text read as TM5 reads it, through `GetPrivateProfileString` (as measured on Windows Server 2025, build 26100): names
    /// ignore case; lines, names and values ignore every character from NUL to the space around them (`ini_trim`), a crash's NULs among
    /// them; a repeated key keeps its first value; a repeated section is never read, so only the first one's keys count (they aren't
    /// merged); a header with no `]` names the section the rest of its line does, and text after the `]` is ignored; a value's matching
    /// quotes and a `;` comment after it are dropped (`cfg_value`). TMR also drops a leading UTF-8 BOM, which would cost TM5 a header on
    /// the first line.
    ///
    /// A missing key, an empty number and a missing section take TM5's defaults (`Tests` 6, `Cycles` 3, TM5's default `Test Sequence`).
    /// An empty text value stays empty, as TM5 0.12.3 reads it: an empty `Function` is one TMR doesn't know, and an empty `Test Sequence`
    /// every enabled test once (`to_modern_config`). A missing `[Main Section]` or `[Global Memory Setup]` is an error only in a file with
    /// neither TM5's header line nor any TM5 section, which is no `.cfg` at all (a broken JSON config falls back to this reader). Numbers
    /// are read as TM5 reads them (`tm5_number`), so a value TM5 reads only by accident is an error. `[TestN]` at or above `Tests` is left
    /// out, as TM5 never reads it.
    ///
    /// The structure only warns, into `warnings`, whether the load then succeeds or not. It warns on a line with NULs, a line that is
    /// neither a header nor a key=value (TM5's own text before the first header aside), a key before any section, a key or section TM5
    /// doesn't read, a header with no `]` or with a key=value after it, a repeated section or key, a missing section, a `[TestN]` at or
    /// above `Tests`, a number wider than 32 bits, a negative Parameter or Test Block Size, an odd `Test Sequence`, and a Tests, Channels
    /// or Lock Memory Granularity TMR clamps.
    fn parse_reporting(content: &str, warnings: &mut Vec<CfgWarning>, legacy_patterns: bool) -> Result<Self, String> {
        // Where a key=value line goes: nowhere before the first header (TM5's own text is there), into a section TM5 reads, or nowhere,
        // in one it doesn't or a repeated one
        enum Place {
            Preamble,
            Read(String),
            Unread,
        }
        let content = content.strip_prefix('\u{FEFF}').unwrap_or(content);
        // TM5's own first line (`mt_ini.inc` MainIniHeader), which every file TM5 wrote starts with
        let tm5_header = content.lines().next().is_some_and(|line| ini_trim(line).starts_with("Memory Test config file"));
        let mut sections: HashMap<String, CfgSection> = HashMap::new();
        let mut place = Place::Preamble;
        for (index, raw) in content.lines().enumerate() {
            let mut warn = |message: String| warnings.push(CfgWarning { line: index + 1, message });
            // A run of NULs is what a crash while the file was written leaves: read past at the ends of a line, a name or a value, as
            // TM5 reads past them, but said, as damage
            let nuls = raw.matches('\0').count();
            if nuls > 0 {
                warn(format!(
                    "{nuls} NUL byte{}, as a crash while the file was written leaves; TM5 ignores them around a name or a value, and \
                     so does TMR",
                    if nuls == 1 { "" } else { "s" }
                ));
            }
            let line = ini_trim(raw);
            // `;` is the INI comment. `#` has always been TMR's; TM5 reads such a line as a key it never asks for, so ignores it too.
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if let Some(header) = line.strip_prefix('[') {
                let (name, after) = header.split_once(']').unwrap_or((header, ""));
                let name = ini_trim(name);
                // Escaped for the text: a name a crash damaged may hold NULs, which a console doesn't show
                let shown = cfg_quoted(name);
                if !header.contains(']') {
                    warn(format!("\"{}\" has no closing ']'; TM5 reads it as the header of [{shown}], and so does TMR", cfg_quoted(line)));
                } else if after.contains('=') {
                    // A lost line break. Other text there costs nothing: anta777's three 2020 configs have "[Test6]    `"
                    warn(format!("\"{}\" has a key=value after its ']', which TM5 ignores, and so does TMR", cfg_quoted(line)));
                }
                let key = name.to_ascii_lowercase();
                place = if tm5_section_keys(&key).is_none() {
                    warn(format!("[{shown}] is not a section TM5 reads; TM5 and TMR ignore its keys"));
                    Place::Unread
                } else if let Some(first) = sections.get(&key) {
                    warn(format!(
                        "[{shown}] again (first at line {}): TM5 reads only the first, so it ignores the keys under this one, and so does \
                         TMR",
                        first.line
                    ));
                    Place::Unread
                } else {
                    sections.insert(key.clone(), CfgSection { name: name.to_string(), keys: HashMap::new(), line: index + 1 });
                    Place::Read(key)
                };
                continue;
            }
            let setting = line.split_once('=').map(|(key, value)| (ini_trim(key), ini_trim(value))).filter(|(key, _)| !key.is_empty());
            match (&place, setting) {
                (Place::Preamble, None) => {}
                (_, None) => warn(format!("\"{}\" is neither a [section] header nor a key=value; TM5 and TMR ignore it", cfg_quoted(line))),
                (Place::Preamble, Some(_)) => warn(format!("\"{}\" comes before any [section]; TM5 and TMR ignore it", cfg_quoted(line))),
                (Place::Unread, Some(_)) => {}
                (Place::Read(key_of_section), Some((key, value))) => {
                    let Some(section) = sections.get_mut(key_of_section) else { continue };
                    let lower = key.to_ascii_lowercase();
                    if !tm5_section_keys(key_of_section).unwrap_or_default().contains(&lower.as_str()) {
                        warn(format!("\"{}\" in [{}]: not a key TM5 reads, so TM5 and TMR ignore it", cfg_quoted(line), section.name));
                    } else if let Some((first, first_line)) = section.keys.get(&lower) {
                        warn(format!(
                            "\"{}\" in [{}] repeats the key of line {first_line}; TM5 keeps that first value, {}, and so does TMR",
                            cfg_quoted(line),
                            section.name,
                            cfg_quoted(first)
                        ));
                    } else {
                        section.keys.insert(lower, (cfg_value(value).to_string(), index + 1));
                    }
                }
            }
        }

        // A key's number (`tm5_number`), `None` when it is missing or empty: TM5 reads an empty value as a missing one. Text that isn't a
        // number is an error, not the default TM5 makes it: an unreadable Parameter used to make a strided test sequential, silently. A
        // number wider than 32 bits keeps its low 32, as TM5's register does, with a warning
        fn number(
            section: &CfgSection, name: &str, key: &str, warnings: &mut Vec<CfgWarning>, warn_wide: bool,
        ) -> Result<Option<Tm5Number>, String> {
            let Some(text) = section.get(key).filter(|text| !text.is_empty()) else { return Ok(None) };
            let n = tm5_number(text).ok_or_else(|| format!("TM5 config [{name}] {key}={}: not a number", cfg_quoted(text)))?;
            if n.wide && warn_wide {
                let kept = if n.hex { format!("0x{:X}", n.value) } else { n.value.to_string() };
                let handling = if matches!(key, "Pattern Param0" | "Pattern Param1") {
                    "patterns=legacy uses that value; the original is recorded"
                } else {
                    "TMR uses that value"
                };
                let message =
                    format!("[{name}] {key}={} is wider than 32 bits; TM5 keeps the low 32 bits, {kept}; {handling}", cfg_quoted(text));
                warnings.push(CfgWarning { line: section.line_of(key), message });
            }
            Ok(Some(n))
        }
        // A key TM5 takes from 0 up. A '-' is refused: TM5 checks the number without it against the range, then stores it negated, which
        // no such key reads as meant (Cycles=-3 is 253 cycles)
        fn num(section: &CfgSection, name: &str, key: &str, default: u32, warnings: &mut Vec<CfgWarning>) -> Result<u32, String> {
            match number(section, name, key, warnings, true)? {
                None => Ok(default),
                Some(n) if n.negative => Err(format!(
                    "TM5 config [{name}] {key}={}: negative, which TM5 checks against its range without the '-' and then stores negated; \
                     TMR refuses it",
                    cfg_quoted(section.get(key).map_or("", String::as_str))
                )),
                Some(n) => Ok(n.value),
            }
        }
        // A key whose TM5 range is every 32-bit number, 0x80000000 to 0x7FFFFFFF (Pattern Mode, Pattern Param0 and Param1, Parameter,
        // Test Block Size): a negative one is its two's complement, as TM5 stores it
        fn signed(section: &CfgSection, name: &str, key: &str, default: u32, warnings: &mut Vec<CfgWarning>) -> Result<u32, String> {
            Ok(number(section, name, key, warnings, true)?.map_or(default, |n| n.value))
        }
        // A value TMR takes only within `lo..=hi` is clamped into it, with a warning
        fn clamped(section: &CfgSection, name: &str, key: &str, value: u32, (lo, hi): (u32, u32), warnings: &mut Vec<CfgWarning>) -> u32 {
            let kept = value.clamp(lo, hi);
            if kept != value {
                let bound = if value < lo { format!("below {lo}") } else { format!("above {hi}") };
                let message = format!("[{name}] {key}={value} is {bound}; TMR uses {kept}");
                warnings.push(CfgWarning { line: section.line_of(key), message });
            }
            kept
        }

        // A missing section is every one of its keys missing, as TM5 reads it, in a file TM5 would take for its own: one with TM5's first
        // line or any section TM5 reads. A file with neither is no .cfg (load_config falls back to this reader for a JSON config that
        // doesn't parse, whose run on defaults would hide it)
        let tm5_file = tm5_header || !sections.is_empty();
        for (key, name) in [("main section", "Main Section"), ("global memory setup", "Global Memory Setup")] {
            if sections.contains_key(key) {
                continue;
            }
            if !tm5_file {
                return Err(format!("Missing [{name}]"));
            }
            warnings.push(CfgWarning { line: 1, message: format!("no [{name}]: TM5 gives each of its keys its default, and so does TMR") });
        }
        let absent = CfgSection::default();

        let main = sections.get("main section").unwrap_or(&absent);
        let ms = "Main Section";
        let tests_in_play = clamped(main, ms, "Tests", num(main, ms, "Tests", 6, warnings)?, (1, 16), warnings);
        let test_sequence = match main.get("test sequence") {
            None => None,
            Some(text) => Some(tm5_sequence(text, main.line_of("test sequence"), warnings)?),
        };
        let main_section = LegacyMainSection {
            // TM5's own defaults (`mt_ini.inc` szDefCfgName, szDefCfgAuthor)
            config_name: main.get("config name").map_or("Default", String::as_str).to_string(),
            config_author: main.get("config author").map_or("serj", String::as_str).to_string(),
            cores: num(main, ms, "Cores", 0, warnings)?,
            tests: tests_in_play,
            time_percent: num(main, ms, "Time (%)", 100, warnings)?,
            // TM5's DefTestingCycles
            cycles: num(main, ms, "Cycles", 3, warnings)?,
            test_sequence,
        };

        let memory = sections.get("global memory setup").unwrap_or(&absent);
        let gms = "Global Memory Setup";
        let lock = "Lock Memory Granularity (Mb)";
        let memory_setup = LegacyMemorySetup {
            // TM5's own default when the key is missing (mt_ini.inc: DefWindowSizeMB = 1024). In TMR it only sizes the import's blocks
            // (codes 0-3 are fractions of it, larger blocks are capped at it): a thread's memory is its whole share, not a window
            testing_window_size_mb: num(memory, gms, "Testing Window Size (Mb)", 1024, warnings)?,
            reserved_memory_mb: num(memory, gms, "Reserved Memory for Windows (Mb)", 128, warnings)?,
            // TM5 takes 1-3; TMR any from 1, as its command line's channels=: it only multiplies the SimpleTest stride
            channels: clamped(memory, gms, "Channels", num(memory, gms, "Channels", 2, warnings)?, (1, u32::MAX), warnings),
            interleave_type: num(memory, gms, "Interleave Type", 1, warnings)?,
            // TM5 takes 1-512; TMR up to 1024, its largest request (`hugechunk`, 1 GiB), which the step each thread's share rounds to
            // (`memory_allocation`) must not exceed
            lock_granularity_mb: clamped(memory, gms, lock, num(memory, gms, lock, 16, warnings)?, (1, 1024), warnings),
        };

        // TM5 loads its default enabled RefreshStable slot even when [Test0] is absent. Feed an empty section through the same
        // field defaults; an explicit section (including Enable=0) wins. The seal is independent of Test Sequence.
        sections.entry("test0".to_string()).or_default();

        // Parse tests. A field a present `[TestN]` omits takes TM5's own per-slot default (`DefTestParam.inc`), not TMR's generic
        // 0/"Unknown": deleting `Enable=1` from a declared test leaves it enabled in TM5 (`TableEnableTst` is all 1), and e.g. Test2's
        // own default `Parameter` is 254, not 0. TM5 reads only the slots below `Tests` (`mt_ini.asm` ~338-340), so one at or above it is
        // left out before its function is looked at. An undeclared slot below it is left out too, the owner's call (2026-11-12,
        // `doc/tm5_absolutnew_validation_2026-11-12.md`), so a Test Sequence that names one is an error.
        let mut tests = Vec::new();
        for i in 0..16u32 {
            let Some(test) = sections.get(&format!("test{i}")) else { continue };
            if i >= tests_in_play {
                let message = format!(
                    "[{}] is at or above Tests={tests_in_play}: TM5 reads only [Test0] to [Test{}], so it ignores this one, and so \
                     does TMR",
                    test.name,
                    tests_in_play - 1
                );
                warnings.push(CfgWarning { line: test.line, message });
                continue;
            }
            let name = format!("Test{i}");
            let name = name.as_str();
            let d = i as usize;
            // TM5's range for these two is every 32-bit number, read as signed: 0x80000000 and up, and 3000000000 too, are negative to it
            let parameter = signed(test, name, "Parameter", TM5_DEFAULT_PARAMETER[d], warnings)?;
            let written = |key: &str| cfg_quoted(test.get(key).map_or("", String::as_str));
            // Each test TMR imports runs a negative Parameter as 0 (`mtests0.asm`): SimpleTest's `Channels * Parameter - 1` is then below
            // 1, MirrorMove128's jump is skipped (`jle NoJump`), and MirrorMove's only other values are 2 to 4
            let parameter = if (parameter as i32) < 0 {
                let message = format!(
                    "[{name}] Parameter={} is {} to TM5, which runs a negative one as 0 (SimpleTest sequential, MirrorMove the whole \
                     block, MirrorMove128 no jump), and so does TMR",
                    written("parameter"),
                    parameter as i32
                );
                warnings.push(CfgWarning { line: test.line_of("parameter"), message });
                0
            } else {
                parameter
            };
            // A negative one runs as TM5's shift to bytes leaves it (`chunk_spec`)
            let block = "Test Block Size (Mb)";
            let test_chunk_size_mb = signed(test, name, block, TM5_DEFAULT_BLOCK_SIZE_MB[d], warnings)?;
            if (test_chunk_size_mb as i32) < 0 {
                let leaves = match tm5_negative_block_mib(test_chunk_size_mb) {
                    None => "it negative, so runs the window".to_string(),
                    Some(1) if test_chunk_size_mb & 0xFFF == 0 => "0, so runs 1 MiB".to_string(),
                    Some(mib) => format!("{mib} MiB"),
                };
                let message = format!(
                    "[{name}] {block}={} is {} to TM5, which shifts it to bytes in 32 bits; that leaves {leaves}, and so does TMR",
                    written("test block size (mb)"),
                    test_chunk_size_mb as i32
                );
                warnings.push(CfgWarning { line: test.line_of(block), message });
            }
            let mut param = |key: &str, default: u64| -> Result<(u64, String), String> {
                let n = number(test, name, key, warnings, legacy_patterns)?;
                Ok((
                    n.map_or(default, |n| n.source),
                    test.get(key).filter(|s| !s.is_empty()).cloned().unwrap_or_else(|| format!("{default:#x}")),
                ))
            };
            let (pattern_param0, text0) = param("Pattern Param0", TM5_DEFAULT_PATTERN_PARAM0[d])?;
            let (pattern_param1, text1) = param("Pattern Param1", TM5_DEFAULT_PATTERN_PARAM1[d])?;
            tests.push(LegacyTest {
                id: i,
                enabled: num(test, name, "Enable", 1, warnings)? == 1,
                time_percent: num(test, name, "Time (%)", 100, warnings)?,
                function: test.get("function").cloned().unwrap_or_else(|| TM5_DEFAULT_FUNCTION[d].to_string()),
                pattern_mode: signed(test, name, "Pattern Mode", TM5_DEFAULT_PATTERN_MODE[d], warnings)?,
                pattern_param0,
                pattern_param1,
                written_params: Some([text0, text1]),
                parameter,
                test_chunk_size_mb,
            });
        }

        Ok(LegacyConfig { main_section, memory_setup, tests })
    }

    // Convert legacy config to modern config v2.0
    /// Every `[TestN]` becomes a test with the id `"N"` and its `Enable=`, `Test Sequence` the `cycle_order` and `Cycles` the run's cycles
    /// (TODO 74). Test 0 is TM5's RefreshStable, which TM5 runs around every step: TMR's seal. Enabled, the run is sealed and a `0` step is
    /// a seal check (`Seal-Check`); disabled, the run is unsealed. TM5 skips a disabled step and one at or above `Tests`, and stops reading
    /// `Test Sequence` at a number of 16 or more. Without a `Test Sequence`, TM5's default one runs. What the import changes or skips is
    /// logged.
    pub fn to_modern_config(&self) -> Result<ModernConfig, String> {
        let mut notes = Vec::new();
        let modern = self.convert(&mut notes);
        for (level, line) in &notes {
            log::log!(*level, "{line}");
        }
        modern
    }

    /// `to_modern_config`, its notes (each a level and a line) into `notes` rather than the log
    fn convert(&self, notes: &mut Vec<(log::Level, String)>) -> Result<ModernConfig, String> {
        self.convert_with_patterns(notes, crate::pattern::legacy_import())
    }

    fn convert_with_patterns(&self, notes: &mut Vec<(log::Level, String)>, legacy_patterns: bool) -> Result<ModernConfig, String> {
        let mut test_sequence = Vec::new();
        let mut sealed = false;
        // TM5's Interleave Type 0 on two channels or more: a SimpleTest's bus is 128 bits, so it walks in 128 B visits
        let interleave_0 = self.memory_setup.interleave_type == 0 && self.memory_setup.channels >= 2;
        if interleave_0 {
            let line = "TM5 config: Interleave Type=0, TM5's 128-bit bus: each strided SimpleTest visits 128 B every 2 x Parameter \
                        lines, as TM5's does; TM5's pattern words for it aren't reproduced";
            notes.push((log::Level::Info, line.to_string()));
        }
        for test in &self.tests {
            if test.id == 0 {
                // TM5 never calls a disabled test 0 (`MainThread.asm` ~373-381), so its function doesn't matter then
                if test.enabled && test.function != "RefreshStable" {
                    return Err(format!(
                        "TM5 Test0 is {}, not RefreshStable: TM5 runs test 0 around every step, \
                                    as TMR's seal, and TMR only runs it as RefreshStable",
                        test.function
                    ));
                }
                sealed = test.enabled;
                test_sequence.push(TestConfig {
                    id: Some("0".to_string()),
                    enabled: test.enabled,
                    function: "Seal-Check".to_string(),
                    cycles: Some(1),
                    chunk: Some(self.chunk_spec(test)),
                    ..Default::default()
                });
                continue;
            }
            // A disabled test is declared, so a `Test Sequence` that names it skips it. TM5 never loads a disabled test's function
            // (`callDLL.asm` ~558-565), so one TMR doesn't know stays declared, disabled, under the name the .cfg gives
            let function = match Self::map_legacy_function(&test.function) {
                Ok(function) => function,
                Err(e) if test.enabled => return Err(e),
                Err(_) => {
                    let id = Some(test.id.to_string());
                    test_sequence.push(TestConfig { id, enabled: false, function: test.function.clone(), ..Default::default() });
                    continue;
                }
            };
            {
                let (verify_reps, write_read_cycles, test_reps) = self.repetition(test);
                let mirror = match Self::mirror_mode(test) {
                    Err(e) if !test.enabled => {
                        log::info!("TM5 Test{} is disabled: {e}", test.id);
                        None
                    }
                    other => other?,
                };

                // A SimpleTest's mode becomes a native program (pattern spec v2): its intent's family and switching, then mixed data and
                // switching (`Program::from_tm5_mode`), or a native family's number that family alone, on Mem-SimpleV2-Auto: at the run's
                // width
                // (`width=`, else the widest the CPU has, TODO 99), every width writing one image.
                // With patterns=legacy it keeps TMR's numbered mode (spec 1), to compare, on the same test (there is no scalar test). No
                // other function reads the pattern fields, so they get none.
                let simple = function == "Mem-SimpleV2-Auto";
                let mode = if simple { Self::tm5_pattern_mode(test, notes) } else { test.pattern_mode };
                let tm5_pattern = simple.then_some(Tm5PatternSource {
                    mode,
                    param0: test.pattern_param0,
                    param1: test.pattern_param1,
                    written: test.written_params.clone(),
                    legacy_inputs: legacy_patterns,
                });
                let (function, program, pattern) = match function.as_str() {
                    "Mem-SimpleV2-Auto" if legacy_patterns => {
                        (function, None, Some((mode, u64::from(test.pattern_param0 as u32), u64::from(test.pattern_param1 as u32))))
                    }
                    "Mem-SimpleV2-Auto" => match crate::pattern::Program::from_tm5_mode(mode)
                        .or_else(|| crate::pattern::Family::from_number(mode).map(crate::pattern::Program::single))
                    {
                        Some(program) => (function, Some(program.names()), None),
                        // Not one of TM5's: kept as the TMR mode it names
                        None => (function, None, Some((mode, test.pattern_param0, test.pattern_param1))),
                    },
                    _ => (function, None, None),
                };
                // A mirror test's Parameter becomes its mode; a SimpleTest's is its stride, or under Interleave Type 0 its walk's
                // (`interleave_0_walk`, when the test is built), which TMR's numbered modes walk a line a visit
                let parameter = mirror.is_none().then_some(test.parameter);
                if simple && interleave_0 && test.parameter > 1 && program.is_none() {
                    let period = 2 * test.parameter as u64;
                    let line = format!(
                        "TM5 Test{}: Interleave Type=0 visits 128 B, two lines, every {period} lines; TMR's numbered modes have no grouped \
                         walk, so this one visits one line every {period}",
                        test.id
                    );
                    notes.push((log::Level::Warn, line));
                }
                // An imported RefreshStable flushes each chunk before its sleep, as the scalar Mem-Refresh it ran on until TODO 99 did
                // always: a chunk the .cfg sizes inside the caches would otherwise verify cached copies. The built-in Mem-RefreshAuto
                // doesn't (its extent is twice the caches)
                let flush_before_verify = (function == "Mem-RefreshAuto").then_some(true);
                if interleave_0 && test.enabled && function == "Mem-BlockMove" {
                    let line = format!(
                        "TM5 Test{} (BlockMove): Interleave Type=0 moves TM5's blocks 128 B at a time; TMR's Mem-BlockMove runs as for \
                         type 1",
                        test.id
                    );
                    notes.push((log::Level::Warn, line));
                }
                test_sequence.push(TestConfig {
                    id: Some(test.id.to_string()),
                    enabled: test.enabled,
                    function,

                    // One pass per plan cycle; TM5 `Time (%)` is per-chunk dwell, set below (TODO 79 B2)
                    cycles: Some(1),

                    // `extent` unset is the default, the full allocation: every TM5 test visits every locked page, walking its AWE window
                    // over them (TODO 76)
                    chunk: Some(self.chunk_spec(test)),

                    verify_reps,
                    write_read_cycles,
                    test_reps,

                    program,
                    pattern_mode: pattern.map(|p| p.0),
                    pattern_param0: pattern.map(|p| p.1),
                    pattern_param1: pattern.map(|p| p.2),
                    tm5_pattern,
                    mirror,
                    parameter,
                    flush_before_verify,
                    ..Default::default()
                });
            }
        }
        let declared: std::collections::HashSet<u32> = test_sequence.iter().filter_map(|t| t.id.as_deref()?.parse().ok()).collect();
        let tests_in_play = self.main_section.tests;
        let sequence = match &self.main_section.test_sequence {
            Some(sequence) => sequence.as_slice(),
            None => {
                let line = format!(
                    "TM5 config: no Test Sequence, so TM5 runs its default, {}, and so does TMR",
                    TM5_DEFAULT_SEQUENCE.map(|n| n.to_string()).join(",")
                );
                notes.push((log::Level::Info, line));
                &TM5_DEFAULT_SEQUENCE[..]
            }
        };
        let written = self.main_section.test_sequence.is_some();
        let (mut cycle_order, mut above, mut undefined) = (Vec::new(), Vec::new(), Vec::new());
        for (k, &n) in sequence.iter().enumerate() {
            if n >= 16 {
                if k == 0 {
                    return Err(format!(
                        "TM5 Test Sequence starts with {n}: TM5 stops reading it at a number of 16 or more, so the cycle would run nothing"
                    ));
                }
                break;
            }
            // TM5 loads no test at or above Tests, so its entries find it disabled (`MainThread.asm` ~577-587): TM5's own default MT.cfg
            // has Tests=6 and ten such entries, so they are one line, not a warning each
            if n >= tests_in_play {
                above.push(n);
                continue;
            }
            if !declared.contains(&n) {
                if written {
                    return Err(format!("TM5 Test Sequence names test {n}, which the .cfg doesn't define"));
                }
                undefined.push(n);
                continue;
            }
            cycle_order.push(n.to_string());
        }
        if !above.is_empty() {
            let line = format!(
                "TM5 Test Sequence: TM5 skips its entries for tests {}, which are at or above Tests={tests_in_play}, and so does TMR",
                id_ranges(above)
            );
            notes.push((log::Level::Info, line));
        }
        if !undefined.is_empty() {
            let line = format!(
                "TM5's default Test Sequence names tests {} the .cfg doesn't define; TMR skips them (TM5 would run its own default \
                 for each)",
                id_ranges(undefined)
            );
            notes.push((log::Level::Warn, line));
        }
        if !sequence.is_empty() && cycle_order.is_empty() {
            return Err(format!(
                "TM5 Test Sequence runs no test: each of its entries is at or above Tests={tests_in_play}{}, so the cycle would run \
                 nothing",
                if written { "" } else { " or a test the .cfg doesn't define" }
            ));
        }

        let (cpu_config, cpu_pinning) = self.cpu_settings();
        self.log_repetition();
        self.warn_cores_above(crate::cpu_topology::logical_cpu_ids().len());
        Ok(ModernConfig {
            config_format_version: CONFIG_VERSION.to_string(),
            application_name: format!("{} ({})", APP_NAME, APP_SHORT_NAME),
            metadata: ConfigMetadata {
                name: format!("{} (Legacy Converted)", self.main_section.config_name),
                author: self.main_section.config_author.clone(),
                version: "1.0".to_string(),
                description: Some("Converted from legacy TestMem5 config".to_string()),
                created: None,
                tested_with_version: APP_VERSION.to_string(),
            },
            system: SystemConfig {
                memory_strategy: MemoryStrategyConfig {
                    allocation_mode: "max_available".to_string(),
                    reserve_mb: Some(self.memory_setup.reserved_memory_mb),
                    reserve_percent: None,
                    reserve_gib: None,
                    default_extent: ExtentSpec::full_allocation(),
                    default_chunk: ChunkSpec::auto(),
                },
                cpu_config,
                error_mode: "log".to_string(),
                timing: TimingConfig {
                    // TM5's 0 is "until stopped"
                    global_cycles: (self.main_section.cycles > 0).then_some(self.main_section.cycles),
                    global_duration_secs: None, // TM5 doesn't use duration
                    default_test_cycles: None,  // Each test has its own from Time(%)
                    default_test_duration_secs: None,
                },
                large_pages: true,
                cpu_pinning,
                memory_allocation: self.memory_allocation(),
                channels: self.memory_setup.channels,
                seal: Some(if sealed { "tmr" } else { "off" }.to_string()),
                record: None,
                live: None,
                live_keep: None,
                seal_width: None,
                width: None,
                thread_priority: None,
            },
            test_sequence,
            // An empty Test Sequence, every enabled test once, in file order
            cycle_order: if sequence.is_empty() { None } else { Some(cycle_order) },
            legacy_metadata: Some(LegacyMetadata {
                tm5_cycles: self.main_section.cycles,
                tm5_time_percent: self.main_section.time_percent,
                tm5_channels: self.memory_setup.channels,
                tm5_window_mb: self.memory_setup.testing_window_size_mb,
                tm5_lock_mb: self.memory_setup.lock_granularity_mb.max(1),
                tm5_interleave_type: self.memory_setup.interleave_type,
            }),
        })
    }

    /// TM5's Cores is a worker count. Both ALL (0) and fixed counts use logical CPUs with no responsiveness reserve.
    fn cpu_settings(&self) -> (CpuConfig, CpuPinningConfig) {
        let n = self.main_section.cores;
        (CpuConfig { cpu_type: "threads".into(), usage_percent: 100, count: (n > 0).then_some(n) }, CpuPinningConfig {
            skip_spec: "0".into(),
            ..CpuPinningConfig::default()
        })
    }

    /// TMR's allocation settings, each thread's share rounded as TM5 rounds it (TODO 131): down to the `.cfg`'s Lock Memory Granularity
    /// (`MainThread.asm` ~153-262), never up into the reserve the `.cfg` asks for. As `blkround=down blkroundtarget=`, at least
    /// `largefloor` and a multiple of it, as the step must be: TM5's default 16 MiB is exactly that, an odd one goes up to the next.
    /// And 2 MiB pages asked for `IMPORT_LARGE_CHUNK` at a time.
    fn memory_allocation(&self) -> MemoryAllocationConfig {
        let defaults = MemoryAllocationConfig::default();
        let floor_mib = parse_size_string(&defaults.large_floor).map_or(16, |b| b / BYTES_PER_MIB as usize);
        let step_mib = (self.memory_setup.lock_granularity_mb as usize).max(1).next_multiple_of(floor_mib);
        MemoryAllocationConfig {
            share_round: RoundDirection::Down.to_string(),
            share_round_step: Some(format!("{step_mib}MiB")),
            large_chunk: Some(IMPORT_LARGE_CHUNK.to_string()),
            ..defaults
        }
    }

    /// TM5 `Test Block Size (Mb)` as a TMR chunk (TODO 79 B1), based on `mt_ini.asm:287-303` and `MainThread.asm:627-661`.
    /// Codes 0-3 resolve against the thread's memory (`ChunkMode::Tm5Block`): the smaller of tm5_window and the extent, / (V + 1).
    /// Codes 1-3 floor to Lock Memory Granularity; code 0 keeps the whole size to avoid almost doubling work through overlap.
    /// 4 and up are binary megabytes, clamped to tm5_window and floored to 4 KiB; a negative one is what TM5's shift to bytes leaves
    /// (`tm5_negative_block_mib`). tm5_window is the `.cfg`'s own `Testing Window Size`,
    /// not TMR's extent, which for an import is the full allocation. A size that differs from the plain fraction or value is logged.
    fn chunk_spec(&self, test: &LegacyTest) -> ChunkSpec {
        let tm5_window = self.memory_setup.testing_window_size_mb as u64 * BYTES_PER_MIB;
        let granule = crate::test_memory::GRANULE as u64;
        let lock = self.memory_setup.lock_granularity_mb.max(1) as u64 * BYTES_PER_MIB;
        let (size, what) = match test.test_chunk_size_mb {
            code @ 0..=3 => {
                let divisor = code + 1;
                let part = tm5_window / divisor as u64;
                let floored = crate::tests::tm5_block_size(tm5_window as usize, divisor, lock as usize) as u64;
                if floored != part {
                    log::info!(
                        "TM5 Test{} ({}): Test Block Size {} = .cfg window/{} = {:.2} MiB -> {} MiB (TM5 floors it to the {} MiB Lock Memory Granularity; a thread with less memory than the window takes the fraction of its memory)",
                        test.id,
                        test.function,
                        code,
                        divisor,
                        part as f64 / BYTES_PER_MIB as f64,
                        floored / BYTES_PER_MIB,
                        lock / BYTES_PER_MIB
                    );
                }
                return ChunkSpec::tm5_block(tm5_window / BYTES_PER_MIB, divisor, lock / BYTES_PER_MIB);
            }
            // A negative one as TM5's shift to bytes leaves it, warned when the .cfg is read
            raw if (raw as i32) < 0 => {
                let size = tm5_negative_block_mib(raw).map_or(tm5_window, |mib| mib as u64 * BYTES_PER_MIB);
                (size.min(tm5_window), format!("{} MiB", size / BYTES_PER_MIB))
            }
            mb => {
                let requested = mb as u64 * BYTES_PER_MIB;
                if requested > tm5_window {
                    log::info!(
                        "TM5 Test{} ({}): Test Block Size {} MiB is more than the {} MiB .cfg window; the chunk is the .cfg window",
                        test.id,
                        test.function,
                        mb,
                        tm5_window / BYTES_PER_MIB
                    );
                }
                (requested.min(tm5_window), format!("{mb} MiB"))
            }
        };
        // TM5 floors to 4 KiB, at least 4 KiB
        let chunk = (size / granule).max(1) * granule;
        if chunk != size {
            log::info!(
                "TM5 Test{} ({}): Test Block Size {} = {what} = {:.2} MiB -> {} KiB chunk (a multiple of 4 KiB)",
                test.id,
                test.function,
                test.test_chunk_size_mb,
                size as f64 / BYTES_PER_MIB as f64,
                chunk / 1024
            );
        }
        ChunkSpec::absolute(&format!("{}KiB", chunk / 1024))
    }

    /// The Pattern Mode a SimpleTest runs. TM5 reads only its low byte, 1 or 2 that mode and anything else mode 0 (`mtests0.asm`
    /// ~1887-1894), from any 32-bit number. A number TMR names (one of its numbered modes or a native family's) stays TMR's, though TM5
    /// runs it as mode 0: TMR's extension, which no shipped config uses.
    fn tm5_pattern_mode(test: &LegacyTest, notes: &mut Vec<(log::Level, String)>) -> u32 {
        let mode = test.pattern_mode;
        if crate::pattern::is_pattern_mode(mode) {
            return mode;
        }
        let runs = match mode & 0xFF {
            low @ (1 | 2) => low,
            _ => 0,
        };
        let line = format!(
            "TM5 Test{} ({}): Pattern Mode {} isn't a mode TMR names; TM5 reads only its low byte, so runs mode {runs}, and so does TMR",
            test.id, test.function, mode as i32
        );
        notes.push((log::Level::Warn, line));
        runs
    }

    /// TM5's MirrorMove and MirrorMove128 read `Parameter` differently; TMR's mirror tests take one `MirrorMode` (TODO 85). MirrorMove: 2
    /// or 4 is that many subblocks, 3 is refused, and any other value is the whole block (`mtests0.asm` ~1152-1157). MirrorMove128: the
    /// jump, in 128 B units (~1527-1543). `None` for every other test.
    fn mirror_mode(test: &LegacyTest) -> Result<Option<MirrorMode>, String> {
        match test.function.as_str() {
            "MirrorMove" => match test.parameter {
                2 | 4 => Ok(Some(MirrorMode::Subblocks(test.parameter))),
                3 => Err(format!(
                    "TM5 Test{} (MirrorMove): Parameter = 3, {}. Set Parameter to 2 or 4 \
                                  (subblocks) or 0 (the whole block)",
                    test.id,
                    MirrorMode::THREE_SUBBLOCKS
                )),
                _ => Ok(Some(MirrorMode::Whole)),
            },
            "MirrorMove128" => Ok(Some(MirrorMode::Jump(test.parameter))),
            _ => Ok(None),
        }
    }

    /// TM5 `Time (%)` as per-chunk repetition (TODO 79 B2), returned as (`verify_reps`, `write_read_cycles`, `test_reps`). N = test % x
    /// global % / 2000, at least 1 (`mtests0.asm` ST_Check :298-308, MirrorMove_Check :1135-1145, MirrorMove128_Check :1566-1576): how long
    /// each chunk is worked, not passes over the extent. SimpleTest does 4 x (1 fill + N verifies). MirrorMove does N passes, and each is a
    /// round trip: its two ends cross the middle, so every pair is swapped twice, as in TMR's test op (TODO 85). RefreshStable ignores
    /// `Time (%)`. BlockMove reads it too, but no shipped config uses it and TMR's BlockMove has its own loop, so it is left at its
    /// default.
    fn repetition(&self, test: &LegacyTest) -> (Option<u32>, Option<u32>, Option<u32>) {
        let n = (test.time_percent as u64 * self.main_section.time_percent as u64 / 2000).max(1) as u32;
        match test.function.as_str() {
            "SimpleTest" => (Some(n), Some(4), None),
            "MirrorMove" | "MirrorMove128" => (None, None, Some(n)),
            _ => (None, None, None),
        }
    }

    /// `repetition`'s passes per chunk where they aren't TM5's default 5, in one line for the import, the tests grouped by their figure:
    /// `TM5 Time (%) x global 50 = passes per chunk (TM5's default is 5): Tests 1, 3-15 at 100% = 2; Test 2 at 255% = 6`
    /// A `.cfg` whose Cores asks for more testers than the PC has logical CPUs: TM5 runs that many testers, sharing the CPUs; TMR runs
    /// one thread a CPU, so each takes a bigger share of the memory (`cpu_selection::thread_count` clamps the count). Said, not refused.
    fn warn_cores_above(&self, cpus: usize) -> Option<String> {
        let cores = self.main_section.cores as usize;
        if cores <= cpus || cpus == 0 {
            return None;
        }
        let line = format!(
            "TM5 config: Cores={cores} is more than this PC's {cpus} logical CPUs. TM5 runs {cores} testers sharing them; TMR runs {cpus} \
             threads, one a CPU, each with a bigger share of the memory"
        );
        log::warn!("{line}");
        Some(line)
    }

    fn log_repetition(&self) {
        let mut groups: Vec<(u32, u32, Vec<u32>)> = Vec::new();
        for test in self.tests.iter().filter(|t| t.id != 0 && Self::map_legacy_function(&t.function).is_ok()) {
            let n = (test.time_percent as u64 * self.main_section.time_percent as u64 / 2000).max(1) as u32;
            if n == 5 || !matches!(test.function.as_str(), "SimpleTest" | "MirrorMove" | "MirrorMove128") {
                continue;
            }
            match groups.iter_mut().find(|(percent, passes, _)| (*percent, *passes) == (test.time_percent, n)) {
                Some((_, _, ids)) => ids.push(test.id),
                None => groups.push((test.time_percent, n, vec![test.id])),
            }
        }
        if groups.is_empty() {
            return;
        }
        let parts: Vec<String> = groups
            .into_iter()
            .map(|(percent, passes, ids)| {
                let noun = if ids.len() == 1 { "Test" } else { "Tests" };
                format!("{noun} {} at {percent}% = {passes}", id_ranges(ids))
            })
            .collect();
        log::info!(
            "TM5 Time (%) x global {} = passes per chunk (TM5's default is 5): {}",
            self.main_section.time_percent,
            parts.join("; ")
        );
    }

    // Map legacy function names to modern equivalents

    fn map_legacy_function(legacy_name: &str) -> Result<String, String> {
        match legacy_name {
            // TM5 legacy names -> new prefixed names, the -Auto tests: at the run's width (`width=`, else the widest the CPU has, TODO 99).
            // TMR has no scalar tests, and its startup gate requires AVX2
            "RefreshStable" => Ok("Mem-RefreshAuto".to_string()),
            "SimpleTest" => Ok("Mem-SimpleV2-Auto".to_string()),
            // Both mirrors run Mem-MirrorV2-Auto, at the run's width; the 128 in MirrorMove128 is its swap size, not a vector width (TODO
            // 85)
            "MirrorMove" | "MirrorMove128" => Ok("Mem-MirrorV2-Auto".to_string()),
            "BlockMove" => Ok("Mem-BlockMove".to_string()),
            // Also accept new names directly, a name without a width as its -Auto test
            "Mem-Refresh" => Ok("Mem-RefreshAuto".to_string()),
            "Mem-Simple" => Ok("Mem-SimpleV2-Auto".to_string()),
            "Mem-Mirror" => Ok("Mem-MirrorV2-Auto".to_string()),
            "Mem-Mirror128" => Ok("Mem-MirrorV2-128".to_string()),
            "Mem-Mirror256" => Ok("Mem-MirrorV2-256".to_string()),
            "Mem-Mirror512" => Ok("Mem-MirrorV2-512".to_string()),
            "Mem-BlockMove" => Ok("Mem-BlockMove".to_string()),
            "Mem-StuckBit" => Ok("Mem-StuckBitAuto".to_string()),
            "Mem-CacheBust" => Ok("Mem-CacheBust".to_string()),
            "Mem-Random" => Ok("Mem-Random".to_string()),
            "Mem-Stride" => Ok("Mem-Stride".to_string()),
            // v2 test names (accepted directly)
            "Mem-SimpleV2" => Ok("Mem-SimpleV2-Auto".to_string()),
            "Mem-MirrorV2" => Ok("Mem-MirrorV2-Auto".to_string()),
            "Mem-MirrorV2-128" => Ok("Mem-MirrorV2-128".to_string()),
            "Mem-MirrorV2-256" => Ok("Mem-MirrorV2-256".to_string()),
            "Mem-MirrorV2-512" => Ok("Mem-MirrorV2-512".to_string()),
            "Mem-MirrorV2-Auto" => Ok("Mem-MirrorV2-Auto".to_string()),
            _ => Err(format!("Unknown legacy test function: '{}'", cfg_quoted(legacy_name))),
        }
    }
}

/// Worker and memory settings for Run setup. Reading a .cfg here does not convert or log its test plan.
pub(crate) fn read_setup_settings(path: &str) -> Result<crate::frontend::preflight::SetupSettings, String> {
    use crate::frontend::preflight::SetupSettings;
    let found = crate::home::config_path(path).map_err(|looked| format!("Config file does not exist: {path} ({looked})"))?;
    let file = found.to_string_lossy();
    let extension = found.extension().and_then(|e| e.to_str()).unwrap_or_default();
    if !extension.eq_ignore_ascii_case("cfg") {
        match ModernConfig::load_from_file(&file) {
            Ok(config) => {
                config.validate_system()?;
                return Ok(SetupSettings {
                    manifest_preview: Vec::new(),
                    cpu: config.system.cpu_settings(),
                    plan_priorities: config.system.thread_priority.as_deref().map(str::parse).transpose()?.into_iter().collect(),
                    memory: config.to_memory_strategy(),
                    blocks: config.system.memory_allocation,
                });
            }
            Err(e) if extension.eq_ignore_ascii_case("json") => return Err(e),
            Err(_) => {}
        }
    }
    let (parsed, _) = LegacyConfig::read_file(&file)?;
    let legacy = parsed?;
    let (cpu, pinning) = legacy.cpu_settings();
    Ok(SetupSettings {
        manifest_preview: Vec::new(),
        plan_priorities: Vec::new(),
        cpu: crate::cpu_selection::CpuSettings { cpus: cpu.cpus(), cpu_type: cpu.cpu_type, pinning },
        memory: EnhancedMemoryStrategy {
            allocation_mode: AllocationMode::ReserveFromAvailable {
                reserve: ReserveAmount::Bytes(u64::from(legacy.memory_setup.reserved_memory_mb) * BYTES_PER_MIB),
            },
        },
        blocks: legacy.memory_allocation(),
    })
}

// Configuration loader that handles both formats. `path` as typed, from the current folder; a relative one not there, from the configs
// folder in TMR's home (`home::find`, TODO 104).
pub fn load_config(path: &str) -> Result<ModernConfig, String> {
    let found = crate::home::config_path(path).map_err(|looked| format!("Config file does not exist: {path} ({looked})"))?;
    let found = found.display().to_string();
    let path = found.as_str();

    // Try to detect format by file extension (in any case: `MT.CFG`) or content
    let extension = std::path::Path::new(path).extension().map(|extension| extension.to_ascii_lowercase());
    let config = if extension.as_deref() == Some("json".as_ref()) {
        ModernConfig::load_from_file(path)?
    } else if extension.as_deref() == Some("cfg".as_ref()) {
        // Legacy format (v1.0). Its errors name it: "Missing [Main Section]" alone doesn't say which file
        LegacyConfig::load_from_file(path).and_then(|legacy| legacy.to_modern_config()).map_err(|e| format!("{path}: {e}"))?
    } else {
        // Try JSON first, then legacy. If neither parses, say why for both: one of the two messages is the real problem, and it isn't
        // always the second. The .cfg's warnings are logged only when it loads as one: a JSON file that doesn't parse would have its
        // lines warned as TM5's
        match ModernConfig::load_from_file(path) {
            Ok(config) => config,
            Err(json_err) => {
                let (legacy, warnings) = LegacyConfig::read_file(path).unwrap_or_else(|e| (Err(e), Vec::new()));
                match legacy.and_then(|l| l.to_modern_config()) {
                    Ok(config) => {
                        log_cfg_warnings(path, &warnings);
                        config
                    }
                    Err(cfg_err) => return Err(format!("{path} is neither a TMR JSON config ({json_err}) nor a TM5 .cfg ({cfg_err})")),
                }
            }
        }
    };
    config.validate_system()?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1 << 20;

    fn test(id: u32, function: &str, time_percent: u32, block: u32) -> LegacyTest {
        LegacyTest {
            id,
            enabled: true,
            time_percent,
            function: function.to_string(),
            pattern_mode: 0,
            pattern_param0: 0,
            pattern_param1: 0,
            written_params: None,
            parameter: 0,
            test_chunk_size_mb: block,
        }
    }

    /// A `1usmus_v3.cfg`-like setup: 880 MiB window, global `Time (%)` as given.
    fn legacy(global_time: u32, tests: Vec<LegacyTest>) -> LegacyConfig {
        LegacyConfig {
            main_section: LegacyMainSection {
                config_name: "t".to_string(),
                config_author: "t".to_string(),
                cores: 0,
                tests: 16,
                time_percent: global_time,
                cycles: 3,
                // An empty Test Sequence: every enabled test once, in file order
                test_sequence: Some(Vec::new()),
            },
            memory_setup: LegacyMemorySetup {
                testing_window_size_mb: 880,
                reserved_memory_mb: 128,
                channels: 2,
                interleave_type: 1,
                lock_granularity_mb: 16,
            },
            tests,
        }
    }

    /// TODO 79 B1, TODO 76: code 0 is the `.cfg`'s window, 1-3 are window fractions floored to the Lock Memory Granularity (16 MiB here) as
    /// TM5 does, 4 and up are binary megabytes clamped to the window. A thread with less memory than the window (500 MiB) takes them as
    /// fractions of its memory, as TM5 does, and the plan can tell they shrank. Every import covers the full allocation.
    #[test]
    fn tm5_block_size_codes_are_window_fractions() {
        let tests = [0, 1, 2, 3, 4, 1536].iter().enumerate().map(|(i, &block)| test(i as u32 + 1, "SimpleTest", 100, block)).collect();
        let modern = legacy(100, tests).to_modern_config().unwrap();
        let configs = modern.get_test_configs().unwrap();
        let chunks = |extent: usize| -> Vec<usize> { configs.iter().map(|(name, c)| c.calculate_chunk_size(name, extent) / MIB).collect() };
        // The 880 MiB window; window/2 = 440 -> 432, window/3 = 293.33 -> 288, window/4 = 220 -> 208 (each floored to 16 MiB, as TM5 does);
        // 4 MiB; 1536 MiB clamped to the window.
        assert_eq!(chunks(5 * 1024 * MIB), [880, 432, 288, 208, 4, 880]);
        // 500 MiB of memory: code 0 keeps all 500; 250 -> 240, 166.67 -> 160, 125 -> 112; 4; and a
        // literal 1536 MiB simply capped to 500 (its own 4 KiB floor, unreached here, not the lock granularity's)
        assert_eq!(chunks(500 * MIB), [500, 240, 160, 112, 4, 500]);
        let shrunk: Vec<bool> = configs.iter().map(|(name, c)| c.resolve_chunk(name, 500 * MIB).shrunk_by_memory()).collect();
        assert_eq!(shrunk, [true, true, true, true, false, true]);
        assert!(!configs.iter().any(|(name, c)| c.resolve_chunk(name, 5 * 1024 * MIB).shrunk_by_memory()));
        assert_eq!(modern.system.memory_strategy.default_extent.mode, "full_allocation");
        let meta = modern.legacy_metadata.as_ref().unwrap();
        assert_eq!((meta.tm5_window_mb, meta.tm5_lock_mb), (880, 16));
    }

    /// A .cfg's Cores above the PC's logical CPUs is said (TMR runs one thread a CPU, TM5 that many testers), never refused; a missing
    /// Testing Window Size is TM5's 1024
    #[test]
    fn cores_above_the_cpus_warn_and_a_missing_window_is_tm5s_default() {
        let mut cfg = legacy(100, Vec::new());
        cfg.main_section.cores = 32;
        let line = cfg.warn_cores_above(12).expect("a warning");
        assert!(line.contains("Cores=32 is more than this PC's 12 logical CPUs") && line.contains("TMR runs 12 threads"), "{line}");
        assert_eq!(cfg.warn_cores_above(32), None);
        cfg.main_section.cores = 0;
        assert_eq!(cfg.warn_cores_above(12), None, "0 is every CPU");
        let text = "[Main Section]\nCores=0\n[Global Memory Setup]\nChannels=2\n";
        assert_eq!(LegacyConfig::parse_legacy_format(text).unwrap().memory_setup.testing_window_size_mb, 1024);
    }

    /// The import's one Time (%) line lists its tests as ranges: sorted, runs of three or more joined
    #[test]
    fn test_numbers_read_as_ranges() {
        assert_eq!(id_ranges(vec![15, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14]), "1, 3-15");
        assert_eq!(id_ranges(vec![2]), "2");
        assert_eq!(id_ranges(vec![7, 6, 9]), "6, 7, 9");
    }

    #[test]
    fn an_omitted_native_rounding_step_follows_largefloor_and_an_explicit_step_survives_export() {
        let mut alloc: MemoryAllocationConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(alloc.share_rounding().unwrap(), ShareRounding {
            step_bytes: 16 * BYTES_PER_MIB,
            direction: RoundDirection::Up,
            floor_bytes: 16 * BYTES_PER_MIB,
        });
        alloc.set_block_param("largefloor", "32MiB");
        alloc.set_block_param("largechunk", "256MiB");
        assert_eq!(alloc.share_rounding().unwrap().step_bytes, 32 * BYTES_PER_MIB);
        let json = serde_json::to_value(alloc).unwrap();
        assert!(json.get("share_round_step").is_none());
        let mut restored: MemoryAllocationConfig = serde_json::from_value(json).unwrap();
        assert_eq!(restored.share_rounding().unwrap().step_bytes, 32 * BYTES_PER_MIB);

        restored.set_block_param("blkroundtarget", "1GiB");
        let pinned = serde_json::to_value(&restored).unwrap();
        assert_eq!(pinned["share_round_step"], "1GiB");
        let old_plan: MemoryAllocationConfig = serde_json::from_value(pinned).unwrap();
        assert_eq!(old_plan.share_rounding().unwrap().step_bytes, 1024 * BYTES_PER_MIB);
        restored.set_block_param("blkroundtarget", "16MiB");
        assert!(restored.share_rounding().unwrap_err().contains("multiple of largefloor"));
    }

    #[test]
    fn huge_only_rounds_to_whole_pages_and_never_falls_back_below_one_page() {
        let mut alloc = MemoryAllocationConfig { min_page_size: "1GB".into(), huge_chunk: "4GiB".into(), ..Default::default() };
        let gib = PageSizeLevel::Huge.bytes() as u64;
        let pages = |alloc: &MemoryAllocationConfig| {
            let rounding = alloc.share_rounding().unwrap();
            (rounding.step_bytes, rounding.floor_bytes)
        };
        assert_eq!(pages(&alloc), (gib, gib));
        alloc.set_block_param("blkroundtarget", "3GiB");
        assert_eq!(pages(&alloc), (3 * gib, gib));
        for incompatible in ["256MiB", "1536MiB"] {
            alloc.set_block_param("blkroundtarget", incompatible);
            let error = alloc.share_rounding().unwrap_err();
            assert!(error.contains(&format!("blkroundtarget={incompatible}")), "{error}");
            assert!(error.contains("minpage=huge maxpage=huge") && error.contains("omit blkroundtarget to use 1 GiB"), "{error}");
        }
        alloc.min_page_size = "large".into();
        assert_eq!(pages(&alloc), (1536 * BYTES_PER_MIB, 16 * BYTES_PER_MIB));
    }

    /// TODO 131: an import rounds each share down to the `.cfg`'s Lock Memory Granularity, as TM5 does, never up into the reserve; at
    /// least `largefloor` (16 MiB) and a multiple of it, as the step must be. It asks for 2 MiB pages 64 MiB at a time, half TMR's own
    /// default. The rest of the allocation settings are TMR's own.
    #[test]
    fn an_import_rounds_shares_down_to_its_lock_granularity() {
        let step = |lock_mb: u32| {
            let mut cfg = legacy(100, vec![test(1, "SimpleTest", 100, 16)]);
            cfg.memory_setup.lock_granularity_mb = lock_mb;
            let alloc = cfg.to_modern_config().unwrap().system.memory_allocation;
            assert_eq!(alloc.share_round, "down");
            let rounding = alloc.share_rounding().unwrap();
            assert_eq!(rounding.direction, RoundDirection::Down);
            (rounding.step_bytes / BYTES_PER_MIB) as u32
        };
        assert_eq!([step(16), step(1), step(20), step(32), step(512)], [16, 16, 32, 32, 512]);
        let alloc = legacy(100, Vec::new()).to_modern_config().unwrap().system.memory_allocation;
        assert_eq!(alloc.block_sizing().unwrap().large_chunk, 64 * MIB, "half TMR's own 128 MiB");
        let defaults = MemoryAllocationConfig::default();
        assert_eq!(defaults.block_sizing().unwrap().large_chunk, 128 * MIB);
        assert_eq!((alloc.min_page_size, alloc.max_page_size), (defaults.min_page_size, defaults.max_page_size));
    }

    /// Code 0 keeps the window size even when it is not a multiple of lock granularity (`Ollie.cfg`: 1236 MiB, lock 16 MiB).
    #[test]
    fn tm5_block_size_code_0_keeps_the_window_without_lock_rounding() {
        let mut cfg = legacy(100, vec![test(1, "SimpleTest", 100, 0)]);
        cfg.memory_setup.testing_window_size_mb = 1236;
        let modern = cfg.to_modern_config().unwrap();
        let configs = modern.get_test_configs().unwrap();
        let (name, config) = &configs[0];
        assert_eq!(config.calculate_chunk_size(name, 5 * 1024 * MIB) / MIB, 1236);
    }

    /// Flooring code 0 from 500 to 496 MiB makes two overlapping chunks and 992 MiB of work. Keep a capped extent as one chunk.
    #[test]
    fn tm5_block_size_code_0_keeps_a_capped_extent_as_one_chunk() {
        for (window_mb, extent_mb) in [(880, 500), (1236, 1236)] {
            let mut cfg = legacy(100, vec![test(1, "SimpleTest", 100, 0)]);
            cfg.memory_setup.testing_window_size_mb = window_mb;
            let modern = cfg.to_modern_config().unwrap();
            let configs = modern.get_test_configs().unwrap();
            let (name, config) = &configs[0];
            let (extent, spread) = crate::test_memory::resolve_layout(config, name, extent_mb * MIB).unwrap();
            assert_eq!(extent, extent_mb * MIB);
            assert_eq!((spread.chunk(), spread.count(), spread.walked(), spread.overlap()), (extent, 1, extent, 0));
        }
    }

    /// TODO 76: an imported RefreshStable covers the full allocation too, and as TM5's test 0 it is the seal check (TODO 74). TODO 99:
    /// elsewhere it is Mem-RefreshAuto, flushing each chunk before its sleep as the scalar Mem-Refresh it used to be did.
    #[test]
    fn imported_refresh_covers_the_full_allocation() {
        let modern = legacy(100, vec![test(0, "RefreshStable", 100, 0), test(4, "RefreshStable", 100, 0)]).to_modern_config().unwrap();
        let configs = modern.get_test_configs().unwrap();
        assert_eq!(configs.iter().map(|(name, _)| *name).collect::<Vec<_>>(), ["Seal-Check", "Mem-RefreshAuto"]);
        for (name, config) in &configs {
            assert_eq!(config.calculate_extent_size(name, 5 * 1024 * MIB), 5 * 1024 * MIB);
        }
        assert!(configs[1].1.flush_before_verify, "the refresh test doesn't flush");
        assert!(!configs[0].1.flush_before_verify, "the seal check flushes");
    }

    /// TODO 99: a .cfg's TMR names without a width (and TM5's own) import as -Auto tests, at the run's width; TMR has no scalar tests. A
    /// name with a width keeps it.
    #[test]
    fn widthless_names_import_as_auto_tests() {
        let tests =
            ["Mem-Refresh", "Mem-StuckBit", "Mem-Simple", "Mem-SimpleV2", "Mem-Mirror", "Mem-MirrorV2", "Mem-Mirror256", "SimpleTest"]
                .iter()
                .enumerate()
                .map(|(i, f)| test(i as u32 + 1, f, 100, 0))
                .collect();
        let modern = legacy(100, tests).to_modern_config().unwrap();
        let functions: Vec<&str> = modern.test_sequence.iter().map(|t| t.function.as_str()).collect();
        assert_eq!(functions, [
            "Mem-RefreshAuto", "Mem-StuckBitAuto", "Mem-SimpleV2-Auto", "Mem-SimpleV2-Auto", "Mem-MirrorV2-Auto", "Mem-MirrorV2-Auto",
            "Mem-MirrorV2-256", "Mem-SimpleV2-Auto"
        ]);
    }

    /// An invalid extent or chunk spec stops the run: no fallback to the default, which would test something the config didn't ask for. A
    /// removed mode such as `fraction` is one.
    #[test]
    fn invalid_specs_are_errors() {
        let mut modern = legacy(100, vec![test(1, "SimpleTest", 100, 16)]).to_modern_config().unwrap();
        assert!(modern.get_test_configs().is_ok());

        modern.test_sequence[0].chunk = Some(ChunkSpec { mode: "fraction".to_string(), fraction: Some(0.5), ..Default::default() });
        let err = modern.get_test_configs().unwrap_err();
        assert!(err.contains("Mem-SimpleV2") && err.contains("chunk") && err.contains("fraction"), "{err}");

        modern.test_sequence[0].chunk = None;
        modern.system.memory_strategy.default_chunk = ChunkSpec { mode: "bogus".to_string(), ..Default::default() };
        let err = modern.get_test_configs().unwrap_err();
        assert!(err.contains("default chunk"), "{err}");

        modern.system.memory_strategy.default_chunk = ChunkSpec::auto();
        modern.test_sequence[0].extent = Some(ExtentSpec { mode: "bogus".to_string(), ..Default::default() });
        let err = modern.get_test_configs().unwrap_err();
        assert!(err.contains("test_sequence[0] ('Mem-SimpleV2-Auto')") && err.contains("extent"), "{err}");

        modern.test_sequence[0].extent = None;
        modern.system.memory_strategy.default_extent = ExtentSpec { mode: "bogus".to_string(), ..Default::default() };
        let err = modern.get_test_configs().unwrap_err();
        assert!(err.contains("default extent"), "{err}");

        // A bad cache-target scale is an error, not the tier default; no scale is the default.
        modern.system.memory_strategy.default_extent = ExtentSpec::full_allocation();
        for bad in ["L3x4", "L2/0", "DRAM*200", "DRAM-FULLX"] {
            modern.test_sequence[0].extent =
                Some(ExtentSpec { mode: "cache".to_string(), target: Some(bad.to_string()), ..Default::default() });
            assert!(modern.get_test_configs().is_err(), "{bad} should be rejected");
        }
        modern.test_sequence[0].extent =
            Some(ExtentSpec { mode: "cache".to_string(), target: Some("L3".to_string()), ..Default::default() });
        assert!(modern.get_test_configs().is_ok());
        assert!(matches!(CacheTarget::parse("L3"), Some(CacheTarget::L3 { scale }) if scale == 0.5));
        assert!(matches!(CacheTarget::parse("DRAM"), Some(CacheTarget::Dram { scale }) if scale == 4.0));

        // A zero size is an error, not a test of nothing
        modern.test_sequence[0].extent = Some(ExtentSpec::absolute("0"));
        assert!(modern.get_test_configs().is_err());
        modern.test_sequence[0].extent = None;

        // So is a pattern mode that doesn't exist; 13 does. The import gave the test a native program, and a test takes a program or a
        // mode, not both
        modern.test_sequence[0].pattern_mode = Some(7);
        let err = modern.get_test_configs().unwrap_err();
        assert!(err.contains("pattern_mode 7"), "{err}");
        modern.test_sequence[0].pattern_mode = Some(13);
        let err = modern.get_test_configs().unwrap_err();
        assert!(err.contains("not both"), "{err}");
        modern.test_sequence[0].program = None;
        assert!(modern.get_test_configs().is_ok());

        // 12 and 14 are 20 and 30 now, and refused, saying so (TODO 97). A native family's number is a program of it alone, on a SimpleTest
        // only
        for (old, new) in [(12, 20), (14, 30)] {
            modern.test_sequence[0].pattern_mode = Some(old);
            let err = modern.get_test_configs().unwrap_err();
            assert!(
                err.contains(&format!("pattern_mode {old} is not a mode (TMR's mode {old} is {new} since")) && err.contains("20, 30"),
                "{err}"
            );
        }
        modern.test_sequence[0].pattern_mode = Some(31);
        let configs = modern.get_test_configs().unwrap();
        let (_, config) = &configs[0];
        assert_eq!(
            (config.pattern_mode, config.native_program()),
            (None, Some(crate::pattern::Program::single(crate::pattern::Family::Switch)))
        );
        let mut mirror = modern.clone();
        mirror.test_sequence[0].function = "Mem-MirrorV2-Auto".into();
        assert!(
            mirror.get_test_configs().unwrap_err().contains("only the Mem-SimpleV2 tests, Mem-Sequence and the page exchange's tests run")
        );

        // A program must name families TMR has, on a SimpleTest
        modern.test_sequence[0].pattern_mode = None;
        modern.test_sequence[0].program = Some(vec!["ident".into(), "zigzag".into()]);
        assert!(modern.get_test_configs().unwrap_err().contains("zigzag"));
        modern.test_sequence[0].program = Some(vec!["random".into(), "switch".into()]);
        assert!(modern.get_test_configs().is_ok());
    }

    /// A Bench pair of a numbered mode runs the mode its name gives when its entry names none, as the built-in one does (the second review:
    /// `Bench-Init-TMR-30` ran mode 10).
    #[test]
    fn a_bench_pair_runs_the_mode_its_name_gives() {
        let mut modern = legacy(100, vec![test(1, "SimpleTest", 100, 16)]).to_modern_config().unwrap();
        for (function, mode) in [("Bench-Init-TMR-30", Some(30)), ("Bench-Verify-TM5-2", Some(2)), ("Bench-Init-Ident", None)] {
            modern.test_sequence[0] = TestConfig { enabled: true, function: function.to_string(), ..Default::default() };
            let configs = modern.get_test_configs().unwrap();
            assert_eq!(configs[0].1.pattern_mode, mode, "{function}");
        }
        modern.test_sequence[0].pattern_mode = Some(20);
        assert_eq!(modern.get_test_configs().unwrap()[0].1.pattern_mode, Some(20), "the entry's mode wins");
    }

    /// Mem-Sequence's `sequence` and `order` load on it alone; a stride step needs a parameter; it runs native patterns only (TODO 97).
    #[test]
    fn mem_sequence_entries() {
        let mut modern = legacy(100, vec![test(1, "SimpleTest", 100, 16)]).to_modern_config().unwrap();
        let entry = |sequence: Option<&str>, order: Option<&str>| TestConfig {
            enabled: true,
            function: "Mem-Sequence".to_string(),
            sequence: sequence.map(String::from),
            order: order.map(String::from),
            ..Default::default()
        };
        let mut load = |t: TestConfig| {
            modern.test_sequence[0] = t;
            modern.get_test_configs().map(|c| c[0].1.clone())
        };
        let config = load(entry(Some("W 2R RW 2R@random"), Some("reverse"))).unwrap();
        let seq = config.sequence();
        assert_eq!((seq.name(), seq.order), ("W 2R RW 2R@random".to_string(), crate::sequence::Order::Reverse));
        assert_eq!(load(entry(None, None)).unwrap().sequence().name(), "W 5R");
        assert!(load(entry(Some("W R@stride"), None)).unwrap_err().contains("parameter"));
        assert!(load(TestConfig { parameter: Some(8), ..entry(Some("W R@stride"), None) }).is_ok());
        assert!(load(entry(Some("W 2W"), None)).unwrap_err().contains("never reads"));
        assert!(load(entry(None, Some("sideways"))).unwrap_err().contains("forward, reverse"));
        assert!(load(TestConfig { pattern_mode: Some(30), ..entry(None, None) }).unwrap_err().contains("native patterns only"));
        let quiet = load(TestConfig { pattern_mode: Some(32), ..entry(None, None) }).unwrap();
        assert_eq!(quiet.native_program(), Some(crate::pattern::Program::single(crate::pattern::Family::Quiet)));
        assert!(load(TestConfig { program: Some(vec!["header".into()]), ..entry(None, None) }).is_ok());
        let not_it = TestConfig { enabled: true, function: "Mem-StuckBitAuto".into(), sequence: Some("W R".into()), ..Default::default() };
        assert!(load(not_it).unwrap_err().contains("only Mem-Sequence reads"));
    }

    #[test]
    fn explicit_periods_are_per_test_and_survive_config_export() {
        let mut modern = legacy(100, vec![test(1, "SimpleTest", 100, 16)]).to_modern_config().unwrap();
        for function in ["Mem-SimpleV2-128", "Mem-SimpleV2-256", "Mem-SimpleV2-512", "Mem-SimpleV2-Auto", "Mem-Sequence"] {
            for period in [1, 3, 512, 513, AccessGeometry::MAX_PERIOD] {
                modern.test_sequence[0] = TestConfig {
                    enabled: true,
                    function: function.into(),
                    period_lines: Some(period),
                    order: (function == "Mem-Sequence").then(|| "stride".into()),
                    ..Default::default()
                };
                for channels in [1, 2, 4, 8] {
                    modern.system.channels = channels;
                    let exported = serde_json::to_string(&modern).unwrap();
                    let reloaded: ModernConfig = serde_json::from_str(&exported).unwrap();
                    let config = reloaded.get_test_configs().unwrap()[0].1.clone();
                    let context = config.parameter_context.unwrap();
                    assert_eq!(context.access, Some(AccessGeometry { period_lines: period, group_lines: 1 }));
                    assert_eq!(context.stride_elements, Some((period - 1) * 8));
                    assert_eq!(context.raw_parameter, 0, "explicit periods cannot acquire a channels multiplier");
                }
            }
        }
        let base = TestConfig { enabled: true, function: "Mem-SimpleV2-Auto".into(), ..Default::default() };
        for (entry, message) in [
            (TestConfig { period_lines: Some(0), ..base.clone() }, "\"period_lines\" must be"),
            (TestConfig { period_lines: Some(usize::MAX), ..base.clone() }, "\"period_lines\" must be"),
            (TestConfig { group_lines: Some(1), ..base.clone() }, "requires \"period_lines\""),
            (TestConfig { period_lines: Some(2), parameter: Some(0), ..base.clone() }, "not both"),
            (TestConfig { period_lines: Some(2), group_lines: Some(3), ..base.clone() }, "\"group_lines\""),
            (TestConfig { period_lines: Some(2), function: "Mem-Refresh".into(), ..base.clone() }, "only SimpleTest"),
            (TestConfig { period_lines: Some(2), function: "Mem-Sequence".into(), ..base.clone() }, "requires a strided pass"),
        ] {
            modern.test_sequence[0] = entry;
            assert!(modern.get_test_configs().unwrap_err().contains(message), "{message}");
        }
    }

    #[test]
    fn grouped_geometry_rejects_unread_settings_and_legacy_overrides() {
        let mut modern = legacy(100, vec![test(1, "SimpleTest", 100, 16)]).to_modern_config().unwrap();
        for function in ["Mem-SimpleV2-Auto", "Mem-Sequence"] {
            for group in [2, 4, 8, 16] {
                modern.test_sequence[0] = TestConfig {
                    enabled: true,
                    function: function.into(),
                    period_lines: Some(512),
                    group_lines: Some(group),
                    order: (function == "Mem-Sequence").then(|| "stride".into()),
                    ..Default::default()
                };
                let mut config = modern.get_test_configs().unwrap()[0].1.clone();
                assert_eq!(config.parameter_context.as_ref().unwrap().access.unwrap().group_lines, group);
                config.pattern_mode = Some(0);
                config.program = None;
                assert!(validate_access(&config).unwrap_err().contains("requires native patterns"), "a CLI legacy override");
                config.pattern_mode = None;
                config.sequence = Some(Box::new(crate::sequence::Sequence::default()));
                assert!(validate_access(&config).unwrap_err().contains("requires a strided pass"), "a CLI sequence override");
                modern.test_sequence[0].pattern_mode = Some(crate::pattern::Family::Random.number());
                assert!(modern.get_test_configs().is_ok(), "numeric native family aliases remain native");
                modern.test_sequence[0].pattern_mode = None;
                modern.test_sequence[0].period_lines = Some(513);
                assert!(modern.get_test_configs().unwrap_err().contains("divisible"));
            }
        }
        assert!(AccessGeometry::new(2, 4).unwrap_err().contains("at least"));
        assert!(AccessGeometry::new(16, 0).unwrap_err().contains("\"group_lines\""));
    }

    #[test]
    fn access_geometry_examples_load_with_equal_work_per_geometry() {
        let inputs = [
            include_str!("../research/access_geometry/configs/combined.json"),
            include_str!("../research/access_geometry/configs/combined-reverse.json"),
            include_str!("../research/access_geometry/configs/baseline-compatible.json"),
        ];
        for (i, text) in inputs.into_iter().enumerate() {
            let config: ModernConfig = serde_json::from_str(text).unwrap();
            config.validate_system().unwrap();
            let plan = config.plan().unwrap();
            assert_eq!(plan.steps.len(), if i < 2 { 12 } else { 3 });
            if i < 2 {
                for function in ["Mem-SimpleV2-Auto", "Mem-Sequence"] {
                    let defs: Vec<_> = plan.tests.iter().filter(|t| t.function == function).collect();
                    assert_eq!(defs.len(), 6);
                    let mut geometries: Vec<_> = defs
                        .iter()
                        .map(|t| {
                            let a = t.config.parameter_context.as_ref().unwrap().access.unwrap();
                            (a.period_lines, a.group_lines)
                        })
                        .collect();
                    geometries.sort_unstable();
                    assert_eq!(geometries, [(512, 1), (512, 2), (512, 4), (512, 8), (512, 16), (513, 1)]);
                    let first = &defs[0].config;
                    for def in &defs {
                        assert_eq!(def.config.write_read_cycles, first.write_read_cycles);
                        assert_eq!(def.config.verify_reps, first.verify_reps);
                        assert_eq!(def.config.native_program(), first.native_program());
                        assert_eq!(def.config.calculate_chunk_size(function, 1 << 30), first.calculate_chunk_size(function, 1 << 30));
                    }
                }
            }
        }
    }

    /// The page exchange's settings load on its tests alone: `exchange_share` and `exchange_stores` on all three, `exchange_invert` (a
    /// percentage) on the copy; they run native patterns only (TODO 28).
    #[test]
    fn page_exchange_entries() {
        use crate::exchange::{Share, Stores};
        let mut modern = legacy(100, vec![test(1, "SimpleTest", 100, 16)]).to_modern_config().unwrap();
        let entry = |function: &str| TestConfig { enabled: true, function: function.to_string(), ..Default::default() };
        let mut load = |t: TestConfig| {
            modern.test_sequence[0] = t;
            modern.get_test_configs().map(|c| c[0].1.clone())
        };
        for name in crate::exchange::NAMES {
            let set = TestConfig { exchange_share: Some("node".into()), exchange_stores: Some("NT".into()), ..entry(name) };
            let ctx = load(set).unwrap().parameter_context.expect("the exchange's settings");
            assert_eq!((ctx.exchange_share, ctx.exchange_stores), (Some(Share::Node), Some(Stores::Nt)), "{name}");
            assert!(load(TestConfig { exchange_stores: Some("wb".into()), ..entry(name) }).unwrap_err().contains("cached or nt"));
            let program = load(TestConfig { program: Some(vec!["switch".into(), "ident".into()]), ..entry(name) }).unwrap().program;
            assert_eq!(program.map(|p| p.name()), Some("switch+ident".to_string()), "{name}");
            assert!(load(TestConfig { pattern_mode: Some(30), ..entry(name) }).unwrap_err().contains("native patterns only"), "{name}");
        }
        let half = load(TestConfig { exchange_invert: Some(50), ..entry("Mem-PageExchange") }).unwrap();
        assert_eq!(half.parameter_context.and_then(|c| c.exchange_invert), Some(50));
        assert!(load(TestConfig { exchange_invert: Some(101), ..entry("Mem-PageExchange") }).unwrap_err().contains("0 to 100"));
        assert!(
            load(TestConfig { exchange_invert: Some(50), ..entry("Mem-PageExchange-Rewrite") })
                .unwrap_err()
                .contains("only Mem-PageExchange reads")
        );
        let not_it = TestConfig { exchange_stores: Some("nt".into()), ..entry("Mem-Sequence") };
        assert!(load(not_it).unwrap_err().contains("only the page exchange's tests"));
    }

    /// The coherence storm's settings load on it alone, in their ranges (TODO 28).
    #[test]
    fn coherence_storm_entries() {
        let mut modern = legacy(100, vec![test(1, "SimpleTest", 100, 16)]).to_modern_config().unwrap();
        let entry = |function: &str| TestConfig { enabled: true, function: function.to_string(), ..Default::default() };
        let mut load = |t: TestConfig| {
            modern.test_sequence[0] = t;
            modern.get_test_configs().map(|c| c[0].1.clone())
        };
        let storm = TestConfig { storm_lines: Some(8), storm_increments: Some(5000), ..entry(crate::storm::TEST_NAME) };
        let ctx = load(storm).unwrap().parameter_context.expect("the storm's settings");
        assert_eq!((ctx.storm_lines, ctx.storm_increments), (Some(8), Some(5000)));
        assert!(load(TestConfig { storm_lines: Some(0), ..entry(crate::storm::TEST_NAME) }).unwrap_err().contains("1 to 4096"));
        assert!(load(TestConfig { storm_increments: Some(1 << 25), ..entry(crate::storm::TEST_NAME) }).unwrap_err().contains("1 to"));
        assert!(
            load(TestConfig { storm_lines: Some(2), ..entry("Mem-PageExchange") }).unwrap_err().contains("only Mem-CoherenceStorm reads")
        );
    }

    /// The loaded latency tests' settings load in their ranges (TODO 117): the levels on Lat-Turnaround-DRAM alone, as shares or MiB/s,
    /// 1 to 8 of them; the pairs (1 to 50) and the window (10 to 60000 ms) on either; any of them refused on another test, and an extent,
    /// a chunk or a length of an entry's own refused on these two
    #[test]
    fn loaded_latency_entries() {
        use crate::loaded::{LOADED_NAME, Level, TURNAROUND_NAME};
        let mut modern = legacy(100, vec![test(1, "SimpleTest", 100, 16)]).to_modern_config().unwrap();
        let entry = |function: &str| TestConfig { enabled: true, function: function.to_string(), ..Default::default() };
        let mut load = |t: TestConfig| {
            modern.test_sequence[0] = t;
            modern.get_test_configs().map(|c| c[0].1.clone())
        };
        let turnaround =
            TestConfig { load_levels: Some("25%, 8058".into()), load_pairs: Some(20), load_window_ms: Some(250), ..entry(TURNAROUND_NAME) };
        let ctx = load(turnaround).unwrap().parameter_context.expect("its settings");
        assert_eq!(ctx.load_levels, Some(vec![Level::Percent(25.0), Level::MiBs(8058.0)]));
        assert_eq!((ctx.load_pairs, ctx.load_window_ms), (Some(20), Some(250)));
        let ctx = load(TestConfig { load_window_ms: Some(3000), ..entry(LOADED_NAME) }).unwrap().parameter_context.unwrap();
        assert_eq!((ctx.load_levels, ctx.load_window_ms), (None, Some(3000)));
        for (bad, says) in [
            (TestConfig { load_levels: Some("50%".into()), ..entry(LOADED_NAME) }, "only Lat-Turnaround-DRAM reads \"load_levels\""),
            (TestConfig { load_levels: Some("150%".into()), ..entry(TURNAROUND_NAME) }, "\"load_levels\": level '150%'"),
            (TestConfig { load_levels: Some("".into()), ..entry(TURNAROUND_NAME) }, "\"load_levels\": level ''"),
            (TestConfig { load_pairs: Some(0), ..entry(TURNAROUND_NAME) }, "\"load_pairs\" is 1 to 50, not 0"),
            (TestConfig { load_pairs: Some(51), ..entry(LOADED_NAME) }, "\"load_pairs\" is 1 to 50, not 51"),
            (TestConfig { load_window_ms: Some(5), ..entry(LOADED_NAME) }, "\"load_window_ms\" is 10 to 60000, not 5"),
            (TestConfig { load_window_ms: Some(60_001), ..entry(TURNAROUND_NAME) }, "is 10 to 60000"),
            (
                TestConfig { load_pairs: Some(3), ..entry("Lat-DRAM-Read") },
                "only Lat-Loaded-DRAM and Lat-Turnaround-DRAM read \"load_pairs\"",
            ),
            (TestConfig { load_levels: Some("50%".into()), ..entry("Mem-Sequence") }, "only Lat-Turnaround-DRAM reads"),
            // Its chain's size and its length are its own
            (TestConfig { extent: Some(ExtentSpec::full_allocation()), ..entry(LOADED_NAME) }, "takes no \"extent\": its chain is 32 L3s"),
            (TestConfig { chunk: Some(ChunkSpec::auto()), ..entry(TURNAROUND_NAME) }, "takes no \"chunk\""),
            (TestConfig { cycles: Some(3), ..entry(LOADED_NAME) }, "takes no \"cycles\""),
            (TestConfig { duration_secs: Some(60), ..entry(TURNAROUND_NAME) }, "takes no \"duration_secs\""),
            (TestConfig { min_duration_secs: Some(60), ..entry(LOADED_NAME) }, "its schedule (\"load_pairs\", \"load_window_ms\") sets"),
        ] {
            let function = bad.function.clone();
            let e = load(bad).unwrap_err();
            assert!(e.contains(says), "{function}: {e}");
        }
    }

    /// The audit's verification-free settings are refused: a correctness test that never verifies, or never runs a round, reports nothing.
    /// A verify-only SimpleTest stays valid on a program.
    #[test]
    fn repetition_that_tests_nothing_is_refused() {
        let base = legacy(100, vec![test(1, "SimpleTest", 100, 16)]).to_modern_config().unwrap();
        let with = |f: &dyn Fn(&mut TestConfig)| {
            let mut modern = base.clone();
            f(&mut modern.test_sequence[0]);
            modern.get_test_configs().map(|_| ())
        };
        assert!(with(&|t| t.verify_reps = Some(0)).unwrap_err().contains("never verifies"));
        assert!(with(&|t| t.write_read_cycles = Some(0)).unwrap_err().contains("no rounds"));
        assert!(with(&|t| t.verify_reps = Some(10_001)).unwrap_err().contains("above"));
        assert!(with(&|t| t.test_reps = Some(0)).is_ok(), "verifying the fill of a program is valid");
        let legacy_mode = |t: &mut TestConfig| {
            t.program = None;
            t.pattern_mode = Some(0);
            t.test_reps = Some(0);
        };
        assert!(with(&legacy_mode).unwrap_err().contains("keys its image by the cycle"));
    }

    /// A .cfg value that doesn't parse is an error naming it, not a silent default.
    #[test]
    fn unparsable_cfg_values_are_errors() {
        let cfg = |line: &str| {
            format!(
                "[Main Section]\nTest Sequence=1\n[Global Memory Setup]\nChannels=2\n\
            [Test1]\nEnable=1\nFunction=SimpleTest\n{line}\n"
            )
        };
        assert!(LegacyConfig::parse_legacy_format(&cfg("Parameter=8")).is_ok());
        for (line, key) in [
            ("Parameter=eight", "Parameter"),
            ("parameter=eight", "Parameter"),
            ("Pattern Param0=0xZZ", "Pattern Param0"),
            ("PATTERN PARAM0=0xZZ", "Pattern Param0"),
            ("Pattern Mode=two", "Pattern Mode"),
            ("Time (%)=lots", "Time (%)"),
        ] {
            let err = LegacyConfig::parse_legacy_format(&cfg(line)).unwrap_err();
            assert!(err.contains(key), "{line}: {err}");
        }
        let seq = "[Main Section]\nTest Sequence=1,x\n[Global Memory Setup]\n";
        assert!(LegacyConfig::parse_legacy_format(seq).unwrap_err().contains("'x'"));
        // A value's NULs inside it (not around it, which are read past) show, escaped: a console doesn't show them
        let err = LegacyConfig::parse_legacy_format(&cfg("Parameter=4\0x")).unwrap_err();
        assert!(err.ends_with("Parameter=4\\0x: not a number"), "{err}");
        let legacy = LegacyConfig::parse_legacy_format(&cfg("").replace("Function=SimpleTest", "Function=Simple\0Test")).unwrap();
        let err = legacy.to_modern_config().unwrap_err();
        assert_eq!(err, "Unknown legacy test function: 'Simple\\0Test'");
    }

    /// A `.cfg`'s text parsed, and its warnings as (line, message)
    fn cfg_warnings(text: &str) -> (Result<LegacyConfig, String>, Vec<(usize, String)>) {
        let mut warnings = Vec::new();
        let parsed = LegacyConfig::parse_reporting(text, &mut warnings, false);
        (parsed, warnings.into_iter().map(|w| (w.line, w.message)).collect())
    }

    /// A `.cfg` as TM5 writes one (`TM5/MT.cfg`'s shape) warns nothing: text before the first header, CRLF, every key TM5 reads in each
    /// section whether TMR reads it or not, and `[Window Position]`. The warnings are for damage, not for TM5's own file.
    #[test]
    fn a_tm5_written_cfg_warns_nothing() {
        let mut cfg = "Memory Test config file v0.02\r\nA line of its author's\r\nexample.org\r\n\r\n\
            [Main Section]\r\nConfig Name=Default\r\nConfig Author=someone\r\nCores=0\r\nTests=16\r\nTime (%)=100\r\nCycles=3\r\n\
            Language=0\r\nTest Sequence=1,2,0\r\n\r\n\
            [Global Memory Setup]\r\nChannels=2\r\nInterleave Type=1\r\nSingle DIMM width, bits=64\r\nOperation Block, byts=64\r\n\
            Testing Window Size (Mb)=880\r\nLock Memory Granularity (Mb)=16\r\nReserved Memory for Windows (Mb)=128\r\nCapable=0x0\r\n\
            Debug Level=7\r\n\r\n[Window Position]\r\nWindowPosX=2179\r\nWindowPosY=4\r\n"
            .to_string();
        for (i, function) in ["RefreshStable", "SimpleTest", "MirrorMove"].into_iter().enumerate() {
            cfg += &format!(
                "\r\n[Test{i}]\r\nEnable=1\r\nTime (%)=100\r\nFunction={function}\r\nDLL Name=bin\\MT0.dll\r\nPattern Mode=0\r\n\
                Pattern Param0=0x0\r\nPattern Param1=0x0\r\nParameter=0\r\nTest Block Size (Mb)=0\r\n"
            );
        }
        let (parsed, warnings) = cfg_warnings(&cfg);
        assert!(warnings.is_empty(), "{warnings:?}");
        let legacy = parsed.unwrap();
        assert_eq!((legacy.main_section.config_name.as_str(), legacy.tests.len()), ("Default", 3));
        legacy.to_modern_config().unwrap();
        // A UTF-8 BOM (Notepad's) is dropped, names ignore the spaces around them, and `;` and `#` lines are comments
        let (parsed, warnings) =
            cfg_warnings(&format!("\u{FEFF}; saved by an editor\r\n# a note\r\n{}", cfg.replace("[Test1]", "[ Test1 ]")));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(parsed.unwrap().tests.len(), 3);
    }

    /// The TM5 configs beside the repo (`../TM5_Source`, `../TM5_configs/bin`, `../TM5`) load, convert and plan without warnings.
    /// Legacy import warns about 1usmus_v3's four 9-digit Pattern Param1 values, of which TM5 keeps the low 32 bits. None is in git;
    /// `a_tm5_written_cfg_warns_nothing` stands in for them. The home's `configs\` is left out: a `.cfg` there is the owner's own, and
    /// may be one damaged on purpose. TM5's own default `MT.cfg` (Tests=6) runs 2, 5, 1, 4, 3, 0, 1, as TM5 does.
    #[test]
    fn the_workspaces_tm5_configs_warn_nothing() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for dir in ["../TM5_Source", "../TM5_configs/bin", "../TM5"] {
            let Ok(entries) = fs::read_dir(root.join(dir)) else { continue };
            for path in entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("cfg"))) {
                let text = fs::read_to_string(&path).unwrap();
                let (parsed, warnings) = cfg_warnings(&text);
                let shown = path.display();
                assert!(warnings.is_empty(), "{shown}: {warnings:?}");
                let mut warnings = Vec::new();
                LegacyConfig::parse_reporting(&text, &mut warnings, true).unwrap();
                let wide = warnings
                    .iter()
                    .filter(|w| w.message.contains("Pattern Param1=0x") && w.message.contains("keeps the low 32 bits"))
                    .count();
                let expected = if path.file_name().is_some_and(|name| name == "1usmus_v3.cfg") { 4 } else { 0 };
                assert!(parsed.is_ok() && wide == expected && warnings.len() == wide, "{shown}: {:?} {warnings:?}", parsed.err());
                let mut notes = Vec::new();
                let modern = parsed.unwrap().convert(&mut notes).unwrap_or_else(|e| panic!("{shown}: {e}"));
                assert!(notes.iter().all(|(level, _)| *level == log::Level::Info), "{shown}: {notes:?}");
                let plan = modern.plan().unwrap_or_else(|e| panic!("{shown}: {e}"));
                if modern.metadata.name == "Default (Legacy Converted)" && modern.metadata.author == "serj" {
                    let steps: Vec<_> = plan.steps.iter().map(|&i| plan.tests[i].id.unwrap()).collect();
                    assert_eq!(steps, ["2", "5", "1", "4", "3", "0", "1"], "{shown}");
                    assert!(notes.iter().any(|(_, n)| n.contains("tests 6-15, which are at or above Tests=6")), "{notes:?}");
                }
            }
        }
    }

    /// Each kind of `.cfg` damage warns once, on its line, and the file still loads, read as TM5 reads it. Lines 1-6 are clean; the
    /// damage is line 7 on.
    #[test]
    fn cfg_damage_warns_on_its_line_and_still_loads() {
        let cfg = |damage: &str| {
            format!("[Main Section]\nTest Sequence=1\n[Global Memory Setup]\n[Test1]\nFunction=SimpleTest\nParameter=4\n{damage}\n")
        };
        let test = |legacy: &LegacyConfig, id: u32| legacy.tests.iter().find(|t| t.id == id).map(|t| (t.parameter, t.pattern_mode));
        for (damage, phrase, test1, test2) in [
            ("Enable 1", "\"Enable 1\" is neither a [section] header nor a key=value", (4, 1), None),
            // A crash's NULs: said, and read past around a name or a value, as GetPrivateProfileString reads past them (review: TMR took
            // a header or key after them for neither, and a value before them for one that doesn't parse)
            ("\0\0\0\0", "4 NUL bytes, as a crash while the file was written leaves", (4, 1), None),
            ("\0\0\0\0Pattern Mode=2", "4 NUL bytes", (4, 2), None),
            ("Pattern Mode=2\0\0\0\0", "4 NUL bytes", (4, 2), None),
            ("\0\0[Test2]\nParameter=8", "2 NUL bytes", (4, 1), Some((8, 2))),
            ("[Test2\0]\nParameter=8", "1 NUL byte,", (4, 1), Some((8, 2))),
            // A misspelt key is ignored, so the setting it meant keeps TM5's default (Test1's Pattern Mode is 1)
            ("Patern Mode=2", "\"Patern Mode=2\" in [Test1]: not a key TM5 reads", (4, 1), None),
            // The first of a repeated key, as TM5
            ("Parameter=8", "\"Parameter=8\" in [Test1] repeats the key of line 6; TM5 keeps that first value, 4", (4, 1), None),
            // A repeated section is never read, not merged: its Pattern Mode doesn't reach Test1 either
            ("[test1]\nParameter=8\nPattern Mode=2", "[test1] again (first at line 4): TM5 reads only the first", (4, 1), None),
            // A header with no `]` is the section it names (TM5's reading), so its keys don't overwrite Test1's
            ("[Test2\nParameter=8", "\"[Test2\" has no closing ']'; TM5 reads it as the header of [Test2]", (4, 1), Some((8, 2))),
            // Text after the `]` is ignored, a key in it too: Test2 keeps its own default Parameter, 254
            ("[Test2] Parameter=8", "\"[Test2] Parameter=8\" has a key=value after its ']'", (4, 1), Some((254, 2))),
            ("[Tset2]\nParameter=8", "[Tset2] is not a section TM5 reads", (4, 1), None),
            // TM5 names its sections `Test%li`
            ("[Test02]\nParameter=8", "[Test02] is not a section TM5 reads", (4, 1), None),
        ] {
            let (parsed, warnings) = cfg_warnings(&cfg(damage));
            let legacy = parsed.unwrap_or_else(|e| panic!("{damage:?}: {e}"));
            assert_eq!(warnings.len(), 1, "{damage:?}: {warnings:?}");
            assert_eq!(warnings[0].0, 7, "{damage:?}: {warnings:?}");
            assert!(warnings[0].1.contains(phrase), "{damage:?}: {}", warnings[0].1);
            assert_eq!((test(&legacy, 1), test(&legacy, 2)), (Some(test1), test2), "{damage:?}");
        }

        // Other text after a header's `]` costs nothing, so warns nothing (a community config has "[Test6]    `"): the header is
        // Test2's, whose keys then don't overwrite Test1's, as they did when TMR took such a line for no header
        let (parsed, warnings) = cfg_warnings(&cfg("[Test2]    `\nParameter=8"));
        assert!(warnings.is_empty(), "{warnings:?}");
        let legacy = parsed.unwrap();
        assert_eq!((test(&legacy, 1), test(&legacy, 2)), (Some((4, 1)), Some((8, 2))));

        // A key before any section is ignored, though TM5's own text there isn't warned on
        let (parsed, warnings) = cfg_warnings(&format!("Memory Test config file v0.02\nCores=4\n{}", cfg("")));
        assert_eq!(warnings, [(2, "\"Cores=4\" comes before any [section]; TM5 and TMR ignore it".to_string())]);
        assert_eq!(parsed.unwrap().main_section.cores, 0);

        // A damaged [Main Section] header in a file with another TM5 section: TM5 reads each key of a missing section as missing, so
        // takes their defaults, and so does TMR, saying so; the key under the damaged header comes before any section
        let (parsed, warnings) = cfg_warnings("Main Section]\nTest Sequence=1\n[Global Memory Setup]\n");
        assert_eq!(warnings.iter().map(|w| w.0).collect::<Vec<_>>(), [2, 1]);
        assert!(warnings[1].1.starts_with("no [Main Section]: TM5 gives each of its keys its default"), "{warnings:?}");
        let main = parsed.unwrap().main_section;
        assert_eq!((main.tests, main.cycles, main.test_sequence), (6, 3, None));
        // A load that then fails has warned first: a file with no TM5 section and no TM5 header line is no .cfg
        let (parsed, warnings) = cfg_warnings("Main Section]\nTest Sequence=1\n");
        assert_eq!(parsed.unwrap_err(), "Missing [Main Section]");
        assert_eq!(warnings.iter().map(|w| w.0).collect::<Vec<_>>(), [2]);

        // A header a crash cut off in NULs is the section it names, warned twice; a name with NULs inside is quoted escaped
        let (parsed, warnings) = cfg_warnings(&cfg("[Test2\0\0\0\0\0\0\0\0\nParameter=8"));
        assert_eq!(warnings.iter().map(|w| w.0).collect::<Vec<_>>(), [7, 7], "{warnings:?}");
        assert!(warnings[0].1.starts_with("8 NUL bytes") && warnings[1].1.contains("the header of [Test2]"), "{warnings:?}");
        assert_eq!(test(&parsed.unwrap(), 2), Some((8, 2)));
        let (_, warnings) = cfg_warnings(&cfg("[Tset2\0\0x]"));
        assert!(warnings[1].1.starts_with("[Tset2\\0\\0x] is not a section TM5 reads"), "{warnings:?}");
        // A file of NULs only, the usual crash damage for one this small, says so on its line
        let (parsed, warnings) = cfg_warnings(&"\0".repeat(3400));
        assert_eq!(parsed.unwrap_err(), "Missing [Main Section]");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(warnings[0].0, 1);
        assert!(warnings[0].1.starts_with("3400 NUL bytes"), "{warnings:?}");
    }

    /// A `.cfg` that isn't UTF-8 loads as `GetPrivateProfileStringA` reads it (review: one such byte stopped the load, unnamed): UTF-16
    /// with its BOM, and a byte that isn't UTF-8, a comment saved as ANSI or garbage, read as `�` and warned on its line. A `.cfg` that
    /// doesn't load names its file, `.CFG` too.
    #[test]
    fn a_cfg_that_isnt_utf8_loads_and_its_errors_name_it() {
        let text = "[Main Section]\r\nTest Sequence=1\r\n[Global Memory Setup]\r\n[Test1]\r\nFunction=SimpleTest\r\n";
        let utf16le: Vec<u8> = [0xFF, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let utf16be: Vec<u8> = [0xFE, 0xFF].into_iter().chain(text.encode_utf16().flat_map(u16::to_be_bytes)).collect();
        assert_eq!(cfg_text(&utf16le), (text.to_string(), None));
        assert_eq!(cfg_text(&utf16be), (text.to_string(), None));
        let ansi: Vec<u8> = [b"; \xcf\xf0\xe8\r\n".as_slice(), text.as_bytes()].concat();
        let (read, not_utf8) = cfg_text(&ansi);
        assert_eq!((read.lines().next(), not_utf8), (Some("; \u{FFFD}\u{FFFD}\u{FFFD}"), Some(1)));

        let dir = crate::results::TempDir::new("cfg-not-utf8");
        let path = dir.file("ansi.cfg");
        fs::write(&path, [text.as_bytes(), b"\xff\xfe\x80\x81\r\nParameter=4\r\n".as_slice()].concat()).unwrap();
        let (parsed, warnings) = LegacyConfig::read_file(&path).unwrap();
        assert_eq!(parsed.unwrap().tests.iter().find(|t| t.id == 1).map(|t| t.parameter), Some(4));
        assert_eq!(warnings.iter().map(|w| w.line).collect::<Vec<_>>(), [6, 6], "{warnings:?}");
        assert!(warnings[0].message.starts_with("isn't UTF-8 text"), "{warnings:?}");

        let upper = dir.file("CRASHED.CFG");
        fs::write(&upper, "\0".repeat(3400)).unwrap();
        assert_eq!(load_config(&upper).unwrap_err(), format!("{upper}: Missing [Main Section]"));
    }

    /// A Tests, Channels or Lock Memory Granularity TMR clamps warns with its line and the value TMR takes. TM5's own ranges (Tests 2-16,
    /// Channels 1-3, Lock 1-512) widen to TMR's (the owner, 2026-11-23): Tests from 1, Channels any from 1, Lock to 1024 MiB, TMR's
    /// largest request, so those load as written.
    #[test]
    fn clamped_cfg_values_warn() {
        for (line, kept, warning) in [
            ("Channels=0", (1, 16, 6), "[Global Memory Setup] Channels=0 is below 1; TMR uses 1"),
            ("Lock Memory Granularity (Mb)=0", (2, 1, 6), "[Global Memory Setup] Lock Memory Granularity (Mb)=0 is below 1; TMR uses 1"),
            ("lock memory granularity (mb)=1025", (2, 1024, 6), "Lock Memory Granularity (Mb)=1025 is above 1024; TMR uses 1024"),
            ("[Main Section]\nTests=0", (2, 16, 1), "[Main Section] Tests=0 is below 1; TMR uses 1"),
            ("[Main Section]\nTests=17", (2, 16, 16), "[Main Section] Tests=17 is above 16; TMR uses 16"),
        ] {
            let main = if line.starts_with("[Main Section]") { "" } else { "[Main Section]\n" };
            let (parsed, warnings) = cfg_warnings(&format!("{main}[Global Memory Setup]\nDebug Level=7\n{line}\n"));
            let legacy = parsed.unwrap();
            let memory = &legacy.memory_setup;
            assert_eq!((memory.channels, memory.lock_granularity_mb, legacy.main_section.tests), kept, "{line}");
            assert_eq!(warnings.len(), 1, "{line}: {warnings:?}");
            assert_eq!(warnings[0].0, 4, "{line}");
            assert!(warnings[0].1.ends_with(warning), "{line}: {}", warnings[0].1);
        }
        for (line, kept) in [("Channels=12", (12, 16)), ("Lock Memory Granularity (Mb)=1024", (2, 1024)), ("Channels=1", (1, 16))] {
            let (parsed, warnings) = cfg_warnings(&format!("[Main Section]\n[Global Memory Setup]\n{line}\n"));
            let memory = parsed.unwrap().memory_setup;
            assert_eq!((memory.channels, memory.lock_granularity_mb), kept, "{line}");
            assert!(warnings.is_empty(), "{line}: {warnings:?}");
        }
        // Channels has no ceiling, so the stride can't overflow: it is capped where a period would
        let ctx = interpret_tm5_parameter_with_channels("SimpleTest", u32::MAX, u32::MAX);
        assert_eq!(ctx.stride_cachelines, Some(AccessGeometry::MAX_PERIOD));
        assert_eq!(ctx.stride_elements, Some(AccessGeometry::MAX_PERIOD * 8));
    }

    /// A field a present `[TestN]` omits takes TM5's own per-slot default (`DefTestParam.inc`), not TMR's generic 0/"Unknown":
    /// `Enable` defaults to on everywhere (`TableEnableTst`), and each other field's default is slot 2's own
    /// (`SimpleTest`, `Parameter` 254, `Pattern Mode` 2, `Pattern Param0` 1354423, `Pattern Param1` 0x6E72A941, 32 MiB blocks).
    #[test]
    fn omitted_test_fields_take_tm5s_own_per_slot_defaults() {
        let cfg = "[Main Section]\nTest Sequence=2,3\n[Global Memory Setup]\n[Test2]\n[Test3]\nEnable=1\nFunction=MirrorMove\n";
        let legacy = LegacyConfig::parse_legacy_format(cfg).unwrap();
        let t2 = legacy.tests.iter().find(|t| t.id == 2).unwrap();
        assert!(t2.enabled, "Enable omitted entirely: TM5's own default is on, not off");
        assert_eq!(t2.function, "SimpleTest");
        assert_eq!(t2.parameter, 254);
        assert_eq!(t2.pattern_mode, 2);
        assert_eq!(t2.pattern_param0, 1_354_423);
        assert_eq!(t2.pattern_param1, 0x6E72_A941);
        assert_eq!(t2.test_chunk_size_mb, 32);
        // Test3's own default (MirrorMove's slot) is Parameter 1, unaffected by Test2's being 254.
        let t3 = legacy.tests.iter().find(|t| t.id == 3).unwrap();
        assert_eq!(t3.parameter, 1);
    }

    /// Missing Test0 means TM5's default seal, independently of its presence in the sequence. An explicit disable still wins.
    #[test]
    fn tm5_test0_defaults_preserve_the_seal_and_explicit_disable() {
        for (section, enabled) in
            [("", true), ("[Test0]\n", true), ("[Test0]\nEnable=1\nFunction=RefreshStable\n", true), ("[Test0]\nEnable=0\n", false)]
        {
            for sequence in ["1", "1,0,1", ""] {
                let cfg = format!(
                    "[Main Section]\nTests=2\nTest Sequence={sequence}\n[Global Memory Setup]\n\
                    [Test1]\nFunction=SimpleTest\n{section}"
                );
                let legacy = LegacyConfig::parse_legacy_format(&cfg).unwrap();
                let t0 = legacy.tests.iter().find(|t| t.id == 0).expect("the default slot must be loaded");
                assert_eq!((t0.enabled, t0.function.as_str()), (enabled, "RefreshStable"));
                let modern = legacy.to_modern_config().unwrap();
                assert_eq!(modern.system.seal.as_deref(), Some(if enabled { "tmr" } else { "off" }), "{cfg}");
                let plan = modern.plan().unwrap();
                let steps: Vec<_> = plan.steps.iter().map(|&i| plan.tests[i].id.unwrap()).collect();
                let expected: &[&str] = match (sequence, enabled) {
                    ("1,0,1", true) => &["1", "0", "1"],
                    ("1,0,1", false) => &["1", "1"],
                    ("", true) => &["0", "1"],
                    _ => &["1"],
                };
                assert_eq!(steps, expected, "{cfg}");
            }
        }
    }

    /// INI names are case-insensitive as in TM5: changing their spelling must not turn a strided test into a sequential one.
    #[test]
    fn tm5_ini_case_keeps_the_same_workload() {
        let cfg = "[Main Section]\nConfig Name=Case Check\nConfig Author=anta777\nCores=4\nTests=16\nTime (%)=1250\nCycles=3\n\
            Test Sequence=15,15\n[Global Memory Setup]\nChannels=2\nTesting Window Size (Mb)=1536\n\
            Reserved Memory for Windows (Mb)=512\nLock Memory Granularity (Mb)=64\n[Test15]\nEnable=1\n\
            Function=SimpleTest\nPattern Mode=0\nPattern Param0=0x77777777\nPattern Param1=0x33333333\n\
            Parameter=256\nTest Block Size (Mb)=0\nTime (%)=8\n";
        let expected = LegacyConfig::parse_legacy_format(cfg).unwrap().to_modern_config().unwrap();
        for uppercase in [false, true] {
            let change_case = |s: &str| if uppercase { s.to_ascii_uppercase() } else { s.to_ascii_lowercase() };
            let variant = cfg
                .lines()
                .map(|line| match line.split_once('=') {
                    Some((key, value)) => format!("{}={value}", change_case(key)),
                    None => change_case(line),
                })
                .collect::<Vec<_>>()
                .join("\n");
            let parsed = LegacyConfig::parse_legacy_format(&variant).unwrap();
            assert_eq!(parsed.main_section.config_name, "Case Check", "values keep their case");
            assert_eq!(parsed.main_section.config_author, "anta777");
            let t15 = parsed.tests.iter().find(|t| t.id == 15).unwrap();
            assert_eq!(t15.function, "SimpleTest");
            assert_eq!((t15.pattern_param0, t15.pattern_param1), (0x77777777, 0x33333333));
            let modern = parsed.to_modern_config().unwrap();
            assert_eq!(serde_json::to_value(&modern).unwrap(), serde_json::to_value(&expected).unwrap());
            let plan = modern.plan().unwrap();
            let ids: Vec<_> = plan.steps.iter().map(|&i| plan.tests[i].id).collect();
            assert_eq!(ids, [Some("15"), Some("15")], "both occurrences remain");
            let test = &plan.tests[plan.steps[0]].config;
            assert_eq!(test.parameter_context.as_ref().unwrap().stride_cachelines, Some(511));
            assert_eq!((test.verify_reps, test.write_read_cycles), (5, 4));
        }
    }

    /// TM5's Cores is an absolute worker count, including SMT when needed. A config round trip must preserve it to CPU selection.
    #[test]
    fn tm5_cores_count_reaches_cpu_selection() {
        use crate::cpu_selection::{Request, SkipSpec, choose, synthetic};

        // Eight two-way SMT cores, no reserve (a TM5 import always clears it, TODO 124): 16 eligible CPUs.
        let topology = synthetic(&[0; 8], 8, 8, true);
        for (requested, expected) in [(0, 16), (1, 1), (4, 4), (9, 9), (100, 16)] {
            let cfg = format!(
                "[Main Section]\nCores={requested}\nTest Sequence=1\n[Global Memory Setup]\n\
                [Test1]\nEnable=1\nFunction=SimpleTest\n"
            );
            let modern = LegacyConfig::parse_legacy_format(&cfg).unwrap().to_modern_config().unwrap();
            let json = serde_json::to_string(&modern).unwrap();
            let restored: ModernConfig = serde_json::from_str(&json).unwrap();
            restored.validate_system().unwrap();
            assert_eq!(restored.system.cpu_pinning.skip_spec, "0", "Cores={requested}: a TM5 import never reserves a core");
            let cpu = &restored.system.cpu_config;
            assert_eq!(cpu.cpu_type, "threads");
            assert_eq!(cpu.count, (requested > 0).then_some(requested));
            let cpus = cpu.cpus();
            let count_cores = cpu.cpu_type == "cores";
            let choice = choose(&topology, &Request {
                skip: SkipSpec::parse(&restored.system.cpu_pinning.skip_spec).unwrap(),
                cpus: &cpus,
                stride: None,
                count_cores,
                one_per_core: count_cores || restored.system.cpu_pinning.avoid_smt_doubling,
            })
            .unwrap();
            assert_eq!(choice.cpu_list.len(), expected, "Cores={requested}");
            assert_eq!(choice.percent, (requested == 0).then_some(100));
        }
    }

    /// Older JSON configs keep their percentage; the optional absolute count takes precedence and cannot be zero.
    #[test]
    fn cpu_config_count_is_optional_and_positive() {
        let cpu: CpuConfig = serde_json::from_str(r#"{"type":"threads","usage_percent":50}"#).unwrap();
        assert_eq!(cpu.cpus(), "50%");
        assert!(serde_json::to_value(&cpu).unwrap().get("count").is_none());
        let mut modern = ModernConfig::create_demo_config();
        modern.system.cpu_config = cpu;
        modern.system.cpu_config.count = Some(4);
        assert_eq!(modern.system.cpu_config.cpus(), "4");
        modern.validate_system().unwrap();
        modern.system.cpu_config.count = Some(0);
        assert!(modern.validate_system().unwrap_err().contains("cpu_config.count"));
    }

    /// patterns=native (the default) imports a SimpleTest's mode as a native program on
    /// Mem-SimpleV2-Auto; no other test gets pattern fields.
    #[test]
    fn simpletest_modes_import_as_programs() {
        let modern = legacy(100, vec![test(1, "SimpleTest", 100, 16), test(2, "MirrorMove", 100, 0)]).to_modern_config().unwrap();
        let (simple, mirror) = (&modern.test_sequence[0], &modern.test_sequence[1]);
        assert_eq!(simple.function, "Mem-SimpleV2-Auto");
        assert_eq!(simple.program.as_deref(), Some(&["ident".to_string(), "switch".into(), "random".into(), "switch".into()][..]));
        assert_eq!((simple.pattern_mode, mirror.pattern_mode, mirror.program.as_ref()), (None, None, None));

        // A native family's number imports as that family alone, on Mem-SimpleV2-Auto, as TM5's do
        let mut native = test(3, "SimpleTest", 100, 16);
        native.pattern_mode = 32;
        let modern = legacy(100, vec![native]).to_modern_config().unwrap();
        let t = &modern.test_sequence[0];
        assert_eq!(
            (t.function.as_str(), t.pattern_mode, t.program.as_deref()),
            ("Mem-SimpleV2-Auto", None, Some(&["quiet".to_string()][..]))
        );

        // A mode TM5 doesn't have but TMR does stays that mode, on Mem-SimpleV2-Auto (TODO 99)
        let mut tmr_mode = test(3, "SimpleTest", 100, 16);
        tmr_mode.pattern_mode = 13;
        let modern = legacy(100, vec![tmr_mode]).to_modern_config().unwrap();
        let t = &modern.test_sequence[0];
        assert_eq!((t.function.as_str(), t.pattern_mode, t.program.as_ref()), ("Mem-SimpleV2-Auto", Some(13), None));
        assert!(modern.get_test_configs().is_ok());
    }

    /// The configs TMR generates itself must load, unknown-key check and system fields included.
    #[test]
    fn generated_configs_have_valid_specs() {
        for config in [
            ModernConfig::create_demo_config(),
            ModernConfig::create_tm5_compatible_config(),
            legacy(100, vec![test(1, "SimpleTest", 100, 16)]).to_modern_config().unwrap(),
        ] {
            assert!(config.get_test_configs().is_ok());
            config.validate_system().unwrap();
            let json = serde_json::to_string(&config).unwrap();
            serde_json::from_str::<ModernConfig>(&json).unwrap();
        }
    }

    /// The tracked JSON config under `testdata/configs/` still loads.
    #[test]
    fn tracked_json_configs_load() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/configs/flush_chunk_sweep.json");
        let config = load_config(path).unwrap();
        assert!(config.get_test_configs().is_ok());
    }

    /// Unknown JSON keys and bad system values are errors, not ignored or defaulted.
    #[test]
    fn unknown_keys_and_bad_system_values_are_errors() {
        let config = ModernConfig::create_demo_config();
        let mut json: serde_json::Value = serde_json::to_value(&config).unwrap();
        json["test_sequence"][0]["chunks"] = serde_json::json!({ "mode": "auto" });
        let err = serde_json::from_value::<ModernConfig>(json).unwrap_err().to_string();
        assert!(err.contains("chunks"), "{err}");

        let mut bad = config.clone();
        bad.system.error_mode = "halts".to_string();
        assert!(bad.validate_system().unwrap_err().contains("error_mode"));
        let mut bad = config.clone();
        bad.system.memory_allocation.min_page_size = "1GiB".to_string();
        assert!(bad.validate_system().unwrap_err().contains("min_page_size"));
        let mut bad = config.clone();
        bad.system.memory_strategy.allocation_mode = "max-available".to_string();
        assert!(bad.validate_system().unwrap_err().contains("allocation_mode"));
        let mut bad = config.clone();
        bad.system.thread_priority = Some("turbo".to_string());
        assert!(bad.validate_system().unwrap_err().contains("thread_priority"));
        let mut bad = config.clone();
        bad.system.width = Some("1024".to_string());
        assert!(bad.validate_system().unwrap_err().contains("system.width"));

        let mut ok = config;
        ok.system.error_mode = "Halt".to_string();
        ok.system.thread_priority = Some("Realtime".to_string());
        ok.system.width = Some("128".to_string());
        ok.validate_system().unwrap();
        assert!(matches!(ok.to_error_mode(), ErrorMode::Halt));
        ok.system.thread_priority = Some("above-normal".to_string());
        ok.validate_system().unwrap();
        // TODO 106: halt:N, N at least 1, from a config as from the command line
        ok.system.error_mode = "halt:25".to_string();
        assert!(ok.validate_system().is_ok());
        assert_eq!(ok.to_error_mode(), ErrorMode::HaltAfter(25));
        for bad_count in ["halt:0", "halt:", "halt:x", "halt:-3"] {
            bad.system.error_mode = bad_count.to_string();
            assert!(bad.validate_system().unwrap_err().contains("error_mode"), "{bad_count}");
        }
        assert_eq!("Realtime".parse::<crate::runner::ThreadPriority>(), Ok(crate::runner::ThreadPriority::Realtime));
    }

    /// TODO 79 B2: `Time (%)` is per-chunk dwell, not whole-extent passes.
    #[test]
    fn tm5_time_percent_is_per_chunk_dwell() {
        let tests = vec![
            test(1, "SimpleTest", 100, 0),
            test(2, "SimpleTest", 300, 0),
            test(3, "MirrorMove", 100, 0),
            test(4, "MirrorMove128", 300, 0),
            test(5, "RefreshStable", 300, 0),
        ];
        let modern = legacy(100, tests).to_modern_config().unwrap();
        assert!(modern.test_sequence.iter().all(|t| t.cycles == Some(1)), "one pass per plan cycle");
        let reps: Vec<(u32, u32, u32)> =
            modern.get_test_configs().unwrap().iter().map(|(_, c)| (c.verify_reps, c.write_read_cycles, c.test_reps)).collect();
        assert_eq!(reps, vec![
            (5, 4, 1),  // 100 x 100 / 2000 = 5 verifies, TM5's default
            (15, 4, 1), // 300 x 100 / 2000 = 15
            (1, 1, 5),  // 5 mirror passes, each a round trip (TODO 85)
            (1, 1, 15), // 15 mirror passes
            (1, 1, 1),  // RefreshStable ignores Time (%)
        ]);
        // A global 50 % halves it: 100 x 50 / 2000 = 2.
        let half = legacy(50, vec![test(1, "SimpleTest", 100, 0)]).to_modern_config().unwrap();
        assert_eq!(half.get_test_configs().unwrap()[0].1.verify_reps, 2);
    }

    /// TODO 93: `"parameter"` strides the SimpleTest at every width, as TM5's formula on the config's channels (2 x 8 - 1 = 15 lines), and
    /// nothing else.
    #[test]
    fn parameter_strides_simple_tests_at_every_width() {
        let mut modern = ModernConfig::create_demo_config();
        modern.test_sequence = ["Mem-SimpleV2-128", "Mem-SimpleV2-256", "Mem-SimpleV2-512", "Mem-SimpleV2-Auto", "Mem-StuckBitAuto"]
            .iter()
            .map(|f| TestConfig { enabled: true, function: f.to_string(), parameter: Some(8), ..Default::default() })
            .collect();
        for (function, config) in modern.get_test_configs().unwrap() {
            let stride = config.parameter_context.and_then(|c| c.stride_cachelines);
            assert_eq!(stride, function.starts_with("Mem-SimpleV2").then_some(15), "{function}");
        }
    }

    /// TODO 74: `cycle_order` lists ids in order, repeats them, and skips a disabled test's; an unknown or repeated id is a load error.
    /// Without it, each enabled test runs once in order.
    #[test]
    fn cycle_order_runs_ids_in_order() {
        let mut modern = ModernConfig::create_demo_config();
        modern.test_sequence.truncate(3);
        for (test, id) in modern.test_sequence.iter_mut().zip(["a", "b", "c"]) {
            test.id = Some(id.to_string());
        }
        let plan = modern.plan().unwrap();
        assert_eq!((plan.steps.clone(), plan.order.is_none()), (vec![0, 1, 2], true));

        modern.test_sequence[2].enabled = false;
        modern.cycle_order = Some(["b", "a", "c", "b"].map(String::from).to_vec());
        let plan = modern.plan().unwrap();
        assert_eq!(plan.steps, [1, 0, 1]);
        assert_eq!(plan.tests[plan.steps[0]].id, Some("b"));
        let runs: Vec<bool> = plan.order.unwrap().iter().map(|(_, runs)| *runs).collect();
        assert_eq!(runs, [true, true, false, true]);

        modern.cycle_order = Some(vec!["d".to_string()]);
        assert!(modern.plan().err().unwrap().contains("\"d\""));
        modern.cycle_order = None;
        modern.test_sequence[1].id = Some("a".to_string());
        assert!(modern.plan().err().unwrap().contains("used twice"));
    }

    /// TODO 74: a TM5 import declares every `[TestN]` as id "N", `Test Sequence` becomes the cycle order (read up to a number of 16 or
    /// more), test 0 is the seal check and turns the seal on, and `Cycles = 0` runs until stopped.
    #[test]
    fn tm5_sequence_becomes_the_cycle_order() {
        let mut tests = vec![test(0, "RefreshStable", 100, 0), test(1, "SimpleTest", 100, 0), test(2, "MirrorMove", 100, 0)];
        tests[2].enabled = false;
        let mut cfg = legacy(100, tests.clone());
        cfg.main_section.test_sequence = Some(vec![1, 0, 2, 1, 16, 1]);
        cfg.main_section.cycles = 0;
        let modern = cfg.to_modern_config().unwrap();
        assert_eq!(modern.cycle_order, Some(["1", "0", "2", "1"].map(String::from).to_vec()));
        assert_eq!((modern.system.seal.as_deref(), modern.system.timing.global_cycles), (Some("tmr"), None));
        let plan = modern.plan().unwrap();
        let functions: Vec<&str> = plan.steps.iter().map(|&t| plan.tests[t].function).collect();
        assert_eq!(functions, ["Mem-SimpleV2-Auto", "Seal-Check", "Mem-SimpleV2-Auto"], "the disabled Test2 is skipped");

        tests[0].enabled = false;
        let mut cfg = legacy(100, tests.clone());
        cfg.main_section.test_sequence = Some(vec![0, 1]);
        assert_eq!(cfg.to_modern_config().unwrap().system.seal.as_deref(), Some("off"));
        cfg.main_section.test_sequence = Some(vec![1, 7]);
        assert!(cfg.to_modern_config().unwrap_err().contains("test 7"));
        cfg.main_section.test_sequence = Some(vec![16, 1]);
        assert!(cfg.to_modern_config().unwrap_err().contains("run nothing"));
        // TM5 never calls a disabled Test0, so its function doesn't matter; an enabled one must be RefreshStable
        tests[0].function = "SimpleTest".to_string();
        assert_eq!(legacy(100, tests.clone()).to_modern_config().unwrap().system.seal.as_deref(), Some("off"));
        tests[0].enabled = true;
        assert!(legacy(100, tests).to_modern_config().unwrap_err().contains("RefreshStable"));
    }

    /// TODO 85: each TM5 mirror's `Parameter` becomes TMR's one mirror mode, on Mem-MirrorV2-Auto.
    #[test]
    fn tm5_mirror_parameters_become_mirror_modes() {
        let mirror = |function: &str, parameter: u32| {
            let mut t = test(5, function, 100, 0);
            t.parameter = parameter;
            legacy(100, vec![t]).to_modern_config()
        };
        // Every Parameter the shipped configs use
        for (function, parameter, expected) in [
            ("MirrorMove", 0, MirrorMode::Whole),
            ("MirrorMove", 1, MirrorMode::Whole),
            ("MirrorMove", 2, MirrorMode::Subblocks(2)),
            ("MirrorMove", 4, MirrorMode::Subblocks(4)),
            ("MirrorMove", 16384, MirrorMode::Whole),
            ("MirrorMove128", 0, MirrorMode::Jump(0)),
            ("MirrorMove128", 2, MirrorMode::Jump(2)),
            ("MirrorMove128", 510, MirrorMode::Jump(510)),
        ] {
            let modern = mirror(function, parameter).unwrap();
            let entry = &modern.test_sequence[0];
            assert_eq!(entry.function, "Mem-MirrorV2-Auto", "{function} {parameter}");
            assert_eq!((entry.mirror, entry.parameter), (Some(expected), None), "{function} {parameter}");
            let configs = modern.get_test_configs().unwrap();
            let ctx = configs[0].1.parameter_context.as_ref().unwrap();
            assert_eq!(ctx.mirror, Some(expected), "{function} {parameter}");
        }
        let err = mirror("MirrorMove", 3).unwrap_err();
        assert!(err.contains("Test5") && err.contains("three subblocks"), "{err}");
    }

    #[test]
    fn mirror_modes_parse_and_print_one_form() {
        for s in ["whole", "subblocks:2", "subblocks:4", "jump:0", "jump:510"] {
            assert_eq!(s.parse::<MirrorMode>().unwrap().to_string(), s);
        }
        for bad in ["subblocks:1", "subblocks:8", "jump:-1", "jump:x", "stride:4", "none", ""] {
            assert!(bad.parse::<MirrorMode>().is_err(), "{bad}");
        }
        assert!("subblocks:3".parse::<MirrorMode>().unwrap_err().contains("three subblocks"));
        let json: TestConfig = serde_json::from_str(r#"{"enabled": true, "function": "Mem-MirrorV2-Auto", "mirror": "jump:2"}"#).unwrap();
        assert_eq!(json.mirror, Some(MirrorMode::Jump(2)));
        assert!(
            serde_json::from_str::<TestConfig>(r#"{"enabled": true, "function": "Mem-MirrorV2-Auto", "mirror": "subblocks:3"}"#).is_err()
        );
    }

    /// A Mem-Refresh entry's `wait_ms` reaches the test (`TestParameterContext::wait_ms`, which the refresh kernel reads) and the plan's
    /// parameter column, in the largest unit that holds it whole; unset, the test takes its own 500 ms. A bit fade: minutes of wait.
    #[test]
    fn a_refresh_entrys_wait_ms_reaches_the_test() {
        use crate::reporting::converters::format_parameter_context;
        let config = ModernConfig::create_demo_config();
        let built = |json: &str| {
            let test: TestConfig = serde_json::from_str(json).unwrap();
            config.build_test(0, &test).unwrap()
        };
        let fade = built(r#"{"enabled": true, "function": "Mem-RefreshAuto", "chunk": {"mode": "whole"}, "wait_ms": 1800000}"#);
        assert_eq!(fade.parameter_context.as_ref().and_then(|c| c.wait_ms), Some(1_800_000));
        assert!(matches!(fade.chunk_mode, ChunkMode::Whole));
        assert_eq!(format_parameter_context(&fade.parameter_context), "Wait(30min)");
        let plain = built(r#"{"enabled": true, "function": "Mem-RefreshAuto"}"#);
        assert_eq!(plain.parameter_context.and_then(|c| c.wait_ms), None);
        for (ms, shown) in [(64, "Wait(64ms)"), (1500, "Wait(1500ms)"), (90_000, "Wait(90s)"), (0, "Wait(0ms)")] {
            let ctx = Some(TestParameterContext { wait_ms: Some(ms), ..Default::default() });
            assert_eq!(format_parameter_context(&ctx), shown);
        }
    }

    /// An imported config, its conversion's notes and its parse's warnings (line, message)
    type Import = (ModernConfig, Vec<String>, Vec<(usize, String)>);

    /// A `.cfg` of `main` and `global` section lines and the given test sections, parsed and converted
    fn imported(main: &str, global: &str, tests: &str) -> Result<Import, String> {
        let (parsed, warnings) = cfg_warnings(&format!("[Main Section]\n{main}\n[Global Memory Setup]\n{global}\n{tests}"));
        let mut notes = Vec::new();
        let modern = parsed?.convert(&mut notes)?;
        Ok((modern, notes.into_iter().map(|(_, n)| n).collect(), warnings))
    }

    fn steps(modern: &ModernConfig) -> Vec<String> {
        let plan = modern.plan().unwrap();
        plan.steps.iter().map(|&i| plan.tests[i].id.unwrap().to_string()).collect()
    }

    /// TM5's number syntax (`ini.asm` LoadIniSettingEx, 0.12.3 the same): `0x`, an `h` or a letter A-F makes hex, anything else is
    /// decimal with its fraction dropped; a `-` negates decimal; only the low 32 bits count. Text TM5 reads only by accident is refused.
    #[test]
    fn tm5_numbers_read_as_tm5_reads_them() {
        let n = |value: u32, negative: bool, hex: bool, wide: bool| Some((value, negative, hex, wide));
        for (text, read) in [
            ("7775", n(7775, false, false, false)),
            ("0x1E5F", n(0x1E5F, false, true, false)),
            ("0X10", n(16, false, true, false)),
            ("10h", n(16, false, true, false)),
            ("1AH", n(0x1A, false, true, false)),
            ("1A", n(0x1A, false, true, false)),
            ("1e5", n(0x1E5, false, true, false)),
            ("100.5", n(100, false, false, false)),
            ("100.", n(100, false, false, false)),
            ("1.5h", n(1, false, true, false)),
            ("+5", n(5, false, false, false)),
            ("-1", n(u32::MAX, true, false, false)),
            ("-0", n(0, false, false, false)),
            ("007", n(7, false, false, false)),
            ("0x143FBC767", n(0x43FB_C767, false, true, true)),
            ("4294967296", n(0, false, false, true)),
            ("4294967301", n(5, false, false, true)),
            ("0x00000000FFFFFFFF", n(u32::MAX, false, true, false)),
        ] {
            assert_eq!(tm5_number(text).map(|n| (n.value, n.negative, n.hex, n.wide)), read, "{text}");
        }
        for text in ["eight", "two", "lots", "0xZZ", "0x", "h", "-0x10", "-1A", "+0x10", "1 2", "4\0x", "12g", ".5", "1.2.3", "-", ""] {
            assert_eq!(tm5_number(text), None, "{text:?}");
        }
    }

    #[test]
    fn wide_source_parameters_survive_import_and_only_legacy_truncates() {
        let source = LegacyConfig::parse_legacy_format("[Main Section]\nTest Sequence=1\n[Global Memory Setup]\n[Test1]\nFunction=SimpleTest\nPattern Mode=2\nPattern Param1=0xC50552FE6").unwrap();
        for legacy in [false, true] {
            let modern = source.convert_with_patterns(&mut Vec::new(), legacy).unwrap();
            let test = modern.test_sequence.iter().find(|t| t.id.as_deref() == Some("1")).unwrap();
            let recorded = test.tm5_pattern.as_ref().unwrap();
            assert_eq!(recorded.legacy_inputs, legacy);
            assert_eq!(recorded.param1, 0xC_5055_2FE6);
            assert_eq!(recorded.written.as_ref().unwrap()[1], "0xC50552FE6");
            assert_eq!(test.pattern_param1, legacy.then_some(0x5055_2FE6));
            assert_eq!(test.program.is_some(), !legacy);
        }
    }

    /// TODO 135: a `.cfg` value TM5 reads loads as TM5 reads it. Digits only is decimal for the pattern parameters too (`7775` is 0x1E5F),
    /// and a negative one is its two's complement; an empty value is the key's default, as a missing key; GetPrivateProfileString's quotes
    /// and TM5 0.12.3's `;` comment are dropped; a negative Parameter runs as 0 and a negative Test Block Size as TM5's shift leaves it;
    /// a negative Cycles is refused, said.
    #[test]
    fn cfg_values_take_tm5s_number_syntax() {
        let test1 = |line: &str| {
            let text = format!("[Main Section]\nTest Sequence=1\n[Global Memory Setup]\n[Test1]\nFunction=SimpleTest\n{line}\n");
            let (parsed, warnings) = cfg_warnings(&text);
            parsed.map(|legacy| (legacy.tests.into_iter().find(|t| t.id == 1).unwrap(), warnings))
        };
        let (t, _) = test1("Pattern Param0=7775\nPattern Param1=-1").unwrap();
        assert_eq!((t.pattern_param0, t.pattern_param1), (0x1E5F, u64::MAX));
        let (t, _) = test1("Pattern Param0=0x1E5F\nPattern Param1=6E72A941").unwrap();
        assert_eq!((t.pattern_param0, t.pattern_param1), (0x1E5F, 0x6E72_A941));
        let (t, warnings) = test1("Pattern Param1=0xC50552FE6").unwrap();
        assert_eq!(t.pattern_param1, 0xC_5055_2FE6);
        assert!(warnings.is_empty());
        let mut warnings = Vec::new();
        LegacyConfig::parse_reporting(
            "[Main Section]\nTest Sequence=1\n[Global Memory Setup]\n[Test1]\nFunction=SimpleTest\nPattern Param1=0xC50552FE6",
            &mut warnings,
            true,
        )
        .unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].line, 6);
        assert!(warnings[0].message.contains("low 32 bits, 0x50552FE6"));
        // Test1's own defaults for empty values; a value's quotes and comment dropped
        let (t, warnings) = test1("Parameter=\nPattern Mode=\"2\"\nTime (%)=100.5 ; a comment\nTest Block Size (Mb)='0x20'").unwrap();
        assert_eq!((t.parameter, t.pattern_mode, t.time_percent, t.test_chunk_size_mb), (0, 2, 100, 32));
        assert!(warnings.is_empty(), "{warnings:?}");
        let (t, warnings) = test1("Pattern Mode=2 ; lines\nParameter=-3").unwrap();
        assert_eq!((t.pattern_mode, t.parameter), (2, 0));
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].1.starts_with("[Test1] Parameter=-3 is -3 to TM5, which runs a negative one as 0"), "{warnings:?}");
        // TM5 reads Parameter as signed, so 0x80000000 and up is negative to it too
        let (t, warnings) = test1("Parameter=0xFFFFFFFE").unwrap();
        assert_eq!((t.parameter, warnings.len()), (0, 1));
        // An unmatched quote stays, so isn't a number; a quoted comment is cut after the quotes are kept
        assert!(test1("Parameter=\"8").unwrap_err().ends_with("Parameter=\"8: not a number"));
        assert!(test1("Parameter=\"8\" ; x").unwrap_err().contains("not a number"));
        // A negative Test Block Size runs as TM5's shift to bytes in 32 bits leaves it (`mt_ini.asm` ~287-303): its low 12 bits in MiB,
        // 0 there 1 MiB, 2048 or more negative again, so the window; written as 0x80000000 and up too
        let (t, warnings) = test1("Test Block Size (Mb)=-1").unwrap();
        assert_eq!(t.test_chunk_size_mb, u32::MAX);
        assert_eq!(warnings, [(
            6,
            "[Test1] Test Block Size (Mb)=-1 is -1 to TM5, which shifts it to bytes in 32 bits; that leaves it negative, so runs the \
             window, and so does TMR"
                .to_string()
        )]);
        for (written, chunk_mib, leaves) in [
            ("-1", 1024, "it negative, so runs the window"),
            ("-2048", 1024, "it negative, so runs the window"),
            ("-2049", 1024, "2047 MiB"),
            ("-3072", 1024, "1024 MiB"),
            ("-3584", 512, "512 MiB"),
            ("-4000", 96, "96 MiB"),
            ("-4095", 1, "1 MiB"),
            ("-4096", 1, "0, so runs 1 MiB"),
            ("-4097", 1024, "it negative, so runs the window"),
            ("0xFFFFF200", 512, "512 MiB"),
        ] {
            let (t, warnings) = test1(&format!("Test Block Size (Mb)={written}")).unwrap();
            assert!(warnings[0].1.ends_with(&format!("that leaves {leaves}, and so does TMR")), "{written}: {warnings:?}");
            let mut cfg = legacy(100, vec![t]);
            cfg.memory_setup.testing_window_size_mb = 1024;
            let modern = cfg.to_modern_config().unwrap();
            let chunk = modern.get_test_configs().unwrap()[0].1.calculate_chunk_size("Mem-SimpleV2-Auto", 4096 * MIB);
            assert_eq!(chunk / MIB, chunk_mib, "{written}");
        }

        let main = |line: &str| {
            let text = format!("[Main Section]\n{line}\n[Global Memory Setup]\n");
            LegacyConfig::parse_legacy_format(&text).map(|legacy| legacy.main_section)
        };
        let m = main("Cycles=\nCores=0x4\nTime (%)=50 ; half\nConfig Name=Mine ; text keys lose their comment too").unwrap();
        assert_eq!((m.cycles, m.cores, m.time_percent, m.config_name.as_str()), (3, 4, 50, "Mine"));
        let err = main("Cycles=-3").unwrap_err();
        assert!(err.contains("Cycles=-3: negative, which TM5 checks against its range without the '-'"), "{err}");
        // TM5's own defaults when the keys are missing
        let m = main("").unwrap();
        assert_eq!((m.config_name.as_str(), m.config_author.as_str(), m.cycles, m.tests, m.test_sequence), ("Default", "serj", 3, 6, None));
    }

    /// TODO 135: `Test Sequence` as TM5 reads it: any run of non-digits separates (one other than commas and spaces is warned), a `;`
    /// starts a comment, the first 127 characters and then the first 32 numbers count, each cut warned, and a number keeps its low byte,
    /// warned. A letter is still refused.
    #[test]
    fn tm5_sequences_take_any_separator_and_tm5s_limits() {
        let read = |text: &str| {
            let mut warnings = Vec::new();
            tm5_sequence(text, 2, &mut warnings).map(|numbers| (numbers, warnings.into_iter().map(|w| w.message).collect::<Vec<_>>()))
        };
        assert_eq!(read("1 2  3").unwrap(), (vec![1, 2, 3], vec![]));
        assert_eq!(read("1,,2, 03").unwrap(), (vec![1, 2, 3], vec![]));
        let (numbers, warnings) = read("1.2/3").unwrap();
        assert_eq!(numbers, [1, 2, 3]);
        assert_eq!(warnings, ["[Main Section] Test Sequence separates its numbers with '.'; TM5 reads anything that isn't a digit as a \
            separator, and so does TMR"]);
        let forty = (0..40).map(|i| (i % 6).to_string()).collect::<Vec<_>>().join(",");
        let (numbers, warnings) = read(&forty).unwrap();
        assert_eq!(numbers.len(), 32);
        assert_eq!(warnings, ["[Main Section] Test Sequence has 40 entries; TM5 runs only the first 32, and so does TMR"]);
        // A number of 16 or more in the first 32 ends the list first, so the cut is no loss and isn't said
        let (_, warnings) = read(&format!("16,{forty}")).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let long = format!("{}1,2", " ".repeat(126));
        let (numbers, warnings) = read(&long).unwrap();
        assert_eq!(numbers, [1]);
        assert_eq!(warnings, ["[Main Section] Test Sequence is 129 characters; TM5 reads only the first 127, and so does TMR"]);
        assert_eq!(read("1,x").unwrap_err(), "TM5 config [Main Section] Test Sequence: 'x' is not a test number");
        assert!(read("1,2x3").unwrap_err().contains("'x3'"));
        // TM5 stores a number's low byte (`mov [edi],al`), so 258 is test 2, said; 255 and a leading 0 aren't
        let (numbers, warnings) = read("1,258,2,0256,99999999999999,255,007").unwrap();
        assert_eq!(numbers, [1, 2, 2, 0, 255, 255, 7]);
        assert_eq!(warnings, ["[Main Section] Test Sequence: TM5 keeps only the low byte of each number, so reads 258 as 2, 0256 as 0, \
            99999999999999 as 255, and so does TMR"]);
        let sections = (0..3).map(|i| format!("[Test{i}]\nFunction={}\n", TM5_DEFAULT_FUNCTION[i])).collect::<String>();
        for (sequence, runs) in [("1,258,2", ["1", "2", "2"].as_slice()), ("258,1", &["2", "1"]), ("1,272,2", &["1"])] {
            let (modern, _, warnings) = imported(&format!("Tests=3\nTest Sequence={sequence}"), "", &sections).unwrap();
            assert_eq!(steps(&modern), runs, "{sequence}");
            assert_eq!(warnings.len(), 1, "{sequence}: {warnings:?}");
        }
        // In a .cfg, a `;` is a comment
        let legacy = LegacyConfig::parse_legacy_format("[Main Section]\nTest Sequence=1,2 ; 3\n[Global Memory Setup]\n").unwrap();
        assert_eq!(legacy.main_section.test_sequence, Some(vec![1, 2]));
    }

    /// TODO 135: TM5 reads `[Test0]` to `[Test(Tests-1)]` only (Tests defaults to 6) and skips a Test Sequence entry at or above it, said
    /// in one line: TM5's own default MT.cfg's shape runs 2, 5, 1, 4, 3, 0, 1. A section at or above Tests is warned and left out before
    /// its function is looked at. Without a Test Sequence, TM5's default one runs, an entry the .cfg doesn't define skipped and warned.
    #[test]
    fn tests_limits_the_slots_and_a_missing_sequence_is_tm5s_default() {
        let sections = |ids: std::ops::Range<u32>| {
            ids.map(|i| format!("[Test{i}]\nFunction={}\n", TM5_DEFAULT_FUNCTION[i as usize])).collect::<String>()
        };
        let mt_cfg = "Tests=6\nTest Sequence=6,12,14,2,15,10,5,1,4,3,0,13,9,7,8,1,11";
        let (modern, notes, warnings) = imported(mt_cfg, "", &sections(0..6)).unwrap();
        assert_eq!(steps(&modern), ["2", "5", "1", "4", "3", "0", "1"]);
        assert_eq!(notes, ["TM5 Test Sequence: TM5 skips its entries for tests 6-15, which are at or above Tests=6, and so does TMR"]);
        assert!(warnings.is_empty(), "{warnings:?}");
        // No Tests= is TM5's 6; a [Test6] is then left out, warned, even with a function TMR doesn't know
        let (modern, _, warnings) = imported("Test Sequence=1,6", "", "[Test1]\n[Test6]\nFunction=Unknown\n").unwrap();
        assert_eq!(steps(&modern), ["1"]);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].1.starts_with("[Test6] is at or above Tests=6: TM5 reads only [Test0] to [Test5]"), "{warnings:?}");
        assert!(!modern.test_sequence.iter().any(|t| t.id.as_deref() == Some("6")));
        // A sequence that only names tests at or above Tests runs nothing, which TMR refuses (TM5 would run its fill and check alone)
        let err = imported("Tests=2\nTest Sequence=3,4", "", &sections(0..2)).unwrap_err();
        assert!(err.contains("runs no test: each of its entries is at or above Tests=2"), "{err}");
        // A written sequence's undefined slot below Tests is still an error (the owner, 2026-11-12)
        assert!(imported("Tests=16\nTest Sequence=1,7", "", &sections(0..2)).unwrap_err().contains("test 7"));

        // No Test Sequence: TM5's default, filtered by Tests, then by what the .cfg defines
        let (modern, notes, _) = imported("Tests=16", "", &sections(0..16)).unwrap();
        assert_eq!(steps(&modern), TM5_DEFAULT_SEQUENCE.map(|n| n.to_string()));
        assert!(notes[0].starts_with("TM5 config: no Test Sequence, so TM5 runs its default, 6,12,14,2,15,10,5,1,4,3,0,13,9,7,8,1,11"));
        let (modern, notes, _) = imported("", "", &sections(0..6)).unwrap();
        assert_eq!(steps(&modern), ["2", "5", "1", "4", "3", "0", "1"]);
        assert_eq!(notes.len(), 2, "{notes:?}");
        let (modern, notes, _) = imported("Tests=16", "", &sections(0..3)).unwrap();
        assert_eq!(steps(&modern), ["2", "1", "0", "1"]);
        assert!(notes[1].starts_with("TM5's default Test Sequence names tests 3-15 the .cfg doesn't define; TMR skips them"), "{notes:?}");
        // An empty one is still every enabled test once, in file order
        let (modern, _, _) = imported("Test Sequence=", "", &sections(0..3)).unwrap();
        assert_eq!((steps(&modern), modern.cycle_order), (vec!["0".to_string(), "1".into(), "2".into()], None));
    }

    /// TODO 135: a disabled test's function is never loaded by TM5, so one TMR doesn't know stays declared, disabled, and the sequence
    /// skips it; a disabled Test0 may name any function. An enabled one is still refused.
    #[test]
    fn disabled_tests_load_whatever_their_function() {
        let tests = "[Test0]\nEnable=0\nFunction=SimpleTest\n[Test1]\n[Test3]\nEnable=0\nFunction=NoSuchTest\n";
        let (modern, _, _) = imported("Test Sequence=1,3,1", "", tests).unwrap();
        assert_eq!((steps(&modern), modern.system.seal.as_deref()), (vec!["1".to_string(), "1".into()], Some("off")));
        let order = modern.plan().unwrap().order.unwrap();
        assert_eq!(order[1], ("3".to_string(), false));
        let err = imported("Test Sequence=1,3", "", &tests.replace("Enable=0\nFunction=NoSuch", "Enable=1\nFunction=NoSuch")).unwrap_err();
        assert!(err.contains("Unknown legacy test function: 'NoSuchTest'"), "{err}");
        let err = imported("Test Sequence=1", "", &tests.replace("[Test0]\nEnable=0", "[Test0]\nEnable=1")).unwrap_err();
        assert!(err.contains("not RefreshStable"), "{err}");
    }

    /// TODO 135: a SimpleTest Pattern Mode TMR doesn't name runs as TM5 runs it, by its low byte: 1 or 2 that mode, anything else mode 0.
    /// TMR's own numbers keep their meaning (TM5 runs them as mode 0).
    #[test]
    fn unknown_pattern_modes_run_their_low_byte() {
        for (written, runs) in [("3", 0), ("257", 1), ("258", 2), ("-1", 0), ("0x102", 2), ("13", 13), ("32", 32)] {
            let (modern, notes, _) =
                imported("Test Sequence=1", "", &format!("[Test1]\nFunction=SimpleTest\nPattern Mode={written}\n")).unwrap();
            let t = &modern.test_sequence[1];
            assert_eq!(t.tm5_pattern.as_ref().map(|p| p.mode), Some(runs), "{written}");
            modern.get_test_configs().unwrap();
            let warned = notes.iter().any(|n| n.contains(&format!("so runs mode {runs}, and so does TMR")));
            assert_eq!(warned, !matches!(written, "13" | "32"), "{written}: {notes:?}");
        }
    }

    /// TODO 135: Interleave Type 0 on two channels or more walks a strided SimpleTest as TM5's 128-bit bus does: 128 B, two lines, a visit,
    /// every 2 x Parameter lines whatever the Channels; Parameter 1 is sequential. On one channel it is type 1's walk.
    #[test]
    fn interleave_type_0_walks_128_byte_visits() {
        let simple = |parameter: u32| format!("[Test1]\nFunction=SimpleTest\nParameter={parameter}\n");
        let built = |global: &str, parameter: u32| {
            let (modern, notes, _) = imported("Test Sequence=1", global, &simple(parameter)).unwrap();
            let configs = modern.get_test_configs().unwrap();
            let ctx = configs[1].1.parameter_context.clone();
            (modern.test_sequence[1].clone(), ctx, notes)
        };
        for channels in [2, 3] {
            let (entry, ctx, notes) = built(&format!("Channels={channels}\nInterleave Type=0"), 8);
            // The import keeps the Parameter: the walk is picked when the test is built, so channels= and pattern-mode= can pick it again
            assert_eq!((entry.parameter, entry.period_lines, entry.group_lines), (Some(8), None, None), "{channels}");
            let ctx = ctx.unwrap();
            assert_eq!((ctx.access, ctx.stride_cachelines), (Some(AccessGeometry { period_lines: 16, group_lines: 2 }), Some(15)));
            assert!(ctx.interleave_0);
            assert!(notes[0].starts_with("TM5 config: Interleave Type=0"), "{notes:?}");
        }
        let (_, ctx, _) = built("Channels=2\nInterleave Type=0", 1);
        assert_eq!(ctx.map(|c| (c.access, c.stride_cachelines)), Some((None, None)));
        let (entry, ctx, notes) = built("Channels=1\nInterleave Type=0", 8);
        let ctx = ctx.unwrap();
        assert_eq!((entry.parameter, ctx.access, ctx.stride_cachelines, ctx.interleave_0, notes.len()), (Some(8), None, Some(7), true, 0));
        let (entry, ctx, _) = built("Channels=2", 8);
        let ctx = ctx.unwrap();
        assert_eq!((entry.parameter, ctx.access, ctx.stride_cachelines, ctx.interleave_0), (Some(8), None, Some(15), false));
        // TMR's numbered modes have no grouped walk: one line a period, said
        let (modern, notes, _) =
            imported("Test Sequence=1", "Channels=2\nInterleave Type=0", "[Test1]\nFunction=SimpleTest\nParameter=8\nPattern Mode=13\n")
                .unwrap();
        assert!(notes.iter().any(|n| n.contains("every 16 lines; TMR's numbered modes have no grouped walk")), "{notes:?}");
        let ctx = modern.get_test_configs().unwrap()[1].1.parameter_context.clone().unwrap();
        assert_eq!(ctx.access, Some(AccessGeometry { period_lines: 16, group_lines: 1 }));

        // The walk again, as the command line's channels= and pattern-mode= leave it: one channel is type 1's walk, two or more TM5's
        // 128-bit one, whatever the .cfg's Channels; a numbered mode visits a line
        let mut ctx = interpret_tm5_parameter_with_channels("Mem-SimpleV2-Auto", 8, 2);
        for (channels, native, access, stride) in [
            (1, true, None, Some(7)),
            (2, true, Some((16, 2)), Some(15)),
            (4, true, Some((16, 2)), Some(15)),
            (2, false, Some((16, 1)), Some(15)),
            (1, false, None, Some(7)),
        ] {
            interleave_0_walk(&mut ctx, channels, native);
            let access = access.map(|(period_lines, group_lines)| AccessGeometry { period_lines, group_lines });
            assert_eq!((ctx.access, ctx.stride_cachelines, ctx.stride_elements), (access, stride, stride.map(|s| s * 8)), "{channels}");
        }
    }

    /// TODO 135: a missing `[Main Section]` or `[Global Memory Setup]` takes TM5's defaults, said, in a file TM5 would read as its own
    /// (its header line, or another of its sections); a file with neither is no `.cfg`.
    #[test]
    fn missing_sections_take_tm5s_defaults() {
        let (parsed, warnings) = cfg_warnings("Memory Test config file v0.02\r\n");
        let legacy = parsed.unwrap();
        assert_eq!(warnings.iter().map(|w| w.1.as_str()).collect::<Vec<_>>(), [
            "no [Main Section]: TM5 gives each of its keys its default, and so does TMR",
            "no [Global Memory Setup]: TM5 gives each of its keys its default, and so does TMR"
        ]);
        let memory = &legacy.memory_setup;
        assert_eq!((memory.channels, memory.interleave_type, memory.testing_window_size_mb, memory.lock_granularity_mb), (2, 1, 1024, 16));
        let mut notes = Vec::new();
        let modern = legacy.convert(&mut notes).unwrap();
        assert_eq!((steps(&modern), modern.system.timing.global_cycles), (vec!["0".to_string()], Some(3)));
        let (parsed, warnings) = cfg_warnings("[Test1]\nFunction=SimpleTest\n");
        assert_eq!((parsed.unwrap().tests.len(), warnings.len()), (2, 2));
        assert_eq!(cfg_warnings("{\"not\": \"a cfg\"\n").0.unwrap_err(), "Missing [Main Section]");
    }

    /// TODO 135: a Lock Memory Granularity up to TMR's 1024 MiB rounds each share to a step the 1 GiB requests can take.
    #[test]
    fn a_lock_granularity_up_to_1024_rounds_within_the_largest_request() {
        for (lock_mb, step_mb) in [(513, 528), (1000, 1008), (1024, 1024)] {
            let mut cfg = legacy(100, vec![test(1, "SimpleTest", 100, 16)]);
            cfg.memory_setup.lock_granularity_mb = lock_mb;
            let rounding = cfg.to_modern_config().unwrap().system.memory_allocation.share_rounding().unwrap();
            assert_eq!(rounding.step_bytes / BYTES_PER_MIB, step_mb, "{lock_mb}");
        }
    }
}
