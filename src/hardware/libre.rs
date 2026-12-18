use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::temperatures::{CpuTemperature, Temperature};
use super::{FeedData, MAX_INPUT, PollError, Reading, label};

pub(crate) const HTTP_BUDGET: Duration = Duration::from_millis(200);
const HEADERS: usize = 8192;
const REQUEST: &[u8] = b"GET /data.json HTTP/1.0\r\nHost: 127.0.0.1:8085\r\nConnection: close\r\n\r\n";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Outcome {
    #[default]
    Ok,
    Connect,
    WriteRequest,
    ReadHeaders,
    ReadBody,
    Parse,
    CollectorDeadline,
    QueueFull,
    ReaderDisconnected,
    ReaderUnavailable,
}

/// Only the UTC dispatch anchor uses wall time. Each duration comes from the local monotonic clock.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Diagnostics {
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_at_unix_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_late_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader_wait_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_us: Option<u64>,
}

pub(super) fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

pub(super) fn feed() -> Option<FeedData> {
    poll(&mut Diagnostics::default()).ok()
}

pub(super) fn poll(diagnostics: &mut Diagnostics) -> Result<FeedData, PollError> {
    poll_at(SocketAddr::from((Ipv4Addr::LOCALHOST, 8085)), HTTP_BUDGET, diagnostics)
}

fn poll_at(addr: SocketAddr, timeout: Duration, diagnostics: &mut Diagnostics) -> Result<FeedData, PollError> {
    let started = Instant::now();
    let response = read_response(addr, started + timeout, &mut diagnostics.outcome);
    let received = Instant::now();
    diagnostics.http_us = Some(micros(received - started));
    let (bytes, start) = response.map_err(|e| format!("HTTP {:?}: {e}", diagnostics.outcome))?;
    diagnostics.outcome = Outcome::Parse;
    let readings = parse_tree(&bytes[start..]);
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

pub(super) fn parse(data: &[u8]) -> Option<Vec<Reading>> {
    parse_tree(data).ok()
}

fn parse_tree(data: &[u8]) -> Result<Vec<Reading>, PollError> {
    let tree: Value = serde_json::from_slice(data).map_err(|e| format!("JSON parse: {e}"))?;
    tree["Children"].as_array().ok_or("JSON parse: sensor tree lacks a Children array")?;
    let mut out = Vec::new();
    visit(&tree, &mut out);
    Ok(out)
}

fn visit(node: &Value, out: &mut Vec<Reading>) {
    if let Some(reading) = sensor(node) {
        out.push(reading);
    }
    for child in node["Children"].as_array().into_iter().flatten() {
        visit(child, out);
    }
}

fn sensor(node: &Value) -> Option<Reading> {
    let id = node["SensorId"].as_str()?;
    let name = label(node["Text"].as_str()?);
    let mut path = id.strip_prefix('/')?.split('/');
    let hw = path.next()?;
    let dimm = hw == "memory" && path.next()? == "dimm";
    if !dimm && !matches!(hw, "amdcpu" | "intelcpu") {
        return None;
    }
    let device = path.next()?.parse::<u32>().ok()?;
    let kind = path.next()?;
    let index = path.next()?.parse::<u32>().ok()?;
    if path.next().is_some() || id.len() > 96 {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let cpu_temp = CpuTemperature::named(&lower);
    let unit = match (kind, node["Type"].as_str()?) {
        ("temperature", "Temperature") if dimm && index == 0 => "°C",
        ("temperature", "Temperature")
            if !dimm && (cpu_temp.is_some() || ["package", "tctl", "tdie", "ccd"].iter().any(|word| lower.contains(word))) =>
        {
            "°C"
        }
        // Amd17Cpu assigns voltage indices 0 and 1 to core and SoC SVI telemetry. Higher indices can be
        // per-core VIDs. IntelCpu reports MSR-derived voltage requests. A display rename cannot turn one into a measured rail.
        ("voltage", "Voltage") if hw == "amdcpu" && index <= 1 && lower.contains("svi") && !lower.contains("vid") => "V",
        _ => return None,
    };
    let raw = &node["RawValue"];
    let value = raw.as_f64().or_else(|| {
        let raw = raw.as_str()?.trim();
        let (number, scale) = if unit == "V"
            && let Some(mv) = raw.strip_suffix("mV")
        {
            (mv, 0.001)
        } else {
            (raw.strip_suffix(unit).unwrap_or(raw), 1.0)
        };
        Some(number.trim().replace(',', ".").parse::<f64>().ok()? * scale)
    });
    let prefix = if dimm { format!("DIMM #{device}") } else { format!("CPU #{device}") };
    let display = if name.is_empty() || name == prefix { prefix } else { format!("{prefix} {name}") };
    let mut reading = Reading::new(id.to_owned(), display, unit, value);
    if unit == "°C" {
        reading.temperature = if dimm {
            Some(Temperature::Dimm { index: device.into(), label: format!("#{device}"), spd_hub: false })
        } else {
            cpu_temp.map(|metric| Temperature::Cpu(device, metric))
        };
    }
    Some(reading)
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    use super::*;

    // Hold the socket open after writing so a Content-Length success and an unfinished body exercise different paths.
    fn respond(bytes: &'static [u8], timeout: Duration) -> (Result<FeedData, PollError>, Diagnostics) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let (done, finished) = mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; REQUEST.len()];
            socket.read_exact(&mut request).unwrap();
            assert_eq!(request, REQUEST);
            socket.write_all(bytes).unwrap();
            let _ = finished.recv();
        });
        let mut diagnostics = Diagnostics::default();
        let result = poll_at(address, timeout, &mut diagnostics);
        drop(done);
        server.join().unwrap();
        (result, diagnostics)
    }

    #[test]
    fn successful_http_and_invalid_json_both_measure_transport_and_parse() {
        let (data, success) = respond(b"HTTP/1.0 200 OK\r\nContent-Length: 15\r\n\r\n{\"Children\":[]}", HTTP_BUDGET);
        assert!(data.unwrap().readings.is_empty());
        assert_eq!(success.outcome, Outcome::Ok);
        assert!(success.http_us.is_some() && success.parse_us.is_some());
        let (error, failed) = respond(b"HTTP/1.0 200 OK\r\nContent-Length: 1\r\n\r\n{", HTTP_BUDGET);
        assert!(error.err().unwrap().starts_with("JSON parse:"));
        assert_eq!(failed.outcome, Outcome::Parse);
        assert!(failed.http_us.is_some() && failed.parse_us.is_some());
    }

    #[test]
    fn http_status_and_body_timeout_keep_the_failure_stage_without_a_parse_duration() {
        let (status, headers) = respond(b"HTTP/1.0 403 Forbidden\r\n\r\n", HTTP_BUDGET);
        assert!(status.err().unwrap().contains("HTTP status 403"));
        assert_eq!(headers.outcome, Outcome::ReadHeaders);
        assert!(headers.http_us.is_some() && headers.parse_us.is_none());
        let (timeout, body) = respond(b"HTTP/1.0 200 OK\r\nContent-Length: 50\r\n\r\n{", HTTP_BUDGET);
        assert!(timeout.is_err());
        assert_eq!(body.outcome, Outcome::ReadBody);
        assert!(body.http_us.is_some() && body.parse_us.is_none());
    }
}
