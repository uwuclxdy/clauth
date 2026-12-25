//! The wrapped overlay's deck: its cards and steps, the skip to a final frame,
//! the change between two scenes, the wait for a key, hidden folders, the year
//! switch, the keys it owns while open, the `w` entry, the loading start, and
//! the frame loop's faster draws.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::super::story::{Bill, Goodbye};
use super::super::{Seen, Sentence, Tone, opening};
use super::{CLOSE_MS, Card, Deck, DeckKey, OPEN_MS, Recap, Shot, Window};
use crate::profile::{AppConfig, AppState};
use crate::testutil::{HomeSandbox, key};
use crate::tokens::{DayModelTokens, ModelTokens, TokenStats};
use crate::tui::app::{App, StatusFocus, Tab, TokenPeriod, TokenView, handle_key, on_tick};
use crate::tui::app::{
    InputState, Modal, NamePromptAction, NamePromptForm, NoteBuffer, NoteEditor,
};
use chrono::NaiveDate;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

fn window(y: i32, m: u32, d: u32) -> Window {
    Window::on(date(y, m, d)).expect("inside the window")
}

/// One 2026 ledger day: 1 500 in+out and 3 500 cache.
fn stats() -> TokenStats {
    TokenStats {
        daily_models: vec![DayModelTokens {
            date: "2026-08-13".to_owned(),
            model: "a".to_owned(),
            in_out: 1_500,
            split: Some(ModelTokens {
                model: "a".to_owned(),
                input: 1_000,
                output: 500,
                cache_read: 3_000,
                cache_create: 500,
                ..Default::default()
            }),
            hours: None,
        }],
        ..Default::default()
    }
}

fn recap(year: i32) -> Recap {
    Recap::build(&stats(), None, None, year, date(2026, 12, 20))
}

/// `n` cards, each naming its own folder, so no two are alike.
fn cards(n: usize) -> Vec<Card> {
    (1..=n)
        .map(|nth| opening(Some("opus 4.5"), Some(&format!("folder{nth}"))))
        .collect()
}

/// How long each of [`cards`] moves: `folder1.` is one word, as `dotfiles.`.
const MOTION_MS: u64 = 4_858;

/// When a card that came up with none before it settles.
const FIRST_MS: u64 = OPEN_MS + MOTION_MS;

/// When a card that another gave way to settles.
const NEXT_MS: u64 = CLOSE_MS + OPEN_MS + MOTION_MS;

/// A deck of `n` cards on 2026-12-20 whose first came up at 0 ms.
fn started(n: usize) -> Deck {
    let mut deck = Deck::open(window(2026, 12, 20));
    deck.start(recap(2026), cards(n), 0, false);
    deck
}

/// Press `code` at `now` ms with motion on.
fn press(deck: &mut Deck, code: KeyCode, now: u64) -> DeckKey {
    deck.key(code, now, false)
}

/// The shot at `now` as the card's place, its clock, its beat and how open its
/// scene is.
fn shot(deck: &Deck, now: u64) -> Option<(usize, u64, u64, f64)> {
    let Shot {
        card,
        t,
        beat,
        open,
        ..
    } = deck.shot(now, false)?;
    let at = deck.cards.iter().position(|c| c == card).expect("a card");
    Some((at, t, beat, open))
}

// ── cards and steps ──────────────────────────────────────────────────────────

#[test]
fn a_deck_of_one_to_ten_cards_steps_through_every_one_and_closes_past_the_last() {
    for n in 1..=10 {
        let mut deck = started(n);
        assert_eq!((deck.len(), deck.at()), (n, Some(0)), "{n} cards");
        let mut now = FIRST_MS;
        assert_eq!(press(&mut deck, KeyCode::Left, now), DeckKey::Stay);
        assert_eq!(deck.at(), Some(0), "← is inert on the first card");
        assert!(!deck.moving(now), "and replays nothing");

        for (at, code) in (1..n).zip(
            [KeyCode::Right, KeyCode::Char(' '), KeyCode::Enter]
                .into_iter()
                .cycle(),
        ) {
            assert!(!deck.is_last());
            assert_eq!(press(&mut deck, code, now), DeckKey::Stay, "{code:?}");
            assert_eq!(deck.at(), Some(at), "{code:?} goes to the next card");
            now += NEXT_MS;
        }
        assert!(deck.is_last());
        assert_eq!(press(&mut deck, KeyCode::Right, now), DeckKey::Stay);
        assert_eq!(deck.at(), Some(n - 1), "→ is inert on the last card");
        for code in [KeyCode::Char(' '), KeyCode::Enter] {
            assert_eq!(
                press(&mut deck.clone(), code, now),
                DeckKey::Close,
                "{code:?} closes on the last of {n}"
            );
        }
        if n > 1 {
            assert_eq!(press(&mut deck, KeyCode::Left, now), DeckKey::Stay);
            assert_eq!(deck.at(), Some(n - 2), "← goes back one");
        }
    }
}

#[test]
fn esc_and_q_close_at_any_moment() {
    for code in [KeyCode::Esc, KeyCode::Char('q')] {
        let mut waiting = Deck::open(window(2026, 12, 20));
        assert_eq!(press(&mut waiting, code, 10), DeckKey::Close, "loading");
        let mut empty = started(0);
        assert_eq!(press(&mut empty, code, 10), DeckKey::Close, "no card");
        let mut deck = started(2);
        for at in [0, OPEN_MS + 10, FIRST_MS, 50_000] {
            assert_eq!(press(&mut deck.clone(), code, at), DeckKey::Close, "{at}");
        }
        press(&mut deck, KeyCode::Right, 50_000);
        let closing = 50_000 + CLOSE_MS / 2;
        assert!(shot(&deck, closing).is_some_and(|(at, ..)| at == 0));
        assert_eq!(press(&mut deck, code, closing), DeckKey::Close);
    }
}

#[test]
fn a_key_while_a_card_moves_lands_it_on_its_final_frame_and_does_nothing_else() {
    for code in [
        KeyCode::Right,
        KeyCode::Left,
        KeyCode::Enter,
        KeyCode::Char(' '),
        KeyCode::Char('p'),
        KeyCode::Char('['),
        KeyCode::Char(']'),
        KeyCode::Char('w'),
        KeyCode::Null,
    ] {
        // In the first card's opening and animation, then in the change to
        // the second (both its halves) and in that one's animation.
        for at in [0, OPEN_MS + 100, FIRST_MS - 1] {
            let mut deck = Deck::open(window(2027, 12, 20));
            deck.start(recap(2027), cards(3), 0, false);
            assert!(deck.moving(at));
            assert_eq!(press(&mut deck, code, at), DeckKey::Stay, "{code:?}");
            assert_eq!(
                (deck.year(), deck.hides_folders(), shot(&deck, at)),
                (2027, false, Some((0, Shot::SETTLED, at, 1.0))),
                "{code:?} at {at} only lands the first card"
            );
        }
        for into in [0, CLOSE_MS - 1, CLOSE_MS, CLOSE_MS + OPEN_MS, NEXT_MS - 1] {
            let mut deck = started(3);
            press(&mut deck, KeyCode::Right, FIRST_MS);
            let at = FIRST_MS + into;
            assert!(deck.moving(at));
            assert_eq!(press(&mut deck, code, at), DeckKey::Stay, "{code:?}");
            let beat = into.saturating_sub(CLOSE_MS);
            assert_eq!(
                (deck.year(), shot(&deck, at)),
                (2026, Some((1, Shot::SETTLED, beat, 1.0))),
                "{code:?} {into} ms in only lands the second card"
            );
        }
    }
}

// ── one scene to the next ────────────────────────────────────────────────────

#[test]
fn the_change_closes_on_one_scene_and_opens_on_the_next_before_its_animation_starts() {
    const { assert!(CLOSE_MS + OPEN_MS <= 600) };
    let mut deck = started(2);
    // The first card only opens: nothing stands before it.
    assert_eq!(shot(&deck, 0), Some((0, 0, 0, 0.0)));
    let (at, t, beat, open) = shot(&deck, OPEN_MS / 2).expect("a shot");
    assert_eq!((at, t, beat), (0, 0, OPEN_MS / 2));
    assert!((open - 0.25).abs() < 1e-9, "eased: {open}");
    assert_eq!(shot(&deck, OPEN_MS), Some((0, 0, OPEN_MS, 1.0)));
    assert_eq!(shot(&deck, OPEN_MS + 7), Some((0, 7, OPEN_MS + 7, 1.0)));
    assert_eq!(
        shot(&deck, FIRST_MS),
        Some((0, Shot::SETTLED, FIRST_MS, 1.0))
    );

    press(&mut deck, KeyCode::Right, 10_000);
    // The old scene, at its final frame and its own beat, closes.
    assert_eq!(
        shot(&deck, 10_000),
        Some((0, Shot::SETTLED, 10_000, 1.0)),
        "nothing jumps as the change begins"
    );
    let half = shot(&deck, 10_000 + CLOSE_MS / 2).expect("a shot");
    assert_eq!((half.0, half.1), (0, Shot::SETTLED));
    assert!((half.3 - 0.25).abs() < 1e-9, "eased: {}", half.3);
    let opens = 10_000 + CLOSE_MS;
    assert_eq!(shot(&deck, opens), Some((1, 0, 0, 0.0)), "then the next");
    let plays = opens + OPEN_MS;
    assert_eq!(
        shot(&deck, plays),
        Some((1, 0, OPEN_MS, 1.0)),
        "its animation starts only once all of it shows"
    );
    assert_eq!(shot(&deck, plays + 40), Some((1, 40, OPEN_MS + 40, 1.0)));
    assert!(deck.moving(10_000 + NEXT_MS - 1));
    assert!(!deck.moving(10_000 + NEXT_MS));
}

#[test]
fn a_still_deck_shows_every_card_at_its_end_at_once_with_no_change_between_two() {
    let mut deck = Deck::open(window(2026, 12, 20));
    deck.start(recap(2026), cards(2), 1_000, true);
    for (at, now) in [(0, 1_000), (1, 2_000)] {
        if at > 0 {
            assert_eq!(deck.key(KeyCode::Right, now, true), DeckKey::Stay);
        }
        for now in [now, now + 30_000] {
            let Shot {
                card,
                t,
                beat,
                open,
                ..
            } = deck.shot(now, true).expect("a shot");
            assert_eq!(card, &deck.cards[at]);
            assert_eq!((t, beat, open), (Shot::SETTLED, 0, 1.0), "{now}");
            assert!(!deck.moving(now));
        }
    }
}

#[test]
fn a_settled_card_waits_for_a_key_however_long() {
    let mut deck = started(3);
    let mut now = FIRST_MS;
    while now < FIRST_MS + 600_000 {
        assert!(!deck.moving(now), "{now}");
        assert_eq!(shot(&deck, now), Some((0, Shot::SETTLED, now, 1.0)));
        now += 80;
    }
    let before = format!("{deck:?}");
    assert_eq!(press(&mut deck, KeyCode::Char('p'), now), DeckKey::Stay);
    assert_eq!(format!("{deck:?}"), before, "p does nothing");
}

// ── folder names ─────────────────────────────────────────────────────────────

#[test]
fn h_hides_folders_on_every_card_at_any_moment_until_it_is_pressed_again() {
    let mut deck = Deck::open(window(2027, 12, 20));
    press(&mut deck, KeyCode::Char('h'), 0);
    assert!(deck.hides_folders(), "while it loads");
    deck.start(recap(2027), cards(2), 0, false);
    assert!(deck.hides_folders(), "held as the story arrives");
    press(&mut deck, KeyCode::Char('h'), 100);
    assert!(!deck.hides_folders(), "while a card moves");
    assert!(!deck.moving(100), "which lands, as on any key");
    press(&mut deck, KeyCode::Char('h'), 200);
    assert!(deck.hides_folders(), "on a settled card");
    assert_eq!(deck.at(), Some(0), "which stays");
    press(&mut deck, KeyCode::Right, 300);
    assert!(deck.hides_folders(), "held on the next card");
    press(&mut deck, KeyCode::Char('x'), 400);
    assert_eq!(press(&mut deck, KeyCode::Char('['), 500), DeckKey::Year);
    assert!(deck.hides_folders(), "held on another year");
    assert!(
        !Deck::open(window(2027, 12, 20)).hides_folders(),
        "shown again the next time it opens"
    );
}

