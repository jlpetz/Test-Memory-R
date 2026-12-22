use std::sync::Arc;

use crate::constants::{BYTES_PER_MIB_USIZE, HUGE_PAGE_SIZE_USIZE, MB_16};
use crate::memory::backend::{AllocError, Backend, BackendType, WindowsBackend};
use crate::memory::buffer::{MemoryBuffer, MemoryType as BufferMemoryType};

/// The smallest `largefloor`, and its default.
pub(crate) const MIN_LARGE_FLOOR: usize = MB_16;

pub struct MemoryAllocator {
    backend: Arc<dyn Backend>,
}

#[derive(Debug, Clone)]
pub struct AllocationConfig {
    pub size: usize,
    pub numa_node: Option<u32>,
    pub page_size: PageSizePreference,
    #[expect(dead_code, reason = "revival seam (TODO #4/5): VirtualAlloc2 can only give WriteBack, so it never reads this")]
    pub memory_type: BufferMemoryType,
    pub zero_memory: bool,
    pub alignment: Option<usize>, // Custom alignment requirement (must be power of 2)
    /// `numa_node` is required, not preferred (`NUMA_NODE_MANDATORY`): refuse rather than take another node's pages. Only 1 GiB and 2 MiB
    /// pages take it; 4 KiB requests stay preferred.
    pub numa_strict: bool,
}

#[derive(Debug, Clone)]
pub enum PageSizePreference {
    Any,                    // Let backend decide
    Prefer(PageSizeLevel),  // Prefer but fall back
    Require(PageSizeLevel), // Must have or fail
}

/// `largechunk` when it is not set. Stitched commits merge into one run per page size, so a small first request costs only calls, and it
/// spreads a node's 2 MiB shortfall over all its threads instead of the last few: on a 2-node box, 3.02 GiB remote over 32 threads at 128
/// MiB, against 0.8-0.9 GiB on each of 3 at 1 GiB, for 3.9 s of allocation instead of 2.3 (TODO 75, follow-up 2). To be re-checked now that
/// the tests take the span (TODO 83).
pub(crate) const DEFAULT_LARGE_CHUNK: usize = 128 * BYTES_PER_MIB_USIZE;

/// The block-size tunables, checked: `hugechunk`, `largechunk`, `largefloor`.
/// Built by `MemoryAllocationConfig::block_sizing`; the stitched allocator takes all three.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockSizing {
    /// The first size of each 1 GiB-page request, halved on every refusal down to 1 GiB. A power of two, at least 1 GiB.
    pub huge_chunk: usize,
    /// The first size of each 2 MiB-page request, halved on every refusal down to `large_floor`. A power of two, at least `large_floor`.
    pub large_chunk: usize,
    /// The smallest 2 MiB-page request: once the node refuses one this small, it is out of 2 MiB pages. A power of two, 16 MiB ..= 1 GiB.
    pub large_floor: usize,
}

impl BlockSizing {
    pub fn new(huge_chunk: usize, large_chunk: usize, large_floor: usize) -> Result<Self, String> {
        let mib = |b: usize| b / BYTES_PER_MIB_USIZE;
        if !huge_chunk.is_power_of_two() || huge_chunk < HUGE_PAGE_SIZE_USIZE {
            return Err(format!("hugechunk={} MiB must be a power of two of at least 1 GiB", mib(huge_chunk)));
        }
        if !large_floor.is_power_of_two() || !(MIN_LARGE_FLOOR..=HUGE_PAGE_SIZE_USIZE).contains(&large_floor) {
            return Err(format!("largefloor={} MiB must be a power of two from 16 MiB to 1 GiB", mib(large_floor)));
        }
        if !large_chunk.is_power_of_two() || large_chunk < large_floor {
            return Err(format!(
                "largechunk={} MiB must be a power of two of at least largefloor ({} MiB)",
                mib(large_chunk),
                mib(large_floor)
            ));
        }
        Ok(Self { huge_chunk, large_chunk, large_floor })
    }

    /// The largest large-page request the allocator makes.
    pub fn largest_request(&self) -> usize {
        self.huge_chunk.max(self.large_chunk)
    }
}

/// A page size: what a request asks for and what the allocator's record says it got (ordered: Regular < Large < Huge). The one page-size
/// vocabulary, a revived backend's too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PageSizeLevel {
    Regular = 0,
    Large = 1,
    Huge = 2,
}

impl PageSizeLevel {
    /// The page's size in bytes: also the alignment a request for it needs.
    pub fn bytes(self) -> usize {
        match self {
            PageSizeLevel::Regular => crate::constants::PAGE_SIZE_4KB,
            PageSizeLevel::Large => crate::constants::LARGE_PAGE_SIZE_USIZE,
            PageSizeLevel::Huge => HUGE_PAGE_SIZE_USIZE,
        }
    }

    /// The size a `minpage=` / `maxpage=` value names, checked already (`check_page_setting`): `reg-lock` and `reg-page` are both 4 KiB
    pub fn from_config_str(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "huge" | "1gb" => PageSizeLevel::Huge,
            "large" | "2mb" => PageSizeLevel::Large,
            _ => PageSizeLevel::Regular, // "reg-lock", "reg-page"
        }
    }
}

/// The values `minpage=` and `maxpage=` take, as the help lists them
pub const PAGE_SETTINGS: [&str; 4] = ["huge", "large", "reg-lock", "reg-page"];

