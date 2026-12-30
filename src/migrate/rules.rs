//! 0.20's rules for reading a home, as `v0.20.0` writes them: the config
//! fields, the cache choice, the windows and blocks that count, and the plan
//! label — without echoing a file's text, a parser's message, or the login.
use std::collections::BTreeMap;
use std::ops::Range;

use jiff::Timestamp;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use toml_edit::{Document, Item, Key, TomlError};

use super::home::{CapBlock, OldWindow};

type Doc<'a> = Document<&'a str>;
const NOT_TOML: &str = "not TOML"; // PLACEHOLDER(copy)
const WRONG_TYPE: &str = "the wrong type"; // PLACEHOLDER(copy)
const MISSING_PROFILES: &str = "missing the field profiles"; // PLACEHOLDER(copy)
/// `Provider::from_base_url` origins; the last five are Alibaba's, the one
/// provider whose endpoint needs no key.
const PROVIDER_ORIGINS: [&str; 9] = [
    "https://api.deepseek.com",
    "https://api.z.ai",
    "https://openrouter.ai",
    "https://api.minimax.io",
    "https://token-plan.ap-southeast-1.maas.aliyuncs.com",
    "https://token-plan.cn-beijing.maas.aliyuncs.com",
    "https://coding-intl.dashscope.aliyuncs.com",
    "https://coding.dashscope.aliyuncs.com",
    "https://token-plan.maas.qwencloudapi.com",
];
const ALIBABA_FIRST: usize = 4;

fn at(text: &str, span: Option<Range<usize>>) -> Option<String> {
    let head = text.get(..span?.start)?;
    let line = head.matches('\n').count() + 1;
    let column = head.rsplit('\n').next().map_or(0, |s| s.chars().count()) + 1;
    Some(format!("line {line}, column {column}"))
}
fn fault(what: &str, position: Option<String>) -> String {
    match position {
        Some(position) => format!("{what} at {position}"),
        None => what.to_string(),
    }
}
fn parse_toml(text: &str) -> Result<Doc<'_>, String> {
    Document::parse(text).map_err(|e: TomlError| fault(NOT_TOML, at(text, e.span())))
}
fn key_position(doc: &Doc<'_>, key: &str, text: &str) -> Option<String> {
    let span = doc.key(key).and_then(Key::span);
    at(text, span.or_else(|| doc.get(key).and_then(Item::span)))
}
fn wrong(doc: &Doc<'_>, key: &str, text: &str) -> String {
    fault(WRONG_TYPE, key_position(doc, key, text))
}
fn wrong_in(doc: &Doc<'_>, key: &str, text: &str, span: Option<Range<usize>>) -> String {
    let fallback = || key_position(doc, key, text);
    fault(WRONG_TYPE, at(text, span).or_else(fallback))
}
fn string_at(doc: &Doc<'_>, key: &str, text: &str) -> Result<Option<String>, String> {
    let Some(item) = doc.get(key) else {
        return Ok(None);
    };
    match item.as_str() {
        Some(value) => Ok(Some(value.to_string())),
        None => Err(wrong(doc, key, text)),
    }
}
fn bool_at(doc: &Doc<'_>, key: &str, text: &str) -> Result<bool, String> {
    let Some(item) = doc.get(key) else {
        return Ok(false);
    };
    item.as_bool().ok_or_else(|| wrong(doc, key, text))
}
fn string_array_at(doc: &Doc<'_>, key: &str, text: &str) -> Result<Option<Vec<String>>, String> {
    let Some(item) = doc.get(key) else {
        return Ok(None);
    };
    let array = item.as_array().ok_or_else(|| wrong(doc, key, text))?;
    let mut values = Vec::new();
    for element in array {
        let value = element.as_str();
        values.push(
            value
                .ok_or_else(|| wrong_in(doc, key, text, element.span()))?
                .to_string(),
        );
    }
    Ok(Some(values))
}
fn map_at(doc: &Doc<'_>, key: &str, text: &str) -> Result<BTreeMap<String, String>, String> {
    let Some(item) = doc.get(key) else {
        return Ok(BTreeMap::new());
    };
    let table = item.as_table_like().ok_or_else(|| wrong(doc, key, text))?;
    let mut map = BTreeMap::new();
    for (name, value) in table.iter() {
        let entry = table.get_key_value(name);
        let span = entry.and_then(|(k, v)| k.span().or_else(|| v.span()));
        let text_value = value.as_str();
        map.insert(
            name.to_string(),
            text_value
                .ok_or_else(|| wrong_in(doc, key, text, span))?
                .to_string(),
        );
    }
    Ok(map)
}

