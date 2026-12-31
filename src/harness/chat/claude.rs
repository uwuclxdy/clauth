//! The chats of Claude Code: one JSON object a line, in
//! `projects/<folder>/<session>.jsonl` and `projects/<folder>/<session>/subagents/agent-<id>.jsonl`.
//!
//! | lines | item |
//! |---|---|
//! | the words and thoughts of one `message.id` | one `answer`, at its first line |
//! | a `tool_use`, with the `tool_result` that names it | a `step`, a `change` or a `question` |
//! | a prompt, also one that waited or was a command | a `message` |
//! | `/clear`, a compaction, a rewind, a resume, another model, effort or mode | a `mark` |
//! | the first line of a reply that ends the turn, `turn_duration`, an interruption | `turn_end` |
//! | an API error, what the harness itself says | a `note` |
//! | a kind of line, a block or a system line that nobody here knows | a `note` with the line |
//! | the rest: requests, snapshots, context that the harness adds | nothing |

use std::{
    borrow::Cow,
    path::{Component, Path},
};

use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess};

use super::{
    By, Heard, Piece, Source, What,
    loose::{Lenient, Loose, any, loose},
};
use crate::types::{
    common::{OpenEnum, Time},
    item::{ItemId, ItemMarkWhat, ItemTurnEndHow, StepState},
    private::chat::{Card, Known, OpenReply, Reply},
};

/// The model that Claude Code names on a message that it wrote itself.
const OWN: &str = "<synthetic>";
/// What it puts into a chat that goes on after a prompt without an answer.
const NOTHING_SAID: &str = "No response requested.";
/// How its line begins that says that a person stopped the turn.
const INTERRUPTED: &str = "[Request interrupted by user";

