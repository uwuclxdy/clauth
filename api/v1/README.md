# The clauth v1 API contract

Version 1.2. The kinds `job`, `job_kind`, `claim`, `capacity` and `away` are marked `preview` and may still change within 1.x; everything else only grows until 2.0.

The JSON files here are written from clauth's own types by `clauth api --write-schema`, one per part, and a test keeps them equal. `clauth api --schema` prints all of it as one document. `GET /schema` answers with the actions, routes, settings, events and rights of the running build; the shapes come from these files or from that document.

| file | holds |
|---|---|
| `<part>.json` | the shapes, actions, settings, events and routes of one part: `chain.json` has `Chain`, `chain.save`, `chain.exhausted`; `action.json` has the route that takes actions, `uploads.json` the one that takes files, `device.json` the pairing |
| `common.json`, `stream.json` | shapes that several parts share; the frames of the stream |
| `examples/` | one body per shape and state, and one whole made-up computer (`examples/world/`) |

### The keys of a row

| row | key | says |
|---|---|---|
| action | `on` | the kind whose id goes into `on`; `-` for none |
| | `right` | what the device needs, on top of `control` unless it is `read` |
| | `with`, `needs` | the input, JSON Schema per field; the fields that have to be there |
| | `gives` | the fields of `Action.result`, JSON Schema per field; on `done` every one is there, null where its type allows it. `kind` names the kind that an id is of |
| | `asks` | why it may open a question of type `confirm` and wait for the answer. For `still_used` an action on record is no use |
| | `refuses` | its own refusals, beside those that every action has |
| | `expect` | the paths of the object that a client sends in `expect`, those of what it changes. `a.b` walks into objects and reads null past a null, `a[].b` is that field of every entry in order, `a[<id>].b` one entry by its id, `$<field>` in the brackets one of the inputs. For an action on `-` the object is the one with the given `id`, for `host.*` the host. The engine compares whatever path it is sent, before the action's own refusals. A path that the shape of the object has and this object leaves out reads as null, on both sides. An entry of a list that is not there any more is refused with `moved`; `invalid` is only for a path that the shape lacks |
| | `kept` | false for one that nobody needs a record of: it is not written down and never stands on `actions` |
| | `now` | true for one that is worth nothing later: it carries `until`, or a `turn` in `with` |
| | `agents` | true for what a model in a session may do before a person grants more: to its own children, one level deep, and to its own messages |
| | `own` | true for one that takes only what belongs to the session that calls it; anybody else is refused with `not_a_session` |
| | `desk` | true for what only a person at the computer may do: no device and no session, whatever its rights |
| setting | `of` | the kind of object it belongs to |
| | `right` | a right it needs on top of `control` and `settings` |
| | `applies` | `now`, `next_session` or `restart` |
| | `needs` | the key of a setting that has to be on first; on is any value but false, null and `off` |
| event | `about` | the kind whose id `$event.id` holds; `-` for none |
| | `fields` | what it carries beside that id |
| route | `right`, `query`, `takes`, `gives` | as named; every one takes `Authorization: Bearer <device token>` but `/pair`, and answers a failure with `Error`; `GET /hello` without one, over TLS, answers `401` with an `Error`, on the local socket a `Hello` |

A list's cursor (`next`, `older`, `newer`) is opaque: a client hands it back as it came.

In a shape, `type` names the variant inside a kind; the kind itself stands on the frame. What a setting can say has no action of its own: `setting.set` says it. A setting's row holds what is true of all of that kind; `id`, `rev`, `value`, `stored`, `from` and `invalid` belong to the one object.

## Words

| word | is |
|---|---|
| profile | what a person names in clauth: a login or a key with its settings |
| account | what stands behind a profile at the vendor (`profile.account`); two profiles on one account share its usage |
| host | this computer and clauth on it |
| project | a folder with its sessions, branch, changes and terminals |
| harness | the program a session runs in: Claude Code, codex, Antigravity, an ACP agent |
| session, run | a conversation; the process that carries it now |
| agent | a session that another session started; a subagent, a delegate and a teammate are agents |
| action | something asked for, and what became of it |
| question | anything that waits for a person: a permission, a choice, a plan, a form, a sign-in |
| usage | the numbers of a profile that have a limit, a reset or a rest |
| slot | a place that uses a profile by itself |
| threshold | where a chain leaves a profile |
| job | a line of work that goes on over several sessions, with its brief, a file |
| kind of work | a row that says who does such work: profiles or chains in an order, each with a model |
| claim | what a session or a program holds: a checkout, a branch, a deploy |
| capacity | the memory, the disk and the build slots this computer still has |

## Who speaks it

