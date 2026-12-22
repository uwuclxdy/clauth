import { test, expect, mock } from 'claude-code/testing'
import type { Plugin } from 'claude-code/testing'
import type { HttpInit, On, ToolCallResult } from 'claude-code'

// The test worker has the runtime's timers but not their declarations in the
// type file; the budget and race tests await real time through it.
declare function setTimeout(callback: () => void, ms: number): unknown

type FetchRecord = { url: string; init?: HttpInit }
type EventBody = Record<string, unknown>

// How long the bridge parks a poll or a wait with nothing to deliver, in
// mock-clock time; it stands for the daemon's up-to-20 s park.
const PARK_MS = 1000

function res(status: number, text: string) {
  return { value: { status, ok: status >= 200 && status < 300, headers: {}, text } }
}

// The `ask` query value of a `GET /wait?session=...&ask=...` URL.
function parseWaitAsk(url: string): string {
  const query = url.split('?')[1] ?? ''
  for (const pair of query.split('&')) {
    const [key, value] = pair.split('=')
    if (key === 'ask') return value ?? ''
  }
  return ''
}

function installBridge(on: On, clock: { sleep: (ms: number) => Promise<void> }, askHold = true) {
  const fetches: FetchRecord[] = []
  const events: EventBody[] = []
  let lastAsk: string | null = null
  // Ask id -> its device answer (null while open) and closed flag, standing for
  // the daemon's closed-asks record. A held check waits on its own `/wait`,
  // which parks until this record says the ask settled.
  const asks = new Map<string, { answer: Record<string, unknown> | null; closed: boolean }>()
  const poll = {
    commands: [] as unknown[],
    remote: true,
    fail: null as
      | null
      | 'error'
      | 'reject'
      | 'busy'
      | 'not json'
      | 'null'
      | 'number'
      | 'array'
      | 'bad commands'
      | 'bad remote',
    // The files every poll answer lists, as a daemon that takes files sends
    // them; null leaves the key out, as an older daemon does.
    files: null as unknown,
  }
  const wait = {
    remote: true,
    fail: null as null | 'error' | 'reject',
  }
  // A `start` naming this id answers 403 `session_mismatch`, as the daemon
  // does while the pid's session record still names another id.
  const start = { refuse: null as string | null }
  // An `ask_opened` the daemon refuses (a 403/409 the event route answers
  // before it records the ask).
  const opened = { refuse: false }
  // The next `fail` `ask_closed` posts answer 500, standing in for any 5xx
  // (the bridge's own is `503 busy`).
  const closed = { fail: 0 }
  // The next `fail` `answer_receipt` posts answer 500, the same way.
  const receipt = { fail: 0 }
  // An `agent_turn` answers 400 `bad_request`, as a daemon that predates the
  // kind does.
  const agentTurn = { refuse: false }
  // A device answer: the daemon closes the ask and keeps the answer for its
  // wait. An ask already closed refuses (the device got `ask_closed`).
  const answer = (ask: string, payload: Record<string, unknown>): void => {
    const st = asks.get(ask)
    if (!st || st.closed) return
    st.answer = payload
    st.closed = true
  }
  on('http.fetch', ($, e, next) => {
    fetches.push({ url: e.url, init: e.init })
    const body: EventBody | undefined =
      e.init?.body !== undefined ? (JSON.parse(e.init.body) as EventBody) : undefined
    if (body !== undefined) events.push(body)
    if (e.url.includes('/wait')) {
      if (wait.fail === 'reject') {
        wait.fail = null
        throw new Error('bridge down')
      }
      if (wait.fail === 'error') return res(500, 'boom')
      const ask = parseWaitAsk(e.url)
      const deliver = () => {
        const st = asks.get(ask)
        if (st === undefined) return res(404, JSON.stringify({ error: 'ask_not_found' }))
        if (st.answer !== null) {
          return res(200, JSON.stringify({ remote: wait.remote, answer: st.answer, closed: true }))
        }
        if (st.closed) return res(200, JSON.stringify({ remote: wait.remote, answer: null, closed: true }))
        return res(200, JSON.stringify({ remote: wait.remote, answer: null, closed: false }))
      }
      // A closed ask answers at once, as the daemon does: an already-settled
      // ask never parks another wait.
      const st = asks.get(ask)
      if (st !== undefined && (st.answer !== null || st.closed)) return deliver()
      return clock.sleep(PARK_MS).then(deliver)
    }
    if (e.url.includes('/poll')) {
      if (poll.fail === 'reject') {
        poll.fail = null
        throw new Error('bridge down')
      }
      if (poll.fail === 'error') return res(500, 'boom')
      if (poll.fail === 'busy') return res(503, JSON.stringify({ error: 'busy' }))
      if (poll.fail === 'not json') return res(200, 'not json')
      if (poll.fail === 'null') return res(200, 'null')
      if (poll.fail === 'number') return res(200, '7')
      if (poll.fail === 'array') return res(200, '[]')
      if (poll.fail === 'bad commands') return res(200, JSON.stringify({ remote: true, commands: 'x' }))
      if (poll.fail === 'bad remote') return res(200, JSON.stringify({ remote: 'yes', commands: [] }))
      const deliver = () => {
        const commands = poll.commands
        poll.commands = []
        const files = poll.files === null ? {} : { files: poll.files }
        return res(200, JSON.stringify({ remote: poll.remote, commands, ...files }))
      }
      if (poll.commands.length > 0) return deliver()
      return clock.sleep(PARK_MS).then(deliver)
    }
    if (body !== undefined && body.kind === 'start' && body.session === start.refuse) {
      return res(403, JSON.stringify({ error: 'session_mismatch' }))
    }
    if (body !== undefined && body.kind === 'ask_opened' && opened.refuse) {
      return res(409, JSON.stringify({ error: 'stale_sequence' }))
    }
    if (body !== undefined && body.kind === 'ask_opened') {
      lastAsk = body.ask as string
      asks.set(body.ask as string, { answer: null, closed: false })
      return res(200, JSON.stringify({ ok: true, remote: true, hold: askHold }))
    }
    if (body !== undefined && body.kind === 'agent_turn' && agentTurn.refuse) {
      return res(400, JSON.stringify({ error: 'bad_request' }))
    }
    if (body !== undefined && body.kind === 'ask_closed' && closed.fail > 0) {
      closed.fail -= 1
      return res(500, 'boom')
    }
    if (body !== undefined && body.kind === 'answer_receipt' && receipt.fail > 0) {
      receipt.fail -= 1
      return res(500, 'boom')
    }
    if (body !== undefined && body.kind === 'ask_closed') {
      const st = asks.get(body.ask as string)
      if (st && !st.closed) st.closed = true
      return res(200, JSON.stringify({ ok: true }))
    }
    return res(200, JSON.stringify({ ok: true }))
  })
  return { fetches, events, lastAsk: () => lastAsk, poll, wait, start, opened, closed, receipt, agentTurn, answer }
}

function installBoilerplate(
  on: On,
  env: Record<string, string> = { HOME: '/home/u' },
  session: { down: boolean; id?: string } = { down: false },
) {
  const clock = mock.clock(on)
  mock.env(on, env)
  // `id` moves the way a `/clear` moves the process's session id.
  on('session.id', ($, e, next) => {
    if (session.down) throw new Error('session down')
    return { value: session.id ?? 'sid-1' }
  })
  on('session.start', ($, e, next) => ({ cwd: e.cwd }))
  on('session.end', ($, e, next) => ({ sessionId: e.sessionId }))
  on('turn.start', ($, e, next) => ({ turnId: e.turnId }))
  on('turn.complete', ($, e, next) => ({ text: '' }))
  // No ui.render hook here: with nothing held the mod passes it on and the
  // kit's own bottom answers (Claude Code 2.1.319's kit has none, 2.1.321's
  // has one, so this suite needs 2.1.321 or later). From 2.1.323 a test's
  // AbovePrompt hook is asked as plugin `test`'s own band row, which no session
  // draws, stacked with the mod's (measured 2026-11-13).
  return { clock }
}

function setup(
  on: On,
  env: Record<string, string> = { HOME: '/home/u' },
  hold = true,
  session?: { down: boolean; id?: string },
) {
  const { clock } = installBoilerplate(on, env, session)
  const bridge = installBridge(on, clock, hold)
  return { clock, bridge }
}

// One whole main turn: its start, then its complete.
type TurnDriver = {
  turn: {
    start(e: { text: string; turnId: string }): Promise<unknown>
    complete(e: {
      reason: 'answer'
      answer: string
      durationMs: number
      isAborted: boolean
      turnId: string
    }): Promise<unknown>
  }
}

async function turn($: TurnDriver, turnId: string) {
  await $.turn.start({ text: 'x', turnId })
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId })
}

// The prompt outcomes the mod reported, in post order, as the daemon reads them.
function promptReports(bridge: { events: EventBody[] }) {
  return bridge.events
    .filter(e => e.kind === 'prompt')
    .map(e => ({
      prompt: e.prompt,
      state: e.state,
      ...(e.reason !== undefined ? { reason: e.reason } : {}),
      ...(e.record !== undefined ? { record: e.record } : {}),
    }))
}

// The raw prompt event bodies the mod posted, in post order, with every key.
function promptPosts(bridge: { events: EventBody[] }) {
  return bridge.events.filter(e => e.kind === 'prompt')
}

// The texts Claude Code 2.1.322 drops a prompt with before accepting it, while
// plugin input is held; a drop with any other value is final.
const HELD_DROPS = [
  'the session was stopped and nobody has sent input since',
  'the host has ended its input',
  'the run is past its --max-budget-usd limit',
  'the run reached its --max-turns limit',
]
const REMOVED_DROP = 'the prompt was removed from the queue before it ran'

function band(bodyColumns: number) {
  return {
    hasSurvey: false,
    isWorking: false,
    maxRows: 10,
    bodyColumns,
    scroll: { offset: 0, bodyRows: 5 },
    view: {},
  }
}

function appendRow(uuid: string, agentId?: string) {
  return {
    message: { type: 'user' as const, content: [{ type: 'text', text: 'hi' }] },
    door: 'prompt' as const,
    origin: { kind: 'composer' as const },
    uuid,
    ...(agentId !== undefined ? { agentId } : {}),
  }
}

// The cadence the mod runs the note command at, in mock-clock milliseconds:
// pinned to the shipped value, because the same run stamps the account the
// token-speed reader attributes spend to, so the window also bounds how long
// a switch stays attributed to the old account.
const NOTE_CADENCE_MS = 10_000

// What `clauth hook-profile-changed-note` prints for a fire that earned one or
// more notes: a single classic envelope, every note joined into one string.
function noteEnvelope(...notes: string[]): string {
  return JSON.stringify({
    hookSpecificOutput: { hookEventName: 'PostToolUse', additionalContext: notes.join('\n\n') },
  })
}

type NoteRun = { argv: readonly string[]; init?: { stdin?: string; timeoutMs?: number } }

// The note subcommand as the test sees it: every run recorded, each answered
// from `answer` (the caller mutates it between windows) instead of spawning a
// real `clauth`.
function installNoteCommand(on: On, answer: { stdout?: string; exitCode?: number }): NoteRun[] {
  const runs: NoteRun[] = []
  on('process.run', ($, e, next) => {
    runs.push({ argv: e.argv, init: e.init })
    return {
      value: {
        exitCode: answer.exitCode ?? 0,
        stdout: answer.stdout ?? '',
        stderr: '',
        isStdoutTruncated: false,
        isStderrTruncated: false,
      },
    }
  })
  return runs
}

// Nothing runs beneath a test's hooks, so a tool call settles on the test's
// own bottom; this installs one, answering every tool with what `answer`
// holds when the call reaches it (the caller mutates it between calls).
function toolBottom(on: On, answer: { value: ToolCallResult } = { value: { result: 'ok' } }): void {
  on('tool.call', ($, e, next) => answer.value)
}

// A tool call as the engine raises one, in the main loop or a subagent's.
function toolCall(agentId?: string) {
  return { tool: 'Bash' as const, command: 'ls', ...(agentId !== undefined ? { agentId } : {}) }
}

// A main-scope agent-spawn call, the one call the headroom nudge computes on.
function spawnCall(agentId?: string) {
  return {
    tool: 'Agent' as const,
    description: 'look',
    prompt: 'look around',
    ...(agentId !== undefined ? { agentId } : {}),
  }
}

// The end of a subagent's run, as `turn.complete` carries it.
function agentEnd(agentId: string) {
  return {
    reason: 'answer' as const,
    answer: '',
    durationMs: 1,
    isAborted: false,
    turnId: `t-${agentId}`,
    agentId,
  }
}

// A subagent's stop, as the engine raises `classic.SubagentStop`.
function subagentStop(agentId: string) {
  return {
    agent_id: agentId,
    agent_transcript_path: `/home/u/.claude/projects/p/x/subagents/agent-${agentId}.jsonl`,
    agent_type: 'general-purpose',
    stop_hook_active: false,
  }
}

// The classic events a session raises after a tool call and at a subagent's
// stop. The mod hooks neither; a test that plays a session through raises
// them, and settles them on these bottoms.
function classicBottoms(on: On): void {
  on('classic.PostToolUse', ($, e, next) => ({}))
  on('classic.SubagentStop', ($, e, next) => ({}))
}

// The organization's policy plugin as Claude Code seats it for Team and
// Enterprise and on a machine with managed settings (`cc-plugin-sec-default`,
// outermost): every classic event, and the attachment, hook-context and
// compaction rows, a Skill's tool messages and a managed plugin's notes, go on
// past the person's plugins, as that plugin sends them. Each hook logs the
// links it passed over, which a session reports to the person as skipped hooks.
const POLICY: Plugin = {
  name: 'policy',
  tier: 'prepend',
  register(on) {
    on('classic.*', async ($, e, next) => {
      const settled = await next.to(e, 'append')
      for (const link of next.trace) {
        if (link.outcome === 'skipped') await $.ui.log(`${link.plugin}: ${next.event} skipped`)
      }
      return settled
    })
    on('session.append', { door: ['attachment', 'hook-context', 'compaction', 'tool-message', 'note'] }, async ($, e, next) => {
      const settled = await next.to(e, 'append')
      for (const link of next.trace) {
        if (link.outcome === 'skipped') await $.ui.log(`${link.plugin}: ${next.event} skipped`)
      }
      return settled
    })
  },
}

// The lines the policy plugin logged for the links it passed over.
function installSkipLog(on: On): string[] {
  const lines: string[] = []
  on('ui.log', ($, e, next) => {
    lines.push(e.text)
    return { value: undefined }
  })
  return lines
}

// A row at a door the policy plugin keeps from the person's plugins.
function reservedRow(door: 'attachment' | 'hook-context' | 'compaction' | 'tool-message' | 'note', uuid: string) {
  return {
    message: {
      type: 'attachment' as const,
      name: 'date_change',
      content: [{ type: 'text' as const, text: 'x' }],
    },
    door,
    origin: { kind: 'engine' as const },
    uuid,
  }
}

const ASK = { decision: 'ask' as const }
const QUESTION = [
  {
    question: 'Which lib?',
    header: 'Lib',
    options: [
      { label: 'date-fns', description: '' },
      { label: 'dayjs', description: '' },
    ],
    multiSelect: false,
  },
]

// The permission row's whole tree, as the terminal's table draws it; the
// engine's press handle varies per drawing, so it is pinned by type alone.
const permissionRow = (line1: string) => ({
  type: 'Box',
  props: { flexDirection: 'column' },
  children: [
    { type: 'Text', props: { wrap: 'truncate-end' }, children: [line1] },
    {
      type: 'Box',
      children: [
        { type: 'Text', children: ['  Allow this? Answer here or on your phone.   '] },
        { type: 'Button', props: { key: 'allow', label: 'Allow', hotkey: '1', plain: true }, press: { plugin: 'clauth', handle: expect.any(Number) } },
        { type: 'Text', children: ['   '] },
        { type: 'Button', props: { key: 'deny', label: 'Deny', hotkey: '2', plain: true }, press: { plugin: 'clauth', handle: expect.any(Number) } },
      ],
    },
  ],
  part: { plugin: 'clauth' },
})

const questionRow = (line1: string) => ({
  type: 'Box',
  props: { flexDirection: 'column' },
  children: [
    { type: 'Text', props: { wrap: 'truncate-end' }, children: [line1] },
    {
      type: 'Box',
      children: [
        { type: 'Text', children: ['  Answer on your phone, or here.   '] },
        { type: 'Button', props: { key: 'answer-here', label: 'Answer here', hotkey: '1', plain: true }, press: { plugin: 'clauth', handle: expect.any(Number) } },
        { type: 'Text', children: ['   Esc cancels'] },
      ],
    },
  ],
  part: { plugin: 'clauth' },
})

// --- decision table (group A) ---

test('A1 allow: a check the engine allows returns its verdict verbatim, no ask_opened', async ($, on) => {
  const { bridge } = setup(on)
  on('tool.check', ($, e, next) => ({ decision: 'allow', reason: 'allowed by rule', rule: 'Bash' }))
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const v = await $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  expect(v.decision).toBe('allow')
  expect(v.reason).toBe('allowed by rule')
  expect(v.rule).toBe('Bash')
  expect(bridge.events.filter(b => b.kind === 'ask_opened')).toHaveLength(0)
})

test('A1 deny: a check the engine denies returns its verdict verbatim, no ask_opened', async ($, on) => {
  const { bridge } = setup(on)
  on('tool.check', ($, e, next) => ({ decision: 'deny', reason: 'blocked', rule: 'Bash(git push:*)' }))
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const v = await $.tool.check({ tool: 'Bash', input: { command: 'git push' } })
  expect(v.decision).toBe('deny')
  expect(v.reason).toBe('blocked')
  expect(v.rule).toBe('Bash(git push:*)')
  expect(bridge.events.filter(b => b.kind === 'ask_opened')).toHaveLength(0)
})

test('A2: a held check resolves allow or deny from a phone answer', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  const p1 = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  bridge.answer(bridge.lastAsk()!, { decision: 'allow' })
  await clock.advance(PARK_MS)
  expect(await p1).toEqual({ decision: 'allow' })

  const p2 = $.tool.check({ tool: 'Bash', input: { command: 'rm -rf /' } })
  await clock.settle()
  bridge.answer(bridge.lastAsk()!, { decision: 'deny' })
  await clock.advance(PARK_MS)
  expect(await p2).toEqual({ decision: 'deny' })
})

test('A3: hold:false returns the ask verdict, no hold, and closes the unheld ask by desk', async ($, on) => {
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  expect(bridge.events.filter(e => e.kind === 'ask_opened')).toHaveLength(1)
  const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  expect(await ui.find({ key: 'allow' })).toBeUndefined()
  await ui.unmount()
  expect(await p).toEqual({ decision: 'ask' })
  await clock.settle()
  // No hold to settle: the query's unheld ask is closed so the daemon stops
  // listing it.
  const closes = bridge.events.filter(e => e.kind === 'ask_closed')
  expect(closes.map(e => e.by)).toEqual(['desk'])
})

test('A4: a non-interactive session never holds and posts no ask_opened', async ($, on) => {
  const { bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: null, isInteractive: false })
  const v = await $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  expect(v.decision).toBe('ask')
  expect(bridge.events.filter(b => b.kind === 'ask_opened')).toHaveLength(0)
})

test('A4b: a null surface never holds even when isInteractive is true', async ($, on) => {
  const { bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: null, isInteractive: true })
  // The check must resolve now; if the surface guard is dropped the check is
  // held, and the race reports that instead of hanging the run.
  const v = await Promise.race([
    $.tool.check({ tool: 'Bash', input: { command: 'ls' } }),
    new Promise(resolve => setTimeout(() => resolve(undefined), 100)),
  ])
  expect(v).toEqual({ decision: 'ask' })
  expect(bridge.events.filter(b => b.kind === 'ask_opened')).toHaveLength(0)
})

test('A5: an unreachable socket at ask_opened returns the ask verdict', async ($, on) => {
  installBoilerplate(on, { HOME: '/home/u' })
  const events: EventBody[] = []
  on('http.fetch', ($, e, next) => {
    const body: EventBody | undefined =
      e.init?.body !== undefined ? (JSON.parse(e.init.body) as EventBody) : undefined
    if (body !== undefined) events.push(body)
    if (e.url.includes('/poll') || e.url.includes('/wait')) return res(200, JSON.stringify({ remote: true, commands: [] }))
    if (body !== undefined && body.kind === 'ask_opened') throw new Error('no daemon')
    return res(200, JSON.stringify({ ok: true }))
  })
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const v = await $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  expect(v).toEqual({ decision: 'ask' })
  expect(events.filter(b => b.kind === 'ask_closed')).toHaveLength(0)
})

test('A6: a mid-hold wait rejection hands the check to the engine dialog', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.wait.fail = 'reject'
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  // The check must resolve now; if the rejection was swallowed it stays held,
  // and the race reports that instead of hanging the run.
  const verdict = await Promise.race([
    p,
    new Promise(resolve => setTimeout(() => resolve(undefined), 100)),
  ])
  expect(verdict).toEqual({ decision: 'ask' })
  const closes = bridge.events.filter(b => b.kind === 'ask_closed')
  expect(closes).toHaveLength(1)
  expect(closes[0]!.by).toBe('desk')
})

test('A6b: a mid-hold wait reporting remote:false hands the check to the engine dialog', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.wait.remote = false
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  await clock.advance(PARK_MS)
  expect(await p).toEqual({ decision: 'ask' })
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(1)
})

test('A7: an input past the 1 MiB bound is never held', async ($, on) => {
  const { bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const huge = 'x'.repeat(1024 * 1024)
  const v = await $.tool.check({ tool: 'Bash', input: { command: huge } })
  expect(v.decision).toBe('ask')
  expect(bridge.events.filter(b => b.kind === 'ask_opened')).toHaveLength(0)
})

test('A7b: a multibyte input over 1 MiB of bytes is never held', async ($, on) => {
  const { bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const huge = 'é'.repeat(700_000) // 700k characters, 1.4M UTF-8 bytes
  const v = await $.tool.check({ tool: 'Bash', input: { command: huge } })
  expect(v.decision).toBe('ask')
  expect(bridge.events.filter(b => b.kind === 'ask_opened')).toHaveLength(0)
})

test('A8: the first answer wins, desk or phone', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  // Desk first: press Allow, then a phone deny for the same ask is ignored.
  const p1 = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const ask1 = bridge.lastAsk()!
  const ui1 = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  await ui1.press({ key: 'allow' })
  expect(await p1).toEqual({ decision: 'allow' })
  await ui1.unmount()
  bridge.answer(ask1, { decision: 'deny' })
  await clock.advance(PARK_MS)
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(1)

  // Phone first: mount the row, let the phone answer land, then press the
  // stale Allow; it must not resolve again or post a second close.
  const p2 = $.tool.check({ tool: 'Bash', input: { command: 'rm' } })
  await clock.settle()
  const ask2 = bridge.lastAsk()!
  const ui2 = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  expect(await ui2.find({ key: 'allow' })).toBeDefined()
  bridge.answer(ask2, { decision: 'allow' })
  await clock.advance(PARK_MS)
  expect(await p2).toEqual({ decision: 'allow' })
  // The phone answer cleared the row, so the stale Allow press finds no Button
  // and the ask is not closed a second time.
  await expect(ui2.press({ key: 'allow' })).rejects.toThrow()
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(1)
  await ui2.unmount()
})

test('A9: an answer naming a different ask never releases the held check', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const ask = bridge.lastAsk()!
  let settled = false
  void p.then(() => {
    settled = true
  })
  bridge.answer('some-other-ask', { decision: 'allow' })
  await clock.advance(PARK_MS)
  expect(settled).toBe(false)
  bridge.answer(ask, { decision: 'allow' })
  await clock.advance(PARK_MS)
  expect(await p).toEqual({ decision: 'allow' })
  expect(settled).toBe(true)
})

test('A10: an answers answer for a permission ask resolves it as a loss, not an allow', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  bridge.answer(bridge.lastAsk()!, { answers: { q: 'y' } })
  await clock.advance(PARK_MS)
  // The wrong-form answer is a loss: the engine's own dialog draws, never the
  // check silently re-waiting on the closed ask.
  expect(await p).toEqual({ decision: 'ask' })
  const closes = bridge.events.filter(b => b.kind === 'ask_closed')
  expect(closes).toHaveLength(1)
  expect(closes[0]!.by).toBe('desk')
})

test('A12: two concurrent holds each resolve by their own ask id', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p1 = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  const p2 = $.tool.check({ tool: 'Bash', input: { command: 'rm' } })
  await clock.settle()
  const asks = bridge.events.filter(e => e.kind === 'ask_opened').map(e => e.ask as string)
  expect(asks).toHaveLength(2)
  bridge.answer(asks[1]!, { decision: 'allow' })
  await clock.advance(PARK_MS)
  expect(await p2).toEqual({ decision: 'allow' })
  bridge.answer(asks[0]!, { decision: 'deny' })
  await clock.advance(PARK_MS)
  const v1 = await Promise.race([
    p1,
    new Promise(resolve => setTimeout(() => resolve(undefined), 100)),
  ])
  expect(v1).toEqual({ decision: 'deny' })
})

// --- trust boundary (group B) ---

test('B1: every fetch goes to the bridge socket at localhost', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't1' })
  await $.session.append(appendRow('u1'))
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  await ui.press({ key: 'deny' })
  await p
  await ui.unmount()
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't1' })
  bridge.poll.commands = [{ kind: 'interrupt' }]
  await clock.advance(PARK_MS)
  await $.session.end({ reason: 'other', sessionId: 'sid-1', resume: { id: 'sid-1' } })

  expect(bridge.fetches.length).toBeGreaterThan(0)
  expect(bridge.fetches.some(f => f.url.startsWith('http://localhost/poll?session='))).toBe(true)
  expect(bridge.fetches.some(f => f.url.startsWith('http://localhost/wait?session='))).toBe(true)
  for (const f of bridge.fetches) {
    expect(f.init?.socketPath).toBe('/home/u/.clauth/bridge.sock')
    expect(f.url.startsWith('http://localhost/')).toBe(true)
  }
  const kinds = bridge.events.map(b => b.kind).sort()
  expect(kinds).toEqual(
    ['append', 'ask_closed', 'ask_opened', 'end', 'start', 'turn_end', 'turn_start'].sort(),
  )
})

