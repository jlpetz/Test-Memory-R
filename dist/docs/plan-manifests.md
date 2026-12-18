# Experiments with multiple plans and working-set sweeps

Use **Run setup → Plan builder** to combine a stability plan, performance tests and size sweeps in execution order. **Open…** opens a complete experiment. **Add config…** embeds an individual TMR v2 JSON or TM5 config. **Add preset** embeds the ordered tests from the current build. Select a block to rename, move, duplicate or remove it. A duplicate gets an independent definition. Imported blocks may intentionally reference the same definition.

**Save…** writes your first portable `.tmrplan.json` file. Once it has a filename, **Save** updates that file and **Save as…** lets you choose a new one. The file includes the definitions, order, repeats and chart selections. **Extract embedded config…** saves an individual plan as ordinary v2 JSON.

**Use in Run setup** selects a separate snapshot under the TMR home's `configs` directory for the next run. It replaces the selected plan. Existing explicit Run setup parameters such as `memory=` and `cpus=` still apply. Press **Start** when ready. You can try edits this way and decide later whether to save them to your named file. **Back** keeps the draft in memory and returns to the previous setup.

The installer places the worked example in the `examples` folder beside `tmr.exe`. From that folder, with `tmr` on your path, run

```powershell
tmr --check-config plan cold-warm.tmrplan.json unknown=halt
tmr config=cold-warm.tmrplan.json cpus=2 memory=1GiB-target
tmr plan=perf --export-plan my-performance.tmrplan.json
```

The example takes a read-latency sweep, runs stability steps, repeats the sweep and finishes with a direct bandwidth measurement. Its two sweeps share a chart. Each block has a stable ID for chart selection and a label for display. A plan definition may be used in several blocks. Each block pass runs the embedded plan's local cycles. Experiment cycles repeat the full ordered list. Existing single-plan configs still work.

## Manifest v1

Use the `.tmrplan.json` suffix for an experiment. TMR recognises the document by its `format` and `version` fields. You can rename or move the recipe after a run. The saved result contains the recipe, the visits and their measured data.

| JSON field | Meaning |
| --- | --- |
| `format`, `version`, `name` | Set `format` to `"tmr-plan-manifest"` and `version` to `1`. The name appears in the GUI and CLI. |
| `run` | Optional. Defaults to one experiment cycle and `"allocation": "once"`. For fresh workers and memory each pass, use `"per_plan"`. The optional `settings` object contains string values such as `{"cpus": "4", "memory": "8GiB-target", "seed": "143"}`. |
| `plans` | An object keyed by definition ID. A `"kind": "tmr-config"` definition contains a complete native v2 `config`. The GUI embeds an imported TM5 plan in its converted v2 form. A `"kind": "size-sweep"` definition contains the metrics and size schedule. |
| `blocks` | Ordered list of visits. Each entry contains a unique `id`, a user-facing `label`, a `plan` definition ID, and an optional positive `passes` count (default 1). Two entries can reference the same plan and label their measurements independently. |
| `report.charts` | Optional array of panels. Each specifies `view` and an array of source `blocks` by ID. The supported views are `latency-by-size`, `bandwidth-by-size`, `latency-by-step`, `bandwidth-by-step` and `turnaround`. Omitting `report` shows all applicable charts. |
| `method_revisions` | Written when an exported preset uses a registered, revisioned measurement schedule. An unsupported revision is reported during validation. |

Use **Plan** in the GUI or `--check-config plan <file>` in the CLI to inspect the expanded order, sample sizes and estimated sampling time. A time estimate excludes calibration, memory setup, warm-up and seals.

## Allocation and seals

**Once** holds the worker allocations across the whole experiment. Each step's extent selects the bytes it exercises inside those allocations. The initial fill and final check of a sealed local cycle cover the full allocation. A correctness step that uses the seal also checks its chunks before use and reseals them after use. The wider cycle check can detect corruption in regions that sat idle.

**Per plan** releases and reacquires memory for every block pass, even on two visits to the same block. Available RAM, worker assignments and page sizes can change between visits. The result records the allocation that served each visit. Run settings such as `cpus=2 memory=2GiB-target` override block resource requests. Explicit command-line values take precedence. A shared allocation requires compatible resource requests across blocks.

## Size sweeps

Set the minimum and maximum **per worker**, the number of points per doubling, seconds per point, repeats and measuring workers for latency. Bandwidth uses the workers assigned to the block. For example, 32 KiB through 128 KiB at one point per doubling requests 32, 64 and 128 KiB. Intermediate points round to whole 4 KiB granules inside the range. Even repeats reverse the order of sizes and operations. A tier probe uses the active tier's actual geometry when it falls in range. An unavailable fixed size leaves a gap.

Choose dependent-read latency or any combination of sequential and shuffled Read, Write and Copy. Latency measures a dependent read chain in ns. The six matched bandwidth methods use cached 256-bit transfers over 64-byte lines. Both access orders fetch indices from a table. The shuffled order visits every participating line exactly once per pass. Copy reads a line from the first half and writes the corresponding line in the second half. Its payload counts both transfers. The run records the seed, actual extent, chunk and auxiliary index-table size. The index contributes to the cache footprint and is excluded from payload GiB/s. The existing direct-stream tests provide a separate reference for maximum sequential bandwidth.

Open the final report **As chart** to inspect the curves. The result retains the individual observations, including separate visits to a repeated block. **Compare** can reopen saved measurements and overlay runs. The horizontal axis shows the minimum worker's **payload bytes** on a log₂ scale. Indexed methods also need a 4-byte index per 64-byte payload line (per 128 bytes for Copy). The tooltip reports the additional index storage and the combined footprint per worker. Bandwidth is aggregate across participating workers.

In the builder, **All charts** shows every applicable chart from every block. To build a shorter report, select a block and choose its first chart, then add charts for that block or others. Removing the last selection leaves the report empty. Choosing **All charts** restores automatic selection for the whole experiment. Chart choices affect the report only. The ordered blocks determine which tests run. The file stores explicit selections in `report.charts`. Imported panels of the same type are numbered so you can change their sources independently. A per-step bandwidth or latency chart is also available for recognized registered methods in ordinary custom configs.

Set `seed=143` in **Run overrides** or on the command line to reproduce the shuffled order on the same worker and working set. Each worker's permutation derives from the recorded run seed and worker number.

The source tree carries the complete v1 example at `dist/configs/cold-warm.tmrplan.json`. The [bandwidth reference](tests/bandwidth.md) explains the direct-stream tests.
