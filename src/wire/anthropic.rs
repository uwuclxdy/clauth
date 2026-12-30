//! Anthropic: `/usage` and `/profile` of a Claude login, the headers of every reply to a message, and
//! what Claude Code gives its status line.

use std::time::Duration;

use serde_json::{Map, Value};

use super::{
    Ask, Asks, Host, Login, ReadFn, Reply, Row,
    figure::{
        DAY, Figures, HOUR, fraction, id_of, object, percent, retry_after, seconds, share, text,
        time,
    },
};
use crate::types::{
    common::{Extra, Id, Number, Time},
    private::{AccountFacts, Read, Reading, Says, SeenWindow, Source, Verdict},
    profile::{LimitReset, LimitResetState, ProfileAccountPlanState},
    usage::{UsageFrom, UsageType},
};

const VENDOR: &str = "prov_anthropic";
const HOST: Host = Host::Fixed("https://api.anthropic.com");

const fn row(name: &'static str, says: Says, login: Login, read: ReadFn) -> Row {
    Row {
        source: Source {
            name,
            vendor: VENDOR,
            says,
        },
        login,
        asks: Asks::None,
        at_most_every: Duration::ZERO,
        read,
    }
}

/// The route behind Claude Code's `/usage`.
pub const USAGE: Row = Row {
    asks: Asks::Every(&[Ask {
        method: "GET",
        host: HOST,
        path: "/api/oauth/usage",
        headers: &[
            ("accept", "application/json, text/plain, */*"),
            ("content-type", "application/json"),
            ("anthropic-beta", "oauth-2025-04-20"),
            ("user-agent", "claude-cli/{version} (external, cli)"),
        ],
    }]),
    ..row("anthropic.usage", Says::Everything, Login::Harness, usage)
};

/// The route that knows the account and its plan.
pub const PROFILE: Row = Row {
    asks: Asks::Every(&[Ask {
        method: "GET",
        host: HOST,
        path: "/api/oauth/profile",
        headers: &[
            ("accept", "application/json, text/plain, */*"),
            ("content-type", "application/json"),
            ("user-agent", "axios/1.15.2"),
            ("cache-control", "no-cache"),
        ],
    }]),
    at_most_every: Duration::from_hours(1),
    ..row("anthropic.profile", Says::ItsPart, Login::Harness, profile)
};

/// The headers of the reply to clauth's own message of one token: the only answer that a long-lived
/// token gets.
pub const PROBE: Row = Row {
    at_most_every: Duration::from_mins(1),
    ..row("anthropic.probe", Says::ItsPart, Login::LongLived, headers)
};

/// The headers of a session's reply.
pub const HEADERS: Row = row("anthropic.headers", Says::Along, Login::Harness, headers);

/// What Claude Code gives its status line. The body of the reply is a [`Reading`].
pub const STATUS_LINE: Row = row(
    "anthropic.status_line",
    Says::Along,
    Login::Harness,
    status_line,
);

/// The two windows of a subscription.
const SHORT: &str = "5h";
const LONG: &str = "7d";
const WEEK_S: u64 = 7 * DAY;

/// The families of models that a weekly window can be for.
const FAMILIES: [&str; 5] = ["fable", "haiku", "mythos", "opus", "sonnet"];

// ---- /usage

/// What `/usage` says. `limits` comes first, the older fields beside it fill in what it leaves out.
pub fn usage(replies: &[Reply], at: Time) -> Read {
    let body = match body_of(replies, at) {
        Ok(body) => body,
        Err(verdict) => return Read::of(verdict),
    };
    let known = ["five_hour", "seven_day", "limits", "cedar_ember"];
    if !known.iter().any(|key| body.contains_key(*key)) {
        return Read::of(Verdict::Failed);
    }
    let mut figures = Figures::new(UsageFrom::Usage, at);
    let limits = body.get("limits").and_then(Value::as_array);
    for limit in limits.into_iter().flatten() {
        let resets_at = time(limit.get("resets_at"));
        let used = percent(limit.get("percent"));
        let Some(kind) = text(limit.get("kind")) else {
            continue;
        };
        if kind != "weekly_scoped" {
            add(&mut figures, kind, used, resets_at);
        } else if let Some((scope, is_model)) = scope_of(&limit["scope"]) {
            week_of(&mut figures, scope, is_model, used, resets_at);
        }
    }
    for (word, window) in &body {
        let is_there = figure_of(word).is_some_and(|id| figures.has(&id));
        if window.is_object() && !is_there {
            let used = percent(window.get("utilization"));
            add(&mut figures, word, used, time(window.get("resets_at")));
        }
    }
    credits(&mut figures, body.get("spend").unwrap_or(&Value::Null));
    let mut read = figures.finish();
    let has = |length| read.figures.iter().any(|it| it.length_s == Some(length));
    let is_unread = read.unread.iter().any(|id| id == SHORT);
    // A weekly window without a short one says that the plan has none.
    let is_known = has(5 * HOUR) || (has(WEEK_S) && !is_unread);
    read.account.has_short_window = is_known.then(|| has(5 * HOUR));
    read.resets = body.get("cedar_ember").and_then(resets);
    read
}

