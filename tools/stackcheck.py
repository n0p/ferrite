#!/usr/bin/env python3
"""The main stack's use by the tasks, estimated from a firmware ELF (ferrite#73, SAFE-8.3).

    python3 tools/stackcheck.py [target/thumbv7em-none-eabihf/release/ferrite] [-v]

Every task and handler runs on the one main stack, and the interrupt executors' tasks (Radio, DSP, input) add
their stack to whatever they preempt: the UI task's deepest draw among it. Since 0.9.6 the statics have grown by
18 KB (SSTV, ACARS) and the stack's room fell from 49 KB to 31 KB, so the interrupt tasks' share is budgeted here.

Each function's frame is read from its prologue (push, vpush, sub sp) and followed through its direct calls (bl,
b.w); calls through pointers (a `dyn Panel`, a closure) are not, so a sum is a floor for those and, for paths that
never run together, a ceiling. It prints each task's deepest path and the stack's room, and fails (exit 1) when:
  - any task's deepest path (UI, Radio, input, DSP with SSTV's decoder in) is over the stack's room, on its own
    (SAFE-8.1, SBAR-23: tx-bench's UI task, 37.7 KB through `store::make` against 29 KB, restarted at every
    power-on with no fault line, Dec 10, 2026);
  - `store::make`'s own frame passes STORE_MAKE_MAX: the store (18 KB) is made in place in its static, and a big
    frame there means it is built on the stack again (that restart: a 30 KB frame);
  - the DSP task's path on every block of audio (no decoder or stream being changed) passes DSP_STEADY_MAX;
  - the DSP task's path while APRS's decoder is put in or taken out passes DSP_AFSK_SET_MAX.
-v prints each path's functions.

SAFE-8.6 (ferrite#477): the store's writes run in the main loop, between polls of the thread executor, and their
flash wait (`thread_pause`) polls the tasks from inside. So it also fails when:
  - the wait is reachable from anything but the main loop's store work: every function that reaches it by direct
    calls must itself be reached from `main` by direct calls (a task, a handler or a function called through a
    pointer that reaches it would poll the executor from inside a poll), and `store::work` must be on the way;
  - the main loop's store path to the wait, plus the UI task's deepest polled inside it, passes the stack's room
    less STORE_MARGIN.

--nested adds the interrupt levels up (the review of Nov 29, 2026): every NVIC level preempts the ones below it
at any depth, all on the one stack, so the worst case is the UI task's deepest path plus each level's (Radio 7,
DSP 6 with a decoder being set up, input and the audio DMA 5, the time driver 4, the UARTs 3), an exception
frame per level, against the room less a margin; it fails when the sum is over. Not yet part of the image build:
the sum is over today, and the paths need cutting first.
"""
import os, re, subprocess, sys

ELF = "target/thumbv7em-none-eabihf/release/ferrite"
# The DSP task's interrupt preempts the UI task at any depth (ferrite#73): its share is kept small.
DSP_STEADY_MAX = 6 * 1024
DSP_AFSK_SET_MAX = 8 * 1024
# The tasks' poll functions (mangled names contain these): reached only through task pointers, so named here.
TASKS = {
    "ui": "5tasks2ui11___task_task26___task_task_inner_function0E4poll",
    "dsp": "5tasks3dsp11___task_task26___task_task_inner_function0E4poll",
    "radio": "5tasks5radio11___task_task26___task_task_inner_function0E4poll",
    "input": "5tasks5input11___task_task26___task_task_inner_function0E4poll",
}
# SBAR-23: the store's making (`store::make`), whose frame stays small while the store is made in place in its
# static (`FlashStore::init`); about 1.6 KB of small temporaries on Dec 10, 2026 (30 KB when it was built on the stack).
STORE_MAKE = r"7ferrite5store4make$"
STORE_MAKE_MAX = 3 * 1024
# Paths that run only when a decoder or the PC's audio stream is changed, or for SSTV, ACARS and DSC alone.
DSP_RARE = ["7Decoder3set", "8set_sstv", "9set_acars", "7set_dsc", "8set_afsk", "6Stream3set", "9push_sstv", "10push_acars", "8push_dsc", "9play_sstv"]

