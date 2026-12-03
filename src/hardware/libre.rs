use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::temperatures::{CpuTemperature, Temperature};
use super::{FeedData, MAX_INPUT, Reading, label};

const TIMEOUT: Duration = Duration::from_millis(200);
const HEADERS: usize = 8192;

pub(super) fn feed() -> Option<FeedData> {
    Some(FeedData { readings: poll()?, sampled_at_unix_ms: None, fresh: true, timings: None })
}

fn poll() -> Option<Vec<Reading>> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 8085));
    let deadline = Instant::now() + TIMEOUT;
    let mut stream = TcpStream::connect_timeout(&addr, TIMEOUT).ok()?;
    stream.set_write_timeout(Some(deadline.checked_duration_since(Instant::now())?)).ok()?;
    stream.write_all(b"GET /data.json HTTP/1.0\r\nHost: 127.0.0.1:8085\r\nConnection: close\r\n\r\n").ok()?;
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    // The tagged server sets Content-Length. Requesting HTTP/1.0 also permits a close-delimited reply.
    let mut body = None;
    loop {
        stream.set_read_timeout(Some(deadline.checked_duration_since(Instant::now())?)).ok()?;
        let n = stream.read(&mut chunk).ok()?;
        if bytes.len() + n > MAX_INPUT + HEADERS {
            return None;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if body.is_none() {
            if let Some(at) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                if at + 4 > HEADERS {
                    return None;
                }
                body = Some((at + 4, length(&bytes[..at])?));
            } else if bytes.len() >= HEADERS || n == 0 {
                return None;
            }
        }
        if let Some((start, size)) = body {
            let data = &bytes[start..];
            if data.len() > MAX_INPUT || size.is_some_and(|size| data.len() > size) {
                return None;
            }
            if size == Some(data.len()) || (size.is_none() && n == 0) {
                return parse(data);
            }
        }
        if n == 0 {
            return None;
        }
    }
}

fn length(header: &[u8]) -> Option<Option<usize>> {
    let mut lines = std::str::from_utf8(header).ok()?.lines();
    let mut status = lines.next()?.split_ascii_whitespace();
    if !matches!(status.next(), Some("HTTP/1.0" | "HTTP/1.1")) || status.next() != Some("200") {
        return None;
    }
    let mut size = None;
    for line in lines {
        let (k, v) = line.split_once(':')?;
        if k.eq_ignore_ascii_case("Content-Length") {
            let n = v.trim().parse().ok()?;
            if n > MAX_INPUT || size.replace(n).is_some() {
                return None;
            }
        }
        if k.eq_ignore_ascii_case("Transfer-Encoding") {
            return None;
        }
    }
    Some(size)
}

pub(super) fn parse(data: &[u8]) -> Option<Vec<Reading>> {
    let tree: Value = serde_json::from_slice(data).ok()?;
    tree["Children"].as_array()?;
    let mut out = Vec::new();
    visit(&tree, &mut out);
    Some(out)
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
