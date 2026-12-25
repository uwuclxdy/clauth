//! The story's model: a sentence's words, what hiding folders swaps, when
//! each word lands, and how long a card moves.

use chrono::{NaiveDate, NaiveDateTime};

use super::{Bill, Card, Delivery, Family, HIDDEN_FOLDER, LAND_MS, Opening, Sentence, Tone};

pub(crate) fn at(hour: u32, minute: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 1, 3)
        .and_then(|day| day.and_hms_opt(hour, minute, 0))
        .expect("a moment of 2026-01-03")
}

/// The opening's sentences: `it started on jan 3, at 1:12 in the morning.`,
/// then the model and the folder where each is known; the first alone with
/// neither.
pub(crate) fn opening_lines(
    hour: &str,
    part: &str,
    model: Option<&str>,
    folder: Option<&str>,
) -> Vec<Sentence> {
    let first = Sentence::default()
        .say("it started on jan 3, at ", Tone::Cream)
        .say(hour, Tone::Gold)
        .say(&format!(" in the {part}."), Tone::Cream);
    if model.is_none() && folder.is_none() {
        return vec![first];
    }
    let second = match model {
        Some(model) => Sentence::default()
            .say("you, ", Tone::Moon)
            .say(&format!("{model},"), Tone::Family(Family::Claude)),
        None => Sentence::default().say("you,", Tone::Moon),
    };
    let second = match folder {
        Some(folder) => second
            .say(" and ", Tone::Moon)
            .called_folder(folder, Tone::Gold)
            .say(".", Tone::Gold),
        None => second.say(" and a blank page.", Tone::Moon),
    };
    vec![first, second]
}

/// The opening at 1:12 in the morning, as the card holds it.
pub(crate) fn opening_data(model: Option<&str>, folder: Option<&str>) -> Opening {
    Opening {
        when: at(1, 12),
        model: model.map(|model| (model.to_owned(), Family::Claude)),
        folder: folder.map(str::to_owned),
        lines: opening_lines("1:12", "morning", model, folder),
    }
}

/// The opening at 1:12 in the morning.
pub(crate) fn opening(model: Option<&str>, folder: Option<&str>) -> Card {
    Card::Opening(opening_data(model, folder))
}

/// Each word as its gap and its runs' text and tone.
fn words(sentence: &Sentence, hide: bool) -> Vec<(usize, Vec<(String, Tone)>)> {
    sentence
        .words(hide)
        .into_iter()
        .map(|word| {
            let runs = word.runs.into_iter().map(|run| (run.text, run.tone));
            (word.gap, runs.collect())
        })
        .collect()
}

fn one(text: &str, tone: Tone) -> Vec<(String, Tone)> {
    vec![(text.to_owned(), tone)]
}

#[test]
fn a_sentence_splits_at_its_spaces_and_keeps_them_and_every_tone() {
    let sentence = Sentence::default()
        .say("so,  you", Tone::Cream)
        .say("r ", Tone::Mint)
        .say("41", Tone::Gold)
        .say(" days.", Tone::Cream);
    assert_eq!(
        words(&sentence, false),
        vec![
            (0, one("so,", Tone::Cream)),
            // Two spaces stay two; a word may change its tone half way.
            (
                2,
                vec![
                    ("you".to_owned(), Tone::Cream),
                    ("r".to_owned(), Tone::Mint)
                ]
            ),
            (1, one("41", Tone::Gold)),
            (1, one("days.", Tone::Cream)),
        ]
    );
    assert_eq!(words(&Sentence::default(), false), vec![]);
    assert_eq!(
        words(&Sentence::default().say("", Tone::Cream), false),
        vec![],
        "nothing said is no word"
    );
}

#[test]
fn hiding_folders_swaps_the_folder_name_alone_and_showing_brings_it_back() {
    let sentence = Sentence::default()
        .say("it was ", Tone::Moon)
        .folder("my dotfiles", Tone::Gold)
        .say(", wasn't it", Tone::Moon);
    let text = |hide: bool| {
        sentence
            .words(hide)
            .iter()
            .map(|word| " ".repeat(word.gap) + &word.text())
            .collect::<String>()
    };
    assert_eq!(text(false), "it was my dotfiles, wasn't it");
    assert_eq!(HIDDEN_FOLDER, "a secret project");
    assert_eq!(text(true), "it was a secret project, wasn't it");
    assert_eq!(
        words(&sentence, true)[4],
        (
            1,
            vec![
                ("project".to_owned(), Tone::Gold),
                (",".to_owned(), Tone::Moon)
            ]
        ),
        "the stand-in wears the name's tone"
    );
    assert!(sentence.names_folder());
    assert!(!Sentence::default().say("it was", Tone::Moon).names_folder());
}

