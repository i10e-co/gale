//! Standard-library lookup is separate from project documentation generation.
use serde_json::{Value, json};
use std::process::ExitCode;

pub fn run(mut args: impl Iterator<Item = String>) -> ExitCode {
    let mut params = json!({});
    let mut operation = None;
    let mut json_mode = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--format" if args.next().as_deref() == Some("json") => json_mode = true,
            "--target" | "--version" => {
                let Some(value) = args.next() else { return usage() };
                params[if arg == "--target" { "target" } else { "compilerVersion" }] = json!(value);
            }
            "--explain" if operation.is_none() => {
                let Some(code) = args.next() else { return usage() };
                params["code"] = json!(code);
                operation = Some("diagnostics.explain");
            }
            "--test" if operation.is_none() => operation = Some("docs.test"),
            "--serve" if operation.is_none() => operation = Some("docs.serve"),
            "--check" if operation.is_none() => operation = Some("docs.check"),
            "--search" if operation.is_none() => {
                let Some(query) = args.next() else { return usage() };
                params["query"] = json!(query);
                operation = Some("symbols.search");
            }
            path if operation.is_none()
                && (path.starts_with("std/")
                    || path.starts_with("gale/")
                    || path == "builtins"
                    || path.starts_with("builtins.")) =>
            {
                if let Some((module, name)) = path.split_once('.') {
                    params["module"] = json!(module);
                    params["name"] = json!(name);
                    operation = Some("symbols.get");
                } else {
                    params["module"] = json!(path);
                    params["limit"] = json!(200);
                    operation = Some("symbols.search");
                }
            }
            _ => return usage(),
        }
    }
    let Some(operation) = operation else { return usage() };
    let action = operation;
    let operation = if matches!(action, "docs.serve" | "docs.test") { "docs.snapshot" } else { action };
    let mut response = response(json!({"apiVersion":1,"id":"doc","operation":operation,"params":params}));
    if response.get("result").is_some() && action == "docs.serve" {
        let result = serve(&response, json_mode);
        if result.is_err() {
            eprintln!("error: could not serve local reference");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }
    if response.get("result").is_some() && action == "docs.test" {
        let data = response.as_object_mut().unwrap().remove("result").unwrap();
        match test_examples(&data) {
            Ok(tested) => {
                response["result"] = json!({"passed":tested});
                if json_mode {
                    println!("{response}");
                } else {
                    println!("{} reference examples passed", tested.len())
                }
                return ExitCode::SUCCESS;
            }
            Err(_) => {
                response["error"] = json!({"code":"example_failed","message":"reference example failed","details":{}})
            }
        }
    }
    if json_mode {
        println!("{response}");
    }
    if let Some(error) = response.get("error") {
        if !json_mode {
            eprintln!("{}: {}", error["code"], error["message"]);
        }
        return ExitCode::FAILURE;
    }
    if !json_mode {
        let result = &response["result"];
        if let Some(message) = result["message"].as_str() {
            println!("{}: {message}\n{}", result["code"].as_str().unwrap(), result["suggestion"].as_str().unwrap());
        } else if let Some(items) = result["items"].as_array() {
            for item in items {
                println!("{} · {}", item["id"].as_str().unwrap(), item["signature"].as_str().unwrap());
                if let Some(doc) = item["doc"].as_str() {
                    println!("  {doc}");
                }
            }
        } else {
            println!(
                "{} modules, {} declarations, {} without prose",
                result["modules"],
                result["symbols"],
                result["undocumented"].as_array().unwrap().len()
            );
        }
    }
    ExitCode::SUCCESS
}

fn usage() -> ExitCode {
    eprintln!(
        "usage: glc doc <std/module[.name] | --search QUERY | --explain CODE | --check | --test | --serve> [--format json] [--version VERSION] [--target TARGET]"
    );
    ExitCode::from(2)
}

fn response(request: Value) -> Value {
    match check::reference::standard() {
        Ok(snapshot) => glc::observations::respond(&snapshot, request),
        Err(message) => {
            json!({"id":request["id"],"apiVersion":request["apiVersion"],"error":{"code":"invalid_snapshot","message":message,"details":{}}})
        }
    }
}

pub fn api() -> ExitCode {
    use std::io::Read;
    let mut input = vec![];
    let request = if std::io::stdin().take(65537).read_to_end(&mut input).is_ok() && input.len() <= 65536 {
        serde_json::from_slice(&input).unwrap_or_default()
    } else {
        Value::Null
    };
    let response = response(request);
    println!("{response}");
    if response.get("error").is_some() { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn serve(response: &Value, json_mode: bool) -> std::io::Result<()> {
    use std::io::Write;
    let server = crate::viewer::Viewer::new(crate::viewer::Source::Reference(response["result"].to_string()))?;
    if json_mode {
        println!(
            "{}",
            json!({"apiVersion":1,"id":"doc","snapshotId":response["snapshotId"],"result":{"url":server.url()}})
        );
    } else {
        println!("{}", server.url());
    }
    std::io::stdout().flush()?;
    server.serve()
}

// Only the reviewed fixtures embedded in this executable are eligible. Nothing
// is loaded from the invoking directory, project manifest or request payload.
fn test_examples(snapshot: &Value) -> std::io::Result<Vec<String>> {
    use std::{
        io,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    let mut passed = vec![];
    for module in snapshot["modules"].as_array().unwrap().iter().chain([&snapshot["builtins"]]) {
        for symbol in module["symbols"].as_array().unwrap() {
            for example in symbol["examples"].as_array().unwrap() {
                let id = example["id"].as_str().unwrap().to_owned();
                if passed.contains(&id) {
                    continue;
                }
                let dir = tempfile::tempdir()?;
                let path = dir.path();
                std::fs::write(path.join("main.gl"), example["source"].as_str().unwrap())?;
                let check_only = example["checkOnly"] == true;
                for build in [true, false] {
                    let mut cmd =
                        if build { Command::new(std::env::current_exe()?) } else { Command::new(path.join("example")) };
                    if check_only {
                        cmd.args(["check", "main.gl"]);
                    } else if build {
                        cmd.args(["build", "main.gl", "-o", "example"]);
                    }
                    let stdout = if build { Stdio::null() } else { std::fs::File::create(path.join("out"))?.into() };
                    let mut child = cmd
                        .current_dir(path)
                        .stdin(Stdio::null())
                        .stdout(stdout)
                        .stderr(std::fs::File::create(path.join("err"))?)
                        .spawn()?;
                    let deadline = Instant::now() + Duration::from_secs(if build { 45 } else { 5 });
                    loop {
                        if let Some(status) = child.try_wait()? {
                            if !status.success() || (!build && std::fs::metadata(path.join("err"))?.len() != 0) {
                                return Err(io::Error::other(format!("example {id} failed")));
                            }
                            break;
                        }
                        if Instant::now() >= deadline {
                            child.kill()?;
                            child.wait()?;
                            return Err(io::ErrorKind::TimedOut.into());
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    if check_only {
                        break;
                    }
                }
                if !check_only && std::fs::read_to_string(path.join("out"))? != example["stdout"].as_str().unwrap() {
                    return Err(io::Error::other("example output mismatch"));
                }
                passed.push(id);
            }
        }
    }
    Ok(passed)
}