# --nested: the handlers on each NVIC level (firmware/src/main.rs: PRIO_*; hal::uart 3, hal::audio 5,
# afskbk 4), lowest priority first; each level's worst is its deepest handler, the executors' with their task.
LEVELS = [
    ("7 Radio task", [("9radio_irq", "radio")]),
    ("6 DSP task, a decoder set up", [("7dsp_irq", "dsp")]),
    ("5 input task, audio DMA", [("9input_irq", "input"), ("7adc_dma", None), ("7dac_dma", None)]),
    ("4 time driver, afsk edge", [("4tmr3", None), ("4tmr5", None)]),
    ("3 UARTs", [("6usart1", None), ("6usart3", None), ("5uart4", None)]),
]
# An exception entry with the FPU's state: 26 words, plus 4 bytes to align the stack to 8.
EXC_FRAME = 108
# SAFE-8.3's floor (64 B, never to be used) plus calls through pointers the walk doesn't follow below a path: the
# largest frames reached only that way are about 850 B (SatData::look, the terminal's sink), so 1 KB.
NESTED_MARGIN = 64 + 1024
# SAFE-8.6: the store's wait, the main loop's store work, and the nested poll inside the wait.
PAUSE = "7ferrite12thread_pause"
STORE_WORK = "7ferrite5store4work"
NESTED_POLL = "10threadloop6Thread4poll"
# The room the store's nested path leaves at least: SAFE-8.3's floor (64 B) and calls through pointers the walk
# doesn't follow (as NESTED_MARGIN).
STORE_MARGIN = 64 + 1024
# Drawing paths that never run inside one another: a band's or a recording's drawing is offscreen or recorded, so
# `region` never sends bands from inside one (canvas.rs: `region`, `Band::offscreen`, `Rec::rec`); `fresh`'s
# recording replays into `band_rec` only after its drawing. Without these the UI's sum counts three 3.75 KB
# buffers on one path that holds at most two.
BANDS = ("6canvas8band_out", "6canvas9band_over", "6canvas8band_rec", "6canvas5fresh")
NOT_UNDER = {"6canvas5fresh": BANDS[:2], **{b: BANDS for b in BANDS[:3]}}

HDR = re.compile(r"^([0-9a-f]+) <(.+)>:$")


def regs(args):
    m = re.search(r"\{(.*)\}", args)
    if not m:
        return 0, False
    n = 0
    for r in m.group(1).split(","):
        r = r.strip()
        if "-" in r:
            a, b = r.split("-")
            n += int(b[1:]) - int(a[1:]) + 1
        else:
            n += 1
    return n, "d" in m.group(1)


def functions(elf):
    out = subprocess.run(["arm-none-eabi-objdump", "-d", "--no-show-raw-insn", elf], capture_output=True, text=True, check=True).stdout
    funcs, cur = {}, None
    for line in out.splitlines():
        m = HDR.match(line)
        if m:
            cur = {"name": m.group(2), "addr": int(m.group(1), 16), "frame": 0, "calls": set()}
            funcs[cur["addr"]] = cur
            continue
        parts = line.split("\t")
        if cur is None or len(parts) < 2:
            continue
        ins, args = parts[1].strip(), parts[2].strip() if len(parts) > 2 else ""
        if ins.startswith("push") or ins.startswith("stmdb") and args.startswith("sp!"):
            cur["frame"] += 4 * regs(args)[0]
        elif ins.startswith("vpush"):
            n, d = regs(args)
            cur["frame"] += (8 if d else 4) * n
        elif ins.startswith("sub") and re.match(r"sp, (sp, )?#", args):
            cur["frame"] += int(re.search(r"#(\d+)", args).group(1))
        elif ins.startswith("bl") and not ins.startswith("blx") or ins in ("b.w", "b"):
            m2 = re.match(r"([0-9a-f]+) <", args)
            if m2:
                cur["calls"].add(int(m2.group(1), 16))
    for f in funcs.values():
        f["calls"] = {t for t in f["calls"] if t in funcs and t != f["addr"]}
    return funcs


def deepest(funcs, root, skip=(), not_under=None):
    """The deepest path from `root`, leaving out `skip`; `not_under`: names left out below a function named so."""
    memo, onpath = {}, set()

    def go(a, under):
        if (a, under) in memo:
            return memo[(a, under)]
        if a in onpath:  # recursion: not followed again
            return 0, []
        onpath.add(a)
        for k, v in (not_under or {}).items():
            if k in funcs[a]["name"]:
                under = under | frozenset(v)
        best = (0, [])
        for t in funcs[a]["calls"]:
            if any(s in funcs[t]["name"] for s in skip) or any(s in funcs[t]["name"] for s in under):
                continue
            d = go(t, under)
            if d[0] > best[0]:
                best = d
        onpath.discard(a)
        memo[(a, under)] = (funcs[a]["frame"] + best[0], [a] + best[1])
        return memo[(a, under)]

    return go(root, frozenset())


