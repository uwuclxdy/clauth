#!/usr/bin/env python3
"""Measure what a command costs: system calls, bytes read, wake-ups, CPU, memory.
Linux alone; without strace it exits 2."""  # PLACEHOLDER(copy)

import os
import re
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

READ_CALLS = {"read", "pread64", "readv", "preadv", "preadv2", "recvfrom", "recvmsg"}
# No bytes of what the command reads: the trace lies in the working folder and may hold a key.
FLAGS = ["-f", "-ttt", "-y", "-qq", "-s", "0"]
ROW = re.compile(r"^(\d+) (\d+\.\d+) (.*)$", re.M)
CALL = re.compile(r"^(\w+)\((.*)\)\s+= (.+)$")
RESUMED = re.compile(r"^<\.\.\. (\w+) resumed>(.*)\)\s+= (.+)$")


def number(token):
    token = token.split(" ", 1)[0].split("<", 1)[0]
    return int(token, 0) if token[:1].isdigit() or token[:1] == "-" else None


def analyze(trace, window=None, program=""):
    text = Path(trace).read_text(encoding="utf-8", errors="replace")
    stdin_fds = set(re.findall(r"(?<!\d)0<([^>]*)>", text))
    rows = [(float(t), int(p), b) for p, t, b in ROW.findall(text)]
    pending, mapped, files, moments = {}, {}, set(), []
    programs = {program, os.path.realpath(program)}
    calls = total = in_window = 0

    def finish(stamp, name, args, result):
        nonlocal total, in_window
        hit = window is None or window[0] < stamp < window[1]
        if name == "mmap" and result is not None and result >= 0:
            mm = re.match(r"[^,]+,\s*(\d+),.*?(\d+)<([^>]*)>", args)
            if mm:
                path = mm[3].removesuffix(" (deleted)")
                roots = ("/usr/lib", "/usr/local/lib", "/lib", "/etc/ld.so")
                blocked = path.startswith(roots) or ".so" in path.rsplit("/", 1)[-1]
                if path.startswith("/") and path not in programs and not blocked:
                    mapped[mm[3]] = mapped.get(mm[3], 0) + int(mm[1])
        elif name in READ_CALLS:
            m = re.match(r"\s*(\d+)(?:<([^>]*)>)?", args)
            if not m or int(m[1]) == 0 or m[2] in stdin_fds:
                return
            if result is not None and result > 0:
                total += result
                in_window += result if hit else 0
            if window and hit and result is not None and result >= 0 and m[2]:
                if m[2].startswith("/"):
                    files.add(m[2])

    for stamp, pid, body in rows:
        match = re.match(r"^(\w+)\((.*) <unfinished \.\.\.>$", body)
        if match:
            if match[1] in ("exit", "exit_group"):
                continue
            pending[pid] = (match[1], match[2])
            calls += 1
            moments.append(stamp)
            continue
        split = RESUMED.match(body) or CALL.match(body)
        if not split:
            continue
        resumed = body.startswith("<... ")
        item = pending.pop(pid, None) if resumed else None
        name, tail, result = split[1], split[2], number(split[3])
        if item:
            name, tail = item[0], item[1] + tail
        elif resumed:
            tail = tail.lstrip(", ")
        if name in ("exit", "exit_group"):
            continue
        if not resumed:
            calls += 1
        moments.append(stamp)
        finish(stamp, name, tail, result)
    return calls, total, in_window, files, moments, mapped


def stats(pid, memory=False):
    try:
        stat = Path(f"/proc/{pid}/stat").read_text()
        smaps = Path(f"/proc/{pid}/smaps_rollup").read_text() if memory else ""
    except OSError:
        return None, None
    fields = stat[stat.rfind(")") + 2 :].split()
    cpu = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    found = re.findall(r"^(?:Private_Clean|Private_Dirty):\s+(\d+)", smaps, re.M)
    return cpu, sum(map(int, found)) * 1024 if len(found) == 2 else None


def sig(path):
    try:
        return (s := os.stat(path)).st_mtime_ns, s.st_size
    except OSError:
        return None


