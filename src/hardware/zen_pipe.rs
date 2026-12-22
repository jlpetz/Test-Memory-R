use std::time::{Duration, Instant};

use serde_json::Value;

use super::integrations::SensorScope;
use super::pipe::Client;
use super::poll::{Diagnostics, Outcome, micros};
use super::{FeedData, Integrations, MAX_INPUT, PollError, label, zen};

const GROUPS: &str = "dimm,power_table,sensors";
const PREVIEW: &[u8] = b"PREVIEW dimm,power_table,sensors";

#[derive(Clone, Copy)]
enum Catalog {
    Legacy,
    Offered,
    Negotiated(i64),
}

pub(super) struct Reader<'a> {
    client: Client<'a>,
    want_timings: bool,
    want_live: bool,
    scope: SensorScope,
    timings: Option<(String, Value)>,
    configure: String,
    instance: Option<String>,
    catalog: Catalog,
}

impl Reader<'static> {
    pub(super) fn new(settings: &Integrations) -> Self {
        Self::with_client(settings, Client::new("ZenTimings.Snapshot", &["ZenTimings.exe"]))
    }
}

impl<'a> Reader<'a> {
    fn with_client(settings: &Integrations, client: Client<'a>) -> Self {
        Self {
            client,
            want_timings: settings.zen_timings,
            want_live: settings.zen_sensors,
            scope: settings.sensor_scope,
            timings: None,
            instance: None,
            catalog: Catalog::Legacy,
            configure: format!("CONFIGURE {} {GROUPS}", settings.zen_expected_period().as_millis()),
        }
    }

    fn request(client: &mut Client<'_>, command: &[u8], deadline: Instant, diagnostics: &mut Diagnostics) -> Result<Value, PollError> {
        diagnostics.provider_error = None;
        let start = Instant::now();
        let bytes = client.request(command, MAX_INPUT, deadline, &mut diagnostics.outcome);
        *diagnostics.pipe_us.get_or_insert(0) += micros(start.elapsed());
        let bytes = bytes.map_err(|e| {
            diagnostics.timed_out = e.kind() == std::io::ErrorKind::TimedOut;
            diagnostics.os_error = e.raw_os_error();
            format!("named pipe {:?}: {e}", diagnostics.outcome)
        })?;
        diagnostics.outcome = Outcome::Parse;
        let start = Instant::now();
        let doc = serde_json::from_slice::<Value>(&bytes);
        *diagnostics.parse_us.get_or_insert(0) += micros(start.elapsed());
        let doc = doc.map_err(|e| format!("invalid pipe JSON at line {}, column {}", e.line(), e.column()))?;
        diagnostics.outcome = Outcome::Validate;
        if let Some(error) = doc.get("error").and_then(Value::as_str) {
            let error = label(error);
            diagnostics.provider_error = Some(error.clone());
            return Err(format!("ZenTimings: {error}").into());
        }
        Ok(doc)
    }

    fn timings(&mut self, end: Instant, diagnostics: &mut Diagnostics) -> Result<(), PollError> {
        let mut doc = Self::request(&mut self.client, b"TIMINGS", end, diagnostics)?;
        if !zen::supported(&doc) || !zen::shareable(&doc) {
            return Err("unsupported or non-shareable TIMINGS snapshot".into());
        }
        let line = zen::timing_line(&doc)?;
        // Only the one-shot applied timings belong in the header; sensor batches have their own timestamp and rows.
        if let Some(fields) = doc.as_object_mut() {
            fields.remove("readings");
        }
        self.timings = Some((line, doc));
        diagnostics.outcome = Outcome::Ok;
        Ok(())
    }