loose! {
    Line {
        kind = "type": Loose<'a>,
        part = "subtype": Loose<'a>,
        id = "uuid": Loose<'a>,
        at = "timestamp": Loose<'a>,
        message = "message": Message<'a, F>,
        content = "content": Loose<'a>,
        is_meta = "isMeta": Loose<'a>,
        is_side = "isSidechain": Loose<'a>,
        is_summary = "isCompactSummary": Loose<'a>,
        is_error = "isApiErrorMessage": Loose<'a>,
        is_cut = "isAbortedMidStream": Loose<'a>,
        origin = "origin": Origin<'a, F>,
        prompt = "promptId": Loose<'a>,
        prompt_source = "promptSource": Loose<'a>,
        position = "turnPosition": Position<'a, F>,
        details = "toolUseResult": F,
        denial = "toolDenialKind": Loose<'a>,
        ended = "toolCallEnded": Loose<'a>,
        interrupted = "interruptedMessageId": Loose<'a>,
        entry = "entrypoint": Loose<'a>,
        session_kind = "sessionKind": Loose<'a>,
        folder = "cwd": Loose<'a>,
        branch = "gitBranch": Loose<'a>,
        effort = "effort": Loose<'a>,
        mode = "permissionMode": Loose<'a>,
        fork = "forkedFrom": Fork<'a, F>,
        name = "customTitle": Loose<'a>,
        title = "aiTitle": Loose<'a>,
        summary = "summary": Loose<'a>,
        agent = "agentSetting": Loose<'a>,
        ms = "durationMs": Loose<'a>,
        thought_ms = "thinkingDurationMs": Loose<'a>,
        compaction = "compactMetadata": Compaction<'a, F>,
        attachment = "attachment": Attachment<'a, F>,
    }
    Message {
        id = "id": Loose<'a>,
        model = "model": Loose<'a>,
        content = "content": Blocks<'a, F>,
        stop = "stop_reason": Loose<'a>,
        usage = "usage": Usage<'a, F>,
    }
    Usage {
        input = "input_tokens": Loose<'a>,
        output = "output_tokens": Loose<'a>,
        cache_read = "cache_read_input_tokens": Loose<'a>,
        cache_write = "cache_creation_input_tokens": Loose<'a>,
        cache_parts = "cache_creation": CacheParts<'a, F>,
        speed = "speed": Loose<'a>,
    }
    CacheParts {
        short = "ephemeral_5m_input_tokens": Loose<'a>,
        long = "ephemeral_1h_input_tokens": Loose<'a>,
    }
    Block {
        kind = "type": Loose<'a>,
        text = "text": Loose<'a>,
        thinking = "thinking": Loose<'a>,
        id = "id": Loose<'a>,
        name = "name": Loose<'a>,
        input = "input": F,
        call = "tool_use_id": Loose<'a>,
        is_error = "is_error": Loose<'a>,
        content = "content": F,
    }
    Origin {
        kind = "kind": Loose<'a>,
        name = "name": Loose<'a>,
    }
    Position { prompt = "promptIndex": Loose<'a>, }
    Fork { chat = "sessionId": Loose<'a>, }
    Compaction {
        before = "preTokens": Loose<'a>,
        after = "postTokens": Loose<'a>,
    }
    Attachment {
        kind = "type": Loose<'a>,
        prompt = "prompt": Blocks<'a, F>,
        origin = "origin": Origin<'a, F>,
        what = "commandMode": Loose<'a>,
    }
    Helper {
        kind = "agentType": Loose<'a>,
        title = "description": Loose<'a>,
        call = "toolUseId": Loose<'a>,
    }
}

/// The content of a message: a text alone, or a list of blocks. What came as another type than that
/// is a block without a kind.
#[derive(Debug, Default)]
struct Blocks<'a, F>(Vec<Block<'a, F>>);

impl<'de: 'a, 'a, F: Deserialize<'de> + Default> Lenient<'de> for Blocks<'a, F> {
    fn one(value: Loose<'de>) -> Self {
        Self(match value {
            Loose::Nothing => Vec::new(),
            Loose::Text(_) => vec![Block {
                kind: Loose::Text(Cow::Borrowed("text")),
                text: value,
                ..Block::default()
            }],
            _ => vec![Block::default()],
        })
    }

    fn list<A: SeqAccess<'de>>(mut seq: A) -> Result<Self, A::Error> {
        let mut blocks = Vec::new();
        while let Some(block) = seq.next_element()? {
            blocks.push(block);
        }
        Ok(Self(blocks))
    }
}

impl<'de: 'a, 'a, F: Deserialize<'de> + Default> Deserialize<'de> for Blocks<'a, F> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        any(deserializer)
    }
}

impl<'a, F> Blocks<'a, F> {
    /// Its words, without those that the harness put in by itself.
    fn into_text(self) -> Cow<'a, str> {
        let texts = self.0.into_iter().filter_map(|block| {
            let is_text = block.kind.text() == "text";
            let text = block.text.into_text();
            (is_text && !text.is_empty() && !text.starts_with("<system-reminder>")).then_some(text)
        });
        let joined = |first, next| Cow::Owned(format!("{first}\n\n{next}"));
        texts.reduce(joined).unwrap_or_default()
    }

    /// Whether words of it came as another type than text.
    fn is_foreign(&self) -> bool {
        self.0.iter().any(Block::is_foreign)
    }
}

impl<F> Block<'_, F> {
    fn is_foreign(&self) -> bool {
        match self.kind.text() {
            "" => true,
            "text" => self.text.is_other(),
            "thinking" => self.text.is_other() || self.thinking.is_other(),
            _ => false,
        }
    }
}

