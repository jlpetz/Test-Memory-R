# TODO 149. Empty-worker allocation report and rounding defaults

**Status** — Native rounding now defaults to 16 MiB/up for ordinary runs. Waiting for PrimeBuild’s allocation log.
The previous 1 GiB/up default explains how an 8 GiB request across fourteen workers produced a 14 GiB plan.
The number of bytes Windows granted and the reason it refused further pages on that machine are still unknown.
The 5% locked 4 KiB tail and stop-before-testing behaviour are intentional. The empty-worker diagnostic now reports measured grants.
[Contributor’s report](https://github.com/jlpetz/Test-Memory-R/pull/1#issuecomment-7935053674) ·
[Controlled reproduction and fallback checks](131-even-split-when-pages-run-short.md)

When the log arrives, check the request, the rounded per-worker and total plan, the page limits, actual grants, and any Windows refusal
codes recorded before the stop. Use those figures to explain this particular run.

## Empty-worker CLI output

The former empty-worker diagnostic predates the capped fallback. The following example uses the simulated fourteen-worker run.
It grants six 1 GiB pages and zero 2 MiB pages, then releases everything before testing.

**Through 0.1.6**

```text
❌ Failed to allocate memory blocks: stitched: thread 6 got no memory with page sizes Regular..=Huge
```

**0.1.7**

```text
❌ Allocation stopped before testing. Thread 6 received 0 B of its planned 1 GiB.
   Total planned 14 GiB · obtained 6 GiB · short 8 GiB
   minpage=reg-lock · maxpage=huge · Thread 6 would need 100% on locked 4 KiB pages (limit 5%).
   Last Windows refusal: thread 6, 16 MiB of 2MB large pages on any node · error 1450 ERROR_NO_SYSTEM_RESOURCES: …
```

In this example the worker needs its entire share on regular pages. The limit applies separately to each worker. The refusal
line identifies the worker, request and Windows error returned on the last refusal, followed by the system's message in its
own language. TMR omits that line when Windows refused no request. An allocation between blocks also identifies the affected block.

## Preventing rounding overshoot

An 8 GiB target divided across 14 workers gives 585.14 MiB each before rounding. The comparison assumes ample headroom.

| Per-worker rule | Worker share | Total plan | Difference from target |
| --- | ---: | ---: | ---: |
| 1 GiB up (former default) or nearest | 1 GiB | 14 GiB | +6 GiB |
| 16 MiB up (current default) or nearest | 592 MiB | 8.09375 GiB | +96 MiB |
| 16 MiB down | 576 MiB | 7.875 GiB | −128 MiB |

The owner prefers whole-GiB worker shares where practical. On a 32 GiB machine with 16 workers, a 16 GiB target gives 1 GiB
per worker under both 1 GiB/up and 16 MiB/up. An 8 GiB target gives 1 GiB per worker with the former and 512 MiB with the latter.

An omitted native step follows `largefloor` (normally 16 MiB). Rounding up gives each positive share a full step when it fits.
When the plan fits in the reference amount, the rounding increase is less than one step per worker.
An explicit target can still exceed currently available RAM. The allocator tries 1 GiB pages where they fit.
With both page limits set to huge, each worker needs whole 1 GiB pages. The default step and smallest fallback step are both 1 GiB.
An explicit incompatible step produces a pre-run error. Other page ranges accept the existing rounding options.

The native config defaults serve CLI help, the GUI estimator and built-in plans, including Stability and Performance.
[Native defaults](../../src/config.rs) · [Built-in plans](../../src/plans.rs)

On an ordinary manual Start, the GUI saves the command-line field to `settings/window.json` under `parameters`. A later GUI
launch without run arguments restores it. Explicit rounding switches persist across restarts. **Use run default** removes the
corresponding switch. The CLI uses its own invocation, and an unsaved Plan Builder draft skips the last-run save.
[GUI save and restore](../../crates/tmr-gui/src/window.rs)

Saved plans that explicitly specify a step keep it, including older preset exports with `"share_round_step": "1GiB"`.
New preset exports leave an inherited step unset. TM5 imports round down using the file’s Lock Memory Granularity.
[Preset snapshots](../../src/manifest.rs) ·
[TM5 import](../../src/config.rs)
