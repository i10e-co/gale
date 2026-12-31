#!/usr/bin/env python3
"""Verify the historical Phase 0 inventory, or print residuals with --current.

The reviewed reasons and exit gates below are keyed by ABI name. Declaration,
wrapper, dispatch, implicit call and signature sites come from 34761b1. Locations
in the native/llvm columns are relative to toolchain/backend/<backend>/src. This scans
source, not reachability in a given binary (see runtime-baseline.json for that).
"""

import argparse
from collections import defaultdict
import csv
import difflib
import io
import json
from pathlib import Path
import re
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
REF = "34761b1e92e0c647ce9ddf04def74f44f84a2694"
TABLE = ROOT / "bench/runtime-inventory.tsv"
BACKENDS = ("native", "llvm")


def policy():
    notes = {}

    def group(gate, classification="replaceable", **reasons):
        for key, reason in reasons.items():
            name = "main" if key == "main" else "glrs_" + key
            notes[name] = (classification, reason, gate)

    group(
        "Glrs entry initializes argv/time, calls glrs_entry, joins nested tasks, flushes and reports leaks",
        "essential",
        main="Process startup and orderly shutdown",
    )
    group(
        "Glrs failure path preserves status 101, message and location on all panic fixtures",
        "essential",
        panic="Compiler traps: assertions, arithmetic, casts and stale handles",
        panic_str="User panic with a formatted Glrs string",
        index_fail="Checked index and length diagnostic",
    )
    group(
        "Glrs RC matches immortal/null handling, threaded retain/release and exactly-once destruction",
        "essential",
        retain="Copy a managed reference",
        obj_new="Allocate a zeroed closure or opaque object with destructor",
        obj_free="Destroy and free the last object owner",
        obj_release="Drop closure environments and opaque handles",
        str_free="Free final owned string storage",
        str_release="Drop a string reference",
        array_free="Drop live elements and free backing storage",
        array_release="Drop an array reference",
    )
    group(
        "Glrs arrays preserve layout, checked growth, COW isolation, bounds and copy/drop counts",
        array_new="Array literals and runtime buffers with element callbacks",
        array_unique="Detach before indexed writes",
        array_push_slot="Reserve one writable tail slot",
        array_pop="Move last value or return null",
        array_insert_slot="Shift suffix and open a checked slot",
        array_remove_at="Move out item and close gap",
        array_clear="Replace with empty array preserving callbacks",
        array_slice="Copy clamped range including negative offsets",
    )
    group(
        "Glrs byte strings pass bytes/strings tests with embedded NUL, invalid UTF-8 and self-aliasing",
        byte="Produce one byte",
        str_new="Copy explicit-length bytes with trailing NUL",
        str_concat="String +, += and uncaught-error prefix",
        str_append="Unique-cell append, falling back on alias",
        str_eq="Byte equality and string patterns",
        str_cmp="Lexicographic ordering",
        str_slice="Clamp byte range and negative offsets",
        str_index_of="Find byte offset or -1",
        str_includes="Test byte substring",
        str_starts_with="Test byte prefix",
        str_ends_with="Test byte suffix",
        str_trim="Strip space, tab, CR and LF",
        str_upper="ASCII uppercase",
        str_lower="ASCII lowercase",
        str_repeat="Repeat bytes with nonpositive count yielding empty",
        str_replace_all="Nonoverlapping replacement; empty pattern is a no-op",
        str_char_at="Character at checked byte offset",
        str_byte_at="Bounds-checked byte access",
        str_split="Split bytes; empty separator selects characters",
        str_chars="Lead-byte chunks including truncated tails",
    )
    group(
        "Glrs hash preserves seeded equality and map results for arbitrary bytes",
        str_hash="Hash strings in derived hashes",
    )
    group(
        "Inline or privatize in Glrs string hashing; no external caller or header declaration",
        "unnecessary",
        hash_bytes="Seeded FNV-1a helper used only inside the runtime",
    )
    group(
        "Glrs formatting matches template, nested value, numeric and escaping outputs; both buffers reclaimed",
        sb_new="Create a template or stringify builder",
        sb_bytes="Grow and append length-delimited bytes",
        sb_cstr="Append C text, labels and punctuation",
        sb_str="Append a Glrs string including NULs",
        sb_quoted="Escape nested string values",
        sb_i64="Format signed decimal",
        sb_u64="Format unsigned decimal",
        sb_f64="Round-trip floats with exponent and special-value rules",
        sb_finish="Consume builder into an owned string",
    )
    group(
        "Glrs numeric conversion matches null, whitespace, overflow, NUL and length limits",
        parse_int="Bounded decimal parsing",
        parse_float="Bounded floating-point parsing",
    )
    group(
        "Glrs I/O passes redirected stdout/stderr, EOF/CRLF, binary and io_errors tests including close errors",
        print="Write a complete line to stdout or stderr, including uncaught errors",
        read_line="Flush and read optional input line",
        read_file="Read all bytes or return IoError",
        write_file="Create, write and close or return IoError",
    )
    group(
        "Glrs process bindings match missing/invalid keys, argument order, flushed exit status and monotonic ms",
        args="Capture arguments excluding executable",
        env="Optional environment lookup",
        exit="Explicit or uncaught-error exit",
        clock="Elapsed milliseconds since entry",
        sleep="Delay task for positive milliseconds",
    )
    group(
        "Glrs passes malformed, escape, null, pointer, depth and Wisp tests without serde_json",
        json_quote="Serialize JSON string with lossy UTF-8 repair",
        json_string="JSON Pointer lookup with raw/string sentinels",
    )
    group(
        "Glrs filesystem passes private permissions, rename durability, contention, missing/error and Wisp recovery tests",
        fs_cwd="Read working directory",
        fs_chdir="Change working directory with diagnostic",
        fs_uuid="Generate random session ID",
        fs_mkdirs="Create private directories",
        fs_atomic="Sync and atomically replace a private file",
        fs_remove="Idempotently unlink file",
        fs_lock="Process lock with busy status",
        fs_read="Distinguish missing, empty and failed reads",
        fs_list="List names or signal missing/error",
        fs_modified="UTC timestamp with millisecond precision",
    )
    group(
        "Glrs terminal passes redirected output, control filtering, PTY restoration, timeout and signal tests",
        term_interactive="Detect terminal input and diagnostics",
        term_discard_pending="Flush pending canonical foreground input",
        term_write="Route trusted, text and diagnostic bytes",
        term_size="Read terminal dimensions",
        term_session="Install and restore foreground terminal state",
        term_raw="Toggle raw input mode",
        term_read_byte="Read byte or signal EOF/timeout",
        term_width="Measure display cells",
        term_plain="Remove unsafe controls",
    )
    group(
        "Glrs process runner passes argv, timeout, status, bounded output, cancellation and child cleanup tests",
        command_run_cancellable="Run a command without shell expansion and capture result",
    )
    group(
        "Glrs threading passes contention, nested joins, cancellation and exactly-once payload drop tests",
        cancel_new="Allocate an unset shared cancellation flag",
        cancel_request="Publish one-way cancellation",
        cancel_requested="Observe cancellation atomically",
        spawn="Retain closure, start worker and register for joining",
        mutex_new="Allocate typed mutex storage with destructor",
        mutex_data="Initialize protected payload",
        mutex_lock="Acquire exclusive callback access",
        mutex_unlock="Release after callback",
        channel_new="Allocate FIFO with unread-value cleanup",
        channel_send="Transfer ownership and wake receiver",
        channel_receive="Wait for and move queued value",
        channel_try_receive="Nonblocking receive or null",
    )
    group(
        "Glrs sockets pass loopback, timeout, short I/O, half-close and final handle cleanup tests",
        tcp_bind="Bind numeric TCP endpoint",
        tcp_local="Resolve local address or bind error",
        tcp_connect="Timed outbound connection",
        tcp_accept="Timed inbound accept",
        tcp_status="Translate stream creation errors",
        tcp_read="Bounded binary read with distinct EOF",
        tcp_write="Write all bytes or half-close",
    )
    group(
        "Glrs HTTP passes local binary, malformed, deadline and cancellation tests and verified TLS without curl",
        http_send_cancellable="Perform cancellable HTTP request with headers, timeout and body",
    )
    return notes