test('B2: append wakes carry exactly session, seq, kind, uuid and agent_id', async ($, on) => {
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.session.append(appendRow('u1'))
  await $.session.append(appendRow('u2', 'agent-1'))
  await clock.settle() // the wakes are fire-and-forget; let the chain drain
  const appends = bridge.events.filter(b => b.kind === 'append')
  expect(appends).toHaveLength(2)
  expect(Object.keys(appends[0]!).sort()).toEqual(['kind', 'seq', 'session', 'uuid'])
  expect(appends[0]!.uuid).toBe('u1')
  expect(Object.keys(appends[1]!).sort()).toEqual(['agent_id', 'kind', 'seq', 'session', 'uuid'])
  expect(appends[1]!.agent_id).toBe('agent-1')
})

// The turn events the mod posted, in post order, without their seq.
function turnPosts(bridge: { events: EventBody[] }) {
  return bridge.events
    .filter(e => e.kind === 'turn_start' || e.kind === 'turn_end' || e.kind === 'agent_turn')
    .map(({ seq: _seq, ...rest }) => rest)
}

test('AT1: a subagent turn posts agent_turn with its agent_id and turn; the main loop posts turn_start/turn_end as before', async ($, on) => {
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 'm1' })
  await $.turn.start({ text: 'Reply with exactly OK', turnId: 't1', agentId: 'a1' })
  await $.turn.complete({ ...agentEnd('a1'), turnId: 't1' })
  // Resumed under its first id, with a new turn.
  await $.turn.start({ text: 'Reply with exactly TWO', turnId: 't2', agentId: 'a1' })
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 'm1' })
  await $.turn.complete({ ...agentEnd('a1'), turnId: 't2' })
  await clock.settle()

  expect(turnPosts(bridge)).toEqual([
    { session: 'sid-1', kind: 'turn_start', turn: 'm1' },
    { session: 'sid-1', kind: 'agent_turn', agent_id: 'a1', state: 'start', turn: 't1' },
    { session: 'sid-1', kind: 'agent_turn', agent_id: 'a1', state: 'end', turn: 't1' },
    { session: 'sid-1', kind: 'agent_turn', agent_id: 'a1', state: 'start', turn: 't2' },
    { session: 'sid-1', kind: 'turn_end', turn: 'm1' },
    { session: 'sid-1', kind: 'agent_turn', agent_id: 'a1', state: 'end', turn: 't2' },
  ])
})

test('AT2: a daemon refusing agent_turn leaves the main loop posting in order', async ($, on) => {
  const { clock, bridge } = setup(on)
  bridge.agentTurn.refuse = true
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 'm1' })
  await $.turn.start({ text: 'look', turnId: 't1', agentId: 'a1' })
  await $.turn.complete({ ...agentEnd('a1'), turnId: 't1' })
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 'm1' })
  await $.turn.start({ text: 'y', turnId: 'm2' })
  await clock.settle()

  expect(turnPosts(bridge)).toEqual([
    { session: 'sid-1', kind: 'turn_start', turn: 'm1' },
    { session: 'sid-1', kind: 'agent_turn', agent_id: 'a1', state: 'start', turn: 't1' },
    { session: 'sid-1', kind: 'agent_turn', agent_id: 'a1', state: 'end', turn: 't1' },
    { session: 'sid-1', kind: 'turn_end', turn: 'm1' },
    { session: 'sid-1', kind: 'turn_start', turn: 'm2' },
  ])
})

test('AT3: a subagent turn start leaves the idle queue draining as an idle main loop does', async ($, on) => {
  const { clock, bridge } = setup(on)
  const submissions: string[] = []
  on('prompt.submit', ($, e, next) => {
    submissions.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  // A SendMessage resume runs a subagent in the background while the main
  // loop waits: its turn must not make the main loop read as busy.
  await $.turn.start({ text: 'look', turnId: 't1', agentId: 'a1' })
  bridge.poll.commands = [{ kind: 'prompt', text: 'idle' }]
  await clock.advance(PARK_MS)
  expect(submissions).toEqual(['idle'])
  expect(turnPosts(bridge)).toEqual([
    { session: 'sid-1', kind: 'agent_turn', agent_id: 'a1', state: 'start', turn: 't1' },
  ])
})

test('AT4: a subagent turn complete leaves the open main turn holding the queue', async ($, on) => {
  const { clock, bridge } = setup(on)
  const submissions: string[] = []
  on('prompt.submit', ($, e, next) => {
    submissions.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  await $.turn.start({ text: 'x', turnId: 'm1' })
  await $.turn.start({ text: 'look', turnId: 't1', agentId: 'a1' })
  await $.turn.complete({ ...agentEnd('a1'), turnId: 't1' })
  bridge.poll.commands = [{ kind: 'prompt', text: 'queued' }]
  await clock.advance(PARK_MS)
  expect(submissions).toEqual([])
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 'm1' })
  expect(submissions).toEqual(['queued'])
})

// The value one poll URL's query carries for `key`, or null when it carries
// none: the same `key=value` scan the daemon's own poll parse does.
function queryValue(url: string, key: string): string | null {
  const query = url.split('?')[1] ?? ''
  for (const pair of query.split('&')) {
    const at = pair.indexOf('=')
    if (at >= 0 && pair.slice(0, at) === key) return pair.slice(at + 1)
  }
  return null
}

// The last poll URL the mod fetched, once it has polled at least once.
function lastPollUrl(bridge: { fetches: FetchRecord[] }): string {
  const polls = bridge.fetches.filter(f => f.url.includes('/poll?'))
  expect(polls.length).toBeGreaterThan(0)
  return polls[polls.length - 1]!.url
}

// The open subagent turns one poll URL lists, each entry as its encoded
// `<agent_id>:<turn>` text.
function pollAgents(url: string): string[] {
  const agents = queryValue(url, 'agents') ?? ''
  return agents === '' ? [] : agents.split(',')
}

test('AT6: every poll carries the open turns as it sends them; none survive the session end', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await clock.advance(PARK_MS)
  expect(queryValue(lastPollUrl(bridge), 'turn')).toBe('')
  expect(pollAgents(lastPollUrl(bridge))).toEqual([])

  await $.turn.start({ text: 'x', turnId: 'm1' })
  await clock.advance(PARK_MS)
  expect(queryValue(lastPollUrl(bridge), 'turn')).toBe('m1')
  expect(pollAgents(lastPollUrl(bridge))).toEqual([])

  // Each side is percent-encoded, so an id carrying the separator or a comma
  // still reaches the daemon as one entry.
  await $.turn.start({ text: 'look', turnId: 't1', agentId: 'a1' })
  await $.turn.start({ text: 'look', turnId: 't:2', agentId: 'a:2' })
  await clock.advance(PARK_MS)
  expect(pollAgents(lastPollUrl(bridge))).toEqual(['a1:t1', 'a%3A2:t%3A2'])

  // A resumed subagent replaces its entry in place.
  await $.turn.start({ text: 'again', turnId: 't3', agentId: 'a1' })
  await clock.advance(PARK_MS)
  expect(pollAgents(lastPollUrl(bridge))).toEqual(['a1:t3', 'a%3A2:t%3A2'])

  await $.turn.complete({ ...agentEnd('a1'), turnId: 't3' })
  await clock.advance(PARK_MS)
  expect(pollAgents(lastPollUrl(bridge))).toEqual(['a%3A2:t%3A2'])

  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 'm1' })
  await $.turn.complete({ ...agentEnd('a:2'), turnId: 't:2' })
  await clock.advance(PARK_MS)
  expect(queryValue(lastPollUrl(bridge), 'turn')).toBe('')
  expect(pollAgents(lastPollUrl(bridge))).toEqual([])

  // An end clears both even with an open main turn and an open subagent: the
  // conversation they belonged to is gone, so the next poll reports none. The
  // main turn id is percent-encoded like an `agents` side, so a separator in
  // it stays part of the value.
  await $.turn.start({ text: 'x', turnId: 'm2&3' })
  await $.turn.start({ text: 'look', turnId: 't4', agentId: 'a4' })
  await clock.advance(PARK_MS)
  expect(queryValue(lastPollUrl(bridge), 'turn')).toBe('m2%263')
  expect(pollAgents(lastPollUrl(bridge))).toEqual(['a4:t4'])
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  session.id = 'sid-2'
  for (let i = 0; i < 5; i++) await clock.advance(PARK_MS)
  expect(lastPollUrl(bridge)).toContain('/poll?session=sid-2')
  expect(queryValue(lastPollUrl(bridge), 'turn')).toBe('')
  expect(pollAgents(lastPollUrl(bridge))).toEqual([])
})

test('AT7: with 65 subagent turns open a poll lists only the first 64', async ($, on) => {
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  for (let i = 0; i < 65; i++) {
    await $.turn.start({ text: 'look', turnId: `t${i}`, agentId: `a${i}` })
  }
  await clock.advance(PARK_MS)
  const listed = pollAgents(lastPollUrl(bridge))
  expect(listed).toHaveLength(64)
  expect(listed[0]).toBe('a0:t0')
  expect(listed[63]).toBe('a63:t63')
  // A start past the bound lists nothing, yet its own event still posts: the
  // 65th subagent's start is the last start event the daemon was sent.
  const starts = turnPosts(bridge).filter(p => p.kind === 'agent_turn' && p.state === 'start')
  expect(starts[starts.length - 1]).toEqual({
    session: 'sid-1',
    kind: 'agent_turn',
    agent_id: 'a64',
    state: 'start',
    turn: 't64',
  })
  // At the bound a resumed subagent replaces its listed turn in place.
  await $.turn.start({ text: 'again', turnId: 't0b', agentId: 'a0' })
  await clock.advance(PARK_MS)
  const resumed = pollAgents(lastPollUrl(bridge))
  expect(resumed).toHaveLength(64)
  expect(resumed[0]).toBe('a0:t0b')
  // The module keeps the first 64 subagents: the one the bound left out stays
  // out when a slot frees, rather than riding in later.
  await $.turn.complete({ ...agentEnd('a0'), turnId: 't0b' })
  await clock.advance(PARK_MS)
  const freed = pollAgents(lastPollUrl(bridge))
  expect(freed).toHaveLength(63)
  expect(freed).not.toContain('a64:t64')
  // A new start then fills the freed slot, last in first-start order.
  await $.turn.start({ text: 'late', turnId: 't64', agentId: 'a64' })
  await clock.advance(PARK_MS)
  const later = pollAgents(lastPollUrl(bridge))
  expect(later).toHaveLength(64)
  expect(later).not.toContain('a0:t0')
  expect(later[63]).toBe('a64:t64')
})

test('AT8: a session start restores no open turn from $.state', async ($, on) => {
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'look', turnId: 't1', agentId: 'a1' })
  await clock.advance(PARK_MS)
  expect(pollAgents(lastPollUrl(bridge))).toEqual(['a1:t1'])
  await $.session.end({ sessionId: 'sid-1', reason: 'other' })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  for (let i = 0; i < 3; i++) await clock.advance(PARK_MS)
  expect(pollAgents(lastPollUrl(bridge))).toEqual([])
})

test('B3: on Windows the mod is inert — no fetch at all', async ($, on) => {
  const { bridge } = setup(on, { HOME: '/home/u', OS: 'Windows_NT' })
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const v = await $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  expect(v.decision).toBe('ask')
  await $.session.append(appendRow('u1'))
  expect(bridge.fetches).toHaveLength(0)
})

test('B4: with no HOME the mod is inert — no fetch at all', async ($, on) => {
  const { bridge } = setup(on, {})
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const v = await $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  expect(v.decision).toBe('ask')
  await $.session.append(appendRow('u1'))
  expect(bridge.fetches).toHaveLength(0)
})

// --- behaviour (group C) ---

test('C1: the desk row shows the tool and what it acts on, and nothing when not held', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  // Bash: the whole row, pinned by equality.
  const p1 = $.tool.check({ tool: 'Bash', input: { command: 'ls -la' } })
  await clock.settle()
  let ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  expect(await ui.drawn()).toEqual(permissionRow('  Bash  ls -la'))
  await ui.unmount()
  bridge.answer(bridge.lastAsk()!, { decision: 'allow' })
  await clock.advance(PARK_MS)
  await p1

  // Write: its file_path.
  const p2 = $.tool.check({ tool: 'Write', input: { file_path: '/tmp/out.txt' } })
  await clock.settle()
  ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  expect((await ui.find({ type: 'Text', text: 'Write' }))?.text).toBe('  Write  /tmp/out.txt')
  await ui.unmount()
  bridge.answer(bridge.lastAsk()!, { decision: 'allow' })
  await clock.advance(PARK_MS)
  await p2

  // Any other tool: one-line JSON, cut at render with wrap truncate-end.
  const p3 = $.tool.check({ tool: 'Glob', input: { pattern: '**/*.ts', path: 'src' } })
  await clock.settle()
  ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(20) })
  const globText = await ui.find({ type: 'Text', text: 'Glob' })
  expect(globText?.text).toBe('  Glob  {"pattern":"**/*.ts","path":"src"}')
  expect(globText?.props?.wrap).toBe('truncate-end')
  await ui.unmount()
  bridge.answer(bridge.lastAsk()!, { decision: 'allow' })
  await clock.advance(PARK_MS)
  await p3

  // A multi-line Bash command collapses to its first line with an ellipsis.
  const p4 = $.tool.check({ tool: 'Bash', input: { command: "cat <<'EOF'\nls -la\nEOF" } })
  await clock.settle()
  ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  expect((await ui.find({ type: 'Text', text: 'Bash' }))?.text).toBe("  Bash  cat <<'EOF'…")
  await ui.unmount()
  bridge.answer(bridge.lastAsk()!, { decision: 'allow' })
  await clock.advance(PARK_MS)
  await p4

  // Nothing drawn when no check is held.
  ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  expect(await ui.find({ type: 'Text', text: 'Allow this?' })).toBeUndefined()
  await ui.unmount()
})

test('C1q: the AskUserQuestion row shows the first question and its answer-here button', async ($, on) => {
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  await clock.settle()
  const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  expect(await ui.drawn()).toEqual(questionRow('  AskUserQuestion  Which lib?'))
  await ui.unmount()
  bridge.answer(bridge.lastAsk()!, { answers: { 'Which lib?': 'date-fns' } })
  await clock.advance(PARK_MS)
  await p
})

test('C1q-nl: a multi-line question collapses to its first line with an ellipsis', async ($, on) => {
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({
    tool: 'AskUserQuestion',
    questions: [
      {
        question: 'First line\nsecond line',
        header: 'H',
        options: [
          { label: 'x', description: '' },
          { label: 'y', description: '' },
        ],
        multiSelect: false,
      },
    ],
  })
  await clock.settle()
  const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  expect(await ui.drawn()).toEqual(questionRow('  AskUserQuestion  First line…'))
  await ui.unmount()
  bridge.answer(bridge.lastAsk()!, { answers: { 'First line\nsecond line': 'x' } })
  await clock.advance(PARK_MS)
  await p
})

test('C2: AskUserQuestion held answers from the phone without next', async ($, on) => {
  const { clock, bridge } = setup(on)
  let nextRan = false
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => {
    nextRan = true
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  await clock.settle()
  bridge.answer(bridge.lastAsk()!, { answers: { 'Which lib?': 'date-fns' } })
  await clock.advance(PARK_MS)
  expect(await p).toEqual({ result: { questions: QUESTION, answers: { 'Which lib?': 'date-fns' } } })
  expect(nextRan).toBe(false)
})

test('C2n: a phone note reaches the tool result as its annotation', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => {
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  await clock.settle()
  bridge.answer(bridge.lastAsk()!, { answers: { 'Which lib?': 'date-fns' }, notes: { 'Which lib?': 'the small one' } })
  await clock.advance(PARK_MS)
  expect(await p).toEqual({
    result: {
      questions: QUESTION,
      answers: { 'Which lib?': 'date-fns' },
      annotations: { 'Which lib?': { notes: 'the small one' } },
    },
  })
})

test('C2o: an answer with no notes carries no annotations', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => {
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  await clock.settle()
  bridge.answer(bridge.lastAsk()!, { answers: { 'Which lib?': 'date-fns' }, notes: {} })
  await clock.advance(PARK_MS)
  expect(await p).toEqual({ result: { questions: QUESTION, answers: { 'Which lib?': 'date-fns' } } })
})

test('C2p: a __proto__ question keeps its answer and its note', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => {
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const questions = [
    {
      question: '__proto__',
      header: 'Proto',
      options: [{ label: 'Red', description: '' }],
      multiSelect: false,
    },
  ]
  const p = $.tool.call({ tool: 'AskUserQuestion', questions })
  await clock.settle()
  bridge.answer(bridge.lastAsk()!, {
    answers: JSON.parse('{"__proto__":"Red"}') as Record<string, unknown>,
    notes: JSON.parse('{"__proto__":"the darker one"}') as Record<string, unknown>,
  })
  await clock.advance(PARK_MS)
  expect(await p).toEqual({
    result: {
      questions,
      answers: JSON.parse('{"__proto__":"Red"}'),
      annotations: JSON.parse('{"__proto__":{"notes":"the darker one"}}'),
    },
  })
})

test('C2q: a note on an unanswered question reaches the tool result as its annotation', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => {
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const questions = [
    {
      question: 'Which lib?',
      header: 'Lib',
      options: [{ label: 'date-fns', description: '' }],
      multiSelect: false,
    },
    {
      question: 'Which format?',
      header: 'Format',
      options: [{ label: 'ISO', description: '' }],
      multiSelect: false,
    },
  ]
  const p = $.tool.call({ tool: 'AskUserQuestion', questions })
  await clock.settle()
  bridge.answer(bridge.lastAsk()!, {
    answers: { 'Which lib?': 'date-fns' },
    notes: { 'Which format?': 'pick for me' },
  })
  await clock.advance(PARK_MS)
  expect(await p).toEqual({
    result: {
      questions,
      answers: { 'Which lib?': 'date-fns' },
      annotations: { 'Which format?': { notes: 'pick for me' } },
    },
  })
})

test('C2b: AskUserQuestion hold:false runs next so the engine draws its dialog', async ($, on) => {
  const { bridge } = setup(on, { HOME: '/home/u' }, false)
  let nextRan = false
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => {
    nextRan = true
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const r = await $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  expect(nextRan).toBe(true)
  expect(r).toEqual({ result: { answers: { q: 'engine' } } })
  expect(bridge.events.filter(b => b.kind === 'ask_opened')).toHaveLength(1)
})

test('C2c: pressing d releases the AskUserQuestion hold to the engine dialog', async ($, on) => {
  const { clock, bridge } = setup(on)
  let nextRan = false
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => {
    nextRan = true
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  await clock.settle()
  const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  await ui.press({ key: 'answer-here' })
  expect(await p).toEqual({ result: { answers: { q: 'engine' } } })
  expect(nextRan).toBe(true)
  const closes = bridge.events.filter(b => b.kind === 'ask_closed')
  expect(closes).toHaveLength(1)
  expect(closes[0]!.by).toBe('desk')
  await ui.unmount()
})

test('C2d: a phone answer before d wins; the later d press does nothing', async ($, on) => {
  const { clock, bridge } = setup(on)
  let nextRan = false
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => {
    nextRan = true
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  await clock.settle()
  const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  bridge.answer(bridge.lastAsk()!, { answers: { 'Which lib?': 'date-fns' } })
  await clock.advance(PARK_MS)
  expect(await p).toEqual({ result: { questions: QUESTION, answers: { 'Which lib?': 'date-fns' } } })
  expect(nextRan).toBe(false)
  await expect(ui.press({ key: 'answer-here' })).rejects.toThrow()
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(0)
  await ui.unmount()
})

test('C2e: pressing d first wins; a later phone answer is ignored', async ($, on) => {
  const { clock, bridge } = setup(on)
  let nextRan = false
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => {
    nextRan = true
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  await clock.settle()
  const ask = bridge.lastAsk()!
  const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  await ui.press({ key: 'answer-here' })
  expect(await p).toEqual({ result: { answers: { q: 'engine' } } })
  expect(nextRan).toBe(true)
  bridge.answer(ask, { answers: { 'Which lib?': 'date-fns' } })
  await clock.advance(PARK_MS)
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(1)
  await ui.unmount()
})

test('C2f: an AskUserQuestion mid-hold wait rejection runs next', async ($, on) => {
  const { clock, bridge } = setup(on)
  let nextRan = false
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => {
    nextRan = true
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.wait.fail = 'reject'
  const p = $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  await clock.settle()
  // The call must resolve now; if the rejection is swallowed it stays held, and
  // the race reports that instead of hanging the run.
  const v = await Promise.race([
    p,
    new Promise(resolve => setTimeout(() => resolve(undefined), 100)),
  ])
  expect(v).toEqual({ result: { answers: { q: 'engine' } } })
  expect(nextRan).toBe(true)
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(1)
})

test('C2g: a decision answer for a held AskUserQuestion resolves it as a loss', async ($, on) => {
  const { clock, bridge } = setup(on)
  let nextRan = false
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => {
    nextRan = true
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  await clock.settle()
  bridge.answer(bridge.lastAsk()!, { decision: 'allow' })
  await clock.advance(PARK_MS)
  // The wrong-form answer is a loss: next runs so the engine draws its dialog.
  expect(await p).toEqual({ result: { answers: { q: 'engine' } } })
  expect(nextRan).toBe(true)
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(1)
})

test('C2h: an answers value that is not a string resolves the question as a loss', async ($, on) => {
  const { clock, bridge } = setup(on)
  let nextRan = false
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => {
    nextRan = true
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  await clock.settle()
  bridge.answer(bridge.lastAsk()!, { answers: { 'Which lib?': 42 } })
  await clock.advance(PARK_MS)
  // The non-string answer is a loss: next runs so the engine draws its dialog.
  expect(await p).toEqual({ result: { answers: { q: 'engine' } } })
  expect(nextRan).toBe(true)
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(1)
})

for (const agentId of [undefined, 'sub-1']) {
  const scope = agentId === undefined ? 'the main loop' : 'a subagent'
  test(`C2i: an AskUserQuestion in ${scope} taken back at the desk draws the engine dialog with no second hold`, async ($, on) => {
    const { clock, bridge } = setup(on)
    // Claude Code answers its own permission check for AskUserQuestion `ask`
    // (the dialog is the question itself) and runs that check inside the tool
    // call's `next` (measured 2026-11-11 at the desk); the test kit turns an
    // unanswered `ask` into a denied call, which stands here for Claude Code
    // drawing its dialog.
    const checks: string[] = []
    on('tool.check', ($, e, next) => {
      checks.push(e.tool)
      return ASK
    })
    await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
    const p = $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION, ...(agentId === undefined ? {} : { agentId }) })
    await clock.settle()
    const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
    await ui.press({ key: 'answer-here' })
    await clock.settle()
    expect(await ui.find({ key: 'allow' })).toBeUndefined()
    const r = await p
    expect(r.isError).toBe(true)
    expect(checks).toEqual(['AskUserQuestion'])
    const opened = bridge.events.filter(b => b.kind === 'ask_opened')
    expect(opened).toHaveLength(1)
    expect(opened[0]!.agent_id).toBe(agentId)
    await ui.unmount()
  })
}

test('C2j: a direct permission check for AskUserQuestion posts no ask_opened and returns the verdict as is', async ($, on) => {
  const { clock, bridge } = setup(on)
  const verdict = { decision: 'ask' as const, reason: 'the question itself' }
  on('tool.check', ($, e, next) => verdict)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'AskUserQuestion', input: { questions: QUESTION } })
  await clock.settle()
  expect(bridge.events.filter(b => b.kind === 'ask_opened')).toHaveLength(0)
  expect(await p).toEqual(verdict)
})

test('C3: a prompt command submits once, queued when it arrives mid-turn', async ($, on) => {
  const { clock, bridge } = setup(on)
  const submissions: string[] = []
  on('prompt.submit', ($, e, next) => {
    submissions.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  bridge.poll.commands = [{ kind: 'prompt', text: 'hello' }]
  await clock.advance(PARK_MS)
  expect(submissions).toEqual(['hello'])

  await $.turn.start({ text: 'x', turnId: 't1' })
  bridge.poll.commands = [{ kind: 'prompt', text: 'mid' }]
  await clock.advance(PARK_MS)
  expect(submissions).toEqual(['hello'])
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't1' })
  expect(submissions).toEqual(['hello', 'mid'])
})

test('C3b: a refused prompt holds the one behind it until its third refused try drops it', async ($, on) => {
  const { clock, bridge } = setup(on)
  const submissions: string[] = []
  on('prompt.submit', ($, e, next) => {
    if (e.text === 'boom') throw new Error('submit refused')
    submissions.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [
    { kind: 'prompt', text: 'boom', prompt: 'p1' },
    { kind: 'prompt', text: 'ok', prompt: 'p2' },
  ]
  // Its own arrival is boom's first try, ok's idle arrival its second.
  await clock.advance(PARK_MS)
  expect(submissions).toEqual([])

  await turn($, 't1')
  expect(submissions).toEqual(['ok'])
  await clock.settle()
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'dropped', reason: 'refused' },
    { prompt: 'p2', state: 'delivered' },
  ])
})

test('C3d: a phone prompt reaches the model as the user, idle or queued', async ($, on) => {
  const { clock, bridge } = setup(on)
  const sent: Array<{ text: string; origin: unknown }> = []
  on('prompt.submit', ($, e, next) => {
    sent.push({ text: e.text, origin: e.origin })
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  bridge.poll.commands = [{ kind: 'prompt', text: 'idle' }]
  await clock.advance(PARK_MS)
  await $.turn.start({ text: 'x', turnId: 't1' })
  bridge.poll.commands = [{ kind: 'prompt', text: 'queued' }]
  await clock.advance(PARK_MS)
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't1' })

  expect(sent.map(s => s.text)).toEqual(['idle', 'queued'])
  expect(sent.map(s => (s.origin as { asUser?: unknown } | undefined)?.asUser)).toEqual([true, true])
})

test('C3e: a Claude Code refusing asUser gets each phone prompt once without it, idle or queued', async ($, on) => {
  const { clock, bridge } = setup(on)
  const attempts: Array<{ text: string; asUser: unknown }> = []
  on('prompt.submit', ($, e, next) => {
    const asUser = (e.origin as { asUser?: unknown } | undefined)?.asUser
    attempts.push({ text: e.text, asUser })
    if (asUser !== undefined) throw new Error('unknown option asUser')
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  bridge.poll.commands = [{ kind: 'prompt', text: 'idle' }]
  await clock.advance(PARK_MS)
  await $.turn.start({ text: 'x', turnId: 't1' })
  bridge.poll.commands = [{ kind: 'prompt', text: 'queued' }]
  await clock.advance(PARK_MS)
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't1' })
  await $.turn.start({ text: 'y', turnId: 't2' })
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't2' })

  expect(attempts).toEqual([
    { text: 'idle', asUser: true },
    { text: 'idle', asUser: undefined },
    { text: 'queued', asUser: true },
    { text: 'queued', asUser: undefined },
  ])
})

test('C3f: a Claude Code refusing both shapes gets two calls per delivery attempt, then the prompt once', async ($, on) => {
  const { clock, bridge } = setup(on)
  let refuse = true
  const attempts: Array<{ text: string; asUser: unknown }> = []
  const deliveries: string[] = []
  on('prompt.submit', ($, e, next) => {
    const asUser = (e.origin as { asUser?: unknown } | undefined)?.asUser
    attempts.push({ text: e.text, asUser })
    if (refuse) throw new Error('submit refused')
    deliveries.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  // Idle: two calls refused, so the prompt waits for turn.complete.
  bridge.poll.commands = [{ kind: 'prompt', text: 'idle' }]
  await clock.advance(PARK_MS)
  expect(attempts).toEqual([
    { text: 'idle', asUser: true },
    { text: 'idle', asUser: undefined },
  ])
  expect(deliveries).toEqual([])

  // Queued: the retry is two calls again, and the prompt is not dropped.
  await $.turn.start({ text: 'x', turnId: 't1' })
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't1' })
  expect(attempts).toEqual([
    { text: 'idle', asUser: true },
    { text: 'idle', asUser: undefined },
    { text: 'idle', asUser: true },
    { text: 'idle', asUser: undefined },
  ])
  expect(deliveries).toEqual([])

  // The refusals stop: the next turn.complete delivers it once.
  refuse = false
  await $.turn.start({ text: 'y', turnId: 't2' })
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't2' })
  expect(deliveries).toEqual(['idle'])
  expect(attempts).toHaveLength(5)
})

