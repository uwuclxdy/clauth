//! Inline tests for `crate::pricing` — ai-pricelog distill, id resolution,
//! constraint selection, snapshot history, and per-model cost math. No
//! network: tables are built from literals and the trimmed real-index
//! fixture.

use super::*;

use std::io::Write;

use crate::logline::LogLines;
use crate::testutil::HomeSandbox;

/// Trimmed real ai-pricelog v4 index
/// (`tests/fixtures/ai-pricelog-index-trimmed.json`): real rows for the
/// claude / gpt / qwen / glm / deepseek / moonshot / grok first-party
/// representatives, dashscope's six resold rows, deepseek's own
/// `removed_at`-stamped deepseek-r1 row (the delisting pin, first-party so
/// the resold guard cannot dash it instead), one reseller source, and rows
/// marked `"synthetic": true` for shapes no live row exercises: a future
/// `effective_at`, an overlapping window pair, and a `min_tokens` volume
/// tier — every live one of those sits on openrouter, which the resold guard
/// drops (verified against the store, 2026-09-03).
const FIXTURE: &str = include_str!("../fixtures/ai-pricelog-index-trimmed.json");

/// Trimmed real ai-pricelog v4 provider registry
/// (`tests/fixtures/ai-pricelog-providers-trimmed.json`): the eight
/// vendor-carrying providers the other fixtures name plus five vendorless
/// resellers. Verbatim store bytes.
const PROVIDERS_FIXTURE: &str = include_str!("../fixtures/ai-pricelog-providers-trimmed.json");

/// Trimmed real ai-pricelog v4 alias chains
/// (`tests/fixtures/ai-pricelog-aliases-trimmed.json`): the two deepseek api
/// alias chains (`deepseek-chat`, `deepseek-reasoner`) and one null-bound
/// chain (`grok-4.5-latest`). Verbatim store bytes.
const ALIASES_FIXTURE: &str = include_str!("../fixtures/ai-pricelog-aliases-trimmed.json");

// ── helpers ──────────────────────────────────────────────────────────────────

/// The resold guard a literal catalog pair produces, distilled exactly as a
/// fetch does: the provider registry first, then the model registry against
/// it.
fn guard(models: &str, providers: &str) -> FirstParty {
    let vendors = distill_providers(providers).expect("providers distill");
    distill_catalog(models, &vendors)
        .expect("catalog distills")
        .1
}

/// The guard the fixtures' own catalog produces.
fn fixture_guard() -> FirstParty {
    guard(MODELS_FIXTURE, PROVIDERS_FIXTURE)
}

/// The canonical map the fixtures' own catalog produces.
fn fixture_canonical() -> CanonicalMap {
    let vendors = distill_providers(PROVIDERS_FIXTURE).expect("providers distill");
    distill_catalog(MODELS_FIXTURE, &vendors)
        .expect("catalog distills")
        .0
}

/// A guard naming every `(source, model_id)` pair an index JSON carries. The
/// parse-shape tests assert what a row DISTILLS to, so the catalog must not
/// be what decides whether their row survives; the resold-guard tests build a
/// real catalog with [`guard`] instead. An unparseable or shapeless JSON
/// yields an empty guard, which resells everything.
fn all_first_party(index_json: &str) -> FirstParty {
    let root: serde_json::Value =
        serde_json::from_str(index_json).unwrap_or(serde_json::Value::Null);
    let mut map: HashMap<String, HashSet<String>> = HashMap::new();
    for (source, rows) in root
        .get("sources")
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flatten()
    {
        for id in rows
            .as_object()
            .into_iter()
            .flatten()
            .map(|(id, _)| id.clone())
        {
            map.entry(source.clone()).or_default().insert(id);
        }
    }
    FirstParty(map)
}

/// One history ndjson's every `(source, model_id)` pair as first-party, the
/// line-shape counterpart of [`all_first_party`].
fn all_first_party_history(ndjson: &str) -> FirstParty {
    let mut map: HashMap<String, HashSet<String>> = HashMap::new();
    for line in ndjson.lines() {
        let Ok(row) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let (Some(source), Some(id)) = (
            row.get("source").and_then(serde_json::Value::as_str),
            row.get("model_id").and_then(serde_json::Value::as_str),
        ) else {
            continue;
        };
        map.entry(source.to_owned())
            .or_default()
            .insert(id.to_owned());
    }
    FirstParty(map)
}

/// One unconstrained price entry at the given input/output rates (cache 0).
fn entry(input: f64, output: f64) -> PriceEntry {
    PriceEntry {
        input,
        output,
        cache_read: 0.0,
        cache_write: 0.0,
        constraint: None,
        mode: None,
        window_only: false,
    }
}

/// An exact-match model at the given input/output rates.
fn eq_model(id: &str, input: f64, output: f64) -> PricedModel {
    PricedModel {
        id: id.to_owned(),
        prices: vec![entry(input, output)],
        effective_at: None,
    }
}

/// One store row applying from `day`, observed the same day.
fn applied(
    day: &'static str,
    model: PricedModel,
) -> (&'static str, &'static str, Option<PricedModel>) {
    (day, day, Some(model))
}

/// A table whose single snapshot (captured 2026-01-01) holds `models`, so any
/// query date resolves to them.
fn table(models: Vec<PricedModel>) -> PriceTable {
    PriceTable::from_parts(
        models.clone(),
        vec![RateSnapshot {
            captured: "2026-01-01".to_owned(),
            models,
        }],
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        0,
    )
}

/// The deepseek-v4 window shape: off-peak is half price; peak 01:00–04:00 and
/// 06:00–10:00Z — two whole-hour windows, i.e. two entries.
fn two_window_model() -> PricedModel {
    PricedModel {
        id: "deepseek-v4-pro".to_owned(),
        prices: vec![
            entry(0.2175e-6, 0.435e-6), // off-peak fallback
            PriceEntry {
                input: 0.435e-6,
                output: 0.87e-6,
                cache_read: 0.0,
                cache_write: 0.0,
                constraint: Some(Constraint::TimeWindow {
                    start: "01:00".to_owned(),
                    end: "04:00".to_owned(),
                }),
                mode: None,
                window_only: false,
            },
            PriceEntry {
                input: 0.435e-6,
                output: 0.87e-6,
                cache_read: 0.0,
                cache_write: 0.0,
                constraint: Some(Constraint::TimeWindow {
                    start: "06:00".to_owned(),
                    end: "10:00".to_owned(),
                }),
                mode: None,
                window_only: false,
            },
        ],
        effective_at: None,
    }
}

fn model(id: &str, input: u64, output: u64, cache_read: u64, cache_create: u64) -> ModelTokens {
    ModelTokens {
        model: id.to_owned(),
        input,
        output,
        cache_read,
        cache_create,
        ..Default::default()
    }
}

/// `got` is a resolved rate, `expected` the same rate written as a literal —
/// compared with tolerance, since `mtok / 1e6` and a `x e-N` literal do not
/// always round to the same bits.
fn assert_rate(got: Option<f64>, expected: f64) {
    let got = got.unwrap_or_else(|| panic!("expected {expected}, got None"));
    assert!(
        (got - expected).abs() < 1e-12,
        "got {got}, expected {expected}"
    );
}

// ── distill ──────────────────────────────────────────────────────────────────

#[test]
fn distill_converts_mtok_to_per_token() {
    // Real deepseek-v4-pro row: 0.66 USD/Mtok in → 6.6e-7 per token.
    let json = r#"{"version": 4, "sources": {"deepseek": {
        "deepseek-v4-pro": {"rates": {"input": 0.66, "output": 1.98, "cache_read": 0.022}}
    }}}"#;
    let models = distill(json, &all_first_party(json)).expect("distill ok");
    assert_eq!(models.len(), 1);
    let rate = &models[0].prices[0];
    assert!((rate.input - 6.6e-7).abs() < 1e-12, "got {}", rate.input);
    assert!((rate.output - 1.98e-6).abs() < 1e-12, "got {}", rate.output);
    assert!((rate.cache_read - 2.2e-8).abs() < 1e-15);
    assert_eq!(rate.cache_write, 0.0); // missing axis defaults to 0
}

#[test]
fn distill_skips_rows_with_malformed_price_fields() {
    // The index carries no tiered ladders (verified against the live index);
    // a declared rate axis of any non-numeric shape fails the whole row,
    // which the caller skips — the sibling row survives.
    let json = r#"{"version": 4, "sources": {"deepseek": {
        "bad-price-shape": {"rates": {"input": "garbage", "output": 0.42}},
        "deepseek-v3.2": {"rates": {"input": 0.28, "output": 0.42}}
    }}}"#;
    let models = distill(json, &all_first_party(json)).expect("distill ok");
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["deepseek-v3.2"]);
}

#[test]
fn distill_ignores_the_v4_keys_it_models_nothing_for() {
    // A real v4 row carries a great deal clauth prices nothing off:
    // `schema` / `source` / `model_id` / `observed_at` / `first_seen`
    // bookkeeping, `provenance`, `fees`, `limits` (the flat `max_tokens`
    // family's replacement), `currency`, and six rate axes with no token
    // bucket to charge to. None is declared, so the row parses and prices its
    // four axes; DECLARING one of the wrong shape is what fails a row.
    //
    // `currency` appears here in the only shape the store writes it — a
    // NON-USD source quote beside the `provenance.fx_rate` that converted it
    // (scaleway's real EUR shape). The rates are already USD, so ignoring the
    // key prices the row correctly; reading it as the rates' unit would not.
    let json = r#"{"version": 4, "sources": {"deepseek": {"deepseek-v4-pro": {
        "schema": 4, "source": "deepseek", "model_id": "deepseek-v4-pro",
        "observed_at": "2026-08-30", "first_seen": "2026-04-24", "currency": "EUR",
        "rates": {"input": 0.66, "output": 1.98, "cache_read": 0.022,
                  "cache_write_1h": 9.9, "image": 9.9, "audio": 9.9,
                  "internal_reasoning": 9.9, "input_audio_cache": 9.9, "image_output": 9.9},
        "fees": {"web_search": 0.005},
        "limits": {"context": 1048576, "output": 393216},
        "provenance": {"url": "https://api-docs.deepseek.com/quick_start/pricing/",
                       "fx_rate": 1.1643, "fx_rate_date": "2026-08-28"}
    }}}}"#;
    let models = distill(json, &all_first_party(json)).expect("distill ok");
    assert_eq!(models.len(), 1);
    let rate = &models[0].prices[0];
    assert!((rate.input - 6.6e-7).abs() < 1e-12);
    assert!((rate.output - 1.98e-6).abs() < 1e-12);
    assert!((rate.cache_read - 2.2e-8).abs() < 1e-15);
    assert_eq!(rate.cache_write, 0.0, "the 1h axis never fills the 5m one");
}

// ── the resold guard ─────────────────────────────────────────────────────────

/// A literal provider registry: three vendor-carrying makers beside two
/// vendorless resellers.
const GUARD_PROVIDERS: &str = r#"{"version": 4, "providers": {
    "deepseek": {"name": "DeepSeek", "vendor": "deepseek", "kind": "first_party"},
    "dashscope": {"name": "Alibaba Model Studio", "vendor": "alibaba", "kind": "first_party"},
    "anthropic": {"name": "Anthropic", "vendor": "anthropic", "kind": "first_party"},
    "openrouter": {"name": "OpenRouter", "kind": "reseller"},
    "cerebras": {"name": "Cerebras", "kind": "reseller"}
}}"#;

#[test]
fn distill_keeps_first_party_drops_resellers() {
    // A row is resold when the model's maker differs from the provider's
    // vendor, and a provider publishing NO vendor resells everything — so
    // both reseller copies of the id deepseek's own row prices drop, however
    // they spell it.
    let catalog = r#"{"version": 4, "models": {"deepseek-v3.2": {
        "vendor": "deepseek", "curated": true,
        "sources": {"deepseek": ["deepseek-v3.2"],
                    "openrouter": ["deepseek/deepseek-v3.2"],
                    "cerebras": ["deepseek-v3.2"]}
    }}}"#;
    let json = r#"{"version": 4, "sources": {
        "deepseek": {"deepseek-v3.2": {"rates": {"input": 0.28, "output": 0.42}}},
        "openrouter": {"deepseek/deepseek-v3.2": {"rates": {"input": 3, "output": 15}}},
        "cerebras": {"deepseek-v3.2": {"rates": {"input": 5, "output": 25}}}
    }}"#;
    let models = distill(json, &guard(catalog, GUARD_PROVIDERS)).expect("distill ok");
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["deepseek-v3.2"]);
    assert!(
        (models[0].prices[0].input - 2.8e-7).abs() < 1e-12,
        "deepseek's own rate"
    );
}

#[test]
fn distill_splits_a_mixed_provider_row_by_row() {
    // dashscope MAKES qwen (vendor alibaba) and RESELLS deepseek ids. One
    // vendor comparison per row splits them; a provider allowlist could only
    // keep the whole source or drop it.
    let catalog = r#"{"version": 4, "models": {
        "qwen3.8-max": {"vendor": "alibaba", "curated": true,
                        "sources": {"dashscope": ["qwen3.8-max"]}},
        "deepseek-v4-pro": {"vendor": "deepseek", "curated": true,
                            "sources": {"deepseek": ["deepseek-v4-pro"],
                                        "dashscope": ["deepseek-v4-pro"]}}
    }}"#;
    let json = r#"{"version": 4, "sources": {"dashscope": {
        "qwen3.8-max": {"rates": {"input": 2.0, "output": 6.0}},
        "deepseek-v4-pro": {"rates": {"input": 2.4, "output": 4.8}}
    }}}"#;
    let models = distill(json, &guard(catalog, GUARD_PROVIDERS)).expect("distill ok");
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["qwen3.8-max"], "its own vendor's row survives alone");
}

#[test]
fn distill_drops_a_resold_row_whatever_its_id_spells() {
    // The id-prefix guess this replaced could only recognize a resold
    // `claude*` row. The vendor comparison needs no spelling: anthropic's own
    // claude row survives, dashscope's copy drops, and so does dashscope's
    // resale of a NON-claude id — the case no prefix guess reaches.
    let catalog = r#"{"version": 4, "models": {
        "claude-opus-5": {"vendor": "anthropic", "curated": true,
                          "sources": {"anthropic": ["claude-opus-5"],
                                      "dashscope": ["Claude-Opus-5"]}},
        "deepseek-v4-pro": {"vendor": "deepseek", "curated": true,
                            "sources": {"dashscope": ["deepseek-v4-pro"]}}
    }}"#;
    let json = r#"{"version": 4, "sources": {
        "anthropic": {"claude-opus-5": {"rates": {"input": 5, "output": 25}}},
        "dashscope": {
            "Claude-Opus-5": {"rates": {"input": 3, "output": 15}},
            "deepseek-v4-pro": {"rates": {"input": 2.4, "output": 4.8}}
        }
    }}"#;
    let models = distill(json, &guard(catalog, GUARD_PROVIDERS)).expect("distill ok");
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["claude-opus-5"]);
    assert!(
        (models[0].prices[0].input - 5e-6).abs() < 1e-12,
        "anthropic's own rate"
    );
}

#[test]
fn a_model_with_no_named_maker_is_nobody_s_first_party_row() {
    // The clause a bare inequality loses: two absent vendors compare EQUAL,
    // which would hand every maker-less model to whichever provider serves
    // it. The live catalog gives 17 of its 724 entries no vendor and all 17
    // sit on vendorless resellers (measured 2026-09-03), so the row must drop
    // on the vendorless provider AND on the vendor-carrying one.
    let catalog = r#"{"version": 4, "models": {"mystery-9b": {
        "vendor": null, "curated": false,
        "sources": {"openrouter": ["mystery-9b"], "deepseek": ["mystery-9b"]}
    }}}"#;
    let json = r#"{"version": 4, "sources": {
        "openrouter": {"mystery-9b": {"rates": {"input": 1, "output": 2}}},
        "deepseek": {"mystery-9b": {"rates": {"input": 3, "output": 4}}}
    }}"#;
    assert!(
        distill(json, &guard(catalog, GUARD_PROVIDERS)).is_err(),
        "a maker-less model is first-party nowhere, so nothing survives"
    );
}

#[test]
fn a_pair_the_catalog_does_not_name_is_resold() {
    // The catalog is the only place a maker is named, so a row it says
    // nothing about has nothing to compare and drops. The live feeds carry no
    // such pair (0 of 1106 index rows and 0 of 1106 history pairs, measured
    // 2026-09-03); this is what happens when one appears.
    let catalog = r#"{"version": 4, "models": {"deepseek-v3.2": {
        "vendor": "deepseek", "curated": true, "sources": {"deepseek": ["deepseek-v3.2"]}
    }}}"#;
    let json = r#"{"version": 4, "sources": {"deepseek": {
        "deepseek-v3.2": {"rates": {"input": 0.28, "output": 0.42}},
        "deepseek-v9-unlisted": {"rates": {"input": 9, "output": 9}}
    }}}"#;
    let models = distill(json, &guard(catalog, GUARD_PROVIDERS)).expect("distill ok");
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["deepseek-v3.2"]);
}

#[test]
fn catalog_reads_a_sources_value_as_a_list() {
    // Every `sources` value in the v4 catalog is a LIST of that source's
    // spellings — all 1106 of them, zero strings (measured 2026-09-03).
    // Reading one as a string names no pair at all, so the canonical map
    // distills empty and the feed fails; a bare string is still accepted as a
    // one-element list.
    let providers = r#"{"version": 4, "providers": {
        "groq": {"name": "Groq", "kind": "reseller"},
        "deepseek": {"name": "DeepSeek", "vendor": "deepseek", "kind": "first_party"}
    }}"#;
    let catalog = r#"{"version": 4, "models": {"deepseek-v3.2": {
        "vendor": "deepseek", "curated": true,
        "sources": {"deepseek": ["deepseek-v3.2", "deepseek-v3.2-exp"],
                    "groq": "deepseek-v3.2"}
    }}}"#;
    let vendors = distill_providers(providers).expect("providers distill");
    let (canonical, first_party) = distill_catalog(catalog, &vendors).expect("catalog distills");
    // Both list entries land, and so does the bare-string one.
    let deepseek = canonical.get("deepseek").expect("deepseek pairs");
    assert_eq!(
        deepseek.get("deepseek-v3.2"),
        Some(&"deepseek-v3.2".to_owned())
    );
    assert_eq!(
        deepseek.get("deepseek-v3.2-exp"),
        Some(&"deepseek-v3.2".to_owned())
    );
    assert_eq!(
        canonical
            .get("groq")
            .and_then(|ids| ids.get("deepseek-v3.2")),
        Some(&"deepseek-v3.2".to_owned())
    );
    // The guard follows the same read: deepseek makes both spellings, groq
    // publishes no vendor and resells its one.
    assert!(!first_party.resells("deepseek", "deepseek-v3.2"));
    assert!(!first_party.resells("deepseek", "deepseek-v3.2-exp"));
    assert!(first_party.resells("groq", "deepseek-v3.2"));
    // A value of neither shape names nothing, and a catalog of only those
    // fails rather than reselling every row silently.
    let broken = r#"{"version": 4, "models": {"m": {
        "vendor": "deepseek", "sources": {"deepseek": 42}
    }}}"#;
    assert!(distill_catalog(broken, &vendors).is_err());
}

