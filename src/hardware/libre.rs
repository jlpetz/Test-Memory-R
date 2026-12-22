mod sensors;

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use sensors::Sensors;
use serde_json::Value;

use super::integrations::SensorScope;
use super::pipe::Client;
use super::poll::{Diagnostics, Outcome, ProviderRefresh, micros};
use super::{FeedData, LhmTransport, MAX_INPUT, MAX_REFRESH_AGE, PollError, Reading, label};

pub(crate) const DISCOVERY_HTTP_BUDGET: Duration = Duration::from_millis(400);
pub(crate) const RUN_HTTP_BUDGET: Duration = Duration::from_millis(800);
const HEADERS: usize = 8192;
const REQUEST: &[u8] = b"GET /data.json HTTP/1.0\r\nHost: 127.0.0.1:8085\r\nConnection: close\r\n\r\n";

pub(super) fn feed(transport: LhmTransport, scope: SensorScope) -> Option<FeedData> {
    Reader::new(transport, scope).poll(Instant::now() + DISCOVERY_HTTP_BUDGET, true, &mut Diagnostics::default()).ok()
}

pub(super) struct Reader {
    pipe: Option<Client<'static>>,
    sensors: Sensors,
}

impl Reader {
    pub(super) fn new(transport: LhmTransport, scope: SensorScope) -> Self {
        let pipe = match transport {
            LhmTransport::Http => None,
            LhmTransport::NamedPipe => {
                Some(Client::new("LibreHardwareMonitor.Snapshot", &["LibreHardwareMonitor.Windows.Forms.exe", "LibreHardwareMonitor.exe"]))
            }
        };
        Self { pipe, sensors: Sensors::new(scope) }
    }

    pub(super) fn poll(&mut self, deadline: Instant, startup: bool, diagnostics: &mut Diagnostics) -> Result<FeedData, PollError> {
        let data = match &mut self.pipe {
            None => poll_http(SocketAddr::from((Ipv4Addr::LOCALHOST, 8085)), deadline, diagnostics, &mut self.sensors)?,
            Some(client) => {
                let started = Instant::now();
                let response = client.request(b"LATEST", MAX_INPUT, deadline, &mut diagnostics.outcome);
                let received = Instant::now();
                diagnostics.pipe_us = Some(micros(received - started));
                let bytes = response.map_err(|e| {
                    diagnostics.timed_out = e.kind() == ErrorKind::TimedOut;
                    diagnostics.os_error = e.raw_os_error();
                    format!("named pipe {:?}: {e}", diagnostics.outcome)
                })?;
                decode(&bytes, received, diagnostics, &mut self.sensors)?
            }
        };
        if startup {
            check_startup_refresh(diagnostics, chrono::Utc::now().timestamp_millis())?;
        }
        Ok(data)
    }
}

fn check_startup_refresh(diagnostics: &mut Diagnostics, now: i64) -> Result<(), PollError> {
    if let Some(refresh) = &diagnostics.provider_refresh {
        let age_ms = now.saturating_sub(refresh.completed_at_unix_ms);
        if !(0..=MAX_REFRESH_AGE.as_millis() as i64).contains(&age_ms) {
            diagnostics.outcome = Outcome::Stale;
            return Err(format!("hardware refresh timestamp is outside the startup freshness window (age {age_ms} ms)").into());
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn poll_at(addr: SocketAddr, deadline: Instant, diagnostics: &mut Diagnostics) -> Result<FeedData, PollError> {
    poll_http(addr, deadline, diagnostics, &mut Sensors::new(SensorScope::Light))
}

fn poll_http(addr: SocketAddr, deadline: Instant, diagnostics: &mut Diagnostics, sensors: &mut Sensors) -> Result<FeedData, PollError> {
    let started = Instant::now();
    let response = read_response(addr, deadline, &mut diagnostics.outcome);
    let received = Instant::now();
    diagnostics.http_us = Some(micros(received - started));
    let (bytes, start) = response.map_err(|e| {
        diagnostics.timed_out = matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock);
        format!("HTTP {:?}: {e}", diagnostics.outcome)
    })?;
    decode(&bytes[start..], received, diagnostics, sensors)
}

fn decode(bytes: &[u8], received: Instant, diagnostics: &mut Diagnostics, sensors: &mut Sensors) -> Result<FeedData, PollError> {
    diagnostics.outcome = Outcome::Parse;
    let readings = parse_tree(bytes, diagnostics, sensors);
    diagnostics.parse_us = Some(micros(received.elapsed()));
    let readings = readings?;
    diagnostics.outcome = Outcome::Ok;
    Ok(FeedData { readings, sampled_at_unix_ms: None, fresh: true, timings: None })
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()).ok_or(ErrorKind::TimedOut.into())
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, reason)
}

