// One Claude Code session bridged to the clauth daemon over its same-user unix
// socket, so a paired phone can answer the session's permission asks and steer
// it without owning the desk's keystrokes. Beside that, the session's clauth
// delegates, read off clauth's job files, draw as a row of chips above the
// prompt and in a pane that lists them beside the chosen one's transcript,
// which the person scrolls back through, with a stop and a notice as each one
// finishes.
import { atom, read, update } from 'claude-code'
import type { EngineInterface, Register, Timer, ToolCallResult } from 'claude-code'
import type {
  ClauthDelegateRow,
  ClauthDelegateView,
  ClauthDelegateWord,
  ClauthQueuedPrompt,
  ClauthRowsDue,
  ClauthTranscriptItem,
} from '../types'

// One event body, in bytes: past it the daemon refuses 413, so an ask whose
// body would exceed it is never held (the engine's own dialog draws instead).
const BODY_LIMIT = 1024 * 1024
// The poll cycle. The daemon parks a poll up to 20 s, so the poll fetch times
// out at 22 s, just past that park and under `$.http.fetch`'s 30 s default; one
// awaited fetch costs no hook budget, so the re-poll stays bounded on both
// sides.
const POLL_INTERVAL_MS = 1000
const POLL_TIMEOUT_MS = 22_000
// The most open subagent turns one poll lists; the daemon keeps the same
// bound, so the query stays far under its 16 KiB request-head cap.
const MAX_POLL_AGENT_TURNS = 64
// A poll error waits this long before the next poll, so a down daemon never
// spins the loop.
const POLL_BACKOFF_MS = 5000
// The desk row's second line, leading text before the two permission buttons.
const LINE2_LEAD = '  Allow this? Answer here or on your phone.   '
// The AskUserQuestion row's second line, leading text before the one button.
const QUESTION_LINE2_LEAD = '  Answer on your phone, or here.   '
// The mid-turn check: the hidden `clauth` subcommand that prints both notes.
// The same run records the account this session spends now, and the
// token-speed reader attributes spend from that resolution's stamp, so the
// window bounds how much later than the next tool call a switch is recorded:
// a change with no later tool call waits for the next prompt. Inside a window
// a tool call pays no process, so N calls in one window cost one spawn
// instead of N.
const NOTE_CADENCE_MS = 10_000
// One run's bound: past it the note is dropped and the event settles without
// it, so a hung `clauth` cannot hold the tool result longer.
const NOTE_TIMEOUT_MS = 10_000
// The tool names Claude Code raises for an agent spawn (`is_agent_spawn_tool`
// in `src/hook_note.rs`).
const AGENT_SPAWN_TOOLS: readonly string[] = ['Task', 'Agent']
const NOTE_COMMAND = ['clauth', 'hook-profile-changed-note'] as const
// How long an Edit ask waits on its file. A `$` call in flight stops the hook
// budget, so nothing else ends a read that hangs on a dead mount or in a hook
// above; at the 4 MiB cap one takes 3-21 ms (measured 2026-11-07, 2.1.319).
const START_LINE_READ_BOUND_MS = 1000
// The rows an `append` wake is posted for. Where an organization seats its
// policy plugin (`cc-plugin-sec-default`, outermost for Team and Enterprise
// and on a machine with managed settings), attachment, hook-context and
// compaction rows, a Skill's tool messages and a managed plugin's notes go on
// past the person's plugins. `door` is pinned, so a hook narrowed to these
// doors is never in the chain for the others. The daemon tails the transcript
// file on each wake, so a row left out here reaches the phone with the next
// wake or at the session's end.
const APPEND_DOORS = ['prompt', 'command', 'response', 'tool-result', 'delivery', 'notice', 'queue'] as const

// The drops `$.prompt.submit` resolves before it accepts a prompt, while plugin
// input is held: the prompt never entered Claude Code's queue, so a later try
// can still land it. Every other drop value is final. The four texts were read
// from the Claude Code 2.1.322 binary on 2026-11-10.
const HELD_INPUT_DROPS: readonly unknown[] = [
  'the session was stopped and nobody has sent input since',
  'the host has ended its input',
  'the run is past its --max-budget-usd limit',
  'the run reached its --max-turns limit',
]
// Tries a prompt gets before it is reported dropped, so one Claude Code always
// refuses never holds the prompts behind it forever.
const MAX_PROMPT_TRIES = 3
// The `session.end` reasons the process survives: 2.1.322's types give both
// `clear` and `resume` as the process going on under another session id.
const CONTINUING_ENDS = new Set(['clear', 'resume'])
// The capabilities this mod declares to the daemon, on its `start` and on every
// poll (a restarted daemon meets a live mod by its poll first). The daemon
// refuses a phone note to a session whose mod does not name `notes`, so a note
// is refused rather than dropped by a mod that cannot apply it; it answers a
// phone answer to a mod naming `answer_receipts` only once this mod's receipt
// for it lands (`handleAnswer`), sends a phone's stop of one subagent or
// delegate only to a mod naming `agent_stop` (`stopFromPhone`), and a phone
// prompt carrying uploaded files only to a mod naming `prompt_files`
// (`drainPrompts`, `isGrantedRead`).
const CAPS = ['notes', 'answer_receipts', 'agent_stop', 'prompt_files'] as const
// The posts a settled ask's event or a stop's receipt gets, this far apart: the
// daemon lists the ask, and a phone answer or stop waits, until its close or
// its receipt lands.
const POST_TRIES = 3
const POST_RETRY_MS = 1000

const SEQ = { plugin: 'clauth', key: 'seq' } as const
const LOAD = { plugin: 'clauth', key: 'load' } as const
const HELD = { plugin: 'clauth', key: 'heldRow' } as const
const PROMPTS = { plugin: 'clauth', key: 'prompts' } as const
const ROWS_DUE = { plugin: 'clauth', key: 'rowsDue' } as const
// How often, and how many times, a continuing end looks whether the session id
// moved on (`carryRowsDue`); it moved within 30 ms (measured 2026-12-22,
// 2.1.355).
const ID_MOVE_CHECK_MS = 50
const ID_MOVE_CHECKS = 100

// The tool names a clauth `delegate` call arrives under, each with the server
// its `monitor` is called on: the plugin's own server, or one the person
// registered as `clauth` (the PostToolUse matcher in hooks.json takes both).
// The tool-name spelling is tried first: it is the one a live stop press was
// measured to resolve, and the `/mcp` spelling the engine also accepts.
const DELEGATE_TOOLS = ['mcp__plugin_clauth_clauth__delegate', 'mcp__clauth__delegate'] as const
type DelegateTool = (typeof DELEGATE_TOOLS)[number]
const MONITOR_SERVERS: Readonly<Record<DelegateTool, string>> = {
  mcp__plugin_clauth_clauth__delegate: 'plugin:clauth:clauth',
  mcp__clauth__delegate: 'clauth',
}
const TOOL_SERVERS: Readonly<Record<DelegateTool, string>> = {
  mcp__plugin_clauth_clauth__delegate: 'plugin_clauth_clauth',
  mcp__clauth__delegate: 'clauth',
}
const DELEGATES_PANE = 'clauth-delegates'
const DELEGATES_TITLE = 'clauth delegates'
const DELEGATES_COMMAND = 'delegates'
// The job store's read cadence, kept only while a delegate of this session is
// live: new ones come from a `delegate` call, which restarts it.
const DELEGATES_TICK_MS = 2000
// The band's own store read: the first draw after this long asks for one
// while the ticks are stopped, so a job minted outside a delegate call lands
// without a store listing on every draw.
const BAND_SCAN_MS = 1000
// A blocking run's record: liveness only, beside the collectable `<id>.json`.
const LIVE_SUFFIX = '.live.json'
const LIVE_WORDS: readonly ClauthDelegateWord[] = ['running', 'blocking']
// How many scans a live row's record may be absent before the row settles. A
// collect renames the record away before its delivery ledger lands, so one
// scan inside that window must not read the delivery as `ended`.
const DELEGATE_ABSENT_SCANS = 3
// A live record whose file has sat still this long is either a silent run or
// a dead one; only its owner's liveness tells them apart. The heartbeat
// rewrites the record at most every couple of seconds, so a still file past
// this bound is safe to probe, and a probe runs once a minute at most.
const DELEGATE_OWNER_STILL_MS = 60_000
const DELEGATE_OWNER_PROBE_MS = 60_000
const DELEGATE_OWNER_PROBE_TIMEOUT_MS = 2000
// A running record with no owner pid is a corpse once its own stamps are
// silent past clauth's running TTL: silence is the only rule such a record
// answers.
const DELEGATE_OWNERLESS_SILENT_MS = (24 * 60 * 60 + 600) * 1000
// Claude Code's project folder names a slug past this length by its first
// characters plus the path's hash, so a longer name finds no transcript.
const PROJECT_SLUG_MAX = 200
// A transcript is read from its end: one `.jsonl` passes 4 MiB, and one tool
// result can fill a line of its own, so the bound is bytes, not lines.
const TRANSCRIPT_TAIL_BYTES = 512 * 1024
// The delegate's prompt is the transcript's first user entry: a long run has
// long pushed it out of the tail, so its name is read from the file's start.
const TRANSCRIPT_HEAD_BYTES = 256 * 1024
const TRANSCRIPT_READ_TIMEOUT_MS = 5000
// A message's first lines, at most, as a card shows them.
const MESSAGE_LINES = 12
// A message card's text rows at most, and a tool result's lines before its
// `… +N lines`.
const CARD_ROWS = 4
const RESULT_LINES = 3
// A tool call as the transcript records it, matched across the whole file
// when the end read does not hold all of it.
const TOOL_USE_MARK = '"type":"tool_use"'
const TRANSCRIPT_LINE_CHARS = 400
const NO_TRANSCRIPT = 'no transcript to show'
const EMPTY_TRANSCRIPT = 'nothing in the transcript yet'
// Claude Code's model word for a message it wrote itself (an API error, an
// interrupt), never the model a delegate runs.
const SYNTHETIC_MODEL = '<synthetic>'

// The band and the pane's running mark is Claude Code's spinner: its glyphs
// for the terminal, forward then back, one frame per 120 ms off the clock
// (Claude Code 2.1.325's bundle, measured 2026-11-14). Its 120 ms pick is
// ghostty's set off `TERM` alone, and one set for every other terminal (same
// bundle, measured 2026-11-17).
const SPINNER_GLYPHS = {
  ghostty: ['·', '✢', '✳', '✶', '✻', '✻'],
  other: ['·', '✢', '*', '✶', '✻', '✽'],
} as const
type SpinnerKind = keyof typeof SPINNER_GLYPHS
const spinnerFrames = (kind: SpinnerKind): readonly string[] => [
  ...SPINNER_GLYPHS[kind],
  ...[...SPINNER_GLYPHS[kind]].reverse(),
]
const MARK_FRAME_MS = 120
const LEAD_DOT = '●'
// The band's lead dot as Claude Code draws it: drawn always, its gray fading
// to half-dim and back over one 2 s cycle, one colour per frame. The gray is
// the dark theme's `inactive` (`inactive:"rgb(153,153,153)"`, 2.1.325's
// bundle) and the dim end that colour mixed with black at 0.5
// (`Aw(G,P,0.5)`, its `P={r:0,g:0,b:0}` declared beside it, same bundle,
// rounds each channel).
const DOT_FADE_MS = 2000
const DOT_GRAY = { r: 153, g: 153, b: 153 }
const DOT_HALF = { r: 77, g: 77, b: 77 }
const dotColour = (now: number): string => {
  // Claude Code's ramp over the cycle, inverted so the full gray starts it:
  // `1-(1-Math.cos(2*Math.PI*t/K))/2`, K = 2000.
  const level = (1 + Math.cos((2 * Math.PI * now) / DOT_FADE_MS)) / 2
  const channel = (half: number, full: number): number => Math.round(half + (full - half) * level)
  return `#${[channel(DOT_HALF.r, DOT_GRAY.r), channel(DOT_HALF.g, DOT_GRAY.g), channel(DOT_HALF.b, DOT_GRAY.b)]
    .map(value => value.toString(16).padStart(2, '0'))
    .join('')}`
}
// clauth's accent and its theme's background (catppuccin mocha's base).
const ACCOUNT_BLUE = '#43abe5'
const PANE_BG = '#1e1e2e'
const LIST_TITLE_COLOR = '#d97757'
// The spaces between the band's control, each chip and its `+N`.
const BAND_GAP = '   '
// The pane's split: the list's share of the body, its bounds, and the width
// below which neither half draws a frame.
const LIST_SHARE = 0.32
const LIST_MIN_COLUMNS = 12
const LIST_MAX_COLUMNS = 40
const FRAMED_MIN_COLUMNS = 60

// The rows' fields follow clauth's job record: bump a shape when they change,
// so a reload declines what the older module stored.
const DELEGATES = atom({ plugin: 'clauth', key: 'delegates' } as const, [] as ClauthDelegateRow[], {
  shape: 'delegates-2',
})
const DELEGATE_VIEW = atom(
  { plugin: 'clauth', key: 'delegateView' } as const,
  null as ClauthDelegateView | null,
  { shape: 'delegate-view-4' },
)

const encoder = new TextEncoder()

type HoldOutcome =
  | { type: 'allow' | 'deny'; from: 'desk' | 'device' }
  | { type: 'answers'; answers: Record<string, string>; notes: Record<string, string> }
  | { type: 'loss' }
  // The daemon's clean release of a held ask to the desk: the daemon keeps
  // listing the ask, read-only, until its close. A call's ask closes once the
  // call settles, after the desk's dialog and its run; a bare query opens no
  // dialog and closes at once.
  | { type: 'released' }

// The stored prompt's one contract lives in `types/index.d.ts`.
type QueuedPrompt = ClauthQueuedPrompt

type PromptOutcome = 'delivered' | 'held' | 'removed'

type HeldEntry = {
  kind: 'decision' | 'answers'
  tool: string
  desc: string
  turn: string | null
  // The session the ask opened in, which its close must go out under even once
  // a `/clear` moved the module's own id on.
  session: string
  resolve: (o: HoldOutcome) => void
}