One public API: the phone, the browser, scripts, extensions and clauth's own programs (TUI, CLI, MCP server) speak this same contract. On the computer it is also served as HTTP on a local socket (below); there the person at the desk has every right and no token is needed. The engine lives in the daemon, else in an open TUI, else in one command for its one call; `engine_in` and `stays` in the hello say which, so a client can say that automatic switching runs only while a window is open.

| system | the local socket |
|---|---|
| Linux, macOS | `~/.clauth/clauth.sock`, mode 0600, HTTP/1.1. Where that path is over 100 bytes long, it lies in the user's runtime folder. `clauth api --where` prints the real place; a client asks that when the usual place is empty |
| Windows | the pipe `\\.\pipe\clauth-<hash of the home's path>`, open to the user alone, HTTP over it. A client that cannot open pipes uses 127.0.0.1 with a port and a key it gets at its start |

## Rules

1. Everything a screen shows is an **object** with a kind, an id and a revision. A client reads objects and never joins routes.
2. A **snapshot once, changes after**. Whoever was away says the last number it finished with.
3. A client says **what it looks at** and pays for nothing else.
4. An **action carries an id the client made up**. Sent twice it runs once and answers the same; an action with `kept: false` leaves no record and may run again.
5. An action's **outcome is an object** too. Nothing that may be running is ever told as refused.
6. What can be done is **said, not tried**: `can` on the object, `right` on a question and a setting, `rights` on the device, `off` in the hello.
7. The harnesses' own shapes **end at the engine**. A client reads the same items for Claude Code, codex and every other agent.
8. What nobody could read is **named in `unknown`**, never shown as nothing. A field that is null and not named there: the thing has none.
9. It **grows by addition**: unknown fields, kinds, frames, blocks and enum values are ignored. A client asks for a feature, never for a version. `provisional` in the hello lists the kinds that may still change.
10. What a person is asked to allow shows **every sign it holds**: hidden and bidirectional ones are written as `<U+XXXX>`, in every text of `Question.wants` and `Question.short` and in every hunk.

## Connection

- Nothing listens on the network until the setting `serve.listen` names an address; there is no default one.
- TLS, prefix `/v1`. HTTP/2 where both sides have it. Bodies and streams are compressed with what the request's `Accept-Encoding` offers (`zstd`, `gzip`), flushed after each frame.
- Ids stand percent-encoded in paths. No id holds `,`, `@`, `[` or `]`, a setting's `@` aside. Every time is UTC and ends in `Z`. A `number` is a double: a whole one is exact up to 2^53. An `integer` may be written `7` or `7.0`; in the objects the engine writes, it has no point.
- Pairing: the QR code's text is a link, `<app address>#clauth=1&at=<host:port>&code=<code>&key=<fingerprint>`, each value percent-encoded; without an app address it starts with `clauth://pair`. A client reads what stands after the `#`. `device.invite` gives the same text as `link`, and `key` equals the hello's `fingerprint`, which is null on the local socket alone: a client over TLS that finds none stops there. It carries the address, a one-use code and the fingerprint of the certificate's public key. A client that got one pins it, and then needs no public certificate; the key stays when the certificate is renewed. A browser cannot pin and needs a public certificate.
- A device that was paired with clauth 0.20 pairs again; the old pairings are deleted.
- First request: `GET /hello`. Over TLS without a token, or with one that is no longer valid, it answers `401` with an `Error`: a client that has a token forgets it, one that has none pairs. The key was held against the fingerprint in the handshake, before anything was sent. A `404` there, or before pairing a `401` without the shape of `Error`, means a clauth older than v1: the client says that clauth needs the update.
- `features` in the hello names what this build and system have; `off` names those of them that are switched off, with the setting that switches them on, also where no object exists whose `can` could say it. A client shows `off` and never works from it. One it finds in neither, this computer lacks:

| feature | when it is there, a client may offer |
|---|---|
| `files` | folders, files and diffs |
| `terminal` | watching and using terminals |
| `herdr` | opening a project in herdr |
| `rex` | opening a project in Rex |
| `speech` | sending a recording to be written down |
| `push` | pushes to a device that is not connected |
| `worktree` | a worktree of its own for a session |
| `services` | the page of services and their logs |

- Every path of the old API answers `403` with `{"error": "app_too_old", "reason": "<sentence>"}` in the old form.
- A browser uses the event stream for `/stream`, because its WebSocket cannot carry the token. A terminal it opens with a ticket.

## The stream

One connection carries everything: `GET /stream`, as an event stream (`data:` lines, one frame each) or as a WebSocket (one text message each). The frames are the same. Over the WebSocket a client also sends `ClientFrame`s: `topics`, `shows` and `actions`, the last answered by an `actions` frame with the same `tag`.

