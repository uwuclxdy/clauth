//! Claude Code's transcript store: project folders under `.claude/projects`,
//! one `<sessionId>.jsonl` per chat, subagent transcripts under
//! `<sessionId>/subagents/`, and the shapes a reader must cope with (an empty
//! file, a torn last row, one row over 1 MB, a workflow journal, a stem that
//! sits in two projects).
//!
//! Every token figure follows clauth 0.20's own counting: one assistant message
//! is one `message.id`, its blocks are lines sharing that id and usage, and a
//! subagent's lines grow their output as it streams; the count is the sum of
//! `input_tokens + output_tokens` over the largest line per id. Every usage row
//! carries a cache write, which is the first signature 0.20 reads as a healthy
//! endpoint, so no `input` is ever corrected.
//!
//! Rows are written as JSON by hand: every inserted value is plain ASCII made
//! of the word lists, so nothing needs escaping, and no `Value` is built per
//! row of a multi-gigabyte store.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{BufWriter, Write};
use std::path::Path;

use serde_json::{Value, json};

use crate::fsx;
use crate::rng::Rng;
use crate::timefmt;
use crate::{
    ChatSpec, ENTRYPOINTS, Error, MODELS, NAMES, Params, Plan, ProfileKind, ProfileSpec,
    ProjectSpec, Shape,
};

const VERSION: &str = "2.1.358";
/// The real store's size spread: median 2.5 MB, a log-normal's sigma fitted to
/// its p90 of 18 MB. Scaled, that is what `--bytes` spreads over the files.
const LOG_MU: f64 = 14.7318;
const LOG_SIGMA: f64 = 1.45;
const MIN_FILE: u64 = 2_048;
const BIG_ROW: usize = 1_200_000;
const VERBS: &[&str] = &[
    "refactor", "rename", "debug", "profile", "simplify", "extend", "document", "test", "trace",
    "split",
];
const ADJECTIVES: &[&str] = &[
    "quiet", "eager", "lazy", "stable", "sparse", "warm", "blunt", "swift",
];
const TOOLS: &[&str] = &["Bash", "Read", "Edit", "Write", "Glob", "Grep", "TodoWrite"];
const BRANCHES: &[&str] = &["main", "main", "master", "work/branch", "fix/branch"];

/// What the store holds once written, for the manifest.
#[derive(Default)]
pub(crate) struct Sums {
    pub(crate) chat_entries: Vec<Value>,
    pub(crate) listed: usize,
    pub(crate) rows: u64,
    pub(crate) bytes: u64,
    /// `input + output` per model, every file included.
    pub(crate) per_model: BTreeMap<String, u64>,
    /// `input + output` per day, every file included.
    pub(crate) per_day: BTreeMap<String, u64>,
    pub(crate) ledger: Ledger,
}

/// The token ledger's days: every transcript row dated before the anchor's day,
/// per model, flat and per hour, as clauth writes it once a day is final.
#[derive(Default)]
pub(crate) struct Ledger {
    pub(crate) recorded_through: String,
    pub(crate) days: BTreeMap<String, BTreeMap<String, LedgerModel>>,
}

#[derive(Default)]
pub(crate) struct LedgerModel {
    pub(crate) flat: [u64; 4],
    pub(crate) hours: [[u64; 4]; 24],
}

/// Per `(day, model)`: the flat four totals and the same per hour.
type DayModels = BTreeMap<(String, String), ([u64; 4], [[u64; 4]; 24])>;

/// Decide every chat and subagent file before writing: shape, size, age,
/// entrypoint, model, owner. The first six chats take the special shapes.
pub(crate) fn plan_chats(mut rng: Rng, params: &Params, profiles: &[ProfileSpec]) -> Vec<ChatSpec> {
    let now = params.now_ms;
    let n = params.chats;
    let logins: Vec<&str> = profiles
        .iter()
        .filter(|p| matches!(p.kind, ProfileKind::Oauth { .. }))
        .map(|p| p.name.as_str())
        .collect();
    let mut chats: Vec<ChatSpec> = (0..n)
        .map(|i| {
            let mut r = rng.derive(u64::try_from(i).unwrap_or(u64::MAX));
            let u = unit(&mut r);
            let subagents = if r.chance(params.subagent_pct) {
                r.span(1, 4)
            } else {
                0
            };
            let shape = match i {
                0 if n > 0 => Shape::Empty,
                1 if n > 1 => Shape::Torn,
                2 if n > 2 => Shape::BigRow,
                3 if n > 3 => Shape::Journal,
                4 if n > 5 && params.projects >= 2 => Shape::Duplicate,
                i if i > 5 && i % 1000 == 999 => Shape::Torn,
                _ => Shape::Normal,
            };
            ChatSpec {
                id: r.uuid(),
                project: skew_project(u, params.projects),
                bytes: 0,
                subagent_bytes: Vec::new(),
                updated_ms: now.saturating_sub(age_ms(&mut r)),
                entrypoint: r.pick(ENTRYPOINTS),
                model: r.pick(MODELS),
                profile: logins
                    .get(r.span(0, logins.len().max(1)))
                    .copied()
                    .unwrap_or_default()
                    .to_string(),
                subagents,
                shape,
            }
        })
        .collect();
    if n > 5 && params.projects >= 2 {
        twin_chats(&mut chats, params.projects);
    }
    size_chats(&mut chats, &mut rng, params.bytes);
    chats
}