// Per-load runtime state. The values a hot reload must keep, the event
// sequence number, the load count, the prompt queue and the rows due, live in
// `$.state` (SEQ, LOAD, PROMPTS, ROWS_DUE);
// everything here is re-established by the `session.start` that fires again on
// a reload.
let inert = false
let socketPath: string | null = null
let sessionId: string | null = null
// The id a continuing end (CONTINUING_ENDS) left behind: the process stays and
// `$.session.id()` moves on with no `session.start`, so the poll waits for it
// to leave this id, then registers the new one with the last `session.start`'s
// fields.
let endedSessionId: string | null = null
// This module load's number, one above the last load's (LOAD), sent on every
// start and poll: a start and a poll ride different connections, so the daemon
// tells a poll the torn-down module already sent from one of this load's.
let loadNumber: number | null = null
let startFields: Record<string, unknown> = {}
let interactive = false
let pollStarted = false
let pollCancel: Timer | null = null
let pollInFlight: Promise<void> | null = null
let sendChain: Promise<unknown> = Promise.resolve()
let nextPollAfter = 0
let turnId: string | null = null
// Each subagent with an open turn, by agent id, in first-start order: every
// poll carries them so the daemon's snapshot recovers from a start or end
// frame the bridge refused or lost. In memory only, never `$.state`: a
// persisted entry whose end fired during a reload would stick for the session,
// while this one only undercounts until that subagent's own end.
let agentTurns = new Map<string, string>()
// Phone prompts oldest first; only the head is ever tried. The same array is
// kept in `$.state` (PROMPTS), which `session.start` loads as the authority.
let promptQueue: QueuedPrompt[] = []
// The uploaded files phone prompts carried into the conversation `grantSession`
// names, by absolute path: a Read of exactly one of them runs without a
// dialog there. Each poll answer from a daemon that hands them back replaces
// both. In memory only, never `$.state`: a fresh load lets the engine decide
// until its first poll answer.
let grantSession: string | null = null
let grantedPaths = new Set<string>()
// Bumped at each session end: an attempt that settles under an older epoch
// belongs to a conversation that is gone.
let promptEpoch = 0
// The epoch whose drain is running, null when none is.
let drainEpoch: number | null = null
// A drain attempt that found one already running, so the running drain starts
// one more when it releases the flag and the session is still idle.
let drainAgain = false
// This plugin's manifest name, as `$.plugin.name` gives it, read at each start.
let pluginName = ''
// The `$.prompt.submit` calls that are out; one can stay out across a `/clear`
// or a `/resume`. Nothing in a `prompt` row says which submit it belongs to, so
// only a call that was the one possible source of its row (`alone` throughout,
// not `doubted` at its start) reports a record. `rows` are the uuids of the rows
// in the call's `asUser` form that came while it was out.
type PromptFlight = { asUser: boolean; rows: string[]; alone: boolean; doubted: boolean }
let promptFlights = new Set<PromptFlight>()
// The most `prompt` rows that may still come for the submits made so far, those
// of the loads before this one included. Every change made once the count is
// adopted and while this load owns the stored one goes to `$.state` (ROWS_DUE),
// awaited by nothing, so the store never holds a prompt up.
let promptRowsDue = 0
// Prompts marked `submitting` whose submit has not gone out yet: the stored
// count holds their rows ahead of the submit.
let promptsGoingOut = 0
// Whether `promptRowsDue` holds what the loads before this one were owed.
// Until then a row may come that it does not count, so every submit is in doubt.
let isRowsDueAdopted = false
// Tells this load's stored count from one a replaced load writes: that one can
// still settle a submit after this load started (measured 2026-12-22, 2.1.355).
const rowsDueOwner = Math.random().toString(36).slice(2)
let helds = new Map<string, HeldEntry>()
// Permission asks the daemon took but does not hold — taken unheld, or released
// back to the desk — by ask id, each with the session it opened in and the tool
// call (`tool_use_id`) whose settling closes it.
let unheldAsks = new Map<string, { session: string; call: string }>()
// The asks this module load applied a device answer to, for the conversation's
// length: a parked wait and the poll both carry each answer, and any delivery
// finding no hold re-reports `applied` rather than the loss a `not_held` would
// read if the applied post's retry has not landed yet. No count of deliveries
// is assumed, so ids leave only with their `session.end` (one id per answer
// the conversation applied); a reload starts empty.
let appliedAsks = new Set<string>()
let interruptedTurn: string | null = null
let askCounter = 0
// The last cadence run per scope, keyed by agent id, the main thread's key empty.
let lastNoteAt = new Map<string, number>()
// The delegates pane's runtime. Each job file's last-read stamp (mtime and
// size) lets an unchanged record, another session's included, be read once
// rather than every tick; the viewed transcript's stamp does the same for it.
let jobsDir: string | null = null
let projectsDir: string | null = null
// The home directory a transcript's paths show as `~`; null where it is `/`.
let homeDir: string | null = null
let delegatesTimer: Timer | null = null
let delegateScanInFlight: Promise<void> | null = null
let delegateCallsInFlight = 0
let jobFileStamps = new Map<string, string>()
let viewStamp: string | null = null
// Bumped by each choice of the delegate the pane shows and by its close: a
// transcript read that settles under an older count shows a choice since
// replaced.
let viewChoice = 0
// Above zero while a choice's reads are in flight: the refresh's no-view
// branch skips, so a tick landing inside them never chooses a delegate of
// its own. Settled on every exit of the choice, a throw included, so one
// failed choice never silences the branch for the pane's life.
let pendingChoice = 0
// The pane's transcript window: its top row, held as the item that row sits
// in (its key) and the row within it; null while the window follows the end.
// A delegate choice or a pane reopen puts it back at the end; new output
// leaves a scrolled window where it was, resolved by that key when the items
// are read again (a result landing on a call grows it below the rows above,
// and its key never changes).
let transcriptScroll: { id: string; anchor: { key: string; row: number } | null } = { id: '', anchor: null }
// The sizes the last pane draw used, which the scroll hook moves windows by:
// the transcript's rows, the card width its layout counts, the list's columns.
let drawnTranscriptRows = 1
let drawnCardWidth = 1
let drawnListWidth = 1
// The list's own window: its top row, clamped to its entries at each draw. A
// pane close puts it back at the top; choosing a delegate leaves it, so the
// chosen entry stays where the press found it.
let listScrollTop = 0
let monitorServer: string = MONITOR_SERVERS.mcp__plugin_clauth_clauth__delegate
let monitorTool: DelegateTool | null = null
// The live rows whose record file last moved, when, its owner, and the newest
// stamp the record's own fields carry: the owner probe's throttle, the pid it
// asks about, and the silence an ownerless record is judged by.
let recordWatches = new Map<string, { movedAt: number; ownerPid: number; probedAt: number; silentAt: number }>()
// The live rows whose record was already absent at the previous scan.
const delegateAbsentScans = new Map<string, number>()
// Job ids a cancel named (a blocking call's own settle, or clauth's reply to
// a stop press), settled by the scan that finds their record gone.
const cancelledJobs = new Set<string>()
// The session ids a `/clear` ended. Their rows die with `$.state`, so a run
// still live under one is adopted again while it runs.
const priorSessions = new Set<string>()
// The live rows a `/clear` took out of `$.state`, held until the store read
// that merges them back commits its rows.
let carriedRows: ClauthDelegateRow[] = []
// When the band last asked for a store read.
let bandScanAt = 0
// The redraw due at the marks' next change, while a drawing shows a live run.
let frameTimer: Timer | null = null
// The spinner's frames as Claude Code picks them: ghostty's off `TERM` at the
// session's start, else every other terminal's.
let spinner: readonly string[] = spinnerFrames('other')
// Whether this host's `ps` answers the owner probe's form: null until asked.
let psFormWorks: boolean | null = null
// Bumped at each session end: a store read that settles under an older epoch
// belongs to a conversation that is gone.
let sessionEpoch = 0
let sessionEnding = false
// The tool calls whose permission ask or question is up now, and the delegate
// the pane showed when the first of them closed it; null while no dialog has
// closed the pane.
const dialogCalls = new Set<string>()
let paneBeforeDialog: { focus: string | null } | null = null
// When this process's session started: a record first seen finished but whose
// run ended before this was told in its own conversation.
let deliveredSince = 0

const bodyBytes = (body: string): number => encoder.encode(body).length

const oneLineJson = (value: unknown): string => {
  try {
    return JSON.stringify(value) ?? String(value)
  } catch {
    return String(value)
  }
}

// The first non-empty line, with an ellipsis when more content follows, so a
// multi-line command never grows the row past its two lines.
const collapseLines = (s: string): string => {
  const lines = s.replace(/\r\n?/g, '\n').split('\n')
  let i = 0
  while (i < lines.length && lines[i]!.trim() === '') i += 1
  if (i >= lines.length) return ''
  const first = lines[i]!
  const more = lines.slice(i + 1).some(l => l.trim() !== '')
  return more ? `${first}…` : first
}

// What line 1's `<what it acts on>` shows for a tool: Bash's command, a file
// tool's path, else the input as one-line JSON.
const describeInput = (tool: string, input: unknown): string => {
  if (tool === 'Bash') return collapseLines((input as { command?: string })?.command ?? '')
  if (tool === 'Write' || tool === 'Edit' || tool === 'Read') {
    return (input as { file_path?: string })?.file_path ?? ''
  }
  return oneLineJson(input)
}

// The first question's text, the AskUserQuestion row's line 1 description.
const firstQuestion = (input: unknown): string => {
  if (Array.isArray(input)) {
    const first = input[0] as { question?: unknown } | undefined
    if (first && typeof first.question === 'string') return collapseLines(first.question)
  }
  return ''
}

// The 1-based line `oldString` starts on in the bytes read; null when it is
// absent or, without `replaceAll`, matches twice, overlapping included. The
// engine searches a CRLF-folded copy, so this does too, and the BOM of a UTF-16
// file this read garbles shows as two U+FFFD (measured 2026-11-07, 2.1.319).
const startLineIn = (text: string, oldString: string, replaceAll: boolean): number | null => {
  if (text.startsWith('\u{fffd}\u{fffd}')) return null
  const folded = text.replaceAll('\r\n', '\n')
  const first = folded.indexOf(oldString)
  if (first === -1) return null
  if (!replaceAll && folded.indexOf(oldString, first + 1) !== -1) return null
  let line = 1
  for (let at = folded.indexOf('\n'); at !== -1 && at < first; at = folded.indexOf('\n', at + 1)) {
    line += 1
  }
  return line
}

// The pre-edit line of an Edit ask, or null: the number is a nicety on the ask,
// so this read may not fail the ask, and holds it for its bound at most.
async function editStartLine($: EngineInterface, input: unknown): Promise<number | null> {
  const { file_path: path, old_string: oldString, replace_all: replaceAll } = (input ?? {}) as {
    file_path?: unknown
    old_string?: unknown
    replace_all?: unknown
  }
  if (typeof path !== 'string' || typeof oldString !== 'string' || oldString === '') return null
  try {
    const text = await new Promise<string | null>((resolve, reject) => {
      const bound = $.clock.after(START_LINE_READ_BOUND_MS, () => resolve(null))
      $.fs.read(path).then(resolve, reject).finally(() => bound.cancel())
    })
    return text === null ? null : startLineIn(text, oldString, replaceAll === true)
  } catch {
    return null
  }
}

function mintAskId(): string {
  askCounter += 1
  return `ask-${askCounter}-${Math.random().toString(36).slice(2, 10)}`
}

function bridgeUrl(path: string): string {
  return `http://localhost${path}`
}

function fetchBridge(
  $: EngineInterface,
  path: string,
  method: string,
  body?: string,
  timeoutMs?: number,
) {
  return $.http.fetch(bridgeUrl(path), {
    socketPath: socketPath as string,
    method,
    headers: body !== undefined ? { 'content-type': 'application/json' } : undefined,
    body,
    ...(timeoutMs !== undefined ? { timeoutMs } : {}),
  })
}

function nextSeq($: EngineInterface): Promise<number> {
  return update($, SEQ, cur => (cur ?? 0) + 1)
}

// A prompt's `files` as the daemon sends them: none when absent, null for
// anything but a list of paths, which this mod never takes.
function pathsOf(value: unknown): string[] | null {
  if (value === undefined) return []
  if (!Array.isArray(value) || !value.every(path => typeof path === 'string')) return null
  return value as string[]
}

// Keeps the prompt queue in `$.state` the way SEQ is kept: every change writes
// the whole array, so a fresh load resumes the queue a dead module left.
async function savePrompts($: EngineInterface): Promise<void> {
  await update($, PROMPTS, () => promptQueue)
}

// Loads the stored queue at a fresh `session.start`: the state is the
// authority over the empty module state. An entry marked `submitting` was
// handed to Claude Code by the dead module and may already be in its queue, so
// it is reported dropped and never resubmitted. Answers how many were marked.
async function loadPrompts($: EngineInterface): Promise<number> {
  const stored = (await $.state.get(PROMPTS)).value as unknown
  promptQueue = []
  if (!Array.isArray(stored)) return 0
  let submitting = 0
  let changed = false
  for (const raw of stored) {
    if (typeof raw !== 'object' || raw === null) {
      changed = true
      continue
    }
    const entry = raw as { text?: unknown; id?: unknown; tries?: unknown; submitting?: unknown; files?: unknown }
    if (typeof entry.text !== 'string') {
      changed = true
      continue
    }
    if (entry.submitting === true) {
      changed = true
      submitting += 1
      if (typeof entry.id === 'string') {
        void postEvent($, 'prompt', { prompt: entry.id, state: 'dropped', reason: 'unknown' })
      }
      continue
    }
    const files = pathsOf(entry.files)
    if (files === null) {
      changed = true
      continue
    }
    promptQueue.push({
      text: entry.text,
      ...(typeof entry.id === 'string' ? { id: entry.id } : {}),
      tries: typeof entry.tries === 'number' ? entry.tries : 0,
      ...(files.length > 0 ? { files } : {}),
    })
  }
  if (changed) await savePrompts($)
  return submitting
}

// Takes over the count of rows the loads before this one were owed: the row of
// a prompt they submitted would look like the next prompt's own. `submitting`
// is how many stored prompts they left marked; the stored count holds those
// too, so the larger of the two counts each row once. A count this mod cannot
// read stands for one row.
async function adoptRowsDue($: EngineInterface, submitting: number): Promise<void> {
  let left = 1
  try {
    await update($, ROWS_DUE, stored => {
      left = Math.max(rowsLeft(stored), submitting)
      return isRowsDueAdopted ? storedRowsDue() : { owner: rowsDueOwner, rows: left }
    })
  } catch {
    left = Math.max(left, submitting)
  }
  // A prompt that ended the doubt before the store answered has counted anew.
  if (isRowsDueAdopted) return
  isRowsDueAdopted = true
  setRowsDue($, promptRowsDue + left)
}

// The rows a stored count stands for: none where no load wrote one, one where
// the value is no count.
function rowsLeft(stored: unknown): number {
  if (stored === undefined) return 0
  const rows = objectOf(stored)?.rows
  return typeof rows === 'number' && Number.isSafeInteger(rows) && rows >= 0 ? rows : 1
}

function setRowsDue($: EngineInterface, rows: number): void {
  promptRowsDue = Math.max(0, rows)
  void saveRowsDue($)
}

// Stores the count as it stands when the write goes out, unless another load
// has taken the stored one over.
async function saveRowsDue($: EngineInterface): Promise<void> {
  if (!isRowsDueAdopted) return
  try {
    await update($, ROWS_DUE, stored =>
      stored === undefined || stored.owner === rowsDueOwner ? storedRowsDue() : stored,
    )
  } catch {
    // The stored count goes stale: a later load may miscount, and no prompt's
    // delivery depends on it.
  }
}

function storedRowsDue(): ClauthRowsDue {
  return { owner: rowsDueOwner, rows: promptRowsDue + promptsGoingOut }
}

// Writes the count into the next conversation's `$.state`, which starts empty
// while a submit of the last one can still be out. It asks for no owner: a load
// replaced while its own `carryRowsDue` waits writes over the count of the load
// after it, whose count then stays out of the store until the next conversation.
async function claimRowsDue($: EngineInterface): Promise<void> {
  if (!isRowsDueAdopted) return
  try {
    await $.state.set(ROWS_DUE, storedRowsDue())
  } catch {
    // As in `saveRowsDue`.
  }
}

// Claude Code empties `$.state` as the session id leaves `ended`, just after
// the `session.end` hook settled. The count goes back in as soon as the id
// moved: the poll that registers the next id can be seconds away.
async function carryRowsDue($: EngineInterface, ended: string): Promise<void> {
  try {
    for (let check = 0; check < ID_MOVE_CHECKS && (await $.session.id()) === ended; check++) {
      await $.clock.sleep(ID_MOVE_CHECK_MS)
    }
  } catch {
    // The poll writes the count once the id can be read (`pollSession`).
    return
  }
  await claimRowsDue($)
}

// Runs `fn` as the next link of one ordered send chain: a link allocates its
// seq and fetches together, so concurrent sends never reorder and a 409 from
// the daemon's high-water mark cannot land on the wrong event. A rejected link
// must not wedge the chain, so the tail swallows every link's error.
function enqueueSend<T>(fn: () => Promise<T>): Promise<T> {
  const link = sendChain.then(fn)
  sendChain = link.then(
    () => undefined,
    () => undefined,
  )
  return link
}

// Posts one event under `session`, the id current at the call, and answers
// whether the daemon took it.
async function postEvent(
  $: EngineInterface,
  kind: string,
  fields: Record<string, unknown> = {},
  session: string | null = sessionId,
): Promise<boolean> {
  const status = await sendEvent($, kind, fields, session)
  return status !== null && status >= 200 && status < 300
}

// `postEvent`'s post, answering the daemon's status: null when the event was
// never sent or no answer came. The link joins the send chain at the call.
function sendEvent(
  $: EngineInterface,
  kind: string,
  fields: Record<string, unknown>,
  session: string | null,
): Promise<number | null> {
  if (inert || session === null) return Promise.resolve(null)
  return enqueueSend(async () => {
    const seq = await nextSeq($)
    const body = JSON.stringify({ session, seq, kind, ...fields })
    if (bodyBytes(body) > BODY_LIMIT) return null
    try {
      return (await fetchBridge($, '/event', 'POST', body)).status
    } catch {
      // A refused or unreachable daemon must not stall the session: the event
      // is best-effort, the daemon re-syncs from its own state.
      return null
    }
  }).catch(() => null)
}

// Posts `ask_opened` and reads the daemon's hold answer: the session the ask
// opened under and whether the daemon holds it, once the daemon took the ask,
// which every ok reply means (`ask_opened` arm in `src/daemon/bridge.rs`); null
// when it never did (no session, over-bound body, unreachable socket, a non-ok
// reply). A reply that does not parse holds nothing.
async function postAskOpened(
  $: EngineInterface,
  ask: string,
  tool: string,
  input: unknown,
  agentId: string | undefined,
): Promise<{ session: string; held: boolean } | null> {
  const session = sessionId
  if (session === null) return null
  // Started here and awaited in the link: a slow read ahead of a quick one
  // must not swap their asks in the send order.
  const startLine = tool === 'Edit' ? editStartLine($, input) : undefined
  return enqueueSend(async () => {
    const fields: Record<string, unknown> = { ask, tool, input }
    if (agentId !== undefined) fields.agent_id = agentId
    if (startLine !== undefined) fields.start_line = await startLine
    const seq = await nextSeq($)
    const body = JSON.stringify({ session, seq, kind: 'ask_opened', ...fields })
    if (bodyBytes(body) > BODY_LIMIT) return null
    let res
    try {
      res = await fetchBridge($, '/event', 'POST', body)
    } catch {
      return null
    }
    if (!res.ok) return null
    return { session, held: holdAnswer(res.text) }
  }).catch(() => null)
}

function holdAnswer(reply: string): boolean {
  try {
    return (JSON.parse(reply) as { hold?: boolean }).hold === true
  } catch {
    return false
  }
}

// An ask the daemon lists but does not hold — taken unheld, or a held one it
// released to the desk — goes to Claude Code's own dialog, so only the desk
// settles it, and the daemon lists it until it is closed or the session ends.
// A query opens no dialog and closes at once; a real call's ask closes once
// that call settles (`closeUnheldAsks`).
function closeUnheldAskWhenSettled(
  $: EngineInterface,
  ask: string,
  session: string,
  call: string | undefined,
): void {
  if (call === undefined) closeUnheldAsk($, ask, session)
  else unheldAsks.set(ask, { session, call })
}

function closeUnheldAsk($: EngineInterface, ask: string, session: string): void {
  void postRetried($, 'ask_closed', { ask, by: 'desk' }, session)
}

// Posts a settled ask's event or a stop's receipt, settling once this first
// post has an answer: the ask's close, or the receipt a waiting phone answer or
// stop needs. A post that drew no answer or a 5xx goes out again in the
// background, POST_RETRY_MS apart, up to POST_TRIES posts in all, so the caller
// never waits on a retry; a 4xx is the daemon's last word on the event (the
// session moved on, or the event was refused), so it is not retried. Every
// event posted here is idempotent there: a second close drops a kept payload
// and a second receipt reports what already settled.
function postRetried(
  $: EngineInterface,
  kind: string,
  fields: Record<string, unknown>,
  session: string,
): Promise<void> {
  const post = async (tries: number): Promise<void> => {
    const status = await sendEvent($, kind, fields, session)
    if ((status === null || status >= 500) && tries < POST_TRIES) {
      $.clock.after(POST_RETRY_MS, () => void post(tries + 1))
    }
  }
  return post(1)
}

