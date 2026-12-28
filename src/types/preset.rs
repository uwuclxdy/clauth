use std::collections::BTreeMap;

use super::{
    common::{Can, Json, Named, actions, id, shapes, tables},
    profile::ProfileId,
};

id!(PresetId);

shapes! {
    Preset {
        id: PresetId,
        rev: u64,
        name: String,
        built_in: bool,
        provider?: Option<Named>,
        endpoint?: Option<String>,
        models?: BTreeMap<String, Option<String>>,
        can?: Can,
    }
}

actions! {
    action PresetSave = "preset.save" (on -, right Profiles) {}
    with PresetSaveInput {
        #[schemars(with = "String")]
        id: PresetId,
        name: String,
        endpoint?: Option<String>,
        #[schemars(with = "Json")]
        models?: BTreeMap<String, Option<String>>,
        from_profile?: Option<ProfileId>,
    }
    gives PresetSaveResult { preset: PresetId }
    refuses PresetSaveRefusal { TooMany = "too_many" }
    expect ["name", "endpoint", "models"]

    action PresetDelete = "preset.delete" (on Preset, right Profiles) {}
}

tables!(actions);