/// Adds the window that Anthropic means by this word.
fn add(figures: &mut Figures, word: &str, used: Option<Number>, resets_at: Option<Time>) {
    let id = figure_of(word);
    match id.as_deref().map(|id| id.split_once(':').ok_or(id)) {
        Some(Ok((_, family))) => week_of(figures, family, true, used, resets_at),
        Some(Err(SHORT)) => figures.window(5 * HOUR, None, used, resets_at),
        Some(Err(_)) => figures.window(WEEK_S, None, used, resets_at),
        // Whatever has a share and an end is a window, and without an end nobody knows what it is.
        None => figures.unknown_window(word, used, resets_at),
    }
}

/// The figure behind one of Anthropic's words, in a list, in a body, in what a reset refills or in a
/// header.
fn figure_of(word: &str) -> Option<String> {
    let family = match word {
        "session" | "five_hour" | "5h" => return Some(SHORT.to_owned()),
        "weekly_all" | "seven_day" | "7d" => return Some(LONG.to_owned()),
        // Claude Code calls it the "Fable limit" (measured 2026-10-14, 2.1.300).
        "seven_day_overage_included" | "7d_oi" => "fable",
        _ => word.strip_prefix("seven_day_")?,
    };
    FAMILIES
        .contains(&family)
        .then(|| format!("{LONG}:{family}"))
}

/// What a scoped window counts, and whether that is a model: `{"model": {"display_name": "Fable"}}`,
/// or a surface as a text or as an object with a name.
fn scope_of(scope: &Value) -> Option<(&str, bool)> {
    let (model, surface) = (&scope["model"], &scope["surface"]);
    let of_model = text(model.get("display_name")).map(|name| (name, true));
    of_model.or_else(|| {
        let names = [
            Some(surface),
            surface.get("display_name"),
            surface.get("id"),
        ];
        Some((names.into_iter().find_map(text)?, false))
    })
}

/// Adds the weekly window of one model family, or of one surface.
fn week_of(
    figures: &mut Figures,
    scope: &str,
    is_model: bool,
    used: Option<Number>,
    resets_at: Option<Time>,
) {
    let word = id_of(scope);
    let family = word
        .split('-')
        .find(|part| is_model && FAMILIES.contains(part))
        .unwrap_or(&word);
    let mut name = scope.to_owned();
    if let Some(first) = name.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    figures.share(&format!("{LONG}:{family}"), used, resets_at, |figure| {
        figure.name = format!("{LONG} {name}");
        figure.length_s = Some(WEEK_S);
        figure.model = is_model.then(|| word.clone());
    });
}

/// What was spent beyond the plan, where that is switched on. The older block `extra_usage` says the
/// same without the number of its decimals.
fn credits(figures: &mut Figures, spend: &Value) {
    if spend["enabled"].as_bool() != Some(true) {
        return;
    }
    let money = |amount: &Value| {
        // Without the number of its decimals an amount has no scale.
        let decimals = i32::try_from(amount["exponent"].as_i64()?).ok()?;
        let amount_in = amount["amount_minor"].as_f64()? / 10_f64.powi(decimals);
        Some((
            text(amount.get("currency"))?.to_owned(),
            Number::new(amount_in)?,
        ))
    };
    let share = percent(spend.get("percent")).map(|share| ("percent".to_owned(), share));
    let Some((unit, used)) = money(&spend["used"]).or(share) else {
        return;
    };
    let of = money(&spend["limit"]).filter(|(currency, _)| *currency == unit);
    figures.add("spend:month", "Spend cap", UsageType::Meter, |figure| {
        figure.unit = Some(unit);
        figure.used = Some(used);
        figure.of = of.map(|(_, of)| of);
    });
}

/// The resets that an account holds, `None` where the body does not speak of them.
fn resets(program: &Value) -> Option<Vec<LimitReset>> {
    let grants = program["grants"].as_array()?;
    let reset = |grant: &Value| {
        let id = text(grant.get("id"))?;
        let left = grant["resets_left"].as_u64();
        let state = if left == Some(0) {
            LimitResetState::Spent
        } else if grant["usable_now"].as_bool() == Some(true) {
            LimitResetState::Usable
        } else {
            LimitResetState::NotNow
        };
        let clears = grant["clears"].as_array().into_iter().flatten();
        Some(LimitReset {
            id: Id::new(id).ok()?,
            name: text(grant.get("label")).unwrap_or(id).to_owned(),
            resets_what: Some(
                clears
                    .filter_map(Value::as_str)
                    .filter_map(|word| Id::new(figure_of(word).unwrap_or_else(|| id_of(word))).ok())
                    .collect(),
            ),
            state,
            until: time(grant.get("ends_at")),
            left,
            extra: Extra::default(),
        })
    };
    Some(grants.iter().filter_map(reset).collect())
}