// The engine raises `tool.check` inside the `tool.call` chain's `next` (the
// 2.1.322 types), so a call whose hooks did not fail before `next` has settled
// every check it raised; the `tool.call` hooks in this file let no await before
// `next` reject.
function closeUnheldAsks($: EngineInterface, call: string | undefined): void {
  if (call === undefined) return
  for (const [ask, unheld] of unheldAsks) {
    if (unheld.call !== call) continue
    unheldAsks.delete(ask)
    closeUnheldAsk($, ask, unheld.session)
  }
}

// The oldest held ask, the one the desk row shows; its buttons answer that ask.
async function setHeldRow($: EngineInterface): Promise<void> {
  const first = helds.entries().next().value as [string, HeldEntry] | undefined
  const row = first
    ? { ask: first[0], kind: first[1].kind, tool: first[1].tool, desc: first[1].desc }
    : null
  await $.state.set(HELD, row)
}

async function resolveHold(
  $: EngineInterface,
  ask: string,
  outcome: HoldOutcome,
  postClose: boolean,
  aborted = false,
): Promise<void> {
  const entry = helds.get(ask)
  if (!entry) return
  helds.delete(ask)
  const by =
    aborted && interruptedTurn !== null && interruptedTurn === entry.turn ? 'interrupt' : 'desk'
  try {
    await setHeldRow($)
  } catch {
    // The drawing read is best-effort; the hold itself is over.
  }
  if (postClose) {
    await postRetried($, 'ask_closed', { ask, by }, entry.session)
  }
  entry.resolve(outcome)
}

// The desk answered (a Button press): close the ask at the desk and resolve.
function answerFromDesk($: EngineInterface, ask: string, decision: 'allow' | 'deny'): void {
  void resolveHold($, ask, { type: decision, from: 'desk' }, true)
}

// A phone answer for an ask: the daemon closes it, so no close is posted.
function answerFromDevice($: EngineInterface, ask: string, outcome: HoldOutcome): Promise<void> {
  return resolveHold($, ask, outcome, false)
}

// The desk took the AskUserQuestion back: release the hold and hand the engine
// its own question dialog.
function releaseToDesk($: EngineInterface, ask: string): void {
  void resolveHold($, ask, { type: 'loss' }, true)
}

// The outcome a device answer gives `entry`'s hold, or null for a form the hold
// does not take.
function deviceOutcome(entry: HeldEntry, cmd: Record<string, unknown>): HoldOutcome | null {
  if (entry.kind === 'decision') {
    // A permission ask releases only on a decision; the other form is ignored.
    if (cmd.decision !== 'allow' && cmd.decision !== 'deny') return null
    return { type: cmd.decision, from: 'device' }
  }
  // An AskUserQuestion releases only on answers, each value a string, and at
  // least one answer: an empty map holds nothing the engine can use.
  if (cmd.answers === null || typeof cmd.answers !== 'object') return null
  const pairs = Object.entries(cmd.answers as Record<string, unknown>)
  if (pairs.length === 0) return null
  if (!pairs.every(([, v]) => typeof v === 'string')) return null
  // Built with `fromEntries`, never by assignment: a question whose exact text
  // is `__proto__` must survive as an own key.
  const answers = Object.fromEntries(pairs) as Record<string, string>
  // A note is optional: one that is not a non-empty string is dropped, never a
  // reason to hold back the answers beside it.
  const notePairs =
    cmd.notes !== null && typeof cmd.notes === 'object'
      ? Object.entries(cmd.notes as Record<string, unknown>).filter(
          ([, v]) => typeof v === 'string' && v !== '',
        )
      : []
  const notes = Object.fromEntries(notePairs) as Record<string, string>
  return { type: 'answers', answers, notes }
}

// A device answer, off the hold's own wait or the poll under `session`; both
// carry it, and both report the same receipt. The daemon answers the device
// once this module's receipt lands: `applied` once a hold took the answer,
// `not_held` when this module holds nothing for it (the desk or an interrupt
// resolved it first, or another module load held it). A form the hold does not
// take reports nothing: this daemon refuses every such form, and the hold's
// wait resolves it as a loss.
async function handleAnswer(
  $: EngineInterface,
  ask: string,
  cmd: Record<string, unknown>,
  session: string,
): Promise<void> {
  const entry = helds.get(ask)
  if (!entry) {
    // A delivery of an answer this load already applied re-reports `applied`,
    // so no copy can read as a loss ahead of the applied post's own retry.
    // Every other answer finding no hold is a loss.
    const applied = appliedAsks.has(ask)
    void postRetried($, 'answer_receipt', { ask, state: applied ? 'applied' : 'not_held' }, session)
    return
  }
  const outcome = deviceOutcome(entry, cmd)
  if (outcome === null) return
  // The hold is gone once `answerFromDevice` returns, and this `applied` joins
  // the send chain before anything else runs. Its retry after a 5xx can be
  // overtaken by the answer's later deliveries, each of which re-reports
  // `applied` from `appliedAsks` until the conversation ends.
  const resolved = answerFromDevice($, ask, outcome)
  appliedAsks.add(ask)
  void postRetried($, 'answer_receipt', { ask, state: 'applied' }, entry.session)
  await resolved
}

async function handleCommand($: EngineInterface, cmd: Record<string, unknown>, session: string): Promise<void> {
  if (typeof cmd !== 'object' || cmd === null) return
  switch (cmd.kind) {
    case 'prompt': {
      const files = pathsOf(cmd.files)
      if (typeof cmd.text === 'string' && files !== null) {
        // It joins the tail; an idle arrival starts the drain, which always
        // takes the head, so it never overtakes an older prompt.
        promptQueue.push({
          text: cmd.text,
          ...(typeof cmd.prompt === 'string' ? { id: cmd.prompt } : {}),
          tries: 0,
          ...(files.length > 0 ? { files } : {}),
        })
        await savePrompts($)
        if (turnId === null) void drainPrompts($)
      }
      break
    }
    case 'interrupt':
      if (turnId !== null) {
        interruptedTurn = turnId
        try {
          await $.turn.abort({ turnId })
        } catch {
          // The abort was refused; the tag must not outlive the interrupt.
          interruptedTurn = null
        }
      }
      break
    case 'answer':
      if (typeof cmd.ask === 'string') {
        await handleAnswer($, cmd.ask, cmd, session)
      }
      break
    case 'stop_agent':
      // Not awaited: the stop runs a tool or an MCP call, and the session's
      // one poll must not wait on it.
      if (typeof cmd.stop === 'string') void stopFromPhone($, cmd.stop, cmd, session)
      break
  }
}

// What a phone's stop did: a subagent `stopped`, a delegate's server `asked`
// to stop it, or a run already over, `not_found`. Null where this module
// cannot tell, which posts no receipt: the daemon then says the stop is
// unconfirmed rather than claim either.
type StopState = 'stopped' | 'asked' | 'not_found'

// Runs the stop the daemon queued as `stop` and reports what it did. The daemon
// answers the phone, and tells the session of a stopped subagent, on this
// receipt alone.
async function stopFromPhone(
  $: EngineInterface,
  stop: string,
  cmd: Record<string, unknown>,
  session: string,
): Promise<void> {
  let state: StopState | null = null
  try {
    if (typeof cmd.agent === 'string') state = await stopSubagent($, cmd.agent)
    else if (typeof cmd.job === 'string') state = await stopJob($, cmd.job)
  } catch {
    // A stop that failed part way may have landed: no receipt claims either.
  }
  if (state !== null) void postRetried($, 'stop_receipt', { stop, state }, session)
}

// TaskStop's refusals of a task that is over. The first was measured on Claude
// Code 2.1.341 on 2026-12-10, the second read from its binary the same day.
const TASK_OVER = /No task found with ID|is not running \(status/

// Stops one running subagent, background or nested, with Claude Code's own
// TaskStop. An id TaskStop does not know whose turn is still open here is no
// task it can stop (a forked skill's run), not a run that ended.
async function stopSubagent($: EngineInterface, agent: string): Promise<StopState | null> {
  const settled = await $.tool.call({ tool: 'TaskStop', task_id: agent })
  if (settled.deny !== undefined) return null
  if (settled.isError !== true) return objectOf(settled.result)?.task_id === agent ? 'stopped' : null
  return TASK_OVER.test(settled.text ?? '') && !agentTurns.has(agent) ? 'not_found' : null
}

// Stops one delegate through the pane's own cancel. A cancel that stopped
// nothing reads as a run that is over once no record says it still runs.
async function stopJob($: EngineInterface, id: string): Promise<StopState | null> {
  const cancel = await cancelDelegate($, id)
  if (cancel === 'asked') return 'asked'
  if (cancel === 'finished') return 'not_found'
  return (await isDelegateRunning($, id)) ? null : 'not_found'
}

// Submits the queue's prompts oldest first while the session is idle. One drain
// runs at a time, so a turn.complete landing while a submit is in flight never
// submits the same head twice; a drain attempt that finds one running is
// recorded and retried once the running drain releases its flag, so a
// completion landing during its final save is not lost. A delivery ends the
// drain: the delivered prompt's own turn.complete drains the next one, so this
// hook never holds the next turn open waiting on a prompt that only that turn
// can finish.
async function drainPrompts($: EngineInterface): Promise<void> {
  if (drainEpoch === promptEpoch) {
    drainAgain = true
    return
  }
  const epoch = promptEpoch
  drainEpoch = epoch
  drainAgain = false
  try {
    while (turnId === null && promptQueue.length > 0) {
      const head = promptQueue[0]
      if (head === undefined) break
      // A prompt whose file is gone would send the model to a path that no
      // longer opens: it drops whole, its text included.
      if (head.files !== undefined) {
        const present = await filesPresent($, head.files)
        if (epoch !== promptEpoch) return
        if (!present) {
          await settleHead($, 'dropped', 'file_not_found')
          continue
        }
      }
      // Marked in flight before the submit, so a reload mid-submit sees it and
      // never resubmits a prompt Claude Code may already hold.
      head.submitting = true
      // Sent ahead of the mark, so the store counts the row before its submit
      // goes out.
      promptsGoingOut += 1
      void saveRowsDue($)
      try {
        await savePrompts($)
      } finally {
        promptsGoingOut -= 1
      }
      const { outcome, record } = await tryPrompt($, head.text)
      if (epoch !== promptEpoch) return
      if (outcome === 'held') {
        delete head.submitting
        head.tries += 1
        await savePrompts($)
        if (head.tries < MAX_PROMPT_TRIES) return
        await settleHead($, 'dropped', 'refused')
      } else if (outcome === 'delivered') {
        // A call that came while this submit was out is covered by the
        // delivered prompt's own turn.complete; replaying it now would submit
        // the next prompt before that turn starts.
        drainAgain = false
        await settleHead($, 'delivered', undefined, record)
        return
      } else {
        await settleHead($, 'dropped', 'removed')
      }
    }
  } catch {
    // A poll starts its drain unawaited, so a rejection here would land with no
    // handler; the queue keeps its head for the next turn.complete to retry.
  } finally {
    if (drainEpoch === epoch) drainEpoch = null
    if (drainAgain && epoch === promptEpoch && turnId === null) {
      drainAgain = false
      void drainPrompts($)
    }
  }
}

// Notes a `prompt` row Claude Code raised on the main loop for one of this
// plugin's submits. While calls are out, a row in a form none of them used is
// no row of theirs, so theirs stay due.
function notePromptRow(
  $: EngineInterface,
  e: { door: string; origin: unknown; uuid: string; agentId?: string },
): void {
  if (e.door !== 'prompt' || e.agentId !== undefined) return
  if (typeof e.origin !== 'object' || e.origin === null) return
  const origin = e.origin as { kind?: unknown; name?: unknown; asUser?: unknown }
  if (origin.kind !== 'plugin' || origin.name !== pluginName) return
  if (origin.asUser !== undefined && origin.asUser !== true) return
  if (typeof e.uuid !== 'string' || e.uuid === '') return
  const asUser = origin.asUser === true
  const sources = [...promptFlights].filter(flight => flight.asUser === asUser)
  if (promptFlights.size > 0 && sources.length === 0) return
  setRowsDue($, promptRowsDue - 1)
  for (const flight of sources) flight.rows.push(e.uuid)
}

async function tryPrompt($: EngineInterface, text: string): Promise<{ outcome: PromptOutcome; record?: string }> {
  let settled: SettledSubmit
  try {
    settled = await submitPhonePrompt($, text)
  } catch {
    return { outcome: 'held' }
  }
  if (settled.drop === undefined) return { outcome: 'delivered', record: settled.record }
  return { outcome: HELD_INPUT_DROPS.includes(settled.drop) ? 'held' : 'removed' }
}

// Whether every file a prompt carries is still there. A look the engine
// refuses counts as there: the model's own Read then meets the same answer.
async function filesPresent($: EngineInterface, files: readonly string[]): Promise<boolean> {
  const found = await Promise.all(files.map(path => $.fs.exists(path).catch(() => true)))
  return found.every(Boolean)
}

async function settleHead(
  $: EngineInterface,
  state: 'delivered' | 'dropped',
  reason?: 'refused' | 'removed' | 'file_not_found',
  record?: string,
): Promise<void> {
  const head = promptQueue.shift()
  if (head === undefined) return
  await savePrompts($)
  if (head.id === undefined) return
  void postEvent($, 'prompt', {
    prompt: head.id,
    state,
    ...(reason !== undefined ? { reason } : {}),
    ...(record !== undefined ? { record } : {}),
  })
}

// How a submit settled: Claude Code's `drop` reason, undefined for an accepted
// one, and the `uuid` of the row it became when that is certain.
type SettledSubmit = { drop: unknown; record?: string }

async function submitOnce($: EngineInterface, args: { text: string; asUser?: true }): Promise<SettledSubmit> {
  const flight: PromptFlight = {
    asUser: args.asUser === true,
    rows: [],
    alone: promptFlights.size === 0,
    doubted: !isRowsDueAdopted || promptRowsDue > 0,
  }
  for (const other of promptFlights) other.alone = false
  promptFlights.add(flight)
  setRowsDue($, promptRowsDue + 1)
  let accepted = false
  try {
    const result: unknown = await $.prompt.submit(args)
    const drop = typeof result === 'object' && result !== null && 'drop' in result ? result.drop : undefined
    accepted = drop === undefined
    // A second row belongs to some other submit, and nothing says which one.
    const isCertain = flight.alone && !flight.doubted && flight.rows.length === 1
    return { drop, record: isCertain ? flight.rows[0] : undefined }
  } finally {
    promptFlights.delete(flight)
    if (!accepted) {
      // A submit that was not accepted raises no row from here on. A row that
      // came meanwhile may have been its own, and is already off the count.
      if (flight.rows.length === 0) setRowsDue($, promptRowsDue - 1)
    } else if (flight.alone && flight.rows.length > 0) {
      // Claude Code raises rows in time: an older one still missing is taken
      // as never coming, or it would leave every later prompt unnamed. That
      // holds for the rows of a count the store never answered with, too.
      isRowsDueAdopted = true
      setRowsDue($, 0)
    }
  }
}

// A phone prompt is the person's own words, so `asUser` has the model read it
// bare rather than framed as a plugin's message. A build refusing the option
// still delivers the prompt, framed, through one bare retry; a resolved drop is
// Claude Code's answer, so it gets none.
async function submitPhonePrompt($: EngineInterface, text: string): Promise<SettledSubmit> {
  try {
    return await submitOnce($, { text, asUser: true })
  } catch {
    return await submitOnce($, { text })
  }
}

// Whether a check is the model's Read of exactly one of the files phone
// prompts carried into the conversation running now, the file still there.
// The path is compared as the call spells it: a spelling that only resolves
// to the file keeps the engine's answer. A check standing for this or another
// mod's own `$.fs` call (`op`) is no Read the model makes.
async function isGrantedRead(
  $: EngineInterface,
  e: { tool: string; input: unknown; op?: unknown },
): Promise<boolean> {
  if (e.tool !== 'Read' || e.op !== undefined || grantSession === null) return false
  const path = (e.input as { file_path?: unknown } | null)?.file_path
  if (typeof path !== 'string' || !grantedPaths.has(path)) return false
  // The engine's own id: a `/clear` moves it before the poll speaks for the
  // next conversation.
  let current: string
  try {
    current = await $.session.id()
  } catch {
    return false
  }
  if (current !== grantSession) return false
  return await $.fs.exists(path).catch(() => false)
}

async function onPollError($: EngineInterface): Promise<void> {
  const now = await $.clock.now()
  nextPollAfter = now + POLL_BACKOFF_MS
}

// The open-turn fields a poll carries: the main loop's open turn (empty when
// none) and each open subagent turn, both sides percent-encoded. Read as the
// poll is built, so a turn that opened or closed since the last poll shows now.
function pollTurns(): string {
  let agents = ''
  let listed = 0
  for (const [agentId, turn] of agentTurns) {
    if (listed === MAX_POLL_AGENT_TURNS) break
    agents += `${listed === 0 ? '' : ','}${encodeURIComponent(agentId)}:${encodeURIComponent(turn)}`
    listed += 1
  }
  return `turn=${encodeURIComponent(turnId ?? '')}&agents=${agents}`
}

// One timer poll: the session's only poll, carrying prompts, interrupts,
// (redundantly) answers and the files phone prompts carried into the
// conversation. A held check never pumps this loop — it waits on its own
// `/wait` — so a poll error or a dropped remote flag here touches no hold.
async function doPoll($: EngineInterface): Promise<void> {
  try {
    const session = await pollSession($)
    if (session === null) return
    // Captured at issue: a reply that lands after the conversation ended must
    // not dispatch its commands into the next one.
    const epoch = promptEpoch
    // Only an answer from the daemon keeps the list: with no answer its
    // deletion sweep is not running, so the engine's own answer holds until a
    // poll answer lists the files again.
    const forgetGrants = (): void => {
      if (epoch !== promptEpoch) return
      grantSession = null
      grantedPaths = new Set()
    }
    let res
    try {
      res = await fetchBridge(
        $,
        `/poll?session=${encodeURIComponent(session)}&prompt_reports=1&caps=${CAPS.join(',')}&load=${loadNumber}&${pollTurns()}`,
        'GET',
        undefined,
        POLL_TIMEOUT_MS,
      )
    } catch {
      forgetGrants()
      await onPollError($)
      return
    }
    if (!res.ok) {
      // A refusal the daemon answers (503 busy) still counts as an answer.
      if (res.status !== 503) forgetGrants()
      await onPollError($)
      return
    }
    let parsed: unknown
    try {
      parsed = JSON.parse(res.text)
    } catch {
      forgetGrants()
      await onPollError($)
      return
    }
    if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
      forgetGrants()
      await onPollError($)
      return
    }
    const reply = parsed as { remote?: boolean; commands?: Record<string, unknown>[]; files?: unknown }
    if (
      (reply.remote !== undefined && typeof reply.remote !== 'boolean') ||
      (reply.commands !== undefined && !Array.isArray(reply.commands))
    ) {
      forgetGrants()
      await onPollError($)
      return
    }
    nextPollAfter = 0
    // The daemon's list is the whole of what this conversation may read
    // without asking; an answer that carries none leaves the last list
    // standing, and one this mod cannot read grants nothing.
    if (reply.files !== undefined && epoch === promptEpoch) {
      grantSession = session
      grantedPaths = new Set(pathsOf(reply.files) ?? [])
    }
    if (reply.remote !== true) return
    for (const cmd of reply.commands ?? []) {
      // Checked per command: an earlier command can wait while the
      // conversation ends, and none after it belongs to the next one.
      if (epoch !== promptEpoch) return
      try {
        await handleCommand($, cmd, session)
      } catch {
        // A refused command must not drop the ones behind it in the reply.
      }
    }
  } catch {
    // A defect in the poll handler must not reject the pump loop.
    await onPollError($).catch(() => {})
  }
}