// ── a story built again ──────────────────────────────────────────────────────

#[test]
fn a_story_built_again_keeps_the_card_on_screen_and_its_clock() {
    let mut deck = started(3);
    press(&mut deck, KeyCode::Right, FIRST_MS);
    let now = FIRST_MS + NEXT_MS / 2;
    let before = shot(&deck, now).expect("a shot");
    // A card joins the story before the one on screen.
    let mut more = cards(3);
    more.insert(0, opening(None, None));
    deck.replace(recap(2026), more, now, false);
    let after = shot(&deck, now).expect("a shot");
    assert_eq!((before.0, after.0), (1, 2), "the same card, one further");
    assert_eq!(
        (after.1, after.2),
        (before.1, before.2),
        "its clock runs on"
    );
    assert!(deck.moving(FIRST_MS + NEXT_MS - 1));
    assert!(!deck.moving(FIRST_MS + NEXT_MS));

    // The card is gone: the nearest one that is left.
    deck.replace(recap(2026), cards(1), now, false);
    assert_eq!(deck.at(), Some(0));
    deck.replace(recap(2026), Vec::new(), now, false);
    assert_eq!((deck.at(), shot(&deck, now)), (None, None));
    // And a story where there was none opens on its first card.
    deck.replace(recap(2026), cards(2), now, false);
    assert_eq!(shot(&deck, now), Some((0, 0, 0, 0.0)));
}

#[test]
fn a_story_rebuilt_with_moved_figures_keeps_the_card_on_screen() {
    let mut deck = started(3);
    press(&mut deck, KeyCode::Right, FIRST_MS);
    let now = FIRST_MS + NEXT_MS / 2;
    let before = shot(&deck, now).expect("a shot");
    // The card on screen gained figures, a card before it left and one after
    // it joined: no card equals it any more.
    let rebuilt = vec![
        opening(Some("opus 4.5"), Some("folder2, priced")),
        opening(Some("opus 4.5"), Some("folder3")),
        opening(Some("opus 4.5"), Some("folder4")),
    ];
    deck.replace(recap(2026), rebuilt.clone(), now, false);
    assert_eq!(
        deck.card(),
        Some(&rebuilt[0]),
        "the same card, its figures moved"
    );
    let after = shot(&deck, now).expect("a shot");
    assert_eq!((before.0, after.0), (1, 0), "its place in the story moved");
    assert_eq!(
        (after.1, after.2),
        (before.1, before.2),
        "its clock runs on"
    );
}

#[test]
fn a_year_without_a_story_has_no_card_and_its_steps_do_nothing() {
    let mut deck = started(0);
    assert_eq!((deck.len(), deck.at(), deck.card()), (0, None, None));
    assert!(deck.recap().is_some(), "its recap is in");
    assert_eq!((shot(&deck, 0), deck.moving(0)), (None, false));
    for code in [
        KeyCode::Right,
        KeyCode::Left,
        KeyCode::Char(' '),
        KeyCode::Enter,
    ] {
        assert_eq!(press(&mut deck, code, 100), DeckKey::Stay, "{code:?}");
        assert_eq!(deck.at(), None, "{code:?}");
    }
}

// ── years ────────────────────────────────────────────────────────────────────

#[test]
fn brackets_step_between_the_offered_years_and_restart_the_deck_on_card_one() {
    let mut deck = Deck::open(window(2027, 12, 20));
    deck.start(recap(2027), cards(2), 0, true);
    press(&mut deck, KeyCode::Right, 100);
    let now = 100 + NEXT_MS;
    assert_eq!((deck.year(), deck.at()), (2027, Some(1)));
    assert_eq!(press(&mut deck, KeyCode::Char(']'), now), DeckKey::Stay);
    assert_eq!(deck.year(), 2027, "] is inert on the newest year");
    assert_eq!(press(&mut deck, KeyCode::Char('['), now), DeckKey::Year);
    assert_eq!(
        (deck.year(), deck.at(), deck.recap().is_none()),
        (2026, None, true),
        "2026 waits for its recap"
    );
    deck.start(recap(2026), cards(2), now, false);
    assert_eq!(shot(&deck, now), Some((0, 0, 0, 0.0)), "from card 1");
    press(&mut deck, KeyCode::Null, now);
    assert_eq!(press(&mut deck, KeyCode::Char('['), now), DeckKey::Stay);
    assert_eq!(deck.year(), 2026, "[ is inert on the oldest year");
    assert_eq!(press(&mut deck, KeyCode::Char(']'), now), DeckKey::Year);
    assert_eq!(deck.year(), 2027);

    let mut one_year = started(1);
    for code in [KeyCode::Char('['), KeyCode::Char(']')] {
        assert_eq!(press(&mut one_year, code, FIRST_MS), DeckKey::Stay);
        assert_eq!(one_year.year(), 2026, "{code:?} with one year");
    }
    assert_eq!(
        (one_year.year_step(-1), one_year.year_step(1)),
        (None, None)
    );
}

// ── the app around it ────────────────────────────────────────────────────────

fn tokens_app(today: NaiveDate) -> App {
    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.tab = Tab::Tokens;
    app.token_stats = Some(stats());
    app.local_today_override = Some(today);
    app.anim_phase_ms = Some(0);
    app
}

/// Tells the open deck `n` cards from the app's `now`, with motion on.
/// Waits for any worker started by `open_wrapped` first so it cannot replace
/// the synthetic cards mid-test.
fn tell(app: &mut App, n: usize) {
    crate::tui::app::join_test_workers();
    crate::tui::app::refresh_wrapped(app);
    let now = app.anim_ms();
    let deck = app.wrapped.as_mut().expect("open");
    deck.start(recap(deck.year()), cards(n), now, false);
    past_the_compactor(deck, now, false);
}

/// Leaves the compactor `w` opens on: a key lands it, the next goes to the
/// first card, which then comes up at `now` as it would with none before it.
fn past_the_compactor(deck: &mut Deck, now: u64, still: bool) {
    for _ in 0..2 {
        if deck.at().is_none() && deck.len() > 0 {
            deck.key(KeyCode::Enter, now, still);
        }
    }
}

fn at(app: &App) -> Option<usize> {
    app.wrapped.as_ref().and_then(Deck::at)
}

fn alt(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT)
}

#[test]
fn w_opens_wrapped_on_the_default_year_from_both_tokens_views_inside_the_window() {
    let _home = HomeSandbox::new();
    for (today, year) in [
        (date(2026, 12, 12), 2026),
        (date(2026, 12, 31), 2026),
        (date(2027, 1, 10), 2026),
    ] {
        for view in [TokenView::Dashboard, TokenView::Models] {
            let mut app = tokens_app(today);
            app.token_view = view;
            handle_key(&mut app, key(KeyCode::Char('w')));
            crate::tui::app::join_test_workers();
            on_tick(&mut app);
            let deck = app.wrapped.as_ref().expect("w opens wrapped");
            assert_eq!(
                (deck.year(), deck.recap().map(|r| r.tokens)),
                (year, Some(5_000)),
                "{today} {view:?}"
            );
        }
    }
}

#[test]
fn w_does_nothing_outside_the_window() {
    let _home = HomeSandbox::new();
    for today in [date(2026, 12, 11), date(2027, 1, 11), date(2026, 6, 1)] {
        let mut app = tokens_app(today);
        handle_key(&mut app, key(KeyCode::Char('w')));
        assert!(app.wrapped.is_none(), "{today}");
        assert_eq!(
            (app.tab, app.token_view, app.modals.len()),
            (Tab::Tokens, TokenView::Dashboard, 0),
            "{today}"
        );
    }
}

#[test]
fn a_price_table_arriving_after_the_deck_started_prices_the_recap_in_place() {
    let _home = HomeSandbox::new();
    let mut app = tokens_app(date(2026, 12, 20));
    handle_key(&mut app, key(KeyCode::Char('w')));
    crate::tui::app::join_test_workers();
    on_tick(&mut app);
    let cost = |app: &App| app.wrapped.as_ref().and_then(Deck::recap).map(|r| r.cost);
    assert_eq!(cost(&app), Some(None), "no table yet");

    // A table with no rate for `a`: the year's one model goes unpriced.
    app.price_table = Some(crate::pricing::PriceTable::capture(
        Vec::new(),
        Vec::new(),
        Vec::new(),
        crate::pricing::CanonicalMap::default(),
        "2026-01-01".to_owned(),
        0,
        Vec::new(),
    ));
    app.anim_phase_ms = Some(300);
    on_tick(&mut app);
    crate::tui::app::join_test_workers();
    on_tick(&mut app);
    assert_eq!(
        cost(&app).flatten().map(|c| (c.usd, c.unpriced_models)),
        Some((0.0, 1)),
        "priced in place"
    );
}

#[test]
fn a_modal_raised_over_the_overlay_takes_the_keys_and_leaves_it_open() {
    let _home = HomeSandbox::new();
    let mut app = tokens_app(date(2026, 12, 20));
    handle_key(&mut app, key(KeyCode::Char('w')));
    tell(&mut app, 2);
    app.anim_phase_ms = Some(FIRST_MS);
    let overlay = tokens_frame(&app);
    app.open_modal(crate::tui::app::Modal::Help);
    let covered = tokens_frame(&app);
    assert_eq!(
        (&covered[0], &covered[35]),
        (&overlay[0], &overlay[35]),
        "the overlay's top and hint rows stay round the modal"
    );
    assert_ne!(
        covered[3..34],
        overlay[3..34],
        "the modal draws over the card"
    );

    handle_key(&mut app, key(KeyCode::Right));
    assert_eq!(
        (app.modals.len(), at(&app)),
        (1, Some(0)),
        "the modal takes → , not the deck"
    );
    handle_key(&mut app, key(KeyCode::Esc));
    assert_eq!(
        (app.modals.len(), at(&app)),
        (0, Some(0)),
        "esc closes the modal, the overlay stays"
    );
}

/// What the screen behind the overlay holds, and the app-wide surfaces a
/// leaked key would move.
fn behind(app: &App) -> String {
    format!(
        "{:?}|{:?}|{:?}|{:?}|{}|{}|{}|{:?}|{}|{}",
        app.tab,
        app.token_view,
        app.model_detail_focus,
        app.token_period,
        app.config().state.count_cache,
        app.toasts.len(),
        app.modals.len(),
        app.armed_quit.is_some(),
        app.help_scroll,
        app.tokens_topping_up,
    )
}

fn tokens_frame(app: &App) -> Vec<String> {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 36)).unwrap();
    term.draw(|f| crate::tui::render::draw(f, app)).unwrap();
    crate::testutil::buffer_rows(term.backend().buffer())
}

#[test]
fn while_open_the_overlay_takes_every_key_but_ctrl_c_and_closing_returns_the_tokens_tab_as_it_was()
{
    let home = HomeSandbox::new();
    // 2026 opened before: opening it again retires no banner, so the frame
    // drawn before it opens is the one closing it returns to.
    Seen::default()
        .record(&home.home().join(".clauth"), 2026)
        .unwrap();
    let mut app = tokens_app(date(2026, 12, 20));
    app.token_view = TokenView::Models;
    app.model_detail_focus = StatusFocus::Detail;
    app.token_period = TokenPeriod::Weekly;
    app.toast(crate::tui::app::ToastKind::Info, "kept");
    let before = behind(&app);
    let frame = tokens_frame(&app);

    handle_key(&mut app, key(KeyCode::Char('w')));
    tell(&mut app, 2);
    let mut keys = vec![
        key(KeyCode::Tab),
        key(KeyCode::BackTab),
        key(KeyCode::Char('?')),
        key(KeyCode::Char('a')),
        key(KeyCode::Char('r')),
        key(KeyCode::Char('t')),
        key(KeyCode::Char('n')),
        key(KeyCode::Char('x')),
        key(KeyCode::Char('d')),
        key(KeyCode::Char('c')),
        key(KeyCode::Char('e')),
        key(KeyCode::Char('h')),
        key(KeyCode::Char('p')),
        key(KeyCode::Up),
        key(KeyCode::Down),
        key(KeyCode::PageDown),
    ];
    keys.extend(('1'..='9').map(alt));
    for event in keys {
        handle_key(&mut app, event);
        assert!(app.wrapped.is_some(), "{event:?} leaves it open");
        assert_eq!(behind(&app), before, "{event:?} changes nothing behind it");
    }

    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    handle_key(&mut app, ctrl_c);
    assert!(app.wrapped.is_some(), "one ⌃c only arms the quit");
    assert_eq!(app.armed_quit, Some(crate::tui::app::QuitKey::CtrlC));
    handle_key(&mut app, key(KeyCode::Esc));
    assert!(app.wrapped.is_none(), "esc closes it");
    assert_eq!(behind(&app), before, "the Tokens tab as it was");
    assert_eq!(tokens_frame(&app), frame, "drawn as it was");
}

