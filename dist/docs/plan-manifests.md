# Experiments with multiple plans and working-set sweeps

To run an existing file, choose **Run setup → Load file…**, select a saved experiment, individual TMR config or TM5 config, then press **Start**.
The picker starts on **All supported files**. **TMR plans** narrows the list to `.tmrplan.json`, **TMR configs** shows all `.json`
files (including plans), and **TM5 configs** shows `.cfg` files.
When an experiment is selected, **Plan builder** is highlighted and the setup caption shows its name and effective cycle count.
The command-line box shows the selected file path.

To edit a saved experiment, choose **Run setup → Plan builder → Open…**. A new experiment can combine stability plans,
performance tests and size sweeps in execution order. **Add config…** embeds an individual TMR v2 JSON or TM5 config.
**Add preset** embeds the ordered tests from the current build. Select a block to rename, move, duplicate or remove it.
A duplicate gets an independent definition. Imported blocks may intentionally reference the same definition.

**Save…** writes your first portable `.tmrplan.json` file. **Save** updates the file you opened or last saved.
**Save as…** lets you choose a new file and continue editing it. The file includes the definitions, order, repeats and chart selections.
**Extract embedded config…** saves an individual plan as ordinary v2 JSON.

Choose **Use in Run setup**, then **Start**, to run the plan you are editing. When the named file has no unsaved changes,
TMR selects that file directly. For a new plan or unsaved edits, TMR holds a copy in that window’s memory until you close
the window or select another plan. Choose **Save…**, **Save** or **Save as…** in the builder to keep a file for the next launch.
If you edit and save the plan after applying a draft, choose **Use in Run setup** again to apply those edits.

**Back** returns to the current setup and keeps the draft in the builder. Choosing another file or a built-in preset in Run setup
selects it for **Start**. Existing Run setup overrides such as `memory=`, `cpus=` and `cycles=` still apply.

The installer places the worked example in the `examples` folder beside `tmr.exe`. From that folder, with `tmr` on your path, run

```powershell
tmr --check-config plan cold-warm.tmrplan.json unknown=halt
tmr config=cold-warm.tmrplan.json cpus=2 memory=1GiB-target
tmr plan=perf --export-plan my-performance.tmrplan.json
```

The example takes a read-latency sweep, runs stability steps, repeats the sweep and finishes with a direct bandwidth measurement. Its two sweeps share a chart. Each block has a stable ID for chart selection and a label for display. A plan definition may be used in several blocks. Each block pass runs the embedded plan's local cycles. Experiment cycles repeat the full ordered list. Existing single-plan configs still work.

## Manifest v1

Use the `.tmrplan.json` suffix for an experiment. TMR recognises the document by its `format` and `version` fields.
With result recording enabled, the saved result contains the recipe used for that run, the visits and their measured data.
This also covers a run started from an in-memory draft. You can rename or move a saved plan after the run.

| JSON field | Meaning |
| --- | --- |
| `format`, `version`, `name` | Set `format` to `"tmr-plan-manifest"` and `version` to `1`. The name appears in the GUI and CLI. |
| `run` | Optional. Defaults to one experiment cycle and `"allocation": "once"`. For fresh workers and memory each pass, use `"per_plan"`. The optional `settings` object contains string values such as `{"cpus": "4", "memory": "8GiB-target", "seed": "143"}`. |
| `plans` | An object keyed by definition ID. A `"kind": "tmr-config"` definition contains a complete native v2 `config`. The GUI embeds an imported TM5 plan in its converted v2 form. A `"kind": "size-sweep"` definition contains the metrics and size schedule. |
| `blocks` | Ordered list of visits. Each entry contains a unique `id`, a user-facing `label`, a `plan` definition ID, and an optional positive `passes` count (default 1). Two entries can reference the same plan and label their measurements independently. |
| `report.charts` | Optional array of panels. Each specifies `view` and an array of source `blocks` by ID. Choose `latency-by-size` or `bandwidth-by-size` for working-set curves, `latency-by-tier` or `bandwidth-by-tier` for measured sweep tier bars, `latency-by-step` or `bandwidth-by-step` for individual steps, or `turnaround` for paired load results. Omitting `report` shows all applicable charts. |
| `method_revisions` | Written when an exported preset uses a registered, revisioned measurement schedule. An unsupported revision is reported during validation. |