/// The fields of `profiles/<name>/config.toml` that the observer reads.
#[derive(Debug, Default)]
pub(crate) struct Config {
    pub(crate) id: Option<String>,
    pub(crate) base_url: Option<String>,
    pub(crate) api_key: Option<String>,
    pub(crate) disabled: bool,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) proxy_recorded: bool,
}
pub(crate) fn parse_config(text: &str) -> Result<Config, String> {
    let doc = parse_toml(text)?;
    let id = doc.get("id").and_then(Item::as_str).map(str::to_string);
    Ok(Config {
        id,
        base_url: string_at(&doc, "base_url", text)?,
        api_key: string_at(&doc, "api_key", text)?,
        disabled: bool_at(&doc, "disabled", text)?,
        env: map_at(&doc, "env", text)?,
        proxy_recorded: proxy_recorded(&doc),
    })
}
fn proxy_recorded(doc: &Doc<'_>) -> bool {
    let Some(table) = doc.get("proxy").and_then(Item::as_table_like) else {
        return false;
    };
    let field = |key: &str| {
        let value = table.get(key).and_then(Item::as_str);
        value.map(str::trim).filter(|v| !v.is_empty())
    };
    let (Some(service), Some(_)) = (field("service"), field("account")) else {
        return false;
    };
    let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let first = service.bytes().next().is_some_and(allowed);
    service.len() <= 32 && first && service.bytes().skip(1).all(|b| allowed(b) || b == b'-')
}

#[derive(Debug, Default)]
pub(crate) struct Roster {
    pub(crate) active: Option<String>,
    pub(crate) profiles: Vec<String>,
    pub(crate) ids: BTreeMap<String, String>,
}
pub(crate) fn parse_roster(text: &str, codex: bool) -> Result<Roster, String> {
    let doc = parse_toml(text)?;
    let active = string_at(&doc, "active_profile", text)?;
    let profiles = string_array_at(&doc, "profiles", text)?;
    let ids = if codex {
        map_at(&doc, "ids", text)?
    } else {
        BTreeMap::new()
    };
    let profiles = match profiles {
        Some(profiles) => profiles,
        None if codex => Vec::new(),
        None => return Err(MISSING_PROFILES.to_string()),
    };
    Ok(Roster {
        active,
        profiles,
        ids,
    })
}

/// 0.20's `stored_usage_cache_is_third_party` and `effective_base_url`.
pub(crate) fn cache_is_third_party(config: &Config, has_credentials: bool) -> bool {
    let env = &config.env;
    let has = |k: &str| env.get(k).is_some_and(|v| !v.trim().is_empty());
    let env_token = has("ANTHROPIC_AUTH_TOKEN") || has("ANTHROPIC_API_KEY");
    let key = config.api_key.as_deref();
    let usable_key = key.is_some_and(|k| !k.trim().is_empty());
    let keep = !(has_credentials && !usable_key && !env_token);
    let base_url = config.base_url.as_deref().filter(|_| keep);
    let provider = base_url.and_then(provider_index);
    let fetchable = usable_key || provider.is_some_and(|i| i >= ALIBABA_FIRST);
    if has_credentials && !fetchable && env_token {
        return false;
    }
    let proxy = |url: &str| config.proxy_recorded && loopback_port(url).is_some();
    provider.is_some() || base_url.is_some_and(|url| config.api_key.is_some() || proxy(url))
}
fn provider_index(url: &str) -> Option<usize> {
    PROVIDER_ORIGINS
        .iter()
        .position(|origin| url_matches_host(url, origin))
}
fn url_matches_host(url: &str, base: &str) -> bool {
    let (url, base) = (url.to_ascii_lowercase(), base.to_ascii_lowercase());
    let Some(rest) = url.strip_prefix(&base) else {
        return false;
    };
    match rest.strip_prefix(':') {
        Some(after) => {
            let end = after.find(['/', '?', '#']).unwrap_or(after.len());
            after[..end].bytes().all(|b| b.is_ascii_digit())
        }
        None => rest.is_empty() || rest.starts_with(['/', '?', '#']),
    }
}
fn loopback_port(url: &str) -> Option<u16> {
    let url = url.to_ascii_lowercase();
    let rest = url.strip_prefix("http://")?;
    let (host, port) = rest.trim_end_matches('/').rsplit_once(':')?;
    let loopback = ["127.0.0.1", "localhost", "[::1]"].contains(&host);
    let digits = port.bytes().all(|b| b.is_ascii_digit());
    (loopback && digits).then(|| port.parse().ok()).flatten()
}

