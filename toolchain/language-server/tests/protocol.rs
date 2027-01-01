//! Exercise the actual Gale executable and its sibling compiler queries.
use std::cell::RefCell;
use std::io::BufReader;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use lsp_server::{Message, Notification, Request, RequestId, Response};
use serde_json::{Value, json};

const URI: &str = "file:///tmp/main.gl";

struct Client {
    input: RefCell<ChildStdin>,
    replies: Receiver<Message>,
    next_id: i32,
}

impl Client {
    fn recv(&self) -> Message {
        self.replies.recv_timeout(Duration::from_secs(5)).expect("server did not answer")
    }

    fn send(&self, msg: Message) {
        msg.write(&mut *self.input.borrow_mut()).unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = RequestId::from(self.next_id);
        self.send(Message::Request(Request::new(id.clone(), method.into(), params)));
        loop {
            if let Message::Response(Response { id: got, result, error }) = self.recv() {
                assert_eq!(got, id);
                assert!(error.is_none(), "{method} failed: {error:?}");
                return result.unwrap_or(Value::Null);
            }
        }
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(Message::Notification(Notification::new(method.into(), params)));
    }

    fn diagnostics(&self) -> Vec<Value> {
        loop {
            if let Message::Notification(n) = self.recv() {
                assert_eq!(n.method, "textDocument/publishDiagnostics");
                return n.params["diagnostics"].as_array().unwrap().clone();
            }
        }
    }

    fn change(&self, version: i32, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({ "textDocument": { "uri": URI, "version": version }, "contentChanges": [{ "text": text }] }),
        );
    }
}

fn position(line: u32, character: u32) -> Value {
    json!({ "textDocument": { "uri": URI }, "position": { "line": line, "character": character } })
}

#[test]
fn full_editor_session() {
    let mut server = Command::new(env!("CARGO_BIN_EXE_gale-lsp"))
        .arg("--stdio")
        .env_remove("GALE_QUERY")
        .env("GALE_LEAKCHECK", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = RefCell::new(server.stdin.take().unwrap());
    let mut output = BufReader::new(server.stdout.take().unwrap());
    let (tx, replies) = channel();
    let handle = thread::spawn(move || {
        while let Some(message) = Message::read(&mut output).unwrap() {
            if tx.send(message).is_err() {
                break;
            }
        }
    });
    let mut client = Client { input, replies, next_id: 0 };

    let init = client.request("initialize", json!({ "capabilities": {} }));
    assert_eq!(init["capabilities"]["completionProvider"]["triggerCharacters"], json!(["."]));
    client.notify("initialized", json!({}));

    let info = client.request(
        "gale/inspect",
        json!({"id":"explain","apiVersion":1,"operation":"diagnostics.explain","params":{"code":"schema.null"}}),
    );
    assert_eq!(info["result"]["category"], "validation");
    for op in ["logs.query", "logs.follow"] {
        let info = client
            .request("gale/inspect", json!({"id":"read","apiVersion":1,"operation":op,"params":{"session":"../bad"}}));
        assert_eq!(info["error"]["code"], "invalid_params");
    }
    let text = "type Point = { x: float, y: float }\nfunction f(p: Point): float {\n  return p.x\n}\n";
    client.notify(
        "textDocument/didOpen",
        json!({ "textDocument": { "uri": URI, "languageId": "gale", "version": 1, "text": text } }),
    );
    assert!(client.diagnostics().is_empty());

    // Completion after `p.` (line 2, character 11).
    let items = client.request("textDocument/completion", position(2, 11));
    let labels: Vec<&str> = items.as_array().unwrap().iter().map(|i| i["label"].as_str().unwrap()).collect();
    assert_eq!(labels, ["x", "y"]);

    // Hover on `p` in `return p.x`.
    let hover = client.request("textDocument/hover", position(2, 9));
    assert!(hover["contents"]["value"].as_str().unwrap().contains("(parameter) p: Point"));

    // Go to the definition of `x`: the field on line 0.
    let def = client.request("textDocument/definition", position(2, 11));
    assert_eq!(def["range"]["start"], json!({ "line": 0, "character": 15 }));

    let symbols = client.request("textDocument/documentSymbol", json!({ "textDocument": { "uri": URI } }));
    assert_eq!(symbols[0]["name"], "Point");
    assert_eq!(symbols[0]["children"].as_array().unwrap().len(), 2);

    // A syntax error appears as a diagnostic with the help text.
    client.change(2, "function f(): bool {\n  return 1 === 2\n}\n");
    let diags = client.diagnostics();
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0]["code"], check::tools::COMPILER_ERROR);
    assert_eq!(diags[0]["range"]["start"], json!({ "line": 1, "character": 11 }));
    assert!(diags[0]["message"].as_str().unwrap().contains("help:"));

    // A type error from the checker.
    client.change(3, "function f(): int {\n  return \"x\"\n}\n");
    let diags = client.diagnostics();
    assert_eq!(diags.len(), 1);
    assert!(diags[0]["message"].as_str().unwrap().contains("expected `int`, found `string`"));

    client.request("shutdown", Value::Null);
    client.notify("exit", Value::Null);
    drop(client);
    handle.join().unwrap();
    let result = server.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stderr, b"live allocations: 0\n");
}