Use **Plan** in the GUI or `--check-config plan <file>` in the CLI to inspect the expanded order, sample sizes and estimated sampling time. A time estimate excludes calibration, memory setup, warm-up and seals.

## Allocation and seals

**Once** holds the worker allocations across the whole experiment. Each step's extent selects the bytes it exercises inside those allocations. The initial fill and final check of a sealed local cycle cover the full allocation. A correctness step that uses the seal also checks its chunks before use and reseals them after use. The wider cycle check can detect corruption in regions that sat idle.

**Per plan** releases and reacquires memory for every block pass, even on two visits to the same block. Available RAM, worker assignments and page sizes can change between visits. The result records the allocation that served each visit. Run settings such as `cpus=2 memory=2GiB-target` override block resource requests. Explicit command-line values take precedence. A shared allocation requires compatible resource requests across blocks.

Each block inherits the saved worker priority unless the config or invocation supplies one. With **Per plan**, a later block can
request a different priority for its new workers. The run monitor, companion readers and GUI window keep their startup priorities.

## Size sweeps

Set the minimum and maximum **per worker**, the number of points per doubling, seconds per point, repeats and measuring workers for latency. Bandwidth uses the workers assigned to the block. For example, 32 KiB through 128 KiB at one point per doubling requests 32, 64 and 128 KiB. Intermediate points round to whole 4 KiB granules inside the range. Even repeats reverse the order of sizes and operations. A tier probe uses the active tier's actual geometry when it falls in range. An unavailable fixed size leaves a gap.

Choose dependent-read latency or any combination of sequential and shuffled Read, Write and Copy. Latency measures a dependent read chain in ns. The six matched bandwidth methods use cached 256-bit transfers over 64-byte lines. Both access orders fetch indices from a table. The shuffled order visits every participating line exactly once per pass. Copy reads a line from the first half and writes the corresponding line in the second half. Its payload counts both transfers. The run records the seed, actual extent, chunk and auxiliary index-table size. The index contributes to the cache footprint and is excluded from payload GiB/s. The existing direct-stream tests provide a separate reference for maximum sequential bandwidth.

Open the final report **As chart** to inspect the curves. The result retains the individual observations, including separate visits to a repeated block. **Compare** can reopen saved measurements and overlay runs. The horizontal axis shows the minimum worker's **payload bytes** on a log₂ scale. Indexed methods also need a 4-byte index per 64-byte payload line (per 128 bytes for Copy). The tooltip reports the additional index storage and the combined footprint per worker. Bandwidth is aggregate across participating workers.

The tier views use the sweep's recorded tier labels and actual payload per worker. Between-tier samples remain available in the by-size curve. Both bandwidth views let you choose **All**, **Read**, **Write** or **Copy** after the run. A filter can show only operations the plan recorded.

In the builder, **All charts** shows every applicable chart from every block. To build a shorter report, select a block and choose its first chart, then add charts for that block or others. Removing the last selection leaves the report empty. Choosing **All charts** restores automatic selection for the whole experiment. Chart choices affect the report only. The ordered blocks determine which tests run. The file stores explicit selections in `report.charts`. Imported panels of the same type are numbered so you can change their sources independently. A per-step bandwidth or latency chart is also available for recognized registered methods in ordinary custom configs.

Set `seed=143` in **Run overrides** or on the command line to reproduce the shuffled order on the same worker and working set. Each worker's permutation derives from the recorded run seed and worker number.

The source tree carries the complete v1 example at `dist/configs/cold-warm.tmrplan.json`. The [bandwidth reference](tests/bandwidth.md) explains the direct-stream tests.