#[test]
fn a_chord_is_no_deck_key() {
    let _home = HomeSandbox::new();
    let mut app = tokens_app(date(2026, 12, 20));
    handle_key(&mut app, key(KeyCode::Char('w')));
    tell(&mut app, 2);
    app.anim_phase_ms = Some(FIRST_MS);
    for event in [
        KeyEvent::new(KeyCode::Char('q'), KeyModifiers::ALT),
        KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::ALT),
        KeyEvent::new(KeyCode::Char('h'), KeyModifiers::ALT),
    ] {
        handle_key(&mut app, event);
        let deck = app.wrapped.as_ref().expect("a chord closes nothing");
        assert_eq!(
            (deck.at(), deck.hides_folders()),
            (Some(0), false),
            "{event:?}"
        );
    }
    handle_key(&mut app, key(KeyCode::Right));
    assert_eq!(at(&app), Some(1));
}

#[test]
fn the_deck_waits_for_loaded_token_stats_and_starts_when_they_arrive() {
    let _home = HomeSandbox::new();
    let mut app = tokens_app(date(2026, 12, 20));
    app.token_stats = None;
    handle_key(&mut app, key(KeyCode::Char('w')));
    on_tick(&mut app);
    let deck = app.wrapped.as_ref().expect("open while loading");
    assert_eq!((deck.recap().is_none(), deck.at()), (true, None));

    // A `Base` seed with the transcript top-up still in flight is no load.
    app.token_stats = Some(stats());
    app.tokens_topping_up = true;
    on_tick(&mut app);
    assert!(app.wrapped.as_ref().is_some_and(|d| d.recap().is_none()));

    app.tokens_topping_up = false;
    app.anim_phase_ms = Some(5_000);
    on_tick(&mut app);
    crate::tui::app::join_test_workers();
    on_tick(&mut app);
    assert!(
        app.wrapped.as_ref().is_some_and(Deck::on_compactor),
        "the story's arrival starts the compactor"
    );
    past_the_compactor(app.wrapped.as_mut().expect("still open"), 5_000, false);
    let deck = app.wrapped.as_ref().expect("still open");
    assert_eq!(
        (deck.recap().map(|r| r.tokens), deck.at()),
        (Some(5_000), Some(0)),
        "the recap and story land once both stats and prompts arrive"
    );
}

#[test]
fn ten_minutes_of_ticks_with_no_key_leave_the_same_card_on_screen() {
    let _home = HomeSandbox::new();
    let mut app = tokens_app(date(2026, 12, 20));
    handle_key(&mut app, key(KeyCode::Char('w')));
    tell(&mut app, 3);
    let settled = |app: &App, now: u64| {
        let deck = app.wrapped.as_ref().expect("open");
        (
            deck.at(),
            deck.moving(now),
            deck.shot(now, false).map(|s| s.t),
        )
    };
    for tick in 1..=7_500u64 {
        let now = 80 * tick;
        app.anim_phase_ms = Some(now);
        on_tick(&mut app);
        if now >= FIRST_MS {
            let want = (Some(0), false, Some(Shot::SETTLED));
            assert_eq!(settled(&app, now), want, "{now} ms");
        }
    }
    handle_key(&mut app, key(KeyCode::Char('p')));
    assert_eq!(at(&app), Some(0), "p does nothing");
    handle_key(&mut app, key(KeyCode::Right));
    assert_eq!(at(&app), Some(1), "a key moves it");
}

#[test]
fn a_year_switch_rebuilds_the_recap_at_once() {
    let _home = HomeSandbox::new();
    let mut app = tokens_app(date(2027, 12, 20));
    handle_key(&mut app, key(KeyCode::Char('w')));
    handle_key(&mut app, key(KeyCode::Char('[')));
    crate::tui::app::join_test_workers();
    on_tick(&mut app);
    let deck = app.wrapped.as_ref().expect("open");
    assert_eq!(
        (deck.year(), deck.recap().map(|r| r.year)),
        (2026, Some(2026)),
        "the new year's recap lands after switching years"
    );
}

#[test]
fn reduced_motion_and_a_terminal_without_colour_each_stand_the_deck_still() {
    let _home = HomeSandbox::new();
    let app = tokens_app(date(2026, 12, 20));
    assert!(!app.wrapped_still());
    app.config().state.reduce_motion = true;
    assert!(app.wrapped_still());
    app.config().state.reduce_motion = false;
    let _colour = crate::tui::theme::ColourOffSandbox::new(true);
    assert!(app.wrapped_still());
}
// ── frame rate ───────────────────────────────────────────────────────────────

/// The frame loop's input on a virtual clock: a wait with nothing queued
/// moves the clock by its whole timeout, as a terminal's quiet poll sleeps it
/// out; a key arrives at its own time.
struct VirtualTime {
    clock: Arc<AtomicU64>,
    base: Instant,
    keys: std::collections::VecDeque<(u64, KeyCode)>,
}

impl crate::tui::EventSource for VirtualTime {
    fn poll(&mut self, timeout: Duration) -> std::io::Result<bool> {
        let now = self.clock.load(Ordering::Relaxed);
        let until = now + u64::try_from(timeout.as_millis()).unwrap();
        if let Some(&(at, _)) = self.keys.front()
            && at <= until
        {
            self.clock.store(at.max(now), Ordering::Relaxed);
            return Ok(true);
        }
        self.clock.store(until, Ordering::Relaxed);
        Ok(false)
    }

    fn read(&mut self) -> std::io::Result<Event> {
        let (_, code) = self.keys.pop_front().expect("a polled key");
        Ok(Event::Key(key(code)))
    }

    fn now(&self) -> Instant {
        self.base + Duration::from_millis(self.clock.load(Ordering::Relaxed))
    }
}

/// A test backend that stamps each drawn frame with the virtual clock.
struct StampBackend {
    inner: ratatui::backend::TestBackend,
    clock: Arc<AtomicU64>,
    draws: Vec<u64>,
}

impl ratatui::backend::Backend for StampBackend {
    type Error = std::convert::Infallible;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
    {
        self.inner.draw(content)
    }

    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> Result<ratatui::layout::Position, Self::Error> {
        self.inner.get_cursor_position()
    }

    fn set_cursor_position<P: Into<ratatui::layout::Position>>(
        &mut self,
        position: P,
    ) -> Result<(), Self::Error> {
        self.inner.set_cursor_position(position)
    }

    fn clear(&mut self) -> Result<(), Self::Error> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ratatui::backend::ClearType) -> Result<(), Self::Error> {
        self.inner.clear_region(clear_type)
    }

    fn size(&self) -> Result<ratatui::layout::Size, Self::Error> {
        self.inner.size()
    }

    fn window_size(&mut self) -> Result<ratatui::backend::WindowSize, Self::Error> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        self.draws.push(self.clock.load(Ordering::Relaxed));
        self.inner.flush()
    }
}

/// Run the production frame loop on the virtual clock from 0 until a pass
/// starts at or past `until` ms: each draw's time, and how many ticks ran.
fn run_until(app: &mut App, until: u64, keys: &[(u64, KeyCode)]) -> (Vec<u64>, u64) {
    let clock = Arc::new(AtomicU64::new(0));
    app.anim_phase_shared = Some(Arc::clone(&clock));
    let mut term = ratatui::Terminal::new(StampBackend {
        inner: ratatui::backend::TestBackend::new(120, 36),
        clock: Arc::clone(&clock),
        draws: Vec::new(),
    })
    .unwrap();
    let mut events = VirtualTime {
        clock: Arc::clone(&clock),
        base: Instant::now(),
        keys: keys.iter().copied().collect(),
    };
    let ticks = app.tick_count;
    let stop = Arc::clone(&clock);
    crate::tui::run_frames(&mut term, app, &mut events, &mut || {
        stop.load(Ordering::Relaxed) >= until
    })
    .expect("the loop runs");
    (term.backend().draws.clone(), app.tick_count - ticks)
}

/// Every 80 ms tick from `first` through `last`.
fn every_tick(first: u64, last: u64) -> Vec<u64> {
    (first..=last).step_by(80).collect()
}

#[test]
fn a_moving_card_draws_every_33_ms_then_the_loop_returns_to_the_tick_and_ticks_stay_80_ms() {
    let _home = HomeSandbox::new();
    let mut app = tokens_app(date(2026, 12, 20));
    handle_key(&mut app, key(KeyCode::Char('w')));
    tell(&mut app, 1);
    assert!(app.wrapped.as_ref().is_some_and(|d| d.moving(0)));
    let (draws, ticks) = run_until(&mut app, 6_300, &[]);

    // The scene opens and plays from 0 to 5 168 ms: a draw 33 ms after the
    // last one, or at the tick when that comes first; from 5 200 on, one per
    // tick, its idle motion included.
    assert_eq!(FIRST_MS, 5_168);
    let mut want = fast(0..65);
    want.extend(every_tick(5_200, 6_240));
    assert_eq!(draws, want);
    assert!(
        draws
            .windows(2)
            .take_while(|w| w[0] < FIRST_MS)
            .all(|w| w[1] - w[0] <= 34),
        "no gap past 34 ms while it moves: {draws:?}"
    );
    // Ticks at 80, 160, … 6 320 (the pass starting at 6 320 stops the loop).
    assert_eq!(
        ticks,
        every_tick(80, 6_320).len() as u64,
        "on_tick keeps 80 ms"
    );
}

#[test]
fn a_key_that_lands_a_card_returns_the_loop_to_the_tick_at_once() {
    let _home = HomeSandbox::new();
    let mut app = tokens_app(date(2026, 12, 20));
    handle_key(&mut app, key(KeyCode::Char('w')));
    tell(&mut app, 1);
    let (draws, ticks) = run_until(&mut app, 500, &[(100, KeyCode::Char('x'))]);
    // 0, 33, 66, 80 at 33 ms; the key at 100 lands the card, so the pass
    // drawn at 100 waits for the tick at 160.
    assert_eq!(draws, vec![0, 33, 66, 80, 100, 160, 240, 320, 400, 480]);
    assert_eq!(ticks, every_tick(80, 560).len() as u64);
}

#[test]
fn a_settled_overlay_and_every_other_tab_draw_once_a_tick() {
    let home = HomeSandbox::new();
    // 2026 opened: the Tokens tab shows no banner, whose sweep draws faster.
    Seen::default()
        .record(&home.home().join(".clauth"), 2026)
        .unwrap();
    let mut settled = tokens_app(date(2026, 12, 20));
    handle_key(&mut settled, key(KeyCode::Char('w')));
    tell(&mut settled, 1);
    handle_key(&mut settled, key(KeyCode::Null));
    assert!(settled.wrapped.as_ref().is_some_and(|d| !d.moving(0)));
    let mut no_story = tokens_app(date(2026, 12, 20));
    no_story.token_stats = Some(TokenStats::default());
    handle_key(&mut no_story, key(KeyCode::Char('w')));
    crate::tui::app::join_test_workers();
    on_tick(&mut no_story);
    let mut tabs = vec![settled, no_story];
    for tab in Tab::ALL {
        let mut app = tokens_app(date(2026, 12, 20));
        app.tab = tab;
        tabs.push(app);
    }
    for mut app in tabs {
        let (draws, ticks) = run_until(&mut app, 1_000, &[]);
        assert_eq!(draws, every_tick(0, 960), "{:?}", app.tab);
        assert_eq!(ticks, every_tick(80, 1_040).len() as u64, "{:?}", app.tab);
    }
}

