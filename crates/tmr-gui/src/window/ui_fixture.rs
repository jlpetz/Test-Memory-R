//! A real WinUI window for the desktop UI Automation test. All data and callbacks are local to this test process.

use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use tmr::frontend::Integrations;
use tmr::language::{Language, LanguagePreference, Phrase as P};
use windows_reactor::*;

use super::{about, heatmap, integrations, notifications, resources};
use crate::model::Lines;
use crate::palette::Palette;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    General,
    Feeds,
    Alerts,
    About,
    Grant,
    Bits,
    Sanitize,
    Selection,
    Summary,
    Log,
}

enum Msg {
    Open(Page),
    Close,
    Next,
    LogSelection,
    ToggleReportText,
    CopyOutput,
    Rec(bool),
    Feed(bool),
    Notify(bool),
    Demo,
    Edit(integrations::Edit),
    Priority(super::PriorityEdit),
    TemperatureSource(super::temperature_strip::TemperatureSource),
    ToggleTemperatureScroll,
    ToggleTemperatureWidth,
    Copy(String),
    Grant(Option<usize>),
    Quit,
}

struct Fixture {
    page: Option<Page>,
    step: usize,
    settings: crate::settings::Settings,
    feeds: Integrations,
    rec: bool,
    notify: bool,
    demo: Option<bool>,
    chosen: Option<usize>,
    copied: Option<String>,
    scroll: super::log_view::LogScroll,
    report_text: Option<super::ReportSnapshot>,
    lines: Lines,
    temperature_source: super::temperature_strip::TemperatureSource,
    temperature_scroll: bool,
    temperature_wide: bool,
}

impl Fixture {
    fn temperature_banner(&self, ctx: &ViewContext<Self>) -> View {
        let zen = ["CPU Tctl/Tdie 45.0 °C", "ZT DIMM A1 40.0 °C", "ZT DIMM A2 42.0 °C", "ZT DIMM B2 43.0 °C"].map(String::from);
        // Update only the trailing reading so a change in the leading pixels proves the text itself scrolled.
        let libre = ["CPU Tctl/Tdie 46.0 °C".into(), format!("LHM DIMM #2 41.{} °C", self.step % 10)];
        let style = super::Style::new(self.settings.active_appearance(), false);
        let banner = super::temperature_view::view(
            0,
            (&zen, &libre),
            style,
            self.temperature_source,
            self.temperature_scroll,
            ctx.callback(Msg::TemperatureSource),
            ctx.callback(|()| Msg::ToggleTemperatureScroll),
        );
        let controls = StackPanel::new().grid_row(1).orientation(Orientation::Horizontal).children((
            Button::new().content("Update readings").automation_id("test-temperature-update").on_click(ctx.callback(|()| Msg::Next)),
            Button::new()
                .content("Change viewport")
                .automation_id("test-temperature-width")
                .on_click(ctx.callback(|()| Msg::ToggleTemperatureWidth)),
            Button::new().content("Close").automation_id("test-quit").on_click(ctx.callback(|()| Msg::Quit)),
        ));
        // At TMR's minimum window width the system panel normally shares the header. Also exercise the space available when it does not.
        Grid::new()
            .vertical_alignment(VerticalAlignment::Top)
            .rows([GridLength::Auto; 2])
            .children((
                Grid::new()
                    .width(if self.temperature_wide { 700. } else { 395. })
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .children((banner,)),
                controls,
            ))
            .into()
    }

    fn append(&mut self, count: usize) {
        for _ in 0..count {
            let mut line = format!("Fixture row {:04}", self.lines.total());
            if self.lines.total() == 0 {
                // Both native tracks overflow until rollover evicts this wide row.
                line.push_str(&" wide column".repeat(40));
            }
            self.lines.push(line);
        }
    }

    fn report(&self) -> crate::report::Report {
        if self.step == 0 {
            crate::report::Report::of_summary(&tmr::test_support::perf_summary_report(), Vec::new(), Some(tmr::frontend::RunStatus::Passed))
        } else {
            crate::report::Report::of_step(&tmr::test_support::loaded_step_report())
        }
    }