Over the WebSocket a `topics` frame changes what the stream carries: `drop` is done before `add`, so a topic that stands in both comes back, and one that stays keeps its number and its `base`. The numbers in a `topics` frame are those of the engine that this stream was opened on; a number of an earlier `epoch` is void and must be left out. A topic that this engine does not know or that the caller may not have is passed over and logged, and the others are done; the same goes for the topics beyond the 300 a stream carries. Directly behind the frames of what was taken comes a `beat`, whose `last` names what the stream carries. A frame with an `op` that the engine does not know is passed over; only a message that is no frame ends the stream. The query of `GET /stream` passes the same topics over, in both forms of the stream: the `beat` comes directly behind the last `ready`, and `400` stays for a query that cannot be read or names no topic at all. A topic asked for with no `n`, or a null one, comes whole.

```
GET /v1/stream?topics=inbox@90000,sessions@48211,profiles&epoch=e7&beat=25
```

### Order of frames

1. `open` is the first frame. Its `epoch` changes whenever the numbers start again; every number a client has from another epoch is void. The engine reads a number only when the query's `epoch` is its own, and sends the topic whole otherwise.
2. For each topic without a usable number: `reset`, a `put` for every object, `ready`. What was not put before `ready` is gone.
3. For each topic with a number the engine still knows: one whole `put` for every object that changed since, the `drop`s, `ready`. Never an old `patch`.
4. Then changes as they happen, each with the topic's next number `n`. Numbers go out rising and may leave gaps.
5. **A number counts only once `ready` came.** Until then the client keeps the number it had before, or none. A snapshot that broke off is asked for again without one.
6. `beat` after silence of `beat` seconds, 25 when the query names none; its `last` has each topic's last number. Two missed beats: the client reconnects.
7. What an action changed goes out on every topic of the stream that is `ready` before that action's `done`, on `actions` and in the frame `actions` that answers it alike; only sampled figures may come later.

### Changes

- `put` holds the whole object. `patch` names what changed: `set` replaces a top-level field whole (null is a value), `upsert` and `remove` change a list of things with ids, `order` gives a list's full order. A key of the last three may be a path (`plan.items`). They apply in this order: set, remove, upsert, order.
- `base` is the revision of the object that **this topic last sent to this client**, `rev` the one the patch leads to. A client that has `base` applies it; one that has `rev` or a newer one drops it; one that has neither asks for the topic again from its last good number. A patch for an `item` it does not have is ignored; within a list `upsert` appends an id that is not there, `remove` and `order` pass over it.
- The `rev` of an action and of a message never goes back while it keeps its id, over a restart too. For every other kind it may start again with a new epoch; a client compares revisions only within one.
- An object can stand on two topics (a session on `sessions` as a card, on `chat:` whole), each with its own `base`. A client keeps one per topic. A card leaves out `plan.items`, `modes`, `context.parts` and `launch`.
- For a slow client the engine merges the waiting changes of one object into one patch, at the place of the latest. A client that takes nothing for 10 s gets `bye: too_slow`.
- After `bye` with `stopping` or `updating` a client comes back in `back_in_s`, after `too_slow` at once with its numbers, after `removed` never: it deletes what it keeps of this computer. A stream that ends without `bye` is a lost line.
- A WebSocket close says why: `1001` the engine ends the stream, after `bye`; `1002` a frame that is no proper WebSocket frame, unmasked or broken; `1003` a binary message; `1008` a text message that is no `ClientFrame`; `1009` a message over 256 KB.
- `text` frames carry words as they are written, only on `text:<session>`. Joining the topic starts with one frame `from: 0` with all so far. `part` says whether they are `thinking` or `text` (when it is missing), each with offsets of its own. They have no number and no `ready`, and are never repeated; the item's `put` when the answer ends holds the truth, and one comes at least every 5 s before.

### Topics

| topic | holds | asked for by |
|---|---|---|
| `inbox` | `question` (open ones), `notification`, `away` | every client; a phone in a pocket: this one alone |
| `sessions` | `host`, `session` cards (live, pinned, waiting, unread, and the newest 50 others), `project`, `message`s that wait, `view`s that sit on them | the list, projects, home |
| `agents` | `session` cards of every agent (`role` other than `main`) that is live, waits or ended within the last day, and the `message`s between two sessions of the last day, `observed` ones too | the list of agents |
| `terminals` | every `terminal` | the page of terminals |
| `profiles` | `host`, `profile`, `slot`, `chain`, `preset`, `view`s that sit on them | home, profiles |
| `speed` | `speed`, at most every `pace` ms | only while drawn |
| `chat:<session>` | that `session` whole, its `run`s, its newest 40 `item`s, their `question`s, its `message`s, `command`s and the cards of its agents | an open chat |
| `text:<session>` | `text` frames | a chat whose end is in sight |
| `project:<id>` | that `project`, its `terminal`s, the cards of the sessions that ran there | an open project |
| `automations` | `rule`, `chain` | the automations page |
| `services` | `service`, `view` | their page |
| `jobs` | `job`, `job_kind`, `claim`, `capacity` (at most once in 5 s), `away` | the page of jobs |
| `devices`, `settings` | as named | their pages |
| `actions` | this device's own actions that are not settled, and the settled ones of 7 days, at most 200; the questions they wait for | every client in front; one that comes back from the pocket asks with `actions@<n>`, like any topic |