# Intrinsics without a dedicated runtime call. Essential means the operation
# needs compiler knowledge, not that the Rust implementation must stay.
DIRECT = {
    "hashOf": (
        "essential",
        "Derive structural hash, using glrs_str_hash for strings",
        "Keep until Glrs can derive equal-value hashes",
    ),
    "assert": (
        "essential",
        "Branch to glrs_panic at the caller location",
        "Keep until a Glrs assertion reports the same location",
    ),
    "array.ptr": (
        "essential",
        "Unsafe address of first element",
        "Glrs pointer arithmetic preserves unsafe boundary and payload offset",
    ),
    "string.ptr": (
        "essential",
        "Unsafe address of first byte",
        "Glrs pointer arithmetic preserves unsafe boundary and payload offset",
    ),
    "Shared.get": ("replaceable", "Load and copy frozen payload", "Glrs typed access preserves immutable view and RC"),
    "Shared.clone": ("unnecessary", "Copy shared owner", "Ordinary identity method has the same retain/drop behavior"),
    "Channel.sender": (
        "unnecessary",
        "Copy queue handle",
        "Ordinary identity method preserves shared FIFO and lifetime",
    ),
}
UNARY = {"sqrt": "fsqrt", "floor": "frintm", "ceil": "frintp", "round": "frinta", "abs": "fabs"}