/// Draws at `80k`, `80k + 33` and `80k + 66` for every tick `k` in `ticks`.
fn fast(ticks: std::ops::Range<u64>) -> Vec<u64> {
    ticks
        .flat_map(|k| [80 * k, 80 * k + 33, 80 * k + 66])
        .collect()
}

#[test]
fn the_banner_sweep_draws_every_33_ms_and_the_tick_between_sweeps() {
    let _home = HomeSandbox::new();
    let mut app = tokens_app(date(2026, 12, 20));
    assert_eq!(app.wrapped_banner(), Some(2026));
    let (draws, ticks) = run_until(&mut app, 9_000, &[]);

    // The banner first draws at 0: it compacts until 2 400 ms, a calm crest
    // crosses it from 7 000 to 8 600. The loop learns a crest started at
    // its next tick (7 040) and that one ended at the first pass after it.
    let mut want = fast(0..30);
    want.extend(every_tick(2_400, 6_960));
    want.extend(fast(88..108));
    want.extend(every_tick(8_640, 8_960));
    assert_eq!(draws, want);
    assert_eq!(
        ticks,
        every_tick(80, 9_040).len() as u64,
        "on_tick keeps 80 ms"
    );
}

#[test]
fn the_banner_draws_once_a_tick_under_reduced_motion_on_every_tab() {
    let _home = HomeSandbox::new();
    for tab in Tab::ALL {
        let mut app = tokens_app(date(2026, 12, 20));
        app.tab = tab;
        app.config().state.reduce_motion = true;
        assert_eq!(
            app.wrapped_banner(),
            Some(2026),
            "{tab:?}: the banner is due"
        );
        let (draws, _) = run_until(&mut app, 1_000, &[]);
        assert_eq!(draws, every_tick(0, 960), "{tab:?}");
    }
}

#[test]
fn the_banner_draws_fast_only_while_it_moves_on_whichever_tab_is_shown() {
    let _home = HomeSandbox::new();
    for tab in Tab::ALL.into_iter().filter(|tab| *tab != Tab::Tokens) {
        let mut app = tokens_app(date(2026, 12, 20));
        app.tab = tab;
        let (draws, ticks) = run_until(&mut app, 3_000, &[]);
        // It compacts from its first draw at 0 until 2 400 ms, then stands.
        let mut want = fast(0..30);
        want.extend(every_tick(2_400, 2_960));
        assert_eq!(draws, want, "{tab:?}");
        assert_eq!(ticks, every_tick(80, 3_040).len() as u64, "{tab:?}");
    }
}

// ── real story wiring (off-thread build, logs, protip, pricing, hold budget) ─

/// Write one Claude Code prompt line dated on `date` at `hour`:`min` UTC
/// (used with local tests that only check counts and folders).
fn claude_prompt_line(epoch_ms: i64, project: &str, text: &str, session: &str) -> String {
    serde_json::json!({
        "display": text,
        "pastedContents": {},
        "timestamp": epoch_ms,
        "project": project,
        "sessionId": session,
    })
    .to_string()
}

/// Write one codex prompt line dated at `epoch_secs`.
fn codex_prompt_line(epoch_secs: i64, text: &str, session: &str) -> String {
    serde_json::json!({
        "session_id": session,
        "ts": epoch_secs,
        "text": text,
    })
    .to_string()
}

/// Local epoch seconds for `date` at `hour`:`min`.
fn local_epoch_secs(d: NaiveDate, hour: u32, min: u32) -> i64 {
    use chrono::TimeZone as _;
    let dt = d.and_hms_opt(hour, min, 0).expect("valid time");
    chrono::Local
        .from_local_datetime(&dt)
        .earliest()
        .expect("local instant")
        .timestamp()
}

/// Absolute project path on this platform.
fn project_path(name: &str) -> String {
    #[cfg(windows)]
    {
        format!("C:\\srv\\code\\{name}")
    }
    #[cfg(not(windows))]
    {
        format!("/srv/code/{name}")
    }
}

#[test]
fn opening_wrapped_reads_prompts_and_builds_the_story_off_the_tui_thread() {
    let home = HomeSandbox::new();
    let claude_dir = home.home().join(".claude");
    let codex_dir = home.home().join(".codex");
    let clauth_dir = home.home().join(".clauth");
    std::fs::create_dir_all(&claude_dir).unwrap();
    std::fs::create_dir_all(&codex_dir).unwrap();
    std::fs::create_dir_all(&clauth_dir).unwrap();
    // Register two codex profiles, one with its own log and one whose log
    // hard-links the operator's codex log so dedupe counts it once.
    std::fs::write(
        clauth_dir.join("codex-profiles.toml"),
        "profiles = [\"work\", \"mirror\"]\n",
    )
    .unwrap();
    let work_codex = clauth_dir.join("profiles").join("work").join("codex-home");
    let mirror_codex = clauth_dir
        .join("profiles")
        .join("mirror")
        .join("codex-home");
    std::fs::create_dir_all(&work_codex).unwrap();
    std::fs::create_dir_all(&mirror_codex).unwrap();

    let t1 = local_epoch_secs(date(2026, 1, 3), 1, 12);
    let t2 = local_epoch_secs(date(2026, 2, 10), 14, 0);
    let t3 = local_epoch_secs(date(2026, 3, 15), 16, 30);
    std::fs::write(
        claude_dir.join("history.jsonl"),
        format!(
            "{}\n",
            claude_prompt_line(t1 * 1_000, &project_path("tinyrender"), "please fix", "s1")
        ),
    )
    .unwrap();
    let op_codex_log = codex_dir.join("history.jsonl");
    std::fs::write(
        &op_codex_log,
        format!("{}\n", codex_prompt_line(t2, "continue", "c1")),
    )
    .unwrap();
    std::fs::write(
        work_codex.join("history.jsonl"),
        format!("{}\n", codex_prompt_line(t3, "thanks", "c2")),
    )
    .unwrap();
    std::fs::hard_link(&op_codex_log, mirror_codex.join("history.jsonl")).unwrap();

    let mut app = tokens_app(date(2026, 12, 20));
    handle_key(&mut app, key(KeyCode::Char('w')));
    let deck = app.wrapped.as_ref().expect("w opens wrapped");
    assert!(
        deck.recap().is_none(),
        "opening starts the worker off the TUI thread and keeps the loading state until a tick takes its result"
    );

    crate::tui::app::join_test_workers();
    on_tick(&mut app);

    let now = app.anim_ms();
    past_the_compactor(app.wrapped.as_mut().expect("still open"), now, false);
    let deck = app.wrapped.as_ref().expect("still open");
    assert_eq!(deck.recap().map(|r| r.tokens), Some(5_000));
    assert!(
        deck.len() >= 4,
        "real story cards arrived: opening, size, streak, kind, poster, goodbye; got {}",
        deck.len()
    );
    assert!(
        matches!(deck.card(), Some(Card::Opening(_))),
        "opening card first: {:?}",
        deck.card()
    );
    let poster = deck
        .cards
        .iter()
        .find_map(|c| match c {
            Card::Poster(p) => Some(p),
            _ => None,
        })
        .expect("poster card");
    assert_eq!(
        poster.prompts,
        Some(3),
        "1 Claude + 1 operator codex + 1 work profile codex; hard-linked mirror counted once"
    );

    // Deleting the logs while wrapped stays open does not change the deck on
    // subsequent ticks: the logs are read once per opening.
    std::fs::remove_file(claude_dir.join("history.jsonl")).unwrap();
    std::fs::remove_file(&op_codex_log).unwrap();
    std::fs::remove_file(work_codex.join("history.jsonl")).unwrap();
    for _ in 0..3 {
        on_tick(&mut app);
    }
    crate::tui::app::join_test_workers();
    on_tick(&mut app);
    let poster = app
        .wrapped
        .as_ref()
        .unwrap()
        .cards
        .iter()
        .find_map(|c| match c {
            Card::Poster(p) => Some(p),
            _ => None,
        })
        .expect("poster card stays");
    assert_eq!(poster.prompts, Some(3));
}

#[test]
fn outside_the_window_and_before_opening_wrapped_never_opens_prompt_logs() {
    let home = HomeSandbox::new();
    let claude_dir = home.home().join(".claude");
    std::fs::create_dir_all(claude_dir.join("history.jsonl")).unwrap();
    let logs = crate::logline::LogLines::new();
    let _capture = logs.capture_here();

    // Outside the window: startup, drawing, ticks and pressing `w` never touch
    // the prompt logs.
    for today in [date(2026, 12, 11), date(2027, 1, 11)] {
        let mut app = tokens_app(today);
        drop(tokens_frame(&app));
        on_tick(&mut app);
        handle_key(&mut app, key(KeyCode::Char('w')));
        crate::tui::app::join_test_workers();
        on_tick(&mut app);
        assert!(app.wrapped.is_none(), "{today}");
    }
    // Inside the window, banner showing, before `w` is pressed: still never
    // opens the prompt logs.
    let mut inside = tokens_app(date(2026, 12, 20));
    assert_eq!(inside.wrapped_banner(), Some(2026));
    drop(tokens_frame(&inside));
    on_tick(&mut inside);
    crate::tui::app::join_test_workers();
    on_tick(&mut inside);

    assert_eq!(
        logs.snapshot(),
        Vec::<String>::new(),
        "no prompt log opened at startup, by the banner, or outside the window"
    );
}

#[test]
fn an_unreadable_prompt_log_counts_as_none_and_logs_once_per_opening() {
    let home = HomeSandbox::new();
    let claude_dir = home.home().join(".claude");
    let codex_dir = home.home().join(".codex");
    let clauth_dir = home.home().join(".clauth");
    std::fs::create_dir_all(claude_dir.join("history.jsonl")).unwrap();
    std::fs::create_dir_all(&codex_dir).unwrap();
    std::fs::create_dir_all(&clauth_dir).unwrap();
    std::fs::write(
        clauth_dir.join("codex-profiles.toml"),
        "profiles = [\"broken\"]\n",
    )
    .unwrap();
    let broken = clauth_dir
        .join("profiles")
        .join("broken")
        .join("codex-home");
    std::fs::create_dir_all(broken.join("history.jsonl")).unwrap();
    let t = local_epoch_secs(date(2026, 4, 5), 11, 15);
    std::fs::write(
        codex_dir.join("history.jsonl"),
        format!("{}\n", codex_prompt_line(t, "SECRET-PROMPT-TEXT-991", "c1")),
    )
    .unwrap();

    let logs = crate::logline::LogLines::new();
    let _capture = logs.capture_here();

    let mut app = tokens_app(date(2026, 12, 20));
    handle_key(&mut app, key(KeyCode::Char('w')));
    crate::tui::app::join_test_workers();
    for _ in 0..5 {
        on_tick(&mut app);
    }
    // Price table arriving in the same opening rebuilds the bill without
    // re-reading or re-logging the unreadable logs.
    app.price_table = Some(crate::pricing::PriceTable::capture(
        Vec::new(),
        Vec::new(),
        Vec::new(),
        crate::pricing::CanonicalMap::default(),
        "2026-01-01".to_owned(),
        0,
        Vec::new(),
    ));
    on_tick(&mut app);
    crate::tui::app::join_test_workers();
    on_tick(&mut app);

    let want = vec![
        "clauth: could not read Claude Code's prompt log".to_owned(),
        "clauth: could not read codex's prompt log".to_owned(),
    ];
    let got = logs.snapshot();
    assert_eq!(got, want, "one line per opening and failed log");
    assert!(
        got.iter()
            .all(|line| !line.contains("SECRET-PROMPT-TEXT-991") && !line.contains("history.jsonl")),
        "no prompt text or path leaks: {got:?}"
    );
    let deck = app.wrapped.as_ref().expect("open");
    let poster = deck
        .cards
        .iter()
        .find_map(|c| match c {
            Card::Poster(p) => Some(p),
            _ => None,
        })
        .expect("poster card");
    assert_eq!(poster.prompts, Some(1), "readable codex log still counted");

    // Closing and opening again logs once more for the new opening.
    handle_key(&mut app, key(KeyCode::Esc));
    handle_key(&mut app, key(KeyCode::Char('w')));
    crate::tui::app::join_test_workers();
    on_tick(&mut app);
    assert_eq!(logs.snapshot().len(), 4);
}