- An agent (`role` other than `main`) stands on `agents` and on its parent's `chat:`, on `sessions` only while it waits for a person. On `agents` one that ended is dropped after a day; one that works or waits never is.
- A session is whole on `chat:` alone; everywhere else it is a card.
- A `notification` leaves `inbox` with a `drop`: when this device dismissed it, on every device when its cause is over (the login works again, the limit reset), or when it falls out of the newest 100. After a restart none of these comes back.
- A closed question leaves `inbox` with a `patch` that sets `closed`, then a `drop`.
- `unread` starts when the device was paired: what was there before is read.

### Presence

- A device with `control` whose stream has `inbox`, `sessions` or that chat counts as present, and for 60 s after its stream ended: questions are kept for it.
- A question that is kept has `until`, unless the setting `question.keep` is on, which counts as a device that is always there. At `until` it is let go to the desk: `answerable` turns false.
- `shows` says which session is in front of the person. It counts only from a device with `control` whose stream is open. A `notification` about that session goes to no other device; a push for a question always goes out.
- After the engine restarts, a session it knew keeps its last state with `as_of` until its way in reports, or for 40 s; so does an open question, with `answerable: false`. So nothing reads as ended for a moment and no phone rings twice.

## Sessions

- **Identity.** A session is one conversation. It keeps its id over a resume, a restart of the engine and a move to another profile. `/clear`, a fork and a rewind make a new one with `came_from`. After `/clear` and a rewind the old one says `went_on`, with the new one's id: what waited goes on with the run, and a send to the old one is refused with `went_on`, which names the new one. A subagent, a delegate and a teammate are sessions with a `parent`.
- **Runs.** A `run` is the process that carries a session now. `/clear` changes the session and keeps the run; a resume, a restart and some moves make a new run of the same session. A card has the live run's profile, model, state and reach itself; `run` objects stand on `chat:` alone, so a client may know a run's id without its object. `run.moves` says per profile whether the run can move: in place, by a restart after its turn, or not.
- **A new run of the same session** starts with the model, effort and mode that were live last; `launch` gives the rest. A mode that was made stricter stays strict.
- **State.** One place decides it: `starting`, `working`, `waiting` (a question is open, or `only_desk` says what only the desk can answer), `idle`, `stopped` (an error ended the turn), `ended`, `unknown` (it is gone and nobody can say how it ended). `retry` stands beside `working`, `waits_for_capacity` beside `starting`. `stopped.why` names the error; `model_refused` is a refusal by the model or a stop by its maker's safeguards, and `session.resume` with another `model` goes on.
- **Picks.** Model, effort and mode show what runs (`live`) and what was chosen and is not live yet (`picked`, `by`, `from`). One pick waits per field, the last wins. A change at the desk drops it.
- **What a start takes.** `session.try` says which profile a `Launch` would get now, and why; it starts nothing. `Launch.harness_options` holds what only one harness knows.
- **What a session leaves.** When it ended, `left` names its uncommitted edits, unpushed commits, worktrees, folders and processes; `session.keep_left` and `session.clean_up` settle them.
- **A chat** is a list of items by `place`. An item never changes its place or its id. An item may change (`rev`) for as long as its turn runs, and a step also when its result comes late.
- A result over 4 KB stays on the computer until somebody opens it (`Ref`). A text over 64 KB is cut and has `rest`.
- Pages: `older` and `newer` of a page lead on in both directions and touch without a gap or an overlap; null at the chat's ends. `items?after=<n>&epoch=<e>` gives every item changed since that number, or `reset: true`.

## Questions