    fn dialog_body(&self, ctx: &ViewContext<Self>) -> View {
        let s = super::Style::new(self.settings.active_appearance(), false);
        let lang = Language::English;
        match self.page {
            Some(Page::General) => {
                let lang = self.settings.language.resolve(Some(lang));
                let general = super::settings_content(
                    s,
                    (&self.settings, lang),
                    |_: bool| {},
                    |_: bool| {},
                    (true, |_: bool| {}, |_: bool| {}, (false, || {})),
                    |_: Option<usize>| {},
                    (true, ctx.callback(Msg::Priority)),
                );
                let history = super::history_controls(s, lang, &self.settings, true, |_: bool| {}, |_: bool| {});
                super::preference_panel(
                    s,
                    (lang, self.settings.language, Language::English),
                    (ToggleSwitch::new(), None),
                    (self.settings.auto_update, false),
                    (general, history, Button::new().content(lang.text(P::RestoreDefaults)).into()),
                    |_: Option<usize>| {},
                    (|_: bool| {}, || {}),
                )
            }
            Some(Page::Feeds) => notifications::settings_pages(
                s,
                lang,
                P::Integrations,
                |_: Option<std::rc::Rc<str>>| {},
                integrations::fixture_controls(
                    s,
                    &self.feeds,
                    self.settings.priorities.worker,
                    super::history_controls(s, lang, &self.settings, true, |_: bool| {}, |_: bool| {}),
                    ctx.callback(Msg::Edit),
                ),
            ),
            Some(Page::Alerts) => {
                let master = notifications::fixture_control(s, self.notify, self.demo, false, ctx.callback(Msg::Notify));
                notifications::settings_pages(
                    s,
                    lang,
                    P::RunNotifications,
                    |_: Option<std::rc::Rc<str>>| {},
                    notifications::notification_page(s, master, notifications::fixture_actions(s, self.step)),
                )
            }
            Some(Page::About) => about::content(s, lang, self.copied.as_ref().map(|_| P::ClipboardCopied), ctx.callback(Msg::Copy)),
            Some(Page::Grant) => {
                let mut words = crate::model::grant_dialog_for_tests();
                words.chosen = self.chosen;
                super::dialog_content(s, TextBlock::new().text(&words.text), &words, ctx.callback(Msg::Grant))
            }
            Some(Page::Bits) => {
                let bits = if self.step == 0 {
                    Default::default()
                } else {
                    serde_json::from_value(serde_json::json!([{"bit":31,"checks":4,"words_0to1":4,"words_1to0":0}])).unwrap()
                };
                heatmap::bit_details(s, &bits, lang)
            }
            Some(Page::Sanitize) => super::selectable_dialog_text(
                s,
                ["Sanitized pair\r\nresults.json\r\ntest.log", "Sanitized single\r\ntest.log", "Nothing was written"][self.step.min(2)],
            ),
            Some(Page::Selection) => {
                let sample = ["idle  102.8 ns", "full  451.7 ns"];
                StackPanel::new()
                    .spacing(6.)
                    .children((
                        TextBlock::new().text("TextBlock (TMR selectable report)"),
                        s.mono(super::selectable_report(sample.join("\r\n")), s.appearance.mono_size),
                        TextBlock::new().text("Multiline read-only TextBox"),
                        TextBox::new()
                            .automation_id("test-textbox-probe")
                            .is_read_only(true)
                            .accepts_return(true)
                            .text(sample.join("\r\n")),
                        TextBlock::new().text("RichTextBlock"),
                        RichTextBlock::new().automation_id("test-richblock-probe").is_text_selection_enabled(true).paragraphs(
                            RichText::new(sample.map(|s| RichTextParagraph::new([RichTextInline::Run(RichTextRun::plain(s))]))),
                        ),
                    ))
                    .into()
            }
            Some(Page::Summary) => {
                let mode = super::ReportMode {
                    style: s,
                    text: self.report_text.as_ref().map(|snapshot| &snapshot.block),
                    language: lang,
                    copy: ctx.callback(|()| Msg::CopyOutput),
                    toggle: ctx.callback(|()| Msg::ToggleReportText),
                    feedback: self.copied.as_ref().map(|_| P::ClipboardCopied),
                    chart: None,
                };
                super::report_panel(&self.report(), s, mode, ctx.callback(|()| Msg::Close))
            }
            Some(Page::Log) | None => Grid::new().into(),
        }
    }
}

impl Component for Fixture {
    type Input = bool;
    type Message = Msg;

