//! The names the story calls a model: the family it belongs to, the words a
//! sentence says, the short name an era goes by, the creature that plays it,
//! and the article before it.

use super::super::Family;
use super::{Cast, Name, article, visible};

fn name(id: &str) -> Name {
    Name::of(id).expect("a name")
}

#[test]
fn an_id_belongs_to_the_family_its_name_starts_with() {
    let families = [
        ("claude-opus-5-5", "claude"),
        ("deepseek-v4-pro", "deepseek"),
        ("GLM-4.7", "glm"),
        ("qwen/qwen3.6-27b:free", "qwen"),
        ("gpt-5.5", "gpt"),
        ("gemini-3-pro", "gemini"),
        ("kimi-k2-thinking", "kimi"),
        ("grok-4.1", "grok"),
        ("minimax/minimax-m3:free", "minimax"),
    ];
    for (id, family) in families {
        assert_eq!(name(id).family, family, "{id}");
    }
    // Any number of vendor segments before the name, and any case, still name
    // the family.
    assert_eq!(
        name("openrouter/anthropic/Claude-Opus-5-5").family,
        "claude"
    );
    assert_eq!(name("VENDOR/Path/GLM-4.7").family, "glm");
}

#[test]
fn claude_haiku_is_claudes_family_with_its_own_creature() {
    let haiku = name("claude-haiku-4-5-20251001");
    assert_eq!(haiku.family, "claude");
    assert_eq!(haiku.creature, Some(Family::Haiku));
    assert_eq!(haiku.era, "haiku");
    let opus = name("claude-opus-5-5");
    assert_eq!(opus.family, "claude");
    assert_eq!(opus.creature, Some(Family::Claude));
    assert_eq!(name("CLAUDE-HAIKU-4-5").creature, Some(Family::Haiku));
    assert_eq!(
        name("claude-3-5-haiku-20241022").creature,
        Some(Family::Haiku)
    );
}

#[test]
fn the_five_with_a_creature_of_their_own_and_the_guest() {
    let own = [
        ("claude", Family::Claude),
        ("deepseek", Family::DeepSeek),
        ("glm", Family::Glm),
        ("qwen", Family::Qwen),
        ("gpt", Family::Gpt),
    ];
    let guests = ["gemini", "grok", "kimi", "minimax"];
    let families: Vec<&str> = own
        .iter()
        .map(|(family, _)| *family)
        .chain(guests)
        .collect();
    let cast = Cast::of(families);
    for (family, creature) in own {
        assert_eq!(cast.creature(family), Some(creature), "{family}");
    }
    assert_eq!(
        guests.map(|family| cast.creature(family)),
        [
            Some(Family::Guest(0)),
            Some(Family::Guest(1)),
            Some(Family::Guest(2)),
            Some(Family::Guest(3)),
        ]
    );
    assert_eq!(
        cast.creature("foo bar"),
        None,
        "a family the story did not run"
    );
}

#[test]
fn a_guest_wears_one_tint_on_every_card_and_two_guests_differ_while_tints_last() {
    // The scene tints the guest in six colours, so six guest families get six
    // tints; a seventh would come round to the first.
    let families = ["acme", "gemini", "grok", "kimi", "minimax", "zeta"];
    let cast = Cast::of(families);
    assert_eq!(
        families.map(|family| cast.creature(family)).to_vec(),
        (0..6)
            .map(|tint| Some(Family::Guest(tint)))
            .collect::<Vec<_>>()
    );
    // The order the families come in moves no tint.
    let mut reversed = families;
    reversed.reverse();
    assert_eq!(Cast::of(reversed), cast);
    // A family met twice takes one tint, not two.
    assert_eq!(
        Cast::of(["gemini", "gemini", "kimi"]).creature("kimi"),
        Some(Family::Guest(1))
    );
}

