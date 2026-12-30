//! What the core asks for outside itself. Each effect is a task with a deadline and comes back as
//! an event. Every one of them has to end before the engine lets go: a file that is written after
//! the lock is free would be written by somebody who is not the engine.

use std::{future::Future, path::Path, sync::PoisonError, time::Duration};

use tokio::sync::oneshot;

use super::{Engine, Loop, Phase, alert, blocking};
use crate::{
    core::{Effect, Event, profile, usage},
    engine::LogEvent,
    harness::claude::last_reply,
    platform::within,
    store,
    types::{
        common::Time,
        private::{Landed, Reading},
    },
    wire::{Reply, anthropic::STATUS_LINE},
};

/// How long the write of a note may take. On Windows alone a rename is tried again for 2 s.
const WRITE: Duration = Duration::from_secs(10);
/// How long a look into a chat may take.
const READ_CHAT: Duration = Duration::from_secs(5);

impl Loop {
    /// Begins an effect.
    pub(super) fn begin(&mut self, effect: Effect) {
        let engine = self.engine.clone();
        match effect {
            Effect::Profile(profile::Effect::WriteNote {
                action,
                profile,
                note,
                expected,
            }) => {
                self.under_way.insert(action.clone());
                let name = format!("profile.write_note of {action}");
                let home = engine.home().clone();
                // It gets its place in the line here, so notes land in the order in which they were
                // asked for.
                let look = engine.next_number();
                let known: Vec<_> = self.world.profile.shown.keys().cloned().collect();
                let (begin, begun) = oneshot::channel();
                let written = engine.write_file(move || {
                    // The effect may be gone with its engine.
                    let _heard = begin.send(());
                    store::set_note(&home, &profile, note.as_deref(), &expected, &known)
                });
                self.launch(name, async move {
                    // Its time begins when its turn comes. The ones before it have their own.
                    let written = async {
                        drop(begun.await);
                        timed(&engine, "profile.write_note", WRITE, written).await
                    };
                    let event = match written.await {
                        Some(Ok((result, profiles))) => profile::Event::NoteWritten {
                            action,
                            result,
                            profiles,
                            look,
                        },
                        Some(Err(_)) | None => profile::Event::NoteLost { action },
                    };
                    Some(Event::Profile(engine.entered(event)))
                });
            }
            Effect::Usage(usage::Effect::ReadChatEnd { reading }) => {
                let folder = self.claude.clone();
                self.launch("usage.read_chat_end".to_owned(), async move {
                    let at = chat_end(&engine, folder.as_path(), &reading).await;
                    let landed = status_line(reading, at, engine.clock().wall());
                    let event = usage::Event::Landed(Box::new(landed));
                    Some(Event::Usage(engine.entered(event)))
                });
            }
            Effect::Usage(usage::Effect::Alert { say }) => {
                let home = engine.home().clone();
                self.launch("usage.alert".to_owned(), async move {
                    let rang = blocking(move || alert::ring(&home, &say)).await;
                    if let Ok(Err(error)) = rang {
                        engine.log(&LogEvent::Failed {
                            what: "usage.alert_command".to_owned(),
                            why: error.to_string(),
                        });
                    }
                    None
                });
            }
            Effect::Usage(usage::Effect::Thin { raw, hours }) => {
                self.launch("usage.thin".to_owned(), async move {
                    // One piece after the other, and whoever writes meanwhile comes in between.
                    while engine.phase() < Phase::LettingGo {
                        let piece = engine.write(move |database| database.thin(raw, hours));
                        match piece.await {
                            Ok(Ok(true)) => {}
                            Ok(Ok(false)) | Err(_) => break,
                            Ok(Err(error)) => {
                                engine.log(&LogEvent::Failed {
                                    what: "usage.thin".to_owned(),
                                    why: error.to_string(),
                                });
                                break;
                            }
                        }
                    }
                    None
                });
            }
            Effect::Usage(usage::Effect::ForgetFile { taken }) => {
                let home = engine.home().clone();
                self.launch("usage.forget_file".to_owned(), async move {
                    let forgotten = blocking(move || store::forget_reading(&home, &taken)).await;
                    if let Ok(Err(error)) = forgotten {
                        engine.log(&LogEvent::Failed {
                            what: "usage.forget_file".to_owned(),
                            why: error.to_string(),
                        });
                    }
                    None
                });
            }
            #[cfg(feature = "seams")]
            Effect::Action(crate::core::action::Effect::MadeUp { action, seconds }) => {
                self.under_way.insert(action.clone());
                self.launch(format!("seam.effect of {action}"), async move {
                    engine.clock().pass(Duration::from_secs(seconds)).await;
                    let event = crate::core::action::Event::MadeUpDone { action };
                    Some(Event::Action(engine.entered(event)))
                });
            }
            #[cfg(not(feature = "seams"))]
            Effect::Action(effect) => match effect {},
            other => unreachable_effect(other),
        }
    }

    /// Runs the effect beside the loop, under a name that the log can give when it does not end.
    fn launch(
        &mut self,
        name: String,
        effect: impl Future<Output = Option<Event>> + Send + 'static,
    ) {
        let engine = self.engine.clone();
        let number = engine.next_number();
        engine
            .0
            .under_way
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(number, name);
        self.effects.spawn(async move {
            let event = effect.await;
            engine
                .0
                .under_way
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&number);
            event
        });
    }
}

/// The domains without an effect have an empty type for it, so none of theirs ever gets here.
fn unreachable_effect(effect: Effect) {
    drop(effect);
}

/// What the work gave, `None` when it took longer than it may. What it gives after that is dropped.
async fn timed<T>(
    engine: &Engine,
    effect: &str,
    longest: Duration,
    work: impl Future<Output = T>,
) -> Option<T> {
    let done = within(engine.clock(), engine.after(longest), work).await;
    if done.is_none() {
        engine.log(&LogEvent::OverDeadline {
            effect: effect.to_owned(),
            seconds: longest.as_secs(),
        });
    }
    done
}

/// What a status line showed, true at the time of the chat's last reply. Without one it says
/// nothing, and only its file goes.
fn status_line(reading: Reading, at: Option<Time>, now: Time) -> Landed {
    let input = Reply::good(serde_json::to_vec(&reading).unwrap_or_default());
    let read = at.map(|at| (STATUS_LINE.read)(&[input], at));
    Landed {
        on: None,
        source: STATUS_LINE.source,
        at: at.unwrap_or(now),
        read: read.unwrap_or_default(),
        file: Some(reading),
    }
}

/// When the last reply of the reading's chat was written.
async fn chat_end(engine: &Engine, folder: &Path, reading: &Reading) -> Option<Time> {
    let folder = folder.to_path_buf();
    let chat = reading.chat.clone();
    let now = engine.clock().wall();
    let looked = blocking(move || last_reply(&folder, Path::new(&chat), now));
    timed(engine, "usage.read_chat_end", READ_CHAT, looked)
        .await?
        .ok()?
}
