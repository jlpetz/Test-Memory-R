//! Matched 64-byte cached bandwidth. Both orders pay the same index fetch and execute the same operation loop.
use std::arch::x86_64::*;
use std::hint::black_box;

use super::*;

const LINE: usize = 64;

#[derive(Debug)]
pub(crate) struct Start {
    barrier: std::sync::Barrier,
    failed: std::sync::atomic::AtomicBool,
}
impl Start {
    pub(crate) fn new(workers: usize) -> Self {
        Self { barrier: std::sync::Barrier::new(workers), failed: false.into() }
    }
    fn ready(&self, ok: bool) -> bool {
        use std::sync::atomic::Ordering;
        if !ok {
            self.failed.store(true, Ordering::Release);
        }
        self.barrier.wait();
        !self.failed.load(Ordering::Acquire)
    }
}

fn order(lines: usize, random: bool, mut seed: u64, stop: impl Fn() -> bool) -> Option<Vec<u32>> {
    let count = u32::try_from(lines).ok()?;
    let mut indices = Vec::new();
    indices.try_reserve_exact(lines).ok()?;
    for first in (0..count).step_by(65_536) {
        if stop() {
            return None;
        }
        indices.extend(first..first.saturating_add(65_536).min(count));
    }
    if random {
        for n in (2..=lines).rev() {
            if n.is_multiple_of(65_536) && stop() {
                return None;
            }
            // Rejection avoids modulo bias. Generate and shuffle once, outside the measured window.
            let index = loop {
                seed = seed.wrapping_add(crate::pattern::G);
                let r = crate::pattern::fmix(seed);
                if r >= (n as u64).wrapping_neg() % n as u64 {
                    break (r % n as u64) as usize;
                }
            };
            indices.swap(n - 1, index);
        }
    }
    Some(indices)
}

type Kernel = unsafe fn(*mut u8, &[u32], usize);

#[inline(never)]
#[target_feature(enable = "avx2")]
unsafe fn indexed_read(base: *mut u8, indices: &[u32], _: usize) {
    let mut sums = [_mm256_setzero_si256(); 4];
    // Whole and half chunks are page multiples: all permutations have an even number of lines.
    #[expect(clippy::chunks_exact_to_as_chunks, reason = "Keep the measured TODO 143 instruction loop for this method revision")]
    for pair in indices.chunks_exact(2) {
        let first = base.add(pair[0] as usize * LINE).cast::<__m256i>();
        let next = base.add(pair[1] as usize * LINE).cast::<__m256i>();
        sums[0] = _mm256_xor_si256(sums[0], _mm256_load_si256(first));
        sums[1] = _mm256_xor_si256(sums[1], _mm256_load_si256(first.add(1)));
        sums[2] = _mm256_xor_si256(sums[2], _mm256_load_si256(next));
        sums[3] = _mm256_xor_si256(sums[3], _mm256_load_si256(next.add(1)));
    }
    black_box(sums);
}

#[inline(never)]
#[target_feature(enable = "avx2")]
unsafe fn indexed_write(base: *mut u8, indices: &[u32], _: usize) {
    let word = _mm256_set1_epi64x(STATIC_PATTERN as i64);
    for &index in indices {
        let p = base.add(index as usize * LINE).cast::<__m256i>();
        _mm256_store_si256(p, word);
        _mm256_store_si256(p.add(1), word);
    }
}

#[inline(never)]
#[target_feature(enable = "avx2")]
unsafe fn indexed_copy(base: *mut u8, indices: &[u32], half: usize) {
    for &index in indices {
        let src = base.add(index as usize * LINE);
        let dst = src.add(half).cast::<__m256i>();
        let src = src.cast::<__m256i>();
        _mm256_store_si256(dst, _mm256_load_si256(src));
        _mm256_store_si256(dst.add(1), _mm256_load_si256(src.add(1)));
    }
}

struct IndexedMethod {
    name: &'static str,
    random: bool,
    action: TestAction,
    kernel: Kernel,
}

