use super::common::{events, tables};

events! {
    "price.peak_started" (-) { provider: Text }
    "price.peak_ended" (-) { provider: Text }
}

tables!(events);
