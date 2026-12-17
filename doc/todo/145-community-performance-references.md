# TODO 145. Optional community performance references in Compare

**Priority** Later, after [TODO 143](143-performance-charts-and-sweeps.md). **Status** Proposal.

Answer “is this typical for a system like mine?” from the same screen that compares two saved TMR runs.
OCCT's Memory Write screen shows the current score beside named reference systems and a same-hardware group.
Borrow the reference labels and hardware context. TMR can present its own measured ns or GiB/s directly.
TMR 0.1.4 supports local comparisons of up to eight saved runs.

## First useful version

1. **Try a curated pack locally.** Use a few owner-approved TMR results to test loading a catalogue file. Start with the
   user's run, a named reference and, when available, the median for a matching group. Label an individual measurement
   and an aggregate distinctly. Show source, units, catalogue date and the contributing run count. For a small group,
   show individual values and withhold percentile claims until the sample supports them.
2. **Publish the same file as a static download.** Build a versioned, compressed catalogue as a release asset in a
   dedicated public data repository. TMR downloads it when the user selects or refreshes community references, verifies
   the schema, size and digest, then caches it. Filtering and graphing happen locally. A failed refresh leaves the last
   usable edition available. Publishing reference data has its own cadence, independent of TMR's Windows build and signing CI.
3. **Open a small submission pilot if the references prove useful.** TMR can export a compact record containing only the
   fields below, with a preview before sharing. A contributor can submit that file through a data-only pull request.
   Document the public nature of the record and GitHub attribution before submission. Start with a maintainer-triggered
   batch that validates and deduplicates pending records, flags questionable results for review, and publishes one
   catalogue when accepted data changes. Measure review time, rejected submissions and download volume before expanding.

## Which results belong together

Use a versioned public record containing the benchmark method/revision, operation, units and byte-count convention,
CPU model, VM or bare metal, active cores/threads, SIMD width, per-thread footprint, page size and relevant memory
configuration where known. The record carries the measured value, run completion state and available repeat statistics.
For the pilot, include completed runs with zero recorded test, seal and WHEA errors, and carry whether WHEA monitoring
was available. Include a metric only if its step completed and, for turnaround, its loads matched. Mark unknown hardware
fields explicitly. Keep a cross-platform reference as a named system
when thread count, footprint or VM status makes “same hardware” misleading.

For a cache-tier comparison preserve the tested footprint, calibration basis and sharing count. For turnaround preserve
the matched load rate. Include a method change in the grouping key when TMR changes what an interval measures.
Build aggregates over comparable submitted runs. Publish the number of accepted runs and a median, adding a range or
percentiles where the data supports them. Repeated submissions and self-selection limit what the collection says about
the overall population. A duplicate check on the canonical record only identifies identical submissions.

## Cost and privacy

- The pilot needs a file download and a batch publisher. There is no always-on query or upload service. For scale,
  10,000 downloads of a 200 KiB pack transfer about 1.9 GiB per edition. Track actual pack size, refreshes and minutes
  spent reviewing contributions. Split the pack by benchmark family if it grows. GitHub currently documents release
  asset limits and bandwidth separately; recheck the hosting terms before launch.
  [GitHub release limits](https://docs.github.com/en/repositories/releasing-projects-on-github/about-releases#storage-and-bandwidth-quotas)
- Define the public record by an allowlist. Exclude logs, raw run JSON, sensor traces, host and account names, paths,
  UUIDs, machine hashes and DIMM serials, including when the owner enabled local identifier collection. TMR's existing
  sanitizer is useful for hand-sharing reports; a dedicated export avoids publishing unknown fields or user-entered
  text by accident. Explain the download, optional submission and how to request withdrawal from later catalogues
  before enabling online features. Published copies may persist. [TMR privacy statement](../../README.md#privacy)
- Bound the size and number of records validated per batch, reject unknown schema versions and malformed values, and
  run the data repository's trusted validator on submissions as data. Budget for moderation as well as hosting.
  If the pilot takes too much maintainer time, keep publishing curated packs while revisiting community intake.

**First milestone** Load a curated pack, disconnect, and compare a saved run with both a named machine and a matching
reference group. Check a VM with no matching group, incompatible method revisions, and a catalogue refresh that fails.
Decide whether to open public submissions after reviewing the pilot's cost and usefulness.