def deepest_to(funcs, root, target):
    """The deepest path from `root` to `target` (both frames in), or None when it doesn't reach it."""
    memo, onpath = {}, set()

    def go(a):
        if a == target:
            return funcs[a]["frame"], [a]
        if a in memo:
            return memo[a]
        if a in onpath:
            return None
        onpath.add(a)
        best = None
        for t in funcs[a]["calls"]:
            d = go(t)
            if d and (best is None or d[0] > best[0]):
                best = d
        onpath.discard(a)
        memo[a] = (funcs[a]["frame"] + best[0], [a] + best[1]) if best else None
        return memo[a]

    return go(root)


def reaches(funcs, root):
    """Every function reached from `root` by direct calls (itself included)."""
    seen, todo = set(), [root]
    while todo:
        a = todo.pop()
        if a not in seen:
            seen.add(a)
            todo.extend(funcs[a]["calls"])
    return seen


def pause_callers(funcs, pause, main):
    """SAFE-8.6: the functions that reach the store's wait by direct calls but aren't reached from `main` that way
    (a task's poll, a handler, a function called through a pointer): each would poll the executor inside a poll."""
    callers = {a: set() for a in funcs}
    for a, f in funcs.items():
        for t in f["calls"]:
            callers[t].add(a)
    up, todo = set(), [pause]
    while todo:
        a = todo.pop()
        if a not in up:
            up.add(a)
            todo.extend(callers[a])
    from_main = set().union(*(reaches(funcs, m) for m in main))
    above_main, todo = set(), list(main)  # the reset handler, which calls main
    while todo:
        a = todo.pop()
        if a not in above_main:
            above_main.add(a)
            todo.extend(callers[a])
    return up, [a for a in up if a not in from_main and a not in above_main]


def short(name):
    name = re.sub(r"Cs[0-9A-Za-z]{11}_", "", name)
    return name if len(name) < 100 else "..." + name[-97:]


