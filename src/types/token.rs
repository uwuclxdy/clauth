use super::{
    common::{Id, Money, Number, Time, reads, shapes, tables},
    profile::ProfileId,
    setting::settings,
};

shapes! {
    HistoryPage {
        by: HistoryPageBy,
        /// The computer's time zone, an IANA name. Days, weeks and months are those of this zone.
        zone: String,
        rows: Vec<HistoryRow>,
        /// False while chats that this rests on have not been read yet.
        whole: bool,
        /// Usage over time.
        usage?: Vec<UsageHistory>,
    }

    enum HistoryPageBy { Hour = "hour", Day = "day", Week = "week", Month = "month" }

    HistoryRow {
        /// By `by`: an hour is a `Time` (`2026-12-27T18:00:00.000Z`), a day `2026-12-27`, a week its Monday, a month `2026-12`.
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
        points: Vec<UsagePoint>,
    }

    UsagePoint {
        at: Time,
        used: Number,
    }
}

settings! {
    /// Count cache tokens in the tokens totals.
    "token.count_cache" (Host, Switch, "Count cache tokens") {
        default(false), was("count_cache"),
    }
}

reads! {
    /// Every `of` takes `model:<id>` too. `from` and `to` are days of the page's `zone`, both count. Without `from`: the last 24 hours, 30 days, 12 weeks or 12 months, by `by`. A period without use has no row.
    "GET /history" (Read)
    query {
        by: "hour, day (default), week, month", from: "date", to: "date",
        of: "host, profile:<id>, project:<id>, session:<id>",
        split: "model, profile, harness, project",
    }
    gives HistoryPage
}

tables!(settings, reads);