#[test]
fn provider_registry_keeps_only_named_vendors() {
    let vendors = distill_providers(PROVIDERS_FIXTURE).expect("providers distill");
    assert_eq!(
        vendors.get("dashscope").map(String::as_str),
        Some("alibaba")
    );
    assert_eq!(vendors.get("xai").map(String::as_str), Some("xai"));
    // A reseller publishes no vendor and is absent, never mapped to a null.
    for reseller in ["openrouter", "together", "avian", "cloudflare", "groq"] {
        assert!(!vendors.contains_key(reseller), "{reseller}");
    }
    // Tolerance: a missing object and a registry naming no vendor at all both
    // fail rather than reselling every row while looking healthy.
    assert!(distill_providers("{}").is_err());
    assert!(distill_providers("not json").is_err());
    assert!(distill_providers(r#"{"providers": {}}"#).is_err());
    assert!(distill_providers(r#"{"providers": {"groq": {"kind": "reseller"}}}"#).is_err());
    assert!(distill_providers(r#"{"providers": {"groq": {"vendor": 7}}}"#).is_err());
}

// ── the feed URLs and the all-or-nothing rule ────────────────────────────────

#[test]
fn the_five_feed_urls_are_the_published_dist_tree() {
    // A branch or path typo is invisible at compile time and at runtime reads
    // as a plain fetch failure, which `run_fetch` answers by serving the cache
    // — so a warm user would keep stale prices forever with no signal. Each
    // literal is spelled out here so the typo reds instead. The five paths are
    // what ai-pricelog's own publisher writes: `index.json` and
    // `history.ndjson` at the tree root, and every catalog file copied under
    // `catalog/`.
    assert_eq!(
        INDEX_URL,
        "https://raw.githubusercontent.com/uwuclxdy/ai-pricelog/dist/index.json"
    );
    assert_eq!(
        HISTORY_URL,
        "https://raw.githubusercontent.com/uwuclxdy/ai-pricelog/dist/history.ndjson"
    );
    assert_eq!(
        CATALOG_MODELS_URL,
        "https://raw.githubusercontent.com/uwuclxdy/ai-pricelog/dist/catalog/models.json"
    );
    assert_eq!(
        CATALOG_PROVIDERS_URL,
        "https://raw.githubusercontent.com/uwuclxdy/ai-pricelog/dist/catalog/providers.json"
    );
    assert_eq!(
        CATALOG_ALIASES_URL,
        "https://raw.githubusercontent.com/uwuclxdy/ai-pricelog/dist/catalog/aliases.json"
    );
    // All five are distinct files under one tree: a copy-paste that points two
    // constants at one path would distill the wrong feed into the wrong half.
    let urls = [
        INDEX_URL,
        HISTORY_URL,
        CATALOG_MODELS_URL,
        CATALOG_PROVIDERS_URL,
        CATALOG_ALIASES_URL,
    ];
    let unique: HashSet<&str> = urls.iter().copied().collect();
    assert_eq!(unique.len(), urls.len());
}

/// The five feed files, served from the fixtures by URL.
fn feed_fixture(url: &str) -> anyhow::Result<String> {
    let body = match url {
        INDEX_URL => FIXTURE,
        HISTORY_URL => HISTORY_FIXTURE,
        CATALOG_MODELS_URL => MODELS_FIXTURE,
        CATALOG_PROVIDERS_URL => PROVIDERS_FIXTURE,
        CATALOG_ALIASES_URL => ALIASES_FIXTURE,
        other => anyhow::bail!("unexpected url {other}"),
    };
    Ok(body.to_owned())
}

#[test]
fn every_feed_file_failing_fails_the_whole_attempt() {
    // The all-or-nothing rule: a cached table must never mix a fresh half with
    // a stale one, so ONE file failing has to fail the composition. The
    // control comes first — with every file served the attempt succeeds, so a
    // later failure is the injected one and not a broken harness.
    let whole = fetch_table_with(feed_fixture).expect("the fixtures compose a feed");
    assert!(!whole.models.is_empty());
    assert!(!whole.store.is_empty());
    assert!(!whole.aliases.is_empty());
    assert!(!whole.canonical.is_empty());

    // Then one file at a time. A `Failed` here reaches the user as `rates
    // unavailable` on a cold start; silently distilling the other four would
    // reach them as a table filtered by half a catalog.
    for down in [
        INDEX_URL,
        HISTORY_URL,
        CATALOG_MODELS_URL,
        CATALOG_PROVIDERS_URL,
        CATALOG_ALIASES_URL,
    ] {
        let fetch = |url: &str| -> anyhow::Result<String> {
            if url == down {
                anyhow::bail!("404 {url}");
            }
            feed_fixture(url)
        };
        assert!(
            fetch_table_with(fetch).is_err(),
            "{down} failing must fail the attempt"
        );
    }
}

// ── override entries ─────────────────────────────────────────────────────────

#[test]
fn distill_parses_overrides_and_effective_at() {
    // deepseek-v4-pro's real shape: base rates, a row-level effective date,
    // and two weekday override entries with HHMM windows.
    let json = r#"{"version": 4, "sources": {"deepseek": {
        "deepseek-v4-pro": {
            "rates": {"input": 0.66, "output": 1.98, "cache_read": 0.022},
            "effective_at": "2026-08-23",
            "overrides": [
                {"when": {"days": ["monday", "tuesday", "wednesday", "thursday", "friday"],
                          "window": [100, 400]},
                 "rates": {"input": 1.32, "output": 3.96, "cache_read": 0.044}},
                {"when": {"days": ["monday", "tuesday", "wednesday", "thursday", "friday"],
                          "window": [600, 1000]},
                 "rates": {"input": 1.32, "output": 3.96, "cache_read": 0.044}}
            ]
        }
    }}}"#;
    let models = distill(json, &all_first_party(json)).expect("distill ok");
    assert_eq!(models.len(), 1);
    let m = &models[0];
    assert_eq!(m.effective_at.as_deref(), Some("2026-08-23"));
    assert_eq!(m.prices.len(), 3);
    assert_eq!(m.prices[0].constraint, None);
    assert!((m.prices[0].input - 6.6e-7).abs() < 1e-12);
    let weekdays: Vec<&str> = vec!["monday", "tuesday", "wednesday", "thursday", "friday"];
    assert_eq!(
        m.prices[1].constraint,
        Some(Constraint::Days {
            days: weekdays.iter().map(|d| (*d).to_owned()).collect(),
            start: Some("01:00".to_owned()),
            end: Some("04:00".to_owned()),
        })
    );
    assert_eq!(
        m.prices[2].constraint,
        Some(Constraint::Days {
            days: weekdays.iter().map(|d| (*d).to_owned()).collect(),
            start: Some("06:00".to_owned()),
            end: Some("10:00".to_owned()),
        })
    );
    assert!((m.prices[2].input - 1.32e-6).abs() < 1e-12);
    assert!((m.prices[2].cache_read - 4.4e-8).abs() < 1e-15);
}

#[test]
fn distill_override_inherits_missing_axes_from_base() {
    // An override carries only the axes it changes; the ones it leaves absent
    // price at the row's base. An axis the override SUPPLIES is unobservable
    // here — `self.axis.or(base.axis)` and a bare `self.axis` return the same
    // value — so supplying two axes leaves two of the four untested, and
    // choosing WHICH two only moves the blind spot. The override therefore
    // supplies `output` alone, leaving `input`, `cache_read` and `cache_write`
    // to inherit distinct non-zero values a fall to 0.0 cannot produce.
    // `output`'s own inheritance is covered by
    // `later_window_entry_wins_when_both_match`.
    let json = r#"{"version": 4, "sources": {"zai": {
        "m": {
            "rates": {"input": 0.1, "output": 0.2, "cache_read": 0.01, "cache_write": 1.25},
            "overrides": [
                {"when": {"window": [100, 400]}, "rates": {"output": 0.5}}
            ]
        }
    }}}"#;
    let models = distill(json, &all_first_party(json)).expect("distill ok");
    let entries = &models[0].prices;
    assert_eq!(entries.len(), 2);
    // Supplied by the override.
    assert!((entries[1].output - 5e-7).abs() < 1e-12);
    // Absent from the override, so inherited — and non-zero, so a fall to 0.0
    // cannot pass.
    assert!(
        (entries[1].input - 1e-7).abs() < 1e-12,
        "input inherits base, got {}",
        entries[1].input
    );
    assert!(
        (entries[1].cache_read - 1e-8).abs() < 1e-15,
        "cache_read inherits base, got {}",
        entries[1].cache_read
    );
    assert!(
        (entries[1].cache_write - 1.25e-6).abs() < 1e-12,
        "cache_write inherits base, got {}",
        entries[1].cache_write
    );
    // The base entry itself inherits nothing: an axis absent everywhere is 0.
    let bare = r#"{"version": 4, "sources": {"zai": {
        "m": {"rates": {"input": 0.1, "output": 0.2}}
    }}}"#;
    let bare = distill(bare, &all_first_party(bare)).expect("distill ok");
    assert_eq!(bare[0].prices[0].cache_read, 0.0);
    assert_eq!(bare[0].prices[0].cache_write, 0.0);
}

#[test]
fn distill_keeps_quota_only_windows_as_window_only_entries() {
    // `quota_multiplier` is a consumption weight, never a rate: a rates-less
    // entry with a window distills as a `window_only` entry that pricing
    // never selects but the peak indicator reads (the zai glm rows carry
    // these). A quota weight with NO window marks no hours and drops, and a
    // quota key ON a rated entry is ignored while the rates still contribute.
    // The last two models pin the days-only shapes: a RATED days-only override
    // keeps pricing (date-gated, never intra-day), while a RATES-LESS one
    // drops — a days-only weight marks no hours.
    let json = r#"{"version": 4, "sources": {"zai": {
        "glm-5.3-flash": {
            "rates": {"input": 0.075, "output": 0.25, "cache_read": 0.015},
            "overrides": [
                {"quota_multiplier": 0.4},
                {"when": {"days": ["monday", "tuesday", "wednesday", "thursday", "friday"],
                          "window": [600, 1000]},
                 "quota_multiplier": 1.2}
            ]
        },
        "quota-plus-rates": {
            "rates": {"input": 0.1, "output": 0.2},
            "overrides": [
                {"when": {"window": [100, 400]}, "quota_multiplier": 1.5,
                 "rates": {"input": 0.5}}
            ]
        },
        "weekend-discount": {
            "rates": {"input": 0.1, "output": 0.2},
            "overrides": [
                {"when": {"days": ["saturday", "sunday"]},
                 "rates": {"input": 0.05, "output": 0.1}}
            ]
        },
        "days-only-quota": {
            "rates": {"input": 0.1, "output": 0.2},
            "overrides": [
                {"when": {"days": ["saturday", "sunday"]}, "quota_multiplier": 0.5}
            ]
        }
    }}}"#;
    let models = distill(json, &all_first_party(json)).expect("distill ok");
    assert_eq!(models.len(), 4);
    let glm = &models[0].prices;
    assert_eq!(
        glm.len(),
        2,
        "the windowless quota drops; the windowed one stays"
    );
    assert!((glm[0].input - 7.5e-8).abs() < 1e-15);
    assert!(!glm[0].window_only, "the base entry prices");
    assert!(glm[1].window_only, "the quota entry marks, never prices");
    assert_eq!(glm[1].input, 0.0, "a weight carries no rates");
    assert_eq!(glm[1].constraint, models[0].prices[1].constraint);
    let rated = &models[1].prices;
    assert_eq!(rated.len(), 2, "the rated entry survives");
    assert!(!rated[1].window_only, "a rated entry always prices");
    assert!((rated[1].input - 5e-7).abs() < 1e-12);
    assert_eq!(
        rated[1].constraint,
        Some(Constraint::TimeWindow {
            start: "01:00".to_owned(),
            end: "04:00".to_owned(),
        })
    );
    let weekend = &models[2].prices;
    assert_eq!(weekend.len(), 2, "the rated days-only override survives");
    assert!(!weekend[1].window_only, "it prices");
    assert_eq!(
        weekend[1].constraint,
        Some(Constraint::Days {
            days: vec!["saturday".to_owned(), "sunday".to_owned()],
            start: None,
            end: None,
        })
    );
    let days_only_quota = &models[3].prices;
    assert_eq!(
        days_only_quota.len(),
        1,
        "a days-only weight marks no hours and drops"
    );
}

#[test]
fn distill_skips_volume_tier_overrides() {
    // v3 parked token-volume tiers in a `volume_rates` key clauth never
    // declared, so they could not leak; v4 sits them in the same `overrides`
    // list as the time windows, keyed by `when.min_tokens`. clauth prices per
    // HOUR and has no volume dimension, so the entry is dropped like a
    // quota-only one — kept, it would be unconstrained and would price every
    // request at the tier's rate, 9× the base here.
    let json = r#"{"version": 4, "sources": {"deepseek": {
        "tiered": {
            "rates": {"input": 0.1, "output": 0.2},
            "overrides": [
                {"when": {"min_tokens": 200000}, "rates": {"input": 0.9, "output": 1.8}}
            ]
        },
        "tiered-inside-a-window": {
            "rates": {"input": 0.1, "output": 0.2},
            "overrides": [
                {"when": {"min_tokens": 200000, "window": [100, 400]},
                 "rates": {"input": 0.9}}
            ]
        }
    }}}"#;
    let models = distill(json, &all_first_party(json)).expect("distill ok");
    assert_eq!(models.len(), 2);
    for m in &models {
        assert_eq!(m.prices.len(), 1, "{}: the tier contributes no entry", m.id);
        assert_eq!(m.prices[0].constraint, None);
    }
    // And through the resolver: every hour prices the base, none the tier.
    let t = table(models);
    for id in ["tiered", "tiered-inside-a-window"] {
        for hour in [0, 2, 3, 12, 23] {
            assert_rate(t.rate_at(id, "2026-08-19", hour).map(|r| r.input), 1e-7);
        }
    }
}

#[test]
fn distill_skips_overrides_whose_condition_clauth_cannot_evaluate() {
    // A `when` names WHICH requests an override prices. clauth evaluates the
    // day, the hour and the serving mode a line was served under, so an
    // override keyed on anything else (openai's batch mode, a key a later
    // feed adds) must contribute no entry: an entry without its condition
    // prices every hour and every request. The two rows are verbatim index
    // bytes (2026-10-29 dist).
    let json = r#"{"version": 4, "sources": {
        "openai": {
            "gpt-image-1": {"rates": {"input": 5.0, "output": 40.0, "cache_read": 1.25, "image": 10.0, "image_output": 40.0}, "overrides": [{"when": {"mode": "batch"}, "rates": {"input": 2.5, "output": 20.0, "image": 5.0, "image_output": 20.0, "cache_read": 0.63}}]}
        },
        "zai": {
            "unknown-condition": {
                "rates": {"input": 0.1, "output": 0.2},
                "overrides": [{"when": {"region": "eu"}, "rates": {"input": 0.9}}]
            }
        }
    }}"#;
    let models = distill(json, &all_first_party(json)).expect("distill ok");
    assert_eq!(models.len(), 2);
    for m in &models {
        assert_eq!(
            m.prices.len(),
            1,
            "{}: the override contributes no entry",
            m.id
        );
        assert_eq!(m.prices[0].constraint, None);
    }
    let t = table(models);
    for hour in [0, 2, 3, 12, 23] {
        let at = |id: &str| t.rate_at(id, "2026-08-19", hour);
        assert_rate(at("gpt-image-1").map(|r| r.input), 5e-6);
        assert_rate(at("gpt-image-1").map(|r| r.output), 4e-5);
        assert_rate(at("unknown-condition").map(|r| r.input), 1e-7);
    }
}

#[test]
fn fast_override_prices_a_fast_line_at_the_fast_rate() {
    // The anthropic row is verbatim index bytes (2026-10-29 dist): the fast
    // override doubles input and output on the opus rows. The ledger records
    // a line's serving mode from its `usage.speed`, so the entry prices the
    // fast subset; dropped, a fast line bills at the base rates.
    let json = r#"{"version": 4, "sources": {"anthropic": {
        "claude-opus-5-5": {"rates": {"input": 4.0, "output": 20.0, "cache_read": 0.2, "cache_write": 5.0, "cache_write_1h": 8.0}, "overrides": [{"when": {"mode": "fast"}, "rates": {"input": 8.0, "output": 40.0}}]},
        "mode-inside-a-window": {
            "rates": {"input": 0.1, "output": 0.2},
            "overrides": [{"when": {"mode": "fast", "window": [100, 400]},
                           "rates": {"input": 0.9}}]
        },
        "standard-gated": {
            "rates": {"input": 0.1, "output": 0.2},
            "overrides": [{"when": {"mode": "standard"}, "rates": {"input": 0.9}}]
        }
    }}}"#;
    let models = distill(json, &all_first_party(json)).expect("distill ok");
    assert_eq!(models.len(), 3);
    for m in &models {
        assert_eq!(
            m.prices.len(),
            2,
            "{}: the mode override contributes its entry",
            m.id
        );
    }
    let opus = models
        .iter()
        .find(|m| m.id == "claude-opus-5-5")
        .expect("opus row survives");
    assert_eq!(opus.prices[1].mode, Some(SpeedMode::Fast));
    assert_eq!(opus.prices[1].constraint, None);

    let t = table(models);
    let at = |id: &str, hour: u8, mode: SpeedMode| t.rate_at_mode(id, "2026-10-29", hour, mode);
    // Fast walk: the override doubles input and output; the cache axes the
    // override names nothing for inherit the base row.
    assert_rate(
        at("claude-opus-5-5", 13, SpeedMode::Fast).map(|r| r.input),
        8e-6,
    );
    assert_rate(
        at("claude-opus-5-5", 13, SpeedMode::Fast).map(|r| r.output),
        4e-5,
    );
    assert_rate(
        at("claude-opus-5-5", 13, SpeedMode::Fast).map(|r| r.cache_read),
        2e-7,
    );
    assert_rate(
        at("claude-opus-5-5", 13, SpeedMode::Fast).map(|r| r.cache_write),
        5e-6,
    );
    // Standard walk: the base row, unchanged.
    assert_rate(
        at("claude-opus-5-5", 13, SpeedMode::Standard).map(|r| r.output),
        2e-5,
    );
    // A standard-mode gate prices only standard lines; a fast line falls
    // through to the base.
    assert_rate(
        at("standard-gated", 13, SpeedMode::Standard).map(|r| r.input),
        9e-7,
    );
    assert_rate(
        at("standard-gated", 13, SpeedMode::Fast).map(|r| r.input),
        1e-7,
    );
    // A mode condition composes with a window: inside 01:00–04:00 the fast
    // walk prices the override, the standard walk the base; outside it, the
    // fast walk falls through to the base too.
    assert_rate(
        at("mode-inside-a-window", 2, SpeedMode::Fast).map(|r| r.input),
        9e-7,
    );
    assert_rate(
        at("mode-inside-a-window", 2, SpeedMode::Standard).map(|r| r.input),
        1e-7,
    );
    assert_rate(
        at("mode-inside-a-window", 13, SpeedMode::Fast).map(|r| r.input),
        1e-7,
    );

    // A fixture day: one fast opus-5.5 line and one standard one — the fast
    // output prices at $40/M, the standard beside it at $20/M.
    let mut hours = [HourTokens::default(); 24];
    hours[9] = HourTokens {
        output: 1_000_000,
        fast_output: 1_000_000,
        ..Default::default()
    };
    hours[15] = HourTokens {
        output: 1_000_000,
        ..Default::default()
    };
    let day = t
        .cost_day("claude-opus-5-5", "2026-10-29", &hours)
        .expect("priced");
    assert!(
        (day - 60.0).abs() < 1e-6,
        "got {day}, expected $60 ($40 fast + $20 standard)"
    );
}

#[test]
fn distill_skips_an_override_whose_unevaluable_condition_is_null() {
    // A condition key decides the drop by its presence: `{"mode": null}` still
    // names a serving-mode condition, so reading the null as "no condition"
    // would widen the entry into one that prices every hour.
    let json = r#"{"version": 4, "sources": {"zai": {
        "null-mode": {"rates": {"input": 0.1, "output": 0.2},
                      "overrides": [{"when": {"mode": null}, "rates": {"input": 0.9}}]},
        "null-min-tokens": {"rates": {"input": 0.1, "output": 0.2},
                            "overrides": [{"when": {"min_tokens": null}, "rates": {"input": 0.9}}]},
        "null-unknown": {"rates": {"input": 0.1, "output": 0.2},
                         "overrides": [{"when": {"region": null}, "rates": {"input": 0.9}}]}
    }}}"#;
    let models = distill(json, &all_first_party(json)).expect("distill ok");
    assert_eq!(models.len(), 3);
    let t = table(models);
    for id in ["null-mode", "null-min-tokens", "null-unknown"] {
        for hour in [0, 12, 23] {
            assert_rate(t.rate_at(id, "2026-08-19", hour).map(|r| r.input), 1e-7);
        }
    }
}