// ---- /profile

/// What `/profile` says: whose login it is, and its plan.
pub fn profile(replies: &[Reply], at: Time) -> Read {
    let body = match body_of(replies, at) {
        Ok(body) => body,
        Err(verdict) => return Read::of(verdict),
    };
    let (account, organization) = (body.get("account"), body.get("organization"));
    if !account.is_some_and(Value::is_object) && !organization.is_some_and(Value::is_object) {
        return Read::of(Verdict::Failed);
    }
    let [account, organization] = [account, organization].map(|it| it.unwrap_or(&Value::Null));
    // One person can have a plan of their own and a seat in a team, each with its own limits.
    let id = text(account.get("uuid")).map(|person| {
        let plan = text(organization.get("uuid"));
        plan.map_or_else(|| person.to_owned(), |plan| format!("{person}:{plan}"))
    });
    let tier = text(organization.get("rate_limit_tier")).map(ToOwned::to_owned);
    let state = text(organization.get("subscription_status")).map(|status| match status {
        "active" | "trialing" => ProfileAccountPlanState::Active,
        "canceled" => ProfileAccountPlanState::Canceled,
        _ => ProfileAccountPlanState::Unknown,
    });
    Read {
        account: AccountFacts {
            // An email without the account that it belongs to names nobody.
            name: text(account.get("email"))
                .filter(|_| id.is_some())
                .map(ToOwned::to_owned),
            id,
            plan: plan_of(account, organization, tier.as_deref()),
            tier,
            state,
            has_short_window: None,
        },
        ..Read::default()
    }
}

/// The plan as Anthropic names it, else by the kind of the organisation. On a free one no other
/// name counts: a canceled plan keeps its name there.
fn plan_of(account: &Value, organization: &Value, tier: Option<&str>) -> Option<String> {
    let has = |plan: &str| account[plan].as_bool() == Some(true);
    let kind = text(organization.get("organization_type")).unwrap_or_default();
    // `default_claude_max_20x`
    let times = tier
        .and_then(|tier| tier.rsplit('_').next()?.strip_suffix('x'))
        .and_then(|times| times.parse::<u16>().ok());
    let known = match kind {
        "claude_free" | "free" => return Some("Free".to_owned()),
        "claude_max" => match times {
            Some(20) => "Ultra".to_owned(),
            Some(5) | None => "Max".to_owned(),
            Some(times) => format!("Max {times}x"),
        },
        "claude_pro" => "Pro".to_owned(),
        "claude_team" | "claude_teams" => "Team".to_owned(),
        "claude_enterprise" => "Enterprise".to_owned(),
        "" if has("has_claude_max") => "Max".to_owned(),
        "" if has("has_claude_pro") => "Pro".to_owned(),
        kind if kind.contains("ultra") => "Ultra".to_owned(),
        _ => String::new(),
    };
    organization["plan_display_name"]
        .as_str()
        .filter(|name| is_plan_name(name))
        .map(ToOwned::to_owned)
        .or_else(|| (!known.is_empty()).then_some(known))
}

/// The rule by which Claude Code takes a plan's name: 1 to 40 letters, digits, spaces and `.+-`, of
/// which the first is a letter or a digit, and the last too or a `+`.
fn is_plan_name(name: &str) -> bool {
    let ends = |sign: Option<char>| sign.is_some_and(char::is_alphanumeric);
    (1..=40).contains(&name.chars().count())
        && ends(name.chars().next())
        && (ends(name.chars().last()) || (name.ends_with('+') && name.len() > 1))
        && name
            .chars()
            .all(|sign| sign.is_alphanumeric() || " .+-".contains(sign))
}

// ---- the headers of a reply

const UNIFIED: &str = "anthropic-ratelimit-unified-";

