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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Refresh {
    First,
    Advanced,
    Repeated,
    Backwards,
}

impl Refresh {
    pub(super) fn observe(previous: &mut Option<(RefreshSource, i64)>, source: RefreshSource, stamp: i64) -> Self {
        let Some((kind, last)) = previous.replace((source, stamp)) else { return Self::First };
        if kind != source {
            return Self::First;
        }
        match stamp.cmp(&last) {
            Ordering::Equal => Self::Repeated,
            Ordering::Less => Self::Backwards,
            Ordering::Greater => Self::Advanced,
        }
    }
}

/// A completed LibreHardwareMonitor WinForms hardware update. Sequence numbers are scoped to the provider instance.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct ProviderRefresh {
    pub instance_id: String,
    pub sequence: i64,
    pub completed_at_unix_ms: i64,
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

pub(super) fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}