def start_process(command, ready, out, trace=None):
    text = "/" not in ready and not os.path.exists(ready)
    needle = ready.encode()
    before = None if text else sig(ready)
    handle = open(out, "wb") if text else None
    args = ["strace", *FLAGS, "-o", trace, "--", *command] if trace else command
    proc = subprocess.Popen(args, stdout=handle, stderr=handle, start_new_session=True)
    if handle:
        handle.close()
    while not (needle in Path(out).read_bytes() if text else sig(ready) != before):
        if proc.poll() is not None:
            raise RuntimeError("the command exited before its ready signal")
        time.sleep(0.005)
    return proc, time.time()


def stop(proc):
    try:
        os.killpg(proc.pid, signal.SIGTERM)
        proc.wait(timeout=2)
    except subprocess.TimeoutExpired:
        os.killpg(proc.pid, signal.SIGKILL)
        proc.wait()
    except ProcessLookupError:
        pass


def run(mode, command, ready, seconds):
    trace, out = f"cost-{os.getpid()}.trace", f"cost-{os.getpid()}.out"
    try:
        if mode == "whole":
            args = ["strace", *FLAGS, "-o", trace, "--", *command]
            proc = subprocess.Popen(args, start_new_session=True)
            proc.wait()
            calls, total, _, _, _, mapped = analyze(trace, None, command[0])
            print(f"system calls: {calls}\nbytes read: {total} B")
            for path in sorted(mapped):
                print(f"mapped: {path} {mapped[path]} B")
            return 1 if proc.returncode < 0 else min(proc.returncode, 125)
        proc, start = start_process(command, ready, out, trace)
        end_at = start + seconds
        while time.time() < end_at and proc.poll() is None:
            time.sleep(min(0.02, end_at - time.time()))
        end = min(time.time(), end_at)
        stop(proc)
        _, _, window_bytes, files, moments, _ = analyze(trace, (start, end), command[0])
        span = max(end - start, 1e-9)
        inside = sorted(t for t in moments if start < t < end)
        wakeups = bool(inside) + sum(y - x > 0.005 for x, y in zip(inside, inside[1:]))
        proc, start = start_process(command, ready, out)
        cpu0, _ = stats(proc.pid)
        end_at = start + seconds
        while time.time() < end_at and proc.poll() is None:
            time.sleep(min(0.02, end_at - time.time()))
        end = min(time.time(), end_at)
        cpu1, mem = stats(proc.pid, True)
        stop(proc)
    finally:
        Path(trace).unlink(missing_ok=True)
        Path(out).unlink(missing_ok=True)
    span2 = max(end - start, 1e-9)
    share = (cpu1 - cpu0) / span2 * 100 if None not in (cpu0, cpu1) else None
    print(f"wake-ups: {wakeups}")
    print(f"bytes read a second: {int(round(window_bytes / span))} B")
    print(f"files read: {len(files)}")
    print("share of a core:", "unknown" if share is None else f"{share:.2f} %")
    print("private memory:", f"{mem / 2**20:.2f} MB" if mem is not None else "unknown")
    return 0


def main(argv):
    try:
        if len(argv) < 3 or argv[0] not in ("whole", "idle") or "--" not in argv:
            raise ValueError("usage: cost.py whole|idle [options] -- <command>")
        split = argv.index("--")
        opts = dict(zip(argv[1:split:2], argv[2:split:2]))
        command = argv[split + 1 :]
        if not command or (split - 1) % 2 or set(opts) - {"--ready", "--for"}:
            raise ValueError("bad options; try --help")
        if opts and argv[0] != "idle":
            raise ValueError("unknown option; try --help")
        ready = opts.get("--ready")
        seconds = float(opts.get("--for", 10))
        if argv[0] == "idle" and (ready is None or seconds <= 0):
            raise ValueError("idle needs --ready and positive --for")
        if sys.platform != "linux":
            raise ValueError("Linux alone")
        if shutil.which("strace") is None:
            raise ValueError("strace is not installed")
        return run(argv[0], command, ready, seconds)
    except (ValueError, RuntimeError) as error:
        print(f"cost.py: {error}", file=sys.stderr)
        return 1 if isinstance(error, RuntimeError) else 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
