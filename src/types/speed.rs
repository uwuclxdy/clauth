use super::common::{Id, Money, Number, id, shapes, tables};

id!(SpeedId);

shapes! {
    Speed {
        id: SpeedId,
        rev: u64,
        of: SpeedOf,
        #[schemars(extend("x-lives" = "live"))]
        tokens_per_s: Number,
        #[schemars(extend("x-lives" = "sampled"))]
        mean_5m?: Option<Number>,
        #[schemars(extend("x-lives" = "sampled"))]
        mean_1h?: Option<Number>,
        #[schemars(extend("x-lives" = "sampled"))]
        spend_per_h?: Option<Money>,
    }

    SpeedOf {
        kind: SpeedOfKind,
        id?: Option<Id>,
    }

    enum SpeedOfKind {
        Host = "host", Profile = "profile", Session = "session", Service = "service",
    }
}

tables!();