- Every question goes this way, whoever has it: a harness (`by: harness`), an action that needs a yes, or an agent that asks with `question.add` (`by: action`, the action stays `running` with `waiting_for: question`), the engine by itself (`by: engine`: an unsaved login, a lost retention setting).
- A question is open until `closed` is set. It is closed by the first answer that reached the harness; `closed.by` and `closed.answer` say whose and what.
- `answerable: false`: only the desk can answer. Show it, offer nothing. `right` says what a device needs to answer. Questions of type `sign_in` go only to the device whose action they belong to and to those with `profiles`.
- **What an Allow allows must have been seen whole.** `wants.input` has every field of the call. `FileChange.exact: false`: offer no Allow. With `full` set, Allow opens once `full` was shown to its end. `short.whole` alone decides whether Allow may stand in a row or a notification.
- An answer goes to `question.answer` with the **question's** id and the `basis` that was on the screen. `basis` grows when `wants`, `ref` or `answerable` changes and with nothing else, so a late `risk` disturbs nobody. A closed question refuses with `closed`, one that changed with `moved`; `closed` is looked at first.
- `risk` is written by a model that `question.explain` names, null while that is off. It never answers, holds no question, and stays null when that profile has no room, its login is refused or no answer comes in time.
- A question keeps its id and its `basis` goes on over a restart. A question whose earlier `basis` is not known gets a new id.

`decision` deny closes a question of every type as `denied`.

| type | an answer has |
|---|---|
| `permission` | `decision` allow or deny; with allow `rule` for "always", an id of `rules`, shown word for word first; with deny `say` |
| `choice` | `answers`, one per question: `of` its id, `options`, `words`, `note`; or `decision` deny |
| `plan` | `decision`; with allow `mode`; with deny `say`, what to change |
| `form` | `decision` allow with `fields`, or deny |
| `sign_in` | `code` where `code_wanted`: the code or the whole address the page ended on; or `decision` deny to call it off |
| `keep_mode` | `decision`: allow (once, the new mode comes), deny, or keep (lets it through and drops the new mode) |
| `confirm` | `option`, with `with` where it needs something; or `decision` deny to call the action off |

- A login that a device started always has `code_wanted: true`, because its last page may point at the device's own `localhost`: the person copies that address back.
- An option of a `choice` may hold a `picture`, a `FileRef` like any other. It always has a `label` too, so a surface that draws no pictures can ask all the same. `default` is what the session goes on with when nobody answers.
- `profile.own_mcp_logins` counts only while `profile.sync_mcp_logins` is on: such a profile neither takes a shared MCP sign-in nor gives one, and what is signed in there stays there. A shared sign-in that it uses when the switch goes on works until its access token ends; then the profile signs in for itself.
- `profile.login_all` signs in again to every broken profile: one `sign_in` question after another, each with `about` its profile and `series` its place. Deny skips one; `action.cancel` calls off those that are left. A login lands on the profile whose account it is, whichever of them was asked for.
- `question.snooze` ("back in five minutes") closes the open choices as `snoozed`, holds the others, and has each session ask again at `back_at`.

## Actions

`POST /actions` with a list answers `200` with `ActionAnswers` whenever the body could be read: every action answers for itself, refusals too. The answer comes within 2 s, with what each action is by then.

- The actions of a list run in order. `$<action id>` in `on` names what an earlier action of the list made, of the kind this action takes. An action that names one which is not finished is `accepted` with `waiting_for: action`, and is refused with it. After a refusal the rest is refused with `not_run`, unless `stop_on_refusal` is false.
- Lists that come over one WebSocket begin in the order in which they came. Those of one action each take effect in that order on the same object, unless one of them waits (`waiting_for`) or was refused. A later list may run between the actions of an earlier one that has several: where that counts, a client waits for the answer or sends `expect`.

| outcome | means | what a client does |
|---|---|---|
| `accepted` | written down, not begun | shows it as under way |
| `running` | begun; `waiting_for` says on what; `question` names an open one | the same; shows the question |
| `done` | it happened | shows the changed object |
| `refused` | it did not happen; `error` | takes the change back, says why |
| `unknown` | nobody knows | says so and offers no repeat; settles by itself when the facts arrive |