    fn create(_: &bool, _: &ComponentContext<Self>) -> Self {
        let mut fixture = Self {
            page: None,
            step: 0,
            settings: Default::default(),
            feeds: Integrations { auto_detect: false, zen_sensors: false, sample_seconds: 5, ..Default::default() },
            rec: true,
            notify: true,
            demo: None,
            chosen: Some(0),
            copied: None,
            scroll: Default::default(),
            report_text: None,
            lines: Lines::new(super::LOG_SHOWN),
            temperature_source: Default::default(),
            temperature_scroll: true,
            temperature_wide: false,
        };
        fixture.append(super::LOG_SHOWN - 40);
        fixture
    }

    fn update(&mut self, msg: Msg, ctx: &ComponentContext<Self>) {
        match msg {
            Msg::Open(page) => {
                self.page = Some(page);
                self.step = 0;
                self.copied = None;
                self.report_text = None;
                self.scroll.resume();
            }
            Msg::Close => self.page = None,
            Msg::LogSelection => {
                self.scroll.toggle_selection(&self.lines);
                self.copied = None;
            }
            Msg::ToggleReportText => {
                self.report_text = self.report_text.is_none().then(|| super::ReportSnapshot::new(self.report().text()));
                self.copied = None;
            }
            Msg::CopyOutput => {
                self.copied = match self.page {
                    Some(Page::Log) => Some(self.scroll.copy_text(&self.lines).into_owned()),
                    Some(Page::Summary) => Some(
                        self.report_text
                            .as_ref()
                            .map_or_else(|| super::ReportSnapshot::text(&self.report().text()), |snapshot| snapshot.text.clone()),
                    ),
                    _ => None,
                };
            }
            Msg::Next if self.page == Some(Page::Log) => self.append(20),
            Msg::Next => {
                self.step += 1;
                if self.page == Some(Page::General) {
                    self.settings.start_on_open = true;
                    self.settings.keep_serials = true;
                    self.settings.live_history = false;
                    self.settings.language = LanguagePreference::Fixed(Language::Spanish);
                }
            }
            Msg::Rec(on) => self.rec = on,
            Msg::Feed(on) => self.feeds.libre_sensors = on,
            Msg::Notify(on) => {
                if self.demo.is_some() {
                    self.demo = Some(on);
                } else {
                    self.notify = on;
                }
            }
            Msg::Demo => self.demo = self.demo.is_none().then_some(false),
            Msg::Edit(edit) => match edit {
                integrations::Edit::Detect(on) => self.feeds.auto_detect = on,
                integrations::Edit::Wait(on) => self.feeds.wait_for_feeds = on,
                integrations::Edit::WaitSeconds(seconds) => self.feeds.wait_seconds = seconds,
                integrations::Edit::Fail(on) => self.feeds.fail_on_timeout = on,
                integrations::Edit::Timings(on) => self.feeds.zen_timings = on,
                integrations::Edit::Zen(on) => self.feeds.zen_sensors = on,
                integrations::Edit::Libre(on) => self.feeds.libre_sensors = on,
                integrations::Edit::Scope(scope) => self.feeds.sensor_scope = scope,
                integrations::Edit::ZenTransport(transport) => self.feeds.zen_transport = transport,
                integrations::Edit::LhmTransport(transport) => self.feeds.lhm_transport = transport,
                integrations::Edit::Companion(source, edit) => edit.apply(source, &mut self.feeds),
                integrations::Edit::Interval(Some(i)) => self.feeds.sample_seconds = Integrations::INTERVALS[i],
                _ => {}
            },
            Msg::Grant(i) => self.chosen = i,
            Msg::Copy(text) => self.copied = Some(text),
            Msg::Priority(edit) => edit.apply(&mut self.settings.priorities),
            Msg::TemperatureSource(source) => self.temperature_source = source,
            Msg::ToggleTemperatureScroll => self.temperature_scroll = !self.temperature_scroll,
            Msg::ToggleTemperatureWidth => self.temperature_wide = !self.temperature_wide,
            Msg::Quit => {
                assert!(ctx.close_window(), "the fixture window is still open");
            }
        }
    }

