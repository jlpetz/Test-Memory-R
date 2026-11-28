//! The About dialog's build details and the plain text a user can paste into a bug report.

use tmr::language::{Language, Phrase as P};
use windows::ApplicationModel::DataTransfer::{Clipboard, DataPackage};
use windows::core::HSTRING;
use windows_reactor::*;

const NAME: &str = "Test Memory R (TMR)";

fn details(language: Language) -> String {
    let build = tmr::BUILD;
    let commit = build.commit.get(..12).unwrap_or(build.commit);
    let changes = if build.dirty { ", with changes" } else { "" };
    let description = language.text(P::Description);
    let licence = env!("CARGO_PKG_LICENSE").replace(" OR ", " or ");
    format!(
        "{description}\r\nVersion {} ({} build) · commit {commit}{changes}\r\n{}\r\nLicence: {licence}, at your choice",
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

pub(super) fn content(language: Language, feedback: Option<P>, on_copy: impl IntoPayloadCallback<String>) -> View {
    let center = HorizontalAlignment::Center;
    let mut parts: Vec<(u64, View)> = Vec::new();
    if let Some(png) = crate::ICON.get().and_then(|ico| super::largest_png(ico)) {
        let logo = Image::new().source_data(EncodedImage::new(png)).width(128.0).height(128.0);
        parts.push((0, logo.horizontal_alignment(center).into()));
    }
    let title = TextBlock::new().text(NAME).horizontal_alignment(center).font_size(20.0).font_weight(FontWeight::SEMI_BOLD);
    parts.push((1, title.into()));
    let details = details(language);
    parts.push((2, super::selectable_dialog_text(&details)));
    let on_copy = on_copy.into_payload_callback();
    let button = Button::new().horizontal_alignment(center).on_click(move || {
        let _ = on_copy.call(format!("{NAME}\r\n{details}"));
    });
    parts.push((3, button.content(language.text(P::CopyBuildInfo))));
    if let Some(feedback) = feedback {
        parts.push((
            4,
            TextBlock::new().text(language.text(feedback)).text_wrapping(TextWrapping::Wrap).horizontal_alignment(center).into(),
        ));
    }
    if let Ok(link) = HyperlinkButton::new().navigate_uri(env!("CARGO_PKG_REPOSITORY")) {
        let label = language.text(P::Project);
        parts.push((5, link.horizontal_alignment(center).automation_name(label).content(label)));
    }
    StackPanel::new().spacing(6.0).keyed_children(parts)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use windows_reactor::test::{EventId, EventPayload, PropertyId, PropertyValue, Pump, QueuedEvent, RecordingRuntime};

    use super::*;

    #[test]
    fn one_selection_spans_the_report_and_the_button_copies_it_without_a_selection() {
        let language = Language::Japanese;
        let copied = Rc::new(RefCell::new(String::new()));
        let sink = Rc::clone(&copied);
        let mut pump = Pump::new(RecordingRuntime::default());
        pump.mount_view(content(language, None, move |text| *sink.borrow_mut() = text)).unwrap();
        let runtime = pump.runtime();
        let children = runtime.node(pump.root().unwrap()).unwrap().children();
        let mut selectable = children
            .iter()
            .map(|&id| runtime.node(id).unwrap())
            .filter(|node| node.property(PropertyId::TextBlockIsTextSelectionEnabled) == Some(&PropertyValue::Bool(true)));
        let Some(PropertyValue::Str(text)) = selectable.next().unwrap().property(PropertyId::TextBlockText) else {
            panic!("the build details must be selectable text")
        };
        assert!(selectable.next().is_none(), "splitting the block breaks cross-line selection");
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines[0], language.text(P::Description));
        assert!(lines[1].contains(tmr::BUILD.version) && lines[1].contains(tmr::BUILD.profile));
        assert!(lines[1].contains(tmr::BUILD.commit.get(..12).unwrap_or(tmr::BUILD.commit)));
        assert_eq!(lines[1].contains("with changes"), tmr::BUILD.dirty);
        assert_eq!(lines[2], tmr::BUILD.rustc);
        assert!(lines[3].contains(&env!("CARGO_PKG_LICENSE").replace(" OR ", " or ")));
        let expected = format!("{NAME}\r\n{text}");
        let (button, revision) = children.iter().find_map(|&id| pump.event_revision(id, EventId::ButtonClick).map(|r| (id, r))).unwrap();
        pump.queue_event(QueuedEvent::new(button, EventId::ButtonClick, revision, EventPayload::Unit));
        pump.dispatch_events().unwrap();
        assert_eq!(*copied.borrow(), expected);
    }

    #[test]
    fn clipboard_feedback_can_change_while_about_is_open() {
        let dialog = |open, feedback| {
            let body = content(Language::English, feedback, |_: String| {});
            Grid::new().children((ContentDialog::new().title("About").is_open(open).content(body),))
        };
        let mut pump = Pump::new(RecordingRuntime::default());
        pump.mount_view(dialog(false, None)).unwrap();
        for feedback in [None, Some(P::BuildInfoCopyFailed), Some(P::BuildInfoCopied)] {
            pump.update_view(dialog(true, feedback)).unwrap();
        }
        pump.update_view(dialog(false, None)).unwrap();
    }
}
