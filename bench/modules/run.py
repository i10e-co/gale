"""Measure the bytes pilot without patching the installed compiler or std tree."""

import argparse
import json
import platform
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def measure(glc, backend, directory, source, expected=b""):
    entry = directory / "main.gl"
    entry.write_text(source)
    binary = directory / "app"
    durations = []
    for _ in range(4):
        start = time.monotonic_ns()
        subprocess.run(
            [glc, "build", entry, "--release", "--backend", backend, "-o", binary],
            check=True,
            stdout=subprocess.DEVNULL,
            timeout=60,
        )
        durations.append((time.monotonic_ns() - start) / 1e6)
        run = subprocess.run([binary], capture_output=True, check=True, timeout=10)
        if run.stdout != expected or run.stderr:
            raise ValueError(run)
    linked = (
        subprocess.check_output(["otool", "-L", binary])
        if platform.system() == "Darwin"
        else subprocess.check_output(["readelf", "-d", binary])
    )
    if b"sqlite" in linked.lower() or b"sqlite" in subprocess.check_output(["nm", "-u", binary]).lower():
        raise ValueError("unexpected SQLite dependency")
    return {"bytes": binary.stat().st_size, "median_ms": round(statistics.median(durations[1:]), 2)}


def run(glc, backend, directory):
    raw = 'import { encode, decode } from "std/text"\nexport function main(): void { assert(decode(encode("A")) == "A") }\n'
    mixed = (ROOT / "docs/reference/scalars.gl").read_text()
    # Both variants are ordinary source files. This keeps the cost of disk
    # reads vs. embedded sources out of the before/after comparison.
    byte_source = (ROOT / "std/bytes.gl").read_text()
    utf8 = (ROOT / "std/utf8.gl").read_text()
    (directory / "bytes.gl").write_text(byte_source)
    (directory / "utf8.gl").write_text(utf8.replace("std/bytes", "./bytes"))
    (directory / "combined.gl").write_text(byte_source + "\n" + utf8.split("\n", 1)[1])
    result = {}
    for case, source, output in [("raw", raw, b""), ("mixed", mixed, b"2\n")]:
        split = source.replace('encode, decode } from "std/text"', 'encode, decode } from "./bytes"').replace(
            "std/text", "./utf8"
        )
        merged = split.replace("./bytes", "./combined").replace("./utf8", "./combined")
        for label, variant in [("installed", source), ("split", split), ("merged", merged)]:
            result[f"{case}/{label}"] = measure(glc, backend, directory, variant, output)
    for name, body in {
        "shared": 'import { Shared } from "std/task"\nexport function main(): void { assert(Shared.of(1).get() == 1) }',
        "args": 'import { args } from "std/process"\nexport function main(): void { assert(args().length == 0) }',
        "durable": 'import { retry } from "std/durable"\nexport function main(): void { assert(retry(2).maxAttempts == 2) }',
        "client": 'import { client } from "std/rpc"\nexport function main(): void { assert(client("local").baseUrl == "local") }',
    }.items():
        result[name] = measure(glc, backend, directory, body + "\n")
    result.update(prototypes(glc, backend, directory))
    return result


def prototypes(glc, backend, directory):
    # Generate a real binding first, then test alternate layouts in isolation.
    # Intrinsic keys are tied to installed paths, so only source helpers move.
    record = directory / "record.gl"
    record.write_text("export type Note = { text: string | null }\n")
    bindings = subprocess.check_output([glc, "codecs", record], text=True)
    source = """import { noteCodec } from "./binding"
export function main(): void {
  const binding = noteCodec()
  const decoded = binding.decode(`{"text":null}`)
  const note = decoded.value
  if (note == null || decoded.error != "") panic("decode failed")
  assert(note.text == null && binding.encode(note) == `{"text":null}`)
  assert(binding.decode(`{}`).error != "")
}
"""
    (directory / "binding.gl").write_text(bindings)
    results = {"codec/installed": measure(glc, backend, directory, source)}

    def ordinary(name):
        source = (ROOT / f"std/{name}.gl").read_text().split('export extern "intrinsic"')[0]
        return (
            source.replace('"std/utf8"', '"std/text"')
            .replace('"std/bytes"', '"std/text"')
            .replace('"std/codec"', '"std/json"')
            .replace('"std/server"', '"std/http"')
        )

    syntax = ordinary("json").split("\n", 1)[1]
    helpers = ordinary("codec").split("\n", 1)[1]
    contracts, helpers = helpers.split("// Shared helpers", 1)
    helpers = "// Shared helpers" + helpers.split("// Additional application checks")[0]
    (directory / "contract.gl").write_text(contracts)
    (directory / "format.gl").write_text(syntax + helpers)
    (directory / "binding.gl").write_text(
        bindings.replace('from "std/json"', 'from "./format"').replace(
            "import { Codec, Decoded, ", 'import { Codec, Decoded } from "./contract"\nimport { '
        )
    )
    results["codec/neutral"] = measure(glc, backend, directory, source)
    private = helpers.replace("export function", "function")
    # Put the generated readers in the same module as the private helpers.
    generated = "\n".join(line for line in bindings.splitlines() if 'from "std/' not in line)
    header, record_import, readers = generated.split("\n", 2)
    (directory / "binding.gl").write_text("\n".join([header, record_import, syntax, contracts, private, readers]))
    results["codec/private"] = measure(glc, backend, directory, source)

    rpc = ordinary("rpc")
    client = ordinary("rpcClient")
    source = """import { client, call } from "./client"
import { route, contract } from "./rpc"
import { codec } from "std/json"
import { cancel } from "std/task"
export function main(): void {
  const spec = contract(route("echo"), codec<string>(), codec<string>())
  const c = client("http://127.0.0.1:1")
  cancel(c.token)
  const fault = call(c, spec, "test").error
  assert(fault != null && fault.code == "cancelled")
}
"""
    (directory / "client.gl").write_text(client.replace('from "std/rpc"', 'from "./rpc"'))
    (directory / "rpc.gl").write_text(rpc)
    results["rpc/current"] = measure(glc, backend, directory, source)
    core = rpc[: rpc.index("export type Reply")].replace(
        next(line for line in rpc.splitlines() if 'from "std/http"' in line), ""
    )
    core += rpc[rpc.index("export function route(") : rpc.index("export function context(")]
    core = "\n".join(
        line for line in core.splitlines() if not line.startswith("import { getRaw,") and 'from "std/time"' not in line
    )
    (directory / "rpc.gl").write_text(core)
    results["rpc/core"] = measure(glc, backend, directory, source)
    return results


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("glc", type=Path)
    parser.add_argument("--backend", action="append", choices=["llvm", "gust"])
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        print(json.dumps({b: run(args.glc.resolve(), b, Path(tmp)) for b in args.backend or ["llvm"]}, indent=2))
