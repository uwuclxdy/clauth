//! What the core decides about runs: the processes that carry sessions. A run is written down before
//! anything starts, and one that may have started is never started again.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Change, Step, World,
    action::{Asked, Asking, Came, Plan, Refusal, open_rows, unsure_rows},
    host, session,
};
use crate::types::{
    action::ActionId,
    common::{
        ActionDef, Allowed, BadInput, Builder, Can, CommonRefusal, Extra, Harness, Kind, Launch,
        LaunchRole, Reach, Right, Time, Words, read_input,
    },
    private::{EndNote, KeptEffect, LaunchNote, MayRepeat, RUN_FILES},
    profile::ProfileId,
    run::{
        Run, RunEnd, RunEndAsk, RunEndRefusal, RunId, RunInterrupt, RunInterruptRefusal, RunState,
    },
    session::{SessionStart, SessionStartRefusal},
};

/// The action behind `clauth __start`, until `session.start` stands in its place.
pub const START: &str = "seam.start";

/// The effect that makes the folder of a run.
pub(super) const ADMIT: &str = "run.admit";
/// The effect that asks a runner for something.
pub(super) const TELL: &str = "run.tell";

/// The state of this domain.
#[derive(Debug, Default)]
pub struct Part {
    pub all: BTreeMap<RunId, Run>,
}

/// What this domain hears.
#[derive(Debug, Clone)]
pub enum Event {
    /// The folder of a run came back: it is there with everything a runner needs, or why not.
    Admitted {
        action: ActionId,
        launch: Box<LaunchNote>,
        result: Admitted,
    },
    /// Somebody looked at a run, or its runner said something.
    Found { run: RunId, found: Found },
    /// Its runner did what the action wanted.
    Told { action: ActionId },
    /// Its runner may have heard it or not.
    NotTold { action: ActionId },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admitted {
    Yes,
    FolderMissing,
    /// The profile went in this very moment.
    ProfileGone,
    NotSaved,
}

/// What became of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// Its folder is there, and nobody wrote it down.
    Stray(Box<LaunchNote>),
    /// Its child runs.
    Running(Time),
    Ended(Box<EndNote>),
    /// It runs elsewhere, or nobody can say.
    Unknown,
}

/// What a runner is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wish {
    Interrupt,
    End,
}

/// What this domain asks for.
#[derive(Debug)]
pub enum Effect {
    /// Makes the folder of a run, and leaves the variables for its runner. `env` are those of the
    /// profile, with a null for each secret.
    Admit {
        action: ActionId,
        launch: Box<LaunchNote>,
        env: Value,
    },
    /// Stays with the run until it ends.
    Follow { run: RunId },
    /// Starts the runner in the place of a caller who has no terminal for it.
    Start { run: RunId },
    Tell {
        action: ActionId,
        run: RunId,
        wish: Wish,
    },
}

pub(super) fn step(world: &mut World, event: &super::Event, step: &mut Step) {
    match event {
        super::Event::Host(entered) => {
            let host::Event::Started(started) = &entered.event else {
                return;
            };
            for run in &started.kept.runs {
                step.changes.push(Change::Shown(run.clone().into()));
                if run.state != RunState::Ended && started.stays {
                    let run = run.id.clone();
                    step.effects
                        .push(super::Effect::Run(Effect::Follow { run }));
                }
                world.run.all.insert(run.id.clone(), run.clone());
            }
        }
        super::Event::Run(entered) => match &entered.event {
            Event::Admitted {
                launch,
                result: Admitted::Yes,
                ..
            } => {
                begin(world, launch, step);
                if launch.by_engine {
                    let run = launch.run.clone();
                    step.effects.push(super::Effect::Run(Effect::Start { run }));
                }
            }
            Event::Found { run, found } => find(world, run, found, step),
            Event::Admitted { .. } | Event::Told { .. } | Event::NotTold { .. } => {}
        },
        _ => {}
    }
}

/// Writes a run down that nobody has started yet.
fn begin(world: &mut World, launch: &LaunchNote, step: &mut Step) {
    if world.run.all.contains_key(&launch.run) {
        return;
    }
    let run = Builder::new(|unknown| Run {
        id: launch.run.clone(),
        rev: 1,
        session: launch.session.clone(),
        harness: launch.harness.clone(),
        version: None,
        state: RunState::Starting,
        outcome: None,
        profile: Some(launch.profile.clone()),
        follows: None,
        launch: Some(launch_of(launch)),
        limits: None,
        reach: Reach {
            by: Vec::new(),
            terminal: None,
            extra: Extra::default(),
        },
        moves: None,
        memory: None,
        started: launch.at,
        ended: None,
        died_of: None,
        can: can(true),
        unknown,
        extra: Extra::default(),
    });
    save(world, run.build(), step);
    let run = launch.run.clone();
    step.effects
        .push(super::Effect::Run(Effect::Follow { run }));
}