/// `usage_cache.json` as 0.20's `UsageInfo` parses it: the fields read here, so
/// a wrong shape in any other field is no fault.
#[derive(Debug, Deserialize)]
pub(crate) struct UsageCache {
    plan: Option<PlanInfo>,
    five_hour: Option<UsageWindow>,
    seven_day: Option<UsageWindow>,
    monthly: Option<UsageWindow>,
    #[serde(default)]
    weekly_scoped: Vec<ScopedWindow>,
    spend: Option<SpendInfo>,
    extra_usage: Option<ExtraUsage>,
    fetched_at: Option<u64>,
    five_hour_read_at: Option<u64>,
    seven_day_read_at: Option<u64>,
}
#[derive(Debug, Deserialize)]
struct UsageWindow {
    utilization: f64,
    resets_at: Option<String>,
}
#[derive(Debug, Deserialize)]
struct ScopedWindow {
    label: String,
    #[serde(flatten)]
    window: UsageWindow,
}
#[derive(Debug, Deserialize)]
struct PlanInfo {
    #[serde(default, deserialize_with = "lenient_tier")]
    tier: PlanTier,
    plan_display_name: Option<String>,
    codex_plan: Option<String>,
}
#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
enum PlanTier {
    Max(#[serde(default)] Option<u16>),
    Ultra,
    Pro,
    Team,
    Enterprise,
    Free,
    #[default]
    Unknown,
}
fn lenient_tier<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PlanTier, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).unwrap_or_default())
}
#[derive(Debug, Deserialize)]
struct SpendInfo {
    #[serde(default)]
    enabled: bool,
    percent: Option<f64>,
}
#[derive(Debug, Deserialize)]
struct ExtraUsage {
    #[serde(default)]
    is_enabled: bool,
    utilization: Option<f64>,
}
/// `third_party_cache.json` as 0.20's `ThirdPartyStats` parses it.
#[derive(Debug, Deserialize)]
pub(crate) struct ThirdPartyCache {
    #[serde(default)]
    bars: Vec<UsageBar>,
    #[serde(default)]
    best_effort: bool,
}
#[derive(Debug, Deserialize)]
struct UsageBar {
    label: String,
    pct: f64,
    resets_at: Option<String>,
    #[serde(default)]
    inference_quota: bool,
}
pub(crate) fn parse_usage_cache(bytes: &[u8]) -> Result<UsageCache, &'static str> {
    serde_json::from_slice(bytes).map_err(|error| cache_fault(&error))
}
pub(crate) fn parse_third_party_cache(bytes: &[u8]) -> Result<ThirdPartyCache, &'static str> {
    serde_json::from_slice(bytes).map_err(|error| cache_fault(&error))
}
fn cache_fault(error: &serde_json::Error) -> &'static str {
    match error.classify() {
        serde_json::error::Category::Data => "not the shape of a cache", // PLACEHOLDER(copy)
        _ => "not JSON",                                                 // PLACEHOLDER(copy)
    }
}
fn at_secs(at_ms: u64) -> i64 {
    i64::try_from(at_ms / 1000).unwrap_or(i64::MAX)
}
fn window_is_live(resets_at: Option<&str>, at_ms: u64) -> bool {
    resets_at
        .and_then(iso_to_epoch_secs)
        .is_none_or(|reset| at_secs(at_ms) < reset)
}
/// 0.20's `iso_to_epoch_secs`: a missing zone reads as UTC and the civil date
/// is not checked against the calendar.
fn iso_to_epoch_secs(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 19 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    let part = |a: usize, b: usize| text.get(a..b)?.parse::<i64>().ok();
    let (year, month, day) = (part(0, 4)?, part(5, 7)?, part(8, 10)?);
    let (hour, minute, second) = (part(11, 13)?, part(14, 16)?, part(17, 19)?);
    let tail = text.get(19..)?;
    let after_frac = tail.strip_prefix('.').map_or(tail, |rest| {
        let end = rest.find(|c: char| !c.is_ascii_digit());
        &rest[end.unwrap_or(rest.len())..]
    });
    let offset = if after_frac.is_empty() || after_frac.starts_with('Z') {
        0
    } else {
        let sign = match after_frac.as_bytes().first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let rest = after_frac.get(1..)?;
        if rest.chars().any(|c| c != ':' && !c.is_ascii_digit()) {
            return None;
        }
        let digits: String = rest.chars().filter(|&c| c != ':').collect();
        let (hours, minutes) = match digits.len() {
            2 => (digits.parse::<i64>().ok()?, 0),
            4 => (
                digits[..2].parse::<i64>().ok()?,
                digits[2..].parse::<i64>().ok()?,
            ),
            _ => return None,
        };
        sign * (hours * 3600 + minutes * 60)
    };
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset)
}
/// 0.20's days-from-civil: days since 1970-01-01 for a proleptic Gregorian date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
pub(crate) fn ms_to_iso_z(ms: u64) -> String {
    let moment = Timestamp::from_second(at_secs(ms));
    moment.map_or_else(|_| "1970-01-01T00:00:00Z".to_string(), |m| m.to_string())
}
fn window_read_at(cache: &UsageCache, label: &str) -> Option<u64> {
    let own = match label {
        "5h" => cache.five_hour_read_at,
        "7d" => cache.seven_day_read_at,
        _ => None,
    };
    let fetched = cache.fetched_at;
    own.filter(|at| fetched.is_none_or(|f| *at > f)).or(fetched)
}

