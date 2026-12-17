use super::{Settings, Skin, Theme, read, theme_file};

#[test]
fn legacy_chart_options_follow_custom_and_explicit_false_is_a_display_override() {
    for text in [
        r#"{"appearance":{"bar_labels_outside":true,"bar_edge_highlight":true}}"#,
        r#"{"bar_labels_outside":null,"bar_edge_highlight":null,"appearance":{"bar_labels_outside":true,"bar_edge_highlight":true}}"#,
    ] {
        let mut problems = Vec::new();
        let settings = Settings::parse(text, &mut problems).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!((settings.bar_labels_outside, settings.bar_edge_highlight), (None, None));
        assert!(settings.active_appearance().bar_labels_outside && settings.active_appearance().bar_edge_highlight);
    }

    let file = tmr::test_support::test_home().join("legacy-chart-options").join("window.json");
    let legacy = br#"{"appearance":{"bar_labels_outside":true,"bar_edge_highlight":true},"_note":"keep"}"#;
    tmr::settings_file::save(&file, legacy).unwrap();
    let mut window = Settings::load_from(&file).0;
    window.bar_labels_outside = Some(false);
    window.bar_edge_highlight = Some(true);
    window.select_skin(Skin::Mint);
    window.save_appearance_to(&file).unwrap();

    let mut loaded = Settings::load_from(&file).0;
    assert_eq!((loaded.bar_labels_outside, loaded.bar_edge_highlight), (Some(false), Some(true)));
    assert_eq!(loaded.skin, Skin::Mint);
    assert!(loaded.custom_slots[0].bar_labels_outside && loaded.custom_slots[0].bar_edge_highlight);
    loaded.select_skin(Skin::Custom);
    loaded.bar_labels_outside = None;
    loaded.bar_edge_highlight = None;
    loaded.save_to(&file).unwrap();
    let saved = read(&file).unwrap().unwrap();
    assert!(!saved.contains_key("bar_labels_outside") && !saved.contains_key("bar_edge_highlight"));
    assert_eq!(saved["appearance"]["bar_labels_outside"], true);
    assert_eq!(saved["appearance"]["bar_edge_highlight"], true);
    assert_eq!(saved["_note"], "keep");
}

#[test]
fn importing_a_window_or_theme_keeps_the_recipients_chart_overrides() {
    let folder = tmr::test_support::test_home().join("chart-preference-import");
    let sender = folder.join("shared.json");
    let recipient = folder.join("window.json");
    let original = br#"{"theme":"light","bar_labels_outside":false,"bar_edge_highlight":true}"#;
    tmr::settings_file::save(&recipient, original).unwrap();
    for source in [
        r#"{"skin":"custom","theme":"dark","bar_labels_outside":true,"bar_edge_highlight":false,
            "appearance":{"bar_labels_outside":true,"bar_edge_highlight":false}}"#,
        r#"{"theme_version":1,"appearance":{"bar_labels_outside":true,"bar_edge_highlight":false}}"#,
    ] {
        tmr::settings_file::save(&sender, source.as_bytes()).unwrap();
        let mut local = Settings::load_from(&recipient).0;
        local.replace_custom(theme_file::load(&sender).unwrap());
        local.save_appearance_to(&recipient).unwrap();
        let saved = Settings::load_from(&recipient).0;
        assert_eq!(saved.skin, Skin::Custom);
        assert_eq!(saved.theme, Theme::Light);
        assert_eq!((saved.bar_labels_outside, saved.bar_edge_highlight), (Some(false), Some(true)));
        assert!(saved.custom_slots[0].bar_labels_outside);
        assert!(!saved.custom_slots[0].bar_edge_highlight);
    }
}

#[test]
fn independent_chart_overrides_merge_and_an_explicit_appearance_reset_clears_later_edits() {
    let file = tmr::test_support::test_home().join("merged-chart-options").join("window.json");
    let original = br#"{"skin":"black","theme":"dark","start_on_open":true,"_note":"keep"}"#;
    tmr::settings_file::save(&file, original).unwrap();
    let mut first = Settings::load_from(&file).0;
    let mut second = first.clone();
    let mut stale = first.clone();
    first.bar_labels_outside = Some(true);
    first.save_appearance_to(&file).unwrap();
    second.bar_edge_highlight = Some(false);
    second.save_to(&file).unwrap();
    assert_eq!((second.bar_labels_outside, second.bar_edge_highlight), (Some(true), Some(false)));

    first.bar_labels_outside = None;
    first.save_appearance_to(&file).unwrap();
    let saved = read(&file).unwrap().unwrap();
    assert!(!saved.contains_key("bar_labels_outside"));
    assert_eq!(saved["bar_edge_highlight"], false);
    second.bar_labels_outside = Some(false);
    second.save_appearance_to(&file).unwrap();
    stale.reset_appearance();
    stale.save_appearance_to(&file).unwrap();
    let saved = read(&file).unwrap().unwrap();
    assert!(!saved.contains_key("bar_labels_outside") && !saved.contains_key("bar_edge_highlight"));
    assert_eq!(saved["skin"], Skin::Default.id());
    assert_eq!(saved["start_on_open"], true);
    assert_eq!(saved["theme"], "dark");
    assert_eq!(saved["_note"], "keep");

    second.chart = false;
    second.save_to(&file).unwrap();
    let reopened = Settings::load_from(&file).0;
    assert_eq!((reopened.bar_labels_outside, reopened.bar_edge_highlight), (None, None));
    assert_eq!(reopened.skin, Skin::Default);
    assert!(!reopened.chart);
}