/// Chat 4 becomes chat 5's older twin: the same stem in another project.
fn twin_chats(chats: &mut [ChatSpec], projects: usize) {
    let twin_id = chats[5].id.clone();
    chats[4].id = twin_id;
    chats[4].project = (chats[5].project + 1) % projects;
    chats[4].updated_ms = chats[5].updated_ms.saturating_sub(3_600_000);
    chats[4].subagents = 0;
}

/// Log-normal weights over every file, the special shapes at fixed sizes,
/// everything else scaled to the byte budget.
fn size_chats(chats: &mut [ChatSpec], rng: &mut Rng, bytes: u64) {
    let mut weights = Vec::with_capacity(chats.len());
    let mut sub_weights: Vec<Vec<f64>> = Vec::with_capacity(chats.len());
    for (i, c) in chats.iter().enumerate() {
        weights.push(weight(rng.normal()));
        let subs = (0..c.subagents)
            .map(|s| {
                let mut sr = rng.derive(u64::try_from(i * 31 + s).unwrap_or(u64::MAX));
                weight(sr.normal())
            })
            .collect();
        sub_weights.push(subs);
    }
    let fixed = |c: &ChatSpec| -> u64 {
        match c.shape {
            Shape::Empty | Shape::Torn | Shape::Normal | Shape::Duplicate => 0,
            Shape::Journal => 3_000,
            Shape::BigRow => u64::try_from(BIG_ROW + 64_000).unwrap_or(u64::MAX),
        }
    };
    let mut fixed_total = 0u64;
    let mut weight_sum = 0.0_f64;
    for (i, c) in chats.iter().enumerate() {
        let f = fixed(c);
        fixed_total += f;
        if f == 0 {
            weight_sum += weights[i];
        }
        weight_sum += sub_weights[i].iter().sum::<f64>();
    }
    let budget = bytes.saturating_sub(fixed_total);
    let unit = f64::from(u32::try_from(budget / 1_000_000).unwrap_or(u32::MAX)) * 1e6
        / weight_sum.max(f64::MIN_POSITIVE);
    let mut carry = budget;
    for (i, c) in chats.iter_mut().enumerate() {
        let f = fixed(c);
        if f > 0 {
            c.bytes = f;
            carry = carry.saturating_sub(f);
            continue;
        }
        c.bytes = scale(weights[i] * unit).min(carry).max(MIN_FILE.min(carry));
        carry = carry.saturating_sub(c.bytes);
        for w in &sub_weights[i] {
            let got = scale(*w * unit).min(carry);
            c.subagent_bytes.push(got);
            carry = carry.saturating_sub(got);
        }
    }
}

fn weight(normal: f64) -> f64 {
    (LOG_MU + LOG_SIGMA * normal).exp()
}

fn scale(x: f64) -> u64 {
    if !x.is_finite() || x < 0.0 {
        return 0;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "finite and non-negative, clamped by the caller"
    )]
    let v = x as u64;
    v
}

fn unit(rng: &mut Rng) -> f64 {
    f64::from(u32::try_from(rng.range(0, 10_000)).unwrap_or(0)) / 10_000.0
}

fn skew_project(u: f64, projects: usize) -> usize {
    if projects == 0 {
        return 0;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "a project count fits f64 exactly"
    )]
    let count = projects as f64;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a non-negative fraction of projects, bounded below"
    )]
    let idx = (u.powf(2.5) * count) as usize;
    idx.min(projects - 1)
}

/// How long ago a chat last moved: log-uniform between an hour and 420 days,
/// so the token ledger spans more than 400 days.
fn age_ms(rng: &mut Rng) -> u64 {
    let u = unit(rng);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "non-negative, bounded by 420 days in ms"
    )]
    let v = (3_600_000.0_f64 * (420.0_f64 * 24.0).powf(u)) as u64;
    v
}

/// A tool result's size: log-uniform from 150 B to 60 KB.
fn pad_bytes(rng: &mut Rng) -> usize {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "non-negative, bounded by 60 KB"
    )]
    let pad = (150.0_f64 * 400.0_f64.powf(unit(rng))) as usize;
    pad
}

