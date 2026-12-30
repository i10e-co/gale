use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn galec(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_galec")).current_dir(dir).args(args).output().unwrap()
}

fn success(out: Output) -> Vec<u8> {
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    out.stdout
}

#[test]
fn generate_check_and_use_bindings() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("models.gl"),
        r#"
export type Sample = { id: int, entries: Entry[], active: bool, note: string | null }
export type Entry = { title: string, cost: float, ids: (int | null)[] }
export type Empty = {}
type Private = { ignored: (int) => bool }
"#,
    )
    .unwrap();
    let bindings = success(galec(dir, &["codecs", "models.gl"]));
    assert_eq!(bindings, success(galec(dir, &["codecs", "./models.gl"])));
    fs::write(dir.join("bindings.gl"), bindings).unwrap();
    fs::write(
        dir.join("main.gl"),
        r#"
import { sampleCodec, emptyCodec } from "./bindings"
import { Codec, Decoded, refine } from "std/codec"
import { Sample } from "./models"
import { getString, getRaw } from "std/json"

export function main(): void {
  const c: Codec<Sample> = sampleCodec()
  assert(getString(c.schema, "/properties/entries/items/properties/title/type") == "string")
  assert(getRaw(c.schema, "/additionalProperties") == "false")
  assert(getString(c.schema, "/required/3") == "note")
  assert(getString(c.schema, "/properties/note/anyOf/1/type") == "null")
  const text = c.encode({ id: 19, active: true, note: null, entries: [{title: "\"\n雪", cost: 1.5, ids: [null, 1]}] })
  const decoded: Decoded<Sample> = c.decode(text)
  const value = decoded.value
  assert(decoded.error == "" && value != null)
  if (value != null) {
    assert(value.id == 19 && value.active && value.note == null)
    assert(value.entries[0].ids[0] == null && value.entries[0].title == "\"\n雪")
    assert(c.encode(value) == text)
  }
  const bad = c.decode(text.replaceAll("1.5", "false"))
  assert(bad.value == null && bad.error.includes("$.entries[0].cost"))
  for (const invalid of ["[]", "{}", "null", "invalid", text + "!", text.replaceAll("true", "1"),
       text.replaceAll("19", "9223372036854775808"), text.replaceAll("19", "1.1"),
       text.replaceAll("19", "\"19\""), text.replaceAll("19", "19,\"id\":3"),
       text.replaceAll("19", "19,\"extra\":true"), text.replaceAll("note", "other")]) {
    const d = c.decode(invalid)
    assert(d.value == null && d.error != "")
  }
  const positive = refine(c, (v) => v.id > 0 ? "" : "expected positive id")
  assert(positive.decode(text).error == "")
  assert(positive.decode(text.replaceAll("19", "-1")).error == "expected positive id")
  assert(positive.decode("[]").error == c.decode("[]").error)
  const empty = emptyCodec()
  assert(empty.encode({}) == "{}" && empty.decode("{}").error == "")
  assert(empty.decode("[]").error != "" && empty.decode("{\"extra\":1}").error != "")
}
"#,
    )
    .unwrap();
    success(galec(dir, &["check", "main.gl", "--backend", "native"]));
    if cfg!(any(feature = "llvm", all(target_os = "macos", target_arch = "aarch64"))) {
        success(galec(dir, &["build", "main.gl", "-o", "sample"]));
        let run = Command::new(dir.join("sample")).env("GALE_LEAKCHECK", "1").output().unwrap();
        assert!(String::from_utf8_lossy(&run.stderr).contains("live allocations: 0"), "{run:?}");
        success(run);
    }
}

#[test]
fn unsupported_types_fail_without_partial_output() {
    let tmp = tempfile::tempdir().unwrap();
    for (record, reason) in [
        ("type Private = { id: int }", "exported record"),
        ("export type Box<T> = { value: T }", "generic record"),
        ("export type Tree = { children: Tree[] }", "recursive record"),
        ("export type Good = {}; export type Bad = { fn: (int) => int }", "Bad.fn"),
    ] {
        fs::write(tmp.path().join("types.gl"), record).unwrap();
        let out = galec(tmp.path(), &["codecs", "types.gl"]);
        let diagnostic = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && out.stdout.is_empty() && diagnostic.contains(reason), "{diagnostic}");
    }
}
