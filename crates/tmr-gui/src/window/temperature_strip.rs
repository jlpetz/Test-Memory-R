#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TemperatureSource {
    #[default]
    Both,
    Zen,
    Libre,
}

impl TemperatureSource {
    fn visible(self, zen: bool, libre: bool) -> Self {
        match (zen, libre) {
            (true, false) => Self::Zen,
            (false, true) => Self::Libre,
            (false, false) => Self::Both,
            (true, true) => self,
        }
    }

    pub(super) fn next(self, zen: bool, libre: bool) -> Self {
        if !(zen && libre) {
            return self;
        }
        match self {
            Self::Both => Self::Zen,
            Self::Zen => Self::Libre,
            Self::Libre => Self::Both,
        }
    }
}

pub(super) struct TemperatureText {
    pub(super) source: TemperatureSource,
    pub(super) caption: String,
    pub(super) tooltip: String,
}

impl TemperatureText {
    pub(super) fn new(source: TemperatureSource, zen: &[String], libre: &[String], scroll_enabled: bool) -> Self {
        let dual = !zen.is_empty() && !libre.is_empty();
        let source = source.visible(!zen.is_empty(), !libre.is_empty());
        let mut groups = Vec::new();
        let mut details = Vec::new();
        for (feed, tag, name, dimm_prefix, readings) in [
            (TemperatureSource::Zen, "ZT", "ZenTimings", "ZT DIMM ", zen),
            (TemperatureSource::Libre, "LHM", "LibreHardwareMonitor", "LHM DIMM ", libre),
        ] {
            if readings.is_empty() {
                continue;
            }
            details.push(format!("{name}\n{}", readings.join("\n")));
            if source != TemperatureSource::Both && source != feed {
                continue;
            }
            let labels: Vec<_> = readings
                .iter()
                .map(|reading| {
                    // Preserve multi-socket CPU prefixes, physical DIMM labels and address-based ordinals as supplied by the feed.
                    let label = reading
                        .strip_prefix(dimm_prefix)
                        .or_else(|| reading.strip_prefix("CPU ").filter(|s| !s.starts_with('#')))
                        .unwrap_or(reading);
                    label.strip_suffix(" °C").map_or_else(|| label.to_owned(), |v| format!("{v}°"))
                })
                .collect();
            groups.push(format!("{tag}  {}", labels.join("   ")));
        }
        if groups.is_empty() {
            return Self { source, caption: "CPU —  ·  DIMMs —".into(), tooltip: "No current CPU or DIMM temperatures.".into() };
        }
        if dual {
            let shown = match source {
                TemperatureSource::Both => "Both feeds",
                TemperatureSource::Zen => "ZenTimings",
                TemperatureSource::Libre => "LibreHardwareMonitor",
            };
            details.push(format!("Showing {shown}. Click to cycle Both → ZT → LHM."));
        }
        let gesture = if scroll_enabled { "turn scrolling off" } else { "turn scrolling on" };
        details.push(format!("Right-click to {gesture}."));
        Self { source, caption: groups.join("     ·     "), tooltip: details.join("\n\n") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperature_strip_cycles_only_live_feeds_and_keeps_their_sensor_names() {
        use TemperatureSource::{Both, Libre, Zen};
        let zen = ["CPU Tctl/Tdie 39.8 °C", "ZT DIMM A1 40.0 °C", "ZT DIMM B1 41.4 °C"].map(String::from);
        let libre = ["CPU #0 CCD1 38.4 °C", "CPU #1 CCD1 40.6 °C", "LHM DIMM #0 40.2 °C", "LHM DIMM #2 41.2 °C"].map(String::from);
        let z = TemperatureText::new(Zen, &zen, &libre, true);
        let l = TemperatureText::new(Libre, &zen, &libre, false);
        let both = TemperatureText::new(Both, &zen, &libre, true);
        assert_eq!(z.caption, "ZT  Tctl/Tdie 39.8°   A1 40.0°   B1 41.4°");
        assert_eq!(l.caption, "LHM  CPU #0 CCD1 38.4°   CPU #1 CCD1 40.6°   #0 40.2°   #2 41.2°");
        assert_eq!(both.caption, format!("{}     ·     {}", z.caption, l.caption));
        assert!(z.tooltip.contains(&format!("LibreHardwareMonitor\n{}", libre.join("\n"))));
        assert!(l.tooltip.contains(&format!("ZenTimings\n{}", zen.join("\n"))));
        assert!(l.tooltip.contains("turn scrolling on"));
        assert_eq!([Both, Zen, Libre].map(|from| from.next(true, true)), [Zen, Libre, Both]);
        assert_eq!(Zen.next(false, true), Zen);
        assert_eq!(Both.visible(true, false), Zen);
        assert_eq!(Zen.visible(false, true), Libre);
        assert_eq!(Libre.visible(true, true), Libre);
        assert_eq!(TemperatureText::new(Zen, &[], &libre, true).caption, l.caption);
        assert_eq!(TemperatureText::new(Libre, &zen, &[], true).caption, z.caption);
        assert_eq!(TemperatureText::new(Both, &[], &[], true).caption, "CPU —  ·  DIMMs —");
    }
}
