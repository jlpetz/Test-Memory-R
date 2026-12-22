//! One background Windows sampler shared by the CLI, window and flight recorder.
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::Duration;

use windows::Win32::System::Performance::*;
use windows::core::{PCWSTR, w};

use crate::constants::{BYTES_PER_GIB, BYTES_PER_MIB, bytes_to_gib_f64};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemLoad {
    pub cpu_percent: Option<u8>,
    /// Available and total physical bytes from the same OS sample.
    pub memory: Option<(u64, u64)>,
}

type Latest = Mutex<Option<(i64, SystemLoad)>>;
static SUBSCRIBERS: Mutex<Weak<Latest>> = Mutex::new(Weak::new());

/// Keep sampling while a consumer holds a subscription. Readers only copy a timestamp and its counters.
pub struct SystemMonitor(Arc<Latest>);

impl SystemMonitor {
    pub fn subscribe() -> Self {
        let mut subscribers = SUBSCRIBERS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(latest) = subscribers.upgrade() {
            return Self(latest);
        }
        let latest = Arc::new(Mutex::new(None));
        *subscribers = Arc::downgrade(&latest);
        let weak = subscribers.clone();
        let worker = thread::Builder::new().name("tmr-system-load".into()).spawn(move || {
            let mut cpu = CpuQuery::open();
            while let Some(latest) = weak.upgrade() {
                let load = SystemLoad {
                    cpu_percent: cpu.as_mut().and_then(CpuQuery::sample),
                    memory: crate::runner::memory_status().map(|m| (m.avail_phys, m.total_phys)),
                };
                *latest.lock().unwrap_or_else(|e| e.into_inner()) = Some((chrono::Utc::now().timestamp_millis(), load));
                drop(latest);
                thread::sleep(Duration::from_secs(2));
            }
        });
        if let Err(e) = worker {
            log::warn!("Could not start system load sampling: {e}");
        }
        Self(latest)
    }

    pub fn latest(&self) -> Option<(i64, SystemLoad)> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl SystemLoad {
    fn valid_memory(self) -> Option<(u64, u64)> {
        self.memory.filter(|&(available, total)| total > 0 && available <= total)
    }

    pub fn available_percent(self) -> Option<u8> {
        let (available, total) = self.valid_memory()?;
        Some((100.0 * available as f64 / total as f64).round() as u8)
    }

    pub fn available_gib(self) -> Option<f64> {
        self.valid_memory().map(|(available, _)| bytes_to_gib_f64(available))
    }

    /// Use the same free-memory reading and units in the window and console, including when RAM runs low.
    pub fn available_amount(self) -> Option<String> {
        let (bytes, _) = self.valid_memory()?;
        Some(match bytes {
            0 => "0 MiB".into(),
            1..BYTES_PER_MIB => "<1 MiB".into(),
            BYTES_PER_MIB..BYTES_PER_GIB => format!("{} MiB", bytes / BYTES_PER_MIB),
            _ => {
                let mut size = bytes_to_gib_f64(bytes);
                let mut unit = "GiB";
                for next in ["TiB", "PiB", "EiB"] {
                    if size < 1024.0 {
                        break;
                    }
                    size /= 1024.0;
                    unit = next;
                }
                format!("{size:.1} {unit}")
            }
        })
    }

    /// Physical bytes in use by the whole machine. Windows excludes hardware-reserved RAM from total physical memory.
    pub fn used_bytes(self) -> Option<u64> {
        let (available, total) = self.valid_memory()?;
        Some(total - available)
    }

    pub fn used_percent(self) -> Option<u8> {
        Some((100.0 * self.used_bytes()? as f64 / self.memory?.1 as f64).round() as u8)
    }

    pub fn ticker(self) -> String {
        self.ticker_for(crate::language::Language::English)
    }

    pub fn ticker_for(self, language: crate::language::Language) -> String {
        let percent = |value: Option<u8>| value.map_or_else(|| " --".into(), |n| format!("{n:3}"));
        let amount = self.available_amount().unwrap_or_else(|| "--".into());
        // Keep Runtime in its fixed column, including before the first sample and just below a unit boundary ("1024.0 GiB").
        let label = language.text(crate::language::Phrase::MemoryFree);
        format!("CPU {}% {label} {}%  {amount:>11}", percent(self.cpu_percent), percent(self.available_percent()))
    }
}

struct CpuQuery {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

impl Drop for CpuQuery {
    fn drop(&mut self) {
        // SAFETY: this object owns the successfully opened query, which also owns the counter.
        unsafe { PdhCloseQuery(self.query) };
    }
}

impl CpuQuery {
    fn open() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        // SAFETY: null selects the local machine. Both out-parameters point to live handles.
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
            return None;
        }
        let mut cpu = Self { query, counter: PDH_HCOUNTER::default() };
        // SAFETY: the English counter path is a static wide string and the query stays open through each sample.
        let status = unsafe { PdhAddEnglishCounterW(query, w!("\\Processor Information(_Total)\\% Processor Time"), 0, &mut cpu.counter) };
        (status == 0).then_some(cpu)
    }

    fn sample(&mut self) -> Option<u8> {
        let mut value = PDH_FMT_COUNTERVALUE::default();
        // SAFETY: both handles belong to this query; PDH writes the DOUBLE member on a successful formatted read.
        unsafe {
            if PdhCollectQueryData(self.query) != 0
                || PdhGetFormattedCounterValue(self.counter, PDH_FMT_DOUBLE, None, &mut value) != 0
                || !matches!(value.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA)
            {
                return None;
            }
            let busy = value.Anonymous.doubleValue;
            busy.is_finite().then(|| busy.round().clamp(0.0, 100.0) as u8)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontends_and_recorder_share_one_observation_source() {
        let cli = SystemMonitor::subscribe();
        let gui = SystemMonitor::subscribe();
        assert!(Arc::ptr_eq(&cli.0, &gui.0));
    }

    #[test]
    fn changing_figures_keep_runtime_in_the_same_column() {
        let render = |busy, available| SystemLoad { cpu_percent: Some(busy), memory: Some((available, 128 << 30)) }.ticker();
        let low = render(5, 3 << 30);
        let high = render(100, 128 << 30);
        assert_eq!(low, "CPU   5% Free   2%      3.0 GiB");
        assert_eq!(high, "CPU 100% Free 100%    128.0 GiB");
        assert_eq!(low.len(), high.len());
        assert_eq!(render(50, 0), "CPU  50% Free   0%        0 MiB");
        assert_eq!(render(50, 32 * BYTES_PER_MIB), "CPU  50% Free   0%       32 MiB");
        assert_eq!(render(50, BYTES_PER_GIB - 1), "CPU  50% Free   1%     1023 MiB");
        assert_eq!(render(50, BYTES_PER_GIB), "CPU  50% Free   1%      1.0 GiB");
        assert_eq!(render(50, BYTES_PER_MIB - 1), "CPU  50% Free   0%       <1 MiB");
        for memory in [None, Some((0, 0)), Some((129, 128))] {
            let unavailable = SystemLoad { cpu_percent: None, memory };
            assert_eq!(unavailable.ticker(), "CPU  --% Free  --%           --");
            assert_eq!((unavailable.available_amount(), unavailable.available_percent()), (None, None));
            assert_eq!((unavailable.used_bytes(), unavailable.used_percent()), (None, None));
        }
    }
}