// The id this poll runs under, null to skip the tick. An id `$.session.id()`
// names that is neither the registered nor the ended one is the process's
// next conversation: its `start` goes out first, and it is polled under only
// once the daemon took that `start`. A read that fails keeps the registered id.
async function pollSession($: EngineInterface): Promise<string | null> {
  let current: string
  try {
    current = await $.session.id()
  } catch {
    return sessionId
  }
  if (current === sessionId || current === endedSessionId) return sessionId
  // The next conversation's `$.state` may hold no LOAD, or a lower one, while
  // this load goes on sending its number: written back, a later load counts
  // above this one.
  await update($, LOAD, cur => Math.max(cur ?? 0, loadNumber ?? 0))
  void claimRowsDue($)
  if (!(await postEvent($, 'start', startFields, current))) {
    await onPollError($)
    return null
  }
  // A continuing end can land while that `start` was out and end this very id:
  // the next tick waits for the id after it.
  if (current === endedSessionId) return null
  sessionId = current
  endedSessionId = null
  return current
}

// The session a continuing end left behind stops being spoken for here, unless
// the poll already moved to the next one.
function leaveEndedSession(ended: string): void {
  endedSessionId = ended
  if (sessionId === ended) sessionId = null
}

// The timer's single in-flight poll: at most one timer poll parks at a time.
function pollOnce($: EngineInterface): Promise<void> {
  if (pollInFlight) return pollInFlight
  pollInFlight = doPoll($).finally(() => {
    pollInFlight = null
  })
  return pollInFlight
}

// The daemon released a held ask to the desk: it keeps listing the ask,
// read-only, until its close, so the close waits for the call's settle. The
// hook that held the ask owns the close: a bare check query opens no dialog and
// closes at once, and a call's ask once the call settles, after its run.
function takeDaemonRelease($: EngineInterface, ask: string): Promise<void> {
  return resolveHold($, ask, { type: 'released' }, false)
}

// One wait on one ask: a single `/wait` fetch under the session the ask opened
// in, parked at the daemon until that ask settles. The module's own id may have
// moved on (a `/clear` keeps the process under another), and the ask still
// belongs to the session that opened it. The awaited fetch pauses the hook
// budget, so a hold outlives the 10 s bound. Every failed wait reads as a loss
// for this ask alone; the daemon's clean release hands the ask to the desk,
// whose settle closes it (`takeDaemonRelease`).
async function waitOnce($: EngineInterface, ask: string, session: string): Promise<void> {
  let res
  try {
    res = await fetchBridge(
      $,
      `/wait?session=${encodeURIComponent(session)}&ask=${encodeURIComponent(ask)}`,
      'GET',
    )
  } catch {
    await resolveHold($, ask, { type: 'loss' }, true)
    return
  }
  if (!res.ok) {
    await resolveHold($, ask, { type: 'loss' }, true)
    return
  }
  let reply: { remote?: boolean; answer?: Record<string, unknown> | null; closed?: boolean }
  try {
    reply = JSON.parse(res.text) as typeof reply
  } catch {
    await resolveHold($, ask, { type: 'loss' }, true)
    return
  }
  if (reply.remote !== true) {
    // Only the clean release of a still-open ask defers the close; a closed
    // ask or a queued answer beside `remote: false` is no release and closes
    // at once, as every non-settle does. This daemon sends an answer only
    // beside `closed: true`, so the answer half guards against another
    // version's bare answer, not this daemon's.
    if (reply.closed === true || (reply.answer !== null && reply.answer !== undefined)) {
      await resolveHold($, ask, { type: 'loss' }, true)
      return
    }
    await takeDaemonRelease($, ask)
    return
  }
  if (reply.answer !== null && reply.answer !== undefined) {
    // A device answer, form-matched exactly as a poll answer is.
    await handleAnswer($, ask, reply.answer, session)
    if (helds.has(ask)) {
      // The answer's form did not match this hold, which only a daemon or mod
      // of another version delivers: the daemon refuses the wrong form and
      // empty or non-string answers. The daemon took the ask out of its open
      // asks, so resolve it as a loss (its close settles a route still waiting)
      // rather than re-waiting on a closed ask forever.
      await resolveHold($, ask, { type: 'loss' }, true)
    }
    return
  }
  if (reply.closed === true) {
    // Closed with no answer: the desk closed it (the press already resolved the
    // hold, so resolveHold no-ops) or the session ended — either way a still-
    // held ask resolves as a loss.
    await resolveHold($, ask, { type: 'loss' }, true)
    return
  }
  // The bound elapsed with the ask still open: wait again.
}

// Holds `ask` under the session it opened in until it resolves (desk, phone,
// loss, or an abort), waiting on that ask's own `/wait` so the hook budget stays
// paused on an awaited fetch. The race against the outcome promise makes a desk
// press or an abort end the wait without waiting out the parked fetch; its
// later reply is then ignored.
async function holdUntilSettled(
  $: EngineInterface,
  ask: string,
  session: string,
  kind: HeldEntry['kind'],
  tool: string,
  desc: string,
  turn: string | null,
  signal: AbortSignal | undefined,
): Promise<HoldOutcome> {
  let settled = false
  const hp = new Promise<HoldOutcome>(resolve => {
    // An abort resolves only this ask; a wait's loss also resolves only its own
    // ask.
    const onAbort = () => {
      void resolveHold($, ask, { type: 'loss' }, true, true)
    }
    signal?.addEventListener('abort', onAbort, { once: true })
    helds.set(ask, {
      kind,
      tool,
      desc,
      turn,
      session,
      resolve: o => {
        settled = true
        signal?.removeEventListener('abort', onAbort)
        resolve(o)
      },
    })
    // The signal may have aborted while the ask_opened round trip was still in
    // flight; a listener on an already-aborted signal never fires, so resolve
    // the hold now.
    if (signal?.aborted) onAbort()
  })
  try {
    await setHeldRow($)
  } catch {
    // The row is a convenience; the hold stands even when it cannot draw.
  }
  while (!settled && !signal?.aborted) {
    await Promise.race([hp, waitOnce($, ask, session)])
  }
  return hp
}

function startPollLoop($: EngineInterface): void {
  if (pollStarted) return
  pollStarted = true
  pollCancel = $.clock.every(POLL_INTERVAL_MS, async () => {
    if (inert) return
    // The timer owns the session's one poll; a hold never shares it.
    const now = await $.clock.now()
    if (now < nextPollAfter) return
    void pollOnce($)
  })
}

function stopPollLoop(): void {
  pollCancel?.cancel()
  pollCancel = null
  pollStarted = false
}

// The scope one note fire speaks for.
type NoteScope = {
  session_id: string
  tool_name: string
  agent_id?: string
}

// The window one fire belongs to: a subagent's calls never spend the main
// thread's window or another subagent's. The session's own windows start
// over at each `session.start` and at `session.end` (a `/clear` ends the
// conversation with no `session.start`), so the loop alone names the scope.
function noteWindowKey(agentId: string | undefined): string {
  return agentId ?? ''
}

// The classic hook input the note command reads, built from the tool call:
// `clauth`'s own parser keeps these fields, and the scope is the call's, so a
// subagent's note lands on the subagent's record. No transcript path rides
// along: the engine hands a hook none, and the command takes a subagent
// record's from the main record its `SessionStart` fire stamped.
function noteInput(e: NoteScope): string {
  return JSON.stringify({
    session_id: e.session_id,
    hook_event_name: 'PostToolUse',
    tool_name: e.tool_name,
    ...(e.agent_id !== undefined ? { agent_id: e.agent_id } : {}),
  })
}

// The command's classic envelope as text for the model, or nothing: it prints
// nothing when no note earned the fire, and every other answer is silence too.
function noteContext(stdout: string): string | null {
  try {
    const value = JSON.parse(stdout) as {
      hookSpecificOutput?: { hookEventName?: string; additionalContext?: unknown }
    }
    const out = value.hookSpecificOutput
    if (out === undefined || out.hookEventName !== 'PostToolUse') return null
    if (typeof out.additionalContext !== 'string') return null
    return out.additionalContext === '' ? null : out.additionalContext
  } catch {
    return null
  }
}

// One cadence window's run of the note command: the note's text, or nothing.
// A command that cannot start or overruns is silence, as the subcommand's own
// contract is, so a broken install never breaks the tool result it rides on.
async function runNote($: EngineInterface, e: NoteScope): Promise<string | null> {
  try {
    const run = await $.process.run(NOTE_COMMAND, {
      stdin: noteInput(e),
      timeoutMs: NOTE_TIMEOUT_MS,
    })
    return run.exitCode === 0 ? noteContext(run.stdout) : null
  } catch {
    return null
  }
}

type JsonObject = Record<string, unknown>

const isLive = (word: ClauthDelegateWord): boolean => LIVE_WORDS.includes(word)

const textOf = (value: unknown): string => (typeof value === 'string' ? value : '')

const epochMsOf = (value: unknown): number =>
  typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0

const objectOf = (value: unknown): JsonObject | null =>
  value !== null && typeof value === 'object' && !Array.isArray(value) ? (value as JsonObject) : null

// A path's 32-bit hash, the tail Claude Code appends to a long project slug.
const projectHash = (cwd: string): number => {
  let hash = 0
  for (let i = 0; i < cwd.length; i += 1) hash = ((hash << 5) - hash + cwd.charCodeAt(i)) | 0
  return hash
}

// Claude Code's project folder for a working directory: every character
// outside [a-zA-Z0-9] becomes `-`, and a slug past 200 characters keeps its
// first 200 plus the path's hash in base 36.
const projectSlug = (cwd: string): string => {
  const slug = cwd.replace(/[^a-zA-Z0-9]/g, '-')
  if (slug.length <= PROJECT_SLUG_MAX) return slug
  return `${slug.slice(0, PROJECT_SLUG_MAX)}-${Math.abs(projectHash(cwd)).toString(36)}`
}

// `humanize_duration` (src/usage/fetch.rs) for a run's length, which reads
// `0s` at its start rather than `now`.
function formatElapsed(secs: number): string {
  if (secs <= 0) return '0s'
  const mins = Math.floor(secs / 60)
  const hours = Math.floor(mins / 60)
  const days = Math.floor(hours / 24)
  if (days > 0) return `${days}d ${hours % 24}h`
  if (hours > 0) return `${hours}h ${mins % 60}m`
  if (secs >= 300) return `${mins}m`
  if (mins === 0) return `${secs}s`
  return secs % 60 === 0 ? `${mins}m` : `${mins}m ${secs % 60}s`
}

// A live run's time so far, a finished one's whole length; null when the
// record named no start.
function elapsedOf(row: ClauthDelegateRow, now: number): string | null {
  if (row.startedAt === 0) return null
  const end = isLive(row.word) ? now : row.endedAt
  return formatElapsed(Math.floor((end - row.startedAt) / 1000))
}

async function readJsonObject($: EngineInterface, path: string): Promise<JsonObject | null> {
  try {
    return objectOf(JSON.parse(await $.fs.read(path)))
  } catch {
    return null
  }
}

async function fileStamp($: EngineInterface, path: string): Promise<string | null> {
  try {
    const stat = await $.fs.stat(path)
    return `${stat.mtimeMs}:${stat.size}`
  } catch {
    return null
  }
}

// The word a record names: a live run, a stop at the host's exit (the
// in-process record and the sweep's tombstone alike), a cancel flagged beside
// `done`, the sweep's crash tombstone, then plain `done`.
function delegateWordOf(record: JsonObject, isBlocking: boolean): ClauthDelegateWord {
  const state = textOf(record.state)
  if (state === 'running') return isBlocking ? 'blocking' : 'running'
  if (record.stopped === true) return 'stopped'
  if (objectOf(record.envelope)?.cancelled === true) return 'cancelled'
  if (record.crashed === true) return 'orphaned'
  return 'done'
}

// When a finished record's run ended: its `done_at`, else its start plus the
// envelope's run length, else now, the moment it was seen finished.
function endedAtOf(record: JsonObject, now: number): number {
  const doneAt = epochMsOf(record.done_at)
  if (doneAt !== 0) return doneAt
  const startedAt = epochMsOf(record.started_at)
  const elapsedSecs = epochMsOf(objectOf(record.envelope)?.elapsed_secs)
  return startedAt !== 0 && elapsedSecs !== 0 ? startedAt + elapsedSecs * 1000 : now
}

function delegateRowOf(record: JsonObject, isBlocking: boolean, now: number): ClauthDelegateRow {
  const word = delegateWordOf(record, isBlocking)
  const sessionId = textOf(record.session_id)
  const cwd = textOf(record.cwd)
  return {
    id: textOf(record.job_id),
    profile: textOf(record.profile),
    word,
    startedAt: epochMsOf(record.started_at),
    endedAt: isLive(word) ? 0 : endedAtOf(record, now),
    lastOutputAt: epochMsOf(record.last_output_at),
    tail: textOf(record.tail),
    transcript:
      sessionId === '' || cwd === '' || projectsDir === null
        ? null
        : `${projectsDir}/${projectSlug(cwd)}/${sessionId}.jsonl`,
    isNoticed: false,
  }
}

// One record read this scan, with the file stamp the read answers, so the
// stamp can be committed only once the rows it folded into are stored.
type JobRead = { record: JsonObject; isBlocking: boolean; file: string; stamp: string }

// The job files written since their last read. A file that does not parse
// (half-written, or not a record) keeps no stamp, so the next tick reads it
// again.
async function readChangedJobs(
  $: EngineInterface,
  dir: string,
  files: readonly { name: string; mtimeMs: number; size: number }[],
  names: ReadonlySet<string>,
): Promise<JobRead[]> {
  const reads: JobRead[] = []
  for (const file of files) {
    const isBlocking = file.name.endsWith(LIVE_SUFFIX)
    if (!isBlocking && !file.name.endsWith('.json')) continue
    // A blocking run handed off to the background holds both spellings for a
    // moment; the collectable one is the run's from then on.
    if (isBlocking && names.has(`${file.name.slice(0, -LIVE_SUFFIX.length)}.json`)) continue
    const stamp = `${file.mtimeMs}:${file.size}`
    if (jobFileStamps.get(file.name) === stamp) continue
    const record = await readJsonObject($, `${dir}/${file.name}`)
    if (record === null || textOf(record.job_id) === '') continue
    reads.push({ record, isBlocking, file: file.name, stamp })
  }
  return reads
}

// A live row whose record left the store: a stop the call's own settle named,
// collected (its delivery ledger stands), a blocking run returned through its
// call, or gone with no result. A record that is merely absent waits out the
// grace: a collect renames it away before the ledger lands, and only the
// ledger's word may settle that.
async function settleGoneDelegate(
  $: EngineInterface,
  dir: string,
  row: ClauthDelegateRow,
  names: ReadonlySet<string>,
  now: number,
): Promise<ClauthDelegateRow> {
  if (names.has(`${row.id}.json`) || names.has(`${row.id}${LIVE_SUFFIX}`)) {
    delegateAbsentScans.delete(row.id)
    return row
  }
  if (cancelledJobs.delete(row.id)) {
    delegateAbsentScans.delete(row.id)
    return { ...row, word: 'cancelled', endedAt: now }
  }
  const ledger = `${row.id}.json.delivered`
  if (names.has(ledger)) {
    delegateAbsentScans.delete(row.id)
    // The record is gone, so the ledger's own stop marker is all that is left
    // of the stop; a ledger an older build wrote has none and reads as a
    // plain finish.
    const delivered = await readJsonObject($, `${dir}/${ledger}`)
    const at = epochMsOf(delivered?.at)
    return { ...row, word: delivered?.stopped === true ? 'stopped' : 'done', endedAt: at === 0 ? now : at }
  }
  const absent = (delegateAbsentScans.get(row.id) ?? 0) + 1
  if (absent < DELEGATE_ABSENT_SCANS) {
    delegateAbsentScans.set(row.id, absent)
    return row
  }
  delegateAbsentScans.delete(row.id)
  return { ...row, word: row.word === 'blocking' ? 'done' : 'ended', endedAt: now }
}

