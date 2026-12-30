"""Offline differential against a frozen pre-migration compiler, e.g.
python3 tests/decimal_diff.py target/stage-zero/release/glrsc target/decimal-work/release/galec native llvm
"""

import os
from pathlib import Path
import random
import struct
import subprocess
import sys
import tempfile


PROBE = r"""
import { print, readLine } from "std/io"
import { bitCast } from "std/memory"

export function main(): void {
  while (true) {
    const line = readLine()
    if (line == null) return
    const s = line.slice(1, line.length)
    if (line.startsWith("f")) {
      const bits = parseInt(s) ?? panic("bad bit pattern")
      const value = bitCast<int, float>(bits)
      const text = string(value)
      if ((bits & 0x7fffffffffffffff) <= 0x7ff0000000000000) assert(parseFloat(text) == value)
      print(text)
    } else if (line.startsWith("i")) print(parseInt(s))
    else {
      const x = parseFloat(s)
      if (x == null) print("null")
      else print(bitCast<float, int>(x))
    }
  }
}
"""


def cases():
    rng = random.Random(0xDEC1A1)
    # Both signs, all binary exponent boundaries, subnormals, decimal ties,
    # and neighbors of powers of ten (including both notation cutovers).
    bits = set(range(1024)) | {0x7FF8000000000000, 0x7FFFFFFFFFFFFFFF}
    bits.update(0x4310000000000000 + i for i in range(1, 1024, 2))
    for field in range(1, 2048):
        bits.update((field << 52) + i for i in range(-2, 3))
    for exp in range(-323, 309):
        (raw,) = struct.unpack(">Q", struct.pack(">d", float(f"1e{exp}")))
        bits.update(raw + i for i in range(-2, 3))
    for x in sorted(bits):
        yield f"f{x}"
        yield f"f{x - (1 << 63)}"
    for _ in range(50000):
        yield f"f{rng.randrange(-(1 << 63), 1 << 63)}"

    for s in [
        "",
        " ",
        "\0",
        "\0x",
        "\v+1",
        "1\f",
        "0x1p-1075",
        "0x1.fffffffffffffp1023",
        "-infinity",
        "NaN(12)",
        "nan(payload)",
        "-nan",
        "1e999",
        "-1e-999",
        "0x1.8p-2",
        "+.125",
        "9223372036854775808",
        "-9223372036854775808",
        "1.2.3",
        "1e-",
        "-0",
        "-.0",
    ]:
        yield "p" + s
        yield "i" + s
    # With a leading NUL the integer result is libc-specific but must not
    # depend on a previous range error or no-digits error.
    yield "p1e999"
    yield "i\0"
    yield "i\0"
    for length in (62, 63, 126, 127):
        yield "p1\0" + "a" * (length - 2)
        yield "i1\0" + "a" * (length - 2)
    for _ in range(5000):
        digits = str(rng.randrange(10 ** rng.randint(1, 18)))
        point = rng.randint(0, len(digits))
        number = rng.choice(("", "+", "-")) + digits[:point] + "." + digits[point:]
        yield "p" + number
        yield "p" + number + f"e{rng.randint(-350, 350)}"


def run(compiler, backend, source, inputs):
    exe = source.with_suffix("")
    subprocess.run([compiler, "build", source, "--release", "--backend", backend, "-o", exe], check=True)
    result = subprocess.run(
        [exe], input=inputs, capture_output=True, env=dict(os.environ, GLRS_LEAKCHECK="1", GALE_LEAKCHECK="1")
    )
    if result.returncode or result.stderr != b"live allocations: 0\n":
        raise SystemExit(f"{compiler} {backend}: {result.returncode}: {result.stderr!r}")
    return result.stdout.splitlines()


if __name__ == "__main__":
    old, new, *backends = sys.argv[1:]
    rows = list(cases())
    data = ("\n".join(rows) + "\n").encode()
    with tempfile.TemporaryDirectory() as work:
        source = Path(work) / "probe.gl"
        source.write_text(PROBE)
        for backend in backends or ["native", "llvm"]:
            expected = run(old, backend, source, data)
            actual = run(new, backend, source, data)
            if len(rows) != len(expected) or len(rows) != len(actual):
                raise SystemExit(f"{backend}: {len(rows)} cases, got {len(expected)} old, {len(actual)} new")
            for row, before, after in zip(rows, expected, actual):
                if before != after:
                    raise SystemExit(f"{backend} {row!r}: {before!r} -> {after!r}")
            print(f"{backend}: {len(rows)} cases matched")
