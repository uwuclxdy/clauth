use serde_json::Value;

use super::{
    common::{Can, FileRef, Id, Json, Kind, Number, Raw, Time, actions, id, shapes, tables},
    rule::RuleAction,
    service::ServiceId,
    usage::Usage,
};

id!(ViewId);

shapes! {
    /// Something an extension shows, as data. Every client draws it with its own parts.
    View {
        id: ViewId,
        rev: u64,
        /// The service that shows it.
        #[schemars(with = "String")]
        of: ServiceId,
        /// badge and menu sit on `target`.
        place: ViewPlace,
        target?: Option<ViewTarget>,
        #[schemars(length(max = 80))]
        title: String,
        /// For header and badge.
        #[schemars(length(max = 24))]
        short?: Option<String>,
        state?: Option<Mood>,
        #[schemars(length(max = 40))]
        body: Vec<Block>,
        /// Set while its extension is not connected.
        as_of?: Option<Time>,
        can?: Can,
    }

    enum ViewPlace {
        Header = "header", Page = "page", Tab = "tab", Now = "now", Badge = "badge", Menu = "menu",
    }

    ViewTarget {
        kind: Kind,
        /// Null: on every object of the kind.
        id?: Option<Id>,
    }

    enum Mood { Good = "good", Busy = "busy", Warn = "warn", Bad = "bad", Idle = "idle" }

    /// What pressing something does: an action as in POST /actions.
    Press {
        #[schemars(length(max = 40))]
        label: String,
        action: RuleAction,
        danger?: bool,
        /// One sentence to agree to first.
        confirm?: Option<String>,
    }

    /// A block a client does not know is skipped.
    union Block by "type" {
        Text(BlockText) = "text",
        Facts(BlockFacts) = "facts",
        Usage(BlockUsage) = "usage",
        Bar(BlockBar) = "bar",
        List(BlockList) = "list",
        Chart(BlockChart) = "chart",
        Picture(BlockPicture) = "picture",
        Code(BlockCode) = "code",
        Form(BlockForm) = "form",
        Buttons(BlockButtons) = "buttons",
    }

    BlockText {
        /// Markdown without pictures or raw HTML.
        #[schemars(length(max = 4000))]
        text: String,
        quiet?: bool,
    }

    BlockFacts {
        #[schemars(length(max = 40))]
        rows: Vec<BlockFact>,
    }

    BlockFact {
        name: String,
        value: String,
        state?: Option<Mood>,
        copy?: bool,
    }

    BlockUsage {
        usage: Usage,
    }

    BlockBar {
        label: String,
        #[schemars(range(min = 0, max = 1))]
        share: Number,
        value?: Option<String>,
        mark?: Option<Number>,
        state?: Option<Mood>,
    }

    BlockList {
        name?: Option<String>,
        #[schemars(length(max = 200))]
        rows: Vec<BlockRow>,
        more?: Option<Press>,
    }

    BlockRow {
        id: Id,
        label: String,
        detail?: Option<String>,
        value?: Option<String>,
        state?: Option<Mood>,
        /// Id of a view of place `page`.
        open?: Option<ViewId>,
        #[schemars(length(max = 6))]
        presses?: Vec<Press>,
    }

    BlockChart {
        name?: Option<String>,
        unit?: Option<String>,
        shape?: BlockChartShape,
        /// `[time or label, number]`.
        #[schemars(with = "Vec<[Value; 2]>")]
        #[schemars(length(max = 400))]
        points: Vec<(Raw, Number)>,
    }

    enum BlockChartShape { Line = "line", Bars = "bars" }

    BlockPicture {
        picture: FileRef,
        says?: String,
    }

    BlockCode {
        #[schemars(length(max = 16000))]
        text: String,
        language?: Option<String>,
    }

    BlockForm {
        /// JSON Schema, one level deep.
        fields: Json,
        values?: Option<Json>,
        press: Press,
    }

    BlockButtons {
        #[schemars(length(min = 1, max = 4))]
        presses: Vec<Press>,
    }
}

actions! {
    /// For an extension, its own views alone.
    action ViewSave = "view.save" (on -, right Read) { kept: false }
    with ViewSaveInput {
        view: Json,
    }
    gives ViewSaveResult { view: ViewId }
    refuses ViewSaveRefusal { NotAnExtension = "not_an_extension", TooLarge = "too_large" }

    /// For an extension, its own views alone.
    action ViewDelete = "view.delete" (on View, right Read) { kept: false }
    refuses ViewDeleteRefusal { NotAnExtension = "not_an_extension" }
}

tables!(actions);
