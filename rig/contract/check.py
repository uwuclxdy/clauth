#!/usr/bin/env python3
"""Checks the contract against itself. Needs jsonschema.

  python3 check.py [DIR]            everything, over the JSON parts in DIR (default: api/v1 of this repository)
  python3 check.py [DIR] --control  the same over planted faults: every one has to be found
"""
import copy, json, re, sys
from datetime import date
from pathlib import Path

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry, Resource

HERE = Path(__file__).resolve().parent
CONTRACT = HERE.parent.parent / "api" / "v1"
ROOT = Path(next((a for a in sys.argv[1:] if not a.startswith("-")), CONTRACT))
KIND = {"host": "Host", "session": "Session", "item": "Item", "question": "Question", "message": "Message",
        "command": "Command", "terminal": "Terminal", "project": "Project", "profile": "Profile", "slot": "Slot",
        "chain": "Chain", "preset": "Preset", "rule": "Rule", "run": "Run", "view": "View", "service": "Service", "device": "Device",
        "setting": "Setting", "notification": "Notification", "speed": "Speed", "action": "Action",
        "job": "Job", "job_kind": "JobKind", "claim": "Claim", "capacity": "Capacity", "away": "Away"}
# Settings of the examples that settings.yaml does not declare: they show the types `time` and `days`.
SHOWN_ONLY = {"notification.quiet_from", "rule.work_days"}
# What starts or writes to a session: a rule that does it needs `limits.spend`.
NEEDS_CAP = {"session.start", "session.send", "session.slash_command", "session.resume", "session.fork", "session.delegate", "job.start"}
WANTS = {"permission": "WantsPermission", "choice": "WantsChoice", "plan": "WantsPlan", "form": "WantsForm",
         "sign_in": "WantsSignIn", "keep_mode": "WantsKeepMode", "confirm": "WantsConfirm"}
