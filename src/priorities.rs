use std::collections::HashMap;

use serde_json::Value;

use crate::params::ParamValue;
use crate::runner::ThreadPriority;

/// Saved run priorities shared by the GUI and CLI. A null window priority follows the effective worker priority.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Priorities {
    pub worker: ThreadPriority,
    pub window: Option<ThreadPriority>,
}

impl Priorities {
    pub fn parse(value: &Value, problems: &mut Vec<String>) -> Self {
        let Some(fields) = value.as_object() else {
            problems.push("priorities must be an object".into());
            return Self::default();
        };
        let mut parse = |key, value: &Value| {
            let priority = value.as_str().and_then(|s| s.parse().ok());
            if priority.is_none() {
                problems.push(format!("priorities.{key} must be normal, above-normal, high or realtime"));
            }
            priority
        };
        Self {
            worker: fields.get("worker").and_then(|v| parse("worker", v)).unwrap_or_default(),
            window: fields.get("window").filter(|v| !v.is_null()).and_then(|v| parse("window", v)),
        }
    }

    pub fn saved() -> Self {
        let mut problems = Vec::new();
        let settings = crate::home::run_window_settings()
            .and_then(|file| file.get("priorities").map(|value| Self::parse(value, &mut problems)))
            .unwrap_or_default();
        for problem in problems {
            log::warn!("{problem}");
        }
        settings
    }

    /// Explicit run arguments override the native plan and saved settings. Resolve a following window after choosing the worker.
    pub(crate) fn resolve(
        self, args: &HashMap<String, ParamValue>, plan_worker: Option<&str>,
    ) -> Result<(ThreadPriority, ThreadPriority), String> {
        let given = |key| match args.get(key) {
            Some(ParamValue::String(value)) => Some(value.as_str()),
            _ => None,
        };
        let worker = given("priority").or(plan_worker).map(str::parse).transpose()?.unwrap_or(self.worker);
        let window = given("window-priority").map(str::parse).transpose()?.or(self.window).unwrap_or(worker);
        Ok((worker, window))
    }
}

#[cfg(test)]
mod tests {
    use ThreadPriority::{AboveNormal, High, Normal, Realtime};
    use serde_json::json;

    use super::*;

    #[test]
    fn worker_and_window_priorities_resolve_over_the_plan_and_saved_settings() {
        let resolve = |saved: Priorities, line: &[&str], plan| {
            let args: Vec<_> = line.iter().map(|s| s.to_string()).collect();
            saved.resolve(&crate::params::parse_and_validate_args(&args).unwrap(), plan).unwrap()
        };
        let default = Priorities::default();
        let follow = Priorities { worker: Normal, window: None };
        let pinned = Priorities { worker: High, window: Some(Normal) };
        assert_eq!(resolve(default, &[], None), (AboveNormal, AboveNormal));
        assert_eq!(AboveNormal.win32_name(), "THREAD_PRIORITY_ABOVE_NORMAL");
        assert_eq!(resolve(follow, &[], None), (Normal, Normal));
        assert_eq!(resolve(follow, &[], Some("high")), (High, High));
        assert_eq!(resolve(follow, &["priority=normal"], Some("realtime")), (Normal, Normal));
        assert_eq!(resolve(pinned, &[], Some("AboveNormal")), (AboveNormal, Normal));
        assert_eq!(resolve(pinned, &["priority=realtime"], None), (Realtime, Normal));
        assert_eq!(resolve(pinned, &["window-priority=above-normal"], None), (High, AboveNormal));
        assert_eq!(resolve(pinned, &["priority=normal", "window-priority=Realtime"], Some("high")), (Normal, Realtime));
    }

    #[test]
    fn saved_priorities_accept_partial_settings_and_keep_valid_siblings() {
        let mut problems = Vec::new();
        assert_eq!(Priorities::parse(&json!({}), &mut problems), Priorities::default());
        assert_eq!(serde_json::to_value(Priorities::default()).unwrap(), json!({"worker":"above-normal","window":null}));
        let follow = Priorities { worker: High, window: None };
        assert_eq!(Priorities::parse(&json!({"worker":"High","window":null}), &mut problems), follow);
        assert!(problems.is_empty());
        let window = Priorities { worker: AboveNormal, window: Some(Normal) };
        assert_eq!(Priorities::parse(&json!({"worker":false,"window":"normal"}), &mut problems), window);
        assert_eq!(Priorities::parse(&json!({"worker":"high","window":"typo"}), &mut problems), follow);
        assert_eq!(Priorities::parse(&Value::Null, &mut problems), Priorities::default());
        assert_eq!(problems.len(), 3);
        assert!(problems[0].contains("priorities.worker"));
        assert!(problems[1].contains("priorities.window"));
        assert!(problems[2].contains("priorities must be an object"));
    }
}