    fn view(&self, temperature_only: &bool, ctx: &mut ViewContext<Self>) -> View {
        if *temperature_only {
            ctx.window_visuals(WindowVisuals::new().client_size(720., 380.));
            return self.temperature_banner(ctx);
        }
        let s = super::Style::new(self.settings.active_appearance(), false);
        ctx.window_visuals(WindowVisuals::new().client_size(820., 580.));
        let pages = [
            ("General", Page::General),
            ("Feeds", Page::Feeds),
            ("Alerts", Page::Alerts),
            ("About", Page::About),
            ("Grant", Page::Grant),
            ("Bits", Page::Bits),
            ("Sanitize", Page::Sanitize),
            ("Summary", Page::Summary),
            ("Log", Page::Log),
            ("Selection", Page::Selection),
        ];
        let nav = StackPanel::new().orientation(Orientation::Horizontal).keyed_children(pages.map(|(name, page)| {
            keyed(name, Button::new().content(name).automation_id(format!("test-{name}")).on_click(ctx.callback(move |()| Msg::Open(page))))
        }));
        let demo = self.demo.is_some();
        let rec = resources::dot(
            s,
            "Rec",
            if self.rec { resources::Dot::Solid } else { resources::Dot::Hollow },
            Palette::LIGHT.accent,
            format!("Recorder {}", self.rec),
            (!demo).then(|| (self.rec, ctx.callback(Msg::Rec))),
        );
        let feed = resources::dot(
            s,
            "LHM",
            resources::Dot::Fault,
            Palette::LIGHT.error,
            format!("Libre {}", self.feeds.libre_sensors),
            (!demo).then(|| (self.feeds.libre_sensors, ctx.callback(Msg::Feed))),
        );
        let controls = StackPanel::new().grid_row(1).orientation(Orientation::Horizontal).children((
            notifications::fixture_control(s, self.notify, self.demo, true, ctx.callback(Msg::Notify)),
            rec,
            feed,
            Button::new().content("Demo").automation_id("test-demo").on_click(ctx.callback(|()| Msg::Demo)),
            Button::new().content("Append").automation_id("test-append").on_click(ctx.callback(|()| Msg::Next)),
            Button::new().content("Quit").automation_id("test-quit").on_click(ctx.callback(|()| Msg::Quit)),
            TextBlock::new().automation_id("test-total").text(self.lines.total().to_string()),
        ));
        let log = self.page == Some(Page::Log);
        let panel: View = if log {
            let header = super::log_view::heading(
                s,
                TextBlock::new().text("Log"),
                Language::English,
                self.scroll.selection_total().is_some(),
                !self.lines.is_empty(),
                (ctx.callback(|()| Msg::CopyOutput), ctx.callback(|()| Msg::LogSelection)),
                self.copied.as_ref().map(|_| P::ClipboardCopied),
            );
            Grid::new()
                .rows([GridLength::Auto, GridLength::Auto, GridLength::STAR])
                .children((
                    header,
                    TextBlock::new().grid_row(1).automation_id("test-log-receipt").text(self.copied.as_deref().unwrap_or("")).max_lines(1),
                    Border::new().grid_row(2).content(self.scroll.view(ctx, &self.lines, s)),
                ))
                .into()
        } else {
            Grid::new().into()
        };
        let receipt = match self.page {
            Some(Page::About | Page::Summary) => self.copied.clone().unwrap_or_default(),
            Some(Page::Grant) => format!("Chosen {:?}", self.chosen),
            _ => self.step.to_string(),
        };
        let tools = StackPanel::new().orientation(Orientation::Horizontal).children((
            Button::new().content("Next sample").automation_id("test-next").on_click(ctx.callback(|()| Msg::Next)),
            TextBlock::new().automation_id("test-receipt").text(receipt).max_width(230.).max_height(24.),
        ));
        let body = Grid::new()
            .rows([GridLength::Auto, GridLength::STAR])
            .children((tools, Border::new().grid_row(1).content(self.dialog_body(ctx))));
        let dialog = ContentDialog::new()
            .is_open(self.page.is_some() && !log)
            .title("Fixture")
            .close_button_text("Close fixture")
            .on_closed(ctx.callback(|_: ContentDialogResult| Msg::Close))
            .content(body);
        Grid::new()
            .rows([GridLength::Auto, GridLength::Auto, GridLength::STAR])
            .children((nav, controls, Border::new().grid_row(2).content(panel), Grid::new().width(0.).height(0.).content_dialog(dialog)))
            .into()
    }
}

/// Both processes are reaped on assertion failure, including a hung synchronous UI Automation call.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "requires an interactive x64 Windows desktop and Windows App Runtime 2.6.4 or later"]
fn desktop_controls() {
    if std::env::var_os(CHILD).is_some() {
        App::run_component::<Fixture>(false).unwrap();
        return;
    }
    drive_window("window::ui_fixture::desktop_controls", &[]);
}