test('C3c: a prompt refused while idle is queued for the next turn.complete', async ($, on) => {
  const { clock, bridge } = setup(on)
  let refuse = true
  const submissions: string[] = []
  on('prompt.submit', ($, e, next) => {
    if (refuse) throw new Error('submit refused')
    submissions.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  // Refused while idle: the device already got 200, so the prompt must be kept
  // for the next turn.complete instead of dropped.
  bridge.poll.commands = [{ kind: 'prompt', text: 'later' }]
  await clock.advance(PARK_MS)
  expect(submissions).toEqual([])

  refuse = false
  await $.turn.start({ text: 'x', turnId: 't1' })
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't1' })
  expect(submissions).toEqual(['later'])
})

test('PQ1: a prompt refused every try is dropped on its third and the ones behind it still arrive', async ($, on) => {
  const { clock, bridge } = setup(on)
  const deliveries: string[] = []
  on('prompt.submit', ($, e, next) => {
    if (e.text.startsWith('/')) throw new Error('a text beginning with / would run a command as the user')
    deliveries.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: '/compact', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  await $.turn.start({ text: 'x', turnId: 't1' })
  bridge.poll.commands = [{ kind: 'prompt', text: 'mid', prompt: 'p2' }]
  await clock.advance(PARK_MS)
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't1' })
  expect(deliveries).toEqual([])
  await turn($, 't2')
  expect(deliveries).toEqual(['mid'])
  await turn($, 't3')
  expect(deliveries).toEqual(['mid'])
})

test('PQ2: a newer idle prompt does not overtake an older queued one', async ($, on) => {
  const { clock, bridge } = setup(on)
  let refuse = true
  const deliveries: string[] = []
  on('prompt.submit', ($, e, next) => {
    if (refuse) return { drop: HELD_DROPS[0] }
    deliveries.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: 'A', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  refuse = false
  // B's idle arrival drains the head: A goes first, B waits for A's turn.
  bridge.poll.commands = [{ kind: 'prompt', text: 'B', prompt: 'p2' }]
  await clock.advance(PARK_MS)
  expect(deliveries).toEqual(['A'])
  await turn($, 't1')
  expect(deliveries).toEqual(['A', 'B'])
})

test('PQ3: a turn.complete while the head submit waits behind a desk turn delivers each prompt once', async ($, on) => {
  const { clock, bridge } = setup(on)
  const deliveries: string[] = []
  on('prompt.submit', async ($, e, next) => {
    if (e.text === 'A') await clock.sleep(2 * PARK_MS)
    deliveries.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't0' })
  bridge.poll.commands = [
    { kind: 'prompt', text: 'A', prompt: 'p1' },
    { kind: 'prompt', text: 'B', prompt: 'p2' },
  ]
  await clock.advance(PARK_MS)
  const first = $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't0' })
  await clock.settle()
  await $.turn.start({ text: 'desk', turnId: 't1' })
  const second = $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't1' })
  await clock.settle()
  await clock.advance(3 * PARK_MS)
  await first
  await second
  await turn($, 't2')
  expect(deliveries).toEqual(['A', 'B'])
})

test('PQ4: overlapping main turn.completes deliver the waiting prompt once', async ($, on) => {
  const { clock, bridge } = setup(on)
  const deliveries: string[] = []
  on('prompt.submit', async ($, e, next) => {
    await clock.sleep(2 * PARK_MS)
    deliveries.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't0' })
  bridge.poll.commands = [{ kind: 'prompt', text: 'A', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  const first = $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't0' })
  await clock.settle()
  await $.turn.start({ text: 'desk', turnId: 't1' })
  const second = $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't1' })
  await clock.settle()
  await clock.advance(3 * PARK_MS)
  await first
  await second
  expect(deliveries).toEqual(['A'])
})

for (const reason of HELD_DROPS) {
  test(`PQ5: a ${JSON.stringify(reason)} drop is a refused try, one call each, and the third drops the prompt`, async ($, on) => {
    const { clock, bridge } = setup(on)
    const calls: string[] = []
    on('prompt.submit', ($, e, next) => {
      calls.push(e.text)
      return { drop: reason }
    })
    await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
    bridge.poll.commands = [{ kind: 'prompt', text: 'x', prompt: 'p1' }]
    await clock.advance(PARK_MS)
    await turn($, 't1')
    await clock.settle()
    expect(promptReports(bridge)).toEqual([])
    await turn($, 't2')
    await clock.settle()
    expect(calls).toEqual(['x', 'x', 'x'])
    expect(promptReports(bridge)).toEqual([{ prompt: 'p1', state: 'dropped', reason: 'refused' }])
    await turn($, 't3')
    expect(calls).toHaveLength(3)
  })
}

// The kit refuses a hook returning a non-string drop, so the engine's `true`
// drop during teardown has no case here.
for (const drop of [REMOVED_DROP, 'an earlier prompt in the batch failed']) {
  test(`PQ6: a ${JSON.stringify(drop)} drop is final at once, never resent, and the next prompt goes in the same drain`, async ($, on) => {
    const { clock, bridge } = setup(on)
    const calls: string[] = []
    on('prompt.submit', ($, e, next) => {
      calls.push(e.text)
      if (e.text === 'gone') return { drop }
      return { text: e.text }
    })
    await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
    await $.turn.start({ text: 'x', turnId: 't0' })
    bridge.poll.commands = [
      { kind: 'prompt', text: 'gone', prompt: 'p1' },
      { kind: 'prompt', text: 'next', prompt: 'p2' },
    ]
    await clock.advance(PARK_MS)
    await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't0' })
    await turn($, 't1')
    await clock.settle()
    expect(calls).toEqual(['gone', 'next'])
    expect(promptReports(bridge)).toEqual([
      { prompt: 'p1', state: 'dropped', reason: 'removed' },
      { prompt: 'p2', state: 'delivered' },
    ])
  })
}

// A `/clear` ends the conversation and fires no `session.start`, while the
// process goes on under a new session id: the bridge registers that id and
// keeps polling under it, so the phone still reaches the process.
// A `/resume` inside a running process ends the conversation the same way: the
// process goes on under another id.
for (const reason of ['clear', 'resume'] as const) {
  test(`CL1: after a /${reason} the bridge registers the new session id and a phone prompt still arrives`, async ($, on) => {
    const session = { down: false, id: 'sid-1' }
    const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
    const calls: string[] = []
    on('prompt.submit', ($, e, next) => {
      calls.push(e.text)
      return { text: e.text }
    })
    await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
    await clock.advance(PARK_MS)
    await $.session.end({ sessionId: 'sid-1', reason })
    session.id = 'sid-2'
    const fetchesAtClear = bridge.fetches.length
    for (let i = 0; i < 5; i++) await clock.advance(PARK_MS)
    const starts = bridge.events.filter(b => b.kind === 'start')
    expect(starts.map(b => b.session)).toEqual(['sid-1', 'sid-2'])
    const pollsAfter = bridge.fetches.slice(fetchesAtClear).filter(f => f.url.includes('/poll?'))
    expect(pollsAfter.length).toBeGreaterThan(0)
    for (const f of pollsAfter) expect(f.url).toContain('/poll?session=sid-2')
    bridge.poll.commands = [{ kind: 'prompt', text: 'after clear', prompt: 'p1' }]
    for (let i = 0; i < 3; i++) await clock.advance(PARK_MS)
    await clock.settle()
    expect(calls).toEqual(['after clear'])
  })
}

test('CL3: the clear end goes out under the ended id, and the new id start carries the session.start fields', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  await clock.advance(PARK_MS)
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  session.id = 'sid-2'
  for (let i = 0; i < 3; i++) await clock.advance(PARK_MS)
  expect(bridge.events.filter(b => b.kind === 'end').map(b => b.session)).toEqual(['sid-1'])
  const starts = bridge.events.filter(b => b.kind === 'start').map(({ seq, load, ...rest }) => rest)
  expect(starts).toEqual([
    { session: 'sid-1', kind: 'start', cwd: '/w', interactive: true, prompt_reports: true, caps: ['notes', 'answer_receipts', 'agent_stop', 'prompt_files'] },
    { session: 'sid-2', kind: 'start', cwd: '/w', interactive: true, prompt_reports: true, caps: ['notes', 'answer_receipts', 'agent_stop', 'prompt_files'] },
  ])
})

// Should `$.session.id()` still read the ended id for a while after a `/clear`,
// the mod waits for it to move.
test('CL4: while the id still reads the cleared one nothing polls or posts, and no second start goes out', async ($, on) => {
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  await clock.advance(PARK_MS)
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  await clock.settle()
  const at = bridge.fetches.length
  await $.turn.start({ text: 'x', turnId: 't1' })
  for (let i = 0; i < 4; i++) await clock.advance(PARK_MS)
  expect(bridge.fetches.slice(at)).toEqual([])
  expect(bridge.events.filter(b => b.kind === 'start')).toHaveLength(1)
})

test('CL5: a refused start keeps the new id unpolled and retries after the backoff', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
  bridge.start.refuse = 'sid-2'
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  await clock.advance(PARK_MS)
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  session.id = 'sid-2'
  for (let i = 0; i < 3; i++) await clock.advance(PARK_MS)
  expect(bridge.fetches.filter(f => f.url.includes('/poll?session=sid-2'))).toHaveLength(0)
  expect(bridge.events.filter(b => b.kind === 'start' && b.session === 'sid-2')).toHaveLength(1)
  bridge.start.refuse = null
  for (let i = 0; i < 8; i++) await clock.advance(PARK_MS)
  expect(bridge.fetches.filter(f => f.url.includes('/poll?session=sid-2')).length).toBeGreaterThan(0)
})

test('CL6: an end with no session.start before it posts nothing', async ($, on) => {
  const { clock, bridge } = setup(on)
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  await clock.settle()
  expect(bridge.fetches).toEqual([])
})

// A check held across a `/clear` waits under the session it was opened in (the
// real daemon has closed that session, so there the wait settles the hold as a
// loss; this fake keeps the ask open and the test reads only the URLs).
test('CL7: a held check waits under the session it opened in, across a /clear', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  void $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  session.id = 'sid-2'
  for (let i = 0; i < 4; i++) await clock.advance(PARK_MS)
  const waits = bridge.fetches.filter(f => f.url.includes('/wait?'))
  expect(waits.length).toBeGreaterThan(1)
  for (const f of waits) expect(f.url).toContain('/wait?session=sid-1&')
})

// Any other end is the process leaving: the poll loop stops for good.
for (const reason of ['prompt_input_exit', 'logout', 'other'] as const) {
  test(`CL2: a session end for ${reason} stops polling`, async ($, on) => {
    const session = { down: false, id: 'sid-1' }
    const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
    await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
    await clock.advance(PARK_MS)
    await $.session.end({ sessionId: 'sid-1', reason })
    // Even a moved id is no next conversation once the process is leaving.
    session.id = 'sid-2'
    const fetchesAtEnd = bridge.fetches.length
    for (let i = 0; i < 5; i++) await clock.advance(PARK_MS)
    expect(bridge.fetches.slice(fetchesAtEnd).filter(f => f.url.includes('/poll?'))).toHaveLength(0)
    expect(bridge.events.filter(b => b.kind === 'start').map(b => b.session)).toEqual(['sid-1'])
  })
}

// A read of the session id that fails is no conversation change: the poll goes
// on under the id it registered.
test('CL8: a session id read that throws keeps polling under the registered id', async ($, on) => {
  const session = { down: false }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  await clock.advance(PARK_MS)
  session.down = true
  const at = bridge.fetches.length
  for (let i = 0; i < 2; i++) await clock.advance(PARK_MS)
  const polls = bridge.fetches.slice(at).filter(f => f.url.includes('/poll?'))
  expect(polls.length).toBeGreaterThan(0)
  for (const f of polls) expect(f.url).toContain('/poll?session=sid-1&')
})

// An ask held across a `/clear` belongs to the session it opened in, its close
// too, even once the poll re-registered the next one.
test('CL9: a held ask closed at the desk after the re-register closes under the session it opened in', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  session.id = 'sid-2'
  for (let i = 0; i < 3; i++) await clock.advance(PARK_MS)
  expect(bridge.events.filter(b => b.kind === 'start').map(b => b.session)).toEqual(['sid-1', 'sid-2'])
  const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  await ui.press({ key: 'deny' })
  await p
  await ui.unmount()
  expect(bridge.events.filter(b => b.kind === 'ask_closed').map(b => b.session)).toEqual(['sid-1'])
})

// A daemon fake keyed on the pid's session record, as the daemon resolves each
// request: an event, poll or wait naming another id answers 403
// `session_mismatch`. `gate` holds one session's `start` open until released.
function recordBridge(on: On, clock: { sleep: (ms: number) => Promise<void> }) {
  const st = {
    record: 'sid-1',
    fetches: [] as string[],
    events: [] as EventBody[],
    pending: {} as Record<string, unknown[]>,
    gate: null as null | { session: string; release: (() => void) | null },
  }
  const sessionOf = (url: string) => decodeURIComponent((url.split('session=')[1] ?? '').split('&')[0] ?? '')
  on('http.fetch', async ($, e, next) => {
    st.fetches.push(e.url)
    const body: EventBody | undefined =
      e.init?.body !== undefined ? (JSON.parse(e.init.body) as EventBody) : undefined
    if (body !== undefined) st.events.push(body)
    if (e.url.includes('/poll')) {
      const s = sessionOf(e.url)
      if (s !== st.record) return res(403, JSON.stringify({ error: 'session_mismatch' }))
      const take = () => {
        const commands = st.pending[s] ?? []
        st.pending[s] = []
        return res(200, JSON.stringify({ remote: true, commands }))
      }
      if ((st.pending[s] ?? []).length > 0) return take()
      await clock.sleep(PARK_MS)
      return take()
    }
    const gate = st.gate
    if (body !== undefined && body.kind === 'start' && gate !== null && body.session === gate.session) {
      await new Promise<void>(release => {
        gate.release = release
      })
    }
    if (e.url.includes('/wait')) {
      if (sessionOf(e.url) !== st.record) return res(403, JSON.stringify({ error: 'session_mismatch' }))
      await clock.sleep(PARK_MS)
      return res(200, JSON.stringify({ remote: true, answer: null, closed: false }))
    }
    if (body !== undefined && body.session !== st.record) {
      return res(403, JSON.stringify({ error: 'session_mismatch' }))
    }
    if (body !== undefined && body.kind === 'ask_opened') {
      return res(200, JSON.stringify({ ok: true, remote: true, hold: true }))
    }
    return res(200, JSON.stringify({ ok: true }))
  })
  return st
}

// Two `/clear`s inside one start round trip: the id the second one ended never
// becomes the id the poll speaks for, so its phone prompt reaches no later
// conversation.
test('CL10: an id that ended while its start was out is not adopted', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock } = installBoilerplate(on, { HOME: '/home/u' }, session)
  const st = recordBridge(on, clock)
  const calls: string[] = []
  on('prompt.submit', ($, e, next) => {
    calls.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  await clock.advance(PARK_MS)
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  session.id = 'sid-2'
  st.record = 'sid-2'
  const gate = { session: 'sid-2', release: null as (() => void) | null }
  st.gate = gate
  await clock.advance(PARK_MS)
  await clock.advance(PARK_MS)
  expect(gate.release).not.toBeNull()
  // The second /clear lands while start(sid-2) is still out; the record lags.
  await $.session.end({ sessionId: 'sid-2', reason: 'clear' })
  session.id = 'sid-3'
  st.pending['sid-2'] = [{ kind: 'prompt', text: 'meant for sid-2', prompt: 'p2' }]
  gate.release!()
  for (let i = 0; i < 3; i++) await clock.advance(PARK_MS)
  await clock.settle()
  expect(calls).toEqual([])
  const polled = st.fetches.filter(f => f.includes('/poll?')).map(f => f.split('session=')[1]?.split('&')[0])
  expect(polled).not.toContain('sid-2')
})

// Should the id move before `session.end` fires, the poll registers the next
// id first and its start round trip spans the end: that poll's commands belong
// to the next conversation and still run.
test('CL11: commands for the next id survive an end landing while its start is out', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock } = installBoilerplate(on, { HOME: '/home/u' }, session)
  const st = recordBridge(on, clock)
  const calls: string[] = []
  on('prompt.submit', ($, e, next) => {
    calls.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  await clock.advance(PARK_MS)
  session.id = 'sid-2'
  st.record = 'sid-2'
  const gate = { session: 'sid-2', release: null as (() => void) | null }
  st.gate = gate
  await clock.advance(PARK_MS)
  await clock.advance(PARK_MS)
  expect(gate.release).not.toBeNull()
  const ending = $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  await clock.settle()
  st.pending['sid-2'] = [{ kind: 'prompt', text: 'for sid-2', prompt: 'p2' }]
  gate.release!()
  await ending
  for (let i = 0; i < 3; i++) await clock.advance(PARK_MS)
  await clock.settle()
  expect(calls).toEqual(['for sid-2'])
})

// The daemon refuses a held ask's `/wait` once the record moved: the hold
// settles as a loss and the check falls back to Claude Code's own ask.
test('CL12: a check held across a /clear settles as a loss once the record moves', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock } = installBoilerplate(on, { HOME: '/home/u' }, session)
  const st = recordBridge(on, clock)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  let verdict: unknown = 'pending'
  void $.tool.check({ tool: 'Bash', input: { command: 'ls' } }).then(v => {
    verdict = v
  })
  await clock.settle()
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  session.id = 'sid-2'
  st.record = 'sid-2'
  for (let i = 0; i < 4; i++) await clock.advance(PARK_MS)
  await clock.settle()
  expect(st.events.filter(b => b.kind === 'ask_opened').map(b => b.session)).toEqual(['sid-1'])
  expect(verdict).toEqual(ASK)
  expect(st.events.filter(b => b.kind === 'ask_closed').map(b => b.session)).toEqual(['sid-1'])
})

// An ask the daemon did not hold goes to Claude Code's own dialog: it closes
// once the desk settled it, so the daemon's open asks (and the once-per-wait
// `blocked` push they gate) do not keep it forever.
for (const agentId of [undefined, 'agent-1']) {
  const scope = agentId === undefined ? 'the main loop' : 'a subagent'
  test(`U1: an unheld permission ask in ${scope} closes by desk once its tool call settles`, async ($, on) => {
    const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
    on('tool.check', ($, e, next) => ASK)
    await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
    await $.tool.call({ ...toolCall(agentId), tool_use_id: 'tu-1' })
    await clock.settle()
    const opened = bridge.events.filter(b => b.kind === 'ask_opened')
    expect(opened).toHaveLength(1)
    const closed = bridge.events.filter(b => b.kind === 'ask_closed')
    expect(closed.map(b => ({ ask: b.ask, by: b.by, session: b.session }))).toEqual([
      { ask: opened[0]!.ask, by: 'desk', session: 'sid-1' },
    ])
  })
}

test('U2: an unheld AskUserQuestion closes by desk once the desk answered it', async ($, on) => {
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => ({ result: { answers: { q: 'engine' } } }))
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const r = await $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  await clock.settle()
  expect(r).toEqual({ result: { answers: { q: 'engine' } } })
  const opened = bridge.events.filter(b => b.kind === 'ask_opened')
  expect(opened).toHaveLength(1)
  const closed = bridge.events.filter(b => b.kind === 'ask_closed')
  expect(closed.map(b => ({ ask: b.ask, by: b.by }))).toEqual([{ ask: opened[0]!.ask, by: 'desk' }])
})

// A permission query (no tool call behind it) shows no dialog to wait on.
test('U3: an unheld check with no tool call behind it closes at once', async ($, on) => {
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const v = await $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  expect(v).toEqual(ASK)
  const opened = bridge.events.filter(b => b.kind === 'ask_opened')
  expect(opened).toHaveLength(1)
  expect(bridge.events.filter(b => b.kind === 'ask_closed').map(b => b.ask)).toEqual([opened[0]!.ask])
})

// A held ask the phone answered was closed by the daemon on that answer: the
// mod posts no close for it, from its hold or from the unheld path.
test('U4: a held ask that the phone answered posts no close', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ ...toolCall(), tool_use_id: 'tu-2' })
  await clock.settle()
  bridge.answer(bridge.lastAsk()!, { decision: 'deny' })
  await clock.advance(PARK_MS)
  await p
  await clock.settle()
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(0)
})

// --- answer receipts (group AR) ---

// The answer receipts the mod posted, in post order, as the daemon reads them.
function receipts(bridge: { events: EventBody[] }) {
  return bridge.events
    .filter(e => e.kind === 'answer_receipt')
    .map(e => ({ session: e.session, ask: e.ask, state: e.state }))
}

test('AR1: a phone answer the hold takes posts its applied receipt', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const ask = bridge.lastAsk()!
  bridge.answer(ask, { decision: 'allow' })
  await clock.advance(PARK_MS)
  expect(await p).toEqual({ decision: 'allow' })
  await clock.settle()
  expect(receipts(bridge)).toEqual([{ session: 'sid-1', ask, state: 'applied' }])
})

test('AR2: a phone answer reaching the mod after the desk settled its ask posts not_held', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const ask = bridge.lastAsk()!
  const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  await ui.press({ key: 'allow' })
  expect(await p).toEqual({ decision: 'allow' })
  await ui.unmount()
  // The daemon took the phone's deny before the desk's close reached it, and
  // hands it over on the poll.
  bridge.poll.commands = [{ kind: 'answer', ask, decision: 'deny' }]
  await clock.advance(PARK_MS)
  await clock.settle()
  expect(receipts(bridge)).toEqual([{ session: 'sid-1', ask, state: 'not_held' }])
})

// The poll's copy of an answer the hold wait took reports the same `applied`:
// this load did apply it, and the copy never reads as a loss.
test('AR3: an answer both the hold wait and the poll carry reports applied twice', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const ask = bridge.lastAsk()!
  bridge.answer(ask, { decision: 'allow' })
  bridge.poll.commands = [{ kind: 'answer', ask, decision: 'allow' }]
  await clock.advance(PARK_MS)
  expect(await p).toEqual({ decision: 'allow' })
  await clock.settle()
  expect(receipts(bridge).map(r => r.state)).toEqual(['applied', 'applied'])
})

test('AR4: a failed ask_closed post is posted again, three posts at most', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const closes = (ask: string) => bridge.events.filter(b => b.kind === 'ask_closed' && b.ask === ask)
  const deskAllow = async () => {
    const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
    await clock.settle()
    const ask = bridge.lastAsk()!
    const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
    await ui.press({ key: 'allow' })
    expect(await p).toEqual({ decision: 'allow' })
    await ui.unmount()
    return ask
  }

  bridge.closed.fail = 1
  const retried = await deskAllow()
  for (let i = 0; i < 5; i++) await clock.advance(1000)
  expect(closes(retried)).toHaveLength(2)

  bridge.closed.fail = 99
  const refused = await deskAllow()
  for (let i = 0; i < 10; i++) await clock.advance(1000)
  expect(closes(refused)).toHaveLength(3)
})

test('AR6: a failed answer receipt is posted again, three posts at most', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const deviceAnswer = async () => {
    const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
    await clock.settle()
    const ask = bridge.lastAsk()!
    bridge.answer(ask, { decision: 'allow' })
    await clock.advance(PARK_MS)
    expect(await p).toEqual({ decision: 'allow' })
    await clock.settle()
    return ask
  }
  const posted = (ask: string) => receipts(bridge).filter(r => r.ask === ask)

  bridge.receipt.fail = 1
  const retried = await deviceAnswer()
  for (let i = 0; i < 5; i++) await clock.advance(1000)
  expect(posted(retried)).toHaveLength(2)

  bridge.receipt.fail = 99
  const refused = await deviceAnswer()
  for (let i = 0; i < 10; i++) await clock.advance(1000)
  expect(posted(refused)).toHaveLength(3)
})

