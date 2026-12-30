#!/usr/bin/env python3
"""Builds api/v1/examples/world/, api/v1/examples/frames.*.json and
api/v1/examples/<Shape>.<state>.json of this repository, from wherever it runs.

One fixed now, 2026-12-27T18:30:00.000Z. Ids and numbers are derived from the
same tables so that the whole computer adds up. Run: python3 rig/contract/make_world.py
"""
import json
from datetime import datetime, timedelta, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
CONTRACT = HERE.parent.parent / "api" / "v1"
EXAMPLES = CONTRACT / "examples"
WORLD = EXAMPLES / "world"
WORLD.mkdir(parents=True, exist_ok=True)

UTC = timezone.utc
NOW = datetime(2026, 12, 27, 18, 30, 0, tzinfo=UTC)
NOW_ISO = "2026-12-27T18:30:00.000Z"


def iso(dt):
    return dt.astimezone(UTC).strftime("%Y-%m-%dT%H:%M:%S.") + "%03dZ" % (dt.microsecond // 1000)


def at_dt(y, mo, d, h, mi, s=0):
    return iso(datetime(y, mo, d, h, mi, s, tzinfo=UTC))


def at(minutes=0, hours=0, days=0, seconds=0):
    return iso(NOW + timedelta(minutes=minutes, hours=hours, days=days, seconds=seconds))


def ago(minutes=0, hours=0, days=0, seconds=0):
    return at(minutes=-minutes, hours=-hours, days=-days, seconds=-seconds)


T = at_dt


# ---------------------------------------------------------------- ids
HOST_ID = "host_desktop"
SLOT_CLAUDE = "home:claude"
SLOT_CODEX = "home:codex"
SLOT_AGY = "home:agy"
POOL_ANTH = "pool:shunt:anthropic"
POOL_OPENAI = "pool:shunt:openai"
POOL_ZCODE = "pool:zcode"

ACC = {
    "work": "prof_work", "work_2": "prof_work_2",
    "team": "prof_team", "ultra": "prof_ultra", "lab": "prof_lab",
    "deepseek": "prof_deepseek", "router": "prof_router",
    "codex_main": "prof_codex_main", "codex_spare": "prof_codex_spare",
    "gemini_lab": "prof_gemini_lab",
    "pool_ada": "prof_pool_ada", "pool_ben": "prof_pool_ben", "pool_cleo": "prof_pool_cleo",
    "pool_dan": "prof_pool_dan", "gpt_one": "prof_gpt_one", "gpt_two": "prof_gpt_two",
    "gpt_three": "prof_gpt_three", "glm_promo": "prof_glm_promo",
}
CHN_CLAUDE = "chn_claude"
CHN_CODEX = "chn_codex"
PRE_ANTHROPIC = "pre_anthropic"
PRE_OPENROUTER = "pre_openrouter"
SVC_CLAUTH = "svc_clauth"
SVC_SHUNT = "svc_shunt"
SVC_ZCODE = "svc_zcode"
SVC_OPENROUTER = "svc_openrouter"
SVC_HERDR = "svc_herdr"
SVC_REMOTE = "svc_remote_docs"
SVC_REMOTES = "svc_remote_control"
SVC_ACP = "svc_acp_helper"
DEV_S23 = "dev_s23"
DEV_TABLET = "dev_tablet"
DEV_LAPTOP = "dev_laptop"
SP_WEB_SHOP = "prj_web_shop"
SP_IMAGE_BUCKET = "prj_image_bucket"
SP_PRICE_LOG = "prj_price_log"
SP_NOTES_APP = "prj_notes_app"
SP_HOME_SERVER = "prj_home_server"
SP_DOCS_SITE = "prj_docs_site"
SP_DOWNLOADS = "prj_downloads"

S_LOGIN = "s_login_loop"
S_DOCS = "s_new_docs"
S_PLAN = "s_price_plan"
S_BUCKET = "s_bucket_move"
S_PTESTS = "s_price_tests"
S_PHOTO = "s_photo_backup"
S_FLUTTER = "s_flutter_upgrade"
S_SETTINGS = "s_settings_page"
S_BACKUP = "s_backup_slow"
S_SUMMER = "s_summer_release"
S_FEED = "s_price_feed"
S_OVER = "s_over_logs"
S_MERGE = "s_merge_docs"
S_H_COOKIE = "s_helper_cookie"
S_H_CHECK = "s_helper_check"
S_H_CHECKSUM = "s_helper_checksum"
S_H_SLOW = "s_helper_slowtests"
S_H_LINKS = "s_helper_links"

RUN_LOGIN = "run_login_1"
RUN_DOCS = "run_docs_1"
RUN_PLAN = "run_plan_1"
RUN_BUCKET = "run_bucket_1"
RUN_PTESTS = "run_ptests_1"
RUN_PHOTO = "run_photo_1"
RUN_FLUTTER = "run_flutter_1"
RUN_SETTINGS = "run_settings_1"
RUN_BACKUP = "run_backup_1"
RUN_FEED = "run_feed_1"
RUN_H_SLOW = "run_h_slow_1"
RUN_H_LINKS = "run_h_links_1"

QUESTION_LOGIN = "qst_login_cookie"
QUESTION_DOCS = "qst_docs_rsync"
QUESTION_PLAN = "qst_price_plan"
QUESTION_BUDGET = "qst_spend_budget"
MSG_FOLLOWUP = "msg_login_followup"
NT_LOGIN = "nt_login_question"
NT_DOCS = "nt_docs_question"
NT_PLAN = "nt_plan_question"
NT_FLUTTER = "nt_flutter_limit"
NT_SETTINGS = "nt_settings_done"
NT_BACKUP = "nt_backup_done"
NT_ZCODE = "nt_zcode_update"
NT_OPENROUTER = "nt_openrouter_down"
RUL_GO_ON = "rul_go_on_upgrade"
RUL_LOGS = "rul_overnight_logs"
RUL_MERGE = "rul_merge_docs"
RUL_AWAKE = "rul_awake"
TRM_LOGIN = "trm_shop_login"
TRM_BUCKET = "trm_shop_bucket"
TRM_PRICE = "trm_price_log"
TRM_HOME = "trm_home_backup"
JOB_BUCKET = "job_image_bucket"
JOB_DOCS = "job_docs_search"
KIND_REVIEW = "kind_review"
CLM_BUCKET = "clm_image_bucket"
CLM_DEPLOY = "clm_docs_deploy"

# Programs is given only at the computer: no device lists it.
DEVICE_RIGHTS = ["read", "control", "sessions", "files", "git", "terminal",
                 "profiles", "settings", "services", "devices"]

FOLDER_WEB_SHOP = "/home/dev/code/web-shop"
FOLDER_IMAGE_BUCKET = "/home/dev/code/web-shop/.worktrees/image-bucket"
FOLDER_PRICE_LOG = "/home/dev/code/price-log"
FOLDER_NOTES_APP = "/home/dev/code/notes-app"
FOLDER_HOME_SERVER = "/home/dev/infra/home-server"
FOLDER_DOCS_SITE = "/home/dev/code/docs-site"
FOLDER_DOWNLOADS = "/home/dev/Downloads"

PROV = {
    "anthropic": {"id": "prov_anthropic", "name": "Anthropic"},
    "openai": {"id": "prov_openai", "name": "OpenAI"},
    "deepseek": {"id": "prov_deepseek", "name": "DeepSeek"},
    "openrouter": {"id": "prov_openrouter", "name": "OpenRouter"},
    "google": {"id": "prov_google", "name": "Google"},
    "zai": {"id": "prov_zai", "name": "Z.ai"},
}


def snd(type_, id_=None, name=None, this=False):
    return {"type": type_, "id": id_, "name": name, "this": this}


S_DEVICE = snd("device", DEV_S23, "S23+", True)
S_DEVICE_OTHER = snd("device", DEV_TABLET, "tablet", False)
S_DESK = snd("desk", None, None, False)


def pick(live, name, picked=None, picked_name=None, by=None, from_=None):
    return {"live": live, "live_name": name, "picked": picked, "picked_name": picked_name,
            "by": by, "from": from_}


def money(amount, currency="USD", estimate=True):
    return {"amount": amount, "currency": currency, "estimate": estimate}


def ref(ref_id, nbytes, media=None, preview=None):
    return {"ref": ref_id, "bytes": nbytes, "media": media, "preview": preview}


MODELS = {
    "opus-5.6": "Opus 5.6",
    "sonnet-5": "Sonnet 5",
    "fable-5": "Fable 5",
    "deepseek-v4-pro": "DeepSeek V4 Pro",
    "gpt-6.3": "GPT-6.3",
    "gemini-4-pro": "Gemini 4 Pro",
    "haiku-5": "Haiku 5",
    "qwen-4-coder": "Qwen 4 Coder",
}
EFFORTS = {"low": "Low", "medium": "Medium", "high": "High", "max": "Max"}
MODES = [
    {"id": "ask", "name": "Ask before edits",
     "says": "Claude asks before it changes files or runs commands.",
     "looser_than": [], "needs_yes": False},
    {"id": "accept_edits", "name": "Accept edits",
     "says": "Edits to files run without asking; commands still ask.",
     "looser_than": ["ask"], "needs_yes": False},
    {"id": "plan", "name": "Plan",
     "says": "Claude reads and plans, and changes nothing until you approve the plan.",
     "looser_than": ["ask"], "needs_yes": False},
    {"id": "bypass", "name": "Bypass permissions",
     "says": "Every edit and command runs without asking.",
     "looser_than": ["accept_edits", "plan", "ask"], "needs_yes": True},
]
MODE_NAMES = {m["id"]: m["name"] for m in MODES}

FRAME_OPEN = {"op": "open", "stream": "str_7f3a9c1e", "epoch": "e7", "now": NOW_ISO}


def put(topic, n, kind, obj):
    return {"op": "put", "topic": topic, "n": n, "kind": kind, "id": obj["id"],
            "rev": obj["rev"], "is": obj}


def topic_frames(topic, items):
    frames = [{"op": "reset", "topic": topic}]
    for i, (kind, obj) in enumerate(items, start=1):
        frames.append(put(topic, i, kind, obj))
    frames.append({"op": "ready", "topic": topic, "n": len(items)})
    return frames


def patch(topic, n, kind, id_, base, rev, set_=None, upsert=None, remove=None,
          order=None):
    f = {"op": "patch", "topic": topic, "n": n, "kind": kind, "id": id_,
         "base": base, "rev": rev}
    if set_ is not None:
        f["set"] = set_
    if upsert is not None:
        f["upsert"] = upsert
    if remove is not None:
        f["remove"] = remove
    if order is not None:
        f["order"] = order
    return f


def drop(topic, n, kind, id_):
    return {"op": "drop", "topic": topic, "n": n, "kind": kind, "id": id_}


# ---------------------------------------------------------------- host

HOST_ACTIONS = ["session.start", "terminal.open", "rule.save", "project.add", "chain.save",
                 "profile.add", "profile.refresh_all_usage", "preset.save", "view.save",
                 "service.rescan", "device.invite", "host.rename",
                 "host.keep_awake", "host.restart", "host.update",
                 "host.check_update", "session.try", "question.snooze", "profile.login_all",
                 "job.import", "job.add", "job_kind.save"]


def host_can(update_ready=False):
    c = {action: True for action in HOST_ACTIONS}
    if not update_ready:
        c["host.update"] = {"why": "not_yet", "fix": None}
    return c


HOST = {
    "id": HOST_ID, "rev": 4, "name": "desktop", "version": "1.0.0", "state": "running",
    "update": None,
    "awake": {"kept": True, "why": "working", "until": None, "rule": RUL_AWAKE},
    "can": host_can(),
    "counts": {"working": 6, "waiting": 3, "stopped": 2, "unread": 1},
    "up_since": at(days=-6),
}

# ---------------------------------------------------------------- projects

PROJECTS = {}

PROJECT_CAN = {
    "project.edit": True, "project.remove": True, "project.open": True,
    "project.add_worktree": True, "project.remove_worktree": True,
    "project.refresh": True,
    "git.stage": True, "git.discard": True, "git.commit": True, "git.push": True,
    "git.pull": True, "git.switch_branch": True, "git.create_pull_request": True,
    "git.merge_pull_request": True,
}


def project(id_, rev, name, folder, type_, parent=None, pinned=False, from_=None,
            git=None, pr=None, counts=None, defaults=None, last_active=None, can=None):
    return {
        "id": id_, "rev": rev, "name": name, "folder": folder, "type": type_,
        "parent": parent, "pinned": pinned, "from": from_ or ["sessions"],
        "git": git, "pull_request": pr,
        "counts": counts or {"working": 0, "waiting": 0, "stopped": 0, "idle": 0, "terminals": 0},
        "defaults": defaults, "last_active": last_active,
        "can": can or dict(PROJECT_CAN),
        "unknown": [],
    }


PROJECTS[SP_WEB_SHOP] = project(
    SP_WEB_SHOP, 5, "web-shop", FOLDER_WEB_SHOP, "repo", pinned=True,
    from_=["sessions", "herdr", "pinned"],
    git={"branch": "fix/login-cookies", "head": "9c4a1f2",
         "upstream": "origin/fix/login-cookies", "ahead": 2, "behind": 0,
         "files": 7, "added": 148, "removed": 52, "doing": None,
         "read_at": ago(minutes=3)},
    pr={"number": 214, "title": "Keep one session cookie", "state": "open",
        "url": "https://git.example.net/dev/web-shop/pull/214",
        "branch": "fix/login-cookies", "into": "main", "review": "needed",
        "mergeable": True,
        "checks": {"passed": 11, "failed": 0, "running": 1, "rows": [
            {"name": "test", "is": "passed", "url": "https://git.example.net/dev/web-shop/pull/214/checks/1"},
            {"name": "lint", "is": "passed", "url": None},
            {"name": "typecheck", "is": "passed", "url": None},
            {"name": "build", "is": "running", "url": "https://git.example.net/dev/web-shop/pull/214/checks/4"},
            {"name": "coverage", "is": "passed", "url": None},
            {"name": "e2e", "is": "passed", "url": None},
            {"name": "security", "is": "passed", "url": None},
            {"name": "format", "is": "passed", "url": None},
            {"name": "docs", "is": "passed", "url": None},
            {"name": "changelog", "is": "passed", "url": None},
            {"name": "size", "is": "passed", "url": None},
            {"name": "preview", "is": "passed", "url": None}]},
        "read_at": ago(minutes=3)},
    counts={"working": 1, "waiting": 1, "stopped": 0, "idle": 0, "unread": 0, "terminals": 2},
    defaults={"harness": "claude", "profile": ACC["work"], "chain": CHN_CLAUDE,
              "model": "opus-5.6", "effort": "high", "mode": "ask"},
    last_active=ago(minutes=1),
)

PROJECTS[SP_IMAGE_BUCKET] = project(
    SP_IMAGE_BUCKET, 3, "image-bucket", FOLDER_IMAGE_BUCKET, "worktree",
    parent=SP_WEB_SHOP, pinned=False, from_=["sessions"],
    git={"branch": "feat/image-bucket", "head": "3b7e9c1", "upstream": None,
         "ahead": None, "behind": None, "files": 31, "added": None,
         "removed": None, "doing": None, "read_at": ago(minutes=12)},
    counts={"working": 3, "waiting": 0, "stopped": 0, "idle": 0, "unread": 0, "terminals": 0},
    defaults={"harness": "claude", "profile": None, "chain": None,
              "model": "deepseek-v4-pro", "effort": "high", "mode": "accept_edits"},
    last_active=ago(seconds=30),
)

PROJECTS[SP_PRICE_LOG] = project(
    SP_PRICE_LOG, 4, "price-log", FOLDER_PRICE_LOG, "repo", pinned=True,
    from_=["sessions", "pinned"],
    git={"branch": "main", "head": "a61c0d4", "upstream": "origin/main",
         "ahead": 0, "behind": 3, "files": 2, "added": 61, "removed": 4,
         "doing": None, "read_at": ago(minutes=3)},
    counts={"working": 1, "waiting": 1, "stopped": 1, "idle": 1, "unread": 0, "terminals": 1},
    defaults={"harness": "claude", "profile": ACC["ultra"], "chain": CHN_CLAUDE,
              "model": "fable-5", "effort": "high", "mode": "ask"},
    last_active=ago(minutes=6),
)

PROJECTS[SP_NOTES_APP] = project(
    SP_NOTES_APP, 4, "notes-app", FOLDER_NOTES_APP, "repo",
    git={"branch": "flutter-3.50", "head": "5e2d8aa", "upstream": "origin/flutter-3.50",
         "ahead": 0, "behind": 0, "files": 19, "added": 220, "removed": 190,
         "doing": None, "read_at": ago(minutes=4)},
    pr={"number": 31, "title": "Move to Flutter 3.50", "state": "open",
        "url": "https://git.example.net/dev/notes-app/pull/31",
        "branch": "flutter-3.50", "into": "main", "review": "needed",
        "mergeable": False,
        "checks": {"passed": 0, "failed": 2, "running": 0, "rows": [
            {"name": "test", "is": "failed", "url": "https://git.example.net/dev/notes-app/pull/31/checks/1"},
            {"name": "analyze", "is": "failed", "url": "https://git.example.net/dev/notes-app/pull/31/checks/2"}]},
        "read_at": ago(minutes=4)},
    counts={"working": 0, "waiting": 0, "stopped": 1, "idle": 1, "unread": 1, "terminals": 0},
    defaults={"harness": "claude", "profile": ACC["work"], "chain": CHN_CLAUDE,
              "model": "opus-5.6", "effort": "high", "mode": "ask"},
    last_active=ago(minutes=26),
)

PROJECTS[SP_HOME_SERVER] = project(
    SP_HOME_SERVER, 4, "home-server", FOLDER_HOME_SERVER, "repo",
    git={"branch": "main", "head": "c04f7b2", "upstream": "origin/main",
         "ahead": 0, "behind": 0, "files": 0, "added": 0, "removed": 0,
         "doing": None, "read_at": ago(minutes=10)},
    counts={"working": 1, "waiting": 0, "stopped": 0, "idle": 1, "unread": 0, "terminals": 1},
    defaults={"harness": "claude", "profile": ACC["deepseek"], "chain": None,
              "model": "deepseek-v4-pro", "effort": "high", "mode": "ask"},
    last_active=at_dt(2026, 12, 27, 8, 6, 0),
)

PROJECTS[SP_DOCS_SITE] = project(
    SP_DOCS_SITE, 3, "docs-site", FOLDER_DOCS_SITE, "repo",
    git={"branch": "main", "head": "77b1e50", "upstream": "origin/main",
         "ahead": 1, "behind": 0, "files": 1, "added": 3, "removed": 3,
         "doing": None, "read_at": ago(minutes=2)},
    counts={"working": 0, "waiting": 1, "stopped": 0, "idle": 1, "unread": 0, "terminals": 0},
    defaults={"harness": "claude", "profile": ACC["team"], "chain": CHN_CLAUDE,
              "model": "sonnet-5", "effort": "medium", "mode": "ask"},
    last_active=ago(minutes=2),
)

PROJECTS[SP_DOWNLOADS] = project(
    SP_DOWNLOADS, 2, "Downloads", FOLDER_DOWNLOADS, "folder",
    counts={"working": 0, "waiting": 0, "stopped": 0, "idle": 0, "terminals": 0},
    can={"project.edit": True, "project.remove": True},
    last_active=None,
)

# ---------------------------------------------------------------- plans and sessions

LOGIN_PLAN_ITEMS = [
    {"id": "pi_login_1", "text": "Reproduce the loop", "is": "done", "saying": None, "waits_for": []},
    {"id": "pi_login_2", "text": "Find where the cookie is set", "is": "done", "saying": None, "waits_for": []},
    {"id": "pi_login_3", "text": "Write a failing test", "is": "done", "saying": None, "waits_for": []},
    {"id": "pi_login_4", "text": "Remove the second cookie", "is": "done", "saying": None, "waits_for": []},
    {"id": "pi_login_5", "text": "Decide which cookie wins", "is": "doing",
     "saying": "Comparing the two cookie orders in the login test", "waits_for": []},
    {"id": "pi_login_6", "text": "Update the docs", "is": "open", "saying": None, "waits_for": []},
]

FLUTTER_PLAN_ITEMS = []
for _i, _row in enumerate([
    ("Bump the Flutter SDK constraint", "done"),
    ("Update pubspec.lock", "done"),
    ("Replace deprecated theme APIs", "done"),
    ("Update removed widgets", "done"),
    ("Fix analyzer warnings", "done"),
    ("Update the golden tests", "done"),
    ("Run the flutter test suite", "done"),
    ("Fix the two failing integration tests", "open"),
    ("Update the release notes", "open"),
], start=1):
    FLUTTER_PLAN_ITEMS.append({"id": "pi_flutter_%d" % _i, "text": _row[0],
                               "is": _row[1], "saying": None, "waits_for": []})

BUCKET_PLAN_ITEMS = []
for _i, _row in enumerate([
    ("Find the images to move", "done"),
    ("Make the new bucket", "done"),
    ("Copying the images to the new bucket", "doing"),
    ("Check the copied files", "open"),
    ("Remove the old images", "open"),
], start=1):
    BUCKET_PLAN_ITEMS.append({
        "id": "pi_bucket_%d" % _i, "text": _row[0], "is": _row[1],
        "saying": "Copying 1,204 of 3,310 files" if _row[1] == "doing" else None,
        "waits_for": []})

SESSION_ACTIONS = ["session.send", "session.slash_command", "session.interrupt",
                "session.set_model", "session.set_effort", "session.set_mode",
                "session.cancel_pick", "session.set_on_limit", "session.set_goal",
                "session.rename", "session.pin", "session.unpin", "session.archive",
                "session.unarchive", "session.mark_read", "session.fork",
                "session.rewind", "session.resume", "session.compact",
                "session.clear", "session.end", "session.delete", "session.delegate"]


def can_for(state, has_question=False):
    no_wrong = {"why": "wrong_state", "fix": None}
    c = {action: True for action in SESSION_ACTIONS}
    c["session.cancel_pick"] = no_wrong
    c["session.resume"] = no_wrong
    if state == "waiting":
        c["session.interrupt"] = no_wrong
        c["session.compact"] = no_wrong
    elif state == "idle":
        c["session.interrupt"] = no_wrong
    elif state == "stopped":
        c["session.send"] = {"why": "wrong_state", "fix": "session.resume"}
        c["session.slash_command"] = {"why": "wrong_state", "fix": "session.resume"}
        c["session.interrupt"] = no_wrong
        c["session.compact"] = no_wrong
        c["session.resume"] = True
        for key in ("session.set_model", "session.set_effort", "session.set_mode",
                    "session.rewind"):
            c[key] = no_wrong
    elif state == "ended":
        for key in ("session.send", "session.slash_command", "session.interrupt",
                    "session.set_model", "session.set_effort", "session.set_mode",
                    "session.set_on_limit", "session.set_goal", "session.rewind",
                    "session.compact", "session.clear", "session.end",
                    "session.delegate", "session.pin", "session.unpin",
                    "session.archive", "session.unarchive", "session.mark_read"):
            c[key] = {"why": "wrong_state", "fix": "session.resume"}
        c["session.resume"] = True
    elif state == "unknown":
        for key in ("session.send", "session.slash_command", "session.interrupt",
                    "session.set_model", "session.set_effort", "session.set_mode",
                    "session.set_on_limit", "session.set_goal", "session.rewind",
                    "session.compact", "session.clear", "session.end",
                    "session.delegate"):
            c[key] = no_wrong
        c["session.resume"] = {"why": "not_supported", "fix": None}
    return c


def prof_ref(key, why, chain=None, next_=None):
    return {"id": ACC[key], "name": key.replace("_", "-"), "why": why,
            "chain": chain, "next": next_}


def next_to(profile_id, why="order"):
    return {"profile": profile_id, "why": why}


def make_session(**kw):
    s = {
        "id": kw["id"], "rev": kw["rev"], "as_of": kw.get("as_of"),
        "harness": kw["harness"], "harness_id": kw.get("harness_id"),
        "role": kw.get("role", "main"), "parent": kw.get("parent"),
        "parent_call": kw.get("parent_call"),
        "went_on": kw.get("went_on"),
        "by": kw.get("by", S_DEVICE if kw.get("role", "main") == "main" else None),
        "cause": kw.get("cause"),
        "came_from": kw.get("came_from"),
        "attended": kw.get("attended", True), "title": kw["title"],
        "named_by": kw.get("named_by", "person"), "project": kw["project"],
        "folder": kw["folder"], "branch": kw.get("branch"),
        "profile": kw["profile"], "state": kw["state"], "now": kw.get("now"),
        "retry": kw.get("retry"), "stopped": kw.get("stopped"),
        "plan": kw.get("plan"), "context": kw.get("context"),
        "model": kw["model"], "effort": kw.get("effort"), "mode": kw.get("mode"),
        "usage": kw.get("usage"), "waiting_messages": kw.get("waiting_messages", 0),
        "helpers": kw.get("helpers", {"running": 0, "of": 0}),
        "commands": kw.get("commands", {"running": 0}),
        "changes": kw.get("changes"), "goal": kw.get("goal"), "last": kw.get("last"),
        "marks": {"pinned": kw.get("pinned", False), "archived": kw.get("archived", False)},
        "unread": kw.get("unread", {"replies": 0, "from": None}),
        "started": kw.get("started"), "ended": kw.get("ended"),
        "last_active": kw.get("last_active"), "runs": kw.get("runs", []),
        "reach": kw.get("reach", {"by": ["mod"], "terminal": None}),
        "readable": kw.get("readable", True),
        "can": can_for(kw["state"]["is"], bool(kw["state"].get("questions"))),
        "unknown": [],
    }
    for key in ("on_limit", "modes", "launch", "delegate", "agent_type", "job", "live_folder",
                "taken", "waits_for_capacity", "left", "rights"):
        if kw.get(key) is not None:
            s[key] = kw[key]
    return s


def card(s):
    c = json.loads(json.dumps(s))
    if isinstance(c.get("plan"), dict):
        c["plan"].pop("items", None)
    if isinstance(c.get("context"), dict):
        c["context"].pop("parts", None)
    c.pop("modes", None)
    c.pop("launch", None)
    return c


def st(is_, since, questions=None, only_desk=None):
    d = {"is": is_, "since": since}
    if questions is not None:
        d["questions"] = questions
    if only_desk is not None:
        d["only_desk"] = only_desk
    return d


def launch_obj(folder, project_, chain, model, effort, mode, where, title,
               harness="claude", worktree=None):
    return {"folder": folder, "project": project_, "worktree": worktree,
            "harness": harness, "profile": None, "chain": chain, "model": model,
            "effort": effort, "mode": mode, "args": [], "env": None,
            "isolated": False, "where": where, "title": title}


LAUNCH_LOGIN = launch_obj(FOLDER_WEB_SHOP, SP_WEB_SHOP, CHN_CLAUDE, "opus-5.6",
                          "high", "ask", "terminal", "Fix the login loop")
LAUNCH_PLAN = launch_obj(FOLDER_PRICE_LOG, SP_PRICE_LOG, CHN_CLAUDE, "fable-5",
                         "high", "plan", "background", "Plan the price history")
LAUNCH_FLUTTER = launch_obj(FOLDER_NOTES_APP, SP_NOTES_APP, CHN_CLAUDE, "opus-5.6",
                            "high", "accept_edits", "background",
                            "Upgrade to Flutter 3.50")
LAUNCH_BUCKET = launch_obj(
    FOLDER_IMAGE_BUCKET, SP_IMAGE_BUCKET, None, "deepseek-v4-pro", "high",
    "accept_edits", "terminal", "Move images to the new bucket",
    worktree={"branch": "feat/image-bucket", "from": "fix/login-cookies"})


def delegate_info(isolated=False, tools=None, until=None, result=None,
                  partial=False, collected=False):
    return {"isolated": isolated, "tools": tools, "until": until, "result": result,
            "partial": partial, "collected": collected}


SESSIONS = {}

SESSIONS[S_LOGIN] = make_session(
    id=S_LOGIN, rev=14, harness="claude",
    harness_id="2f1c9a7e-4b0d-4c7a-9e2b-6a3c5d8e1f40",
    title="Fix the login loop", project=SP_WEB_SHOP, folder=FOLDER_WEB_SHOP,
    branch="fix/login-cookies",
    profile=prof_ref("work", "project", CHN_CLAUDE, next_to(ACC["team"])),
    state=st("waiting", ago(minutes=1), questions=[QUESTION_LOGIN]),
    plan={"done": 4, "of": 6, "items": LOGIN_PLAN_ITEMS},
    context={"used": 131000, "window": 200000, "compacting": False, "parts": [
        {"what": "System prompt", "tokens": 4200},
        {"what": "Conversation", "tokens": 118000},
        {"what": "Files read", "tokens": 8800}]},
    model=pick("opus-5.6", MODELS["opus-5.6"]),
    effort=pick("high", EFFORTS["high"]), mode=pick("ask", MODE_NAMES["ask"]),
    modes=MODES,
    usage={"tokens": 412000, "cost": money(3.10), "turns": 3},
    waiting_messages=1, helpers={"running": 1, "of": 1},
    commands={"running": 0}, changes={"files": 5, "added": 63, "removed": 7},
    last={"who": "agent",
          "text": "The parser tests are green. Which cookie should win when both are set?",
          "at": T(2026, 12, 27, 18, 28, 30), "item": "it_login_39"},
    pinned=True, started=T(2026, 12, 27, 18, 2, 0), last_active=ago(minutes=1),
    runs=[RUN_LOGIN], reach={"by": ["mod", "herdr"], "terminal": TRM_LOGIN},
    launch=LAUNCH_LOGIN,
)

SESSIONS[S_DOCS] = make_session(
    id=S_DOCS, rev=8, harness="claude",
    harness_id="8c4d2b91-6a1e-4f30-9b7c-2d5e8a1f4c60",
    title="Publish the new docs", project=SP_DOCS_SITE, folder=FOLDER_DOCS_SITE,
    branch="main", profile=prof_ref("team", "project", CHN_CLAUDE),
    state=st("waiting", ago(minutes=2), questions=[QUESTION_DOCS]),
    context={"used": 48000, "window": 200000},
    model=pick("sonnet-5", MODELS["sonnet-5"]),
    effort=pick("medium", EFFORTS["medium"]), mode=pick("ask", MODE_NAMES["ask"]),
    usage={"tokens": 84000, "cost": money(0.42), "turns": 1},
    helpers={"running": 0, "of": 1},
    last={"who": "agent", "text": "Ready to build and publish the docs site.",
          "at": ago(minutes=2), "item": None},
    started=ago(minutes=14), last_active=ago(minutes=2), runs=[RUN_DOCS],
)

SESSIONS[S_PLAN] = make_session(
    id=S_PLAN, rev=6, harness="claude",
    harness_id="5b9e7c12-3f4a-4d81-a6e2-91c0f7d3b8a5",
    title="Plan the price history", project=SP_PRICE_LOG, folder=FOLDER_PRICE_LOG,
    branch="main", profile=prof_ref("ultra", "project", CHN_CLAUDE),
    state=st("waiting", ago(minutes=6), questions=[QUESTION_PLAN]),
    context={"used": 62000, "window": 200000, "compacting": False, "parts": [
        {"what": "System prompt", "tokens": 4200},
        {"what": "Conversation", "tokens": 54800},
        {"what": "Files read", "tokens": 3000}]},
    model=pick("fable-5", MODELS["fable-5"]),
    effort=pick("high", EFFORTS["high"]), mode=pick("plan", MODE_NAMES["plan"]),
    modes=MODES,
    usage={"tokens": 118000, "cost": money(2.05), "turns": 1},
    last={"who": "agent",
          "text": "I have a plan for the price history; please approve it or say what to change.",
          "at": ago(minutes=6), "item": "it_price_08"},
    started=T(2026, 12, 27, 18, 18, 0), last_active=ago(minutes=6), runs=[RUN_PLAN],
    launch=LAUNCH_PLAN,
)

SESSIONS[S_BUCKET] = make_session(
    id=S_BUCKET, rev=9, harness="claude",
    harness_id="c7a1f0e3-9d2b-4e64-8a51-0f3c6b9d2e78",
    title="Move images to the new bucket", project=SP_IMAGE_BUCKET,
    folder=FOLDER_IMAGE_BUCKET,
    branch="feat/image-bucket", profile=prof_ref("deepseek", "chosen"),
    state=st("working", ago(minutes=12)),
    now={"verb": "run", "text": "Copying 1,204 of 3,310 files", "since": ago(minutes=12),
         "step": None},
    plan={"done": 2, "of": 5, "items": BUCKET_PLAN_ITEMS},
    context={"used": 402000, "window": 1000000, "compacting": False, "parts": [
        {"what": "System prompt", "tokens": 4200},
        {"what": "Conversation", "tokens": 385000},
        {"what": "Files read", "tokens": 12800}]},
    model=pick("deepseek-v4-pro", MODELS["deepseek-v4-pro"]),
    effort=pick("high", EFFORTS["high"]),
    mode=pick("accept_edits", MODE_NAMES["accept_edits"]),
    modes=MODES,
    usage={"tokens": 1840000, "cost": None, "turns": None},
    helpers={"running": 2, "of": 2}, commands={"running": 1},
    last={"who": "agent", "text": "Copying the images to the new bucket now.",
          "at": ago(minutes=12), "item": None},
    started=ago(minutes=14), last_active=ago(seconds=30), runs=[RUN_BUCKET],
    reach={"by": ["mod", "herdr"], "terminal": TRM_BUCKET},
    launch=LAUNCH_BUCKET, job=JOB_BUCKET,
)

SESSIONS[S_PTESTS] = make_session(
    id=S_PTESTS, rev=7, harness="codex",
    harness_id="019b7f3a-2c4d-4e5f-8a71-3b6c9d0e4f12",
    title="Write tests for the price parser", project=SP_PRICE_LOG,
    folder=FOLDER_PRICE_LOG,
    branch="main", profile=prof_ref("codex_main", "slot", CHN_CODEX),
    state=st("working", ago(minutes=4)),
    now={"verb": "run", "text": "Running 48 tests", "since": ago(minutes=4), "step": None},
    context={"used": 90000, "window": 400000},
    model=pick("gpt-6.3", MODELS["gpt-6.3"]),
    effort=pick("medium", EFFORTS["medium"]), mode=None,
    usage={"tokens": 520000, "cost": None, "turns": None},
    helpers={"running": 0, "of": 1}, changes={"files": 1, "added": 64, "removed": 0},
    last={"who": "agent", "text": "Running the price parser tests.",
          "at": ago(minutes=4), "item": None},
    started=ago(minutes=16), last_active=ago(seconds=30), runs=[RUN_PTESTS],
    reach={"by": ["mod", "app_server"], "terminal": None},
)

SESSIONS[S_PHOTO] = make_session(
    id=S_PHOTO, rev=4, harness="agy",
    harness_id="agy-7f2c1a90-4b3d-4e8f-9c21-5d6e7f8a9b0c",
    title="Sort the photo backup", project=SP_HOME_SERVER, folder=FOLDER_HOME_SERVER,
    branch="main", profile=prof_ref("gemini_lab", "slot"),
    state=st("working", ago(minutes=1)),
    now={"verb": "read", "text": "Reading backup.log", "since": ago(minutes=1), "step": None},
    context=None,
    model=pick("gemini-4-pro", MODELS["gemini-4-pro"]), effort=None, mode=None,
    usage={"tokens": 96000, "cost": None, "turns": 1},
    last={"who": "agent", "text": "Reading backup.log to see what slowed down.",
          "at": ago(minutes=1), "item": None},
    started=ago(minutes=9), last_active=ago(seconds=10), runs=[RUN_PHOTO],
)

SESSIONS[S_FLUTTER] = make_session(
    id=S_FLUTTER, rev=12, harness="claude",
    harness_id="d1e2f3a4-5b6c-4d7e-8f90-1a2b3c4d5e6f",
    title="Upgrade to Flutter 3.50", project=SP_NOTES_APP, folder=FOLDER_NOTES_APP,
    branch="flutter-3.50",
    profile=prof_ref("work", "project", CHN_CLAUDE, next_to(ACC["team"])),
    state=st("stopped", T(2026, 12, 27, 18, 4, 0)),
    stopped={"why": "usage_limit", "say": "The 7 d Opus limit of work is used up.",
             "until": at(hours=9), "usage_id": "7d:opus"},
    on_limit={"is": "at_reset", "rule": RUL_GO_ON},
    plan={"done": 7, "of": 9, "items": FLUTTER_PLAN_ITEMS},
    context={"used": 142000, "window": 200000, "compacting": False, "parts": [
        {"what": "System prompt", "tokens": 4200},
        {"what": "Conversation", "tokens": 112800},
        {"what": "Files read", "tokens": 25000}]},
    model=pick("opus-5.6", MODELS["opus-5.6"]),
    effort=pick("high", EFFORTS["high"]),
    mode=pick("accept_edits", MODE_NAMES["accept_edits"]),
    modes=MODES,
    usage={"tokens": 2850000, "cost": money(11.80), "turns": 4},
    changes={"files": 19, "added": 220, "removed": 190},
    last={"who": "agent",
          "text": "The upgrade builds and the tests pass; two integration tests need a device run.",
          "at": T(2026, 12, 27, 18, 3, 40), "item": "it_flutter_09"},
    started=T(2026, 12, 27, 17, 2, 0),
    last_active=T(2026, 12, 27, 18, 4, 0), runs=[RUN_FLUTTER],
    launch=LAUNCH_FLUTTER,
)

SESSIONS[S_SETTINGS] = make_session(
    id=S_SETTINGS, rev=5, harness="claude",
    harness_id="e4f5a6b7-8c9d-4e0f-9a1b-2c3d4e5f6a7b",
    title="Rename the settings page", project=SP_NOTES_APP, folder=FOLDER_NOTES_APP,
    branch="flutter-3.50",
    profile=prof_ref("work", "project", CHN_CLAUDE, next_to(ACC["team"])),
    state=st("idle", ago(minutes=60)),
    context={"used": 58000, "window": 200000},
    model=pick("opus-5.6", MODELS["opus-5.6"]),
    effort=pick("medium", EFFORTS["medium"]), mode=pick("ask", MODE_NAMES["ask"]),
    usage={"tokens": 76000, "cost": None, "turns": 1},
    changes={"files": 3, "added": 24, "removed": 6},
    last={"who": "agent", "text": "Done. 3 files changed.", "at": ago(minutes=60),
          "item": None},
    unread={"replies": 1, "from": None},
    started=ago(minutes=70), last_active=ago(minutes=60), runs=[RUN_SETTINGS],
)

SESSIONS[S_BACKUP] = make_session(
    id=S_BACKUP, rev=3, harness="claude",
    harness_id="a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d",
    title="Find why the backup is slow", project=SP_HOME_SERVER, folder=FOLDER_HOME_SERVER,
    branch="main", profile=prof_ref("deepseek", "chosen"),
    state=st("idle", ago(minutes=180)),
    context={"used": 38000, "window": 1000000},
    model=pick("deepseek-v4-pro", MODELS["deepseek-v4-pro"]),
    effort=pick("high", EFFORTS["high"]), mode=pick("ask", MODE_NAMES["ask"]),
    usage={"tokens": 148000, "cost": None, "turns": 1},
    last={"who": "agent", "text": "The disk waits on a second copy job. I changed nothing yet.",
          "at": ago(minutes=180), "item": None},
    started=ago(minutes=195), last_active=ago(minutes=180), runs=[RUN_BACKUP],
)

SESSIONS[S_SUMMER] = make_session(
    id=S_SUMMER, rev=4, harness="claude",
    harness_id="b2c3d4e5-f6a7-4b8c-9d0e-1f2a3b4c5d6e",
    title="Plan the summer release", project=SP_NOTES_APP, folder=FOLDER_NOTES_APP,
    branch="main", profile=prof_ref("team", "chosen", CHN_CLAUDE),
    state=st("ended", ago(minutes=1500)),
    context=None,
    model=pick("sonnet-5", MODELS["sonnet-5"]),
    effort=pick("medium", EFFORTS["medium"]), mode=pick("plan", MODE_NAMES["plan"]),
    usage={"tokens": 210000, "cost": None, "turns": 2},
    last={"who": "agent", "text": "Here is the plan in five parts.",
          "at": ago(minutes=1500), "item": None},
    started=ago(minutes=1530), ended=ago(minutes=1500),
    last_active=ago(minutes=1500), runs=[],
)

SESSIONS[S_FEED] = make_session(
    id=S_FEED, rev=3, harness="claude",
    harness_id="c3d4e5f6-a7b8-4c9d-0e1f-2a3b4c5d6e7f",
    title="Check the price feed licence", project=SP_PRICE_LOG, folder=FOLDER_PRICE_LOG,
    branch="main", profile=prof_ref("ultra", "project", CHN_CLAUDE),
    state=st("idle", ago(hours=20)),
    context={"used": 72000, "window": 200000},
    model=pick("fable-5", MODELS["fable-5"]),
    effort=pick("high", EFFORTS["high"]), mode=pick("ask", MODE_NAMES["ask"]),
    usage={"tokens": 164000, "cost": None, "turns": 2},
    last={"who": "agent", "text": "The licence lets us keep the feed for 30 days.",
          "at": ago(hours=20), "item": None},
    started=ago(hours=21), last_active=ago(hours=20), runs=[RUN_FEED],
)

SESSIONS[S_OVER] = make_session(
    id=S_OVER, rev=2, harness="claude",
    harness_id="d4e5f6a7-b8c9-4d0e-1f2a-3b4c5d6e7f8a",
    title="Read the overnight logs", named_by="harness", attended=False,
    project=SP_HOME_SERVER, folder=FOLDER_HOME_SERVER, branch="main",
    profile=prof_ref("deepseek", "project"),
    from_=snd("automation", RUL_LOGS, "Read the overnight logs"),
    cause={"type": "rule", "id": RUL_LOGS, "name": "Read the overnight logs"},
    state=st("ended", T(2026, 12, 27, 8, 6, 0)),
    context=None,
    model=pick("deepseek-v4-pro", MODELS["deepseek-v4-pro"]),
    effort=pick("medium", EFFORTS["medium"]), mode=pick("ask", MODE_NAMES["ask"]),
    usage={"tokens": 64000, "cost": None, "turns": 1},
    last={"who": "agent", "text": "Nothing broke overnight.",
          "at": T(2026, 12, 27, 8, 6, 0), "item": None},
    started=T(2026, 12, 27, 8, 0, 15), ended=T(2026, 12, 27, 8, 6, 0),
    last_active=T(2026, 12, 27, 8, 6, 0), runs=[],
)

SESSIONS[S_MERGE] = make_session(
    id=S_MERGE, rev=2, harness="claude",
    harness_id="e5f6a7b8-c9d0-4e1f-2a3b-4c5d6e7f8a9b",
    title="Merge the docs branch", named_by="harness", attended=False,
    project=SP_DOCS_SITE, folder=FOLDER_DOCS_SITE, branch="main",
    profile=prof_ref("team", "project", CHN_CLAUDE),
    from_=snd("automation", RUL_MERGE, "Merge the docs branch if the checks pass"),
    cause={"type": "rule", "id": RUL_MERGE,
           "name": "Merge the docs branch if the checks pass"},
    state=st("ended", T(2026, 12, 27, 18, 4, 10)),
    context=None,
    model=pick("sonnet-5", MODELS["sonnet-5"]),
    effort=pick("medium", EFFORTS["medium"]), mode=pick("ask", MODE_NAMES["ask"]),
    usage={"tokens": 42000, "cost": money(0.21), "turns": 1},
    last={"who": "agent", "text": "Checks passed; merged the docs branch into main.",
          "at": T(2026, 12, 27, 18, 4, 10), "item": None},
    started=T(2026, 12, 27, 18, 0, 5), ended=T(2026, 12, 27, 18, 4, 10),
    last_active=T(2026, 12, 27, 18, 4, 10), runs=[],
)

SESSIONS[S_H_COOKIE] = make_session(
    id=S_H_COOKIE, rev=3, harness="claude",
    harness_id="f6a7b8c9-d0e1-4f2a-3b4c-5d6e7f8a9b0c",
    role="subagent", parent=S_LOGIN, parent_call="it_login_08", attended=False,
    title="Read the cookie code", named_by="harness",
    project=SP_WEB_SHOP, folder=FOLDER_WEB_SHOP, branch="fix/login-cookies",
    profile=prof_ref("work", "project", CHN_CLAUDE),
    from_=snd("session", S_LOGIN, "Fix the login loop"),
    state=st("working", ago(minutes=2)),
    now={"verb": "read", "text": "Reading auth/session.ts", "since": ago(minutes=2),
         "step": None},
    context={"used": 12000, "window": 200000},
    model=pick("haiku-5", MODELS["haiku-5"]), effort=None, mode=None,
    usage={"tokens": 24000, "cost": money(0.08), "turns": 1},
    started=T(2026, 12, 27, 18, 4, 1), last_active=ago(seconds=10), runs=[],
    agent_type="Explore",
)

SESSIONS[S_H_CHECK] = make_session(
    id=S_H_CHECK, rev=3, harness="claude",
    harness_id="a7b8c9d0-e1f2-4a3b-4c5d-6e7f8a9b0c1d",
    role="delegate", parent=S_BUCKET, parent_call=None, attended=False,
    title="Check the copied files", named_by="harness",
    project=SP_IMAGE_BUCKET, folder=FOLDER_IMAGE_BUCKET, branch="feat/image-bucket",
    profile=prof_ref("router", "chosen"),
    from_=snd("session", S_BUCKET, "Move images to the new bucket"),
    state=st("working", ago(minutes=8)),
    now={"verb": "read", "text": "812 of 1,204 checked", "since": ago(minutes=8),
         "step": None},
    context={"used": 26000, "window": 400000},
    model=pick("qwen-4-coder", MODELS["qwen-4-coder"]),
    effort=pick("medium", EFFORTS["medium"]), mode=None,
    usage={"tokens": 61000, "cost": None, "turns": 1},
    started=ago(minutes=8), last_active=ago(seconds=20), runs=[],
    delegate=delegate_info(tools=["read", "run"]),
)

SESSIONS[S_H_CHECKSUM] = make_session(
    id=S_H_CHECKSUM, rev=2, harness="claude",
    harness_id="b8c9d0e1-f2a3-4b4c-5d6e-7f8a9b0c1d2e",
    role="delegate", parent=S_BUCKET, parent_call=None, attended=False,
    title="Verify image checksums", named_by="harness",
    project=SP_IMAGE_BUCKET, folder=FOLDER_IMAGE_BUCKET, branch="feat/image-bucket",
    profile=prof_ref("router", "chosen"),
    from_=snd("session", S_BUCKET, "Move images to the new bucket"),
    state=st("working", ago(minutes=6)),
    now={"verb": "run", "text": "Comparing 640 checksums", "since": ago(minutes=6),
         "step": None},
    context={"used": 21000, "window": 400000},
    model=pick("qwen-4-coder", MODELS["qwen-4-coder"]),
    effort=pick("medium", EFFORTS["medium"]), mode=None,
    usage={"tokens": 52000, "cost": None, "turns": 1},
    started=ago(minutes=6), last_active=ago(seconds=10), runs=[],
    delegate=delegate_info(tools=["read", "run"]),
)

SESSIONS[S_H_SLOW] = make_session(
    id=S_H_SLOW, rev=2, harness="claude",
    harness_id="c9d0e1f2-a3b4-4c5d-6e7f-8a9b0c1d2e3f",
    role="delegate", parent=S_PTESTS, parent_call=None, attended=False,
    title="Look for slow tests", named_by="harness",
    project=SP_PRICE_LOG, folder=FOLDER_PRICE_LOG, branch="main",
    profile=prof_ref("deepseek", "chosen"),
    from_=snd("session", S_PTESTS, "Write tests for the price parser"),
    state=st("stopped", ago(minutes=9)),
    stopped={"why": "connection", "say": "The download was refused.", "until": None,
             "usage_id": None},
    context={"used": 18000, "window": 1000000},
    model=pick("deepseek-v4-pro", MODELS["deepseek-v4-pro"]),
    effort=pick("high", EFFORTS["high"]), mode=None,
    usage={"tokens": 31000, "cost": None, "turns": 1},
    last={"who": "agent", "text": "The download was refused.", "at": ago(minutes=9),
          "item": None},
    started=ago(minutes=12), last_active=ago(minutes=9), runs=[RUN_H_SLOW],
    delegate=delegate_info(tools=["read", "run"], partial=True),
)

SESSIONS[S_H_LINKS] = make_session(
    id=S_H_LINKS, rev=2, harness="claude",
    harness_id="d0e1f2a3-b4c5-4d6e-7f8a-9b0c1d2e3f4a",
    role="delegate", parent=S_DOCS, parent_call=None, attended=False,
    title="Check the docs links", named_by="harness",
    project=SP_DOCS_SITE, folder=FOLDER_DOCS_SITE, branch="main",
    profile=prof_ref("router", "chosen"),
    from_=snd("session", S_DOCS, "Publish the new docs"),
    state=st("idle", ago(minutes=5)),
    context={"used": 14000, "window": 400000},
    model=pick("qwen-4-coder", MODELS["qwen-4-coder"]),
    effort=pick("medium", EFFORTS["medium"]), mode=None,
    usage={"tokens": 37000, "cost": None, "turns": 1},
    last={"who": "agent", "text": "All 84 internal links resolve.", "at": ago(minutes=5),
          "item": None},
    started=ago(minutes=9), last_active=ago(minutes=5), runs=[RUN_H_LINKS],
    delegate=delegate_info(tools=["read"],
                           result=ref("blb_helper_links_result", 320, "text/plain",
                                      "All 84 internal links resolve."),
                           collected=True),
)

SESSION_ORDER = [
    S_LOGIN, S_DOCS, S_PLAN, S_BUCKET, S_PTESTS, S_PHOTO, S_FLUTTER, S_SETTINGS,
    S_BACKUP, S_FEED, S_SUMMER, S_OVER, S_MERGE,
    S_H_COOKIE, S_H_CHECK, S_H_CHECKSUM, S_H_SLOW, S_H_LINKS,
]

# ---------------------------------------------------------------- runs

MOVES_STD = [
    {"profile": ACC["team"], "how": "in_place", "why": None},
    {"profile": ACC["ultra"], "how": "in_place", "why": None},
    {"profile": ACC["deepseek"], "how": "restart",
     "why": "A different provider needs a new run after this turn."},
    {"profile": ACC["lab"], "how": "no", "why": "Signed out."},
]
MOVES_ULTRA = [
    {"profile": ACC["work"], "how": "in_place", "why": None},
    {"profile": ACC["team"], "how": "in_place", "why": None},
    {"profile": ACC["deepseek"], "how": "restart",
     "why": "A different provider needs a new run after this turn."},
    {"profile": ACC["lab"], "how": "no", "why": "Signed out."},
]
MOVES_DEEPSEEK = [
    {"profile": ACC["work"], "how": "restart",
     "why": "A different provider needs a new run after this turn."},
    {"profile": ACC["team"], "how": "restart",
     "why": "A different provider needs a new run after this turn."},
    {"profile": ACC["router"], "how": "restart",
     "why": "A different provider needs a new run after this turn."},
]
RUN_CAN_STD = {"run.interrupt": True, "run.end": True, "run.move": True,
               "run.set_chain": True, "run.set_limits": True, "run.send_keys": True}


def make_run(id_, rev, session, state, outcome, profile, follows, launch_,
             reach, started, ended=None, moves=None, can=None, limits=None,
             harness="claude"):
    return {"id": id_, "rev": rev, "session": session, "harness": harness,
            "version": "2.1.0", "state": state, "outcome": outcome,
            "profile": profile, "follows": follows, "launch": launch_,
            "limits": limits, "reach": reach,
            "moves": moves or [], "started": started, "ended": ended,
            "can": can or dict(RUN_CAN_STD), "unknown": []}


RUNS = {
    RUN_LOGIN: make_run(
        RUN_LOGIN, 4, S_LOGIN, "running", None, ACC["work"], CHN_CLAUDE,
        LAUNCH_LOGIN, {"by": ["mod", "herdr"], "terminal": TRM_LOGIN},
        T(2026, 12, 27, 18, 2, 0), moves=MOVES_STD),
    RUN_DOCS: make_run(
        RUN_DOCS, 2, S_DOCS, "running", None, ACC["team"], CHN_CLAUDE,
        None, {"by": ["mod"], "terminal": None},
        ago(minutes=14), moves=MOVES_STD),
    RUN_PTESTS: make_run(
        RUN_PTESTS, 2, S_PTESTS, "running", None, ACC["codex_main"], CHN_CODEX,
        None, {"by": ["mod", "app_server"], "terminal": None},
        ago(minutes=16), harness="codex"),
    RUN_PLAN: make_run(
        RUN_PLAN, 2, S_PLAN, "running", None, ACC["ultra"], CHN_CLAUDE,
        LAUNCH_PLAN, {"by": ["mod"], "terminal": None},
        T(2026, 12, 27, 18, 18, 0), moves=MOVES_ULTRA),
    RUN_BUCKET: make_run(
        RUN_BUCKET, 3, S_BUCKET, "running", None, ACC["deepseek"], None,
        LAUNCH_BUCKET, {"by": ["mod", "herdr"], "terminal": TRM_BUCKET},
        ago(minutes=14), moves=MOVES_DEEPSEEK),
    RUN_FLUTTER: make_run(
        RUN_FLUTTER, 5, S_FLUTTER, "running", None, ACC["work"], CHN_CLAUDE,
        LAUNCH_FLUTTER, {"by": ["mod"], "terminal": None},
        T(2026, 12, 27, 17, 2, 0), moves=MOVES_STD,
        can={"run.interrupt": {"why": "wrong_state", "fix": "session.resume"},
             "run.end": True, "run.move": True, "run.set_chain": True,
             "run.set_limits": True, "run.send_keys": True}),
}

# ---------------------------------------------------------------- accounts

def fig(fid, ftype, name, unit, used=None, left=None, of=None, length_s=None,
        resets_at=None, expires_at=None, model=None, from_=None, state="live",
        guessed=False, pace=None, text=None, read_at=None):
    return {"id": fid, "type": ftype, "name": name, "unit": unit, "used": used,
            "left": left, "of": of, "length_s": length_s, "resets_at": resets_at,
            "expires_at": expires_at, "model": model,
            "read_at": read_at if read_at is not None else ago(seconds=30),
            "from": from_, "state": state, "guessed": guessed, "pace": pace,
            "text": text}


def win(fid, name, used, resets_at, length_s=18000, model=None, from_="usage", **kw):
    return fig(fid, "window", name, "percent", used=float(used), resets_at=resets_at,
               length_s=length_s, model=model, from_=from_, **kw)


def login_ok():
    return {"state": "good", "say": None, "since": None, "expires_at": None, "fix": None}


def login_missing(say):
    return {"state": "missing", "say": say, "since": ago(hours=3), "expires_at": None,
            "fix": "profile.login"}


def reading_live(read_at=None, next_at=None):
    return {"state": "live", "read_at": read_at or ago(seconds=30),
            "next_read_at": next_at or at(seconds=90), "say": None}


def reading_off(say):
    return {"state": "off", "read_at": None, "next_read_at": None, "say": say}


def profile_can(has_reset=False, signed_out=False):
    c = {"profile.login": True, "profile.logout": True, "profile.rename": True,
         "profile.copy": True, "profile.set_note": True, "profile.set_preferred": True,
         "profile.enable": True, "profile.disable": True, "profile.refresh_usage": True, "profile.renew_login": True,
         "profile.delete_token": True, "profile.delete": True,
         "profile.apply_preset": True, "model.set_favorite": True, "model.refresh": True,
         "profile.set_account": True,
         "profile.use_reset": True if has_reset else {"why": "not_yet", "fix": None}}
    if signed_out:
        for key in ("profile.logout", "profile.renew_login", "profile.delete_token",
                    "profile.use_reset"):
            c[key] = {"why": "wrong_state", "fix": "profile.login"}
    return c


HEAD_NULL = {"short": None, "long": None, "stock": None}


def acct(id_, name, plan_name, state="active", ends_at=None, bills_at=None):
    return {"id": id_, "name": name,
            "plan": {"name": plan_name, "state": state, "ends_at": ends_at,
                     "bills_at": bills_at}}


def make_profile(id_, rev, name, harness, provider, type_, usage, headline,
                 login=None, account=None, service=None, service_id=None,
                 in_slots=None, in_chains=None, available=None, reading=None,
                 sessions=0, note=None, disabled=False, endpoint=None,
                 resets=None, models=None, can=None, unknown=None, preset=None):
    a = {
        "id": id_, "rev": rev, "name": name, "harness": harness,
        "provider": provider, "service": service,
        "service_id": service_id, "type": type_,
        "endpoint": endpoint, "login": login or login_ok(),
        "account": account, "preset": preset,
        "in_slots": in_slots or [], "in_chains": in_chains or [],
        "usage": usage, "headline": headline,
        "available": available or {"is": "yes", "why": [], "say": None, "until": None},
        "reading": reading or reading_live(), "sessions": sessions, "note": note,
        "disabled": disabled,
        "can": can or profile_can(has_reset=bool(resets),
                                  signed_out=(login or {}).get("state") == "missing"),
        "unknown": unknown or [],
    }
    if resets is not None:
        a["resets"] = resets
    if models is not None:
        a["models"] = models
    return a


PROFILES = {}
WORK_USAGE = [
    win("5h", "5h", 62, at(hours=1, minutes=40), 18000),
    win("7d", "7d", 41, at(hours=72), 604800),
    win("7d:opus", "7d Opus", 100, at(hours=9), 604800, model="opus-5.6"),
    fig("spend:month", "meter", "Spend cap", "USD", used=4.0, left=46.0, of=50.0,
        from_="profile", text="8% of 50 USD used"),
]
PROFILES["work"] = make_profile(
    ACC["work"], 11, "work", "claude", PROV["anthropic"], "login",
    usage=WORK_USAGE,
    headline={"short": "5h", "long": "7d", "stock": None},
    account=acct("acct_work", "work@example.net", "Max 20x", bills_at="2027-01-01"),
    in_slots=[SLOT_CLAUDE], in_chains=[CHN_CLAUDE],
    resets=[{"id": "rst_work_opus", "name": "7d Opus reset", "resets_what": ["7d:opus"],
             "state": "usable", "until": "2027-01-10T00:00:00.000Z"}],
    sessions=4,
)
PROFILES["work_2"] = make_profile(
    ACC["work_2"], 1, "work-2", "claude", PROV["anthropic"], "login",
    usage=WORK_USAGE,
    headline={"short": "5h", "long": "7d", "stock": None},
    account=acct("acct_work", "work@example.net", "Max 20x", bills_at="2027-01-01"),
    in_slots=[], in_chains=[], sessions=0,
    note="Same vendor account as work; its usage is shown once.",
)
PROFILES["team"] = make_profile(
    ACC["team"], 8, "team", "claude", PROV["anthropic"], "login",
    usage=[
        win("5h", "5h", 12, at(hours=4), 18000),
        win("7d", "7d", 30, at(days=5), 604800),
    ],
    headline={"short": "5h", "long": "7d", "stock": None},
    account=acct("acct_team", "team@example.net", "Team", bills_at="2027-01-05"),
    in_chains=[CHN_CLAUDE], sessions=1,
)
PROFILES["ultra"] = make_profile(
    ACC["ultra"], 7, "ultra", "claude", PROV["anthropic"], "login",
    usage=[win("7d", "7d", 88, at(hours=9), 604800)],
    headline={"short": "7d", "long": None, "stock": None},
    account=acct("acct_ultra", "ultra@example.net", "Ultra", bills_at="2027-01-08"),
    in_chains=[CHN_CLAUDE], note="no 5 h window on this plan", sessions=2,
)
PROFILES["lab"] = make_profile(
    ACC["lab"], 3, "lab", "claude", PROV["anthropic"], "login", usage=[],
    headline=HEAD_NULL,
    login=login_missing("Signed out. No login is stored for this profile."),
    account=acct("acct_lab", "lab@example.net", "Max 5x"),
    available={"is": "no", "why": ["signed_out"], "say": "Signed out.",
               "until": None},
    reading=reading_off("Signed out."), sessions=0,
)
PROFILES["deepseek"] = make_profile(
    ACC["deepseek"], 6, "deepseek", "claude", PROV["deepseek"], "api_key",
    usage=[fig("balance", "balance", "balance", "USD", left=31.40, from_="provider",
                 pace={"per_hour": 0.33, "runs_out_at": at(days=4)},
                 text="about 4 d at this pace")],
    headline={"short": "balance", "long": "balance", "stock": "balance"},
    endpoint="https://api.deepseek.example.net", in_chains=[CHN_CLAUDE], sessions=3,
)
PROFILES["router"] = make_profile(
    ACC["router"], 4, "router", "claude", PROV["openrouter"], "api_key",
    usage=[fig("balance", "balance", "balance", "USD", left=8.12, from_="provider")],
    headline={"short": "balance", "long": "balance", "stock": "balance"},
    endpoint="https://api.openrouter.example.net/api/v1", sessions=3,
    models={"count": 412, "default": "qwen-4-coder"},
)
PROFILES["codex_main"] = make_profile(
    ACC["codex_main"], 9, "codex-main", "codex", PROV["openai"], "login",
    usage=[
        win("5h", "5h", 34, at(hours=2), 18000),
        win("7d", "7d", 58, at(days=2), 604800),
    ],
    headline={"short": "5h", "long": "7d", "stock": None},
    account=acct("acct_codex_main", "codex-main@example.net", "Pro",
                 bills_at="2027-01-12"),
    in_slots=[SLOT_CODEX], in_chains=[CHN_CODEX], sessions=1,
)
PROFILES["codex_spare"] = make_profile(
    ACC["codex_spare"], 5, "codex-spare", "codex", PROV["openai"], "login",
    usage=[
        win("5h", "5h", 0, None, 18000),
        win("7d", "7d", 6, at(days=6), 604800),
    ],
    headline={"short": "5h", "long": "7d", "stock": None},
    account=acct("acct_codex_spare", "codex-spare@example.net", "Plus",
                 bills_at="2027-01-20"),
    in_chains=[CHN_CODEX], sessions=0,
)
PROFILES["gemini_lab"] = make_profile(
    ACC["gemini_lab"], 5, "gemini-lab", "agy", PROV["google"], "login",
    usage=[win("day", "day", 22, at(hours=11), 86400)],
    headline={"short": "day", "long": None, "stock": None},
    account=acct("acct_gemini_lab", "gemini-lab@example.net", "AI Pro",
                 bills_at="2027-01-03"),
    in_slots=[SLOT_AGY], sessions=1,
)
POOL_ANTH_FIGS = {
    "pool_ada": (71, 40, at(hours=2, minutes=5), at(days=2)),
    "pool_ben": (24, 52, at(hours=2), at(days=3)),
    "pool_cleo": (9, 11, at(hours=3), at(days=4)),
    "pool_dan": (100, 83, at(minutes=50), at(days=2)),
}
for key, (u5, u7, r5, r7) in POOL_ANTH_FIGS.items():
    kw = {}
    if key == "pool_dan":
        kw["available"] = {"is": "no", "why": ["spent"],
                           "say": "5h window spent; back in 50 min.",
                           "until": at(minutes=50)}
    PROFILES[key] = make_profile(
        ACC[key], 4, key.replace("_", "-"), None, PROV["anthropic"], "pool_member",
        usage=[win("5h", "5h", u5, r5, 18000, from_="pool"),
                 win("7d", "7d", u7, r7, 604800, from_="pool")],
        headline={"short": "5h", "long": "7d", "stock": None},
        service=SVC_SHUNT, service_id="shunt-" + key.replace("_", "-"),
        in_slots=[POOL_ANTH], sessions=0, **kw,
    )
GPT_FIGS = {
    "gpt_one": (45, 19, at(hours=1, minutes=45), at(days=2)),
    "gpt_two": (3, 64, at(hours=4), at(days=5)),
}
for key, (u5, u7, r5, r7) in GPT_FIGS.items():
    PROFILES[key] = make_profile(
        ACC[key], 3, key.replace("_", "-"), None, PROV["openai"], "pool_member",
        usage=[win("5h", "5h", u5, r5, 18000, from_="pool"),
                 win("7d", "7d", u7, r7, 604800, from_="pool")],
        headline={"short": "5h", "long": "7d", "stock": None},
        service=SVC_SHUNT, service_id="shunt-" + key.replace("_", "-"),
        in_slots=[POOL_OPENAI], sessions=0,
    )
PROFILES["gpt_three"] = make_profile(
    ACC["gpt_three"], 2, "gpt-three", None, PROV["openai"], "pool_member", usage=[],
    headline=HEAD_NULL, login=login_missing("Signed out. The login ended."),
    service=SVC_SHUNT, service_id="shunt-gpt-three", in_slots=[POOL_OPENAI],
    available={"is": "no", "why": ["signed_out"], "say": "Signed out.", "until": None},
    reading=reading_off("Signed out."), sessions=0,
)
PROFILES["glm_promo"] = make_profile(
    ACC["glm_promo"], 4, "glm-promo", None, PROV["zai"], "proxy",
    usage=[fig("tokens", "tokens", "tokens", "tokens", used=1400000000.0,
                 left=2100000000.0, of=3500000000.0, expires_at=at(days=6),
                 model="glm-5.4", from_="provider")],
    headline={"short": "tokens", "long": "tokens", "stock": "tokens"},
    service=SVC_ZCODE, service_id="zcode-glm-promo",
    endpoint="https://api.zai.example.net/v1",
    in_slots=[POOL_ZCODE], sessions=0,
)
PROFILE_ORDER = [
    "work", "work_2", "team", "ultra", "lab", "deepseek", "router", "codex_main",
    "codex_spare", "gemini_lab", "pool_ada", "pool_ben", "pool_cleo", "pool_dan",
    "gpt_one", "gpt_two", "gpt_three", "glm_promo",
]

# ---------------------------------------------------------------- slots, chains, presets

SLOTS = [
    {"id": SLOT_CLAUDE, "rev": 3, "type": "home", "name": "Claude Code",
     "harness": "claude", "provider": PROV["anthropic"], "service": None,
     "profiles": [ACC["work"]], "resting": [], "chain": CHN_CLAUDE,
     "next": next_to(ACC["team"]), "off": None, "pending": None, "sessions": 4,
     "can": {"slot.set": True, "slot.set_chain": True}},
    {"id": SLOT_CODEX, "rev": 2, "type": "home", "name": "Codex",
     "harness": "codex", "provider": PROV["openai"], "service": None,
     "profiles": [ACC["codex_main"]], "resting": [], "chain": CHN_CODEX,
     "next": next_to(ACC["codex_spare"]), "off": None, "pending": None, "sessions": 1,
     "can": {"slot.set": True, "slot.set_chain": True}},
    {"id": SLOT_AGY, "rev": 1, "type": "home", "name": "Antigravity",
     "harness": "agy", "provider": PROV["google"], "service": None,
     "profiles": [ACC["gemini_lab"]], "resting": [], "chain": None, "next": None,
     "off": None, "pending": None, "sessions": 1,
     "can": {"slot.set": True, "slot.set_chain": True}},
    {"id": POOL_ANTH, "rev": 4, "type": "pool", "name": "Anthropic",
     "harness": None, "provider": PROV["anthropic"], "service": SVC_SHUNT,
     "profiles": [ACC["pool_ada"], ACC["pool_ben"], ACC["pool_cleo"]],
     "resting": [ACC["pool_dan"]], "chain": None, "next": None, "off": None,
     "pending": None, "sessions": 0,
     "can": {"slot.set": {"why": "wrong_state", "fix": None},
             "slot.set_chain": {"why": "not_supported", "fix": None}}},
    {"id": POOL_OPENAI, "rev": 3, "type": "pool", "name": "OpenAI",
     "harness": None, "provider": PROV["openai"], "service": SVC_SHUNT,
     "profiles": [ACC["gpt_one"], ACC["gpt_two"]], "resting": [ACC["gpt_three"]],
     "chain": None, "next": None, "off": None, "pending": None, "sessions": 0,
     "can": {"slot.set": {"why": "wrong_state", "fix": None},
             "slot.set_chain": {"why": "not_supported", "fix": None}}},
    {"id": POOL_ZCODE, "rev": 2, "type": "pool", "name": "Z.ai",
     "harness": None, "provider": PROV["zai"], "service": SVC_ZCODE,
     "profiles": [ACC["glm_promo"]], "resting": [], "chain": None, "next": None,
     "off": None, "pending": None, "sessions": 0,
     "can": {"slot.set": {"why": "wrong_state", "fix": None},
             "slot.set_chain": {"why": "not_supported", "fix": None}}},
]


def chain_member(profile_id, state, thresholds, why_out=None, back_at=None,
                 cannot_serve=None, may_spend=None, stop_here=False):
    return {"id": profile_id, "state": state, "why_out": why_out, "back_at": back_at,
            "cannot_serve": cannot_serve or [], "thresholds": thresholds,
            "may_spend": may_spend, "stop_here": stop_here}


def thr(tid, usage_id, type_, at_, length_s=None, own=True, on=True, crossed=False):
    return {"id": tid, "usage_id": usage_id, "type": type_, "length_s": length_s,
            "at": float(at_), "own": own, "on": on, "crossed": crossed}


CHAIN_CLAUDE = {
    "id": CHN_CLAUDE, "rev": 6, "name": "claude", "harness": "claude",
    "members": [
        chain_member(ACC["work"], "in_use",
                     [thr("thr_work_5h", "5h", "window", 95, 18000, crossed=False),
                      thr("thr_work_opus", "7d:opus", "window", 98, 604800,
                          crossed=True)],
                     cannot_serve=["opus-5.6"]),
        chain_member(ACC["team"], "ready",
                     [thr("thr_team_5h", None, "window", 95, 18000)]),
        chain_member(ACC["ultra"], "ready",
                     [thr("thr_ultra_7d", "7d", "window", 90, 604800)]),
        chain_member(ACC["deepseek"], "ready",
                     [thr("thr_deepseek_balance", "balance", "balance", 2)]),
    ],
    "order": "as_listed", "next": next_to(ACC["team"]), "when_out": "stay_on_last",
    "early": {"on": True, "above": 90, "look_ahead_s": 1800}, "say": None,
    "used_by": {"slots": [SLOT_CLAUDE], "sessions": 6},
    "can": {"chain.edit": True, "chain.set_members": True, "chain.edit_member": True,
            "chain.delete": {"why": "wrong_state", "fix": "slot.set_chain"}},
}
CHAIN_CODEX = {
    "id": CHN_CODEX, "rev": 3, "name": "codex", "harness": "codex",
    "members": [
        chain_member(ACC["codex_main"], "in_use",
                     [thr("thr_codex_main_5h", "5h", "window", 90, 18000)]),
        chain_member(ACC["codex_spare"], "ready",
                     [thr("thr_codex_spare_5h", "5h", "window", 98, 18000)]),
    ],
    "order": "as_listed", "next": next_to(ACC["codex_spare"]),
    "when_out": "stay_on_last",
    "early": {"on": False, "above": None, "look_ahead_s": None}, "say": None,
    "used_by": {"slots": [SLOT_CODEX], "sessions": 1},
    "can": {"chain.edit": True, "chain.set_members": True, "chain.edit_member": True,
            "chain.delete": {"why": "wrong_state", "fix": "slot.set_chain"}},
}
CHAINS = [CHAIN_CLAUDE, CHAIN_CODEX]

PRESETS = [
    {"id": PRE_ANTHROPIC, "rev": 1, "name": "Anthropic", "built_in": True,
     "provider": PROV["anthropic"], "endpoint": "https://api.anthropic.example.net",
     "models": {"default": "opus-5.6", "opus": "opus-5.6", "sonnet": "sonnet-5"},
     "can": {"preset.delete": {"why": "not_supported", "fix": None}}},
    {"id": PRE_OPENROUTER, "rev": 1, "name": "OpenRouter", "built_in": False,
     "provider": PROV["openrouter"],
     "endpoint": "https://api.openrouter.example.net/api/v1",
     "models": {"default": "qwen-4-coder", "qwen": "qwen-4-coder"},
     "can": {"preset.delete": True}},
]

# ---------------------------------------------------------------- rules


def start_spec(folder, project_, title):
    return {"folder": folder, "project": project_, "worktree": None,
            "harness": "claude", "profile": None, "chain": None, "model": None,
            "effort": None, "mode": None, "args": [], "env": None,
            "isolated": False, "where": "background", "title": title}


def spend_limit(amount):
    """A rule that starts or writes to a session needs one."""
    return {"runs_per_day": None, "spend": money(amount, estimate=False), "least_left": None, "quiet": None}


RULES = [
    {"id": RUL_GO_ON, "rev": 1, "name": "Go on with the upgrade", "built_in": "on_limit",
     "on": True, "by": S_DESK,
     "when": {"is": "event", "event": "usage.reset", "filter": {"usage_id": "7d:opus"},
              "for_s": None},
     "if": [{"of": {"kind": "session", "id": S_FLUTTER}, "field": "state.is",
             "is": "equal", "value": "stopped"}],
     "do": [{"action": "session.resume", "on": S_FLUTTER,
             "with": {"profile": ACC["work"], "chain": CHN_CLAUDE, "model": None,
                      "where": "background",
                      "message": {"text": "Go on with the upgrade."}}}],
     "limits": spend_limit(5), "cooldown_s": None, "missed": "leave_out", "next_at": None,
     "log": [],
     "can": {"rule.enable": True, "rule.disable": True, "rule.run": True, "rule.try": True,
             "rule.delete": {"why": "not_supported", "fix": None}}},
    {"id": RUL_LOGS, "rev": 2, "name": "Read the overnight logs", "built_in": None,
     "on": True, "by": S_DEVICE,
     "when": {"is": "repeat", "days": ["mon", "tue", "wed", "thu", "fri"],
              "at": "07:30", "zone": "Europe/Amsterdam"},
     "if": [],
     "do": [{"action": "session.start", "on": None,
             "with": {"spec": start_spec(FOLDER_HOME_SERVER, SP_HOME_SERVER,
                                         "Read the overnight logs"),
                      "message": {"text": "Read the overnight logs and tell me what broke."}}}],
     "limits": spend_limit(1), "cooldown_s": None, "missed": "run_once",
     "next_at": "2026-12-28T06:30:00.000Z",
     "log": [
         {"at": T(2026, 12, 27, 8, 0, 12), "outcome": "done", "why": None,
          "gave": {"kind": "session", "id": S_OVER}},
         {"at": T(2026, 12, 25, 6, 30, 10), "outcome": "done", "why": None,
          "gave": None}],
     "can": {"rule.enable": True, "rule.disable": True, "rule.run": True, "rule.try": True,
             "rule.delete": True}},
    {"id": RUL_MERGE, "rev": 1, "name": "Merge the docs branch if the checks pass",
     "built_in": None, "on": True, "by": S_DEVICE,
     "when": {"is": "at", "at": "2026-12-27T18:00:00.000Z"},
     "if": [],
     "do": [{"action": "session.start", "on": None,
             "with": {"spec": start_spec(FOLDER_DOCS_SITE, SP_DOCS_SITE,
                                         "Merge the docs branch"),
                      "message": {"text": "Merge the docs branch if the checks pass."}}}],
     "limits": spend_limit(5), "cooldown_s": None, "missed": "leave_out", "next_at": None,
     "log": [{"at": T(2026, 12, 27, 18, 0, 4), "outcome": "done", "why": None,
               "gave": {"kind": "session", "id": S_MERGE}}],
     "can": {"rule.enable": True, "rule.disable": True, "rule.run": True, "rule.try": True,
             "rule.delete": True}},
    {"id": RUL_AWAKE, "rev": 1, "name": "Keep awake while sessions work",
     "built_in": "awake", "on": True, "by": S_DESK,
     "while": [{"of": {"kind": "session", "id": None}, "field": "state.is",
                "is": "one_of", "value": ["working", "waiting"]}],
     "keep": {"what": "awake", "of": None},
     "until": None, "active": True, "next_at": None, "log": [],
     "can": {"rule.enable": True, "rule.disable": True, "rule.delete": True}},
]

# ---------------------------------------------------------------- services, devices

VIEW_SHUNT_POOLS = {
    "id": "view_shunt_pools", "rev": 1, "of": SVC_SHUNT, "place": "page",
    "target": None, "title": "Pools", "short": None, "state": None,
    "body": [{"type": "list", "name": "Pools", "rows": [
        {"id": POOL_ANTH, "label": "Anthropic", "detail": "3 of 4 profiles in use",
         "value": "3/4", "state": "good", "open": None, "presses": []},
        {"id": POOL_OPENAI, "label": "OpenAI", "detail": "2 of 3 profiles in use",
         "value": "2/3", "state": "warn", "open": None, "presses": []}],
        "more": None}],
    "as_of": None, "can": {"view.delete": {"why": "not_supported", "fix": None}},
}

SERVICES = [
    {"id": SVC_CLAUTH, "rev": 3, "type": "daemon", "name": "clauth",
     "state": "running", "say": None, "since": at(days=-6), "version": "1.0.0",
     "update": None, "address": "desktop.home-net.example.net:8443",
     "stats": [{"name": "uptime", "value": "6 d"}], "errors": [], "views": [],
     "actions": [],
     "can": {"service.restart": True, "service.stop": True, "service.check": True,
             "service.update": {"why": "not_yet", "fix": None}}},
    {"id": SVC_SHUNT, "rev": 4, "type": "gateway", "name": "shunt",
     "state": "running", "say": None, "since": at(days=-3), "version": "2.4.1",
     "update": None, "address": "http://localhost:3067",
     "stats": [{"name": "profiles", "value": "5 of 7 working"}], "errors": [],
     "views": ["view_shunt_pools"], "actions": [],
     "can": {"service.restart": True, "service.stop": True, "service.check": True,
             "service.update": True}},
    {"id": SVC_ZCODE, "rev": 2, "type": "proxy", "name": "zcode proxy",
     "state": "running", "say": None, "since": at(days=-1), "version": "1.2.0",
     "update": {"version": "1.2.1", "state": "ready"},
     "address": "http://localhost:9101",
     "stats": [{"name": "profiles", "value": "1 of 1 working"}], "errors": [],
     "views": [], "actions": [],
     "can": {"service.restart": True, "service.stop": True, "service.check": True,
             "service.update": True}},
    {"id": SVC_OPENROUTER, "rev": 1, "type": "proxy", "name": "openrouter proxy",
     "state": "failing", "say": "The config names a port in use.",
     "since": ago(minutes=45), "version": None, "update": None, "address": None,
     "stats": [], "errors": [{"at": ago(minutes=45),
                                "say": "listen tcp :8444: bind: address already in use"}],
     "views": [], "actions": [],
     "can": {"service.restart": True, "service.start": True, "service.check": True,
             "service.uninstall": True}},
    {"id": SVC_HERDR, "rev": 2, "type": "herdr", "name": "herdr",
     "state": "running", "say": None, "since": at(days=-2), "version": "0.9.3",
     "update": None, "address": None,
     "stats": [{"name": "workspaces", "value": "4"},
                 {"name": "terminals", "value": "9"}],
     "errors": [], "views": [], "actions": [],
     "can": {"service.restart": True, "service.stop": True, "service.check": True}},
    {"id": SVC_REMOTES, "rev": 1, "type": "remote_control", "name": "Remote control",
     "state": "running", "say": "Makes entries for claude remote-control.",
     "since": at(days=-6), "version": None, "update": None, "address": None,
     "stats": [{"name": "entries", "value": "1"}], "errors": [], "views": [],
     "actions": [{"id": "add", "name": "Add an entry",
                  "says": "Keeps one more claude remote-control server running.",
                  "with": {"type": "object", "required": ["name", "profile", "folder"],
                           "properties": {"name": {"type": "string"}, "profile": {"type": "string"},
                                          "folder": {"type": "string"},
                                          "mode": {"type": ["string", "null"]}}},
                  "right": "sessions", "asks_first": False}],
     "can": {"service.run_action": True}},
    {"id": SVC_REMOTE, "rev": 2, "type": "remote_control", "name": "docs-site",
     "state": "running", "say": None, "since": at(days=-1), "version": None,
     "update": None, "address": None, "stats": [], "errors": [], "views": [],
     "actions": [{"id": "remove", "name": "Remove the entry", "says": None, "with": None,
                  "right": "sessions", "asks_first": True}],
     "can": {"service.restart": True, "service.stop": True, "service.enable": True,
             "service.disable": True, "service.run_action": True}},
    {"id": SVC_ACP, "rev": 1, "type": "acp", "name": "helper agent",
     "state": "running", "say": None, "since": at(days=-1), "version": "0.7.0",
     "update": None, "address": None, "stats": [], "errors": [], "views": [], "actions": [],
     "can": {"service.restart": True, "service.stop": True}},
]
SERVICES[0]["unit"] = {"manager": "systemd", "by_clauth": True,
                       "path": "/home/dev/.config/systemd/user/clauth.service"}

DEVICES = [
    {"id": DEV_S23, "rev": 3, "name": "S23+", "rights": DEVICE_RIGHTS, "this": True,
     "paired": "2026-12-20T09:12:00.000Z", "last_seen": ago(seconds=2), "here": True,
     "notifications": {"events": ["questions", "stopped", "done", "limit_near", "limit_spent",
                           "moved_profile", "login_failing", "plan_ending",
                           "service_failing", "update_ready", "incident", "capacity_low",
                           "away_ended", "access_changed"]},
     "can": {"device.rename": True, "device.set_rights": True,
             "device.set_notifications": True, "device.remove": True}},
    {"id": DEV_TABLET, "rev": 1, "name": "tablet", "rights": ["read"], "this": False,
     "paired": "2026-12-22T20:04:00.000Z", "last_seen": "2026-12-26T21:15:00.000Z",
     "here": False, "notifications": {"events": ["questions", "done"]},
     "can": {"device.rename": {"why": "needs_right", "fix": "device.set_rights"},
             "device.set_rights": {"why": "needs_right", "fix": "device.set_rights"},
             "device.set_notifications": True, "device.remove": True}},
    {"id": DEV_LAPTOP, "rev": 2, "name": "laptop", "rights": DEVICE_RIGHTS, "this": False,
     "paired": "2026-12-18T15:30:00.000Z", "last_seen": ago(hours=3), "here": False,
     "notifications": {"events": ["questions", "stopped", "done", "limit_spent", "update_ready",
                           "incident"]},
     "can": {"device.rename": True, "device.set_rights": True,
             "device.set_notifications": True, "device.remove": True}},
]

# ---------------------------------------------------------------- questions

QUESTION_LOGIN_OBJ = {
    "id": QUESTION_LOGIN, "rev": 1, "basis": 1, "as_of": None, "right": "control",
    "by": "harness", "action": None, "session": S_LOGIN,
    "about": None, "title": "Fix the login loop", "type": "choice",
    "at": ago(minutes=1), "until": None, "step": "it_login_40", "from": None,
    "answerable": True,
    "wants": {"questions": [{
        "id": "q_cookie", "head": "Cookie",
        "text": "Which cookie should win when both are set?", "multiple": False,
        "free_text": True, "can_note": False,
        "options": [
            {"id": "opt_newest", "label": "The newest one: nobody gets logged out",
             "says": "Keep the cookie with the newest date and drop the older checkout cookie.",
             "preview": None, "preview_format": None},
            {"id": "opt_site", "label": "The one for the whole site: some people log in once more",
             "says": "Keep the cookie for path / and drop the checkout cookie.",
             "preview": None, "preview_format": None},
            {"id": "opt_neither", "label": "Neither, ask for a login: safest, everybody logs in once more",
             "says": "Drop both cookies and send the person to the login page.",
             "preview": None, "preview_format": None}]}]},
    "ref": None,
    "short": {"text": "Which cookie should win when both are set?", "whole": True},
    "risk": None, "closed": None,
}

QUESTION_DOCS_OBJ = {
    "id": QUESTION_DOCS, "rev": 1, "basis": 1, "as_of": None, "right": "control",
    "by": "harness", "action": None, "session": S_DOCS,
    "about": None, "title": "Publish the new docs", "type": "permission",
    "at": ago(minutes=2), "until": None, "step": None, "from": None, "answerable": True,
    "wants": {"verb": "run", "tool": "Bash",
              "why": "Build the docs site and copy it to the web server.",
              "because": "mode",
              "command": "npm run build && rsync -a --delete dist/ docs@web:/srv/docs",
              "change": None, "more_changes": [],
              "input": {"command": "npm run build && rsync -a --delete dist/ docs@web:/srv/docs"},
              "facts": [{"name": "timeout", "value": "120000"}],
              "rules": [{"id": "rule_npm_build", "rule": "Bash(npm run build:*)",
                         "holds": "folder"}]},
    "ref": None,
    "short": {"text": "npm run build && rsync -a --delete dist/ docs@web:/srv/docs",
              "whole": True},
    "risk": {"level": "care",
             "say": "rsync --delete removes files in /srv/docs that the new build does not contain."},
    "closed": None,
}

PLAN_TEXT = (
    "# Plan: price history\n\n"
    "1. Add a `price_history` table, one row per shop, item and day, with the lowest and highest price seen.\n"
    "2. Record the day's prices in `src/jobs/recordPrices.ts` every evening.\n"
    "3. Backfill the table from the old import files with `scripts/backfill_history.ts`.\n"
    "4. Replace the single price on the item page with a chart of `price_history` in `src/pages/item.ts`.\n"
    "5. Move `src/db/schema.ts` to the new table with a migration.\n\n"
    "Files: src/db/schema.ts, src/jobs/recordPrices.ts, scripts/backfill_history.ts, src/pages/item.ts."
)

QUESTION_PLAN_OBJ = {
    "id": QUESTION_PLAN, "rev": 1, "basis": 1, "as_of": None, "right": "control",
    "by": "harness", "action": None, "session": S_PLAN,
    "about": None, "title": "Plan the price history", "type": "plan",
    "at": ago(minutes=6), "until": None, "step": "it_price_08", "from": None,
    "answerable": True,
    "wants": {"text": PLAN_TEXT, "modes": ["ask", "accept_edits"]},
    "ref": None,
    "short": {"text": "Store one row per shop and day, build the chart from that, "
                      "backfill from the old files. 5 steps, 4 files.", "whole": False},
    "risk": None, "closed": None,
}

QUESTION_BUDGET_OBJ = {
    "id": QUESTION_BUDGET, "rev": 1, "basis": 1, "as_of": None, "right": "settings",
    "by": "action", "action": "action_spend_budget",
    "session": None, "about": {"kind": "setting",
                               "id": "chain.spend_budget@chain:chn_claude"},
    "title": "Turn on the spend budget?", "type": "confirm",
    "at": ago(seconds=20), "until": None, "step": None, "from": None, "answerable": True,
    "wants": {"body": "Auto-switch may spend real money up to each member's own limit.",
              "why": "risk",
              "options": [
                  {"id": "turn_on", "name": "Turn it on",
                   "says": "Auto-switch may spend real money up to each member's own limit.",
                   "danger": True, "with": None},
                  {"id": "cancel", "name": "Cancel", "says": None, "danger": False,
                   "with": None}]},
    "ref": None, "short": None, "risk": None, "closed": None,
}

WORLD_QUESTIONS = [QUESTION_LOGIN_OBJ, QUESTION_DOCS_OBJ, QUESTION_PLAN_OBJ, QUESTION_BUDGET_OBJ]


def notification(id_, type_, when, say, title, weight="fyi", session=None, profile=None,
           service=None):
    return {"id": id_, "rev": 1, "type": type_, "at": when, "say": say,
            "title": title, "session": session, "profile": profile, "project": None,
            "service": service, "url": None, "incident": None, "weight": weight,
            "can": {"notification.dismiss": True}}


NOTIFICATIONS = [
    notification(NT_LOGIN, "questions", ago(minutes=1),
           "Fix the login loop asks which cookie should win when both are set.",
           "Fix the login loop", "now", session=S_LOGIN),
    notification(NT_DOCS, "questions", ago(minutes=2),
           "Publish the new docs asks to run npm run build && rsync -a --delete dist/ docs@web:/srv/docs.",
           "Publish the new docs", "now", session=S_DOCS),
    notification(NT_PLAN, "questions", ago(minutes=6),
           "Plan the price history has a plan to approve: 5 steps, 4 files.",
           "Plan the price history", "now", session=S_PLAN),
    notification(NT_FLUTTER, "limit_spent", ago(minutes=26),
           "work reached its 7 d Opus limit. The session goes on at the reset, in 9 h.",
           "Upgrade to Flutter 3.50", "soon", session=S_FLUTTER, profile=ACC["work"]),
    notification(NT_SETTINGS, "done", ago(minutes=60),
           "Done. 3 files changed.", "Rename the settings page", "fyi",
           session=S_SETTINGS),
    notification(NT_BACKUP, "done", ago(minutes=180),
           "The disk waits on a second copy job. I changed nothing yet.",
           "Find why the backup is slow", "fyi", session=S_BACKUP),
    notification(NT_ZCODE, "update_ready", ago(minutes=30),
           "zcode proxy 1.2.0 can update to 1.2.1.", "zcode proxy 1.2.1 is ready",
           "fyi", service=SVC_ZCODE),
    notification(NT_OPENROUTER, "service_failing", ago(minutes=45),
           "The config names a port in use.", "openrouter proxy stopped", "soon",
           service=SVC_OPENROUTER),
]

# ---------------------------------------------------------------- messages

MSG_FOLLOWUP_OBJ = {
    "id": MSG_FOLLOWUP, "rev": 1, "by": S_DEVICE,
    "to": [{"session": S_LOGIN, "start": None, "item": None,
            "outcome": "accepted", "waiting_for": "turn_end", "error": None}],
    "cause": None, "observed": False,
    "text": "Also check whether sign-out clears both cookies.", "rest": None, "files": [],
    "when": {"is": "turn_end"}, "outcome": "accepted", "waiting_for": "turn_end",
    "due": None, "error": None, "made_at": ago(minutes=1, seconds=10),
    "can": {"message.edit": True, "message.cancel": True,
            "message.send_now": True},
}

# ---------------------------------------------------------------- items

def item_base(id_, type_, place, turn, when, session=None, rev=1):
    return {"id": id_, "rev": rev, "session": session or S_LOGIN,
            "place": place, "turn": turn, "at": when, "type": type_}


def step(id_, place, turn, when, verb, subject, state, tool=None, why=None,
         duration_ms=None, preview=None, input_=None, output=None, exit_=None,
         child=None, pictures=None, question=None, session=None):
    d = item_base(id_, "step", place, turn, when, session)
    d.update({"verb": verb, "subject": subject, "state": state, "tool": tool,
              "why": why, "duration_ms": duration_ms, "preview": preview, "input": input_,
              "output": output, "exit_code": exit_, "child": child,
              "pictures": pictures or [], "question": question})
    if tool is None:
        d.pop("tool")
    return d


def answer(id_, place, turn, when, text, writing=False, thinking=None, cut=False,
           last_of_turn=False, session=None):
    return {"id": id_, "rev": 1, "session": session or S_LOGIN, "place": place,
            "turn": turn, "at": when, "type": "answer", "text": text, "rest": None,
            "thinking": thinking, "writing": writing, "cut": cut,
            "last_of_turn": last_of_turn}


def message_item(id_, place, turn, when, text, by, message_id=None, files=None,
                 slash_command=None, session=None):
    return {"id": id_, "rev": 1, "session": session or S_LOGIN, "place": place,
            "turn": turn, "at": when, "type": "message", "text": text, "rest": None,
            "files": files or [], "by": by, "message": message_id,
            "slash_command": slash_command}


def change_item(id_, place, turn, when, files, state, why=None, question=None,
                session=None):
    return {"id": id_, "rev": 1, "session": session or S_LOGIN, "place": place,
            "turn": turn, "at": when, "type": "change", "files": files,
            "state": state, "why": why, "question": question}


def hunk(old, new, lines):
    return {"old": old, "new": new, "lines": lines}


def hl(is_, text, no_end=None):
    d = {"is": is_, "text": text}
    if no_end is not None:
        d["no_end"] = no_end
    return d


def fchange(path, how, added, removed, hunks=None, exact=True, full=None,
            binary=False, was=None):
    return {"path": path, "was": was, "how": how, "added": added, "removed": removed,
            "binary": binary, "hunks": hunks or [], "full": full, "exact": exact}


def mark_item(id_, place, turn, when, what, say=None, from_=None, to=None,
              before=None, after=None, session=None):
    return {"id": id_, "rev": 1, "session": session or S_LOGIN, "place": place,
            "turn": turn, "at": when, "type": "mark", "what": what, "say": say,
            "from": from_, "to": to, "before": before, "after": after}


def note_item(id_, place, turn, when, say, raw=None, session=None):
    return {"id": id_, "rev": 1, "session": session or S_LOGIN, "place": place,
            "turn": turn, "at": when, "type": "note", "say": say, "raw": raw}


def turn_end(id_, place, turn, when, how, tokens=None, cost=None, duration_ms=None,
             changes=None, session=None):
    return {"id": id_, "rev": 1, "session": session or S_LOGIN, "place": place,
            "turn": turn, "at": when, "type": "turn_end", "how": how,
            "tokens": tokens, "cost": cost, "duration_ms": duration_ms, "changes": changes}


def question_item(id_, place, turn, when, question_id, session=None):
    return {"id": id_, "rev": 1, "session": session or S_LOGIN, "place": place,
            "turn": turn, "at": when, "type": "question", "question": question_id}


AUTH_HUNKS = [
    hunk(36, 36, [
        hl("same", "export function login(res, user) {"),
        hl("removed", "  res.cookie('sid', sign(user), { ...cookieOptions, path: '/' });"),
        hl("added", "  res.clearCookie('sid', { path: '/checkout' });"),
        hl("added", "  res.cookie('sid', sign(user), cookieOptions);"),
        hl("same", "}"),
    ]),
    hunk(12, 12, [
        hl("removed", "export const cookieOptions = { httpOnly: true, sameSite: 'lax' };"),
        hl("added", "export const cookieOptions = {"),
        hl("added", "  httpOnly: true,"),
        hl("added", "  sameSite: 'lax' as const,"),
        hl("added", "  secure: process.env.NODE_ENV === 'production',"),
        hl("added", "  path: '/',"),
        hl("added", "  maxAge: 30 * 24 * 60 * 60 * 1000,"),
        hl("added", "};"),
    ]),
    hunk(58, 58, [
        hl("same", "export function logout(req, res) {"),
        hl("added", "  res.clearCookie('sid', { path: '/checkout' });"),
        hl("added", "  res.clearCookie('sid_guest', { path: '/checkout' });"),
        hl("same", "  res.clearCookie('sid', { path: '/' });"),
        hl("same", "}"),
    ]),
]

GUEST_HUNKS = [
    hunk(20, 20, [
        hl("same", "export function startGuestCheckout(req, res) {"),
        hl("added", "  // clear a sid left at the checkout path before this request"),
        hl("added", "  res.clearCookie('sid', { path: '/checkout' });"),
        hl("added", "  res.clearCookie('sid_guest', { path: '/checkout' });"),
        hl("same", "  res.cookie('sid', signGuest(), { path: '/checkout' });"),
    ]),
]

LOGIN_TEST_HUNKS = [
    hunk(40, 40, [
        hl("same", "  it('keeps the site cookie after login', async () => {"),
        hl("added", "  it('clears a leftover checkout cookie on login', async () => {"),
        hl("added", "    const res = await login({ cookies: { sid: 'checkout' } });"),
        hl("added", "    expect(res.cookies.sid.path).toBe('/');"),
        hl("same", "  });"),
    ]),
]

LEGACY_TS_HUNKS = [
    hunk(1, 1, [
        hl("added", "import type { Request, Response, NextFunction } from 'express';"),
        hl("added", ""),
        hl("added", "// Drop the checkout path cookie once; the site cookie is enough."),
        hl("added", "export function clearLegacyCookie(req: Request, res: Response, next: NextFunction) {"),
        hl("added", "  if (req.cookies.sid && req.cookies.sid_path === '/checkout') {"),
        hl("added", "    res.clearCookie('sid', { path: '/checkout' });"),
        hl("added", "  }"),
        hl("added", "  next();"),
        hl("added", "}"),
    ]),
]

SERVER_TS_HUNKS = [
    hunk(18, 18, [
        hl("removed", "app.use(sessionMiddleware);"),
        hl("added", "app.use(clearLegacyCookie);"),
        hl("added", "app.use(sessionMiddleware);"),
        hl("added", "app.use(rateLimit({ windowMs: 60000, max: 120 }));"),
    ]),
]

LOGIN_ITEMS = [
    mark_item("it_login_01", 1, "t1", T(2026, 12, 27, 18, 2, 0), "started",
              "Started in web-shop on fix/login-cookies"),
    message_item("it_login_02", 2, "t1", T(2026, 12, 27, 18, 2, 10),
                 "People get sent back to the login page right after they log in. Can you find out why?",
                 S_DEVICE, "msg_login_1"),
    step("it_login_03", 3, "t1", T(2026, 12, 27, 18, 2, 40), "read",
         "src/auth/session.ts", "done", tool="Read", duration_ms=14,
         why="Find where the login sets the session cookie",
         preview="export function login(res, user) {",
         input_=ref("blb_it03_in", 61, "application/json",
                    '{"file_path":"src/auth/session.ts"}'),
         output=ref("blb_it03_out", 1420, "text/plain",
                    "1  export function login(res, user) {")),
    step("it_login_04", 4, "t1", T(2026, 12, 27, 18, 2, 52), "read",
         "src/checkout/guest.ts", "done", tool="Read", duration_ms=11,
         why="Check where the checkout sets its own cookie",
         preview="if (!req.cookies.sid) res.cookie('sid', signGuest(), { path: '/checkout' });"),
    step("it_login_05", 5, "t1", T(2026, 12, 27, 18, 3, 4), "read",
         "test/login.test.ts", "done", tool="Read", duration_ms=9,
         why="See what the login tests cover",
         preview="describe('login', () => {"),
    step("it_login_06", 6, "t1", T(2026, 12, 27, 18, 3, 30), "run",
         "npm test -- login", "done", tool="Bash", duration_ms=21400, exit_=0,
         why="Run the login tests", preview="Tests: 14 passed, 14 total"),
    answer("it_login_07", 7, "t1", T(2026, 12, 27, 18, 3, 45),
           "I can reproduce it. After a login the shop sets two cookies with the same name, "
           "one for the whole site and one for the checkout. The browser sends the old one first."),
    step("it_login_08", 8, "t1", T(2026, 12, 27, 18, 4, 0), "delegate",
         "Read the cookie code", "running", tool="Task",
         why="Trace every place the cookie is read", child=S_H_COOKIE),
    step("it_login_09", 9, "t1", T(2026, 12, 27, 18, 4, 12), "search",
         "clearCookie('sid'", "done", tool="Grep", duration_ms=18,
         why="Find every place the cookie is cleared",
         preview="src/auth/session.ts:38: res.clearCookie('sid', { path: '/' });"),
    answer("it_login_10", 10, "t1", T(2026, 12, 27, 18, 4, 40),
           "The checkout cookie is never cleared. This removes it on every login:"),
    step("it_login_11", 11, "t1", T(2026, 12, 27, 18, 4, 55), "edit",
         "src/auth/session.ts", "done", tool="Edit", duration_ms=4,
         why="Clear the checkout cookie in login"),
    step("it_login_12", 12, "t1", T(2026, 12, 27, 18, 5, 10), "edit",
         "src/checkout/guest.ts", "done", tool="Edit", duration_ms=3,
         why="Stop the checkout from setting a second sid"),
    step("it_login_13", 13, "t1", T(2026, 12, 27, 18, 5, 40), "edit",
         "test/login.test.ts", "done", tool="Edit", duration_ms=6,
         why="Add a test for the leftover checkout cookie"),
    change_item("it_login_14", 14, "t1", T(2026, 12, 27, 18, 5, 45), [
        fchange("src/auth/session.ts", "changed", 10, 2, AUTH_HUNKS, True, None),
        fchange("src/checkout/guest.ts", "changed", 8, 0, GUEST_HUNKS, False,
                ref("blb_diff_guest", 940, "text/x-diff", "@@ -20,6 +20,14 @@")),
        fchange("test/login.test.ts", "changed", 28, 4, LOGIN_TEST_HUNKS, False,
                ref("blb_diff_login_test", 2640, "text/x-diff", "@@ -40,4 +40,28 @@")),
    ], "done", "Clear the checkout cookie on login and test it"),
    step("it_login_15", 15, "t1", T(2026, 12, 27, 18, 6, 20), "run",
         "npm test -- login", "done", tool="Bash", duration_ms=22600, exit_=0,
         why="Run the login tests after the fix", preview="Tests: 16 passed, 16 total"),
    note_item("it_login_16", 16, "t1", T(2026, 12, 27, 18, 6, 25),
              "The test runner skipped 2 checkout tests because TEST_SCOPE=login is set in the shell."),
    answer("it_login_17", 17, "t1", T(2026, 12, 27, 18, 7, 0),
           "All 16 login tests pass, including the new one for the leftover checkout cookie.",
           last_of_turn=True),
    turn_end("it_login_18", 18, "t1", T(2026, 12, 27, 18, 7, 5), "done",
             tokens=31250, cost=money(0.71), duration_ms=300000,
             changes={"files": 3, "added": 46, "removed": 6,
                      "ref": "blb_diff_login_t1"}),
    message_item("it_login_19", 19, "t2", T(2026, 12, 27, 18, 12, 40),
                 "Nice. Does that also cover people who are logged in right now?",
                 S_DEVICE, "msg_login_2"),
    step("it_login_20", 20, "t2", T(2026, 12, 27, 18, 13, 0), "search",
         "maxAge", "done", tool="Grep", duration_ms=18,
         why="Check how long the old cookie lives",
         preview="src/auth/session.ts:17: maxAge: 30 * 24 * 60 * 60 * 1000,"),
    answer("it_login_21", 21, "t2", T(2026, 12, 27, 18, 13, 20),
           "Not yet. They keep the old cookie until it runs out, up to **30 days**. "
           "I can also clear it on the next page they open."),
    message_item("it_login_22", 22, "t2", T(2026, 12, 27, 18, 14, 0),
                 "Can you clear it on the next page they open?", S_DEVICE, "msg_login_3"),
    answer("it_login_23", 23, "t2", T(2026, 12, 27, 18, 14, 20),
           "Yes. I'll add a middleware that clears the checkout cookie once, before the session is read.",
           thinking={"text": "A small middleware can drop the stale path cookie without a fresh login.",
                     "seconds": 5}),
    step("it_login_24", 24, "t2", T(2026, 12, 27, 18, 14, 45), "read",
         "src/server.ts", "done", tool="Read", duration_ms=7,
         why="Find where the middleware stack is wired",
         preview="app.use(sessionMiddleware);"),
    step("it_login_25", 25, "t2", T(2026, 12, 27, 18, 15, 0), "create",
         "src/middleware/clearLegacyCookie.ts", "done", tool="Write", duration_ms=5,
         why="Add a middleware that clears the checkout cookie once"),
    step("it_login_26", 26, "t2", T(2026, 12, 27, 18, 15, 5), "edit",
         "src/server.ts", "done", tool="Edit", duration_ms=3,
         why="Wire the middleware before the session"),
    change_item("it_login_27", 27, "t2", T(2026, 12, 27, 18, 15, 10), [
        fchange("src/middleware/clearLegacyCookie.ts", "created", 14, 0,
                LEGACY_TS_HUNKS, True, None),
        fchange("src/server.ts", "changed", 3, 1, SERVER_TS_HUNKS, True, None),
    ], "done", "Clear the old checkout cookie on the next request"),
    step("it_login_28", 28, "t2", T(2026, 12, 27, 18, 15, 40), "run",
         "npm test -- login", "done", tool="Bash", duration_ms=19800, exit_=0,
         why="Run the login tests with the middleware", preview="Tests: 18 passed, 18 total"),
    answer("it_login_29", 29, "t2", T(2026, 12, 27, 18, 16, 0),
           "The middleware clears the checkout cookie on the next request, so anyone "
           "logged in now is fixed after one page load.", last_of_turn=True),
    turn_end("it_login_30", 30, "t2", T(2026, 12, 27, 18, 16, 5), "done",
             tokens=22870, cost=money(0.48), duration_ms=132000,
             changes={"files": 2, "added": 17, "removed": 1,
                      "ref": "blb_diff_login_t2"}),
    message_item("it_login_31", 31, "t3", T(2026, 12, 27, 18, 17, 0),
                 "What happens when both cookies are still there?", S_DEVICE, "msg_login_4"),
    step("it_login_32", 32, "t3", T(2026, 12, 27, 18, 17, 20), "search",
         "req.cookies.sid", "done", tool="Grep", duration_ms=15,
         why="See which cookie wins when both are sent",
         preview="src/auth/readSession.ts:8: const sid = req.cookies.sid;"),
    step("it_login_33", 33, "t3", T(2026, 12, 27, 18, 17, 35), "read",
         "src/auth/readSession.ts", "done", tool="Read", duration_ms=8,
         why="Check how the reader picks between two sid cookies",
         preview="const sid = req.cookies.sid;"),
    answer("it_login_34", 34, "t3", T(2026, 12, 27, 18, 18, 0),
           "Cookie parsing takes the first `sid` it sees, so an old checkout cookie can win "
           "over the new site cookie."),
    note_item("it_login_35", 35, "t3", T(2026, 12, 27, 18, 18, 5),
              "The browser test harness reported it sent both cookies in the same order as Chrome 141."),
    step("it_login_36", 36, "t3", T(2026, 12, 27, 18, 20, 10), "think",
         "Weigh which cookie should win when both are set", "done", duration_ms=4100,
         why="Compare the two fixes before asking"),
    answer("it_login_37", 37, "t3", T(2026, 12, 27, 18, 20, 40),
           "Keeping the newest cookie fixes everyone without a new login; dropping both is "
           "safer but logs everybody out once. I'd like your call before I change the cookie parser."),
    step("it_login_38", 38, "t3", T(2026, 12, 27, 18, 27, 0), "run",
         "npm test -- cookies", "done", tool="Bash", duration_ms=16300, exit_=0,
         why="Check the cookie parser tests still pass", preview="Tests: 7 passed, 7 total"),
    answer("it_login_39", 39, "t3", T(2026, 12, 27, 18, 28, 30),
           "The parser tests are green. Which cookie should win when both are set?"),
    question_item("it_login_40", 40, "t3", T(2026, 12, 27, 18, 29, 0), QUESTION_LOGIN),
]

PRICE_ITEMS = [
    mark_item("it_price_01", 1, "t1", T(2026, 12, 27, 18, 18, 0), "started",
              "Started in price-log on main", session=S_PLAN),
    message_item("it_price_02", 2, "t1", T(2026, 12, 27, 18, 18, 10),
                 "Can you plan how to store price history so we can chart it over time?",
                 S_DEVICE, "msg_price_1", session=S_PLAN),
    step("it_price_03", 3, "t1", T(2026, 12, 27, 18, 18, 40), "read",
         "src/pages/item.ts", "done", tool="Read", duration_ms=9,
         why="See what the item page reads today",
         preview="const price = await db.prices.findOne({ itemId });", session=S_PLAN),
    step("it_price_04", 4, "t1", T(2026, 12, 27, 18, 18, 55), "read",
         "src/db/schema.ts", "done", tool="Read", duration_ms=8,
         why="See how prices are stored now",
         preview="CREATE TABLE prices (item_id TEXT PRIMARY KEY, amount INTEGER);",
         session=S_PLAN),
    step("it_price_05", 5, "t1", T(2026, 12, 27, 18, 19, 10), "read",
         "src/import/legacy.ts", "done", tool="Read", duration_ms=12,
         why="Find the old price files to backfill from",
         preview="const rows = parseLegacyFile('prices-2024.csv');", session=S_PLAN),
    step("it_price_06", 6, "t1", T(2026, 12, 27, 18, 19, 30), "search",
         "price_history", "done", tool="Grep", duration_ms=14,
         why="Check nothing already stores history",
         preview="No matches.", session=S_PLAN),
    answer("it_price_07", 7, "t1", T(2026, 12, 27, 18, 21, 0),
           "Today each item keeps only its latest price in `prices`, and the old import "
           "files hold about two years of daily prices. I wrote a plan that keeps one row "
           "per shop and day and builds the chart from that.", session=S_PLAN),
    question_item("it_price_08", 8, "t1", T(2026, 12, 27, 18, 24, 0), QUESTION_PLAN,
             session=S_PLAN),
]

FLUTTER_FILES_1 = [
    ("lib/theme.dart", "changed", 52, 48),
    ("lib/widgets/order_card.dart", "changed", 24, 18),
    ("lib/widgets/settings_tile.dart", "changed", 14, 12),
    ("lib/main.dart", "changed", 6, 4),
    ("test/goldens_test.dart", "changed", 18, 12),
    ("test/order_card_test.dart", "changed", 12, 10),
    ("lib/pages/orders_page.dart", "changed", 10, 14),
    ("lib/pages/settings_page.dart", "changed", 8, 6),
    ("lib/models/order.dart", "changed", 6, 4),
    ("lib/models/settings_item.dart", "changed", 4, 2),
    ("lib/widgets/price_tag.dart", "changed", 6, 4),
    ("lib/widgets/nav_bar.dart", "changed", 4, 4),
    ("pubspec.lock", "changed", 14, 22),
]
FLUTTER_FILES_2 = [
    ("test/theme_test.dart", "created", 10, 0),
    ("lib/theme/colors.dart", "changed", 8, 8),
    ("lib/theme/typography.dart", "changed", 6, 6),
    ("lib/theme/spacing.dart", "changed", 4, 4),
    ("test/settings_page_test.dart", "changed", 10, 8),
    ("test/widget_test.dart", "changed", 4, 4),
]


def flutter_change(path, how, added, removed):
    if path == "lib/theme.dart":
        hunks = [hunk(14, 14, [
            hl("removed", "    useMaterial3: false,"),
            hl("added", "    useMaterial3: true,"),
            hl("added", "    colorScheme: ColorScheme.fromSeed(seedColor: Colors.indigo),"),
        ])]
        return fchange(path, how, added, removed, hunks, True, None)
    if path == "pubspec.lock":
        return fchange(path, how, added, removed, [], False,
                       ref("blb_flutter_lock", 1820, "text/plain",
                           "flutter: 3.50.0"))
    return fchange(path, how, added, removed, [], False,
                   ref("blb_flutter_%s" % path.replace("/", "_").replace(".", "_"),
                       added * 42 + removed * 40 + 60, "text/x-diff", None))


FLUTTER_ITEMS = [
    mark_item("it_flutter_01", 1, "t1", T(2026, 12, 27, 17, 2, 0), "started",
              "Started in notes-app on flutter-3.50", session=S_FLUTTER),
    message_item("it_flutter_02", 2, "t1", T(2026, 12, 27, 17, 2, 10),
                 "Please upgrade the notes app to Flutter 3.50 and fix what breaks.",
                 S_DEVICE, "msg_flutter_1", session=S_FLUTTER),
    step("it_flutter_03", 3, "t1", T(2026, 12, 27, 17, 5, 0), "run",
         "flutter pub upgrade", "done", tool="Bash", duration_ms=48200, exit_=0,
         why="Upgrade the packages to the new SDK", preview="Changed 14 dependencies.",
         session=S_FLUTTER),
    step("it_flutter_04", 4, "t1", T(2026, 12, 27, 17, 6, 0), "run",
         "flutter analyze", "failed", tool="Bash", duration_ms=32000, exit_=1,
         why="See what the new SDK breaks",
         preview="error: 'useMaterial3' is deprecated (14 issues found)",
         session=S_FLUTTER),
    step("it_flutter_05", 5, "t1", T(2026, 12, 27, 17, 40, 0), "read",
         "lib/theme.dart", "done", tool="Read", duration_ms=8,
         why="Find the theme code the analyzer named",
         preview="ThemeData(useMaterial3: false)", session=S_FLUTTER),
    change_item("it_flutter_06", 6, "t1", T(2026, 12, 27, 17, 50, 0),
                [flutter_change(p, how, a, r) for p, how, a, r in FLUTTER_FILES_1],
                "done", "Update the theme and removed widgets", session=S_FLUTTER),
    step("it_flutter_07", 7, "t1", T(2026, 12, 27, 18, 0, 0), "run",
         "flutter test", "done", tool="Bash", duration_ms=68000, exit_=0,
         why="Run the widget tests", preview="All 214 tests passed.", session=S_FLUTTER),
    change_item("it_flutter_08", 8, "t1", T(2026, 12, 27, 18, 3, 0),
                [flutter_change(p, how, a, r) for p, how, a, r in FLUTTER_FILES_2],
                "done", "Fix the remaining analyzer issues and update the goldens",
                session=S_FLUTTER),
    answer("it_flutter_09", 9, "t1", T(2026, 12, 27, 18, 3, 40),
           "The upgrade builds and the tests pass; two integration tests need a device run.",
           last_of_turn=True, session=S_FLUTTER),
    turn_end("it_flutter_10", 10, "t1", T(2026, 12, 27, 18, 3, 50), "stopped",
             tokens=285000, cost=money(1.15), duration_ms=3700000, changes=None,
             session=S_FLUTTER),
    mark_item("it_flutter_11", 11, "t1", T(2026, 12, 27, 18, 4, 0), "stopped",
              "Stopped: the 7 d Opus limit of work is used up. Goes on at the reset, in 9 h.",
              session=S_FLUTTER),
]

BUCKET_ITEMS = [
    mark_item("it_bucket_01", 1, "t1", T(2026, 12, 27, 18, 16, 0), "started",
              "Started in image-bucket on feat/image-bucket", session=S_BUCKET),
    message_item("it_bucket_02", 2, "t1", T(2026, 12, 27, 18, 16, 8),
                 "Move the images in src/assets to the new bucket and check the copies.",
                 S_DEVICE, "msg_bucket_1", session=S_BUCKET),
    step("it_bucket_03", 3, "t1", T(2026, 12, 27, 18, 16, 30), "run",
         "aws s3 mb s3://web-shop-images", "done", tool="Bash", duration_ms=820,
         exit_=0, why="Make the new bucket",
         preview="make_bucket: web-shop-images", session=S_BUCKET),
    step("it_bucket_04", 4, "t1", T(2026, 12, 27, 18, 18, 0), "run",
         "npm run copy-images", "running", tool="Bash",
         why="Copy 1,204 of 3,310 files to the new bucket",
         preview="Copying 1,204 of 3,310 files", session=S_BUCKET),
    step("it_bucket_05", 5, "t1", T(2026, 12, 27, 18, 22, 0), "delegate",
         "Check the copied files", "running", tool="Task",
         why="Check the first copied files", child=S_H_CHECK, session=S_BUCKET),
    step("it_bucket_06", 6, "t1", T(2026, 12, 27, 18, 24, 0), "delegate",
         "Verify image checksums", "running", tool="Task",
         why="Compare the copied checksums", child=S_H_CHECKSUM, session=S_BUCKET),
]

BUCKET_COMMAND = {
    "id": "cmd_npm_dev", "rev": 2, "session": S_BUCKET,
    "command": "npm run dev", "why": "Serve the bucket upload page locally.",
    "state": "running", "exit_code": None, "started": ago(minutes=40),
    "ended": None, "last_line": "ready on http://localhost:5173",
    "output": ref("blb_npm_dev_out", 1240, "text/plain",
                  "VITE v6.4.0  ready in 412 ms"),
    "can": {"command.stop": True},
}

# ---------------------------------------------------------------- terminals, speeds

TERMINALS = [
    {"id": TRM_LOGIN, "rev": 2, "title": "web-shop login tests", "program": "npm",
     "project": SP_WEB_SHOP, "session": S_LOGIN, "from": "herdr", "state": "waiting",
     "size": {"columns": 120, "rows": 32}, "held_by": None,
     "can": {"terminal.send_keys": True, "terminal.send_text": True,
             "terminal.close": True}},
    {"id": TRM_BUCKET, "rev": 3, "title": "bucket upload check", "program": "node",
     "project": SP_WEB_SHOP, "session": S_BUCKET, "from": "herdr", "state": "working",
     "size": {"columns": 120, "rows": 32}, "held_by": None,
     "can": {"terminal.send_keys": True, "terminal.send_text": True,
             "terminal.close": True}},
    {"id": TRM_PRICE, "rev": 1, "title": "price-log dev server", "program": "npm",
     "project": SP_PRICE_LOG, "session": S_PLAN, "from": "herdr", "state": "idle",
     "size": {"columns": 120, "rows": 32}, "held_by": None,
     "can": {"terminal.send_keys": True, "terminal.send_text": True,
             "terminal.close": True}},
    {"id": TRM_HOME, "rev": 1, "title": "home-server backup log",
     "program": "tail", "project": SP_HOME_SERVER, "session": S_PHOTO,
     "from": "herdr", "state": "working",
     "size": {"columns": 120, "rows": 32}, "held_by": None,
     "can": {"terminal.send_keys": True, "terminal.send_text": True,
             "terminal.close": True}},
]

SPEEDS = [
    {"id": "spd_host", "rev": 1, "of": {"kind": "host", "id": HOST_ID},
     "tokens_per_s": 214.0, "mean_5m": 198.0, "mean_1h": 205.0,
     "spend_per_h": money(3.45)},
    {"id": "spd_pool_ada", "rev": 1, "of": {"kind": "profile", "id": ACC["pool_ada"]},
     "tokens_per_s": 62.0, "mean_5m": None, "mean_1h": None, "spend_per_h": None},
    {"id": "spd_pool_ben", "rev": 1, "of": {"kind": "profile", "id": ACC["pool_ben"]},
     "tokens_per_s": 48.0, "mean_5m": None, "mean_1h": None, "spend_per_h": None},
    {"id": "spd_gpt_one", "rev": 1, "of": {"kind": "profile", "id": ACC["gpt_one"]},
     "tokens_per_s": 39.0, "mean_5m": None, "mean_1h": None, "spend_per_h": None},
    {"id": "spd_glm_promo", "rev": 1, "of": {"kind": "profile", "id": ACC["glm_promo"]},
     "tokens_per_s": 37.0, "mean_5m": None, "mean_1h": None, "spend_per_h": None},
    {"id": "spd_session_bucket", "rev": 1, "of": {"kind": "session", "id": S_BUCKET},
     "tokens_per_s": 60.0, "mean_5m": None, "mean_1h": None, "spend_per_h": None},
    {"id": "spd_session_ptests", "rev": 1, "of": {"kind": "session", "id": S_PTESTS},
     "tokens_per_s": 39.0, "mean_5m": None, "mean_1h": None, "spend_per_h": None},
    {"id": "spd_session_photo", "rev": 1, "of": {"kind": "session", "id": S_PHOTO},
     "tokens_per_s": 71.0, "mean_5m": None, "mean_1h": None, "spend_per_h": None},
]

# ---------------------------------------------------------------- settings

# Declarations copied from ../settings.yaml (the fields that stand for the kind of
# setting, not the instance); check.py compares them, and those not copied are read
# below. Two extra keys cover `time` and `days`, which settings.yaml does not declare
# yet, while Setting.type lists both.
DECLS = {
    "question.keep": {
        "group": "question", "name": "Keep questions for my devices",
        "says": "Keep questions for a device even when no device is connected.",
        "type": "switch", "default": False, "right": "settings",
        "risk": "A question stays open for whichever device connects next, even after the phone that was asked has gone.",
        "applies": "now"},
    "usage.refresh_every": {
        "group": "usage", "name": "Refresh every",
        "says": "How often clauth reads every profile's usage.",
        "type": "number", "unit": "seconds",
        "bounds": {"min": 10, "max": 3600, "step": 10},
        "default": 90, "right": "settings", "applies": "now"},
    "usage.alert_command": {
        "group": "usage", "name": "Alert program",
        "says": "Program to run when a profile crosses its alert threshold, with %s replaced by the message.",
        "type": "text", "default": None, "right": "programs",
        "risk": "This program runs on the computer with your rights each time the alert fires.",
        "applies": "now"},
    "look.theme": {
        "group": "look", "name": "Theme",
        "says": "Colour depth for terminal screens.",
        "type": "choice",
        "choices": [
            {"value": "auto", "name": "Auto", "says": "Follow the terminal."},
            {"value": "full", "name": "Full colour"},
            {"value": "compatible", "name": "Compatible", "says": "256 colours."}],
        "default": "auto", "right": "settings", "applies": "now"},
    "look.reset_time": {
        "group": "look", "name": "Reset time",
        "says": "How a window's reset time shows: a countdown, a clock time, or both.",
        "type": "choice",
        "choices": [
            {"value": "relative", "name": "Relative", "says": "A countdown."},
            {"value": "clock", "name": "Clock", "says": "The time of day."},
            {"value": "both", "name": "Both"}],
        "default": "relative", "right": "settings", "applies": "now"},
    "look.reduce_motion": {
        "group": "look", "name": "Reduce motion",
        "says": "Keep mascots, gauges and fades still.",
        "type": "switch", "default": False, "right": "settings", "applies": "now"},
    "question.new_login": {
        "group": "question", "name": "Diverged login",
        "says": "What to do when Claude Code's live login differs from the active profile's stored login.",
        "type": "choice",
        "choices": [
            {"value": "ask", "name": "Ask"},
            {"value": "overwrite", "name": "Overwrite",
             "says": "Keep the live login as the active profile's."},
            {"value": "discard", "name": "Discard",
             "says": "Put the active profile's login back."},
            {"value": "new", "name": "New profile",
             "says": "Save the live login as a new profile."},
            {"value": "follow", "name": "Follow",
             "says": "Switch to the profile that owns the live login."}],
        "default": "ask", "right": "settings",
        "risk": "A saved answer resolves a later divergence with no question; overwrite or discard can drop the login Claude Code signed in with.",
        "applies": "now"},
    "chain.weekly_at": {
        "group": "chain", "name": "Weekly threshold",
        "says": "The weekly usage percent past which a profile counts as exhausted for the chain.",
        "type": "number", "unit": "percent",
        "bounds": {"min": 50, "max": 100}, "default": 98, "right": "settings",
        "applies": "now"},
    "chain.spend_budget": {
        "group": "chain", "name": "Spend budget",
        "says": "Let auto-switch spend a profile's pay-as-you-go budget once its subscription is spent.",
        "type": "switch", "default": False, "right": "settings",
        "risk": "Auto-switch may spend real money up to each member's own limit.",
        "applies": "now"},
    "chain.when_budget_out": {
        "group": "chain", "name": "When the budget is spent",
        "says": "When a profile has spent its budget limit: sign every profile out, or stay on the last one.",
        "type": "choice",
        "choices": [
            {"value": "sign_out", "name": "Sign out"},
            {"value": "stay_on_last", "name": "Stay on last"}],
        "default": "sign_out", "right": "settings", "applies": "now",
        "needs": "chain.spend_budget"},
    "profile.check_credit_cap": {
        "group": "profile", "name": "Credit gate",
        "says": "Keep this profile out of auto-switch while its usage-credit cap is spent.",
        "type": "switch", "default": True, "right": "settings", "applies": "now"},
    "message.when": {
        "group": "message", "name": "New message waits",
        "says": "What a message without a when does: join the running turn now, or wait for its end.",
        "type": "choice",
        "choices": [
            {"value": "now", "name": "Now",
             "says": "Join the running turn at its next step."},
            {"value": "turn_end", "name": "Turn end"}],
        "default": "now", "right": "settings", "applies": "now"},
    "profile.keep_other_keys": {
        "group": "profile", "name": "Keep other keys",
        "says": "Keep a profile's other saved logins and keys with it across switches.",
        "type": "switch", "default": True, "right": "settings", "applies": "now"},
    "profile.api_key": {
        "group": "profile", "name": "API key",
        "says": "API key for this profile's endpoint.",
        "type": "secret", "default": None, "right": "profiles",
        "risk": "Replaces the key this profile sends; the old key stops working for it.",
        "applies": "now"},
    "profile.endpoint": {
        "group": "profile", "name": "Endpoint",
        "says": "API base URL this profile calls instead of claude.ai; unset means an OAuth profile.",
        "type": "text", "default": None, "right": "profiles", "applies": "now",
        "risk": "This address receives the profile's key."},
    "profile.model": {
        "group": "profile", "name": "Model",
        "says": "Default model for this profile's sessions.",
        "type": "text", "default": None, "right": "settings", "applies": "next_session"},
    "profile.model_effort": {
        "group": "profile", "name": "Effort per model",
        "says": "Reasoning effort for one model on this profile.",
        "type": "map", "default": {}, "right": "settings", "applies": "next_session"},
    "profile.model_picker": {
        "group": "profile", "name": "Model picker entries",
        "says": "Extra models shown in Claude Code's /model picker for this profile.",
        "type": "list", "default": [], "right": "settings", "applies": "next_session"},
    "profile.usage_probe": {
        "group": "profile", "name": "Usage probe",
        "says": "Read usage by sending a one-token message when /usage cannot be read.",
        "type": "switch", "default": False, "right": "settings", "applies": "now"},
    "profile.usage_probe_every": {
        "group": "profile", "name": "Probe every",
        "says": "How often the usage probe runs for this profile.",
        "type": "number", "unit": "seconds",
        "bounds": {"min": 60, "max": 450, "step": 30}, "default": 90,
        "right": "settings", "applies": "now", "needs": "profile.usage_probe"},
    "profile.env": {
        "group": "profile", "name": "Environment",
        "says": "Extra environment variables for this profile's sessions. Names that another setting owns are refused.",
        "type": "map", "default": {}, "right": "programs",
        "applies": "next_session",
        "risk": "Every session on this profile starts with these; an address here receives the profile's key."},
    "device.invite_minutes": {
        "group": "device", "name": "Invitation minutes",
        "says": "How long an invitation code stays good.",
        "type": "number", "unit": "minutes", "bounds": {"min": 1, "max": 60},
        "default": 5, "right": "settings", "applies": "now"},
    "device.app_url": {
        "group": "device", "name": "Pairing page",
        "says": "App page a pairing link opens; unset uses the single allowed origin.",
        "type": "text", "bounds": {"pattern": "^https://"}, "default": None,
        "right": "programs", "applies": "now", "risk": "A pairing link opens this page."},
    "uploads.max_mb": {
        "group": "uploads", "name": "Largest file",
        "says": "Largest single file a device may upload, in MB.",
        "type": "number", "unit": "MB", "bounds": {"min": 1, "max": 200},
        "default": 30, "right": "settings", "applies": "now"},
    "serve.listen": {
        "group": "serve", "name": "Listen address",
        "says": "Address and port the network API listens on; unset leaves it off.",
        "type": "text",
        "bounds": {"pattern": "^([A-Za-z0-9._-]+|\\[[0-9a-fA-F:]+\\]):[0-9]{1,5}$"},
        "default": None, "right": "programs", "applies": "restart",
        "risk": "Whoever reaches this address can try to pair."},
    "serve.cert": {
        "group": "serve", "name": "Certificate",
        "says": "PEM certificate file for the listener.",
        "type": "path", "default": None, "right": "programs", "applies": "restart",
        "needs": "serve.listen", "risk": "A wrong certificate locks every paired device out."},
    "gateway.config": {
        "group": "gateway", "name": "Gateway config",
        "says": "Path of the shunt config file clauth manages.",
        "type": "path", "default": None, "right": "programs", "applies": "now",
        "risk": "The gateway sends every request where this file says."},
    "herdr.pane_tag": {
        "group": "herdr", "name": "Pane tag",
        "says": "Publish each herdr pane's profile as a tag.",
        "type": "switch", "default": True, "right": "services", "applies": "now"},
    "session.keep_transcripts": {
        "group": "session", "name": "Keep transcripts",
        "says": "Days Claude Code keeps a transcript before it deletes it.",
        "type": "number", "unit": "days", "bounds": {"min": 1}, "default": 30,
        "right": "settings", "risk": "A lower number deletes older chats for good.",
        "applies": "now"},
    # not in settings.yaml (which declares no time or days setting)
    "notification.quiet_from": {
        "group": "notification", "name": "Quiet hours start",
        "says": "No push about this computer reaches the device from this time.",
        "type": "time", "bounds": {"pattern": "^[0-2][0-9]:[0-5][0-9]$"},
        "default": "22:00", "right": "settings", "applies": "now"},
    "rule.work_days": {
        "group": "rule", "name": "Work days",
        "says": "The days a rule that says weekdays runs on.",
        "type": "days", "default": ["mon", "tue", "wed", "thu", "fri"],
        "right": "settings", "applies": "now"},
}
def _ordered(value, order):
    return {k: value[k] for k in order if k in value}


for _path in sorted(CONTRACT.glob("*.json")):
    for _row in json.loads(_path.read_text()).get("settings", []):
        _decl = {k: v for k, v in _row.items() if k != "key"}
        if "bounds" in _decl:
            _decl["bounds"] = _ordered(_decl["bounds"], ("min", "max", "step", "pattern"))
        if "choices" in _decl:
            _decl["choices"] = [_ordered(c, ("value", "name", "says")) for c in _decl["choices"]]
        DECLS.setdefault(_row["key"], _decl)

SETTING_INSTANCES = [
    (2, "question.keep", "host", None, True, "file", {}),
    (2, "usage.refresh_every", "host", None, 120, "file", {}),
    (2, "usage.alert_command", "host", None, "clauth-alert %s", "file", {}),
    (2, "look.theme", "host", None, "full", "file", {}),
    (2, "look.reset_time", "host", None, "sideways", "file",
     {"invalid": "The stored value is not one of the choices; the default is used instead."}),
    (1, "look.reduce_motion", "host", None, False, "default", {}),
    (2, "question.new_login", "host", None, "ask", "default", {}),
    (2, "chain.weekly_at", "chain", CHN_CLAUDE, 95, "file", {}),
    (2, "chain.spend_budget", "chain", CHN_CLAUDE, False, "default", {}),
    (1, "chain.when_budget_out", "chain", CHN_CLAUDE, "sign_out", "default", {}),
    (1, "profile.check_credit_cap", "profile", ACC["work"], True, "default", {}),
    (1, "message.when", "host", None, "now", "default", {}),
    (1, "profile.keep_other_keys", "host", None, True, "default", {}),
    (2, "profile.api_key", "profile", ACC["deepseek"], None, "file", {"stored": True}),
    (2, "profile.endpoint", "profile", ACC["deepseek"],
     "https://api.deepseek.example.net", "file", {}),
    (2, "profile.model", "profile", ACC["work"], "opus-5.6", "file", {}),
    (1, "profile.model_effort", "profile", ACC["work"],
     {"opus-5.6": "high", "fable-5": "medium"}, "file", {}),
    (2, "profile.model_picker", "profile", ACC["router"], ["qwen-4-coder"], "file", {}),
    (1, "profile.usage_probe", "profile", ACC["deepseek"], False, "default", {}),
    (1, "profile.usage_probe_every", "profile", ACC["deepseek"], 90, "default", {}),
    (2, "profile.env", "profile", ACC["work"],
     {"HTTPS_PROXY": "http://proxy.example.net:8080", "NODE_ENV": "production",
      "API_TOKEN": None}, "file", {"secret_keys": ["API_TOKEN"]}),
    (1, "device.invite_minutes", "host", None, 5, "default", {}),
    (2, "device.app_url", "host", None, "https://clauth.example.net/pair",
     "file", {}),
    (1, "uploads.max_mb", "host", None, 30, "default", {}),
    (2, "serve.listen", "host", None, "desktop.home-net.example.net:8443",
     "environment", {}),
    (2, "serve.cert", "host", None, "/home/dev/.clauth/tls/cert.pem", "file", {}),
    (2, "gateway.config", "service", SVC_SHUNT,
     "/home/dev/.config/shunt/config.yaml", "file", {}),
    (1, "herdr.pane_tag", "host", None, True, "default", {}),
    (1, "session.keep_transcripts", "host", None, 30, "default", {}),
    (1, "notification.quiet_from", "device", DEV_S23, "22:00", "device", {}),
    (1, "rule.work_days", "host", None,
     ["mon", "tue", "wed", "thu", "fri"], "default", {}),
    (2, "look.tabs", "host", None, ["overview", "usage", "fallback", "config"], "file", {}),
    (2, "look.header_chips", "host", None, ["usage", "speed"], "file", {}),
    (2, "profile.at_once", "profile", ACC["router"], 4, "file", {}),
    (2, "profile.free_until", "profile", ACC["router"], "2026-12-31T23:00Z", "file", {}),
    (2, "profile.plan_price", "profile", ACC["work"], "200 USD", "file", {}),
    (2, "profile.start_effort", "profile", ACC["work"], "max", "file", {}),
    (2, "profile.claude_args", "profile", ACC["work"], ["--verbose"], "file", {}),
    (2, "session.context_text", "host", None, "Speak German with me.", "file", {}),
    (2, "agent.sandbox_paths", "host", None, ["/home/dev/.cache"], "file", {}),
    (2, "path.claude_dir", "host", None, "/home/dev/.claude", "file", {}),
    (2, "remote_control.profile", "service", SVC_REMOTE, ACC["team"], "file", {}),
    (2, "remote_control.folder", "service", SVC_REMOTE, FOLDER_DOCS_SITE, "file", {}),
]
# The rest of 1.1 stands at its default.
SETTING_INSTANCES += [
    (1, key, kind, id_, DECLS[key]["default"], "default", {}) for kind, id_, keys in (
        ("host", None, "look.clock look.home_tab profile.encrypt_logins profile.rescue_dead_login "
                       "session.start_effort session.claude_args session.context_detail agent.sandbox "
                       "agent.batch_wait path.runs_dir job.wrap_up_at claim.on_edit capacity.memory_at "
                       "capacity.disk_left_gb capacity.build_slots away.say away.least_left update.check"),
        ("profile", ACC["codex_main"], "profile.codex_write_back profile.codex_carry_hooks"),
        ("service", SVC_REMOTE, "remote_control.mode"),
    ) for key in keys.split()]


def build_setting(rev, key, of_kind, of_id, value, from_, extra):
    d = DECLS[key]
    sid = "%s@%s" % (key, of_kind) + ((":" + of_id) if of_id else "")
    s = {"id": sid, "rev": rev, "key": key,
         "of": {"kind": of_kind, "id": of_id},
         "group": d["group"], "name": d["name"], "says": d["says"],
         "value": value, "default": d["default"], "from": from_, "type": d["type"],
         "right": d["right"], "applies": d["applies"]}
    for opt in ("unit", "bounds", "choices", "risk", "needs", "secret_keys"):
        if opt in d:
            s[opt] = d[opt]
    for k, v in extra.items():
        s[k] = v
    return s


SETTINGS = [build_setting(*row) for row in SETTING_INSTANCES]

# ---------------------------------------------------------------- actions

ACTIONS = [
    {"id": MSG_FOLLOWUP, "rev": 1, "action": "session.send", "on": S_LOGIN,
     "by": S_DEVICE, "outcome": "accepted", "cause": None, "waiting_for": None,
     "question": None, "made_at": ago(minutes=1, seconds=10),
     "result": {"message": MSG_FOLLOWUP}, "error": None},
    {"id": "action_spend_budget", "rev": 1, "action": "setting.set",
     "on": "chain.spend_budget@chain:chn_claude", "by": S_DEVICE,
     "outcome": "running", "cause": None, "waiting_for": "question",
     "question": QUESTION_BUDGET, "made_at": ago(seconds=20), "result": None, "error": None},
    {"id": "action_pin_login", "rev": 1, "action": "session.pin", "on": S_LOGIN,
     "by": S_DEVICE, "outcome": "done", "cause": None, "waiting_for": None,
     "question": None, "made_at": ago(minutes=5), "result": None, "error": None},
    {"id": "action_stop_flutter", "rev": 1, "action": "session.interrupt", "on": S_FLUTTER,
     "by": S_DEVICE, "outcome": "refused", "cause": None, "waiting_for": None,
     "question": None, "made_at": ago(minutes=3), "result": None,
     "error": {"error": "wrong_state",
               "say": "This session is stopped, so there is nothing to stop.",
               "retry": "when_changed", "ran": "no", "fix": "session.resume",
               "field": None}},
    {"id": "action_push_docs", "rev": 1, "action": "git.push", "on": SP_DOCS_SITE,
     "by": S_DEVICE, "outcome": "unknown", "cause": None, "waiting_for": None,
     "question": None, "made_at": ago(minutes=2), "result": None, "error": None},
]

# ---------------------------------------------------------------- world files

WORLD_FILES = {}

profiles_items = [("host", HOST)]
profiles_items += [("profile", PROFILES[k]) for k in PROFILE_ORDER]
profiles_items += [("slot", s) for s in SLOTS]
profiles_items += [("chain", c) for c in CHAINS]
profiles_items += [("preset", p) for p in PRESETS]
WORLD_FILES["profiles.json"] = topic_frames("profiles", profiles_items)

# ---------------------------------------------------------------- work that outlives a session


def words(id_, text, by, when):
    return {"id": id_, "text": text, "by": by, "at": when}


def taken(profile, model, why, say, left_out=()):
    return {"profile": profile, "model": model, "why": why, "say": say,
            "left_out": [{"profile": p, "why": w} for p, w in left_out], "capacity": "known"}


NO_CAPS = {"per_day": None, "spend": None, "least_left": None}


def make_job(id_, name, project_, path, state, holder, sessions, usage, launch_, counts, goal, decisions):
    held = holder is not None
    no = {"why": "wrong_state", "fix": None}
    return {"id": id_, "rev": 3, "name": name, "project": project_,
            "brief": {"path": path, "state": "read", "read_at": ago(minutes=4), "bytes": 7310,
                      "saved_at": "2026-12-27 19:12", "launch": None, "counts": counts,
                      "waits_for_person": []},
            "goal": goal, "decisions": decisions, "state": state, "holder": holder, "launch": launch_,
            "policy": {"next": "ask", "wrap_up_at": None, "caps": NO_CAPS, "unchanged": 2, "check": None},
            "sessions": sessions, "usage": usage,
            "can": {"job.edit": True, "job.add_decision": True, "job.start": no if held else True,
                    "job.wrap_up": True if held else no, "job.unassign": True if held else no,
                    "job.restore": no if held else True, "job.finish": True, "job.remove": True},
            "unknown": []}


JOBS = [
    make_job(JOB_BUCKET, "image bucket", SP_IMAGE_BUCKET, FOLDER_IMAGE_BUCKET + "/docs/handoff/bucket.md",
             {"is": "held", "since": ago(minutes=14), "why": None, "say": None, "question": None},
             {"session": S_BUCKET, "run": RUN_BUCKET, "since": ago(minutes=14), "lives": "yes"},
             [{"session": S_BUCKET, "profile": ACC["deepseek"], "from": ago(minutes=14), "to": None,
               "how": None, "usage": {"tokens": 1953000, "cost": None},
               "changed": {"brief": False, "commits": 0}}],
             {"tokens": 1953000, "cost": None}, LAUNCH_BUCKET, {"open": 3, "waiting": 0, "done": 2},
             words("wrd_goal", "All pictures of the shop come from the new bucket.", S_DEVICE, ago(minutes=20)),
             [words("wrd_keep", "Keep the old files until January.", S_DEVICE, ago(minutes=11))]),
    make_job(JOB_DOCS, "docs search", SP_DOCS_SITE, FOLDER_DOCS_SITE + "/docs/handoff/search.md",
             {"is": "free", "since": ago(hours=26), "why": None, "say": None, "question": None},
             None, [], None, None, {"open": 5, "waiting": 0, "done": 0}, None, []),
]
JOB_KINDS = [
    {"id": KIND_REVIEW, "rev": 2, "name": "review", "says": "Reads a change and says what is wrong with it.",
     "needs": {"sees_pictures": False, "window": 200000},
     "picks": [{"profile": ACC["router"], "chain": None, "model": "qwen-4-coder", "effort": None},
               {"profile": None, "chain": CHN_CLAUDE, "model": "sonnet-5", "effort": "medium"}],
     "when_full": "next", "at_once": 3, "caps": NO_CAPS, "running": 2,
     "now": taken(ACC["router"], "qwen-4-coder", "free_until", "router, because its tokens are free until Thursday."),
     "can": {"job_kind.delete": True, "job_kind.try": True}},
]
CLAIMS = [
    {"id": CLM_BUCKET, "rev": 1, "type": "checkout", "name": FOLDER_IMAGE_BUCKET, "project": SP_IMAGE_BUCKET,
     "how": "seen", "by": snd("session", S_BUCKET, "Move images to the new bucket"), "run": RUN_BUCKET,
     "state": "held", "since": ago(minutes=14), "idle_since": None, "waiting": [],
     "can": {"claim.break": True}},
    {"id": CLM_DEPLOY, "rev": 2, "type": "deploy", "name": "docs-site", "project": SP_DOCS_SITE,
     "how": "said", "by": snd("session", S_MERGE, "Merge the docs branch"), "run": None,
     "state": "left_behind", "since": T(2026, 12, 27, 18, 3, 0), "idle_since": T(2026, 12, 27, 18, 4, 10),
     "waiting": [snd("session", S_DOCS, "Publish the new docs")], "can": {"claim.break": True}},
]
CAPACITY = {
    "id": "capacity", "rev": 9, "measures": [
        {"id": "memory_pressure", "name": "Memory pressure", "used": 12, "of": 100, "unit": "percent", "limit": 40, "crossed": False},
        {"id": "disk", "name": "Disk", "used": 412, "of": 953, "unit": "GB", "limit": 943, "crossed": False}],
    "slots": [{"name": "build", "of": 3, "used": 1}], "reserved": None, "waiting": [],
    "can": {"capacity.reserve": True, "capacity.admit": {"why": "wrong_state", "fix": None}}, "unknown": []}
AWAY = {
    "id": "away", "rev": 4, "state": "off", "level": None, "by": None, "from": None, "until": None, "asked": [],
    "caps": None,
    "digest": {"from": T(2026, 12, 26, 22, 0, 0), "to": T(2026, 12, 27, 8, 10, 0),
               "finished": [{"id": S_OVER, "name": "Read the overnight logs"}], "died": [], "waits": [],
               "snoozed": 1, "started": 1, "spent": money(0.38)},
    "can": {"away.start": True, "away.try": True, "away.end": {"why": "wrong_state", "fix": None}}}

inbox_items = [("question", a) for a in WORLD_QUESTIONS] + [("notification", n) for n in NOTIFICATIONS]
inbox_items += [("away", AWAY)]
WORLD_FILES["jobs.json"] = topic_frames("jobs", [("job", j) for j in JOBS] + [("job_kind", k) for k in JOB_KINDS]
                                        + [("claim", c) for c in CLAIMS] + [("capacity", CAPACITY), ("away", AWAY)])
WORLD_FILES["inbox.json"] = topic_frames("inbox", inbox_items)

sessions_items = [("host", HOST)]
# A helper stands here only while it waits for a person; else on its parent's chat.
sessions_items += [("session", card(SESSIONS[k])) for k in SESSION_ORDER
                   if SESSIONS[k]["role"] == "main" or SESSIONS[k]["state"]["is"] == "waiting"]
sessions_items += [("project", PROJECTS[k]) for k in
                   [SP_WEB_SHOP, SP_IMAGE_BUCKET, SP_PRICE_LOG, SP_NOTES_APP,
                    SP_HOME_SERVER, SP_DOCS_SITE, SP_DOWNLOADS]]
sessions_items += [("message", MSG_FOLLOWUP_OBJ)]
WORLD_FILES["sessions.json"] = topic_frames("sessions", sessions_items)

agents_items = [("session", card(x)) for x in sorted(
    (SESSIONS[k] for k in SESSION_ORDER if SESSIONS[k]["role"] != "main"),
    key=lambda x: {"waiting": 0, "working": 1}.get(x["state"]["is"], 2))]
WORLD_FILES["agents.json"] = topic_frames("agents", agents_items)
WORLD_FILES["terminals.json"] = topic_frames("terminals", [("terminal", t) for t in TERMINALS])

WORLD_FILES["speed.json"] = topic_frames("speed", [("speed", r) for r in SPEEDS])

automations_items = [("chain", CHAIN_CLAUDE), ("chain", CHAIN_CODEX)]
automations_items += [("rule", r) for r in RULES]
WORLD_FILES["automations.json"] = topic_frames("automations", automations_items)

WORLD_FILES["services.json"] = topic_frames(
    "services", [("service", s) for s in SERVICES] + [("view", VIEW_SHUNT_POOLS)])
WORLD_FILES["devices.json"] = topic_frames("devices", [("device", d) for d in DEVICES])
WORLD_FILES["settings.json"] = topic_frames("settings", [("setting", s) for s in SETTINGS])
WORLD_FILES["actions.json"] = [FRAME_OPEN] + topic_frames(
    "actions", [("action", a) for a in ACTIONS] + [("question", QUESTION_BUDGET_OBJ)])

login_chat_items = [("session", SESSIONS[S_LOGIN]), ("run", RUNS[RUN_LOGIN])]
login_chat_items += [("item", it) for it in LOGIN_ITEMS]
login_chat_items += [("question", QUESTION_LOGIN_OBJ), ("message", MSG_FOLLOWUP_OBJ)]
login_chat_items += [("session", card(SESSIONS[S_H_COOKIE]))]
WORLD_FILES["chat_fix_the_login_loop.json"] = topic_frames(
    "chat:" + S_LOGIN, login_chat_items)

price_chat_items = [("session", SESSIONS[S_PLAN]), ("run", RUNS[RUN_PLAN])]
price_chat_items += [("item", it) for it in PRICE_ITEMS]
price_chat_items += [("question", QUESTION_PLAN_OBJ)]
# The chats of two parents whose helper is shown nowhere else: the session whole and its helper.
for parent, name, run in (("s_price_tests", "write_tests_for_the_price_parser", RUN_PTESTS),
                          ("s_new_docs", "publish_the_new_docs", RUN_DOCS)):
    whole = next(x for x in SESSIONS.values() if x["id"] == parent)
    kids = [dict(card(x), runs=[]) for x in SESSIONS.values() if x["parent"] == parent]
    questions_here = [("question", x) for x in WORLD_QUESTIONS if x["session"] == parent]
    WORLD_FILES[f"chat_{name}.json"] = topic_frames(f"chat:{parent}", [("session", whole), ("run", RUNS[run])] + [("session", x) for x in kids] + questions_here)

WORLD_FILES["chat_plan_the_price_history.json"] = topic_frames(
    "chat:" + S_PLAN, price_chat_items)

flutter_chat_items = [("session", SESSIONS[S_FLUTTER]), ("run", RUNS[RUN_FLUTTER])]
flutter_chat_items += [("item", it) for it in FLUTTER_ITEMS]
WORLD_FILES["chat_upgrade_to_flutter_3_50.json"] = topic_frames(
    "chat:" + S_FLUTTER, flutter_chat_items)

bucket_chat_items = [("session", SESSIONS[S_BUCKET]), ("run", RUNS[RUN_BUCKET])]
bucket_chat_items += [("item", it) for it in BUCKET_ITEMS]
bucket_chat_items += [("command", BUCKET_COMMAND)]
bucket_chat_items += [("session", card(SESSIONS[S_H_CHECK])),
                      ("session", card(SESSIONS[S_H_CHECKSUM]))]
WORLD_FILES["chat_move_images_to_the_new_bucket.json"] = topic_frames(
    "chat:" + S_BUCKET, bucket_chat_items)

web_shop_items = [
    ("project", PROJECTS[SP_WEB_SHOP]),
    ("terminal", TERMINALS[0]),
    ("terminal", TERMINALS[1]),
    ("session", card(SESSIONS[S_LOGIN])),
    ("session", card(SESSIONS[S_H_COOKIE])),
]
WORLD_FILES["project_web_shop.json"] = topic_frames(
    "project:" + SP_WEB_SHOP, web_shop_items)

bucket_project_items = [
    ("project", PROJECTS[SP_IMAGE_BUCKET]),
    ("session", card(SESSIONS[S_BUCKET])),
    ("session", card(SESSIONS[S_H_CHECK])),
    ("session", card(SESSIONS[S_H_CHECKSUM])),
]
WORLD_FILES["project_image_bucket.json"] = topic_frames(
    "project:" + SP_IMAGE_BUCKET, bucket_project_items)

price_project_items = [
    ("project", PROJECTS[SP_PRICE_LOG]),
    ("terminal", TERMINALS[2]),
    ("session", card(SESSIONS[S_PLAN])),
    ("session", card(SESSIONS[S_PTESTS])),
    ("session", card(SESSIONS[S_FEED])),
    ("session", card(SESSIONS[S_H_SLOW])),
]
WORLD_FILES["project_price_log.json"] = topic_frames(
    "project:" + SP_PRICE_LOG, price_project_items)

home_project_items = [
    ("project", PROJECTS[SP_HOME_SERVER]),
    ("terminal", TERMINALS[3]),
    ("session", card(SESSIONS[S_PHOTO])),
    ("session", card(SESSIONS[S_BACKUP])),
    ("session", card(SESSIONS[S_OVER])),
]
WORLD_FILES["project_home_server.json"] = topic_frames(
    "project:" + SP_HOME_SERVER, home_project_items)

# ---------------------------------------------------------------- frames.*.json

FR = {}

QUESTION_PT_PERM = {
    "id": "qst_pt_perm", "rev": 1, "basis": 1, "as_of": None, "right": "control",
    "by": "harness", "action": None, "session": S_PTESTS,
    "about": None, "title": "Write tests for the price parser", "type": "permission",
    "at": ago(seconds=5), "until": None, "step": "it_pt_12", "from": None,
    "answerable": True,
    "wants": {"verb": "run", "tool": "Bash",
              "why": "Run the new parser tests against the fixture files.",
              "because": "mode", "command": "npm test -- test/price-parser.test.ts",
              "change": None, "more_changes": [],
              "input": {"command": "npm test -- test/price-parser.test.ts"},
              "facts": [], "rules": [{"id": "rule_npm_test", "rule": "Bash(npm test:*)",
                                      "holds": "folder"}]},
    "ref": None,
    "short": {"text": "npm test -- test/price-parser.test.ts", "whole": True},
    "risk": None, "closed": None,
}

FR["frames.session_waits.json"] = [
    patch("sessions", 48212, "session", S_PTESTS, 7, 8,
          set_={"state": {"is": "waiting", "since": ago(seconds=5),
                          "questions": ["qst_pt_perm"], "only_desk": None},
                "now": None, "last_active": ago(seconds=5)}),
    patch("sessions", 48213, "host", HOST_ID, 4, 5,
          set_={"counts": {"working": 5, "waiting": 4, "stopped": 2, "unread": 1}}),
    put("chat:" + S_PTESTS, 231, "item",
        question_item("it_pt_12", 12, "t2", ago(seconds=5), "qst_pt_perm", session=S_PTESTS)),
    put("chat:" + S_PTESTS, 232, "question", QUESTION_PT_PERM),
    put("inbox", 90001, "question", QUESTION_PT_PERM),
    put("inbox", 90002, "notification", notification(
        "nt_pt_question", "questions", ago(seconds=5),
        "Write tests for the price parser asks to run npm test -- test/price-parser.test.ts.",
        "Write tests for the price parser", "now", session=S_PTESTS)),
]

FR["frames.question_answered.json"] = [
    patch("chat:" + S_DOCS, 88, "question", QUESTION_DOCS, 1, 2,
          set_={"closed": {"how": "allowed", "by": S_DESK, "at": ago(seconds=4),
                           "answer": {"decision": "allow", "rule": None}}}),
    patch("inbox", 90003, "question", QUESTION_DOCS, 1, 2,
          set_={"closed": {"how": "allowed", "by": S_DESK, "at": ago(seconds=4),
                           "answer": {"decision": "allow", "rule": None}}}),
    drop("inbox", 90004, "question", QUESTION_DOCS),
    patch("sessions", 48215, "session", S_DOCS, 8, 9,
          set_={"state": {"is": "working", "since": ago(seconds=4), "questions": [],
                          "only_desk": None},
                "now": {"verb": "run", "text": "Running npm run build",
                        "since": ago(seconds=4), "step": None},
                "last_active": ago(seconds=4)}),
    patch("chat:" + S_DOCS, 89, "session", S_DOCS, 8, 9,
          set_={"state": {"is": "working", "since": ago(seconds=4), "questions": [],
                          "only_desk": None},
                "now": {"verb": "run", "text": "Running npm run build",
                        "since": ago(seconds=4), "step": None},
                "last_active": ago(seconds=4)}),
    patch("sessions", 48216, "host", HOST_ID, 4, 5,
          set_={"counts": {"working": 7, "waiting": 2, "stopped": 2, "unread": 1}}),
]

MSG_FRAME_CAN_OPEN = {
    "message.edit": True, "message.cancel": True,
    "message.send_now": {"why": "wrong_state", "fix": None}}
MSG_FRAME_CAN_CLOSED = {
    "message.edit": {"why": "wrong_state", "fix": None},
    "message.cancel": {"why": "wrong_state", "fix": None},
    "message.send_now": {"why": "wrong_state", "fix": None}}

# Words as they are written: no number, offsets of each part for itself, then the item with all of it.
FR["frames.text.json"] = [
    {"op": "text", "topic": "text:" + S_BUCKET, "item": "it_bm_32", "from": 0, "add": "The dates ", "part": "thinking"},
    {"op": "text", "topic": "text:" + S_BUCKET, "item": "it_bm_32", "from": 10, "add": "are in the names.", "part": "thinking"},
    {"op": "text", "topic": "text:" + S_BUCKET, "item": "it_bm_32", "from": 0, "add": "Sorted by "},
    {"op": "text", "topic": "text:" + S_BUCKET, "item": "it_bm_32", "from": 10, "add": "date \U0001f4c5, ", "part": "text"},
    {"op": "text", "topic": "text:" + S_BUCKET, "item": "it_bm_32", "from": 19, "add": "all 212 files."},
    put("chat:" + S_BUCKET, 78, "item", answer(
        "it_bm_32", 32, "t4", ago(seconds=1), "Sorted by date \U0001f4c5, all 212 files.",
        thinking={"text": "The dates are in the names.", "seconds": 1.2}, session=S_BUCKET)),
]
FR["frames.beat.json"] = [
    {"op": "beat", "last": {"inbox": 90004, "sessions": 48219}},
]

FR["frames.message_to_item.json"] = [
    put("sessions", 48217, "message", {
        "id": "msg_frame_1", "rev": 1, "by": S_DEVICE,
        "to": [{"session": S_BUCKET, "start": None, "item": None,
                "outcome": "accepted", "waiting_for": None, "error": None}],
        "cause": None, "observed": False,
        "text": "Sort the copied files by date after this batch.", "rest": None,
        "files": [],
        "when": {"is": "now"}, "outcome": "accepted", "waiting_for": None,
        "due": None, "error": None, "made_at": ago(seconds=6),
        "can": MSG_FRAME_CAN_OPEN}),
    patch("sessions", 48218, "message", "msg_frame_1", 1, 2,
          set_={"outcome": "running", "waiting_for": None,
                "to": [{"session": S_BUCKET, "start": None, "item": None,
                        "outcome": "running", "waiting_for": None, "error": None}],
                "can": MSG_FRAME_CAN_CLOSED}),
    put("chat:" + S_BUCKET, 77, "item", message_item(
        "it_bm_31", 31, "t4", ago(seconds=2),
        "Sort the copied files by date after this batch.", S_DEVICE, "msg_frame_1",
        session=S_BUCKET)),
    patch("sessions", 48219, "message", "msg_frame_1", 2, 3,
          set_={"outcome": "done", "waiting_for": None,
                "to": [{"session": S_BUCKET, "start": None, "item": "it_bm_31",
                        "outcome": "done", "waiting_for": None, "error": None}],
                "can": MSG_FRAME_CAN_CLOSED}),
]

work5 = dict(PROFILES["work"]["usage"][0])
work5["used"] = 63.0
work5["read_at"] = ago(seconds=2)
FR["frames.usage_moves.json"] = [
    patch("profiles", 7710, "profile", ACC["work"], 11, 12,
          upsert={"usage": [work5]}),
]

work_spent = chain_member(
    ACC["work"], "spent",
    [thr("thr_work_5h", "5h", "window", 95, 18000, crossed=True),
     thr("thr_work_opus", "7d:opus", "window", 98, 604800, crossed=True)],
    why_out="5h window reached its 95% threshold", back_at=at(hours=1, minutes=40))
team_in_use = chain_member(
    ACC["team"], "in_use",
    [thr("thr_team_5h", None, "window", 95, 18000)])
FR["frames.chain_moves.json"] = [
    patch("profiles", 7711, "slot", SLOT_CLAUDE, 3, 4,
          set_={"profiles": [ACC["team"]], "pending": None,
                "next": next_to(ACC["ultra"])}),
    patch("profiles", 7712, "chain", CHN_CLAUDE, 6, 7,
          set_={"next": next_to(ACC["ultra"])},
          upsert={"members": [work_spent, team_in_use]}),
    patch("automations", 4401, "chain", CHN_CLAUDE, 6, 7,
          set_={"next": next_to(ACC["ultra"])},
          upsert={"members": [work_spent, team_in_use]}),
    patch("profiles", 7713, "profile", ACC["work"], 11, 12,
          set_={"in_slots": [],
                "available": {"is": "no", "why": ["spent"],
                              "say": "5h window spent; back at 20:10.",
                              "until": at(hours=1, minutes=40)}}),
    patch("profiles", 7714, "profile", ACC["team"], 8, 9,
          set_={"in_slots": [SLOT_CLAUDE]}),
]

new_order = ["pi_login_1", "pi_login_2", "pi_login_3", "pi_login_4",
             "pi_login_6", "pi_login_5"]
FR["frames.order_changes.json"] = [
    patch("chat:" + S_LOGIN, 905, "session", S_LOGIN, 14, 15,
          order={"plan.items": new_order}),
    patch("sessions", 48220, "session", S_LOGIN, 14, 15,
          set_={"plan": {"done": 4, "of": 6}}),
]

FR["frames.session_gone.json"] = [
    drop("sessions", 48221, "session", S_SUMMER),
    drop("project:" + SP_NOTES_APP, 54, "session", S_SUMMER),
    drop("chat:" + S_SUMMER, 12, "session", S_SUMMER),
]

FR["frames.daemon_stops.json"] = [
    patch("services", 3301, "service", SVC_CLAUTH, 3, 4,
          set_={"state": "stopping", "say": "Stopping for a restart.",
                "since": ago(seconds=1)}),
    patch("sessions", 48222, "host", HOST_ID, 4, 5, set_={"state": "stopping"}),
    patch("profiles", 7715, "host", HOST_ID, 4, 5, set_={"state": "stopping"}),
    {"op": "bye", "why": "stopping", "back_in_s": 20},
]

# A slow reader: the engine merged the waiting changes of one object into one patch,
# so the patch goes two revisions past the base this topic last sent.
work6 = dict(PROFILES["work"]["usage"][0])
work6["used"] = 64.0
work6["read_at"] = ago(seconds=1)
FR["frames.merged_patch.json"] = [
    patch("sessions", 48230, "session", S_PTESTS, 7, 9,
          set_={"now": {"verb": "run", "text": "Running 60 tests",
                        "since": ago(seconds=20), "step": None},
                "retry": None, "last_active": ago(seconds=20)}),
    patch("profiles", 7716, "profile", ACC["work"], 11, 13,
          upsert={"usage": [work6]}),
]

back_bucket = card(SESSIONS[S_BUCKET])
back_bucket["rev"] = 10
back_host = dict(HOST)
back_host["rev"] = 5
FR["frames.back_after_loss.json"] = [
    put("sessions", 48231, "session", back_bucket),
    put("sessions", 48232, "host", back_host),
    drop("sessions", 48233, "session", S_SUMMER),
    {"op": "ready", "topic": "sessions", "n": 48233},
]

ACTION_PIN = {
    "id": "action_cf_pin", "rev": 1, "action": "session.pin", "on": S_LOGIN,
    "by": S_DEVICE, "outcome": "done", "cause": None, "waiting_for": None,
    "question": None, "made_at": ago(seconds=2), "result": None, "error": None}
FR["frames.actions.json"] = [
    {"op": "actions", "tag": "tag_pin_1", "actions": [ACTION_PIN], "error": None},
    {"op": "actions", "tag": "tag_bad_2", "actions": [],
     "error": {"error": "bad_request",
               "say": "The action's `with` has no `text` field.", "retry": "no",
               "ran": "no", "fix": None, "field": "/actions/0/with/text"}},
]

# ---------------------------------------------------------------- fixtures


def fixture_session(id_, state_is, **kw):
    kw.setdefault("runs", [])
    args = dict(
        id=id_, rev=kw.pop("rev", 2), harness="claude",
        harness_id="00000000-0000-4000-8000-000000000001",
        title=kw.pop("title", "Example session"), project=SP_WEB_SHOP,
        folder=FOLDER_WEB_SHOP, branch="main",
        profile=prof_ref("work", "chosen"),
        state=st(state_is, ago(minutes=1), **kw.pop("state_kw", {})),
        context={"used": 42000, "window": 200000},
        model=pick("opus-5.6", MODELS["opus-5.6"]),
        effort=pick("high", EFFORTS["high"]), mode=pick("ask", MODE_NAMES["ask"]),
        usage={"tokens": 12000, "cost": money(0.05), "turns": 1},
        started=ago(minutes=8), last_active=ago(minutes=1),
    )
    args.update(kw)
    return make_session(**args)


FIX = {}

for state_name in ("starting", "working", "waiting", "idle", "ended", "unknown"):
    kw = {}
    if state_name == "waiting":
        kw["state_kw"] = {"questions": ["qst_permission_open"]}
    if state_name == "ended":
        kw["ended"] = ago(minutes=1)
    if state_name in ("starting", "ended", "unknown"):
        kw["runs"] = ["run_fx_" + state_name]
    FIX["Session.%s.json" % state_name] = fixture_session(
        "s_fx_" + state_name, state_name, **kw)

FIX["Session.waiting.only_desk.json"] = fixture_session(
    "s_fx_only_desk", "waiting",
    state_kw={"only_desk": "The terminal needs an answer about trusting this folder."})

FIX["Session.working.retry.json"] = fixture_session(
    "s_fx_retry", "working",
    now={"verb": "wait", "text": "Waiting for the provider to take the request",
         "since": ago(minutes=1), "step": None},
    retry={"n": 2, "of": 5, "why": "overloaded", "next_at": at(seconds=30)})

FIX["Session.working.picked.json"] = fixture_session(
    "s_fx_picked", "working",
    now={"verb": "run", "text": "Running 12 tests", "since": ago(minutes=1),
         "step": None},
    model=pick("opus-5.6", MODELS["opus-5.6"], "fable-5", MODELS["fable-5"],
               S_DEVICE, "next_turn"),
    effort=pick("high", EFFORTS["high"], "medium", EFFORTS["medium"],
                S_DESK, "next_check"))

FIX["Session.working.goal.json"] = fixture_session(
    "s_fx_goal", "working",
    goal={"text": "All login tests pass.", "state": "on",
          "limit": {"tokens": 400000, "cost": None, "seconds": 1800},
          "used": {"tokens": 12000, "cost": money(0.05), "seconds": 420},
          "rule": "rul_fx_goal"})

FIX["Session.went_on.json"] = fixture_session(
    "s_fx_went_on", "ended", ended=ago(minutes=2),
    came_from={"session": "s_fx_before", "how": "clear", "item": None},
    went_on={"session": "s_fx_after", "how": "clear"})

STOPWHYS = {
    "usage_limit": ("The 7 d Opus limit of work is used up.", at(hours=9), "7d:opus"),
    "rate_limit": ("The provider is rate limiting this profile.", at(minutes=2), None),
    "overloaded": ("The provider is overloaded.", at(seconds=45), None),
    "signed_out": ("The profile is signed out. Sign in again to go on.", None, None),
    "billing": ("The provider refused the request: the profile has no credit.", None, None),
    "bad_request": ("The request was refused as malformed.", None, None),
    "connection": ("The connection to the provider dropped.", None, None),
    "crash": ("The session process stopped unexpectedly.", None, None),
    "model_refused": ("Opus 5.6 refused to go on with this request.", None, None),
    "other": ("The turn ended with an error nobody could name.", None, None),
}
for why, (say, until, usage_id) in STOPWHYS.items():
    kw = {
        "stopped": {"why": why, "say": say, "until": until, "usage_id": usage_id},
    }
    if why == "model_refused":
        kw["stopped"]["model"] = "opus-5.6"
    if why == "usage_limit":
        kw["on_limit"] = {"is": "at_reset", "rule": "rul_go_on_upgrade"}
    elif why in ("rate_limit", "overloaded"):
        kw["on_limit"] = {"is": "stay", "rule": None}
    FIX["Session.stopped.%s.json" % why] = fixture_session(
        "s_fx_stopped_" + why, "stopped", **kw)

# --- questions
WANTS = {
    "permission": {
        "verb": "run", "tool": "Bash",
        "why": "Build the site and copy the output to the web server.",
        "because": "mode", "command": "npm run build",
        "change": None, "more_changes": [],
        "input": {"command": "npm run build"},
        "facts": [{"name": "timeout", "value": "120000"}],
        "rules": [{"id": "rule_build", "rule": "Bash(npm run build:*)",
                   "holds": "folder"}],
    },
    "choice": {"questions": [{
        "id": "q_1", "head": "Cookie", "text": "Which cookie should win when both are set?",
        "multiple": False, "free_text": True, "can_note": False,
        "options": [
            {"id": "opt_1", "label": "The newest one", "says": None,
             "preview": None, "preview_format": None},
            {"id": "opt_2", "label": "The one for the whole site", "says": None,
             "preview": None, "preview_format": None}]}]},
    "plan": {"text": "# Plan\n\n1. Add the table.\n2. Backfill it.\n3. Draw the chart.",
             "modes": ["ask", "accept_edits"]},
    "form": {"title": "Name the new profile", "from": "profile.add",
             "fields": {"type": "object", "required": ["name"],
                        "properties": {"name": {"type": "string", "title": "Name"},
                                       "note": {"type": ["string", "null"], "title": "Note"}}}},
    "sign_in": {"url": "https://login.example.net/authorize?flow=8f2a41c9",
                "from": "Anthropic", "code_wanted": True, "show_code": None,
                "expires_at": at(minutes=10)},
    "keep_mode": {"old": "ask", "new": "accept_edits", "call": {
        "verb": "run", "tool": "Bash", "why": "Run the test suite.",
        "because": "picked_mode", "command": "npm test",
        "change": None, "more_changes": [],
        "input": {"command": "npm test"}, "facts": [],
        "rules": [{"id": "rule_test", "rule": "Bash(npm test:*)", "holds": "session"}]}},
    "confirm": {"body": "Delete this session for good? The transcript and its items "
                       "are removed from this computer.",
               "why": "delete_for_good",
               "options": [
                   {"id": "opt_delete", "name": "Delete it",
                    "says": "The transcript and its items are removed.", "danger": True,
                    "with": None},
                   {"id": "opt_keep", "name": "Keep it", "says": None, "danger": False,
                    "with": None}]},
}
SHORTS = {
    "permission": {"text": "npm run build", "whole": True},
    "choice": {"text": "Which cookie should win when both are set?", "whole": True},
    "plan": {"text": "Store one row per shop and day, build the chart from that.",
             "whole": False},
    "form": {"text": "Name the new profile", "whole": False},
    "sign_in": None,
    "keep_mode": {"text": "Switch the mode to Accept edits?", "whole": False},
    "confirm": None,
}
HOWS = ["allowed", "denied", "answered", "withdrawn", "cancelled", "timed_out"]


def question_fixture(question_type, how):
    by, action, session, about, title = "harness", None, "s_example", None, "Example session"
    right = {"sign_in": "profiles", "confirm": "sessions"}.get(question_type, "control")
    if question_type == "confirm":
        by, action, session = "action", "action_fx_delete", None
        about, title = {"kind": "session", "id": "s_example"}, "Delete this session for good?"
    elif question_type == "sign_in":
        by, action, session = "action", "action_fx_login", None
        about, title = {"kind": "profile", "id": ACC["lab"]}, "Sign in to lab"
    d = {
        "id": "qst_%s_%s" % (question_type, how), "rev": 1 if how == "open" else 2,
        "basis": 1, "as_of": None, "right": right,
        "by": by, "action": action, "session": session, "about": about, "title": title,
        "type": question_type, "at": ago(minutes=2), "until": None, "step": "it_fx_question",
        "from": None, "answerable": True, "wants": WANTS[question_type], "ref": None,
        "short": SHORTS[question_type],
        "risk": ({"level": "care", "say": "This command runs outside the folder."}
                 if question_type == "permission" and how == "open" else None),
        "closed": None,
    }
    if how == "open":
        return d
    answer = None
    if how == "allowed":
        answer = {"decision": "allow",
                  "rule": "rule_build" if question_type == "permission" else None}
        if question_type == "plan":
            answer["mode"] = "accept_edits"
    elif how == "denied":
        answer = {"decision": "deny", "say": "Not now."}
    elif how == "answered":
        if question_type == "permission" or question_type == "keep_mode":
            answer = {"decision": "allow"}
        elif question_type == "choice":
            answer = {"answers": [{"of": "q_1", "options": ["opt_1"],
                                   "words": None, "note": None}]}
        elif question_type == "plan":
            answer = {"decision": "allow", "mode": "accept_edits"}
        elif question_type == "form":
            answer = {"fields": {"name": "work-2"}}
        elif question_type == "sign_in":
            answer = {"code": "4F2B-7K1M"}
        elif question_type == "confirm":
            answer = {"option": "opt_delete"}
    by = None
    if how in ("allowed", "denied", "answered"):
        by = S_DEVICE
    elif how == "cancelled":
        by = S_DESK
    d["closed"] = {"how": how, "by": by, "at": ago(minutes=1), "answer": answer}
    return d


for question_type in WANTS:
    FIX["Question.%s.open.json" % question_type] = question_fixture(question_type, "open")
    for how in HOWS:
        FIX["Question.%s.%s.json" % (question_type, how)] = question_fixture(question_type, how)

# After an engine restart an open question keeps its id and stands with as_of until its
# way in reports again; `answerable` is false so long, and `basis` grew with it.
_reported = question_fixture("permission", "open")
_reported.update({"id": "qst_permission_reported", "basis": 2, "answerable": False,
                  "as_of": ago(seconds=5)})
FIX["Question.permission.reported.json"] = _reported

# --- items
ITEM_FILE = {"id": "fil_fx_1", "name": "screenshot.png", "bytes": 48213,
             "media": "image/png", "picture": {"width": 1280, "height": 720,
                                               "thumb": "blb_fx_thumb_1"},
             "state": "here"}


def fi_item(id_, type_, place=10, turn="t1", when=None):
    return {"id": id_, "rev": 1, "session": "s_example", "place": place,
            "turn": turn, "at": when or ago(minutes=3), "type": type_}


def msg_item_fx(id_, **kw):
    d = fi_item(id_, "message")
    d.update({"text": "Please run the login tests again after this change.",
              "rest": None, "files": [], "by": S_DEVICE, "message": None,
              "slash_command": None})
    d.update(kw)
    return d


FIX["ItemMessage.plain.json"] = msg_item_fx("it_fx_msg_plain", message="msg_fx_1")
FIX["ItemMessage.files.json"] = msg_item_fx(
    "it_fx_msg_files", text="Here is the screenshot of the login page.",
    files=[ITEM_FILE])
FIX["ItemMessage.slash_command.json"] = msg_item_fx(
    "it_fx_msg_slash_command", text="/compact keep the last two steps",
    slash_command={"name": "compact", "args": "keep the last two steps"})


def ans_fx(id_, **kw):
    d = fi_item(id_, "answer")
    d.update({"text": "All 16 login tests pass.", "rest": None, "thinking": None,
              "writing": False, "cut": False, "last_of_turn": False})
    d.update(kw)
    return d


FIX["ItemAnswer.writing.json"] = ans_fx(
    "it_fx_ans_writing", text="I found two places that set the cookie:",
    writing=True, thinking={"text": "Reading the session code...", "seconds": 3})
FIX["ItemAnswer.done.json"] = ans_fx("it_fx_ans_done", last_of_turn=True)
FIX["ItemAnswer.cut.json"] = ans_fx(
    "it_fx_ans_cut", text="I started to change the parser but the turn", cut=True)
FIX["ItemAnswer.thinking.json"] = ans_fx(
    "it_fx_ans_thinking",
    text="Keeping the newest cookie fixes everyone without a new login.",
    thinking={"text": "Weighing two options: clear the cookie on login or on the "
                      "next page view.", "seconds": 7})


def step_fx(id_, state_, **kw):
    d = fi_item(id_, "step")
    d.update({"verb": "run", "tool": "Bash", "subject": "npm test -- login",
              "why": "Run the login tests", "state": state_, "duration_ms": 21400,
              "preview": "Tests: 14 passed, 14 total",
              "input": ref("blb_fx_step_in", 58, "application/json",
                           '{"command":"npm test -- login"}'),
              "output": None, "exit_code": 0, "child": None, "pictures": [],
              "question": None})
    d.update(kw)
    return d


FIX["ItemStep.running.json"] = step_fx(
    "it_fx_step_running", "running", duration_ms=None, preview=None, exit_code=None)
FIX["ItemStep.done.json"] = step_fx(
    "it_fx_step_done", "done", verb="read", tool="Read",
    subject="src/auth/session.ts", why="Find where the login sets the cookie",
    duration_ms=14, preview="export function login(res, user) {", exit_code=None,
    output=ref("blb_fx_step_out", 1420, "text/plain",
               "1  export function login(res, user) {"),
    pictures=[ITEM_FILE])
FIX["ItemStep.failed.json"] = step_fx(
    "it_fx_step_failed", "failed", subject="npm test -- checkout", exit_code=1,
    duration_ms=18200, preview="1 test failed: checkout clears the site cookie")
FIX["ItemStep.denied.json"] = step_fx(
    "it_fx_step_denied", "denied", subject="rm -rf build",
    why="Delete the old build directory", exit_code=None, duration_ms=2, preview=None,
    question="qst_permission_denied")
FIX["ItemStep.stopped.json"] = step_fx(
    "it_fx_step_stopped", "stopped", verb="edit", tool="Edit",
    subject="src/pages/settings.tsx", why="Rename the settings page", exit_code=None,
    duration_ms=None, preview=None)
FIX["ItemStep.unknown.json"] = step_fx(
    "it_fx_step_unknown", "unknown", subject="npm run deploy",
    why="The connection closed before the command reported", exit_code=None,
    duration_ms=None, preview=None)

HUNK_OK = [hunk(36, 36, [
    hl("same", "export function login(res, user) {"),
    hl("added", "  res.clearCookie('sid', { path: '/checkout' });"),
    hl("same", "  res.cookie('sid', sign(user), cookieOptions);"),
    hl("same", "}", no_end=True)])]
HUNK_CR = [hunk(10, 10, [
    hl("same", "const p = \"/checkout\";<U+000D>"),
    hl("added", "// clear the old cookie"),
    hl("same", "export function login(res, user) {")])]


def change_fx(id_, state_, **kw):
    d = fi_item(id_, "change", place=14, turn="t1", when=ago(minutes=2))
    d.update({"state": state_,
              "files": [fchange("src/checkout/guest.ts", "changed", 8, 0,
                                HUNK_CR, True, None)],
              "why": "Stop the checkout from setting its own cookie", "question": None})
    d.update(kw)
    return d


FIX["ItemChange.running.json"] = change_fx("it_fx_chg_running", "running")
FIX["ItemChange.done.json"] = change_fx(
    "it_fx_chg_done", "done",
    files=[fchange("src/middleware/clearLegacyCookie.ts", "created", 14, 0,
                   HUNK_OK, True, None),
           fchange("src/server.ts", "moved", 0, 0, [], True, None,
                   was="src/http/server.ts")],
    why="Clear the old checkout cookie on the next request")
FIX["ItemChange.failed.json"] = change_fx(
    "it_fx_chg_failed", "failed",
    files=[fchange("assets/logo.png", "changed", None, None, [], True, None,
                   binary=True)],
    why="Resize the logo for the new header")
FIX["ItemChange.denied.json"] = change_fx(
    "it_fx_chg_denied", "denied",
    files=[fchange("config/prod.json", "deleted", None, 12, [], True, None)],
    why="Remove the old production config", question="qst_permission_denied")
FIX["ItemChange.stopped.json"] = change_fx(
    "it_fx_chg_stopped", "stopped",
    files=[fchange("src/pages/settings.tsx", "changed", 4, 2, [], False,
                   ref("blb_fx_chg_stopped", 640, "text/x-diff",
                       "@@ -12,4 +12,6 @@"))],
    why="Rename the settings page")
FIX["ItemChange.unknown.json"] = change_fx(
    "it_fx_chg_unknown", "unknown",
    files=[fchange("dist/index.html", "changed", None, None, [], False, None)],
    why="The process ended while the build wrote its output")

FIX["ItemQuestion.open.json"] = {
    "id": "it_fx_question_open", "rev": 1, "session": "s_example", "place": 40,
    "turn": "t3", "at": ago(minutes=1), "type": "question", "question": QUESTION_LOGIN}
FIX["ItemQuestion.closed.json"] = {
    "id": "it_fx_question_closed", "rev": 2, "session": "s_example", "place": 41,
    "turn": "t3", "at": ago(minutes=4), "type": "question", "question": QUESTION_DOCS}


def te_fx(id_, how_, **kw):
    d = fi_item(id_, "turn_end", place=18)
    d.update({"how": how_, "tokens": 31250, "cost": money(0.71),
              "duration_ms": 300000,
              "changes": {"files": 3, "added": 46, "removed": 6,
                          "ref": "blb_fx_t1_diff"}})
    d.update(kw)
    return d


FIX["ItemTurnEnd.done.json"] = te_fx("it_fx_te_done", "done")
FIX["ItemTurnEnd.interrupted.json"] = te_fx(
    "it_fx_te_interrupted", "interrupted", tokens=4200, cost=None,
    duration_ms=38000, changes=None)
FIX["ItemTurnEnd.stopped.json"] = te_fx(
    "it_fx_te_stopped", "stopped", tokens=285000, cost=money(1.15),
    duration_ms=1980000, changes=None)

MARK_WHAT = {
    "started": {"say": "Started in web-shop on fix/login-cookies"},
    "resumed": {"say": "Resumed from the transcript"},
    "cleared": {"say": "Context cleared."},
    "compacted": {"say": "Compacted 188k tokens to 42k", "before": 188000,
                  "after": 42000},
    "stopped": {"say": "Stopped: the 7 d Opus limit is used up."},
    "retried": {"say": "Trying again (2 of 5)."},
    "moved_profile": {"from": ACC["work"], "to": ACC["team"],
                      "say": "Moved from work to team."},
    "model": {"from": "opus-5.6", "to": "fable-5",
              "say": "Model changed from Opus 5.6 to Fable 5."},
    "effort": {"from": "medium", "to": "high", "say": "Effort changed to High."},
    "mode": {"from": "ask", "to": "accept_edits",
             "say": "Mode changed to Accept edits."},
    "rewound": {"say": "Rewound to before the second edit."},
    "goal": {"say": "Goal set: all login tests pass."},
    "ended": {"say": "Session ended."},
}
for what, extra in MARK_WHAT.items():
    d = fi_item("it_fx_mark_" + what, "mark", place=5)
    d.update({"what": what, "say": extra.get("say"), "from": extra.get("from"),
              "to": extra.get("to"), "before": extra.get("before"),
              "after": extra.get("after")})
    FIX["ItemMark.%s.json" % what] = d

FIX["ItemNote.plain.json"] = {
    "id": "it_fx_note_plain", "rev": 1, "session": "s_example", "place": 30,
    "turn": "t2", "at": ago(minutes=3), "type": "note",
    "say": "The test runner skipped 2 checkout tests because TEST_SCOPE=login is set.",
    "raw": None}
FIX["ItemNote.raw.json"] = {
    "id": "it_fx_note_raw", "rev": 1, "session": "s_example", "place": 31,
    "turn": "t2", "at": ago(minutes=3), "type": "note",
    "say": "The harness could not read its own log line.",
    "raw": ref("blb_fx_note_raw", 512, "text/plain", "WARN unknown tool output")}

# --- profiles
def fixture_profile(id_, name, type_, **kw):
    return make_profile(
        id_, kw.pop("rev", 2), name, kw.pop("harness", "claude"),
        kw.pop("provider", PROV["anthropic"]), type_,
        usage=kw.pop("usage", []), headline=kw.pop("headline", HEAD_NULL),
        **kw)


FIX["Profile.signed_out.json"] = fixture_profile(
    "prof_fx_signed_out", "lab", "login",
    login=login_missing("Signed out. No login is stored for this profile."),
    account=acct("acct_lab", "lab@example.net", "Max 5x"),
    available={"is": "no", "why": ["signed_out"], "say": "Signed out.",
               "until": None},
    reading=reading_off("Signed out."))
FIX["Profile.disabled.json"] = fixture_profile(
    "prof_fx_disabled", "team", "login", disabled=True,
    usage=[win("5h", "5h", 12, at(hours=4), 18000)],
    headline={"short": "5h", "long": None, "stock": None},
    available={"is": "no", "why": ["disabled"],
               "say": "Switched off; no slot or chain picks it.", "until": None})
FIX["Profile.balance.json"] = fixture_profile(
    "prof_fx_balance", "deepseek", "api_key", provider=PROV["deepseek"],
    endpoint="https://api.deepseek.example.net",
    usage=[fig("balance", "balance", "balance", "USD", left=31.40,
                 from_="provider",
                 pace={"per_hour": 0.33, "runs_out_at": at(days=4)},
                 text="about 4 d at this pace")],
    headline={"short": "balance", "long": "balance", "stock": "balance"})
FIX["Profile.token_grant.json"] = fixture_profile(
    "prof_fx_grant", "glm-grant", "token", harness=None, provider=PROV["zai"],
    usage=[fig("tokens", "tokens", "tokens", "tokens", used=1400000000.0,
                 left=2100000000.0, of=3500000000.0, expires_at=at(days=6),
                 model="glm-5.4", from_="provider")],
    headline={"short": "tokens", "long": "tokens", "stock": "tokens"})
FIX["Profile.usage_unreadable.json"] = fixture_profile(
    "prof_fx_unreadable", "deepseek", "api_key", provider=PROV["deepseek"],
    usage=[fig("balance", "balance", "balance", "USD", from_="provider",
                 state="stale", read_at=None)],
    reading={"state": "failed", "read_at": ago(minutes=5),
             "next_read_at": at(seconds=35),
             "say": "The provider returned 500 while reading the balance."},
    available={"is": "unknown", "why": ["not_polled"],
               "say": "The last usage read failed.", "until": None},
    unknown=["usage", "headline"])

# --- slot, chain, runs, services, actions, errors
FIX["Slot.off.json"] = {
    "id": SLOT_CLAUDE, "rev": 3, "type": "home", "name": "Claude Code",
    "harness": "claude", "provider": PROV["anthropic"], "service": None,
    "profiles": [], "resting": [], "chain": CHN_CLAUDE, "next": None,
    "off": {"by": "person", "since": ago(hours=3)}, "pending": None, "sessions": 0,
    "can": {"slot.set": True, "slot.set_chain": True}}

FIX["Chain.nobody_left.json"] = {
    "id": "chn_weekend", "rev": 2, "name": "Weekend", "harness": "claude",
    "members": [
        chain_member(ACC["work"], "spent",
                     [thr("thr_weekend_work_5h", "5h", "window", 95, 18000,
                          crossed=True)],
                     why_out="5h window reached its 95% threshold",
                     back_at=at(hours=1, minutes=20)),
        chain_member(ACC["team"], "disabled", [], why_out="Switched off"),
        chain_member(ACC["ultra"], "skipped", [], why_out="Signed out"),
        chain_member(ACC["deepseek"], "unknown", [],
                     why_out="The usage could not be read"),
    ],
    "order": "soonest_reset", "next": None, "when_out": "sign_out",
    "early": None, "say": "Every profile in this chain is spent, switched off, "
                          "signed out or unread; nothing can take over.",
    "used_by": {"slots": [], "sessions": 0},
    "can": {"chain.edit": True, "chain.set_members": True, "chain.edit_member": True,
            "chain.delete": True}}

RUN_LAUNCH_FX = launch_obj(FOLDER_WEB_SHOP, SP_WEB_SHOP, CHN_CLAUDE, "opus-5.6",
                           "high", "ask", "terminal", "Example session")
for state_name, run_state, run_outcome, ended, can in [
    ("starting", "starting", None, None,
     {"run.interrupt": True, "run.end": True, "run.move": True,
      "run.set_chain": True, "run.set_limits": True, "run.send_keys": True}),
    ("ended", "ended", "finished", ago(minutes=5),
     {"run.interrupt": {"why": "wrong_state", "fix": None},
      "run.end": {"why": "wrong_state", "fix": None},
      "run.move": True, "run.set_chain": True,
      "run.set_limits": {"why": "wrong_state", "fix": None}, "run.send_keys": True}),
    ("unknown", "unknown", None, None,
     {"run.interrupt": {"why": "wrong_state", "fix": None},
      "run.end": {"why": "wrong_state", "fix": None},
      "run.move": True, "run.set_chain": True,
      "run.set_limits": {"why": "wrong_state", "fix": None}, "run.send_keys": True}),
]:
    FIX["Run.%s.json" % state_name] = make_run(
        "run_fx_" + state_name, 2, "s_example", run_state, run_outcome,
        ACC["work"], CHN_CLAUDE, RUN_LAUNCH_FX, {"by": ["mod"], "terminal": None},
        ago(minutes=30), ended=ended, moves=MOVES_STD, can=can)

SERVICE_STATES = {
    "running": {"type": "extension", "name": "deck", "version": "0.4.2",
                "say": "Serving the deck on port 8090.",
                "address": "http://localhost:8090"},
    "starting": {"type": "plugin", "name": "rex", "version": "0.2.0",
                 "say": "Starting the plugin host."},
    "stopping": {"type": "daemon", "name": "clauth", "version": "1.0.0",
                 "say": "Stopping for a restart."},
    "stopped": {"type": "proxy", "name": "openrouter proxy", "version": "1.0.3",
                "say": "The config names a port in use."},
    "failing": {"type": "speech", "name": "speech", "version": "0.9.1",
                "say": "The speech service exited 3 times in a row.",
                "errors": [{"at": ago(minutes=2),
                            "say": "exit status 1: model file not found"}]},
    "blocked": {"type": "plugin", "name": "herdr plugin", "version": "0.3.1",
                "say": "Waiting for herdr to finish loading its plugins."},
    "missing": {"type": "rex", "name": "rex", "version": None,
                "say": "The rex plugin is not installed."},
    "off": {"type": "extension", "name": "summaries", "version": "0.1.4",
            "say": "Switched off in settings."},
}
for state_name, extra in SERVICE_STATES.items():
    s = {"id": "svc_fx_" + state_name, "rev": 2, "type": extra["type"],
         "name": extra["name"], "state": state_name, "say": extra.get("say"),
         "since": ago(minutes=3), "version": extra.get("version"),
         "update": None, "address": extra.get("address"), "stats": [],
         "errors": extra.get("errors", []), "views": [], "actions": [],
         "can": {"service.start": True, "service.stop": True,
                 "service.restart": True, "service.check": True}}
    if state_name == "stopped":
        s["can"].pop("service.stop")
        s["can"].pop("service.restart")
    FIX["Service.%s.json" % state_name] = s

FIX["Action.waits_confirm.json"] = {
    "id": "action_fx_delete", "rev": 1, "action": "session.delete", "on": "s_example",
    "by": S_DEVICE, "outcome": "running", "cause": None, "waiting_for": "question",
    "question": "qst_confirm_open", "made_at": ago(seconds=10), "result": None, "error": None}
FIX["Action.waits_signin.json"] = {
    "id": "action_fx_login", "rev": 1, "action": "profile.login", "on": ACC["lab"],
    "by": S_DEVICE, "outcome": "running", "cause": None, "waiting_for": "question",
    "question": "qst_sign_in_open", "made_at": ago(seconds=10), "result": None, "error": None}
FIX["Action.with_cause.json"] = {
    "id": "action_fx_chain", "rev": 1, "action": "session.send", "on": S_LOGIN,
    "by": snd("automation", RUL_GO_ON, "Go on with the upgrade"),
    "outcome": "done", "cause": {"type": "chain", "id": CHN_CLAUDE, "name": "claude"},
    "waiting_for": None, "question": None, "made_at": ago(minutes=3),
    "result": {"message": "msg_fx_1"}, "error": None}
FIX["Action.refused_closed.json"] = {
    "id": "action_fx_answer_closed", "rev": 1, "action": "question.answer", "on": QUESTION_DOCS,
    "by": S_DEVICE, "outcome": "refused", "cause": None, "waiting_for": None,
    "question": None, "made_at": ago(seconds=12), "result": None,
    "error": {"error": "closed",
              "say": "That question was already answered from the desk.",
              "retry": "no", "ran": "no", "fix": None, "field": None}}
FIX["Action.refused_save_exists.json"] = {
    "id": "action_fx_save_exists", "rev": 1, "action": "chain.save", "on": None,
    "by": S_DEVICE, "outcome": "refused", "cause": None, "waiting_for": None,
    "question": None, "made_at": ago(seconds=10), "result": None,
    "error": {"error": "moved",
              "say": "There is a chain with this id already.",
              "retry": "when_changed", "ran": "no", "fix": None, "field": None}}
FIX["Action.refused_too_late.json"] = {
    "id": "action_fx_interrupt_late", "rev": 1, "action": "session.interrupt",
    "on": S_LOGIN, "by": S_DEVICE, "outcome": "refused", "cause": None,
    "waiting_for": None, "question": None, "made_at": ago(seconds=8), "result": None,
    "error": {"error": "too_late",
              "say": "This action arrived after the turn it was meant for.",
              "retry": "no", "ran": "no", "fix": None, "field": None}}
FIX["NewAction.session.set_model.json"] = {
    "id": "action_fx_set_model", "action": "session.set_model", "on": S_LOGIN,
    "with": {"model": "haiku-5"}, "expect": {"model.live": "opus-5.6", "model.picked": None}}
FIX["NewAction.chain.set_members.json"] = {
    "id": "action_fx_members", "action": "chain.set_members", "on": CHAIN_CLAUDE["id"],
    "with": {"members": [m["id"] for m in reversed(CHAIN_CLAUDE["members"])]},
    "expect": {"members[].id": [m["id"] for m in CHAIN_CLAUDE["members"]]}}
FIX["NewAction.chain.edit_member.json"] = {
    "id": "action_fx_member", "action": "chain.edit_member", "on": CHAIN_CLAUDE["id"],
    "with": {"profile": CHAIN_CLAUDE["members"][0]["id"], "stop_here": True},
    "expect": {f"members[{CHAIN_CLAUDE['members'][0]['id']}].stop_here":
               CHAIN_CLAUDE["members"][0].get("stop_here")}}
FIX["Action.session.try.json"] = {
    "id": "action_fx_try", "rev": 1, "action": "session.try", "on": None, "by": S_DEVICE,
    "outcome": "done", "cause": None, "waiting_for": None, "question": None, "made_at": ago(seconds=3),
    "result": {
        "taken": taken(PROFILES["work"]["id"], "opus-5.6", "order", "First in the chain Claude."),
        "modes": [{"id": "ask", "name": "Ask", "says": "Asks before it edits or runs.",
                   "looser_than": [], "needs_yes": False}],
        "model": "opus-5.6", "effort": "high", "mode": "ask", "would_ask": ["folder_not_trusted"]},
    "error": None}
FIX["Action.session.try.unknown.json"] = dict(FIX["Action.session.try.json"], id="action_fx_try_unknown", result={
    "taken": taken(PROFILES["work"]["id"], None, "slot", "The profile codex signs in with."),
    "modes": None, "model": None, "effort": None, "mode": None, "would_ask": None})
FIX["ProjectPage.list.json"] = {"projects": [PROJECTS[SP_DOCS_SITE], PROJECTS[SP_DOWNLOADS]], "next": None}
FIX["Error.unavailable.json"] = {"error": "unavailable", "say": "This version of clauth does not have this yet.",
                                 "retry": "no", "ran": "no", "fix": None, "field": None}
FIX["NewAction.with_until.json"] = {
    "id": "action_fx_interrupt_late", "action": "session.interrupt", "on": S_LOGIN,
    "with": {"turn": "t3"}, "expect": None, "until": ago(seconds=5)}

ERR = {
    "400": {"error": "bad_request",
            "say": "The action's `with` has no `text` field.", "retry": "no",
            "ran": "no", "fix": None, "field": "/actions/0/with/text"},
    "401": {"error": "no_device",
            "say": "This device is not paired with the computer any more. Pair it again.",
            "retry": "no", "ran": "no", "fix": None, "field": None},
    "403": {"error": "needs_right",
            "say": "This device may look only; it cannot send prompts.",
            "retry": "when_changed", "ran": "no", "fix": "device.set_rights",
            "field": None},
    "404": {"error": "no_object", "say": "There is no session with this id.",
            "retry": "no", "ran": "no", "fix": None, "field": None},
    "moved": {"error": "moved",
              "say": "The session changed since you read it. Its current state "
                     "is already on your topic.",
              "retry": "when_changed", "ran": "no", "fix": None, "field": None},
    "closed": {"error": "closed",
               "say": "That question was already answered from the desk.",
               "retry": "no", "ran": "no", "fix": None, "field": None},
    "id_reused": {"error": "id_reused",
                  "say": "This action id was already used with a different body.",
                  "retry": "no", "ran": "no", "fix": None, "field": None},
    "too_late": {"error": "too_late",
                 "say": "This action arrived after the turn it was meant for.",
                 "retry": "no", "ran": "no", "fix": None, "field": None},
    "413": {"error": "too_large",
            "say": "The file is 22 MB; this computer takes files up to 10 MB.",
            "retry": "no", "ran": "no", "fix": None, "field": None},
    "429": {"error": "too_many_requests",
            "say": "Too many requests. Try again in 30 seconds.",
            "retry": {"after_s": 30}, "ran": "no", "fix": None, "field": None},
    "503": {"error": "unavailable",
            "say": "The daemon is restarting and did not take the action.",
            "retry": {"after_s": 120}, "ran": "no", "fix": None, "field": None},
}
for key, val in ERR.items():
    FIX["Error.%s.json" % key] = val

# --- pages and route answers
FIX["SessionPage.list.json"] = {
    "sessions": [card(SESSIONS[k]) for k in
                 [S_LOGIN, S_DOCS, S_PLAN, S_BUCKET, S_PTESTS, S_PHOTO]],
    "next": "cur_20261227T180000Z",
}

FIX["ItemPage.page.json"] = {
    "items": [LOGIN_ITEMS[19], LOGIN_ITEMS[20]],
    "questions": [],
    "older": "it_login_19",
    "newer": "it_login_22",
    "reset": False,
}


def model_obj(id_, name, by, window, max_output, sees, effort_levels,
              effort_default, price_in, price_out, cached, cache_write):
    fact_from = {"source": "provider", "at": "2026-11-02"}
    return {
        "id": id_, "name": name, "by": by,
        "window": {"value": window, "from": fact_from},
        "max_output": {"value": max_output, "from": fact_from},
        "sees_pictures": sees,
        "effort": {"levels": effort_levels, "default": effort_default,
                   "from": fact_from} if effort_levels else None,
        "price": {"currency": "USD", "per": 1000000, "input": price_in,
                  "output": price_out, "cached": cached, "cache_write": cache_write,
                  "peak": None, "from": {"source": "price list", "at": "2026-11-20"}},
    }


OFFER_MODELS = [
    ("opus-5.6", "Opus 5.6", "Anthropic", 200000, 64000, True,
     ["low", "medium", "high", "max"], "high", 15.0, 75.0, 1.5, 18.75,
     ["opus"], True, ago(hours=1), None, {"tokens_per_s": 214.0, "refused": 0}),
    ("fable-5", "Fable 5", "Anthropic", 200000, 64000, True,
     ["medium", "high"], "high", 4.0, 20.0, 0.4, 5.0,
     ["fable"], True, ago(days=2), money(0.90), {"tokens_per_s": 188.0, "refused": 1}),
    ("deepseek-v4-pro", "DeepSeek V4 Pro", "DeepSeek", 1000000, 64000, False,
     ["low", "medium", "high"], "high", 0.55, 2.19, 0.14, None,
     [], True, ago(days=5), None, {"tokens_per_s": 61.0, "refused": 0}),
    ("sonnet-5", "Sonnet 5", "Anthropic", 200000, 64000, True,
     ["low", "medium", "high"], "medium", 3.0, 15.0, 0.3, 3.75,
     ["sonnet"], False, ago(minutes=50), None, None),
    ("qwen-4-coder", "Qwen 4 Coder", "Alibaba", 262144, 32768, False,
     [], None, 0.4, 1.2, None, None,
     [], False, ago(minutes=25), None, None),
    ("haiku-5", "Haiku 5", "Anthropic", 200000, 32000, True,
     ["low", "medium", "high"], "medium", 0.8, 4.0, 0.08, 1.0,
     ["haiku"], False, ago(minutes=10), None, None),
]
offers = []
for (mid, name, by, win, maxout, sees, levels, eff_def, pin, pout, cached, cw,
     as_, fav, last_used, costs, seen) in OFFER_MODELS:
    offers.append({
        "model": model_obj(mid, name, by, win, maxout, sees, levels, eff_def,
                           pin, pout, cached, cw),
        "profile": ACC["router"], "harness": "claude", "model_id": mid, "aliases": as_,
        "switch_to": {"live": "yes", "cache": "lost"},
        "change_effort": {"live": "yes", "cache": "kept"},
        "costs_now": costs, "seen": seen,
        "marks": {"favorite": fav, "last_used": last_used}})
FIX["OfferPage.models.json"] = {
    "offers": offers, "next": None, "whole": True, "read_at": ago(minutes=1)}

FIX["SlashCommandPage.slash_commands.json"] = {
    "slash_commands": [
        {"name": "/compact", "says": "Summarise the conversation to free context.",
         "hint": "[what to keep]", "from": "harness", "plugin": None,
         "use_instead": "session.compact", "closed": None},
        {"name": "/clear", "says": "Start a fresh conversation and keep this one in the list.",
         "hint": None, "from": "harness", "plugin": None, "use_instead": "session.clear",
         "closed": None},
        {"name": "/plan", "says": "Switch the session to plan mode.", "hint": None,
         "from": "harness", "plugin": None, "use_instead": "session.set_mode",
         "closed": None},
        {"name": "/model", "says": "Pick the model for the next turn.",
         "hint": "[model]", "from": "harness", "plugin": None,
         "use_instead": "session.set_model", "closed": None},
        {"name": "/deploy", "says": "Open the deploy dialog in the terminal.",
         "hint": None, "from": "project", "plugin": None, "use_instead": None,
         "closed": "Only at the desk."},
        {"name": "/review", "says": "Review the pending changes with the review kit.",
         "hint": None, "from": "skill", "plugin": "clauthor", "use_instead": None,
         "closed": None},
        {"name": "/release", "says": "Cut a release from the repository's checklist.",
         "hint": None, "from": "plugin", "plugin": "clauthor", "use_instead": None,
         "closed": None},
        {"name": "/fix-login", "says": "Check the login tests and the cookie order.",
         "hint": None, "from": "person", "plugin": None, "use_instead": None,
         "closed": None},
    ]}

hit_text = "Which cookie should win when both are set?"
FIX["SearchPage.search.json"] = {
    "hits": [
        {"session": S_LOGIN, "title": "Fix the login loop", "project": SP_WEB_SHOP,
         "item": "it_login_10", "who": "agent", "at": T(2026, 12, 27, 18, 4, 40),
         "words": "The checkout cookie is never cleared. This removes it on every login:",
         "spans": [[4, 12]]},
        {"session": S_LOGIN, "title": "Fix the login loop", "project": SP_WEB_SHOP,
         "item": "it_login_40", "who": "agent", "at": T(2026, 12, 27, 18, 29, 0),
         "words": hit_text, "spans": [[6, 12]]},
        {"session": S_LOGIN, "title": "Fix the login loop", "project": SP_WEB_SHOP,
         "item": None, "who": "title", "at": T(2026, 12, 27, 18, 2, 0),
         "words": "Fix the login loop", "spans": [[0, 16]]},
    ],
    "next": None, "whole": True}

FIX["FolderPage.folder.json"] = {
    "path": FOLDER_WEB_SHOP,
    "entries": [
        {"name": "src", "type": "folder", "bytes": None, "changed": ago(minutes=20),
         "git": None, "repo": False},
        {"name": "test", "type": "folder", "bytes": None, "changed": ago(minutes=20),
         "git": None, "repo": False},
        {"name": "public", "type": "folder", "bytes": None, "changed": ago(days=3),
         "git": None, "repo": False},
        {"name": "docs", "type": "link", "bytes": None, "changed": None, "git": None,
         "repo": False},
        {"name": "package.json", "type": "file", "bytes": 1240, "changed": ago(days=4),
         "git": None, "repo": False},
        {"name": "package-lock.json", "type": "file", "bytes": 184320,
         "changed": ago(days=4), "git": "changed", "repo": False},
        {"name": "README.md", "type": "file", "bytes": 3180, "changed": ago(minutes=25),
         "git": "changed", "repo": False},
        {"name": "tsconfig.json", "type": "file", "bytes": 640, "changed": ago(days=10),
         "git": None, "repo": False},
        {"name": ".env.local", "type": "file", "bytes": 212, "changed": ago(days=1),
         "git": "ignored", "repo": False},
    ],
    "next": None}

CHANGE_FILES = [
    fchange("src/auth/session.ts", "changed", 10, 2, AUTH_HUNKS, True, None),
    fchange("src/checkout/guest.ts", "changed", 8, 0, GUEST_HUNKS, False,
            ref("blb_diff_guest", 940, "text/x-diff", "@@ -20,6 +20,14 @@")),
    fchange("test/login.test.ts", "changed", 28, 4, LOGIN_TEST_HUNKS, False,
            ref("blb_diff_login_test", 2640, "text/x-diff", "@@ -40,4 +40,28 @@")),
    fchange("src/middleware/clearLegacyCookie.ts", "changed", 14, 0,
            LEGACY_TS_HUNKS, True, None),
    fchange("src/server.ts", "changed", 3, 1, SERVER_TS_HUNKS, True, None),
    fchange("docs/login.md", "changed", 42, 18, [], False,
            ref("blb_diff_login_doc", 3100, "text/x-diff", None)),
    fchange("src/auth/readSession.ts", "changed", 43, 27, [], False,
            ref("blb_diff_read_session", 3480, "text/x-diff", None)),
]
FIX["ChangesPage.changes.json"] = {
    "files": CHANGE_FILES,
    "commits": [
        {"id": "9c4a1f2", "title": "Clear the leftover checkout cookie on login",
         "by": "work", "at": ago(minutes=25), "pushed": False},
        {"id": "4d81b0e", "title": "Clear the legacy cookie on the next page view",
         "by": "work", "at": ago(minutes=15), "pushed": False}],
    "read_at": ago(minutes=3)}

HIST_COSTS = [18.1, 22.4, 9.7, 31.0, 27.5, 12.2, 24.6]
HIST_TOKENS_M = [29, 35, 14, 52, 44, 19, 38.2]
HIST_PEAKS = [208, 241, 187, 320, 284, 221, 388]
hist_rows = []
for i in range(7):
    date = "2026-12-%02d" % (21 + i)
    total = int(HIST_TOKENS_M[i] * 1000000)
    row = {
        "at": date,
        "tokens": {"input": int(total * 0.30), "output": int(total * 0.10),
                   "cache_read": int(total * 0.50), "cache_write": int(total * 0.10)},
        "cost": money(HIST_COSTS[i]),
        "peak_tokens_per_s": float(HIST_PEAKS[i]),
        "mean_tokens_per_s": float(HIST_PEAKS[i] // 3),
        "sessions": 8 + i, "messages": 40 + 6 * i, "steps": 180 + 25 * i,
    }
    if i == 6:
        row["split"] = [
            {"of": "claude", "name": "Claude Code", "tokens": 23302000,
             "cost": money(14.40)},
            {"of": "codex", "name": "Codex", "tokens": 5348000,
             "cost": money(3.60)},
            {"of": "agy", "name": "Antigravity", "tokens": 1910000,
             "cost": money(1.10)},
            {"of": "shunt", "name": "shunt", "tokens": 7640000,
             "cost": money(5.50)},
        ]
    hist_rows.append(row)


def point(d, h, used):
    return {"at": at_dt(2026, 12, d, h, 0), "used": used}


FIX["HistoryPage.week.json"] = {
    "by": "day", "zone": "Europe/Amsterdam", "rows": hist_rows,
    "usage": [
        {"profile": ACC["work"], "usage_id": "7d:opus",
         "points": [point(24, 18, 41.0), point(26, 9, 68.0),
                    point(27, 16, 100.0)]},
        {"profile": ACC["ultra"], "usage_id": "7d",
         "points": [point(25, 12, 52.0), point(26, 20, 71.0),
                    point(27, 18, 88.0)]},
    ]}

FIX["SchemaPage.build.json"] = {
    "routes": [
        {"route": "GET /hello", "right": "read"}, {"route": "GET /schema", "right": "read"},
        {"route": "GET /stream", "right": "read"}, {"route": "POST /actions", "right": "by action"},
        {"route": "GET /sessions/{id}/items", "right": "read"}, {"route": "GET /file", "right": "files"}],
    "rights": [
        {"right": "read", "says": "Read everything this device may see.",
         "risk": None},
        {"right": "control", "says": "Act on what runs.", "risk": None},
        {"right": "sessions",
         "says": "Start, resume, fork and delete sessions; write rules.",
         "risk": "A session can run anything on the computer."},
        {"right": "terminal", "says": "Terminals and raw keys.",
         "risk": "A terminal can run anything on the computer."},
        {"right": "profiles", "says": "Log in, add, spend resets, delete.",
         "risk": "The device can add or remove logins."},
    ],
    "actions": [
        {"action": "session.send", "agents": True, "on": "session", "right": "control",
         "kept": True, "says": "The action's id is the message's id.",
         "with": {"to": {"type": "array", "items": {"type": "string"}},
                  "text": {"type": "string"},
                  "files": {"type": "array", "items": {"type": "string"}},
                  "when": {"$ref": "#/$defs/When"}},
         "asks": [], "refuses": ["ended", "went_on", "files_unsupported", "too_large"]},
        {"action": "rule.try", "agents": False, "on": "rule", "right": "read",
         "kept": False, "says": "Says what it would do now and does nothing.",
         "with": {}, "asks": [], "refuses": []},
        {"action": "setting.set", "agents": False, "on": "setting", "right": "settings",
         "kept": True, "says": "A setting names its own right where another one is needed.",
         "with": {"value": {}}, "asks": ["risk"],
         "refuses": ["invalid", "needs_another", "from_environment"]},
    ],
    "settings": [{"key": "question.keep"}, {"key": "chain.spend_budget"},
                 {"key": "serve.listen"}],
    "events": [
        {"event": "session.waiting", "says": "A session started to wait on a question.",
         "fields": [{"name": "type", "type": "text", "kind": None}]},
        {"event": "usage.threshold_crossed", "says": "A usage of a profile crossed its threshold.",
         "fields": [{"name": "usage_id", "type": "text", "kind": None},
                    {"name": "used", "type": "number", "kind": None},
                    {"name": "left", "type": "number", "kind": None},
                    {"name": "direction", "type": "text", "kind": None}]},
        {"event": "chain.exhausted", "says": "Every profile in a chain is out.",
         "fields": [{"name": "next_reset_at", "type": "time", "kind": None},
                    {"name": "id", "type": "id", "kind": "chain"}]},
    ]}

FIX["LogPage.log.json"] = {
    "lines": [
        {"at": ago(minutes=45), "level": "error", "part": "openrouter proxy",
         "say": "stopped: listen tcp :8444: bind: address already in use"},
        {"at": ago(minutes=45), "level": "warn", "part": "shunt",
         "say": "pool-dan rests: 5h window spent, back in 50 min"},
        {"at": ago(minutes=30), "level": "info", "part": "zcode proxy",
         "say": "update 1.2.1 is ready"},
        {"at": at(minutes=-6), "level": "info", "part": "clauth",
         "say": "started version 1.0.0 on desktop.home-net.example.net:8443"},
    ],
    "next": None}

FIX["Hello.hello.json"] = HELLO = {
    "id": HOST_ID, "name": "desktop", "version": "1.0.0", "contract": 1,
    "engine_in": "daemon", "stays": True,
    "fingerprint": "9f2c4a7b1e6d8053c1a4e7f2b9d60835a1c4e7f2b9d60835a1c4e7f2b9d60835",
    "features": ["files", "terminal", "herdr", "rex", "speech", "push", "worktree",
                 "services"],
    "device": {"id": DEV_S23, "name": "S23+", "rights": DEVICE_RIGHTS},
    "limits": {"file_bytes": 10485760, "files_per_message": 10,
               "message_bytes": 65536, "page": 40},
    "off": [], "provisional": ["job", "job_kind", "claim", "capacity", "away"], "now": NOW_ISO}

FIX["ActionAnswers.done.json"] = {"actions": [
    {"id": "action_done_1", "rev": 1, "action": "session.pin", "on": S_LOGIN,
     "by": S_DEVICE, "outcome": "done", "cause": None, "waiting_for": None,
     "question": None, "made_at": ago(seconds=30), "result": None, "error": None},
    {"id": "action_done_2", "rev": 1, "action": "session.send", "on": S_SUMMER,
     "by": S_DEVICE, "outcome": "refused", "cause": None, "waiting_for": None,
     "question": None, "made_at": ago(seconds=30), "result": None,
     "error": {"error": "wrong_state",
               "say": "This session has ended. Resume it before you send a message.",
               "retry": "when_changed", "ran": "no", "fix": "session.resume",
               "field": None}},
    {"id": "action_done_3", "rev": 1, "action": "session.rename", "on": S_SUMMER,
     "by": S_DEVICE, "outcome": "refused", "cause": None, "waiting_for": None,
     "question": None, "made_at": ago(seconds=30), "result": None,
     "error": {"error": "not_run",
               "say": "An earlier action in the list was refused, so this one did not run.",
               "retry": "no", "ran": "no", "fix": None, "field": None}},
]}

FIX["Stored.stored.json"] = {"file": {
    "id": "fil_9c1a", "name": "screenshot.png", "bytes": 48213,
    "media": "image/png",
    "picture": {"width": 1280, "height": 720, "thumb": "blb_9c1a_thumb"},
    "state": "here"}}

FIX["Summary.summary.json"] = {
    "since": ago(hours=2, minutes=10),
    "say": "2 sessions finished, 3 need an answer, and work reached its 7 d Opus "
           "limit. Upgrade to Flutter 3.50 goes on at the reset, in 9 h.",
    "facts": {"finished": 2, "asked": 3, "stopped": 1},
    "cost": None}

FIX["Command.running.json"] = BUCKET_COMMAND

FIX["FileChange.changed.json"] = CHANGE_FILES[0]

FIX["Model.model.json"] = model_obj(
    "opus-5.6", "Opus 5.6", "Anthropic", 200000, 64000, True,
    ["low", "medium", "high", "max"], "high", 15.0, 75.0, 1.5, 18.75)

FIX["Speed.service.json"] = {
    "id": "spd_service_shunt", "rev": 1,
    "of": {"kind": "service", "id": SVC_SHUNT}, "tokens_per_s": 187.0,
    "mean_5m": 171.0, "mean_1h": 180.0, "spend_per_h": money(2.85)}

for state_name, upd in [
    ("stopping", None),
    ("updating", {"version": "1.0.1", "state": "installing",
                  "notes": "Installing the update; the daemon restarts when it is done."}),
]:
    FIX["Host.%s.json" % state_name] = {
        "id": HOST_ID, "rev": 5, "name": "desktop", "version": "1.0.0",
        "state": state_name, "update": upd,
        "awake": {"kept": False, "why": None, "until": None, "rule": None},
        "can": host_can(update_ready=upd is not None),
        "counts": {"working": 0, "waiting": 0, "stopped": 0, "unread": 0},
        "up_since": at(days=-6)}

for state_name in ("idle", "done", "unknown"):
    FIX["Terminal.%s.json" % state_name] = {
        "id": "trm_fx_" + state_name, "rev": 1,
        "title": "web-shop dev server", "program": "npm", "project": SP_WEB_SHOP,
        "session": S_LOGIN, "from": "herdr", "state": state_name,
        "size": {"columns": 120, "rows": 32}, "held_by": None,
        "can": {"terminal.send_keys": True, "terminal.send_text": True,
                "terminal.close": True}}

FIX["Message.running.json"] = {
    "id": "msg_fx_running", "rev": 2, "by": S_DEVICE,
    "to": [{"session": S_LOGIN, "start": None, "item": None,
            "outcome": "running", "waiting_for": None, "error": None}],
    "cause": None, "observed": False,
    "text": "Try the checkout page after that.", "rest": None, "files": [],
    "when": {"is": "now"}, "outcome": "running", "waiting_for": None,
    "due": None, "error": None, "made_at": ago(seconds=20),
    "can": MSG_FRAME_CAN_CLOSED}
FIX["Message.refused.json"] = {
    "id": "msg_fx_refused", "rev": 2, "by": S_DEVICE,
    "to": [{"session": S_SUMMER, "start": None, "item": None,
            "outcome": "refused", "waiting_for": None,
            "error": {"error": "wrong_state",
                      "say": "This session has ended. Resume it before you send a message.",
                      "retry": "when_changed", "ran": "no",
                      "fix": "session.resume", "field": None}}],
    "cause": None, "observed": False,
    "text": "Please carry on with the plan.", "rest": None, "files": [],
    "when": {"is": "now"}, "outcome": "refused", "waiting_for": None,
    "due": None,
    "error": {"error": "wrong_state",
              "say": "This session has ended. Resume it before you send a message.",
              "retry": "when_changed", "ran": "no", "fix": "session.resume",
              "field": None},
    "made_at": ago(minutes=2),
    "can": MSG_FRAME_CAN_CLOSED}
FIX["Message.waiting_reset.json"] = {
    "id": "msg_fx_reset", "rev": 1,
    "by": snd("automation", RUL_GO_ON, "Go on with the upgrade", False),
    "to": [{"session": S_FLUTTER, "start": None, "item": None,
            "outcome": "accepted", "waiting_for": "reset", "error": None}],
    "cause": {"type": "rule", "id": RUL_GO_ON, "name": "Go on with the upgrade"},
    "observed": False,
    "text": "Go on with the upgrade.", "rest": None, "files": [],
    "when": {"is": "reset", "profile": ACC["work"], "usage_id": "7d:opus"},
    "outcome": "accepted", "waiting_for": "reset", "due": at(hours=9),
    "error": None, "made_at": ago(minutes=26),
    "can": {"message.edit": True, "message.cancel": True,
            "message.send_now": True}}
FIX["Message.observed.json"] = {
    "id": "msg_fx_observed", "rev": 1,
    "by": snd("session", S_H_CHECK, "Check the copied files", False),
    "to": [{"session": S_BUCKET, "start": None, "item": None,
            "outcome": "accepted", "waiting_for": None, "error": None}],
    "cause": None, "observed": True,
    "text": "812 of 1,204 files match their checksums so far.", "rest": None,
    "files": [],
    "when": {"is": "now"}, "outcome": "accepted", "waiting_for": None,
    "due": None, "error": None, "made_at": ago(seconds=30),
    "can": MSG_FRAME_CAN_CLOSED}

NOTIFICATION_FIX = {
    "stopped": ("A session stopped with an error.", "Upgrade to Flutter 3.50",
                "soon", S_FLUTTER, None, None),
    "limit_near": ("work's 5h window is at 88%, near its threshold at 95%.",
                   "work is near its 5h threshold", "soon", None, ACC["work"], None),
    "moved_profile": ("The claude chain moved work's sessions to team.",
                      "Claude Code moved to team", "fyi", None, ACC["team"], None),
    "login_failing": ("The login of lab is refused by the provider.",
                      "lab cannot sign in", "soon", None, ACC["lab"], None),
    "plan_ending": ("The Team plan of team ends on 2027-01-05.",
                    "team's plan ends soon", "fyi", None, ACC["team"], None),
    "check_failed": ("The checks of pull request 31 failed.",
                     "notes-app checks failed", "soon", None, None, None),
    "incident": ("The provider reports an incident with model requests.",
                 "Provider incident", "fyi", None, None, None),
    "rule_ran": ("Merge the docs branch ran at 18:00 and merged into main.",
                       "Merge the docs branch ran", "fyi", S_MERGE, None, None),
    "capacity_low": ("Memory pressure is over 40%; 2 sessions wait to start.",
                     "This computer is full", "soon", None, None, None),
    "away_ended": ("1 session finished while you were away; 3 questions wait.",
                   "Welcome back", "fyi", None, None, None),
    "access_changed": ("There is a new rule: Merge the docs branch if the checks pass.",
                       "Publish the new docs made a rule", "now", S_DOCS, None, None),
}
FIX["Hello.desk.json"] = {**HELLO, "fingerprint": None, "device": {"id": "desk", "name": "desktop", "rights": [
    "read", "control", "sessions", "files", "git", "terminal", "profiles", "settings", "services", "devices", "programs"]}}
FIX["Hello.nobody.json"] = {**HELLO, "fingerprint": None, "device": {"id": "nobody", "name": "unknown program", "rights": ["read"]}}
for type_name, (say, title, weight, session, profile, service) in NOTIFICATION_FIX.items():
    n = notification("nt_fx_" + type_name, type_name, ago(minutes=10), say, title, weight,
               session=session, profile=profile, service=service)
    if type_name == "incident":
        n["url"] = "https://status.example.net/incidents/4210"
        n["incident"] = {
            "vendor": "Anthropic", "impact": "minor", "phase": "monitoring",
            "started_at": ago(minutes=18),
            "parts": [{"name": "claude.ai", "is": "degraded"},
                      {"name": "API", "is": "operational"}],
            "updates": [
                {"at": ago(minutes=18), "phase": "investigating",
                 "say": "We are looking into elevated error rates."},
                {"at": ago(minutes=6), "phase": "monitoring",
                 "say": "A fix is out and error rates are falling."}]}
    FIX["Notification.%s.json" % type_name] = n

# --- pushes, client frames, subscription, views
FIX["Push.question.json"] = {
    "v": 1, "host": HOST_ID, "type": "question", "at": ago(seconds=5),
    "question": QUESTION_DOCS, "basis": 1, "session": S_DOCS, "title": "Publish the new docs",
    "text": "npm run build && rsync -a --delete dist/ docs@web:/srv/docs",
    "whole": True, "notification": None, "notification_type": None}
FIX["Push.question_closed.json"] = {
    "v": 1, "host": HOST_ID, "type": "question_closed", "at": ago(seconds=4),
    "question": QUESTION_DOCS, "basis": 1, "session": S_DOCS, "title": "Publish the new docs",
    "text": None, "whole": False, "notification": None, "notification_type": None}
FIX["Push.notification.json"] = {
    "v": 1, "host": HOST_ID, "type": "notification", "at": ago(seconds=5),
    "question": None, "basis": None, "session": S_FLUTTER,
    "title": "Upgrade to Flutter 3.50", "text": "work reached its 7 d Opus limit.",
    "whole": False, "notification": NT_FLUTTER, "notification_type": "limit_spent"}

FIX["ClientFrame.topics.json"] = {
    "op": "topics",
    "add": [{"topic": "inbox", "n": 90000},
            {"topic": "chat:" + S_LOGIN, "n": None}],
    "drop": ["speed"]}
FIX["ClientFrame.shows.json"] = {"op": "shows", "session": S_LOGIN, "front": True}
FIX["ClientFrame.actions.json"] = {
    "op": "actions", "tag": "tag_pin_1",
    "actions": [
        {"id": "action_cf_pin", "action": "session.pin", "on": S_LOGIN},
        {"id": "action_cf_seen", "action": "session.mark_read", "on": S_LOGIN,
         "with": {"item": "it_login_40"}}],
    "stop_on_refusal": True}

FIX["Subscription.browser.json"] = {
    "endpoint": "https://push.example.net/send/9c1a7f3e2b",
    "p256dh": "BEx7r7F2jQ4wY1b0vYyG3Q2dH8k4mQ9cS1pX6zL0eN8y2cVbQ4rG5tK7wP0aZ1xM2n",
    "auth": "c2VjcmV0LWF1dGgtZm9yLXRoZS1leGFtcGxl"}

EXT_WEATHER = "svc_weather_of_models"
WEATHER_PRESS_REFRESH = {
    "label": "Refresh",
    "action": {"action": "service.run_action", "on": EXT_WEATHER,
            "with": {"action": "refresh", "row": None, "with": {}}},
    "danger": False, "confirm": None}
FIX["Service.weather_extension.json"] = {
    "id": EXT_WEATHER, "rev": 1, "type": "extension",
    "name": "weather-of-models", "state": "running",
    "say": "Shows the weather over each model.", "since": ago(hours=2),
    "version": "0.3.0", "update": None, "address": "http://localhost:8095",
    "stats": [], "errors": [],
    "views": ["view_weather_header", "view_weather_page", "view_weather_tab",
              "view_weather_now", "view_weather_badge", "view_weather_menu"],
    "actions": [{"id": "refresh", "name": "Refresh",
              "says": "Read the forecast again.", "with": None,
              "right": "read", "asks_first": False}],
    "can": {"service.restart": True, "service.stop": True,
            "service.check": True}}

FIX["View.header.json"] = {
    "id": "view_weather_header", "rev": 3, "of": EXT_WEATHER,
    "place": "header", "target": None, "title": "Model forecast",
    "short": "Fair", "state": "good",
    "body": [
        {"type": "text",
         "text": "Clear skies over the Opus window; a 15% chance of rate limits this evening."},
        {"type": "buttons", "presses": [WEATHER_PRESS_REFRESH]}],
    "as_of": None, "can": {"view.delete": True}}

FIX["View.page.json"] = {
    "id": "view_weather_page", "rev": 4, "of": EXT_WEATHER,
    "place": "page", "target": None, "title": "Weather of models",
    "short": None, "state": None,
    "body": [
        {"type": "text", "text": "Which models are in the clear today."},
        {"type": "facts", "rows": [
            {"name": "Station", "value": "desktop", "state": None, "copy": False},
            {"name": "Updated", "value": "2 min ago", "state": "idle",
             "copy": False}]},
        {"type": "list", "name": "Models", "rows": [
            {"id": "opus-5.6", "label": "Opus 5.6", "detail": "Clear, 18 C",
             "value": "Good", "state": "good", "open": "view_weather_page",
             "presses": [WEATHER_PRESS_REFRESH]},
            {"id": "sonnet-5", "label": "Sonnet 5", "detail": "Light rain, 14 C",
             "value": "Fair", "state": "warn", "open": None,
             "presses": []}],
         "more": {"label": "All models",
                  "action": {"action": "service.run_action", "on": EXT_WEATHER,
                          "with": {"action": "list_all", "row": None, "with": {}}},
                  "danger": False, "confirm": None}},
        {"type": "chart", "name": "Clarity", "unit": "percent", "shape": "line",
         "points": [["06:00", 72], ["12:00", 88], ["18:00", 64]]},
        {"type": "picture", "picture": ITEM_FILE, "says": "Sky over the model yard."},
        {"type": "code", "text": "forecast: fair\nmodels: 6", "language": "text"}],
    "as_of": None, "can": {"view.delete": True}}

FIX["View.tab.json"] = {
    "id": "view_weather_tab", "rev": 2, "of": EXT_WEATHER,
    "place": "tab", "target": None, "title": "Model weather",
    "short": None, "state": None,
    "body": [
        {"type": "usage",
         "usage": fig("clarity", "window", "Clarity", "percent", used=82.0,
                       of=100.0, length_s=18000, resets_at=at(hours=6),
                       from_="provider", read_at=ago(seconds=40))},
        {"type": "bar", "label": "Wind headroom", "share": 0.72, "value": "72%",
         "mark": 0.8, "state": "good"},
        {"type": "form",
         "fields": {"type": "object", "required": ["place"],
                    "properties": {"place": {"type": "string", "title": "Place"}}},
         "values": {"place": "desktop"},
         "press": {"label": "Set place",
                   "action": {"action": "service.run_action", "on": EXT_WEATHER,
                           "with": {"action": "set_place", "row": None, "with": {}}},
                   "danger": False, "confirm": None}}],
    "as_of": None, "can": {"view.delete": True}}

FIX["View.now.json"] = {
    "id": "view_weather_now", "rev": 1, "of": EXT_WEATHER,
    "place": "now", "target": None, "title": "Now",
    "short": "18 C", "state": "idle",
    "body": [{"type": "text",
              "text": "Opus 5.6 is in the clear; rate limits are unlikely."}],
    "as_of": None, "can": {"view.delete": True}}

FIX["View.badge.json"] = {
    "id": "view_weather_badge", "rev": 1, "of": EXT_WEATHER,
    "place": "badge", "target": {"kind": "profile", "id": None},
    "title": "Weather", "short": "Fair", "state": "good",
    "body": [{"type": "text", "text": "Weather for every profile."}],
    "as_of": None, "can": {"view.delete": True}}

FIX["View.menu.json"] = {
    "id": "view_weather_menu", "rev": 1, "of": EXT_WEATHER,
    "place": "menu", "target": {"kind": "session", "id": None},
    "title": "Weather", "short": None, "state": None,
    "body": [
        {"type": "buttons", "presses": [
            {"label": "Weather for this session",
             "action": {"action": "service.run_action", "on": EXT_WEATHER,
                     "with": {"action": "session_weather", "row": None, "with": {}}},
             "danger": False, "confirm": None},
            {"label": "Reset forecast",
             "action": {"action": "service.run_action", "on": EXT_WEATHER,
                     "with": {"action": "reset", "row": None, "with": {}}},
             "danger": True,
             "confirm": "Reset the forecast for every model?"}]}],
    "as_of": None, "can": {"view.delete": True}}

# --- work that outlives a session, and the rest of 1.1
FIX["Job.whole.json"] = dict(JOBS[0], brief=dict(JOBS[0]["brief"], tasks=BUCKET_PLAN_ITEMS))
FIX["Job.waiting.json"] = dict(
    JOBS[1], state={"is": "waiting", "since": ago(minutes=3), "why": "question",
                    "say": "Start the next session with this brief?", "question": "qst_job_next"})
FIX["JobKind.review.json"] = JOB_KINDS[0]
FIX["JobVersions.two.json"] = {"versions": [
    {"n": 2, "at": ago(minutes=14), "session": S_BUCKET, "bytes": 7310, "kept": True, "decisions_changed": True},
    {"n": 1, "at": ago(hours=5), "session": None, "bytes": 5120, "kept": True, "decisions_changed": False}]}
FIX["Taken.auto.json"] = taken(ACC["team"], "opus-5.6", "order", "team, the first of the chain with Opus left.",
                               [(ACC["work"], "spent")])
FIX["Claim.left_behind.json"] = CLAIMS[1]
FIX["Capacity.full.json"] = dict(
    CAPACITY, measures=[dict(CAPACITY["measures"][0], used=57, crossed=True), CAPACITY["measures"][1]],
    waiting=[{"id": "s_fx_waits", "type": "session", "name": "Example session",
              "why": "Memory pressure is over 40%.", "since": ago(minutes=1)}],
    can={"capacity.reserve": True, "capacity.admit": True})
FIX["Capacity.reserved.json"] = dict(CAPACITY, reserved={"by": S_DEVICE, "since": ago(minutes=30), "until": at(hours=1)})
FIX["Away.on.json"] = dict(
    AWAY, state="on", level="desk", by=S_DEVICE, until=T(2026, 12, 28, 7, 0, 0), digest=None,
    asked=[{"session": S_LOGIN, "answered": True}, {"session": S_BUCKET, "answered": False}],
    caps={"per_day": 6, "spend": money(10, estimate=False), "least_left": 20},
    can={"away.start": True, "away.try": True, "away.end": True}, **{"from": ago(minutes=20)})
FIX["ContextPage.parts.json"] = {"whole": True, "read_at": ago(minutes=1), "parts": [
    {"what": "Conversation", "tokens": 118000, "type": "chat", "from": None, "times": 1, "price_per_turn": money(0.06)},
    {"what": "CLAUDE.md", "tokens": 2100, "type": "instructions", "from": FOLDER_WEB_SHOP + "/CLAUDE.md",
     "times": 2, "price_per_turn": money(0.001)}]}
FIX["PlanValue.max.json"] = {
    "estimate": True, "from": at(days=-30), "to": NOW_ISO,
    "windows": [{"usage_id": "5h", "tokens": 41000000}, {"usage_id": "7d", "tokens": 390000000}],
    "plan_price": money(200, estimate=False), "price_per_million": money(0.12)}
FIX["Profile.plan_value.json"] = fixture_profile(
    "prof_fx_value", "work", "login", usage=PROFILES["work"]["usage"],
    account=dict(acct("acct_work", "work@example.net", "Max 20x"), by_hand=True))
FIX["Profile.plan_value.json"].update(buys=FIX["PlanValue.max.json"], seats={"used": 4, "of": 6}, free_until=None)
FIX["Chain.margins.json"] = dict(
    CHAIN_CLAUDE, rest_s=600, early={"on": True, "above": None, "look_ahead_s": 60},
    members=[dict(CHAIN_CLAUDE["members"][0], early_margin=3), dict(CHAIN_CLAUDE["members"][1], early_margin=None)])
FIX["Launch.delegate.json"] = dict(
    launch_obj(FOLDER_WEB_SHOP, SP_WEB_SHOP, None, None, None, None, "background", "Review the login change"),
    job_kind=KIND_REVIEW, job=JOB_BUCKET, role="delegate",
    limits={"tokens": 400000, "cost": None, "seconds": 1800})
FIX["Launch.codex_thread.json"] = dict(
    launch_obj(FOLDER_PRICE_LOG, SP_PRICE_LOG, None, "gpt-6.3", "medium", None, "terminal", None, harness="codex"),
    harness_options={"approval_policy": "on-request", "sandbox_mode": "workspace-write", "collaboration_mode": None})
FIX["Session.ended.left.json"] = fixture_session(
    "s_fx_left", "ended", ended=ago(minutes=1), taken=FIX["Taken.auto.json"],
    rights={"granted": ["read", "control"], "until": None}, live_folder=FOLDER_IMAGE_BUCKET,
    left=[{"id": "left_1", "type": "edits", "name": "3 changed files", "path": FOLDER_WEB_SHOP,
           "bytes": None, "effect": "loses_work", "kept": False}])
FIX["Session.ended.left.json"]["can"].update({"session.keep_left": True, "session.clean_up": True})
FIX["Session.starting.waits_for_capacity.json"] = fixture_session(
    "s_fx_waits", "starting",
    waits_for_capacity={"why": "Memory pressure is over 40%.", "since": ago(minutes=1), "place": 1})
FIX["Session.delegate.batch.json"] = fixture_session(
    "s_fx_batch", "idle", role="delegate", parent=S_LOGIN,
    delegate=dict(delegate_info(result=ref("blb_fx_batch", 210, "text/plain", "No finding.")), wake="batch"))
FIX["Run.died_of_memory.json"] = dict(
    FIX["Run.ended.json"], outcome="crashed", died_of="own_memory",
    memory={"used": 0, "peak": 8589934592, "of": 8589934592})
FIX["Message.batched.json"] = dict(
    FIX["Message.waiting_reset.json"], id="msg_fx_batched", by=snd("session", S_H_LINKS, "Check the docs links"),
    text="All 84 internal links resolve.", when={"is": "now"}, waiting_for="batch", due=at(seconds=150),
    to=[{"session": S_DOCS, "start": None, "item": None, "outcome": "accepted", "waiting_for": "batch", "error": None}],
    cause=None)
FIX["Message.quotes.json"] = dict(
    FIX["Message.running.json"], id="msg_fx_quotes", by=snd("session", S_LOGIN, "Fix the login loop"),
    quotes={"item": "it_login_22", "text": "Can you clear it on the next page they open?"})

PICTURES = [dict(ITEM_FILE, id="fil_fx_header_" + n, name="header-%s.png" % n) for n in ("a", "b")]
_pictures = question_fixture("choice", "open")
_pictures.update({
    "id": "qst_choice_pictures", "by": "action", "action": "action_fx_pictures", "step": None,
    "session": S_LOGIN, "title": "Which header?",
    "wants": {"questions": [{
        "id": "header", "head": "Header", "text": "Which header should the shop get?", "multiple": False,
        "free_text": True, "can_note": True, "default": "calm",
        "options": [
            {"id": "calm", "label": "Calm", "says": "Text alone.", "preview": None, "preview_format": None,
             "picture": PICTURES[0]},
            {"id": "bold", "label": "Bold", "says": "With the big picture.", "preview": None,
             "preview_format": None, "picture": PICTURES[1]}]}]},
    "short": {"text": "Which header should the shop get?", "whole": False}})
FIX["Question.choice.pictures.json"] = _pictures
FIX["Question.choice.snoozed.json"] = dict(
    question_fixture("choice", "timed_out"), id="qst_choice_snoozed", until=at(minutes=5),
    closed={"how": "snoozed", "by": S_DEVICE, "at": ago(minutes=1), "answer": {"say": "Back in five minutes."}})
_second = question_fixture("sign_in", "open")
_second.update({"id": "qst_sign_in_series", "action": "action_fx_login_all"})
_second["wants"] = dict(_second["wants"], series={"n": 2, "of": 3})
FIX["Question.sign_in.series.json"] = _second
FIX["Action.login_all.json"] = {
    "id": "action_fx_login_all", "rev": 4, "action": "profile.login_all", "on": None, "by": S_DEVICE,
    "outcome": "running", "cause": None, "waiting_for": "question", "question": "qst_sign_in_series",
    "made_at": ago(minutes=2), "error": None,
    "result": {"done": [ACC["codex_main"]], "skipped": [], "left": [ACC["lab"], ACC["codex_spare"]]}}
FIX["Action.question_answered.json"] = {
    "id": "action_fx_pictures", "rev": 3, "action": "question.add", "on": None,
    "by": snd("session", S_LOGIN, "Fix the login loop"), "outcome": "done", "cause": None, "waiting_for": None,
    "question": None, "made_at": ago(minutes=3), "error": None,
    "result": {"question": "qst_choice_pictures",
               "answer": {"answers": [{"of": "header", "options": ["calm"], "words": None, "note": "A little smaller."}]}}}
FIX["Service.not_installed.json"] = dict(
    SERVICES[0], id="svc_fx_not_installed", state="missing", say="clauth does not run in the background.",
    unit=None, since=None, address=None, can={"service.install": True})

# One call of each action of 1.1.
NEW_ACTIONS = [
    ("session.try", None, {"spec": dict(launch_obj(FOLDER_WEB_SHOP, None, CHN_CLAUDE, "opus-5.6", None, None, "background", None), auto=True)}),
    ("session.set_rights", S_LOGIN, {"rights": ["read", "control"], "until": at(hours=4)}),
    ("session.keep_left", "s_fx_left", {"left": ["left_1"]}),
    ("session.clean_up", "s_fx_left", {"left": ["left_1"]}),
    ("session.delegate", S_DOCS, {"spec": {"folder": FOLDER_DOCS_SITE, "job_kind": KIND_REVIEW}, "text": "Check the links.", "background": True, "wake": "batch"}),
    ("question.add", None, {"title": "Which header?", "questions": [{
        "id": "header", "head": "Header", "text": "Which header should the shop get?", "can_note": True, "default": "calm",
        "options": [{"id": "calm", "label": "Calm", "says": "Text alone.", "picture": FOLDER_WEB_SHOP + "/shots/header-a.png"},
                    {"id": "bold", "label": "Bold", "says": "With the big picture.", "picture": "fil_fx_header_b"}]}]}),
    ("question.snooze", None, {"back_at": at(minutes=5), "say": "Back in five minutes."}),
    ("profile.login_all", None, {"profiles": None, "how": "browser"}),
    ("profile.set_account", ACC["work_2"], {"same_as": ACC["work"]}),
    ("device.invite", None, {"name": "home automation", "rights": ["read"], "local": True}),
    ("service.install", SVC_CLAUTH, {}),
    ("service.uninstall", SVC_CLAUTH, {}),
    ("job.import", None, {"brief": FOLDER_DOCS_SITE + "/docs/handoff/search.md", "name": None}),
    ("job.add", None, {"name": "docs search", "project": SP_DOCS_SITE, "goal": "People find a page by a word in it."}),
    ("job.edit", JOB_DOCS, {"policy": {"next": "alone", "caps": {"per_day": 4}}}),
    ("job.add_decision", JOB_BUCKET, {"text": "Keep the old files until January."}),
    ("job.start", JOB_DOCS, {"text": None, "where": "background"}),
    ("job.take", JOB_DOCS, {}),
    ("job.wrap_up", JOB_BUCKET, {"say": "The deploy comes at eight."}),
    ("job.release", JOB_BUCKET, {"say": "The copy runs to the end by itself."}),
    ("job.unassign", JOB_BUCKET, {}),
    ("job.restore", JOB_DOCS, {"version": 1}),
    ("job.finish", JOB_DOCS, {}),
    ("job.remove", JOB_DOCS, {}),
    ("job_kind.save", None, {"id": KIND_REVIEW, "name": "review", "says": JOB_KINDS[0]["says"], "picks": JOB_KINDS[0]["picks"], "when_full": "next"}),
    ("job_kind.delete", KIND_REVIEW, {}),
    ("job_kind.try", KIND_REVIEW, {}),
    ("claim.take", None, {"type": "deploy", "name": "docs-site", "project": SP_DOCS_SITE, "wait": True}),
    ("claim.release", CLM_DEPLOY, {}),
    ("claim.break", CLM_DEPLOY, {}),
    ("capacity.reserve", None, {"on": True, "until": at(hours=1)}),
    ("capacity.admit", None, {"id": "s_fx_waits"}),
    ("away.start", None, {"level": "quiet", "ask_first": "working",
                          "until_next": {"days": ["mon"], "at": "08:00", "zone": "Europe/Amsterdam"}}),
    ("away.end", None, {}),
    ("away.try", None, {"ask_first": "all"}),
]
for name, on, given in NEW_ACTIONS:
    FIX["NewAction.%s.json" % name] = {"id": "action_fx_" + name.replace(".", "_"), "action": name, "on": on, "with": given}
    if name in ("question.snooze", "job.wrap_up"):
        FIX["NewAction.%s.json" % name]["until"] = at(seconds=30)

# One rule on each event of 1.1, and one that goes on with another model after a refusal.
def rule_on(event, title, do, filter_=None, spend=None, params=None):
    return {"id": "rul_fx_" + event.replace(".", "_"), "rev": 1, "name": title, "built_in": None, "on": True,
            "by": S_DEVICE, "when": {"is": "event", "event": event, "filter": filter_, "for_s": None},
            "if": [], "do": do, "params": params, "limits": spend_limit(spend) if spend else None,
            "cooldown_s": None, "missed": "leave_out", "next_at": None, "log": [],
            "can": {"rule.enable": True, "rule.disable": True, "rule.run": True, "rule.try": True, "rule.delete": True}}


def tell(text, session=S_DOCS):
    return [{"action": "session.send", "on": session, "with": {"text": text}}]


RULE_ON = [
    ("job.taken", "Read the usage when work starts", [{"action": "profile.refresh_all_usage", "on": None}], None, None),
    ("job.wrapping_up", "Say that a job wraps up", tell("The job wraps up."), {"why": "context"}, 1),
    ("job.released", "Read git when a job is released", [{"action": "project.refresh", "on": SP_IMAGE_BUCKET}], None, None),
    ("job.died", "Start again what died", [{"action": "job.start", "on": "$event.id"}], None, 10),
    ("job.waiting", "Say that a job waits", tell("A job waits for me."), {"why": "brief_waits"}, 1),
    ("job.finished", "Start the docs after the bucket", [{"action": "job.start", "on": JOB_DOCS}], None, 5),
    ("claim.taken", "Say who deploys", tell("Somebody deploys now."), {"type": "deploy"}, 1),
    ("claim.released", "Deploy when it is free", tell("The deploy is free."), {"type": "deploy", "name": "docs-site"}, 1),
    ("claim.left_behind", "Free what was left behind", [{"action": "claim.break", "on": "$event.id"}], None, None),
    ("capacity.low", "Stop the scratch server when it gets tight", [{"action": "command.stop", "on": "cmd_npm_dev"}], {"measure": "memory_pressure"}, None),
    ("capacity.restored", "Go on when it eases", tell("There is memory again."), None, 1),
    ("away.started", "Keep awake while I am away", [{"action": "host.keep_awake", "on": None, "with": {"hours": 10}}], {"level": "quiet"}, None),
    ("away.ended", "Read the usage when I am back", [{"action": "profile.refresh_all_usage", "on": None}], None, None),
    ("session.left_something", "Read git after a session", [{"action": "project.refresh", "on": SP_WEB_SHOP}], None, None),
    ("session.stopped", "Go on with another model", [
        {"action": "session.resume", "on": "$event.id",
         "with": {"model": "sonnet-5", "message": {"text": "$param.words"}}}], {"why": "model_refused"}, 3),
]
for event, title, do, filter_, spend in RULE_ON:
    FIX["Rule.%s.json" % event] = rule_on(event, title, do, filter_, spend,
                                          {"words": "Go on."} if event == "session.stopped" else None)

# ---------------------------------------------------------------- write everything


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n")


for name, frames in WORLD_FILES.items():
    write_json(WORLD / name, frames)
for name, frames in FR.items():
    write_json(EXAMPLES / name, frames)
for name, value in FIX.items():
    write_json(EXAMPLES / name, value)

print("world files:", len(WORLD_FILES), "frame files:", len(FR), "fixtures:", len(FIX))
