use super::ModernConfig;
use crate::config::{ChunkSpec, ExtentSpec, TestConfig};
use crate::tests::{ChunkMode, ExtentMode};

pub(super) fn snapshot(name: &str) -> Result<ModernConfig, String> {
    let plan = crate::plans::find(name)?;
    let builtins = crate::runner::create_test_definitions(&crate::cache::CacheInfo::default());
    let tests = crate::plans::select(plan, builtins)?;
    let mut config = ModernConfig::create_demo_config();
    config.metadata.name = plan.name.into();
    config.metadata.author = "Test Memory R".into();
    config.metadata.description = Some(plan.about.into());
    config.metadata.created = None;
    config.system.timing.global_cycles = Some(plan.cycles.unwrap_or(3));
    config.system.cpu_config.cpu_type = crate::cpu_selection::CpuSettings::default().cpu_type;
    config.system.timing.default_test_cycles = None;
    config.system.timing.default_test_duration_secs = None;
    config.cycle_order = None;
    config.test_sequence.clear();
    for def in tests {
        if def.actual_name == crate::tests::SLEEP_TEST {
            continue;
        }
        let function = def.original_name.unwrap_or(def.actual_name).to_string();
        let c = def.config;
        let mut t = TestConfig { id: Some(function.clone()), enabled: true, function, ..Default::default() };
        // Loaded-latency schedule, extent and chunk belong to its registered measurement method.
        if !crate::loaded::is_loaded(&t.function) {
            let mut extent = ExtentSpec::default();
            extent.mode = match c.extent_mode {
                ExtentMode::FullAllocation => "full_allocation",
                ExtentMode::Cache { target } => {
                    extent.target = Some(target.name());
                    "cache"
                }
                ExtentMode::CacheTotal { fraction } => {
                    extent.fraction = Some(fraction);
                    "cache_total"
                }
                ExtentMode::Absolute { size_bytes } => {
                    extent.size = Some(format!("{size_bytes}B"));
                    "absolute"
                }
            }
            .into();
            let mut chunk = ChunkSpec::default();
            chunk.mode = match c.chunk_mode {
                ChunkMode::Whole => "whole",
                ChunkMode::Auto => "auto",
                ChunkMode::Cache { target } => {
                    chunk.target = Some(target.name());
                    "cache"
                }
                ChunkMode::CacheTotal { fraction } => {
                    chunk.fraction = Some(fraction);
                    "cache_total"
                }
                ChunkMode::Absolute { size_bytes } => {
                    chunk.size = Some(format!("{size_bytes}B"));
                    "absolute"
                }
                ChunkMode::Tm5Block { window, divisor, granularity } => {
                    chunk.size = Some(format!("{window}B"));
                    chunk.divisor = Some(divisor);
                    chunk.granularity = Some(format!("{granularity}B"));
                    "tm5_block"
                }
            }
            .into();
            t.extent = Some(extent);
            t.chunk = Some(chunk);
            t.cycles = c.timing.cycles;
            t.duration_secs = c.timing.duration_secs;
            t.min_duration_secs = c.timing.min_duration_secs;
        }
        t.flush_before_verify = c.flush_before_verify.then_some(true);
        t.skip_init = c.skip_init;
        t.pattern_mode = c.pattern_mode;
        t.pattern_param0 = c.pattern_param0;
        t.pattern_param1 = c.pattern_param1;
        t.program = c.program.as_ref().map(crate::pattern::Program::names);
        if let Some(sequence) = &c.sequence {
            t.sequence = Some(sequence.name());
            t.order = Some(sequence.order.name().into());
        }
        let simple = t.function.starts_with("Mem-SimpleV2");
        let rounds = simple || t.function.starts_with("Mem-SimpleNT") || t.function == "Mem-Sequence";
        t.verify_reps = (simple || c.verify_reps != 1).then_some(c.verify_reps);
        t.write_read_cycles = (rounds || c.write_read_cycles != 1).then_some(c.write_read_cycles);
        t.test_reps = (c.test_reps != 1).then_some(c.test_reps);
        if let Some(context) = &c.parameter_context {
            t.mirror = context.mirror;
            t.stride_patterns = context.stride_patterns;
            t.rng_sequences = context.rng_sequences;
            t.subdivisions = context.subdivisions;
            t.copy_directions = context.copy_directions;
            t.wait_ms = context.wait_ms;
        }
        config.test_sequence.push(t);
    }
    Ok(config)
}
