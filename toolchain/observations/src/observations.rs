//! Read-only, bounded queries shared by the CLI, JSON adapter and local viewer.
use crate::trace::{self, Session};
use check::{reference::digest, tools::Failure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io;

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Query {
    pub session: String,
    pub trace: Option<String>,
    pub service: Option<String>,
    pub code: Option<String>,
    pub failed: bool,
    pub since_ms: Option<u64>,
    pub until_ms: Option<u64>,
    pub min_duration_ns: Option<u64>,
    pub limit: Option<usize>,
    pub cursor: Option<String>,
}

const OPERATIONS: &[(&str, &str)] = &[
    ("sessions.get", "session"),
    ("traces.list", "tracePage"),
    ("traces.get", "graph"),
    ("events.follow", "eventPage"),
    ("logs.query", "eventPage"),
    ("logs.follow", "eventPage"),
    ("metrics.query", "metricPage"),
];

fn schema(result: &str) -> Value {
    use check::tools::{array, envelope, object};
    let text = json!({"type":"string"});
    let number = json!({"type":"integer"});
    let boolean = json!({"type":"boolean"});
    let optional = json!({"type":["string","null"]});
    let source = json!({"anyOf":[{"type":"null"},object(json!({"repository":text,"revision":text}))]});
    let signal = object(
        json!({"kind":{"enum":["span","log","gauge","counter","histogram"]},"service":text,"name":text,"trace":text,"span":text,"parent":text,"failed":boolean,"timeUnixMs":number,"durationNs":number,"source":text,"line":number,"code":text,"value":number,"causes":array(text.clone()),"request":text,"level":number,"role":text,"link":text}),
    );
    let events = array(object(json!({"sequence":number,"receivedMs":number,"signal":signal})));
    let summary = object(
        json!({"session":text,"trace":text,"failed":boolean,"incomplete":boolean,"spans":number,"missingParents":array(text.clone())}),
    );
    envelope(match result {
        "session" => object(
            json!({"id":text,"pid":number,"version":{"const":1},"recorderVersion":text,"source":source,"startedMs":number,"endedMs":{"type":["integer","null"]},"exitCode":{"type":["integer","null"]},"state":text,"dropped":number,"events":events}),
        ),
        "graph" => object(json!({"summary":summary,"source":source,"events":events})),
        "tracePage" => object(json!({"items":array(summary),"cursor":optional})),
        "metricPage" => object(
            json!({"events":events,"cursor":optional,"gap":number,"end":boolean,"series":array(object(json!({"service":text,"kind":text,"name":text,"count":number,"sum":text,"min":text,"max":text,"last":text})))}),
        ),
        "eventPage" => object(json!({"events":events,"cursor":optional,"gap":number,"end":boolean})),
        _ => unreachable!(),
    })
}

// These operations require explicit host actions. They are discoverable but
// are never authorized from a JSON payload, even if it includes a grant.
fn restricted() -> Vec<Value> {
    use check::tools::{envelope, object};
    let text = json!({"type":"string"});
    let session = json!({"type":"string","pattern":"^[0-9a-f]{32}$"});
    let start = json!({"type":"object","properties":{"executable":text,"project":text,"argv":{"type":"array","items":text},"cwd":text,"policy":{"const":"labels-only"},"timeout":{"type":"integer","minimum":1,"maximum":86400}},"oneOf":[{"required":["project"]},{"required":["executable"]}]});
    [
    ("sessions.start","execute",start,json!({"session":session,"pid":{"type":"integer"}})),
    ("sessions.stop","mutate",object(json!({"session":session})),json!({"session":session,"stopRequested":{"type":"boolean"}})),
    ("sessions.export","write",object(json!({"session":session,"destination":text})),json!({"session":session})),
    ("docs.serve","listen",object(json!({})),json!({"url":text})),
    ("docs.test","execute",object(json!({})),json!({"passed":{"type":"array","items":text}})),
    ].into_iter().map(|(operation,risk,params,result)|json!({"operation":operation,"risk":risk,"transport":"explicit-cli","params":params,"result":operation,"response":envelope(object(result)),"errors":["unauthorized","invalid_params","capture_failed","already_exists","not_found","example_failed"]})).collect()
}

pub fn capabilities() -> Vec<Value> {
    OPERATIONS.iter().map(|&(operation,result)| {
        let mut properties=json!({"session":{"type":"string","pattern":"^[0-9a-f]{32}$"}});
        let mut required=vec!["session"];
        if operation=="traces.get" {required.push("trace");}
        if operation!="sessions.get" {
            properties["trace"]=json!({"type":"string","pattern":"^[0-9a-f]{32}$"});
            if operation!="traces.get" {
                for key in ["service","code","cursor"] {properties[key]=json!({"type":"string"});}
                for key in ["sinceMs","untilMs","minDurationNs"] {properties[key]=json!({"type":"integer","minimum":0});}
                properties["failed"]=json!({"type":"boolean"});
                properties["limit"]=json!({"type":"integer","minimum":1,"maximum":200});
            }
        }
        json!({"operation":operation,"risk":"read","response":schema(result),"errors":["unauthorized","invalid_params","not_found","stale_cursor","capture_failed"],"params":{"type":"object","properties":properties,"additionalProperties":false,"required":required},"result":result})
    }).chain(restricted()).collect()
}

fn error(code: &'static str) -> Failure {
    Failure { code, message: "observation query failed", details: json!({}) }
}
pub fn io_error(e: io::Error) -> Failure {
    error(match e.kind() {
        io::ErrorKind::PermissionDenied => "unauthorized",
        io::ErrorKind::NotFound => "not_found",
        io::ErrorKind::InvalidInput => "invalid_params",
        io::ErrorKind::AlreadyExists => "already_exists",
        _ => "capture_failed",
    })
}

pub fn respond(snapshot: &check::reference::Snapshot, input: Value) -> Value {
    let operation = input["operation"].as_str().unwrap_or_default();
    let denied = restricted().iter().any(|op| op["operation"] == operation);
    if !denied && !OPERATIONS.iter().any(|&(name, _)| name == operation) {
        let mut reply = snapshot.respond(input);
        if let Some(ops) = reply["result"]["operations"].as_array()
            && !ops.is_empty()
        {
            reply["result"]["operations"].as_array_mut().unwrap().extend(capabilities());
        }
        return reply;
    }
    let mut reply =
        snapshot.respond(json!({"id":input["id"],"apiVersion":input["apiVersion"],"operation":"capabilities"}));
    if reply.get("error").is_some() {
        return reply;
    }
    reply.as_object_mut().unwrap().remove("result");
    if denied {
        reply["error"] = json!(error("unauthorized"));
        return reply;
    }
    let result = serde_json::from_value(input["params"].clone())
        .map_err(|_| error("invalid_params"))
        .and_then(|q| execute(operation, q));
    match result {
        Ok(v) => reply["result"] = v,
        Err(e) => reply["error"] = json!(e),
    }
    reply
}

pub fn execute(op: &str, q: Query) -> Result<Value, Failure> {
    let session = trace::get(&q.session).map_err(io_error)?;
    query(&session, op, q)
}

pub fn query(s: &Session, op: &str, mut q: Query) -> Result<Value, Failure> {
    if s.id != q.session {
        return Err(error("unauthorized"));
    }
    if !OPERATIONS.iter().any(|&(name, _)| name == op) {
        return Err(error("unsupported"));
    }
    let invalid = || error("invalid_params");
    let limit = q.limit.unwrap_or(100);
    if !(1..=200).contains(&limit)
        || q.since_ms.zip(q.until_ms).is_some_and(|(a, b)| a > b)
        || q.trace.as_deref().is_some_and(|t| !trace::hex(t, 32))
    {
        return Err(invalid());
    }
    if matches!(op, "sessions.get" | "traces.get") {
        if q.limit.is_some()
            || q.cursor.is_some()
            || q.failed
            || q.code.is_some()
            || q.service.is_some()
            || q.since_ms.is_some()
            || q.until_ms.is_some()
            || q.min_duration_ns.is_some()
        {
            return Err(invalid());
        }
        if op == "sessions.get" {
            return if q.trace.is_none() { Ok(json!(s)) } else { Err(invalid()) };
        }
        let id = q.trace.as_deref().ok_or_else(invalid)?;
        let summary = s.list().into_iter().find(|t| t.trace == id).ok_or_else(|| error("not_found"))?;
        let events: Vec<_> = s.events.iter().filter(|e| e.signal.trace == id).collect();
        return Ok(json!({"summary":summary,"events":events,"source":s.source}));
    }
    let follow = op.ends_with(".follow");
    let cursor = q.cursor.take();
    let key = serde_json::to_string(&(op, &q, (!follow).then_some((s.events.len(), s.dropped, &s.state)))).unwrap();
    let token = |n: usize| format!("{n:x}.{}", digest(format!("{key}:{n}").as_bytes()));
    let start = match cursor {
        None => 0,
        Some(c) => c
            .split_once('.')
            .and_then(|(n, _)| usize::from_str_radix(n, 16).ok())
            .filter(|&n| n <= s.events.len() && token(n) == c)
            .ok_or_else(|| error("stale_cursor"))?,
    };
    let matches = |e: &trace::Event| {
        let a = &e.signal;
        q.trace.as_ref().is_none_or(|v| *v == a.trace)
            && q.service.as_ref().is_none_or(|v| *v == a.service)
            && q.code.as_ref().is_none_or(|v| *v == a.code)
            && (!q.failed || a.failed)
            && q.since_ms.is_none_or(|v| v <= e.received_ms)
            && q.until_ms.is_none_or(|v| v >= e.received_ms)
            && q.min_duration_ns.is_none_or(|v| v <= a.duration_ns)
    };
    if op == "traces.list" {
        let ids: std::collections::BTreeSet<_> =
            s.events.iter().filter(|e| matches(e)).map(|e| e.signal.trace.as_str()).collect();
        let items: Vec<_> = s.list().into_iter().filter(|t| ids.contains(t.trace)).skip(start).take(limit).collect();
        let next = (start + items.len() < ids.len()).then(|| token(start + items.len()));
        return Ok(json!({"items":items,"cursor":next}));
    }
    // Aggregates cover the full filtered window, not just the current page.
    // Emit integer totals as decimal strings, preserving precision for JS.
    let mut series = std::collections::BTreeMap::new();
    if op == "metrics.query" {
        for e in s.events.iter().filter(|e| matches(e)) {
            let a = &e.signal;
            if !matches!(a.kind.as_str(), "gauge" | "counter" | "histogram") {
                continue;
            }
            let v = series.entry((&a.service, &a.kind, &a.name)).or_insert((0usize, 0i128, a.value, a.value, a.value));
            v.0 += 1;
            v.1 += i128::from(a.value);
            v.2 = v.2.min(a.value);
            v.3 = v.3.max(a.value);
            v.4 = a.value;
        }
    }
    let mut events = vec![];
    let mut next = s.events.len();
    for e in &s.events[start..] {
        if !matches(e)
            || !match op {
                "logs.follow" | "logs.query" => e.signal.kind == "log",
                "metrics.query" => matches!(e.signal.kind.as_str(), "gauge" | "counter" | "histogram"),
                _ => true,
            }
        {
            continue;
        }
        if events.len() == limit {
            next = e.sequence - 1;
            break;
        }
        events.push(e);
    }
    let more = next < s.events.len() || (follow && s.state == "recording");
    let mut result = json!({"events":events,"cursor":more.then(||token(next)),"gap":s.dropped,"end":!more});
    if op == "metrics.query" {
        result["series"]=Value::Array(series.into_iter().map(|((service,kind,name),(count,sum,min,max,last))|json!({"service":service,"kind":kind,"name":name,"count":count,"sum":sum.to_string(),"min":min.to_string(),"max":max.to_string(),"last":last.to_string()})).collect());
    }
    Ok(result)
}
