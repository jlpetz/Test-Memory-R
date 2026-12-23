use std::cmp::Ordering;
use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Outcome {
    #[default]
    Ok,
    Connect,
    WriteRequest,
    ReadHeaders,
    ReadFrameLength,
    ReadBody,
    OpenFile,
    ReadFile,
    Parse,
    Validate,
    Stale,
    CollectorDeadline,
    QueueFull,
    ReaderDisconnected,
    ReaderUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum RefreshSource {
    SampledAt,
    GeneratedAt,
    #[serde(rename = "completed_at")]
    HardwareRefresh,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Refresh {
    First,
    Advanced,
    Repeated,
    Backwards,
    Restarted,
}

impl Refresh {
    pub(super) fn from_counters(now: i64, previous: i64) -> Self {
        match now.cmp(&previous) {
            Ordering::Equal => Self::Repeated,
            Ordering::Less => Self::Backwards,
            Ordering::Greater => Self::Advanced,
        }
    }

    pub(super) fn advances(self) -> bool {
        matches!(self, Self::First | Self::Advanced | Self::Restarted)
    }

    pub(super) fn observe(previous: &mut Option<(RefreshSource, i64)>, source: RefreshSource, stamp: i64) -> Self {
        let Some((kind, last)) = previous.replace((source, stamp)) else { return Self::First };
        if kind != source {
            return Self::First;
        }
        Self::from_counters(stamp, last)
    }
}

/// A completed companion hardware update. Sequence numbers are scoped to the provider instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ProviderRefresh {
    pub instance_id: String,
    pub sequence: i64,
    pub completed_at_unix_ms: i64,
}

impl ProviderRefresh {
    pub(super) fn change_since(&self, previous: Option<&Self>) -> Refresh {
        let Some(previous) = previous else { return Refresh::First };
        if previous.instance_id != self.instance_id {
            return Refresh::Restarted;
        }
        Refresh::from_counters(self.sequence, previous.sequence)
    }

    pub(super) fn checked(instance: &str, sequence: i64, completed_at_unix_ms: i64) -> Option<Self> {
        // DateTimeOffset.ToUnixTimeMilliseconds covers years 0001 through 9999.
        const UNIX_MS: std::ops::RangeInclusive<i64> = -62_135_596_800_000..=253_402_300_799_999;
        if windows::core::GUID::try_from(instance).ok()? == windows::core::GUID::zeroed()
            || sequence < 1
            || !UNIX_MS.contains(&completed_at_unix_ms)
        {
            return None;
        }
        Some(Self { instance_id: instance.to_ascii_lowercase(), sequence, completed_at_unix_ms })
    }
}

#[derive(Debug, Clone)]
pub(super) enum ProviderClock {
    Batch(ProviderRefresh),
    LegacyZen(i64),
    StockLibre,
}

impl ProviderClock {
    pub(super) fn from_sample(source: &str, sampled_at: Option<i64>, diag: &Diagnostics) -> Option<Self> {
        if let Some(stamp) = &diag.provider_refresh {
            Some(Self::Batch(stamp.clone()))
        } else if source == super::ZEN {
            sampled_at.map(Self::LegacyZen)
        } else if !diag.refresh_advertised {
            Some(Self::StockLibre)
        } else {
            None
        }
    }

    pub(super) fn change_since(&self, last: &Self) -> Refresh {
        match (self, last) {
            (Self::Batch(now), Self::Batch(last)) => now.change_since(Some(last)),
            (Self::LegacyZen(now), Self::LegacyZen(last)) => Refresh::from_counters(*now, *last),
            (Self::StockLibre, Self::StockLibre) => Refresh::Repeated,
            _ => Refresh::Restarted,
        }
    }
}

/// All durations use TMR's monotonic clock. Dispatch and provider timestamps are UTC milliseconds.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Diagnostics {
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_at_unix_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_late_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader_wait_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipe_us: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub timed_out: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_refresh: Option<ProviderRefresh>,
    /// An LHM tree with a null stamp can come from an update in progress. Older servers omit the field entirely.
    #[serde(skip)]
    pub refresh_advertised: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_interval_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_skipped: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_error: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_at_unix_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_at_unix_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_source: Option<RefreshSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<Refresh>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numeric: Option<bool>,
}

impl Diagnostics {
    /// Pipe replies carry the effective hardware timer. File snapshots use the existing fixed age limit.
    pub(super) fn zen_max_age(&self) -> Duration {
        let three_periods = Duration::from_millis(self.provider_interval_ms.unwrap_or(0)) * 3;
        super::MAX_REFRESH_AGE.max(three_periods)
    }
}

pub(super) fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}
