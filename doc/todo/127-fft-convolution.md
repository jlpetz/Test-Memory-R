# TODO 127. Self-checking FFT convolution

Give overclockers a workload that exercises floating-point arithmetic and memory traffic together. A numerical mismatch should fail the step even when an ordinary fill and verify passes. The first experiment is convolution using an existing FFT library. RustFFT is the first candidate.

- Generate reproducible inputs from the run seed. Size the buffers to exercise a working set larger than the shared L3 and record the working set actually used.
- Check the output independently. One cheap reference is a short filter with a few nonzero integer coefficients. Each expected output then takes only a few integer operations to compute directly, even when the FFT is large. Bound the inputs and define a numerical tolerance that catches wrong results while accepting normal rounding differences.
- Check a small known-answer case, then perturb an output deliberately and confirm the test reports the mismatch. Measure runtime and memory use on a representative large case before choosing a plan or default size.

This would complement [the AMX tile transform](102-transform-verify.md) with a workload available on TMR's ordinary x86-64 baseline. Its scope is FFT convolution. A claim of equivalent coverage to y-cruncher's VT3 would need separate evidence.

## Which workloads catch an unstable overclock?

RAM Test Pro lists `prTest`, `rPrTest`, `rPrSSETest`, `IOTest`, `IO2Test` and `IOAVXTest`. Its shipped DDR4/DDR5 profile
schedules them, but the published descriptions leave their operations, checks and relative fault-detection rates unverified.
Look for an author description of what each computes, how it accesses memory and how it detects a wrong result. Record the
source and version for any mapping to a TMR test. Keep the mapping open where only a name or numeric parameter is available.
[RAM Test Pro guide](https://pcstonks.com/en/ram-test-pro) · [Version 1.5.0 configs](https://media.pcstonks.com/ram-test-pro/1.5.0/ram_test_pro_1.5.0.zip)

Keep the independently checked FFT convolution as the first TMR candidate. Compare it with y-cruncher's **VT3** (the third
Vector-Scalable Transform) and **Linpack** (a dense linear solve checked by its residual). These give two other ways to stress
arithmetic and memory together. Whether any of them catches the same failures as the proprietary tests is an open question.
[y-cruncher algorithms](https://www.numberworld.org/y-cruncher/internals/multiplication.html) · [High-Performance Linpack](https://www.netlib.org/benchmark/hpl/)

For an owner-run comparison, use the same machine, memory timings, thread count, tested GiB and time budget where each tool
allows. Record any differences. Repeat a stable baseline and a known marginal profile, alternating workload order. Include
TMR's current stability plan and isolate the RAM Test Pro families where its configuration allows. For each workload record
runs with a reported error out of attempts, time to first error, clean timeouts and hangs or resets. Use those results to
decide whether a numerical workload adds coverage on that profile. The deliberately corrupted result above tests the checker.
