# rig

Measuring rig for clauth 1.0: a made-up home, a comparison of an observer's reading of a real clauth 0.20 home against clauth 0.20's own status, and a script that says what a program costs the computer. The made-up home is its own crate (`clauth-rig`, `publish = false`, empty `[workspace]`), not part of the clauth build; it depends only on `serde_json` and `toml`. `compare.py` and `cost.py` use Python's standard library alone.

## `rig home`

Writes a made-up home directory as clauth 0.20.0 and Claude Code leave it: `.clauth` (the two rosters, per-profile `config.toml`, credentials, usage caches, live sessions with run folders, `session_profiles.json`, `token_ledger.json`) and `.claude` (projects with transcripts, sessions, settings), plus `.claude.json` and a manifest beside the home. The same seed and anchor give the same bytes; nothing reads a clock or the OS's entropy.

```
rig home --target <dir> [--manifest <file>] [--seed N] [--now MS] [--bytes N]
         [--chats N] [--projects N] [--profiles N] [--codex-profiles N]
         [--sessions N] [--subagent-pct N]
```

Defaults: seed 1, anchor 2026-01-01T00:00:00Z, 56 Claude Code profiles and 4 codex profiles (60), 7,000 chats in 300 project folders, 60 live sessions, 2,200,000,000 transcript bytes; `--help` lists the options and the manifest defaults to `<target>.manifest.json`.

The first api-key profile's `config.toml` carries every key 0.20 accepts, each with a made-up value; the last two profiles have no `id`; three fresh logins have `spend` and `extra_usage` blocks in their usage caches.

Refused, with nothing written, when after links are resolved the target or the manifest is the real home (`$HOME`), `.clauth`, `.claude` or `.codex` in it, or inside one, and when the target is `/` or is not empty; any other folder below the real home is allowed.

## `python3 rig/compare.py <old-home.json> <status.json>`

Holds the observer's file of a real 0.20 home (`old-home.json`) against clauth 0.20's `clauth status --json --all`: `active`, `active_codex`, the profile names, and per profile `harness`, `disabled`, `plan`, each window (label, share, reset, time read), `spend` and `extra_usage`. Times are compared as instants in whole seconds. One line per finding on stdout:

| word | when | counts |
|---|---|---|
| `differs` | both know it and it is not the same, or one side lacks a profile or a window | yes |
| `unread` | the observer has null where 0.20 has a value it can only have from a login or an unreadable file | no |
| `newer` | the reading of one side is later than the `at` of the other | no |
| `lapsed` | the window's reset lies between the two times | no |

Exit 0 without a `differs`, 1 with one, 2 when a file cannot be read.

## `python3 rig/cost.py whole` and `idle`

Python's standard library and `strace`, Linux alone. The budgets these figures answer to are the budget table of the clauth 1.0 architecture plan, its `## budgets` section; the script carries no table of its own.

```
python3 rig/cost.py whole -- <command> [args...]
python3 rig/cost.py idle --ready <text or file> [--for 10] -- <command> [args...]
```

`whole` prints the system calls and the bytes read from the command's start to its end, then one `mapped: <path> <bytes> B` line for each file it maps that is no library or program; mapped files are not added to the bytes. `idle` prints, over the window of `--for` seconds after the ready signal, wake-ups, bytes read a second and files read (traced run), then share of a core and private memory at the end of the window (second run without strace). `--ready` is a text on the command's output, or a file path (containing `/`, or existing) to wait for, and its window opens once the text or file stands.

How the figures are taken: strace writes its trace to a file the script reads after the run. Split calls are joined by thread id; signal, exit and `+++` lines are no calls; reads from descriptor 0 and reads whose `-y` path is descriptor 0's do not count; wake-ups are lines less than 5 ms apart taken as one; processor time is `/proc/<pid>/stat` at both ends of the window and private memory `Private_Clean` + `Private_Dirty` of `smaps_rollup` at the end. Without `strace` the script says so and exits 2.

## `rig/contract/` checks the public contract

| script | does |
|---|---|
| `check.py` | holds the generated `api/v1/` JSON parts and their examples to the contract; no `DIR` means this repository's `api/v1/`, and `--control` plants faults that each must be found |
| `judge.py` | holds a running clauth to the same contract, with the options `--help` lists; imports `check.py` beside it |
| `make_world.py` | rebuilds `api/v1/examples/world/`, its frame files and fixtures with the same bytes |

All three find this repository's `api/v1/` from their own folder, whatever the working directory. `check.py` and `judge.py` need the `jsonschema` package; `make_world.py` uses the standard library alone.

## Tests

One test, `cargo test` in this folder: the maker of the made-up home refuses the real home and its login folders, through links too, and a folder that is not empty, writing nothing.