// A first `applied` post drew a 5xx, so its retry is still pending when the
// poll's copy of the same answer arrives. That copy must report `applied`
// again, never `not_held`: the loss would land ahead of the retry and answer
// the phone `409` for an answer the hold applied.
test('AR7: a duplicate of an applied answer re-reports applied when its receipt post failed', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const ask = bridge.lastAsk()!
  bridge.receipt.fail = 1
  bridge.answer(ask, { decision: 'allow' })
  bridge.poll.commands = [{ kind: 'answer', ask, decision: 'allow' }]
  await clock.advance(PARK_MS)
  expect(await p).toEqual({ decision: 'allow' })
  await clock.settle()
  for (let i = 0; i < 5; i++) await clock.advance(1000)
  expect(receipts(bridge).map(r => r.state)).toEqual(['applied', 'applied', 'applied'])
})

// An applied id leaves with the conversation that applied it: once the answer's
// posts stopped landing, no duplicate arriving under the next session's poll
// reports an `applied` the new conversation never made.
test('AR8: a /clear drops the applied ids, so a duplicate under the next id reports the loss', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const ask = bridge.lastAsk()!
  // Every applied post fails, so nothing but the conversation's end takes the
  // id out.
  bridge.receipt.fail = 99
  bridge.answer(ask, { decision: 'allow' })
  await clock.advance(PARK_MS)
  expect(await p).toEqual({ decision: 'allow' })
  for (let i = 0; i < 3; i++) await clock.advance(1000)
  expect(receipts(bridge).map(r => [r.session, r.state])).toEqual([
    ['sid-1', 'applied'],
    ['sid-1', 'applied'],
    ['sid-1', 'applied'],
  ])
  bridge.receipt.fail = 0
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  session.id = 'sid-2'
  // Let the next conversation register and settle its first poll: a poll issued
  // before the end drops the commands it lands with.
  for (let i = 0; i < 3; i++) await clock.advance(PARK_MS)
  bridge.poll.commands = [{ kind: 'answer', ask, decision: 'allow' }]
  for (let i = 0; i < 2; i++) await clock.advance(PARK_MS)
  expect(receipts(bridge).filter(r => r.session === 'sid-2')).toEqual([
    { session: 'sid-2', ask, state: 'not_held' },
  ])
})

test('AR9: a later duplicate of an applied answer still reports applied', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const ask = bridge.lastAsk()!
  bridge.receipt.fail = 1
  bridge.answer(ask, { decision: 'allow' })
  bridge.poll.commands = [{ kind: 'answer', ask, decision: 'allow' }]
  await clock.advance(PARK_MS)
  expect(await p).toEqual({ decision: 'allow' })
  await clock.settle()
  bridge.poll.commands = [{ kind: 'answer', ask, decision: 'allow' }]
  await clock.advance(PARK_MS)
  await clock.settle()
  for (let i = 0; i < 3; i++) await clock.advance(1000)
  expect(receipts(bridge).map(r => r.state)).toEqual([
    'applied',
    'applied',
    'applied',
    'applied',
  ])
})

// The unheld question stays open while Claude Code's own dialog is up, and its
// close goes under the session it opened in even once a `/clear` moved the
// module on to the next one.
test('U5: an unheld question answered after a /clear closes then, under the session it opened in', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false, session)
  let answerDesk: (() => void) | null = null
  on('tool.call', { tool: 'AskUserQuestion' }, async ($, e, next) => {
    await new Promise<void>(release => {
      answerDesk = release
    })
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  await clock.settle()
  expect(answerDesk).not.toBeNull()
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(0)
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  session.id = 'sid-2'
  for (let i = 0; i < 3; i++) await clock.advance(PARK_MS)
  expect(bridge.events.filter(b => b.kind === 'start').map(b => b.session)).toEqual(['sid-1', 'sid-2'])
  answerDesk!()
  await p
  await clock.settle()
  expect(bridge.events.filter(b => b.kind === 'ask_closed').map(b => [b.by, b.session])).toEqual([['desk', 'sid-1']])
})

// An `ask_opened` the daemon refused recorded nothing: there is no ask to close.
test('U6: a refused ask_opened posts no close', async ($, on) => {
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
  bridge.opened.refuse = true
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const v = await $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await $.tool.call({ ...toolCall(), tool_use_id: 'tu-3' })
  await clock.settle()
  expect(v).toEqual(ASK)
  expect(bridge.events.filter(b => b.kind === 'ask_opened')).toHaveLength(2)
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(0)
})

// Claude Code's own permission dialog, as the test kit lets a test answer an
// ask: a classic PermissionRequest hook, held open until the test answers it.
function gatedDialog(on: On) {
  const answers: Array<(behavior: 'allow' | 'deny') => void> = []
  on('classic.PermissionRequest', async ($, e, next) => {
    const behavior = await new Promise<'allow' | 'deny'>(answer => answers.push(answer))
    return { decision: behavior === 'allow' ? { behavior } : { behavior, message: 'no' } }
  })
  return answers
}

test('U7: an unheld permission ask stays open while the desk dialog is up, closes once answered', async ($, on) => {
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
  on('tool.check', ($, e, next) => ASK)
  const dialog = gatedDialog(on)
  toolBottom(on)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ ...toolCall(), tool_use_id: 'tu-1' })
  await clock.settle()
  expect(bridge.events.filter(b => b.kind === 'ask_opened')).toHaveLength(1)
  expect(dialog).toHaveLength(1)
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(0)
  dialog[0]!('allow')
  expect(await p).toEqual({ result: 'ok' })
  await clock.settle()
  expect(bridge.events.filter(b => b.kind === 'ask_closed').map(b => b.by)).toEqual(['desk'])
})

// Each unheld ask closes with its own call: a subagent's dialog answered
// first closes only its own ask.
test('U8: concurrent unheld asks close per call, the second answered first', async ($, on) => {
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
  on('tool.check', ($, e, next) => ASK)
  const dialog = gatedDialog(on)
  toolBottom(on)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const pa = $.tool.call({ ...toolCall(), tool_use_id: 'tu-a' })
  await clock.settle()
  const pb = $.tool.call({ ...toolCall('agent-1'), tool_use_id: 'tu-b' })
  await clock.settle()
  const opened = bridge.events.filter(b => b.kind === 'ask_opened')
  expect(opened.map(o => o.agent_id ?? null)).toEqual([null, 'agent-1'])
  expect(dialog).toHaveLength(2)
  dialog[1]!('deny')
  await pb
  await clock.settle()
  expect(bridge.events.filter(b => b.kind === 'ask_closed').map(b => b.ask)).toEqual([opened[1]!.ask])
  dialog[0]!('allow')
  await pa
  await clock.settle()
  expect(bridge.events.filter(b => b.kind === 'ask_closed').map(b => b.ask)).toEqual([opened[1]!.ask, opened[0]!.ask])
})

test('U9: an unheld permission ask answered after a /clear closes under the session it opened in', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false, session)
  on('tool.check', ($, e, next) => ASK)
  const dialog = gatedDialog(on)
  toolBottom(on)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ ...toolCall(), tool_use_id: 'tu-1' })
  await clock.settle()
  expect(dialog).toHaveLength(1)
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  session.id = 'sid-2'
  for (let i = 0; i < 3; i++) await clock.advance(PARK_MS)
  expect(bridge.events.filter(b => b.kind === 'start').map(b => b.session)).toEqual(['sid-1', 'sid-2'])
  dialog[0]!('allow')
  await p
  await clock.settle()
  expect(bridge.events.filter(b => b.kind === 'ask_closed').map(b => [b.by, b.session])).toEqual([['desk', 'sid-1']])
})

// A held ask whose wait reports `remote: false` (the last control stream is
// gone) is released to Claude Code's own dialog: the phone keeps listing it,
// read-only, until that dialog is answered, so the mod closes it only once the
// call settles.
test('RL1: a held permission ask released to the desk closes once its call settles, not at the release', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  const dialog = gatedDialog(on)
  toolBottom(on)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  bridge.wait.remote = false
  const p = $.tool.call({ ...toolCall(), tool_use_id: 'tu-1' })
  await clock.settle()
  await clock.advance(PARK_MS)
  await clock.settle()
  const opened = bridge.events.filter(b => b.kind === 'ask_opened')
  expect(opened).toHaveLength(1)
  expect(dialog).toHaveLength(1)
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(0)
  dialog[0]!('allow')
  expect(await p).toEqual({ result: 'ok' })
  await clock.settle()
  expect(bridge.events.filter(b => b.kind === 'ask_closed').map(b => [b.ask, b.by])).toEqual([[opened[0]!.ask, 'desk']])
})

test('RL2: a held AskUserQuestion released to the desk closes once the desk answered it, not at the release', async ($, on) => {
  const { clock, bridge } = setup(on)
  let answerDesk: (() => void) | null = null
  on('tool.call', { tool: 'AskUserQuestion' }, async ($, e, next) => {
    await new Promise<void>(release => {
      answerDesk = release
    })
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  bridge.wait.remote = false
  const p = $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  await clock.settle()
  await clock.advance(PARK_MS)
  await clock.settle()
  const opened = bridge.events.filter(b => b.kind === 'ask_opened')
  expect(opened).toHaveLength(1)
  expect(answerDesk).not.toBeNull()
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(0)
  answerDesk!()
  expect(await p).toEqual({ result: { answers: { q: 'engine' } } })
  await clock.settle()
  expect(bridge.events.filter(b => b.kind === 'ask_closed').map(b => [b.ask, b.by])).toEqual([[opened[0]!.ask, 'desk']])
})

// A wait the daemon failed (a 5xx) is no release: the daemon's view of the ask
// is unknown, so the mod still closes it at once, and only once.
test('RL3: a held ask whose wait fails closes at once, and not again when its call settles', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  const dialog = gatedDialog(on)
  toolBottom(on)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  bridge.wait.fail = 'error'
  const p = $.tool.call({ ...toolCall(), tool_use_id: 'tu-1' })
  await clock.settle()
  const opened = bridge.events.filter(b => b.kind === 'ask_opened')
  expect(opened).toHaveLength(1)
  expect(dialog).toHaveLength(1)
  expect(bridge.events.filter(b => b.kind === 'ask_closed').map(b => [b.ask, b.by])).toEqual([[opened[0]!.ask, 'desk']])
  dialog[0]!('allow')
  expect(await p).toEqual({ result: 'ok' })
  await clock.settle()
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(1)
})

// `remote: false` beside `closed: true` is no release: the daemon already
// closed the ask, so the mod closes it at once while Claude Code's dialog is
// still up, and only once.
test('RL4: a held ask whose wait reports remote:false and closed closes at once, not at its call settle', async ($, on) => {
  const { clock } = installBoilerplate(on, { HOME: '/home/u' })
  const events: EventBody[] = []
  on('http.fetch', ($, e, next) => {
    const body: EventBody | undefined =
      e.init?.body !== undefined ? (JSON.parse(e.init.body) as EventBody) : undefined
    if (body !== undefined) events.push(body)
    if (e.url.includes('/wait')) return res(200, JSON.stringify({ remote: false, answer: null, closed: true }))
    if (e.url.includes('/poll')) return res(200, JSON.stringify({ remote: true, commands: [] }))
    if (body !== undefined && body.kind === 'ask_opened') return res(200, JSON.stringify({ ok: true, remote: true, hold: true }))
    return res(200, JSON.stringify({ ok: true }))
  })
  on('tool.check', ($, e, next) => ASK)
  const dialog = gatedDialog(on)
  toolBottom(on)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ ...toolCall(), tool_use_id: 'tu-1' })
  await clock.settle()
  const opened = events.filter(b => b.kind === 'ask_opened')
  expect(opened).toHaveLength(1)
  expect(dialog).toHaveLength(1)
  expect(events.filter(b => b.kind === 'ask_closed').map(b => [b.ask, b.by])).toEqual([[opened[0]!.ask, 'desk']])
  dialog[0]!('allow')
  expect(await p).toEqual({ result: 'ok' })
  await clock.settle()
  expect(events.filter(b => b.kind === 'ask_closed')).toHaveLength(1)
})

// A `/clear` ends the conversation and fires no `session.start`: the next
// conversation's turns reach the same module directly.
test('PQ7: a conversation end clears the queue, so nothing queued reaches the next conversation', async ($, on) => {
  const { clock, bridge } = setup(on)
  const calls: string[] = []
  on('prompt.submit', ($, e, next) => {
    calls.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't0' })
  bridge.poll.commands = [
    { kind: 'prompt', text: 'old-a', prompt: 'p1' },
    { kind: 'prompt', text: 'old-b', prompt: 'p2' },
  ]
  await clock.advance(PARK_MS)
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  await turn($, 't1')
  await clock.settle()
  expect(calls).toEqual([])
  // The daemon reports the dropped prompts itself once it takes the end.
  expect(promptReports(bridge)).toEqual([])
})

test('PQ8: a delivered prompt is reported by its id, and one with no id reports nothing', async ($, on) => {
  const { clock, bridge } = setup(on)
  const calls: string[] = []
  on('prompt.submit', ($, e, next) => {
    calls.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: 'old-daemon' }]
  await clock.advance(PARK_MS)
  await turn($, 't1')
  bridge.poll.commands = [{ kind: 'prompt', text: 'idle', prompt: 'p7' }]
  await clock.advance(PARK_MS)
  await clock.settle()
  expect(calls).toEqual(['old-daemon', 'idle'])
  expect(promptReports(bridge)).toEqual([{ prompt: 'p7', state: 'delivered' }])
})

test('PQ9: the start event tells the daemon this mod reports prompt outcomes, takes notes, sends answer receipts, stops agents and takes files', async ($, on) => {
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await clock.settle()
  const starts = bridge.events.filter(e => e.kind === 'start')
  expect(starts.map(({ seq, load, ...rest }) => rest)).toEqual([
    { session: 'sid-1', kind: 'start', cwd: '/home/u', interactive: true, prompt_reports: true, caps: ['notes', 'answer_receipts', 'agent_stop', 'prompt_files'] },
  ])
})

test('PQ14: a drain stops at each delivery, so the next prompt waits for that prompt own turn', async ($, on) => {
  const { clock, bridge } = setup(on)
  const calls: string[] = []
  const aborts: string[] = []
  on('prompt.submit', ($, e, next) => {
    calls.push(e.text)
    return { text: e.text }
  })
  on('turn.abort', ($, e, next) => {
    aborts.push(e.turnId)
    return { value: undefined }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't0' })
  bridge.poll.commands = [
    { kind: 'prompt', text: 'A', prompt: 'p1' },
    { kind: 'prompt', text: 'B', prompt: 'p2' },
  ]
  await clock.advance(PARK_MS)
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't0' })
  expect(calls).toEqual(['A'])
  // A's turn runs: the mod sees it, so a phone interrupt reaches it.
  await $.turn.start({ text: 'A', turnId: 't1' })
  bridge.poll.commands = [{ kind: 'interrupt' }]
  await clock.advance(PARK_MS)
  expect(aborts).toEqual(['t1'])
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: true, turnId: 't1' })
  expect(calls).toEqual(['A', 'B'])
})

test('PQ15: every poll tells the daemon this mod reports prompt outcomes', async ($, on) => {
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await clock.advance(PARK_MS)
  await clock.advance(PARK_MS)
  const polls = bridge.fetches.filter(f => f.url.includes('/poll?'))
  expect(polls.length).toBeGreaterThan(1)
  for (const f of polls) {
    expect(f.url).toContain('prompt_reports=1')
  }
})

// A restarted daemon meets a live mod by its poll first, so every poll names
// the mod's capabilities as well as its start.
test('PQ23: every poll tells the daemon this mod takes notes, sends answer receipts, stops agents and takes files', async ($, on) => {
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await clock.advance(PARK_MS)
  await clock.advance(PARK_MS)
  const polls = bridge.fetches.filter(f => f.url.includes('/poll?'))
  expect(polls.length).toBeGreaterThan(1)
  for (const f of polls) {
    expect(/[?&]caps=notes,answer_receipts,agent_stop,prompt_files(&|$)/.test(f.url)).toBe(true)
  }
})

// The last module load's number, as `$.state` keeps it across a reload.
const LOAD = { plugin: 'clauth', key: 'load' }

// `$.state` answers `stored` for the load number while it holds none, standing
// for the load before this one; `empty.once` makes the next read find none,
// as a `/clear` leaves it.
function seedLoad(on: On, stored: number, empty = { once: false }) {
  on('state.get', async ($, e, next) => {
    const r = (await next(e)) as { value?: { value?: unknown; version: number } }
    if (e.plugin !== LOAD.plugin || e.key !== LOAD.key) return r as never
    if (empty.once) {
      empty.once = false
      return { value: { value: undefined, version: r!.value!.version } }
    }
    if (r?.value?.value === undefined) return { value: { value: stored, version: r!.value!.version } }
    return r as never
  })
}

function loadWrites(on: On): unknown[] {
  const writes: unknown[] = []
  on('state.set', async ($, e, next) => {
    if (e.plugin === LOAD.plugin && e.key === LOAD.key) writes.push(e.value)
    return next(e)
  })
  return writes
}

test('LD1: a fresh load sends one more than the last load number on its start and every poll, and keeps it', async ($, on) => {
  seedLoad(on, 6)
  const writes = loadWrites(on)
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await clock.advance(PARK_MS)
  await clock.advance(PARK_MS)
  expect(bridge.events.filter(e => e.kind === 'start').map(e => e.load)).toEqual([7])
  const polls = bridge.fetches.filter(f => f.url.includes('/poll?'))
  expect(polls.length).toBeGreaterThan(1)
  for (const f of polls) {
    expect(/[?&]load=7(&|$)/.test(f.url)).toBe(true)
  }
  expect(writes).toEqual([7])
})

test('LD2: the start retry and the re-registration after a /clear carry the load number and write it back', async ($, on) => {
  const empty = { once: false }
  seedLoad(on, 6, empty)
  const writes = loadWrites(on)
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
  bridge.start.refuse = 'sid-2'
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  await clock.advance(PARK_MS)
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  empty.once = true
  const writesAtClear = writes.length
  session.id = 'sid-2'
  for (let i = 0; i < 3; i++) await clock.advance(PARK_MS)
  bridge.start.refuse = null
  for (let i = 0; i < 8; i++) await clock.advance(PARK_MS)
  const starts = bridge.events.filter(b => b.kind === 'start')
  expect(starts.filter(b => b.session === 'sid-2').length).toBeGreaterThan(1)
  for (const b of starts) expect(b.load).toBe(7)
  const polls = bridge.fetches.filter(f => f.url.includes('/poll?session=sid-2'))
  expect(polls.length).toBeGreaterThan(0)
  for (const f of polls) expect(/[?&]load=7(&|$)/.test(f.url)).toBe(true)
  const after = writes.slice(writesAtClear)
  expect(after.length).toBeGreaterThan(0)
  for (const w of after) expect(w).toBe(7)
})

// A fresh load of the module (a hooks-worker respawn or a reload) starts with
// empty module state; the queue it resumes is the one in `$.state`.
const PROMPTS = { plugin: 'clauth', key: 'prompts' }

function seedPrompts(on: On, stored: unknown) {
  on('state.get', async ($, e, next) => {
    const r = (await next(e)) as { value?: { value?: unknown; version: number } }
    if (e.plugin === PROMPTS.plugin && e.key === PROMPTS.key && r?.value?.value === undefined) {
      return { value: { value: stored, version: r!.value!.version } }
    }
    return r as never
  })
}

test('PQ16: a fresh load resumes the stored queue in order at the next turn.complete', async ($, on) => {
  seedPrompts(on, [
    { text: 'kept-a', id: 'p1', tries: 0 },
    { text: 'kept-b', id: 'p2', tries: 1 },
  ])
  const { clock, bridge } = setup(on)
  const calls: string[] = []
  on('prompt.submit', ($, e, next) => {
    calls.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await clock.settle()
  expect(calls).toEqual([])
  await turn($, 't1')
  expect(calls).toEqual(['kept-a'])
  await turn($, 't2')
  await clock.settle()
  expect(calls).toEqual(['kept-a', 'kept-b'])
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'delivered' },
    { prompt: 'p2', state: 'delivered' },
  ])
})

test('PQ17: a prompt that was mid-submit at the reload is reported unknown, never resent', async ($, on) => {
  seedPrompts(on, [
    { text: 'half', id: 'p1', tries: 0, submitting: true },
    { text: 'next', id: 'p2', tries: 0 },
  ])
  const { clock, bridge } = setup(on)
  const calls: string[] = []
  on('prompt.submit', ($, e, next) => {
    calls.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await turn($, 't1')
  await clock.settle()
  expect(calls).toEqual(['next'])
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'dropped', reason: 'unknown' },
    { prompt: 'p2', state: 'delivered' },
  ])
})

test('PQ19: a poll reply landing while the end saves the cleared queue runs none of its commands', async ($, on) => {
  let slowClear = false
  let wait: (ms: number) => Promise<void> = async () => {}
  on('state.set', async ($, e, next) => {
    const cleared = Array.isArray(e.value) && e.value.length === 0
    if (slowClear && e.plugin === PROMPTS.plugin && e.key === PROMPTS.key && cleared) await wait(2 * PARK_MS)
    return next(e)
  })
  const { clock, bridge } = setup(on)
  wait = ms => clock.sleep(ms)
  const deliveries: string[] = []
  on('prompt.submit', ($, e, next) => {
    deliveries.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  // The first poll answers empty; the next one parks and answers mid-end.
  await clock.advance(PARK_MS)
  bridge.poll.commands = [{ kind: 'prompt', text: 'stale', prompt: 'p1' }]
  slowClear = true
  const ending = $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  for (let n = 0; n < 6; n++) {
    await clock.settle()
    await clock.advance(PARK_MS)
  }
  await clock.settle()
  expect(deliveries).toEqual([])
  expect(promptReports(bridge)).toEqual([])
  await ending
})

test('PQ20: a turn.complete landing while a drain saves after a delivery still drains the next prompt', async ($, on) => {
  let wait: (ms: number) => Promise<void> = async () => {}
  on('state.set', async ($, e, next) => {
    const v = e.value as { text?: string; submitting?: true }[] | undefined
    const onlyB = Array.isArray(v) && v.length === 1 && v[0].text === 'B' && v[0].submitting === undefined
    if (e.plugin === PROMPTS.plugin && e.key === PROMPTS.key && onlyB) await wait(2 * PARK_MS)
    return next(e)
  })
  const { clock, bridge } = setup(on)
  wait = ms => clock.sleep(ms)
  const deliveries: string[] = []
  on('prompt.submit', ($, e, next) => {
    deliveries.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't0' })
  bridge.poll.commands = [
    { kind: 'prompt', text: 'A', prompt: 'p1' },
    { kind: 'prompt', text: 'B', prompt: 'p2' },
  ]
  await clock.advance(PARK_MS)
  // A is delivered, and its whole turn runs while the drain still saves [B].
  const first = $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't0' })
  await clock.settle()
  await turn($, 'tA')
  await clock.advance(3 * PARK_MS)
  await first
  await clock.settle()
  expect(deliveries).toEqual(['A', 'B'])
})

test('PQ22: a prompt arriving while the head submit is out waits for the delivered prompt own turn', async ($, on) => {
  const { clock, bridge } = setup(on)
  const deliveries: string[] = []
  on('prompt.submit', async ($, e, next) => {
    if (e.text === 'A') await clock.sleep(2 * PARK_MS)
    deliveries.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: 'A', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  bridge.poll.commands = [{ kind: 'prompt', text: 'B', prompt: 'p2' }]
  await clock.advance(PARK_MS)
  await clock.advance(2 * PARK_MS)
  await clock.settle()
  expect(deliveries).toEqual(['A'])
  await turn($, 'tA')
  await clock.settle()
  expect(deliveries).toEqual(['A', 'B'])
})

test('PQ21: after a fresh load an idle phone prompt starts the drain, oldest stored prompt first', async ($, on) => {
  seedPrompts(on, [{ text: 'kept', id: 'p1', tries: 0 }])
  const { clock, bridge } = setup(on)
  const deliveries: string[] = []
  on('prompt.submit', ($, e, next) => {
    deliveries.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: 'new', prompt: 'p2' }]
  await clock.advance(PARK_MS)
  await clock.settle()
  expect(deliveries).toEqual(['kept'])
  await turn($, 't1')
  expect(deliveries).toEqual(['kept', 'new'])
})

test('PQ18: the queue is written to $.state as it changes, so a fresh load finds it', async ($, on) => {
  const writes: unknown[] = []
  on('state.set', async ($, e, next) => {
    if (e.plugin === PROMPTS.plugin && e.key === PROMPTS.key) writes.push(e.value)
    return next(e)
  })
  const { clock, bridge } = setup(on)
  on('prompt.submit', ($, e, next) => ({ text: e.text }))
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't0' })
  bridge.poll.commands = [{ kind: 'prompt', text: 'w', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  await clock.settle()
  expect(writes.at(-1)).toEqual([{ text: 'w', id: 'p1', tries: 0 }])
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't0' })
  await clock.settle()
  expect(writes.at(-1)).toEqual([])
})