#[test]
#[ignore = "requires the dedicated Windows test desktop"]
fn desktop_temperature_banner() {
    if std::env::var_os(CHILD).is_some() {
        App::run_component::<Fixture>(true).unwrap();
        return;
    }
    drive_window("window::ui_fixture::desktop_temperature_banner", &["-TemperatureBanner"]);
}

struct OutputRanges {
    step: usize,
    settings: crate::settings::Settings,
}

impl Component for OutputRanges {
    type Input = ();
    type Message = ();

    fn create(_: &(), _: &ComponentContext<Self>) -> Self {
        Self { step: 0, settings: Default::default() }
    }

    fn update(&mut self, _: (), _: &ComponentContext<Self>) {
        self.step += 1;
    }

    fn view(&self, _: &(), ctx: &mut ViewContext<Self>) -> View {
        ctx.window_visuals(WindowVisuals::new().client_size(520., 360.));
        let style = super::Style::new(self.settings.active_appearance(), false);
        let mode = super::ReportMode {
            style,
            text: None,
            language: Language::English,
            copy: Callback::new(|()| {}),
            toggle: Callback::new(|()| {}),
            feedback: None,
            chart: None,
        };
        let mut blocks = vec![super::Block::Text("First report row".into())];
        if !matches!(self.step, 1 | 4) {
            let columns = if self.step == 2 { 1 } else { 60 };
            blocks.push(super::Block::Text("Column   ".repeat(columns)));
            blocks.extend((2..60).map(|n| super::Block::Text(format!("Report row {n}"))));
        }
        Grid::new()
            .rows([GridLength::Auto, GridLength::STAR])
            .children((
                Button::new().automation_id("test-output-change").content("Change report").on_click(ctx.callback(|()| ())),
                super::section_card(1, "Fixture report", &blocks, style, mode),
            ))
            .into()
    }
}

#[test]
#[ignore = "requires the dedicated Windows test desktop"]
fn desktop_output_scroll_ranges() {
    if std::env::var_os(CHILD).is_some() {
        App::run_component::<OutputRanges>(()).unwrap();
        return;
    }
    drive_window("window::ui_fixture::desktop_output_scroll_ranges", &["-OutputScrollRanges"]);
}

#[test]
#[ignore = "requires an interactive x64 Windows desktop and Windows App Runtime 2.6.4 or later"]
fn desktop_main_window() {
    drive_main_window("window::ui_fixture::desktop_main_window", &["-ProductionRoot"]);
}

#[test]
#[ignore = "requires a Windows desktop and Windows App Runtime 2.6.4 or later"]
fn desktop_plan_builder() {
    drive_main_window("window::ui_fixture::desktop_plan_builder", &["-ProductionRoot", "-PlanBuilder"]);
}

#[test]
#[ignore = "requires a Windows desktop and Windows App Runtime 2.6.4 or later"]
fn desktop_throughput_bar() {
    drive_main_window("window::ui_fixture::desktop_throughput_bar", &["-ProductionRoot", "-ThroughputBar"]);
}

#[test]
#[ignore = "requires an interactive x64 Windows desktop and Windows App Runtime 2.6.4 or later"]
fn desktop_settings_layout() {
    drive_main_window("window::ui_fixture::desktop_settings_layout", &["-ProductionRoot", "-SettingsLayout"]);
}

#[test]
#[ignore = "requires an interactive x64 Windows desktop and Windows App Runtime 2.6.4 or later"]
fn desktop_run_priorities() {
    drive_main_window("window::ui_fixture::desktop_run_priorities", &["-ProductionRoot", "-RunPriorities"]);
}

#[test]
#[ignore = "requires an interactive x64 Windows desktop and Windows App Runtime 2.6.4 or later"]
fn desktop_theme_picker() {
    drive_main_window("window::ui_fixture::desktop_theme_picker", &["-ProductionRoot", "-ThemePicker"]);
}

#[test]
#[ignore = "requires an interactive x64 Windows desktop and Windows App Runtime 2.6.4 or later"]
fn desktop_compare_charts() {
    drive_compare_window("window::ui_fixture::desktop_compare_charts", "-CompareCharts");
}

#[test]
#[ignore = "release documentation capture on the dedicated or hosted test desktop"]
fn desktop_readme_gallery() {
    let test = "window::ui_fixture::desktop_readme_gallery";
    if std::env::var_os(CHILD).is_some() {
        drive_main_window(test, &[]);
        return;
    }
    let source = tmr::test_support::results_file_performance();
    drive_window(test, &["-ProductionRoot", "-ReadmeGallery", "-Baseline", &source.path]);
}