// Whether a live record's owner process is gone. clauth asks the owner's own
// flock marker; a plugin cannot open it, so this asks the process instead,
// and only a clean `ps` answer decides: a pid this process can see — a reused
// one included — reads alive, and an unreadable or missing `ps` reads alive,
// so a failure never invents a dead owner. A `ps` that rejects the form fails
// exactly as an absent pid does, so the form is first asked about pid 1, a
// process every host has, and an answer that is the absence shape leaves every
// gone answer untrusted. A zombie has closed the marker's flock, so its stat
// counts as gone.
async function delegateOwnerGone($: EngineInterface, ownerPid: number): Promise<boolean> {
  try {
    if (psFormWorks === null) {
      const control = await $.process.run(['ps', '-o', 'stat=', '-p', '1'], {
        timeoutMs: DELEGATE_OWNER_PROBE_TIMEOUT_MS,
      })
      psFormWorks = !(control.exitCode === 1 && control.stdout.trim() === '')
    }
    if (!psFormWorks) return false
    const run = await $.process.run(['ps', '-o', 'stat=', '-p', String(ownerPid)], {
      timeoutMs: DELEGATE_OWNER_PROBE_TIMEOUT_MS,
    })
    if (run.exitCode === 1 && run.stdout.trim() === '') return true
    if (run.exitCode !== 0) return false
    const stat = run.stdout.trim()
    return stat !== '' && stat.startsWith('Z')
  } catch {
    return false
  }
}

// The child session a row's transcript file names, or null.
function transcriptSessionOf(transcript: string | null): string | null {
  if (transcript === null) return null
  const name = transcript.slice(transcript.lastIndexOf('/') + 1)
  return name.endsWith('.jsonl') ? name.slice(0, -'.jsonl'.length) : null
}

// One read of the job store: this session's records folded into the rows,
// a finished row kept as it last read, and one notice per row that left the
// live words. A store that cannot be listed changes nothing.
async function scanDelegates($: EngineInterface): Promise<void> {
  const epoch = sessionEpoch
  const dir = jobsDir
  if (dir === null || sessionEnding) return
  let entries
  try {
    entries = await $.fs.list(dir)
  } catch {
    return
  }
  const files = entries.filter(entry => entry.kind === 'file')
  const names = new Set(files.map(file => file.name))
  for (const name of jobFileStamps.keys()) if (!names.has(name)) jobFileStamps.delete(name)
  const sid = await $.session.id()
  const now = await $.clock.now()
  const before = await read($, DELEGATES)
  const rows = new Map(before.map(row => [row.id, row]))
  // A `/clear` took its session's rows with it; a run still live under it
  // comes back here until its record is read again.
  const carriedTaken = carriedRows
  for (const row of carriedTaken) if (!rows.has(row.id)) rows.set(row.id, row)
  const changed = await readChangedJobs($, dir, files, names)
  for (const { record, isBlocking } of changed) {
    const id = textOf(record.job_id)
    const kept = rows.get(id)
    if (kept === undefined) {
      const host = textOf(record.host_session)
      // This session's runs, and a run this process minted before a `/clear`
      // ended its session: the rows died with it, the record did not.
      const priorRun = textOf(record.state) === 'running' && priorSessions.has(host)
      if (host !== sid && !priorRun) continue
    }
    const row = delegateRowOf(record, isBlocking, now)
    // A finished row keeps its word, except one the owner probe marked
    // `orphaned`: the sweep's stopped tombstone that replaces its record is
    // the better word for the same run.
    if (kept !== undefined && !isLive(kept.word) && !(kept.word === 'orphaned' && row.word === 'stopped')) continue
    // A record first seen already finished before this session began was
    // noticed in the conversation that ran it: list it, never toast it again.
    rows.set(
      id,
      kept === undefined
        ? { ...row, isNoticed: !isLive(row.word) && row.endedAt < deliveredSince }
        : { ...row, isNoticed: kept.isNoticed },
    )
    recordWatches.set(id, {
      movedAt: now,
      ownerPid: typeof record.owner_pid === 'number' ? record.owner_pid : 0,
      probedAt: 0,
      silentAt: Math.max(
        epochMsOf(record.last_output_at),
        epochMsOf(record.recorded_at),
        epochMsOf(record.started_at),
      ),
    })
  }
  for (const id of recordWatches.keys()) {
    if (!names.has(`${id}.json`) && !names.has(`${id}${LIVE_SUFFIX}`)) recordWatches.delete(id)
  }
  for (const row of rows.values()) {
    if (isLive(row.word)) rows.set(row.id, await settleGoneDelegate($, dir, row, names, now))
    else if (row.word === 'orphaned' && !names.has(`${row.id}.json`) && names.has(`${row.id}.json.delivered`)) {
      // A stop collected before any read saw its tombstone leaves only the
      // ledger's stop marker to move an `orphaned` row to `stopped`.
      const delivered = await readJsonObject($, `${dir}/${row.id}.json.delivered`)
      if (delivered?.stopped === true) rows.set(row.id, { ...row, word: 'stopped' })
    }
  }
  // The owner's liveness is the one question the record's fields cannot
  // answer and a stale stamp answers wrong (a silent run is static too), so
  // it is asked of the process itself, only after the file has sat still and
  // once a minute per row. A record with no owner pid can only answer silence.
  for (const row of rows.values()) {
    if (!isLive(row.word)) continue
    const watch = recordWatches.get(row.id)
    if (watch === undefined) continue
    if (watch.ownerPid === 0) {
      if (now - watch.silentAt > DELEGATE_OWNERLESS_SILENT_MS) {
        rows.set(row.id, { ...row, word: 'orphaned', endedAt: now })
      }
      continue
    }
    if (now - watch.movedAt < DELEGATE_OWNER_STILL_MS) continue
    if (watch.probedAt !== 0 && now - watch.probedAt < DELEGATE_OWNER_PROBE_MS) continue
    watch.probedAt = now
    if (await delegateOwnerGone($, watch.ownerPid)) {
      rows.set(row.id, { ...row, word: 'orphaned', endedAt: now })
    }
  }
  const finished = [...rows.values()].filter(row => !isLive(row.word) && !row.isNoticed)
  for (const row of finished) rows.set(row.id, { ...row, isNoticed: true })
  const after = [...rows.values()].sort((a, b) => b.startedAt - a.startedAt)
  const live = after.some(row => isLive(row.word))
  // A read that started under a conversation that has since ended writes
  // nothing into the next one: every session end moves the epoch, so this
  // scan's rows, stamps, open and notices all belong to a conversation that is
  // gone. The next scan redoes the work under the new id.
  if (epoch !== sessionEpoch) return
  // A read that adopts a live run takes over the ticks: a job minted outside
  // a delegate call has no call to start them.
  if (live && delegatesTimer === null && delegateCallsInFlight === 0) startDelegatesTimer($)
  const commitStamps = (): void => {
    for (const read of changed) jobFileStamps.set(read.file, read.stamp)
    carriedRows = carriedRows.filter(row => !carriedTaken.includes(row))
  }
  if (JSON.stringify(after) === JSON.stringify(before)) {
    commitStamps()
    return
  }
  // Stored before the notices go out: a write that fails leaves them owed to
  // the next tick, never raised twice. `update` retries its function, so it
  // reads the epoch again: a reset landing between its read and its set leaves
  // the state as it stood.
  await update($, DELEGATES, cur => (epoch !== sessionEpoch ? cur : after))
  if (epoch !== sessionEpoch) return
  // Committed only once the rows are stored: a write that failed leaves every
  // record read this scan owed to the next one.
  commitStamps()
  for (const row of finished) {
    const elapsed = elapsedOf(row, now)
    $.ui.toast(`delegate ${row.id} on ${row.profile} ${row.word}${elapsed === null ? '' : ` after ${elapsed}`}`)
  }
}

// The store's one read in flight: a tick and a delegate call share it.
function scanDelegatesOnce($: EngineInterface): Promise<void> {
  if (delegateScanInFlight) return delegateScanInFlight
  delegateScanInFlight = scanDelegates($)
    .catch(() => {})
    .finally(() => {
      delegateScanInFlight = null
    })
  return delegateScanInFlight
}

// A read that starts after this call: one already in flight may have listed
// the store before the record a call just wrote.
async function scanDelegatesFresh($: EngineInterface): Promise<void> {
  await delegateScanInFlight
  await scanDelegatesOnce($)
}

function startDelegatesTimer($: EngineInterface): void {
  if (delegatesTimer !== null) return
  delegatesTimer = $.clock.every(DELEGATES_TICK_MS, () => delegatesTick($))
}

function stopDelegatesTimer(): void {
  delegatesTimer?.cancel()
  delegatesTimer = null
}

// One tick: the store read, then the viewed transcript read where it grew.
// The drawings showing a live run redraw on their own (`scheduleFrame`). With
// nothing live and no call that could start a run, the ticks stop until the
// next `delegate` call.
async function delegatesTick($: EngineInterface): Promise<void> {
  try {
    const epoch = sessionEpoch
    await scanDelegatesOnce($)
    // A conversation that ended under this scan owns the ticks now: a `/clear`
    // keeps them running for the runs it carried, and a `/resume` has stopped
    // them. Reading the emptied state here would stop the `/clear`'s ticks
    // before the next scan can adopt its runs.
    if (epoch !== sessionEpoch) return
    const rows = await read($, DELEGATES)
    await refreshDelegateView($, rows)
    if (!rows.some(row => isLive(row.word)) && delegateCallsInFlight === 0) stopDelegatesTimer()
  } catch {
    // A failed tick changes nothing; the next one reads again.
  }
}

// One line as the pane draws it: whitespace runs folded, and a line past the
// bound cut at its end, never its start.
const oneLine = (s: string): string => {
  const flat = s.replace(/\s+/g, ' ').trim()
  return flat.length > TRANSCRIPT_LINE_CHARS ? `${flat.slice(0, TRANSCRIPT_LINE_CHARS - 1)}…` : flat
}

const firstLineOf = (s: string): string => oneLine(s.split('\n').find(line => line.trim() !== '') ?? '')

const escapeRegExp = (s: string): string => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')

// A directory as a whole path where a word starts: `/work/a` in `/work/a/x`
// and `cd /work/a`, never in `/work/ab` or `/x/work/a`. The slash after it,
// when one follows, is the pattern's one group.
const dirPatterns = new Map<string, RegExp>()
function dirPattern(dir: string): RegExp {
  const known = dirPatterns.get(dir)
  if (known !== undefined) return known
  const pattern = new RegExp(`(?<![\\w./-])${escapeRegExp(dir)}(/|(?![^/\\s"']))`, 'g')
  dirPatterns.set(dir, pattern)
  return pattern
}

// Paths as Claude Code draws them: one under the delegate's working directory
// relative to it, one elsewhere under home as `~/…`.
function pathsShown(s: string, cwd: string): string {
  const dir = cwd.replace(/\/+$/, '')
  const local = dir === '' ? s : s.replace(dirPattern(dir), (_whole, slash: string) => (slash === '/' ? '' : '.'))
  return homeDir === null ? local : local.replace(dirPattern(homeDir), (_whole, slash: string) => `~${slash}`)
}

// The one argument a built-in tool's call shows in its parentheses, as
// Claude Code shows Bash's command and Read's path; any other tool shows its
// arguments as `key: value` pairs.
const TOOL_CALL_ARGS: Readonly<Record<string, string>> = {
  Bash: 'command',
  Read: 'file_path',
  Write: 'file_path',
  Edit: 'file_path',
  MultiEdit: 'file_path',
  NotebookEdit: 'notebook_path',
  Glob: 'pattern',
  Grep: 'pattern',
  WebFetch: 'url',
  WebSearch: 'query',
  Task: 'description',
  Agent: 'description',
  Skill: 'skill',
}

// A tool call as Claude Code draws it: `Bash(cargo test)`,
// `Read(src/lib.rs)`, an MCP tool as `server - tool (MCP)(key: value)`.
function toolCallText(name: string, input: unknown, cwd: string): string {
  const fields = objectOf(input) ?? {}
  const argKey = TOOL_CALL_ARGS[name]
  const primary = argKey === undefined ? undefined : fields[argKey]
  const args =
    typeof primary === 'string'
      ? collapseLines(primary)
      : Object.entries(fields)
          .map(([key, value]) => `${key}: ${oneLineJson(value)}`)
          .join(', ')
  const mcp = /^mcp__(.+?)__(.+)$/.exec(name)
  const shown = mcp === null ? name : `${mcp[1]} - ${mcp[2]} (MCP)`
  return oneLine(args === '' ? shown : `${shown}(${pathsShown(args, cwd)})`)
}

const linesOf = (text: string): string[] => text.split('\n').filter(line => line.trim() !== '')

const plural = (count: number, noun: string): string => `${count} ${noun}${count === 1 ? '' : 's'}`

// A tool result as Claude Code sums it up under its call: a Read as how many
// lines it read (the count the engine records beside the result, else the
// result's own lines), any other as its first lines and how many more follow.
function resultSummary(
  tool: string,
  block: JsonObject,
  recorded: unknown,
  cwd: string,
): { result: string[]; more: number } {
  const content = block.content
  const text = Array.isArray(content)
    ? content.map(part => (objectOf(part)?.type === 'text' ? textOf(objectOf(part)?.text) : '')).join('\n')
    : textOf(content)
  const lines = linesOf(text)
  if (tool === 'Read' && block.is_error !== true) {
    const numLines = objectOf(objectOf(recorded)?.file)?.numLines
    return { result: [`Read ${plural(typeof numLines === 'number' ? numLines : lines.length, 'line')}`], more: 0 }
  }
  if (lines.length === 0) return { result: ['(No content)'], more: 0 }
  return {
    result: lines.slice(0, RESULT_LINES).map(line => oneLine(pathsShown(line, cwd))),
    more: Math.max(0, lines.length - RESULT_LINES),
  }
}

// A message's first lines as written, whitespace runs folded, blank lines
// left out.
const messageLines = (text: string): string[] => linesOf(text).map(oneLine).slice(0, MESSAGE_LINES)

// A transcript's entries that parse: the first line of a byte-bounded read is
// cut, and a line still being written is not whole.
function transcriptEntries(jsonl: string): JsonObject[] {
  const entries: JsonObject[] = []
  for (const raw of jsonl.split('\n')) {
    let entry: JsonObject | null
    try {
      entry = objectOf(JSON.parse(raw))
    } catch {
      continue
    }
    if (entry !== null) entries.push(entry)
  }
  return entries
}

// An entry's content as blocks: a plain string is one text block.
function contentBlocks(entry: JsonObject): JsonObject[] {
  const content = objectOf(entry.message)?.content
  if (typeof content === 'string') return [{ type: 'text', text: content }]
  if (!Array.isArray(content)) return []
  return content.map(objectOf).filter(block => block !== null)
}

// A user entry the person or a caller wrote. The engine's own (a skill load's
// injected text, a compaction summary) is not a prompt the delegate was given.
const isPrompt = (entry: JsonObject): boolean =>
  entry.type === 'user' && entry.isMeta !== true && entry.isCompactSummary !== true

type CallItem = Extract<ClauthTranscriptItem, { kind: 'call' }>

type TranscriptRead = { items: ClauthTranscriptItem[]; model: string; toolCalls: number }

// A transcript's end as the pane draws it: each tool call with its result's
// summary, each message of the delegate's own, and the prompts it was given
// after the one the header shows (`promptId`); with the model of its newest
// message and how many tool calls the read holds. Every item carries its
// anchor key, so the scroll window's place survives a reread: the entry's
// uuid with the block's index (the line's place in the read when the entry
// named none), a tool call's own id.
function transcriptOf(jsonl: string, promptId: string): TranscriptRead {
  const items: ClauthTranscriptItem[] = []
  const calls = new Map<string, { item: CallItem; tool: string }>()
  let model = ''
  let toolCalls = 0
  let at = 0
  for (const raw of jsonl.split('\n')) {
    const lineAt = at
    at += raw.length + 1
    let entry: JsonObject | null
    try {
      entry = objectOf(JSON.parse(raw))
    } catch {
      continue
    }
    if (entry === null) continue
    const uuid = textOf(entry.uuid)
    const cwd = textOf(entry.cwd)
    const blocks = contentBlocks(entry)
    let blockIndex = 0
    const keyOf = (kind: string): string =>
      uuid === '' ? `${kind}:${lineAt}:${blockIndex}` : `${kind}:${uuid}:${blockIndex}`
    if (entry.type === 'assistant') {
      const by = textOf(objectOf(entry.message)?.model)
      if (by !== '' && by !== SYNTHETIC_MODEL) model = by
      for (const block of blocks) {
        blockIndex += 1
        if (block.type === 'text') {
          const lines = messageLines(textOf(block.text))
          if (lines.length > 0) items.push({ kind: 'said', key: keyOf('s'), lines })
        } else if (block.type === 'tool_use') {
          const tool = textOf(block.name)
          const id = textOf(block.id)
          const item: CallItem = {
            kind: 'call',
            key: id === '' ? keyOf('c') : `c:${id}`,
            call: toolCallText(tool, block.input, cwd),
            result: null,
            more: 0,
            isError: false,
          }
          toolCalls += 1
          items.push(item)
          calls.set(id, { item, tool })
        }
      }
    } else if (isPrompt(entry)) {
      const isHeaderPrompt = promptId !== '' && textOf(entry.uuid) === promptId
      // The engine records one result's own summary beside its entry.
      const recorded = blocks.filter(block => block.type === 'tool_result').length === 1 ? entry.toolUseResult : undefined
      for (const block of blocks) {
        blockIndex += 1
        if (block.type === 'text' && !isHeaderPrompt) {
          const text = oneLine(collapseLines(textOf(block.text)))
          if (text !== '') items.push({ kind: 'asked', key: keyOf('a'), text })
        } else if (block.type === 'tool_result') {
          const call = calls.get(textOf(block.tool_use_id))
          if (call !== undefined) {
            Object.assign(call.item, resultSummary(call.tool, block, recorded, cwd))
            call.item.isError = block.is_error === true
          }
        }
      }
    }
  }
  return { items, model, toolCalls }
}