#[test]
fn history_distills_the_fast_override_beside_the_base() {
    // The store walk distills its rows apart from the index but shares
    // `RawOverride::to_entry` with it (into_priced -> row_entries), so the
    // same Opus 5.5 row evaluates its `when.mode = "fast"` override there too:
    // the standard walk prices the base, the fast walk the 2x override.
    // Conditions clauth cannot evaluate still skip on this path, as on the
    // index path (`distill_skips_an_override_whose_unevaluable_condition_is_null`).
    let ndjson = r#"{"schema": 4, "source": "anthropic", "model_id": "claude-opus-5-5", "observed_at": "2026-09-22", "rates": {"input": 4.0, "output": 20.0, "cache_read": 0.2, "cache_write": 5.0, "cache_write_1h": 8.0}, "overrides": [{"when": {"mode": "fast"}, "rates": {"input": 8.0, "output": 40.0}}], "first_seen": "2026-09-22", "valid_from": "2026-09-22", "valid_to": null}"#;
    let t = PriceTable::from_parts(
        Vec::new(),
        Vec::new(),
        distill_history(ndjson, &all_first_party_history(ndjson)).expect("history distills"),
        Vec::new(),
        CanonicalMap::default(),
        0,
    );
    for hour in [0, 12, 23] {
        let rate = t.rate_at("claude-opus-5-5", "2026-10-14", hour);
        assert_rate(rate.as_ref().map(|r| r.input), 4e-6);
        assert_rate(rate.as_ref().map(|r| r.output), 2e-5);
        let fast = t.rate_at_mode("claude-opus-5-5", "2026-10-14", hour, SpeedMode::Fast);
        assert_rate(fast.as_ref().map(|r| r.input), 8e-6);
        assert_rate(fast.as_ref().map(|r| r.output), 4e-5);
    }
}

#[test]
fn distill_reads_an_override_window_without_re_deriving_its_timezone() {
    // ai-pricelog converts every schedule to UTC calendar days at build time,
    // so `when.timezone` is provenance for a human. Two rows with the same
    // window and day set must price identically whatever zone they name —
    // shifting by the zone would move an already-shifted schedule twice
    // (Asia/Shanghai is UTC+8: hour 2 would fall out of the window and hour
    // 18 into it).
    let json = r#"{"version": 4, "sources": {"deepseek": {
        "zoned": {
            "rates": {"input": 0.1, "output": 0.2},
            "overrides": [{"when": {"days": ["wednesday"], "window": [100, 400],
                                    "timezone": "Asia/Shanghai"},
                           "rates": {"input": 0.5}}]
        },
        "bare": {
            "rates": {"input": 0.1, "output": 0.2},
            "overrides": [{"when": {"days": ["wednesday"], "window": [100, 400]},
                           "rates": {"input": 0.5}}]
        }
    }}}"#;
    let models = distill(json, &all_first_party(json)).expect("distill ok");
    assert_eq!(
        models[0].prices[1].constraint,
        models[1].prices[1].constraint
    );
    let t = table(models);
    // 2026-08-19 is a Wednesday.
    let input = |id: &str, hour: u8| t.rate_at(id, "2026-08-19", hour).map(|r| r.input);
    for id in ["zoned", "bare"] {
        assert_rate(input(id, 2), 5e-7); // inside the UTC window
        assert_rate(input(id, 18), 1e-7); // where a +8 shift would put it
    }
}

#[test]
fn distill_skips_malformed_entries_not_the_row() {
    // An override whose window violates the generator's bounds (hours > 24)
    // skips only itself; the base entry and the good sibling keep the row
    // priced.
    let json = r#"{"version": 4, "sources": {"deepseek": {
        "probe": {
            "rates": {"input": 0.1, "output": 0.2},
            "overrides": [
                {"when": {"window": [9000, 9500]}, "rates": {"input": 0.3}},
                {"when": {"window": [100, 400]}, "rates": {"input": 0.4}}
            ]
        }
    }}}"#;
    let models = distill(json, &all_first_party(json)).expect("good entries survive");
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "probe");
    assert_eq!(models[0].prices.len(), 2);
    assert_eq!(models[0].prices[0].constraint, None);
    assert_eq!(
        models[0].prices[1].constraint,
        Some(Constraint::TimeWindow {
            start: "01:00".to_owned(),
            end: "04:00".to_owned(),
        })
    );
    assert!((models[0].prices[1].input - 4e-7).abs() < 1e-12);
}

#[test]
fn distill_fails_when_no_models_survive() {
    // Only resold rows → zero models → the fetch fails rather than shipping
    // an empty table.
    let json = r#"{"version": 4, "sources": {
        "openrouter": {"z-ai/glm-4.7": {"rates": {"input": 0.5, "output": 1}}}
    }}"#;
    assert!(distill(json, &FirstParty::default()).is_err());
    // The genai-prices shape (an array root) is not this feed's shape.
    let arr = r#"[{"id": "deepseek", "models": []}]"#;
    assert!(distill(arr, &all_first_party(arr)).is_err());
    assert!(distill("{}", &all_first_party("{}")).is_err());
    assert!(distill("not json", &all_first_party("not json")).is_err());
}

#[test]
fn distill_skips_unparseable_rows_and_sources() {
    let json = r#"{"version": 4, "sources": {
        "deepseek": {
            "good": {"rates": {"input": 0.28, "output": 0.42}},
            "bad-price-shape": {"rates": {"input": "garbage"}},
            "no-token-price": {"fees": {"web_search": 10}}
        },
        "not-an-object-source": 42
    }}"#;
    let models = distill(json, &all_first_party(json)).expect("one good model survives");
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["good"]);
}

#[test]
fn unknown_index_version_warns_and_still_parses() {
    let lines = LogLines::new();
    let _guard = lines.capture_here();
    let json = r#"{"version": 99, "sources": {
        "openai": {"gpt-4.1": {"rates": {"input": 2.0, "output": 8.0}}}
    }}"#;
    let models = distill(json, &all_first_party(json)).expect("parses best-effort");
    assert_eq!(models.len(), 1);
    let missing = r#"{"sources": {
        "openai": {"gpt-4.1": {"rates": {"input": 2.0, "output": 8.0}}}
    }}"#;
    assert_eq!(
        distill(missing, &all_first_party(missing))
            .expect("parses best-effort")
            .len(),
        1
    );
    // The version this build parses is the one that must NOT warn.
    let current = r#"{"version": 4, "sources": {
        "openai": {"gpt-4.1": {"rates": {"input": 2.0, "output": 8.0}}}
    }}"#;
    assert_eq!(
        distill(current, &all_first_party(current))
            .expect("distill ok")
            .len(),
        1
    );
    let got = lines.snapshot();
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(
        got[0].contains("version 99") && got[0].contains("parsing best-effort"),
        "{got:?}"
    );
    assert!(got[1].contains("version missing"), "{got:?}");
}

// ── id resolution ────────────────────────────────────────────────────────────

#[test]
fn ids_match_case_insensitively() {
    let t = table(vec![eq_model("gpt-5.6-luna", 1e-6, 6e-6)]);
    assert_eq!(
        t.rate_at("gpt-5.6-luna", "2026-08-19", 0).map(|r| r.input),
        Some(1e-6)
    );
    assert_eq!(
        t.rate_at("GPT-5.6-LUNA", "2026-08-19", 0).map(|r| r.input),
        Some(1e-6)
    );
    assert!(t.rate_at("gpt-5.6", "2026-08-19", 0).is_none());
}

#[test]
fn rate_strips_bracket_suffix_before_match() {
    // A real model id prices the bracketed context ids.
    let ds = eq_model("deepseek-v4-pro", 4.35e-7, 8.7e-7);
    // An exact match must NOT match a non-context bracket, so the strip has
    // to be selective (digits + k/m only).
    let glm = eq_model("glm-5.2", 1.4e-6, 4.4e-6);
    let t = table(vec![ds, glm]);

    for id in [
        "deepseek-v4-pro[1m]",
        "deepseek-v4-pro[64k]",
        "deepseek-v4-pro[1M]",
        "deepseek-v4-pro[64K]",
        "glm-5.2[1m]",
    ] {
        assert!(t.rate_at(id, "2026-08-19", 0).is_some(), "{id}");
    }
    // Non-context brackets are left alone → the full id misses the row.
    assert!(t.rate_at("glm-5.2[xm]", "2026-08-19", 0).is_none());
    assert!(t.rate_at("glm-5.2[1x]", "2026-08-19", 0).is_none());
    assert!(t.rate_at("glm-5.2[]", "2026-08-19", 0).is_none());
}

// ── resolution retries ───────────────────────────────────────────────────────

#[test]
fn rate_retries_colon_strip_bare() {
    let t = table(vec![eq_model("glm-4.7", 1.4e-6, 4.4e-6)]);
    assert_eq!(
        t.rate_at("glm-4.7:free", "2026-08-19", 0).map(|r| r.input),
        Some(1.4e-6)
    );
}

#[test]
fn rate_retries_colon_strip_namespaced() {
    // The colon-stripped form still carries its namespace and must match a
    // row on that full form.
    let t = table(vec![eq_model("zai/glm-4.7", 1.4e-6, 4.4e-6)]);
    assert_eq!(
        t.rate_at("zai/glm-4.7:free", "2026-08-19", 0)
            .map(|r| r.input),
        Some(1.4e-6)
    );
}

#[test]
fn rate_retries_provider_strip_one_segment() {
    let t = table(vec![eq_model("claude-opus-5", 5e-6, 25e-6)]);
    assert_eq!(
        t.rate_at("anthropic/claude-opus-5", "2026-08-19", 0)
            .map(|r| r.input),
        Some(5e-6)
    );
    // The bracket strip fires on the ORIGINAL form, so a bracketed
    // namespaced id retries from its bracket-stripped self.
    assert_eq!(
        t.rate_at("anthropic/claude-opus-5[1m]", "2026-08-19", 0)
            .map(|r| r.input),
        Some(5e-6)
    );
}

#[test]
fn rate_retries_provider_strip_two_segments() {
    // Each intermediate retries: with a row on the ONE-segment form,
    // that form must win before the bare id is ever tried.
    let one_segment = eq_model("anthropic/claude-opus-5", 5e-6, 25e-6);
    let bare = eq_model("claude-opus-5", 6e-6, 26e-6);
    let t = table(vec![one_segment, bare]);
    assert_eq!(
        t.rate_at("openrouter/anthropic/claude-opus-5", "2026-08-19", 0)
            .map(|r| r.input),
        Some(5e-6)
    );
    // And when the intermediate has no row, the second strip prices.
    let t2 = table(vec![eq_model("claude-opus-5", 6e-6, 26e-6)]);
    assert_eq!(
        t2.rate_at("openrouter/anthropic/claude-opus-5", "2026-08-19", 0)
            .map(|r| r.input),
        Some(6e-6)
    );
}

#[test]
fn rate_retries_date_stamp_strip() {
    let t = table(vec![eq_model("glm-4.7-flash", 1e-6, 2e-6)]);
    assert_eq!(
        t.rate_at("glm-4.7-flash-20250801", "2026-08-19", 0)
            .map(|r| r.input),
        Some(1e-6)
    );
    // Only a trailing group of EXACTLY 8 digits is a date stamp; a shorter
    // (even all-numeric) or non-numeric group is a variant name and must
    // not strip.
    assert!(t.rate_at("glm-4.7-flash-250801", "2026-08-19", 0).is_none());
    assert!(t.rate_at("glm-4.7-flash-2508", "2026-08-19", 0).is_none());
    assert!(t.rate_at("glm-4.7-flash-fast", "2026-08-19", 0).is_none());
}

#[test]
fn rate_retries_date_stamp_strip_repeated() {
    // `m-20250801-20250802` strips BOTH trailing groups, retrying each
    // intermediate; only the fully-stripped `m` has a row here.
    let t = table(vec![eq_model("m", 1e-6, 2e-6)]);
    assert_eq!(
        t.rate_at("m-20250801-20250802", "2026-08-19", 0)
            .map(|r| r.input),
        Some(1e-6)
    );
}

/// A reseller's free variant, carried by no catalog row, prices at all-zero
/// rates on every axis rather than dashing as unpriced.
#[test]
fn free_variant_prices_at_zero_on_a_full_walk_miss() {
    let t = table(vec![eq_model("glm-5.3", 1.4e-6, 4.4e-6)]);
    let r = t
        .rate_at("z-ai/glm-5.3-free", "2026-08-19", 0)
        .expect("a free variant prices rather than dashing");
    assert_eq!(
        (r.input, r.output, r.cache_read, r.cache_write),
        (0.0, 0.0, 0.0, 0.0)
    );
    assert_eq!(
        t.cost_at(
            &model("z-ai/glm-5.3-free", 1_000_000, 500_000, 2_000_000, 0),
            "2026-08-19",
            0
        ),
        Some(0.0),
        "no tokens cost anything on a free variant"
    );
    let mut hours = [HourTokens::default(); 24];
    hours[9].input = 100_000;
    assert_eq!(
        t.cost_day("z-ai/glm-5.3-free", "2026-08-19", &hours),
        Some(0.0)
    );
    // The colon spelling rides the same rule on a miss.
    assert!(
        t.rate_at("minimax/minimax-m3:free", "2026-08-19", 0)
            .is_some()
    );
    // A trailing date stamp does not displace the marker.
    assert!(
        t.rate_at("z-ai/glm-5.3-free-20250801", "2026-08-19", 0)
            .is_some()
    );
}

/// A catalog row carrying the free id verbatim always wins over the zero
/// rule, and a non-free id is untouched by it.
#[test]
fn free_variant_row_carried_verbatim_wins() {
    let t = table(vec![eq_model("z-ai/glm-5.3-free", 1e-6, 2e-6)]);
    assert_eq!(
        t.rate_at("z-ai/glm-5.3-free", "2026-08-19", 0)
            .map(|r| r.input),
        Some(1e-6),
        "a catalog row carrying the id verbatim is never shadowed"
    );
    assert!(
        t.rate_at("glm-5.3", "2026-08-19", 0).is_none(),
        "a non-free miss stays unpriced"
    );
    assert!(
        t.rate_at("free", "2026-08-19", 0).is_none(),
        "a bare `free` segment is not a variant marker"
    );
}

#[test]
fn rate_retries_colon_before_provider_strip() {
    // `x/y:z` colon-strips to `x/y` AND (if reached) provider-strips to
    // `y`; the colon-stripped form must resolve first.
    let colon_form = eq_model("x/y", 1e-6, 2e-6);
    let provider_form = eq_model("y", 3e-6, 4e-6);
    let t = table(vec![colon_form, provider_form]);
    assert_eq!(
        t.rate_at("x/y:z", "2026-08-19", 0).map(|r| r.input),
        Some(1e-6)
    );
}

#[test]
fn rate_bracket_strip_applies_to_original_only() {
    // The bracket strip is part of the PRIMARY form; a retried form is not
    // re-stripped, so `m[1k]:x` colon-strips to `m[1k]` and misses `m`.
    let t = table(vec![eq_model("m", 1e-6, 2e-6)]);
    assert!(t.rate_at("m[1k]:x", "2026-08-19", 0).is_none());
}

#[test]
fn rate_retries_propagate_date_and_hour() {
    // The retry ladder must hand its (date, hour) through to entry selection
    // unchanged: an id that matches ONLY after a strip still prices
    // peak/off-peak and effective-gated rows by the queried (date, hour).
    let m = PricedModel {
        id: "m".to_owned(),
        prices: vec![
            entry(0.2175e-6, 0.435e-6), // off-peak fallback
            PriceEntry {
                input: 0.435e-6,
                output: 0.87e-6,
                cache_read: 0.0,
                cache_write: 0.0,
                constraint: Some(Constraint::TimeWindow {
                    start: "01:00".to_owned(),
                    end: "04:00".to_owned(),
                }),
                mode: None,
                window_only: false,
            },
        ],
        effective_at: None,
    };
    let t = table(vec![m]);
    // `m:free` matches only via the colon strip, so the hour used comes
    // from the RETRY call, not the primary walk.
    let input = |hour: u8| t.rate_at("m:free", "2026-08-19", hour).map(|r| r.input);
    assert_eq!(input(2), Some(0.435e-6)); // peak
    assert_eq!(input(4), Some(0.2175e-6)); // off-peak (04:00 half-open)

    // Effective-gate propagation: the fixture's windowed deepseek-v4-pro row
    // is effective from 2026-08-23; a colon-stripped id respects the gate.
    let ft = PriceTable::capture(
        distill(FIXTURE, &fixture_guard()).expect("fixture distills"),
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        "2026-08-30".to_owned(),
        0,
        Vec::new(),
    );
    let ds = |date: &str| ft.rate_at("deepseek-v4-pro:free", date, 5).map(|r| r.input);
    assert_eq!(ds("2026-08-19"), None); // before the effective date: nothing
    assert_rate(ds("2026-08-28"), 6.6e-7); // after: base rate
}

// ── constraint resolution ────────────────────────────────────────────────────

#[test]
fn every_weekday_name_matches_the_feeds_spelling() {
    // A `Constraint::Days` compares this name against the feed's `days` set by
    // string, so one wrong arm silently unpeaks (or peaks) a whole weekday.
    // 2026-08-24..30 is one Monday-to-Sunday week, so all seven arms answer.
    let week = [
        ("2026-08-24", "monday"),
        ("2026-08-25", "tuesday"),
        ("2026-08-26", "wednesday"),
        ("2026-08-27", "thursday"),
        ("2026-08-28", "friday"),
        ("2026-08-29", "saturday"),
        ("2026-08-30", "sunday"),
    ];
    for (date, name) in week {
        assert_eq!(date_weekday(date), Some(name), "{date}");
    }
    // And behaviourally, through the selection the names exist for: an entry
    // constrained to one weekday is active on that day alone.
    for (date, name) in week {
        let m = PricedModel {
            id: "m".to_owned(),
            prices: vec![
                entry(1e-6, 2e-6),
                PriceEntry {
                    input: 3e-6,
                    output: 4e-6,
                    cache_read: 0.0,
                    cache_write: 0.0,
                    constraint: Some(Constraint::Days {
                        days: vec![name.to_owned()],
                        start: None,
                        end: None,
                    }),
                    mode: None,
                    window_only: false,
                },
            ],
            effective_at: None,
        };
        let t = table(vec![m]);
        for (other, _) in week {
            let want = if other == date { 3e-6 } else { 1e-6 };
            assert_rate(t.rate_at("m", other, 12).map(|r| r.input), want);
        }
    }
    // An unparseable date names no weekday, so the constraint is never active
    // and selection falls through to the base entry.
    assert_eq!(date_weekday("not-a-date"), None);
    assert_eq!(date_weekday("2026-13-40"), None);
}

#[test]
fn time_window_hour_granularity_boundaries() {
    // deepseek-chat's real V3-era window: peak 00:30–16:30Z, off-peak else.
    // At hour granularity `(start_h,start_m) <= (h,0) < (end_h,end_m)`:
    // hour 0 is off-peak (00:00 < 00:30) and hour 16 is PEAK (16:00 < 16:30);
    // the :30 boundaries are half-mispriced by construction (documented).
    let chat = PricedModel {
        id: "deepseek-chat".to_owned(),
        prices: vec![
            entry(0.135e-6, 0.55e-6),
            PriceEntry {
                input: 0.27e-6,
                output: 1.1e-6,
                cache_read: 0.0,
                cache_write: 0.0,
                constraint: Some(Constraint::TimeWindow {
                    start: "00:30:00Z".to_owned(),
                    end: "16:30:00Z".to_owned(),
                }),
                mode: None,
                window_only: false,
            },
        ],
        effective_at: None,
    };
    let t = table(vec![chat]);
    let input = |hour: u8| {
        t.rate_at("deepseek-chat", "2026-08-19", hour)
            .map(|r| r.input)
    };
    assert_eq!(input(0), Some(0.135e-6)); // off-peak
    assert_eq!(input(5), Some(0.27e-6)); // peak
    assert_eq!(input(16), Some(0.27e-6)); // peak: (16,0) < (16,30)
    assert_eq!(input(17), Some(0.135e-6)); // off-peak again
    assert_eq!(input(23), Some(0.135e-6)); // off-peak
}

