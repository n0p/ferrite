#!/usr/bin/env python3
"""qemu-arm instruction-count benchmark for the fixed-point AMBE+2 encoder.

Same method as codec-spike/bench/run_umbelib_bench.py: compile the C encoder
with arm-none-eabi-gcc -Os (Cortex-M4F, hard float), link bench/link.ld with
-e _start, run under qemu-arm -cpu cortex-m4 with the spike libinsn.so plugin,
and subtract the NF=0 setup pass.  Prints instructions per encoded 20 ms frame.
"""
import os, re, subprocess, sys

HERE = os.path.dirname(os.path.abspath(__file__))
CRATE = os.path.dirname(HERE)
SRC = os.path.join(CRATE, "third_party", "ambe")
SPIKE = os.environ.get("CODEC_SPIKE", "/home/n0p/src/rt950-pro/codec-spike")
PLUGIN = os.path.join(SPIKE, "out", "libinsn.so")
BUILD = os.path.join(os.environ.get("UAMBE_BENCH_BUILD", "/home/n0p/.hermes/cache/scratch/uambe_bench"), "build")

SOURCES = ["ambe_frame.c", "ambe_parms.c", "ambe_enc.c", "ambe_tables.c"]

FLAGS = [
    "-mcpu=cortex-m4", "-mthumb", "-mfpu=fpv4-sp-d16", "-mfloat-abi=hard",
    "-Os", "-ffunction-sections", "-fdata-sections", "-fno-common",
    "-fno-strict-aliasing", "-fstack-usage", "-DNDEBUG",
    "-fsingle-precision-constant", "-fno-math-errno",
]
LDFLAGS = [
    "-mcpu=cortex-m4", "-mthumb", "-mfpu=fpv4-sp-d16", "-mfloat-abi=hard",
    "-Os", "-specs=nano.specs", "-specs=nosys.specs", "-nostartfiles",
    "-Wl,--gc-sections", "-Wl,-e,_start", f"-Wl,-T,{HERE}/link.ld",
]

os.makedirs(BUILD, exist_ok=True)

def run(cmd):
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode != 0:
        sys.stderr.write(" ".join(cmd) + "\n" + r.stdout + r.stderr)
        raise SystemExit(1)
    return r.stdout + r.stderr

def build_objects():
    objs = []
    for s in SOURCES:
        o = os.path.join(BUILD, s[:-2] + ".o")
        if not os.path.exists(o) or os.path.getmtime(o) < os.path.getmtime(os.path.join(SRC, s)):
            run(["arm-none-eabi-gcc", *FLAGS, f"-I{SRC}", "-c", os.path.join(SRC, s), "-o", o])
        objs.append(o)
    return objs

def measure(objs, pattern, nf):
    ho = os.path.join(BUILD, f"bench_{pattern}_{nf}.o")
    run(["arm-none-eabi-gcc", *FLAGS, f"-DPATTERN={pattern}", f"-DNF={nf}",
         f"-I{SRC}", "-c", os.path.join(HERE, "uambe_bench.c"), "-o", ho])
    elf = os.path.join(BUILD, f"bench_{pattern}_{nf}.elf")
    run(["arm-none-eabi-gcc", *LDFLAGS, "-o", elf, *objs, ho, "-lm"])
    out = run(["qemu-arm", "-cpu", "cortex-m4", "-plugin", PLUGIN, elf])
    m = re.search(r"INSN_COUNT (\d+)", out)
    if not m:
        raise SystemExit("no count: " + out)
    return int(m.group(1))

def main():
    objs = build_objects()
    labels = {0: "sine 400 Hz", 1: "noise", 2: "silence", 3: "complex tone+noise"}
    for pattern in (0, 1, 2, 3):
        counts = [measure(objs, pattern, nf) for nf in range(0, 11)]
        per = [counts[i] - counts[i - 1] for i in range(1, len(counts))]
        steady = per[1:]
        avg = round(sum(steady) / len(steady))
        ms = avg / 120000.0
        print(f"{labels[pattern]:20s} setup={counts[0]:8d} avg={avg:9d} "
              f"({ms:6.2f} ms @120MHz) min={min(steady)} max={max(steady)} "
              f"per-frame=" + ",".join(str(c) for c in per))

if __name__ == "__main__":
    main()