// The delegate's own prompt off its transcript's head: the first line of the
// first prompt it was given, and the entry that holds it.
function promptOf(jsonl: string): { name: string; id: string } {
  for (const entry of transcriptEntries(jsonl)) {
    if (!isPrompt(entry)) continue
    const text = contentBlocks(entry).find(block => block.type === 'text')
    if (text !== undefined) return { name: firstLineOf(textOf(text.text)), id: textOf(entry.uuid) }
  }
  return { name: '', id: '' }
}

// How many tool calls a whole transcript holds, counted where it lies: the
// file can pass what one read may copy in. Null when the count failed.
async function countToolCalls($: EngineInterface, path: string): Promise<number | null> {
  try {
    const run = await $.process.run(['grep', '-o', '-F', TOOL_USE_MARK, path], {
      timeoutMs: TRANSCRIPT_READ_TIMEOUT_MS,
    })
    // grep's exit 1 is a clean read that matched nothing.
    if (run.exitCode === 1 && run.stdout === '') return 0
    if (run.exitCode !== 0 || run.isStdoutTruncated) return null
    return linesOf(run.stdout).length
  } catch {
    return null
  }
}

// A reader's output over a transcript, null when it could not read it.
async function readTranscriptPart($: EngineInterface, argv: readonly string[]): Promise<string | null> {
  try {
    const run = await $.process.run(argv, { timeoutMs: TRANSCRIPT_READ_TIMEOUT_MS })
    return run.exitCode === 0 ? run.stdout : null
  } catch {
    return null
  }
}

const noteItems = (text: string): ClauthTranscriptItem[] => [{ kind: 'note', key: 'note:0', text }]

// One delegate's view, read now: the end of its transcript, its prompt off
// the head unless an earlier read of the same delegate found it, and its tool
// calls counted over the whole file when the end read holds less than all.
async function readDelegateView(
  $: EngineInterface,
  row: ClauthDelegateRow,
  known: ClauthDelegateView | null,
): Promise<ClauthDelegateView> {
  const kept = known?.id === row.id ? known : null
  const before: ClauthDelegateView = {
    id: row.id,
    name: kept?.name ?? '',
    promptId: kept?.promptId ?? '',
    model: kept?.model ?? '',
    toolCalls: kept?.toolCalls ?? null,
    items: noteItems(NO_TRANSCRIPT),
  }
  const path = row.transcript
  if (path === null) return before
  const head = before.name === '' ? await readTranscriptPart($, ['head', '-c', String(TRANSCRIPT_HEAD_BYTES), path]) : null
  const prompt = head === null ? { name: before.name, id: before.promptId } : promptOf(head)
  const end = await readTranscriptPart($, ['tail', '-c', String(TRANSCRIPT_TAIL_BYTES), path])
  if (end === null) return { ...before, name: prompt.name, promptId: prompt.id }
  const read = transcriptOf(end, prompt.id)
  const isWhole = bodyBytes(end) < TRANSCRIPT_TAIL_BYTES
  return {
    id: row.id,
    name: prompt.name,
    promptId: prompt.id,
    model: read.model === '' ? before.model : read.model,
    toolCalls: isWhole ? read.toolCalls : await countToolCalls($, path),
    items: read.items.length === 0 ? noteItems(EMPTY_TRANSCRIPT) : read.items,
  }
}

// The view's transcript, read again only when its file changed since; an
// open pane showing no delegate of this session's rows lands on the newest.
// A pane the engine dropped as `unload` (its drawing threw) runs no closer
// hook, so the view can outlive it: nothing draws it, so nothing here reads
// its file.
async function refreshDelegateView($: EngineInterface, rows: readonly ClauthDelegateRow[]): Promise<void> {
  if (!(await isPaneOpen($))) return
  const view = await read($, DELEGATE_VIEW)
  const row = view === null ? undefined : rows.find(candidate => candidate.id === view.id)
  if (view === null || row === undefined) {
    if (pendingChoice > 0) return
    await chooseDelegate($, null)
    return
  }
  if (row.transcript === null) return
  const stamp = await fileStamp($, row.transcript)
  if (stamp === null || stamp === viewStamp) return
  const choice = viewChoice
  const next = await readDelegateView($, row, view)
  if (choice !== viewChoice) return
  viewStamp = stamp
  await update($, DELEGATE_VIEW, cur => (cur?.id === view.id ? next : cur))
}

// Shows one delegate in the pane's detail, the newest when none is named or
// the named one is not listed, its transcript read now.
async function chooseDelegate($: EngineInterface, id: string | null): Promise<void> {
  pendingChoice += 1
  viewChoice += 1
  // A new choice, a list press on the one shown included, lands the window
  // back at the end.
  transcriptScroll = { id: '', anchor: null }
  const choice = viewChoice
  try {
    const rows = await read($, DELEGATES)
    const row = rows.find(candidate => candidate.id === id) ?? rows[0]
    if (row === undefined) return
    const stamp = row.transcript === null ? null : await fileStamp($, row.transcript)
    const view = await readDelegateView($, row, await read($, DELEGATE_VIEW))
    if (choice !== viewChoice) return
    viewStamp = stamp
    await update($, DELEGATE_VIEW, () => view)
  } finally {
    pendingChoice -= 1
  }
}

