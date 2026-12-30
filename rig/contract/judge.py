#!/usr/bin/env python3
"""Holds a running clauth against the contract: one line per difference on stdout, nothing where
they agree. Exit 0 clean, 1 differences, 2 could not run.
  --socket PATH | --link LINK | (neither: `clauth api --where`)   --token-file PATH
  --change  sends harmless write-back actions and holds the build's refusals to the contract
  --restart CMD  with --change: restarts the server between the two sends; old epoch numbers are void
  --newer  something the contract does not know is a note on stderr, not a difference
  --control  breaks one expectation of its own in each rule; exit 0 only when each was found
"""
import sys
sys.dont_write_bytecode = True
import argparse, copy, hashlib, http.client, json, queue, re, socket, ssl, subprocess, threading, time, uuid, urllib.parse
from http.client import HTTPException
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
try:
    import check
except Exception as exc:  # check.py stands beside judge.py
    sys.stderr.write("judge: cannot import check.py beside judge.py: %s\n" % exc)
    sys.exit(2)
IDLE, SNAP_MAX, WATCH, DRAIN = 6.0, 12.0, 4.0, 0.3
BEAT_MAX, BEAT_EARLY = 20.0, 12.0
FRAMES = {"open": "FrameOpen", "reset": "FrameReset", "put": "FramePut", "patch": "FramePatch", "drop": "FrameDrop",
          "ready": "FrameReady", "beat": "FrameBeat", "text": "FrameText", "bye": "FrameBye", "actions": "FrameActions"}
FIXED = ["inbox", "sessions", "agents", "terminals", "profiles", "speed", "automations", "services",
         "jobs", "devices", "settings", "actions"]
GONE = {"ended", "unknown"}
class Fatal(Exception):
    pass
def snip(v, n=160):
    s = v if isinstance(v, str) else json.dumps(v, default=str)
    return s if len(s) <= n else s[:n] + "..."
# --------------------------------------------------------------------------- contract and report
def load_data():
    """This repository's generated JSON parts, read by check.py."""
    data = check.load(check.CONTRACT)
    data["settings"] = data.get("settings") or {}
    return data
class Report:
    def __init__(self, newer=False):
        self.rows, self.count, self.newer = {}, 0, newer

    @staticmethod
    def norm(line):
        head, sep, tail = line.partition(": ")
        return re.sub(r"(?<=/)\d+(?=/|:)", "*", head) + sep + tail
    def add(self, line, key=None):
        k = key if key is not None else self.norm(line)
        if k in self.rows:
            self.rows[k][1] += 1
        else:
            self.rows[k] = [line, 1]
        self.count += 1
    def unknown(self, line, key=None):
        if self.newer:
            self.note("newer: " + line)
        else:
            self.add(line, key)
    def note(self, line):
        sys.stderr.write(line + "\n")
        sys.stderr.flush()
    def emit(self):
        for line, n in self.rows.values():
            sys.stdout.write(line + ("" if n == 1 else " (%d times)" % n) + "\n")
        sys.stdout.flush()
def _unknown_finding(line, where):
    body = line[len(where + ": "):] if line.startswith(where + ": ") else line
    return body.endswith(": not in the schema") or " is not one of [" in body
def add_findings(report, findings, where, group=None, schema=False):
    pre = where + ": "
    for line in findings:
        body = line[len(pre):] if line.startswith(pre) else line
        key = ((group or where), Report.norm(body))
        if schema and _unknown_finding(line, where):
            report.unknown(line, key)
        else:
            report.add(line, key)
    return len(findings)
def checked(where, fn, *args):
    try:
        checked.failed = False
        return fn(*args)
    except Exception as exc:
        checked.failed = True
        return ["%s: not of the contract's shape (%s)" % (where, type(exc).__name__)]
def check_value(data, c, report, where, shape, value, group=None):
    special = None
    if isinstance(value, dict):
        if shape == "ItemPage" and isinstance(value.get("items"), list):
            good, unk = [], []
            for it in value["items"]:
                (unk if isinstance(it, dict) and isinstance(it.get("type"), str) and it["type"] not in check.ITEMS else good).append(it)
            if unk:
                value = dict(value, items=good)
                for it in unk:
                    report.unknown("%s: item type %r is not an item type of the contract" % (where, it["type"]))
                    f = [x for x in checked(where, check.one, c, where, "ItemBase", it) if not x.endswith(": not in the schema")]
                    add_findings(report, f, where, group, True)
        if shape == "Question":
            t = value.get("type")
            if not isinstance(t, str) or t not in check.WANTS:
                special = "question"
                if isinstance(t, str):
                    report.unknown("%s: type %r is not a question type of the contract" % (where, t))
                probe = dict(value, wants=None)
                if isinstance(t, str): probe["type"] = next(iter(check.WANTS))
                f = checked(where, check.one, c, where, "Question", probe)
                add_findings(report, f, where, group, True)
                if checked.failed or any(not _unknown_finding(x, where) for x in f): return
        elif shape == "Item":
            t = value.get("type")
            if isinstance(t, str) and t not in check.ITEMS:
                special = "item"
                report.unknown("%s: type %r is not an item type of the contract" % (where, t))
                f = [x for x in checked(where, check.one, c, where, "ItemBase", value) if not x.endswith(": not in the schema")]
                add_findings(report, f, where, group, True)
                if checked.failed or any(not _unknown_finding(x, where) for x in f): return
    if special is None:
        f = checked(where, check.one, c, where, shape, value)
        add_findings(report, f, where, group, True)
        if checked.failed or any(not _unknown_finding(x, where) for x in f): return
    if not isinstance(value, dict): return
    if shape == "Action":
        probe = dict(value, outcome="running", result=None) if value.get("outcome") == "done" else dict(value, result=None)
        add_findings(report, checked(where, check.named, data, c, where, shape, probe), where, group)
        if checked.failed: return
        if isinstance(value.get("action"), str) and value["action"] in data["actions"]:
            add_findings(report, checked(where, check.result, data, c, where, value), where, group)
    else:
        add_findings(report, checked(where, check.named, data, c, where, shape, value), where, group)
# --------------------------------------------------------------------------- transport
def _tlv(der, i):
    if i + 2 > len(der) or (der[i + 1] & 0x80 and i + 3 + (der[i + 1] & 0x7F) > len(der)):
        raise ValueError("short DER")
    tag, l, p = der[i], der[i + 1], i + 2
    if l & 0x80:
        n = l & 0x7F
        l, p = int.from_bytes(der[p:p + n], "big"), p + n
    if p + l > len(der):
        raise ValueError("short DER value")
    return tag, p, p + l
def spki_sha256(der):
    """SHA-256 of the SubjectPublicKeyInfo in a DER certificate."""
    tag, s, _ = _tlv(der, 0)
    tag2, s2, e2 = _tlv(der, s) if tag == 0x30 else (0, 0, 0)
    if tag != 0x30 or tag2 != 0x30:
        raise ValueError("not a certificate")
    parts, p = [], s2
    while p < e2:
        t, _, ve = _tlv(der, p)
        parts.append((t, p, ve))
        p = ve
    i = 1 if parts and parts[0][0] == 0xA0 else 0
    return hashlib.sha256(der[parts[i + 5][1]:parts[i + 5][2]]).hexdigest() if len(parts) >= i + 6 else \
        (_ for _ in ()).throw(ValueError("bad certificate"))
class PinError(Exception):
    def __init__(self, got, want):
        super().__init__(got)
        self.got, self.want = got, want
class PinnedTLS(http.client.HTTPSConnection):
    def __init__(self, host, port, context, pin, timeout):
        super().__init__(host, port, context=context, timeout=timeout)
        self.pin = pin
    def connect(self):
        super().connect()
        try:
            got = spki_sha256(self.sock.getpeercert(binary_form=True))
        except ValueError as exc:
            self.close()
            raise PinError("unreadable certificate (%s)" % exc, self.pin)
        if got != self.pin:
            self.close()
            raise PinError(got, self.pin)
class UnixConnection(http.client.HTTPConnection):
    def __init__(self, path, timeout):
        super().__init__("localhost", timeout=timeout)
        self.path = path
    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(self.timeout)
        self.sock.connect(self.path)
class PipeSocket:
    """Windows named pipe opened as an unbuffered file, with the calls http.client makes."""
    def __init__(self, path):
        self._f = open(path, "r+b", buffering=0)
    def sendall(self, data):
        view = memoryview(data)
        while view:
            view = view[self._f.write(view):]
    def makefile(self, mode, buffering=-1):
        return self._f
    def close(self):
        try:
            self._f.close()
        except OSError:
            pass
class PipeConnection(http.client.HTTPConnection):
    def __init__(self, path, timeout):
        super().__init__("localhost", timeout=timeout)
        self.pipe_path = path
    def connect(self):
        self.sock = PipeSocket(self.pipe_path)
class Http:
    def __init__(self, kind, target, tls=None, pin=None, token=None, timeout=20):
        self.kind, self.target, self.tls, self.pin, self.token, self.timeout = kind, target, tls, pin, token, timeout
    def _conn(self, timeout=None):
        t = timeout or self.timeout
        if self.kind == "unix":
            return UnixConnection(self.target, t)
        if self.kind == "pipe":
            return PipeConnection(self.target, t)
        host, port = self.target
        if self.tls is not None:
            return PinnedTLS(host, port, self.tls, self.pin, t) if self.pin is not None else \
                http.client.HTTPSConnection(host, port, context=self.tls, timeout=t)
        return http.client.HTTPConnection(host, port, timeout=t)
    def _headers(self, extra=None):
        h = dict(extra or {})
        if self.token:
            h["Authorization"] = "Bearer " + self.token
        return h
    def request(self, method, path, body=None, timeout=None):
        conn = self._conn(timeout)
        try:
            h, data = self._headers(), None
            if body is not None:
                data = json.dumps(body).encode("utf-8")
                h["Content-Type"] = "application/json"
            conn.request(method, path, body=data, headers=h)
            resp = conn.getresponse()
            return resp.status, {k.lower(): v for k, v in resp.getheaders()}, resp.read()
        finally:
            try:
                conn.close()
            except Exception:
                pass
    def open_stream(self, path, timeout=None):
        conn = self._conn(timeout)
        try:
            conn.request("GET", path, headers=self._headers({"Accept": "text/event-stream"}))
            return conn, conn.getresponse()
        except Exception:
            try:
                conn.close()
            except Exception:
                pass
            raise
class Response:
    def __init__(self, status, body):
        self.status, self.body = status, body
    def json(self):
        return json.loads(self.body.decode("utf-8"))
def req(http, method, path, body=None, timeout=None):
    try:
        status, _, raw = http.request(method, path, body, timeout)
        return Response(status, raw)
    except PinError:
        raise
    except (OSError, HTTPException) as exc:
        raise Fatal("%s %s: %s" % (method, path, exc))