#[test]
fn two_window_peak_offpeak_peak() {
    // Reversed-entry selection tries the 06:00 window first, then 01:00, then
    // the unconstrained off-peak fallback.
    let t = table(vec![two_window_model()]);
    let input = |hour: u8| {
        t.rate_at("deepseek-v4-pro", "2026-08-19", hour)
            .map(|r| r.input)
    };
    assert_eq!(input(1), Some(0.435e-6)); // peak, first window
    assert_eq!(input(4), Some(0.2175e-6)); // 04:00 is excluded (half-open)
    assert_eq!(input(5), Some(0.2175e-6)); // gap between windows
    assert_eq!(input(7), Some(0.435e-6)); // peak, second window
    assert_eq!(input(10), Some(0.2175e-6)); // 10:00 excluded
    assert_eq!(input(23), Some(0.2175e-6)); // off-peak
}

#[test]
fn no_active_entry_prices_nothing() {
    // The old resolver served `prices[0]` when nothing matched — the leak
    // that would have priced a row before its effective date. A model whose
    // entries are ALL inactive now prices nothing.
    let m = PricedModel {
        id: "windowed-only".to_owned(),
        prices: vec![
            PriceEntry {
                input: 3e-6,
                output: 4e-6,
                cache_read: 0.0,
                cache_write: 0.0,
                constraint: Some(Constraint::TimeWindow {
                    start: "01:00".to_owned(),
                    end: "04:00".to_owned(),
                }),
                mode: None,
                window_only: false,
            },
            PriceEntry {
                input: 9e-6,
                output: 10e-6,
                cache_read: 0.0,
                cache_write: 0.0,
                constraint: Some(Constraint::TimeWindow {
                    start: "06:00".to_owned(),
                    end: "10:00".to_owned(),
                }),
                mode: None,
                window_only: false,
            },
        ],
        effective_at: None,
    };
    let t = table(vec![m]);
    assert!(t.rate_at("windowed-only", "2026-08-19", 5).is_none());
    assert!(
        t.rate_at("windowed-only", "2026-08-19", 2).is_some(),
        "an active window still prices"
    );
}

// ── effective_at gating ──────────────────────────────────────────────────────

#[test]
fn effective_at_gates_the_whole_row() {
    // The fixture's real deepseek-v4-pro row: effective 2026-08-23, weekday
    // peak windows 01:00-04:00 and 06:00-10:00 UTC. A query before the date
    // prices NOTHING — the gate covers the window entries, not only the base.
    let t = PriceTable::capture(
        distill(FIXTURE, &fixture_guard()).expect("fixture distills"),
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        "2026-08-30".to_owned(),
        0,
        Vec::new(),
    );
    let input = |date: &str, hour: u8| t.rate_at("deepseek-v4-pro", date, hour).map(|r| r.input);
    // 2026-08-19 is a Wednesday: the 01:00 window would match hour 2 — but
    // the row is not yet effective.
    assert_eq!(input("2026-08-19", 2), None);
    // The effective date itself prices: 2026-08-23 is a Sunday, so hour 2
    // is base rate.
    assert_rate(input("2026-08-23", 2), 6.6e-7);
    // 2026-08-28 is a Friday: peak hours price the window entries.
    assert_rate(input("2026-08-28", 2), 1.32e-6);
    assert_rate(input("2026-08-28", 5), 6.6e-7);
    assert_rate(input("2026-08-28", 8), 1.32e-6);
    assert_rate(input("2026-08-28", 23), 6.6e-7);
    // 2026-08-30 is a Sunday: the weekday windows do not apply.
    assert_rate(input("2026-08-30", 8), 6.6e-7);
}

#[test]
fn future_effective_row_prices_nothing_until_its_date() {
    // The fixture's synthetic future-effective row (no live row exercises
    // this): flat base rates apply from 2026-12-31 on.
    let t = PriceTable::capture(
        distill(FIXTURE, &fixture_guard()).expect("fixture distills"),
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        "2026-08-30".to_owned(),
        0,
        Vec::new(),
    );
    let input = |date: &str| {
        t.rate_at("synth-future-effective", date, 0)
            .map(|r| r.input)
    };
    assert_eq!(input("2026-12-30"), None);
    assert_rate(input("2026-12-31"), 2.5e-7);
    assert_rate(input("2027-01-01"), 2.5e-7);
}

// ── window overlap precedence ────────────────────────────────────────────────

#[test]
fn later_window_entry_wins_when_both_match() {
    // The fixture's synthetic overlap row (no live kept-source pair overlaps;
    // the zai glm-5.3-flash canonical case is quota-only and skipped at
    // distill, so it cannot serve as the pin): a weekday whole-day entry,
    // then a weekday 08:00-20:00 entry. Friday hour 10 matches BOTH — the
    // later entry wins.
    let t = PriceTable::capture(
        distill(FIXTURE, &fixture_guard()).expect("fixture distills"),
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        "2026-08-30".to_owned(),
        0,
        Vec::new(),
    );
    let rate = |date: &str, hour: u8| t.rate_at("synth-overlap", date, hour).expect("priced");
    assert!(
        (rate("2026-08-28", 10).input - 5e-7).abs() < 1e-12,
        "later entry wins"
    );
    assert!(
        (rate("2026-08-28", 5).input - 3e-7).abs() < 1e-12,
        "only the whole-day entry"
    );
    assert!(
        (rate("2026-08-28", 10).output - 2e-7).abs() < 1e-12,
        "output inherits base"
    );
    assert!(
        (rate("2026-08-30", 10).input - 1e-7).abs() < 1e-12,
        "Sunday: base rate"
    );
}

// ── snapshot history ─────────────────────────────────────────────────────────

#[test]
fn snapshot_picks_rate_live_on_date() {
    let history = vec![
        RateSnapshot {
            captured: "2026-01-01".to_owned(),
            models: vec![eq_model("m", 1e-6, 2e-6)],
        },
        RateSnapshot {
            captured: "2026-06-01".to_owned(),
            models: vec![eq_model("m", 2e-6, 4e-6)],
        },
    ];
    let t = PriceTable::from_parts(
        history[1].models.clone(),
        history,
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        0,
    );
    let input = |date: &str| t.rate_at("m", date, 0).map(|r| r.input);
    assert_eq!(input("2026-05-31"), Some(1e-6)); // day before the change
    assert_eq!(input("2026-06-01"), Some(2e-6)); // the change date itself
    assert_eq!(input("2026-09-01"), Some(2e-6)); // after
}

#[test]
fn date_before_first_snapshot_uses_first() {
    let t = table(vec![eq_model("m", 1e-6, 2e-6)]);
    assert_eq!(t.rate_at("m", "2025-01-01", 0).map(|r| r.input), Some(1e-6));
}

#[test]
fn capture_appends_only_on_change() {
    let t = PriceTable::capture(
        vec![eq_model("m", 1e-6, 2e-6)],
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        "2026-08-19".to_owned(),
        42,
        Vec::new(),
    );
    assert_eq!(t.data.history.len(), 1);

    // Identical refetch: same models → no new snapshot, capture date dropped.
    let t2 = PriceTable::capture(
        vec![eq_model("m", 1e-6, 2e-6)],
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        "2026-08-20".to_owned(),
        43,
        t.data.history.clone(),
    );
    assert_eq!(t2.data.history.len(), 1);
    assert_eq!(t2.data.history[0].captured, "2026-08-19");

    // A rate change appends.
    let t3 = PriceTable::capture(
        vec![eq_model("m", 2e-6, 4e-6)],
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        "2026-08-20".to_owned(),
        44,
        t2.data.history.clone(),
    );
    assert_eq!(t3.data.history.len(), 2);
    assert_eq!(t3.data.history[1].captured, "2026-08-20");
    // The working set is the newest snapshot's models.
    assert_eq!(
        t3.rate_at("m", "2026-08-20", 0).map(|r| r.input),
        Some(2e-6)
    );
}

#[test]
fn capture_caps_history_at_180() {
    let mut t = PriceTable::capture(
        vec![eq_model("m", 0.0, 0.0)],
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        "2026-01-01".to_owned(),
        0,
        Vec::new(),
    );
    for i in 1..=182u32 {
        let rate = f64::from(i) * 1e-6;
        t = PriceTable::capture(
            vec![eq_model("m", rate, 0.0)],
            Vec::new(),
            Vec::new(),
            CanonicalMap::default(),
            format!("2026-{i:03}"),
            u64::from(i),
            t.data.history.clone(),
        );
    }
    assert_eq!(t.data.history.len(), HISTORY_CAP);
    // 183 appends total: the three oldest (rates 0, 1, 2) dropped.
    assert!(
        (t.data.history[0].models[0].prices[0].input - 3e-6).abs() < 1e-12,
        "got {}",
        t.data.history[0].models[0].prices[0].input
    );
    assert!(
        (t.data.history[HISTORY_CAP - 1].models[0].prices[0].input - 182e-6).abs() < 1e-9,
        "got {}",
        t.data.history[HISTORY_CAP - 1].models[0].prices[0].input
    );
}

#[test]
fn cache_round_trip_preserves_history() {
    let sandbox = HomeSandbox::new();
    let history = vec![
        RateSnapshot {
            captured: "2026-01-01".to_owned(),
            models: vec![eq_model("m", 1e-6, 2e-6)],
        },
        RateSnapshot {
            captured: "2026-06-01".to_owned(),
            models: vec![eq_model("m", 2e-6, 4e-6)],
        },
    ];
    let table = PriceTable::from_parts(
        history[1].models.clone(),
        history,
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        12345,
    );
    let path = sandbox
        .home()
        .join(".clauth")
        .join("ai_pricelog_v4_price_cache.json");
    save_cache(&path, &table);

    let loaded = load_cached().expect("cache loads");
    assert_eq!(loaded.fetched_at_ms, 12345);
    assert_eq!(loaded.data.history.len(), 2);
    assert_eq!(
        loaded.rate_at("m", "2026-08-19", 0).map(|r| r.input),
        Some(2e-6)
    );
    assert_eq!(
        loaded.rate_at("m", "2026-02-01", 0).map(|r| r.input),
        Some(1e-6)
    );
}