#[test]
#[ignore = "requires an interactive x64 Windows desktop and Windows App Runtime 2.6.4 or later"]
fn desktop_compare_bar_layouts() {
    drive_compare_window("window::ui_fixture::desktop_compare_bar_layouts", "-CompareBars");
}

#[test]
#[ignore = "requires an interactive x64 Windows desktop and Windows App Runtime 2.6.4 or later"]
fn desktop_compare_eight_files() {
    let test = "window::ui_fixture::desktop_compare_eight_files";
    if std::env::var_os(CHILD).is_some() {
        drive_main_window(test, &["-CompareFolder"]);
        return;
    }
    let source = tmr::test_support::results_file_performance();
    let dir = std::path::Path::new(&source.path).parent().unwrap();
    let mut run: serde_json::Value = serde_json::from_slice(&std::fs::read(&source.path).unwrap()).unwrap();
    for i in 1..=9 {
        run["identity"]["machine"]["cpu_brand"] = format!("Fixture CPU {i}").into();
        run["metadata"]["start_time_local"] = format!("2026-11-0{i} 14:03:07 +00:00").into();
        run["metadata"]["start_time_utc"] = format!("2026-11-0{i} 14:03:07 UTC").into();
        run["zen_timings"] = serde_json::json!({"config":{"timings":{"per_dct":[{"dct":0,"timings":{"CL":30+i}}]}}});
        let tiers = run["overall_stats"]["perf"]["grid"]["tiers"].as_array_mut().unwrap();
        let dram = tiers.iter_mut().find(|row| row["tier"] == "Memory").unwrap();
        dram["read_mib_s"] = (1024 * i).into();
        let file = std::fs::File::create(dir.join(format!("run-{i}.json"))).unwrap();
        serde_json::to_writer(&file, &run).unwrap();
        // Deliberately unrelated to filename / selection order, to catch accidental chronological sorting.
        file.set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_798_800_000 + i * 7 % 11 * 86_400)).unwrap();
    }
    drive_window(test, &["-ProductionRoot", "-CompareFolder", dir.to_str().unwrap()]);
}

#[test]
#[ignore = "requires the dedicated Windows test desktop"]
fn desktop_flight_recorder() {
    let test = "window::ui_fixture::desktop_flight_recorder";
    if std::env::var_os(CHILD).is_some() {
        drive_main_window(test, &[]);
        return;
    }
    // Keep the JSONL and synthetic result in the fixture's temporary directory.
    let file = tmr::test_support::results_file_performance();
    let path = std::path::Path::new(&file.path);
    let mut result: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let id = "desktop-flight-recorder";
    result["metadata"]["run_id"] = id.into();
    std::fs::write(path, result.to_string()).unwrap();
    let utc = 1_800_000_000_000i64;
    let mut rows = Vec::from([serde_json::json!({"format":"tmr.live","version":3,"run_id":id,"sample_period_ms":2000,
        "sources":["ZenTimings","LibreHardwareMonitor"],"sensors":[
            {"source":"ZenTimings","id":"cpu/tdie","unit":"°C","label":"CPU Tctl/Tdie"},
            {"source":"ZenTimings","id":"power_table/cldo_vddg_iod_v","unit":"V","label":"CLDO_VDDG_IOD"},
            {"source":"LibreHardwareMonitor","id":"cpu/tdie","unit":"°C","label":"CPU Tctl/Tdie"},
            {"source":"LibreHardwareMonitor","id":"/amdcpu/0/voltage/0","unit":"V","label":"CPU Vcore"},
            {"source":"ZenTimings","id":"power_table/cldo_vddg_ccd_v","unit":"V","label":"CLDO_VDDG_CCD"}]})]);
    for seq in 1..=31 {
        let ms = (seq - 1) * 2000;
        let (step, name, start) = if ms < 36_000 { (1, "Read", 0) } else { (2, "Second step with a long recorded name", 36_000) };
        rows.push(serde_json::json!({"kind":"sample","run_id":id,"run_ms":ms,"at_unix_ms":utc+ms,"seq":seq,"cycle":1,"step":step,
            "name":name,"step_ms":ms-start,"feeds":[[ms,utc+ms,utc+ms],[ms,utc+ms,utc+ms]],"values":[40+seq/3,1.05,48,1.2,1.02],
            "test_errors":u32::from(seq>=16),"ended":seq==31}));
    }
    let mut text = rows.into_iter().map(|row| row.to_string()).collect::<Vec<_>>().join("\n");
    text.push('\n');
    std::fs::write(path.with_extension("live.jsonl"), &text).unwrap();
    let standalone = path.with_file_name("standalone.live.jsonl");
    let sensors: Vec<_> = (1..=32)
        .rev()
        .map(|n| {
            serde_json::json!({
                "source":"ZenTimings", "id":format!("fan/{n}"), "unit":"RPM", "label":format!("Fan #{n}")
            })
        })
        .collect();
    let independent = "independent-capture";
    let header = serde_json::json!({"format":"tmr.live","version":3,"run_id":independent,"sample_period_ms":2000,
        "sources":["ZenTimings"],"sensors":sensors});
    let sample = serde_json::json!({"kind":"sample","run_id":independent,"run_ms":0,"at_unix_ms":utc,"seq":1,
        "feeds":[[0,utc,utc]],"values":vec![1200; 32],"ended":true});
    std::fs::write(&standalone, format!("{header}\n{sample}\n")).unwrap();
    drive_window(test, &["-ProductionRoot", "-FlightRecorder", "-Baseline", &file.path, "-Compared", standalone.to_str().unwrap()]);
}

