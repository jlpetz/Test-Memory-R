//! The local `tmr.live` recording format. Producers choose their sensors and supply their own workload and observation metadata.
mod jsonl;

pub use jsonl::{JsonlWriter, last_complete_record, read_line};
use serde::{Deserialize, Serialize};

pub const FORMAT: &str = "tmr.live";
pub const VERSION: u32 = 3;
pub const MAX_HEADER: usize = 4 * 1024 * 1024;
pub const MAX_RECORD: usize = 64 * 1024;
/// 2,048 decimal f64 readings plus clocks and workload fields fit in a bounded sample.
pub const MAX_COLUMNS: usize = 2048;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Column {
    pub source: String,
    pub id: String,
    pub label: String,
    pub unit: String,
}

/// Default extension fields for a recorder without additional producer or workload metadata.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct NoFields {}

/// One catalogue per stream. Positions in these two arrays are fixed for its lifetime.
/// Producer-specific fields are serialized in the same object to preserve the on-disk format.
#[derive(Debug, Serialize, Deserialize)]
pub struct Header<M = NoFields> {
    #[serde(skip_deserializing, default = "header_kind")]
    kind: &'static str,
    format: String,
    version: u32,
    pub run_id: String,
    pub sample_period_ms: u64,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub sensors: Vec<Column>,
    #[serde(flatten)]
    pub metadata: M,
}

fn header_kind() -> &'static str {
    "header"
}

impl<M> Header<M> {
    pub fn new(run_id: String, sample_period_ms: u64, metadata: M) -> Self {
        Self {
            kind: header_kind(),
            format: FORMAT.into(),
            version: VERSION,
            run_id,
            sample_period_ms,
            sources: Vec::new(),
            sensors: Vec::new(),
            metadata,
        }
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn supported(&self) -> bool {
        self.format == FORMAT && (1..=VERSION).contains(&self.version)
    }
}

/// Observation time (elapsed ms and UTC ms), then the provider's last known refresh (UTC ms).
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
pub struct FeedTime(pub Option<u64>, pub Option<i64>, pub Option<i64>);

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Frame<D = NoFields> {
    #[serde(default)]
    pub feeds: Vec<FeedTime>,
    #[serde(default)]
    pub values: Vec<Option<f64>>,
    #[serde(flatten)]
    pub details: D,
}

/// Fields shared by all sample producers. Sequence gaps indicate samples lost before persistence.
#[derive(Debug, Serialize, Deserialize)]
pub struct SampleStamp {
    pub run_id: String,
    pub seq: u64,
    pub at_unix_ms: i64,
    pub run_ms: u64,
}

/// `progress` may be a bare [`SampleStamp`] or a producer-specific struct flattening that stamp.
#[derive(Serialize)]
pub struct SampleRow<'a, P, D> {
    kind: &'static str,
    #[serde(flatten)]
    progress: &'a P,
    #[serde(flatten)]
    frame: &'a Frame<D>,
}

impl<'a, P, D> SampleRow<'a, P, D> {
    pub fn new(progress: &'a P, frame: &'a Frame<D>) -> Self {
        Self { kind: "sample", progress, frame }
    }
}

/// A workload event between samples. Its producer chooses the event kind and fields.
#[derive(Serialize)]
pub struct EventRow<'a, E> {
    pub run_id: &'a str,
    pub kind: &'a str,
    #[serde(flatten)]
    pub body: E,
}