def sources(root, folder, pattern):
    for p in sorted((root / folder).rglob(pattern)):
        if "target" not in p.relative_to(root).parts:
            yield p.relative_to(root), p.read_text()


def declarations(root, abi):
    exports, intrinsics, users = {}, {}, defaultdict(list)
    for path, text in sources(root, "runtime", "*.rs"):
        attr, caller = None, ""
        for i, raw in enumerate(text.splitlines(), 1):
            line = raw.split("//")[0]
            if m := re.search(r'#\[(?:unsafe\()?(no_mangle|export_name\s*=\s*"(\w+)")', line):
                attr = m[2] or True
            if m := re.search(r"\bfn (\w+)\b", line):
                caller = m[1]
                if attr:
                    key = caller if attr is True else attr
                    if key in exports:
                        raise ValueError(f"duplicate export {key}")
                    exports[key] = f"{path}:{i}"
                    attr = None
            for name in re.findall(rf"(?<!fn )\b({abi}_\w+)\(", line):
                users[name].append(f"{caller} ({path}:{i})")
    for path, text in sources(root, "std", "*.gl"):
        inside, prefix, caller = False, "", ""
        for i, raw in enumerate(text.splitlines(), 1):
            line = raw.split("//")[0].strip()
            if not line:
                continue
            if re.match(r'(?:export )?extern "intrinsic"\s*\{', line):
                inside = True
            elif inside:
                if line == "}":
                    inside, prefix = bool(prefix), ""
                elif m := re.match(r"impl(?:<.*?>)? (\w+)(\[\])?", line):
                    prefix = ("array" if m[2] else m[1]) + "."
                else:
                    m = re.match(r"(?:(function|type) )?(\w+)", line)
                    if not m:
                        raise ValueError(f"unknown intrinsic declaration: {line}")
                    key = prefix + m[2]
                    if key in intrinsics:
                        raise ValueError(f"duplicate intrinsic {key}")
                    intrinsics[key] = ("type" if m[1] == "type" else "intrinsic", f"{path}:{i}")
            else:
                if m := re.search(r"\bfunction (\w+)", line):
                    caller = m[1]
                # Embedded SQL and other strings are not calls to runtime symbols.
                if abi == "gale":
                    line = re.sub(r'"(?:\\.|[^"\\])*"', "", line)
                for name in re.findall(rf"(?<!function )\b({abi}_\w+)\(", line):
                    users[name].append(f"std/{path.stem}.{caller}:{i}")
    header = root / f"runtime/{abi}.h"
    if header.exists():
        for name in re.findall(rf"\b({abi}_\w+)\(", header.read_text()):
            users[name].append(header.name)
    return exports, intrinsics, users


