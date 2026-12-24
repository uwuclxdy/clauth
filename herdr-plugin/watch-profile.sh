#!/bin/sh
# Detached per-pane watcher, spawned by `report-profile.sh` for Claude Code
# and codex panes. Re-publishes the pane's account on a timer, so the sidebar
# tag follows an account swap that fires no herdr event: a `--with-fallback`
# session moving onto the next chain member, or a bare `claude` following a
# `clauth switch`. Each tick it re-reads herdr's own per-pane agent record and
# re-reports as THAT agent, so the tag follows the harness too — a codex
# watcher never clears the tag a later claude pane publishes, and vice versa.
# When the pane runs neither claude nor codex, it clears the tag and exits, so
# an idle pane stops showing an account. Exits once the pane is gone;
# `report-profile.sh` spawns a fresh watcher for any claude or codex pane it
# sees without a live one.
#
# Each tick hands `report-profile.sh` the pane's current `tokens.clauth` and
# `display_agent` from the `pane get` it already ran. When those already match
# what the account and knobs want, nothing is published; when herdr lost the
# tag by itself, `pane get` shows it missing and the same tick re-publishes.
set -u

pane="${1:?usage: watch-profile.sh <pane-id> <pidfile>}"
pidfile="${2:?usage: watch-profile.sh <pane-id> <pidfile>}"
herdr_bin="${HERDR_BIN_PATH:-herdr}"

# On the way out, end the interval's sleep (see `sleep_one_interval`) if one
# is running, and release the pidfile only while it still names this watch, so
# a watch that lost it never deletes the winner's. dash and busybox ash skip
# the EXIT trap when a signal they do not trap kills them (bash runs it), so
# HUP and TERM exit through it instead, and every shell releases the pidfile
# alike (INT too when run by hand; a background spawn starts with INT ignored,
# and an ignored signal cannot be trapped). A trapped signal still waits for a
# running `herdr`, `clauth` or `report-profile.sh` call to return, which is
# brief. These come before the pidfile write, so no signal lands in between.
sleep_pid=
release_pidfile() {
    if [ -n "$sleep_pid" ]; then
        kill "$sleep_pid" 2>/dev/null
    fi
    if [ "$(cat "$pidfile" 2>/dev/null)" = "$$" ]; then
        rm -f "$pidfile"
    fi
}
trap release_pidfile EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
# Own the pidfile so `report-profile.sh` sees a live watch and does not spawn a
# second one. It must name this watch before the loop's first ownership check
# below; `report-profile.sh` writes the same pid after spawning, usually later.
# A pidfile left behind by a SIGKILLed watch names a dead pid, which the next
# spawn takes over, unless that pid has since been reused.
echo "$$" > "$pidfile" 2>/dev/null
# The tag_watch_secs knob wins over the env, which wins over the 5s default;
# a predating clauth answers nothing, so the env/default chain still holds.
interval=$(clauth herdr config get tag_watch_secs 2>/dev/null || printf '%s' "${CLAUTH_PROFILE_WATCH_INTERVAL:-5}")
# A non-numeric interval would make `sleep` fail instantly, zero would hot-spin
# the loop, and a hand-edited knob of absurd magnitude overflows `sleep`'s
# parser; clamp non-numeric to the default, and the range to [1 s, 1 h].
case "$interval" in
    *[!0-9]* | '') interval=5 ;;
esac
[ "$interval" -lt 1 ] && interval=1
[ "$interval" -gt 3600 ] && interval=3600
dir=$(dirname "$0")

# Reads the pane's own `agent` field from a `pane get` JSON line on stdin. The
# nested `agent_session` record (whose `agent` field is always present) and the
# state-label / token maps are cut off first, so the match reads the pane's
# top-level `agent`, never a nested one; an absent top-level `agent` (an idle
# pane) reads empty.
pane_agent() {
    sed -n 's/"state_labels":.*//; s/"tokens":.*//; s/"agent_session":.*//; s/.*"agent":"\([^"]*\)".*/\1/p'
}

