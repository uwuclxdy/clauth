//! What each layer may use. This is the layer table of the architecture as data.

/// A layer with the modules it may use beside itself. A cell with two parts opens that part of a
/// layer and no other.
pub(crate) const LAYERS: &[(&str, &[&str])] = &[
    ("types", &[]),
    ("core", &["types"]),
    ("platform", &["types"]),
    ("store", &["platform", "types"]),
    ("wire", &["platform", "types"]),
    ("login", &["wire", "platform", "types"]),
    ("harness", &["wire", "login", "platform", "types"]),
    ("services", &["wire", "platform", "types"]),
    (
        "engine",
        &[
            "types", "core", "platform", "store", "wire", "login", "harness", "services",
        ],
    ),
    ("client", &["platform", "types"]),
    ("api", &["engine", "platform", "types"]),
    ("cli", &["client", "platform", "types", "login::door"]),
    ("mcp", &["client", "platform", "types"]),
    ("tui", &["client", "platform", "types"]),
    (
        "runner",
        &["client", "platform", "types", "login::take_back"],
    ),
    (
        "app",
        &[
            "types", "core", "platform", "store", "wire", "login", "harness", "services", "engine",
            "client", "api", "cli", "mcp", "tui", "runner", "migrate",
        ],
    ),
    ("migrate", &["store", "login", "platform", "types"]),
];

/// The crate's root, `lib.rs` and `main.rs`, belongs to this layer.
pub(crate) const ROOT: &str = "app";

/// The parts of a layer with a row of their own. A cell with two parts opens that part and no
/// other; the rest of the row is what that part may use.
pub(crate) const PARTS: &[(&str, &[&str])] = &[
    ("login::door", &["wire", "platform", "types", "login"]),
    ("login::take_back", &["platform", "types"]),
];

/// The layer that may ask which system it runs on, and be unsafe.
pub(crate) const PLATFORM: &str = "platform";

/// The layers that hold data and decisions alone: no clock, file, socket or environment.
pub(crate) const PURE: [&str; 2] = ["core", "types"];

/// What a pure layer may use of std.
pub(crate) const PURE_STD: &[&str] = &[
    "collections",
    "fmt",
    "ops",
    "cmp",
    "hash",
    "iter",
    "num",
    "str",
    "string",
    "vec",
    "slice",
    "borrow",
    "convert",
    "any",
    "marker",
    "mem",
    "error",
    "sync::Arc",
    "time::Duration",
];

/// What of std only [`PURE_STD`]'s `types` may use beside that list: the schema of an input,
/// kept once.
pub(crate) const TYPES_STD: &[&str] = &["sync::OnceLock"];

/// The other crates a pure layer may use.
pub(crate) const PURE_CRATES: [&str; 4] = ["serde", "serde_json", "schemars", "jiff"];

/// Parts of those crates that read a clock, the system's zone or its files.
pub(crate) const PURE_REFUSED: &[&str] = &[
    "jiff::Timestamp::now",
    "jiff::ZonedDateTime::now",
    "jiff::tz::TimeZone::system",
    "jiff::tz::TimeZone::try_system",
    "jiff::tz::TimeZone::try_system_with_tz_env",
    "jiff::tz::TimeZone::get",
    "jiff::tz::TimeZoneDatabase::from_env",
    "jiff::tz::TimeZoneDatabase::from_dir",
    "jiff::tz::TimeZoneDatabase::from_concatenated_path",
    "jiff::tz::db",
    "jiff::tz::include",
    "jiff::Timestamp::in_tz",
    "jiff::ZonedDateTime::in_tz",
    "jiff::Zoned::in_tz",
    "jiff::civil::Date::in_tz",
    "jiff::civil::DateTime::in_tz",
    "jiff::fmt::temporal::DateTimeParser::parse_zoned_datetime",
    "jiff::fmt::temporal::DateTimeParser::parse_time_zone",
    "jiff::fmt::temporal::Pieces::to_time_zone",
    "jiff::fmt::temporal::TimeZoneAnnotation::to_time_zone",
    "jiff::fmt::strtime::BrokenDownTime::to_zoned_datetime",
];

/// The macros of std that a pure layer may call. The others print, read files or the environment
/// of the build, or keep something beside the state.
pub(crate) const PURE_MACROS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "compile_error",
    "concat",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "format",
    "format_args",
    "matches",
    "module_path",
    "panic",
    "stringify",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// What of std only [`PLATFORM`] may name: each asks which system this is.
pub(crate) const SYSTEM_STD: &[&str] =
    &["std::env::consts", "std::cfg", "std::cfg_select", "std::os"];

/// The words in a `cfg` that ask which system this is.
pub(crate) const SYSTEM_CFG: &[&str] = &[
    "unix",
    "windows",
    "target_os",
    "target_family",
    "target_vendor",
    "target_env",
    "target_abi",
    "target_arch",
    "target_pointer_width",
    "target_endian",
    "target_feature",
    "target_has_atomic",
];
