//! What the core decides about usage: the numbers of an account that have a limit, a reset or a rest,
//! and which profiles spend it.
//!
//! Everything that was read enters as one event, [`Event::Landed`], whoever asked. `account` decides
//! which reading counts, `series` what is remembered of it, `plan` the dates of a plan.

mod account;
mod alert;
mod plan;
mod series;

use std::collections::{BTreeMap, VecDeque, btree_map::Entry};

use jiff::tz::TimeZone;
use serde_json::Value;

use super::{Happened, Step, World, host, notification, profile::provider_of};
use crate::types::{
    common::{Extra, Id, Time},
    private::{
        KeptAccount, KeptFigure, Landed, Point, ProfileEntry, Reading, Row, Says, Spends, UsageRow,
        Verdict,
    },
    profile::{
        LimitReset, ProfileAccount, ProfileHeadline, ProfileId, ProfileReading, ProfileReadingState,
    },
    usage::{Usage, UsageState, UsageType},
};

/// The sessions whose last reading is remembered. A forgotten one is looked at once more, which
/// changes nothing.
const REMEMBERED: usize = 256;

/// A figure is stale at the earliest after this.
const STALE_MS: i64 = 600_000;

/// How long before its reset a window is told of.
const SOON_MS: i64 = 300_000;

/// Events can come a moment later than another that entered after them. By this much it is the clock
/// that went back.
const BACK_MS: i64 = 1_000;

const DAY_MS: i64 = 24 * 60 * 60 * 1_000;
/// How long the series are kept: each reading, and each hour. The days stay.
const KEPT_RAW_MS: i64 = 7 * DAY_MS;
const KEPT_HOURS_MS: i64 = 90 * DAY_MS;

/// The state of this domain.
#[derive(Debug, Default)]
pub struct Part {
    accounts: BTreeMap<String, KeptAccount>,
    /// Which accounts each profile spends, one for each vendor.
    spends: BTreeMap<ProfileId, Vec<Spends>>,
    recent: BTreeMap<u32, Vec<Point>>,
    next_series: u32,
    /// The time zone of this computer.
    zone: Option<TimeZone>,
    /// How old a figure is that nobody has read again in time.
    stale_ms: i64,
    /// When old rows are taken away next. `None` in a host that does not stay.
    next_thinning: Option<Time>,
    /// The last reading of each session, the oldest first. A status line paints one again and
    /// again.
    seen: VecDeque<Reading>,
    /// The time of the last event, to tell a clock that went back.
    wall: Option<Time>,
}

/// What this domain hears.
#[derive(Debug, Clone)]
pub enum Event {
    /// A status line shows these figures.
    Reading {
        reading: Reading,
        /// It lay in a file, because no engine took it.
        from_file: bool,
    },
    /// Something was read, whatever it says.
    Landed(Box<Landed>),
    /// A profile signed in again, or got another key. With the account, where the login names it.
    NewLogin {
        profile: ProfileId,
        vendor: String,
        account: Option<String>,
    },
    /// A source of this profile is not asked any more.
    SwitchedOff { profile: ProfileId, source: String },
    /// The computer is in another time zone now.
    Zone { zone: TimeZone },
}

/// What this domain asks for.
#[derive(Debug)]
pub enum Effect {
    /// Find out when the last reply of the reading's chat was written.
    ReadChatEnd { reading: Reading },
    /// Take away the file of this session, unless a status line left a newer reading there.
    ForgetFile { taken: Reading },
    /// Take away every reading and every hour from before.
    Thin { raw: Time, hours: Time },
    /// Run the person's program with this sentence.
    Alert { say: String },
}

/// What clients see of a profile's usage.
#[derive(Debug)]
pub(super) struct View {
    pub(super) usage: Vec<Usage>,
    pub(super) headline: ProfileHeadline,
    pub(super) account: Option<ProfileAccount>,
    pub(super) reading: Option<ProfileReading>,
    pub(super) resets: Option<Vec<LimitReset>>,
}

impl Part {
    /// Whom to ask about each account that is known: the first of its profiles whose login the
    /// vendor has not refused. An account that several share is there once.
    pub fn askers(&self) -> BTreeMap<&str, &ProfileId> {
        let mut askers = BTreeMap::new();
        for (profile, spends) in &self.spends {
            for spends in spends.iter().filter(|spends| !spends.is_refused) {
                askers.entry(spends.account.as_str()).or_insert(profile);
            }
        }
        askers
    }