/// What clients see of the launch: of each variable its name.
fn launch_of(launch: &LaunchNote) -> Launch {
    let names = launch.env.iter().map(|name| (name.clone(), None));
    let spec = json!({
        "folder": launch.folder, "harness": launch.harness, "profile": launch.profile,
        "model": launch.model, "args": launch.args, "role": launch.role,
    });
    let spec: Result<Launch, _> = serde_json::from_value(spec);
    Launch {
        env: Some(names.collect()),
        ..spec.expect("every field of it was one before")
    }
}

fn can(lives: bool) -> Can {
    let actions = ["run.interrupt", "run.end"];
    let open = actions.into_iter().filter(|_| lives);
    Can(open
        .map(|action| (action.to_owned(), Allowed::Yes))
        .collect())
}

fn save(world: &mut World, run: Run, step: &mut Step) {
    step.changes.push(Change::Saved(run.clone().into()));
    world.run.all.insert(run.id.clone(), run);
}

fn find(world: &mut World, id: &RunId, found: &Found, step: &mut Step) {
    if let Found::Stray(launch) = found {
        return begin(world, launch, step);
    }
    let Some(before) = world.run.all.get(id) else {
        return;
    };
    let mut run = before.clone();
    match found {
        // Its end is taken in once.
        _ if run.state == RunState::Ended => return,
        Found::Stray(_) => {}
        Found::Running(at) => {
            run.state = RunState::Running;
            run.started = *at;
        }
        Found::Ended(end) => {
            run.state = RunState::Ended;
            run.outcome = Some(end.outcome.clone());
            run.ended = Some(end.ended);
            run.can = can(false);
        }
        Found::Unknown => run.state = RunState::Unknown,
    }
    if run != *before {
        run.rev += 1;
        save(world, run, step);
    }
}

/// Whether a run uses this profile now, as far as anybody knows.
pub(super) fn uses(world: &World, profile: &ProfileId) -> bool {
    world
        .run
        .all
        .values()
        .any(|run| run.state != RunState::Ended && run.profile.as_ref() == Some(profile))
}

/// What became of the actions that this event is about.
pub(super) fn outcomes_of(world: &World, event: &Event) -> Vec<(ActionId, Came)> {
    match event {
        Event::Admitted {
            action,
            launch,
            result,
        } => {
            // PLACEHOLDER(copy): the sentences below
            let came = match result {
                Admitted::Yes => {
                    let mut given = serde_json::Map::new();
                    given.insert("run".to_owned(), json!(launch.run));
                    Came::Done(Some(given.into()))
                }
                Admitted::FolderMissing => Came::Refused(Refusal::own(
                    SessionStartRefusal::FolderMissing,
                    "The folder is not there.",
                )),
                Admitted::ProfileGone => Came::Refused(Refusal::own(
                    SessionStartRefusal::ProfileUnusable,
                    "The profile can't be used.",
                )),
                Admitted::NotSaved => Came::Nothing,
            };
            vec![(action.clone(), came)]
        }
        // Whoever wanted it to end has that, also where it was asked first.
        Event::Found {
            run,
            found: Found::Ended(_),
        } => {
            let ended = unsure_rows(world, RunEnd::ID, run.as_str());
            let ended = ended.map(|row| (row.action.id.clone(), Came::Done(None)));
            // Whether an interrupt was in time nobody can say any more.
            let stopped = open_rows(world, RunInterrupt::ID, run.as_str());
            ended
                .chain(stopped.map(|row| (row.action.id.clone(), Came::Unknown(None))))
                .collect()
        }
        Event::Told { action } => vec![(action.clone(), Came::Done(None))],
        Event::NotTold { action } => {
            vec![(action.clone(), Came::Unknown(Some(out_of_reach())))]
        }
        Event::Found { .. } => Vec::new(),
    }
}

fn out_of_reach() -> Refusal {
    let say = "It runs where this clauth cannot reach it."; // PLACEHOLDER(copy)
    Refusal::common(CommonRefusal::WrongState).saying(say)
}

