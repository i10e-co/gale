//! Explicit, offline-to-loopback OTLP/HTTP export. No background sender or retries.
use crate::trace::{Event, Session};
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};

fn attribute(key: &str, value: &str) -> Value {
    json!({"key":key,"value":{"stringValue":value}})
}
fn resource(event: &Event, session: &Session) -> Value {
    let s = &event.signal;
    let observed = event.received_ms.saturating_mul(1_000_000);
    let end = if s.time_unix_ms == 0 { observed } else { s.time_unix_ms.saturating_mul(1_000_000) };
    let start = end.saturating_sub(s.duration_ns);
    let mut attrs = vec![];
    if !s.source.is_empty() {
        attrs.push(attribute("code.file.path", &s.source));
        attrs.push(json!({"key":"code.line.number","value":{"intValue":s.line.to_string()}}));
    }
    if !s.code.is_empty() {
        attrs.push(attribute("error.type", &s.code));
    }
    let mut attributes = vec![attribute("service.name", &s.service)];
    if let Some(source) = &session.source {
        attributes.push(attribute("service.version", &source.revision));
    }
    let mut result = json!({"resource":{"attributes":attributes}});
    let scope = json!({"name":"gale.local"});
    match s.kind.as_str() {
        "span" => {
            let kind = match s.role.as_str() {
                "server" => 2,
                "client" => 3,
                "producer" => 4,
                "consumer" => 5,
                _ => 1,
            };
            let mut span = json!({"name":s.name,"traceId":s.trace,"spanId":s.span,"kind":kind,"startTimeUnixNano":start.to_string(),"endTimeUnixNano":end.to_string(),"attributes":attrs,"status":{"code":if s.failed{2}else{0}}});
            if !s.parent.is_empty() {
                span["parentSpanId"] = json!(s.parent);
            }
            if !s.link.is_empty() {
                span["links"] = json!([{"traceId":&s.link[3..35],"spanId":&s.link[36..52]}]);
            }
            if s.failed && !s.code.is_empty() {
                span["events"] = json!([{"name":"exception","timeUnixNano":end.to_string(),"attributes":[attribute("exception.type",&s.code)]}]);
            }
            result["scopeSpans"] = json!([{"scope":scope,"spans":[span]}]);
        }
        "log" => {
            for (i, cause) in s.causes.iter().enumerate() {
                attrs.push(attribute(&format!("gale.cause.{i}"), cause));
            }
            let log = json!({"traceId":s.trace,"spanId":s.span,"observedTimeUnixNano":observed.to_string(),"timeUnixNano":end.to_string(),"severityNumber":if s.failed{17}else{5+4*s.level},"body":{"stringValue":s.name},"attributes":attrs});
            result["scopeLogs"] = json!([{"scope":scope,"logRecords":[log]}]);
        }
        _ => {
            let exemplar =
                json!({"traceId":s.trace,"spanId":s.span,"timeUnixNano":end.to_string(),"asInt":s.value.to_string()});
            let mut point = json!({"timeUnixNano":end.to_string(),"exemplars":[exemplar]});
            let mut metric = json!({"name":s.name,"unit":"1"});
            if s.kind != "gauge" {
                point["startTimeUnixNano"] = json!(start.to_string());
            }
            if s.kind == "histogram" {
                point["count"] = json!("1");
                point["sum"] = json!(s.value as f64);
                point["bucketCounts"] = json!(["1"]);
                metric["histogram"] = json!({"aggregationTemporality":1,"dataPoints":[point]});
            } else {
                point["asInt"] = json!(s.value.to_string());
                if s.kind == "counter" {
                    metric["sum"] = json!({"aggregationTemporality":1,"isMonotonic":true,"dataPoints":[point]});
                } else {
                    metric["gauge"] = json!({"dataPoints":[point]});
                }
            }
            result["scopeMetrics"] = json!([{"scope":scope,"metrics":[metric]}]);
        }
    }
    result
}

fn post(address: SocketAddr, route: &str, body: &[u8], deadline: Instant) -> io::Result<()> {
    let remaining = || {
        deadline
            .checked_duration_since(Instant::now())
            .map(|d| d.min(Duration::from_secs(2)))
            .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))
    };
    let mut connection = TcpStream::connect_timeout(&address, remaining()?)?;
    let header = format!(
        "POST /v1/{route} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    for mut data in [header.as_bytes(), body] {
        while !data.is_empty() {
            connection.set_write_timeout(Some(remaining()?))?;
            let n = connection.write(data)?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            data = &data[n..];
        }
    }
    let mut reply = Vec::new();
    let mut buf = [0; 2048];
    loop {
        connection.set_read_timeout(Some(remaining()?))?;
        let n = connection.read(&mut buf)?;
        if n == 0 {
            break;
        }
        reply.extend_from_slice(&buf[..n]);
        if reply.len() > 16384 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    let response = std::str::from_utf8(&reply).map_err(|_| io::ErrorKind::InvalidData)?;
    let (headers, body) = response.split_once("\r\n\r\n").ok_or(io::ErrorKind::InvalidData)?;
    if !headers.starts_with("HTTP/1.1 200 ") {
        return Err(io::ErrorKind::ConnectionRefused.into());
    }
    let response: Value = serde_json::from_str(body)?;
    if !response.is_object() || response.get("partialSuccess").is_some_and(|p| p != &json!({})) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

pub fn export(session: &Session, address: SocketAddr) -> io::Result<usize> {
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut sent = 0;
    for (route, key) in [("traces", "resourceSpans"), ("logs", "resourceLogs"), ("metrics", "resourceMetrics")] {
        let events: Vec<_> = session
            .events
            .iter()
            .filter(|e| match e.signal.kind.as_str() {
                "span" => route == "traces",
                "log" => route == "logs",
                _ => route == "metrics",
            })
            .collect();
        for batch in events.chunks(64) {
            let resources: Vec<_> = batch.iter().map(|event| resource(event, session)).collect();
            post(address, route, &serde_json::to_vec(&json!({(key):resources}))?, deadline)?;
            sent += batch.len();
        }
    }
    Ok(sent)
}