/// What the headers `anthropic-ratelimit-unified-<window>-utilization` and `-reset` say, on a good
/// reply and on a 429 alike.
pub fn headers(replies: &[Reply], at: Time) -> Read {
    let Some(reply) = replies.first() else {
        return Read::of(Verdict::Failed);
    };
    let verdict = match reply.status {
        200..=299 => None,
        429 => Some(limited(reply, at)),
        status => return Read::of(refusal(status, &reply.body)),
    };
    let mut figures = Figures::new(UsageFrom::Headers, at);
    for (header, _) in &reply.headers {
        let header = header.to_ascii_lowercase();
        let Some(window) = header
            .strip_prefix(UNIFIED)
            .and_then(|rest| rest.strip_suffix("-utilization"))
            .filter(|window| !window.is_empty())
        else {
            continue;
        };
        // The first of a repeated header counts, even one that cannot be read.
        let used = reply
            .header(&header)
            .and_then(|value| fraction(value.parse().ok()?));
        let resets_at = reply
            .header(&format!("{UNIFIED}{window}-reset"))
            .and_then(|value| seconds(value.parse().ok()?));
        // A grace flag, and what may be spent beyond the plan: no limits of this login.
        let is_limit = !window.starts_with("grace-") && !window.starts_with("overage");
        if used.is_some() && is_limit {
            add(&mut figures, window, used, resets_at);
        }
    }
    let read = figures.finish();
    if read.figures.is_empty() && verdict.is_none() {
        return Read::of(Verdict::Failed);
    }
    Read { verdict, ..read }
}

/// Until when a 429 refuses: by `retry-after`, and by the limiter's own reset where that is later.
fn limited(reply: &Reply, at: Time) -> Verdict {
    let reset = reply
        .header("anthropic-ratelimit-unified-reset")
        .filter(|_| reply.header("anthropic-ratelimit-unified-status") == Some("rejected"))
        .and_then(|value| seconds(value.parse().ok()?))
        .filter(|reset| *reset > at);
    Verdict::Limited {
        until: retry_after(reply, at).max(reset),
    }
}

/// The body of a good reply, or what the reply says instead.
fn body_of(replies: &[Reply], at: Time) -> Result<Map<String, Value>, Verdict> {
    let reply = replies.first().ok_or(Verdict::Failed)?;
    match reply.status {
        200..=299 => object(reply).ok_or(Verdict::Failed),
        429 => Err(limited(reply, at)),
        status => Err(refusal(status, &reply.body)),
    }
}

/// The codes that refuse the organisation, which no new login mends.
const ORGANIZATION: [&str; 6] = [
    CANCELED,
    "claude_code_key_creator_not_member",
    "restricted_regime_endpoint",
    "organization_on_hold",
    "organization_disabled",
    "ip_not_in_allowed_range",
];
/// The one of them that a canceled plan answers with.
const CANCELED: &str = "oauth_not_allowed_for_organization";

/// The codes with which a `permission_error` refuses the login itself.
const CREDENTIAL: [&str; 4] = [
    "token_expired",
    "token_revoked",
    "token_invalid",
    "credential_invalid",
];

/// What a refusal refuses. Only Anthropic's own error blames a login: a page of a firewall or of a
/// proxy comes with the same status, and a login that is called dead is not asked with again.
fn refusal(status: u16, body: &[u8]) -> Verdict {
    let body: Value = serde_json::from_slice(body).unwrap_or_default();
    let error = &body["error"];
    let code = [
        &error["details"]["error_code"],
        &error["error_code"],
        &error["code"],
    ]
    .into_iter()
    .find_map(Value::as_str);
    if let Some(code) = code.filter(|code| ORGANIZATION.contains(code)) {
        return Verdict::NoPlan(match code {
            CANCELED => ProfileAccountPlanState::Canceled,
            _ => ProfileAccountPlanState::Unknown,
        });
    }
    let is_of_the_login = match error["type"].as_str() {
        Some("authentication_error") => true,
        Some("permission_error") => {
            code.is_some_and(|code| CREDENTIAL.contains(&code))
                || text(error.get("message"))
                    .is_some_and(|message| message.contains("OAuth token has been revoked"))
        }
        _ => false,
    };
    if matches!(status, 401 | 403) && body["type"] == "error" && is_of_the_login {
        Verdict::Rejected
    } else {
        Verdict::Failed
    }
}

// ---- the status line

/// What a status line shows. It has whole seconds and no time of its own: `at` is that of the
/// session's last reply.
pub fn status_line(replies: &[Reply], at: Time) -> Read {
    let reading = replies
        .first()
        .and_then(|reply| serde_json::from_slice::<Reading>(&reply.body).ok());
    let Some(reading) = reading else {
        return Read::of(Verdict::Failed);
    };
    let mut figures = Figures::new(UsageFrom::Statusline, at);
    for (length_s, seen) in [(5 * HOUR, reading.five_hour), (WEEK_S, reading.seven_day)] {
        // It came over a socket or out of a file, so it is judged again.
        let used = seen.and_then(|seen| share(SeenWindow::new(seen.used, 1.0)?.used));
        let resets_at = seen.and_then(|seen| seconds(seen.resets_at));
        if used.is_some() && resets_at.is_some() {
            figures.window(length_s, None, used, resets_at);
        }
    }
    figures.finish()
}