# Kinds with one object: an action on `-` that acts on one goes by its `can`, every other one by the host's.
SINGLE = {"capacity", "away"}
# How `at` of a history row is written, by the page's `by`.
ROW_AT = {"hour": r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z", "day": r"\d{4}-\d\d-\d\d", "week": r"\d{4}-\d\d-\d\d", "month": r"\d{4}-\d\d"}
ITEMS = {"message": "ItemMessage", "answer": "ItemAnswer", "step": "ItemStep", "change": "ItemChange",
         "question": "ItemQuestion", "turn_end": "ItemTurnEnd", "mark": "ItemMark", "note": "ItemNote"}

# jsonschema reads `format` as a remark unless it is handed a checker.
FORMATS = FormatChecker(formats=())


@FORMATS.checks("date-time")
def is_time(value):
    return not isinstance(value, str) or re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z", value) is not None


@FORMATS.checks("date")
def is_date(value):
    return not isinstance(value, str) or re.fullmatch(r"\d{4}-\d\d-\d\d", value) is not None


def validator(schema, registry):
    return Draft202012Validator(schema, registry=registry, format_checker=FORMATS)


class Contract:
    def __init__(self, objects):
        self.objects = objects
        self.defs = objects["$defs"]
        self.registry = Registry().with_resource("urn:o", Resource.from_contents(objects | {"$id": "urn:o"}))

    def schema(self, name):
        return {"$ref": f"urn:o#/$defs/{name}"}

    def errors(self, name, value):
        checker = validator(self.schema(name), self.registry)
        return [f"{'/'.join(map(str, e.absolute_path))}: {e.message[:160]}" for e in checker.iter_errors(value)]

    def unknown_fields(self, name, value, at=""):
        """Fields an example has and the schema lacks: allowed on the wire, a slip in an example."""
        out, node = [], self.defs[name]
        out += self._unknown(node, value, at)
        return out

    def _props(self, node):
        props, open_ = {}, False
        if "$ref" in node:
            p, o = self._props(self.defs[node["$ref"].split("/")[-1]])
            props |= p; open_ |= o
        for part in node.get("allOf", []):
            p, o = self._props(part)
            props |= p; open_ |= o
        props |= node.get("properties", {})
        return props, open_ or "additionalProperties" in node or ("type" in node and "properties" not in node and not props)

    def _pick(self, node, value):
        while True:
            if "$ref" in node and len(node) <= 2:
                node = self.defs[node["$ref"].split("/")[-1]]
                continue
            if "oneOf" in node and "properties" not in node:
                for option in node["oneOf"]:
                    check = validator(json.loads(json.dumps(option).replace('"#/$defs/', '"urn:o#/$defs/')), self.registry)
                    if check.is_valid(value):
                        node = option
                        break
                else:
                    return {}
                continue
            return node

    def _unknown(self, node, value, at):
        node = self._pick(node, value)
        out = []
        if not {k for k in node if k != "description"}:
            return out
        if isinstance(value, dict):
            props, open_ = self._props(node)
            for key, sub in value.items():
                if key in props:
                    out += self._unknown(props[key], sub, f"{at}/{key}")
                elif not open_:
                    out.append(f"{at}/{key}: not in the schema")
        elif isinstance(value, list) and isinstance(node.get("items"), dict):
            for i, sub in enumerate(value):
                out += self._unknown(node["items"], sub, f"{at}/{i}")
        return out


def load(root=ROOT):
    """The contract from the generated JSON parts: <part>.json holds $defs and the rows by part."""
    def refs(node, prefix):
        if isinstance(node, dict):
            out = {}
            for key, value in node.items():
                if key == "$ref" and isinstance(value, str):
                    name = value.split("/")[-1]
                    out[key] = f"{prefix}{name}"
                else:
                    out[key] = refs(value, prefix)
            return out
        return [refs(x, prefix) for x in node] if isinstance(node, list) else node

    objects = {"$schema": None, "$defs": {}}
    data = {"objects": objects, "actions": {}, "routes": {}, "events": {}, "settings": {}}
    files = sorted(root.glob("*.json"))
    if not files:
        raise FileNotFoundError(f"no contract JSON in {root}")
    keys = {"actions": "action", "routes": "route", "events": "event", "settings": "key"}
    for path in files:
        part = json.loads(path.read_text())
        objects["$schema"] = objects["$schema"] or part.get("$schema")
        for name, shape in (part.get("$defs") or {}).items():
            if name in objects["$defs"]:
                raise ValueError(f"{path.name}: shape {name} is defined twice")
            objects["$defs"][name] = refs(shape, "#/$defs/")
        for column, key in keys.items():
            for row in part.get(column) or []:
                row = dict(row)
                name = row.pop(key)
                data[column][name] = refs(row, "")
    return data


def check(data, examples):
    bad = []
    c = Contract(data["objects"])
    Draft202012Validator.check_schema(data["objects"])
    text = json.dumps(data["objects"])
    for ref in set(re.findall(r'"#/\$defs/(\w+)"', text)):
        if ref not in c.defs:
            bad.append(f"objects.yaml: $ref to {ref}, which does not exist")
    # ItemBase is reached only through allOf in the YAML; the JSON parts flatten the item variants and keep it for reads!'s `also`.
    used = {'Push', 'Subscription', 'ClientFrame', 'ItemBase'} | set(re.findall(r'"#/\$defs/(\w+)"', text)) | set(KIND.values()) | set(WANTS.values())
    routes_text = json.dumps(data["routes"])
    used |= {n for n in c.defs if re.search(rf"\b{n}\b", routes_text)}
    used |= {n for n in c.defs if f'"{n}"' in json.dumps(data["actions"])}
    for name in c.defs:
        if name not in used:
            bad.append(f"objects.yaml: {name} is used by nothing")
    bad += [f"{file}.yaml: {at}: null fits it twice" for file, held in (("objects", c.defs), ("actions", data["actions"])) for at in null_twice(c, held)]
    kinds = set(c.defs["Kind"]["enum"])
    if kinds != set(KIND):
        bad.append(f"kinds: {sorted(kinds ^ set(KIND))}")
    rights = set(c.defs["Right"]["enum"])
    for name, action in data["actions"].items():
        if action["on"] != "-" and action["on"] not in kinds:
            bad.append(f"actions.yaml: {name}: no kind {action['on']}")
        if action["right"] not in rights:
            bad.append(f"actions.yaml: {name}: no right {action['right']}")
        for need in action.get("needs", []):
            if need not in action.get("with", {}):
                bad.append(f"actions.yaml: {name}: needs {need}, which `with` lacks")
        for ref in re.findall(r'"\$ref": "(\w+)"', json.dumps(action)):
            if ref not in c.defs:
                bad.append(f"actions.yaml: {name}: no shape {ref}")
        for kind in re.findall(r'"kind": "(\w+)"', json.dumps(action.get("gives", {}))):
            if kind not in kinds:
                bad.append(f"actions.yaml: {name}: gives an id of no kind {kind}")
        shown = action["on"] if action["on"] != "-" else name.split(".")[0]
        for path in action.get("expect", []):
            if not reaches(c, {"$ref": KIND[shown]}, path, action.get("with", {})):
                bad.append(f"actions.yaml: {name}: expect: {KIND[shown]} has no {path}")
    for name, route in data["routes"].items():
        gives = route.get("gives")
        if isinstance(gives, str) and re.fullmatch(r"[A-Z]\w+", gives) and gives not in c.defs:
            bad.append(f"routes.yaml: {name}: no shape {gives}")
    for name, event in data["events"].items():
        for kind in {event["about"], *event["fields"].values()} - {"-", "text", "number", "money", "time", "switch"}:
            if kind not in kinds:
                bad.append(f"events.yaml: {name}: no kind {kind}")
    offers = [offer for _, name, page in examples if name == "OfferPage" for offer in page["offers"]]
    aliases = {alias for offer in offers for alias in offer.get("aliases", [])} - {offer["model_id"] for offer in offers}
    for where, name, value in examples:
        if name == "NewAction" and value.get("action") == "session.set_model" and value["with"].get("model") in aliases:
            bad.append(f"{where}: session.set_model takes a model_id, {value['with']['model']} is an alias")
        rule = value.get("is") if name == "Frame" and value.get("kind") == "rule" else value if name == "Rule" else None
        if rule and rule.get("when", {}).get("is") == "event" and rule["when"]["event"] not in data["events"]:
            bad.append(f"{where}: no event {rule['when']['event']}")
        if name == "Frame" and value.get("op") == "put":
            kind = value.get("kind")
            bad += one(c, where, KIND.get(kind, "?"), value.get("is"))
            if value.get("is", {}).get("id") not in (None, value.get("id")):
                bad.append(f"{where}: the frame's id is not the object's")
        bad += one(c, where, name, value)
        bad += named(data, c, where, name, value)
    return bad


def takes_null(c, node):
    if "$ref" in node:
        return takes_null(c, c.defs[node["$ref"].split("/")[-1]])
    if "oneOf" in node:
        return any(takes_null(c, option) for option in node["oneOf"])
    return node.get("type") == "null" or isinstance(node.get("type"), list) and "null" in node["type"]


def null_twice(c, node, at=""):
    """Every `oneOf` of which null fits more than one: a null there never validates."""
    if isinstance(node, list):
        return [x for i, sub in enumerate(node) for x in null_twice(c, sub, f"{at}/{i}")]
    if not isinstance(node, dict):
        return []
    options = node.get("oneOf")
    mine = [at] if isinstance(options, list) and sum(takes_null(c, option) for option in options) > 1 else []
    return mine + [x for key, sub in node.items() for x in null_twice(c, sub, f"{at}/{key}" if at else key)]


def reaches(c, node, path, takes):
    """Whether a path of `expect` leads to a field of that shape."""
    if "$ref" in node:
        return reaches(c, c.defs[node["$ref"].split("/")[-1]], path, takes)
    if "oneOf" in node and "properties" not in node:
        return any(reaches(c, option, path, takes) for option in node["oneOf"])
    if not path:
        return True
    step, _, rest = path.partition(".")
    field, bracket, key = step.partition("[")
    inner = node.get("properties", {}).get(field)
    if inner is None:
        return False
    if bracket:
        inner = inner.get("items")
        if inner is None or not key.endswith("]") or (key.startswith("$") and key[1:-1] not in takes):
            return False
    return reaches(c, inner, rest, takes)


def result(data, c, where, done):
    """What a finished action gave, against `gives` of its row."""
    gives = data["actions"][done["action"]].get("gives", {})
    held = done.get("result") or {}
    out = [f"{where}: {done['action']} gives no {key}" for key in held if key not in gives]
    if done["outcome"] == "done":
        out += [f"{where}: {done['action']} is done and lacks {key}" for key in gives if key not in held]
    for key in set(held) & set(gives):
        schema = json.loads(re.sub(r'"\$ref": "(\w+)"', r'"$ref": "urn:o#/$defs/\1"', json.dumps(gives[key])))
        checker = validator(schema, c.registry)
        out += [f"{where}: {done['action']} gives {key}: {e.message[:160]}" for e in checker.iter_errors(held[key])]
    return out


def named(data, c, where, name, value):
    """Every action, event and setting an example names has to exist, and its input has to fit."""
    if name == "Frame":
        if value.get("op") == "actions":
            return named(data, c, where, "ActionAnswers", value)
        if value.get("op") != "put" or value.get("kind") not in KIND:
            return []
        name, value = KIND[value["kind"]], value["is"]
    out = [f"{where}: can names {key}, which is no action" for key in opened(value) if key not in data["actions"]]
    out += [f"{where}: {name} has {key} in `can`, which goes by {home(data, key)}" for key in value.get("can") or {}
            if key in data["actions"] and home(data, key) != name]
    asked = {"NewAction": [value], "ClientFrame": value.get("actions", []), "Rule": value.get("do", [])}.get(name, [])
    for call in asked + pressed(value):
        out += fits(data, c, where, call)
    for done in [value] if name == "Action" else value.get("actions", []) if name == "ActionAnswers" else []:
        if done["action"] not in data["actions"]:
            out.append(f"{where}: no action {done['action']}")
        else:
            out += result(data, c, where, done)
    if name == "Rule" and value.get("when", {}).get("is") == "event":
        event = data["events"].get(value["when"]["event"], {"fields": {}})
        for key in set(value["when"].get("filter") or {}) - set(event["fields"]):
            out.append(f"{where}: {value['when']['event']} has no field {key}")
    if name == "Rule" and NEEDS_CAP & {call.get("action") for call in value.get("do", [])} and not (value.get("limits") or {}).get("spend"):
        out.append(f"{where}: starts or writes to a session without limits.spend")
    if name == "Session" and (value.get("goal") or {}).get("state") == "on" and not value["goal"].get("rule"):
        out.append(f"{where}: a goal that is on names no rule")
    if name == "Setting" and data["settings"] and value.get("key") not in SHOWN_ONLY:
        told = data["settings"].get(value.get("key"))
        if told is None:
            out.append(f"{where}: no setting {value.get('key')}")
        else:
            out += [f"{where}: {value['key']}: {field} differs from settings.yaml" for field, want in told.items()
                    if field not in ("of", "was") and value.get(field) != want]
            if value["of"]["kind"] != told["of"]:
                out.append(f"{where}: {value['key']} is of {told['of']}")
    if name == "SchemaPage":
        for listed, key, held in (("routes", "route", "routes"), ("actions", "action", "actions"), ("events", "event", "events"), ("settings", "key", "settings")):
            out += [f"{where}: no {key} {row[key]}" for row in value.get(listed, []) if row[key] not in (data[held] or {})]
    return out


def fits(data, c, where, call):
    """One call of an action against its row in actions.yaml."""
    action = data["actions"].get(call.get("action"))
    if action is None:
        return [f"{where}: no action {call.get('action')}"]
    takes, given = action.get("with", {}), call.get("with") or {}
    out = [f"{where}: {call['action']} takes no {key}" for key in given if key not in takes]
    out += [f"{where}: {call['action']} needs {key}" for key in action.get("needs", []) if key not in given]
    shown = action["on"] if action["on"] != "-" else call["action"].split(".")[0]
    out += [f"{where}: {call['action']}: expect: {KIND[shown]} has no {path}" for path in call.get("expect") or {}
            if not reaches(c, {"$ref": KIND[shown]}, path, takes)]
    if action["on"] != "-" and not call.get("on"):
        out.append(f"{where}: {call['action']} has no `on`")
    if action.get("now") and "id" in call and not call.get("until") and not given.get("turn"):
        out.append(f"{where}: {call['action']} means now and carries neither `until` nor a turn")
    for key in set(given) & set(takes):
        schema = json.loads(re.sub(r'"\$ref": "(\w+)"', r'"$ref": "urn:o#/$defs/\1"', json.dumps(takes[key])))
        checker = validator(schema, c.registry)
        out += [f"{where}: {call['action']}: {key}: {e.message[:160]}" for e in checker.iter_errors(given[key])]
    return out


def home(data, action):
    """The shape whose `can` an action goes by."""
    on, group = data["actions"][action]["on"], action.split(".")[0]
    return KIND.get(on if on != "-" else group if group in SINGLE else "host")


def opened(value):
    """The action ids that stand as keys of any `can` in it."""
    if isinstance(value, list):
        return [key for x in value for key in opened(x)]
    if not isinstance(value, dict):
        return []
    return list(value.get("can") or {}) + [key for k, x in value.items() if k != "can" for key in opened(x)]


def pressed(value):
    """Every `Press` in it: a label with an action."""
    if isinstance(value, list):
        return [call for x in value for call in pressed(x)]
    if not isinstance(value, dict):
        return []
    mine = [value["action"]] if "label" in value and isinstance(value.get("action"), dict) else []
    return mine + [call for x in value.values() for call in pressed(x)]


def one(c, where, name, value):
    if name not in c.defs:
        return [f"{where}: no shape {name}"]
    if name == "Item":
        name = ITEMS.get(value.get("type"), "ItemNote")
    out = [f"{where}: {e}" for e in c.errors(name, value)]
    if not out:
        out = [f"{where}: {e}" for e in c.unknown_fields(name, value)]
    if name == "Question" and value.get("wants"):
        out += [f"{where}: wants: {e}" for e in c.errors(WANTS[value["type"]], value["wants"])]
    if name == "HistoryPage" and not out:
        out = [f"{where}: rows/{i}/at: {row['at']} is no {value['by']}" for i, row in enumerate(value["rows"]) if not row_at(value["by"], row["at"])]
    return out


def row_at(by, at):
    if not re.fullmatch(ROW_AT[by], at):
        return False
    try:
        day = date.fromisoformat((at + "-01")[:10])
    except ValueError:
        return False
    return by != "week" or day.weekday() == 0


def examples(root=ROOT):
    """examples/<Shape>.<what>.json holds one value; examples/world/<topic>.json a list of frames.
    examples/unknown/ holds the round-trip cases that break the schema on purpose (a newer field,
    kind or frame); the contract's own examples are the two above."""
    paths = list((root / "examples").glob("*.json")) + list((root / "examples" / "world").glob("*.json"))
    for path in sorted(paths):
        value, where = json.loads(path.read_text()), str(path.relative_to(root))
        if path.parent.name == "world" or path.name.startswith("frames"):
            for i, frame in enumerate(value):
                yield f"{where}[{i}]", "Frame", frame
        else:
            yield where, path.name.split(".")[0], value


def world_refs(all_examples):
    """Inside the made-up computer every id somebody points at has to exist."""
    held, bad = {}, []
    rows = [(w, v) for w, n, v in all_examples if n == "Frame" and "/world/" in w and v.get("op") == "put"]
    for _, v in rows:
        held.setdefault(v["kind"], set()).add(v["id"])
    points = {"job": [("project", "project"), ("holder.session", "session"), ("state.question", "question"), ("sessions.*.session", "session"), ("sessions.*.profile", "profile")],
              "job_kind": [("picks.*.profile", "profile"), ("picks.*.chain", "chain"), ("now.profile", "profile")],
              "claim": [("project", "project"), ("by.id", "session"), ("waiting.*.id", "session")], "away": [("asked.*.session", "session"), ("digest.finished.*.id", "session")],
              "session": [("job", "job"), ("profile.id", "profile"), ("project", "project"), ("parent", "session"), ("state.questions.*", "question"), ("runs.*", "run")],
              "run": [("session", "session"), ("profile", "profile"), ("follows", "chain")],
              "question": [("session", "session"), ("action", "action")], "item": [("session", "session"), ("question", "question")],
              "slot": [("profiles.*", "profile"), ("resting.*", "profile"), ("chain", "chain"), ("next.profile", "profile")],
              "chain": [("members.*.id", "profile"), ("next.profile", "profile")],
              "profile": [("in_slots.*", "slot"), ("in_chains.*", "chain"), ("service", "service")],
              "project": [("parent", "project")], "message": [("to.*.session", "session")], "command": [("session", "session")],
              "view": [("of", "service")],
              "terminal": [("project", "project"), ("session", "session")],
              "notification": [("session", "session"), ("profile", "profile"), ("project", "project"), ("service", "service")]}
    for where, v in rows:
        for path, kind in points.get(v["kind"], []):
            for target in walk(v["is"], path.split(".")):
                if kind == "run" and "/chat" not in where:
                    continue
                if target is not None and target not in held.get(kind, set()):
                    bad.append(f"{where}: {v['kind']} {v['id']} {path} names {kind} {target}, which the world lacks")
        for gave in walk(v["is"], ["log", "*", "gave"]) if v["kind"] == "rule" else []:
            if isinstance(gave, dict) and gave.get("id") not in held.get(gave.get("kind"), set()):
                bad.append(f"{where}: rule {v['id']} gave {gave.get('kind')} {gave.get('id')}, which the world lacks")
    names = {field: [(v["id"], {x for path in paths for x in walk(v["is"], path.split("."))}) for _, v in rows if v["kind"] == kind]
             for field, kind, paths in (("in_slots", "slot", ("profiles.*", "resting.*")), ("in_chains", "chain", ("members.*.id",)))}
    for where, v in rows:
        for field, holders in names.items() if v["kind"] == "profile" else ():
            want = {holder for holder, members in holders if v["id"] in members}
            if set(v["is"].get(field) or []) != want:
                bad.append(f"{where}: profile {v['id']} {field} is not {sorted(want)}, which name it")
    return bad


def walk(value, path):
    if not path:
        return [value]
    if value is None:
        return []
    if path[0] == "*":
        return [x for item in value for x in walk(item, path[1:])]
    return walk(value.get(path[0]), path[1:]) if isinstance(value, dict) else []


def main():
    data, found = load(), list(examples())
    bad = check(data, found) + world_refs(found)
    if "--control" in sys.argv:
        return control(data, found)
    for line in bad[:80]:
        print(line)
    print(f"{len(data['objects']['$defs'])} shapes, {len(data['actions'])} actions, {len(data['routes'])} routes, "
          f"{len(data['events'])} events, {len(data['settings'] or [])} settings, {len(found)} examples: {len(bad)} finding(s)")
    return 1 if bad else 0


def control(data, found):
    def plant(what, change):
        d, f = copy.deepcopy(data), copy.deepcopy(found)
        change(d, f)
        hit = len(check(d, f) + world_refs(f)) > base
        print(("found  " if hit else "MISSED ") + what)
        return hit
    base = len(check(data, found) + world_refs(found))
    first = next(i for i, x in enumerate(found) if x[1] == "Frame" and x[2].get("op") == "put" and x[2]["kind"] == "session")
    def example(f, name):
        return next(x[2] for x in f if x[0] == f"examples/{name}.json")
    slot = next(i for i, x in enumerate(found) if x[1] == "Frame" and x[2].get("op") == "put" and x[2]["kind"] == "slot" and x[2]["is"]["profiles"])
    member = next(i for i, x in enumerate(found) if x[1] == "Frame" and x[2].get("op") == "put" and x[2]["kind"] == "profile" and x[2]["is"]["in_chains"])
    def logged(f):
        return next(row for x in f if x[1] == "Frame" and x[2].get("op") == "put" and x[2]["kind"] == "rule" for row in x[2]["is"]["log"] if row["gave"])
    ok = [plant("a required field gone from an example", lambda d, f: f[first][2]["is"].pop("title")),
          plant("a field the schema lacks", lambda d, f: f[first][2]["is"].update(tittle="x")),
          plant("a nested field the schema lacks", lambda d, f: f[first][2]["is"]["state"].update(sinc="x")),
          plant("a wrong enum value", lambda d, f: f[first][2]["is"]["state"].update({"is": "busy"})),
          plant("a time that is not UTC", lambda d, f: example(f, "Hello.hello").update(now="2026-12-28T10:00:00.000+01:00")),
          plant("a day that is none", lambda d, f: example(f, "Hello.hello").update(now="2026-12-28")),
          plant("a pointer to nothing in the world", lambda d, f: f[slot][2]["is"].update(profiles=["acc_nobody"])),
          plant("a broken $ref", lambda d, f: d["objects"]["$defs"]["Slot"]["properties"].update(x={"$ref": "#/$defs/Nope"})),
          plant("a field a rule lacks", lambda d, f: next(x for x in f if x[1] == "Frame" and x[2].get("kind") == "rule")[2]["is"].update(wen={})),
          plant("an event about a kind that is none", lambda d, f: d["events"]["slot.changed"].update(about="slots")),
          plant("an action on a kind that is none", lambda d, f: d["actions"]["session.send"].update(on="sessions")),
          plant("an action that needs what it does not take", lambda d, f: d["actions"]["session.send"].update(needs=["words"])),
          plant("a call without an input it needs", lambda d, f: example(f, "NewAction.job.add")["with"].pop("name")),
          plant("a call with an input the action lacks", lambda d, f: example(f, "NewAction.job.add")["with"].update(nam="x")),
          plant("a call with a wrong value", lambda d, f: example(f, "NewAction.session.delegate")["with"].update(wake="never")),
          plant("an expect path the object lacks", lambda d, f: d["actions"]["session.rename"].update(expect=["titel"])),
          plant("an expect path into a list that is none", lambda d, f: d["actions"]["session.rename"].update(expect=["title[].id"])),
          plant("an expect path with an input the action lacks", lambda d, f: d["actions"]["chain.edit_member"].update(expect=["members[$who].stop_here"])),
          plant("an id of no kind among what an action gives", lambda d, f: d["actions"]["session.send"]["gives"]["message"].update(kind="mail")),
          plant("a result the action does not give", lambda d, f: example(f, "Action.with_cause")["result"].update(session="s_1")),
          plant("a finished action without its result", lambda d, f: example(f, "Action.with_cause").update(result=None)),
          plant("a result of a wrong type", lambda d, f: example(f, "Action.with_cause")["result"].update(message=7)),
          plant("a call that expects what the object lacks", lambda d, f: example(f, "NewAction.session.set_model")["expect"].update({"model.life": "x"})),
          plant("a route that is none", lambda d, f: example(f, "SchemaPage.build")["routes"][0].update(route="GET /nothing")),
          plant("a call that means now and has no end", lambda d, f: example(f, "NewAction.with_until").update(until=None, **{"with": {}})),
          plant("a call of an action that is none", lambda d, f: example(f, "NewAction.job.add").update(action="work.add")),
          plant("a `can` that names no action", lambda d, f: f[first][2]["is"]["can"].update({"session.mark": True})),
          plant("a filter on a field the event lacks", lambda d, f: example(f, "Rule.claim.taken")["when"]["filter"].update(kind="deploy")),
          plant("a rule that writes to a session without a cap", lambda d, f: example(f, "Rule.job.waiting").update(limits=None)),
          plant("a setting that settings.yaml lacks", lambda d, f: d["settings"].pop("look.theme")),
          plant("a setting that differs from settings.yaml", lambda d, f: d["settings"]["agent.batch_wait"].update(default=60)),
          plant("a schema page that names no event", lambda d, f: example(f, "SchemaPage.build")["events"][0].update(event="figure.reset")),
          plant("a shape that takes null itself beside null", lambda d, f: d["objects"]["$defs"]["GoalLimit"].update(type=["object", "null"])),
          plant("an action of `away` in the host's `can`", lambda d, f: example(f, "Host.stopping")["can"].update({"away.start": True})),
          plant("a kind of work that picks nobody", lambda d, f: example(f, "NewAction.job_kind.save")["with"].update(picks=[])),
          plant("a rule's log that gave a bare id", lambda d, f: logged(f).update(gave=logged(f)["gave"]["id"])),
          plant("a rule's log that gave an id of no kind", lambda d, f: logged(f)["gave"].pop("kind")),
          plant("a rule's log that gave what the world lacks", lambda d, f: logged(f)["gave"].update(id="s_nobody")),
          plant("a history page without its zone", lambda d, f: example(f, "HistoryPage.week").pop("zone")),
          plant("a day of the history written as a moment", lambda d, f: example(f, "HistoryPage.week")["rows"][0].update(at="2026-12-21T00:00:00.000Z")),
          plant("a week of the history that begins on a Tuesday", lambda d, f: example(f, "HistoryPage.week").update(by="week")),
          plant("a member that does not list its chain", lambda d, f: f[member][2]["is"].update(in_chains=[])),
          plant("a profile that lists a slot which does not name it", lambda d, f: f[member][2]["is"]["in_slots"].append("home:codex")),
          plant("an alias as the model of session.set_model", lambda d, f: example(f, "NewAction.session.set_model")["with"].update(model="haiku")),
          plant("a goal that is on without its rule", lambda d, f: example(f, "Session.working.goal")["goal"].update(rule=None))]
    return 0 if all(ok) else 1


if __name__ == "__main__":
    sys.exit(main())
