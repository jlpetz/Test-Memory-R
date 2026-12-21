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

    fn missing(&mut self, report: &mut Vec<String>) {
        for (kind, request) in [(Companion::Zen, &mut self.zen), (Companion::Libre, &mut self.libre)] {
            if !request.is_some_and(|r| r.enabled) {
                continue;
            }
            match kind.running() {
                Ok(false) => continue,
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
            selection.missing(&mut report);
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
pub fn helper_main(args: &[String]) -> Option<Result<(), String>> {
    if args.first().map(String::as_str) != Some("--tmr-companion-helper") {
        return None;
    }
    Some(broker::serve(args))
}