fn read_response(addr: SocketAddr, deadline: Instant, stage: &mut Outcome) -> io::Result<(Vec<u8>, usize)> {
    *stage = Outcome::Connect;
    let mut stream = TcpStream::connect_timeout(&addr, remaining(deadline)?)?;
    *stage = Outcome::WriteRequest;
    stream.set_write_timeout(Some(remaining(deadline)?))?;
    stream.write_all(REQUEST)?;
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    // The tagged server sets Content-Length. Requesting HTTP/1.0 also permits a close-delimited reply.
    let mut body = None;
    loop {
        *stage = if body.is_some() { Outcome::ReadBody } else { Outcome::ReadHeaders };
        stream.set_read_timeout(Some(remaining(deadline)?))?;
        let n = stream.read(&mut chunk)?;
        // A socket read can return data after its timeout when the reader resumes late.
        remaining(deadline)?;
        if bytes.len() + n > MAX_INPUT + HEADERS {
            return Err(invalid("response exceeds size limit"));
        }
        bytes.extend_from_slice(&chunk[..n]);
        if body.is_none() {
            if let Some(at) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                if at + 4 > HEADERS {
                    return Err(invalid("HTTP headers exceed size limit"));
                }
                body = Some((at + 4, length(&bytes[..at])?));
            } else if bytes.len() >= HEADERS || n == 0 {
                return Err(invalid("incomplete HTTP headers"));
            }
        }
        if let Some((start, size)) = body {
            *stage = Outcome::ReadBody;
            let data = &bytes[start..];
            if data.len() > MAX_INPUT || size.is_some_and(|size| data.len() > size) {
                return Err(invalid("body exceeds size limit or Content-Length"));
            }
            if size == Some(data.len()) || (size.is_none() && n == 0) {
                return Ok((bytes, start));
            }
        }
        if n == 0 {
            return Err(io::Error::new(ErrorKind::UnexpectedEof, "body shorter than Content-Length"));
        }
    }
}

fn length(header: &[u8]) -> io::Result<Option<usize>> {
    let mut lines = std::str::from_utf8(header).map_err(|_| invalid("invalid HTTP header encoding"))?.lines();
    let mut status = lines.next().unwrap_or_default().split_ascii_whitespace();
    if !matches!(status.next(), Some("HTTP/1.0" | "HTTP/1.1")) {
        return Err(invalid("invalid HTTP status line"));
    }
    match status.next() {
        Some("200") => {}
        Some(code) if code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()) => {
            return Err(io::Error::new(ErrorKind::InvalidData, format!("HTTP status {code}")));
        }
        _ => return Err(invalid("invalid HTTP status code")),
    }
    let mut size = None;
    for line in lines {
        let (k, v) = line.split_once(':').ok_or_else(|| invalid("malformed HTTP header"))?;
        if k.eq_ignore_ascii_case("Content-Length") {
            let n = v.trim().parse().map_err(|_| invalid("invalid Content-Length"))?;
            if n > MAX_INPUT || size.replace(n).is_some() {
                return Err(invalid("oversized or duplicated Content-Length"));
            }
        }
        if k.eq_ignore_ascii_case("Transfer-Encoding") {
            return Err(invalid("unsupported Transfer-Encoding"));
        }
    }
    Ok(size)
}