- The engine writes an action down before it begins and keeps it for 7 days, unless its row says `kept: false`. The same id with another body is refused with `id_reused`. A secret in a result (`link`, `code` and `token` of `device.invite`) stands in the first answer alone: sent again, on `/actions/{id}` and on the topic `actions` it reads null, and a client whose first answer was lost invites once more. The answer and the copy on `actions` come in either order: a client takes a secret from the answer whatever came before.
- A refusal is kept like any outcome, so the same id answers the same again. Three leave nothing behind, because nothing began: `service_down`, `not_saved` (clauth could not write the action down) and `not_run`. They always say `ran: no`; the same id is free and runs when it is sent again. When a way into a session breaks after the action went out, the outcome is `unknown`, never `service_down`.
- An action that asked a `confirm` or a `sign_in` and got a no, whose question was withdrawn or ran out of time, and one that `action.cancel` took back, ends `refused` with `called_off`, `ran: no`, `retry: no`. An option of a `confirm` that leaves everything as it is ends it the same way. Two differ: `profile.login_all` passes over that one sign-in and goes on; for `question.add` a no is an answer like any other, and it is called off only when its question closed without one.
- A client that gets no answer sends the **same** action again, with the same id, for at most 6 days from the moment it made the action. An action that means "now" (`now: true` in its row: an interrupt, an end, an answer, keys) carries `until`, at most a minute ahead, or in `with` the `turn` it is meant for: not begun by then it is refused with `too_late`.
- `expect` names what the object showed, by path (`model.live`, `members[].id`; the notation stands in the table above, at `expect`). The row of an action lists the paths that a client sends, those of what it changes. Another value refuses with `moved`, and the object's current state is on its topic already. A path that the shape of the object has and this object leaves out reads as null, on both sides. An entry of a list that is not there any more is refused with `moved`; `invalid` is only for a path that the shape lacks. Order counts in a list. A `save` under an id that nobody uses yet sends no `expect`; one that changes an existing object sends it as any other action does, and a `save` without `expect` on an object that exists is refused with `moved`.
- An action on `-` that acts on a kind with one object (`capacity`, `away`) goes by that object's `can`, every other one by the host's.
- An action goes to one way into a session. It goes to another only after the first said that it did not run.
- Each action names its own refusals in `refuses`; the ones that every action has are `no_object` (for every id inside `with` too, unless the action has a word of its own for it, as `profile_missing`; one unknown id in a list refuses the whole action, and `field` points at it), `no_right`, `switched_off`, `wrong_state`, `not_supported`, `service_down`, `not_saved`, `moved` (with `expect`), `too_late` (with `until`), `id_reused`, `not_run`, `called_off` (a no to its question, or taken back by `action.cancel`) and `invalid`.
- Every action that starts or goes on with a session in a mode that never asks opens a question first (`mode_skips_all_questions`), a rule's when it is written.

## Messages

- A prompt is a `message` with the id its sender made up. It is shown until its `item` is set, then the item is shown in its place. The item goes out before the patch that sets `item`; a client also knows it by `ItemMessage.message`, so it shows one of them at every moment. Nobody compares words.
- `session.send` is `done` once the message exists. What becomes of it is the message's own outcome.
- To several sessions: `to` has one entry each, with its own `item`, `outcome` and `error`.
- `when`: `now` joins the running turn at its next step; `turn_end` waits; `at` and `reset` wait on the computer, the phone may be off. An idle session takes `now` and `turn_end` alike.
- It can be edited and taken back until it is handed over (`can`); after that both refuse with `handed_over`. Messages that wait for the same turn end are handed over together at that turn's end, in order, and start one turn; each has its own item.
- `start` in `to` is a `Launch`: the message starts a session. `session.start` with `message` does both in one action.
- `observed` marks mail between two sessions that clauth only saw: nobody can edit it or take it back.
- A session that ended with messages waiting: they stay, with `waiting_for: session`, until resumed or taken back.
- The result of a delegate in the background is a message to the session that asked. `wake` in `session.delegate` says when: `batch` holds it (`waiting_for: batch`) for at most the setting `agent.batch_wait`, counted from the first one held, so that several wake an idle session once; `each` sends it at once; `all` waits for the last delegate still running. All that is held goes out at once when the last delegate ended, one failed or a person writes; a working session gets it at its turn's end. A person's message is never held.
- `quotes` marks words of the person that a session passes on; the engine finds them in that chat, or refuses with `not_said`.

## Automations

| shape | does | example |
|---|---|---|
| `rule` with `when` and `do` | acts once per change: when this happens (an event, a time, a repeat; `for_s`: and stays so), and these things are so (`if`), do these actions; rests for `cooldown_s` per object | a prompt every weekday at 7:30 |
| `rule` with `while` and `keep` | keeps something while these things are so | the computer awake while a session works |
| `chain` | walks a list of profiles by their thresholds | the next profile takes over at 95 % |

- `GET /schema` lists the events. An event fires once per change of the fact it names, never per poll, and a restart repeats none.
- **An event never fires a rule that its own chain of causes names**; the run is logged as left out.
- Some rules are ready made (`built_in`). `session.set_on_limit`, `session.set_goal` and `host.keep_awake` switch such rules; the field names its `rule`, whose `log` says when it ran. The first two have one rule per session each, off for `stay` and for a goal that ended.
- A rule acts with `automation` as its sender. It may do nothing that the device which wrote it could not do when it wrote it. It belongs to the computer: when that device is removed it keeps running, and `Rule.by` still names the writer.
- `rule.try` says what it would do now and does nothing. `params` are words a rule takes, `$param.<name>` in its texts; `rule.run` may give others.
- A rule that starts or writes to a session needs `limits.spend`, else `rule.save` refuses with `no_cap`. A ready-made one brings its own.
- A delegate that a session asked for ends with that session. One started from the TUI, a device or a rule (`session.start` with `role: delegate`) runs until it is done or stopped.