/// What `run.interrupt` and `run.end` have to do.
pub(super) fn plan(world: &World, asked: &Asked, with: Value, _: Time) -> Result<Plan, Refusal> {
    let new = &asked.new;
    let run = new.on.as_ref().and_then(|id| RunId::new(id).ok());
    let run = run.and_then(|id| world.run.all.get(&id));
    let run = run.ok_or_else(|| Refusal::common(CommonRefusal::NoObject))?;
    super::action::expect_of(run, &Kind::Run, new, &with)?;
    let is_over = run.state == RunState::Ended;
    let tell = |wish, may_repeat| KeptEffect {
        name: TELL.to_owned(),
        may_repeat,
        with: [
            ("run".to_owned(), json!(run.id)),
            ("wish".to_owned(), json!(wish)),
        ]
        .into_iter()
        .collect(),
    };
    if new.action == RunInterrupt::ID {
        let input = read_input::<RunInterrupt>(with).map_err(|bad| Refusal::invalid(&bad))?;
        if is_over {
            let say = "The run has ended."; // PLACEHOLDER(copy)
            return Err(Refusal::common(CommonRefusal::WrongState).saying(say));
        }
        if run.state == RunState::Unknown {
            return Err(out_of_reach());
        }
        // Nobody reads the turns of a run yet, so a named one may be over.
        if input.turn.value().is_some() {
            let say = "This turn is not running."; // PLACEHOLDER(copy)
            return Err(Refusal::own(RunInterruptRefusal::NoTurn, say));
        }
        // A second time would stop the turn after the one that was meant.
        return Ok(Plan::Begin(tell(Wish::Interrupt, MayRepeat::No)));
    }
    read_input::<RunEnd>(with).map_err(|bad| Refusal::invalid(&bad))?;
    if is_over {
        let say = "The run has ended."; // PLACEHOLDER(copy)
        return Err(Refusal::own(RunEndRefusal::Ended, say));
    }
    if run.state == RunState::Unknown {
        return Err(out_of_reach());
    }
    // Nobody can say yet whether it works at something, so the person is asked.
    // PLACEHOLDER(copy): the texts here
    Ok(Plan::Ask(
        Box::new(Asking {
            why: Some(RunEndAsk::StillWorking.word().word),
            right: Right::Control,
            title: "End this run?".to_owned(),
            body: "It may still be working.".to_owned(),
            yes: "End it",
            no: "Let it run",
            about: (Kind::Run, run.id.clone().into()),
        }),
        tell(Wish::End, MayRepeat::Yes),
    ))
}

/// What a start has to do: the launch is judged, and a run gets its id.
pub(super) fn start(
    world: &World,
    asked: &Asked,
    mut with: Value,
    now: Time,
) -> Result<Plan, Refusal> {
    let by_engine = with["by_engine"].take() == json!(true);
    let script = with["script"].take();
    // The values lie where the action brought them, and a null is a name without one.
    let env = with["spec"]["env"].as_object().into_iter().flatten();
    let names: Vec<String> = env.map(|(name, _)| name.clone()).collect();
    let input = read_input::<SessionStart>(with).map_err(|bad| Refusal::invalid(&bad))?;
    // A null came without a value, and a new start has none stored under any name.
    let is_wrong = |name: &&String| {
        world.setting.is_managed(name) || !asked.brought.contains(&format!("/spec/env/{name}"))
    };
    if let Some(name) = names.iter().find(is_wrong) {
        let name = name.replace('~', "~0").replace('/', "~1");
        return Err(Refusal::invalid(&BadInput {
            field: Some(format!("/spec/env/{name}")),
            why: String::new(),
        }));
    }
    let taken = session::take(world, &input.spec)?;
    let profile = world.profile.shown.get(&taken.profile);
    let harness = Harness::meant(profile.and_then(|profile| profile.harness.as_ref()));
    let setting = |key, profile| world.setting.value(key, profile).cloned();
    let always = setting("profile.claude_args", Some(&taken.profile))
        .or_else(|| setting("session.claude_args", None))
        .filter(|_| harness.takes_claude_args());
    let env = setting("profile.env", Some(&taken.profile)).unwrap_or_else(|| json!({}));
    let of_the_profile = env
        .as_object()
        .into_iter()
        .flat_map(|env| env.keys().cloned());
    let mut env_names: Vec<String> = of_the_profile.chain(names).collect();
    env_names.sort_unstable();
    env_names.dedup();
    let note = json!({
        "v": RUN_FILES,
        "run": format!("run_{}", asked.spare),
        "session": format!("ses_{}", asked.spare),
        "harness": harness,
        "profile": taken.profile,
        "folder": input.spec.folder,
        "role": input.spec.role.unwrap_or(LaunchRole::Main),
        "at": now,
        "by_engine": by_engine,
        "inside": asked.inside,
        "model": input.spec.model,
        "always": always.unwrap_or_else(|| json!([])),
        "args": input.spec.args.unwrap_or_default(),
        "env": env_names,
        "script": script,
    });
    Ok(Plan::Begin(KeptEffect {
        name: ADMIT.to_owned(),
        may_repeat: MayRepeat::Yes,
        with: [("launch".to_owned(), note), ("env".to_owned(), env)]
            .into_iter()
            .collect(),
    }))
}

/// The effect that a kept one stands for, `None` for one that this build cannot read.
pub(super) fn effect_of(action: ActionId, effect: &KeptEffect) -> Option<Effect> {
    let part = |name: &str| effect.with.get(name).cloned();
    if effect.name == ADMIT {
        return Some(Effect::Admit {
            action,
            launch: serde_json::from_value(part("launch")?).ok()?,
            env: part("env")?,
        });
    }
    Some(Effect::Tell {
        action,
        run: serde_json::from_value(part("run")?).ok()?,
        wish: serde_json::from_value(part("wish")?).ok()?,
    })
}
