# test-memory-r-recorder

This Rust library reads and writes local `tmr.live` JSONL flight recordings. TMR supplies the hardware providers,
workload progress and events. A second executable can use the same crate and choose its own providers and output file.

Write a `Header` with a run ID, sample period and the ordered source and sensor lists, then append a `SampleRow` per tick.
Each row has one `FeedTime` per source and a nullable value per sensor. A missing value means no fresh numeric observation
for that sensor. Use `EventRow` to record occurrences between samples. Producer-specific header, sample and event fields
share their enclosing JSON object and must have distinct names from the common fields.

`JsonlWriter` takes an empty writable file and repairs a partial write before retry. The caller controls file selection,
access sharing, sampling, retries and when to sync. Readers can stream complete rows with `read_line` or recover a
matching record with `last_complete_record`. TMR reads earlier recording versions through its own compatibility layer.

[Flight recorder guide](https://github.com/jlpetz/Test-Memory-R/blob/main/dist/docs/guide.md#inspect-a-flight-recording)