#[test]
fn load_cache_rejects_empty_history() {
    let sandbox = HomeSandbox::new();
    let path = sandbox
        .home()
        .join(".clauth")
        .join("ai_pricelog_v4_price_cache.json");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(&path, r#"{"fetched_at_ms": 1, "history": []}"#).expect("write");
    assert!(load_cached().is_none());
}

#[test]
fn stale_caches_deleted_once() {
    // Every superseded cache file goes in one cleanup pass after the first
    // successful new-cache write; the flag is set before the deletes, so a
    // reappearing file is never re-deleted. The v3-feed name joins the two
    // pre-ai-pricelog ones: its `store` was filtered by the retired provider
    // allowlist, so a v4 build reading it would serve the rows this change
    // drops for as long as `first_delay` holds off the first fetch.
    let sandbox = HomeSandbox::new();
    let dir = sandbox.home().join(".clauth");
    let new_path = dir.join("ai_pricelog_v4_price_cache.json");
    let stale: Vec<PathBuf> = [
        "price_cache.json",
        "genai_price_cache.json",
        "ai_pricelog_price_cache.json",
    ]
    .iter()
    .map(|name| dir.join(name))
    .collect();
    let write_all = || {
        std::fs::create_dir_all(&dir).expect("mkdir");
        for path in &stale {
            std::fs::write(path, "{}").expect("write");
        }
    };
    write_all();

    let mut done = false;
    delete_stale_cache_once(&new_path, &mut done);
    assert!(done);
    for path in &stale {
        assert!(!path.exists(), "{}", path.display());
    }

    write_all();
    delete_stale_cache_once(&new_path, &mut done);
    for path in &stale {
        assert!(path.exists(), "{}", path.display());
    }
}

/// A hand-written cache body with this build's distill stamp prepended, so a
/// fixture pinning some other cache property is not refused for its stamp.
fn stamped(json: &str) -> String {
    json.replacen('{', &format!("{{\"distill_stamp\": {DISTILL_STAMP}, "), 1)
}

#[test]
fn the_v3_cache_name_is_not_the_one_this_build_reads() {
    // The upgrade path: a v3-era cache sitting in place must NOT prime this
    // build. Its bytes parse — the cached types never moved — so with the
    // distill stamp held equal, nothing but the filename separates "loads the
    // old guard's rows" from "starts cold", and `first_delay` would hold the
    // first v4 fetch off by the interval minus the cache's age.
    let sandbox = HomeSandbox::new();
    let dir = sandbox.home().join(".clauth");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let old = dir.join("ai_pricelog_price_cache.json");
    std::fs::write(
        &old,
        stamped(
            r#"{"fetched_at_ms": 7, "history": [{"captured": "2026-01-01", "models": [{"id": "m", "prices": [{"input": 1e-6, "output": 2e-6, "cache_read": 0.0, "cache_write": 0.0, "constraint": null}], "effective_at": null}]}]}"#,
        ),
    )
    .expect("write");
    assert!(
        load_cached().is_none(),
        "the v3 cache name must not prime a v4 build"
    );
    // A cold cache is what `first_delay` ticks immediately, so the upgrade
    // fetches on the next start rather than up to an interval later.
    assert_eq!(
        first_delay(None, 1_000_000, REFRESH_INTERVAL),
        Duration::ZERO
    );
    // Written under the new name, the same bytes do prime it.
    std::fs::rename(&old, dir.join("ai_pricelog_v4_price_cache.json")).expect("rename");
    assert_eq!(load_cached().map(|t| t.fetched_at_ms), Some(7));
}

#[test]
fn a_cache_distilled_under_older_override_rules_is_not_served() {
    // The cache holds DISTILLED entries, so a distill fix never reaches rows
    // already on disk: the bytes below are what the build that turned fast
    // mode into an always-on entry wrote for Opus 5.5 (its second entry has no
    // constraint and doubles every token). Served, they would keep pricing at
    // 2x until the next fetch, up to a day later; refused, the start is cold
    // and fetches at once. A cache this build saves still loads.
    let sandbox = HomeSandbox::new();
    let dir = sandbox.home().join(".clauth");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("ai_pricelog_v4_price_cache.json");
    std::fs::write(
        &path,
        r#"{"fetched_at_ms": 7, "history": [{"captured": "2026-10-14", "models": [{"id": "claude-opus-5-5", "prices": [{"input": 4e-06, "output": 2e-05, "cache_read": 2e-07, "cache_write": 5e-06, "constraint": null, "window_only": false}, {"input": 8e-06, "output": 4e-05, "cache_read": 2e-07, "cache_write": 5e-06, "constraint": null, "window_only": false}], "effective_at": null}]}]}"#,
    )
    .expect("write");
    assert!(
        load_cached().is_none(),
        "a cache distilled under the old override rules must not prime this build"
    );

    let table = PriceTable::from_parts(
        vec![eq_model("m", 2e-6, 4e-6)],
        vec![RateSnapshot {
            captured: "2026-10-14".to_owned(),
            models: vec![eq_model("m", 2e-6, 4e-6)],
        }],
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        9,
    );
    save_cache(&path, &table);
    assert_eq!(load_cached().map(|t| t.fetched_at_ms), Some(9));
}

// ── real-index fixture ───────────────────────────────────────────────────────

#[test]
fn fixture_distills_resolvers_and_excludes_resellers() {
    let models = distill(FIXTURE, &fixture_guard()).expect("fixture distills");
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    // The vendorless reseller's source is dropped row by row, so nothing of
    // it survives.
    assert!(!ids.contains(&"aion-labs/aion-2.0"));
    // The first-party representatives survive.
    for id in [
        "claude-opus-5",
        "gpt-4.1",
        "qwen3.8-max",
        "glm-5.3-flash",
        "kimi-k2.6",
        "grok-4.6",
        "deepseek-v4-pro",
        "synth-future-effective",
        "synth-overlap",
    ] {
        assert!(ids.contains(&id), "{id} missing");
    }
    // dashscope's six resold rows drop on the vendor comparison, its own qwen
    // row beside them survives.
    for id in [
        "deepseek-v3.2",
        "deepseek-v4-flash",
        "glm-5.1",
        "glm-5.2",
        "kimi-k2.7-code",
    ] {
        assert!(!ids.contains(&id), "resold row {id} must drop");
    }
    // deepseek's own deepseek-r1 row carries `removed_at`: it is first-party,
    // so only the delisting can drop it — and the row above it from the same
    // source shows the guard kept that source's rows.
    assert!(
        !ids.contains(&"deepseek-r1"),
        "a first-party delisted row must drop too"
    );
    assert!(
        distill(FIXTURE, &all_first_party(FIXTURE))
            .expect("fixture distills")
            .iter()
            .all(|m| m.id != "deepseek-r1"),
        "and it drops with no resold guard at all — the stamp is what dashes it"
    );

    let t = PriceTable::capture(
        models,
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        "2026-08-30".to_owned(),
        0,
        Vec::new(),
    );
    // One claude-* row prices.
    let claude = t
        .rate_at("claude-opus-5", "2026-08-30", 0)
        .expect("claude row prices");
    assert!((claude.input - 5e-6).abs() < 1e-12);
    assert!((claude.output - 25e-6).abs() < 1e-12);
    assert!((claude.cache_read - 5e-7).abs() < 1e-12);
    // The 1-hour cache-write field stays unused: the 5-minute rate wins.
    assert!((claude.cache_write - 6.25e-6).abs() < 1e-12);
    // One gpt-* row prices.
    let gpt = t
        .rate_at("gpt-4.1", "2026-08-30", 0)
        .expect("gpt row prices");
    assert!((gpt.input - 2e-6).abs() < 1e-12);
    assert!((gpt.output - 8e-6).abs() < 1e-12);
    // One qwen-* row prices.
    let qwen = t
        .rate_at("qwen3.8-max", "2026-08-30", 0)
        .expect("qwen row prices");
    assert!((qwen.input - 2e-6).abs() < 1e-12);
    assert!((qwen.output - 6e-6).abs() < 1e-12);

    // The ruling's regression guard: deepseek-v4-pro prices deepseek's OWN
    // row and never the dashscope resold copy — the dashscope row carries
    // `removed_at` and is delisted at distill, so exactly one distilled model
    // carries the id, and its rates are deepseek's own.
    let ds_models: Vec<&PricedModel> = t
        .data
        .models
        .iter()
        .filter(|m| m.id.eq_ignore_ascii_case("deepseek-v4-pro"))
        .collect();
    assert_eq!(ds_models.len(), 1, "the delisted copy must not shadow");
    assert_eq!(ds_models[0].prices[0].constraint, None);
    assert!((ds_models[0].prices[0].input - 6.6e-7).abs() < 1e-12);
    assert!((ds_models[0].prices[0].output - 1.98e-6).abs() < 1e-12);
    // Bracket-stripped ids resolve through the same row.
    assert_rate(
        t.rate_at("deepseek-v4-pro[1m]", "2026-08-28", 5)
            .map(|r| r.input),
        6.6e-7,
    );
}

// ── cost ─────────────────────────────────────────────────────────────────────

#[test]
fn cost_sums_all_four_buckets() {
    // Clean rates: $1/$2/$0.10/$1.25 per million.
    let t = table(vec![PricedModel {
        id: "m".to_owned(),
        prices: vec![PriceEntry {
            input: 1e-6,
            output: 2e-6,
            cache_read: 1e-7,
            cache_write: 1.25e-6,
            constraint: None,
            mode: None,
            window_only: false,
        }],
        effective_at: None,
    }]);
    let m = model("m", 1_000_000, 1_000_000, 1_000_000, 1_000_000);
    // 1.0 + 2.0 + 0.10 + 1.25 = 4.35
    let c = t.cost_at(&m, "2026-08-19", 0).expect("priced");
    assert!((c - 4.35).abs() < 1e-9, "got {c}");
}

#[test]
fn cost_none_for_unpriced_model() {
    let t = table(vec![PricedModel {
        id: "m".to_owned(),
        prices: vec![PriceEntry {
            input: 1e-6,
            output: 2e-6,
            cache_read: 1e-7,
            cache_write: 1.25e-6,
            constraint: None,
            mode: None,
            window_only: false,
        }],
        effective_at: None,
    }]);
    assert!(
        t.cost_at(&model("unknown", 1000, 0, 0, 0), "2026-08-19", 0)
            .is_none()
    );
}

#[test]
fn cost_at_uses_dated_rate() {
    // A table with two snapshots: cost_at follows the date's rate.
    let history = vec![
        RateSnapshot {
            captured: "2026-01-01".to_owned(),
            models: vec![eq_model("m", 1e-6, 2e-6)],
        },
        RateSnapshot {
            captured: "2026-06-01".to_owned(),
            models: vec![eq_model("m", 2e-6, 4e-6)],
        },
    ];
    let t = PriceTable::from_parts(
        history[1].models.clone(),
        history,
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        0,
    );
    let m = model("m", 1_000_000, 0, 0, 0);
    assert!((t.cost_at(&m, "2026-05-01", 0).expect("priced") - 1.0).abs() < 1e-9);
    assert!((t.cost_at(&m, "2026-06-01", 0).expect("priced") - 2.0).abs() < 1e-9);
}

#[test]
fn cost_day_prices_each_hour_at_its_rate() {
    // Peak hours 1-3 and 6-9 (7 hours) at $0.435/M, the other 17 at half.
    let t = table(vec![two_window_model()]);
    let mut hours = [HourTokens::default(); 24];
    for h in &mut hours {
        h.input = 1_000_000;
    }
    let cost = t
        .cost_day("deepseek-v4-pro", "2026-08-19", &hours)
        .expect("priced");
    let expected = 7.0 * 0.435 + 17.0 * 0.2175;
    assert!((cost - expected).abs() < 1e-9, "got {cost}");

    // An unpriced model is None even with tokens on the clock.
    assert!(t.cost_day("unknown", "2026-08-19", &hours).is_none());
}

// ── memo ─────────────────────────────────────────────────────────────────────

#[test]
fn the_cost_lens_walks_each_model_and_date_once() {
    // The weekly lens' shape: `render::tokens::day_cost_split` prices each of a
    // day's 24 hours through `rate_at`, for every model, every day, on every
    // frame. The match walk is hour-independent, so a week of that is one walk
    // per (model, date) however many hours and frames ask for it.
    let models = || vec![two_window_model(), eq_model("m", 1e-6, 2e-6)];
    let ids = ["deepseek-v4-pro", "m"];
    let week: Vec<String> = (19..=25).map(|d| format!("2026-08-{d}")).collect();
    let frame = |t: &PriceTable| -> f64 {
        let mut usd = 0.0;
        for date in &week {
            for id in ids {
                for hour in 0..24u8 {
                    usd += t.rate_at(id, date, hour).expect("priced").input;
                }
            }
        }
        usd
    };

    let t = table(models());
    let first = frame(&t);
    assert_eq!(t.walks(), 14, "one walk per (model, date), never per hour");
    let second = frame(&t);
    assert_eq!(t.walks(), 14, "and the next frame walks nothing at all");
    assert!((first - second).abs() < 1e-15, "{first} vs {second}");

    // The figures a table that remembers nothing produces, one query at a time.
    let mut cold = 0.0;
    for date in &week {
        for id in ids {
            for hour in 0..24u8 {
                cold += table(models())
                    .rate_at(id, date, hour)
                    .expect("priced")
                    .input;
            }
        }
    }
    assert!((first - cold).abs() < 1e-15, "{first} vs {cold}");

    // And `cost_day`, which resolves the model once and prices 24 hours off it,
    // lands on the same total as 24 separate `rate_at` calls.
    let mut hours = [HourTokens::default(); 24];
    for h in &mut hours {
        h.input = 1_000_000;
    }
    let mut day = 0.0;
    let mut per_hour = 0.0;
    for id in ids {
        day += t.cost_day(id, &week[0], &hours).expect("priced");
        for hour in 0..24u8 {
            per_hour += t.rate_at(id, &week[0], hour).expect("priced").input * 1_000_000.0;
        }
    }
    assert!((day - per_hour).abs() < 1e-9, "{day} vs {per_hour}");
}

#[test]
fn an_unpriced_id_is_remembered_as_unpriced() {
    // A miss costs the FULL ladder — every candidate form against every model —
    // so it is the walk least worth repeating. Unpriced ids reach the lens on
    // every frame too: a local fine-tune the feed carries no rate for.
    let t = table(vec![eq_model("m", 1e-6, 2e-6)]);
    assert!(t.rate_at("qwable-9b", "2026-08-19", 0).is_none());
    assert_eq!(t.walks(), 1);
    assert!(t.rate_at("qwable-9b", "2026-08-19", 7).is_none());
    assert_eq!(t.walks(), 1, "the miss is remembered, not re-walked");
}

#[test]
fn the_memo_keys_on_the_date_so_two_snapshots_do_not_bleed() {
    // The same id sits at a different offset in each era's snapshot. Remembering
    // it by id alone would price the June query at January's offset, which here
    // is a different model at 9× the rate.
    let history = vec![
        RateSnapshot {
            captured: "2026-01-01".to_owned(),
            models: vec![eq_model("m", 1e-6, 2e-6)],
        },
        RateSnapshot {
            captured: "2026-06-01".to_owned(),
            models: vec![eq_model("other", 9e-6, 9e-6), eq_model("m", 2e-6, 4e-6)],
        },
    ];
    let t = PriceTable::from_parts(
        history[1].models.clone(),
        history,
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        0,
    );
    let input = |date: &str| t.rate_at("m", date, 0).map(|r| r.input);
    assert_eq!(input("2026-05-31"), Some(1e-6));
    assert_eq!(input("2026-06-01"), Some(2e-6));
    assert_eq!(
        t.walks(),
        2,
        "one walk per date, since the snapshots differ"
    );
}

// ── the zai quota rows ───────────────────────────────────────────────────────

#[test]
fn zai_quota_entries_mark_windows_but_never_price() {
    // The fixture's real glm-5.3-flash row: the quota_multiplier-only entries
    // distill to `window_only` entries — the windowless one drops, the windowed
    // one marks hours — so a weekday peak hour still prices the flat base and
    // the peak indicator sees zai's 06:00–10:00 window through the provider
    // path.
    let models = distill(FIXTURE, &fixture_guard()).expect("fixture distills");
    let flash = models
        .iter()
        .find(|m| m.id == "glm-5.3-flash")
        .expect("row distills")
        .clone();
    assert_eq!(flash.prices.len(), 2, "base plus the windowed quota marker");
    assert!(!flash.prices[0].window_only, "the base entry prices");
    assert!(flash.prices[1].window_only, "the quota entry never prices");
    let t = PriceTable::capture(
        models,
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        "2026-08-30".to_owned(),
        0,
        Vec::new(),
    );
    // 2026-08-28 is a Friday: hour 8 sits inside the window, yet the flat
    // base prices it — a weight is not a rate.
    let rate = t.rate_at("glm-5.3-flash", "2026-08-28", 8).expect("priced");
    assert!(
        (rate.input - 7.5e-8).abs() < 1e-15,
        "no peak multiplier applies"
    );
    assert!((rate.output - 2.5e-7).abs() < 1e-15);
    // And the indicator reads the window the pricing ignores: a zai store key
    // over the same distilled row.
    let keyed = PriceTable::store_key_table("zai", flash.clone(), "2026-08-30");
    let s = keyed
        .peak_state_source("zai", at("2026-09-14 08:00"))
        .expect("the quota window feeds the indicator");
    assert!(s.peak, "08:00 UTC monday sits inside 06:00–10:00");
    // Outside the window, off-peak.
    let s = keyed
        .peak_state_source("zai", at("2026-09-14 12:00"))
        .expect("the quota window feeds the indicator");
    assert!(!s.peak, "12:00 UTC monday sits outside the window");
}

// ── delisted rows ────────────────────────────────────────────────────────────

#[test]
fn removed_at_stamped_entries_price_nothing() {
    // The index's removal convention keeps a row with its last prices and
    // stamps it `removed_at`; the stamp is what makes a delisting effective
    // in clauth. deepseek's own deepseek-r1 row is the pin that isolates the
    // stamp — it is FIRST-PARTY, so the resold guard cannot be what dashes
    // it. The dashscope ids beside it drop for the other reason and stay
    // unpriced too, having no live twin.
    let t = PriceTable::capture(
        distill(FIXTURE, &fixture_guard()).expect("fixture distills"),
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        "2026-08-30".to_owned(),
        0,
        Vec::new(),
    );
    for id in [
        "deepseek-r1",
        "deepseek-v3.2",
        "deepseek-v4-flash",
        "glm-5.1",
        "glm-5.2",
        "kimi-k2.7-code",
    ] {
        for date in ["2026-01-01", "2026-08-30", "2027-01-01"] {
            for hour in [0, 12, 23] {
                assert!(
                    t.rate_at(id, date, hour).is_none(),
                    "delisted {id} priced at {date} hour {hour}"
                );
            }
        }
    }
}

// ── store-history dating ──────────────────────────────────────────────────────

/// Trimmed real ai-pricelog v4 history
/// (`tests/fixtures/ai-pricelog-history-trimmed.ndjson`): five of deepseek's
/// deepseek-v4-pro rows (the 2026-08-30 retro-effective windowed row whose
/// `when`s name a timezone, the 2026-08-26 whole-week windowed row, the
/// 08-16 / 05-22 / 04-24 flat rows), deepseek-v4-flash's 2026-04-24 row (the
/// alias chain's priced canonical) plus its 2026-08-26 windowed row (the
/// fixture's WINNING windowed row — the per-hour pin; the full store shadows
/// it with an 08-30 row, which the trim drops), grok-4.5's 2026-07-09 row
/// (the null-bound chain's canonical), minimax's MiniMax-M2.5-Lightning
/// price and bare-removal pair, two of together's four deepseek-v4-pro rows
/// (the 06-09 markup and the 08-28 removal), one of avian's two (the 05-04
/// markup), cloudflare's one row of its forty
/// (`@cf/deepseek-ai/deepseek-v4-pro-0813`, the dropped source's id behind the
/// reseller-dash pin), openrouter's `fees`-bearing claude-3-haiku row (it
/// parses, and the resold guard keeps it out of the walk), dashscope's
/// resold deepseek-v3.2 price and removal pair beside its OWN qwen3.8-max row
/// (the mixed-provider split), deepseek-r1's and deepseek-v3's 2025 rows (the
/// alias canonicals), deepseek-r1's 2026-08-31 removal row — a FIRST-PARTY
/// removal that CARRIES rates, the shape 15 keys of the real store hold and
/// the only one that can tell a live terminator from a rate-less row that
/// dashes on its own — and zai's glm-4.5 same-day pair (a kept-key tie group
/// that differs in rates at its key's newest observed day). Every line is
/// verbatim store bytes.
const HISTORY_FIXTURE: &str = include_str!("../fixtures/ai-pricelog-history-trimmed.ndjson");

/// A table whose only dating source is the history fixture — no snapshot log,
/// so every date resolves through the store walk.
fn store_table() -> PriceTable {
    PriceTable::from_parts(
        Vec::new(),
        Vec::new(),
        distill_history(HISTORY_FIXTURE, &fixture_guard()).expect("history distills"),
        Vec::new(),
        CanonicalMap::default(),
        0,
    )
}

#[test]
fn history_distills_first_party_keys_only() {
    let keys = distill_history(HISTORY_FIXTURE, &fixture_guard()).expect("history distills");
    let ids: Vec<&str> = keys.iter().map(|k| k.id.as_str()).collect();
    // First-seen store order. together / avian / cloudflare / openrouter
    // publish no vendor, and dashscope's deepseek-v3.2 pair is a resale, so
    // none of their rows enters: they can neither price an id nor delist it.
    // dashscope's OWN qwen row does enter, one row after the resale it lost.
    assert_eq!(
        ids,
        [
            "MiniMax-M2.5-Lightning",
            "deepseek-v4-flash",
            "deepseek-v4-pro",
            "grok-4.5",
            "glm-4.5",
            "qwen3.8-max",
            "deepseek-r1",
            "deepseek-v3",
            "deepseek-v3.2"
        ]
    );
    // Each surviving key names the source that MAKES it.
    assert!(
        keys.iter().all(|k| matches!(
            (k.source.as_str(), k.id.as_str()),
            ("deepseek", _)
                | ("minimax", _)
                | ("xai", _)
                | ("zai", _)
                | ("dashscope", "qwen3.8-max")
        )),
        "{:?}",
        keys.iter()
            .map(|k| (k.source.as_str(), k.id.as_str()))
            .collect::<Vec<_>>()
    );
    let ds = keys
        .iter()
        .find(|k| k.id == "deepseek-v4-pro")
        .expect("deepseek key");
    assert_eq!(ds.rows.len(), 5);
    // The bare removal row is kept as a terminator although it has no prices.
    let mm = keys
        .iter()
        .find(|k| k.id == "MiniMax-M2.5-Lightning")
        .expect("minimax key");
    assert_eq!(mm.rows.len(), 2);
    assert!(mm.rows[1].removed && mm.rows[1].model.is_none());

    // Tolerance: malformed lines skip beside a good one; zero keys fail.
    let mixed = concat!(
        r#"{"schema":4,"source":"deepseek","model_id":"m","observed_at":"2026-01-01","#,
        r#""rates":{"input":1,"output":2}}"#,
        "\nnot json\n{}\n"
    );
    assert_eq!(
        distill_history(mixed, &all_first_party_history(mixed))
            .expect("one key")
            .len(),
        1
    );
    assert!(distill_history("", &FirstParty::default()).is_err());
    assert!(distill_history("not json at all", &FirstParty::default()).is_err());
}

#[test]
fn history_drops_a_mixed_providers_resales_and_keeps_its_own() {
    // dashscope's fixture rows are a resold deepseek-v3.2 price + removal
    // pair beside its own qwen3.8-max row. The resale never enters, so
    // deepseek-v3.2 prices deepseek's own rows at every date the store
    // covers — dashscope's 0.57 markup and its removal both unreachable —
    // while dashscope's qwen row prices normally.
    let keys = distill_history(HISTORY_FIXTURE, &fixture_guard()).expect("history distills");
    assert!(
        !keys
            .iter()
            .any(|k| k.source == "dashscope" && k.id == "deepseek-v3.2"),
        "the resale must not enter the walk at all"
    );
    let t = store_table();
    for date in ["2026-08-29", "2026-08-30", "2026-09-05"] {
        let rate = t.rate_at("deepseek-v3.2", date, 0).expect("priced");
        assert!(
            (rate.input - 2.8e-7).abs() < 1e-12,
            "{date}: {}",
            rate.input
        );
        assert!((rate.output - 4.2e-7).abs() < 1e-12, "{date}");
        assert!((rate.cache_read - 2.8e-8).abs() < 1e-15, "{date}");
    }
    assert_rate(
        t.rate_at("qwen3.8-max", "2026-08-30", 0).map(|r| r.input),
        2e-6,
    );
}

#[test]
fn store_walk_prices_the_weekday_peak_windows_per_hour() {
    // 2026-08-26 is a Wednesday inside the windowed row's retro span: the
    // 01:00–04:00 and 06:00–10:00 weekday windows price their hours at the
    // peak rate, every other hour at half.
    let t = store_table();
    let input = |hour: u8| {
        t.rate_at("deepseek-v4-pro", "2026-08-26", hour)
            .map(|r| r.input)
    };
    assert_rate(input(2), 1.32e-6); // first window
    assert_rate(input(3), 1.32e-6);
    assert_rate(input(4), 6.6e-7); // 04:00 excluded (half-open)
    assert_rate(input(5), 6.6e-7); // gap between windows
    assert_rate(input(7), 1.32e-6); // second window
    assert_rate(input(10), 6.6e-7); // 10:00 excluded
    assert_rate(input(23), 6.6e-7);
}

#[test]
fn a_winning_history_rows_windows_price_per_hour() {
    // A history row's `overrides` feed the same per-hour selection an index
    // row's do: deepseek-v4-flash's real 2026-08-26 row (two windows, no day
    // set, so every day peaks) is the fixture's NEWEST v4-flash row and wins
    // the walk for 08-26 on — the 08-30 row that shadows it in the full store
    // is trimmed out. Dropping the override loop in `row_entries` flattens
    // every hour to the base rate and reds this pin.
    let t = store_table();
    let input = |date: &str, hour: u8| {
        t.rate_at("deepseek-v4-flash", date, hour)
            .map(|r| (r.input, r.cache_read))
    };
    assert_rate(input("2026-08-27", 2).map(|r| r.0), 4.4e-7); // peak window
    assert_rate(input("2026-08-27", 5).map(|r| r.0), 2.2e-7); // off-peak
    assert_rate(input("2026-08-27", 2).map(|r| r.1), 1.4e-8); // peak cache-read
    // Before the legacy row's day, the 04-24 flat row still wins.
    assert_rate(input("2026-04-25", 2).map(|r| r.0), 1.4e-7);
}

#[test]
fn store_walk_prices_weekend_days_in_the_retro_span_off_peak() {
    // The windowed row's windows are weekday-only: 2026-08-23 (Sun), 08-29
    // (Sat) and 08-30 (Sun) price base at peak hours. An observed-at-only
    // walk would pick the 08-26 legacy `peak_windows` row instead — its
    // windows carry no day set, so every day peaks — and this is the pin
    // that reds there.
    let t = store_table();
    for date in ["2026-08-23", "2026-08-29", "2026-08-30"] {
        assert_rate(
            t.rate_at("deepseek-v4-pro", date, 2).map(|r| r.input),
            6.6e-7,
        );
    }
}

#[test]
fn store_walk_retro_dates_the_windowed_row_before_its_observation() {
    // The 2026-08-30 row applies from its effective_at (2026-08-23): the day
    // before prices the 08-16 row (no cache-read rate), the day itself prices
    // the windowed row's base — same input, the cache-read key flips.
    let t = store_table();
    let cache_read = |date: &str| t.rate_at("deepseek-v4-pro", date, 0).map(|r| r.cache_read);
    assert_eq!(cache_read("2026-08-22"), Some(0.0));
    assert_rate(cache_read("2026-08-23"), 2.2e-8);
    assert_rate(
        t.rate_at("deepseek-v4-pro", "2026-08-23", 0)
            .map(|r| r.input),
        6.6e-7,
    );
}

#[test]
fn store_walk_prices_each_side_of_a_reprice_at_its_own_rate() {
    // deepseek repriced 1.74 → 0.435 → 0.66 (2026-05-22, 2026-08-16): each
    // side of a reprice date prices at its own rate.
    let t = store_table();
    let input = |date: &str| t.rate_at("deepseek-v4-pro", date, 0).map(|r| r.input);
    assert_rate(input("2026-04-24"), 1.74e-6);
    assert_rate(input("2026-05-22"), 4.35e-7);
    assert_rate(input("2026-08-15"), 4.35e-7);
    assert_rate(input("2026-08-16"), 6.6e-7);
}

#[test]
fn store_walk_dash_before_the_oldest_row() {
    // A day before the store's oldest row for a key prices nothing:
    // pre-install days price from the store's own rows and dash only where
    // the store has none.
    let t = store_table();
    assert!(t.rate_at("deepseek-v4-pro", "2026-04-23", 5).is_none());
    assert_rate(
        t.rate_at("deepseek-v4-pro", "2026-04-24", 5)
            .map(|r| r.input),
        1.74e-6,
    );
}

#[test]
fn store_walk_keeps_pricing_past_the_newest_observation() {
    // 2026-08-31 (Mon) is past the newest observed row (08-30): the windowed
    // row keeps pricing, peak windows included — observed dates never go
    // stale the way snapshot capture dates did.
    let t = store_table();
    assert_rate(
        t.rate_at("deepseek-v4-pro", "2026-08-31", 2)
            .map(|r| r.input),
        1.32e-6,
    );
}

#[test]
fn removal_row_terminates_the_key_from_its_date() {
    // MiniMax-M2.5-Lightning's 2026-08-27 row is a bare removal (no prices):
    // earlier days keep pricing its 2026-02-12 row, the removal date and
    // everything after price nothing, whatever case the ledger spells the id
    // in.
    let t = store_table();
    assert_rate(
        t.rate_at("MiniMax-M2.5-Lightning", "2026-08-26", 0)
            .map(|r| r.input),
        3e-7,
    );
    assert!(
        t.rate_at("MiniMax-M2.5-Lightning", "2026-08-27", 0)
            .is_none()
    );
    assert!(
        t.rate_at("minimax-m2.5-lightning", "2026-12-31", 12)
            .is_none()
    );
}

#[test]
fn a_removal_row_that_carries_rates_still_terminates_the_key() {
    // The removal row above is BARE, so it dashes whether or not `removed` is
    // read at all — `into_priced` finds no rates and the walk's winner has no
    // model either way. deepseek's real 2026-08-31 deepseek-r1 removal is the
    // other shape: the store keeps the last known rates ON the removal row,
    // and 15 first-party keys hold it (deepseek's retired r1/v3 line and all
    // of moonshot's v1 line, measured 2026-09-03). Only `removed` separates
    // "delisted" from "still 0.55/M" here, and both guards that read it —
    // `distill_history`'s `model: if removed { None }` and `row_for`'s early
    // return — are unbound without this row: with them deleted the key prices
    // its last rate forever instead of dashing.
    let keys = distill_history(HISTORY_FIXTURE, &fixture_guard()).expect("history distills");
    let r1 = keys
        .iter()
        .find(|k| k.id == "deepseek-r1")
        .expect("deepseek-r1 key");
    assert_eq!(r1.rows.len(), 2);
    let removal = &r1.rows[1];
    assert!(removal.removed, "the newest row is the removal");
    assert!(
        removal.model.is_none(),
        "a removal carries no distilled prices however many rates its line spells"
    );

    let t = store_table();
    let input = |date: &str| t.rate_at("deepseek-r1", date, 0).map(|r| r.input);
    // The day before still prices the 2025-01-20 row.
    assert_rate(input("2026-08-30"), 5.5e-7);
    // The removal date and every day after price nothing — never the
    // 0.55/M the removal row itself still spells.
    for date in ["2026-08-31", "2026-09-01", "2027-01-01"] {
        assert_eq!(input(date), None, "{date}");
    }
}

#[test]
fn reseller_history_rows_neither_price_nor_delist() {
    // together's rows for deepseek-v4-pro (markup 1.74 on 06-09, removal on
    // 08-28) and avian's (1.305 on 05-04) are reseller copies: the id prices
    // deepseek's own rows at deepseek's rates, and together's removal row
    // cannot terminate deepseek's key.
    let t = store_table();
    let input = |date: &str| t.rate_at("deepseek-v4-pro", date, 0).map(|r| r.input);
    assert_rate(input("2026-06-01"), 4.35e-7); // not avian's 1.305
    assert_rate(input("2026-06-09"), 4.35e-7); // not together's 1.74
    assert_rate(input("2026-08-29"), 6.6e-7); // past together's removal
}

#[test]
fn reseller_only_id_stays_a_dash() {
    // cloudflare is not a kept source, so the `@cf/` copy prices nothing
    // under any ladder form (the two-segment strip lands on
    // `deepseek-v4-pro-0813`, which no row carries).
    let t = store_table();
    assert!(
        t.rate_at("@cf/deepseek-ai/deepseek-v4-pro-0813", "2026-08-30", 0)
            .is_none()
    );
}

#[test]
fn store_history_dates_today_not_the_snapshot_log() {
    // Dating is the store walk for EVERY day, today included: a snapshot log
    // holding different rates never overrides it.
    let t = PriceTable::capture(
        vec![eq_model("deepseek-v4-pro", 9e-6, 9e-6)],
        distill_history(HISTORY_FIXTURE, &fixture_guard()).expect("history distills"),
        Vec::new(),
        CanonicalMap::default(),
        "2026-08-31".to_owned(),
        0,
        Vec::new(),
    );
    assert_rate(
        t.rate_at("deepseek-v4-pro", "2026-08-31", 0)
            .map(|r| r.input),
        6.6e-7,
    );

    // The snapshot log keeps its offline role: a table with no store history
    // still prices through the snapshot walk.
    let offline = PriceTable::capture(
        vec![eq_model("deepseek-v4-pro", 9e-6, 9e-6)],
        Vec::new(),
        Vec::new(),
        CanonicalMap::default(),
        "2026-08-31".to_owned(),
        0,
        Vec::new(),
    );
    assert_rate(
        offline
            .rate_at("deepseek-v4-pro", "2026-08-31", 0)
            .map(|r| r.input),
        9e-6,
    );
}

#[test]
fn cache_round_trips_the_store_dating_source() {
    let sandbox = HomeSandbox::new();
    let table = PriceTable::from_parts(
        vec![eq_model("m", 1e-6, 2e-6)],
        vec![RateSnapshot {
            captured: "2026-01-01".to_owned(),
            models: vec![eq_model("m", 1e-6, 2e-6)],
        }],
        distill_history(HISTORY_FIXTURE, &fixture_guard()).expect("history distills"),
        Vec::new(),
        CanonicalMap::default(),
        5,
    );
    let path = sandbox
        .home()
        .join(".clauth")
        .join("ai_pricelog_v4_price_cache.json");
    save_cache(&path, &table);

    let loaded = load_cached().expect("cache loads");
    assert_eq!(loaded.fetched_at_ms, 5);
    // Offline dating survives the round trip: a weekday peak inside the retro
    // span, and a dash before the store's oldest row.
    assert_rate(
        loaded
            .rate_at("deepseek-v4-pro", "2026-08-26", 2)
            .map(|r| r.input),
        1.32e-6,
    );
    assert!(loaded.rate_at("deepseek-v4-pro", "2026-04-23", 2).is_none());
    // With a store held, nothing prices off the snapshot log: an id only the
    // snapshot carries stays a dash.
    assert!(loaded.rate_at("m", "2026-08-19", 0).is_none());

    // A cache holding no store half (the serde default) loads with it empty
    // and prices through the snapshot walk until the next fetch fills it.
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &path,
        stamped(
            r#"{"fetched_at_ms": 7, "history": [{"captured": "2026-01-01", "models": [{"id": "m", "prices": [{"input": 1e-6, "output": 2e-6, "cache_read": 0.0, "cache_write": 0.0, "constraint": null}], "effective_at": null}]}]}"#,
        ),
    )
    .expect("write");
    let old = load_cached().expect("a store-less cache loads");
    assert_eq!(old.fetched_at_ms, 7);
    assert_eq!(
        old.rate_at("m", "2026-08-19", 0).map(|r| r.input),
        Some(1e-6)
    );
    // No store rows, so store-only dating cannot resolve.
    assert!(old.rate_at("deepseek-v4-pro", "2026-08-26", 2).is_none());
}