#[test]
fn the_goodbye_card_shows_the_protip_by_settings_json() {
    let home = HomeSandbox::new();
    let claude_dir = home.home().join(".claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    let settings = claude_dir.join("settings.json");

    let has_protip = |content: Option<&str>| -> bool {
        match content {
            Some(body) => std::fs::write(&settings, body).unwrap(),
            None => {
                drop(std::fs::remove_file(&settings));
            }
        }
        let mut app = tokens_app(date(2026, 12, 20));
        handle_key(&mut app, key(KeyCode::Char('w')));
        crate::tui::app::join_test_workers();
        on_tick(&mut app);
        let deck = app.wrapped.as_ref().expect("open");
        let goodbye = deck
            .cards
            .iter()
            .find_map(|c| match c {
                Card::Goodbye(g) => Some(g),
                _ => None,
            })
            .expect("goodbye card");
        goodbye.small.len() == 2
    };

    assert!(has_protip(None), "missing settings.json shows protip");
    assert!(has_protip(Some("{}")), "missing key shows protip");
    assert!(
        has_protip(Some(r#"{"cleanupPeriodDays": 365}"#)),
        "under 366 shows protip"
    );
    assert!(
        has_protip(Some(r#"{"cleanupPeriodDays": "3650"}"#)),
        "non-number shows protip"
    );
    assert!(
        !has_protip(Some(r#"{"cleanupPeriodDays": 366}"#)),
        "366 hides protip"
    );
    assert!(
        !has_protip(Some(r#"{"cleanupPeriodDays": 3650}"#)),
        "3650 hides protip"
    );
}

#[test]
fn a_price_table_arriving_while_open_adds_the_bill_without_moving_the_user() {
    let home = HomeSandbox::new();
    let claude_dir = home.home().join(".claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    let t = local_epoch_secs(date(2026, 8, 13), 10, 4);
    std::fs::write(
        claude_dir.join("history.jsonl"),
        format!(
            "{}\n",
            claude_prompt_line(t * 1_000, &project_path("tinyrender"), "hi", "s1")
        ),
    )
    .unwrap();

    let mut app = tokens_app(date(2026, 12, 20));
    app.token_stats = Some(TokenStats {
        daily_models: vec![DayModelTokens {
            date: "2026-08-13".to_owned(),
            model: "claude-opus-4-5".to_owned(),
            in_out: 1_000_000,
            split: Some(ModelTokens {
                model: "claude-opus-4-5".to_owned(),
                input: 500_000,
                output: 500_000,
                cache_read: 0,
                cache_create: 0,
                ..Default::default()
            }),
            hours: None,
        }],
        ..Default::default()
    });
    app.config().state.reduce_motion = true;
    handle_key(&mut app, key(KeyCode::Char('w')));
    crate::tui::app::join_test_workers();
    on_tick(&mut app);

    // Without a price table there is no bill card. Step to Poster (after
    // where the bill will join).
    let before_len = app.wrapped.as_ref().unwrap().len();
    assert!(
        !app.wrapped
            .as_ref()
            .unwrap()
            .cards
            .iter()
            .any(|c| matches!(c, Card::Bill(_))),
        "no bill before price table"
    );
    for _ in 0..15 {
        if matches!(
            app.wrapped.as_ref().and_then(Deck::card),
            Some(Card::Poster(_))
        ) {
            break;
        }
        handle_key(&mut app, key(KeyCode::Right));
    }
    assert!(
        matches!(
            app.wrapped.as_ref().and_then(Deck::card),
            Some(Card::Poster(_))
        ),
        "expected Poster card before price table arrived, got {:?}",
        app.wrapped.as_ref().and_then(Deck::card)
    );
    let poster_index_before = app.wrapped.as_ref().and_then(Deck::at).unwrap();

    // Deliver a price table pricing claude-opus-4-5 at $5/$25 per 1M -> $15.00.
    app.price_table = Some(crate::pricing::PriceTable::capture(
        vec![crate::pricing::PricedModel {
            id: "claude-opus-4-5".to_owned(),
            prices: vec![crate::pricing::PriceEntry {
                input: 5e-6,
                output: 25e-6,
                cache_read: 0.0,
                cache_write: 0.0,
                constraint: None,
                mode: None,
                window_only: false,
            }],
            effective_at: None,
        }],
        Vec::new(),
        Vec::new(),
        crate::pricing::CanonicalMap::default(),
        "2026-01-01".to_owned(),
        0,
        Vec::new(),
    ));
    on_tick(&mut app);
    crate::tui::app::join_test_workers();
    on_tick(&mut app);

    let deck = app.wrapped.as_ref().expect("open");
    assert_eq!(deck.len(), before_len + 1, "bill joined the deck");
    assert!(
        deck.cards.iter().any(|c| matches!(c, Card::Bill(_))),
        "bill is present"
    );
    assert!(
        matches!(deck.card(), Some(Card::Poster(_))),
        "user stayed on Poster: {:?}",
        deck.card()
    );
    assert_eq!(
        deck.at(),
        Some(poster_index_before + 1),
        "Poster shifted by one as Bill joined before it"
    );
}

struct ResetWrappedHook;
impl Drop for ResetWrappedHook {
    fn drop(&mut self) {
        crate::tui::app::set_wrapped_worker_hook(None);
    }
}

fn price_table_for(models: &[(&str, f64, f64)]) -> crate::pricing::PriceTable {
    crate::pricing::PriceTable::capture(
        models
            .iter()
            .map(|&(id, input, output)| crate::pricing::PricedModel {
                id: id.to_owned(),
                prices: vec![crate::pricing::PriceEntry {
                    input,
                    output,
                    cache_read: 0.0,
                    cache_write: 0.0,
                    constraint: None,
                    mode: None,
                    window_only: false,
                }],
                effective_at: None,
            })
            .collect(),
        Vec::new(),
        Vec::new(),
        crate::pricing::CanonicalMap::default(),
        "2026-01-01".to_owned(),
        0,
        Vec::new(),
    )
}

#[test]
fn a_fresh_price_table_replacing_a_stale_cache_completes_the_bill_without_rereading_or_rebuilding_again()
 {
    use std::sync::atomic::AtomicUsize;

    let home = HomeSandbox::new();
    let claude_dir = home.home().join(".claude");
    let codex_dir = home.home().join(".codex");
    std::fs::create_dir_all(&claude_dir).unwrap();
    // Unreadable codex log: must log once on open, never again on price rebuild.
    std::fs::create_dir_all(codex_dir.join("history.jsonl")).unwrap();
    let t = local_epoch_secs(date(2026, 8, 13), 10, 4);
    let claude_log = claude_dir.join("history.jsonl");
    std::fs::write(
        &claude_log,
        format!(
            "{}\n",
            claude_prompt_line(t * 1_000, &project_path("tinyrender"), "hi", "s1")
        ),
    )
    .unwrap();

    let worker_runs = Arc::new(AtomicUsize::new(0));
    let runs_for_hook = Arc::clone(&worker_runs);
    let _reset = ResetWrappedHook;
    crate::tui::app::set_wrapped_worker_hook(Some(Box::new(move |_, phase| {
        if phase == crate::tui::app::WrappedWorkerPhase::BeforeSend {
            runs_for_hook.fetch_add(1, Ordering::SeqCst);
        }
    })));

    let logs = crate::logline::LogLines::new();
    let _capture = logs.capture_here();

    let mut app = tokens_app(date(2026, 12, 20));
    app.token_stats = Some(TokenStats {
        daily_models: vec![
            DayModelTokens {
                date: "2026-08-13".to_owned(),
                model: "claude-opus-4-5".to_owned(),
                in_out: 1_000_000,
                split: Some(ModelTokens {
                    model: "claude-opus-4-5".to_owned(),
                    input: 500_000,
                    output: 500_000,
                    ..Default::default()
                }),
                hours: None,
            },
            DayModelTokens {
                date: "2026-08-13".to_owned(),
                model: "deepseek-v4-pro".to_owned(),
                in_out: 1_000_000,
                split: Some(ModelTokens {
                    model: "deepseek-v4-pro".to_owned(),
                    input: 500_000,
                    output: 500_000,
                    ..Default::default()
                }),
                hours: None,
            },
        ],
        ..Default::default()
    });
    app.config().state.reduce_motion = true;
    // Stale cache prices only claude-opus-4-5 ($15.00), leaving deepseek-v4-pro unpriced.
    app.price_table = Some(price_table_for(&[("claude-opus-4-5", 5e-6, 25e-6)]));

    handle_key(&mut app, key(KeyCode::Char('w')));
    crate::tui::app::join_test_workers();
    on_tick(&mut app);

    assert_eq!(worker_runs.load(Ordering::SeqCst), 1, "one initial build");
    let bill_before = app
        .wrapped
        .as_ref()
        .unwrap()
        .cards
        .iter()
        .find_map(|c| match c {
            Card::Bill(b) => Some(b),
            _ => None,
        })
        .expect("partial bill card from stale cache");
    assert!(bill_before.floor, "unpriced model marks bill as a floor");
    assert_eq!(bill_before.cents, 1_500, "partial bill is $15.00");

    // Step to Poster while wrapped is open.
    for _ in 0..15 {
        if matches!(
            app.wrapped.as_ref().and_then(Deck::card),
            Some(Card::Poster(_))
        ) {
            break;
        }
        handle_key(&mut app, key(KeyCode::Right));
    }
    assert!(matches!(
        app.wrapped.as_ref().and_then(Deck::card),
        Some(Card::Poster(_))
    ));
    let poster_index_before = app.wrapped.as_ref().and_then(Deck::at).unwrap();

    // Remove the readable prompt log before delivering the fresh price table:
    // a rebuild that re-reads disk would lose the prompt count.
    std::fs::remove_file(&claude_log).unwrap();

    // Fresh price table prices both models ($15.00 + $15.00 = $30.00).
    app.price_table = Some(price_table_for(&[
        ("claude-opus-4-5", 5e-6, 25e-6),
        ("deepseek-v4-pro", 5e-6, 25e-6),
    ]));
    on_tick(&mut app);
    crate::tui::app::join_test_workers();
    on_tick(&mut app);

    assert_eq!(
        worker_runs.load(Ordering::SeqCst),
        2,
        "fresh price table triggers exactly one rebuild"
    );
    let deck = app.wrapped.as_ref().expect("open");
    let bill_after = deck
        .cards
        .iter()
        .find_map(|c| match c {
            Card::Bill(b) => Some(b),
            _ => None,
        })
        .expect("completed bill card");
    assert!(!bill_after.floor, "fresh price table clears floor flag");
    assert_eq!(bill_after.cents, 3_000, "completed bill is $30.00");
    assert!(
        matches!(deck.card(), Some(Card::Poster(_))),
        "user stayed on Poster: {:?}",
        deck.card()
    );
    assert_eq!(deck.at(), Some(poster_index_before));
    let poster = deck
        .cards
        .iter()
        .find_map(|c| match c {
            Card::Poster(p) => Some(p),
            _ => None,
        })
        .expect("poster card");
    assert_eq!(
        poster.prompts,
        Some(1),
        "rebuild reused cached prompts without re-reading disk"
    );
    assert_eq!(
        logs.snapshot(),
        vec!["clauth: could not read codex's prompt log".to_owned()],
        "unreadable log logged once, never duplicated on price rebuild"
    );

    // Subsequent ticks with the same PriceTable spawn no redundant rebuilds.
    for _ in 0..5 {
        on_tick(&mut app);
        crate::tui::app::refresh_wrapped(&mut app);
        crate::tui::app::join_test_workers();
    }
    assert_eq!(
        worker_runs.load(Ordering::SeqCst),
        2,
        "same price table never spawns redundant rebuilds"
    );
}

#[test]
fn a_fresh_price_table_crossing_one_dollar_adds_the_bill_after_load_and_while_in_flight() {
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;

    let home = HomeSandbox::new();
    let claude_dir = home.home().join(".claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    let t = local_epoch_secs(date(2026, 8, 13), 10, 4);
    std::fs::write(
        claude_dir.join("history.jsonl"),
        format!(
            "{}\n",
            claude_prompt_line(t * 1_000, &project_path("tinyrender"), "hi", "s1")
        ),
    )
    .unwrap();

    let stale = || price_table_for(&[("claude-opus-4-5", 0.5e-6, 0.5e-6)]); // $0.50 (< $1, no bill)
    let fresh = || price_table_for(&[("claude-opus-4-5", 5e-6, 25e-6)]); // $15.00 (>= $1, bill)

    let mut app = tokens_app(date(2026, 12, 20));
    app.token_stats = Some(TokenStats {
        daily_models: vec![DayModelTokens {
            date: "2026-08-13".to_owned(),
            model: "claude-opus-4-5".to_owned(),
            in_out: 1_000_000,
            split: Some(ModelTokens {
                model: "claude-opus-4-5".to_owned(),
                input: 500_000,
                output: 500_000,
                ..Default::default()
            }),
            hours: None,
        }],
        ..Default::default()
    });
    app.config().state.reduce_motion = true;
    app.price_table = Some(stale());

    // 1. Fresh price table arrives after initial load with < $1 stale cache.
    handle_key(&mut app, key(KeyCode::Char('w')));
    crate::tui::app::join_test_workers();
    on_tick(&mut app);

    let before_len = app.wrapped.as_ref().unwrap().len();
    assert!(
        app.wrapped
            .as_ref()
            .and_then(Deck::recap)
            .and_then(|r| r.cost.as_ref())
            .is_some(),
        "stale cache still populated recap.cost (< $1)"
    );
    assert!(
        !app.wrapped
            .as_ref()
            .unwrap()
            .cards
            .iter()
            .any(|c| matches!(c, Card::Bill(_))),
        "no bill card below $1"
    );
    for _ in 0..15 {
        if matches!(
            app.wrapped.as_ref().and_then(Deck::card),
            Some(Card::Poster(_))
        ) {
            break;
        }
        handle_key(&mut app, key(KeyCode::Right));
    }
    assert!(matches!(
        app.wrapped.as_ref().and_then(Deck::card),
        Some(Card::Poster(_))
    ));
    let poster_index_before = app.wrapped.as_ref().and_then(Deck::at).unwrap();

    app.price_table = Some(fresh());
    on_tick(&mut app);
    crate::tui::app::join_test_workers();
    on_tick(&mut app);

    let deck = app.wrapped.as_ref().expect("open");
    assert_eq!(deck.len(), before_len + 1, "bill card joined after load");
    let bill = deck
        .cards
        .iter()
        .find_map(|c| match c {
            Card::Bill(b) => Some(b),
            _ => None,
        })
        .expect("bill card added");
    assert_eq!(bill.cents, 1_500);
    assert!(!bill.floor);
    assert!(matches!(deck.card(), Some(Card::Poster(_))));
    assert_eq!(deck.at(), Some(poster_index_before + 1));

    // 2. Fresh price table arrives while initial prompt worker is still in flight.
    handle_key(&mut app, key(KeyCode::Esc));
    app.price_table = Some(stale());
    let (entered_tx, entered_rx) = mpsc::channel::<usize>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = std::sync::Mutex::new(release_rx);
    let runs = Arc::new(AtomicUsize::new(0));
    let runs_for_hook = Arc::clone(&runs);
    let _reset = ResetWrappedHook;
    crate::tui::app::set_wrapped_worker_hook(Some(Box::new(move |_, phase| {
        if phase != crate::tui::app::WrappedWorkerPhase::BeforeSend {
            return;
        }
        let nth = runs_for_hook.fetch_add(1, Ordering::SeqCst);
        let _ = entered_tx.send(nth);
        if nth == 0 {
            let _ = release_rx.lock().expect("release lock").recv();
        }
    })));

    handle_key(&mut app, key(KeyCode::Char('w')));
    assert_eq!(
        entered_rx.recv_timeout(Duration::from_secs(5)),
        Ok(0),
        "initial worker paused in flight"
    );
    app.price_table = Some(fresh());
    crate::tui::app::refresh_wrapped(&mut app);
    assert_eq!(
        runs.load(Ordering::SeqCst),
        1,
        "does not spawn a second concurrent worker while first is in flight"
    );
    release_tx.send(()).unwrap();
    crate::tui::app::join_test_workers();
    // Drains worker #1 (stale) and immediately spawns worker #2 (fresh).
    on_tick(&mut app);
    crate::tui::app::join_test_workers();
    on_tick(&mut app);

    assert_eq!(
        runs.load(Ordering::SeqCst),
        2,
        "second worker rebuilt with the fresh price table that arrived in flight"
    );
    let now = app.anim_ms();
    past_the_compactor(app.wrapped.as_mut().expect("open"), now, false);
    let deck = app.wrapped.as_ref().expect("open");
    let bill = deck
        .cards
        .iter()
        .find_map(|c| match c {
            Card::Bill(b) => Some(b),
            _ => None,
        })
        .expect("bill card added after in-flight arrival");
    assert_eq!(bill.cents, 1_500);
    assert!(!bill.floor);
    assert!(matches!(deck.card(), Some(Card::Opening(_))));
    assert_eq!(deck.at(), Some(0));

    for _ in 0..3 {
        on_tick(&mut app);
        crate::tui::app::join_test_workers();
    }
    assert_eq!(runs.load(Ordering::SeqCst), 2, "no redundant rebuilds");
}

#[test]
#[ignore = "times opening wrapped with a seeded home + full price table; set CLAUTH_WRAPPED_TIMING_HOME"]
fn time_opening_wrapped() {
    let src = std::path::PathBuf::from(
        std::env::var_os("CLAUTH_WRAPPED_TIMING_HOME").expect("set CLAUTH_WRAPPED_TIMING_HOME"),
    );
    let home = HomeSandbox::new();
    for rel in [
        ".clauth/token_ledger.json",
        ".clauth/token_speed.json",
        ".clauth/ai_pricelog_v4_price_cache.json",
        ".claude/history.jsonl",
    ] {
        let from = src.join(rel);
        if from.exists() {
            let to = home.home().join(rel);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(&from, &to).unwrap();
        }
    }
    let clauth_dir = home.home().join(".clauth");
    let mut stats = TokenStats::default();
    crate::token_ledger::Ledger::load(&clauth_dir).apply_to_base(&mut stats, None);
    let prices = crate::pricing::load_cached().expect("cached price table");

    let mut app = App::new(AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    });
    app.tab = Tab::Tokens;
    app.token_stats = Some(stats);
    app.price_table = Some(prices);
    app.local_today_override = Some(date(2026, 12, 20));
    app.anim_phase_ms = Some(0);

    let mut holds = Vec::new();
    for nth in 0..5 {
        let start = Instant::now();
        handle_key(&mut app, key(KeyCode::Char('w')));
        let elapsed_ms = start.elapsed().as_secs_f64() * 1e3;
        holds.push(elapsed_ms);
        crate::tui::app::join_test_workers();
        let tick_start = Instant::now();
        on_tick(&mut app);
        let tick_ms = tick_start.elapsed().as_secs_f64() * 1e3;
        println!("open #{nth}: w={elapsed_ms:.2} ms, land_tick={tick_ms:.2} ms");
        handle_key(&mut app, key(KeyCode::Esc));
    }
    let worst = holds.iter().copied().fold(0.0f64, f64::max);
    println!("longest open hold: {worst:.2} ms");
    assert!(worst < 100.0, "hold exceeded 100 ms: {worst:.2} ms");
}

#[test]
fn closing_during_the_read_or_switching_year_drops_the_stale_result() {
    use crate::tui::app::WrappedWorkerPhase;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;

    let home = HomeSandbox::new();
    let claude_dir = home.home().join(".claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    // Unreadable log for the first opening's worker: if its stale result were
    // ever taken after close, it would log a line.
    std::fs::create_dir_all(claude_dir.join("history.jsonl")).unwrap();

    let (entered_tx, entered_rx) = mpsc::channel::<(i32, WrappedWorkerPhase)>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = std::sync::Mutex::new(release_rx);
    let _reset = ResetWrappedHook;
    crate::tui::app::set_wrapped_worker_hook(Some(Box::new(move |year, phase| {
        let _ = entered_tx.send((year, phase));
        if year == 2027 && phase == WrappedWorkerPhase::BeforeSend {
            let _ = release_rx.lock().expect("release lock").recv();
        }
    })));

    // 1. Close during read: late result starts no deck, logs nothing, and does
    //    not show at the next opening.
    let logs = crate::logline::LogLines::new();
    let _capture = logs.capture_here();
    let mut app = tokens_app(date(2027, 12, 20));
    handle_key(&mut app, key(KeyCode::Char('w')));
    assert_eq!(
        entered_rx.recv_timeout(Duration::from_secs(5)),
        Ok((2027, WrappedWorkerPhase::BeforeSend)),
        "first worker paused before send"
    );
    handle_key(&mut app, key(KeyCode::Esc));
    assert!(app.wrapped.is_none());
    release_tx.send(()).unwrap();
    crate::tui::app::join_test_workers();
    on_tick(&mut app);
    assert!(app.wrapped.is_none(), "late result never re-opens wrapped");
    assert_eq!(
        logs.snapshot(),
        Vec::<String>::new(),
        "stale result dropped unseen without logging"
    );

    // 2. Switch year during read: 2027's worker pauses while user switches to
    //    2026; 2026 finishes and lands, then 2027 releases -> 2026 stays intact.
    std::fs::remove_dir(claude_dir.join("history.jsonl")).unwrap();
    let (phase_tx2, phase_rx2) = mpsc::channel::<(i32, WrappedWorkerPhase)>();
    let (release_tx2, release_rx2) = mpsc::channel::<()>();
    let release_rx2 = std::sync::Mutex::new(release_rx2);
    crate::tui::app::set_wrapped_worker_hook(Some(Box::new(move |year, phase| {
        let _ = phase_tx2.send((year, phase));
        if year == 2027 && phase == WrappedWorkerPhase::BeforeSend {
            let _ = release_rx2.lock().expect("release lock").recv();
        }
    })));
    handle_key(&mut app, key(KeyCode::Char('w')));
    assert_eq!(
        phase_rx2.recv_timeout(Duration::from_secs(5)),
        Ok((2027, WrappedWorkerPhase::BeforeSend)),
        "2027 worker paused"
    );
    handle_key(&mut app, key(KeyCode::Char('[')));
    assert_eq!(
        phase_rx2.recv_timeout(Duration::from_secs(5)),
        Ok((2026, WrappedWorkerPhase::BeforeSend)),
        "2026 worker built"
    );
    assert_eq!(
        phase_rx2.recv_timeout(Duration::from_secs(5)),
        Ok((2026, WrappedWorkerPhase::Sent)),
        "2026 worker sent result"
    );
    // Call `refresh_wrapped` directly because `on_tick`'s test-only drain joins
    // every test worker, which would wait on the paused 2027 one.
    crate::tui::app::refresh_wrapped(&mut app);
    assert_eq!(
        app.wrapped
            .as_ref()
            .and_then(Deck::recap)
            .map(|r| (r.year, r.tokens)),
        Some((2026, 5_000)),
        "2026 landed"
    );
    release_tx2.send(()).unwrap();
    crate::tui::app::join_test_workers();
    on_tick(&mut app);
    assert_eq!(
        app.wrapped
            .as_ref()
            .and_then(Deck::recap)
            .map(|r| (r.year, r.tokens)),
        Some((2026, 5_000)),
        "late 2027 result never overwrites 2026"
    );

    // 3. Same-year close and reopen: worker #1 on 2027 reads an unreadable log
    //    and pauses before send; user presses Esc, fixes the log, reopens on
    //    2027 so worker #2 finishes on 2027, then worker #1 releases -> worker
    //    #2's 2027 deck stays intact with 0 logged lines (pins request-id guard).
    handle_key(&mut app, key(KeyCode::Esc));
    std::fs::create_dir_all(claude_dir.join("history.jsonl")).unwrap();
    let (phase_tx3, phase_rx3) = mpsc::channel::<(i32, WrappedWorkerPhase)>();
    let (release_tx3, release_rx3) = mpsc::channel::<()>();
    let release_rx3 = std::sync::Mutex::new(release_rx3);
    let starts = AtomicUsize::new(0);
    crate::tui::app::set_wrapped_worker_hook(Some(Box::new(move |year, phase| {
        let _ = phase_tx3.send((year, phase));
        if year == 2027
            && phase == WrappedWorkerPhase::BeforeSend
            && starts.fetch_add(1, Ordering::SeqCst) == 0
        {
            let _ = release_rx3.lock().expect("release lock").recv();
        }
    })));

    handle_key(&mut app, key(KeyCode::Char('w')));
    assert_eq!(
        phase_rx3.recv_timeout(Duration::from_secs(5)),
        Ok((2027, WrappedWorkerPhase::BeforeSend)),
        "stale 2027 worker #1 paused after reading unreadable log"
    );
    handle_key(&mut app, key(KeyCode::Esc));
    std::fs::remove_dir(claude_dir.join("history.jsonl")).unwrap();
    let t2027 = local_epoch_secs(date(2027, 4, 5), 11, 15);
    std::fs::write(
        claude_dir.join("history.jsonl"),
        format!(
            "{}\n",
            claude_prompt_line(t2027 * 1_000, &project_path("tinyrender"), "hi", "s1")
        ),
    )
    .unwrap();
    handle_key(&mut app, key(KeyCode::Char('w')));
    assert_eq!(
        phase_rx3.recv_timeout(Duration::from_secs(5)),
        Ok((2027, WrappedWorkerPhase::BeforeSend)),
        "fresh 2027 worker #2 built"
    );
    assert_eq!(
        phase_rx3.recv_timeout(Duration::from_secs(5)),
        Ok((2027, WrappedWorkerPhase::Sent)),
        "fresh 2027 worker #2 sent result"
    );
    crate::tui::app::refresh_wrapped(&mut app);
    let poster_prompts = |app: &App| {
        app.wrapped
            .as_ref()?
            .cards
            .iter()
            .find_map(|c| match c {
                Card::Poster(p) => Some(p.prompts),
                _ => None,
            })
            .flatten()
    };
    assert_eq!(
        poster_prompts(&app),
        Some(1),
        "worker #2's 2027 deck landed"
    );
    assert_eq!(
        logs.snapshot(),
        Vec::<String>::new(),
        "0 logged lines before stale release"
    );

    release_tx3.send(()).unwrap();
    assert_eq!(
        phase_rx3.recv_timeout(Duration::from_secs(5)),
        Ok((2027, WrappedWorkerPhase::Sent)),
        "stale 2027 worker #1 sent its late result"
    );
    crate::tui::app::join_test_workers();
    on_tick(&mut app);
    assert_eq!(
        poster_prompts(&app),
        Some(1),
        "stale same-year worker #1 never overwrites reopened 2027 deck"
    );
    assert_eq!(
        logs.snapshot(),
        Vec::<String>::new(),
        "stale same-year worker #1 dropped unseen with 0 logged lines"
    );
}

#[test]
fn opening_wrapped_never_holds_the_tui_thread_for_100_ms() {
    let home = HomeSandbox::new();
    let claude_dir = home.home().join(".claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    // 2,000-line prompt log + 365 days x 6 models ledger + 250-key price table.
    let t0 = local_epoch_secs(date(2026, 1, 3), 9, 0);
    let mut lines = String::new();
    for i in 0..2_000i64 {
        lines.push_str(&claude_prompt_line(
            (t0 + i * 12_000) * 1_000,
            &project_path("tinyrender"),
            "please fix",
            "s1",
        ));
        lines.push('\n');
    }
    std::fs::write(claude_dir.join("history.jsonl"), lines).unwrap();

    let models = [
        "claude-opus-4-5",
        "claude-opus-5-5",
        "deepseek-v4-pro",
        "glm-4.7",
        "qwen3.8-max",
        "gpt-5.5",
    ];
    let mut daily_models = Vec::new();
    for day in date(2026, 1, 1).iter_days().take(365) {
        let key = day.format("%Y-%m-%d").to_string();
        for model in models {
            daily_models.push(DayModelTokens {
                date: key.clone(),
                model: model.to_owned(),
                in_out: 200_000,
                split: Some(ModelTokens {
                    model: model.to_owned(),
                    input: 100_000,
                    output: 100_000,
                    cache_read: 800_000,
                    cache_create: 50_000,
                    ..Default::default()
                }),
                hours: None,
            });
        }
    }
    let priced_models: Vec<crate::pricing::PricedModel> = (0..250)
        .map(|i| {
            let id = if i < models.len() {
                models[i].to_owned()
            } else {
                format!("filler-model-{i}")
            };
            crate::pricing::PricedModel {
                id,
                prices: vec![crate::pricing::PriceEntry {
                    input: 3e-6,
                    output: 15e-6,
                    cache_read: 0.3e-6,
                    cache_write: 3.75e-6,
                    constraint: None,
                    mode: None,
                    window_only: false,
                }],
                effective_at: None,
            }
        })
        .collect();
    let table = crate::pricing::PriceTable::capture(
        priced_models,
        Vec::new(),
        Vec::new(),
        crate::pricing::CanonicalMap::default(),
        "2026-08-29".to_owned(),
        0,
        Vec::new(),
    );

    let mut app = tokens_app(date(2026, 12, 20));
    app.token_stats = Some(TokenStats {
        daily_models,
        ..Default::default()
    });
    app.price_table = Some(table);

    for nth in 0..3 {
        let start = Instant::now();
        handle_key(&mut app, key(KeyCode::Char('w')));
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(100),
            "open #{nth} held TUI thread for {elapsed:?}"
        );
        crate::tui::app::join_test_workers();
        on_tick(&mut app);
        assert!(app.wrapped.as_ref().is_some_and(|d| d.len() >= 6));
        handle_key(&mut app, key(KeyCode::Esc));
    }
}

// ── w from every tab ─────────────────────────────────────────────────────────

#[test]
fn w_opens_the_recap_from_every_tab_while_the_banner_shows_and_from_tokens_only_after() {
    let home = HomeSandbox::new();
    for tab in Tab::ALL {
        let mut app = tokens_app(date(2026, 12, 20));
        app.tab = tab;
        handle_key(&mut app, key(KeyCode::Char('w')));
        assert!(app.wrapped.is_some(), "{tab:?}: the banner shows");
        assert_eq!(app.tab, tab, "{tab:?}: the tab under it stays");
        handle_key(&mut app, key(KeyCode::Esc));
        // That year is opened now: the banner is gone, and `w` with it.
        handle_key(&mut app, key(KeyCode::Char('w')));
        assert_eq!(
            app.wrapped.is_some(),
            tab == Tab::Tokens,
            "{tab:?}: once opened, w is the Tokens tab's"
        );
        std::fs::remove_file(Seen::path(&home.home().join(".clauth"))).unwrap();
    }
    // Outside the window no tab has a banner, and no tab opens it.
    for tab in Tab::ALL {
        let mut app = tokens_app(date(2026, 12, 11));
        app.tab = tab;
        handle_key(&mut app, key(KeyCode::Char('w')));
        assert!(app.wrapped.is_none(), "{tab:?} outside the window");
    }
    // A chord is not the key.
    let mut app = tokens_app(date(2026, 12, 20));
    app.tab = Tab::Overview;
    handle_key(&mut app, alt('w'));
    handle_key(
        &mut app,
        KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
    );
    assert!(app.wrapped.is_none(), "⌥w and ⌃w open nothing");
}

#[test]
fn a_w_typed_into_a_field_or_a_modal_stays_there_while_the_banner_shows() {
    let _home = HomeSandbox::new();
    // The note editor types it.
    let mut app = tokens_app(date(2026, 12, 20));
    app.tab = Tab::Usage;
    app.note_editor = Some(NoteEditor {
        profile: "alice".into(),
        buf: NoteBuffer::new("ne"),
        seed: String::new(),
    });
    handle_key(&mut app, key(KeyCode::Char('w')));
    assert!(app.wrapped.is_none(), "the note editor owns the key");
    assert_eq!(
        app.note_editor.as_ref().map(|note| note.buf.text()),
        Some("new".to_owned())
    );

    // A modal's text field types it.
    let mut app = tokens_app(date(2026, 12, 20));
    app.tab = Tab::Overview;
    app.modals.push(Modal::NamePrompt(NamePromptForm {
        input: InputState::new("ne"),
        action: NamePromptAction::DuplicateProfile("src".into()),
    }));
    handle_key(&mut app, key(KeyCode::Char('w')));
    assert!(app.wrapped.is_none(), "the modal's field owns the key");
    assert!(
        matches!(app.modals.last(), Some(Modal::NamePrompt(form)) if form.input.value == "new"),
        "{:?}",
        app.modals.last()
    );

    // A modal without a field takes it and does nothing with it.
    let mut app = tokens_app(date(2026, 12, 20));
    app.tab = Tab::Overview;
    handle_key(&mut app, key(KeyCode::Char('?')));
    handle_key(&mut app, key(KeyCode::Char('w')));
    assert!(app.wrapped.is_none(), "the help modal owns the key");
    assert!(matches!(app.modals.last(), Some(Modal::Help)));
}

// ── the compactor before the first card ──────────────────────────────────────

/// `w`, then a story of `n` cards arriving at the app's `now`, motion on.
fn compacting(app: &mut App, n: usize) {
    handle_key(app, key(KeyCode::Char('w')));
    crate::tui::app::join_test_workers();
    crate::tui::app::refresh_wrapped(app);
    let now = app.anim_ms();
    let deck = app.wrapped.as_mut().expect("open");
    deck.start(recap(deck.year()), cards(n), now, false);
}

fn moving(app: &App, now: u64) -> bool {
    app.wrapped.as_ref().is_some_and(|deck| deck.moving(now))
}

#[test]
fn w_opens_on_the_compactor_which_plays_once_then_waits_for_a_key() {
    let _home = HomeSandbox::new();
    let mut app = tokens_app(date(2026, 12, 20));
    compacting(&mut app, 3);
    assert_eq!(at(&app), None, "the compactor stands before the first card");
    assert!(moving(&app, 0), "and it moves");
    let ends = (0..=4_001u64)
        .find(|now| !moving(&app, *now))
        .expect("its motion ends");
    assert!((1_500..=4_000).contains(&ends), "it lasts {ends} ms");

    // Nothing moves on by itself: ten minutes of ticks leave it ready.
    for now in [ends, ends + 80, 60_000, 600_000] {
        app.anim_phase_ms = Some(now);
        on_tick(&mut app);
        assert_eq!((at(&app), moving(&app, now)), (None, false), "{now} ms");
    }
    assert!(app.fast_frame().is_none(), "ready, it draws once a tick");

    // `←` is inert, and so is a key the deck does not know.
    for code in [KeyCode::Left, KeyCode::Char('x'), KeyCode::Char('2')] {
        handle_key(&mut app, key(code));
        assert_eq!(at(&app), None, "{code:?}");
        assert!(app.wrapped.is_some(), "{code:?}");
    }
}

#[test]
fn a_key_while_the_compactor_runs_lands_it_and_the_next_goes_to_card_one() {
    let _home = HomeSandbox::new();
    for next in [KeyCode::Right, KeyCode::Char(' '), KeyCode::Enter] {
        let mut app = tokens_app(date(2026, 12, 20));
        compacting(&mut app, 3);
        app.anim_phase_ms = Some(400);
        handle_key(&mut app, key(next));
        assert_eq!(
            (at(&app), moving(&app, 400)),
            (None, false),
            "{next:?} mid-run lands it on its ready frame and does nothing else"
        );
        handle_key(&mut app, key(next));
        assert_eq!(at(&app), Some(0), "{next:?} on the ready frame");
        assert!(moving(&app, 400), "card one plays from there");
        assert!(
            !moving(&app, 400 + FIRST_MS),
            "with no scene to close before it"
        );
    }
    for close in [KeyCode::Esc, KeyCode::Char('q')] {
        for at_ms in [400, 60_000] {
            let mut app = tokens_app(date(2026, 12, 20));
            compacting(&mut app, 3);
            app.anim_phase_ms = Some(at_ms);
            handle_key(&mut app, key(close));
            assert!(app.wrapped.is_none(), "{close:?} at {at_ms} ms closes");
        }
    }
}

#[test]
fn a_year_step_from_the_compactor_starts_the_other_year_on_its_first_card() {
    let _home = HomeSandbox::new();
    let mut app = tokens_app(date(2027, 12, 20));
    compacting(&mut app, 3);
    app.anim_phase_ms = Some(60_000);
    assert_eq!(at(&app), None);
    handle_key(&mut app, key(KeyCode::Char('[')));
    crate::tui::app::join_test_workers();
    crate::tui::app::refresh_wrapped(&mut app);
    let deck = app.wrapped.as_mut().expect("open");
    assert_eq!(deck.year(), 2026);
    deck.start(recap(2026), cards(2), 60_000, false);
    assert_eq!(at(&app), Some(0), "no compactor before it");
}

#[test]
fn reduced_motion_shows_the_compactor_ready_at_once() {
    let _home = HomeSandbox::new();
    let mut app = tokens_app(date(2026, 12, 20));
    app.config().state.reduce_motion = true;
    handle_key(&mut app, key(KeyCode::Char('w')));
    crate::tui::app::join_test_workers();
    crate::tui::app::refresh_wrapped(&mut app);
    let deck = app.wrapped.as_mut().expect("open");
    deck.start(recap(2026), cards(2), 0, true);
    assert_eq!((at(&app), moving(&app, 0)), (None, false));
    handle_key(&mut app, key(KeyCode::Enter));
    assert_eq!(at(&app), Some(0), "one key, and card one is up");
}

#[test]
fn a_year_with_no_story_has_no_compactor() {
    let _home = HomeSandbox::new();
    let mut app = tokens_app(date(2026, 12, 20));
    compacting(&mut app, 0);
    assert_eq!((at(&app), moving(&app, 0)), (None, false));
    for code in [KeyCode::Right, KeyCode::Char(' '), KeyCode::Enter] {
        handle_key(&mut app, key(code));
        assert_eq!(at(&app), None, "{code:?}");
    }
    assert!(app.wrapped.is_some());
}

// ── the bill's answer ────────────────────────────────────────────────────────

fn bill() -> Card {
    let say = |text: &str| Sentence::default().say(text, Tone::Cream);
    Card::Bill(Bill {
        amounts: [640, 1_790, 4_200],
        right: 1,
        cents: 179_042,
        floor: false,
        families: Vec::new(),
        lines: vec![say("guess what all this would cost at api prices.")],
        right_said: say("you know yourself."),
        wrong_said: say("not even close. cute though."),
        unguessed_said: say("no guess? fine. here it is:"),
        small: Vec::new(),
    })
}

fn goodbye() -> Card {
    Card::Goodbye(Goodbye {
        year: 2026,
        families: Vec::new(),
        lines: vec![Sentence::default().say("to be compacted...", Tone::Cream)],
        small: Vec::new(),
    })
}

/// A deck standing settled on the bill, an opening before and after it.
fn on_the_bill() -> Deck {
    let mut deck = Deck::open(window(2026, 12, 20));
    let story = vec![opening(None, None), bill(), opening(Some("opus"), None)];
    deck.start(recap(2026), story, 0, false);
    press(&mut deck, KeyCode::Null, 10);
    press(&mut deck, KeyCode::Right, 20);
    press(&mut deck, KeyCode::Null, 30);
    assert_eq!((deck.at(), deck.moving(30)), (Some(1), false));
    deck
}

#[test]
fn the_bill_waits_for_an_answer_and_a_next_key_without_one_reveals_it() {
    for next in [KeyCode::Right, KeyCode::Char(' '), KeyCode::Enter] {
        let mut deck = on_the_bill();
        // No wait ends by itself.
        assert_eq!((deck.at(), deck.moving(600_000)), (Some(1), false));
        assert_eq!(press(&mut deck, next, 1_000), DeckKey::Stay);
        assert_eq!(deck.at(), Some(1), "{next:?} reveals, it does not move on");
        assert!(deck.moving(1_001), "the reveal plays");
        let ends = (1_000..=5_001u64)
            .find(|now| !deck.moving(*now))
            .expect("the reveal ends");
        assert!(
            (2_500..=5_000).contains(&ends),
            "it lasts {} ms",
            ends - 1_000
        );
        assert_eq!((deck.at(), deck.moving(600_000)), (Some(1), false));
        assert_eq!(press(&mut deck, next, ends), DeckKey::Stay);
        assert_eq!(deck.at(), Some(2), "{next:?} after the reveal moves on");
    }
}

#[test]
fn one_two_and_three_answer_the_bill_once() {
    for pick in ['1', '2', '3'] {
        let mut deck = on_the_bill();
        assert_eq!(press(&mut deck, KeyCode::Char(pick), 1_000), DeckKey::Stay);
        assert_eq!(deck.at(), Some(1));
        assert!(deck.moving(1_001), "{pick} starts the reveal");
        // A key while it plays lands it, and does nothing else.
        assert_eq!(press(&mut deck, KeyCode::Right, 1_200), DeckKey::Stay);
        assert_eq!((deck.at(), deck.moving(1_200)), (Some(1), false));
        // Answered, the digits are spent.
        for again in ['1', '2', '3'] {
            press(&mut deck, KeyCode::Char(again), 1_300);
            assert_eq!((deck.at(), deck.moving(1_301)), (Some(1), false));
        }
        assert_eq!(press(&mut deck, KeyCode::Right, 1_400), DeckKey::Stay);
        assert_eq!(deck.at(), Some(2), "the next key moves on");
    }
    // Other digits answer nothing, and no card but the bill takes one.
    let mut deck = on_the_bill();
    for other in ['0', '4', '9'] {
        press(&mut deck, KeyCode::Char(other), 1_000);
        assert!(!deck.moving(1_001), "{other}");
    }
    press(&mut deck, KeyCode::Left, 1_000);
    press(&mut deck, KeyCode::Null, 1_100);
    assert_eq!(deck.at(), Some(0));
    press(&mut deck, KeyCode::Char('2'), 1_200);
    assert_eq!((deck.at(), deck.moving(1_201)), (Some(0), false));
}

#[test]
fn left_leaves_the_unanswered_bill_and_coming_back_it_asks_again() {
    let mut deck = on_the_bill();
    press(&mut deck, KeyCode::Left, 1_000);
    assert_eq!(deck.at(), Some(0), "← goes back without an answer");
    press(&mut deck, KeyCode::Null, 1_100);
    press(&mut deck, KeyCode::Right, 1_200);
    press(&mut deck, KeyCode::Null, 1_300);
    press(&mut deck, KeyCode::Char('3'), 1_400);
    press(&mut deck, KeyCode::Null, 1_500);
    press(&mut deck, KeyCode::Left, 1_600);
    press(&mut deck, KeyCode::Null, 1_700);
    press(&mut deck, KeyCode::Right, 1_800);
    press(&mut deck, KeyCode::Null, 1_900);
    assert_eq!(deck.at(), Some(1));
    press(&mut deck, KeyCode::Right, 2_000);
    assert_eq!(
        deck.at(),
        Some(1),
        "back on the bill the question stands again"
    );
}

#[test]
fn a_still_deck_reveals_the_bill_at_once() {
    let mut deck = Deck::open(window(2026, 12, 20));
    deck.start(recap(2026), vec![bill(), opening(None, None)], 0, true);
    assert_eq!(deck.key(KeyCode::Char('2'), 0, true), DeckKey::Stay);
    assert_eq!((deck.at(), deck.moving(0)), (Some(0), false));
    assert_eq!(deck.key(KeyCode::Enter, 0, true), DeckKey::Stay);
    assert_eq!(deck.at(), Some(1));
}

/// The bill with other amounts, right place or cost.
fn bill_as(amounts: [u64; 3], right: usize, cents: u64) -> Card {
    let Card::Bill(mut bill) = bill() else {
        unreachable!("bill() is a bill")
    };
    (bill.amounts, bill.right, bill.cents) = (amounts, right, cents);
    Card::Bill(bill)
}

fn bill_story(bill: Card) -> Vec<Card> {
    vec![opening(None, None), bill, opening(Some("opus"), None)]
}

#[test]
fn a_new_bill_keeps_only_an_answer_to_the_same_question() {
    // The same amounts in the same places: the answer and its clock stay and
    // the new cost fills the bill.
    let mut same = on_the_bill();
    let mut control = on_the_bill();
    press(&mut control, KeyCode::Char('2'), 1_000);
    let ends = (1_001..=10_000)
        .find(|now| !control.moving(*now))
        .expect("the reveal ends");
    press(&mut same, KeyCode::Char('2'), 1_000);
    let moved = bill_as([640, 1_790, 4_200], 1, 180_000);
    same.replace(recap(2026), bill_story(moved.clone()), 1_500, false);
    assert_eq!((same.at(), same.asks()), (Some(1), false));
    let shot = same.shot(1_600, false).expect("a shot");
    assert_eq!(shot.card, &moved, "the new bill, with the new cost");
    let reveal = shot.reveal.expect("the reveal stays");
    assert_eq!(
        (reveal.picked, reveal.t),
        (Some(1), 600),
        "its clock runs on"
    );
    assert!(same.moving(1_601));
    assert_eq!(
        (1_601..=10_000).find(|now| !same.moving(*now)),
        Some(ends),
        "it ends when it would have"
    );

    // Other amounts after a place was picked: the card asks again at once,
    // with the question's keys.
    let mut changed = on_the_bill();
    press(&mut changed, KeyCode::Char('2'), 1_000);
    let other = bill_as([640, 1_900, 4_200], 1, 190_000);
    changed.replace(recap(2026), bill_story(other), 1_500, false);
    assert_eq!((changed.at(), changed.asks()), (Some(1), true));
    assert!(!changed.moving(1_500), "nothing is left to land");
    assert_eq!(changed.shot(1_500, false).expect("a shot").reveal, None);
    assert_eq!(
        press(&mut changed, KeyCode::Char('3'), 1_500),
        DeckKey::Stay
    );
    assert!(changed.moving(1_501), "the digit answers the question");
    assert_eq!(
        changed
            .shot(1_501, false)
            .expect("a shot")
            .reveal
            .map(|reveal| reveal.picked),
        Some(Some(2))
    );

    // The right place moved while the amounts stayed: the same answer would
    // turn a right guess wrong, so the card asks again.
    let mut flipped = on_the_bill();
    press(&mut flipped, KeyCode::Char('2'), 1_000);
    let moved_right = bill_as([640, 1_790, 4_200], 0, 180_000);
    flipped.replace(recap(2026), bill_story(moved_right), 1_500, false);
    assert_eq!((flipped.at(), flipped.asks()), (Some(1), true));
    assert_eq!(flipped.shot(1_500, false).expect("a shot").reveal, None);

    // Shown without a guess: the reveal stays shown through other amounts.
    let mut unguessed = on_the_bill();
    press(&mut unguessed, KeyCode::Char(' '), 1_000);
    let other = bill_as([640, 1_900, 4_200], 1, 190_000);
    unguessed.replace(recap(2026), bill_story(other.clone()), 1_500, false);
    assert_eq!((unguessed.at(), unguessed.asks()), (Some(1), false));
    let shot = unguessed.shot(1_500, false).expect("a shot");
    assert_eq!(shot.card, &other);
    assert_eq!(
        shot.reveal.map(|reveal| (reveal.picked, reveal.t)),
        Some((None, 500)),
        "the unguessed reveal stays shown"
    );
}

// ── the goodbye closes ───────────────────────────────────────────────────────

#[test]
fn space_enter_and_right_on_the_goodbye_close_the_overlay() {
    for close in [KeyCode::Right, KeyCode::Char(' '), KeyCode::Enter] {
        let mut deck = Deck::open(window(2026, 12, 20));
        deck.start(recap(2026), vec![opening(None, None), goodbye()], 0, true);
        assert_eq!(deck.key(KeyCode::Right, 0, true), DeckKey::Stay);
        assert_eq!(deck.at(), Some(1));
        assert_eq!(deck.key(close, 0, true), DeckKey::Close, "{close:?}");
    }
    // A goodbye that is still coming up only lands on its final frame.
    let mut deck = Deck::open(window(2026, 12, 20));
    deck.start(recap(2026), vec![goodbye()], 0, false);
    assert_eq!(press(&mut deck, KeyCode::Right, 100), DeckKey::Stay);
    assert_eq!(press(&mut deck, KeyCode::Right, 200), DeckKey::Close);
}
