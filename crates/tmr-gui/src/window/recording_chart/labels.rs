use crate::recording::SensorSeries;

pub(super) fn provider(source: &str) -> &str {
    if source.eq_ignore_ascii_case("ZenTimings") || source.eq_ignore_ascii_case("ZT") {
        "ZT"
    } else if source.eq_ignore_ascii_case("LibreHardwareMonitor") || source.eq_ignore_ascii_case("LHM") {
        "LHM"
    } else {
        source
    }
}

pub(super) fn sensor(series: &SensorSeries, include_source: bool) -> String {
    if include_source { format!("{} · {}", provider(&series.source), series.label) } else { series.label.clone() }
}