def backend_sites(root, backend, keys, abi):
    """Distinguish actual call targets (including trampolines) from LLVM's ABI table."""
    refs, dispatch, calls, signatures = defaultdict(list), {}, defaultdict(list), {}
    folder = f"toolchain/backend/{backend}/src"
    if not (root / folder).exists():
        folder = f"toolchain/{backend}/src"
    for path, text in sources(root, folder, "*.rs"):
        function, arm = "", []
        for i, raw in enumerate(text.splitlines(), 1):
            line = raw.split("//")[0]
            site = f"{path.relative_to(folder)}:{i}"
            if m := re.search(r"\bfn (\w+)\b", line):
                function, arm = m[1], []
            if "is_opaque(t) => Shape::Scalar" in line or "TypeDefKind::Opaque) => self.ptr_t()" in line:
                dispatch["opaque"] = site
            if "Inst::Retain {" in line and path.name == "arm64.rs":
                dispatch["retain"] = site
            if function == "intrinsic" and re.match(r'^\s*"[\w.]+".*=>', line):
                arm = [k for k in re.findall(r'"([\w.]+)"', line.split("=>")[0]) if k in keys]
                for key in arm:
                    dispatch.setdefault(key, site)
            for name in re.findall(rf"(?<!\w)_?({abi}_\w+)", line):
                if re.match(rf'\s*\("{abi}_\w+", "[a-z]+"\)', line):
                    signatures[name] = site
                    continue
                refs[name].append(f"{function} {site}")
                if function in ("intrinsic", "failing_intrinsic"):
                    # Branching pairs share one Rust match arm. Native handles
                    # throwing I/O separately, with writeFile as the else case.
                    pair = {
                        "read_file": "readFile",
                        "write_file": "writeFile",
                        "parse_int": "parseInt",
                        "parse_float": "parseFloat",
                    }.get(name.removeprefix(abi + "_"))
                    for key in [pair] if pair else arm:
                        dispatch.setdefault(key, site)
                        calls[key].append(name)
    return refs, dispatch, calls, signatures