#[test]
fn a_readable_name_says_the_words_a_person_would() {
    let names = [
        (
            "claude-opus-5-5",
            "opus 5.5",
            "claude",
            "opus",
            Some(Family::Claude),
        ),
        (
            "claude-haiku-4-5-20251001",
            "haiku 4.5",
            "claude",
            "haiku",
            Some(Family::Haiku),
        ),
        (
            "deepseek-v4-pro",
            "deepseek v4 pro",
            "deepseek",
            "deepseek",
            Some(Family::DeepSeek),
        ),
        (
            "glm-4.7-flash-20250801",
            "glm 4.7 flash",
            "glm",
            "glm",
            Some(Family::Glm),
        ),
        (
            "qwen/qwen3.6-27b:free",
            "qwen3.6 27b",
            "qwen",
            "qwen",
            Some(Family::Qwen),
        ),
        (
            "minimax/minimax-m3:free",
            "minimax m3",
            "minimax",
            "minimax",
            None,
        ),
        ("gpt-5.5", "gpt 5.5", "gpt", "gpt", Some(Family::Gpt)),
        ("kimi-k2-thinking", "kimi k2 thinking", "kimi", "kimi", None),
        (
            "claude-opus-5-5[1m]",
            "opus 5.5",
            "claude",
            "opus",
            Some(Family::Claude),
        ),
        ("foo-bar", "foo bar", "foo bar", "foo bar", None),
    ];
    for (id, readable, family, era, creature) in names {
        assert_eq!(
            name(id),
            Name {
                readable: readable.to_owned(),
                family: family.to_owned(),
                era: era.to_owned(),
                creature,
            },
            "{id}"
        );
    }
}

#[test]
fn every_decoration_goes_in_any_order_and_case() {
    assert_eq!(
        name("vendor/one/two/qwen3.6-27b[1m]:free-20250801").readable,
        "qwen3.6 27b"
    );
    assert_eq!(
        name("GLM-4.7_Flash-20250801:free").readable,
        "glm 4.7 flash"
    );
    assert_eq!(name("Foo_Bar[2m]").readable, "foo bar");
    assert_eq!(name("foo_bar-baz").readable, "foo bar baz");
    assert_eq!(name("foo-bar-20250801-20250901").readable, "foo bar");
    assert_eq!(name("DeepSeek-V4-Pro").readable, "deepseek v4 pro");
    // Only exactly eight digits are a date stamp.
    assert_eq!(name("glm-4.7-2025080").readable, "glm 4.7 2025080");
    assert_eq!(name("glm-4.7-202508011").readable, "glm 4.7 202508011");
    // A bracket never opened and a colon with no word after it are no endings,
    // and a vendor segment may hold a port.
    assert_eq!(name("foo]").readable, "foo]");
    assert_eq!(name("foo:").readable, "foo:");
    assert_eq!(name("host:5000/model").readable, "model");
    assert_eq!(name("foo:x]").readable, "foo:x]");
    assert_eq!(name("foo:[1m").readable, "foo:[1m");
    // A date may hang on an underscore or on an at sign too.
    assert_eq!(name("glm-4.7_20250801").readable, "glm 4.7");
    assert_eq!(name("claude-sonnet-4-5@20250929").readable, "sonnet 4.5");
}

#[test]
fn a_claude_id_reads_in_todays_order_whatever_its_own() {
    let names = [
        ("claude-mythos-5-2", "mythos 5.2", "mythos"),
        // A line nobody has heard of yet.
        ("claude-nova-6", "nova 6", "nova"),
        ("claude-opus-4-6-thinking", "opus 4.6 thinking", "opus"),
        ("claude-3-5-haiku-20241022", "haiku 3.5", "haiku"),
        ("claude-3-opus-20240229", "opus 3", "opus"),
        (
            "claude-3-7-sonnet-thinking",
            "sonnet 3.7 thinking",
            "sonnet",
        ),
        ("claude-3", "claude 3", "claude"),
        ("claude-3-5", "claude 3.5", "claude"),
        ("claude", "claude", "claude"),
        ("claude-", "claude", "claude"),
        ("claude-\u{200b}-5", "claude \u{200b}.5", "claude"),
    ];
    for (id, readable, era) in names {
        let name = name(id);
        assert_eq!((&*name.readable, &*name.era), (readable, era), "{id}");
        assert_eq!(name.family, "claude", "{id}");
    }
}

