//! Launch selected companions before discovery. Each TMR session owns only the processes it starts.
mod broker;
mod owned;

use serde::{Deserialize, Serialize};

use super::{Companion, CompanionPriority, Integrations, LhmTransport, ZenTransport};

pub(super) const CLOSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

fn process_image_for_log(handle: &std::os::windows::io::OwnedHandle) -> String {
    match super::process::image_from_handle(handle) {
        Ok(path) => {
            // Keep the executable and build folder visible within the helper's bounded reply.
            let path = path.to_string_lossy();
            let start = path.char_indices().rev().nth(159).map_or(0, |(offset, _)| offset);
            format!("{}{}", if start == 0 { "" } else { "…" }, &path[start..])
        }
        Err(e) => format!("image unavailable ({e})"),
    }
}

impl Companion {
    fn names(self) -> &'static [&'static str] {
        match self {
            Self::Zen => &["ZenTimings.exe"],
            Self::Libre => &["LibreHardwareMonitor.Windows.Forms.exe", "LibreHardwareMonitor.exe"],
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Zen => "ZenTimings",
            Self::Libre => "LibreHardwareMonitor",
        }
    }

    /// A process-name match avoids a duplicate launch. Only the subsequent feed read can establish whether it is serving.
    pub(super) fn running_processes(self) -> Result<Option<String>, String> {
        let mut pids = Vec::new();
        super::process::visit_named(self.names(), |pid| {
            if self != Self::Zen || !owned::zen_driver_cleanup(pid) {
                pids.push(pid);
            }
            Ok(())
        })
        .map_err(|e| format!("Cannot look for {}: {e}", self.name()))?;
        if pids.is_empty() {
            return Ok(None);
        }
        // The reply also travels in the helper's bounded control frame. Keep the executable and build folder visible in long paths.
        let mut details = Vec::new();
        for &pid in pids.iter().take(2) {
            let session = broker::session(pid).map_or_else(|_| "unknown".into(), |id| id.to_string());
            let info = match super::process::open_for_query(pid) {
                Ok(handle) => {
                    let priority = super::process::priority_name(&handle);
                    let image = process_image_for_log(&handle);
                    format!("priority {priority}, {image}")
                }
                Err(e) => format!("priority and image unavailable ({e})"),
            };
            details.push(format!("PID {pid} (session {session}, {info})"));
        }
        if pids.len() > details.len() {
            details.push(format!("{} more matches", pids.len() - details.len()));
        }
        Ok(Some(details.join(", ")))
    }

    fn expected_feed(self, pipe: bool) -> &'static str {
        match (self, pipe) {
            (Self::Zen, true) => "ZenTimings named pipe",
            (Self::Zen, false) => "ZenTimings snapshot file",
            (Self::Libre, true) => LhmTransport::NamedPipe.endpoint(),
            (Self::Libre, false) => LhmTransport::Http.endpoint(),
        }
    }

    fn reuse_report(self, processes: &str, pipe: bool) -> String {
        format!(
            "Reusing existing {}. Matched by executable name: {processes}. Expected feed: {}. Started externally; launch switches unknown. This TMR leaves the process open.",
            self.name(),
            self.expected_feed(pipe),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    enabled: bool,
    pipe: bool,
    close: bool,
    priority: CompanionPriority,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    raise_auto: bool,
    interval_ms: u32,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    zen: Option<Request>,
    libre: Option<Request>,
}

impl Selection {
    fn from_settings(s: &Integrations, high_all: bool) -> Self {
        let zen = Request {
            enabled: s.zen_start && Companion::Zen.enabled(s),
            pipe: s.zen_transport == ZenTransport::NamedPipe,
            close: s.zen_close_on_exit,
            priority: s.zen_priority,
            raise_auto: false,
            interval_ms: s.zen_expected_period().as_millis().try_into().unwrap_or(u32::MAX),
        };
        let libre = Request {
            enabled: s.lhm_start && Companion::Libre.enabled(s),
            pipe: s.lhm_transport == LhmTransport::NamedPipe,
            close: s.lhm_close_on_exit,
            priority: s.lhm_priority,
            raise_auto: high_all && s.lhm_priority == CompanionPriority::Auto,
            interval_ms: s.lhm_interval(),
        };
        Self { zen: Some(zen), libre: Some(libre) }
    }

    fn validate(&self) -> Result<(), String> {
        if self.zen.is_some_and(|r| !Companion::Zen.valid_interval_ms(r.interval_ms))
            || self.libre.is_some_and(|r| !Integrations::LHM_INTERVALS_MS.contains(&r.interval_ms))
        {
            return Err("Invalid companion update interval".into());
        }
        Ok(())
    }

    fn has_enabled(&self) -> bool {
        self.zen.is_some_and(|r| r.enabled) || self.libre.is_some_and(|r| r.enabled)
    }

    fn select_for_elevation(
        &mut self, report: &mut Vec<String>, program_files: Option<&std::path::Path>,
        running: impl Fn(Companion) -> Result<Option<String>, String>,
    ) {
        for (kind, request) in [(Companion::Zen, &mut self.zen), (Companion::Libre, &mut self.libre)] {
            let Some(selected) = request.filter(|r| r.enabled) else { continue };
            match running(kind) {
                Ok(None) => match program_files.and_then(|root| owned::install_problem(root, kind, selected.pipe)) {
                    Some(problem) => report.push(problem),
                    None => continue,
                },
                Ok(Some(processes)) => report.push(kind.reuse_report(&processes, selected.pipe)),
                Err(e) => report.push(e),
            }
            *request = None;
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
enum Operation {
    Prepare(Selection),
    RestorePriority,
    ClosePreference { zen: Option<bool>, libre: Option<bool> },
    Shutdown,
}

#[derive(Default)]
pub struct Session {
    direct: owned::Manager,
    broker: Option<broker::Broker>,
    declined: Option<Selection>,
}

impl Session {
    pub fn ensure(&mut self, settings: &Integrations, high_all_threads: bool) -> Vec<String> {
        let mut selection = Selection::from_settings(settings, high_all_threads);
        if !selection.has_enabled() && self.broker.is_none() && self.direct.empty() {
            self.declined = None;
            return Vec::new();
        }
        if self.broker.is_some() {
            return self.exchange(&Operation::Prepare(selection)).unwrap_or_else(|e| vec![e]);
        }
        let mut report = Vec::new();
        let result = (|| {
            selection.validate()?;
            if crate::home::elevation().map_err(|e| e.to_string())? {
                return Ok(self.direct.prepare(selection, None));
            }
            selection.select_for_elevation(&mut report, crate::home::program_files().ok().as_deref(), Companion::running_processes);
            if !selection.has_enabled() {
                self.declined = None;
                return Ok(Vec::new());
            }
            if self.declined == Some(selection) {
                return Ok(vec!["Companion elevation was declined. Restart TMR to request elevation again.".into()]);
            }
            if !broker::interactive()? {
                return Err("Companion startup needs an elevated unattended launcher or a signed-in interactive session for UAC.".into());
            }
            let broker = match broker::Broker::open() {
                Ok(broker) => broker,
                Err(broker::LaunchError::Cancelled) => {
                    self.declined = Some(selection);
                    return Err("Companion startup: Windows elevation was declined.".into());
                }
                Err(broker::LaunchError::Unprotected) => {
                    self.declined = Some(selection);
                    return Err(
                        "Companion startup: the administrator declined to use locations that other accounts can change. Answer Yes \
                                when TMR asks, or turn on Settings \u{2192} Allow unprotected locations."
                            .into(),
                    );
                }
                Err(broker::LaunchError::Other(e)) => return Err(e),
            };
            self.broker = Some(broker);
            self.exchange(&Operation::Prepare(selection))
        })();
        match result {
            Ok(mut messages) => report.append(&mut messages),
            Err(error) => report.push(error),
        }
        report
    }

    pub fn finish_run(&mut self) -> Vec<String> {
        if self.broker.is_some() { self.exchange(&Operation::RestorePriority).unwrap_or_else(|e| vec![e]) } else { self.direct.restore() }
    }

    pub fn update_close(&mut self, zen: Option<bool>, libre: Option<bool>) -> Vec<String> {
        if self.broker.is_some() {
            return self.exchange(&Operation::ClosePreference { zen, libre }).unwrap_or_else(|e| vec![e]);
        }
        self.direct.close_preference(zen, libre);
        Vec::new()
    }

    fn exchange(&mut self, op: &Operation) -> Result<Vec<String>, String> {
        let result = self.broker.as_mut().ok_or("No companion launcher")?.request(op);
        if result.is_err() {
            // Disconnect the old helper so it cleans up its exact processes. A late reply cannot satisfy another operation.
            self.broker = None;
        }
        result
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(broker) = &mut self.broker {
            for line in broker.request(&Operation::Shutdown).unwrap_or_else(|e| vec![e]) {
                log::info!("{line}");
            }
        }
    }
}

/// Early executable-only dispatch. The broker never parses a test command line or loads GUI settings.
/// The elevated helper (`broker::serve`) and its exit code: 0 once it has served, `broker::DECLINED_EXIT` when its administrator said No
/// to `ask`, RunStatus::NotRun's code otherwise. `None` when `args` aren't the helper's.
pub fn helper_main(args: &[String], ask: &dyn Fn(&str) -> bool) -> Option<i32> {
    if args.first().map(String::as_str) != Some("--tmr-companion-helper") {
        return None;
    }
    Some(match broker::serve(args, ask) {
        Ok(()) => 0,
        Err(broker::Refused::Declined) => broker::DECLINED_EXIT,
        Err(broker::Refused::Error(e)) => {
            log::error!("{e}");
            crate::frontend::RunStatus::NotRun.exit_code()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_priority_remains_distinct_from_an_explicit_lhm_boost_through_the_helper() {
        for (setting, high_all, auto_boost) in [
            (CompanionPriority::Auto, false, false),
            (CompanionPriority::Auto, true, true),
            (CompanionPriority::AboveNormal, true, false),
            (CompanionPriority::Normal, true, false),
        ] {
            let settings = Integrations { lhm_priority: setting, ..Default::default() };
            let selection = Selection::from_settings(&settings, high_all);
            let frame = serde_json::to_string(&selection).unwrap();
            let decoded: Selection = serde_json::from_str(&frame).unwrap();
            assert_eq!(decoded.libre.unwrap().priority, setting);
            assert_eq!(decoded.libre.unwrap().raise_auto, auto_boost);
            assert!(!decoded.zen.unwrap().raise_auto);
            assert_eq!(frame.contains("raise_auto"), auto_boost);
        }
    }

    #[test]
    fn launch_and_reader_use_the_same_zen_interval_for_the_selected_transport() {
        let mut settings = Integrations { sample_seconds: 1, zen_start: true, ..Default::default() };
        let interval = |settings: &Integrations| {
            let selection = Selection::from_settings(settings, false);
            selection.validate().unwrap();
            selection.zen.unwrap().interval_ms
        };
        assert_eq!(interval(&settings), 1000);
        settings.zen_expected_seconds = Some(4);
        settings.zen_interval_ms = Some(1750);
        assert_eq!(interval(&settings), 4000);
        settings.zen_transport = ZenTransport::NamedPipe;
        assert_eq!(interval(&settings), 1750);
        settings.zen_interval_ms = None;
        assert_eq!(interval(&settings), 1000);
        let mut invalid = Selection::from_settings(&settings, false);
        for value in [0, 999, 60_001] {
            invalid.zen.as_mut().unwrap().interval_ms = value;
            assert!(invalid.validate().is_err());
        }
    }

    #[test]
    fn portable_autostart_checks_each_enabled_companion_before_requesting_elevation() {
        let dir = crate::results::TempDir::new("portable-companions");
        let program_files = std::path::PathBuf::from(dir.file("Program Files"));
        std::fs::create_dir(&program_files).unwrap();
        let settings = Integrations {
            auto_detect: true,
            zen_timings: true,
            libre_sensors: true,
            zen_start: true,
            lhm_start: true,
            ..Default::default()
        };
        let check = |settings: &Integrations, running: Option<Companion>| {
            let mut selection = Selection::from_settings(settings, false);
            let mut lines = Vec::new();
            selection.select_for_elevation(&mut lines, Some(&program_files), |kind| {
                assert!(kind.enabled(settings));
                Ok((Some(kind) == running).then(|| "PID 42 (session 1, companion.exe)".into()))
            });
            (selection, lines)
        };

        let (selection, lines) = check(&settings, None);
        assert!(!selection.has_enabled());
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("ZenTimings: not found."));
        assert!(lines[1].starts_with("LibreHardwareMonitor: not found."));

        let stock = program_files.join("LibreHardwareMonitor");
        std::fs::create_dir(&stock).unwrap();
        std::fs::write(stock.join("LibreHardwareMonitor.exe"), []).unwrap();
        let (selection, lines) = check(&settings, None);
        assert!(selection.zen.is_none());
        assert!(selection.libre.unwrap().enabled);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("ZenTimings: not found."));

        let settings = Integrations { lhm_transport: LhmTransport::NamedPipe, ..settings };
        let (selection, lines) = check(&settings, Some(Companion::Zen));
        assert!(!selection.has_enabled());
        assert!(lines[0].starts_with("Reusing existing ZenTimings."));
        assert!(lines[1].contains("named pipe requires the integration build"));

        let (_, lines) = check(&settings, Some(Companion::Libre));
        assert!(lines[1].contains("PID 42 (session 1, companion.exe)"));
        assert!(lines[1].contains(LhmTransport::NamedPipe.endpoint()));
        assert!(lines[1].contains("leaves the process open"));

        let (selection, lines) = check(&Integrations { auto_detect: false, ..settings }, None);
        assert!(!selection.has_enabled());
        assert!(lines.is_empty());
    }
}