#[test]
fn a_name_off_the_disk_enters_a_sentence_with_its_control_characters_spelled_out() {
    let sentence = Sentence::default()
        .say("\u{1b}[2J", Tone::Cream)
        .folder("a\u{7}b\u{202e}c", Tone::Gold);
    let word = sentence.words(false).remove(0).text();
    assert_eq!(word, "\\u{1b}[2Ja\\u{7}b\\u{202e}c");
}

#[test]
fn words_land_on_their_own_lengths_with_breaths_after_punctuation_and_sentences() {
    // one(3): 70+42=112; two,(4): 70+56=126 +170 for the comma; three.(6):
    // 70+84=154 +560 once for the full stop that also ends the sentence;
    // four lands 350+112+296+714 later.
    let sentences = [
        Sentence::default().say("one two, three.", Tone::Cream),
        Sentence::default().say("four", Tone::Moon),
    ];
    let delivery = Delivery::of(&sentences, false);
    assert_eq!(delivery.starts, vec![vec![350, 462, 758], vec![1_472]]);
    assert_eq!(LAND_MS, 240);
    assert_eq!(delivery.end, 1_712, "the last word has settled");

    let none = Delivery::of(&[], false);
    assert_eq!((none.starts.len(), none.end), (0, 0));
}

#[test]
fn a_words_length_clamps_the_gap_and_a_sentence_gets_one_long_breath() {
    // `a`(1): 84 -> 100; `longwordten`(11): 70+154=224 -> 200; `x;` ends the
    // sentence on a semicolon: 100 +560 once, not the comma breath too; `y`
    // is 1 310.
    let sentences = [
        Sentence::default().say("a longwordten x;", Tone::Cream),
        Sentence::default().say("y", Tone::Moon),
    ];
    let delivery = Delivery::of(&sentences, false);
    assert_eq!(delivery.starts, vec![vec![350, 450, 650], vec![1_310]]);
    assert_eq!(delivery.end, 1_550);

    // A full stop inside a line breathes like one between two, and a
    // sentence's last word breathes whether or not it ends on punctuation.
    let said = [Sentence::default().say("one two. three four", Tone::Cream)];
    let delivery = Delivery::of(&said, false);
    assert_eq!(delivery.starts, vec![vec![350, 462, 1_148, 1_288]]);
    assert_eq!(delivery.end, 1_528);

    // A colon inside a sentence adds 170 to the word's step: note:(5) is
    // 70+70=140, so `two` lands at 660.
    let said = [Sentence::default().say("note: two", Tone::Cream)];
    let delivery = Delivery::of(&said, false);
    assert_eq!(delivery.starts, vec![vec![350, 660]]);
}

#[test]
fn the_small_lines_wait_for_the_last_word_and_the_bill_s_reveal_for_them() {
    // one(3) lands at 350, two(3) at 462 and settles at 702; the small lines
    // start 200 ms later.
    let sentences = [Sentence::default().say("one two", Tone::Cream)];
    let delivery = Delivery::of(&sentences, false);
    assert_eq!(delivery.end, 702);
    assert_eq!(delivery.small_start(), 902);

    let say = |text: &str| Sentence::default().say(text, Tone::Cream);
    let bill = |small: Vec<Sentence>| Bill {
        amounts: [1, 2, 3],
        right: 0,
        cents: 0,
        floor: false,
        families: Vec::new(),
        lines: vec![say("what did it cost?")],
        right_said: say("hi"),
        wrong_said: say("no"),
        unguessed_said: say("no"),
        small,
    };
    // `hi` lands at 1 260 and settles at 1 500; its note starts 200 later and
    // is whole 240 after that; the reveal stands 340 ms more.
    let noted = bill(vec![say("a note")]);
    assert_eq!(
        noted.answer_landing(Some(0), false).starts,
        vec![vec![1_260]]
    );
    assert_eq!(noted.count_from(Some(0), false), 260);
    assert_eq!(noted.small_start(Some(0), false), 1_700);
    assert_eq!(noted.reveal_ms(Some(0), false), 2_280);
    // Without a guess the sentence lands from the ticket's landing at 260 and
    // settles at 500; the total counts from then to 1 500, and the note waits
    // 200 ms after the later of the two.
    assert_eq!(noted.answer_landing(None, false).starts, vec![vec![260]]);
    assert_eq!(noted.count_from(None, false), 500);
    assert_eq!(noted.small_start(None, false), 1_700);
    assert_eq!(noted.reveal_ms(None, false), 2_280);
    // Without a note the reveal holds its own length.
    let plain = bill(Vec::new());
    assert_eq!(plain.reveal_ms(Some(0), false), 1_840);
    assert_eq!(plain.reveal_ms(None, false), 1_840);
}