#[test]
fn an_era_is_the_lines_word_or_the_familys_name() {
    let eras = [
        ("claude-opus-5-5", "opus"),
        ("claude-opus-4-1", "opus"),
        ("claude-sonnet-4-6", "sonnet"),
        ("claude-haiku-4-5", "haiku"),
        ("claude-fable-5", "fable"),
        ("claude-3-5-sonnet-20241022", "sonnet"),
        ("claude-3-opus-20240229", "opus"),
        ("claude", "claude"),
        ("claude-3", "claude"),
        ("Claude-Opus-5-5", "opus"),
        ("deepseek-v4-pro", "deepseek"),
        ("glm-4.7", "glm"),
        ("GLM-4.7", "glm"),
        ("qwen/qwen3.6-27b:free", "qwen"),
        ("gpt-5.5", "gpt"),
        ("gemini-3-pro", "gemini"),
        ("kimi-k2-thinking", "kimi"),
        ("grok-4.1", "grok"),
        ("minimax/minimax-m3:free", "minimax"),
        ("foo-bar-2", "foo bar"),
    ];
    for (id, era) in eras {
        assert_eq!(name(id).era, era, "{id}");
    }
}

#[test]
fn a_family_no_word_claims_is_its_own_without_its_version() {
    assert_eq!(name("foo-bar-2").family, "foo bar");
    assert_eq!(name("foo-bar-3:free").family, "foo bar");
    assert_eq!(name("foo-bar").family, "foo bar");
    assert_eq!(name("foo-bar-2-baz").family, "foo bar");
    assert_eq!(name("foo-v2").family, "foo");
    assert_eq!(name("foo-2-bar-3").family, "foo", "the first version word");
    assert_eq!(name("foo-vbar").family, "foo vbar", "a v with no digit");
    assert_ne!(name("foo-bar-2").family, name("baz-qux-2").family);
    // An id that starts with a version word keeps its whole readable name.
    assert_eq!(name("4o-mini").family, "4o mini");
    assert_eq!(name("v2-ray").family, "v2 ray");
    // So does one whose words before the version show nothing.
    assert_eq!(name("\u{200b}-2-foo").family, "\u{200b} 2 foo");
}

#[test]
fn an_id_with_nothing_visible_gives_no_name() {
    for id in [
        "",
        "   ",
        "\u{200b}\u{200c}\u{200d}\u{feff}",
        "\u{00ad}",
        "\u{2060}\u{2061}",
        "\u{202a}\u{202e}",
        " \u{200b} ",
        "\u{0}\u{1b}\u{7f}",
        "\u{2800}",
        "---",
        ":free",
        "[1m]",
        // The ledger's word for a line that named no model.
        "unknown",
    ] {
        assert_eq!(Name::of(id), None, "{id:?}");
    }
    // The same test is offered for any text: a folder name asks it too.
    assert!(!visible(""));
    assert!(!visible(" \t\n"));
    assert!(!visible("\u{200b}\u{feff}\u{2060}"));
    assert!(visible("x"));
    assert!(visible("."));
    assert!(visible("a secret project"));
    assert!(visible("\u{200b}folder"));
}

#[test]
fn the_article_follows_the_first_letter() {
    let words = [
        ("opus", "an"),
        ("sonnet", "a"),
        ("glm", "a"),
        ("aurora", "an"),
        ("early", "an"),
        ("idea", "an"),
        ("owl", "an"),
        ("umbrella", "an"),
        ("", "a"),
        ("Opus", "an"),
    ];
    for (era, word) in words {
        assert_eq!(article(era), word, "{era}");
    }
}

#[test]
fn any_string_answers_without_panicking_or_hanging() {
    let plain = "a".repeat(1_000_000);
    let named = name(&plain);
    assert_eq!(named.readable, plain);
    assert_eq!(named.family, plain);

    let separators = "-".repeat(1_000_000);
    assert_eq!(Name::of(&separators), None);

    // A stamp-shaped tail after a multi-byte character is no stamp, and the
    // byte walk must not land inside that character.
    assert_eq!(name("é-1234567").readable, "é 1234567");

    // A stacked run of date stamps peels one at a time; 100 000 of them must
    // not make the walk quadratic.
    let stamps = format!("x{}", "-20250801".repeat(100_000));
    assert_eq!(name(&stamps).readable, "x");

    // Lowercasing may change the length; 1 MB in, a visible name out.
    let wide = "İ".repeat(500_000);
    assert_eq!(name(&wide).readable.chars().count(), 1_000_000);
}