unsafe fn measure(
    method: IndexedMethod, blocks: &[AllocationBlock], thread: usize, errors: ErrorMode, timing: &TestTiming, config: &TestMemoryConfig,
    progress: Option<&TestProgress>,
) -> TestStats {
    let (mut runner, extent) = TestRunner::new(blocks, thread, errors, timing, config, progress, method.name, method.action);
    let copy = matches!(method.action, TestAction::Copy);
    let span = extent.test_size;
    if span == 0 {
        if let Some(start) = &config.indexed_start {
            start.ready(false);
        }
        return TestStats::not_run(method.name, method.action, thread, None);
    }
    let chunks = if copy { runner.half_chunks(span) } else { runner.chunks(span) };
    let half = if copy { span / 2 } else { 0 };
    let lines = chunks.chunk() / LINE;
    let seed = crate::pattern::fmix(config.epoch.seed ^ crate::pattern::fmix(thread as u64));
    let prepare = || -> Option<Vec<u32>> {
        let Some(indices) = order(lines, method.random, seed, || runner.shutdown_requested()) else {
            if !runner.shutdown_requested() {
                log::warn!("{}: could not reserve an index for {} lines on worker {}", method.name, lines, thread);
            }
            return None;
        };
        // Fault data pages before timing. The payload byte convention excludes the index and counts both halves of each copy.
        if !config.skip_init {
            for offset in (0..span).step_by(4 << 20) {
                if runner.shutdown_requested() {
                    return None;
                }
                scalar_fill(extent.ptr.add(offset).cast(), (span - offset).min(4 << 20) / 8);
            }
        }
        for k in 0..chunks.count() {
            for batch in indices.chunks(65_536) {
                if runner.shutdown_requested() {
                    return None;
                }
                (method.kernel)(extent.ptr.add(chunks.start(k)), batch, half);
            }
        }
        _mm_mfence();
        Some(indices)
    };
    let indices = prepare();
    let ready = config.indexed_start.as_ref().is_none_or(|start| start.ready(indices.is_some()));
    let Some(indices) = indices.filter(|_| ready && !runner.shutdown_requested()) else {
        return TestStats::not_run(method.name, method.action, thread, None);
    };
    runner.restart_clock();
    let payload = chunks.count() * chunks.chunk() * if copy { 2 } else { 1 };
    loop {
        let passes = runner.passes_to_check();
        for _ in 0..passes {
            for k in 0..chunks.count() {
                for batch in indices.chunks(65_536) {
                    if runner.shutdown_requested() {
                        return runner.finish_aborted(0, (runner.bytes_processed() / LINE) as u64);
                    }
                    (method.kernel)(extent.ptr.add(chunks.start(k)), batch, half);
                }
            }
        }
        // Include completion of pending cached stores in each timed batch.
        _mm_mfence();
        if runner.passes_done(passes, payload) {
            return runner.finish_completed((runner.bytes_processed() / LINE) as u64);
        }
    }
}

macro_rules! methods {
    ($(($function:ident, $name:literal, $random:literal, $operation:ident, $kernel:ident)),+) => {
        $(
            #[doc = include_str!("../test_fn_safety.md")]
            unsafe fn $function(
                blocks: &[AllocationBlock], thread: usize, errors: ErrorMode, timing: &TestTiming,
                config: &TestMemoryConfig, progress: Option<&TestProgress>,
            ) -> TestStats {
                let method = IndexedMethod { name: $name, random: $random, action: TestAction::$operation, kernel: $kernel };
                measure(method, blocks, thread, errors, timing, config, progress)
            }
        )+
        pub(crate) const TESTS: [(&str, crate::runner::TestFunctionMultiBlock); 6] = [$(($name, $function)),+];
    }
}

methods!(
    (seq_read, "Spd-Indexed-Seq-Read-256", false, Read, indexed_read),
    (rand_read, "Spd-Indexed-Rand-Read-256", true, Read, indexed_read),
    (seq_write, "Spd-Indexed-Seq-Write-256", false, Write, indexed_write),
    (rand_write, "Spd-Indexed-Rand-Write-256", true, Write, indexed_write),
    (seq_copy, "Spd-Indexed-Seq-Copy-256", false, Copy, indexed_copy),
    (rand_copy, "Spd-Indexed-Rand-Copy-256", true, Copy, indexed_copy)
);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn indexed_names_in_a_config_select_the_registered_kernel() {
        for (name, expected) in TESTS {
            let Some(crate::runner::TestFunction::MultiBlock(actual)) = crate::tests::get_test_function_by_name(name) else {
                panic!("{name}")
            };
            assert!(std::ptr::fn_addr_eq(actual, expected), "{name} took a different path");
        }
        assert!(crate::tests::get_test_function_by_name("Spd-Indexed-Bogus-Read-256").is_none());
    }
    #[test]
    fn indexed_schedule_covers_each_line_and_copy_preserves_guards() {
        #[repr(align(64))]
        struct Buffer([u64; 1040]);
        let random = order(64, true, 33, || false).unwrap();
        let sequential = order(64, false, 33, || false).unwrap();
        assert_ne!(random, sequential);
        assert_eq!(random, order(64, true, 33, || false).unwrap());
        assert!(order(64, true, 33, || true).is_none());
        let mut sorted = random.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, sequential);
        for indices in [sequential, random] {
            let mut data = Buffer([u64::MAX; 1040]);
            for i in 0..512 {
                data.0[8 + i] = crate::pattern::fmix(i as u64);
            }
            let original = data.0;
            // Eight guard words on each end leave both payload halves 64-byte aligned.
            unsafe {
                indexed_read(data.0.as_mut_ptr().add(8).cast(), &indices, 0);
                assert_eq!(data.0, original);
                indexed_copy(data.0.as_mut_ptr().add(8).cast(), &indices, 4096);
                assert_eq!(&data.0[8..520], &original[8..520]);
                assert_eq!(&data.0[520..1032], &original[8..520]);
                indexed_write(data.0.as_mut_ptr().add(520).cast(), &indices, 0);
            }
            assert_eq!(&data.0[..520], &original[..520]);
            assert!(data.0[520..1032].iter().all(|&v| v == STATIC_PATTERN));
            assert_eq!(&data.0[1032..], &original[1032..]);
        }
    }
}
