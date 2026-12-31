//! From the lines of a chat to the contract's items, as JSON and with every text whole. Whoever
//! gives them out masks and cuts them first.
//!
//! A text that the contract wants behind a [`Ref`](crate::types::common::Ref) stands whole in that
//! ref's `preview` here.

use std::{collections::BTreeMap, ops::Range};

use serde_json::{Value, json};

use super::{By, Piece, What, read, well_formed};
use crate::types::{
    common::{Time, chat_ref, spelled},
    item::StepState,
    private::chat::{Card, Chat, Known},
    session::SessionId,
};

/// Items that are being made out of the lines of a chat. A page is made this way from its own
/// lines, and the topic of a chat goes on this way with each new line.
#[derive(Debug)]
pub(crate) struct Showing {
    session: String,
    parent: Option<String>,
    /// Where the session works, without a separator at its end.
    folder: String,
    /// What is known before the next line.
    pub(crate) known: Known,
    /// By their places.
    pub(crate) items: BTreeMap<u64, Value>,
    /// Those that the items at these places name.
    pub(crate) questions: BTreeMap<u64, Value>,
}

impl Showing {
    pub(crate) fn new(chat: &Chat) -> Self {
        let mut showing = Self {
            session: chat.id.clone(),
            parent: chat.parent.clone(),
            folder: String::new(),
            known: Known::default(),
            items: BTreeMap::new(),
            questions: BTreeMap::new(),
        };
        showing.works_in(&chat.card.folder);
        showing
    }

    /// Where the session works. A chat may say it after its first lines.
    pub(crate) fn works_in(&mut self, folder: &str) {
        let folder = folder.trim_end_matches(['/', '\\']);
        folder.clone_into(&mut self.folder);
    }

    /// Takes the next line. Only items of these places are made of it; whether it is part of one.
    pub(crate) fn read(&mut self, line: &[u8], places: &Range<u64>) -> bool {
        let is_helper = self.parent.is_some();
        let line = &*well_formed(line);
        // The file may have been written anew since its places were noted.
        let Some(heard) = read::<Value>(line, is_helper, &mut self.known, &mut Card::default())
        else {
            return false;
        };
        let mut is_part = false;
        for piece in heard.pieces {
            if places.contains(&piece.place) {
                is_part = true;
                self.take(&piece, line);
            }
        }
        is_part
    }

    /// Of a call that nobody waits for any more, nobody knows how it ended.
    pub(crate) fn settle(&mut self) {
        for (place, item) in &mut self.items {
            let mut calls = self.known.calls.values();
            if item["state"] == "running" && !calls.any(|call| call == place) {
                item["state"] = json!(StepState::Unknown);
            }
        }
    }

    /// The time of the last line. Where no line said one, it is the oldest there is.
    fn at(&self) -> Time {
        let at = self.known.at.or_else(|| Time::from_millis(0));
        at.expect("the epoch is a time jiff holds")
    }