test('PQ11: a slow prompt submit never holds the commands of the polls after it', async ($, on) => {
  const { clock, bridge } = setup(on)
  const aborts: string[] = []
  on('prompt.submit', async ($, e, next) => {
    if (e.text === 'slow') await clock.sleep(3 * PARK_MS)
    return { text: e.text }
  })
  on('turn.abort', ($, e, next) => {
    aborts.push(e.turnId)
    return { value: undefined }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: 'slow', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  await $.turn.start({ text: 'x', turnId: 't1' })
  bridge.poll.commands = [{ kind: 'interrupt' }]
  await clock.advance(PARK_MS)
  expect(aborts).toEqual(['t1'])
  await clock.advance(3 * PARK_MS)
})

test('PQ12: a poll reply that lands after the conversation ended runs none of its commands', async ($, on) => {
  const { clock, bridge } = setup(on)
  const deliveries: string[] = []
  on('prompt.submit', ($, e, next) => {
    deliveries.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  // The first poll parks; its reply is still on the way when the conversation ends.
  await clock.advance(PARK_MS)
  bridge.poll.commands = [{ kind: 'prompt', text: 'stale', prompt: 'p1' }]
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  await clock.advance(PARK_MS)
  await clock.settle()
  expect(deliveries).toEqual([])
  expect(promptReports(bridge)).toEqual([])
})

test('PQ13: a conversation ending while a reply command waits runs none of the commands after it', async ($, on) => {
  const { clock, bridge } = setup(on)
  const deliveries: string[] = []
  on('prompt.submit', ($, e, next) => {
    deliveries.push(e.text)
    return { text: e.text }
  })
  on('turn.abort', async ($, e, next) => {
    await clock.sleep(3 * PARK_MS)
    return { value: undefined }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't1' })
  bridge.poll.commands = [{ kind: 'interrupt' }, { kind: 'prompt', text: 'late', prompt: 'p9' }]
  await clock.advance(PARK_MS)
  // The interrupted turn ends while its abort call is still out, then the
  // person clears the idle session.
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: true, turnId: 't1' })
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  await clock.advance(3 * PARK_MS)
  await clock.settle()
  expect(deliveries).toEqual([])
  expect(promptReports(bridge)).toEqual([])
})

test('C4: an interrupt aborts the running turn, and does nothing with none running', async ($, on) => {
  const { clock, bridge } = setup(on)
  const aborts: string[] = []
  on('turn.abort', ($, e, next) => {
    aborts.push(e.turnId)
    return { value: undefined }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  bridge.poll.commands = [{ kind: 'interrupt' }]
  await clock.advance(PARK_MS)
  expect(aborts).toEqual([])

  await $.turn.start({ text: 'x', turnId: 't1' })
  bridge.poll.commands = [{ kind: 'interrupt' }]
  await clock.advance(PARK_MS)
  expect(aborts).toEqual(['t1'])
})

test('C5: event sequence numbers come from $.state, so a module-variable seq is caught', async ($, on) => {
  // Seed the plugin's seq through a state.get hook: the store holds nothing, so
  // the first read returns 41. A seq read out of $.state continues from it; one
  // kept in a module variable ignores it and starts over at 1.
  on('state.get', async ($, e, next) => {
    const r = (await next(e)) as { value?: { value?: unknown; version: number } }
    if (e.plugin === 'clauth' && e.key === 'seq' && r?.value?.value === undefined) {
      return { value: { value: 41, version: r!.value!.version } }
    }
    return r as never
  })
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.session.append(appendRow('u1'))
  await clock.settle() // the wakes are fire-and-forget; let the chain drain
  const seqs = bridge.events.map(b => b.seq as number)
  expect(seqs).toEqual([42, 43])
})

test('C6: an errored poll waits a bounded backoff before the next poll', async ($, on) => {
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const polls = () => bridge.fetches.filter(f => f.url.includes('/poll')).length

  bridge.poll.fail = 'error'
  await clock.advance(1000)
  expect(polls()).toBe(1)

  await clock.advance(4000)
  expect(polls()).toBe(1)

  bridge.poll.fail = null
  await clock.advance(1000)
  expect(polls()).toBe(2)
})

test('A11: a held check outlives the 10 s hook budget when the phone answers late', { timeoutMs: 30000 }, async ($, on) => {
  installBoilerplate(on, { HOME: '/home/u' })
  const asks = new Map<string, { answer: Record<string, unknown> | undefined }>()
  on('http.fetch', ($, e, next) => {
    const body: EventBody | undefined =
      e.init?.body !== undefined ? (JSON.parse(e.init.body) as EventBody) : undefined
    if (e.url.includes('/wait')) {
      const ask = parseWaitAsk(e.url)
      // Park 500 ms of real time: the hold re-waits on its own ask, each fetch
      // under its own hook budget, so the hold outlives the 10 s bound.
      return new Promise(resolve =>
        setTimeout(() => {
          const a = asks.get(ask)
          if (a?.answer !== undefined) {
            resolve(res(200, JSON.stringify({ remote: true, answer: a.answer, closed: true })))
          } else {
            resolve(res(200, JSON.stringify({ remote: true, answer: null, closed: false })))
          }
        }, 500),
      )
    }
    if (body !== undefined && body.kind === 'ask_opened') {
      asks.set(body.ask as string, { answer: undefined })
      return res(200, JSON.stringify({ ok: true, remote: true, hold: true }))
    }
    return res(200, JSON.stringify({ ok: true }))
  })
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const t0 = Date.now()
  let settledAt = -1
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } }).then(v => {
    settledAt = Date.now() - t0
    return v
  })
  await new Promise(r => setTimeout(() => r(undefined), 12000))
  const ask = [...asks.keys()][0]!
  asks.set(ask, { answer: { decision: 'allow' } })
  await new Promise(r => setTimeout(() => r(undefined), 1500))
  expect(await p).toEqual({ decision: 'allow' })
  expect(settledAt).toBeGreaterThan(10000)
})

// The timer owns the session's one poll, even while a check is held: a hold
// waits on its own `/wait`, never on the timer's poll, so the poll keeps
// carrying prompts and interrupts.
test('the timer polls while a hold is live', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const polls = () => bridge.fetches.filter(f => f.url.includes('/poll')).length
  await clock.advance(1000)
  expect(polls()).toBe(1) // the timer polled during the hold; the old skip is gone
  bridge.answer(bridge.lastAsk()!, { decision: 'allow' })
  await clock.advance(PARK_MS)
  expect(await p).toEqual({ decision: 'allow' })
})

test('R1c: a desk press settles at once while the hold wait is parked; its later reply is ignored', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  // The hold's wait is parked (mock clock); the press must settle now, not
  // after that wait returns.
  await ui.press({ key: 'allow' })
  const v = await Promise.race([
    p,
    new Promise(resolve => setTimeout(() => resolve(undefined), 100)),
  ])
  expect(v).toEqual({ decision: 'allow' })
  // The abandoned wait later returns closed; the entry is gone, so nothing
  // resolves again and nothing closes twice.
  await clock.advance(PARK_MS)
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(1)
  await ui.unmount()
})

// An inline plugin that stalls an append POST 12 s in REAL time, standing for a
// wedged daemon that holds the send chain's link open.
const slowAppend = {
  name: 'slowappend',
  register(on: On) {
    on('http.fetch', async ($, e, next) => {
      const b = e.init?.body
      if (b === undefined || !b.includes('"kind":"append"')) return next(e)
      const t = Date.now()
      while (Date.now() - t < 12000) await $.http.fetch('http://inner/wait', {})
      return { value: { status: 200, ok: true, headers: {}, text: '{"ok":true}' } }
    })
  },
}

test('R2: an abort before the hold starts posts ask_closed and leaves no zombie row', { timeoutMs: 40000, plugins: [slowAppend] }, async ($, on) => {
  const { clock } = installBoilerplate(on, { HOME: '/home/u' })
  const st = { closes: 0 }
  on('http.fetch', ($, e, next) => {
    if (e.url.includes('/wait')) {
      return new Promise(resolve => setTimeout(() => resolve(res(200, '[]')), 1000))
    }
    if (e.url.includes('/poll')) {
      return new Promise(resolve => setTimeout(() => resolve(res(200, JSON.stringify({ remote: true, commands: [] }))), 1000))
    }
    const body: EventBody | undefined =
      e.init?.body !== undefined ? (JSON.parse(e.init.body) as EventBody) : undefined
    if (body !== undefined && body.kind === 'ask_opened') {
      return res(200, JSON.stringify({ ok: true, remote: true, hold: true }))
    }
    if (body !== undefined && body.kind === 'ask_closed') st.closes += 1
    return res(200, JSON.stringify({ ok: true }))
  })
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  void $.session.append(appendRow('u1'))
  await new Promise(r => setTimeout(() => r(undefined), 200))
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await new Promise(r => setTimeout(() => r(undefined), 16000))
  const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  const row = await ui.find({ key: 'allow' })
  await ui.unmount()
  const v = await Promise.race([
    p,
    new Promise(resolve => setTimeout(() => resolve(undefined), 100)),
  ])
  expect(v).toEqual({ decision: 'ask' })
  expect(row).toBeUndefined()
  expect(st.closes).toBe(1)
})

// An inline plugin that settles the 'ls' check first (abandoning that hold a
// moment after it is drawn) and passes every other check through, standing for
// a hook above the mod that settles while the mod still holds.
const abortOne = {
  name: 'abortone',
  tier: 'prepend' as const,
  register(on: On) {
    on('tool.check', async ($, e, next) => {
      const cmd = (e.input as { command?: string })?.command
      if (cmd !== 'ls') return next(e)
      void next(e)
      await new Promise(resolve => setTimeout(() => resolve(undefined), 200))
      return { decision: 'allow' }
    })
  },
}

test('R3: aborting one hold resolves only its own ask; the other stays held', { timeoutMs: 15000, plugins: [abortOne] }, async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  // The inline plugin settles the 'ls' check first, abandoning that hold; the
  // 'rm' check holds normally.
  const pA = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  const pB = $.tool.check({ tool: 'Bash', input: { command: 'rm' } })
  await clock.settle()
  // Wait out the inline plugin's delayed settle, which aborts A's hold.
  await new Promise(r => setTimeout(() => r(undefined), 300))
  // A's ask was closed by its own abort; B's ask is still held: the row shows
  // it and the phone can still answer it.
  const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  expect(await ui.find({ key: 'allow' })).toBeDefined()
  const askB = (bridge.events.find(
    e => e.kind === 'ask_opened' && (e.input as { command?: string })?.command === 'rm',
  ) as { ask: string }).ask
  bridge.answer(askB, { decision: 'allow' })
  await clock.advance(PARK_MS)
  expect(await pB).toEqual({ decision: 'allow' })
  expect(await pA).toEqual({ decision: 'allow' })
  await ui.unmount()
})

// An inline plugin standing for the engine above the mod. The 'ls' check settles
// 200 ms after the mod starts holding it, as the desk's Esc does; the 'rm' check
// settles only when `turn.abort` runs, as an aborted turn ends every check it is
// waiting on. Either settle aborts the mod's hold.
const engineAbort = {
  name: 'engineabort',
  tier: 'prepend' as const,
  register(on: On) {
    let endTurn: (() => void) | null = null
    on('turn.abort', ($, e, next) => {
      endTurn?.()
      return { value: undefined }
    })
    on('tool.check', async ($, e, next) => {
      void next(e)
      const cmd = (e.input as { command?: string })?.command
      await new Promise<void>(resolve => {
        if (cmd === 'ls') setTimeout(() => resolve(), 200)
        else endTurn = resolve
      })
      return { decision: 'deny' }
    })
  },
}

test('R3b: a hold its own interrupt aborted closes by interrupt; a desk abort closes by desk', { timeoutMs: 15000, plugins: [engineAbort] }, async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't1' })
  const closes = () => bridge.events.filter(b => b.kind === 'ask_closed').map(b => ({ ask: b.ask, by: b.by }))

  // The desk's Esc: the engine settles the check with no interrupt behind it.
  const pDesk = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const deskAsk = bridge.lastAsk()!
  await pDesk
  await new Promise(r => setTimeout(() => r(undefined), 200))
  expect(closes()).toEqual([{ ask: deskAsk, by: 'desk' }])

  // The phone's interrupt: the mod aborts the turn, which ends the held check.
  const pPhone = $.tool.check({ tool: 'Bash', input: { command: 'rm' } })
  await clock.settle()
  const phoneAsk = bridge.lastAsk()!
  bridge.poll.commands = [{ kind: 'interrupt' }]
  await clock.advance(PARK_MS)
  await pPhone
  await new Promise(r => setTimeout(() => r(undefined), 200))
  expect(closes()).toEqual([
    { ask: deskAsk, by: 'desk' },
    { ask: phoneAsk, by: 'interrupt' },
  ])
})

// An inline plugin holding every `ask_opened` post 300 ms in real time, standing
// for a send chain queued behind other posts, so an interrupt can land while an
// ask is minted but not yet held.
const slowOpen = {
  name: 'slowopen',
  register(on: On) {
    on('http.fetch', async ($, e, next) => {
      const b = e.init?.body
      if (b === undefined || !b.includes('"kind":"ask_opened"')) return next(e)
      await new Promise(resolve => setTimeout(() => resolve(undefined), 300))
      return next(e)
    })
  },
}

test('R3c: an interrupt landing while ask_opened is in flight still closes that ask by interrupt', { timeoutMs: 15000, plugins: [engineAbort, slowOpen] }, async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't1' })

  const p = $.tool.check({ tool: 'Bash', input: { command: 'rm' } })
  await new Promise(r => setTimeout(() => r(undefined), 50))
  bridge.poll.commands = [{ kind: 'interrupt' }]
  await clock.advance(PARK_MS)
  await p
  await new Promise(r => setTimeout(() => r(undefined), 500))
  const closes = bridge.events.filter(b => b.kind === 'ask_closed').map(b => ({ ask: b.ask, by: b.by }))
  expect(closes).toEqual([{ ask: bridge.lastAsk(), by: 'interrupt' }])
})

test('AT5: a background subagent turn complete inside an in-flight interrupt keeps the aborted ask by interrupt', { timeoutMs: 15000, plugins: [engineAbort, slowOpen] }, async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't1' })

  // The interrupt lands while the ask_opened post is in flight (R3c), and a
  // background subagent's turn ends before the held ask's close is decided:
  // a SendMessage resume runs one while the main loop waits.
  const p = $.tool.check({ tool: 'Bash', input: { command: 'rm' } })
  await new Promise(r => setTimeout(() => r(undefined), 50))
  bridge.poll.commands = [{ kind: 'interrupt' }]
  await clock.advance(PARK_MS)
  await $.turn.complete(agentEnd('a1'))
  await p
  await new Promise(r => setTimeout(() => r(undefined), 500))
  const closes = bridge.events.filter(b => b.kind === 'ask_closed').map(b => ({ ask: b.ask, by: b.by }))
  expect(closes).toEqual([{ ask: bridge.lastAsk(), by: 'interrupt' }])
})

// An inline plugin whose engine accepts `turn.abort` but whose abort reaches no
// held check, so the desk still answers the hold afterwards.
const abortReachesNothing = {
  name: 'abortreachesnothing',
  tier: 'prepend' as const,
  register(on: On) {
    on('turn.abort', ($, e, next) => ({ value: undefined }))
  },
}

test('R3d: a desk press after an interrupt whose abort missed the hold closes by desk', { timeoutMs: 15000, plugins: [abortReachesNothing] }, async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't1' })

  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const ask = bridge.lastAsk()!
  bridge.poll.commands = [{ kind: 'interrupt' }]
  await clock.advance(PARK_MS)
  const ui = await $.ui.mount({ plugin: 'clauth', surface: 'terminal', component: 'AbovePrompt', props: band(80) })
  await ui.press({ key: 'allow' })
  expect(await p).toEqual({ decision: 'allow' })
  await new Promise(r => setTimeout(() => r(undefined), 200))
  const closes = bridge.events.filter(b => b.kind === 'ask_closed').map(b => ({ ask: b.ask, by: b.by }))
  expect(closes).toEqual([{ ask, by: 'desk' }])
  await ui.unmount()
})

// An inline plugin whose engine refuses `turn.abort` (it throws), and whose
// 'ls' check the desk's Esc settles 300 ms after the mod starts holding it.
const abortThrows = {
  name: 'abortthrows',
  tier: 'prepend' as const,
  register(on: On) {
    on('turn.abort', ($, e, next) => {
      throw new Error('no such turn')
    })
    on('tool.check', async ($, e, next) => {
      void next(e)
      await new Promise(resolve => setTimeout(() => resolve(undefined), 300))
      return { decision: 'deny' }
    })
  },
}

test('R3e: a desk Esc after an interrupt whose abort was refused closes by desk', { timeoutMs: 15000, plugins: [abortThrows] }, async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't1' })

  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const ask = bridge.lastAsk()!
  bridge.poll.commands = [{ kind: 'interrupt' }]
  await clock.advance(PARK_MS)
  await p
  await new Promise(r => setTimeout(() => r(undefined), 200))
  const closes = bridge.events.filter(b => b.kind === 'ask_closed').map(b => ({ ask: b.ask, by: b.by }))
  expect(closes).toEqual([{ ask, by: 'desk' }])
})

// An inline plugin slowing every `$.state.set` by 50 ms in real time, standing
// for a host round trip the aborted turn's own `turn.complete` can overtake.
const slowStateSet = {
  name: 'slowstateset',
  tier: 'prepend' as const,
  register(on: On) {
    on('state.set', async ($, e, next) => {
      await new Promise(resolve => setTimeout(() => resolve(undefined), 50))
      return next(e)
    })
  },
}

test('R3f: the interrupt label survives the aborted turn completing before the close is posted', { timeoutMs: 15000, plugins: [engineAbort, slowStateSet] }, async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't1' })

  const p = $.tool.check({ tool: 'Bash', input: { command: 'rm' } })
  await clock.settle()
  await new Promise(r => setTimeout(() => r(undefined), 200))
  const ask = bridge.lastAsk()!
  bridge.poll.commands = [{ kind: 'interrupt' }]
  await clock.advance(PARK_MS)
  await p
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: true, turnId: 't1' })
  await new Promise(r => setTimeout(() => r(undefined), 300))
  const closes = bridge.events.filter(b => b.kind === 'ask_closed').map(b => ({ ask: b.ask, by: b.by }))
  expect(closes).toEqual([{ ask, by: 'interrupt' }])
})

// An inline plugin standing for a hold that outlives its turn (a background
// subagent's check): `turn.abort` reaches no held check, and the 'ls' check
// settles 600 ms after the mod starts holding it, whatever turn is current then.
const lateAbort = {
  name: 'lateabort',
  tier: 'prepend' as const,
  register(on: On) {
    on('turn.abort', ($, e, next) => ({ value: undefined }))
    on('tool.check', async ($, e, next) => {
      void next(e)
      await new Promise(resolve => setTimeout(() => resolve(undefined), 600))
      return { decision: 'deny' }
    })
  },
}

test('R3g: a hold aborted after its interrupted turn completed closes by desk', { timeoutMs: 15000, plugins: [lateAbort] }, async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't1' })

  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const ask = bridge.lastAsk()!
  bridge.poll.commands = [{ kind: 'interrupt' }]
  await clock.advance(PARK_MS)
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: true, turnId: 't1' })
  await p
  await new Promise(r => setTimeout(() => r(undefined), 200))
  const closes = bridge.events.filter(b => b.kind === 'ask_closed').map(b => ({ ask: b.ask, by: b.by }))
  expect(closes).toEqual([{ ask, by: 'desk' }])
})

test('R3h: a hold from an earlier turn aborted during a later interrupted turn closes by desk', { timeoutMs: 15000, plugins: [lateAbort] }, async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't1' })

  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const ask = bridge.lastAsk()!
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't1' })
  await $.turn.start({ text: 'y', turnId: 't2' })
  bridge.poll.commands = [{ kind: 'interrupt' }]
  await clock.advance(PARK_MS)
  await p
  await new Promise(r => setTimeout(() => r(undefined), 200))
  const closes = bridge.events.filter(b => b.kind === 'ask_closed').map(b => ({ ask: b.ask, by: b.by }))
  expect(closes).toEqual([{ ask, by: 'desk' }])
})

// An inline plugin emulating the daemon's poll replacement: each /poll bumps an
// epoch and parks; a newer /poll on the same instance wakes the older one empty
// (the N1 mechanism that made two holds pumping /poll loop at ~60 polls/3 s).
// The fix routes holds through /wait, so only the timer polls — once per tick.
const epochBridge = {
  name: 'epochbridge',
  register(on: On) {
    let epoch = 0
    let polls = 0
    on('http.fetch', async ($, e, next) => {
      if (!e.url.includes('/poll')) return next(e)
      polls += 1
      epoch += 1
      const mine = epoch
      const t = Date.now()
      for (;;) {
        const r = await $.http.fetch('http://inner/wait?n=' + String(polls), {})
        if (epoch !== mine) {
          return { value: { status: 200, ok: true, headers: {}, text: JSON.stringify({ remote: true, commands: [] }) } }
        }
        if (r.text !== '[]' || Date.now() - t >= 18000) {
          if (r.text !== '[]') await $.http.fetch('http://inner/drain', {})
          return { value: { status: 200, ok: true, headers: {}, text: JSON.stringify({ remote: true, commands: JSON.parse(r.text) }) } }
        }
      }
    })
  },
}

test('N1: two held asks wait on their own asks, never a poll loop', { timeoutMs: 30000, plugins: [epochBridge] }, async ($, on) => {
  installBoilerplate(on, { HOME: '/home/u' })
  const asks = new Map<string, { answer: Record<string, unknown> | undefined; cmd?: string }>()
  const st = { maxPoll: 0 }
  on('http.fetch', ($, e, next) => {
    if (e.url.includes('inner/wait')) {
      st.maxPoll = Math.max(st.maxPoll, Number(e.url.split('n=')[1] ?? '0'))
      return new Promise(resolve => setTimeout(() => resolve(res(200, '[]')), 100))
    }
    if (e.url.includes('inner/drain')) {
      return res(200, '{}')
    }
    if (e.url.includes('localhost/wait')) {
      const ask = parseWaitAsk(e.url)
      const deliver = () => {
        const a = asks.get(ask)
        if (a?.answer !== undefined) {
          return res(200, JSON.stringify({ remote: true, answer: a.answer, closed: true }))
        }
        return res(200, JSON.stringify({ remote: true, answer: null, closed: false }))
      }
      return new Promise(resolve => setTimeout(() => resolve(deliver()), 100))
    }
    const body: EventBody | undefined =
      e.init?.body !== undefined ? (JSON.parse(e.init.body) as EventBody) : undefined
    if (body !== undefined && body.kind === 'ask_opened') {
      const cmd = (body.input as { command?: string })?.command
      asks.set(body.ask as string, { answer: undefined, cmd })
      return res(200, JSON.stringify({ ok: true, remote: true, hold: true }))
    }
    return res(200, JSON.stringify({ ok: true }))
  })
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p1 = $.tool.check({ tool: 'Bash', input: { command: 'c1' } })
  const p2 = $.tool.check({ tool: 'Bash', input: { command: 'c2' } })
  await new Promise(r => setTimeout(() => r(undefined), 300))
  const byCmd = (c: string) => [...asks.entries()].find(([, v]) => v.cmd === c)![0]
  const a1 = byCmd('c1')
  const a2 = byCmd('c2')
  const before = st.maxPoll
  await new Promise(r => setTimeout(() => r(undefined), 3000))
  const pollsIn3s = st.maxPoll - before
  // The timer polls once per tick at most; two holds pumping /poll would have
  // replaced each other dozens of times in this window.
  expect(pollsIn3s).toBeLessThan(10)
  // Each hold settles from its own phone answer through its own /wait.
  asks.set(a2, { answer: { decision: 'deny' }, cmd: 'c2' })
  await expect(Promise.race([p2, new Promise(r => setTimeout(() => r('timeout'), 4000))])).resolves.toEqual({ decision: 'deny' })
  asks.set(a1, { answer: { decision: 'allow' }, cmd: 'c1' })
  await expect(Promise.race([p1, new Promise(r => setTimeout(() => r('timeout'), 4000))])).resolves.toEqual({ decision: 'allow' })
})

// A wrong-form device answer (an `answers` body for a permission ask) is a
// loss, never a re-wait: the fix must not loop `/wait` on the closed ask.
test('W1: a wrong-form answer resolves as a loss with a bounded wait count', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  await clock.settle()
  const waits = () => bridge.fetches.filter(f => f.url.includes('/wait')).length
  expect(waits()).toBe(1)
  bridge.answer(bridge.lastAsk()!, { answers: { q: 'y' } })
  await clock.advance(PARK_MS)
  await clock.advance(PARK_MS * 20)
  expect(waits()).toBe(1)
  expect(await p).toEqual({ decision: 'ask' })
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(1)
})