## Jobs, claims and capacity

These kinds are marked `preview`.

- A **job** belongs to no session. Its tasks and notes stand in its brief, a file that clauth reads and writes only for `job.add` and `job.restore`; `goal` and `decisions` are a person's own words, given through clauth. One session at a time holds it: `job.take`, `job.wrap_up`, `job.release`. The next one starts as `policy.next` says: after a question, by itself, or only by hand.
- A **kind of work** (`job_kind`) picks who does it. `Launch.job_kind` stands in the place of `profile`, `chain` and `auto`, and `Session.taken` says who it was and why. A model sees the kind's name and sentence, and no profile.
- A **claim** says what a session or a program holds, so that another sees it before it starts. It ends with the process that took it, or stays as `left_behind`.
- `claim.break`, `job.wrap_up` and `job.unassign` tell the holder by a `message`, with `by` the sender and `cause` the action.
- **Capacity** is one object: what this computer can still take. While a measure is over its `limit`, or a person has reserved the computer, new starts wait in `waiting`; `capacity.admit` starts one all the same.
- **Away** is one object: whether the person is there. While they are not, a session that asks is told the setting `away.say`; `digest` says at the return what finished, died and waits.

## Services

- clauth's own service has type `daemon`. `service.install` makes it start by itself: a systemd user service on Linux, a launch agent on macOS, its like on Windows; `service.uninstall` takes that away. `unit` says what is there. One that a person wrote is replaced only after a question, and never removed.
- `remote_control`: one service for each `claude remote-control` server, with its profile, folder and mode as settings. One more row of that type is always there; its own action `add` makes an entry, and an entry's own action `remove` takes it away.
- `acp`: an agent that speaks the Agent Client Protocol. A session on it names it as `harness`.

## Extensions

An extension is a program that connects as an actor of its own, with the rights the person gave it. It shows itself through `view`s and brings settings, actions, events, usage and models of its own, whose ids start with `<extension>.`.

- A view is data: blocks out of `Block`, drawn by each client with its own parts. No markup, no colours, no sizes. A block a client does not know is skipped.
- `header`, `now` and `badge` show `short` and `state` alone until opened. `page` and `tab` show `body`. `menu` adds `body`'s buttons to the menu of the object it sits on.
- A press is an action. It is checked like any other: with the presser's rights, and its `confirm` or a question first.
- While the extension is not connected its views stay with `as_of` and cannot be pressed.

## Who did it

Who did or wrote something stands in `by`, a `Sender`: `desk`, `device`, `session`, `automation` or `extension`, with id and name. `cause` beside it says what made it happen (an action, an event, a rule, a chain), so that a loop is visible.

The engine finds out itself who calls, from the process that called up through its parents; a caller is never believed. A model that calls an action through the MCP server or the command line is its session, never the desk. Until a person grants more, a model may only read and call the actions marked `agents: true`: send to its own children, start a delegate one level deep, stop its own. A caller whose parents lead to no terminal, login session or known run may only read, until it is paired as a device on the computer (`clauth device add --local`, which is `device.invite` with `local`), so that a cron job or a home automation has a way.

Two marks on an action's row narrow a caller further: `own` takes only what belongs to the calling session, `desk` only a person at the computer. With `session.set_rights` that person can give one session more: `control`, `sessions`, `files` and `git`. A session never gets `profiles`, `settings`, `services`, `devices`, `programs` or `terminal`, and never answers a permission, a plan or a sign-in.

## Bounds

A topic, a list and a page never grow past these. Sessions, items and projects that are left out are reached by a route; of commands and agents the newest stand there. What a person adds is refused with `too_many` where its kind is full; what is there can still be changed, and a home that brought more than the bound keeps all of it, on the topic too, so a client draws what it gets. Of projects the topic leaves out first the longest unused without a live, pinned, waiting or unread session. An extension that would pass a bound is not switched on, and its service says so.

| what | at most |
|---|---|
| topics of a stream | 300 |
| `inbox` | 200 questions, 100 notifications (the newest) |
| `sessions` | every live, pinned, waiting and unread session, up to 200, and 50 others; 200 projects |
| `agents` | 200 cards, waiting first, then working; 200 messages |
| `terminals` | 100 |
| `profiles` | 500 profiles, 50 slots, 50 chains with 500 members each, 50 presets beside the built-in ones |
| `chat:` after a reset | 40 items, 100 commands, 100 agents |
| `automations`, `services`, `settings`, `devices`, `actions` | 200, 100, 2000, 100, 200 |
| `jobs` | 100 jobs, 40 kinds of work, 200 claims |
| a brief | read up to 256 KB, its older versions kept up to 40 KB each |
| views | 50 per extension, 16 KB each |
| a page of any list by route (`limit`) | 100, a higher one is cut to it without an error; 40 when none is given |
| `Session.plan.items`, `modes`, `context.parts` | 200, 20, 30 |
| a text in a frame | 64 KB, the rest behind `rest` |
| a frame | 256 KB |