    /// When the date changes on this computer.
    pub(super) fn next_day(&self, now: Time) -> Option<Time> {
        plan::next_day(now, self.zone())
    }

    /// The time zone in which its days begin.
    pub fn zone(&self) -> &TimeZone {
        const UTC: &TimeZone = &TimeZone::UTC;
        self.zone.as_ref().unwrap_or(UTC)
    }

    /// What a profile spends at this vendor. Until the vendor names the account, it is the
    /// profile's own.
    fn spends_mut(&mut self, profile: &ProfileId, vendor: &str) -> &mut Spends {
        let spends = self.spends.entry(profile.clone()).or_default();
        let known = spends.iter().position(|spends| spends.vendor == vendor);
        let place = known.unwrap_or_else(|| {
            let since = Time::from_millis(0).expect("1970 is a time");
            spends.push(Spends {
                vendor: vendor.to_owned(),
                account: own_account(profile, vendor, since),
                since,
                is_refused: false,
            });
            spends.len() - 1
        });
        &mut spends[place]
    }

    /// Everything that clients see of this profile's usage.
    pub(super) fn view(&self, entry: &ProfileEntry, now: Time) -> View {
        let home = provider_of(&entry.harness).id;
        let mut spends: Vec<&Spends> = self.spends.get(&entry.id).into_iter().flatten().collect();
        let vendors = spends.len();
        // The vendor of the harness's own login has the plain ids, and with it the account.
        spends.sort_by_key(|spends| spends.vendor != home.as_str());
        let accounts: Vec<(&Spends, &KeptAccount)> = spends
            .iter()
            .filter_map(|spends| Some((*spends, self.accounts.get(&spends.account)?)))
            .collect();
        let mut usage: Vec<Usage> = Vec::new();
        for (spends, account) in &accounts {
            for shown in account.figures.iter().filter_map(|it| it.shown.as_ref()) {
                let mut shown = shown.clone();
                shown.id = shown_id(&shown.id, &spends.vendor, vendors, Some(home.as_str()));
                usage.push(shown);
            }
        }
        usage.sort_by_cached_key(|it| (it.length_s.unwrap_or(u64::MAX), it.id.clone()));
        let first = accounts.first();
        View {
            headline: headline(&usage),
            account: self.account_of(entry, first.map(|(_, account)| *account), now),
            reading: first.and_then(|(spends, account)| {
                reading_of(account, spends.vendor == home.as_str(), spends.is_refused)
            }),
            resets: accounts
                .iter()
                .find_map(|(_, account)| account.resets.clone()),
            usage,
        }
    }

    fn account_of(
        &self,
        entry: &ProfileEntry,
        account: Option<&KeptAccount>,
        now: Time,
    ) -> Option<ProfileAccount> {
        let facts = account.map(|account| account.facts.clone());
        let facts = facts.unwrap_or_default();
        let week = account
            .into_iter()
            .flat_map(|account| &account.figures)
            .find(|figure| figure.id.as_str() == "7d")
            .and_then(|figure| figure.shown.as_ref()?.resets_at);
        let plan = plan::plan(entry, &facts, week, now, self.zone());
        if facts.id.is_none() && plan.is_none() {
            return None;
        }
        Some(ProfileAccount {
            id: facts.id,
            name: facts.name,
            by_hand: None,
            plan,
            extra: Extra::default(),
        })
    }
}

/// The id under which a profile shows a figure of this vendor: plain at its `home`, the one of its
/// harness's own login, else with the vendor's name, where it spends at several.
pub(crate) fn shown_id(id: &Id, vendor: &str, vendors: usize, home: Option<&str>) -> Id {
    if vendors < 2 || home.is_none_or(|home| home == vendor) {
        return id.clone();
    }
    // An id has room for both.
    let vendor = vendor.trim_start_matches("prov_");
    Id::new(format!("{id}:{vendor}")).unwrap_or_else(|_| id.clone())
}

/// A profile that has an account, and what names the account's figures there.
#[derive(Debug, Clone)]
struct Holder {
    profile: ProfileId,
    home: Option<String>,
    vendor: String,
    vendors: usize,
}

fn holders(world: &World, key: &str) -> Vec<Holder> {
    let holder = |(profile, spends): (&ProfileId, &Vec<Spends>)| {
        let its = spends.iter().find(|it| it.account == key)?;
        let entry = world.setting.entry(profile);
        Some(Holder {
            profile: profile.clone(),
            home: entry.map(|it| provider_of(&it.harness).id.as_str().to_owned()),
            vendor: its.vendor.clone(),
            vendors: spends.len(),
        })
    };
    world.usage.spends.iter().filter_map(holder).collect()
}

