use crate::viewer::{Source, Viewer};
use glc::observations::{self, Query};
use glc::trace::{self, Session, Start};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::Path,
    process::ExitCode,
    time::Duration,
};

pub fn run(mut args: Vec<String>) -> ExitCode {
    let split = args.iter().position(|a| a == "--");
    let argv = split.map(|n| args.split_off(n + 1)).unwrap_or_default();
    if split.is_some() {
        args.pop();
    }
    args.retain(|a| a != "--json");
    let response = match inspect(&args, &argv) {
        Ok(result) => json!({"apiVersion":1,"id":"trace","result":result}),
        Err(e) => json!({"apiVersion":1,"id":"trace","error":e}),
    };
    println!("{response}");
    if response.get("error").is_some() { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
fn inspect(args: &[String], argv: &[String]) -> Result<Value, check::tools::Failure> {
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    let bad = || observations::io_error(io::ErrorKind::InvalidInput.into());
    if let [action @ ("follow" | "list" | "show" | "logs" | "metrics" | "status"), id, options @ ..] = words.as_slice()
    {
        if !argv.is_empty() {
            return Err(bad());
        }
        let mut q = Query { session: id.to_string(), ..Default::default() };
        let mut options = options.iter().copied().peekable();
        if options.peek().is_some_and(|a| !a.starts_with('-')) {
            q.trace = options.next().map(str::to_owned);
        }
        let mut follow = false;
        while let Some(flag) = options.next() {
            match flag {
                "--failed" => q.failed = true,
                "--follow" if *action == "logs" => follow = true,
                "--trace" => q.trace = Some(options.next().ok_or_else(bad)?.into()),
                "--service" => q.service = Some(options.next().ok_or_else(bad)?.into()),
                "--code" => q.code = Some(options.next().ok_or_else(bad)?.into()),
                "--since-ms" => q.since_ms = Some(options.next().ok_or_else(bad)?.parse().map_err(|_| bad())?),
                "--until-ms" => q.until_ms = Some(options.next().ok_or_else(bad)?.parse().map_err(|_| bad())?),
                "--min-duration-ns" => {
                    q.min_duration_ns = Some(options.next().ok_or_else(bad)?.parse().map_err(|_| bad())?)
                }
                "--limit" => q.limit = Some(options.next().ok_or_else(bad)?.parse().map_err(|_| bad())?),
                "--cursor" => q.cursor = Some(options.next().ok_or_else(bad)?.into()),
                _ => return Err(bad()),
            }
        }
        let op = match *action {
            "list" => "traces.list",
            "show" => "traces.get",
            "status" => "sessions.get",
            "logs" if follow => "logs.follow",
            "logs" => "logs.query",
            "metrics" => "metrics.query",
            _ => "events.follow",
        };
        if op.ends_with(".follow") {
            let mut sequence = 0;
            let mut lost = 0;
            loop {
                let page = observations::execute(op, q.clone())?;
                let gap = page["gap"].as_u64().unwrap();
                if gap > lost {
                    println!(
                        "{}",
                        json!({"apiVersion":1,"id":"trace","sequence":sequence,"result":{"event":"gap","dropped":gap}})
                    );
                    sequence += 1;
                    lost = gap;
                }
                let events = page["events"].as_array().unwrap();
                for event in events {
                    println!("{}", json!({"apiVersion":1,"id":"trace","sequence":sequence,"result":event}));
                    sequence += 1;
                }
                if page["end"] == true {
                    return Ok(json!({"event":"end","sequence":sequence}));
                }
                let cursor = page["cursor"].as_str().unwrap();
                if q.cursor.as_deref() != Some(cursor) {
                    println!(
                        "{}",
                        json!({"apiVersion":1,"id":"trace","sequence":sequence,"result":{"event":"checkpoint","cursor":cursor}})
                    );
                    sequence += 1;
                }
                q.cursor = Some(cursor.into());
                if events.is_empty() {
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        }
        let page = observations::execute(op, q)?;
        return Ok(
            if op == "traces.list"
                && page["cursor"].is_null()
                && !args.iter().any(|a| matches!(a.as_str(), "--limit" | "--cursor"))
            {
                page["items"].clone()
            } else {
                page
            },
        );
    }
    dispatch(args, argv.to_vec()).map_err(observations::io_error)
}
fn dispatch(args: &[String], argv: Vec<String>) -> io::Result<Value> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    if let ["run", options @ ..] = words.as_slice() {
        let mut project = None;
        let mut source = None;
        let mut cwd = None;
        let mut timeout = None;
        let mut policy = None;
        for pair in options.chunks(2) {
            match pair {
                ["--project", path] if project.is_none() && cwd.is_none() => {
                    project = Some(Path::new(path).canonicalize()?)
                }
                ["--cwd", path] if cwd.is_none() && project.is_none() => cwd = Some(Path::new(path).canonicalize()?),
                ["--policy", "labels-only"] if policy.is_none() => policy = Some("labels-only"),
                ["--timeout", n] if timeout.is_none() => timeout = Some(n.parse().map_err(|_| invalid())?),
                ["--source", value] if source.is_none() => {
                    let (repository, revision) = value.split_once('@').ok_or_else(invalid)?;
                    let pin = trace::SourceRevision { repository: repository.into(), revision: revision.into() };
                    if !pin.valid() {
                        return Err(invalid());
                    }
                    source = Some(pin);
                }
                _ => return Err(invalid()),
            }
        }
        let timeout = timeout.unwrap_or(60);
        let mut argv = argv.into_iter();
        if !(1..=86400).contains(&timeout) {
            return Err(invalid());
        }
        let temp;
        let executable = if let Some(root) = project {
            if !root.join("gale.toml").is_file() {
                return Err(invalid());
            }
            temp = tempfile::tempdir()?;
            let binary = temp.path().join("app");
            if !std::process::Command::new(std::env::current_exe()?)
                .current_dir(&root)
                .args(["build", "-o"])
                .arg(&binary)
                .stdout(std::process::Stdio::null())
                .status()?
                .success()
            {
                return Err(io::Error::other("build failed"));
            }
            std::env::set_current_dir(root)?;
            binary
        } else {
            argv.next().ok_or_else(invalid)?.into()
        };
        let request = Start {
            executable,
            source,
            argv: argv.collect(),
            cwd: cwd.unwrap_or(std::env::current_dir()?),
            timeout: Duration::from_secs(timeout),
        };
        let session = trace::start(request, true, |session| {
            println!(
                "{}",
                json!({"apiVersion":1,"id":"trace","sequence":0,"result":{"event":"start","session":session.id,"pid":session.pid}})
            );
            io::stdout().flush()
        })?;
        return Ok(
            json!({"event":"end","session":session.id,"state":session.state,"exitCode":session.exit_code,"dropped":session.dropped}),
        );
    }
    if !argv.is_empty() {
        return Err(invalid());
    }
    match words.as_slice() {
        ["prune", "--keep", keep, "--days", days] | ["prune", "--keep", keep, "--days", days, "--apply"] => {
            let apply = words.len() == 6;
            let ids = trace::prune(keep.parse().map_err(|_| invalid())?, days.parse().map_err(|_| invalid())?, apply)?;
            Ok(json!({"sessions":ids,"applied":apply}))
        }
        ["export", id, "--otlp", address, "--policy", "labels-only"] => {
            let sent = glc::otel::export(&trace::get(id)?, address.parse().map_err(|_| invalid())?)?;
            Ok(json!({"session":id,"sent":sent}))
        }
        ["view", id] | ["open", id, "--view"] => {
            let source = if words[0] == "open" {
                Source::Saved(Session::read(Path::new(id))?)
            } else {
                Source::Live(id.to_string())
            };
            let server = Viewer::new(source)?;
            println!("{}", json!({"apiVersion":1,"id":"trace","result":{"url":server.url()}}));
            io::stdout().flush()?;
            server.serve()?;
            Ok(Value::Null)
        }
        ["open", path] => Ok(json!(Session::read(Path::new(path))?)),
        ["stop", id] => {
            trace::stop(id)?;
            Ok(json!({"session":id,"stopRequested":true}))
        }
        ["export", id, "--out", path] => {
            trace::get(id)?.export(Path::new(path))?;
            Ok(json!({"session":id}))
        }
        _ => Err(invalid()),
    }
}

pub fn dev(args: Vec<String>) -> ExitCode {
    let run = || -> io::Result<Session> {
        let request = Start {
            source: None,
            executable: std::env::current_exe()?,
            argv: std::iter::once("dev".to_string()).chain(args).collect(),
            cwd: std::env::current_dir()?,
            timeout: Duration::from_secs(86400),
        };
        trace::start(request, true, |session| {
            let server = Viewer::new(Source::Live(session.id.clone()))?;
            eprintln!("Local traces: {}", server.url());
            std::thread::spawn(move || server.serve());
            Ok(())
        })
    };
    match run() {
        Ok(s) => ExitCode::from(s.exit_code.unwrap_or(1) as u8),
        Err(_) => {
            eprintln!("dev: local capture failed");
            ExitCode::FAILURE
        }
    }
}