/// The chat that a file below `store`, a folder `projects`, belongs to. `None` for a file that is
/// no chat: the journal of a workflow, for one.
pub(crate) fn source_of(store: &Path, file: &Path) -> Option<Source> {
    let below = file.strip_prefix(store).ok()?;
    let parts: Vec<&str> = below
        .components()
        .map(|part| match part {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect::<Option<_>>()?;
    // A chat that was brought out of a home that went, and found its name taken, is the same chat.
    let whole = parts.last()?.strip_suffix(".jsonl")?;
    let name = whole
        .rsplit_once(".rescued-")
        .filter(|(_, number)| number.bytes().all(|sign| sign.is_ascii_digit()))
        .map_or(whole, |(name, _)| name)
        .to_owned();
    match parts[..] {
        [_, _] => Some(Source {
            chat: name.clone(),
            name,
            parent: None,
        }),
        [_, parent, "subagents", ..] if name.starts_with("agent-") => Some(Source {
            chat: format!("{parent}.{name}"),
            name,
            parent: Some(parent.to_owned()),
        }),
        _ => None,
    }
}

/// Puts on the card of a helper what `agent-<id>.meta.json` beside its chat says.
pub(crate) fn about_helper(bytes: &[u8], card: &mut Card) {
    let Ok(helper) = serde_json::from_slice::<Helper<'_, IgnoredAny>>(bytes) else {
        return;
    };
    let said = |text: Loose<'_>| {
        let text = text.into_text();
        (!text.is_empty()).then(|| text.into_owned())
    };
    card.agent = said(helper.kind);
    card.title = said(helper.title);
    card.call = said(helper.call);
}

/// Reads one whole line of a chat, which may be a helper's. `None` when it is no JSON.
pub(crate) fn read<'a, F: Deserialize<'a> + Default>(
    line: &'a [u8],
    is_helper: bool,
    known: &mut Known,
    card: &mut Card,
) -> Option<Heard<'a, F>> {
    let line: Line<'a, F> = serde_json::from_slice(line).ok()?;
    if line.is_side.is() && !is_helper {
        // Older versions wrote a helper's lines into the chat of its parent. They count, and are
        // no part of what the two said to each other.
        let heard = hear(line, is_helper, &mut known.clone(), &mut Card::default());
        return Some(Heard {
            pieces: Vec::new(),
            ..heard
        });
    }
    Some(hear(line, is_helper, known, card))
}

fn hear<'a, F: Default>(
    mut line: Line<'a, F>,
    is_helper: bool,
    known: &mut Known,
    card: &mut Card,
) -> Heard<'a, F> {
    let at = line.at.text().parse().ok();
    known.at = at.or(known.at);
    card_of(&line, at, card);
    let chat_it_came_from = line.fork.chat.text().to_owned();
    let mut reader = Reader {
        id: std::mem::take(&mut line.id).into_text(),
        is_helper,
        known,
        pieces: Vec::new(),
    };
    let reply = reader.hear(line);
    let Reader { id, pieces, .. } = reader;
    if let Some(reply) = &reply {
        let given = reply.input.saturating_add(reply.cache_read);
        card.context = given.saturating_add(reply.cache_write);
    }
    let last = pieces.iter().rev().find_map(|piece| piece.begins.as_ref());
    if let (false, Some(last)) = (chat_it_came_from.is_empty(), last) {
        card.fork = Some((chat_it_came_from, last.clone().into_owned()));
    }
    Heard {
        at,
        id,
        pieces,
        reply,
    }
}

/// Takes from the line what a card shows, but for the words.
fn card_of<F>(line: &Line<'_, F>, at: Option<Time>, card: &mut Card) {
    card.started = card.started.or(at);
    card.active = card.active.max(at);
    if card.folder.is_empty() {
        line.folder.text().clone_into(&mut card.folder);
    }
    if !line.branch.text().is_empty() && line.branch.text() != card.branch {
        line.branch.text().clone_into(&mut card.branch);
    }
    let entry = line.entry.text();
    if (!entry.is_empty() && !entry.starts_with("sdk"))
        || line.prompt_source.text() == "typed"
        || line.session_kind.text() == "bg"
    {
        card.by_program = Some(false);
    } else if !entry.is_empty() {
        card.by_program.get_or_insert(true);
    }
    let (title, is_named) = match line.kind.text() {
        "custom-title" => (&line.name, true),
        "ai-title" => (&line.title, false),
        "summary" => (&line.summary, false),
        "agent-setting" if !line.agent.text().is_empty() => {
            card.agent = Some(line.agent.text().to_owned());
            return;
        }
        _ => return,
    };
    if !title.text().is_empty() && (is_named || !card.is_named) {
        card.title = Some(title.text().to_owned());
        card.is_named = is_named;
    }
}

