//! The About page's build details and the plain text a user can paste into a bug report.

use tmr::language::{Language, Phrase as P};
use windows::ApplicationModel::DataTransfer::{Clipboard, DataPackage};
use windows::core::HSTRING;
use windows_reactor::*;

use super::{Style, card, card_title, settings_row};

const NAME: &str = "Test Memory R (TMR)";

fn details(language: Language, os: &str, runtimes: &str) -> String {
    let build = tmr::BUILD;
    let commit = build.commit.get(..12).unwrap_or(build.commit);
    let changes = if build.dirty { ", with changes" } else { "" };
    let description = language.text(P::Description);
    let licence = env!("CARGO_PKG_LICENSE").replace(" OR ", " or ");
    format!(
        "{description}\r\nVersion {} ({} build) · commit {commit}{changes}\r\n{}\r\nOS: {os}\r\n{runtimes}\r\nLicence: {licence}, at your choice",
        build.version, build.profile, build.rustc,
    )
}

/// Runs on the foreground window's UI thread. Flush gives Windows the text even if TMR exits before the user pastes it.
pub(super) fn copy(text: &str) -> windows::core::Result<()> {
    let data = DataPackage::new()?;
    data.SetText(&HSTRING::from(text))?;
    Clipboard::SetContent(&data)?;
    Clipboard::Flush()
}

pub(super) fn content(s: Style<'_>, language: Language, feedback: Option<P>, on_copy: impl IntoPayloadCallback<String>) -> View {
    let center = HorizontalAlignment::Center;
    let mut project = Vec::new();
    if let Some(png) = crate::ICON.get().and_then(|ico| super::largest_png(ico)) {
        let logo = Image::new().source_data(EncodedImage::new(png)).width(128.0).height(128.0);
        project.push(keyed(0u64, logo.horizontal_alignment(center)));
    }
    let title = s.text_at(20.).text(NAME).horizontal_alignment(center).font_weight(FontWeight::SEMI_BOLD);
    project.push(keyed(1u64, title));
    if let Ok(link) = HyperlinkButton::new().navigate_uri(env!("CARGO_PKG_REPOSITORY")) {
        let label = language.text(P::Project);
        project
            .push(keyed(2u64, s.native_surface(link.automation_name(label).content(s.label().text(label))).horizontal_alignment(center)));
    }
    let details = details(language, &tmr::frontend::WindowsVersion::detected_label(), &tmr::runtime_versions::summary());
    let mut report = vec![keyed(0u64, super::selectable_dialog_text(s, &details))];
    let on_copy = on_copy.into_payload_callback();
    let button = Button::new().on_click(move || {
        on_copy.call(format!("{NAME}\r\n{details}"));
    });
    if let Some(feedback) = feedback {
        report.push(keyed(1u64, s.text().text(language.text(feedback)).text_wrapping(TextWrapping::Wrap)));
    }
    let build = language.text(P::BuildInformation);
    let heading = card_title(build.into(), s).automation_heading_level(AutomationHeadingLevel::Level2);
    let header = settings_row(s, heading, s.button(button, language.text(P::CopyBuildInfo), ButtonStyle::Default));
    let section = card(0, s, header, StackPanel::new().spacing(s.appearance.item_spacing).keyed_children(report));
    StackPanel::new()
        .spacing(s.appearance.group_spacing)
        .children((
            StackPanel::new().spacing(s.appearance.item_spacing).keyed_children(project),
            Border::new().automation_id("tmr-about-build").automation_name(build).content(section),
        ))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_details_form_a_single_translated_multiline_report() {
        let language = Language::Japanese;
        let os = "Windows Server 2025 Datacenter 24H2, build 26100.33822";
        let runtimes = "VC++ Runtime (x64) 14.52.37029.0 · Windows App Runtime (x64) 2.7.0.0";
        let text = details(language, os, runtimes);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[0], language.text(P::Description));
        assert!(lines[1].contains(tmr::BUILD.version) && lines[1].contains(tmr::BUILD.profile));
        assert!(lines[1].contains(tmr::BUILD.commit.get(..12).unwrap_or(tmr::BUILD.commit)));
        assert_eq!(lines[1].contains("with changes"), tmr::BUILD.dirty);
        assert_eq!(lines[2], tmr::BUILD.rustc);
        assert_eq!(lines[3], format!("OS: {os}"));
        assert_eq!(lines[4], runtimes);
        assert!(lines[5].contains(&env!("CARGO_PKG_LICENSE").replace(" OR ", " or ")));
    }
}