Budgets the server is tested against, as sent (compressed): 8 KB a second for a phone with the list open and three sessions at work. As read from disk: 50 KB and 50 ms for a page of the list or of a chat.

## Profiles

- A **slot** is a place that uses a profile by itself. A `home` (what a plain `claude`, `codex` or `agy` signs in with) uses one, a `pool` (a gateway's or a proxy's profiles for one provider) uses several at once, and `resting` names its members that serve nothing now. A profile in no slot is spent only by sessions that name it.
- A **chain** says who takes over; a slot, a project or a session points at one. `next` says who it would be now and why, for the models at work there. A member that is ready but cannot serve some models names them in `cannot_serve`.
- Every number with a limit, a reset or a rest is one shape, `Usage`. Profiles with the same `account.id` spend one account: their usage is the same and is shown once. Where a figure of theirs differs, the one read last (`Usage.read_at`) is the account's, each figure by itself.
- **Thresholds** belong to a profile's place in a chain, not to the profile: in two chains it has two sets. With `early` on, `early_margin` says per member how far under its own thresholds the pace may already move it on; `rest_s` is one session's rest between two moves.
- **`buys`** says what a plan gives: tokens per window and the price of a million, worked out from the person's own use. No vendor says it, so a client always marks it as an estimate. Every other number of a profile was read.
- Two profiles that share an account the vendor does not name are joined with `profile.set_account`.
- A profile's token, key or cookie is never sent, whatever the right. `profile.add` and `profile.login` take one in and never give one back. A secret setting, and a secret entry of a map, reads null with `stored` or `secret_keys`. **In a map that is sent back, null for a key named in `secret_keys` keeps what is stored; leaving the key out removes it.**
- Every value of `Launch.env` reads null too, and so does every secret in the `with` of an action that a rule or a view holds. Where such an object is changed (`rule.save`, `job.edit`), null keeps the value that this same object has stored under that name, and leaving the name out removes it. Null is refused with `invalid` where nothing is stored under the name, as in a new start, and where the object holds two different values under it. `expect` compares what the objects show, nulls included. A resume, a restore and a fork take the stored values along by themselves.

## Rights

`read` shows everything but what a right below opens; `control` acts on what runs. The rest are given one by one at the computer or by a device that has `devices` and that right itself: nobody gives a right they lack, neither with `device.invite` nor with `device.set_rights`. When a device or a rule is made anywhere but in the TUI or in a terminal of the person's, a notification `access_changed` names who made it. `GET /schema` has a sentence and a risk for each.

| right | opens |
|---|---|
| `sessions` | starting, resuming, forking, deleting sessions; writing rules. As strong as the computer itself: a session can run anything |
| `files` | the folders, files and diffs of the computer |
| `git` | staging, commits, pushes, pull requests, worktrees |
| `terminal` | terminals and raw keys. As strong as the computer itself |
| `profiles` | logging in, adding, spending resets, deleting |
| `settings` | changing settings |
| `services` | starting, stopping, updating services; the logs |
| `devices` | inviting, removing and changing devices |
| `programs` | given only at the computer: what names a program to run, opens the listener, changes origins, installs something, or sets the environment of sessions |

clauth's own credential files and those of every harness are never listed, read or served, in no file, diff, blob or log, whatever the right.

## Pushes

A push body is a `Push`, encrypted for the device. For a question it carries `question`, the `basis` of an answer, the short text and `whole`; Allow stands in the notification only where `whole` is true. When the question closes, a push of type `question_closed` takes it away. A device chooses its events with `device.set_notifications`, and a browser gives its `Subscription` there.

## Errors

A request that could not be read or is not allowed answers with a status from 400 up and an `Error`; an action that was read is refused inside `ActionAnswers`. `say` is a sentence for a person, without the engine's insides. `ran` says whether it may have happened. `retry: no` is final: a client that repeats it is wrong.

| status | when |
|---|---|
| 400 | the request itself is wrong; `field` points at it |
| 401 | no such device: the client forgets its token |
| 403 | the device lacks a right for a route, or a setting is off; `fix` names it |
| 404 `no_object` | no such object |
| 409 `too_many` | the stream already carries as many topics as it may |
| 413 | too large; the limits stand in the hello |
| 429, 503 | later; `retry.after_s` |
| 503 `unavailable`, `retry: no` | this build does not have the route; `GET /schema` lists those it has |