# The pane's current clauth token and display-agent values from a `pane get`
# JSON line on stdin, empty when absent, so report-profile.sh can tell whether
# the pane already shows what it would publish. herdr prints every object's
# keys sorted and every string value JSON-escaped, so a quote inside a token
# value is `\"` and can never spell a `"key":"` match:
# - `pane_token` skips past any other token's `}` or escaped quote: `clauth`
#   is still the only `"clauth":"` on the line.
# - `pane_label` cuts the `state_labels` and `tokens` maps, which sort after
#   `display_agent`, so a `display_agent` token never shadows the pane's own
#   field.
# A value of either that holds an escape keeps its backslash (or stops at an
# escaped quote with that backslash kept), so it equals no profile name and
# reads non-empty: the watcher re-publishes, never skips.
pane_token() {
    sed -n 's/.*"tokens":{.*"clauth":"\([^"]*\)".*/\1/p'
}
pane_label() {
    sed -n 's/"state_labels":.*//; s/"tokens":.*//; s/.*"display_agent":"\([^"]*\)".*/\1/p'
}

# Waits one interval. The sleep runs in the background under `wait`, because a
# trapped signal interrupts `wait` at once but acts on a foreground command only
# once it returns: a stop would otherwise wait out the sleep, up to the 1 h cap.
# The EXIT trap ends a sleep that a signal cut short.
sleep_one_interval() {
    sleep "$interval" &
    sleep_pid=$!
    wait "$sleep_pid"
    sleep_pid=
}


fails=0
while :; do
    # Two hook runs that both found a stale pidfile each spawn a watch, and
    # the pidfile names whichever write landed last. The other ends here on
    # its next tick, so a pane never keeps two watches.
    [ "$(cat "$pidfile" 2>/dev/null)" = "$$" ] || exit 0
    # The live agent herdr reports for the pane now, from `pane get` (carries
    # `agent` since v0.8.0; the `"agent":"` anchor keeps `display_agent` from
    # matching, the nested-object strip keeps `agent_session.agent` out, and an
    # absent top-level agent reads empty — a shell or unknown program).
    # A gone pane (and a down server) answers non-zero: retry a few times so a
    # transient blip does not kill the watch, then end it once it is persistent.
    raw=$("$herdr_bin" pane get "$pane" 2>/dev/null) || {
        fails=$((fails + 1))
        if [ "$fails" -ge 3 ]; then
            break
        fi
        sleep_one_interval
        continue
    }
    fails=0
    live=$(printf '%s\n' "$raw" | pane_agent)
    # The pane no longer runs claude or codex (a shell, or another agent):
    # clear the tag and release the pidfile, so an idle pane stops showing an
    # account instead of keeping a stale one forever.
    case "$live" in
        claude | codex) ;;
        *)
            "$herdr_bin" pane report-metadata "$pane" --source "${HERDR_PLUGIN_ID:-clauth}" --clear-token clauth --clear-display-agent >/dev/null 2>&1
            exit 0
            ;;
    esac
    # Empty the event/context JSON so the report resolves `agent` from nothing
    # instead of inheriting the spawn hook's stale value, and hand it the live
    # agent just read: a codex watcher on a pane that now runs claude re-reports
    # as claude (and the reverse), never its spawn-time harness. The pane's
    # current artifacts ride along so an unchanged round publishes nothing.
    now_token=$(printf '%s\n' "$raw" | pane_token)
    now_label=$(printf '%s\n' "$raw" | pane_label)
    HERDR_PANE_ID="$pane" HERDR_PLUGIN_EVENT_JSON='' HERDR_PLUGIN_CONTEXT_JSON='' \
        CLAUTH_PANE_AGENT="$live" \
        CLAUTH_WATCH_TOKEN="$now_token" CLAUTH_WATCH_LABEL="$now_label" \
        "$dir/report-profile.sh" >/dev/null 2>&1 || true
    sleep_one_interval
done