    fn live(&mut self, preview: bool, startup: bool, end: Instant, diag: &mut Diagnostics) -> Result<FeedData, PollError> {
        if !self.client.connected() {
            self.instance = None;
        }
        let configuring = !preview && self.instance.is_none();
        if configuring {
            let reply = Self::request(&mut self.client, self.configure.as_bytes(), end, diag)?;
            let instance = reply["instance_id"].as_str().ok_or("CONFIGURE has no instance ID")?;
            let guid = windows::core::GUID::try_from(instance).map_err(|_| "invalid CONFIGURE instance ID")?;
            if guid == windows::core::GUID::zeroed() || interval(&reply).is_none() {
                return Err("invalid CONFIGURE acknowledgement".into());
            }
            self.instance = Some(instance.to_ascii_lowercase());
            self.catalog = if reply["capabilities_live"] == true { Catalog::Offered } else { Catalog::Legacy };
        }
        let discovering = !preview && startup && matches!(self.catalog, Catalog::Offered);
        if discovering {
            match Self::request(&mut self.client, b"CAPABILITIES LIVE", end, diag) {
                Ok(directory) => self.catalog = Catalog::Negotiated(catalog_revision(&directory, self.instance.as_deref())?),
                Err(_) if diag.provider_error.as_deref() == Some("awaiting_refresh") => {}
                Err(reason) => {
                    if diag.provider_error.as_deref() == Some("configure_first") {
                        self.instance = None;
                    }
                    return Err(reason);
                }
            }
        }
        let response = Self::request(&mut self.client, if preview { PREVIEW } else { b"LATEST" }, end, diag);
        let (reply, catalog) = match response {
            Err(_) if (configuring || discovering) && startup && diag.provider_error.as_deref() == Some("awaiting_refresh") => {
                // The optional warm preview dates an already completed pass. Never wait beyond ordinary discovery or force a refresh.
                (Self::request(&mut self.client, PREVIEW, end, diag)?, Catalog::Legacy)
            }
            Err(reason) => {
                if diag.provider_error.as_deref() == Some("configure_first") {
                    self.instance = None;
                }
                return Err(reason);
            }
            Ok(reply) => (reply, if preview { Catalog::Legacy } else { self.catalog }),
        };
        let start = Instant::now();
        let negotiated = match catalog {
            Catalog::Negotiated(revision) => Some(revision),
            _ => None,
        };
        let result = live_reply(&reply, self.instance.as_deref(), negotiated, self.scope, diag);
        *diag.parse_us.get_or_insert(0) += micros(start.elapsed());
        result
    }

    pub(super) fn poll(
        &mut self, startup: bool, live_needed: bool, preview: bool, end: Instant, diag: &mut Diagnostics,
    ) -> Result<FeedData, PollError> {
        let want_live = live_needed && self.want_live;
        let timing_result = if startup && self.want_timings && self.timings.is_none() { self.timings(end, diag) } else { Ok(()) };
        if let Err(reason) = timing_result
            && (!want_live || !self.client.connected())
        {
            return Err(reason);
        }
        let timings = if startup { self.timings.clone() } else { None };
        if want_live {
            match self.live(preview, startup, end, diag) {
                Ok(data) => return Ok(FeedData { timings, ..data }),
                Err(e) if timings.is_none() => return Err(e),
                Err(_) => {}
            }
        }
        Ok(FeedData { timings, readings: Vec::new(), sampled_at_unix_ms: None, fresh: true })
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        if self.instance.is_some() && self.client.connected() {
            // Executed by the background reader. EOF also releases the subscription if the provider has already gone away.
            let _ = self.client.request(b"RELEASE", MAX_INPUT, Instant::now() + Duration::from_millis(100), &mut Outcome::WriteRequest);
        }
    }
}

fn interval(reply: &Value) -> Option<u64> {
    reply["interval_ms"].as_u64().filter(|v| (1..=60_000).contains(v))
}

fn catalog_revision(directory: &Value, instance: Option<&str>) -> Result<i64, PollError> {
    let stamp = zen::refresh(&directory["refresh"]).ok_or("invalid ZenTimings live catalog refresh")?;
    if !zen::supported(directory) || instance != Some(stamp.instance_id.as_str()) {
        return Err("unrecognized ZenTimings live catalog or provider instance".into());
    }
    let revision =
        directory["catalog_revision"].as_i64().filter(|r| (1..=stamp.sequence).contains(r)).ok_or("invalid live catalog revision")?;
    let channels = directory["channels"].as_array().ok_or("missing live catalog channels")?;
    if !channels.iter().all(|c| {
        c["id"].as_str().is_some_and(|id| !id.is_empty())
            && c["label"].is_string()
            && (c["unit"].is_string() || c["unit"].is_null())
            && c["pointer"].as_str().is_some_and(|p| p.starts_with("/readings/"))
    }) {
        return Err("invalid live catalog descriptor".into());
    }
    // Directory pointers locate a value only in the discovery snapshot. Later samples may reorder or gain DIMMs.
    // zen::readings matches each supported value by its semantic key and the module's own ID on every pass.
    Ok(revision)
}