#[test]
fn a_price_row_after_a_removal_relists_the_key_from_its_date() {
    // The store's promised reappearance shape (its plan row 14): a fresh
    // price row appended after a removal. The index un-stamps the key then,
    // and the walk agrees — the removal wins (and dashes) the days it is
    // newest for, the fresh row re-lives the key from its own applies day.
    // Synthetic rows on the fixture's pattern; no store row exercises the
    // shape yet (verified against the 1971-row history, 2026-08-31).
    let rows = vec![
        dated_row(
            "2026-01-01",
            "2026-01-01",
            false,
            Some(eq_model("m", 1e-6, 2e-6)),
        ),
        dated_row("2026-02-01", "2026-02-01", true, None),
        dated_row(
            "2026-03-01",
            "2026-03-01",
            false,
            Some(eq_model("m", 3e-6, 6e-6)),
        ),
    ];
    let t = PriceTable::from_parts(
        Vec::new(),
        Vec::new(),
        vec![StoreKey {
            source: "deepseek".to_owned(),
            id: "m".to_owned(),
            rows,
        }],
        Vec::new(),
        CanonicalMap::default(),
        0,
    );
    let input = |date: &str| t.rate_at("m", date, 0).map(|r| r.input);
    assert_rate(input("2026-01-15"), 1e-6);
    assert_eq!(input("2026-02-15"), None); // removal is newest: dash
    assert_eq!(input("2026-02-28"), None);
    assert_rate(input("2026-03-01"), 3e-6); // reapplied: live again
}

#[test]
fn a_same_day_observed_tie_goes_to_the_later_append() {
    // zai's real glm-4.5 pair, both observed 2026-08-26 (the later append
    // added the cache-read key): the tie sits at the key's newest observed
    // day, so the pair is the walk's winner for every date from 08-26 on.
    let t = store_table();
    for date in ["2026-08-26", "2026-09-05"] {
        let rate = t.rate_at("glm-4.5", date, 0).expect("priced");
        assert!((rate.input - 6e-7).abs() < 1e-12, "{date}");
        assert!((rate.cache_read - 1.1e-7).abs() < 1e-15, "{date}");
    }
}

// ── canonical twin-ness ──────────────────────────────────────────────────────

/// A canonical-map table over the twin scenario: a live dashscope key for
/// `qwen3.6-27b` (the catalog does not name dashscope, so the bare id is its
/// own canonical), groq's slash-spelled qwen copy — the catalog maps it to
/// that same canonical — delisted beside a live deepseek-v3.2 key and
/// dashscope's same-spelled deepseek-v3.2 copy (the catalog maps both). The
/// keys are built literally rather than distilled: the resold guard drops a
/// resale before the twin-ness partition can see it, so what these rows model
/// is a CACHE written before that guard, whose keys the walk still has to
/// resolve. Synthetic rows on the fixture's pattern; the catalog entries are
/// verbatim store bytes.
fn twin_table() -> PriceTable {
    let (aliases, canonical) = (
        distill_aliases(ALIASES_FIXTURE).expect("aliases distill"),
        fixture_canonical(),
    );
    // A snapshot log holding one never-reached model: `load_cache` rejects a
    // cache with no snapshot history, and the store walk overrides the
    // snapshot for every query anyway.
    let snapshot = vec![eq_model("m", 1e-6, 2e-6)];
    PriceTable::from_parts(
        snapshot.clone(),
        vec![RateSnapshot {
            captured: "2026-01-01".to_owned(),
            models: snapshot,
        }],
        vec![
            StoreKey {
                source: "dashscope".to_owned(),
                id: "qwen3.6-27b".to_owned(),
                rows: vec![dated_row(
                    "2026-08-29",
                    "2026-08-29",
                    false,
                    Some(eq_model("qwen3.6-27b", 0.3e-6, 0.6e-6)),
                )],
            },
            StoreKey {
                source: "groq".to_owned(),
                id: "qwen/qwen3.6-27b".to_owned(),
                rows: vec![
                    dated_row(
                        "2026-06-01",
                        "2026-06-01",
                        false,
                        Some(eq_model("qwen/qwen3.6-27b", 0.6e-6, 1.2e-6)),
                    ),
                    dated_row("2026-06-15", "2026-06-15", true, None),
                ],
            },
            StoreKey {
                source: "deepseek".to_owned(),
                id: "deepseek-v3.2".to_owned(),
                rows: vec![dated_row(
                    "2026-08-01",
                    "2026-08-01",
                    false,
                    Some(eq_model("deepseek-v3.2", 0.28e-6, 0.42e-6)),
                )],
            },
            StoreKey {
                source: "dashscope".to_owned(),
                id: "deepseek-v3.2".to_owned(),
                rows: vec![
                    dated_row(
                        "2026-06-01",
                        "2026-06-01",
                        false,
                        Some(eq_model("deepseek-v3.2", 0.57e-6, 1.71e-6)),
                    ),
                    dated_row("2026-06-15", "2026-06-15", true, None),
                ],
            },
        ],
        aliases,
        canonical,
        0,
    )
}

#[test]
fn a_delisted_copy_whose_canonical_a_live_key_holds_never_prices() {
    // Cross-source twin-ness through the catalog's model registry. The raw
    // (source, id) walk prices each copy's own rows on its pre-removal days
    // (06-01..06-14: 0.6 in for the slash copy, 0.57 for the bare one) — the
    // shape this row kills. With canonical twin-ness neither copy ever
    // materializes: those days dash, and the slash spelling reprices through
    // the live first-party row's own walk via the ladder's strip.
    let t = twin_table();
    for date in ["2026-06-05", "2026-06-14", "2026-06-20"] {
        assert!(
            t.rate_at("qwen/qwen3.6-27b", date, 0).is_none(),
            "the slash copy priced {date}"
        );
        assert!(
            t.rate_at("deepseek-v3.2", date, 0).is_none(),
            "the bare copy priced {date}"
        );
    }
    assert_rate(
        t.rate_at("qwen/qwen3.6-27b", "2026-08-30", 0)
            .map(|r| r.input),
        0.3e-6,
    );
    assert_rate(
        t.rate_at("deepseek-v3.2", "2026-08-30", 0).map(|r| r.input),
        0.28e-6,
    );
}

#[test]
fn two_live_keys_on_one_canonical_keep_first_seen_order() {
    // Two live keys on one canonical id: the earlier key in store order wins
    // the ladder where both have candidates, and the later key still prices
    // the dates only it covers — canonical twin-ness never drops or reorders
    // live keys.
    let (aliases, canonical) = (
        distill_aliases(ALIASES_FIXTURE).expect("aliases distill"),
        fixture_canonical(),
    );
    let t = PriceTable::from_parts(
        Vec::new(),
        Vec::new(),
        vec![
            StoreKey {
                source: "dashscope".to_owned(),
                id: "deepseek-v3.2".to_owned(),
                rows: vec![dated_row(
                    "2026-08-29",
                    "2026-08-29",
                    false,
                    Some(eq_model("deepseek-v3.2", 0.57e-6, 1.71e-6)),
                )],
            },
            StoreKey {
                source: "deepseek".to_owned(),
                id: "deepseek-v3.2".to_owned(),
                rows: vec![dated_row(
                    "2025-12-01",
                    "2025-12-01",
                    false,
                    Some(eq_model("deepseek-v3.2", 0.28e-6, 0.42e-6)),
                )],
            },
        ],
        aliases,
        canonical,
        0,
    );
    // 2026-08-30: both keys have a candidate — first-seen wins the ladder.
    assert_rate(
        t.rate_at("deepseek-v3.2", "2026-08-30", 0).map(|r| r.input),
        0.57e-6,
    );
    // 2026-03-01: only the later key's row applies — it still prices.
    assert_rate(
        t.rate_at("deepseek-v3.2", "2026-03-01", 0).map(|r| r.input),
        0.28e-6,
    );
}

#[test]
fn an_unknown_pair_stays_its_own_key() {
    // (dashscope, "qwen/qwen3.6-27b") is a pair the catalog does not name —
    // its qwen3.6-27b entry lists groq's slash spelling, not dashscope's —
    // so [`PriceTable::canonical_of`]'s identity fallback keeps the copy its
    // own canonical: it still prices its own raw id on its pre-removal days
    // beside the live bare key. The two are NOT twins. A fetch can no longer
    // produce such a key (an unnamed pair is resold and drops at distill), so
    // the fallback's live reach is a cache written before the catalog half.
    let (aliases, canonical) = (
        distill_aliases(ALIASES_FIXTURE).expect("aliases distill"),
        fixture_canonical(),
    );
    let t = PriceTable::from_parts(
        Vec::new(),
        Vec::new(),
        vec![
            StoreKey {
                source: "dashscope".to_owned(),
                id: "qwen3.6-27b".to_owned(),
                rows: vec![dated_row(
                    "2026-08-29",
                    "2026-08-29",
                    false,
                    Some(eq_model("qwen3.6-27b", 0.3e-6, 0.6e-6)),
                )],
            },
            StoreKey {
                source: "dashscope".to_owned(),
                id: "qwen/qwen3.6-27b".to_owned(),
                rows: vec![
                    dated_row(
                        "2026-06-01",
                        "2026-06-01",
                        false,
                        Some(eq_model("qwen/qwen3.6-27b", 0.9e-6, 1.8e-6)),
                    ),
                    dated_row("2026-06-15", "2026-06-15", true, None),
                ],
            },
        ],
        aliases,
        canonical,
        0,
    );
    assert_rate(
        t.rate_at("qwen/qwen3.6-27b", "2026-06-05", 0)
            .map(|r| r.input),
        0.9e-6,
    );
    // The bare id prices the live key's own row on its dates.
    assert_rate(
        t.rate_at("qwen3.6-27b", "2026-08-30", 0).map(|r| r.input),
        0.3e-6,
    );
}

#[test]
fn canonical_map_round_trips_and_old_caches_load_identity() {
    let sandbox = HomeSandbox::new();
    let table = twin_table();
    let path = sandbox
        .home()
        .join(".clauth")
        .join("ai_pricelog_v4_price_cache.json");
    save_cache(&path, &table);

    let loaded = load_cached().expect("cache loads");
    // Twin-ness survives the round trip: neither copy prices 06-05.
    assert!(
        loaded
            .rate_at("qwen/qwen3.6-27b", "2026-06-05", 0)
            .is_none()
    );
    assert!(loaded.rate_at("deepseek-v3.2", "2026-06-05", 0).is_none());

    // A cache written before the canonical half existed loads empty and
    // behaves identity until the next fetch upgrades it: the slash copy — a
    // pair the map no longer resolves — prices its own rows again, while the
    // same-raw-id copy still loses to the live twin (both fall back to the
    // bare id).
    let json = std::fs::read_to_string(&path).expect("read cache");
    let mut value: serde_json::Value = serde_json::from_str(&json).expect("parse cache");
    value
        .as_object_mut()
        .expect("cache root object")
        .remove("canonical");
    std::fs::write(&path, value.to_string()).expect("write cache");
    let old = load_cached().expect("pre-canonical cache loads");
    assert_rate(
        old.rate_at("qwen/qwen3.6-27b", "2026-06-05", 0)
            .map(|r| r.input),
        0.6e-6,
    );
    assert!(old.rate_at("deepseek-v3.2", "2026-06-05", 0).is_none());
}

#[test]
fn a_pre_source_cache_loads_with_empty_sources_and_stays_identity() {
    // The serde-default upgrade path: a cache written before `StoreKey` grew
    // its `source` field loads with every key's source empty, so the
    // canonical lookup misses and twin-ness falls back to the raw id — the
    // pre-map behavior, until the next fetch persists sources. Dropping the
    // `#[serde(default)]` on the field makes this cache fail to load and
    // reds the pin.
    let sandbox = HomeSandbox::new();
    let table = twin_table();
    let path = sandbox
        .home()
        .join(".clauth")
        .join("ai_pricelog_v4_price_cache.json");
    save_cache(&path, &table);

    let json = std::fs::read_to_string(&path).expect("read cache");
    let mut value: serde_json::Value = serde_json::from_str(&json).expect("parse cache");
    for key in value["store"].as_array_mut().expect("store array") {
        key.as_object_mut()
            .expect("store key object")
            .remove("source");
    }
    std::fs::write(&path, value.to_string()).expect("write cache");
    let old = load_cached().expect("pre-source cache loads");
    // Empty sources: the same-raw-id copy still loses to the live twin (both
    // canonicalize to the bare id), and the slash copy prices again (its raw
    // id differs from the live key's).
    assert!(old.rate_at("deepseek-v3.2", "2026-06-05", 0).is_none());
    assert_rate(
        old.rate_at("qwen/qwen3.6-27b", "2026-06-05", 0)
            .map(|r| r.input),
        0.6e-6,
    );
}

// ── api aliases and variant spellings ────────────────────────────────────────

/// Trimmed real ai-pricelog v4 model registry
/// (`tests/fixtures/ai-pricelog-models-trimmed.json`): every canonical the
/// index and history fixtures name, each carrying its `vendor` — the maker
/// half of the resold comparison — plus qwen3.6-27b for the canonical-twin
/// pins' cross-source spelling pair (groq's slash id beside the bare one).
/// Every real entry is verbatim store bytes; the three `synth-*` ids the
/// index fixture invents carry a matching entry so a synthetic row is
/// first-party for the reason a real one is. Query-side ids are test
/// literals, never fixture rows.
const MODELS_FIXTURE: &str = include_str!("../fixtures/ai-pricelog-models-trimmed.json");

/// A store-walk table that also carries the fixture's alias chains and
/// canonical map.
fn aliased_table() -> PriceTable {
    let (aliases, canonical) = (
        distill_aliases(ALIASES_FIXTURE).expect("aliases distill"),
        fixture_canonical(),
    );
    PriceTable::from_parts(
        Vec::new(),
        Vec::new(),
        distill_history(HISTORY_FIXTURE, &fixture_guard()).expect("history distills"),
        aliases,
        canonical,
        0,
    )
}