def handler(funcs, suffix):
    """A handler function by the end of its mangled name (`7ferrite` + `suffix`), if the image has it."""
    hits = [a for a, f in funcs.items() if re.search(r"7ferrite" + suffix + r"$", f["name"])]
    return hits[0] if hits else None


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("-")]
    verbose = "-v" in sys.argv
    nested = "--nested" in sys.argv
    elf = args[0] if args else ELF
    funcs = functions(elf)
    syms = subprocess.run(["arm-none-eabi-nm", elf], capture_output=True, text=True, check=True).stdout
    end = next(int(l.split()[0], 16) for l in syms.splitlines() if l.endswith(" _stack_end"))
    top = next(int(l.split()[0], 16) for l in syms.splitlines() if l.endswith(" _stack_start"))
    root = {}
    for k, pat in TASKS.items():
        hits = [a for a, f in funcs.items() if pat in f["name"]]
        if not hits:
            print(f"stackcheck: no {k} task in {elf}", file=sys.stderr)
            return 1
        root[k] = hits[0]
    fail = []

    def show(label, d, path):
        print(f"  {label:34s} {d:6d} B")
        if verbose:
            for a in path:
                print(f"      {funcs[a]['frame']:6d}  {short(funcs[a]['name'])}")

    room = top - end
    print(f"stack room {room} B (statics end 0x{end:08x})")
    worst = {}
    for k in ("ui", "radio", "input"):
        worst[k] = deepest(funcs, root[k])
        show(f"{k} task, deepest", *worst[k])
    steady = deepest(funcs, root["dsp"], DSP_RARE)
    show("dsp task, every block", *steady)
    afsk = deepest(funcs, root["dsp"], [s for s in DSP_RARE if s not in ("7Decoder3set", "8set_afsk")])
    show("dsp task, APRS decoder in or out", *afsk)
    worst["dsp"] = deepest(funcs, root["dsp"])
    show("dsp task, deepest (SSTV's decoder in)", *worst["dsp"])
    # SAFE-8.1, SBAR-23: each task's deepest path on its own, `store::make` included, fits the stack.
    for k, (d, p) in worst.items():
        if d > room:
            via = max(p, key=lambda a: funcs[a]["frame"])
            fail.append(f"the {k} task's deepest path is {d} B, over the stack's room of {room} B (its biggest frame: {short(funcs[via]['name'])}, {funcs[via]['frame']} B)")
    make = [a for a, f in funcs.items() if re.search(STORE_MAKE, f["name"])]
    if not make:
        fail.append("no store::make in the image: SBAR-23's check sees nothing (renamed?)")
    else:
        print(f"  {'store::make, its frame':34s} {funcs[make[0]]['frame']:6d} B")
        if funcs[make[0]]["frame"] > STORE_MAKE_MAX:
            fail.append(f"store::make's frame is {funcs[make[0]]['frame']} B (at most {STORE_MAKE_MAX}): the store is built on the stack, not in place (SBAR-23)")
    # SAFE-8.6: the store's wait only from the main loop's store work, and its stack.
    rt = [a for a, f in funcs.items() if f["name"] == "main"] + [a for a in [handler(funcs, "18___cortex_m_rt_main")] if a is not None]
    pause = [a for a, f in funcs.items() if PAUSE in f["name"]]
    work = [a for a, f in funcs.items() if STORE_WORK in f["name"]]
    store_path = 0
    flash_wait = [a for a, f in funcs.items() if re.search(r"13ferrite_store2io.*5Flash.*4wait", f["name"])]
    if not pause and not flash_wait:
        print("  store wait: none in this image (nothing waits on the chip: the bring-up build)")
    elif not (pause and work and rt):
        fail.append("no store wait, store work or main to check (SAFE-8.6: the names changed?)")
    else:
        up, bad = pause_callers(funcs, pause[0], rt)
        if work[0] not in up:
            fail.append("the store's work doesn't reach its wait: the check sees nothing (SAFE-8.6)")
        for a in sorted(bad)[:8]:
            fail.append(f"the store's wait is reachable from {short(funcs[a]['name'])}, not only the main loop's store work (SAFE-8.6)")
        if len(bad) > 8:
            fail.append(f"... and from {len(bad) - 8} more functions (SAFE-8.6)")
        to_pause = deepest_to(funcs, work[0], pause[0])
        polls = [a for a, f in funcs.items() if NESTED_POLL in f["name"]]
        in_pause = deepest_to(funcs, pause[0], polls[0]) if polls else None
        if to_pause and in_pause:
            # main and the loop, the store's work down to the wait, the wait down to its poll, the executor's poll
            store_path = sum(funcs[a]["frame"] for a in rt) + 16 + to_pause[0] - funcs[pause[0]]["frame"] + in_pause[0]
            # as the line above (the nested sum leaves out bands never nested), less the store's making: it runs once,
            # before the store exists, so never inside a store wait (a bench build builds it on a 29 KB frame)
            ui = deepest(funcs, root["ui"], skip=("7ferrite5store4make",), not_under=NOT_UNDER)
            show("store wait: main + store path", store_path, to_pause[1] + in_pause[1][1:])
            show("store wait + UI task, deepest", store_path + ui[0], ui[1])
            if store_path + ui[0] > top - end - STORE_MARGIN:
                fail.append(f"the store's path to its wait plus the UI task is {store_path + ui[0]} B, over the {top - end - STORE_MARGIN} B the stack has")
        else:
            fail.append("no path from the store's work to its wait's poll (SAFE-8.6)")
    if steady[0] > DSP_STEADY_MAX:
        fail.append(f"the DSP task's path on every block is {steady[0]} B (at most {DSP_STEADY_MAX})")
    if afsk[0] > DSP_AFSK_SET_MAX:
        fail.append(f"the DSP task's path putting APRS's decoder in is {afsk[0]} B (at most {DSP_AFSK_SET_MAX})")
    if nested:
        print("nested interrupt levels (--nested):")
        ui = deepest(funcs, root["ui"], not_under=NOT_UNDER)
        # main, its loop and the thread executor's poll; or the store's work down to its wait's poll (SAFE-8.6)
        base = max(sum(funcs[a]["frame"] for a in rt) + 16, store_path)
        show("thread: main (+ store wait) + UI task", base + ui[0], ui[1])
        total, levels = base + ui[0], 0
        for label, hs in LEVELS:
            best = (0, [])
            for suffix, task in hs:
                h = handler(funcs, suffix)
                if h is None:
                    continue
                d = deepest(funcs, h)
                if task:
                    t = deepest(funcs, root[task])
                    d = (d[0] + t[0], d[1] + t[1])
                best = max(best, d, key=lambda x: x[0])
            if best[0]:
                show(label, best[0], best[1])
                total += best[0]
                levels += 1
        frames = levels * EXC_FRAME
        room = top - end - NESTED_MARGIN
        print(f"  {'exception frames':34s} {frames:6d} B ({levels} x {EXC_FRAME})")
        print(f"  {'sum':34s} {total + frames:6d} B of {room} B (room {top - end} less a margin of {NESTED_MARGIN}): {room - total - frames:+d} B")
        calm = total - deepest(funcs, root["dsp"])[0] + steady[0]
        print(f"  {'sum, no decoder being set up':34s} {calm + frames:6d} B: {room - calm - frames:+d} B")
        if total + frames > room:
            fail.append(f"the nested worst case is {total + frames} B, over the {room} B the stack has")
    for f in fail:
        print("stackcheck: " + f, file=sys.stderr)
    print("stackcheck: " + ("FAIL" if fail else "ok"))
    return 1 if fail else 0


if __name__ == "__main__":
    os.chdir(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
    sys.exit(main())