def inventory(root):
    exports, keys, users = declarations(root, "glrs")
    notes = policy()
    if exports.keys() != notes.keys() or len(exports) != 104:
        raise ValueError(f"unreviewed or stale exports: {exports.keys() ^ notes.keys()}")
    if len(keys) != 63 or sum(kind == "type" for kind, _ in keys.values()) != 3:
        raise ValueError("expected 60 intrinsic keys and three opaque types in the reference")
    sites = {b: backend_sites(root, b, keys, "glrs") for b in BACKENDS}
    paths = {b: {} for b in BACKENDS}
    indirect = {"assert": "glrs_panic", "hashOf": "glrs_str_hash"}
    rows = []
    for name, (kind, location) in sorted(keys.items()):
        targets = sites["native"][2][name]
        if targets != sites["llvm"][2][name]:
            raise ValueError(f"backend target mismatch: {name}")
        if kind == "type":
            info = (
                "replaceable",
                f"RC handle for {name} methods",
                "Glrs type preserves pointer ABI, aliases and final drop",
            )
        elif name in DIRECT:
            info = DIRECT[name]
        elif location.startswith("std/math."):
            info = (
                "replaceable",
                f"Floating-point {name}",
                "Glrs math binding preserves rounding, NaNs and signed zero",
            )
        elif name == "Shared.of":
            info = (
                "replaceable",
                "Store a typed immutable value with drop callback",
                "Glrs can allocate, initialize and drop typed payloads",
            )
        elif name in ("print", "eprint"):
            stream = "stdout" if name == "print" else "stderr"
            info = (
                "replaceable",
                f"Stringify arbitrary values and write one line to {stream}",
                "Glrs formatting handles derived types and concurrent lines without interleaving",
            )
        elif targets:
            info = notes[targets[0]]
        else:
            raise ValueError(f"unclassified intrinsic {name}")
        for target in targets:
            users[target].append(name)
        if name in indirect:
            users[indirect[name]].append(name)
        for backend, (_, dispatch, _, _) in sites.items():
            site = dispatch["opaque" if kind == "type" else name]
            route = ",".join(targets) or "direct"
            if name in indirect:
                route = f"direct; conditional {indirect[name]}"
            if location.startswith("std/math."):
                route = "system:" + ("fabs" if name == "abs" else name)
                if backend == "native" and name in UNARY:
                    route = "direct:" + UNARY[name]
            if backend == "native" and name == "array.push":
                route = "direct if unique with room; else " + route
            paths[backend][name] = f"{route} ({site})"
        api = f"std/{Path(location).stem}.{name}"
        consumer = f"opaque layout for {api}" if kind == "type" else f"typed calls to {api}"
        rows.append((kind, name, location, *info, consumer, *(paths[b][name] for b in BACKENDS)))
    for backend, (refs, dispatch, _, sigs) in sites.items():
        unknown = (refs.keys() | sigs.keys()) - exports.keys() - {"glrs_entry"}
        if unknown:
            raise ValueError(f"unclassified {backend} references: {unknown}")
        for name in exports:
            route = list(refs[name])
            if any(u.startswith("std/") for u in users[name]):
                route.append("std C ABI")
            if name == "main":
                route = ["ld -u _main -> glrs_entry " + ",".join(refs["glrs_entry"])]
            if name in sigs and not refs[name]:
                route.append("signature only " + sigs[name])
            if backend == "native":
                if name == "glrs_retain":
                    route.append(f"inline add/stadd (no call, {dispatch['retain']})")
                elif name.endswith("_free"):
                    route.append("last owner after inline decrement")
                elif name.endswith("_release"):
                    route.append("threaded path")
                elif name == "glrs_array_unique":
                    route.append("if inline uniqueness check fails")
            if backend == "llvm" and name == "glrs_str_append":
                route.append("uses glrs_str_concat instead")
            paths[backend][name] = "; ".join(route) or "no direct reference"
    linker = "linker.rs" if (root / "toolchain/linker.rs").exists() else "runtime.rs"
    users["main"].append(f"system loader via toolchain/{linker}")
    for name, location in sorted(exports.items()):
        callers = users[name] + [b for b in BACKENDS if sites[b][0][name]]
        if not callers:
            raise ValueError(f"no consumer: {name}")
        rows.append(("runtime", name, location, *notes[name], ", ".join(callers), *(paths[b][name] for b in BACKENDS)))
    buf = io.StringIO()
    writer = csv.writer(buf, delimiter="\t", lineterminator="\n")
    writer.writerow(["kind", "name", "declaration", "classification", "reason", "remove_when", "consumer", *BACKENDS])
    writer.writerows(rows)
    return buf.getvalue()


