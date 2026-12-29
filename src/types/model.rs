use super::{
    common::{Date, Harness, Money, Number, Time, YesNoUnknown, actions, reads, shapes, tables},
    profile::ProfileId,
};

shapes! {
    Model {
        id: String,
        name: String,
        /// Its maker.
        by: String,
        window?: Option<FactInt>,
        max_output?: Option<FactInt>,
        sees_pictures?: Option<bool>,
        effort?: Option<ModelEffort>,
        price?: Option<ModelPrice>,
    }

    ModelEffort {
        levels: Vec<String>,
        default?: Option<String>,
        from?: Option<FactFrom>,
    }

    ModelPrice {
        currency: String,
        per: u64,
        input: Number,
        output: Number,
        cached?: Option<Number>,
        cache_write?: Option<Number>,
        peak?: Option<ModelPricePeak>,
        from?: Option<FactFrom>,
    }

    ModelPricePeak {
        factor?: Number,
        until?: Option<Time>,
    }

    FactFrom {
        source: String,
        at?: Option<Date>,
    }

    FactInt {
        value: u64,
        from?: Option<FactFrom>,
    }

    /// One model on one profile.
    Offer {
        model: Model,
        profile: ProfileId,
        harness?: Option<Harness>,
        /// What an action passes as `model`.
        model_id: String,
        /// Short names that lead to it here (opus, sonnet).
        aliases?: Vec<String>,
        switch_to?: Live,
        change_effort?: Live,
        /// Extra cost of the next message when this session changes to it; only with `for=<session>`.
        costs_now?: Option<Money>,
        /// What clauth measured itself.
        seen?: Option<OfferSeen>,
        marks: OfferMarks,
    }

    OfferSeen {
        tokens_per_s?: Option<Number>,
        /// Rate limits met in the last day.
        refused?: Option<u64>,
    }

    OfferMarks {
        favorite: bool,
        last_used?: Option<Time>,
    }

    Live {
        live: YesNoUnknown,
        cache: LiveCache,
    }

    enum LiveCache { Kept = "kept", Lost = "lost", Unknown = "unknown" }

    OfferPage {
        offers: Vec<Offer>,
        next: Option<String>,
        /// False when the provider's own list could not be read.
        whole: bool,
        read_at?: Option<Time>,
    }
}

actions! {
    /// The profile's `rev` rises: whoever holds its offers loads them again.
    action ModelSetFavorite = "model.set_favorite" (on Profile, right Control) {}
    with ModelSetFavoriteInput {
        model: String,
        favorite: bool,
    }

    /// Reads the provider's own list again.
    action ModelRefresh = "model.refresh" (on Profile, right Read) { kept: false }
}

reads! {
    "GET /profiles/{id}/offers" (Read)
    query {
        q: "string", after: "string", marks: "favorite, recent", for: "session id", limit: "integer",
    }
    gives OfferPage
    "GET /models/{id}" (Read) gives Model
}

tables!(actions, reads);
