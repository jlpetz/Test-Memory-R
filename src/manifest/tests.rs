use super::*;

#[test]
fn manifest_seed_is_portable_and_an_explicit_seed_wins() {
    let mut manifest = Manifest::new("Repeat the shuffled order".into());
    manifest.add_plan("Sweep".into(), PlanDefinition::Sweep(Sweep::default()));
    manifest.run.settings.insert("seed".into(), "0x8f".into());
    let plan = Resolved::from_recipe(manifest.clone(), &[]).unwrap();
    assert!(plan.first_args(&[]).contains(&"seed=0x8f".into()));
    assert!(plan.first_args(&["seed=144".into()]).iter().all(|arg| !arg.starts_with("seed=")));
    manifest.run.settings.insert("seed".into(), "not-a-number".into());
    assert!(manifest.validate().is_err());
}

#[test]
fn portable_manifest_keeps_local_order_ids_and_validates_references() {
    let mut config = ModernConfig::create_demo_config();
    config.test_sequence = vec![
        crate::config::TestConfig { id: Some("x".into()), enabled: true, function: "Mem-MovingInv".into(), ..Default::default() },
        crate::config::TestConfig { id: Some("skip".into()), enabled: false, function: "Mem-Random".into(), ..Default::default() },
    ];
    config.cycle_order = Some(vec!["x".into(), "skip".into(), "x".into()]);
    let mut manifest = Manifest::new("two visits".into());
    let first = manifest.add_plan("cold".into(), PlanDefinition::Config { config: Box::new(config) });
    manifest.blocks.push(Block { id: "after".into(), label: "After".into(), plan: first.clone(), passes: 2 });
    manifest.report =
        Some(Report { charts: vec![Chart { view: "bandwidth-by-step".into(), blocks: vec![first.clone(), "after".into()] }] });
    let bytes = serde_json::to_vec(&manifest).unwrap();
    assert!(is_manifest(&bytes));
    let round_trip = Resolved::from_recipe(serde_json::from_slice(&bytes).unwrap(), &[]).unwrap();
    let defs = round_trip.definitions(&crate::cache::CacheInfo::default()).unwrap();
    assert_eq!(round_trip.ranges(&defs), [Some(0..2), Some(2..4)]);
    assert_eq!(defs.iter().filter_map(|d| d.id.as_deref()).collect::<Vec<_>>(), ["b0.1:x", "b0.2:x", "b1.1:x", "b1.2:x"]);
    assert_eq!(round_trip.blocks[1].passes, 2);
    manifest.blocks.pop();
    assert!(manifest.validate().unwrap_err().contains("existing block"));
    manifest.report = None;
    manifest.blocks[0].id.clear();
    assert!(manifest.validate().is_err());
}

#[test]
fn built_in_perf_export_preserves_order_auto_width_and_working_sets() {
    let cache = crate::cache::CacheInfo::default();
    let mut manifest = Manifest::new("portable performance".into());
    manifest.add_preset("perf").unwrap();
    let mut unsupported = manifest.clone();
    unsupported.method_revisions.insert("Lat-Turnaround-DRAM".into(), 2);
    assert!(unsupported.validate().unwrap_err().contains("revision 2"));
    let output = std::env::temp_dir().join(format!("tmr-perf-{}.tmrplan.json", crate::run_context::run_id()));
    manifest.save(&output).unwrap();
    let saved = Manifest::open(&output).unwrap();
    std::fs::remove_file(&output).unwrap();
    let portable = Resolved::from_recipe(saved, &[]).unwrap().definitions(&cache).unwrap();
    let native = crate::plans::select(crate::plans::find("perf").unwrap(), crate::runner::create_test_definitions(&cache)).unwrap();
    assert_eq!(native.len(), portable.len());
    for (a, b) in native.iter().zip(portable) {
        assert_eq!(a.actual_name, b.actual_name);
        assert_eq!(a.original_name, b.original_name);
        assert_eq!(format!("{:?}", a.config.extent_mode), format!("{:?}", b.config.extent_mode), "{}", a.display_name);
        assert_eq!(format!("{:?}", a.config.chunk_mode), format!("{:?}", b.config.chunk_mode), "{}", a.display_name);
        assert_eq!(a.config.timing.duration_secs, b.config.timing.duration_secs, "{}", a.display_name);
        assert_eq!(a.config.timing.cycles, b.config.timing.cycles, "{}", a.display_name);
        assert_eq!(a.config.latency, b.config.latency, "{}", a.display_name);
    }
}

#[test]
fn worked_mixed_manifest_resolves_sweep_again_after_soak() {
    let manifest: Manifest = serde_json::from_str(include_str!("../../dist/configs/cold-warm.tmrplan.json")).unwrap();
    let resolved = Resolved::from_recipe(manifest, &[]).unwrap();
    assert_eq!(resolved.blocks.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["cold", "stress", "warm", "bandwidth"]);
    let steps = resolved.definitions(&crate::cache::CacheInfo::default()).unwrap();
    let ranges = resolved.ranges(&steps);
    assert_eq!(ranges[0].as_ref().unwrap().len(), ranges[2].as_ref().unwrap().len());
    assert_eq!(ranges[1].as_ref().unwrap().len(), 2);
    assert!(ranges[0].as_ref().unwrap().len() > 3);
}

#[test]
fn every_portable_preset_preserves_pattern_and_repetition_settings() {
    let cache = crate::cache::CacheInfo::default();
    for plan in crate::plans::PLANS {
        let original = crate::plans::select(plan, crate::runner::create_test_definitions(&cache)).unwrap();
        let original: Vec<_> = original.into_iter().filter(|d| d.actual_name != crate::tests::SLEEP_TEST).collect();
        let mut manifest = Manifest::new(plan.name.into());
        manifest.add_preset(plan.name).unwrap();
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let loaded: Manifest = serde_json::from_slice(&bytes).unwrap();
        let restored = Resolved::from_recipe(loaded, &[]).unwrap().definitions(&cache).unwrap();
        assert_eq!(original.len(), restored.len(), "{}", plan.name);
        for (a, b) in original.iter().zip(&restored) {
            assert_eq!(a.actual_name, b.actual_name);
            let (x, y) = (&a.config, &b.config);
            assert_eq!(
                (x.skip_init, x.test_reps, x.verify_reps, x.write_read_cycles),
                (y.skip_init, y.test_reps, y.verify_reps, y.write_read_cycles),
                "{} in {}",
                a.actual_name,
                plan.name
            );
            assert_eq!(x.sequence, y.sequence, "{}", a.actual_name);
            assert_eq!(x.pattern_mode, y.pattern_mode, "{}", a.actual_name);
        }
    }
}