/// A `minpage=` / `maxpage=` value, lower-cased, or why it isn't one: [`PAGE_SETTINGS`], or `1gb` / `2mb` for the large two
pub fn check_page_setting(s: &str) -> Result<String, String> {
    let value = s.to_lowercase();
    if PAGE_SETTINGS.contains(&value.as_str()) || value == "1gb" || value == "2mb" {
        Ok(value)
    } else {
        Err(format!("Invalid page size '{s}'. Valid: huge (1gb), large (2mb), reg-lock or reg-page (4 KiB, locked or pageable)"))
    }
}

/// How a run holds its 4 KiB pages (TODO 131), named by its `minpage=`: `reg-lock`, locked in RAM, taken only where the larger pages run
/// short and at most `stitched::TAIL_PERCENT` of a thread's share; `reg-page`, pageable, for whatever the larger pages leave. One kind a
/// run. (`minpage=large` or `huge` takes no 4 KiB pages.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegularPages {
    Locked,
    Pageable,
}

impl RegularPages {
    /// Its `minpage=` value
    pub fn label(self) -> &'static str {
        match self {
            RegularPages::Locked => "reg-lock",
            RegularPages::Pageable => "reg-page",
        }
    }

    /// The kind a page setting names: `reg-lock` locked, any other pageable (only a 4 KiB value names one)
    pub fn from_config_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("reg-lock") { RegularPages::Locked } else { RegularPages::Pageable }
    }
}

impl MemoryAllocator {
    pub fn new(backend_type: BackendType) -> Result<Self, String> {
        let backend: Arc<dyn Backend> = match backend_type {
            BackendType::Auto => Self::auto_detect_backend()?,
            BackendType::Windows { large_pages } => Arc::new(WindowsBackend::new(large_pages)),
        };

        Ok(Self { backend })
    }

    fn auto_detect_backend() -> Result<Arc<dyn Backend>, String> {
        // Large pages if we hold SeLockMemoryPrivilege, otherwise regular 4KB.
        if crate::memory::check_large_page_privilege().is_ok() {
            log::info!("Auto-detected Windows large pages backend");
            Ok(Arc::new(WindowsBackend::new(true)))
        } else {
            log::info!("Auto-detected Windows regular backend");
            Ok(Arc::new(WindowsBackend::new(false)))
        }
    }

    pub fn allocate(&self, config: &AllocationConfig) -> Result<MemoryBuffer, AllocError> {
        let allocation = self.backend.allocate(config)?;
        Ok(MemoryBuffer::new(allocation, self.backend.clone()))
    }
}

impl Default for AllocationConfig {
    fn default() -> Self {
        Self {
            size: 1024 * 1024, // 1MB default
            numa_node: None,
            page_size: PageSizePreference::Any,
            memory_type: BufferMemoryType::WriteBack,
            zero_memory: false,
            alignment: None,
            numa_strict: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = BYTES_PER_MIB_USIZE;
    const GIB: usize = HUGE_PAGE_SIZE_USIZE;

    #[test]
    fn block_sizing_and_share_rounding_are_checked() {
        assert!(BlockSizing::new(GIB, GIB, 16 * MIB).is_ok());
        assert!(BlockSizing::new(8 * GIB, 64 * MIB, 64 * MIB).is_ok());
        assert!(BlockSizing::new(512 * MIB, GIB, 16 * MIB).is_err());
        assert!(BlockSizing::new(3 * GIB, GIB, 16 * MIB).is_err());
        assert!(BlockSizing::new(GIB, GIB, 8 * MIB).is_err());
        assert!(BlockSizing::new(GIB, GIB, 2 * GIB).is_err());
        assert!(BlockSizing::new(GIB, 32 * MIB, 64 * MIB).is_err());

        let rounding = |step: &str, hugechunk: &str, largefloor: &str| {
            let config = crate::config::MemoryAllocationConfig {
                share_round_step: Some(step.to_string()),
                huge_chunk: hugechunk.to_string(),
                large_floor: largefloor.to_string(),
                ..Default::default()
            };
            config.share_rounding().map(|r| r.step_bytes as usize)
        };
        assert_eq!(rounding("1GiB", "1GiB", "16MiB"), Ok(GIB));
        assert_eq!(rounding("256MiB", "1GiB", "16MiB"), Ok(256 * MIB));
        assert!(rounding("8MiB", "1GiB", "16MiB").is_err());
        assert!(rounding("48MiB", "1GiB", "32MiB").is_err());
        // No bigger than the largest request: 1 GiB by default, more with a bigger hugechunk.
        assert!(rounding("2GiB", "1GiB", "16MiB").is_err());
        assert_eq!(rounding("4GiB", "4GiB", "16MiB"), Ok(4 * GIB));
    }

    /// An unset `largechunk` is 128 MiB, and never falls below `largefloor`; a set one is taken as given.
    #[test]
    fn largechunk_defaults_to_128mib() {
        let large_chunk = |largechunk: Option<&str>, largefloor: &str| {
            let config = crate::config::MemoryAllocationConfig {
                large_chunk: largechunk.map(str::to_string),
                large_floor: largefloor.to_string(),
                ..Default::default()
            };
            config.block_sizing().map(|s| s.large_chunk)
        };
        assert_eq!(large_chunk(None, "16MiB"), Ok(128 * MIB));
        assert_eq!(large_chunk(None, "256MiB"), Ok(256 * MIB));
        assert_eq!(large_chunk(Some("1GiB"), "16MiB"), Ok(GIB));
        assert_eq!(large_chunk(Some("64MiB"), "16MiB"), Ok(64 * MIB));
    }
}
