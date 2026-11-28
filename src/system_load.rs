//! System-wide CPU busy time and available physical memory for frontend timers.
use std::cell::OnceCell;
use std::sync::Mutex;

use windows::Win32::System::Performance::*;
use windows::core::{PCWSTR, w};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemLoad {
    pub cpu_percent: Option<u8>,
    /// Available and total physical bytes from the same OS sample.
    pub memory: Option<(u64, u64)>,
}

// Both frontends already poll these counters. The run recorder takes a copy with the observation's own time.
static LAST_READING: Mutex<Option<(i64, SystemLoad)>> = Mutex::new(None);

impl SystemLoad {
    pub fn available_percent(self) -> Option<u8> {
        let (available, total) = self.memory?;
        (total > 0).then(|| (100.0 * available as f64 / total as f64).round().clamp(0.0, 100.0) as u8)
    }

    pub fn available_gib(self) -> Option<f64> {
        self.memory.map(|(available, _)| available as f64 / (1u64 << 30) as f64)
    }

    pub fn ticker(self) -> String {
        let percent = |value: Option<u8>| value.map_or_else(|| " --".into(), |n| format!("{n:3}"));
        let amount = self.available_gib().map_or_else(|| "--".into(), |n| format!("{n:.1}"));
        // Use installed capacity to reserve enough space even when free memory crosses 10 or 100 GiB.
        let width = self.memory.map_or(3, |(_, total)| format!("{:.1}", total as f64 / (1u64 << 30) as f64).len());
        format!("CPU {}% Mem {}% ({amount:>width$} GiB)", percent(self.cpu_percent), percent(self.available_percent()))
    }
}

struct CpuQuery {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

// SAFETY: PDH queries have no thread affinity. The owner moves between timer callbacks and always samples with exclusive access.
unsafe impl Send for CpuQuery {}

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

#[derive(Default)]
pub struct SystemSampler {
    cpu: OnceCell<Option<CpuQuery>>,
}

impl SystemSampler {
    fn read(&mut self) -> SystemLoad {
        self.cpu.get_or_init(CpuQuery::open);
        SystemLoad {
            cpu_percent: self.cpu.get_mut().and_then(Option::as_mut).and_then(CpuQuery::sample),
            memory: crate::runner::memory_status().map(|m| (m.avail_phys, m.total_phys)),
        }
    }

    pub fn sample(&mut self) -> SystemLoad {
        let load = self.read();
        *LAST_READING.lock().unwrap_or_else(|e| e.into_inner()) = Some((chrono::Utc::now().timestamp_millis(), load));
        load
    }

    /// GUI samples every three seconds. A redirected CLI may never draw, so the recorder can sample on its own timer.
    pub(crate) fn history_reading(&mut self) -> (i64, SystemLoad) {
        let now = chrono::Utc::now().timestamp_millis();
        let last = *LAST_READING.lock().unwrap_or_else(|e| e.into_inner());
        last.filter(|(at, _)| (0..=4000).contains(&(now - at))).unwrap_or_else(|| (now, self.read()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_figures_keep_runtime_in_the_same_column() {
        let render = |busy, gib| SystemLoad { cpu_percent: Some(busy), memory: Some((gib, 128 << 30)) }.ticker();
        let low = render(5, 3 << 30);
        let high = render(100, 128 << 30);
        assert_eq!(low, "CPU   5% Mem   2% (  3.0 GiB)");
        assert_eq!(high, "CPU 100% Mem 100% (128.0 GiB)");
        assert_eq!(low.len(), high.len());
        assert_eq!(render(50, 0), "CPU  50% Mem   0% (  0.0 GiB)");
    }
}
