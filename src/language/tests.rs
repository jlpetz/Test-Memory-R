use std::collections::{BTreeMap, BTreeSet};

use fluent_syntax::ast::{CallArguments, Entry, Expression, InlineExpression, Pattern, PatternElement};

use super::*;

// Compare the variable names the translator sees, including inside plural branches. Translations can reorder or repeat them.
fn variables<'a>(pattern: &Pattern<&'a str>, names: &mut BTreeSet<&'a str>) {
    fn arguments<'a>(args: &CallArguments<&'a str>, names: &mut BTreeSet<&'a str>) {
        for arg in args.positional.iter().chain(args.named.iter().map(|arg| &arg.value)) {
            inline(arg, names);
        }
    }
    fn inline<'a>(arg: &InlineExpression<&'a str>, names: &mut BTreeSet<&'a str>) {
        match arg {
            InlineExpression::VariableReference { id } => {
                names.insert(id.name);
            }
            InlineExpression::Placeable { expression } => expression_vars(expression, names),
            InlineExpression::FunctionReference { arguments: args, .. } | InlineExpression::TermReference { arguments: Some(args), .. } => {
                arguments(args, names)
            }
            _ => {}
        }
    }
    fn expression_vars<'a>(expression: &Expression<&'a str>, names: &mut BTreeSet<&'a str>) {
        match expression {
            Expression::Inline(arg) => inline(arg, names),
            Expression::Select { selector, variants } => {
                inline(selector, names);
                for v in variants {
                    variables(&v.value, names);
                }
            }
        }
    }
    for element in &pattern.elements {
        if let PatternElement::Placeable { expression } = element {
            expression_vars(expression, names);
        }
    }
}

fn signature(language: Language) -> BTreeMap<&'static str, BTreeSet<&'static str>> {
    let resource = fluent_syntax::parser::parse(language.source()).unwrap();
    resource
        .body
        .iter()
        .filter_map(|entry| {
            let Entry::Message(message) = entry else { return None };
            let mut names = BTreeSet::new();
            variables(message.value.as_ref().unwrap(), &mut names);
            Some((message.id.name, names))
        })
        .collect()
}

#[test]
fn all_translations_have_the_english_keys_variables_and_complete_labels() {
    let reference = signature(Language::English);
    for &(lang, ..) in LANGUAGES {
        assert_eq!(signature(lang), reference, "{lang:?}");
        for &(key, name) in Phrase::ALL {
            assert!(lang.catalogue().labels.get(&key).is_some_and(|s| !s.trim().is_empty()), "{lang:?}: {name}");
        }
        assert!(lang.admin_question("FOLDER-TEST").contains("FOLDER-TEST"));
        assert!(lang.follow_windows(Language::Spanish).contains("Español"));
        let verdict = lang.verdict(Phrase::Interrupted, "123.4");
        assert!(verdict.contains("123.4") && verdict.contains(lang.text(Phrase::Interrupted)));
    }
}

#[test]
fn sensor_reliability_distinguishes_an_unstamped_provider_from_no_polling() {
    let totals = crate::hardware::FeedReliability { attempted: 5, failed: 2, failure_episodes: 1, ..Default::default() };
    for &(lang, ..) in LANGUAGES {
        let details = lang.feed_reliability(&totals);
        assert!(details.contains("3/5") && details.contains(lang.text(Phrase::FeedRefreshUnknown)), "{lang:?}: {details}");
        assert_eq!(lang.feed_reliability(&Default::default()), lang.text(Phrase::FeedNotPolled));
    }
}

#[test]
fn plurals_and_variable_order_belong_to_the_translation() {
    let ru = Language::Russian;
    assert!(ru.reported_bits(1).ends_with(" бит"));
    assert!(ru.reported_bits(2).ends_with(" бита"));
    assert!(ru.reported_bits(5).ends_with(" бит"));
    assert!(ru.reported_bits(21).contains("отмечен "));
    assert!(ru.reported_bits(11).contains("отмечено "));
    let ja = Language::Japanese.admin_question("FOLDER-TEST");
    assert!(ja.find("FOLDER-TEST").unwrap() < ja.find("管理者").unwrap());
}

#[test]
fn language_aliases_keep_their_ids_and_launch_overrides_do_not_become_run_arguments() {
    for (i, &(lang, code, name, native)) in LANGUAGES.iter().enumerate() {
        for alias in [code.to_uppercase(), name.into(), native.into(), lang.native_name().into(), (i + 1).to_string()] {
            assert_eq!(Language::parse(&alias), Some(lang), "{alias}");
        }
        assert_eq!(lang.index(), i);
    }
    let mut args = vec!["tmr".into(), "--language=6".into(), "--help".into(), "--language=system".into()];
    assert_eq!(LanguagePreference::take(&mut args), Ok(Some(LanguagePreference::System)));
    assert_eq!(args, ["tmr", "--help"]);
    assert!(LanguagePreference::take(&mut vec!["tmr".into(), "--language=0".into()]).is_err());
}
