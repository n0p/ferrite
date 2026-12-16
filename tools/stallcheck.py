#!/usr/bin/env python3
"""DEC-7.2 (ferrite#583): every wait in the Radio task's code stays inside the chip decoders' margin, or is named here.

The Radio task reads the BK4829's modems (the pager's and SAME's FSK FIFO: 8 words, about 46 ms at 2400 baud) on its
tick; a wait that holds the task longer loses words. In Dec 2026 a page's message sound (276 ms, awaited whole) cut
the pages sent behind it. This lists every `Timer` wait and `delay_*` in firmware/src/tasks/radio/: a literal one
must be at most BUDGET_MS; any other (a variable length, a longer one) must be in ALLOWED with its reason, so a new
long wait stops the build until someone has thought about the decoders.

  python3 tools/stallcheck.py [TREE]   # "stallcheck: ok ..." or the waits to look at, exit 1 (TREE: another checkout)
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else pathlib.Path(__file__).resolve().parent.parent
DIR = ROOT / "firmware/src/tasks/radio"
BUDGET_MS = 40

# (file, function): why its waits may be longer than the budget, or of a length that isn't a literal.
ALLOWED = {
    ("mod.rs", "task"): "the main loop's own wait for its next tick (or a command): the tick is what reads the decoders",
    ("beep.rs", "sound_wait"): "a sound's wait: slices of pagerrx::SOUND_READ_MS, the decoders' turn after each (DEC-7.2)",
    ("beep.rs", "hold"): "the talk permit's steps, 5 ms each, played keyed (the decoders don't receive while keyed)",
    ("beep.rs", "boot_sound"): "BOOT-18: under the boot animation, before any decoder is set up",
    ("hw.rs", "wait_ms"): "the path sequencer's steps (relays, amp), from the path plan's fixed timings",
    ("shadow.rs", "delay_us"): "the three-wire bus's own bit timing, microseconds",
    ("tune.rs", "tune_chip"): "PWR-21's settle after waking a chip, a few ms (Settle::wake_ms)",
    ("tx.rs", "tail_elim"): "keyed: the tail tone at the unkey (the decoders don't receive while keyed)",
    ("tx.rs", "play_keyed"): "keyed: tones while transmitting (the decoders don't receive while keyed)",
    ("tx.rs", "transmit"): "keyed: the voice key-ups' carrier lead-in while the BK4829 settles (decoders don't receive while keyed)",
}

WAIT = re.compile(r"Timer::(after_millis|after_micros|after_secs|after|at)\s*\(|\bdelay_(ms|us)\s*\(")
LITERAL = re.compile(r"Timer::after_(millis|micros|secs)\(\s*([0-9_]+)\s*\)|\bdelay_(ms|us)\(\s*([0-9_]+)\s*\)")
FN = re.compile(r"\bfn\s+([a-z_][a-z0-9_]*)")


def ms_of(line):
    m = LITERAL.search(line)
    if not m:
        return None
    unit, n = (m.group(1), m.group(2)) if m.group(1) else (m.group(3), m.group(4))
    n = int(n.replace("_", ""))
    return {"millis": n, "ms": n, "micros": n / 1000, "us": n / 1000, "secs": n * 1000}[unit]


def main():
    bad, waits, allowed = [], 0, 0
    used = set()
    for f in sorted(DIR.glob("*.rs")):
        fn = None
        for i, line in enumerate(f.read_text().splitlines(), 1):
            code = line.split("//")[0]
            m = FN.search(code)
            if m:
                fn = m.group(1)
            if not WAIT.search(code):
                continue
            waits += 1
            ms = ms_of(code)
            if ms is not None and ms <= BUDGET_MS:
                continue
            key = (f.name, fn)
            if key in ALLOWED:
                allowed += 1
                used.add(key)
                continue
            what = f"{ms:g} ms" if ms is not None else "a length that isn't a literal"
            bad.append(f"  {f.relative_to(ROOT)}:{i} in {fn}(): {what}: {line.strip()}")
    stale = [f"  {k[0]} {k[1]}(): no wait there any more" for k in ALLOWED if k not in used]
    if bad or stale:
        print(f"stallcheck: waits in the Radio task over {BUDGET_MS} ms or of a variable length (DEC-7.2):")
        print("\n".join(bad + stale))
        print("Make it a short wait, go through sound_wait (the decoders' turn), or add it to ALLOWED with the reason.")
        return 1
    print(f"stallcheck: ok ({waits} waits in the Radio task, {allowed} named with a reason, the rest at most {BUDGET_MS} ms)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
