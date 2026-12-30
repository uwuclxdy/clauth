#!/usr/bin/env python3
"""Compare old-home.json with status --json --all; exit 0, 1 on a differs, 2 unreadable."""

# PLACEHOLDER(copy): the error and finding sentences below.
import json
import sys
from datetime import UTC, datetime


def number(raw):
    digits = raw[1:] if raw[:1] in (b"+", b"-") else raw
    return int(raw) if digits.isdigit() else None


def days_from_civil(year, month, day):
    y = year - 1 if month <= 2 else year
    era = -((399 - y) // 400) if y < 0 else y // 400
    yoe = y - era * 400
    doy = (153 * (month - 3 if month > 2 else month + 9) + 2) // 5 + day - 1
    return era * 146097 + yoe * 365 + yoe // 4 - yoe // 100 + doy - 719468


def instant(value):
    """Epoch seconds by 0.20's iso_to_epoch_secs; None when it cannot be read."""
    raw = value.encode() if isinstance(value, str) else None
    if raw is None or len(raw) < 19 or raw[4:5] + raw[7:8] != b"--" or raw[10:11] != b"T":
        return None
    fields = [number(raw[a:b]) for a, b in ((0, 4), (5, 7), (8, 10), (11, 13), (14, 16), (17, 19))]
    if None in fields:
        return None
    year, month, day, hour, minute, second = fields
    tail = raw[19:]
    if tail[:1] == b".":
        rest = tail[1:]
        tail = rest[len(rest) - len(rest.lstrip(b"0123456789")):]
    if not tail or tail[:1] == b"Z":
        offset = 0
    else:
        signed = tail[:1]
        if signed not in (b"+", b"-") or any(c != 58 and not 48 <= c <= 57 for c in tail[1:]):
            return None
        digits = tail[1:].replace(b":", b"")
        if len(digits) == 2:
            offset = number(signed + digits) * 3600
        elif len(digits) == 4:
            offset = number(signed + digits[:2]) * 3600 + number(signed + digits[2:]) * 60
        else:
            return None
    return days_from_civil(year, month, day) * 86400 + hour * 3600 + minute * 60 + second - offset


def show(value, time=False):
    if time and value is not None:
        return datetime.fromtimestamp(value, UTC).strftime("%Y-%m-%dT%H:%M:%SZ")
    if isinstance(value, dict):
        part = [show(value.get(k)) for k in ("enabled", "percent")]
        return f"{{enabled: {part[0]}, percent: {part[1]}}}"
    if isinstance(value, float) and value.is_integer():
        value = int(value)
    return json.dumps(value, ensure_ascii=False)


def when(value):
    seconds = instant(value)
    return show(seconds, True) if seconds is not None else show(value)


def same_time(a, b):
    sa, sb = instant(a), instant(b)
    return a == b if sa is None and sb is None else sa == sb


def pair(a, b, time=False):
    if time:
        return f"old-home {when(a)}, status {when(b)}"
    return f"old-home {show(a)}, status {show(b)}"


def same(a, b):
    return a == b if None in (a, b) else abs(a - b) <= 1e-9


def compare(old, status):
    for field in ("active", "active_codex"):
        a, b = old.get(field), status.get(field + "_profile")
        if a != b:
            yield ("differs", f"{field}: {pair(a, b)}")
    old_p = {p.get("name"): p for p in old["profiles"]}
    new_p = {p.get("name"): p for p in status["profiles"]}
    for one, other, side in ((old_p, new_p, "old-home"), (new_p, old_p, "status")):
        for name in sorted(set(one) - set(other)):
            yield ("differs", f"profile {show(name)}: only in {side}")
    old_at, new_at = instant(old["at"]), instant(status["generated_at"])
    for name in sorted(set(old_p) & set(new_p)):
        o, s = old_p[name], new_p[name]
        prefix, u = f"profiles/{name}/", old.get("unreadable") or []
        unreadable = any((f.get("file") or "").startswith(prefix) for f in u)
        for field, login in (("harness", False), ("disabled", False), ("plan", True)):
            a, b = o.get(field), s.get("tier" if field == "plan" else field)
            if a != b:
                unread = a is None and b is not None and (login or unreadable)
                w = "unread" if unread else "differs"
                yield (w, f"{name} {field}: {pair(a, b)}")
        for field in ("spend", "extra_usage"):
            a, b = o.get(field), s.get(field)
            if a is None or b is None:
                if a is not None or b is not None:
                    unread = a is None and unreadable
                    w = "unread" if unread else "differs"
                    yield (w, f"{name} {field}: {pair(a, b)}")
            else:
                for part in ("enabled", "percent"):
                    x, y = a.get(part), b.get(part)
                    if not same(x, y):
                        yield ("differs", f"{name} {field}.{part}: {pair(x, y)}")
        old_w = {x.get("label"): x for x in (o.get("windows") or [])}
        new_w = {x.get("label"): x for x in (s.get("windows") or [])}
        for label in sorted(set(old_w) | set(new_w)):
            a, b = old_w.get(label), new_w.get(label)
            if a is None or b is None:
                in_status = b is not None
                side = "status" if in_status else "old-home"
                other = "old-home" if in_status else "status"
                x = b if in_status else a
                reset, read = instant(x.get("resets_at")), instant(x.get("read_at"))
                low, high = min(old_at, new_at), max(old_at, new_at)
                head = f"{name} {label}: {side}"
                if reset is not None and low < reset <= high:
                    tail = f"has it (reset {show(reset, True)}), {other} does not"
                    yield ("lapsed", f"{head} {tail}")
                elif read is not None and read > (old_at if in_status else new_at):
                    tail = f"has it (read at {show(read, True)}), {other} does not"
                    yield ("newer", f"{head} {tail}")
                elif in_status and o.get("windows") is None and unreadable:
                    yield ("unread", f"{name} {label}: old-home null, status has it")
                else:
                    yield ("differs", f"{head} has it, {other} does not")
                continue
            ra, rb = instant(a.get("read_at")), instant(b.get("read_at"))
            newer = (ra is not None and ra > new_at) or (rb is not None and rb > old_at)
            w = "newer" if newer else "differs"
            rows = (
                ("share", a.get("used"), b.get("utilization_pct"), False),
                ("reset", a.get("resets_at"), b.get("resets_at"), True),
                ("time read", a.get("read_at"), b.get("read_at"), True),
            )
            for field, x, y, is_time in rows:
                if same_time(x, y) if is_time else same(x, y):
                    continue
                yield (w, f"{name} {label} {field}: {pair(x, y, is_time)}")


def main(argv):
    try:
        if len(argv) != 2:
            raise ValueError("needs <old-home.json> <status.json>")
        parsed = []
        for path, k in ((argv[0], "at"), (argv[1], "generated_at")):
            with open(path, encoding="utf-8") as handle:
                doc = json.load(handle)
            if instant(doc.get(k)) is None or type(doc.get("profiles")) is not list:
                raise ValueError(f"{path}: needs {k} and profiles")
            parsed.append(doc)
        old, status = parsed
    except (OSError, ValueError, AttributeError, IndexError) as error:
        print(f"rig compare: {error}", file=sys.stderr)
        return 2
    try:
        findings = list(compare(old, status))
    except Exception as error:
        print(f"rig compare: {' '.join(str(error).split())}", file=sys.stderr)
        return 2
    for word, text in findings:
        print(f"{word} {text}")
    return 1 if any(word == "differs" for word, _ in findings) else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
