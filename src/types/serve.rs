use serde_json::json;

use super::{
    common::{Right, tables},
    setting::{Applies, EntryType, settings},
};

settings! {
    /// Address and port the network API listens on; unset leaves it off.
    "serve.listen" (Host, Text, "Listen address") {
        pattern(r"^([A-Za-z0-9._-]+|\[[0-9a-fA-F:]+\]):[0-9]{1,5}$"), right(Right::Programs),
        risk("Whoever reaches this address can try to pair."), applies(Applies::Restart),
        was("--listen"),
    }

    /// PEM certificate file for the listener.
    "serve.cert" (Host, Path, "Certificate") {
        right(Right::Programs), risk("A wrong certificate locks every paired device out."),
        applies(Applies::Restart), needs("serve.listen"), was("--cert"),
    }

    /// PEM private key file for the listener.
    "serve.key" (Host, Path, "Private key") {
        right(Right::Programs), risk("A wrong key locks every paired device out."),
        applies(Applies::Restart), needs("serve.listen"), was("--key"),
    }

    /// Directory of lego certificates for the listener; unset uses the platform default.
    "serve.cert_dir" (Host, Path, "Certificate directory") {
        right(Right::Programs), risk("A wrong certificate locks every paired device out."),
        applies(Applies::Restart), needs("serve.listen"), was("cert_dir"),
    }

    /// Exact browser origins whose pages may call this computer's API.
    "serve.origins" (Host, List, "Browser origins") {
        entries(EntryType::Text), default(json!([])), right(Right::Programs),
        risk("A page from a listed address can use this computer through a paired browser."),
        was("serve.app_origins"),
    }
}

tables!(settings);