/// Write the store; the sums come back for the manifest and the ledger.
pub(crate) fn write_chats(plan: &Plan) -> Result<Sums, Error> {
    let root = plan.root().join(".claude").join("projects");
    let today = timefmt::day(plan.params.now_ms);
    let mut sums = Sums {
        chat_entries: Vec::with_capacity(plan.chats.len()),
        ..Sums::default()
    };
    for (i, project) in plan.projects.iter().enumerate() {
        let dir = root.join(&project.slug);
        fsx::mkdir(&dir)?;
        if i % 9 == 0 {
            let memory = dir.join("memory");
            fsx::mkdir(&memory)?;
            let note = memory.join("MEMORY.md");
            fsx::write_err(
                &note,
                "# made-up notes\n\nNothing here is real.\n",
                plan.params.now_ms,
            )?;
        }
    }
    for (i, chat) in plan.chats.iter().enumerate() {
        let mut rng = Rng::new(plan.params.seed)
            .derive(3)
            .derive(u64::try_from(i).unwrap_or(u64::MAX));
        let project = &plan.projects[chat.project];
        let dir = root.join(&project.slug);
        let (path, outcome, acc) = if chat.shape == Shape::Journal {
            let wf = dir
                .join(&chat.id)
                .join("workflows")
                .join(format!("wf_{}", rng.hex(8)));
            fsx::mkdir(&wf)?;
            let path = wf.join("journal.jsonl");
            let out = write_journal(&path, chat, project, &mut rng)?;
            (path, out, Acc::default())
        } else {
            let path = dir.join(format!("{}.jsonl", chat.id));
            let (out, acc) = write_transcript(&path, chat, project, &mut rng)?;
            (path, out, acc)
        };
        fold(&mut sums, &acc, outcome.bytes, &today);
        let listed = !matches!(chat.shape, Shape::Journal | Shape::Duplicate);
        sums.listed += usize::from(listed);
        let left_out = match chat.shape {
            Shape::Journal => json!("journal"),
            Shape::Duplicate => json!("duplicate"),
            _ => Value::Null,
        };
        sums.chat_entries.push(json!({
            "id": chat.id, "path": fsx::rel(plan.root(), &path), "project": project.slug,
            "workspace": if outcome.bytes == 0 { "" } else { project.path.as_str() }, "nested": false, "listed": listed, "left_out": left_out,
            "shape": shape_name(chat.shape), "bytes": outcome.bytes, "rows": outcome.rows,
            "tokens": outcome.tokens, "updated": timefmt::iso_clauth(chat.updated_ms),
            "updated_ms": chat.updated_ms, "first_message": outcome.first_message,
            "last_ran_profile": chat.profile, "subagents": chat.subagents,
        }));
        write_subagents(plan, &dir, chat, project, &mut rng, &today, &mut sums)?;
    }
    sums.ledger.recorded_through = sums
        .ledger
        .days
        .keys()
        .next_back()
        .cloned()
        .unwrap_or_default();
    Ok(sums)
}

/// A chat's subagent transcripts under `<sid>/subagents/agent-<uuid>.jsonl`,
/// each its own listed file with its own token count.
fn write_subagents(
    plan: &Plan,
    dir: &Path,
    chat: &ChatSpec,
    project: &ProjectSpec,
    rng: &mut Rng,
    today: &str,
    sums: &mut Sums,
) -> Result<(), Error> {
    let sub_dir = dir.join(&chat.id).join("subagents");
    fsx::mkdir(&sub_dir)?;
    for (s, &sub_bytes) in chat.subagent_bytes.iter().enumerate() {
        let agent = format!("agent-{}", rng.uuid());
        let sub_path = sub_dir.join(format!("{agent}.jsonl"));
        let sub_chat = ChatSpec {
            id: agent.clone(),
            bytes: sub_bytes,
            subagent_bytes: Vec::new(),
            subagents: 0,
            shape: Shape::Normal,
            ..chat.clone()
        };
        let mut sub_rng = rng.derive(u64::try_from(s).unwrap_or(u64::MAX) + 100);
        let (outcome, acc) = write_transcript(&sub_path, &sub_chat, project, &mut sub_rng)?;
        fold(sums, &acc, outcome.bytes, today);
        sums.listed += 1;
        sums.chat_entries.push(json!({
            "id": agent, "path": fsx::rel(plan.root(), &sub_path), "project": project.slug,
            "workspace": project.path, "nested": true, "listed": true, "left_out": Value::Null,
            "shape": "subagent", "bytes": outcome.bytes, "rows": outcome.rows, "tokens": outcome.tokens,
            "updated": timefmt::iso_clauth(chat.updated_ms), "updated_ms": chat.updated_ms,
            "first_message": outcome.first_message, "last_ran_profile": chat.profile, "subagents": 0,
        }));
    }
    Ok(())
}

