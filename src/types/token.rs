use serde_json::Value;

use super::{
    common::{Id, Money, Number, reads, shapes, tables},
    profile::ProfileId,
    setting::settings,
};

shapes! {
    HistoryPage {
        by: HistoryPageBy,
        rows: Vec<HistoryRow>,
        /// Usage over time, `[time, used]`.
        usage?: Vec<UsageHistory>,
    }

    enum HistoryPageBy { Hour = "hour", Day = "day", Week = "week", Month = "month" }

    HistoryRow {
        at: String,
        tokens: HistoryRowTokens,
        cost?: Option<Money>,
        peak_tokens_per_s?: Option<Number>,
        mean_tokens_per_s?: Option<Number>,
        sessions?: Option<u64>,
        /// Prompts a person wrote.
        messages?: Option<u64>,
        steps?: Option<u64>,
        /// By `split=`: one entry per model, profile, harness or project.
        split?: Vec<HistorySplit>,
    }

    HistoryRowTokens {
        input: u64,
        output: u64,
        cache_read?: u64,
        cache_write?: u64,
    }

    HistorySplit {
        of: String,
        name?: Option<String>,
        tokens: u64,
        cost?: Option<Money>,
    }

    UsageHistory {
        profile?: ProfileId,
        #[schemars(with = "String")]
        usage_id: Id,
        #[schemars(with = "Vec<[Value; 2]>")]
        points: Vec<(Value, Number)>,
    }
}

settings! {
    /// Count cache tokens in the tokens totals.
    "token.count_cache" (Host, Switch, "Count cache tokens") {
        default(false), was("count_cache"),
    }
}

reads! {
    /// Every `of` takes `model:<id>` too
    "GET /history" (Read)
    query {
        by: "hour, day, week, month", from: "date", to: "date",
        of: "host, profile:<id>, project:<id>, session:<id>",
        split: "model, profile, harness, project",
    }
    gives HistoryPage
}

tables!(settings, reads);