    /// The path, relative to the session's folder when it lies in it.
    fn below<'p>(&self, path: &'p str) -> &'p str {
        path.strip_prefix(self.folder.as_str())
            .filter(|_| !self.folder.is_empty())
            .and_then(|rest| rest.strip_prefix(['/', '\\']))
            .unwrap_or(path)
    }

    fn take(&mut self, piece: &Piece<'_, Value>, line: &[u8]) {
        let place = piece.place;
        let item = match &piece.begins {
            Some(id) => Some(self.begin(place, id, &piece.what, line)),
            None => self.items.remove(&place),
        };
        let Some(mut item) = item else {
            return;
        };
        // Each line that it is made from makes it another one.
        item["rev"] = json!(item["rev"].as_u64().unwrap_or_default() + 1);
        self.go_on(place, &mut item, &piece.what);
        self.items.insert(place, item);
    }

    /// The part of an item that its first line decides.
    fn begin(&mut self, place: u64, id: &str, what: &What<'_, Value>, line: &[u8]) -> Value {
        let mut item = match what {
            // The contract has no message without a sender, and a wrong one is worse than none.
            What::Message {
                text,
                by: By::Unknown,
                ..
            } => self.note(place, text, Some(line)),
            What::Message { text, by, command } => {
                let by = match by {
                    By::Automation => json!({ "type": "automation" }),
                    By::Program(name) => json!({ "type": "extension", "name": name }),
                    By::Parent => json!({ "type": "session", "id": self.parent }),
                    By::Person | By::Unknown => json!({ "type": "desk" }),
                };
                let mut item = json!({ "type": "message", "text": text, "by": by });
                if let Some((name, args)) = command {
                    let args = Some(args).filter(|args| !args.is_empty());
                    item["slash_command"] = json!({ "name": name, "args": args });
                }
                item
            }
            What::Answer { .. } => json!({ "type": "answer", "text": "", "writing": false }),
            What::Call { tool, input } if tool == "AskUserQuestion" => {
                self.questions.insert(place, self.question(id, input));
                json!({ "type": "question", "question": id })
            }
            What::Call { tool, input } => self.call(place, tool, input),
            What::End { .. } => json!({ "type": "turn_end", "how": "done" }),
            What::Mark {
                what,
                from,
                to,
                before,
                after,
            } => json!({
                "type": "mark", "what": what, "from": from, "to": to, "before": before,
                "after": after,
            }),
            What::Note { say, is_raw } => self.note(place, say, is_raw.then_some(line)),
            // A result without its call never gets a place.
            What::Result { .. } => json!({}),
        };
        let turn = Some(&self.known.turn).filter(|turn| !turn.is_empty());
        for (name, value) in [
            ("id", json!(id)),
            ("rev", json!(0)),
            ("session", json!(self.session)),
            ("place", json!(place)),
            ("turn", json!(turn)),
            ("at", json!(self.at())),
        ] {
            item[name] = value;
        }
        item
    }

    /// What the harness said, with the line itself where nobody here knows what it means.
    fn note(&self, place: u64, say: &str, line: Option<&[u8]>) -> Value {
        let raw = line.map(|line| {
            let line = String::from_utf8_lossy(line.trim_ascii());
            self.reference(place, "raw", &line, "application/json")
        });
        json!({ "type": "note", "say": say, "raw": raw })
    }

    fn call(&self, place: u64, tool: &str, input: &Value) -> Value {
        // Until something says that it ended.
        let state = StepState::Running;
        let path = ["file_path", "notebook_path"]
            .iter()
            .find_map(|name| input[name].as_str());
        if let ("Write" | "Edit" | "MultiEdit" | "NotebookEdit", Some(path)) = (tool, path) {
            let mut lines = Vec::new();
            let several = input["edits"].as_array().into_iter().flatten();
            for edit in several.chain([input]) {
                for (name, is) in [
                    ("old_string", "removed"),
                    ("new_string", "added"),
                    ("content", "added"),
                    ("new_source", "added"),
                ] {
                    let text = edit[name].as_str().unwrap_or_default();
                    lines.extend(text.lines().map(|line| hunk_line(is, line)));
                }
            }
            let how = if tool == "Write" {
                "created"
            } else {
                "changed"
            };
            let hunk = json!({ "old": null, "new": null, "lines": lines });
            let file = self.change(path, how, &[hunk]);
            return json!({ "type": "change", "state": state, "files": [file] });
        }
        let whole = input.to_string();
        let subject = [
            "command",
            "file_path",
            "pattern",
            "url",
            "query",
            "path",
            "skill",
            "description",
            "prompt",
            "subject",
        ]
        .iter()
        .find_map(|name| input[name].as_str().map(|text| (*name, text)));
        let why = input["description"]
            .as_str()
            .filter(|_| subject.is_none_or(|(name, _)| name != "description"));
        json!({
            "type": "step", "verb": verb(tool), "tool": tool, "state": state, "why": why,
            "subject": subject.map_or(&*whole, |(_, text)| self.below(text)),
            "input": self.reference(place, "input", &whole, "application/json"),
        })
    }

    fn change(&self, path: &str, how: &str, hunks: &[Value]) -> Value {
        let count = |is: &str| {
            let lines = hunks.iter().filter_map(|hunk| hunk["lines"].as_array());
            lines.flatten().filter(|line| line["is"] == is).count()
        };
        json!({
            "path": self.below(path), "how": how, "added": count("added"),
            "removed": count("removed"), "hunks": hunks, "exact": false,
        })
    }

    /// The question of a call to `AskUserQuestion`. In a chat nobody can answer it any more.
    fn question(&self, id: &str, input: &Value) -> Value {
        let list = |of: &Value| of.as_array().cloned().unwrap_or_default();
        let numbered = |of: &Value| list(of).into_iter().enumerate();
        let options = |of: &Value| -> Vec<Value> {
            let options = numbered(of).map(|(number, option)| {
                json!({
                    "id": format!("o{number}"), "says": option["description"].as_str(),
                    "label": option["label"].as_str().unwrap_or_default(),
                })
            });
            options.collect()
        };
        let questions = numbered(&input["questions"]).map(|(number, asked)| {
            json!({
                "id": format!("q{number}"), "head": asked["header"].as_str(),
                "text": asked["question"].as_str().unwrap_or_default(),
                "multiple": asked["multiSelect"] == true, "options": options(&asked["options"]),
            })
        });
        json!({
            "type": "choice", "wants": { "questions": questions.collect::<Vec<_>>() }, "id": id,
            "rev": 1, "basis": 1, "right": "control", "by": "harness", "session": self.session,
            "at": self.at(), "step": id, "answerable": false, "closed": null,
        })
    }

    /// Everything that further lines, and the first one too, add to an item.
    fn go_on(&mut self, place: u64, item: &mut Value, what: &What<'_, Value>) {
        match what {
            What::Answer {
                text,
                thinking,
                thought_ms,
                is_cut,
            } => {
                append(&mut item["text"], text);
                if let Some(more) = thinking {
                    append(&mut item["thinking"]["text"], more);
                    if *thought_ms > 0 {
                        let ms = u32::try_from(*thought_ms).unwrap_or(u32::MAX);
                        item["thinking"]["seconds"] = json!(f64::from(ms) / 1_000.0);
                    }
                }
                if *is_cut {
                    item["cut"] = json!(true);
                }
            }
            What::Result {
                state,
                content,
                details,
            } => {
                let at = self.at();
                if let Some(question) = self.questions.get_mut(&place) {
                    close(question, &details["answers"], state, at);
                } else {
                    self.result(place, item, state, content, details);
                }
            }
            What::End { how, tokens, ms } => {
                for (name, value) in [
                    ("how", json!(how)),
                    ("tokens", json!(tokens)),
                    ("duration_ms", json!(ms)),
                ] {
                    if !value.is_null() {
                        item[name] = value;
                    }
                }
            }
            What::Message { .. } | What::Call { .. } | What::Mark { .. } | What::Note { .. } => {}
        }
    }

    fn result(
        &self,
        place: u64,
        item: &mut Value,
        state: &StepState,
        content: &Value,
        details: &Value,
    ) {
        item["state"] = json!(state);
        if item["type"] == "change" {
            if *state != StepState::Done {
                return;
            }
            let hunks = details["structuredPatch"].as_array().into_iter().flatten();
            let hunks: Vec<Value> = hunks.map(patch).collect();
            let file = &mut item["files"][0];
            match details["type"].as_str() {
                Some("create") => file["how"] = json!("created"),
                Some("update") => file["how"] = json!("changed"),
                _ => {}
            }
            if !hunks.is_empty() {
                let path = file["path"].as_str().unwrap_or_default();
                *file = self.change(path, file["how"].as_str().unwrap_or("changed"), &hunks);
            }
            return;
        }
        let blocks = content.as_array().into_iter().flatten();
        let texts: Vec<&str> = blocks.filter_map(|block| block["text"].as_str()).collect();
        let text = content
            .as_str()
            .map_or_else(|| texts.join("\n"), ToOwned::to_owned);
        if let Some(code) = text.strip_prefix("Exit code ") {
            let code = code.lines().next().map(str::parse::<i64>);
            item["exit_code"] = json!(code.and_then(Result::ok));
        }
        for name in ["durationMs", "totalDurationMs"] {
            if let Some(ms) = details[name].as_u64() {
                item["duration_ms"] = json!(ms);
            }
        }
        if let Some(helper) = details["agentId"].as_str() {
            let parent = self.parent.as_ref().unwrap_or(&self.session);
            item["child"] = json!(SessionId::new(format!("{parent}.agent-{helper}")).ok());
        }
        if !text.is_empty() {
            item["output"] = self.reference(place, "output", &text, "text/plain");
            item["preview"] = json!(text);
        }
    }

    fn reference(&self, place: u64, part: &str, text: &str, media: &str) -> Value {
        json!({
            "ref": chat_ref(&self.session, place, part), "bytes": text.len(),
            "media": media, "preview": text,
        })
    }
}