// The cancel a blocking delegate call settled on: its envelope's word, and
// the child session id its prose names. A settle that is not a cancelled
// envelope answers null.
function cancelledDelegateOf(settled: ToolCallResult): { session: string | null } | null {
  if (settled.deny !== undefined) return null
  const text = settled.text ?? ''
  if (!/^delegate to `[^`]*` cancelled(?: after \d+s)?:/.test(text)) return null
  return { session: /resume with session id `([^`]+)`/.exec(text)?.[1] ?? null }
}

// Marks the blocking row a cancelled call settled: the settle's child session
// id names its transcript, and a record read before that id arrived leaves
// the session's one live blocking row to settle. A settle with no session id
// is a pre-spawn cancel, which names no run, so no row may take its word. The
// row settles on the scan that finds its record gone.
async function noteCancelledDelegate($: EngineInterface, settled: ToolCallResult): Promise<void> {
  const cancelled = cancelledDelegateOf(settled)
  if (cancelled === null || cancelled.session === null) return
  const live = (await read($, DELEGATES)).filter(row => row.word === 'blocking')
  const target =
    live.find(row => transcriptSessionOf(row.transcript) === cancelled.session) ??
    (live.length === 1 ? live[0] : undefined)
  if (target !== undefined) cancelledJobs.add(target.id)
}

// clauth's cancel reply opens with what the ask did: `asked <id> to stop`
// only when this server held a run under that id and set its flag. Every
// other clause (`already finished`, a foreign owner, ...) means nothing here
// was stopping, so the record keeps the last word.
const CANCEL_ASKED = /^asked `([^`]+)` to stop/

// How one cancel ended: the run's server took the ask, the run had finished
// before it was made, the server answered without stopping anything, or no
// server took the call.
type DelegateCancel = 'asked' | 'finished' | 'untaken' | 'failed'

// Asks clauth's `monitor` to cancel one run: first on the server its tool
// name implies, then on the `/mcp` spellings. A run the reply names as asked
// to stop is marked cancelled here, because its record can go before the next
// scan reads it and only the reply carries the cancel's word; otherwise the
// row turns over with its record.
//
// A run whose record already finished is left to the next scan: a cancel
// claims a done record and delivers its result to this call, which the mod
// drops, taking the delegate's work from the model. That covers a blocking
// run Esc handed off to the background, whose `<id>.json` the row's last word
// cannot tell; a blocking run still under its `.live.json` has no readable
// record here, so the call goes ahead.
async function cancelDelegate($: EngineInterface, id: string): Promise<DelegateCancel> {
  const dir = jobsDir
  if (dir !== null) {
    const record = await readJsonObject($, `${dir}/${id}.json`)
    if (record !== null && textOf(record.state) !== 'running') return 'finished'
  }
  const servers = new Set<string>([
    ...(monitorTool === null ? [] : [TOOL_SERVERS[monitorTool]]),
    monitorServer,
    ...Object.values(MONITOR_SERVERS),
  ])
  for (const server of servers) {
    try {
      const result = await $.mcp.call(server, 'monitor', { job_ids: [id], cancel: true })
      // clauth prepends the ask's note even to an error reply: a blocking run
      // has no collectable record, so its "still running" refusal still says
      // the run was asked to stop.
      const reply = result.content.map(block => (typeof block.text === 'string' ? block.text : '')).join('')
      if (CANCEL_ASKED.exec(reply)?.[1] === id) {
        cancelledJobs.add(id)
        return 'asked'
      }
      return result.isError === true ? 'failed' : 'untaken'
    } catch {
      // Not connected under this name: the next spelling is tried.
    }
  }
  return 'failed'
}

// The pane's stop button: a cancel no server took reaches the person as a
// toast, every other one as the row's own word.
async function stopDelegate($: EngineInterface, row: ClauthDelegateRow): Promise<void> {
  if ((await cancelDelegate($, row.id)) === 'failed') $.ui.toast(`could not stop ${row.id}`)
}

// Whether either spelling of a run's record still says it runs.
async function isDelegateRunning($: EngineInterface, id: string): Promise<boolean> {
  const dir = jobsDir
  if (dir === null) return true
  for (const suffix of ['.json', LIVE_SUFFIX]) {
    const record = await readJsonObject($, `${dir}/${id}${suffix}`)
    if (record !== null && textOf(record.state) === 'running') return true
  }
  return false
}

// Opens the pane on one delegate, the newest when none is named. The surface
// paints the body clauth's background too, under the tree's own fill.
async function openDelegatesPane($: EngineInterface, focus: string | null = null) {
  const opened = await $.ui.open({ id: DELEGATES_PANE, title: DELEGATES_TITLE, backgroundColor: PANE_BG })
  // The open stands whether the choice succeeds: a choice that throws leaves
  // the pane on the delegate it showed before, its window back at the end, a
  // fresh open on the newest delegate with no transcript, so the failure
  // reaches the person as a toast, never as a failed open.
  await chooseDelegate($, focus).catch(() => $.ui.toast('could not show a delegate in the pane'))
  return opened
}

const isPaneOpen = async ($: EngineInterface): Promise<boolean> =>
  (await $.ui.panes()).some(pane => pane.id === DELEGATES_PANE)

// A permission ask or a question comes up for a tool call: the pane, if open,
// closes for it and keeps which delegate it showed. A failure leaves the pane
// as it stands rather than holding up the dialog.
async function closePaneForDialog($: EngineInterface, call: string | undefined): Promise<void> {
  if (call === undefined || dialogCalls.has(call)) return
  dialogCalls.add(call)
  if (paneBeforeDialog !== null) return
  try {
    if (!(await isPaneOpen($))) return
    paneBeforeDialog = { focus: (await read($, DELEGATE_VIEW))?.id ?? null }
    await $.ui.close({ id: DELEGATES_PANE })
  } catch {
    paneBeforeDialog = null
  }
}

// A tool call settled, its dialog with it: once no other dialog is up, the
// pane a dialog closed opens again on the delegate it showed. A pane the
// person opened in the meantime is left as they have it.
async function reopenPaneAfterDialog($: EngineInterface, call: string | undefined): Promise<void> {
  if (call === undefined || !dialogCalls.delete(call) || dialogCalls.size > 0) return
  const before = paneBeforeDialog
  paneBeforeDialog = null
  if (before === null) return
  try {
    if (!(await isPaneOpen($))) await openDelegatesPane($, before.focus)
  } catch {
    // A refused open leaves the pane closed; the band and `/delegates` open it.
  }
}

const delegatesCount = (count: number): string => (count === 1 ? '1 delegate' : `${count} delegates`)

// The cells a string takes: one per code point, as the marks and accounts
// drawn here do.
const cellsOf = (s: string): number => [...s].length

// The band's current batch, newest first: the delegates whose runs overlap
// back from the live ones, which is every delegate since the band last read
// all done; null once every run has ended.
function currentBatch(rows: readonly ClauthDelegateRow[]): ClauthDelegateRow[] | null {
  if (!rows.some(row => isLive(row.word))) return null
  let batch: ClauthDelegateRow[] = []
  let reach = -Infinity
  for (const row of [...rows].sort((a, b) => a.startedAt - b.startedAt)) {
    if (row.startedAt > reach) batch = []
    batch.push(row)
    reach = Math.max(reach, isLive(row.word) ? Infinity : row.endedAt)
  }
  return batch.reverse()
}

type MarkProps = { children: string; color?: string; dimColor?: boolean }

// A delegate's state mark: Claude Code's spending mark cycling in its orange
// while the run goes, a green check once done, a dim square for a stop, a red
// cross for a run that died.
function markOf(row: ClauthDelegateRow, now: number): MarkProps {
  if (isLive(row.word)) {
    const frame = Math.floor(now / MARK_FRAME_MS) % spinner.length
    return { children: spinner[frame] ?? SPINNER_GLYPHS.other[0], color: 'claude' }
  }
  if (row.word === 'done') return { children: '✓', color: 'success' }
  if (row.word === 'stopped' || row.word === 'cancelled') return { children: '■', dimColor: true }
  return { children: '✗', color: 'error' }
}

// A chip's cells: its mark, its account and its age, a space between each.
function chipCells(row: ClauthDelegateRow, now: number): number {
  const age = elapsedOf(row, now)
  return 2 + cellsOf(row.profile) + (age === null ? 0 : 1 + cellsOf(age))
}

// How many of the batch's chips fit the band after its lead dot and count
// control, leaving room for the `+N` that counts the rest.
function chipsThatFit(batch: readonly ClauthDelegateRow[], now: number, columns: number): number {
  let used = cellsOf(`${LEAD_DOT} [ ${delegatesCount(batch.length)} ]`)
  for (const [i, row] of batch.entries()) {
    const left = batch.length - i - 1
    const more = left === 0 ? 0 : BAND_GAP.length + cellsOf(`+${left}`)
    const width = BAND_GAP.length + chipCells(row, now)
    if (used + width + more > columns) return i
    used += width
  }
  return batch.length
}

// Asks for a redraw at the marks' next frame: the spending mark's next frame
// and the dot's fade both step on it. Only a drawing that shows a live run
// asks, so the redraws end with the last live run or the last drawing.
function scheduleFrame($: EngineInterface, now: number): void {
  if (frameTimer !== null) return
  const wait = MARK_FRAME_MS - (now % MARK_FRAME_MS)
  frameTimer = $.clock.after(wait, () => {
    frameTimer = null
    $.ui.invalidate('ui.render')
  })
}

// A drawing may not write state, so the band's store read runs as its own
// event on the clock: a job minted outside a delegate call lands in the store,
// and its write redraws the band. The ticks already read while a row is live;
// with them stopped, one draw a second asks.
function askStoreFromBand($: EngineInterface, now: number): void {
  if (delegatesTimer !== null || now - bandScanAt < BAND_SCAN_MS) return
  bandScanAt = now
  $.clock.after(0, () => void scanDelegatesOnce($))
}

// The pane's list width: a third of the body, within its bounds.
const listColumns = (bodyColumns: number): number =>
  Math.min(LIST_MAX_COLUMNS, Math.max(LIST_MIN_COLUMNS, Math.floor(bodyColumns * LIST_SHARE)))

// A run of a message's text in one style.
type Span = { text: string; bold?: true; italic?: true; code?: true }

const INLINE_MARKDOWN = /\*\*(.+?)\*\*|__(.+?)__|`([^`]+)`|\*([^*\s][^*]*?)\*/g

// A line's inline markdown as spans: `**bold**`, `__bold__`, `*italic*` and
// `` `code` `` drawn in their style, their marks left out.
function inlineSpans(text: string): Span[] {
  const spans: Span[] = []
  let at = 0
  for (const match of text.matchAll(INLINE_MARKDOWN)) {
    const start = match.index
    if (start > at) spans.push({ text: text.slice(at, start) })
    const [whole, strong, under, code, emphasis] = match
    if (strong !== undefined || under !== undefined) spans.push({ text: strong ?? under ?? '', bold: true })
    else if (code !== undefined) spans.push({ text: code, code: true })
    else spans.push({ text: emphasis ?? '', italic: true })
    at = start + whole.length
  }
  if (at < text.length) spans.push({ text: text.slice(at) })
  return spans
}

// A message line's markdown as spans: a heading bold, a list item led by `•`
// or its number, a quote by `│`, then its inline marks.
function markdownSpans(line: string): Span[] {
  const heading = /^#{1,6}\s+(.*)$/.exec(line)
  if (heading !== null) return inlineSpans(heading[1] ?? '').map(span => ({ ...span, bold: true }))
  const item = /^([-*+]|\d+[.)])\s+(.*)$/.exec(line)
  if (item !== null) {
    const lead = item[1] ?? ''
    return [{ text: /^\d/.test(lead) ? `${lead} ` : '• ' }, ...inlineSpans(item[2] ?? '')]
  }
  const quote = /^>\s?(.*)$/.exec(line)
  if (quote !== null) return [{ text: '│ ' }, ...inlineSpans(quote[1] ?? '')]
  return inlineSpans(line)
}

const spanCells = (spans: readonly Span[]): number => spans.reduce((sum, span) => sum + cellsOf(span.text), 0)

// The first `cells` of a line's spans, then `…`.
function cutSpans(spans: readonly Span[], cells: number): Span[] {
  const cut: Span[] = []
  let left = Math.max(0, cells)
  for (const span of spans) {
    if (left <= 0) break
    const chars = [...span.text]
    cut.push({ ...span, text: chars.slice(0, left).join('') })
    left -= chars.length
  }
  return [...cut, { text: '…' }]
}

type Card = { lines: Span[][]; rows: number }

// A message as its card draws it: its lines wrapped at `width` within
// `rows`, a message past them cut at its end with `…`. A line that would fill
// the last row with more to come is cut there instead, so the `…` shows. A
// fenced code block (lines opening and closing with ```) draws its lines
// verbatim, the fence lines themselves left out.
function cardOf(lines: readonly string[], width: number, rows: number): Card {
  const shown: Span[][] = []
  let used = 0
  let fenced = false
  for (const [i, line] of lines.entries()) {
    if (/^```/.test(line)) {
      fenced = !fenced
      continue
    }
    const room = rows - used
    if (room <= 0) break
    const spans = fenced ? [{ text: line }] : markdownSpans(line)
    const need = Math.max(1, Math.ceil(spanCells(spans) / width))
    const isLast = i === lines.length - 1 || lines.slice(i + 1).every(rest => /^```/.test(rest))
    if (need < room || (need === room && isLast)) {
      shown.push(spans)
      used += need
      continue
    }
    shown.push(cutSpans(spans, room * width - 1))
    used = rows
  }
  return { lines: shown, rows: used }
}

// The rows a call draws on: the call, its result lines and their `… +N`.
const callRows = (item: Extract<ClauthTranscriptItem, { kind: 'call' }>): number =>
  1 + (item.result === null ? 0 : item.result.length + (item.more > 0 ? 1 : 0))

// One transcript item in the row layout the scroll hook and the pane's draw
// share: its rows at `width`, the card a message lays out as, and the row it
// starts on, so a window moved by the one lands where the other lays it out.
type LayoutEntry = { item: ClauthTranscriptItem; key: string; card: Card | null; rows: number; start: number }

function layoutOf(items: readonly ClauthTranscriptItem[], width: number): LayoutEntry[] {
  const layout: LayoutEntry[] = []
  let start = 0
  for (const item of items) {
    let card: Card | null = null
    let rows: number
    if (item.kind === 'said') {
      card = cardOf(item.lines, Math.max(1, width), CARD_ROWS)
      rows = 2 + card.rows
    } else {
      rows = item.kind === 'call' ? callRows(item) : 1
    }
    layout.push({ item, key: item.key, card, rows, start })
    start += rows
  }
  return layout
}

// The row a window anchored at `anchor` starts on, null when its item left
// the read.
function resolveAnchorTop(layout: readonly LayoutEntry[], anchor: { key: string; row: number }): number | null {
  const entry = layout.find(entry => entry.key === anchor.key)
  if (entry === undefined) return null
  return entry.start + Math.min(anchor.row, entry.rows - 1)
}

// The entry whose rows span `top`; the caller holds `top` inside the layout.
function entryAt(layout: readonly LayoutEntry[], top: number): LayoutEntry {
  for (const entry of layout) if (top < entry.start + entry.rows) return entry
  return layout[layout.length - 1]!
}

// A card's lines from `from` inner rows in through `to`: a window whose top
// edge cut into the card draws its tail, the border and first lines above the
// cut left out.
function cardSlice(card: Card, width: number, from: number, to: number): Span[][] {
  const kept: Span[][] = []
  let at = 0
  for (const line of card.lines) {
    const need = Math.max(1, Math.ceil(spanCells(line) / width))
    if (at >= from && at < to) kept.push(line)
    at += need
  }
  return kept
}

export const register: Register = on => {
  on('session.start', async ($, e, next) => {
    // The note windows belong to the session: a fresh one starts open.
    lastNoteAt.clear()
    const os = await $.env.get('OS')
    const home = await $.env.get('HOME')
    if (os === 'Windows_NT' || !home || !home.startsWith('/')) {
      inert = true
      return next(e)
    }
    // A run that finished before this session started was noticed in the
    // conversation that ran it, so its record is listed and never toasted
    // again. Read before the job store's path below opens it to a store read:
    // a draw that schedules one must find the bound already set.
    deliveredSince = await $.clock.now()
    socketPath = `${home}/.clauth/bridge.sock`
    jobsDir = `${home}/.clauth/jobs`
    projectsDir = `${home}/.claude/projects`
    homeDir = home.replace(/\/+$/, '') || null
    // Claude Code's own pick: ghostty's spinner off `TERM`, else every other
    // terminal's.
    const isGhostty = (await $.env.get('TERM')) === 'xterm-ghostty'
    spinner = spinnerFrames(isGhostty ? 'ghostty' : 'other')
    try {
      await $.command.register({
        name: DELEGATES_COMMAND,
        description: "open the pane listing this session's clauth delegates",
      })
    } catch {
      // A refused name leaves the pane reachable from a delegate call and the
      // band; the bridge below must still start.
    }
    // The ids a `/clear` ended and the rows it carried belong to the
    // conversation that ended; a session that starts fresh owns neither. No
    // engine path reaches this today (`session.start` fires once per process,
    // and a reload's module state is fresh), so it guards the invariant a
    // future path must keep.
    priorSessions.clear()
    carriedRows = []
    // A reload keeps the rows but not the timer: a live one needs it back.
    if ((await read($, DELEGATES)).some(row => isLive(row.word))) startDelegatesTimer($)
    interactive = e.isInteractive && e.surface !== null
    sessionId = await $.session.id()
    pluginName = $.plugin.name
    interruptedTurn = null
    void adoptRowsDue($, await loadPrompts($))
    await $.state.set(HELD, null)
    loadNumber ??= await update($, LOAD, cur => (cur ?? 0) + 1)
    startFields = {
      cwd: e.cwd,
      interactive: e.isInteractive,
      prompt_reports: true,
      caps: [...CAPS],
      load: loadNumber,
    }
    void postEvent($, 'start', startFields)
    startPollLoop($)
    return next(e)
  })

  on('session.end', async ($, e, next) => {
    // Raised before anything awaits: a store read already in flight must see
    // the conversation gone before it can write its rows into the next one.
    sessionEpoch += 1
    // A store read started from inside the end would carry the new epoch and
    // the old conversation's rows: none starts while it runs.
    sessionEnding = true
    try {
      lastNoteAt.clear()
      // A dialog of the ended conversation reopens no pane in the next one.
      dialogCalls.clear()
      paneBeforeDialog = null
      // An answer applied for the ended conversation is no fact of the next
      // one: a duplicate arriving under its id reports the loss.
      appliedAsks.clear()
      // A prompt queued for this conversation must not reach the next one. The
      // daemon reports each dropped prompt itself once it takes the end. The
      // epoch moves before the state write, so a poll reply landing while it
      // saves finds an epoch already past and runs none of its commands.
      promptQueue = []
      promptEpoch += 1
      // Its files were sent into it alone.
      grantSession = null
      grantedPaths = new Set()
      // The ended conversation's turns went with it: the next poll reports
      // none, so the daemon's snapshot drops what no end frame reached.
      turnId = null
      agentTurns.clear()
      // The ending id is the engine's, since the poll may already speak for the
      // next one; with none registered there is nothing to end.
      const ended = sessionId === null ? null : e.sessionId
      // A continuing end keeps the process, so the poll goes on to register its
      // next id; any other end is the process leaving.
      const processContinues = CONTINUING_ENDS.has(e.reason)
      if (processContinues) {
        leaveEndedSession(e.sessionId)
        if (storedRowsDue().rows > 0) void carryRowsDue($, e.sessionId)
      }
      await savePrompts($)
      // A `/clear` starts a new session id with no `session.start`, so the rows
      // kept in `$.state` go with it; a run still live under the old id is
      // adopted again from its record, and the ticks keep reading for it.
      if (e.reason === 'clear') {
        if (e.sessionId !== '') priorSessions.add(e.sessionId)
        // The engine drops the rows with the conversation, and the records do
        // not move: the live ones are kept here and every record is read again,
        // or a run whose record was already read and stays still is lost.
        carriedRows = (await read($, DELEGATES)).filter(row => isLive(row.word))
        jobFileStamps.clear()
        startDelegatesTimer($)
      } else {
        // A `/resume` is another conversation with no `session.start`: the ids
        // an earlier `/clear` ended, the rows it carried and the stamps all
        // belong to the conversation this one left.
        if (processContinues) {
          priorSessions.clear()
          carriedRows = []
          jobFileStamps.clear()
        }
        stopDelegatesTimer()
      }
      if (!inert) {
        if (!processContinues) stopPollLoop()
        // Await the `end` post alone (the engine's own short bound caps it), so
        // the daemon learns the end now rather than from its silence sweep.
        await postEvent($, 'end', {}, ended)
      }
      return await next(e)
    } finally {
      // Bumped again so a callback that ran inside the end cannot act on the
      // conversation after it once the end is over.
      sessionEpoch += 1
      sessionEnding = false
    }
  })

  on('session.append', { door: APPEND_DOORS }, async ($, e, next) => {
    if (!inert) {
      void postEvent($, 'append', {
        uuid: e.uuid,
        ...(e.agentId !== undefined ? { agent_id: e.agentId } : {}),
      })
      notePromptRow($, e)
    }
    return next(e)
  }).catch(($, e, next) => next(e))

  // A subagent's turn posts its own event kind, never `turn_start`/`turn_end`:
  // a daemon that predates it refuses the kind, so no daemon relays a
  // subagent's turn as the main loop's.
  on('turn.start', async ($, e, next) => {
    if (!inert) {
      if (e.agentId === undefined) {
        turnId = e.turnId
        void postEvent($, 'turn_start', { turn: e.turnId })
      } else {
        // A start past the bound is not listed; a start for a listed id
        // replaces its turn. The event itself still posts either way.
        if (agentTurns.has(e.agentId) || agentTurns.size < MAX_POLL_AGENT_TURNS) {
          agentTurns.set(e.agentId, e.turnId)
        }
        void postEvent($, 'agent_turn', { agent_id: e.agentId, state: 'start', turn: e.turnId })
      }
    }
    return next(e)
  })

  on('turn.complete', async ($, e, next) => {
    // A subagent's run ends as its turn does: its note window goes with it.
    // Nothing else bounds the map but the sweep, and a stale entry could only
    // withhold a run a later fire owes.
    if (e.agentId !== undefined) lastNoteAt.delete(noteWindowKey(e.agentId))
    if (!inert) {
      if (e.agentId === undefined) {
        turnId = null
        interruptedTurn = null
        void postEvent($, 'turn_end', { turn: e.turnId })
        await drainPrompts($)
      } else {
        agentTurns.delete(e.agentId)
        // The mark tells the daemon a stopped run from one that answered: no
        // other event does, and the subagent's own meta file says nothing.
        void postEvent($, 'agent_turn', {
          agent_id: e.agentId,
          state: 'end',
          turn: e.turnId,
          ...(e.isAborted ? { aborted: true } : {}),
        })
      }
    }
    return next(e)
  })

  // The mid-turn note rides a tool call's result, not `classic.PostToolUse`:
  // where an organization seats its policy plugin every classic event goes on
  // past the person's plugins, so a classic hook here would never run there.
  // A result's `context` reaches the model as a PostToolUse hook's
  // `additionalContext` did, one reminder after the result.
  on('tool.call', async ($, e, next) => {
    const settled = await next(e).finally(() => {
      closeUnheldAsks($, e.tool_use_id)
      // Not awaited: the reopen's transcript read must not hold the result.
      void reopenPaneAfterDialog($, e.tool_use_id)
    })
    // PostToolUse fired for an answered call alone: a refusal or an error
    // carries no note and spends no window.
    if (settled.deny !== undefined || settled.isError === true) return settled
    // A fire that cannot name its session runs nothing, so it must not spend
    // the window it would have run in: the read comes before the stamp.
    const sid = await $.session.id()
    // A main-scope agent-spawn call is what the headroom nudge is computed
    // on, and a skipped fire never replays it, so it runs the command
    // whatever the window says and leaves the window where it stood.
    const spawn = e.agentId === undefined && AGENT_SPAWN_TOOLS.includes(e.tool)
    if (!spawn) {
      const key = noteWindowKey(e.agentId)
      const now = await $.clock.now()
      const lastAt = lastNoteAt.get(key)
      if (lastAt !== undefined && now - lastAt < NOTE_CADENCE_MS) return settled
      // A scope whose run never completes ages out here, so the map holds
      // only the scopes that ran inside one window.
      for (const [stale, at] of lastNoteAt) {
        if (now - at >= NOTE_CADENCE_MS) lastNoteAt.delete(stale)
      }
      // Stamped before the run's own awaits, so tools settling together share
      // the window instead of each spawning.
      lastNoteAt.set(key, now)
    }
    const note = await runNote($, {
      session_id: sid,
      tool_name: e.tool,
      ...(e.agentId !== undefined ? { agent_id: e.agentId } : {}),
    })
    if (note === null) return settled
    return { ...settled, context: [...(settled.context ?? []), note] }
  }).catch(($, e, next) => next(e))

  on(
    'tool.check',
    async ($, e, next) => {
      // AskUserQuestion's own permission check runs inside its tool call's
      // `next`, after the AskUserQuestion `tool.call` hook below let the call
      // through; the check's `ask` is the question dialog
      // itself, which a hook's `allow` cannot dismiss (the 2.1.322 types).
      // Holding it here would put the same question to the person twice
      // (measured 2026-11-11 at the desk).
      if (inert || e.tool === 'AskUserQuestion') return next(e)
      const v = await next(e)
      // Only the engine's ask turns: its allow and its deny, a deny rule's
      // included, stand as it answered them.
      if (v.decision === 'ask' && (await isGrantedRead($, e))) return { decision: 'allow' }
      if (v.decision !== 'ask') return v
      if (!interactive) return v
      // The ask is a dialog only for a real call (a bare query opens none).
      await closePaneForDialog($, e.tool_use_id)
      const ask = mintAskId()
      const turn = turnId
      const opened = await postAskOpened($, ask, e.tool, e.input, e.agentId)
      if (opened === null) return v
      if (!opened.held) {
        closeUnheldAskWhenSettled($, ask, opened.session, e.tool_use_id)
        return v
      }
      const outcome = await holdUntilSettled(
        $,
        ask,
        opened.session,
        'decision',
        e.tool,
        describeInput(e.tool, e.input),
        turn,
        next.signal,
      )
      if (outcome.type === 'released') {
        // The desk's settle of the call closes it, after the engine's dialog
        // and the call's run; a bare query has no call and closes here.
        closeUnheldAskWhenSettled($, ask, opened.session, e.tool_use_id)
      }
      if (outcome.type === 'allow') return { decision: 'allow' }
      if (outcome.type === 'deny') return { decision: 'deny' }
      // The ask still needs the engine's own chain: its allow reopens the
      // pane at `tool.run`, a deny at the call's settle.
      return v
    },
  ).catch(async ($, e, next) => (next.called ? next(e) : { decision: 'ask' }))

  on(
    'tool.call',
    { tool: 'AskUserQuestion' },
    async ($, e, next) => {
      if (inert || !interactive) return next(e)
      // The question is a dialog however it is answered; the call's settle
      // reopens the pane.
      await closePaneForDialog($, e.tool_use_id)
      const ask = mintAskId()
      const turn = turnId
      const opened = await postAskOpened($, ask, 'AskUserQuestion', e.questions, e.agentId)
      if (opened === null) return next(e)
      if (!opened.held) {
        // The engine's own question dialog runs inside `next`.
        return next(e).finally(() => closeUnheldAsk($, ask, opened.session))
      }
      const outcome = await holdUntilSettled(
        $,
        ask,
        opened.session,
        'answers',
        'AskUserQuestion',
        firstQuestion(e.questions),
        turn,
        next.signal,
      )
      if (outcome.type === 'answers') {
        // The engine's output-shape check refuses a result without the
        // tool's own `questions` (measured 2026-11-06, 2.1.319). A note reaches
        // the model only as its question's `annotations` entry (same run).
        const noted = Object.entries(outcome.notes)
        const result = { questions: e.questions, answers: outcome.answers }
        if (noted.length === 0) return { result }
        const annotations = Object.fromEntries(noted.map(([q, notes]) => [q, { notes }]))
        return { result: { ...result, annotations } }
      }
      if (outcome.type === 'released') {
        // Released to the desk: the engine's own question dialog runs inside
        // `next`, and the ask closes once it returns, as an unheld one does.
        return next(e).finally(() => closeUnheldAsk($, ask, opened.session))
      }
      return next(e)
    },
  ).catch(($, e, next) => next(e))

  // A call allowed and about to run (the engine fires `tool.run` after
  // whoever settled its ask, never for a refusal): the pane a dialog closed
  // opens again before the tool's run ends. A denied call and a question
  // reopen at the call's settle.
  on('tool.run', async ($, e, next) => {
    if (e.tool !== 'AskUserQuestion') void reopenPaneAfterDialog($, e.tool_use_id)
    return next(e)
  }).catch(($, e, next) => next(e))

  // The band's one row: a held check's desk row while one is held, else the
  // session's delegates. Its chips are pressed by a click in fullscreen and by
  // ctrl+x tab then Enter on the main screen.
  on('ui.render', { component: 'AbovePrompt' }, async ($, e, next) => {
    const { value: row } = await $.state.get(HELD)
    const { Box, Text, Button } = $.ui.resolve(e)
    if (!row) {
      const now = await $.clock.now()
      askStoreFromBand($, now)
      const rows = await read($, DELEGATES)
      if (rows.length === 0 || e.props.hasSurvey) return next(e)
      const batch = currentBatch(rows)
      if (batch === null) {
        return Box({
          marginTop: 1,
          flexDirection: 'row',
          columnGap: 1,
          children: [
            Text({ color: 'inactive', dimColor: true, children: LEAD_DOT }),
            Button({
              key: 'delegates',
              dimColor: true,
              label: delegatesCount(rows.length),
              onPress: () => void openDelegatesPane($),
            }),
            Text({ dimColor: true, children: 'done' }),
          ],
        })
      }
      if (!e.props.isCollapsed) scheduleFrame($, now)
      const fit = chipsThatFit(batch, now, e.props.bodyColumns)
      const chips = batch.slice(0, fit).flatMap(chip => {
        const age = elapsedOf(chip, now)
        return [
          Text({ children: BAND_GAP }),
          Button({
            key: `chip-${chip.id}`,
            plain: true,
            onPress: () => void openDelegatesPane($, chip.id),
            children: [
              Text(markOf(chip, now)),
              ' ',
              Text({ color: ACCOUNT_BLUE, children: chip.profile }),
              ...(age === null ? [] : [' ', Text({ dimColor: true, children: age })]),
            ],
          }),
        ]
      })
      const hidden = batch.length - fit
      return Box({
        marginTop: 1,
        flexDirection: 'row',
        children: [
          Text({ color: dotColour(now), children: LEAD_DOT }),
          Text({ children: ' ' }),
          Button({ key: 'delegates', label: delegatesCount(batch.length), onPress: () => void openDelegatesPane($) }),
          ...chips,
          ...(hidden === 0 ? [] : [Text({ dimColor: true, children: `${BAND_GAP}+${hidden}` })]),
        ],
      })
    }
    const line1 = `  ${row.tool}  ${row.desc}`
    const line2 =
      row.kind === 'decision'
        ? Box({
            children: [
              Text({ children: LINE2_LEAD }),
              Button({ key: 'allow', plain: true, hotkey: '1', label: 'Allow', onPress: () => answerFromDesk($, row.ask, 'allow') }),
              Text({ children: '   ' }),
              Button({ key: 'deny', plain: true, hotkey: '2', label: 'Deny', onPress: () => answerFromDesk($, row.ask, 'deny') }),
            ],
          })
        : Box({
            children: [
              Text({ children: QUESTION_LINE2_LEAD }),
              Button({ key: 'answer-here', plain: true, hotkey: '1', label: 'Answer here', onPress: () => releaseToDesk($, row.ask) }),
              Text({ children: '   Esc cancels' }),
            ],
          })
    return Box({
      flexDirection: 'column',
      children: [Text({ wrap: 'truncate-end', children: line1 }), line2],
    })
  }).catch(($, e, next) => next(e))

  // A delegate call starts the store's ticks before it runs, so the run lands
  // in the band while its call holds the turn. It opens no pane: only the
  // band and `/delegates` do.
  on('tool.call', { tool: DELEGATE_TOOLS }, async ($, e, next) => {
    if (inert) return next(e)
    monitorTool = e.tool as DelegateTool
    monitorServer = MONITOR_SERVERS[monitorTool]
    delegateCallsInFlight += 1
    startDelegatesTimer($)
    try {
      const settled = await next(e)
      // A cancel is the call's own settle, not the record: the liveness file
      // is gone before the envelope comes back, so this must be read here.
      await noteCancelledDelegate($, settled)
      if (settled.deny === undefined && settled.isError !== true) await scanDelegatesFresh($)
      return settled
    } finally {
      delegateCallsInFlight -= 1
    }
  }).catch(($, e, next) => next(e))

  // The person asked, so the pane opens at any width and with no delegate
  // yet: its empty list says there is none.
  on('command.run', { command: DELEGATES_COMMAND }, async $ => {
    // The ticks run only while a row is live, so a job minted outside this
    // module's own delegate calls is invisible until a read: ask for one now.
    await scanDelegatesFresh($)
    const opened = await openDelegatesPane($)
    return { text: opened.isPlaced ? 'delegates pane open' : `delegates pane waits: ${opened.reason}` }
  }).catch(() => ({ text: 'could not open the delegates pane' }))

  // A closed pane drops the chosen delegate with it: the refresh stops
  // reading a transcript nothing draws, a choice still being read lands
  // nowhere, and a reopen lands on the newest delegate. A close for a dialog
  // keeps its delegate apart (`paneBeforeDialog`), and its reopen lands there.
  on('ui.close', { id: DELEGATES_PANE }, async ($, e, next) => {
    viewChoice += 1
    transcriptScroll = { id: '', anchor: null }
    listScrollTop = 0
    if ((await read($, DELEGATE_VIEW)) !== null) {
      viewStamp = null
      await update($, DELEGATE_VIEW, () => null)
    }
    return next(e)
  }).catch(($, e, next) => next(e))

  // One `ui.scroll` over the pane: the wheel over the list column moves the
  // list's own window, every other move (the transcript's side, a scroll key
  // with no pointer) the transcript's, toward the older or the newer by the
  // rows the move stands for (a page key one window, below), clamped at
  // either end. The answer `{}` leaves the engine's own window at 0, and the
  // move lands in `$.ui.invalidate`.
  on('ui.scroll', { requestId: DELEGATES_PANE }, async ($, e) => {
    const view = await read($, DELEGATE_VIEW)
    if (view === null) return {}
    if (e.pointer !== undefined && e.pointer.column < drawnListWidth) {
      // The draw clamps the window to the entries it holds.
      listScrollTop += e.by
    } else {
      const layout = layoutOf(view.items, drawnCardWidth)
      const totalRows = layout.length === 0 ? 0 : layout[layout.length - 1]!.start + layout[layout.length - 1]!.rows
      const endTop = Math.max(0, totalRows - drawnTranscriptRows)
      // The window's base: following the end starts at `endTop` (a tick down
      // stays there, one up lands one row above it); an anchor that left the
      // read moves on from the oldest item, row 0.
      const base =
        transcriptScroll.id === view.id && transcriptScroll.anchor !== null
          ? (resolveAnchorTop(layout, transcriptScroll.anchor) ?? 0)
          : endTop
      // A page key arrives with no pointer and the body's rows, Home and End
      // with no pointer and their `contentRows`, which is that same number
      // because the tree fits the body; the transcript's own window is shorter
      // by the header, the status line and their blank rows. So a pointer-less
      // move of more than one row moves exactly the rows the transcript shows,
      // never the body's taller count; a wheel tick carries its pointer cell
      // and a one-row move keeps `by`.
      const step = e.pointer === undefined && Math.abs(e.by) > 1 ? Math.sign(e.by) * Math.max(1, drawnTranscriptRows) : e.by
      const top = Math.min(Math.max(base + step, 0), endTop)
      if (top >= endTop) {
        transcriptScroll = { id: view.id, anchor: null }
      } else {
        const entry = entryAt(layout, top)
        transcriptScroll = { id: view.id, anchor: { key: entry.key, row: top - entry.start } }
      }
    }
    $.ui.invalidate('ui.render')
    return {}
  }).catch(() => ({}))

  // The pane: every delegate of the session listed beside the chosen one's
  // detail, a header naming it and telling its state over its transcript
  // drawn as Claude Code draws one, all on clauth's background filling the
  // body. A permission ask or a question closes the pane; under any other
  // cover that may take the keys (`/model`, a search) it draws none of them.
  on('ui.render', { component: 'Pane', requestId: DELEGATES_PANE }, async ($, e) => {
    const { Box, Text, Button } = $.ui.resolve(e)
    const { bodyColumns } = e.props
    const bodyRows = e.props.scroll.bodyRows
    const body = { backgroundColor: PANE_BG, width: bodyColumns, minHeight: bodyRows }
    if (e.props.isPromptCovered === true) return Box({ ...body, children: [] })
    const rows = await read($, DELEGATES)
    const newest = rows[0]
    if (newest === undefined) {
      return Box({ ...body, children: [Text({ dimColor: true, children: 'no delegates in this session yet' })] })
    }
    const view = await read($, DELEGATE_VIEW)
    const now = await $.clock.now()
    if (rows.some(row => isLive(row.word))) scheduleFrame($, now)
    const chosen = rows.find(row => row.id === view?.id) ?? newest
    const shown = view?.id === chosen.id ? view : null
    const isFramed = bodyColumns >= FRAMED_MIN_COLUMNS
    const frame = isFramed
      ? { borderStyle: 'round', borderColor: 'promptBorder', paddingLeft: 1, paddingRight: 1 }
      : {}
    const listWidth = listColumns(bodyColumns)
    const detailWidth = Math.max(1, bodyColumns - listWidth - (isFramed ? 4 : 0))

    const entries = rows.map(row => {
      const isChosen = row.id === chosen.id
      const age = elapsedOf(row, now)
      return Button({
        key: row.id,
        plain: true,
        onPress: () => void chooseDelegate($, row.id),
        children: [
          Text(isChosen ? { color: ACCOUNT_BLUE, bold: true, children: '❯ ' } : { color: 'subtle', children: '  ' }),
          Text(markOf(row, now)),
          ' ',
          Text({ color: ACCOUNT_BLUE, bold: isChosen, children: row.profile }),
          ...(age === null ? [] : [' ', Text({ dimColor: true, children: age })]),
        ],
      })
    })
    // The list's own window: at most the body's rows under its title and
    // frame, its top clamped to the entries it holds.
    const listRows = bodyRows - (isFramed ? 2 : 0) - 1
    listScrollTop = Math.max(0, Math.min(listScrollTop, Math.max(0, entries.length - listRows)))
    const listed = entries.slice(listScrollTop, listScrollTop + Math.max(0, listRows))
    const list = Box({
      flexDirection: 'column',
      flexShrink: 0,
      width: listWidth,
      ...frame,
      children: [
        Text({ italic: true, bold: e.props.isFocused, color: LIST_TITLE_COLOR, children: ' DELEGATES ' }),
        ...listed,
      ],
    })

    // The header: the prompt's first line cut at its end, stop at its right
    // while the delegate runs; the account, model and job id under it. The
    // pane draws no close action: Claude Code's frame around a pane carries
    // one.
    const title = shown?.name || chosen.profile
    const facts = [chosen.profile, shown?.model ?? '', chosen.id].filter(fact => fact !== '').join(' · ')
    const header = Box({
      flexDirection: 'column',
      children: [
        Box({
          flexDirection: 'row',
          justifyContent: 'space-between',
          children: [
            Box({ flexShrink: 1, children: [Text({ bold: true, wrap: 'truncate-end', children: title })] }),
            ...(isLive(chosen.word)
              ? [
                  Box({
                    flexDirection: 'row',
                    flexShrink: 0,
                    marginLeft: 2,
                    children: [Button({ key: 'stop', label: 'stop', onPress: () => void stopDelegate($, chosen) })],
                  }),
                ]
              : []),
          ],
        }),
        Text({ dimColor: true, wrap: 'truncate-end', children: facts }),
      ],
    })

    // The status line: the mark, the state word, the tool calls and the last
    // output's age, on the pane's last row with one blank row above it.
    const mark = markOf(chosen, now)
    const toolCalls = shown?.toolCalls ?? null
    const lastOutput =
      isLive(chosen.word) && chosen.lastOutputAt !== 0
        ? `last output ${formatElapsed(Math.floor((now - chosen.lastOutputAt) / 1000))} ago`
        : ''
    const status = [toolCalls === null ? '' : plural(toolCalls, 'tool call'), lastOutput].filter(part => part !== '')
    const statusLine = Box({
      marginTop: 1,
      children: [
        Text({
          wrap: 'truncate-end',
          children: [
            Text(mark),
            ' ',
            Text({ ...mark, children: chosen.word }),
            ...(status.length === 0 ? [] : [Text({ dimColor: true, children: ` · ${status.join(' · ')}` })]),
          ],
        }),
      ],
    })

    // The transcript's own window, measured in rows: the mod keeps where it
    // starts, the engine's own window over the tree that fits the body stays
    // at 0. It follows the end (its bottom row the transcript's last) or
    // holds its top anchored by its item's key while new output lands below;
    // a window whose anchored item left the read shows the oldest item it
    // holds. Its top item may start partway in, drawn from its cut row down.
    const items = shown?.items ?? []
    drawnCardWidth = Math.max(1, detailWidth - 4)
    drawnListWidth = listWidth
    // The header's two rows, the blank row under it, and the status line's
    // blank row and row: the transcript fills the rows between.
    const transcriptRows = bodyRows - (isFramed ? 2 : 0) - 5
    drawnTranscriptRows = transcriptRows
    const layout = layoutOf(items, drawnCardWidth)
    const totalRows = layout.length === 0 ? 0 : layout[layout.length - 1]!.start + layout[layout.length - 1]!.rows
    const endTop = Math.max(0, totalRows - transcriptRows)
    let top: number
    if (transcriptScroll.id !== chosen.id || transcriptScroll.anchor === null) {
      transcriptScroll = { id: chosen.id, anchor: null }
      top = endTop
    } else {
      const anchored = resolveAnchorTop(layout, transcriptScroll.anchor)
      if (anchored === null) {
        transcriptScroll =
          layout.length === 0 ? { id: chosen.id, anchor: null } : { id: chosen.id, anchor: { key: layout[0]!.key, row: 0 } }
        top = 0
      } else if (anchored >= endTop) {
        transcriptScroll = { id: chosen.id, anchor: null }
        top = endTop
      } else {
        top = anchored
      }
    }
    const bottom = Math.min(totalRows, top + transcriptRows)
    const transcript = (() => {
      const drawn: ReturnType<typeof Box>[] = []
      for (const entry of layout) {
        const first = Math.max(0, top - entry.start)
        const last = Math.min(entry.rows, bottom - entry.start)
        if (last <= first) continue
        const { item } = entry
        if (item.kind === 'call') {
          const callMark = item.result === null ? 'inactive' : item.isError ? 'error' : 'success'
          const result = item.result ?? []
          drawn.push(
            Box({
              flexDirection: 'column',
              children: [
                ...(first === 0
                  ? [
                      Box({
                        flexDirection: 'row',
                        children: [
                          Text({ color: callMark, children: '⏺' }),
                          Text({ wrap: 'truncate-end', children: ` ${item.call}` }),
                        ],
                      }),
                    ]
                  : []),
                ...result
                  .slice(Math.max(0, first - 1), Math.max(0, last - 1))
                  .map((line, i) =>
                    Text({ dimColor: true, wrap: 'truncate-end', children: `${i === 0 && first <= 1 ? '  ⎿  ' : '     '}${line}` }),
                  ),
                ...(item.more > 0 && last > 1 + result.length
                  ? [Text({ dimColor: true, children: `     … +${plural(item.more, 'line')}` })]
                  : []),
              ],
            }),
          )
          continue
        }
        if (item.kind === 'said') {
          // The layout lays a message out as a card, so one is never null.
          if (entry.card === null) continue
          const card = entry.card
          const cardSpan = (span: Span): ReturnType<typeof Text> =>
            Text({
              ...(span.bold === true ? { bold: true } : {}),
              ...(span.italic === true ? { italic: true } : {}),
              ...(span.code === true ? { color: 'permission' } : {}),
              children: span.text,
            })
          const cardLine = (spans: Span[]): ReturnType<typeof Text> =>
            Text({ wrap: 'wrap', children: spans.map(cardSpan) })
          if (first === 0 && last === entry.rows) {
            // The whole card, framed as the kit draws it.
            drawn.push(
              Box({
                borderStyle: 'round',
                borderColor: 'promptBorder',
                paddingLeft: 1,
                paddingRight: 1,
                children: [
                  Box({
                    flexDirection: 'column',
                    height: Math.min(card.rows, last - 2),
                    overflow: 'hidden',
                    children: card.lines.map(cardLine),
                  }),
                ],
              }),
            )
          } else {
            // A card the window cuts: exactly the rows it covers. A kept
            // border row draws as its own text row, and the covered text
            // rows keep the card's one-column padding, so the drawn rows
            // equal the layout's and the text sits where the whole card
            // puts it.
            const borderRow = (side: 'top' | 'bottom'): ReturnType<typeof Text> => {
              const edge = side === 'top' ? ['╭', '╮'] : ['╰', '╯']
              return Text({
                color: 'promptBorder',
                children: `${edge[0]}${'─'.repeat(Math.max(0, drawnCardWidth - 2))}${edge[1]}`,
              })
            }
            const kept = cardSlice(card, drawnCardWidth, Math.max(0, first - 1), Math.min(card.rows, last - 1))
            drawn.push(
              Box({
                flexDirection: 'column',
                height: last - first,
                overflow: 'hidden',
                children: [
                  ...(first === 0 ? [borderRow('top')] : []),
                  ...kept.map(line => Text({ wrap: 'wrap', children: [' ', ...line.map(cardSpan)] })),
                  ...(last === entry.rows ? [borderRow('bottom')] : []),
                ],
              }),
            )
          }
          continue
        }
        if (item.kind === 'asked') {
          drawn.push(Text({ wrap: 'truncate-end', children: `> ${item.text}` }))
          continue
        }
        drawn.push(Text({ dimColor: true, children: item.text }))
      }
      return drawn
    })()
    const detail = Box({
      flexDirection: 'column',
      flexGrow: 1,
      ...frame,
      children: [
        header,
        Box({ flexDirection: 'column', flexGrow: 1, marginTop: 1, children: transcript }),
        statusLine,
      ],
    })

    return Box({ ...body, flexDirection: 'row', children: [list, detail] })
  })
}