#[test]
fn aliases_fixture_distills_three_chains() {
    let keys = distill_aliases(ALIASES_FIXTURE).expect("aliases distill");
    let ids: Vec<&str> = keys.iter().map(|k| k.id.as_str()).collect();
    assert_eq!(
        ids,
        ["deepseek-chat", "deepseek-reasoner", "grok-4.5-latest"]
    );
    let chat = &keys[0];
    assert_eq!(chat.spans.len(), 7);
    assert_eq!(chat.spans[0].from.as_deref(), Some("2024-12-26"));
    assert_eq!(chat.spans[0].to.as_deref(), Some("2025-03-24"));
    assert_eq!(chat.spans[0].canonical, "deepseek-v3");
    // The last record closes the chain: deepseek retired the alias 2026-07-24.
    assert_eq!(chat.spans[6].to.as_deref(), Some("2026-07-24"));
    assert_eq!(chat.spans[6].canonical, "deepseek-v4-flash");
    // The null-bound shape: a chain that has always pointed at one live
    // canonical, both ends open.
    let grok = &keys[2];
    assert_eq!(grok.spans.len(), 1);
    assert_eq!(grok.spans[0].from, None);
    assert_eq!(grok.spans[0].to, None);
    assert_eq!(grok.spans[0].canonical, "grok-4.5");

    // Tolerance: a record without a canonical skips, an empty chain drops, a
    // non-array chain drops; zero surviving aliases fails the feed.
    let mixed = r#"{"version": 4, "aliases": {
        "a": [{"from": "2026-01-01", "canonical": "m"}],
        "b": [{"from": "2026-01-01"}],
        "c": [],
        "d": 7
    }}"#;
    let keys = distill_aliases(mixed).expect("one chain survives");
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].id, "a");
    assert_eq!(keys[0].spans[0].canonical, "m");
    assert!(distill_aliases("{}").is_err());
    assert!(distill_aliases(r#"{"aliases": {}}"#).is_err());
    assert!(distill_aliases("not json").is_err());
    assert!(distill_aliases(r#"{"models": {}}"#).is_err());
}

#[test]
fn the_catalog_keys_a_pair_on_the_source_the_feeds_spell() {
    // The four feed files spell all 29 sources identically (measured
    // 2026-09-03), so the canonical map's key and a `StoreKey`'s source come
    // from one vocabulary and no rename sits between them: `xai` on both
    // sides, never a clauth-side alias for it.
    let canonical = fixture_canonical();
    assert_eq!(
        canonical.get("xai").and_then(|m| m.get("grok-4.5")),
        Some(&"grok-4.5".to_owned())
    );
    assert_eq!(
        canonical.get("moonshot").and_then(|m| m.get("kimi-k2.6")),
        Some(&"kimi-k2.6".to_owned())
    );
    // Same vocabulary on the store side.
    let keys = distill_history(HISTORY_FIXTURE, &fixture_guard()).expect("history distills");
    let grok = keys.iter().find(|k| k.id == "grok-4.5").expect("grok key");
    assert_eq!(grok.source, "xai");
    assert_eq!(
        canonical
            .get(&grok.source)
            .and_then(|m| m.get(&grok.id))
            .map(String::as_str),
        Some("grok-4.5"),
        "the store key resolves against the map with no rename"
    );
    // Tolerance: a missing `models` object and an empty one both fail.
    let vendors = distill_providers(PROVIDERS_FIXTURE).expect("providers distill");
    assert!(distill_catalog("{}", &vendors).is_err());
    assert!(distill_catalog(r#"{"models": {}}"#, &vendors).is_err());
    assert!(distill_catalog("not json", &vendors).is_err());
    // An entry with no `sources` object skips instead of failing the feed.
    let mixed = r#"{"version": 4, "models": {
        "a": {"vendor": "deepseek", "sources": {"deepseek": ["a"]}},
        "b": {"vendor": "deepseek"},
        "c": {"vendor": "deepseek", "sources": 7}
    }}"#;
    let (canonical, _) = distill_catalog(mixed, &vendors).expect("one entry survives");
    assert_eq!(canonical.len(), 1);
    assert_eq!(
        canonical.get("deepseek").and_then(|m| m.get("a")),
        Some(&"a".to_owned())
    );
}

#[test]
fn api_alias_prices_the_canonicals_dated_rate() {
    // deepseek-chat's first record covers 2024-12-26 .. 2025-03-24 and names
    // deepseek-v3: a day inside it prices deepseek-v3's own store walk, at
    // v3's row rates.
    let t = aliased_table();
    let rate = t.rate_at("deepseek-chat", "2025-02-10", 0).expect("priced");
    assert_rate(Some(rate.input), 2.7e-7);
    assert_rate(Some(rate.cache_read), 7e-8);
    assert_rate(Some(rate.output), 1.1e-6);
    // The alias resolves but the canonical's walk has no row that early: the
    // store's oldest deepseek-v3 observation is 2025-02-08, and the days
    // before it dash like any store-less day.
    assert!(t.rate_at("deepseek-chat", "2025-01-15", 0).is_none());
}

#[test]
fn api_alias_walks_its_chain_by_day() {
    let t = aliased_table();
    // deepseek-reasoner's chain: R1 from 2025-01-20, v3.2 from 2025-12-01,
    // v4-flash from 2026-04-24 — three priced canonicals across the chain.
    let r1 = t
        .rate_at("deepseek-reasoner", "2025-02-01", 0)
        .expect("r1 priced");
    assert_rate(Some(r1.input), 5.5e-7);
    assert_rate(Some(r1.cache_read), 1.4e-7);
    assert_rate(Some(r1.output), 2.19e-6);
    // A record's `from` is inclusive and the previous record's `to`
    // exclusive: 2026-04-23 prices v3.2, the day after prices v4-flash.
    assert_rate(
        t.rate_at("deepseek-reasoner", "2026-04-23", 0)
            .map(|r| r.input),
        2.8e-7,
    );
    assert_rate(
        t.rate_at("deepseek-reasoner", "2026-04-24", 0)
            .map(|r| r.input),
        1.4e-7,
    );
}

#[test]
fn a_null_bound_alias_prices_for_every_day() {
    // grok-4.5-latest's single record has both bounds open: it prices at
    // grok-4.5's own walk on any day the store covers, old and new alike.
    let t = aliased_table();
    for date in ["2026-07-09", "2026-08-30"] {
        assert_rate(t.rate_at("grok-4.5-latest", date, 0).map(|r| r.input), 2e-6);
    }
}

#[test]
fn api_alias_retired_past_its_last_record_dashes() {
    // deepseek retired both api aliases on 2026-07-24: the retirement day
    // itself (a `to`, exclusive) and everything after price nothing, even
    // though the last canonical (deepseek-v4-flash) is still live.
    let t = aliased_table();
    for id in ["deepseek-chat", "deepseek-reasoner"] {
        assert_rate(t.rate_at(id, "2026-07-23", 0).map(|r| r.input), 1.4e-7);
        for date in ["2026-07-24", "2026-08-30", "2027-01-01"] {
            assert!(t.rate_at(id, date, 0).is_none(), "{id} priced at {date}");
        }
    }
}

#[test]
fn an_alias_only_resolves_once_the_ladder_misses() {
    // A row carrying the alias id verbatim wins — the chain never remaps an
    // id the table prices (no live row carries `deepseek-chat`; this is the
    // guard for the store growing one whose rates differ from the chain's
    // canonical).
    let (aliases, canonical) = (
        distill_aliases(ALIASES_FIXTURE).expect("aliases distill"),
        fixture_canonical(),
    );
    let t = PriceTable::from_parts(
        vec![eq_model("deepseek-chat", 9e-6, 9e-6)],
        vec![RateSnapshot {
            captured: "2024-01-01".to_owned(),
            models: vec![eq_model("deepseek-chat", 9e-6, 9e-6)],
        }],
        Vec::new(),
        aliases,
        canonical,
        0,
    );
    assert_rate(
        t.rate_at("deepseek-chat", "2025-02-10", 0).map(|r| r.input),
        9e-6,
    );
}

#[test]
fn variant_suffix_prices_the_base_id() {
    // A claude session on a deepseek api profile spells the served model with
    // a `-thinking` suffix no page id carries. The strip runs only after the
    // ladder misses and retries the base id through the full walk,
    // case-insensitively like the ladder; the bracket strip composes with it.
    let t = store_table();
    for id in [
        "deepseek-v4-pro-thinking",
        "DeepSeek-V4-Pro-Thinking",
        "deepseek-v4-pro-thinking[1m]",
    ] {
        assert_rate(t.rate_at(id, "2026-08-16", 0).map(|r| r.input), 6.6e-7);
    }
}

#[test]
fn a_verbatim_id_is_never_remapped_by_the_variant_strip() {
    // No kept first-party id ends in `-thinking` today (the store's thinking
    // ids are all reseller spellings), so the shape is a literal table: a row
    // that carries the suffix itself prices its own rates, never the base id
    // under it.
    let t = table(vec![
        eq_model("m-thinking", 3e-6, 6e-6),
        eq_model("m", 1e-6, 2e-6),
    ]);
    assert_rate(
        t.rate_at("m-thinking", "2026-08-19", 0).map(|r| r.input),
        3e-6,
    );
}

#[test]
fn history_rows_with_unmodeled_keys_parse_and_a_resold_one_stays_dropped() {
    // openrouter's real row carries a `fees` object and two rate axes clauth
    // has no bucket for. A FIRST-PARTY row carrying the same keys must PARSE
    // — the line's survival is the parser's tolerance, not the resold guard's
    // drop — and price its four modeled axes.
    let kept = concat!(
        r#"{"schema":4,"source":"deepseek","model_id":"m","observed_at":"2026-01-01","#,
        r#""rates":{"input":1,"output":2,"cache_write_1h":0.5,"internal_reasoning":9},"#,
        r#""fees":{"web_search":0.01},"limits":{"context":200000},"#,
        r#""provenance":{"name":"probe"}}"#,
        "\n"
    );
    let keys = distill_history(kept, &all_first_party_history(kept))
        .expect("unmodeled keys do not fail the line");
    assert_eq!(keys.len(), 1);
    let t = PriceTable::from_parts(
        Vec::new(),
        Vec::new(),
        keys,
        Vec::new(),
        CanonicalMap::default(),
        0,
    );
    assert_rate(t.rate_at("m", "2026-01-01", 0).map(|r| r.input), 1e-6);

    // The fixture's verbatim openrouter row never enters the walk: the id has
    // no key and prices nothing. Distilling the same bytes against a guard
    // that keeps every pair is the control — the row parses, so what dropped
    // it is the vendor comparison and not a parse failure.
    let keys = distill_history(HISTORY_FIXTURE, &fixture_guard()).expect("history distills");
    assert!(!keys.iter().any(|k| k.id == "anthropic/claude-3-haiku"));
    let unguarded = distill_history(HISTORY_FIXTURE, &all_first_party_history(HISTORY_FIXTURE))
        .expect("history distills");
    assert!(
        unguarded.iter().any(|k| k.id == "anthropic/claude-3-haiku"),
        "the line parses; only the resold guard drops it"
    );
    let t = store_table();
    assert!(
        t.rate_at("anthropic/claude-3-haiku", "2026-08-26", 0)
            .is_none()
    );
}

#[test]
fn cache_round_trips_the_alias_table_and_old_caches_load_without_it() {
    let sandbox = HomeSandbox::new();
    let (aliases, canonical) = (
        distill_aliases(ALIASES_FIXTURE).expect("aliases distill"),
        fixture_canonical(),
    );
    let table = PriceTable::from_parts(
        vec![eq_model("m", 1e-6, 2e-6)],
        vec![RateSnapshot {
            captured: "2026-01-01".to_owned(),
            models: vec![eq_model("m", 1e-6, 2e-6)],
        }],
        distill_history(HISTORY_FIXTURE, &fixture_guard()).expect("history distills"),
        aliases,
        canonical,
        11,
    );
    let path = sandbox
        .home()
        .join(".clauth")
        .join("ai_pricelog_v4_price_cache.json");
    save_cache(&path, &table);

    let loaded = load_cached().expect("cache loads");
    assert_eq!(loaded.fetched_at_ms, 11);
    assert_rate(
        loaded
            .rate_at("deepseek-chat", "2025-02-10", 0)
            .map(|r| r.input),
        2.7e-7,
    );
    assert!(loaded.rate_at("deepseek-chat", "2026-08-30", 0).is_none());

    // A cache written before the aliases half existed keeps dating through
    // its store half but no alias resolves until the next fetch upgrades it.
    let json = std::fs::read_to_string(&path).expect("read cache");
    let mut value: serde_json::Value = serde_json::from_str(&json).expect("parse cache");
    value
        .as_object_mut()
        .expect("cache root object")
        .remove("aliases");
    std::fs::write(&path, value.to_string()).expect("write cache");
    let old = load_cached().expect("pre-aliases cache loads");
    assert!(old.rate_at("deepseek-chat", "2025-02-10", 0).is_none());
    assert_rate(
        old.rate_at("deepseek-v3", "2025-02-10", 0).map(|r| r.input),
        2.7e-7,
    );
}

/// A literal history row for the synthetic-shape tests.
fn dated_row(observed: &str, applies: &str, removed: bool, model: Option<PricedModel>) -> StoreRow {
    StoreRow {
        observed: observed.to_owned(),
        applies: applies.to_owned(),
        removed,
        model,
    }
}

// ── peak_state (the provider-keyed live indicator query) ─────────────────────

/// Seconds into a UTC instant: "YYYY-MM-DD HH:MM" → epoch secs.
fn at(datetime: &str) -> i64 {
    chrono::NaiveDateTime::parse_from_str(datetime, "%Y-%m-%d %H:%M")
        .expect("parse test datetime")
        .and_utc()
        .timestamp()
}

/// A table whose single store key under `deepseek` prices `model` today — the
/// fixture shape every provider-keyed peak query tests reads.
fn deepseek_store(model: PricedModel) -> PriceTable {
    PriceTable::store_key_table("deepseek", model, "2026-01-01")
}

#[test]
fn peak_state_prices_the_two_window_shape_hour_by_hour() {
    let t = deepseek_store(two_window_model());
    // 2026-09-14 is a monday. Inside the 06:00–10:00Z window.
    let s = t
        .peak_state_source("deepseek", at("2026-09-14 08:30"))
        .expect("windowed source answers");
    assert!(s.peak, "08:30 UTC monday sits inside 06:00–10:00");
    // Off-peak starts at the 10:00 boundary.
    assert_eq!(s.next_flip, Some((false, 90 * 60)));
    // Between the windows (04:00–06:00) is off-peak, peak resumes at 06:00.
    let s = t
        .peak_state_source("deepseek", at("2026-09-14 05:00"))
        .expect("windowed source answers");
    assert!(!s.peak, "05:00 UTC monday sits between the windows");
    assert_eq!(s.next_flip, Some((true, 3600)));
    // Inside the first window, off-peak resumes at 04:00.
    let s = t
        .peak_state_source("deepseek", at("2026-09-14 02:00"))
        .expect("windowed source answers");
    assert!(s.peak, "02:00 UTC monday sits inside 01:00–04:00");
    assert_eq!(s.next_flip, Some((false, 2 * 3600)));
}

#[test]
fn peak_state_crosses_the_weekend_off_peak() {
    // TimeWindow entries carry no `days` set (the V3-era shape), so the
    // weekend is peak too; pin the WEEKDAY shape instead: a Days+window model.
    let weekdays = ["monday", "tuesday", "wednesday", "thursday", "friday"];
    let weekday_window = |start: &str, end: &str| PriceEntry {
        input: 1.0,
        output: 2.0,
        cache_read: 0.0,
        cache_write: 0.0,
        constraint: Some(Constraint::Days {
            days: weekdays.iter().map(|d| (*d).to_owned()).collect(),
            start: Some(start.to_owned()),
            end: Some(end.to_owned()),
        }),
        mode: None,
        window_only: false,
    };
    let m = PricedModel {
        id: "deepseek-v4-pro".to_owned(),
        prices: vec![
            entry(0.5, 1.0),
            weekday_window("01:00", "04:00"),
            weekday_window("06:00", "10:00"),
        ],
        effective_at: None,
    };
    let t = deepseek_store(m);
    // Friday 22:00 UTC: off-peak until monday 01:00 — the weekend crossing.
    let s = t
        .peak_state_source("deepseek", at("2026-09-11 22:00"))
        .expect("windowed source answers");
    assert!(!s.peak, "friday evening is off-peak");
    let (to_peak, secs) = s.next_flip.expect("flip lands inside the horizon");
    assert!(to_peak, "the next flip enters peak");
    // Sat 00:00 − Fri 22:00 = 2h, then Sat..Mon = 2d, then Mon 00:00→01:00.
    assert_eq!(secs, (2 + 2 * 24 + 1) * 3600);
}

#[test]
fn peak_state_saturday_weekday_window_stays_off_peak() {
    let weekdays = ["monday", "tuesday", "wednesday", "thursday", "friday"];
    let m = PricedModel {
        id: "m".to_owned(),
        prices: vec![
            entry(0.5, 1.0),
            PriceEntry {
                input: 1.0,
                output: 2.0,
                cache_read: 0.0,
                cache_write: 0.0,
                constraint: Some(Constraint::Days {
                    days: weekdays.iter().map(|d| (*d).to_owned()).collect(),
                    start: Some("06:00".to_owned()),
                    end: Some("10:00".to_owned()),
                }),
                mode: None,
                window_only: false,
            },
        ],
        effective_at: None,
    };
    let t = deepseek_store(m);
    // Saturday 08:00 UTC — inside the window's hours but outside its days.
    let s = t
        .peak_state_source("deepseek", at("2026-09-12 08:00"))
        .expect("answers");
    assert!(!s.peak, "a weekday-gated window is off-peak on saturday");
    let (to_peak, _) = s.next_flip.expect("flip lands inside the horizon");
    assert!(to_peak, "the next flip enters monday's peak");
}

#[test]
fn peak_state_none_for_flat_rates_and_absent_sources() {
    // A flat-only source: no indicator, whatever the hour.
    let t = deepseek_store(eq_model("flat", 1.0, 2.0));
    assert_eq!(
        t.peak_state_source("deepseek", at("2026-09-14 03:00")),
        None
    );
    // A source the store does not carry: same read — nothing to show.
    let t2 = deepseek_store(two_window_model());
    assert_eq!(
        t2.peak_state_source("minimax", at("2026-09-14 03:00")),
        None
    );
}

#[test]
fn peak_state_before_effective_at_is_none() {
    // A row not yet effective prices nothing, so it must not claim a peak
    // window either — the same gate `entry_rate` applies.
    let mut m = two_window_model();
    m.effective_at = Some("2026-12-01".to_owned());
    let t = deepseek_store(m);
    assert_eq!(
        t.peak_state_source("deepseek", at("2026-09-14 03:00")),
        None
    );
}

/// A fast-gated window prices fast-mode lines only, and the peak indicator is
/// evaluated at [`SpeedMode::Standard`] (see [`PriceEntry::mode`]): a
/// fast-only window marks no standard peak, so a fixture fast entry carrying
/// a `window` leaves the standard indicator unset — the same read a windowed
/// entry shadowed at every standard hour gets.
#[test]
fn peak_state_skips_fast_mode_pricing_windows() {
    let m = PricedModel {
        id: "m".to_owned(),
        prices: vec![
            entry(0.5, 1.0),
            PriceEntry {
                input: 2.0,
                output: 4.0,
                cache_read: 0.0,
                cache_write: 0.0,
                constraint: Some(Constraint::TimeWindow {
                    start: "06:00".to_owned(),
                    end: "10:00".to_owned(),
                }),
                mode: Some(SpeedMode::Fast),
                window_only: false,
            },
        ],
        effective_at: None,
    };
    let t = deepseek_store(m);
    // Monday 08:00 UTC sits inside the fast window: standard prices the flat
    // entry all day, so there is no standard window and no indicator at all —
    // not a peak-lit one.
    assert_eq!(
        t.peak_state_source("deepseek", at("2026-09-14 08:00")),
        None,
        "a fast-only window never lights the standard peak indicator"
    );
}

#[test]
fn peak_state_walks_every_key_of_a_provider() {
    // A provider whose two keys carry DIFFERENT windows, the second key's
    // active at the sampled hour: any walk that stops at the first window
    // (or the first key) misses part of the provider's schedule and reads
    // off-peak at 12:30. `peak`/`next_flip` are `any()`-semantics over the
    // collected set, so dedupe of identical windows is unobservable through
    // the answer by construction — differing windows are what pins the walk.
    let noon_window = PricedModel {
        id: "deepseek-v4-flash".to_owned(),
        prices: vec![
            entry(0.5, 1.0),
            PriceEntry {
                input: 1.0,
                output: 2.0,
                cache_read: 0.0,
                cache_write: 0.0,
                constraint: Some(Constraint::TimeWindow {
                    start: "12:00".to_owned(),
                    end: "14:00".to_owned(),
                }),
                mode: None,
                window_only: false,
            },
        ],
        effective_at: None,
    };
    let t = PriceTable::from_parts(
        Vec::new(),
        Vec::new(),
        vec![
            StoreKey {
                source: "deepseek".to_owned(),
                id: "deepseek-v4-pro".to_owned(),
                rows: vec![dated_row(
                    "2026-01-01",
                    "2026-01-01",
                    false,
                    Some(two_window_model()),
                )],
            },
            StoreKey {
                source: "deepseek".to_owned(),
                id: "deepseek-v4-flash".to_owned(),
                rows: vec![dated_row(
                    "2026-01-01",
                    "2026-01-01",
                    false,
                    Some(noon_window),
                )],
            },
        ],
        Vec::new(),
        CanonicalMap::default(),
        0,
    );
    // 07:00 sits inside the FIRST key's window; 12:30 inside only the
    // SECOND's — both hours peak, either key alone reads the other off-peak.
    for (hour, label) in [
        ("2026-09-14 07:00", "first key"),
        ("2026-09-14 12:30", "second key"),
    ] {
        let s = t
            .peak_state_source("deepseek", at(hour))
            .expect("both keys' windows answer");
        assert!(s.peak, "{label}'s window is active at {hour}");
    }
}

#[test]
fn peak_state_flip_lands_on_the_hour_boundary_from_mid_hour() {
    let t = deepseek_store(two_window_model());
    // 03:59:30 — 30s before the boundary; the flip still reads as 04:00, the
    // granularity the pricing itself samples at.
    let s = t
        .peak_state_source("deepseek", at("2026-09-14 03:59") + 30)
        .expect("answers");
    assert!(s.peak);
    assert_eq!(s.next_flip, Some((false, 30)));
}

#[test]
fn peak_state_ignores_a_window_shadowed_by_a_later_flat_entry() {
    // Entry selection is last-active-wins: this row puts the window FIRST and
    // a flat catch-all AFTER it, so the window never prices — the indicator
    // must not claim it either.
    let shadowed = PricedModel {
        id: "shadowed".to_owned(),
        prices: vec![
            PriceEntry {
                input: 2.0,
                output: 4.0,
                cache_read: 0.0,
                cache_write: 0.0,
                constraint: Some(Constraint::TimeWindow {
                    start: "00:00".to_owned(),
                    end: "24:00".to_owned(),
                }),
                mode: None,
                window_only: false,
            },
            entry(1.0, 2.0),
        ],
        effective_at: None,
    };
    let t = deepseek_store(shadowed);
    assert_eq!(
        t.peak_state_source("deepseek", at("2026-09-14 12:00")),
        None
    );
    // Control: the same window AFTER the flat entry prices peak all day.
    let winning = PricedModel {
        id: "winning".to_owned(),
        prices: vec![
            entry(1.0, 2.0),
            PriceEntry {
                input: 2.0,
                output: 4.0,
                cache_read: 0.0,
                cache_write: 0.0,
                constraint: Some(Constraint::TimeWindow {
                    start: "00:00".to_owned(),
                    end: "24:00".to_owned(),
                }),
                mode: None,
                window_only: false,
            },
        ],
        effective_at: None,
    };
    let t2 = deepseek_store(winning);
    let s = t2
        .peak_state_source("deepseek", at("2026-09-14 12:00"))
        .expect("an unshadowed window answers");
    assert!(s.peak);
}

// ── peak_state_source / peak_state_for_profile (the provider path) ──────────

/// A minimal store: one `deepseek` key carrying the two-window shape plus a
/// `zai` key carrying a quota-only window, and one irrelevant `xai` key.
fn provider_store_table() -> PriceTable {
    let weekdays = r#"days": ["monday", "tuesday", "wednesday", "thursday", "friday"]"#;
    let deepseek = concat!(
        r#"{"schema":4,"source":"deepseek","model_id":"deepseek-v4-pro","observed_at":"2026-08-26","#,
        r#""rates":{"input":0.66,"output":1.98,"cache_read":0.022},"#,
        r#""overrides":[{"when":{"DAYS,"window":[100,400]},"rates":{"input":1.32,"output":3.96}},"#,
        r#"{"when":{"DAYS,"window":[600,1000]},"rates":{"input":1.32,"output":3.96}}]}"#,
        "\n"
    )
    .replace("DAYS", weekdays);
    let zai = concat!(
        r#"{"schema":4,"source":"zai","model_id":"glm-5.3-flash","observed_at":"2026-08-30","#,
        r#""rates":{"input":0.075,"output":0.25,"cache_read":0.015},"#,
        r#""overrides":[{"quota_multiplier":0.4},{"when":{"DAYS,"window":[130,530]},"quota_multiplier":1.2}]}"#,
        "\n"
    )
    .replace("DAYS", weekdays);
    let xai = concat!(
        r#"{"schema":4,"source":"xai","model_id":"grok-4.5","observed_at":"2026-07-09","#,
        r#""rates":{"input":4.0,"output":18.0}}"#,
        "\n"
    );
    let ndjson = format!("{deepseek}{zai}{xai}");
    PriceTable::from_parts(
        Vec::new(),
        Vec::new(),
        distill_history(&ndjson, &all_first_party_history(&ndjson)).expect("history distills"),
        Vec::new(),
        CanonicalMap::default(),
        0,
    )
}

#[test]
fn peak_state_source_reads_a_providers_own_rows() {
    let t = provider_store_table();
    // Monday 08:00 UTC: inside deepseek's 06:00–10:00 window.
    let s = t
        .peak_state_source("deepseek", at("2026-09-14 08:00"))
        .expect("deepseek's rows answer");
    assert!(s.peak, "08:00 UTC monday sits inside 06:00–10:00");
    // The same store answers for zai through the QUOTA-ONLY window, on zai's
    // OWN schedule (01:30–05:30 here — deliberately unlike deepseek's, so a
    // wrong source mapping cannot pass): the multiplier entry marks the hours
    // even though pricing never selects it.
    let s = t
        .peak_state_source("zai", at("2026-09-14 02:00"))
        .expect("zai's quota window answers");
    assert!(s.peak, "the quota window marks 01:30–05:30");
    assert!(
        !t.peak_state_source("zai", at("2026-09-14 08:00"))
            .expect("zai's quota window answers")
            .peak,
        "08:00 is off-peak on zai's schedule, unlike deepseek's"
    );
    // A source with no windowed row answers nothing.
    assert_eq!(t.peak_state_source("xai", at("2026-09-14 08:00")), None);
    // A source the store does not carry answers nothing.
    assert_eq!(t.peak_state_source("minimax", at("2026-09-14 08:00")), None);
}

#[test]
fn peak_state_for_profile_is_provider_bound() {
    // Peak/off-peak is a property of the PROVIDER (owner ruling 2026-09-15):
    // the provider's own store rows answer whatever the profile pins, and no
    // provider — OAuth, generic endpoint, OpenRouter — ever reads pins.
    let t = provider_store_table();
    // A deepseek profile: the provider's schedule answers.
    let s = t
        .peak_state_for_profile(
            Some(crate::providers::Provider::DeepSeek),
            at("2026-09-14 08:00"),
        )
        .expect("the provider answers");
    assert!(s.peak);
    let s = t
        .peak_state_for_profile(
            Some(crate::providers::Provider::DeepSeek),
            at("2026-09-14 12:00"),
        )
        .expect("the provider answers");
    assert!(
        !s.peak,
        "12:00 UTC monday is off-peak on deepseek's schedule"
    );
    // OpenRouter has no store source: no indicator.
    assert_eq!(
        t.peak_state_for_profile(
            Some(crate::providers::Provider::OpenRouter),
            at("2026-09-14 12:00")
        ),
        None,
        "a store-less provider answers nothing"
    );
    // A generic endpoint (no provider): no indicator — even with the very
    // model whose windows the store carries.
    assert_eq!(
        t.peak_state_for_profile(None, at("2026-09-14 08:00")),
        None,
        "a pin is never a provider: no indicator without one"
    );
}

// ── fetch body bounds ─────────────────────────────────────────────────────────

/// One loopback stub answer: `headers` written at once, then `body` decides how
/// the response plays out. Returns the URL to fetch.
fn fetch_stub(
    headers: &'static str,
    body: impl FnOnce(&mut std::net::TcpStream) + Send + 'static,
) -> String {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let addr = listener.local_addr().expect("local addr").to_string();
    std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept one fetch");
        crate::testutil::read_request_head(&mut sock);
        let _ = sock.write_all(headers.as_bytes());
        body(&mut sock);
    });
    format!("http://{addr}/")
}

/// A body served promptly still reads in full under the end-to-end bound.
#[test]
fn a_fetch_reads_a_body_served_within_the_bound() {
    let _home = HomeSandbox::new();
    super::set_fetch_timeout_override(Some(std::time::Duration::from_millis(1000)));
    let url = fetch_stub(
        "HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\n",
        |sock| {
            let _ = sock.write_all(b"the-body");
        },
    );
    let body = super::fetch_body(&url).expect("fetch within the bound");
    assert_eq!(body, "the-body");
    super::set_fetch_timeout_override(None);
}

/// The ruled numbers, pinned by equality: the scaled tests pin the SHAPE, these
/// pin what cloudy's 2026-10-21 ruling names, so retuning a constant cannot
/// ship green. `RECV_TIMEOUT` is gone by the same ruling (one budget).
#[test]
fn the_feed_bounds_are_the_ruled_numbers() {
    assert_eq!(
        super::FETCH_TIMEOUT,
        std::time::Duration::from_secs(60),
        "cloudy's 2026-10-21 ruling: pricing gets 60 s end to end"
    );
    assert_eq!(
        super::CONNECT_TIMEOUT,
        std::time::Duration::from_secs(5),
        "cloudy's 2026-10-21 ruling: connect is 5 s, then headers + body share the one budget"
    );
}

/// The fetch carries ONE end-to-end budget and no separate header-phase
/// deadline: a re-added `timeout_recv_response` inside the builder would fail
/// headers that the ruling says succeed (cloudy, 2026-10-21: "headers + body
/// share 60 s"). Scoped to the builder's span so a doc comment naming the
/// method elsewhere in the file cannot red it.
#[test]
fn the_fetch_carries_one_end_to_end_budget_not_a_header_phase_bound() {
    let src = include_str!("../../src/pricing.rs");
    let builder = src
        .split_once("config_builder()")
        .and_then(|(_, rest)| rest.split_once(".build()").map(|(span, _)| span))
        .expect(
            "the fetch builder span is found: \
             the_fetch_carries_one_end_to_end_budget_not_a_header_phase_bound",
        );
    assert!(
        !builder.contains("timeout_recv_response"),
        "the one-budget ruling allows no separate header-phase deadline"
    );
}

/// Headers that take longer than the old header bound (15 s, scaled here to a
/// quarter of the 1000 ms budget) still succeed: they share the ONE budget with
/// the body, as the ruling names. Re-adding a per-phase header bound reds here.
#[test]
fn headers_past_the_old_header_bound_still_succeed_under_the_one_budget() {
    let _home = HomeSandbox::new();
    super::set_fetch_timeout_override(Some(std::time::Duration::from_millis(1000)));
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let addr = listener.local_addr().expect("local addr").to_string();
    std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept one fetch");
        crate::testutil::read_request_head(&mut sock);
        // 300 ms: past 15 s scaled to this 1000 ms budget (250 ms), inside it.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let _ = sock.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nthe-body",
        );
    });
    let body = super::fetch_body(&format!("http://{addr}/"))
        .expect("headers inside the one budget succeed, whatever their delay");
    assert_eq!(body, "the-body");
    super::set_fetch_timeout_override(None);
}