/// The key of an account that nobody but its profile knows. Each login has one of its own, because
/// it may be another account.
fn own_account(profile: &ProfileId, vendor: &str, since: Time) -> String {
    format!("{vendor}/own/{profile}/{}", since.as_millis())
}

fn headline(usage: &[Usage]) -> ProfileHeadline {
    let named = |id: &str| usage.iter().find(|usage| usage.id.as_str() == id);
    let is_stock = |usage: &&Usage| matches!(usage.r#type, UsageType::Balance | UsageType::Tokens);
    ProfileHeadline {
        short: named("5h").map(|usage| usage.id.clone()),
        long: named("7d")
            .or_else(|| named("month"))
            .map(|usage| usage.id.clone()),
        stock: usage.iter().find(is_stock).map(|usage| usage.id.clone()),
        extra: Extra::default(),
    }
}

/// How the reading of an account goes, `None` while nobody has asked for it.
fn reading_of(
    account: &KeptAccount,
    is_harness_login: bool,
    is_refused: bool,
) -> Option<ProfileReading> {
    let read_at = account.tries.values().map(|last| last.at).max()?;
    let trouble = account::trouble(account, is_harness_login, is_refused);
    let (state, say) = match trouble {
        Some(trouble) => (ProfileReadingState::Failed, Some(trouble)),
        None if account.is_silent => (ProfileReadingState::Stale, Some("stale data")),
        None => (ProfileReadingState::Live, None),
    };
    Some(ProfileReading {
        state,
        read_at: Some(read_at),
        next_read_at: None,
        say: say.map(ToOwned::to_owned),
        extra: Extra::default(),
    })
}

pub(super) fn step(world: &mut World, event: &super::Event, step: &mut Step) {
    let (now, _) = event.entered();
    let ahead = |last: Time| last.as_millis().saturating_sub(now.as_millis());
    if world.usage.wall.replace(now).map(ahead) >= Some(BACK_MS) {
        look_again(&mut world.usage, now);
    }
    match event {
        super::Event::Host(entered) => match &entered.event {
            host::Event::Started(started) => begin(world, started, now),
            host::Event::Tick => {
                let accounts: Vec<String> = world.usage.accounts.keys().cloned().collect();
                for account in accounts {
                    with_account(world, &account, step, |world, account, holders, step| {
                        pass(world, account, holders, now, step);
                    });
                }
                thin(&mut world.usage, now, step);
            }
            host::Event::LettingGo => {}
        },
        super::Event::Usage(entered) => match &entered.event {
            Event::Reading { reading, from_file } => {
                if !world.usage.seen.contains(reading) {
                    remember(world, reading);
                    step.effects.push(super::Effect::Usage(Effect::ReadChatEnd {
                        reading: reading.clone(),
                    }));
                } else if *from_file {
                    forget_file(reading, step);
                }
            }
            Event::Landed(landed) => land(world, landed, now, step),
            Event::NewLogin {
                profile,
                vendor,
                account,
            } => sign_in(world, profile, vendor, account.as_deref(), now, step),
            Event::SwitchedOff { profile, source } => {
                let vendors = world.usage.spends.get(profile).cloned().unwrap_or_default();
                for spends in vendors {
                    with_account(
                        world,
                        &spends.account,
                        step,
                        |world, account, holders, step| {
                            account::forget(account, |other| other == source);
                            refresh(world, account, holders, now, step);
                        },
                    );
                }
            }
            Event::Zone { zone } => world.usage.zone = Some(zone.clone()),
        },
        super::Event::Setting(_) => world.usage.stale_ms = stale_ms(world),
        _ => {}
    }
}

/// The person's file was read again. A profile that is not in it holds no account any more, and the
/// lines of the others can stand elsewhere.
pub(super) fn follow_profiles(world: &mut World, now: Time, step: &mut Step) {
    let World { usage, setting, .. } = world;
    usage.spends.retain(|id, _| {
        let is_there = setting.entry(id).is_some();
        if !is_there {
            let row = UsageRow::Spends(id.clone(), Vec::new());
            step.rows.push(Row::Usage(row));
        }
        is_there
    });
    let accounts: Vec<String> = usage.accounts.keys().cloned().collect();
    for account in accounts {
        judge_all(world, &account, now, step);
    }
}

/// How old a figure is that nobody has read again in time: by the setting `usage.refresh_every`.
fn stale_ms(world: &World) -> i64 {
    let every = world.setting.value("usage.refresh_every", None);
    let every_s = every.and_then(Value::as_i64);
    every_s.map_or(STALE_MS, |every| every.saturating_mul(2_000).max(STALE_MS))
}

fn begin(world: &mut World, started: &host::Started, now: Time) {
    let stale_ms = stale_ms(world);
    let part = &mut world.usage;
    let kept = started.kept.usage.clone();
    part.accounts = kept.accounts;
    part.spends = kept.spends;
    part.recent = kept.recent;
    part.next_series = kept.next_series;
    part.zone = Some(started.zone.clone());
    part.stale_ms = stale_ms;
    part.next_thinning = started.stays.then_some(now);
    // What passed while no engine ran is told at the first tick, which comes at once.
    look_again(part, now);
}

/// Works out what is shown of every account when the clock stands elsewhere. Where it went back,
/// what is dated ahead of it counts as read now, so it holds no later reading off.
fn look_again(part: &mut Part, now: Time) {
    let zone = part.zone().clone();
    let logins = part.spends.values_mut().flatten().map(|it| &mut it.since);
    for at in logins {
        *at = now.min(*at);
    }
    for account in part.accounts.values_mut() {
        let tries = account.tries.values_mut();
        let tries = tries.flat_map(|it| [Some(&mut it.at), it.answered_at.as_mut()]);
        let mut every: Vec<&mut Time> = tries.flatten().collect();
        every.extend(&mut account.answered_at);
        for figure in &mut account.figures {
            let seen = figure.answer.iter_mut().chain(&mut figure.along);
            every.extend(seen.map(|seen| &mut seen.at));
            every.extend(&mut figure.named_at);
            if let Some(series) = &mut figure.series {
                series::turn_back(series, &mut part.recent, &zone, now);
            }
        }
        for at in every {
            *at = now.min(*at);
        }
        account::look(account, now, part.stale_ms);
        for figure in &mut account.figures {
            series::set_pace(figure, &mut part.recent, now);
        }
    }
}

/// When time alone changes a figure: it ends, it ends soon, or nobody has read it again.
pub(super) fn next_deadline(world: &World) -> Option<Time> {
    let part = &world.usage;
    let after = |time: Time, ms: i64| Time::from_millis(time.as_millis().saturating_add(ms));
    let of_a_figure = |figure: &KeptFigure| {
        let shown = figure.shown.as_ref()?;
        let stale = shown.read_at.filter(|_| shown.state == UsageState::Live);
        let times = [
            ends_next(figure),
            shown
                .resets_at
                .filter(|_| shown.state != UsageState::Refilled),
            ends_soon(figure).and_then(|reset| after(reset, -SOON_MS)),
            stale.and_then(|read_at| after(read_at, part.stale_ms)),
        ];
        times.into_iter().flatten().min()
    };
    let is_held = |(key, _): &(&String, &KeptAccount)| {
        let mut every = part.spends.values().flatten();
        every.any(|spends| spends.account == **key)
    };
    let accounts = part.accounts.iter().filter(is_held);
    let of_an_account = |(_, account): (&String, &KeptAccount)| {
        let silent = account::last_answer(account).filter(|_| !account.is_silent);
        let figures = account.figures.iter().filter_map(of_a_figure);
        figures
            .chain(silent.and_then(|at| after(at, part.stale_ms)))
            .min()
    };
    accounts
        .filter_map(of_an_account)
        .chain(part.next_thinning)
        .min()
}

/// The end of the window that is shown, while nobody was told that it has come.
fn ends_next(figure: &KeptFigure) -> Option<Time> {
    let shown = figure.shown.as_ref()?;
    let reset = shown.resets_at?;
    let is_told = figure.ended.is_some() && account::is_same_window(figure.ended, Some(reset));
    (shown.r#type == UsageType::Window && !is_told).then_some(reset)
}

/// The same, while nobody was told that it comes soon.
fn ends_soon(figure: &KeptFigure) -> Option<Time> {
    let is_live = figure.shown.as_ref()?.state == UsageState::Live;
    ends_next(figure)
        .filter(|reset| is_live && !account::is_same_window(figure.announced, Some(*reset)))
}

fn remember(world: &mut World, reading: &Reading) {
    let seen = &mut world.usage.seen;
    seen.retain(|older| older.session != reading.session);
    seen.push_back(reading.clone());
    if seen.len() > REMEMBERED {
        seen.pop_front();
    }
}

fn forget_file(reading: &Reading, step: &mut Step) {
    step.effects.push(super::Effect::Usage(Effect::ForgetFile {
        taken: reading.clone(),
    }));
}

fn thin(part: &mut Part, now: Time, step: &mut Step) {
    if part.next_thinning.is_none_or(|next| next > now) {
        return;
    }
    let since = |ms: i64| Time::from_millis(now.as_millis().saturating_add(ms));
    part.next_thinning = since(DAY_MS);
    if let (Some(raw), Some(hours)) = (since(-KEPT_RAW_MS), since(-KEPT_HOURS_MS)) {
        let thin = Effect::Thin { raw, hours };
        step.effects.push(super::Effect::Usage(thin));
    }
}

/// Lets `change` work on an account beside the rest of the world, and saves what it changed.
fn with_account(
    world: &mut World,
    key: &str,
    step: &mut Step,
    change: impl FnOnce(&mut World, &mut KeptAccount, &[Holder], &mut Step),
) {
    let holders = holders(world, key);
    let mut account = world.usage.accounts.remove(key).unwrap_or_default();
    let before = without_shown(&account);
    change(world, &mut account, &holders, step);
    if without_shown(&account) != before {
        let row = UsageRow::Account(key.to_owned(), Some(Box::new(account.clone())));
        step.rows.push(Row::Usage(row));
    }
    world.usage.accounts.insert(key.to_owned(), account);
}

/// What of an account is written.
fn without_shown(account: &KeptAccount) -> KeptAccount {
    let mut account = account.clone();
    account.is_silent = false;
    for figure in &mut account.figures {
        figure.shown = None;
    }
    account
}

fn save_spends(part: &Part, profile: &ProfileId, step: &mut Step) {
    let spends = part.spends.get(profile).cloned().unwrap_or_default();
    let row = UsageRow::Spends(profile.clone(), spends);
    step.rows.push(Row::Usage(row));
}

/// Takes in something that was read.
fn land(world: &mut World, landed: &Landed, now: Time, step: &mut Step) {
    if let Some(taken) = &landed.file {
        forget_file(taken, step);
    }
    let profile = landed.on.as_ref().or_else(|| world.slot.of_claude());
    let Some(profile) = profile.cloned() else {
        return;
    };
    if landed.source.says == Says::Along && landed.read.figures.is_empty() {
        return;
    }
    let at = landed.at.min(now);
    let before = world.usage.spends.get(&profile).cloned();
    let spends = world.usage.spends_mut(&profile, landed.source.vendor);
    if at < spends.since {
        // It was true of the login before.
        return;
    }
    if landed.source.says != Says::Along {
        // Any other trouble says nothing of the login.
        spends.is_refused = match landed.read.verdict {
            Some(Verdict::Rejected) => true,
            None => false,
            Some(_) => spends.is_refused,
        };
    }
    let id = landed.read.account.id.as_ref();
    let old = id.and_then(|id| join(world, &profile, landed.source.vendor, id, step));
    let key = world.usage.spends_mut(&profile, landed.source.vendor);
    let key = key.account.clone();
    if world.usage.spends.get(&profile) != before.as_ref() {
        save_spends(&world.usage, &profile, step);
    }
    if let Some(old) = old {
        judge_all(world, &old, now, step);
    }
    let is_dead = !world.usage.askers().contains_key(key.as_str());
    with_account(world, &key, step, |world, account, holders, step| {
        // The window that ended comes before the reading of the next one.
        pass(world, account, holders, now, step);
        account::land(account, landed, at, now);
        if is_dead {
            // Nobody can read this account any more. That it was refused stays known.
            let tries = account.tries.clone();
            account::forget(account, |_| true);
            account.resets = None;
            account.tries = tries;
        }
        let part = &mut world.usage;
        let zone = part.zone().clone();
        for reading in account::readings(landed, at, now) {
            // The plan may have no such window, whatever a session shows.
            let stands = |it: &&mut KeptFigure| {
                it.id == reading.usage.id && (it.answer.is_some() || !it.along.is_empty())
            };
            if let Some(figure) = account.figures.iter_mut().find(stands) {
                series::follow(
                    figure,
                    &reading,
                    landed.source.says == Says::Along,
                    &mut part.recent,
                    &mut part.next_series,
                    &zone,
                    &mut step.rows,
                );
            }
        }
        refresh(world, account, holders, now, step);
    });
}

/// The vendor names the account of a profile. What stood on the profile's own goes over to it. The
/// key of another account that the profile had until now is given back.
fn join(
    world: &mut World,
    profile: &ProfileId,
    vendor: &str,
    id: &str,
    step: &mut Step,
) -> Option<String> {
    let key = format!("{vendor}/{id}");
    let spends = world.usage.spends_mut(profile, vendor);
    if spends.account == key {
        return None;
    }
    let old = std::mem::replace(&mut spends.account, key.clone());
    if !old.starts_with(&format!("{vendor}/own/")) {
        return Some(old);
    }
    if let Some(account) = world.usage.accounts.remove(&old) {
        step.rows.push(Row::Usage(UsageRow::Account(old, None)));
        match world.usage.accounts.entry(key) {
            Entry::Vacant(place) => drop(place.insert(account)),
            Entry::Occupied(mut known) => {
                for alert in account::merge(known.get_mut(), account) {
                    notification::drop_one(world, &alert, step);
                }
            }
        }
    }
    None
}

/// Other profiles have this account now, or they have other lines. The alerts of one that no profile
/// has are over.
fn judge_all(world: &mut World, key: &str, now: Time, step: &mut Step) {
    with_account(world, key, step, |world, account, holders, step| {
        for figure in &mut account.figures {
            alert::judge(world, figure, holders, now, step);
        }
    });
}

/// A new login takes its profile alone off the old account, and stands on a new one, or on the one
/// that it names.
fn sign_in(
    world: &mut World,
    profile: &ProfileId,
    vendor: &str,
    account: Option<&str>,
    now: Time,
    step: &mut Step,
) {
    let spends = world.usage.spends_mut(profile, vendor);
    let new = Spends {
        vendor: vendor.to_owned(),
        account: account.map_or_else(
            || own_account(profile, vendor, now),
            |id| format!("{vendor}/{id}"),
        ),
        since: now,
        is_refused: false,
    };
    let old = std::mem::replace(spends, new);
    save_spends(&world.usage, profile, step);
    judge_all(world, &old.account, now, step);
}

/// Works out what is shown of an account after something was read of it, and rings.
fn refresh(
    world: &mut World,
    account: &mut KeptAccount,
    holders: &[Holder],
    now: Time,
    step: &mut Step,
) {
    account::look(account, now, world.usage.stale_ms);
    for figure in &mut account.figures {
        series::set_pace(figure, &mut world.usage.recent, now);
        alert::judge(world, figure, holders, now, step);
    }
}

/// Lets time pass on an account: windows end, and figures get old.
fn pass(
    world: &mut World,
    account: &mut KeptAccount,
    holders: &[Holder],
    now: Time,
    step: &mut Step,
) {
    if holders.is_empty() {
        return;
    }
    account::look(account, now, world.usage.stale_ms);
    for figure in &mut account.figures {
        let soon = |reset: &Time| reset.as_millis().saturating_sub(now.as_millis()) <= SOON_MS;
        if let Some(reset) = ends_soon(figure).filter(soon) {
            figure.announced = Some(reset);
            let left_s = reset.as_millis().saturating_sub(now.as_millis()) / 1_000;
            happened(
                "usage.expiring",
                holders,
                figure,
                &[("in_s", left_s.into())],
                step,
            );
        }
        if let Some(reset) = ends_next(figure).filter(|reset| *reset <= now) {
            figure.ended = Some(reset);
            happened("usage.reset", holders, figure, &[], step);
            alert::judge(world, figure, holders, now, step);
        }
    }
}

/// Tells of something about a figure, for each profile that has it.
fn happened(
    event: &'static str,
    holders: &[Holder],
    figure: &KeptFigure,
    fields: &[(&str, serde_json::Value)],
    step: &mut Step,
) {
    for holder in holders {
        let id = shown_id(
            &figure.id,
            &holder.vendor,
            holder.vendors,
            holder.home.as_deref(),
        );
        let id = [("usage_id", id.as_str().into())];
        let named = |(name, value): &(&str, serde_json::Value)| ((*name).to_owned(), value.clone());
        step.events.push(Happened {
            event,
            on: holder.profile.clone().into(),
            fields: id.iter().chain(fields).map(named).collect(),
        });
    }
}

#[cfg(test)]
mod tests;