// An empty `answers` map holds nothing the engine can use, so it is a loss
// too: the question falls back to the engine's own dialog.
test('W1b: an empty answers map resolves the question as a loss', async ($, on) => {
  const { clock, bridge } = setup(on)
  let nextRan = false
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => {
    nextRan = true
    return { result: { answers: { q: 'engine' } } }
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.tool.call({ tool: 'AskUserQuestion', questions: QUESTION })
  await clock.settle()
  bridge.answer(bridge.lastAsk()!, { answers: {} })
  await clock.advance(PARK_MS)
  expect(await p).toEqual({ result: { answers: { q: 'engine' } } })
  expect(nextRan).toBe(true)
  expect(bridge.events.filter(b => b.kind === 'ask_closed')).toHaveLength(1)
})

// `session.end` awaits its `end` post before returning, so the daemon learns
// the end now instead of from its 40 s silence sweep.
test('N2: session.end awaits the end post before returning', async ($, on) => {
  installBoilerplate(on, { HOME: '/home/u' })
  let endSeen = false
  let releaseEnd: () => void = () => {}
  on('http.fetch', ($, e, next) => {
    const body: EventBody | undefined =
      e.init?.body !== undefined ? (JSON.parse(e.init.body) as EventBody) : undefined
    if (body !== undefined && body.kind === 'end') {
      endSeen = true
      return new Promise(resolve => {
        releaseEnd = () => resolve(res(200, JSON.stringify({ ok: true })))
      })
    }
    if (e.url.includes('/poll') || e.url.includes('/wait')) {
      return res(200, JSON.stringify({ remote: true, commands: [] }))
    }
    return res(200, JSON.stringify({ ok: true }))
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const p = $.session.end({ reason: 'other', sessionId: 'sid-1', resume: { id: 'sid-1' } })
  await new Promise(r => setTimeout(() => r(undefined), 100))
  expect(endSeen).toBe(true)
  let ended = false
  void p.then(() => {
    ended = true
  })
  // Flush microtasks: a `session.end` that did not await the post has already
  // resolved by now, so `ended` is true on the old `void postEvent` form.
  await new Promise(r => setTimeout(() => r(undefined), 0))
  expect(ended).toBe(false)
  releaseEnd()
  await p
  expect(ended).toBe(true)
})

// The note command runs on the call's own scope, and its envelope reaches
// the model as the result's context.
test('P1: the note command runs on the call and its envelope reaches the model', async ($, on) => {
  setup(on)
  toolBottom(on)
  const runs = installNoteCommand(on, {
    stdout: noteEnvelope(
      'clauth note: the active profile for this session switched from `cld0` to `kerry`.',
    ),
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const out = await $.tool.call(toolCall())

  expect(out.context).toEqual([
    'clauth note: the active profile for this session switched from `cld0` to `kerry`.',
  ])
  expect(runs).toHaveLength(1)
  expect(runs[0]!.argv).toEqual(['clauth', 'hook-profile-changed-note'])
  expect(runs[0]!.init?.timeoutMs).toBe(10_000)
  expect(JSON.parse(runs[0]!.init?.stdin ?? '')).toEqual({
    session_id: 'sid-1',
    hook_event_name: 'PostToolUse',
    tool_name: 'Bash',
  })
})

// The context-size note rides the same subcommand and envelope, so one run can
// carry both; its text must reach the model unchanged.
test('P2: the 600k context note reaches the model unchanged', async ($, on) => {
  setup(on)
  toolBottom(on)
  const note =
    'clauth: context window usage has exceeded 600k tokens. consider writing or updating a handoff prompt so a fresh session can take over.'
  installNoteCommand(on, { stdout: noteEnvelope(note) })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const out = await $.tool.call(toolCall())

  expect(out.context).toEqual([note])
})

// The whole cost being removed: the command is a subprocess, and the tool
// calls inside one cadence window must not each pay for one.
test('P3: tool calls in one cadence window share one subprocess', async ($, on) => {
  const { clock } = setup(on)
  toolBottom(on)
  const runs = installNoteCommand(on, { stdout: noteEnvelope('note') })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  for (let i = 0; i < 3; i += 1) await $.tool.call(toolCall())
  expect(runs).toHaveLength(1)

  await clock.advance(NOTE_CADENCE_MS - 1)
  await $.tool.call(toolCall())
  expect(runs).toHaveLength(1)

  await clock.advance(1)
  const out = await $.tool.call(toolCall())
  expect(runs).toHaveLength(2)
  expect(out.context).toEqual(['note'])
})

// The mod sits above whatever else answers the call: its note joins that
// context instead of replacing it, and the result passes through.
test('P4: the note joins the chain context, it does not replace it', async ($, on) => {
  setup(on)
  installNoteCommand(on, { stdout: noteEnvelope('note') })
  toolBottom(on, { value: { result: 'kept', context: ['beneath'] } })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const out = await $.tool.call(toolCall())

  expect(out.result).toBe('kept')
  expect(out.context).toEqual(['beneath', 'note'])
})

// The command is silent in the ordinary case, and a failure is silence too: a
// broken or missing `clauth` must never break the tool result it rides on.
test('P5: a silent, failing or unparseable command adds no context', async ($, on) => {
  const { clock } = setup(on)
  const answer: { stdout?: string; exitCode?: number } = { stdout: '' }
  const runs = installNoteCommand(on, answer)
  toolBottom(on, { value: { result: 'kept' } })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  const first = await $.tool.call(toolCall())
  expect(first.result).toBe('kept')
  expect(first.context).toBeUndefined()

  await clock.advance(NOTE_CADENCE_MS)
  answer.exitCode = 1
  const second = await $.tool.call(toolCall())
  expect(second.result).toBe('kept')
  expect(second.context).toBeUndefined()

  await clock.advance(NOTE_CADENCE_MS)
  answer.exitCode = 0
  answer.stdout = 'not json'
  const third = await $.tool.call(toolCall())
  expect(third.result).toBe('kept')
  expect(third.context).toBeUndefined()
  expect(runs).toHaveLength(3)
})

// A subagent's call carries its own scope, so the command's per-scope record
// lands on the subagent's, never the main thread's.
test('P6: a subagent call feeds the command its own agent scope', async ($, on) => {
  setup(on)
  toolBottom(on)
  const runs = installNoteCommand(on, { stdout: '' })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.tool.call(toolCall('a1'))

  expect(runs).toHaveLength(1)
  expect(JSON.parse(runs[0]!.init?.stdin ?? '')).toEqual({
    session_id: 'sid-1',
    hook_event_name: 'PostToolUse',
    tool_name: 'Bash',
    agent_id: 'a1',
  })
})

// A main-scope agent-spawn call is the one fire the headroom nudge computes
// on, and a skipped fire loses it for good, so the window never skips it; it
// also leaves the window where it stood.
test('P7: a main-scope agent spawn runs inside the window without taking it', async ($, on) => {
  const { clock } = setup(on)
  toolBottom(on)
  const runs = installNoteCommand(on, { stdout: '' })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.tool.call(toolCall())
  await clock.advance(1_000)
  await $.tool.call(spawnCall())

  expect(runs).toHaveLength(2)
  expect((JSON.parse(runs[1]!.init?.stdin ?? '') as { tool_name?: string }).tool_name).toBe('Agent')

  await clock.advance(NOTE_CADENCE_MS - 1_000)
  await $.tool.call(toolCall())
  expect(runs).toHaveLength(3)
})

// One window per scope: a subagent's calls never spend the main thread's
// window, and one subagent's never spend another's.
test('P8: the window is per scope, not per module', async ($, on) => {
  const { clock } = setup(on)
  toolBottom(on)
  const runs = installNoteCommand(on, { stdout: '' })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.tool.call(toolCall())
  await clock.advance(1_000)
  await $.tool.call(toolCall('a1'))
  expect(runs).toHaveLength(2)

  await clock.advance(1_000)
  await $.tool.call(toolCall())
  expect(runs).toHaveLength(2)
  await $.tool.call(toolCall('a2'))
  expect(runs).toHaveLength(3)
})

// The windows belong to a session: a fresh load starts with every window
// open, so its first call is checked.
test('P9: a session start opens every window', async ($, on) => {
  const { clock } = setup(on)
  toolBottom(on)
  const runs = installNoteCommand(on, { stdout: '' })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.tool.call(toolCall())
  await $.tool.call(toolCall('a1'))
  await clock.advance(1_000)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.tool.call(toolCall())
  await $.tool.call(toolCall('a1'))
  expect(runs).toHaveLength(4)
})

// A subagent's run ending drops its window entry: nothing else bounds the
// map but the sweep, and a stale entry could only withhold a run a later
// call owes.
test('P10: a subagent run ending releases its window entry', async ($, on) => {
  const { clock } = setup(on)
  toolBottom(on)
  const runs = installNoteCommand(on, { stdout: '' })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.tool.call(toolCall('a1'))
  await clock.advance(1_000)
  await $.turn.complete(agentEnd('a1'))
  await $.tool.call(toolCall('a1'))
  expect(runs).toHaveLength(2)
})

// Parallel tool calls settle together; the window is stamped before the run's
// first await, so a burst inside one window is still one process.
test('P11: a parallel burst inside one window runs once', async ($, on) => {
  setup(on)
  toolBottom(on)
  const runs = installNoteCommand(on, { stdout: '' })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await Promise.all([0, 1, 2, 3].map(() => $.tool.call(toolCall())))
  expect(runs).toHaveLength(1)
})

// A run the engine rejects (its 10 s bound, a missing `clauth`) is silence,
// and the call still settles with what the hooks beneath answered.
test('P12: a rejected run adds no context', async ($, on) => {
  setup(on)
  toolBottom(on, { value: { result: 'kept' } })
  on('process.run', async () => {
    throw new Error('spawn failed')
  })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const out = await $.tool.call(toolCall())
  expect(out.result).toBe('kept')
  expect(out.context).toBeUndefined()
})

// PostToolUse fired for an answered call alone: a refused or errored call
// carries no note, and leaves the window open for the next answered one.
test('P13: a refused or errored call runs nothing and spends no window', async ($, on) => {
  setup(on)
  const answer: { value: ToolCallResult } = { value: { deny: 'not here' } }
  toolBottom(on, answer)
  const runs = installNoteCommand(on, { stdout: noteEnvelope('note') })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  expect((await $.tool.call(toolCall())).deny).toBe('not here')
  answer.value = { isError: true, result: 'boom', text: 'boom' }
  expect((await $.tool.call(toolCall())).isError).toBe(true)
  expect(runs).toHaveLength(0)

  answer.value = { result: 'ok' }
  expect((await $.tool.call(toolCall())).context).toEqual(['note'])
  expect(runs).toHaveLength(1)
})

// An agent-spawn call skips the cadence only on the main scope: a subagent's
// spawn is its own scope's ordinary call, so its own window still holds it.
test('P14: a subagent agent-spawn call does not bypass its window', async ($, on) => {
  const { clock } = setup(on)
  toolBottom(on)
  const runs = installNoteCommand(on, { stdout: '' })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.tool.call(toolCall('a1'))
  await clock.advance(1_000)
  await $.tool.call(spawnCall('a1'))
  expect(runs).toHaveLength(1)
})

// A `/clear` ends the conversation and no `session.start` follows it, so the
// end opens the windows: the next conversation's first calls are checked.
test('P15: a session end opens every window', async ($, on) => {
  const { clock } = setup(on)
  toolBottom(on)
  const runs = installNoteCommand(on, { stdout: '' })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.tool.call(toolCall())
  await $.tool.call(toolCall('a1'))
  expect(runs).toHaveLength(2)
  await clock.advance(1_000)
  await $.session.end({ reason: 'clear', sessionId: 'sid-1', resume: { id: 'sid-1' } })
  await $.tool.call(toolCall())
  await $.tool.call(toolCall('a1'))
  expect(runs).toHaveLength(4)
})

// A fire that cannot name its session runs nothing, so it leaves the window
// open for the next call.
test('P16: a fire that cannot read its session id spends no window', async ($, on) => {
  const session = { down: false }
  setup(on, { HOME: '/home/u' }, true, session)
  toolBottom(on)
  const runs = installNoteCommand(on, { stdout: noteEnvelope('note') })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  session.down = true
  expect((await $.tool.call(toolCall())).context).toBeUndefined()
  expect(runs).toHaveLength(0)

  session.down = false
  expect((await $.tool.call(toolCall())).context).toEqual(['note'])
  expect(runs).toHaveLength(1)
})

test('Q1: a hook failing after next still answers what the hooks beneath did', async ($, on) => {
  on('clock.now', () => { throw new Error('clock down') })
  on('session.id', ($, e, next) => ({ value: 'sid-1' }))
  let bottomRuns = 0
  on('tool.call', ($, e, next) => {
    bottomRuns += 1
    return { result: 'kept' }
  })
  const runs = installNoteCommand(on, { stdout: '' })
  const out = await $.tool.call(toolCall())
  expect(out.result).toBe('kept')
  expect(out.context).toBeUndefined()
  expect(runs).toHaveLength(0)
  expect(bottomRuns).toBe(1)
})

// A plugin above the mod's hooks, logging how each link beneath it settled.
const TRACER: Plugin = {
  name: 'tracer',
  tier: 'prepend',
  register(on) {
    on('tool.call', async ($, e, next) => {
      const settled = await next(e)
      for (const link of next.trace) await $.ui.log(`${link.plugin}: ${link.outcome}`)
      return settled
    })
  },
}

// Without its own `.catch` a failure after `next` is a failed hook, which the
// engine records against the plugin; the result stands either way.
test('Q2: a failure after next lands in the note hook own catch', { plugins: [TRACER] }, async ($, on) => {
  on('clock.now', () => { throw new Error('clock down') })
  on('session.id', ($, e, next) => ({ value: 'sid-1' }))
  toolBottom(on, { value: { result: 'kept' } })
  const lines = installSkipLog(on)
  installNoteCommand(on, { stdout: '' })
  await $.tool.call(toolCall())
  expect(lines).toContain('clauth: caught')
})

// --- an Edit ask's start line (group L) ---

// How long the mod lets the pre-edit read run before the ask opens without it.
const START_LINE_READ_BOUND_MS = 1000

const EDIT_PATH = '/w/f.txt'

function editInput(oldString: unknown, replaceAll?: unknown): Record<string, unknown> {
  return {
    file_path: EDIT_PATH,
    old_string: oldString,
    new_string: 'n',
    ...(replaceAll !== undefined ? { replace_all: replaceAll } : {}),
  }
}

// The file as `$.fs.read` finds it, with every read recorded: `body` is a text,
// an Error the read rejects with, or a promise the test settles itself.
function installDisk(on: On) {
  const disk = {
    body: '' as string | Error | Promise<string>,
    reads: [] as { path: string; as: string }[],
  }
  on('fs.read', async ($, e, next) => {
    disk.reads.push({ path: e.path, as: e.as })
    const body = disk.body
    if (body instanceof Error) throw body
    return { value: await body }
  })
  return disk
}

function deferred<T>() {
  let resolve: (value: T) => void = () => {}
  const promise = new Promise<T>(r => {
    resolve = r
  })
  return { promise, resolve }
}

function opened(events: EventBody[]): EventBody[] {
  return events.filter(b => b.kind === 'ask_opened')
}

test('L1: the posted line is the 1-based line of the match in the bytes read', async ($, on) => {
  const { bridge } = setup(on, undefined, false)
  on('tool.check', ($, e, next) => ASK)
  const disk = installDisk(on)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const cases: [string, string, string, unknown, number | null][] = [
    ['first line', 'alpha\nbeta\ngamma\n', 'alpha', undefined, 1],
    ['last line', 'alpha\nbeta\ngamma\n', 'gamma', undefined, 3],
    ['no final newline', 'alpha\nbeta\ngamma', 'gamma', undefined, 3],
    ['past empty lines', 'a\n\n\nb\n', 'b', undefined, 4],
    ['many lines in old_string', 'a\nb\nc\nd\n', 'b\nc', undefined, 2],
    ['old_string opening on a newline', 'a\nb\n', '\nb', undefined, 1],
    ['mid-line', 'one\nsay alpha now\n', 'alpha', undefined, 2],
    ['after non-ascii text', 'é😀\nb\n', 'b', undefined, 2],
    ['crlf', 'one\r\ntwo\r\nthree\r\n', 'three', undefined, 3],
    ['crlf in old_string', 'one\r\ntwo\r\nthree\r\n', 'two\r\nthree', undefined, null],
    ['lf old_string on a crlf file', 'one\r\ntwo\r\nthree\r\n', 'two\nthree', undefined, 2],
    ['lf old_string twice on a crlf file', 'a\r\nb\r\na\r\nb\r\n', 'a\nb', undefined, null],
    ['both endings, first form first', 'a\r\nb\r\nX\na\nb\n', 'a\nb', true, 1],
    ['a folded overlap', 'x\r\nx\nx\n', 'x\nx', undefined, null],
    ['mixed endings inside one match', 'a\r\nb\nc\n', 'a\nb\nc', undefined, 1],
    ['three lines on a crlf file', 'a\r\nb\r\nc\r\nd\r\n', 'b\nc\nd', undefined, 2],
    ['a utf-16 file read as utf-8', '��\nN\r\0\n\0x\0\r\0\n\0', 'x', undefined, null],
    ['a utf-16 file with no nul', '��\nA上A\nN', '上', undefined, null],
    ['a nul in a utf-8 file', 'a\0b\nc\n', 'c', undefined, 2],
    ['one replacement character opens the file', '�a\nb\n', 'b', undefined, 2],
    ['mixed endings', 'one\ntwo\r\nthree\nfour\r\n', 'four', undefined, 4],
    ['a lone cr ends no line', 'a\rb\nc\n', 'c', undefined, 2],
    ['replace_all, one match', 'x\nA\n', 'A', true, 2],
    ['replace_all, several: the first', 'x\nA\ny\nA\n', 'A', true, 2],
    ['replace_all, overlapping: the first', 'q\nbabab\n', 'bab', true, 2],
    ['two matches, no replace_all', 'x\nA\ny\nA\n', 'A', undefined, null],
    ['two matches, replace_all false', 'x\nA\ny\nA\n', 'A', false, null],
    ['two matches, replace_all not a boolean', 'x\nA\ny\nA\n', 'A', 'true', null],
    ['overlapping matches, no replace_all', 'q\nbabab\n', 'bab', undefined, null],
    ['overlapping at the start', 'aaa\n', 'aa', undefined, null],
    ['not found', 'alpha\n', 'zeta', undefined, null],
  ]
  for (const [name, text, oldString, replaceAll, line] of cases) {
    disk.body = text
    await $.tool.check({ tool: 'Edit', input: editInput(oldString, replaceAll) } as never)
    expect([name, opened(bridge.events).at(-1)!.start_line]).toEqual([name, line])
  }
  expect(opened(bridge.events)).toHaveLength(cases.length)
  expect(disk.reads[0]).toEqual({ path: EDIT_PATH, as: 'text' })
})

test('L2: a failed read posts null and the ask opens and answers as before', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  const disk = installDisk(on)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const failures = [
    new Error('$.fs.read failed: ENOENT'),
    new Error('$.fs.read: refused: the file is over the 4194304-byte limit'),
  ]
  for (const failure of failures) {
    disk.body = failure
    const p = $.tool.check({ tool: 'Edit', input: editInput('alpha') } as never)
    await clock.settle()
    expect(opened(bridge.events).at(-1)!.start_line).toBeNull()
    bridge.answer(bridge.lastAsk()!, { decision: 'allow' })
    await clock.advance(PARK_MS)
    expect(await p).toEqual({ decision: 'allow' })
  }
  expect(opened(bridge.events)).toHaveLength(failures.length)
})

test('L3: a file changed between validation and the read posts null, and the ask holds', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  const disk = installDisk(on)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const changed = ['someone rewrote the file\n', 'alpha\nalpha\n', '']
  for (const text of changed) {
    disk.body = text
    const p = $.tool.check({ tool: 'Edit', input: editInput('alpha') } as never)
    await clock.settle()
    expect(opened(bridge.events).at(-1)!.start_line).toBeNull()
    bridge.answer(bridge.lastAsk()!, { decision: 'deny' })
    await clock.advance(PARK_MS)
    expect(await p).toEqual({ decision: 'deny' })
  }
})

test('L4: an Edit with no usable field posts null and reads nothing', async ($, on) => {
  const { bridge } = setup(on, undefined, false)
  on('tool.check', ($, e, next) => ASK)
  const disk = installDisk(on)
  disk.body = 'alpha\n'
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const inputs: unknown[] = [
    {},
    { file_path: EDIT_PATH },
    { old_string: 'alpha' },
    { file_path: 7, old_string: 'alpha' },
    { file_path: EDIT_PATH, old_string: 7 },
    { file_path: EDIT_PATH, old_string: null },
    { file_path: EDIT_PATH, old_string: '' },
    null,
  ]
  for (const input of inputs) {
    await $.tool.check({ tool: 'Edit', input } as never)
    expect(opened(bridge.events).at(-1)!.start_line).toBeNull()
  }
  expect(opened(bridge.events)).toHaveLength(inputs.length)
  expect(disk.reads).toEqual([])
})

test('L5: no tool but Edit reads a file or posts a line', async ($, on) => {
  const { clock, bridge } = setup(on, undefined, false)
  on('tool.check', ($, e, next) => ASK)
  on('tool.call', { tool: 'AskUserQuestion' }, ($, e, next) => ({ result: 'dialog' }))
  const disk = installDisk(on)
  disk.body = 'alpha\n'
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  await $.tool.check({ tool: 'Bash', input: { command: 'ls', ...editInput('alpha') } } as never)
  await $.tool.check({ tool: 'Write', input: { ...editInput('alpha'), content: 'x' } } as never)
  await $.tool.check({ tool: 'Read', input: { file_path: EDIT_PATH } })
  await $.tool.call({
    tool: 'AskUserQuestion',
    questions: [{ question: 'q?', header: 'h', options: [], multiSelect: false }],
  } as never)
  await clock.settle()
  const asks = opened(bridge.events)
  expect([...new Set(asks.map(b => b.tool))]).toEqual(['Bash', 'Write', 'Read', 'AskUserQuestion'])
  expect(asks.filter(b => 'start_line' in b)).toEqual([])
  expect(disk.reads).toEqual([])
})

test('L6: a check that opens no ask reads no file', async ($, on) => {
  const { bridge } = setup(on)
  on('tool.check', ($, e, next) => ({ decision: 'allow', reason: 'rule', rule: 'Edit' }))
  const disk = installDisk(on)
  disk.body = 'alpha\n'
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  await $.tool.check({ tool: 'Edit', input: editInput('alpha') } as never)
  expect(disk.reads).toEqual([])
  expect(opened(bridge.events)).toHaveLength(0)
})

test('L6b: a non-interactive session reads no file for an Edit ask', async ($, on) => {
  const { bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  const disk = installDisk(on)
  disk.body = 'alpha\n'
  await $.session.start({ cwd: '/w', surface: null, isInteractive: false })
  await $.tool.check({ tool: 'Edit', input: editInput('alpha') } as never)
  expect(disk.reads).toEqual([])
  expect(opened(bridge.events)).toHaveLength(0)
})

test('L7: a read that never settles gives up at its bound, and the ask opens with null', async ($, on) => {
  const { clock, bridge } = setup(on)
  on('tool.check', ($, e, next) => ASK)
  const disk = installDisk(on)
  disk.body = new Promise<string>(() => {})
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  const p = $.tool.check({ tool: 'Edit', input: editInput('alpha') } as never)
  await clock.advance(START_LINE_READ_BOUND_MS - 1)
  expect(opened(bridge.events)).toHaveLength(0)
  await clock.advance(1)
  await clock.settle()
  expect(opened(bridge.events).map(b => b.start_line)).toEqual([null])
  bridge.answer(bridge.lastAsk()!, { decision: 'allow' })
  await clock.advance(PARK_MS)
  expect(await p).toEqual({ decision: 'allow' })
})

test('L8: asks post in check order, however long an earlier ask reads', async ($, on) => {
  const { clock, bridge } = setup(on, undefined, false)
  on('tool.check', ($, e, next) => ASK)
  const slow = deferred<string>()
  const disk = installDisk(on)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })

  disk.body = slow.promise
  const first = $.tool.check({ tool: 'Edit', input: editInput('slow') } as never)
  await clock.settle()
  const second = $.tool.check({ tool: 'Bash', input: { command: 'ls' } })
  disk.body = 'x\nfast\n'
  const third = $.tool.check({ tool: 'Edit', input: editInput('fast') } as never)
  await clock.settle()
  // Neither later ask's post passes the read still running ahead of it.
  expect(opened(bridge.events)).toHaveLength(0)

  slow.resolve('a\nb\nslow\n')
  await Promise.all([first, second, third])
  const asks = opened(bridge.events)
  expect(asks.map(b => [b.tool, b.start_line])).toEqual([
    ['Edit', 3],
    ['Bash', undefined],
    ['Edit', 2],
  ])
  const seqs = asks.map(b => b.seq as number)
  expect(seqs).toEqual([...seqs].sort((a, b) => a - b))
})

// --- stopping a subagent from the phone (group ST) ---

// The stop receipts the mod posted, in post order, as the daemon reads them.
function stopReceipts(bridge: { events: EventBody[] }) {
  return bridge.events
    .filter(e => e.kind === 'stop_receipt')
    .map(({ seq: _seq, kind: _kind, ...rest }) => rest)
}

// Answers the mod's TaskStop calls with what `answer` gives each id, recording
// every call the mod makes.
function installTaskStop(on: On, answer: (id: string) => ToolCallResult | Promise<ToolCallResult>) {
  const calls: unknown[] = []
  on('tool.call', ($, e) => {
    const { tool, task_id: id } = e as unknown as { tool: string; task_id: string }
    calls.push({ tool, task_id: id })
    return answer(id)
  })
  return calls
}

// TaskStop's two answers as Claude Code 2.1.341 gave them.
const taskStopped = (id: string): ToolCallResult => ({
  result: { message: `Successfully stopped task: ${id} (look)`, task_id: id, task_type: 'local_agent', command: 'look' },
})
const taskUnknown = (id: string): ToolCallResult => ({
  result: `Error: No task found with ID: ${id}`,
  text: `<tool_use_error>No task found with ID: ${id}</tool_use_error>`,
  isError: true,
})

test('ST1: a phone stop ends one subagent with TaskStop, background or nested, and posts its receipt', async ($, on) => {
  const { clock, bridge } = setup(on)
  const calls = installTaskStop(on, taskStopped)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'look', turnId: 't1', agentId: 'outer' })
  await $.turn.start({ text: 'look', turnId: 't2', agentId: 'inner' })
  bridge.poll.commands = [
    { kind: 'stop_agent', stop: 's1', agent: 'inner' },
    { kind: 'stop_agent', stop: 's2', agent: 'outer' },
  ]
  await clock.advance(PARK_MS)
  await clock.settle()
  expect(calls).toEqual([
    { tool: 'TaskStop', task_id: 'inner' },
    { tool: 'TaskStop', task_id: 'outer' },
  ])
  expect(stopReceipts(bridge)).toEqual([
    { session: 'sid-1', stop: 's1', state: 'stopped' },
    { session: 'sid-1', stop: 's2', state: 'stopped' },
  ])
})

test('ST2: a stop of a subagent that already ended posts not_found; one TaskStop cannot name while its turn is open posts nothing', async ($, on) => {
  const { clock, bridge } = setup(on)
  installTaskStop(on, taskUnknown)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'look', turnId: 't1', agentId: 'forked' })
  bridge.poll.commands = [
    { kind: 'stop_agent', stop: 's1', agent: 'ended' },
    { kind: 'stop_agent', stop: 's2', agent: 'forked' },
  ]
  await clock.advance(PARK_MS)
  await clock.settle()
  expect(stopReceipts(bridge)).toEqual([{ session: 'sid-1', stop: 's1', state: 'not_found' }])
})

test('ST3: a TaskStop that was refused, failed or answered for another task claims nothing', async ($, on) => {
  const { clock, bridge } = setup(on)
  const answers: Record<string, () => ToolCallResult> = {
    denied: () => ({ deny: 'not here' }) as ToolCallResult,
    thrown: () => {
      throw new Error('engine gone')
    },
    odd: () => ({ result: 'Error: something else', text: 'something else', isError: true }),
    other: () => taskStopped('another'),
  }
  const calls = installTaskStop(on, id => answers[id]!())
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = Object.keys(answers).map(agent => ({ kind: 'stop_agent', stop: `s-${agent}`, agent }))
  await clock.advance(PARK_MS)
  await clock.settle()
  expect(calls).toHaveLength(4)
  expect(stopReceipts(bridge)).toEqual([])
})