fn drive_compare_window(test: &str, mode: &str) {
    if std::env::var_os(CHILD).is_some() {
        drive_main_window(test, &[]);
        return;
    }
    let inputs = ["TMR_TEST_CHART_BASELINE", "TMR_TEST_CHART_COMPARED"].map(std::env::var_os);
    let files;
    let paths = match inputs {
        [Some(a), Some(b)] => [a.into_string().unwrap(), b.into_string().unwrap()],
        [None, None] => {
            files = [tmr::test_support::results_file_performance(), tmr::test_support::results_file_performance()];
            files.each_ref().map(|file| file.path.clone())
        }
        _ => panic!("Supply both saved Performance results, or neither to use the synthetic pair"),
    };
    let mut args = vec!["-ProductionRoot", mode, "-Baseline", &paths[0], "-Compared", &paths[1]];
    let checkpoint;
    if mode == "-CompareCharts" {
        checkpoint = tmr::test_support::results_file_from_setup();
        args.extend(["-Checkpoint", &checkpoint.path]);
    }
    drive_window(test, &args);
}

#[test]
#[ignore = "requires an interactive x64 Windows desktop and Windows App Runtime 2.6.4 or later"]
fn desktop_window_placement() {
    drive_main_window("window::ui_fixture::desktop_window_placement", &["-ProductionRoot", "-Placement"]);
}

pub(super) const RESULTS_FIXTURE: &str = "tmr-results-fixture";

pub(crate) enum ResultsAction {
    Append,
    Finish,
    Reset,
}

pub(super) fn apply_results(window: &mut super::Window, action: ResultsAction) {
    use tmr::frontend::{Run, RunOutcome, RunStatus};
    let model = &mut window.model;
    match action {
        ResultsAction::Append => {
            let count = if model.rows.is_empty() { 180 } else { 12 };
            model.status = crate::model::Status::Running;
            for _ in 0..count {
                let n = model.rows.len() + 1;
                let mut report = tmr::test_support::loaded_step_report();
                report.summary.step = n;
                report.summary.test_index = n - 1;
                report.summary.label = format!("Fixture step {n:03}");
                model.apply(Run::StepFinished(Box::new(report)).into());
            }
        }
        ResultsAction::Finish => {
            model.apply(Run::SuiteEnded { outcome: RunOutcome::Completed, status: RunStatus::Passed, errors: Default::default() }.into());
            model.apply(Run::FinalSummary(Box::new(tmr::test_support::perf_summary_report())).into());
        }
        ResultsAction::Reset => {
            window.clear_output_view();
            window.config_open = false;
            window.model = crate::model::Model::new(&[]);
        }
    }
}

pub(super) fn results_commands(content: Grid, ctx: &ViewContext<super::Window>) -> Grid {
    let commands = StackPanel::new().orientation(Orientation::Horizontal).children((
        Button::new()
            .content("Append steps")
            .automation_id("fixture-results-append")
            .on_click(ctx.callback(|()| super::Message::FixtureResults(ResultsAction::Append))),
        Button::new()
            .content("Finish run")
            .automation_id("fixture-results-finish")
            .on_click(ctx.callback(|()| super::Message::FixtureResults(ResultsAction::Finish))),
        Button::new()
            .content("Reset fixture")
            .automation_id("fixture-results-reset")
            .on_click(ctx.callback(|()| super::Message::FixtureResults(ResultsAction::Reset))),
    ));
    Grid::new().rows([GridLength::Auto, GridLength::STAR]).children((commands, content.grid_row(1)))
}