fn append(to: &mut Value, text: &str) {
    if text.is_empty() {
        return;
    }
    *to = match to.as_str() {
        Some(before) if !before.is_empty() => json!(format!("{before}\n\n{text}")),
        _ => json!(text),
    };
}

/// What a tool does. One that nobody here knows is used.
fn verb(tool: &str) -> &'static str {
    match tool {
        "Bash" | "PowerShell" => "run",
        "Read" => "read",
        "Glob" | "LS" => "find",
        "Grep" | "WebSearch" | "ToolSearch" | "web_search" => "search",
        "WebFetch" => "fetch",
        "Agent" | "Task" => "delegate",
        _ => "use",
    }
}

fn hunk_line(is: &str, text: &str) -> Value {
    json!({ "is": is, "text": spelled(text) })
}

/// A hunk as the harness wrote it down: each line begins with its sign.
fn patch(hunk: &Value) -> Value {
    let lines = hunk["lines"].as_array().into_iter().flatten();
    let lines = lines.filter_map(Value::as_str).filter_map(|line| {
        let signs = [('+', "added"), ('-', "removed"), (' ', "same")];
        let mut lines = signs.into_iter();
        lines.find_map(|(sign, is)| Some(hunk_line(is, line.strip_prefix(sign)?)))
    });
    json!({
        "old": hunk["oldStart"].as_u64(), "new": hunk["newStart"].as_u64(),
        "lines": lines.collect::<Vec<_>>(),
    })
}

/// Closes a question with what the harness wrote down: the labels that were chosen, by the words of
/// each question.
fn close(question: &mut Value, answers: &Value, state: &StepState, at: Time) {
    let how = match state {
        StepState::Done => "answered",
        StepState::Denied => "denied",
        StepState::Stopped => "cancelled",
        _ => "withdrawn",
    };
    let asked = question["wants"]["questions"].as_array();
    let said = asked.into_iter().flatten().filter_map(|asked| {
        let said = answers[asked["text"].as_str()?].as_str()?;
        let is_chosen = |option: &&Value| {
            let label = &option["label"];
            label == said || said.split(", ").any(|part| label == part)
        };
        let options = asked["options"].as_array().into_iter().flatten();
        let chosen: Vec<&Value> = options
            .filter(is_chosen)
            .map(|chosen| &chosen["id"])
            .collect();
        let words = chosen.is_empty().then_some(said);
        Some(json!({ "of": asked["id"], "options": chosen, "words": words }))
    });
    let answer =
        (*state == StepState::Done).then(|| json!({ "answers": said.collect::<Vec<_>>() }));
    question["closed"] = json!({ "how": how, "at": at, "answer": answer });
    question["rev"] = json!(2);
}