/// Fold one file's tallies into the store's; the ledger takes the days before
/// `today` only, as clauth records a day once it is final.
fn fold(sums: &mut Sums, acc: &Acc, bytes: u64, today: &str) {
    sums.rows += acc.rows;
    sums.bytes += bytes;
    for (model, tokens) in &acc.by_model {
        *sums.per_model.entry(model.clone()).or_insert(0) += *tokens;
    }
    for (day, tokens) in &acc.by_day {
        *sums.per_day.entry(day.clone()).or_insert(0) += *tokens;
    }
    for ((day, model), (flat, hours)) in &acc.by_day_model {
        if day.as_str() >= today {
            continue;
        }
        let entry = sums
            .ledger
            .days
            .entry(day.clone())
            .or_default()
            .entry(model.clone())
            .or_default();
        for k in 0..4 {
            entry.flat[k] = entry.flat[k].saturating_add(flat[k]);
            for h in 0..24 {
                entry.hours[h][k] = entry.hours[h][k].saturating_add(hours[h][k]);
            }
        }
    }
}

fn shape_name(shape: Shape) -> &'static str {
    match shape {
        Shape::Normal => "normal",
        Shape::Empty => "empty",
        Shape::Torn => "torn",
        Shape::BigRow => "big-row",
        Shape::Journal => "journal",
        Shape::Duplicate => "duplicate",
    }
}

#[derive(Default)]
struct Outcome {
    rows: u64,
    bytes: u64,
    tokens: u64,
    first_message: Option<String>,
}

/// A per-file tally: rows, tokens (one count per `message.id`), and the day
/// and model splits the ledger and the manifest's sums are built from.
#[derive(Default)]
struct Acc {
    rows: u64,
    tokens: u64,
    first: Option<String>,
    by_model: BTreeMap<String, u64>,
    by_day: BTreeMap<String, u64>,
    by_day_model: DayModels,
}

/// The per-file constants every row repeats.
#[derive(Clone, Copy)]
struct Ctx<'a> {
    sid: &'a str,
    cwd: &'a str,
    branch: &'a str,
    entrypoint: &'a str,
    model: &'a str,
    subagent: bool,
}

impl<'a> Ctx<'a> {
    fn parts(&self) -> (&'a str, &'a str, &'a str, &'a str) {
        (self.sid, self.cwd, self.branch, self.entrypoint)
    }

    fn parts_with_model(&self) -> (&'a str, &'a str, &'a str, &'a str, &'a str) {
        (self.sid, self.cwd, self.branch, self.entrypoint, self.model)
    }
}

/// Time inside a chat: rows advance from the start to the mtime.
struct Clock {
    now: u64,
    mtime: u64,
}

impl Clock {
    fn tick(&mut self, rng: &mut Rng) -> u64 {
        self.now = self
            .now
            .saturating_add(rng.range(20, 4_000))
            .min(self.mtime);
        self.now
    }
}

fn write_journal(
    path: &Path,
    chat: &ChatSpec,
    project: &ProjectSpec,
    rng: &mut Rng,
) -> Result<Outcome, Error> {
    let mut out = String::new();
    for step in 0..12u64 {
        let kind = if step % 2 == 0 {
            "workflow-step"
        } else {
            "workflow-result"
        };
        let ts = timefmt::iso_ms(chat.updated_ms.saturating_sub(60_000 * (12 - step)));
        let _ = writeln!(
            out,
            r#"{{"type":"{kind}","workflowId":"wf_{}","step":{step},"cwd":"{}","sessionId":"{}","timestamp":"{ts}","status":"ok"}}"#,
            rng.hex(8),
            project.path,
            chat.id
        );
    }
    let bytes = u64::try_from(out.len()).unwrap_or(u64::MAX);
    fsx::write_err(path, &out, chat.updated_ms)?;
    Ok(Outcome {
        rows: 12,
        bytes,
        tokens: 0,
        first_message: None,
    })
}

type File_ = BufWriter<std::fs::File>;

/// One transcript being written: the stream, its context and every tally a row
/// advances.
struct Tx<'a> {
    file: File_,
    path: &'a Path,
    ctx: Ctx<'a>,
    rng: &'a mut Rng,
    clock: Clock,
    parent: String,
    acc: Acc,
    written: u64,
}

