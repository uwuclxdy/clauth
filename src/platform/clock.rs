//! The clock: wall time, boot time, and sleeping until a moment. Everything that waits is handed
//! one when it is made, so a test hands in one that stands still.

use std::{future::Future, pin::pin, time::Duration};

use jiff::{Timestamp, tz::TimeZone};

use crate::types::common::Time;

/// No sleep is longer than this before the clock is read again: a timer of the system may stand
/// still while the computer sleeps, and a wall clock may be set.
const LONGEST_NAP: Duration = Duration::from_mins(1);

/// Tells the time and wakes at a moment.
#[derive(Debug, Clone)]
pub struct Clock(Kind);

#[derive(Debug, Clone)]
enum Kind {
    Real,
    #[cfg(any(test, feature = "seams"))]
    Fake(fake::Fake),
}

impl Clock {
    /// The clock of this computer.
    pub fn real() -> Self {
        Self(Kind::Real)
    }

    /// The time of day, as this computer has it.
    pub fn wall(&self) -> Time {
        match &self.0 {
            Kind::Real => Timestamp::now().into(),
            #[cfg(any(test, feature = "seams"))]
            Kind::Fake(fake) => fake.now().wall,
        }
    }

    /// The time zone of this computer. One without a name has no days that somebody else could tell.
    pub fn zone(&self) -> TimeZone {
        match &self.0 {
            Kind::Real => Some(TimeZone::system()).filter(|zone| zone.iana_name().is_some()),
            #[cfg(any(test, feature = "seams"))]
            Kind::Fake(_) => None,
        }
        .unwrap_or(TimeZone::UTC)
    }

    /// How long this computer has been up, the time it slept included.
    pub fn boot(&self) -> Duration {
        match &self.0 {
            Kind::Real => real_boot(),
            #[cfg(any(test, feature = "seams"))]
            Kind::Fake(fake) => fake.now().boot,
        }
    }

    /// Sleeps until this much of the boot time has passed.
    pub async fn until(&self, moment: Duration) {
        match &self.0 {
            Kind::Real => loop {
                let left = moment.saturating_sub(real_boot());
                if left.is_zero() {
                    return;
                }
                tokio::time::sleep(left.min(LONGEST_NAP)).await;
            },
            #[cfg(any(test, feature = "seams"))]
            Kind::Fake(fake) => fake.reached(|now| now.boot >= moment).await,
        }
    }

    /// Sleeps until this time of day.
    pub async fn until_wall(&self, moment: Time) {
        match &self.0 {
            Kind::Real => loop {
                let left = moment
                    .as_millis()
                    .saturating_sub(Time::from(Timestamp::now()).as_millis());
                let Some(left) = u64::try_from(left).ok().filter(|left| *left > 0) else {
                    return;
                };
                tokio::time::sleep(Duration::from_millis(left).min(LONGEST_NAP)).await;
            },
            #[cfg(any(test, feature = "seams"))]
            Kind::Fake(fake) => fake.reached(|now| now.wall >= moment).await,
        }
    }

    /// Holds up this thread, which has to be one that may block, for this long. A clock that stands
    /// still goes on by that much.
    pub(crate) fn nap(&self, time: Duration) {
        match &self.0 {
            Kind::Real => std::thread::sleep(time),
            #[cfg(any(test, feature = "seams"))]
            Kind::Fake(_) => self.step(time),
        }
    }

    /// Sleeps this long.
    pub async fn pass(&self, time: Duration) {
        self.until(self.boot().saturating_add(time)).await;
    }
}

/// What `work` came to, or `None` when the boot time reached `moment` first. The work is dropped
/// then.
pub(crate) async fn within<T>(
    clock: &Clock,
    moment: Duration,
    work: impl Future<Output = T>,
) -> Option<T> {
    let work = pin!(work);
    tokio::select! {
        biased;
        done = work => Some(done),
        () = clock.until(moment) => None,
    }
}

#[cfg(unix)]
fn real_boot() -> Duration {
    use rustix::time::{ClockId, clock_gettime};
    // On macOS the monotonic clock goes on while the computer sleeps; on Linux this one does.
    #[cfg(target_os = "linux")]
    let id = ClockId::Boottime;
    #[cfg(not(target_os = "linux"))]
    let id = ClockId::Monotonic;
    let now = clock_gettime(id);
    Duration::new(
        u64::try_from(now.tv_sec).unwrap_or_default(),
        u32::try_from(now.tv_nsec).unwrap_or_default(),
    )
}

#[cfg(windows)]
fn real_boot() -> Duration {
    // SAFETY: the call takes nothing and has no precondition.
    Duration::from_millis(unsafe {
        windows_sys::Win32::System::SystemInformation::GetTickCount64()
    })
}

#[cfg(any(test, feature = "seams"))]
mod fake {
    use std::{sync::Arc, time::Duration};

    use tokio::sync::watch;

    use super::{Clock, Kind};
    use crate::types::common::Time;

    #[derive(Debug, Clone, Copy)]
    pub(super) struct Now {
        pub(super) wall: Time,
        pub(super) boot: Duration,
    }

    /// A clock that stands still until somebody moves it.
    #[derive(Debug, Clone)]
    pub(super) struct Fake(Arc<watch::Sender<Now>>);

    impl Fake {
        pub(super) fn now(&self) -> Now {
            *self.0.borrow()
        }

        pub(super) async fn reached(&self, reached: impl Fn(Now) -> bool) {
            let mut moves = self.0.subscribe();
            // The sender lives in `self`, so it cannot be gone.
            let _gone = moves.wait_for(|now| reached(*now)).await;
        }

        fn move_by(&self, wall: Duration, boot: Duration) {
            self.0.send_modify(|now| {
                let millis = i64::try_from(wall.as_millis()).unwrap_or(i64::MAX);
                now.wall = Time::from_millis(now.wall.as_millis().saturating_add(millis))
                    .unwrap_or(now.wall);
                now.boot = now.boot.saturating_add(boot);
            });
        }
    }

    impl Clock {
        /// A clock that shows `wall` and moves only by [`Self::step`] and [`Self::jump`].
        pub fn fake(wall: Time) -> Self {
            Self(Kind::Fake(Fake(Arc::new(watch::Sender::new(Now {
                wall,
                boot: Duration::from_hours(1),
            })))))
        }

        /// Lets time pass and wakes whoever's moment has come. The real clock does not move.
        pub fn step(&self, time: Duration) {
            if let Kind::Fake(fake) = &self.0 {
                fake.move_by(time, time);
            }
        }

        /// Moves the wall clock alone, as it looks on a computer that slept.
        pub fn jump(&self, time: Duration) {
            if let Kind::Fake(fake) = &self.0 {
                fake.move_by(time, Duration::ZERO);
            }
        }
    }
}