#[test]
#[ignore = "requires a Windows desktop and Windows App Runtime 2.6.4 or later"]
fn desktop_results_follow() {
    drive_main_window("window::ui_fixture::desktop_results_follow", &["-ResultsFollow"]);
}

#[test]
#[ignore = "requires a Windows desktop and Windows App Runtime 2.6.4 or later"]
fn desktop_result_disclosure() {
    drive_main_window("window::ui_fixture::desktop_result_disclosure", &["-ProductionRoot", "-ResultDisclosure"]);
}

fn drive_main_window(test: &str, driver_args: &[&str]) {
    if std::env::var_os(CHILD).is_none() {
        drive_window(test, driver_args);
        return;
    }
    // Select disposable storage before Window::create loads any preferences, including the elevated per-account settings.
    tmr::test_support::test_home();
    let mut settings = crate::settings::Settings::default();
    settings.save_integrations(Integrations { auto_detect: false, ..Default::default() }).unwrap();
    let check_placement = driver_args.contains(&"-Placement");
    if check_placement {
        settings.position = Some((40, 40));
        settings.size = Some((800., 720.));
        settings.maximized = true;
        settings.save().unwrap();
    }
    let name = if driver_args.iter().any(|arg| matches!(*arg, "-ResultsFollow" | "-ResultDisclosure" | "-CompareFolder")) {
        RESULTS_FIXTURE
    } else {
        "tmr-ui-test"
    };
    let args = vec![name.into(), "--no-update-check".into()];
    App::run_component::<super::Window>((args, Some(LanguagePreference::Fixed(Language::English)), Default::default())).unwrap();
    if driver_args.contains(&"-RunPriorities") {
        let (saved, problems) = crate::settings::Settings::load();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(saved.priorities.worker, tmr::frontend::ThreadPriority::High);
        assert_eq!(saved.priorities.window, Some(tmr::frontend::ThreadPriority::Normal));
    }
    if check_placement {
        let (saved, problems) = crate::settings::Settings::load();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(saved.position, Some((64, 72)));
        assert_eq!(saved.size, Some((800., 720.)));
        assert!(saved.maximized);
    }
}

const CHILD: &str = "TMR_TEST_REACTOR_WINDOW";

// The dashboard demo models a 32 GiB Ryzen, independent of the machine generating the screenshot.
pub(super) fn gallery_load() -> Option<tmr::system_load::SystemLoad> {
    (std::env::var_os(CHILD).is_some() && std::env::args().any(|arg| arg == "window::ui_fixture::desktop_readme_gallery"))
        .then_some(tmr::system_load::SystemLoad { cpu_percent: Some(18), memory: Some((24 << 30, 32 << 30)) })
}

fn drive_window(test: &str, driver_args: &[&str]) {
    let driver_path = if let Some(path) = std::env::var_os("TMR_GUI_TEST_DRIVER") {
        std::path::PathBuf::from(path)
    } else {
        assert_eq!(
            std::env::var("TMR_GUI_TEST_DESKTOP").as_deref(),
            Ok("hosted-ci"),
            "Run the staged run_gui_test_session.ps1 on the designated test desktop. See doc/dev_setup.md."
        );
        std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/test_reactor_ui.ps1"))
    };
    let mut fixture = Process(
        Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", test, "--nocapture"])
            .env(CHILD, "1")
            .creation_flags(0x0800_0000)
            .spawn()
            .unwrap(),
    );
    let mut driver = Process(
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-MTA", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(driver_path)
            .arg("-FixturePid")
            .arg(fixture.0.id().to_string())
            .args(driver_args)
            .creation_flags(0x0800_0000)
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(150);
    loop {
        if let Some(status) = driver.0.try_wait().unwrap() {
            assert!(status.success(), "Windows UI Automation failed: {status}");
            break;
        }
        if let Some(status) = fixture.0.try_wait().unwrap() {
            assert!(status.success(), "WinUI test process failed: {status}");
        }
        assert!(Instant::now() < deadline, "Windows UI Automation timed out");
        std::thread::sleep(Duration::from_millis(100));
    }
    while fixture.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "WinUI fixture did not close");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(fixture.0.wait().unwrap().success());
}