class SSE:
    """One thread reads the stream's frames into a queue; every wait is a wait on that queue."""
    def __init__(self, conn, resp):
        self.conn, self.resp, self.q, self.frame_t = conn, resp, queue.Queue(), time.monotonic()
        threading.Thread(target=self._read, daemon=True).start()
    def close(self):
        """End the stream now: wake the reading thread, so closing never waits for a frame."""
        sock = getattr(self.conn, "sock", None)
        if isinstance(sock, PipeSocket):  # nothing wakes a pipe's reader
            threading.Thread(target=self._close, daemon=True).start()
            return
        if sock is not None:
            try: sock.shutdown(socket.SHUT_RDWR)
            except OSError: pass
        self._close()
    def _close(self):
        try: self.conn.close()
        except Exception: pass
    def _read(self):
        lines = []
        try:
            while True:
                raw = self.resp.readline()
                t = time.monotonic()
                if not raw:
                    if lines: self.q.put((t, "\n".join(lines)))
                    self.q.put((t, None))
                    return
                line = raw.decode("utf-8", "replace").rstrip("\r\n")
                if line == "" and lines:
                    self.q.put((t, "\n".join(lines)))
                    lines = []
                elif line.startswith("data:"):
                    lines.append(line[5:].lstrip(" "))
        except Exception as exc:
            self.q.put((time.monotonic(), exc))
    def _line(self, deadline):
        try:
            t, payload = self.q.get_nowait()
        except queue.Empty:
            if deadline is None:
                return None
            rem = deadline - time.monotonic()
            if rem <= 0: return None
            try:
                t, payload = self.q.get(timeout=rem)
            except queue.Empty:
                return None
        if isinstance(payload, Exception):
            raise EOFError(str(payload))
        return t, payload
    def next_frame(self, deadline):
        got = self._line(deadline)
        if got is None:
            return None
        t, text = got
        self.frame_t = t
        if text is None:
            raise EOFError("end of stream")
        try:
            return json.loads(text)
        except ValueError:
            return text
# --------------------------------------------------------------------------- stream rules
def _get_path(obj, path):
    cur = obj
    for p in path.split("."):
        if not isinstance(cur, dict) or p not in cur:
            return None
        cur = cur[p]
    return cur
def apply_patch(obj, frame, problems):
    out = copy.deepcopy(obj)
    for sect in ("set", "remove", "upsert", "order"):
        if sect in frame and not isinstance(frame.get(sect), dict): return None
    for k, v in frame.get("set", {}).items():
        if "." not in k and "[" not in k: out[k] = copy.deepcopy(v)
    for k, ids in frame.get("remove", {}).items():
        lst = _get_path(out, k)
        if not isinstance(lst, list) or not isinstance(ids, list): return None
        drop = set(i for i in ids if isinstance(i, str))
        lst[:] = [x for x in lst if not (isinstance(x, dict) and x.get("id") in drop)]
    for k, entries in frame.get("upsert", {}).items():
        lst = _get_path(out, k)
        if not isinstance(lst, list) or not isinstance(entries, list): return None
        for e in entries:
            if not isinstance(e, dict): continue
            for i, x in enumerate(lst):
                if isinstance(x, dict) and x.get("id") == e.get("id"):
                    lst[i] = copy.deepcopy(e); break
            else:
                lst.append(copy.deepcopy(e))
    for k, ids in frame.get("order", {}).items():
        lst = _get_path(out, k)
        if not isinstance(lst, list) or not isinstance(ids, list): return None
        inlst = [x.get("id") for x in lst if isinstance(x, dict)]
        if any(i not in ids for i in inlst):
            problems.append("order of %s lacks %s; contract says order gives the list's full order" % (k, snip([i for i in inlst if i not in ids], 80)))
        if len(ids) != len(set(i for i in ids if isinstance(i, str))):
            problems.append("order of %s names an id twice" % k)
        by, want = {x.get("id"): x for x in lst if isinstance(x, dict)}, set(i for i in ids if isinstance(i, str))
        lst[:] = [by[i] for i in ids if isinstance(i, str) and i in by] + [x for x in lst if not (isinstance(x, dict) and x.get("id") in want)]
    return out