impl Tx<'_> {
    fn emit(&mut self, row: &str) -> Result<(), Error> {
        self.file
            .write_all(row.as_bytes())
            .and_then(|()| self.file.write_all(b"\n"))
            .map_err(|e| fsx::io_err(self.path, e))
    }

    /// The rows a transcript opens with, before its first prompt; sets the
    /// first parent uuid a conversation row carries.
    fn opening(&mut self) -> Result<(), Error> {
        let ts = timefmt::iso_ms(self.clock.now);
        let (acct, org) = (self.rng.uuid(), self.rng.uuid());
        let (msg, snap) = (self.rng.uuid(), self.rng.uuid());
        let (sid, cwd, branch, entrypoint) = self.ctx.parts();
        let rows = [
            format!(
                r#"{{"type":"session-owner","sessionId":"{sid}","via":"cli","accountUuid":"{acct}","organizationUuid":"{org}"}}"#
            ),
            format!(r#"{{"type":"agent-setting","agentSetting":"Explore","sessionId":"{sid}"}}"#),
            format!(
                r#"{{"type":"permission-mode","permissionMode":"default","sessionId":"{sid}"}}"#
            ),
            format!(r#"{{"type":"mode","mode":"default","sessionId":"{sid}"}}"#),
            format!(
                r#"{{"type":"system","subtype":"local_command","content":"/clear","cwd":"{cwd}","sessionId":"{sid}","timestamp":"{ts}","userType":"external","version":"{VERSION}","gitBranch":"{branch}","entrypoint":"{entrypoint}","level":"info"}}"#
            ),
            format!(
                r#"{{"type":"file-history-snapshot","messageId":"{msg}","snapshot":{{"messageId":"{snap}","timestamp":"{ts}","hasUntrackedChanges":false}},"isSnapshot":false}}"#
            ),
        ];
        for row in &rows {
            self.emit(row)?;
            self.acc.rows += 1;
        }
        self.parent = self.rng.uuid();
        Ok(())
    }

    /// The rows a transcript ends with; a torn one is cut mid-row.
    fn closing(&mut self, torn: bool) -> Result<(), Error> {
        let ts = timefmt::iso_ms(self.clock.now);
        let (sid, ..) = self.ctx.parts();
        let parent = self.parent.as_str();
        let rows = [
            format!(
                r#"{{"type":"cost-state","sessionId":"{sid}","startTime":"{ts}","totalCostUSD":0.42,"totalAPIDuration":1234,"totalDuration":5600,"totalLinesAdded":10,"totalLinesRemoved":3,"totalToolDuration":400,"hasUnknownModelCost":false}}"#
            ),
            format!(
                r#"{{"type":"last-prompt","lastPrompt":"/exit","leafUuid":"{parent}","sessionId":"{sid}"}}"#
            ),
        ];
        for (i, row) in rows.iter().enumerate() {
            let mut line = row.clone();
            line.push('\n');
            if torn && i + 1 == rows.len() {
                line.truncate(line.len() * 6 / 10);
            }
            self.file
                .write_all(line.as_bytes())
                .map_err(|e| fsx::io_err(self.path, e))?;
            self.acc.rows += 1;
        }
        Ok(())
    }

    /// One turn: a typed prompt, bookkeeping now and then, one assistant message
    /// with a tool result per tool call.
    fn turn(&mut self, big_row: bool) -> Result<(), Error> {
        let text = prompt(self.rng);
        let uuid = self.rng.uuid();
        let ts = timefmt::iso_ms(self.clock.tick(self.rng));
        let ctx = self.ctx;
        let row = prompt_row(&ctx, &ts, &self.parent, &uuid, &text);
        self.emit(&row)?;
        self.written += row_len(&row);
        self.acc.rows += 1;
        if self.acc.first.is_none() {
            self.acc.first = Some(text);
        }
        self.parent = uuid;
        if self.rng.chance(35) {
            self.bookkeeping()?;
        }
        let model = if self.rng.chance(12) {
            self.rng.pick(MODELS)
        } else {
            ctx.model
        };
        self.assistant_message(model, big_row)
    }

    /// One assistant message: `n` content blocks as `n` lines sharing one
    /// `message.id` and usage (a subagent's lines grow their output instead),
    /// then one tool result per tool call. Tokens count once per message.
    fn assistant_message(&mut self, model: &str, big_row: bool) -> Result<(), Error> {
        let blocks = self.rng.span(1, 4);
        let msg_id = format!("msg_{}", self.rng.hex(22));
        let usage = draw_usage(self.rng);
        let mut tool_ids = Vec::new();
        let stop = if blocks > 1 { "tool_use" } else { "end_turn" };
        let blocks_n = u64::try_from(blocks).unwrap_or(1);
        let ctx = self.ctx;
        let (sid, cwd, branch, entrypoint) = ctx.parts();
        for k in 0..blocks {
            let last = k + 1 == blocks;
            let block = match if big_row && last {
                1
            } else {
                self.rng.range(0, 3)
            } {
                0 => format!(
                    r#"{{"type":"thinking","thinking":"{}","signature":"EqRFCYCgBIoYx47CKQFaL9mjLKtYWAAaFh5FAAADiQ={}"}}"#,
                    sentence(self.rng),
                    self.rng.hex(40)
                ),
                1 => {
                    let tool = if big_row && last {
                        "Read"
                    } else {
                        self.rng.pick(TOOLS)
                    };
                    let id = format!("toolu_{}", self.rng.hex(20));
                    tool_ids.push((id.clone(), tool));
                    format!(
                        r#"{{"type":"tool_use","id":"{id}","name":"{tool}","input":{}}}"#,
                        tool_input(self.rng, cwd, tool)
                    )
                }
                _ => format!(r#"{{"type":"text","text":"{}"}}"#, sentence(self.rng)),
            };
            let out = if ctx.subagent {
                usage[1] * u64::try_from(k + 1).unwrap_or(1) / blocks_n
            } else {
                usage[1]
            };
            let stop_reason = if last {
                format!("\"{stop}\"")
            } else {
                "null".to_string()
            };
            let uuid = self.rng.uuid();
            let ts = timefmt::iso_ms(self.clock.tick(self.rng));
            let parent = self.parent.as_str();
            let row = format!(
                r#"{{"parentUuid":"{parent}","isSidechain":false,"userType":"external","cwd":"{cwd}","sessionId":"{sid}","version":"{VERSION}","gitBranch":"{branch}","entrypoint":"{entrypoint}","type":"assistant","apiBlockIndex":{k},"madeBy":"model","message":{{"id":"{msg_id}","type":"message","role":"assistant","model":"{model}","stop_reason":{stop_reason},"content":[{block}],"usage":{}}},"uuid":"{uuid}","timestamp":"{ts}"}}"#,
                usage_json(&usage, out)
            );
            self.emit(&row)?;
            self.written += row_len(&row);
            self.acc.rows += 1;
        }
        count_message(&mut self.acc, model, self.clock.now, &usage);
        for (id, tool) in tool_ids {
            self.written += self.tool_result(&id, tool, big_row)?;
        }
        Ok(())
    }

    /// The byte lever: a tool result's content, log-uniform from 150 B to 60 KB
    /// (one row over 1 MB when `big_row`).
    fn tool_result(&mut self, id: &str, tool: &str, big_row: bool) -> Result<u64, Error> {
        let pad = if big_row {
            BIG_ROW
        } else {
            pad_bytes(self.rng)
        };
        let content = fsx::filler(self.rng, NAMES, pad);
        let block =
            format!(r#"{{"tool_use_id":"{id}","type":"tool_result","content":"{content}"}}"#);
        let noun = self.rng.pick(NAMES);
        let (sid, cwd, branch, entrypoint) = self.ctx.parts();
        let result = match tool {
            "Read" => format!(
                r#"{{"type":"text","file":{{"filePath":"{cwd}/src/{noun}.rs","content":"{content}","numLines":{},"startLine":1,"totalLines":{}}}}}"#,
                pad / 40,
                pad / 40
            ),
            "Glob" | "Grep" => format!(
                r#"{{"type":"{tool}","filenames":["src/a.rs","src/b.rs"],"numLines":{}}}"#,
                pad / 40
            ),
            "Write" | "Edit" => format!(
                r#"{{"type":"tool_result","filePath":"{cwd}/src/{noun}.rs","structuredPatch":[],"backupFileName":"{}-{}.bak"}}"#,
                self.rng.hex(8),
                self.rng.hex(8)
            ),
            _ => format!(
                r#"{{"stdout":"{content}","stderr":"","interrupted":false,"isImage":false}}"#
            ),
        };
        let uuid = self.rng.uuid();
        let ts = timefmt::iso_ms(self.clock.tick(self.rng));
        let parent = self.parent.as_str();
        let row = format!(
            r#"{{"parentUuid":"{parent}","isSidechain":false,"userType":"external","cwd":"{cwd}","sessionId":"{sid}","version":"{VERSION}","gitBranch":"{branch}","entrypoint":"{entrypoint}","type":"user","message":{{"role":"user","content":[{block}]}},"uuid":"{uuid}","timestamp":"{ts}","toolUseResult":{result}}}"#
        );
        self.emit(&row)?;
        self.acc.rows += 1;
        self.parent = uuid;
        Ok(row_len(&row))
    }

    /// The bookkeeping rows a real transcript interleaves: a routed api request
    /// with its cache-control list, a hook attachment, a tool call's start.
    fn bookkeeping(&mut self) -> Result<(), Error> {
        let ts = timefmt::iso_ms(self.clock.tick(self.rng));
        let (id, t1, t2, hook_uuid, prompt_uuid, last_uuid) = (
            self.rng.uuid(),
            self.rng.uuid(),
            self.rng.uuid(),
            self.rng.uuid(),
            self.rng.uuid(),
            self.rng.uuid(),
        );
        let tool_id = format!("toolu_{}", self.rng.hex(20));
        let atis = self.rng.hex(16);
        let cache: Vec<&str> = (0..10)
            .map(|_| r#"{"path":["messages",0],"value":{"type":"ephemeral","ttl":"1h"}}"#)
            .collect();
        let betas: Vec<&str> = (0..10).map(|_| "\"fake-beta-2026-01-01\"").collect();
        let (sid, cwd, branch, entrypoint, model) = self.ctx.parts_with_model();
        let rows = [
            format!(
                r#"{{"type":"api-request-route","provider":"firstParty","credential":"oauth","sessionId":"{sid}"}}"#
            ),
            format!(
                r#"{{"type":"api-request","id":"{id}","keep":true,"base":{{"type":"base","sessionId":"{sid}","messages":[]}},"cacheControl":[{}],"params":{{"betas":[{}],"model":"{model}","max_tokens":32000,"thinking":{{"type":"enabled","budget_tokens":16000}},"output_config":{{"effort":"high"}},"context_management":{{"edits":[]}}}},"tail":["{t1}","{t2}"],"sessionId":"{sid}","timestamp":"{ts}","version":"{VERSION}","querySource":"agent"}}"#,
                cache.join(","),
                betas.join(",")
            ),
            format!(
                r#"{{"type":"attachment","attachment":{{"type":"hook_success","hookName":"PostToolUse","command":"madeup-hook --quiet","stdout":"ok","stderr":"","exitCode":0,"durationMs":12,"hookEvent":"PostToolUse"}},"rendered":[{{"type":"text","content":"hook ok"}}],"renderedRole":"user","cwd":"{cwd}","sessionId":"{sid}","timestamp":"{ts}","uuid":"{hook_uuid}","parentUuid":null,"userType":"external","version":"{VERSION}","gitBranch":"{branch}","entrypoint":"{entrypoint}"}}"#
            ),
            format!(
                r#"{{"type":"call-started","toolUseId":"{tool_id}","name":"Bash","input":{{"command":"ls","description":"list"}},"promptUuid":"{prompt_uuid}","lastRowUuid":"{last_uuid}","sessionId":"{sid}","timestamp":"{ts}"}}"#
            ),
            format!(r#"{{"type":"atis-latch","atis":"{atis}","sessionId":"{sid}"}}"#),
            format!(r#"{{"type":"tools-used","tools":["Bash","Read"],"sessionId":"{sid}"}}"#),
        ];
        for row in &rows {
            self.emit(row)?;
            self.written += row_len(row);
        }
        self.acc.rows += u64::try_from(rows.len()).unwrap_or(u64::MAX);
        Ok(())
    }
}

/// One row as a line, with its byte count.
fn row_len(row: &str) -> u64 {
    u64::try_from(row.len())
        .unwrap_or(u64::MAX)
        .saturating_add(1)
}

fn write_transcript(
    path: &Path,
    chat: &ChatSpec,
    project: &ProjectSpec,
    rng: &mut Rng,
) -> Result<(Outcome, Acc), Error> {
    if chat.shape == Shape::Empty {
        fsx::write_at(path, b"", chat.updated_ms).map_err(|e| fsx::io_err(path, e))?;
        return Ok((Outcome::default(), Acc::default()));
    }
    let ctx = Ctx {
        sid: &chat.id,
        cwd: &project.path,
        branch: rng.pick(BRANCHES),
        entrypoint: chat.entrypoint,
        model: chat.model,
        subagent: path.to_string_lossy().contains("/subagents/"),
    };
    let mut tx = Tx {
        file: fsx::buffer(path).map_err(|e| fsx::io_err(path, e))?,
        path,
        ctx,
        rng,
        clock: Clock {
            now: chat.updated_ms.saturating_sub(chat.bytes / 3_000),
            mtime: chat.updated_ms,
        },
        parent: String::new(),
        acc: Acc::default(),
        written: 0,
    };
    tx.opening()?;
    let mut turns = 0u64;
    while tx.written < chat.bytes.saturating_sub(8_000) || turns < 2 {
        let before = tx.written;
        tx.turn(chat.shape == Shape::BigRow && turns == 1)?;
        turns += 1;
        if tx.written == before {
            break;
        }
    }
    tx.closing(chat.shape == Shape::Torn)?;
    let Tx { file, acc, .. } = tx;
    fsx::close_stamped(file, chat.updated_ms).map_err(|e| fsx::io_err(path, e))?;
    let bytes = std::fs::metadata(path).map_or(0, |m| m.len());
    Ok((
        Outcome {
            rows: acc.rows,
            bytes,
            tokens: acc.tokens,
            first_message: acc.first.clone(),
        },
        acc,
    ))
}

fn prompt_row(ctx: &Ctx<'_>, ts: &str, parent: &str, uuid: &str, text: &str) -> String {
    format!(
        r#"{{"parentUuid":"{parent}","isSidechain":false,"userType":"external","cwd":"{}","sessionId":"{}","version":"{VERSION}","gitBranch":"{}","entrypoint":"{}","type":"user","message":{{"role":"user","content":"{text}"}},"uuid":"{uuid}","timestamp":"{ts}"}}"#,
        ctx.cwd, ctx.sid, ctx.branch, ctx.entrypoint
    )
}

/// One message's tokens, once: the model and day sums, and the ledger's hour
/// bucket under the row's own date.
fn count_message(acc: &mut Acc, model: &str, now_ms: u64, usage: &[u64; 4]) {
    let ts = timefmt::iso_ms(now_ms);
    let day = ts.get(..10).unwrap_or_default().to_string();
    let hour = ts
        .get(11..13)
        .and_then(|h| h.parse::<usize>().ok())
        .unwrap_or(0)
        .min(23);
    let tokens = usage[0] + usage[1];
    *acc.by_model.entry(model.to_string()).or_insert(0) += tokens;
    *acc.by_day.entry(day.clone()).or_insert(0) += tokens;
    let entry = acc
        .by_day_model
        .entry((day, model.to_string()))
        .or_insert(([0; 4], [[0; 4]; 24]));
    for i in 0..4 {
        entry.0[i] = entry.0[i].saturating_add(usage[i]);
        entry.1[hour][i] = entry.1[hour][i].saturating_add(usage[i]);
    }
    acc.tokens += tokens;
}

/// `[input, output, cache_read, cache_create]`; the cache write is never zero.
fn draw_usage(rng: &mut Rng) -> [u64; 4] {
    [
        rng.range(40, 3_000),
        rng.range(60, 6_000),
        rng.range(20_000, 400_000),
        rng.range(64, 20_000),
    ]
}

fn usage_json(u: &[u64; 4], out: u64) -> String {
    format!(
        r#"{{"input_tokens":{},"cache_creation_input_tokens":{},"cache_read_input_tokens":{},"output_tokens":{out},"service_tier":"standard","cache_creation":{{"ephemeral_5m_input_tokens":{},"ephemeral_1h_input_tokens":0}},"output_tokens_details":{{"thinking_tokens":{}}},"server_tool_use":{{"web_search_requests":0,"web_fetch_requests":0}},"speed":"standard","inference_geo":"reserved"}}"#,
        u[0],
        u[3],
        u[2],
        u[3],
        out / 8
    )
}

fn tool_input(rng: &mut Rng, cwd: &str, tool: &str) -> String {
    let noun = rng.pick(NAMES);
    match tool {
        "Bash" => format!(
            r#"{{"command":"rg -n '{noun}' src/ && cargo test {noun}","description":"{}"}}"#,
            sentence(rng)
        ),
        "Read" => format!(r#"{{"file_path":"{cwd}/src/{noun}.rs"}}"#),
        "Edit" => format!(
            r#"{{"file_path":"{cwd}/src/{noun}.rs","old_string":"{}","new_string":"{}"}}"#,
            sentence(rng),
            sentence(rng)
        ),
        "Write" => format!(
            r#"{{"file_path":"{cwd}/docs/{noun}.md","content":"{}"}}"#,
            sentence(rng)
        ),
        "Glob" => r#"{"pattern":"**/*.rs"}"#.to_string(),
        "Grep" => format!(r#"{{"pattern":"{noun}","path":"src"}}"#),
        _ => format!(
            r#"{{"todos":[{{"content":"{}","status":"in_progress"}}]}}"#,
            sentence(rng)
        ),
    }
}

/// A typed prompt, made of made-up words and no path (a path in a prompt is
/// what 0.20's secret redaction masks in `first_message`): what the preview shows.
fn prompt(rng: &mut Rng) -> String {
    let noun = rng.pick(NAMES);
    let verb = rng.pick(VERBS);
    let other = rng.pick(NAMES);
    match rng.range(0, 5) {
        0 => format!("can you {verb} the {noun} module?"),
        1 => format!("why does {noun} {verb} when {other} changes?"),
        2 => format!("{verb} the {noun} module and document the {other} path"),
        3 => format!("summarize what the {noun} code does, then test it"),
        _ => format!("profile the {other} branch and {verb} the hot loop"),
    }
}

/// A sentence of made-up words, the shape of model prose.
fn sentence(rng: &mut Rng) -> String {
    let a = rng.pick(NAMES);
    let b = rng.pick(NAMES);
    let c = rng.pick(NAMES);
    let v = rng.pick(VERBS);
    let adj = rng.pick(ADJECTIVES);
    format!("The {a} path {v}s the {b} table; {c} stays {adj} across the run.")
}