def current():
    exports, keys, users = declarations(ROOT, "gale")
    rows = list(csv.DictReader(TABLE.read_text().splitlines(), delimiter="\t"))
    baseline = {r["name"] for r in rows}
    classes = {r["name"]: r["classification"] for r in rows if r["kind"] != "runtime"}
    # These lower to target layout, raw memory, atomic instructions, static
    # storage, native calls and wrapping arithmetic. No library policy here.
    for name in (
        "sizeOf alignOf bitCast pointer address addressOf load store staticWord "
        "atomicLoad atomicStore atomicAdd atomicCAS functionAddress invoke "
        "wrappingMul64 xor64"
    ).split():
        classes[name] = "essential"
    # Can become library expressions when a no-prelude program can initialize
    # generic inline storage, step by stride or borrow literal bytes directly.
    for name in ("zeroed", "offset", "bytesAddress"):
        classes[name] = "replaceable"
    # The checker derives these operations from concrete types before backend lowering.
    for name in ("typeName", "fieldNames", "codec", "stringify", "decode", "schema", "typed"):
        classes[name] = "essential"
    if unclassified := keys.keys() - classes.keys():
        raise ValueError(f"unclassified intrinsics: {sorted(unclassified)}")

    # Source inventory, not a link map: report both platform alternatives.
    # A C-ABI declaration of a gale_* function is not a system dependency.
    implementations, bindings = defaultdict(list), {}
    required = set(users)
    for folder in ("runtime", "std"):
        for path, text in sources(ROOT, folder, "*.gl"):
            text = re.sub(r"//[^\n]*", "", text)
            if folder == "runtime":
                for name in re.findall(r"^export function (gale_\w+|main)\(", text, re.M):
                    implementations[name].append(str(path))
            foreign = {
                name
                for block in re.findall(r'extern "C"\s*\{([^}]*)\}', text)
                for name in re.findall(r"\bfunction (\w+)\(", block)
            }
            required.update(n for n in foreign if n.startswith("gale_"))
            if system := sorted(n for n in foreign if not n.startswith("gale_")):
                bindings[str(path)] = system
    # Entry points and hot-reload symbols are generated by the backends.
    generated = {"gale_entry", "gale_dev_root", "gale_dev_impl_"}
    routes = {}
    for backend in BACKENDS:
        refs, _, _, signatures = backend_sites(ROOT, backend, keys, "gale")
        routes[backend] = sorted(refs.keys() - generated)
        required.update(refs)
        required.update(signatures)
    missing = required - implementations.keys() - exports.keys() - generated
    print(
        json.dumps(
            {
                "rust_lines": sum(len(t.splitlines()) for _, t in sources(ROOT, "runtime", "*.rs")),
                "rust_exports": sorted(exports),
                "std_intrinsics": sorted(keys),
                "intrinsic_classes": {k: classes[k] for k in sorted(keys)},
                "new_declarations": sorted((exports.keys() | keys.keys()) - baseline),
                "gale_exports": implementations,
                "system_bindings": bindings,
                "missing_implementations": sorted(missing),
                "std_abi": sorted(k for k, v in users.items() if any(u.startswith("std/") for u in v)),
                "backend_abi": routes,
            },
            indent=2,
        )
    )
    if missing:
        raise SystemExit("unresolved runtime ABI references: " + ", ".join(sorted(missing)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--write", action="store_true", help="regenerate the pinned TSV")
    mode.add_argument(
        "--current", action="store_true", help="audit current runtime implementations, intrinsics and host bindings"
    )
    args = parser.parse_args()
    if args.current:
        return current()
    work = ROOT / "target/baseline-work"
    work.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=work) as folder:
        archive = subprocess.check_output(["git", "archive", REF, "runtime", "std", "toolchain"], cwd=ROOT)
        subprocess.run(["tar", "-xf", "-", "-C", folder], input=archive, check=True)
        table = inventory(Path(folder))
    if args.write:
        TABLE.write_text(table)
    elif table != TABLE.read_text():
        raise SystemExit("\n".join(difflib.unified_diff(TABLE.read_text().splitlines(), table.splitlines())))
    print(REF[:7], {kind: table.count("\n" + kind + "\t") for kind in ["runtime", "intrinsic", "type"]})


if __name__ == "__main__":
    main()