/// A body that never arrives fails the fetch at the end-to-end bound instead of
/// hanging. Wrapped in a thread + `recv_timeout` so the pre-fix hang (the body
/// read was unbounded) reads as a red timeout, never a hung suite.
#[test]
fn a_stalled_body_fails_the_fetch_at_the_end_to_end_bound() {
    let _home = HomeSandbox::new();
    let bound = std::time::Duration::from_millis(200);
    super::set_fetch_timeout_override(Some(bound));
    let url = fetch_stub(
        "HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\nConnection: close\r\n\r\n",
        |_sock| {
            std::thread::sleep(std::time::Duration::from_secs(600));
        },
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    std::thread::spawn(move || {
        let _ = tx.send(super::fetch_body(&url));
    });
    let result = rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("the stalled body must fail the fetch within the scaled bound");
    let elapsed = started.elapsed();
    crate::testutil::assert_one_budget_timeout(&result);
    assert!(
        elapsed >= std::time::Duration::from_millis(150),
        "the fetch waits out the scaled bound, never a shorter hard-coded one: {elapsed:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(1),
        "the fetch fails at the 200 ms budget, not a longer hard-coded one: {elapsed:?}"
    );
    super::set_fetch_timeout_override(None);
}

// ── first rate day (what a day older than the model's first rate row takes) ─

#[test]
fn first_rate_day_is_the_earliest_row_that_prices_the_id() {
    let t = PriceTable::store_history_table(vec![(
        "anthropic",
        "opus",
        vec![
            applied("2026-05-01", eq_model("opus", 1e-6, 0.0)),
            applied("2026-08-01", eq_model("opus", 2e-6, 0.0)),
        ],
    )]);
    assert_eq!(t.first_rate_day("opus"), Some("2026-05-01"));
    // The day before still prices nothing under the walk itself.
    assert!(t.rate_at("opus", "2026-04-30", 0).is_none());
    // An id no row carries has no first day.
    assert_eq!(t.first_rate_day("absent"), None);
    // Nor does a snapshot-only table: nothing dates off the snapshot log.
    assert_eq!(
        table(vec![eq_model("opus", 1e-6, 0.0)]).first_rate_day("opus"),
        None
    );
    // A key that only ever gets removed prices nothing on any day.
    let removed_only = PriceTable::store_history_table(vec![(
        "anthropic",
        "opus",
        vec![("2026-05-01", "2026-05-01", None)],
    )]);
    assert_eq!(removed_only.first_rate_day("opus"), None);
}

#[test]
fn first_rate_day_goes_to_the_row_that_wins_each_day() {
    // The retro-dated row appended later wins only from its own applies day,
    // so the first day the id prices is the earlier row's applies day. Rows
    // appended in descending `applies` order carry the order only the
    // earliest-by-date rule answers.
    let t = PriceTable::store_history_table(vec![(
        "deepseek",
        "m",
        vec![
            applied("2026-04-24", eq_model("m", 1e-6, 0.0)),
            ("2026-08-23", "2026-08-30", Some(eq_model("m", 2e-6, 0.0))),
        ],
    )]);
    assert_eq!(t.first_rate_day("m"), Some("2026-04-24"));
    let out_of_order = PriceTable::store_history_table(vec![(
        "deepseek",
        "m",
        vec![
            applied("2026-08-01", eq_model("m", 2e-6, 0.0)),
            applied("2026-05-01", eq_model("m", 1e-6, 0.0)),
        ],
    )]);
    assert_eq!(out_of_order.first_rate_day("m"), Some("2026-05-01"));
    // A removal row first in the key prices nothing; the key re-lives from the
    // later price row's applies day.
    let removed_first = PriceTable::store_history_table(vec![(
        "deepseek",
        "m",
        vec![
            ("2026-02-01", "2026-02-01", None),
            applied("2026-06-01", eq_model("m", 1e-6, 0.0)),
        ],
    )]);
    assert_eq!(removed_first.first_rate_day("m"), Some("2026-06-01"));
}

#[test]
fn first_rate_day_waits_for_the_alias_record_serving_the_id() {
    // The canonical's row starts 03-01, but the alias only serves the id from
    // 04-01: the first day the table prices the alias is the record's own
    // start, not a row's apply day.
    let t = PriceTable::from_parts(
        Vec::new(),
        Vec::new(),
        vec![StoreKey {
            source: "deepseek".to_owned(),
            id: "canon".to_owned(),
            rows: vec![StoreRow {
                observed: "2026-03-01".to_owned(),
                applies: "2026-03-01".to_owned(),
                removed: false,
                model: Some(eq_model("canon", 1e-6, 0.0)),
            }],
        }],
        vec![AliasKey {
            id: "api-alias".to_owned(),
            spans: vec![AliasSpan {
                from: Some("2026-04-01".to_owned()),
                to: None,
                canonical: "canon".to_owned(),
            }],
        }],
        CanonicalMap::default(),
        0,
    );
    assert_eq!(t.first_rate_day("api-alias"), Some("2026-04-01"));
    assert!(t.rate_at("api-alias", "2026-03-31", 0).is_none());
    assert_rate(
        t.rate_at("api-alias", "2026-04-01", 0).map(|r| r.input),
        1e-6,
    );
}

#[test]
fn first_rate_day_starts_where_the_alias_chain_switches_to_a_priced_canonical() {
    // The chain's first record ends 03-01 and its second is open from the
    // start: the alias begins pointing at `canon-b` on 03-01, which is no
    // row's applies day and no record's start — only the first record's close
    // day.
    let t = PriceTable::from_parts(
        Vec::new(),
        Vec::new(),
        vec![StoreKey {
            source: "anthropic".to_owned(),
            id: "canon-b".to_owned(),
            rows: vec![
                StoreRow {
                    observed: "2026-01-01".to_owned(),
                    applies: "2026-01-01".to_owned(),
                    removed: false,
                    model: Some(eq_model("canon-b", 5e-6, 0.0)),
                },
                StoreRow {
                    observed: "2026-06-01".to_owned(),
                    applies: "2026-06-01".to_owned(),
                    removed: false,
                    model: Some(eq_model("canon-b", 9e-6, 0.0)),
                },
            ],
        }],
        vec![AliasKey {
            id: "api-alias".to_owned(),
            spans: vec![
                AliasSpan {
                    from: None,
                    to: Some("2026-03-01".to_owned()),
                    canonical: "canon-a".to_owned(),
                },
                AliasSpan {
                    from: None,
                    to: None,
                    canonical: "canon-b".to_owned(),
                },
            ],
        }],
        CanonicalMap::default(),
        0,
    );
    // `canon-a` has no rows, so the alias first prices on 03-01 at canon-b's
    // then-current 5e-6 — never the later row's 9e-6.
    assert_eq!(t.first_rate_day("api-alias"), Some("2026-03-01"));
    assert_rate(
        t.rate_at("api-alias", "2026-03-01", 0).map(|r| r.input),
        5e-6,
    );
    assert!(t.rate_at("api-alias", "2026-02-28", 0).is_none());
}

#[test]
fn clone_shares_immutable_data_with_an_independent_memo() {
    let original = store_table();
    let cloned = original.clone();
    assert!(Arc::ptr_eq(&original.data, &cloned.data));
    assert!(original.same_data(&cloned));
    assert!(!original.same_data(&store_table()));
    assert_eq!((original.walks(), cloned.walks()), (0, 0));

    let a = original.rate_at("deepseek-v4-pro", "2026-09-01", 0);
    assert!(a.is_some());
    assert_eq!((original.walks(), cloned.walks()), (1, 0));

    let b = cloned.rate_at("deepseek-v4-pro", "2026-09-01", 0);
    assert_eq!(a, b);
    assert_eq!((original.walks(), cloned.walks()), (1, 1));
}