#[test]
fn the_speaker_speaks_while_words_land_and_rests_in_a_breath() {
    let sentences = [Sentence::default().say("one two", Tone::Cream)];
    let delivery = Delivery::of(&sentences, false);
    assert_eq!(delivery.starts, vec![vec![350, 462]]);
    let speaking = [0, 349, 350, 461, 462, 700, 701, 702, u64::MAX].map(|t| delivery.speaking(t));
    assert_eq!(
        speaking,
        [
            None,
            None,
            Some(0),
            Some(111),
            Some(0),
            Some(238),
            Some(239),
            None,
            None,
        ]
    );
    // The full stop inside one line is a breath too: quiet until `three`.
    let sentences = [Sentence::default().say("one two. three", Tone::Cream)];
    let delivery = Delivery::of(&sentences, false);
    assert_eq!(delivery.starts, vec![vec![350, 462, 1_148]]);
    assert_eq!(delivery.speaking(701), Some(239));
    for t in [702, 900, 1_147] {
        assert_eq!(delivery.speaking(t), None, "{t}");
    }
    assert_eq!(delivery.speaking(1_148), Some(0));
    assert_eq!(Delivery::of(&[], false).speaking(0), None);
}

#[test]
fn the_folder_lands_with_its_own_word_hidden_or_not() {
    let sentences = [
        Sentence::default().say("one", Tone::Cream),
        Sentence::default()
            .say("in ", Tone::Cream)
            .folder("dotfiles", Tone::Gold),
    ];
    // one 350 +112 +560 => in at 1 022; in +100 => the folder at 1 122.
    for hide in [false, true] {
        let delivery = Delivery::of(&sentences, hide);
        assert_eq!(delivery.folder_at(&sentences, hide), Some(1_122));
    }
    let none = &sentences[..1];
    assert_eq!(Delivery::of(none, false).folder_at(none, false), None);
}

#[test]
fn a_card_moves_until_its_last_word_and_its_scene_are_done() {
    // `it started on jan 3, at 1:12 in the morning.` lands its last word at
    // 1 538; `you, opus 4.5, and a folder called dotfiles.` starts at 2 280
    // and lands its last word at 3 518, settled 240 later; the scene goes on
    // for 1 100 more.
    let card = opening(Some("opus 4.5"), Some("dotfiles"));
    assert_eq!(
        card.motion_ms(false),
        350 + 1_188 + 742 + 1_238 + 240 + 1_100
    );
    // `a secret project` drops `folder` (154) and `called` (154); `project.`
    // replaces `dotfiles.` at the end: the last word lands 154 ms sooner.
    assert_eq!(card.motion_ms(true), card.motion_ms(false) - 154);
}

#[test]
fn a_finished_streak_walks_to_bed_then_runs_its_second_line_in_the_rhythm() {
    use super::{STREAK_BED_MS, Streak};
    use crate::prompt_log::{AfterRun, Run};
    let card = Card::Streak(Streak {
        run: Some(Run {
            days: 41,
            first: NaiveDate::from_ymd_opt(2026, 3, 2).expect("a date"),
            last: NaiveDate::from_ymd_opt(2026, 4, 11).expect("a date"),
            then: AfterRun::Silence { days: 6 },
        }),
        active_days: 278,
        families: vec![Family::Claude],
        lines: vec![
            Sentence::default().say("41 days in a row.", Tone::Cream),
            Sentence::default()
                .say("then 6 days of silence.", Tone::Moon)
                .say(" good.", Tone::Mint),
        ],
    });
    let delivery = card.delivery(false);
    assert_eq!(
        delivery.starts,
        vec![
            vec![350, 450, 576, 676, 776],
            vec![3_020, 3_146, 3_246, 3_372, 3_472, 4_214]
        ]
    );
    assert_eq!(STREAK_BED_MS, 2_900, "about as long as the walk has taken");
    assert_eq!(delivery.starts[1][0], STREAK_BED_MS + Card::TUCK_MS);
    assert_eq!(delivery.end, 4_454, "the second line's last word settles");
    assert_eq!(card.motion_ms(false), 4_574, "the card's tail after it");
    assert!(card.motion_ms(false) > 4_000, "no four-second ceiling");
}

#[test]
fn a_card_names_a_folder_in_its_words_or_in_its_picture() {
    assert!(opening(None, Some("dotfiles")).names_folder());
    assert!(!opening(Some("opus 4.5"), None).names_folder());
    let pictured = Card::Opening(Opening {
        when: at(1, 12),
        model: None,
        folder: Some("dotfiles".to_owned()),
        lines: opening_lines("1:12", "morning", None, None),
    });
    assert!(pictured.names_folder(), "the monitor shows it");
    let said = Card::Opening(Opening {
        when: at(1, 12),
        model: None,
        folder: None,
        lines: opening_lines("1:12", "morning", None, Some("dotfiles")),
    });
    assert!(said.names_folder(), "a sentence says it");
}
