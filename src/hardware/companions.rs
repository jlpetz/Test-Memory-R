//! Launch selected companions before discovery. Each TMR session owns only the processes it starts.
mod broker;
mod owned;

use serde::{Deserialize, Serialize};

use super::{Companion, CompanionPriority, Integrations, LhmTransport, ZenTransport};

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

    fn running(self) -> Result<bool, String> {
        let mut found = false;
        // A name here is sufficient to avoid launching a duplicate. The readers independently validate the actual connection.
        super::process::visit_named(self.names(), |pid| {
            found |= self != Self::Zen || !owned::zen_driver_cleanup(pid);
            Ok(())
        })
        .map_err(|e| format!("Cannot look for {}: {e}", self.name()))?;
        Ok(found)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    enabled: bool,
    pipe: bool,
    close: bool,
    priority: CompanionPriority,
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
            interval_ms: 0,
        };
        let libre = Request {
            enabled: s.lhm_start && Companion::Libre.enabled(s),
            pipe: s.lhm_transport == LhmTransport::NamedPipe,
            close: s.lhm_close_on_exit,
            priority: if high_all && s.lhm_priority == CompanionPriority::Auto { CompanionPriority::AboveNormal } else { s.lhm_priority },
            interval_ms: s.lhm_interval(),
        };
        Self { zen: Some(zen), libre: Some(libre) }
    }

    fn validate(&self) -> Result<(), String> {
        if self.zen.is_some_and(|r| r.interval_ms != 0)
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
        &mut self, report: &mut Vec<String>, program_files: Option<&std::path::Path>, running: impl Fn(Companion) -> Result<bool, String>,
    ) {
        for (kind, request) in [(Companion::Zen, &mut self.zen), (Companion::Libre, &mut self.libre)] {
            let Some(selected) = request.filter(|r| r.enabled) else { continue };
            match running(kind) {
                Ok(false) => match program_files.and_then(|root| owned::install_problem(root, kind, selected.pipe)) {
                    Some(problem) => report.push(problem),
                    None => continue,
                },
                Ok(true) => report.push(format!("Reusing existing {}. Its running instance must offer the selected feed.", kind.name())),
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
            selection.select_for_elevation(&mut report, crate::home::program_files().ok().as_deref(), Companion::running);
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
            selection.select_for_elevation(&mut lines, Some(&program_files), |kind| Ok(Some(kind) == running));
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

        let (selection, lines) = check(&Integrations { auto_detect: false, ..settings }, None);
        assert!(!selection.has_enabled());
        assert!(lines.is_empty());
    }
}