class StreamAudit:
    def __init__(self, data, c, report, req, epoch_req=None, states=None):
        self.data, self.c, self.report, self.req, self.epoch_req = data, c, report, dict(req), epoch_req
        self.epoch, self.opened, self.frame_count, self.bye = None, False, 0, None
        self.text_seen, self.text_end = set(), {}
        self.states = states if states is not None else {}
        for t in self.req:
            self.states.setdefault(t, self.new_state(t))
    def new_state(self, topic):
        return {"topic": topic, "objects": {}, "revs": {}, "last_n": None, "good_n": None, "ready": False,
                "reset": False, "usable": False, "mode": "snapshot", "order_flagged": False, "flags": set()}
    def bad(self, msg):
        self.report.add(msg)
    def _opened(self, frame):
        self.opened = True
        self.epoch = frame.get("epoch") if isinstance(frame, dict) else None
        for t, st in self.states.items():
            st["usable"] = (self.req.get(t) is not None and self.epoch_req is not None and self.epoch is not None
                            and self.epoch_req == self.epoch and not t.startswith("text:"))
            st.update(mode="catchup" if st["usable"] else "snapshot", ready=False, reset=False, order_flagged=False, flags=set())
    def feed(self, frame):
        self.frame_count += 1
        if isinstance(frame, str):
            return self.bad("stream: a frame is not JSON: %s" % snip(frame))
        if not isinstance(frame, dict):
            return self.bad("stream: a frame is not an object: %s" % snip(frame))
        op, where = frame.get("op"), "stream frame %s" % (frame.get("op"),)
        if not self.opened:
            if op != "open":
                self.bad("stream: first frame is op %r, contract says open is the first frame" % (op,))
                self._opened(None)
            else:
                self._opened(frame)
                return self._shape(where, frame)
        if op == "open":
            self.bad("stream: open at frame %d, contract says open is the first frame" % self.frame_count)
            return self._shape(where, frame)
        self._shape(where, frame)
        if not isinstance(op, str) or (op not in FRAMES and op != "actions"):
            if isinstance(op, str):
                self.report.unknown("stream frame %s: not a frame of the contract" % op)
            return
        if op == "actions":
            return self.bad("stream: actions frame on the event stream; contract says only over the WebSocket")
        {"reset": self.on_reset, "put": self.on_put, "patch": self.on_patch, "drop": self.on_drop,
         "ready": self.on_ready, "beat": self.on_beat, "text": self.on_text, "bye": self.on_bye}[op](frame)
    def _shape(self, where, frame):
        op = frame.get("op")
        shape = FRAMES.get(op) if isinstance(op, str) else None
        if shape is None:
            if not isinstance(op, str):
                add_findings(self.report, checked(where, check.one, self.c, where, "Frame", frame), where, schema=True)
            return
        lines = checked(where, check.one, self.c, where, shape, frame)
        if shape == "FramePut":
            lines = [x for x in lines if not x.startswith(where + ": is: ") and x != where + ": 'is' is a required property"]
        if isinstance(frame.get("kind"), str) and frame.get("kind") not in check.KIND:
            lines = [x for x in lines if not (x.startswith(where + ": kind: ") and " is not one of [" in x)]
        add_findings(self.report, lines, where, schema=True)
    def order(self, st, op):
        if st["ready"]:
            return
        t, f = st["topic"], st["flags"]
        if st["mode"] == "catchup":
            if op == "patch" and "patch" not in f:
                f.add("patch")
                self.bad("stream %s: patch before ready on reconnect with %s@%s; contract says whole puts, never an old patch" % (t, t, self.req.get(t)))
            return
        if op == "patch" and "patch" not in f:
            f.add("patch")
            self.bad("stream %s: patch before ready; contract says a snapshot sends whole puts" % t)
        if op == "drop" and "drop" not in f:
            f.add("drop")
            self.bad("stream %s: drop before ready; contract says a snapshot sends reset, puts, ready" % t)
        if not st["reset"] and not st["order_flagged"] and op in ("put", "ready"):
            st["order_flagged"] = True
            if op == "put":
                self.bad("stream %s: put before reset; contract says reset comes first for a topic without a number" % t)
            else:
                self.bad("stream %s: ready before reset; contract says reset comes first for a topic without a number" % t)
    def check_n(self, st, op, n):
        if not isinstance(n, int) or isinstance(n, bool):
            return
        if st["last_n"] is not None and n <= st["last_n"]:
            self.bad("stream %s: %s n %d is not above %d; contract says numbers go out rising" % (st["topic"], op, n, st["last_n"]))
        st["last_n"] = n
        if st["ready"]:
            st["good_n"] = n
    def topic(self, frame, op):
        t = frame.get("topic")
        if not isinstance(t, str):
            return None, t
        st = self.states.get(t)
        if st is None:
            if op not in ("bye", "beat"):
                self.bad("stream %s: %s for a topic that was not asked for" % (t, op))
            return None, t
        if t.startswith("text:"):
            self.bad("stream %s: %s on a text topic; contract says text topics have no number and no ready" % (t, op))
            return None, t
        return st, t
    def card(self, w, obj):
        if not isinstance(obj, dict):
            return
        bad = [f for f in ("modes", "launch") if f in obj] + \
              ["%s.%s" % (f, sub) for f, sub in (("plan", "items"), ("context", "parts")) if isinstance(obj.get(f), dict) and sub in obj[f]]
        if bad:
            self.bad("%s: a session card carries %s; contract says a card leaves out plan.items, modes, context.parts and launch" % (w, ", ".join(bad)))
    def unknown_kind(self, w, k):
        self.report.unknown("%s: kind %s is not a kind of the contract" % (w, k))
    def on_reset(self, frame):
        st, t = self.topic(frame, "reset")
        if st is None:
            return
        if st["ready"]:
            self.bad("stream %s: reset after ready" % t)
        if st["usable"] and not st["reset"]:
            self.bad("stream %s: reconnect with epoch %s and %s@%s got reset; contract says only changes since %s are sent"
                     % (t, self.epoch_req, t, self.req.get(t), self.req.get(t)))
        st.update(reset=True, last_n=None, good_n=None, mode="snapshot", usable=False, ready=False, objects={}, revs={})
    def on_put(self, frame):
        st, t = self.topic(frame, "put")
        if st is None:
            return
        self.order(st, "put")
        self.check_n(st, "put", frame.get("n"))
        k, oid, rev, isv = frame.get("kind"), frame.get("id"), frame.get("rev"), frame.get("is")
        if not (isinstance(k, str) and isinstance(oid, str)):
            return
        st["objects"][(k, oid)], st["revs"][(k, oid)] = isv, rev
        w = "stream put %s %s %s" % (t, k, oid)
        if isinstance(isv, dict):
            if isv.get("id") != oid:
                self.bad("%s: frame id is %s, the object's id is %s" % (w, oid, isv.get("id")))
            if isv.get("rev") != rev:
                self.bad("%s: frame rev is %s, the object's rev is %s" % (w, rev, isv.get("rev")))
        if k in check.KIND:
            if "is" in frame:
                check_value(self.data, self.c, self.report, w, check.KIND[k], isv, "stream put %s %s" % (t, k))
            if k == "session" and not t.startswith("chat:"):
                self.card(w, isv)
        else:
            self.unknown_kind(w, k)
    def on_patch(self, frame):
        st, t = self.topic(frame, "patch")
        if st is None:
            return
        self.order(st, "patch")
        self.check_n(st, "patch", frame.get("n"))
        k, oid, base, rev = frame.get("kind"), frame.get("id"), frame.get("base"), frame.get("rev")
        w = "stream patch %s %s %s" % (t, k, oid)
        if not (isinstance(k, str) and isinstance(oid, str)):
            return
        key = (k, oid)
        last = st["revs"].get(key)
        if last is None:
            self.bad("%s: patch for an object this topic never sent (base %s)" % (w, base))
        elif base != last:
            self.bad("%s: base %s, but this topic last sent rev %s; contract says base is that rev" % (w, base, last))
        if isinstance(base, int) and isinstance(rev, int) and rev <= base:
            self.bad("%s: rev %s is not above base %s; contract says rev is the revision the patch leads to" % (w, rev, base))
        if isinstance(frame.get("set"), dict):
            for sk in frame["set"]:
                if "." in sk or "[" in sk:
                    self.bad("%s: set names %s, not a top-level field; contract says set replaces a top-level field whole" % (w, sk))
        obj, merged, problems = st["objects"].get(key), None, []
        if isinstance(obj, dict):
            merged = apply_patch(obj, frame, problems)
            for p in problems:
                self.bad("%s: %s" % (w, p))
        if obj is not None and merged is None:
            self.bad("%s: patch names a path the object lacks" % w)
        st["revs"][key] = rev
        if not isinstance(merged, dict):
            return
        merged["rev"] = rev
        st["objects"][key] = merged
        if k in check.KIND:
            check_value(self.data, self.c, self.report, w, check.KIND[k], merged, "stream patch %s %s" % (t, k))
            if k == "session" and not t.startswith("chat:"):
                self.card(w, merged)
        else:
            self.unknown_kind(w, k)
    def on_drop(self, frame):
        st, _ = self.topic(frame, "drop")
        if st is None:
            return
        self.order(st, "drop")
        self.check_n(st, "drop", frame.get("n"))
        if isinstance(frame.get("kind"), str) and isinstance(frame.get("id"), str):
            key = (frame.get("kind"), frame.get("id"))
            st["objects"].pop(key, None)
            st["revs"].pop(key, None)
    def on_ready(self, frame):
        st, t = self.topic(frame, "ready")
        if st is None:
            return
        self.order(st, "ready")
        n = frame.get("n")
        if st["ready"]:
            self.bad("stream %s: ready twice in one snapshot" % t)
        if isinstance(n, int):
            if st["last_n"] is not None and n < st["last_n"]:
                self.bad("stream %s: ready n %d is below %d; contract says ready carries the topic's last number" % (t, n, st["last_n"]))
            st["last_n"], st["good_n"] = max(st["last_n"] or 0, n), n
        st["ready"] = True
    def on_beat(self, frame):
        last = frame.get("last")
        if not isinstance(last, dict):
            return
        for t, st in self.states.items():
            if t.startswith("text:") or not st["ready"] or st["last_n"] is None:
                continue
            if t not in last:
                self.bad("stream beat: last lacks %s; contract says it has each topic's last number" % t)
            elif last[t] != st["last_n"]:
                self.bad("stream beat: last.%s is %s, the topic's last number is %s" % (t, last[t], st["last_n"]))
    def on_text(self, frame):
        t = frame.get("topic")
        if not isinstance(t, str) or not t.startswith("text:") or t not in self.states:
            return self.bad("stream text %s: text frame on a topic that is not an asked-for text topic" % (t,))
        key, frm, add = (t, frame.get("item"), frame.get("part") or "text"), frame.get("from"), frame.get("add")
        first = key not in self.text_end
        if first:
            self.text_end[key] = 0
            if frm != 0:
                self.bad("stream %s item %s: first text frame is from %s; contract says joining the topic starts with from 0" % (t, frame.get("item"), frm))
        sig = (key, frm, add)
        if sig in self.text_seen:
            return self.bad("stream %s item %s part %s: text frame repeated (from %s)" % (t, key[1], key[2], frm))
        self.text_seen.add(sig)
        end = self.text_end[key]
        if isinstance(frm, int):
            if frm > end and not first:
                self.bad("stream %s item %s part %s: text frame starts at %s, after the last one ended at %s; contract says the next starts where the last ended or before" % (t, key[1], key[2], frm, end))
            self.text_end[key] = max(end, frm + (len(add.encode("utf-16-le")) // 2 if isinstance(add, str) else 0))
    def on_bye(self, frame):
        self.bye = frame.get("why")
        if self.bye in ("stopping", "updating") and frame.get("back_in_s") is None and self.all_ready():
            self.bad("stream bye: %s without back_in_s; contract says a client comes back in back_in_s" % self.bye)
    def pending(self):
        return [t for t, st in self.states.items() if not t.startswith("text:") and not st["ready"]]
    def all_ready(self):
        return not self.pending()
    def report_missing(self):
        for t in self.pending():
            self.bad("stream %s: no ready came; contract says ready follows the snapshot of a topic" % t)
def compare_snapshots(merged, fresh, report):
    for topic, ms in merged.states.items():
        fs = fresh.states.get(topic)
        if fs is None or not ms["ready"] or not fs["ready"]:
            continue
        mo, fo, exact = ms["objects"], fs["objects"], ms["good_n"] == fs["good_n"]
        for key in set(mo) & set(fo):
            a, b = mo[key], fo[key]
            if not isinstance(a, dict) or not isinstance(b, dict):
                continue
            ar, br = a.get("rev"), b.get("rev")
            if ar == br:
                if a != b:
                    report.add("stream fresh snapshot %s %s %s: same rev %s, different object than after catch-up"
                               % (topic, key[0], key[1], ar))
            elif exact:
                report.add("stream fresh snapshot %s %s %s: rev %s, but the merged object has rev %s at the same n"
                           % (topic, key[0], key[1], br, ar))
            elif isinstance(ar, int) and isinstance(br, int) and br < ar:
                report.add("stream fresh snapshot %s %s %s: rev %s is below the merged rev %s" % (topic, key[0], key[1], br, ar))
        if exact:
            for key in set(mo) - set(fo):
                report.add("stream fresh snapshot %s %s %s: missing from the fresh snapshot; catch-up kept it"
                           % (topic, key[0], key[1]))
            for key in set(fo) - set(mo):
                report.add("stream fresh snapshot %s %s %s: in the fresh snapshot, missing after catch-up"
                           % (topic, key[0], key[1]))
# --------------------------------------------------------------------------- stream reading
def stream_url(topics, epoch=None):
    parts = [urllib.parse.quote(t, safe=":@") + ("@" + str(n) if n is not None else "") for t, n in topics]
    url = "/v1/stream?topics=" + ",".join(parts) + "&beat=15"
    return url + ("&epoch=" + urllib.parse.quote(str(epoch), safe="") if epoch is not None else "")
def read_stream(http, url, audit, data, c, report, watch=0.0):
    try:
        conn, resp = http.open_stream(url)
    except (OSError, HTTPException) as exc:
        raise Fatal("GET /stream: %s" % exc)
    if resp.status != 200:
        try: raw = resp.read()
        except Exception: raw = b""
        try: conn.close()
        except Exception: pass
        err = ""
        try:
            body = json.loads(raw.decode("utf-8"))
            if isinstance(body, dict):
                err = body.get("error", ""); add_findings(report, checked("GET /stream", check.one, c, "GET /stream", "Error", body), "GET /stream", schema=True)
        except Exception: pass
        report.add("GET /stream: answered %d %s, contract gives the frames as an event stream" % (resp.status, err))
        return "error", audit
    stream = SSE(conn, resp)
    try:
        deadline, hard = time.monotonic() + IDLE, time.monotonic() + SNAP_MAX
        ready_all, watch_until, drain_until = False, None, None
        while True:
            now = time.monotonic()
            lim = min(deadline, hard) if not ready_all else (
                (drain_until if drain_until is not None else watch_until) if watch_until is not None else None)
            if lim is None or lim - now <= 0: break
            try: frame = stream.next_frame(lim)
            except EOFError:
                if audit.frame_count == 0: raise Fatal("stream closed before the first frame")
                raise Fatal("stream closed before its snapshot finished (%d frames read)" % audit.frame_count)
            if frame is None: break
            audit.feed(frame)
            topic = frame.get("topic") if isinstance(frame, dict) else None
            if not isinstance(frame, dict) or topic not in audit.states or not audit.states[topic]["ready"]:
                deadline = time.monotonic() + IDLE
            if not ready_all and audit.all_ready():
                ready_all = True
                if watch <= 0: break
                watch_until = time.monotonic() + watch
            elif ready_all and watch > 0 and isinstance(frame, dict) and frame.get("op") in ("put", "patch", "drop") \
                    and drain_until is None:
                drain_until = time.monotonic() + DRAIN
            if audit.bye is not None:
                if not ready_all: raise Fatal("stream gave bye %s before its snapshot finished" % audit.bye)
                break
        if not ready_all:
            if audit.bye is not None: raise Fatal("stream gave bye %s before its snapshot finished" % audit.bye)
            audit.report_missing(); return "incomplete", audit
        return "ok", audit
    finally:
        stream.close()
def cut_test(http, data, c, report, main):
    numbers = [(t, st["good_n"]) for t, st in main.states.items() if st["good_n"] is not None]
    if not numbers:
        return report.note("left out: cut-line test (no topic had a good number)")
    epoch, url = main.epoch, stream_url(numbers, main.epoch)
    try:
        conn, resp = http.open_stream(url)
    except (OSError, HTTPException) as exc:
        raise Fatal("GET /stream reconnect: %s" % exc)
    if resp.status != 200:
        try:
            conn.close()
        except Exception:
            pass
        return report.add("GET /stream reconnect: answered %d, contract gives the frames as an event stream" % resp.status)
    sse = SSE(conn, resp)
    try:
        frame = sse.next_frame(time.monotonic() + IDLE)
    except EOFError:
        frame = None
    sse.close()
    if not isinstance(frame, dict) or frame.get("op") != "open":
        return report.add("GET /stream reconnect: first frame is %s, contract says open is the first frame" % snip(frame))
    if frame.get("epoch") != epoch:
        report.add("GET /stream reconnect: epoch %s, this stream's epoch is %s" % (frame.get("epoch"), epoch))
    merged = StreamAudit(data, c, report, numbers, epoch_req=epoch, states=main.states)
    if read_stream(http, url, merged, data, c, report)[0] != "ok":
        return
    fresh = StreamAudit(data, c, report, [(t, None) for t, _ in numbers])
    if read_stream(http, stream_url([(t, None) for t, _ in numbers]), fresh, data, c, report)[0] == "ok":
        compare_snapshots(merged, fresh, report)
def beat_open(http, data, c, report):
    audit, opened = StreamAudit(data, c, report, [("settings", None)]), time.monotonic()
    try:
        conn, resp = http.open_stream(stream_url([("settings", None)]))
    except (OSError, HTTPException) as exc:
        raise Fatal("GET /stream: %s" % exc)
    if resp.status != 200:
        try:
            conn.close()
        except Exception:
            pass
        report.add("GET /stream (settings): answered %d, contract gives the frames as an event stream" % resp.status)
        return None
    return SSE(conn, resp), audit, opened
def beat_finish(http, sse, audit, opened, report):
    last_t, beat_seen, ready = opened, False, False
    try:
        while True:
            try:
                frame = sse.next_frame(None)
                if frame is None:
                    ready = ready or audit.all_ready()
                    now = time.monotonic()
                    lim = last_t + BEAT_MAX if ready else min(last_t + IDLE, opened + SNAP_MAX)
                    if now >= lim:
                        break
                    frame = sse.next_frame(lim)
            except EOFError:
                if audit.frame_count == 0:
                    report.add("GET /stream (settings): stream closed before the first frame")
                elif not audit.all_ready():
                    audit.report_missing()
                elif audit.bye is None:
                    req(http, "GET", "/v1/hello")
                    report.add("GET /stream (settings): stream closed before a beat, without bye; contract says a stream that ends without bye is a lost line")
                return
            if frame is None:
                break
            audit.feed(frame)
            ready = ready or audit.all_ready()
            t = sse.frame_t
            op = frame.get("op") if isinstance(frame, dict) else None
            if op == "beat" and ready:
                beat_seen = True
                if t - last_t < BEAT_EARLY:
                    report.add("stream beat: came %.1f s after silence; contract says beat after beat seconds (15)"
                               % (t - last_t))
                last_t = t
                break
            last_t = t
        if not audit.all_ready():
            audit.report_missing()
        elif not beat_seen:
            report.add("stream beat: no beat within %d s of silence; contract says beat after beat seconds (15)" % BEAT_MAX)
    finally:
        sse.close()
# --------------------------------------------------------------------------- hello, schema, routes
def check_hello(data, c, report, h, tls, key):
    check_value(data, c, report, "GET /hello", "Hello", h)
    if not isinstance(h, dict):
        return
    if tls:
        if key is not None and h.get("fingerprint") != key:
            report.add("GET /hello: fingerprint is %r, the link's key is %r; contract says over TLS it equals the key"
                       % (h.get("fingerprint"), key))
    elif h.get("fingerprint") is not None:
        report.add("GET /hello: fingerprint is %r on the local socket; contract says it is null on the local socket alone"
                   % (h.get("fingerprint"),))
def _norm_schema(v):
    if isinstance(v, dict): return {k: (str(x).split("/")[-1] if k == "$ref" else _norm_schema(x)) for k, x in v.items()}
    return [_norm_schema(x) for x in v] if isinstance(v, list) else v
def check_schema(data, c, report, page):
    check_value(data, c, report, "GET /schema", "SchemaPage", page)
    if not isinstance(page, dict): return
    for row in (page.get("routes") if isinstance(page.get("routes"), list) else []):
        if isinstance(row, dict) and row.get("route") in data["routes"]:
            want = data["routes"][row["route"]].get("right")
            if row.get("right") != want:
                report.add("GET /schema: route %s says right %s, contract says %s" % (row["route"], row.get("right"), want))
    defaults = {"on": "-", "kept": True, "agents": False, "own": False, "desk": False, "now": False, "refuses": [], "asks": [], "needs": [], "with": {}, "gives": {}, "expect": []}
    for row in (page.get("actions") if isinstance(page.get("actions"), list) else []):
        if not isinstance(row, dict) or row.get("action") not in data["actions"]: continue
        spec = data["actions"][row["action"]]
        for field, got in row.items():
            if field == "action": continue
            if field in ("right", "says"):
                want, same = spec.get(field), got == spec.get(field)
            elif field in defaults:
                want = spec.get(field, defaults[field])
                g = got if got is not None or field == "on" else defaults[field]
                if field == "on": same = ("-" if g is None else g) == ("-" if want is None else want)
                elif field in ("refuses", "asks", "needs", "expect"): same = isinstance(g, list) and isinstance(want, list) and set(g) == set(want)
                elif field in ("with", "gives"): same = _norm_schema(g or {}) == _norm_schema(want or {})
                elif field in ("kept", "agents", "own", "desk", "now"): same = bool(g) == bool(want)
                else: same = g == want
            else: continue
            if not same:
                report.add("GET /schema: action %s says %s %s, actions.yaml says %s" % (row["action"], field, snip(got, 60), snip(want, 60)))
def error_body(report, c, where, resp):
    try:
        body = resp.json()
    except Exception:
        body = None
    if not isinstance(body, dict):
        return None, "", False
    n = add_findings(report, checked(where, check.one, c, where, "Error", body), where, schema=True)
    return body, body.get("error", ""), n == 0
def error_answer(report, c, where, resp, gives):
    _, err, _ = error_body(report, c, where, resp); report.add("%s: answered %d %s, contract gives %s" % (where, resp.status, err, gives))
def ok_body(report, data, c, where, resp, gives):
    shape = gives if isinstance(gives, str) and gives in c.defs else None
    if resp.status != 200:
        return error_answer(report, c, where, resp, gives)
    if shape is None and not isinstance(gives, dict):
        return None  # bytes or verbatim rows: the status is the check
    try:
        body = resp.json()
    except Exception:
        return report.add("%s: body is not JSON: %s" % (where, snip(resp.body[:80])))
    if shape is not None:
        check_value(data, c, report, where, shape, body)
    elif not isinstance(body, dict):
        report.add("%s: body is not an object" % where)
    else:
        for k, typ in gives.items():
            if not (isinstance(body.get(k), str) if typ == "string" else body.get(k) is not None):
                report.add("%s: %s is %s, contract gives %s" % (where, k, snip(body.get(k)), typ))
    return body
class Ctx:
    def __init__(self, rights):
        self.rights = rights
        self.session = self.session_readable = self.turn = self.profile = self.project = None
        self.project_folder = self.file_path = self.model = self.job = self.job_version = None
        self.action = self.ref = None
def _refs(node, out):
    if isinstance(node, dict):
        if isinstance(node.get("ref"), str) and node["ref"]: out.append(node["ref"])
        for v in node.values(): _refs(v, out)
    elif isinstance(node, list):
        for v in node: _refs(v, out)
def _objs(audits, kind):
    return [obj for a in audits if a for st in a.states.values() for (k, _), obj in st["objects"].items() if k == kind and isinstance(obj, dict)]
def build_ctx(ctx, audits):
    sess = _objs(audits, "session")
    for s in sess:
        ctx.session = ctx.session or s.get("id")
        if ctx.session_readable is None and s.get("readable") is True:
            ctx.session_readable = s.get("id")
        if ctx.model is None and isinstance(s.get("model"), dict):
            ctx.model = s["model"].get("live")
    ctx.session = ctx.session_readable or ctx.session
    for attr, kind in (("profile", "profile"), ("project", "project"), ("job", "job"), ("action", "action")):
        objs = _objs(audits, kind)
        if objs and getattr(ctx, attr) is None:
            setattr(ctx, attr, objs[0].get("id"))
    projs = _objs(audits, "project")
    if projs and not ctx.project_folder:
        ctx.project_folder = projs[0].get("folder")
def concrete(route, ctx):
    tmpl = route.split(" ", 1)[1]
    q, qs = urllib.parse.quote, urllib.parse.urlencode
    if tmpl == "/sessions/{id}/turns/{turn}/diff":
        return ("/v1/sessions/%s/turns/%s/diff" % (q(ctx.session, safe=""), q(str(ctx.turn), safe="")), None) \
            if ctx.session and ctx.turn is not None else (None, "no session or turn")
    for prefix, attr, what in (("/sessions/{id}", "session", "session"), ("/profiles/{id}", "profile", "profile"),
                               ("/models/{id}", "model", "model"), ("/projects/{id}", "project", "project"),
                               ("/jobs/{id}", "job", "job"), ("/blobs/{ref}", "ref", "ref")):
        if tmpl.startswith(prefix):
            val, rest = getattr(ctx, attr), tmpl[len(prefix):]
            if not val:
                return None, "no " + what
            if prefix == "/projects/{id}" and rest == "/diff":
                return ("/v1/projects/%s/diff?%s" % (q(val, safe=""), qs({"path": ctx.file_path})), None) \
                    if ctx.file_path else (None, "no file path")
            if prefix == "/jobs/{id}" and rest == "/diff":
                return ("/v1/jobs/%s/diff?%s" % (q(val, safe=""), qs({"from": str(ctx.job_version), "to": "now"})), None) \
                    if ctx.job_version is not None else (None, "no brief version")
            return "/v1" + prefix.split("{")[0] + q(str(val), safe="") + rest, None
    if tmpl.startswith("/actions/{id}"):
        return ("/v1/actions/%s" % q(ctx.action, safe=""), None) if ctx.action else (None, "no action")
    if tmpl == "/folder":
        return ("/v1/folder?" + qs({"path": ctx.project_folder}), None) if ctx.project_folder else (None, "no folder")
    if tmpl == "/file":
        return ("/v1/file?" + qs({"path": ctx.file_path}), None) if ctx.file_path else (None, "no file")
    if tmpl == "/search":
        return "/v1/search?q=clauth", None
    return (None, "no id for the route") if "{" in tmpl else ("/v1" + tmpl, None)
def placeholder_url(route, row):
    url = "/v1" + re.sub(r"\{[^}]+\}", "judge", route.split(" ", 1)[1])
    qv = {k: v for k, v in (("path", "/"), ("q", "judge"), ("from", "0"), ("to", "now")) if k in (row.get("query") or {})}
    return url + ("?" + urllib.parse.urlencode(qv) if qv else "")
def check_forbidden(data, c, report, route, right, resp):
    if resp.status != 403:
        return report.add("%s: answered %d, contract says 403 for a device without the %s right" % (route, resp.status, right))
    body, _, valid = error_body(report, c, route, resp)
    if not valid:
        if body is None:
            report.add("%s: 403 body is not an Error" % route)
        return
    fix = body.get("fix")
    if not isinstance(fix, str) or right not in re.findall(r"[A-Za-z0-9_]+", fix):
        report.add("%s: 403 Error fix is %r, contract says fix names the right %s" % (route, fix, right))
def route_open(row, rights):
    right = row.get("right", "read")
    return right in ("none", "by action") or right in rights, right
def route_left_out(route, change):
    """Why a walk of the routes leaves [route] out, or None to ask it."""
    if route == "GET /terminals/{id}/stream":
        return "a WebSocket, not a JSON body"
    if route == "GET /sessions/{id}/summary" and not change:
        return "costs a model call"
    return None
def test_routes(data, c, http, report, ctx, listed_routes):
    arr = lambda v: v if isinstance(v, list) else []
    listed = [r for r in data["routes"] if r.startswith("GET ") and r in listed_routes]
    first = ["GET /sessions", "GET /projects", "GET /sessions/{id}/items", "GET /profiles/{id}/offers", "GET /projects/{id}/changes", "GET /jobs/{id}/versions", "GET /folder"]
    for route in sorted(listed, key=lambda r: (first.index(r) if r in first else len(first), listed.index(r))):
        if route in ("GET /hello", "GET /schema", "GET /stream"): continue
        if (why := route_left_out(route, False)):
            report.note("left out: %s (%s)" % (route, why)); continue
        row = data["routes"][route]
        opened, right = route_open(row, ctx.rights)
        if not opened:
            report.note("left out: %s (needs %s)" % (route, right))
            url, _ = concrete(route, ctx)
            check_forbidden(data, c, report, route, right, req(http, "GET", url or placeholder_url(route, row))); continue
        url, why = concrete(route, ctx)
        if url is None:
            report.note("left out: %s (%s)" % (route, why)); continue
        body = ok_body(report, data, c, route, req(http, "GET", url), row.get("gives"))
        if not isinstance(body, dict): continue
        if route == "GET /sessions":
            ss = [s for s in arr(body.get("sessions")) if isinstance(s, dict)]
            ids = [s.get("id") for s in ss if s.get("id")]
            if ids:
                ctx.session = ids[0] if ctx.session is None or ctx.session not in ids else ctx.session
                ctx.session_readable = next((s["id"] for s in ss if s.get("readable") is True), ctx.session) or ctx.session
                for s in ss:
                    p, m = s.get("profile"), s.get("model")
                    ctx.profile = ctx.profile or (p.get("id") if isinstance(p, dict) else None)
                    ctx.model = ctx.model or (m.get("live") if isinstance(m, dict) else None)
        elif route == "GET /projects":
            ps = [p for p in arr(body.get("projects")) if isinstance(p, dict)]
            if ps:
                ctx.project = ctx.project or ps[0].get("id")
                ctx.project_folder = ctx.project_folder or (ps[0].get("folder") if isinstance(ps[0].get("folder"), str) else None)
        elif route == "GET /sessions/{id}/items":
            items = arr(body.get("items"))
            ctx.turn = next((it["turn"] for it in items if isinstance(it, dict) and it.get("turn") is not None), ctx.turn)
            refs = []; _refs(items, refs)
            ctx.ref = ctx.ref or (refs[0] if refs else None)
        elif route == "GET /profiles/{id}/offers":
            os_ = [o for o in arr(body.get("offers")) if isinstance(o, dict) and isinstance(o.get("model"), dict)]
            if os_: ctx.model = ctx.model or os_[0]["model"].get("id")
        elif route == "GET /projects/{id}/changes":
            fs = [f for f in arr(body.get("files")) if isinstance(f, dict)]
            if fs: ctx.file_path = ctx.file_path or fs[0].get("path")
        elif route == "GET /jobs/{id}/versions":
            vs = [v for v in arr(body.get("versions")) if isinstance(v, dict)]
            if vs: ctx.job_version = vs[0].get("n")
        elif route == "GET /folder" and ctx.project_folder:
            for e in arr(body.get("entries")):
                if isinstance(e, dict) and e.get("type") == "file" and e.get("name"):
                    ctx.file_path = ctx.project_folder.rstrip("/") + "/" + e["name"]; break
def check_lacks_route(data, c, report, route, resp):
    body, err, _ = error_body(report, c, route, resp)
    if resp.status != 503:
        return report.add("%s: answered %d %s, contract says 503 unavailable for a route this build lacks"
                          % (route, resp.status, err))
    if body is None:
        return report.add("%s: body is not an Error" % route)
    if err != "unavailable":
        report.add("%s: answered 503 %s, contract says 503 unavailable for a route this build lacks" % (route, err))
    elif body.get("retry") != "no":
        report.add("%s: unavailable has retry %r, contract says retry: no" % (route, body.get("retry")))
def lacks_routes(data, c, http, report, ctx, listed, change=False):
    for route, row in data["routes"].items():
        if route in listed:
            continue
        if not route.startswith("GET "):
            report.note("left out: %s (not a GET route)" % route)
            continue
        if (why := route_left_out(route, change)): report.note("left out: %s (%s)" % (route, why)); continue
        opened, right = route_open(row, ctx.rights)
        if not opened:
            report.note("left out: %s (needs %s)" % (route, right))
            continue
        check_lacks_route(data, c, report, route, req(http, "GET", placeholder_url(route, row)))
def check_lacks_action(report, where, ans):
    if not isinstance(ans, dict):
        return
    err = ans.get("error") if isinstance(ans.get("error"), dict) else {}
    if ans.get("outcome") != "refused" or err.get("error") != "not_supported":
        report.add("%s: answered %s %s, contract says refused with not_supported for an action this build lacks"
                   % (where, ans.get("outcome"), err.get("error")))


_NO = object()
def sample(s, defs, depth=0):
    if depth > 8 or not isinstance(s, dict):
        return _NO
    if "$ref" in s:
        key = str(s["$ref"]).split("/")[-1]
        return sample(defs[key], defs, depth + 1) if key in defs else _NO
    if "const" in s:
        return copy.deepcopy(s["const"])
    if "enum" in s:
        return copy.deepcopy(s["enum"][0])
    for key in ("oneOf", "anyOf"):
        if key in s:
            for opt in s[key]:
                v = sample(opt, defs, depth + 1)
                if v is not _NO and v is not None:
                    return v
            return _NO
    t = s.get("type")
    if isinstance(t, list):
        t = next((x for x in t if x != "null"), t[0] if t else None)
    if t == "string":
        return "x" * max(1, s.get("minLength", 0))
    if t == "integer":
        return max(1, s.get("minimum", 0))
    if t == "number":
        return 1.0
    if t == "boolean":
        return True
    if t == "array":
        n = s.get("minItems", 0)
        v = sample(s.get("items") or {}, defs, depth + 1) if n else None
        return [] if n == 0 else (_NO if v is _NO else [v] * n)
    if t == "object" or "properties" in s:
        out = {}
        for need in s.get("required", []):
            prop = (s.get("properties") or {}).get(need)
            v = sample(prop, defs, depth + 1) if prop is not None else _NO
            if v is _NO:
                return _NO
            out[need] = v
        return out
    return {}
def action_rights(row):
    r = row.get("right", "control"); return {"read"} if r == "read" else ({"control"} if r == "control" else {"control", r})
def write_req(http, opts, method, path, body=None, timeout=None):
    if not opts.change:
        raise Fatal("refusing to send %s %s without --change" % (method, path))
    return req(http, method, path, body, timeout)
def lacks_actions(data, c, http, opts, report, listed, rights):
    missing = [n for n in data["actions"] if n not in listed]
    calls = []
    for name in missing:
        row = data["actions"][name]
        why = "on -" if row.get("on") == "-" else ("own" if row.get("own") else ("desk" if row.get("desk") else None))
        need = action_rights(row)
        if why is None and not need <= rights: why = "needs " + ",".join(sorted(need))
        if why is not None:
            report.note("left out: action %s (%s)" % (name, why)); continue
        call = {"id": str(uuid.uuid4()), "action": name, "on": "judge_no_such_" + name.replace(".", "_")}
        w, ok = {}, True
        for field in row.get("needs", []):
            schema = (row.get("with") or {}).get(field)
            v = sample(schema, c.defs) if schema is not None else _NO
            if v is _NO: ok = False; break
            w[field] = v
        if not ok:
            report.note("left out: action %s (no sample for its needs)" % name); continue
        if w: call["with"] = w
        if row.get("now") and "turn" not in w:
            call["until"] = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(time.time() + 60)) + ".000Z"
        calls.append(call)
    if not calls: return
    where = "POST /actions (actions this build lacks)"
    body, acts = answer_acts(report, data, c, where, write_req(http, opts, "POST", "/v1/actions", {"actions": calls, "stop_on_refusal": False}))
    if body is None: return
    by = {a.get("id"): a for a in acts}
    for call in calls:
        ans = by.get(call["id"])
        if isinstance(ans, dict): check_lacks_action(report, "%s %s" % (where, call["action"]), ans)
        else: report.add("%s: answer has no action for %s" % (where, call["action"]))
# --------------------------------------------------------------------------- entries
def socket_entry(opts, data, c, report):
    token = None
    if opts.token_file:
        try: token = Path(opts.token_file).read_text().strip()
        except OSError as exc: raise Fatal("--token-file: %s" % exc)
        if not token: raise Fatal("--token-file is empty")
    if opts.socket:
        path = opts.socket
    else:
        try: r = subprocess.run(["clauth", "api", "--where"], capture_output=True, text=True, timeout=15)
        except Exception as exc: raise Fatal("clauth api --where: %s" % exc)
        lines = [x.strip() for x in r.stdout.splitlines() if x.strip()]
        if r.returncode != 0 or not lines:
            raise Fatal("clauth api --where: exited %d, said %r" % (r.returncode, (r.stderr or r.stdout)[:200]))
        path = lines[0]
    http = Http("pipe" if sys.platform == "win32" or path.startswith("\\\\.\\pipe\\") else "unix", path, token=token)
    resp = req(http, "GET", "/v1/hello")
    if resp.status == 401 and token:
        _, err, _ = error_body(report, c, "GET /hello", resp)
        raise Fatal("GET /hello answered 401 %s: the device token is not valid" % err)
    if resp.status != 200:
        error_body(report, c, "GET /hello", resp)
        report.add("GET /hello: answered %d, contract says 200 Hello on the local socket" % resp.status)
        return http, None
    try: h = resp.json()
    except Exception:
        report.add("GET /hello: body is not JSON: %s" % snip(resp.body[:80])); return http, None
    check_hello(data, c, report, h, False, None)
    if token is None and isinstance(h, dict):
        dev = h.get("device") if isinstance(h.get("device"), dict) else {}
        if dev.get("id") not in ("desk", "nobody"):
            report.add("GET /hello: device id is %r on the local socket; contract says desk or nobody" % (dev.get("id"),))
        elif dev.get("id") == "desk" and isinstance(dev.get("rights"), list):
            miss = sorted(r for r in c.defs["Right"].get("enum", []) if r not in dev["rights"])
            if miss: report.add("GET /hello: desk rights lack %s; contract says every right" % ", ".join(miss))
    return http, h
def parse_link(link):
    if "#" not in link:
        raise Fatal("--link has no #fragment")
    qs = urllib.parse.parse_qs(link.split("#", 1)[1], keep_blank_values=True)
    get = lambda k: (qs.get(k) or [None])[0]
    at, code, key = get("at"), get("code"), get("key")
    if get("clauth") != "1" or not at or not code:
        raise Fatal("--link is not a v1 pairing link (clauth=1, at, code)")
    if not key:
        raise Fatal("--link lacks key; contract says a TLS server's hello carries a fingerprint")
    host, _, port = at.rpartition(":")
    if not host or not port.isdigit():
        raise Fatal("--link at is not host:port: %r" % at)
    return host.strip("[]"), int(port), code, key.strip().lower()
def link_entry(opts, data, c, report, cleanup):
    host, port, code, key = parse_link(opts.link)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    tls.check_hostname, tls.verify_mode = False, ssl.CERT_NONE
    http = Http("tcp", (host, port), tls=tls, pin=key)
    cleanup["http"] = http
    resp = req(http, "GET", "/v1/hello")
    if resp.status != 401:
        report.add("GET /hello: answered %d without a token over TLS, contract says 401 with an Error" % resp.status)
        return None, None
    body, _, valid = error_body(report, c, "GET /hello", resp)
    if not valid:
        if body is None: report.add("GET /hello: 401 body is not an Error: %s" % snip(resp.body[:80]))
        return None, None
    presp = req(http, "POST", "/v1/pair", {"code": code, "name": "judge"})
    if not (200 <= presp.status < 300):
        _, err, _ = error_body(report, c, "POST /pair", presp)
        raise Fatal("POST /pair answered %d %s" % (presp.status, err))
    try: pair = presp.json()
    except Exception:
        report.note("the paired device stays behind: POST /pair body is not JSON")
        raise Fatal("POST /pair body is not JSON")
    if not isinstance(pair, dict):
        report.note("the paired device stays behind: POST /pair body is not an object")
        raise Fatal("POST /pair body is not an object")
    token = pair.get("token")
    for field in ("host", "device"):
        v = pair.get(field)
        if not isinstance(v, str) or not (1 <= len(v) <= 128):
            report.add("POST /pair: %s is %s, contract gives an Id" % (field, snip(v)))
    device = pair.get("device") if isinstance(pair.get("device"), str) and pair.get("device") else None
    cleanup["device"] = device
    if not isinstance(token, str) or not token:
        report.note("the paired device stays behind: POST /pair gave no token")
        raise Fatal("POST /pair gave no token: %s" % snip(pair))
    http.token = token
    if device is None: report.note("the paired device stays behind: POST /pair named no device")
    hresp = req(http, "GET", "/v1/hello")
    if hresp.status != 200: raise Fatal("GET /hello with the paired token answered %d" % hresp.status)
    try: h = hresp.json()
    except Exception: raise Fatal("GET /hello body is not JSON")
    check_hello(data, c, report, h, True, key)
    return (http, h) if isinstance(h, dict) and h.get("fingerprint") == key else (None, None)
def teardown_link(data, c, report, cleanup):
    if not cleanup.get("device") or not cleanup.get("http") or not cleanup["http"].token:
        return
    call = {"id": str(uuid.uuid4()), "action": "device.remove", "on": cleanup["device"]}
    try:
        status, _, raw = cleanup["http"].request("POST", "/v1/actions", {"actions": [call]})
        ans = find_answer(report, data, c, "POST /actions (device.remove)", Response(status, raw), call["id"])
    except Exception as exc:
        return report.add("POST /actions device.remove: %s" % exc)
    if isinstance(ans, dict) and ans.get("outcome") == "refused":
        err = ans.get("error") or {}
        report.add("POST /actions device.remove: refused %s; contract says a device removes itself with read alone"
                   % (err.get("error") if isinstance(err, dict) else err))
# --------------------------------------------------------------------------- --change
def live_sessions(http):
    live, before = [], None
    for _ in range(50):
        resp = req(http, "GET", "/v1/sessions?role=all&limit=100" +
                   ("&before=" + urllib.parse.quote(str(before), safe="") if before else ""))
        if resp.status != 200:
            raise Fatal("GET /sessions?role=all answered %d" % resp.status)
        try:
            page = resp.json()
        except Exception:
            raise Fatal("GET /sessions?role=all body is not JSON")
        for s in (page.get("sessions") if isinstance(page, dict) and isinstance(page.get("sessions"), list) else []):
            st = (s.get("state") or {}).get("is") if isinstance(s, dict) and isinstance(s.get("state"), dict) else None
            if isinstance(s, dict) and st not in GONE:
                live.append((s.get("id"), st))
        before = page.get("next") if isinstance(page, dict) else None
        if not before:
            break
    return live
def live_on_topics(audit):
    """The same from the stream, for a build that has no GET /sessions; None when neither can say."""
    states = [audit.states.get(t) for t in ("sessions", "agents")] if audit is not None else [None]
    if any(st is None or not st["ready"] for st in states):
        return None
    return [(row.get("id"), (row.get("state") or {}).get("is")) for st in states for (kind, _), row in st["objects"].items()
            if kind == "session" and isinstance(row, dict) and (row.get("state") or {}).get("is") not in GONE]
def snapshot_topic(http, data, c, report, topic):
    audit = StreamAudit(data, c, report, [(topic, None)])
    if read_stream(http, stream_url([(topic, None)]), audit, data, c, report)[0] != "ok":
        raise Fatal("could not read the %s topic for --change" % topic)
    return audit.states[topic]
def choose_writeback(data, c, report, http, hello, rights, listed):
    def allowed(name):
        row = data["actions"].get(name)
        return row is not None and name in listed and action_rights(row) <= rights
    def call_for(action, field, val, on=None):
        c_ = {"id": str(uuid.uuid4()), "action": action, "with": {field: val}, "expect": {field: val}}
        if on is not None:
            c_["on"] = on
        return c_

    for action, topic, kind, field, needs_on in (
            ("profile.set_note", "profiles", "profile", "note", True),
            ("host.rename", "sessions", "host", "name", False),
            ("session.rename", "sessions", "session", "title", True)):
        if not allowed(action):
            continue
        st = snapshot_topic(http, data, c, report, topic)
        for (k, oid), obj in st["objects"].items():
            if k == kind and isinstance(obj, dict) and field in obj:
                return call_for(action, field, obj[field], oid if needs_on else None), (topic, kind, oid, obj.get("rev"))
    if allowed("device.rename"):
        dev = hello.get("device") if isinstance(hello.get("device"), dict) else {}
        st = snapshot_topic(http, data, c, report, "devices")
        obj = st["objects"].get(("device", dev.get("id"))) if isinstance(dev.get("id"), str) else None
        if isinstance(obj, dict) and isinstance(obj.get("name"), str):
            return call_for("device.rename", "name", obj["name"], dev["id"]), ("devices", "device", dev["id"], obj.get("rev"))
    raise Fatal("--change: no harmless write-back action is open to this device")
def answers_diff(a, b):
    if not isinstance(a, dict) or not isinstance(b, dict):
        return "whole answer differs"
    for k in sorted(set(a) | set(b)):
        if a.get(k) != b.get(k):
            return "%s: %s -> %s" % (k, snip(a.get(k), 60), snip(b.get(k), 60))
    return "whole answer differs"
def answer_acts(report, data, c, where, resp):
    if resp.status != 200:
        return error_answer(report, c, where, resp, "ActionAnswers"), []
    try: body = resp.json()
    except Exception:
        return report.add("%s: body is not JSON" % where), []
    if not isinstance(body, dict):
        return report.add("%s: body is not ActionAnswers" % where), []
    check_value(data, c, report, where, "ActionAnswers", body)
    return body, [a for a in (body.get("actions") if isinstance(body.get("actions"), list) else []) if isinstance(a, dict)]
def find_answer(report, data, c, where, resp, aid):
    body, acts = answer_acts(report, data, c, where, resp)
    if body is None: return None
    ans = next((a for a in acts if a.get("id") == aid), None)
    if ans is None: report.add("%s: answer has no action %s" % (where, aid))
    return ans
def settle(http, data, c, report, aid, first):
    if not isinstance(first, dict) or first.get("outcome") not in ("accepted", "running"):
        return first
    end = time.monotonic() + 10.0
    while time.monotonic() < end:
        time.sleep(0.2)
        resp = req(http, "GET", "/v1/actions/" + urllib.parse.quote(str(aid), safe=""))
        if resp.status != 200:
            error_answer(report, c, "GET /actions/{id}", resp, "Action")
            return first
        try:
            obj = resp.json()
        except Exception:
            report.add("GET /actions/{id}: body is not JSON")
            return first
        if isinstance(obj, dict):
            check_value(data, c, report, "GET /actions/{id}", "Action", obj)
            if obj.get("outcome") not in ("accepted", "running"):
                return obj
    raise Fatal("--change: action %s did not settle in 10 s" % aid)
def check_twice(data, c, report, call, first, second, rev_before, rev_after, kind):
    where = "POST /actions (%s on %s) sent twice with one id" % (call.get("action"), call.get("on") or "-")
    check_value(data, c, report, where, "Action", first)
    check_value(data, c, report, where, "Action", second)
    same = isinstance(first, dict) and isinstance(second, dict) and first == second
    if isinstance(first, dict) and isinstance(second, dict) and not same:
        report.add("%s: second answer differs (%s); contract says sent twice it runs once and answers the same"
                   % (where, answers_diff(first, second)))
    ran_once = False
    if isinstance(rev_before, int) and isinstance(rev_after, int):
        if rev_after - rev_before > 1:
            report.add("%s: the %s rev went %d -> %d, so it ran twice; contract says sent twice it runs once"
                       % (where, kind, rev_before, rev_after))
        elif rev_after < rev_before:
            report.add("%s: the %s rev went backwards %d -> %d" % (where, kind, rev_before, rev_after))
        else:
            ran_once = rev_after == rev_before + 1 and same
    return ran_once
def run_change(opts, data, c, http, report, hello, rights, listed_routes, listed_actions, audit_main):
    if "POST /actions" not in listed_routes:
        raise Fatal("--change: GET /schema does not list POST /actions")
    live = live_sessions(http) if "GET /sessions" in listed_routes else live_on_topics(audit_main)
    if live is None:
        return report.note("left out: --change (neither GET /sessions nor the topics sessions and agents say whether a session is live)")
    if live:
        raise Fatal("--change refuses this computer: session %s is live (%s)" % live[0])
    for attempt in range(2):
        call, target = choose_writeback(data, c, report, http, hello, rights, listed_actions)
        first = find_answer(report, data, c, "POST /actions",
                            write_req(http, opts, "POST", "/v1/actions", {"actions": [call]}), call["id"])
        if isinstance(first, dict) and first.get("outcome") == "refused":
            err = first.get("error") if isinstance(first.get("error"), dict) else {}
            if err.get("error") == "moved" and attempt == 0:
                continue
            raise Fatal("--change: %s was refused %s: %s" % (call["action"], err.get("error"), err.get("say")))
        break
    first = settle(http, data, c, report, call["id"], first)
    topic, kind, oid, rev_before = target
    if opts.restart:
        old_epoch = audit_main.epoch if audit_main else None
        old_nums = [(t, s["good_n"]) for t, s in audit_main.states.items()
                    if not t.startswith("text:") and s["good_n"] is not None] if audit_main else []
        try:
            rc = subprocess.run(opts.restart, shell=True, timeout=120)
        except subprocess.TimeoutExpired:
            raise Fatal("--restart command timed out")
        if rc.returncode != 0:
            raise Fatal("--restart command exited %d" % rc.returncode)
        end, up = time.monotonic() + 30.0, False
        while time.monotonic() < end:
            try:
                if req(http, "GET", "/v1/hello", timeout=3).status == 200:
                    up = True
                    break
            except Fatal:
                pass
            time.sleep(0.2)
        if not up:
            raise Fatal("--restart: the server did not answer GET /hello within 30 s")
        if old_epoch is None:
            report.note("left out: stream after restart (no epoch was read before the restart)")
        else:
            post = StreamAudit(data, c, report, old_nums or [("inbox", None)], epoch_req=old_epoch)
            state = read_stream(http, stream_url(old_nums or [("inbox", None)], old_epoch), post, data, c, report)[0]
            if state == "ok" and post.epoch == old_epoch:
                report.add("stream after restart: epoch %s is unchanged; contract says a new epoch voids all numbers" % (old_epoch,))
    second = settle(http, data, c, report, call["id"], find_answer(
        report, data, c, "POST /actions", write_req(http, opts, "POST", "/v1/actions", {"actions": [call]}), call["id"]))
    rev_after = None
    try:
        obj = snapshot_topic(http, data, c, report, topic)["objects"].get((kind, oid))
        rev_after = obj.get("rev") if isinstance(obj, dict) else None
    except Fatal:
        pass
    ran_once = check_twice(data, c, report, call, first, second, rev_before, rev_after, kind)
    field = next(iter(call["with"]))
    other = {"id": call["id"], "action": call["action"], "with": {field: "judge other body"}}
    if "on" in call:
        other["on"] = call["on"]
    ans = find_answer(report, data, c, "POST /actions (%s same id, another body)" % call["action"],
                      write_req(http, opts, "POST", "/v1/actions", {"actions": [other]}), call["id"])
    err = ans.get("error") if isinstance(ans, dict) and isinstance(ans.get("error"), dict) else {}
    if not isinstance(ans, dict) or ans.get("outcome") != "refused" or err.get("error") != "id_reused":
        report.add("POST /actions (%s same id, another body): answered %s %s, contract says refused with id_reused"
                   % (call["action"], ans.get("outcome") if isinstance(ans, dict) else ans, err.get("error")))
    val = call["with"][field]
    wrong = "judge wrong expect" if val != "judge wrong expect" else "judge wrong expect 2"
    wcall = {"id": str(uuid.uuid4()), "action": call["action"], "with": {field: val}, "expect": {field: wrong}}
    if "on" in call:
        wcall["on"] = call["on"]
    m1 = settle(http, data, c, report, wcall["id"], find_answer(
        report, data, c, "POST /actions (%s wrong expect)" % call["action"],
        write_req(http, opts, "POST", "/v1/actions", {"actions": [wcall]}), wcall["id"]))
    err = m1.get("error") if isinstance(m1, dict) and isinstance(m1.get("error"), dict) else {}
    if not isinstance(m1, dict) or m1.get("outcome") != "refused" or err.get("error") != "moved":
        report.add("POST /actions (%s wrong expect): answered %s %s, contract says refused with moved"
                   % (call["action"], m1.get("outcome") if isinstance(m1, dict) else m1, err.get("error")))
    m2 = find_answer(report, data, c, "POST /actions (%s refused, sent again)" % call["action"],
                     write_req(http, opts, "POST", "/v1/actions", {"actions": [wcall]}), wcall["id"])
    if isinstance(m1, dict) and isinstance(m2, dict) and m1 != m2:
        report.add("POST /actions (%s refused, sent again): answer differs (%s); contract says a refusal is kept and answers the same"
                   % (call["action"], answers_diff(m1, m2)))
    gr = req(http, "GET", "/v1/actions/" + urllib.parse.quote(str(call["id"]), safe=""))
    if gr.status == 200:
        try:
            obj = gr.json()
            check_value(data, c, report, "GET /actions/{id}", "Action", obj)
            if isinstance(second, dict) and isinstance(obj, dict) and obj != second:
                report.add("GET /actions/{id}: the kept action differs from the second answer (%s)" % answers_diff(second, obj))
        except Exception:
            report.add("GET /actions/{id}: body is not JSON")
    else:
        error_answer(report, c, "GET /actions/{id}", gr, "the kept Action")
    if ran_once:
        report.note("change: %s on %s sent twice with one id ran once" % (call["action"], call.get("on") or "-"))
# --------------------------------------------------------------------------- run
def run_live(opts, data, c, report):
    cleanup = {}
    try:
        if opts.link:
            http, hello = link_entry(opts, data, c, report, cleanup)
            if http is None: return
        else:
            http, hello = socket_entry(opts, data, c, report)
        if not isinstance(hello, dict): return
        dev = hello.get("device") if isinstance(hello.get("device"), dict) else {}
        rights = set(r for r in (dev.get("rights") if isinstance(dev.get("rights"), list) else []) if isinstance(r, str))
        sresp = req(http, "GET", "/v1/schema")
        if sresp.status != 200:
            error_answer(report, c, "GET /schema", sresp, "SchemaPage"); return
        try: schema = sresp.json()
        except Exception:
            report.add("GET /schema: body is not JSON: %s" % snip(sresp.body[:80])); return
        if not isinstance(schema, dict):
            report.add("GET /schema: body is not an object"); schema = {}
        check_schema(data, c, report, schema)
        if not isinstance(schema.get("routes"), list) or not isinstance(schema.get("actions"), list): return
        listed_routes = {r.get("route") for r in (schema.get("routes") if isinstance(schema.get("routes"), list) else []) if isinstance(r, dict)}
        listed_actions = {r.get("action") for r in (schema.get("actions") if isinstance(schema.get("actions"), list) else []) if isinstance(r, dict)}
        if isinstance(schema.get("routes"), list) and not listed_routes: report.add("GET /schema: lists no routes")
        audit, stream_state, beat = None, "absent", None
        if "GET /stream" in listed_routes and "read" in rights:
            beat = beat_open(http, data, c, report)
            audit = StreamAudit(data, c, report, [(t, None) for t in FIXED])
            stream_state, audit = read_stream(http, stream_url([(t, None) for t in FIXED]), audit, data, c, report, watch=WATCH)
        else:
            report.note("left out: GET /stream (%s)" % ("needs read" if "read" not in rights else "not in GET /schema"))
        ctx = Ctx(rights)
        build_ctx(ctx, [audit])
        test_routes(data, c, http, report, ctx, listed_routes)
        build_ctx(ctx, [audit])
        if stream_state == "ok" and audit is not None:
            extra = ([("chat:" + ctx.session, None), ("text:" + ctx.session, None)] if ctx.session else []) + \
                    ([("project:" + ctx.project, None)] if ctx.project else [])
            if extra:
                a2 = StreamAudit(data, c, report, extra)
                if read_stream(http, stream_url(extra), a2, data, c, report)[0] == "ok" and not ctx.ref:
                    refs = []
                    for st in a2.states.values():
                        for obj in st["objects"].values(): _refs(obj, refs)
                    ctx.ref = refs[0] if refs else None
        lacks_routes(data, c, http, report, ctx, listed_routes, opts.change)
        if opts.change: lacks_actions(data, c, http, opts, report, listed_actions, rights)
        if stream_state == "ok" and audit is not None: cut_test(http, data, c, report, audit)
        if opts.change:
            if opts.restart and beat is not None:
                beat[0].close()
                beat = None
            run_change(opts, data, c, http, report, hello, rights, listed_routes, listed_actions, audit)
        if beat is not None: beat_finish(http, *beat, report=report)
        elif opts.restart and stream_state == "ok":
            beat = beat_open(http, data, c, report)
            if beat is not None: beat_finish(http, *beat, report=report)
    except PinError as exc:
        report.add("TLS link: certificate key %s is not the link's key %s; contract says the key is held in the handshake" % (exc.got, exc.want))
    finally:
        if cleanup.get("device") and cleanup.get("http") and cleanup["http"].token:
            teardown_link(data, c, report, cleanup)
# --------------------------------------------------------------------------- --control
def schema_fixture(data, c):
    return {
        "routes": [{"route": r, "right": row.get("right", "read")} for r, row in data["routes"].items()],
        "rights": [{"right": r, "says": "x", "risk": None} for r in c.defs["Right"]["enum"]],
        "actions": [{"action": n, "on": row["on"], "right": row["right"], "kept": row.get("kept", True),
                     "agents": bool(row.get("agents", False)), "refuses": list(row.get("refuses", []))}
                    for n, row in data["actions"].items()],
        "settings": [{"key": k} for k in (data.get("settings") or {})],
        "events": [{"event": e, "says": None, "fields": []} for e in data["events"]],
    }
def run_control(data, c):
    examples = check.CONTRACT / "examples"
    world = examples / "world"
    try:
        sframes = json.loads((world / "sessions.json").read_text())
        pframes = json.loads((world / "profiles.json").read_text())
        ex = lambda n: json.loads((examples / n).read_text())
        hello, unavailable = ex("Hello.desk.json"), ex("Error.unavailable.json")
    except (OSError, ValueError) as exc:
        raise Fatal("--control needs the examples of the contract at %s: %s" % (examples, exc))
    session = next(f["is"] for f in sframes if f.get("op") == "put" and f.get("kind") == "session")
    chain = next(f["is"] for f in pframes if f.get("op") == "put" and f.get("kind") == "chain")
    now, sid, srev = hello.get("now") or "2026-12-27T18:30:00.000Z", session["id"], session["rev"]
    open_f = {"op": "open", "stream": "str_1", "epoch": "e1", "now": now}
    put = {"op": "put", "topic": "sessions", "n": 1, "kind": "session", "id": sid, "rev": srev, "is": copy.deepcopy(session)}
    base = [open_f, {"op": "reset", "topic": "sessions"}, put, {"op": "ready", "topic": "sessions", "n": 1}]
    patch_ok = {"op": "patch", "topic": "sessions", "n": 2, "kind": "session", "id": sid, "base": srev, "rev": srev + 1, "set": {"title": "again"}}
    text_ok = {"op": "text", "topic": "text:s_1", "item": "it_1", "from": 0, "add": "Hi"}
    text2_ok = {"op": "text", "topic": "text:s_1", "item": "it_1", "from": 2, "add": " there"}
    topics_t = (("sessions", None), ("text:s_1", None))
    def feed(r, frames, topics=(("sessions", None),), epoch_req=None):
        a = StreamAudit(data, c, r, list(topics), epoch_req=epoch_req)
        for f in frames:
            a.feed(f)
        return a
    def pair(ok_fn, bad_fn):
        r1, r2 = Report(), Report()
        try:
            ok_fn(r1)
            bad_fn(r2)
        except Exception as exc:
            sys.stderr.write("control raised: %r\n" % (exc,))
            return False
        return r1.count == 0 and r2.count > 0

    resp = lambda status, body: Response(status, json.dumps(body).encode())
    def qnew():
        r = Report(newer=True)
        r.note = lambda s: None
        return r

    schema = schema_fixture(data, c)
    b_routes = copy.deepcopy(schema); b_routes["routes"] = 5
    b_rr = copy.deepcopy(schema); b_rr["routes"][0]["right"] = "control" if b_rr["routes"][0]["right"] != "control" else "read"
    b_ar = copy.deepcopy(schema); b_ar["actions"][0]["right"] = "control" if b_ar["actions"][0]["right"] != "control" else "read"
    page = {"sessions": [copy.deepcopy(session)], "next": None}
    bad_page = copy.deepcopy(page); bad_page["sessions"][0]["state"]["is"] = "busy"
    act_good = {"id": "act_r1", "rev": 1, "action": "session.send", "on": "s_1", "outcome": "done", "made_at": now, "result": {"message": "m_1"}}
    act_bad = copy.deepcopy(act_good); act_bad["result"]["message"] = 7
    s_bad = copy.deepcopy(session); s_bad["can"] = dict(s_bad.get("can") or {}, **{"session.mark": True})
    a_good = {"id": "act_ctl_1", "rev": 1, "action": "host.check_update", "outcome": "refused", "made_at": now,
              "error": {"error": "not_supported", "say": "x", "retry": "no", "ran": "no"}}
    a_bad = copy.deepcopy(a_good); a_bad["error"]["error"] = "wrong_state"
    first = {"id": "act_c1", "rev": 1, "action": "profile.set_note", "on": "prof_work", "outcome": "done", "made_at": now, "result": None, "error": None}
    second = dict(first, made_at="2030-01-01T00:00:00.000Z")
    call = {"id": "act_c1", "action": "profile.set_note", "on": "prof_work", "with": {"note": None}}
    card = copy.deepcopy(session); card["modes"], card["launch"] = [], {"folder": "/tmp"}
    card["plan"] = dict(card.get("plan") or {"done": 0, "of": 1}, items=[{"id": "pi_1", "text": "x", "is": "open"}])
    card["context"] = dict(card.get("context") or {"used": 0, "window": None}, parts=[])
    cid, crev, cids = chain["id"], chain["rev"], [m["id"] for m in chain["members"]]
    cbase = [open_f, {"op": "reset", "topic": "profiles"}, {"op": "put", "topic": "profiles", "n": 1, "kind": "chain", "id": cid, "rev": crev, "is": copy.deepcopy(chain)}, {"op": "ready", "topic": "profiles", "n": 1}]
    cpatch = {"op": "patch", "topic": "profiles", "n": 2, "kind": "chain", "id": cid, "base": crev, "rev": crev + 1}
    good_403 = {"error": "needs_right", "say": "needs files", "retry": "when_changed", "ran": "no", "fix": "files", "field": None}
    r_unavail = resp(503, unavailable)
    good_bye, bad_bye = base + [{"op": "bye", "why": "stopping", "back_in_s": 1}], base + [{"op": "bye", "why": "stopping"}]
    good_cu = [open_f, {**put, "n": 2}, {"op": "ready", "topic": "sessions", "n": 2}]
    bad_cu = [open_f, {**put, "n": 2}, {**patch_ok, "n": 3}, {"op": "ready", "topic": "sessions", "n": 3}]
    bad_rst = [open_f, {"op": "reset", "topic": "sessions"}, {**put, "n": 2}, {"op": "ready", "topic": "sessions", "n": 2}]
    wframes = [open_f, {"op": "reset", "topic": "sessions"}, {"op": "put", "topic": "sessions", "n": 1, "kind": "widget", "id": "w_1", "rev": 1, "is": {"id": "w_1", "rev": 1}}, {"op": "ready", "topic": "sessions", "n": 1}]
    fp = "ab" * 32
    def snap_pair():
        r0, r1, r2 = Report(), Report(), Report()
        m = feed(r0, base)
        compare_snapshots(m, feed(Report(), base), r1)
        s2 = copy.deepcopy(session); s2["title"] = "different at the same rev"
        compare_snapshots(m, feed(Report(), base[:2] + [{**put, "is": s2}] + base[3:]), r2)
        return r0.count == 0 and r1.count == 0 and r2.count > 0
    def unknown_pair(kind):
        r1, r2 = Report(), qnew()
        if kind == "field":
            v = dict(session, future_field="from 1.3")
            check_value(data, c, r1, "GET /sessions", "Session", copy.deepcopy(v))
            check_value(data, c, r2, "GET /sessions", "Session", copy.deepcopy(v))
            return r1.count > 0 and r2.count == 0
        fr = base + [{"op": "ping", "x": 1}] if kind == "frame" else wframes
        feed(r1, fr)
        feed(r2, fr)
        return r1.count == 1 and r2.count == 0

    h_ok = lambda r: check_hello(data, c, r, hello, False, None)
    s_ok = lambda r: check_schema(data, c, r, copy.deepcopy(schema))
    u_ok = lambda r: check_lacks_route(data, c, r, "GET /file", r_unavail)
    p_ok = lambda r: feed(r, base).report_missing()
    tok_ok = lambda r: check_twice(data, c, r, call, first, first, 11, 12, "profile")
    def walk_paths(change, listed=None):
        paths, ctx = [], Ctx(set(c.defs["Right"]["enum"]))
        class W:
            note = add = unknown = lambda self, *a: None
            def request(self, method, path, body=None, timeout=None):
                paths.append(path)
                return 503, {}, json.dumps(unavailable).encode()
        ctx.session = "judge"
        if listed is None: lacks_routes(data, c, W(), W(), ctx, set(), change)
        else: test_routes(data, c, W(), W(), ctx, listed)
        return paths
    def check_walk(r, change, paths):
        summary = any("/summary" in p for p in paths)
        if not any("/v1/" in p and "/summary" not in p for p in paths):
            r.add("route walk asked no other GET route")
        if change != summary:
            r.add("route walk %s --change %s the summary route"
                  % ("with" if change else "without", "asked" if summary else "left out"))
    rules = [
        ("hello body", h_ok, lambda r: check_hello(data, c, r, dict(hello, contract=2), False, None)),
        ("hello fingerprint local", h_ok, lambda r: check_hello(data, c, r, dict(hello, fingerprint="ab"), False, None)),
        ("hello fingerprint tls", lambda r: check_hello(data, c, r, dict(hello, fingerprint=fp), True, fp), lambda r: check_hello(data, c, r, dict(hello, fingerprint="0" * 64), True, fp)),
        ("schema body", s_ok, lambda r: check_schema(data, c, r, copy.deepcopy(b_routes))),
        ("schema route right", s_ok, lambda r: check_schema(data, c, r, copy.deepcopy(b_rr))),
        ("schema action row", s_ok, lambda r: check_schema(data, c, r, copy.deepcopy(b_ar))),
        ("route body shape", lambda r: ok_body(r, data, c, "GET /sessions", resp(200, page), "SessionPage"), lambda r: ok_body(r, data, c, "GET /sessions", resp(200, bad_page), "SessionPage")),
        ("put before reset", lambda r: feed(r, base), lambda r: feed(r, [base[0], base[2], base[3]])),
        ("ready before reset", lambda r: feed(r, base), lambda r: feed(r, [base[0], base[3]])),
        ("numbers go out rising", lambda r: feed(r, base + [patch_ok]), lambda r: feed(r, base + [dict(patch_ok, n=1)])),
        ("ready after a snapshot", p_ok, lambda r: feed(r, base[:-1]).report_missing()),
        ("ready twice in one snapshot", lambda r: feed(r, base), lambda r: feed(r, base + [{"op": "ready", "topic": "sessions", "n": 1}])),
        ("ready number is the last", lambda r: feed(r, base), lambda r: feed(r, [base[0], base[1], {**put, "n": 2}, {"op": "ready", "topic": "sessions", "n": 1}])),
        ("patch base", lambda r: feed(r, base + [patch_ok]), lambda r: feed(r, base + [dict(patch_ok, base=srev - 1)])),
        ("patch rev above base", lambda r: feed(r, base + [patch_ok]), lambda r: feed(r, base + [dict(patch_ok, rev=srev)])),
        ("patch set is a top-level field", lambda r: feed(r, base + [patch_ok]), lambda r: feed(r, base + [dict(patch_ok, set={"state.since": now})])),
        ("patch order is the full list", lambda r: feed(r, cbase + [{**cpatch, "order": {"members": cids}}], (("profiles", None),)), lambda r: feed(r, cbase + [{**cpatch, "order": {"members": cids[:-1]}}], (("profiles", None),))),
        ("session card leaves out whole fields", lambda r: feed(r, base), lambda r: feed(r, [base[0], base[1], {**put, "is": card}, base[3]])),
        ("text topic", lambda r: feed(r, base + [text_ok], topics_t), lambda r: feed(r, base + [dict(text_ok, topic="sessions")], topics_t)),
        ("text starts at from 0", lambda r: feed(r, base + [text_ok], topics_t), lambda r: feed(r, base + [dict(text_ok, **{"from": 5})], topics_t)),
        ("text offsets", lambda r: feed(r, base + [text_ok, text2_ok], topics_t), lambda r: feed(r, base + [text_ok, dict(text2_ok, **{"from": 5})], topics_t)),
        ("text repeated", lambda r: feed(r, base + [text_ok, text2_ok], topics_t), lambda r: feed(r, base + [text_ok, text_ok], topics_t)),
        ("beat last has every topic", lambda r: feed(r, base + [{"op": "beat", "last": {"sessions": 1}}]), lambda r: feed(r, base + [{"op": "beat", "last": {}}])),
        ("beat last has the topic number", lambda r: feed(r, base + [{"op": "beat", "last": {"sessions": 1}}]), lambda r: feed(r, base + [{"op": "beat", "last": {"sessions": 0}}])),
        ("bye needs back_in_s", lambda r: feed(r, good_bye), lambda r: feed(r, bad_bye)),
        ("catch-up sends no old patch", lambda r: feed(r, good_cu, (("sessions", 1),), "e1"), lambda r: feed(r, bad_cu, (("sessions", 1),), "e1")),
        ("reconnect with a good number gets no reset", lambda r: feed(r, good_cu, (("sessions", 1),), "e1"), lambda r: feed(r, bad_rst, (("sessions", 1),), "e1")),
        ("fresh snapshot comparison", snap_pair),
        ("build lacks a route: status", u_ok, lambda r: check_lacks_route(data, c, r, "GET /file", resp(404, unavailable))),
        ("build lacks a route: error unavailable", u_ok, lambda r: check_lacks_route(data, c, r, "GET /file", resp(503, dict(unavailable, error="not_ready")))),
        ("build lacks a route: retry no", u_ok, lambda r: check_lacks_route(data, c, r, "GET /file", resp(503, dict(unavailable, retry="when_changed")))),
        ("build lacks an action: refused not_supported", lambda r: check_lacks_action(r, "POST /actions", a_good), lambda r: check_lacks_action(r, "POST /actions", a_bad)),
        ("route without a right answers 403 naming it", lambda r: check_forbidden(data, c, r, "GET /file", "files", resp(403, good_403)), lambda r: check_forbidden(data, c, r, "GET /file", "files", resp(403, dict(good_403, fix="device.set_rights")))),
        ("result fits gives", lambda r: check_value(data, c, r, "POST /actions", "Action", copy.deepcopy(act_good)), lambda r: check_value(data, c, r, "POST /actions", "Action", copy.deepcopy(act_bad))),
        ("named: can names an action", lambda r: check_value(data, c, r, "GET /sessions", "Session", copy.deepcopy(session)), lambda r: check_value(data, c, r, "GET /sessions", "Session", copy.deepcopy(s_bad))),
        ("unknown field is a difference, a note with --newer", lambda: unknown_pair("field")),
        ("unknown frame is a difference once, a note with --newer", lambda: unknown_pair("frame")),
        ("unknown kind is a difference once, a note with --newer", lambda: unknown_pair("kind")),
        ("action sent twice runs once: same answer", tok_ok, lambda r: check_twice(data, c, r, call, first, second, 11, 12, "profile")),
        ("action sent twice runs once: one rev", tok_ok, lambda r: check_twice(data, c, r, call, first, first, 11, 13, "profile")),
        ("route walk leaves the summary route out read-only", lambda r: check_walk(r, False, walk_paths(False)), lambda r: check_walk(r, False, walk_paths(True))),
        ("test_routes never asks the summary route", lambda r: check_walk(r, False, walk_paths(True, {"GET /sessions", "GET /sessions/{id}/summary"})), lambda r: check_walk(r, False, walk_paths(True))),
    ]
    ok_all = True
    for row in rules:
        name = row[0]
        try:
            ok = bool(row[1]() if len(row) == 2 else pair(row[1], row[2]))
        except Exception as exc:
            sys.stderr.write("control %s raised: %r\n" % (name, exc))
            ok = False
        ok_all = ok_all and ok
        sys.stdout.write(("found  " if ok else "MISSED ") + name + "\n")
    sys.stdout.flush()
    return 0 if ok_all else 1
# --------------------------------------------------------------------------- main
def main(argv=None):
    ap = argparse.ArgumentParser(
        description="Hold a running clauth against the v1 contract.", formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="Not looked at: coming back after a bye, slow clients, lists with $<id>, until, the 2 s of an answer, a session missing from a snapshot.")
    for flag in ("--socket", "--link", "--token-file", "--restart"):
        ap.add_argument(flag)
    ap.add_argument("--change", action="store_true")
    ap.add_argument("--newer", action="store_true")
    ap.add_argument("--control", action="store_true")
    opts = ap.parse_args(argv)
    if opts.socket and opts.link:
        sys.stderr.write("judge: give --socket or --link, not both\n")
        return 2
    if opts.restart and not opts.change:
        sys.stderr.write("judge: --restart needs --change\n")
        return 2
    try:
        data = load_data()
        c = check.Contract(data["objects"])
        if opts.control:
            return run_control(data, c)
        report = Report(newer=opts.newer)
        try:
            run_live(opts, data, c, report)
        finally:
            if report.count:
                report.emit()
        return 1 if report.count else 0
    except Fatal as exc:
        sys.stderr.write("judge: %s\n" % exc)
        return 2
    except Exception as exc:
        sys.stderr.write("judge: %s: %s\n" % (type(exc).__name__, exc))
        return 2


if __name__ == "__main__":
    sys.exit(main())