fn live_reply(
    reply: &Value, instance: Option<&str>, discovered: Option<i64>, scope: SensorScope, diag: &mut Diagnostics,
) -> Result<FeedData, PollError> {
    let stamp = zen::refresh(&reply["refresh"]).ok_or("invalid live hardware refresh metadata")?;
    if instance.is_some_and(|id| id != stamp.instance_id) {
        return Err("live hardware refresh came from a different configured instance".into());
    }
    if let Some(first) = discovered
        && !reply["catalog_revision"].as_i64().is_some_and(|r| (first..=stamp.sequence).contains(&r))
    {
        return Err("live batch has an invalid catalog revision".into());
    }
    let doc = &reply["snapshot"];
    if let Some(inner) = doc.get("refresh")
        && zen::refresh(inner).as_ref() != Some(&stamp)
    {
        return Err("live envelope and snapshot have different hardware refresh stamps".into());
    }
    diag.provider_interval_ms = Some(interval(reply).ok_or("invalid live hardware refresh interval")?);
    // Earlier pipe providers supplied the stamp only on the outer envelope. A file has the same stamp inside the snapshot.
    diag.provider_refresh = Some(stamp);
    let sampled = zen::sampled_at(doc, chrono::Utc::now(), diag)?;
    Ok(FeedData { readings: zen::readings(doc, scope), sampled_at_unix_ms: Some(sampled), fresh: true, timings: None })
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{Read, Write};

    use serde_json::json;

    use super::*;
    use crate::hardware::pipe::tests::{accept, exe, listen};
    use crate::hardware::poll::RefreshSource;

    const INSTANCE: &str = "d563f583-cbba-4cf4-8b41-80d8327ae77f";
    const CONFIG: &str = "CONFIGURE 2000 dimm,power_table,sensors";

    fn timings() -> Value {
        json!({"schema":"zentimings.snapshot","schema_version":"1.1","export":{"serial_numbers":"omitted","raw_dumps":"omitted"},
            "config":{"timings":{"per_dct":[{"dct":0,"timings":{"CL":18}},{"dct":1,"timings":{"CL":18}}]}}})
    }

    fn batch(seq: i64) -> Value {
        let stamp = json!({"instance_id":INSTANCE, "sequence":seq, "completed_at_unix_ms":chrono::Utc::now().timestamp_millis()});
        json!({"interval_ms":2000, "refresh":stamp, "snapshot":{"schema":"zentimings.snapshot","schema_version":"1.1","refresh":stamp,
            "readings":{"cpu_tdie_c":63.5, "stale":false}}})
    }

    fn serve(server: &mut File, script: Vec<(&str, Value)>) {
        accept(server);
        for (expected, reply) in script {
            let mut len = [0; 4];
            server.read_exact(&mut len).unwrap();
            let size = u32::from_le_bytes(len) as usize;
            assert!(size <= 256);
            let mut request = vec![0; size];
            server.read_exact(&mut request).unwrap();
            assert_eq!(request, expected.as_bytes());
            let bytes = serde_json::to_vec(&reply).unwrap();
            server.write_all(&(bytes.len() as u32).to_le_bytes()).unwrap();
            server.write_all(&bytes).unwrap();
        }
    }

    fn compact_config() -> Value {
        json!({"instance_id": INSTANCE, "interval_ms": 2000, "capabilities_live": true})
    }

    fn directory(seq: i64) -> Value {
        json!({"schema":"zentimings.snapshot", "schema_version":"1.1", "refresh":batch(seq)["refresh"], "catalog_revision":seq,
            "channels":[{"id":"dimm/spd-50/dimm_temp_c","label":"A2 DIMM","unit":"°C","pointer":"/readings/dimm/0/dimm_temp_c"},
                {"id":"chip/board/0","label":"Board","unit":"°C","pointer":"/readings/sensors/items/0/value"}]})
    }

    fn dimm_batch(seq: i64, revision: i64, dimms: &[(&str, u64, f64)]) -> Value {
        let mut out = batch(seq);
        out["catalog_revision"] = json!(revision);
        out["snapshot"]["readings"]["dimm"] = json!(
            dimms
                .iter()
                .map(|(id, index, temp)| {
                    json!({"id":id,"module_index":index,"slot":format!("slot{index}"),"dimm_temp_c":temp,"vdd_mv":1300})
                })
                .collect::<Vec<_>>()
        );
        out["snapshot"]["readings"]["sensors"] = json!({"items":[{"id":"chip/board/0","unit":"°C","value":99.5}]});
        out
    }

    #[test]
    fn discovery_once_and_compact_latest_route_supported_values_by_module_identity() {
        let prefix = "TMR.Test.Zen.Compact";
        let (_, mut server) = listen(prefix);
        let worker = std::thread::spawn(move || {
            serve(&mut server, vec![
                ("CONFIGURE 1750 dimm,power_table,sensors", compact_config()),
                ("CAPABILITIES LIVE", directory(10)),
                ("LATEST", dimm_batch(10, 10, &[("dimm/spd-50", 0, 40.0)])),
                ("LATEST", dimm_batch(11, 10, &[("dimm/spd-51", 1, 44.0), ("dimm/spd-50", 0, 41.0)])),
                ("LATEST", dimm_batch(12, 12, &[("dimm/spd-51", 1, 45.0)])),
                ("LATEST", dimm_batch(13, 12, &[("dimm/spd-50", 0, 43.0)])),
                ("RELEASE", json!({"ok":true})),
            ]);
        });
        let executable = exe();
        let names = [executable.as_str()];
        let settings = Integrations {
            zen_timings: false,
            zen_transport: super::super::ZenTransport::NamedPipe,
            zen_interval_ms: Some(1750),
            sensor_scope: SensorScope::Full,
            ..Default::default()
        };
        let mut reader = Reader::with_client(&settings, Client::new(prefix, &names));
        let end = Instant::now() + Duration::from_secs(3);
        for (startup, first, second) in
            [(true, Some(40.0), None), (true, Some(41.0), Some(44.0)), (false, None, Some(45.0)), (false, Some(43.0), None)]
        {
            let data = reader.poll(startup, true, false, end, &mut Diagnostics::default()).unwrap();
            let value = |id: &str| data.readings.iter().find(|r| r.id == id).and_then(|r| r.value);
            assert_eq!(value("dimm/spd-50/dimm_temp_c"), first);
            assert_eq!(value("dimm/spd-51/dimm_temp_c"), second);
            assert_eq!(value("cpu/tdie"), Some(63.5));
            assert_eq!(value("chip/board/0"), Some(99.5));
            let rail = data.readings.iter().find(|r| r.id.ends_with("/vdd_mv")).unwrap();
            assert_eq!((rail.unit.as_str(), rail.value), ("V", Some(1.3)));
            let temperature = data.readings.iter().find(|r| r.id.ends_with("/dimm_temp_c")).unwrap();
            assert!(matches!(temperature.temperature, Some(super::super::temperatures::Temperature::Dimm { .. })));
        }
        drop(reader);
        worker.join().unwrap();
    }

    #[test]
    fn cold_opportunistic_preview_and_runtime_reconnect_keep_full_latest_without_rediscovery() {
        let prefix = "TMR.Test.Zen.ColdCatalog";
        let (_, mut server) = listen(prefix);
        let first = std::thread::spawn(move || {
            serve(&mut server, vec![
                (CONFIG, compact_config()),
                ("CAPABILITIES LIVE", json!({"error":"awaiting_refresh"})),
                ("LATEST", json!({"error":"awaiting_refresh"})),
                (std::str::from_utf8(PREVIEW).unwrap(), batch(14)),
                ("LATEST", batch(15)),
            ]);
        });
        let executable = exe();
        let names = [executable.as_str()];
        let settings = Integrations { zen_timings: false, ..Default::default() };
        let mut reader = Reader::with_client(&settings, Client::new(prefix, &names));
        let end = Instant::now() + Duration::from_secs(5);
        for phase in [true, false] {
            assert_eq!(reader.poll(phase, true, false, end, &mut Diagnostics::default()).unwrap().readings[0].value, Some(63.5));
        }
        first.join().unwrap();
        assert!(reader.poll(false, true, false, end, &mut Diagnostics::default()).is_err());
        let (_, mut server) = listen(prefix);
        let second = std::thread::spawn(move || {
            serve(&mut server, vec![(CONFIG, compact_config()), ("LATEST", batch(16)), ("RELEASE", json!({"ok":true}))])
        });
        assert_eq!(reader.poll(false, true, false, end, &mut Diagnostics::default()).unwrap().readings[0].value, Some(63.5));
        drop(reader);
        second.join().unwrap();
    }

    #[test]
    fn catalog_and_compact_reply_require_version_instance_and_completed_revision() {
        let mut doc = directory(10);
        assert!(catalog_revision(&doc, Some(INSTANCE)).is_ok());
        assert!(catalog_revision(&doc, None).is_err());
        doc["schema_version"] = json!("2.0");
        assert!(catalog_revision(&doc, Some(INSTANCE)).is_err());
        let mut doc = directory(10);
        doc["channels"][0]["pointer"] = json!("/config");
        assert!(catalog_revision(&doc, Some(INSTANCE)).is_err());
        let mut doc = directory(10);
        doc["catalog_revision"] = json!(11);
        assert!(catalog_revision(&doc, Some(INSTANCE)).is_err());
        for invalid in [Value::Null, json!(9), json!(11)] {
            let mut sample = batch(10);
            sample["catalog_revision"] = invalid;
            assert!(live_reply(&sample, Some(INSTANCE), Some(10), SensorScope::Light, &mut Diagnostics::default()).is_err());
        }
    }

    #[test]
    fn cold_discovery_can_negotiate_on_the_next_startup_poll() {
        let prefix = "TMR.Test.Zen.WarmingCatalog";
        let (_, mut server) = listen(prefix);
        let worker = std::thread::spawn(move || {
            serve(&mut server, vec![
                (CONFIG, compact_config()),
                ("CAPABILITIES LIVE", json!({"error":"awaiting_refresh"})),
                ("LATEST", json!({"error":"awaiting_refresh"})),
                (std::str::from_utf8(PREVIEW).unwrap(), json!({"error":"awaiting_refresh"})),
                ("CAPABILITIES LIVE", directory(6)),
                ("LATEST", dimm_batch(6, 6, &[("dimm/spd-50", 0, 40.0)])),
                ("LATEST", dimm_batch(7, 6, &[("dimm/spd-50", 0, 42.0)])),
                ("RELEASE", json!({"ok":true})),
            ]);
        });
        let executable = exe();
        let names = [executable.as_str()];
        let settings = Integrations { zen_timings: false, ..Default::default() };
        let mut reader = Reader::with_client(&settings, Client::new(prefix, &names));
        let end = Instant::now() + Duration::from_secs(5);
        let mut cold = Diagnostics::default();
        assert!(reader.poll(true, true, false, end, &mut cold).is_err());
        assert_eq!(cold.provider_error.as_deref(), Some("awaiting_refresh"));
        for (phase, seq) in [(true, 6), (false, 7)] {
            let mut diag = Diagnostics::default();
            reader.poll(phase, true, false, end, &mut diag).unwrap();
            assert_eq!(diag.provider_refresh.unwrap().sequence, seq);
        }
        drop(reader);
        worker.join().unwrap();
    }

    #[test]
    fn one_pipe_session_captures_timings_once_and_reuses_its_subscription() {
        let prefix = "TMR.Test.Zen.Session";
        let (_, mut server) = listen(prefix);
        let worker = std::thread::spawn(move || {
            serve(&mut server, vec![
                ("TIMINGS", timings()),
                (CONFIG, json!({"instance_id":INSTANCE,"interval_ms":2000})),
                ("LATEST", json!({"error":"awaiting_refresh"})),
                (std::str::from_utf8(PREVIEW).unwrap(), json!({"error":"awaiting_refresh"})),
                ("LATEST", batch(10)),
                ("LATEST", batch(11)),
                ("RELEASE", json!({"ok":true})),
            ]);
        });
        let executable = exe();
        let names = [executable.as_str()];
        let mut reader = Reader::with_client(&Integrations::default(), Client::new(prefix, &names));
        let end = Instant::now() + Duration::from_secs(5);
        let mut diag = Diagnostics::default();
        let cold = reader.poll(true, true, false, end, &mut diag).unwrap();
        assert_eq!(cold.timings.unwrap().1["config"]["timings"]["per_dct"], timings()["config"]["timings"]["per_dct"]);
        assert!(cold.readings.is_empty());
        assert_eq!(diag.provider_error.as_deref(), Some("awaiting_refresh"));
        for (startup, seq) in [(true, 10), (false, 11)] {
            let mut diag = Diagnostics::default();
            let data = reader.poll(startup, true, false, end, &mut diag).unwrap();
            assert_eq!(data.timings.is_some(), startup);
            assert_eq!(diag.refresh_source, Some(RefreshSource::HardwareRefresh));
            assert_eq!(diag.provider_refresh.unwrap().sequence, seq);
            assert_eq!(diag.provider_interval_ms, Some(2000));
            assert!(diag.file_us.is_none() && diag.pipe_us.is_some() && diag.parse_us.is_some());
            assert_eq!(data.readings[0].value, Some(63.5));
        }
        drop(reader);
        worker.join().unwrap();
    }

    #[test]
    fn timings_only_and_idle_preview_do_not_change_provider_configuration() {
        for (prefix, sensors) in [("TMR.Test.Zen.Timings", false), ("TMR.Test.Zen.Preview", true)] {
            let (_, mut server) = listen(prefix);
            let worker = std::thread::spawn(move || {
                let mut script = vec![("TIMINGS", timings())];
                if sensors {
                    script.push((std::str::from_utf8(PREVIEW).unwrap(), batch(8)));
                }
                serve(&mut server, script);
                let mut byte = [0; 1];
                assert_eq!(server.read(&mut byte).unwrap_or_default(), 0);
            });
            let executable = exe();
            let names = [executable.as_str()];
            let settings = Integrations { zen_sensors: sensors, ..Default::default() };
            let mut reader = Reader::with_client(&settings, Client::new(prefix, &names));
            let data = reader.poll(true, true, sensors, Instant::now() + Duration::from_secs(3), &mut Diagnostics::default()).unwrap();
            assert!(data.timings.is_some());
            assert_eq!(data.readings.is_empty(), !sensors);
            drop(reader);
            worker.join().unwrap();
        }
    }

    #[test]
    fn pipe_reconnect_configures_the_new_session_without_fetching_applied_timings_again() {
        let prefix = "TMR.Test.Zen.Reconnect";
        let (_, mut server) = listen(prefix);
        let first = std::thread::spawn(move || {
            serve(&mut server, vec![
                ("TIMINGS", timings()),
                (CONFIG, json!({"instance_id":INSTANCE,"interval_ms":2000})),
                ("LATEST", batch(12)),
            ])
        });
        let executable = exe();
        let names = [executable.as_str()];
        let mut reader = Reader::with_client(&Integrations::default(), Client::new(prefix, &names));
        let end = Instant::now() + Duration::from_secs(5);
        reader.poll(true, true, false, end, &mut Diagnostics::default()).unwrap();
        first.join().unwrap();
        assert!(reader.poll(false, true, false, end, &mut Diagnostics::default()).is_err());
        let (_, mut server) = listen(prefix);
        let second = std::thread::spawn(move || {
            serve(&mut server, vec![
                (CONFIG, json!({"instance_id":INSTANCE,"interval_ms":2000})),
                ("LATEST", batch(13)),
                ("RELEASE", json!({"ok":true})),
            ])
        });
        let mut diag = Diagnostics::default();
        assert_eq!(reader.poll(false, true, false, end, &mut diag).unwrap().readings[0].value, Some(63.5));
        drop(reader);
        second.join().unwrap();
    }

    #[test]
    fn stamped_live_replies_accept_the_older_envelope_and_reject_stale_or_mismatched_batches() {
        let mut reply = batch(1);
        reply["snapshot"].as_object_mut().unwrap().remove("refresh");
        reply["snapshot"]["schema_version"] = json!("1.0");
        assert!(live_reply(&reply, Some(INSTANCE), None, SensorScope::Light, &mut Diagnostics::default()).is_ok());
        assert!(live_reply(&reply, Some("different-instance"), None, SensorScope::Light, &mut Diagnostics::default()).is_err());
        reply["refresh"]["completed_at_unix_ms"] = json!(0);
        assert!(live_reply(&reply, Some(INSTANCE), None, SensorScope::Light, &mut Diagnostics::default()).is_err());
        let mut reply = batch(3);
        reply["snapshot"]["refresh"]["sequence"] = json!(2);
        assert!(live_reply(&reply, Some(INSTANCE), None, SensorScope::Light, &mut Diagnostics::default()).is_err());
    }
}