pub(super) fn parse(data: &[u8], scope: SensorScope) -> Option<Vec<Reading>> {
    parse_tree(data, &mut Diagnostics::default(), &mut Sensors::new(scope)).ok()
}

fn parse_tree(data: &[u8], diagnostics: &mut Diagnostics, sensors: &mut Sensors) -> Result<Vec<Reading>, PollError> {
    let tree: Value = serde_json::from_slice(data).map_err(|e| format!("JSON parse: {e}"))?;
    if let Some(message) = tree["error"].as_str() {
        return Err(format!("LHM: {}", label(message)).into());
    }
    tree["Children"].as_array().ok_or("JSON parse: sensor tree lacks a Children array")?;
    let mut out = Vec::new();
    visit(&tree, sensors, &mut out);
    diagnostics.refresh_advertised = tree.get("Refresh").is_some();
    diagnostics.provider_refresh = provider_refresh(&tree["Refresh"]);
    Ok(out)
}

fn provider_refresh(value: &Value) -> Option<ProviderRefresh> {
    ProviderRefresh::checked(value["InstanceId"].as_str()?, value["Sequence"].as_i64()?, value["CompletedAtUnixMs"].as_i64()?)
}

fn visit(node: &Value, sensors: &mut Sensors, out: &mut Vec<Reading>) {
    if let Some(reading) = sensors::reading(node, sensors) {
        out.push(reading);
    }
    for child in node["Children"].as_array().into_iter().flatten() {
        visit(child, sensors, out);
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    use super::*;

    #[test]
    fn startup_checks_the_age_of_a_reported_hardware_refresh_and_accepts_older_servers() {
        let now = 100_000;
        let mut diagnostics = Diagnostics::default();
        assert!(check_startup_refresh(&mut diagnostics, now).is_ok());
        for (completed, accepted) in [(now, true), (now - 30_000, true), (now - 30_001, false), (now + 1, false)] {
            diagnostics.provider_refresh =
                Some(ProviderRefresh { instance_id: "test".into(), sequence: 4, completed_at_unix_ms: completed });
            diagnostics.outcome = Outcome::Ok;
            assert_eq!(check_startup_refresh(&mut diagnostics, now).is_ok(), accepted);
            assert_eq!(diagnostics.outcome, if accepted { Outcome::Ok } else { Outcome::Stale });
        }
    }

    #[test]
    fn full_snapshot_preserves_numeric_channels_across_provider_versions_and_device_reordering() {
        use std::collections::BTreeMap;

        use serde_json::json;

        let node = |id, kind, name, raw, display| json!({"SensorId": id, "Type": kind, "Text": name, "RawValue": raw, "Value": display});
        let mut tree = json!({"Text":"Private host", "Children":[
            {"Text":"Private Wi-Fi name", "Children":[node("/nic/%7Bprivate-a%7D/throughput/7", "Throughput", "Upload Speed", json!(0), "0.0 KB/s")]},
            {"Text":"Private LAN name", "Children":[node("/nic/%7Bprivate-b%7D/throughput/7", "Throughput", "Upload Speed", json!(2048), "2.0 KB/s")]},
            node("/lpc/nct6687d/0/fan/0", "Fan", "CPU Fan", json!(1230), "1230 RPM"),
            node("/amdcpu/0/clock/0", "Clock", "Bus Speed", json!(99.9942551), "100.0 MHz"),
            node("/amdcpu/0/power/0", "Power", "Package", Value::Null, "-"),
            node("/amdcpu/0/load/0", "Load", "CPU Total", json!(13.0900002), "13.1 %"),
            node("/memory/dimm/0/timing/20", "Timing", "Minimum Cycle Time", json!(0.416000009), "0.416 ns"),
            node("/intelcpu/0/temperature/0", "Temperature", "CPU Package", json!(40.0), "104.0 °F"),
            node("/vram/data/2", "Data", "Memory Used", json!(13674287100.0), "12.7 GB"),
            node("/ram/data/1", "Data", "Memory Available", json!(12.25), "12.3 GB"),
            node("/nic/%7Bprivate-a%7D/data/2", "Data", "Data Uploaded", json!(0.025), "0.0 GB"),
            node("/nic/%7Bprivate-b%7D/data/2", "Data", "Data Uploaded", json!(26_843_546), "25.6 MB"),
            node("/hdd/1/data/0", "Data", "Total Reads", json!("12.0 GB"), "12.0 GB"),
            node("/gpu-amd/0/smalldata/1", "SmallData", "Memory Used", json!(32.0), "32.0 MB"),
        ]});
        let mut sensors = Sensors::new(SensorScope::Full);
        let mut parse = |tree: &Value| {
            parse_tree(&serde_json::to_vec(tree).unwrap(), &mut Diagnostics::default(), &mut sensors)
                .unwrap()
                .into_iter()
                .map(|r| (r.id, (r.label, r.unit, r.value)))
                .collect::<BTreeMap<_, _>>()
        };
        let readings = parse(&tree);
        assert_eq!(readings.len(), 14);
        for (id, (label, _, _)) in &readings {
            assert!(!id.to_lowercase().contains("private") && !label.to_lowercase().contains("private"));
        }
        assert_eq!(readings["/device/0/throughput/7"].0, "Network adapter #0 Upload Speed");
        assert_eq!(readings["/device/1/throughput/7"].0, "Network adapter #1 Upload Speed");
        for (id, unit, value) in [
            ("/device/0/throughput/7", "B/s", Some(0.0)),
            ("/device/1/throughput/7", "B/s", Some(2048.0)),
            ("/lpc/nct6687d/0/fan/0", "RPM", Some(1230.0)),
            ("/amdcpu/0/clock/0", "MHz", Some(99.9942551)),
            ("/amdcpu/0/power/0", "W", None),
            ("/amdcpu/0/load/0", "%", Some(13.0900002)),
            ("/memory/dimm/0/timing/20", "ns", Some(0.416000009)),
            ("/intelcpu/0/temperature/0", "°C", Some(40.0)),
            ("/vram/data/2", "B", Some(13674287100.0)),
            ("/ram/data/1", "B", Some(12.25 * 1073741824.0)),
            ("/device/0/data/2", "B", Some(0.025 * 1073741824.0)),
            ("/device/1/data/2", "B", Some(26_843_546.0)),
            ("/hdd/1/data/0", "B", Some(12.0 * 1073741824.0)),
            ("/gpu-amd/0/smalldata/1", "B", Some(32.0 * 1048576.0)),
        ] {
            let (_, found_unit, found_value) = &readings[id];
            assert_eq!((found_unit.as_str(), *found_value), (unit, value), "{id}");
        }
        tree["Children"].as_array_mut().unwrap().reverse();
        assert_eq!(parse(&tree), readings);
    }

    // Keep the server connected to exercise the read deadline, or close immediately to exercise EOF.
    fn respond(bytes: &'static [u8], hold_open: bool) -> (Result<FeedData, PollError>, Diagnostics) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let (done, finished) = mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; REQUEST.len()];
            socket.read_exact(&mut request).unwrap();
            assert_eq!(request, REQUEST);
            socket.write_all(bytes).unwrap();
            if hold_open {
                let _ = finished.recv();
            }
        });
        let mut diagnostics = Diagnostics::default();
        let result = poll_at(address, Instant::now() + DISCOVERY_HTTP_BUDGET, &mut diagnostics);
        drop(done);
        server.join().unwrap();
        (result, diagnostics)
    }

    #[test]
    fn reader_starting_after_its_http_deadline_does_not_open_a_connection() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut diag = Diagnostics::default();
        assert!(poll_at(listener.local_addr().unwrap(), Instant::now(), &mut diag).is_err());
        assert_eq!((diag.outcome, diag.timed_out), (Outcome::Connect, true));
        assert!(diag.http_us.is_some() && diag.parse_us.is_none());
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    }

    #[test]
    fn successful_http_and_invalid_json_both_measure_transport_and_parse() {
        let (data, success) = respond(b"HTTP/1.0 200 OK\r\nContent-Length: 15\r\n\r\n{\"Children\":[]}", true);
        assert!(data.unwrap().readings.is_empty());
        assert_eq!(success.outcome, Outcome::Ok);
        assert!(success.http_us.is_some() && success.parse_us.is_some());
        let (error, failed) = respond(b"HTTP/1.0 200 OK\r\nContent-Length: 1\r\n\r\n{", true);
        assert!(error.err().unwrap().starts_with("JSON parse:"));
        assert_eq!(failed.outcome, Outcome::Parse);
        assert!(failed.http_us.is_some() && failed.parse_us.is_some());
    }

    #[test]
    fn refresh_metadata_is_optional_and_scoped_to_each_sensor_tree() {
        use serde_json::json;

        let sensor = json!({"SensorId": "/amdcpu/0/temperature/0", "Text": "CPU Package", "Type": "Temperature", "RawValue": 52.5});
        let mut tree = json!({"Children": [sensor]});
        let mut diagnostics = Diagnostics::default();
        let mut read = |tree: &Value| {
            let readings = parse_tree(&serde_json::to_vec(tree).unwrap(), &mut diagnostics, &mut Sensors::new(SensorScope::Light)).unwrap();
            assert_eq!(readings.len(), 1);
            assert_eq!(readings[0].value, tree["Children"][0]["RawValue"].as_f64());
            serde_json::to_value(&diagnostics).unwrap().get("provider_refresh").cloned()
        };
        assert!(read(&tree).is_none()); // Unmodified LHM.
        let instance = "d563f583-cbba-4cf4-8b41-80d8327ae77f";
        let completed = 1_797_551_720_348_i64;
        let refresh = json!({"InstanceId": instance, "Sequence": 42, "CompletedAtUnixMs": completed});
        tree["Refresh"] = refresh.clone();
        let stamp = json!({"instance_id": instance, "sequence": 42, "completed_at_unix_ms": completed});
        assert_eq!(read(&tree).as_ref(), Some(&stamp));
        tree["Children"][0]["RawValue"] = Value::Null;
        assert_eq!(read(&tree).as_ref(), Some(&stamp)); // The update can contain a null sensor.
        tree["Refresh"] = Value::Null; // Overlap with an LHM update or tree change.
        assert!(read(&tree).is_none());
        tree["Children"][0]["RawValue"] = json!(52.5);
        for (field, invalid) in [
            ("InstanceId", json!("invalid")),
            ("InstanceId", json!("00000000-0000-0000-0000-000000000000")),
            ("Sequence", json!(0)),
            ("Sequence", json!("42")),
            ("Sequence", json!(u64::MAX)),
            ("CompletedAtUnixMs", Value::Null),
            ("CompletedAtUnixMs", json!(i64::MAX)),
        ] {
            tree["Refresh"] = refresh.clone();
            tree["Refresh"][field] = invalid;
            assert!(read(&tree).is_none(), "{field}");
        }
    }

    #[test]
    fn response_timeouts_are_distinct_from_status_errors_and_early_eof_at_the_same_stage() {
        let (status, headers) = respond(b"HTTP/1.0 403 Forbidden\r\n\r\n", true);
        assert!(status.err().unwrap().contains("HTTP status 403"));
        assert_eq!(headers.outcome, Outcome::ReadHeaders);
        assert!(serde_json::to_value(headers).unwrap().get("timed_out").is_none());
        let partial_body: &[u8] = b"HTTP/1.0 200 OK\r\nContent-Length: 50\r\n\r\n{";
        let (error, body) = respond(partial_body, false);
        assert!(error.err().unwrap().contains("body shorter than Content-Length"));
        assert_eq!((body.outcome, body.timed_out), (Outcome::ReadBody, false));
        for (partial, stage) in [(b"HTTP/1.0".as_slice(), Outcome::ReadHeaders), (partial_body, Outcome::ReadBody)] {
            let (error, diag) = respond(partial, true);
            assert!(error.is_err());
            assert_eq!(diag.outcome, stage);
            assert!(diag.http_us.is_some() && diag.parse_us.is_none());
            assert_eq!(serde_json::to_value(diag).unwrap()["timed_out"], true);
        }
    }
}