/// `profile_json::usage_windows` and `providers::ThirdPartyStats::windows_info`.
#[rustfmt::skip]
pub(crate) fn usage_windows(cache: &UsageCache, at_ms: u64) -> Vec<OldWindow> {
    let mut rows = Vec::new();
    let fixed = [("5h", &cache.five_hour), ("7d", &cache.seven_day), ("30d", &cache.monthly)];
    for (label, window) in fixed.into_iter().filter_map(|(l, w)| w.as_ref().map(|w| (l, w))) {
        if !window_is_live(window.resets_at.as_deref(), at_ms) { continue; }
        let read = window_read_at(cache, label).filter(|at| *at <= at_ms).map(ms_to_iso_z);
        rows.push(OldWindow { label: label.to_string(), used: window.utilization, resets_at: window.resets_at.clone(), read_at: read });
    }
    for row in &cache.weekly_scoped {
        if !window_is_live(row.window.resets_at.as_deref(), at_ms) { continue; }
        let read = window_read_at(cache, &row.label).filter(|at| *at <= at_ms).map(ms_to_iso_z);
        rows.push(OldWindow { label: row.label.clone(), used: row.window.utilization, resets_at: row.window.resets_at.clone(), read_at: read });
    }
    rows
}
#[rustfmt::skip]
pub(crate) fn third_party_windows(cache: &ThirdPartyCache, at_ms: u64) -> Vec<OldWindow> {
    if cache.best_effort { return Vec::new(); }
    let mut rows = Vec::new();
    for (label, marked) in [("5h", false), ("7d", false), ("30d", true)] {
        let bar = cache.bars.iter().find(|b| b.label == label && (!marked || b.inference_quota));
        let Some(bar) = bar else { continue; };
        if !window_is_live(bar.resets_at.as_deref(), at_ms) { continue; }
        rows.push(OldWindow { label: label.to_string(), used: bar.pct.clamp(0.0, 100.0), resets_at: bar.resets_at.clone(), read_at: None });
    }
    rows
}

fn is_plan_display_name(name: &str) -> bool {
    let mut chars = name.chars();
    let first = chars.next();
    let last = chars.next_back().or(first);
    first.is_some_and(char::is_alphanumeric)
        && name.chars().count() <= 40
        && last.is_some_and(|c| c.is_alphanumeric() || c == '+')
        && chars.all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '+' | '-'))
}
/// `profile_json::tier_label` without its look into the login.
pub(crate) fn claude_plan(cache: Option<&UsageCache>) -> Option<String> {
    let plan = cache?.plan.as_ref()?;
    let display = plan
        .plan_display_name
        .as_deref()
        .filter(|n| is_plan_display_name(n));
    if plan.tier == PlanTier::Unknown && display.is_none() {
        return None;
    }
    let server = display.filter(|_| plan.tier != PlanTier::Free);
    server
        .map(str::to_string)
        .or_else(|| plan.tier.short_label())
}
pub(crate) fn codex_plan(cache: Option<&UsageCache>) -> Option<String> {
    cache?.plan.as_ref()?.codex_plan.clone()
}
pub(crate) fn cap_blocks(cache: Option<&UsageCache>) -> (Option<CapBlock>, Option<CapBlock>) {
    let Some(cache) = cache else {
        return (None, None);
    };
    let block = |enabled, percent| CapBlock { enabled, percent };
    let spend = cache.spend.as_ref().map(|s| block(s.enabled, s.percent));
    let extra = cache
        .extra_usage
        .as_ref()
        .map(|e| block(e.is_enabled, e.utilization));
    (spend, extra)
}

impl PlanTier {
    fn short_label(&self) -> Option<String> {
        Some(match self {
            Self::Max(Some(20)) | Self::Ultra => "Ultra".to_string(),
            Self::Max(Some(5) | None) => "Max".to_string(),
            Self::Max(Some(n)) => format!("Max {n}x"),
            Self::Pro => "Pro".to_string(),
            Self::Team => "Team".to_string(),
            Self::Enterprise => "Enterprise".to_string(),
            Self::Free => "Free".to_string(),
            Self::Unknown => return None,
        })
    }
}