test('ST4: a TaskStop that hangs holds up neither the poll nor the prompt behind it', async ($, on) => {
  const { clock, bridge } = setup(on)
  const submissions: string[] = []
  on('prompt.submit', ($, e, next) => {
    submissions.push(e.text)
    return { text: e.text }
  })
  let release: (value: ToolCallResult) => void = () => {}
  installTaskStop(on, () => new Promise<ToolCallResult>(resolve => {
    release = resolve
  }))
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'stop_agent', stop: 's1', agent: 'a1' }]
  await clock.advance(PARK_MS)
  bridge.poll.commands = [{ kind: 'prompt', text: 'next' }]
  await clock.advance(PARK_MS)
  await clock.advance(PARK_MS)
  expect(submissions).toEqual(['next'])
  expect(stopReceipts(bridge)).toEqual([])
  release(taskStopped('a1'))
  await clock.settle()
  expect(stopReceipts(bridge)).toEqual([{ session: 'sid-1', stop: 's1', state: 'stopped' }])
})

test('ST5: a stop command naming no stop or no run does nothing, and an unknown kind is skipped', async ($, on) => {
  const { clock, bridge } = setup(on)
  const calls = installTaskStop(on, taskStopped)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [
    { kind: 'stop_agent', agent: 'a1' },
    { kind: 'stop_agent', stop: 's1' },
    { kind: 'stop_agent', stop: 's2', agent: 7 },
    { kind: 'stop_everything', stop: 's3', agent: 'a1' },
    { kind: 'stop_agent', stop: 's4', agent: 'a4' },
  ]
  await clock.advance(PARK_MS)
  await clock.settle()
  expect(calls).toEqual([{ tool: 'TaskStop', task_id: 'a4' }])
  expect(stopReceipts(bridge)).toEqual([{ session: 'sid-1', stop: 's4', state: 'stopped' }])
})

test('ST6: an aborted subagent turn says so on its end, an answered one does not', async ($, on) => {
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.turn.complete({ ...agentEnd('a1'), reason: 'aborted' as 'answer', isAborted: true })
  await $.turn.complete(agentEnd('a2'))
  await clock.settle()
  expect(turnPosts(bridge)).toEqual([
    { session: 'sid-1', kind: 'agent_turn', agent_id: 'a1', state: 'end', turn: 't-a1', aborted: true },
    { session: 'sid-1', kind: 'agent_turn', agent_id: 'a2', state: 'end', turn: 't-a2' },
  ])
})

// --- under the organization's policy plugin (group S) ---

// Where Claude Code seats `cc-plugin-sec-default` the session tells the
// person of every hook of theirs it passes over. A session raising a turn's
// worth of events (rows at every door, a tool call and its PostToolUse, a
// subagent's call, stop and end) must pass over none of the mod's.
test('S1: no hook of the mod is passed over by the policy plugin', { plugins: [POLICY] }, async ($, on) => {
  const { clock, bridge } = setup(on)
  toolBottom(on)
  classicBottoms(on)
  installNoteCommand(on, { stdout: '' })
  const skipped = installSkipLog(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.session.append(appendRow('u1'))
  await $.session.append(reservedRow('attachment', 'r1'))
  await $.session.append(reservedRow('hook-context', 'r2'))
  await $.session.append(reservedRow('compaction', 'r3'))
  await $.session.append(reservedRow('tool-message', 'r4'))
  await $.session.append(reservedRow('note', 'r5'))
  await $.tool.call(toolCall())
  await $.classic.PostToolUse({ tool_name: 'Bash', tool_input: { command: 'ls' }, tool_response: 'ok', tool_use_id: 'tu-1' })
  await $.tool.call(toolCall('a1'))
  await $.classic.SubagentStop(subagentStop('a1'))
  await $.turn.complete(agentEnd('a1'))
  await clock.settle()

  expect(skipped).toEqual([])
  // The rows the policy plugin keeps to itself post no wake; the next row
  // the mod sees wakes the daemon's tail for them.
  expect(bridge.events.filter(b => b.kind === 'append').map(b => b.uuid)).toEqual(['u1'])
})

// The note is what the classic hook carried; with the policy plugin seated it
// must still reach the model, on the tool call itself.
test('S2: under the policy plugin the note still reaches the model', { plugins: [POLICY] }, async ($, on) => {
  setup(on)
  toolBottom(on)
  classicBottoms(on)
  const runs = installNoteCommand(on, { stdout: noteEnvelope('note') })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  const out = await $.tool.call(spawnCall())
  await $.classic.PostToolUse({ tool_name: 'Agent', tool_input: {}, tool_response: 'ok', tool_use_id: 'tu-1' })

  expect(out.context).toEqual(['note'])
  expect(runs).toHaveLength(1)
})

// A subagent's stop released its window through a classic hook; with the
// policy plugin seated the release must still happen.
test('S3: under the policy plugin a subagent run ending releases its window', { plugins: [POLICY] }, async ($, on) => {
  const { clock } = setup(on)
  toolBottom(on)
  classicBottoms(on)
  const runs = installNoteCommand(on, { stdout: '' })
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await $.tool.call(toolCall('a1'))
  await clock.advance(1_000)
  await $.classic.SubagentStop(subagentStop('a1'))
  await $.turn.complete(agentEnd('a1'))
  await $.tool.call(toolCall('a1'))
  expect(runs).toHaveLength(2)
})

// --- prompts carrying uploaded files (group PF) ---

const UPLOADS = '/home/u/.clauth/files'
const FILE_A = `${UPLOADS}/0123456789abcdef0123456789abcdef/notes.txt`
const FILE_B = `${UPLOADS}/fedcba9876543210fedcba9876543210/photo.jpg`

// The files on disk as `$.fs.exists` finds them; `refuse` makes the look
// reject, as the engine does for a path it refuses.
function installFiles(on: On, present: Set<string>, refuse = { on: false }): string[] {
  const looks: string[] = []
  on('fs.exists', ($, e) => {
    looks.push(e.path)
    if (refuse.on) throw new Error('$.fs.exists: refused')
    return { value: present.has(e.path) }
  })
  return looks
}

// Every permission dialog the engine would draw, each settled as a deny.
function recordDialogs(on: On): unknown[] {
  const dialogs: unknown[] = []
  on('classic.PermissionRequest', ($, e, next) => {
    dialogs.push(e.tool_name)
    return { decision: { behavior: 'deny' as const, message: 'no' } }
  })
  return dialogs
}

// Long enough for the poll loop's next tick and the bridge's park to answer.
async function pollRound(clock: { advance: (ms: number) => Promise<void> }) {
  await clock.advance(PARK_MS)
  await clock.advance(PARK_MS)
}

for (const agentId of [undefined, 'agent-1']) {
  const scope = agentId === undefined ? 'the main loop' : 'a subagent'
  test(`PF1: a Read of exactly a file a phone prompt carried runs in ${scope} with no dialog and no phone ask`, async ($, on) => {
    const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
    on('tool.check', ($, e, next) => ASK)
    const dialogs = recordDialogs(on)
    toolBottom(on)
    installNoteCommand(on, { stdout: '' })
    installFiles(on, new Set([FILE_A]))
    await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
    bridge.poll.files = [FILE_A]
    await pollRound(clock)
    const scoped = agentId === undefined ? {} : { agentId }
    const reads = [
      { file_path: FILE_A },
      { file_path: FILE_A, offset: 10, limit: 5 },
      { file_path: FILE_A, pages: '1-2' },
    ]
    for (const [n, input] of reads.entries()) {
      expect(await $.tool.call({ tool: 'Read', ...input, ...scoped, tool_use_id: `tu-${n}` })).toEqual({ result: 'ok' })
    }
    expect(dialogs).toEqual([])
    expect(bridge.events.filter(b => b.kind === 'ask_opened')).toHaveLength(0)
  })
}

test('PF2: the poll answer carrying a prompt with files lets its Read run before the prompt is submitted', async ($, on) => {
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
  on('tool.check', ($, e, next) => ASK)
  installFiles(on, new Set([FILE_A]))
  // The submit is held open while the check runs, and no later poll answer
  // lands meanwhile: only the answer that carried the prompt listed the file.
  let release = (): void => {}
  const held = new Promise<void>(resolve => {
    release = resolve
  })
  const submitted: string[] = []
  on('prompt.submit', async ($, e, next) => {
    submitted.push(e.text)
    await held
    return { text: e.text }
  })
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  bridge.poll.files = [FILE_A]
  bridge.poll.commands = [{ kind: 'prompt', text: `look\n\nAttached file: ${FILE_A}`, prompt: 'p1', files: [FILE_A] }]
  await clock.advance(PARK_MS)
  bridge.poll.fail = 'error'
  await clock.settle()
  expect(submitted).toEqual([`look\n\nAttached file: ${FILE_A}`])
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual({ decision: 'allow' })
  release()
  await clock.settle()
  expect(promptReports(bridge)).toEqual([{ prompt: 'p1', state: 'delivered' }])
})

test('PF3: a listed file keeps the engine deny, a deny rule included, and the engine allow, each verbatim', async ($, on) => {
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
  const engine = { verdict: { decision: 'deny', reason: 'denied by rule', rule: 'Read(~/.clauth/files/**)' } as object }
  on('tool.check', ($, e, next) => engine.verdict as never)
  installFiles(on, new Set([FILE_A]))
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  bridge.poll.files = [FILE_A]
  await pollRound(clock)
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual({
    decision: 'deny',
    reason: 'denied by rule',
    rule: 'Read(~/.clauth/files/**)',
  })
  engine.verdict = { decision: 'allow', reason: 'allowed by rule', rule: 'Read' }
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual({
    decision: 'allow',
    reason: 'allowed by rule',
    rule: 'Read',
  })
  // The engine's ask is the one answer the listed file turns.
  engine.verdict = ASK
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual({ decision: 'allow' })
  expect(bridge.events.filter(b => b.kind === 'ask_opened')).toHaveLength(0)
})

test('PF4: every other check keeps the engine answer: another file, another spelling, another tool, a file never sent', async ($, on) => {
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
  on('tool.check', ($, e, next) => ASK)
  const dir = FILE_A.slice(0, FILE_A.lastIndexOf('/'))
  installFiles(on, new Set([FILE_A, `${dir}/other.txt`, `${dir}/NOTES.txt`, '/etc/hosts']))
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  bridge.poll.files = [FILE_A]
  await pollRound(clock)
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual({ decision: 'allow' })
  const others: Array<{ tool: string; input: Record<string, unknown> }> = [
    { tool: 'Read', input: { file_path: `${dir}/other.txt` } },
    { tool: 'Read', input: { file_path: `${dir}/./notes.txt` } },
    { tool: 'Read', input: { file_path: `${dir}/x/../notes.txt` } },
    { tool: 'Read', input: { file_path: `${dir}//notes.txt` } },
    { tool: 'Read', input: { file_path: `${FILE_A}/../other.txt` } },
    { tool: 'Read', input: { file_path: `${dir}/NOTES.txt` } },
    { tool: 'Read', input: { file_path: FILE_A.slice('/home/u/'.length) } },
    { tool: 'Read', input: { file_path: '/etc/hosts' } },
    { tool: 'Write', input: { file_path: FILE_A, content: 'x' } },
    { tool: 'Edit', input: { file_path: FILE_A, old_string: 'a', new_string: 'b' } },
    { tool: 'Bash', input: { command: `cat ${FILE_A}` } },
    { tool: 'Grep', input: { pattern: 'x', path: FILE_A } },
  ]
  for (const check of others) {
    expect([check, await $.tool.check(check)]).toEqual([check, ASK])
  }
  expect(bridge.events.filter(b => b.kind === 'ask_opened')).toHaveLength(others.length)
})

test('PF5: the same path in another conversation of the same process keeps the engine answer', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false, session)
  on('tool.check', ($, e, next) => ASK)
  installFiles(on, new Set([FILE_A]))
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  bridge.poll.files = [FILE_A]
  await pollRound(clock)
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual({ decision: 'allow' })
  // The engine's id moves on before any end reaches the mod.
  session.id = 'sid-2'
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual(ASK)
  session.id = 'sid-1'
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual({ decision: 'allow' })
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual(ASK)
})

test('PF6: a listed file that is gone, or that the engine will not look at, keeps the engine answer', async ($, on) => {
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
  on('tool.check', ($, e, next) => ASK)
  const present = new Set([FILE_A])
  const refuse = { on: false }
  installFiles(on, present, refuse)
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  bridge.poll.files = [FILE_A]
  await pollRound(clock)
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual({ decision: 'allow' })
  refuse.on = true
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual(ASK)
  refuse.on = false
  present.delete(FILE_A)
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual(ASK)
})

test('PF7: a fresh load lets the engine decide until a poll answer lists the file, and keeps the list until another replaces it', async ($, on) => {
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
  on('tool.check', ($, e, next) => ASK)
  installFiles(on, new Set([FILE_A]))
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  await pollRound(clock)
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual(ASK)
  bridge.poll.files = [FILE_A]
  await pollRound(clock)
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual({ decision: 'allow' })
  bridge.poll.files = null
  await pollRound(clock)
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual({ decision: 'allow' })
  // An answer listing none, as a restarted daemon's first poll, replaces the
  // list with none.
  bridge.poll.files = []
  await pollRound(clock)
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual(ASK)
  bridge.poll.files = [FILE_A]
  await pollRound(clock)
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual({ decision: 'allow' })
  bridge.poll.files = [FILE_B]
  await pollRound(clock)
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual(ASK)
  bridge.poll.files = [FILE_A, 7]
  await pollRound(clock)
  expect(await $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })).toEqual(ASK)
})

test('PF8: a prompt whose file is gone when its turn comes drops whole as file_not_found, and the next one still goes', async ($, on) => {
  const { clock, bridge } = setup(on)
  const present = new Set([FILE_A, FILE_B])
  const looks = installFiles(on, present)
  const submissions: string[] = []
  on('prompt.submit', ($, e, next) => {
    submissions.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  await $.turn.start({ text: 'x', turnId: 't1' })
  bridge.poll.commands = [
    { kind: 'prompt', text: 'both', prompt: 'p1', files: [FILE_A, FILE_B] },
    { kind: 'prompt', text: 'plain', prompt: 'p2' },
    { kind: 'prompt', text: 'one', prompt: 'p3', files: [FILE_A] },
  ]
  await pollRound(clock)
  expect(submissions).toEqual([])
  present.delete(FILE_B)
  await $.turn.complete({ reason: 'answer', answer: '', durationMs: 1, isAborted: false, turnId: 't1' })
  expect(submissions).toEqual(['plain'])
  await turn($, 't2')
  await clock.settle()
  expect(submissions).toEqual(['plain', 'one'])
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'dropped', reason: 'file_not_found' },
    { prompt: 'p2', state: 'delivered' },
    { prompt: 'p3', state: 'delivered' },
  ])
  expect(looks).toEqual([FILE_A, FILE_B, FILE_A])
})

test('PF9: a file the engine will not look at does not hold its prompt back, while an absent one drops it', async ($, on) => {
  const { clock, bridge } = setup(on)
  const refuse = { on: true }
  installFiles(on, new Set(), refuse)
  const submissions: string[] = []
  on('prompt.submit', ($, e, next) => {
    submissions.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [
    { kind: 'prompt', text: 'refused look', prompt: 'p1', files: [FILE_A] },
    { kind: 'prompt', text: 'absent', prompt: 'p2', files: [FILE_A] },
  ]
  await pollRound(clock)
  expect(submissions).toEqual(['refused look'])
  refuse.on = false
  await turn($, 't1')
  await clock.settle()
  expect(submissions).toEqual(['refused look'])
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'delivered' },
    { prompt: 'p2', state: 'dropped', reason: 'file_not_found' },
  ])
})

test('PF10: a fresh load checks the stored queue\'s files at their turn, and drops an entry whose files do not read', async ($, on) => {
  seedPrompts(on, [
    { text: 'gone', id: 'p1', tries: 0, files: [FILE_B] },
    { text: 'bent', id: 'p2', tries: 0, files: 'x' },
    { text: 'kept', id: 'p3', tries: 0, files: [FILE_A] },
  ])
  const { clock, bridge } = setup(on)
  installFiles(on, new Set([FILE_A]))
  const submissions: string[] = []
  on('prompt.submit', ($, e, next) => {
    submissions.push(e.text)
    return { text: e.text }
  })
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  await turn($, 't1')
  await clock.settle()
  expect(submissions).toEqual(['kept'])
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'dropped', reason: 'file_not_found' },
    { prompt: 'p3', state: 'delivered' },
  ])
})

test('PF11: a poll the daemon does not answer clears the file grants until a poll answer lists them again', async ($, on) => {
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
  on('tool.check', ($, e, next) => ASK)
  installFiles(on, new Set([FILE_A]))
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  bridge.poll.files = [FILE_A]
  await pollRound(clock)
  const check = () => $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })
  const polls = () => bridge.fetches.filter(f => f.url.includes('/poll?')).length
  const allow = { decision: 'allow' }
  expect(await check()).toEqual(allow)
  for (const failure of ['reject', 'error'] as const) {
    bridge.poll.fail = failure
    const before = polls()
    // Past a poll already in flight and the backoff after the first failure.
    for (let i = 0; i < 4; i++) await clock.advance(PARK_MS)
    await clock.settle()
    expect(polls()).toBeGreaterThan(before)
    expect(await check()).toEqual(ASK)
    bridge.poll.fail = null
    bridge.poll.files = [FILE_A]
    for (let i = 0; i < 7; i++) await clock.advance(PARK_MS)
    await clock.settle()
    expect(await check()).toEqual(allow)
  }
})

test('PF12: a 503 refusal counts as an answer and keeps the file grants', async ($, on) => {
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
  on('tool.check', ($, e, next) => ASK)
  installFiles(on, new Set([FILE_A]))
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  bridge.poll.files = [FILE_A]
  await pollRound(clock)
  const check = () => $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })
  const polls = () => bridge.fetches.filter(f => f.url.includes('/poll?')).length
  expect(await check()).toEqual({ decision: 'allow' })
  bridge.poll.fail = 'busy'
  const before = polls()
  for (let i = 0; i < 10 && polls() === before; i++) await clock.advance(PARK_MS)
  expect(polls()).toBeGreaterThan(before)
  await clock.settle()
  expect(await check()).toEqual({ decision: 'allow' })
})

test('PF13: a malformed poll answer clears the file grants until a poll answer lists them again', async ($, on) => {
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, false)
  on('tool.check', ($, e, next) => ASK)
  installFiles(on, new Set([FILE_A]))
  await $.session.start({ cwd: '/w', surface: 'terminal', isInteractive: true })
  bridge.poll.files = [FILE_A]
  await pollRound(clock)
  const check = () => $.tool.check({ tool: 'Read', input: { file_path: FILE_A } })
  const polls = () => bridge.fetches.filter(f => f.url.includes('/poll?')).length
  const allow = { decision: 'allow' }
  expect(await check()).toEqual(allow)
  for (const failure of ['not json', 'null', 'number', 'array', 'bad commands', 'bad remote'] as const) {
    bridge.poll.fail = failure
    const before = polls()
    // Past a poll already in flight and the backoff after the first failure.
    for (let i = 0; i < 4; i++) await clock.advance(PARK_MS)
    await clock.settle()
    expect(polls()).toBeGreaterThan(before)
    expect(await check()).toEqual(ASK)
    bridge.poll.fail = null
    bridge.poll.files = [FILE_A]
    for (let i = 0; i < 7; i++) await clock.advance(PARK_MS)
    await clock.settle()
    expect(await check()).toEqual(allow)
  }
})

test('PF14: the poll fetch times out just past the daemon park', async ($, on) => {
  const { clock, bridge } = setup(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  await pollRound(clock)
  const polls = bridge.fetches.filter(f => f.url.includes('/poll?'))
  expect(polls.length).toBeGreaterThan(0)
  for (const f of polls) expect(f.init?.timeoutMs).toBe(22_000)
})

// --- record link (group RD) ---

// A phone prompt submit whose settling the test decides, standing for a
// `$.prompt.submit` call that stays out while Claude Code raises rows for it.
type PendingSubmit = {
  text: string
  asUser: unknown
  resolve: (value: unknown) => void
  reject: (error: unknown) => void
}

function installPendingSubmit(on: On, atSubmit?: () => void): PendingSubmit[] {
  const calls: PendingSubmit[] = []
  on('prompt.submit', ($, e, next) => new Promise((resolve, reject) => {
    atSubmit?.()
    calls.push({
      text: e.text,
      asUser: (e.origin as { asUser?: unknown } | undefined)?.asUser,
      resolve,
      reject,
    })
  }))
  return calls
}

// What `$.prompt.submit` resolves to for an accepted prompt: the submitted
// text and its origin, never a row id.
function submitted(call: PendingSubmit) {
  return {
    text: call.text,
    origin:
      call.asUser === true
        ? { kind: 'plugin' as const, name: 'clauth', asUser: true as const }
        : { kind: 'plugin' as const, name: 'clauth' },
  }
}

// A `session.append` row Claude Code raises for a plugin prompt.
function pluginPromptRow(uuid: string, options: { name?: string; asUser?: boolean; agentId?: string } = {}) {
  const origin = {
    kind: 'plugin' as const,
    name: options.name ?? 'clauth',
    ...(options.asUser === false ? {} : { asUser: true as const }),
  }
  return {
    message: { type: 'user' as const, content: [{ type: 'text' as const, text: 'hi' }] },
    door: 'prompt' as const,
    origin,
    uuid,
    ...(options.agentId !== undefined ? { agentId: options.agentId } : {}),
  }
}

test('RD1: a delivered phone prompt reports the uuid of the prompt row raised during its submit', async ($, on) => {
  const { clock, bridge } = setup(on)
  const calls = installPendingSubmit(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: 'hello', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  expect(calls.map(c => ({ text: c.text, asUser: c.asUser }))).toEqual([{ text: 'hello', asUser: true }])
  // The row Claude Code raises for the submit, between the call and its settling.
  await $.session.append(pluginPromptRow('97dc8043-493a-4156-9c63-fc4d03f192e4'))
  calls[0]!.resolve(submitted(calls[0]!))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'delivered', record: '97dc8043-493a-4156-9c63-fc4d03f192e4' },
  ])
})

test('RD2: two identical-text phone prompts each report their own prompt row uuid', async ($, on) => {
  const { clock, bridge } = setup(on)
  const calls = installPendingSubmit(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: 'SAME TEXT', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(1)
  await $.session.append(pluginPromptRow('u-first'))
  calls[0]!.resolve(submitted(calls[0]!))
  await clock.settle()
  bridge.poll.commands = [{ kind: 'prompt', text: 'SAME TEXT', prompt: 'p2' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(2)
  await $.session.append(pluginPromptRow('u-second'))
  calls[1]!.resolve(submitted(calls[1]!))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'delivered', record: 'u-first' },
    { prompt: 'p2', state: 'delivered', record: 'u-second' },
  ])
})