struct Reader<'k, 'a, F> {
    id: Cow<'a, str>,
    is_helper: bool,
    known: &'k mut Known,
    pieces: Vec<Piece<'a, F>>,
}

impl<'a, F: Default> Reader<'_, 'a, F> {
    /// A new item. It has this id when the contract takes it and no other item of the line has it,
    /// else one of its own, made of `word` and its place.
    fn begin(&mut self, id: Cow<'a, str>, word: &str, what: What<'a, F>) -> u64 {
        self.known.places += 1;
        let place = self.known.places;
        let mut others = self.pieces.iter();
        let is_free = others.all(|piece| piece.begins.as_ref() != Some(&id));
        let id = if is_free && ItemId::new(&*id).is_ok() {
            id
        } else {
            Cow::Owned(format!("{word}-{place}"))
        };
        self.pieces.push(Piece {
            place,
            begins: Some(id),
            what,
        });
        place
    }

    /// A new item beside the one that has the id of the line: it has `word` behind that.
    fn begin_beside(&mut self, word: &str, what: What<'a, F>) -> u64 {
        let id = if self.id.is_empty() {
            Cow::Borrowed("")
        } else {
            Cow::Owned(format!("{}.{word}", self.id))
        };
        self.begin(id, word, what)
    }

    fn go_on(&mut self, place: u64, what: What<'a, F>) {
        self.pieces.push(Piece {
            place,
            begins: None,
            what,
        });
    }

    fn mark(&mut self, what: ItemMarkWhat, from: Option<String>, to: Option<String>) {
        let word = what.as_str().to_owned();
        let mark = What::Mark {
            what,
            from,
            to,
            before: None,
            after: None,
        };
        self.begin_beside(&word, mark);
    }

    /// Marks another model, effort or mode than before.
    fn mark_new(&mut self, what: ItemMarkWhat, now: &str) {
        let known = match what {
            ItemMarkWhat::Model => &mut self.known.model,
            ItemMarkWhat::Effort => &mut self.known.effort,
            _ => &mut self.known.mode,
        };
        if now.is_empty() || now == known {
            return;
        }
        let before = std::mem::replace(known, now.to_owned());
        if !before.is_empty() {
            self.mark(what, Some(before), Some(now.to_owned()));
        }
    }

    fn note(&mut self, say: Cow<'a, str>, is_raw: bool) {
        self.begin(self.id.clone(), "note", What::Note { say, is_raw });
    }

    /// The last reply said that the turn is over, or something else did.
    fn end(&mut self, how: Option<ItemTurnEndHow>, ms: Option<u64>) {
        let open = self.known.reply.as_ref().map_or(0, |reply| reply.tokens);
        let end = What::End {
            how,
            tokens: Some(self.known.spent.saturating_add(open)),
            ms,
        };
        if let Some(place) = self.known.end {
            self.go_on(place, end);
        } else {
            self.known.end = Some(self.begin_beside("end", end));
        }
    }

    /// A turn begins, unless it is the one that runs.
    fn turn(&mut self, id: &str) {
        let id = if id.is_empty() { &*self.id } else { id };
        if self.known.turn != id {
            id.clone_into(&mut self.known.turn);
            self.known.reply = None;
            self.known.spent = 0;
            self.known.end = None;
            self.known.calls.clear();
        }
    }

    fn hear(&mut self, line: Line<'a, F>) -> Option<Reply> {
        self.mark_new(ItemMarkWhat::Mode, line.mode.text());
        match line.kind.text() {
            "assistant" => return self.assistant(line),
            "user" => self.user(line),
            "system" => self.system(line),
            "attachment" if line.attachment.kind.text() == "queued_command" => {
                let queued = line.attachment;
                let is_news = queued.what.text() == "task-notification";
                let text = queued.prompt.into_text();
                self.said(text, queued.origin, is_news, "typed");
            }
            "attachment"
            | "mode"
            | "permission-mode"
            | "queue-operation"
            | "last-prompt"
            | "cost-state"
            | "atis-latch"
            | "tools-used"
            | "call-started"
            | "session-owner"
            | "agent-setting"
            | "agent-name"
            | "agent-color"
            | "custom-title"
            | "ai-title"
            | "summary"
            | "task-summary"
            | "tag"
            | "progress"
            | "pr-link"
            | "worktree-state"
            | "content-replacement"
            | "attribution-snapshot"
            | "speculation-accept"
            | "frame-link" => {}
            kind if kind.starts_with("api-request") || kind.starts_with("file-history") => {}
            _ => self.note(line.kind.into_text(), true),
        }
        None
    }

    fn user(&mut self, line: Line<'a, F>) {
        self.known.asked = self.known.at;
        if line.is_meta.is() || line.is_summary.is() {
            return;
        }
        let is_typed = line.origin.kind.text() == "human" || line.prompt_source.text() == "typed";
        let mut texts = line.message.content.0.iter().map(|block| block.text.text());
        // Older versions name no message there, and write nothing of a source at a prompt.
        let is_interruption =
            !line.interrupted.text().is_empty() || texts.any(|text| text.starts_with(INTERRUPTED));
        if is_interruption && !is_typed {
            self.end(Some(ItemTurnEndHow::Interrupted), None);
            return;
        }
        let is_denied = !line.denial.text().is_empty();
        let is_stopped = line.ended.text() == "stopped_during_run";
        let mut details = Some(line.details);
        let mut words = Vec::new();
        for block in line.message.content.0 {
            if block.kind.text() != "tool_result" {
                words.push(block);
            } else if let Some(place) = self.known.calls.remove(block.call.text()) {
                let state = match (is_stopped, is_denied, block.is_error.is()) {
                    (true, _, _) => StepState::Stopped,
                    (_, true, _) => StepState::Denied,
                    (_, _, true) => StepState::Failed,
                    _ => StepState::Done,
                };
                let result = What::Result {
                    state,
                    content: block.content,
                    details: details.take().unwrap_or_default(),
                };
                self.go_on(place, result);
            }
        }
        let words = Blocks(words);
        let is_other = |block: &Block<'_, F>| !matches!(block.kind.text(), "" | "text");
        let has_others = words.0.iter().any(is_other);
        if words.is_foreign() {
            self.note(line.kind.into_text(), true);
        }
        let text = words.into_text();
        if text.is_empty() {
            if has_others {
                // A picture alone, or a kind of block that nobody here knows.
                self.turn(line.prompt.text());
                self.note(Cow::Borrowed("user"), true);
            }
            return;
        }
        self.turn(line.prompt.text());
        let number = line.position.prompt.count();
        if line.origin.kind.text() == "human" && number > 0 {
            if number <= self.known.prompt {
                self.mark(ItemMarkWhat::Rewound, None, None);
            }
            self.known.prompt = number;
        }
        let is_news = line.origin.kind.text() == "task-notification";
        self.said(text, line.origin, is_news, line.prompt_source.text());
    }

    /// A prompt, or one of the texts that the harness puts in the place of one.
    fn said(&mut self, text: Cow<'a, str>, origin: Origin<'a, F>, is_news: bool, source: &str) {
        if is_news || text.starts_with("<task-notification>") {
            let say = within(&text, "summary").map(ToOwned::to_owned);
            self.note(say.map_or(text, Cow::Owned), false);
            return;
        }
        if text.starts_with("<local-command-caveat>") {
            return;
        }
        // The harness's own text begins with its tag.
        let begins = |tag| text.trim_start().starts_with(tag);
        let is_own = ["<local-command-", "<bash-", "<command-"]
            .into_iter()
            .any(begins);
        for output in ["local-command-stdout", "local-command-stderr"] {
            if let Some(said) = within(&text, output).filter(|_| is_own) {
                let said = without_colors(said);
                if !said.trim().is_empty() {
                    self.note(Cow::Owned(said), false);
                }
                return;
            }
        }
        if let Some(printed) = within(&text, "bash-stdout").filter(|_| is_own) {
            let errors = within(&text, "bash-stderr").unwrap_or_default();
            self.note(
                Cow::Owned(without_colors(&format!("{printed}{errors}"))),
                false,
            );
            return;
        }
        let mut text = text;
        let mut command = None;
        if !is_own {
            // A person's words, whatever tags they speak of.
        } else if let Some(name) = within(&text, "command-name") {
            let name = name.trim().trim_start_matches('/').to_owned();
            let args = within(&text, "command-args").unwrap_or_default().trim();
            if name == "clear" {
                self.mark(ItemMarkWhat::Cleared, None, None);
                return;
            }
            let args = args.to_owned();
            text = Cow::Owned(format!("/{name} {args}").trim_end().to_owned());
            command = Some((name, args));
        } else if let Some(typed) = within(&text, "bash-input") {
            text = Cow::Owned(format!("!{typed}"));
        }
        let by = match origin.kind.text() {
            "plugin" => By::Program(Some(origin.name.into_text())),
            _ if self.is_helper => By::Parent,
            "automation" => By::Automation,
            "" if source == "sdk" => By::Program(None),
            "human" | "" => By::Person,
            _ => By::Unknown,
        };
        let message = What::Message { text, by, command };
        self.begin(self.id.clone(), "message", message);
    }

    fn system(&mut self, line: Line<'a, F>) {
        match line.part.text() {
            "turn_duration" => {
                // One that says nothing of a reply has no turn to end.
                if self.known.end.is_some() || self.known.reply.is_some() {
                    let how = self.known.end.is_none().then_some(ItemTurnEndHow::Stopped);
                    self.end(how, Some(line.ms.count()));
                }
            }
            "local_command" => {
                self.said(line.content.into_text(), Origin::default(), false, "typed");
            }
            "compact_boundary" => {
                let count = |tokens: &Loose<'_>| Some(tokens.count()).filter(|count| *count > 0);
                let what = What::Mark {
                    what: ItemMarkWhat::Compacted,
                    from: None,
                    to: None,
                    before: count(&line.compaction.before),
                    after: count(&line.compaction.after),
                };
                self.begin(self.id.clone(), "compacted", what);
            }
            "api_error" => self.mark(ItemMarkWhat::Retried, None, None),
            "microcompact_boundary" | "stop_hook_summary" | "file_snapshot" => {}
            _ if line.content.text().is_empty() => self.note(line.part.into_text(), true),
            _ => self.note(without_colors(line.content.text()).into(), false),
        }
    }

    fn assistant(&mut self, line: Line<'a, F>) -> Option<Reply> {
        let message = line.message;
        let model = message.model.text().to_owned();
        if model == OWN {
            if message.content.is_foreign() {
                self.note(line.kind.into_text(), true);
                return None;
            }
            let text = message.content.into_text();
            if line.is_error.is() {
                self.note(text, false);
                self.end(Some(ItemTurnEndHow::Stopped), None);
            } else if text == NOTHING_SAID {
                self.mark(ItemMarkWhat::Resumed, None, None);
            } else {
                self.note(text, false);
            }
            return None;
        }
        let usage = message.usage;
        let reply = Reply {
            id: message.id.text().to_owned(),
            model,
            at: self.known.at,
            asked: self.known.asked,
            input: usage.input.count(),
            output: usage.output.count(),
            cache_read: usage.cache_read.count(),
            cache_write: usage.cache_write.count(),
            cache_write_5m: usage.cache_parts.short.count(),
            cache_write_1h: usage.cache_parts.long.count(),
            is_fast: usage.speed.text() == "fast",
        };
        self.reply(&reply, line.effort.text());
        for block in message.content.0 {
            self.block(block, line.thought_ms.count(), line.is_cut.is());
        }
        match message.stop.text() {
            "end_turn" | "stop_sequence" => self.end(Some(ItemTurnEndHow::Done), None),
            "refusal" | "max_tokens" => self.end(Some(ItemTurnEndHow::Stopped), None),
            _ => {}
        }
        Some(reply)
    }

    /// Counts the line for its turn, and marks another model or effort than before.
    fn reply(&mut self, reply: &Reply, effort: &str) {
        let tokens = reply.input.saturating_add(reply.output);
        if let Some(open) = &mut self.known.reply
            && open.id == reply.id
        {
            open.tokens = open.tokens.max(tokens);
            return;
        }
        let before = self.known.reply.replace(OpenReply {
            id: reply.id.clone(),
            answer: None,
            tokens,
        });
        if self.known.end.take().is_some() {
            // Something made the turn go on after its end.
            self.known.spent = 0;
        } else if let Some(before) = before {
            self.known.spent = self.known.spent.saturating_add(before.tokens);
        }
        self.mark_new(ItemMarkWhat::Model, &reply.model);
        self.mark_new(ItemMarkWhat::Effort, effort);
    }

    fn block(&mut self, block: Block<'a, F>, thought_ms: u64, is_cut: bool) {
        match block.kind.text() {
            "redacted_thinking" => {}
            kind if block.is_foreign() => {
                let say = if kind.is_empty() { "assistant" } else { kind };
                self.note(Cow::Owned(say.to_owned()), true);
            }
            kind @ ("text" | "thinking") => {
                let thinking = (kind != "text").then(|| block.thinking.into_text());
                let text = block.text.into_text();
                if text.is_empty() && thinking.as_deref().is_none_or(str::is_empty) {
                    return;
                }
                let more = What::Answer {
                    thinking,
                    text,
                    thought_ms,
                    is_cut,
                };
                let answer = self.known.reply.as_ref().and_then(|reply| reply.answer);
                if let Some(place) = answer {
                    self.go_on(place, more);
                } else {
                    let place = self.begin(self.id.clone(), "answer", more);
                    if let Some(reply) = &mut self.known.reply {
                        reply.answer = Some(place);
                    }
                }
            }
            "tool_use" | "server_tool_use" | "mcp_tool_use" => {
                let id = block.id.into_text();
                let call = What::Call {
                    tool: block.name.into_text(),
                    input: block.input,
                };
                if id.is_empty() {
                    // No result can name it.
                    self.begin_beside("step", call);
                } else {
                    let place = self.begin(id.clone(), "step", call);
                    self.known.calls.insert(id.into_owned(), place);
                }
            }
            // What a tool of the vendor gave stands in the reply itself.
            _ if !block.call.text().is_empty() => {
                if let Some(place) = self.known.calls.remove(block.call.text()) {
                    let result = What::Result {
                        state: StepState::Done,
                        content: block.content,
                        details: F::default(),
                    };
                    self.go_on(place, result);
                }
            }
            _ => {
                let say = block.kind.into_text();
                self.begin_beside("block", What::Note { say, is_raw: true });
            }
        }
    }
}

/// What stands between `<tag>` and `</tag>`.
fn within<'t>(text: &'t str, tag: &str) -> Option<&'t str> {
    let (_, rest) = text.split_once(&format!("<{tag}>"))?;
    Some(
        rest.split_once(&format!("</{tag}>"))
            .map_or(rest, |(within, _)| within),
    )
}

/// The text without the signs that color it in a terminal.
fn without_colors(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut parts = text.split("\u{1b}[");
    plain.push_str(parts.next().unwrap_or_default());
    for part in parts {
        let end = part.find(|sign: char| sign.is_ascii_alphabetic());
        plain.push_str(end.map_or("", |end| &part[end + 1..]));
    }
    plain
}