test('RD3: other rows raised before or after the prompt own never take its record', async ($, on) => {
  const { clock, bridge } = setup(on)
  const calls = installPendingSubmit(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: 'real', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  // Rows of other sources before the prompt's own row.
  await $.session.append(appendRow('u-desk'))
  await $.session.append({
    message: { type: 'user' as const, content: [{ type: 'text' as const, text: 'queued' }] },
    door: 'queue' as const,
    origin: { kind: 'engine' as const },
    uuid: 'u-queue',
  })
  await $.session.append(reservedRow('hook-context', 'u-hook-context'))
  await $.session.append(pluginPromptRow('u-other-plugin', { name: 'otherplugin' }))
  await $.session.append(pluginPromptRow('u-subagent', { agentId: 'a1' }))
  await $.session.append(pluginPromptRow('u-bare', { asUser: false }))
  // This plugin's own prompt row for the submit that is out.
  await $.session.append(pluginPromptRow('u-own'))
  // Rows of other sources after it.
  await $.session.append(appendRow('u-desk-2'))
  await $.session.append(pluginPromptRow('u-other-plugin-2', { name: 'otherplugin' }))
  calls[0]!.resolve(submitted(calls[0]!))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([{ prompt: 'p1', state: 'delivered', record: 'u-own' }])
})

test('RD4: no prompt row of its own gives delivered with no record key, whatever other rows came', async ($, on) => {
  const { clock, bridge } = setup(on)
  const calls = installPendingSubmit(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  // A prompt whose own row came carries its record.
  bridge.poll.commands = [{ kind: 'prompt', text: 'with row', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  await $.session.append(pluginPromptRow('u-own'))
  calls[0]!.resolve(submitted(calls[0]!))
  await clock.settle()
  // A prompt whose own row never came, with other rows in its window.
  bridge.poll.commands = [{ kind: 'prompt', text: 'no row', prompt: 'p2' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(2)
  await $.session.append(appendRow('u-desk'))
  await $.session.append({
    message: { type: 'user' as const, content: [{ type: 'text' as const, text: 'queued' }] },
    door: 'queue' as const,
    origin: { kind: 'engine' as const },
    uuid: 'u-queue',
  })
  await $.session.append(pluginPromptRow('u-other-plugin', { name: 'otherplugin' }))
  await $.session.append(pluginPromptRow('u-subagent', { agentId: 'a1' }))
  calls[1]!.resolve(submitted(calls[1]!))
  await clock.settle()
  // A row raised after the submit settled never attaches to it.
  await $.session.append(pluginPromptRow('u-late'))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'delivered', record: 'u-own' },
    { prompt: 'p2', state: 'delivered' },
  ])
  expect(Object.hasOwn(promptPosts(bridge)[1]!, 'record')).toBe(false)
})

test('RD5: a uuid never carries over from an earlier prompt, an earlier try or the conversation before a /clear', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
  const calls = installPendingSubmit(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })

  // An earlier prompt's record does not stay on the next prompt.
  bridge.poll.commands = [{ kind: 'prompt', text: 'first', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  await $.session.append(pluginPromptRow('u-first'))
  calls[0]!.resolve(submitted(calls[0]!))
  await clock.settle()
  bridge.poll.commands = [{ kind: 'prompt', text: 'second', prompt: 'p2' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(2)
  calls[1]!.resolve(submitted(calls[1]!))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'delivered', record: 'u-first' },
    { prompt: 'p2', state: 'delivered' },
  ])

  // An earlier try's row does not carry into the bare retry after a throw.
  bridge.poll.commands = [{ kind: 'prompt', text: 'retry', prompt: 'p3' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(3)
  expect(calls[2]!.asUser).toBe(true)
  await $.session.append(pluginPromptRow('u-try'))
  calls[2]!.reject(new Error('unknown option asUser'))
  await clock.settle()
  expect(calls).toHaveLength(4)
  expect(calls[3]!.asUser).toBeUndefined()
  calls[3]!.resolve(submitted(calls[3]!))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'delivered', record: 'u-first' },
    { prompt: 'p2', state: 'delivered' },
    { prompt: 'p3', state: 'delivered' },
  ])

  // A record captured before a /clear does not reach the next conversation.
  bridge.poll.commands = [{ kind: 'prompt', text: 'before clear', prompt: 'p4' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(5)
  await $.session.append(pluginPromptRow('u-cleared'))
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  calls[4]!.resolve(submitted(calls[4]!))
  await clock.settle()
  session.id = 'sid-2'
  for (let i = 0; i < 6; i++) await clock.advance(PARK_MS)
  bridge.poll.commands = [{ kind: 'prompt', text: 'after clear', prompt: 'p5' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(6)
  calls[5]!.resolve(submitted(calls[5]!))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'delivered', record: 'u-first' },
    { prompt: 'p2', state: 'delivered' },
    { prompt: 'p3', state: 'delivered' },
    { prompt: 'p5', state: 'delivered' },
  ])
  expect(Object.hasOwn(promptPosts(bridge)[3]!, 'record')).toBe(false)
})

test('RD6: a dropped prompt reports no record even when its prompt row came before the drop', async ($, on) => {
  const { clock, bridge } = setup(on)
  const calls = installPendingSubmit(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  // A delivered prompt carries its record.
  bridge.poll.commands = [{ kind: 'prompt', text: 'ok', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  await $.session.append(pluginPromptRow('u-ok'))
  calls[0]!.resolve(submitted(calls[0]!))
  await clock.settle()
  // A dropped prompt whose own row came while its submit was out.
  bridge.poll.commands = [{ kind: 'prompt', text: 'gone', prompt: 'p2' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(2)
  await $.session.append(pluginPromptRow('u-gone'))
  calls[1]!.resolve({ drop: REMOVED_DROP })
  await clock.settle()
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'delivered', record: 'u-ok' },
    { prompt: 'p2', state: 'dropped', reason: 'removed' },
  ])
  expect(Object.hasOwn(promptPosts(bridge)[1]!, 'record')).toBe(false)
})

test('RD7: every append wake still posts unchanged and the prompt row wake still carries its record', async ($, on) => {
  const { clock, bridge } = setup(on)
  const calls = installPendingSubmit(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: 'hello', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  await $.session.append(pluginPromptRow('u-prompt'))
  calls[0]!.resolve(submitted(calls[0]!))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([{ prompt: 'p1', state: 'delivered', record: 'u-prompt' }])
  // A row at every door the append hook listens on posts its wake; one at a
  // door outside it posts none.
  const doors = ['prompt', 'command', 'response', 'tool-result', 'delivery', 'notice', 'queue'] as const
  for (const [i, door] of doors.entries()) {
    await $.session.append({
      message: { type: 'user' as const, content: [{ type: 'text' as const, text: 'x' }] },
      door,
      origin: { kind: 'engine' as const },
      uuid: `u-${i}`,
    })
  }
  await $.session.append(reservedRow('hook-context', 'u-reserved'))
  await clock.settle()
  const appends = bridge.events.filter(b => b.kind === 'append')
  expect(appends.map(b => b.uuid)).toEqual(['u-prompt', ...doors.map((_, i) => `u-${i}`)])
  for (const append of appends) {
    expect(Object.keys(append).sort()).toEqual(['kind', 'seq', 'session', 'uuid'])
    expect(append.session).toBe('sid-1')
    expect(append.kind).toBe('append')
  }
})

test('RD8: a bare retry accepted by an older build reports its own bare-origin prompt row', async ($, on) => {
  const { clock, bridge } = setup(on)
  const calls = installPendingSubmit(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: 'bare', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(1)
  expect(calls[0]!.asUser).toBe(true)
  calls[0]!.reject(new Error('unknown option asUser'))
  await clock.settle()
  expect(calls).toHaveLength(2)
  expect(calls[1]!.asUser).toBeUndefined()
  // A row in the asUser form is not this bare call's row.
  await $.session.append(pluginPromptRow('u-wrong-form'))
  await $.session.append(pluginPromptRow('u-bare-own', { asUser: false }))
  calls[1]!.resolve(submitted(calls[1]!))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([{ prompt: 'p1', state: 'delivered', record: 'u-bare-own' }])
})

test('RD9: check 8: a late row of an accepted-without-row prompt never names the next prompt', async ($, on) => {
  const { clock, bridge } = setup(on)
  const calls = installPendingSubmit(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  // p1 settles accepted before its prompt row is raised: a build that raises
  // the row only after the submit settled.
  bridge.poll.commands = [{ kind: 'prompt', text: 'first', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(1)
  calls[0]!.resolve(submitted(calls[0]!))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([{ prompt: 'p1', state: 'delivered' }])
  // p2's submit is out when p1's late row lands.
  bridge.poll.commands = [{ kind: 'prompt', text: 'second', prompt: 'p2' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(2)
  await $.session.append(pluginPromptRow('u-p1-late'))
  calls[1]!.resolve(submitted(calls[1]!))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'delivered' },
    { prompt: 'p2', state: 'delivered' },
  ])
  expect(Object.hasOwn(promptPosts(bridge)[1]!, 'record')).toBe(false)
})

test('RD10: check 8: a submit still out across /clear never hands its row to the next prompt', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
  const calls = installPendingSubmit(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: 'before clear', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(1)
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  await clock.settle()
  session.id = 'sid-2'
  for (let i = 0; i < 6; i++) await clock.advance(PARK_MS)
  bridge.poll.commands = [{ kind: 'prompt', text: 'after clear', prompt: 'p2' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(2)
  // p1's submit runs in the new conversation: its row lands inside p2's window.
  await $.session.append(pluginPromptRow('u-p1-late'))
  calls[0]!.resolve(submitted(calls[0]!))
  await clock.settle()
  calls[1]!.resolve(submitted(calls[1]!))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([{ prompt: 'p2', state: 'delivered' }])
  expect(Object.hasOwn(promptPosts(bridge)[0]!, 'record')).toBe(false)
})

test('RD11: check 8: a reload stored submitting prompt never lets its row name the first prompt after the load', async ($, on) => {
  seedPrompts(on, [{ text: 'half', id: 'p1', tries: 0, submitting: true }])
  const { clock, bridge } = setup(on)
  const calls = installPendingSubmit(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: 'after reload', prompt: 'p2' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(1)
  // The dead module's submit ran and raised its prompt row now.
  await $.session.append(pluginPromptRow('u-dead'))
  calls[0]!.resolve(submitted(calls[0]!))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'dropped', reason: 'unknown' },
    { prompt: 'p2', state: 'delivered' },
  ])
  expect(Object.hasOwn(promptPosts(bridge)[1]!, 'record')).toBe(false)
})

test('RD12: check 9: after a prompt out at /clear got its row and settled, the next prompt is named', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
  const calls = installPendingSubmit(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: 'before clear', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(1)
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  await clock.settle()
  session.id = 'sid-2'
  // The pending submit runs in the new conversation: its row comes after the
  // end and it settles accepted.
  await $.session.append(pluginPromptRow('u-p1'))
  calls[0]!.resolve(submitted(calls[0]!))
  await clock.settle()
  for (let i = 0; i < 6; i++) await clock.advance(PARK_MS)
  bridge.poll.commands = [{ kind: 'prompt', text: 'after clear', prompt: 'p2' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(2)
  await $.session.append(pluginPromptRow('u-p2'))
  calls[1]!.resolve(submitted(calls[1]!))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([{ prompt: 'p2', state: 'delivered', record: 'u-p2' }])
})

test('RD13: check 9: after a module reload at most the first prompt goes without a record', async ($, on) => {
  seedPrompts(on, [{ text: 'half', id: 'p1', tries: 0, submitting: true }])
  const { clock, bridge } = setup(on)
  const calls = installPendingSubmit(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  // The dead module's row comes while the first prompt after the load is out.
  bridge.poll.commands = [{ kind: 'prompt', text: 'first', prompt: 'p2' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(1)
  await $.session.append(pluginPromptRow('u-owed'))
  calls[0]!.resolve(submitted(calls[0]!))
  await clock.settle()
  // The next prompt reports its own prompt row.
  bridge.poll.commands = [{ kind: 'prompt', text: 'second', prompt: 'p3' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(2)
  await $.session.append(pluginPromptRow('u-p3'))
  calls[1]!.resolve(submitted(calls[1]!))
  await clock.settle()
  expect(promptReports(bridge)).toEqual([
    { prompt: 'p1', state: 'dropped', reason: 'unknown' },
    { prompt: 'p2', state: 'delivered' },
    { prompt: 'p3', state: 'delivered', record: 'u-p3' },
  ])
})

test('RD14: check 10: a row owed across /clear holds back no submit and changes nothing but record', async ($, on) => {
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
  const calls = installPendingSubmit(on)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  bridge.poll.commands = [{ kind: 'prompt', text: 'before clear', prompt: 'p1' }]
  await clock.advance(PARK_MS)
  expect(calls).toHaveLength(1)
  await $.session.end({ sessionId: 'sid-1', reason: 'clear' })
  await clock.settle()
  session.id = 'sid-2'
  for (let i = 0; i < 6; i++) await clock.advance(PARK_MS)
  // p2 goes out at once while p1's submit is still out.
  bridge.poll.commands = [{ kind: 'prompt', text: 'after clear', prompt: 'p2' }]
  await clock.advance(PARK_MS)
  expect(calls.map(c => c.text)).toEqual(['before clear', 'after clear'])
  calls[1]!.resolve(submitted(calls[1]!))
  await clock.settle()
  // p1 settling later adds no report and changes nothing already reported.
  calls[0]!.resolve(submitted(calls[0]!))
  await clock.settle()
  expect(promptReports(bridge).map(e => ({ prompt: e.prompt, state: e.state }))).toEqual([
    { prompt: 'p2', state: 'delivered' },
  ])
})

// The mod's `$.state` values by key, held outside a test so the next module
// load finds what the last one left. `faults` answer a read or a write of the
// stored row count in the store's place, and `atSubmit` runs as a submit
// reaches Claude Code.
type StateStore = {
  values: Map<string, { value: unknown; version: number }>
  faults?: { get?: () => unknown; set?: () => unknown }
  atSubmit?: () => void
}

function installStore(on: On, store: StateStore) {
  const stored = (key: string) => store.values.get(key) ?? { value: undefined, version: 0 }
  on('state.get', ($, e, next) => {
    if (e.plugin !== 'clauth') return next(e)
    if (e.key === 'rowsDue' && store.faults?.get !== undefined) return store.faults.get() as never
    return { value: stored(e.key) } as never
  })
  on('state.set', ($, e, next) => {
    if (e.plugin !== 'clauth') return next(e)
    if (e.key === 'rowsDue' && store.faults?.set !== undefined) return store.faults.set() as never
    const { version } = stored(e.key)
    if (e.ifVersion !== undefined && e.ifVersion !== version) return { value: { isSet: false, version } } as never
    store.values.set(e.key, { value: e.value, version: version + 1 })
    return { value: { isSet: true, version: version + 1 } } as never
  })
}

type SessionDriver = {
  session: {
    start(e: { cwd: string; surface: 'terminal'; isInteractive: boolean }): Promise<unknown>
    end(e: { sessionId: string; reason: 'clear' | 'resume'; resume: { id: string } }): Promise<unknown>
    append(e: ReturnType<typeof pluginPromptRow>): Promise<unknown>
  }
}

// Plays steps in order and returns what the mod reported. A step is an action
// and a name: `send p1` posts a phone prompt, `accept`, `drop` and `throw`
// settle its newest call, `row p1` raises the `prompt` row `u-p1` (`bare p1`
// the same without `asUser`), `/clear` and `/resume` move to the next
// conversation. `/clear unpolled` stops before the next poll, and after
// `/clear unreadable` the session id cannot be read until that poll is near.
// With a `store`, that is the session's `$.state`, emptied at each move.
async function playSteps($: SessionDriver, on: On, steps: string[], store?: StateStore) {
  if (store !== undefined) installStore(on, store)
  const session = { down: false, id: 'sid-1' }
  const { clock, bridge } = setup(on, { HOME: '/home/u' }, true, session)
  const calls = installPendingSubmit(on, store?.atSubmit)
  await $.session.start({ cwd: '/home/u', surface: 'terminal', isInteractive: true })
  let conversation = 1
  for (const step of steps) {
    const [action, name] = step.split(' ') as [string, string]
    const newestCall = () => calls.filter(c => c.text === name).at(-1)!
    if (action === '/clear' || action === '/resume') {
      const reason = action === '/clear' ? 'clear' : 'resume'
      await $.session.end({ sessionId: session.id, reason, resume: { id: session.id } })
      await clock.settle()
      conversation += 1
      session.id = `sid-${conversation}`
      store?.values.clear()
      session.down = name === 'unreadable'
      await clock.advance(PARK_MS / 10)
      session.down = false
      if (name === 'unpolled') continue
      for (let i = 0; i < 6; i++) await clock.advance(PARK_MS)
    } else if (action === 'send') {
      const before = calls.length
      bridge.poll.commands = [{ kind: 'prompt', text: name, prompt: name }]
      await clock.advance(PARK_MS)
      expect(calls).toHaveLength(before + 1)
    } else if (action === 'row' || action === 'bare') {
      await $.session.append(pluginPromptRow(`u-${name}`, { asUser: action === 'row' }))
    } else if (action === 'accept') {
      newestCall().resolve(submitted(newestCall()))
    } else if (action === 'drop') {
      newestCall().resolve({ drop: REMOVED_DROP })
    } else if (action === 'throw') {
      newestCall().reject(new Error('unknown option asUser'))
    } else {
      throw new Error(`no such step: ${step}`)
    }
    await clock.settle()
  }
  return promptReports(bridge)
}

const unnamed = (prompt: string) => ({ prompt, state: 'delivered' })
const named = (prompt: string) => ({ prompt, state: 'delivered', record: `u-${prompt}` })

for (const end of ['/clear', '/resume'] as const) {
  test(`RD15: check 8: a submit out across a ${end} never names the prompt out beside it, whose own row came first`, async ($, on) => {
    const steps = ['send p1', end, 'send p2', 'row p2', 'row p1', 'accept p2', 'accept p1']
    // Both rows came, so the doubt is over.
    expect(await playSteps($, on, [...steps, 'send p3', 'row p3', 'accept p3'])).toEqual([unnamed('p2'), named('p3')])
  })

  test(`RD16: check 8: a submit out across a ${end} never names a prompt sent after another one settled`, async ($, on) => {
    const steps = ['send p1', end, 'send p2', 'row p2', 'accept p2', 'send p3', 'row p1', 'accept p3', 'row p3', 'accept p1']
    expect(await playSteps($, on, [...steps, 'send p4', 'row p4', 'accept p4'])).toEqual([
      unnamed('p2'),
      unnamed('p3'),
      named('p4'),
    ])
  })
}

test('RD17: check 8: three submits out together leave each prompt without a record, and the next one named', async ($, on) => {
  const steps = ['send p1', '/clear', 'send p2', '/clear', 'send p3', 'row p3', 'accept p3', 'row p1', 'accept p1']
  expect(await playSteps($, on, [...steps, 'row p2', 'accept p2', 'send p4', 'row p4', 'accept p4'])).toEqual([
    unnamed('p3'),
    named('p4'),
  ])
})

test('RD18: check 8: a row still missing once overlapping submits settled never names the next prompt', async ($, on) => {
  const steps = ['send p1', '/clear', 'send p2', 'row p2', 'accept p2', 'accept p1', 'send p3', 'row p1', 'accept p3']
  expect(await playSteps($, on, [...steps, 'row p3', 'send p4', 'row p4', 'accept p4'])).toEqual([
    unnamed('p2'),
    unnamed('p3'),
    named('p4'),
  ])
})

test('RD19: checks 8 and 9: the row of a submit before a reload, raised after the first prompt own row, names no prompt', async ($, on) => {
  seedPrompts(on, [{ text: 'half', id: 'p1', tries: 0, submitting: true }])
  const steps = ['send p2', 'row p2', 'row p1', 'accept p2', 'send p3', 'row p3', 'accept p3']
  expect(await playSteps($, on, steps)).toEqual([
    { prompt: 'p1', state: 'dropped', reason: 'unknown' },
    unnamed('p2'),
    named('p3'),
  ])
})

test('RD20: check 8: a submit that saw two rows names neither, whichever came first', async ($, on) => {
  seedPrompts(on, [{ text: 'half', id: 'p1', tries: 0, submitting: true }])
  const steps = ['send p2', 'row p2', 'accept p2', 'send p3', 'row p1', 'row p3', 'accept p3']
  expect(await playSteps($, on, [...steps, 'send p4', 'row p4', 'accept p4'])).toEqual([
    { prompt: 'p1', state: 'dropped', reason: 'unknown' },
    unnamed('p2'),
    unnamed('p3'),
    named('p4'),
  ])
})

test('RD21: check 9: after an accepted submit whose row never came, the second prompt is named', async ($, on) => {
  const steps = ['send p1', 'accept p1', 'send p2', 'row p2', 'accept p2', 'send p3', 'row p3', 'accept p3']
  expect(await playSteps($, on, steps)).toEqual([unnamed('p1'), unnamed('p2'), named('p3')])
})

test('RD22: check 9: a late row raised while no submit is out leaves the next prompt named', async ($, on) => {
  const steps = ['send p1', 'accept p1', 'row p1', 'send p2', 'row p2', 'accept p2']
  expect(await playSteps($, on, steps)).toEqual([unnamed('p1'), named('p2')])
})

test('RD23: check 9: a dropped submit leaves the next prompt named, its row raised or not', async ($, on) => {
  const dropped = (prompt: string) => ({ prompt, state: 'dropped', reason: 'removed' })
  const steps = ['send p1', 'drop p1', 'send p2', 'row p2', 'accept p2', 'send p3', 'row p3', 'drop p3']
  expect(await playSteps($, on, [...steps, 'send p4', 'row p4', 'accept p4'])).toEqual([
    dropped('p1'),
    named('p2'),
    dropped('p3'),
    named('p4'),
  ])
})

test('RD24: check 9: a submit out across a /clear and dropped with no row leaves the next prompt named', async ($, on) => {
  const steps = ['send p1', '/clear', 'send p2', 'drop p1', 'row p2', 'accept p2', 'send p3', 'row p3', 'accept p3']
  expect(await playSteps($, on, steps)).toEqual([unnamed('p2'), named('p3')])
})

test('RD25: check 8: a row that may be a dropped submit own keeps the accepted one due', async ($, on) => {
  const steps = ['send p1', '/clear', 'send p2', 'row p1', 'drop p1', 'accept p2', 'send p3', 'row p2', 'accept p3']
  expect(await playSteps($, on, [...steps, 'row p3', 'send p4', 'row p4', 'accept p4'])).toEqual([
    unnamed('p2'),
    unnamed('p3'),
    named('p4'),
  ])
})

test('RD26: check 8: an older submit settling on a row leaves the row of the one still out due', async ($, on) => {
  const steps = ['send p1', '/clear', 'send p2', 'row p1', 'accept p1', 'accept p2', 'send p3', 'row p2', 'accept p3']
  expect(await playSteps($, on, steps)).toEqual([unnamed('p2'), unnamed('p3')])
})

test('RD27: check 8: a row beyond those due stands for no later submit row', async ($, on) => {
  seedPrompts(on, [{ text: 'half', id: 'p1', tries: 0, submitting: true }])
  const steps = ['send p2', 'row p2', 'accept p2', 'row p1', 'send p3', 'accept p3', 'send p4', 'row p3', 'accept p4']
  expect(await playSteps($, on, steps)).toEqual([
    { prompt: 'p1', state: 'dropped', reason: 'unknown' },
    unnamed('p2'),
    unnamed('p3'),
    unnamed('p4'),
  ])
})

test('RD28: check 8: a submit dropped after a row beyond those due stands for no later submit row', async ($, on) => {
  const steps = ['send p1', '/clear', 'send p2', 'throw p2', 'bare p2', 'bare p2', 'drop p1', 'accept p2']
  expect(await playSteps($, on, [...steps, 'send p3', 'accept p3', 'send p4', 'row p3', 'accept p4'])).toEqual([
    unnamed('p2'),
    unnamed('p3'),
    unnamed('p4'),
  ])
})

test('RD29: check 8: a row in the form of a thrown try leaves the bare retry row due', async ($, on) => {
  const steps = ['send p1', 'throw p1', 'row p1', 'accept p1', 'send p2', 'throw p2', 'bare p1', 'accept p2']
  expect(await playSteps($, on, steps)).toEqual([unnamed('p1'), unnamed('p2')])
})

// A kit test holds one load of the module, so each load is a test of its own:
// it plays its steps over the `$.state` the load before it left.
function testLoads(name: string, loads: { steps: string[]; reports: unknown[] }[]) {
  const store: StateStore = { values: new Map() }
  let played = 0
  loads.forEach(({ steps, reports }, i) => {
    test(`${name} (load ${i + 1} of ${loads.length})`, async ($, on) => {
      // Run without the load before it, a later load would prove nothing.
      expect(played).toBe(i)
      played += 1
      expect(await playSteps($, on, steps, store)).toEqual(reports)
    })
  })
}

const unknownFate = (prompt: string) => ({ prompt, state: 'dropped', reason: 'unknown' })

testLoads('RD30: check 11: the row a prompt accepted before a reload is owed never names the first prompt after it', [
  { steps: ['send p1', 'accept p1'], reports: [unnamed('p1')] },
  {
    steps: ['send p2', 'row p1', 'accept p2', 'row p2', 'send p3', 'row p3', 'accept p3'],
    reports: [unnamed('p2'), named('p3')],
  },
])

for (const end of ['/clear', '/resume', '/clear unpolled', '/clear unreadable']) {
  testLoads(`RD31: check 11: a submit out across a ${end} and then a reload never names the first prompt after it`, [
    { steps: ['send p1', end], reports: [] },
    {
      steps: ['send p2', 'row p1', 'accept p2', 'row p2', 'send p3', 'row p3', 'accept p3'],
      reports: [unnamed('p2'), named('p3')],
    },
  ])
}

testLoads('RD32: check 11: two rows owed across two reloads are both waited for', [
  { steps: ['send p1', 'accept p1'], reports: [unnamed('p1')] },
  { steps: ['send p2', 'accept p2'], reports: [unnamed('p2')] },
  {
    steps: ['row p1', 'send p3', 'row p2', 'accept p3', 'row p3', 'send p4', 'row p4', 'accept p4'],
    reports: [unnamed('p3'), named('p4')],
  },
])

testLoads('RD33: check 11: the first prompt after a reload is named when every row had come', [
  {
    steps: ['send p1', 'row p1', 'accept p1', 'send p2', 'accept p2', 'row p2'],
    reports: [named('p1'), unnamed('p2')],
  },
  { steps: ['send p3', 'row p3', 'accept p3'], reports: [named('p3')] },
])

testLoads('RD34: check 11: a submit out at the reload is owed one row, not one more for its stored entry', [
  { steps: ['send p1'], reports: [] },
  { steps: ['row p1', 'send p2', 'row p2', 'accept p2'], reports: [unknownFate('p1'), named('p2')] },
])

test('RD35: check 11: a store an older mod left without the count owes no row, and the first prompt is named', async ($, on) => {
  const store: StateStore = {
    values: new Map([
      ['load', { value: 3, version: 1 }],
      ['prompts', { value: [], version: 1 }],
    ]),
  }
  expect(await playSteps($, on, ['send p1', 'row p1', 'accept p1'], store)).toEqual([named('p1')])
})

test('RD36: check 11: the stored count holds a row before its submit goes out', async ($, on) => {
  const rowsAtSubmit: unknown[] = []
  const store: StateStore = {
    values: new Map(),
    atSubmit: () => rowsAtSubmit.push((store.values.get('rowsDue')?.value as { rows?: unknown } | undefined)?.rows),
  }
  await playSteps($, on, ['send p1', 'accept p1', 'send p2', 'throw p2', 'accept p2'], store)
  // p1's row is still due when p2 goes out, and p2's bare retry follows a throw.
  expect(rowsAtSubmit).toEqual([1, 2, 2])
})

test('RD37: check 11: a replaced load settling its submit leaves the count of the load after it alone', async ($, on) => {
  const nextLoad = { value: { owner: 'the next load', rows: 2 }, version: 9 }
  const store: StateStore = { values: new Map(), atSubmit: () => store.values.set('rowsDue', nextLoad) }
  await playSteps($, on, ['send p1', 'drop p1'], store)
  expect(store.values.get('rowsDue')?.value).toEqual({ owner: 'the next load', rows: 2 })
})

// What goes wrong with the stored count, and whether the first prompt can
// still be sure of its row.
const COUNT_FAULTS: { fault: string; store: Partial<StateStore>; first: (prompt: string) => unknown }[] = [
  { fault: 'cannot be read', store: { faults: { get: () => ({ deny: 'no read' }) } }, first: unnamed },
  { fault: 'never answers a read', store: { faults: { get: () => new Promise(() => {}) } }, first: unnamed },
  { fault: 'cannot be written', store: { faults: { set: () => ({ deny: 'no write' }) } }, first: named },
  { fault: 'never answers a write', store: { faults: { set: () => new Promise(() => {}) } }, first: unnamed },
  {
    fault: 'holds no count',
    store: { values: new Map([['rowsDue', { value: { owner: 'x', rows: -1 }, version: 1 }]]) },
    first: unnamed,
  },
]

for (const { fault, store: faulty, first } of COUNT_FAULTS) {
  test(`RD38: checks 10 and 11: a store whose count ${fault} delivers every prompt, the second one named`, async ($, on) => {
    const store: StateStore = { values: new Map(), ...faulty }
    const steps = ['send p1', 'row p1', 'accept p1', 'send p2', 'row p2', 'accept p2', '/clear']
    expect(await playSteps($, on, [...steps, 'send p3', 'row p3', 'accept p3'], store)).toEqual([
      first('p1'),
      named('p2'),
      named('p3'),
    ])
  })
}
