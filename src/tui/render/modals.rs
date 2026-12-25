//! Modal dialogs — stacking layer above the screen.

use ratatui::Frame;
use ratatui::layout::{Alignment, Position, Rect};
use ratatui::style::Style;
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Padding, Paragraph};

use crate::profile::DivergenceChoice;

use super::super::app::{
    ActionMenuState, App, BareItemChoice, BareItemForm, BareItemOwnerForm, CaptureOwnerChoice,
    CaptureOwnerForm, ConfigFocus, ConfigRow, ConfirmAction, ConfirmState, DivergenceAction,
    DivergenceForm, DivergenceTargetForm, EnvCollisionChoice, EnvCollisionForm, FALLBACK_ROWS,
    FallbackFocus, FallbackHint, FallbackRow, GLOBAL_CONFIG_ROWS, GlobalConfigRow, InputState,
    LoginMethod, LoginStage, LossWarningButton, LossWarningState, MainItemKind, Modal,
    NamePromptForm, PageAction, PaneState, PresetApplyButton, PresetApplyForm, PresetPickerForm,
    RebindForm, ScrollStamp, ServicesFocus, SetupSelection, StatusFocus, Tab, TokenPickerForm,
    TokenView, TranscriptCleanupForm, UnsavedLoginChoice, UnsavedLoginForm, action_menu_opens,
    chain_candidates, chain_enter_acts, chain_items, chain_reorder_moves, config_rows,
    config_step_lands, dash_walks, detail_scrolls, fallback_hint, fallback_row_acts,
    fallback_row_steps, global_config_row_live, herdr_space_acts, main_reorder_moves,
    minted_key_row, overview_edit_acts, overview_enter_switches, page_keys_act, pane_state,
    services_fix_keys_act, setup_card_row_count, shunt_esc_folds, token_model_count, walk_moves,
};
use super::super::theme;
use super::chain::reason_marker;
use super::format::{grapheme_cell_width, spinner_frame, truncate};
use super::overview::switch_mark;
use super::panes::{
    DIAG_AUTH_BROKEN, DIAG_BUDGET_SPENT, DIAG_CANCELED, DIAG_CREDIT_CAP_LEGEND, DIAG_DISABLED,
    DIAG_KEY_REJECTED, DIAG_KICK, DIAG_LOGGED_OUT, DIAG_NO_USAGE, DIAG_ORG_REFUSED,
    DIAG_SCOPED_SPENT_LEGEND, DIAG_STALE, DIAG_TOKEN_REJECTED, DIAG_WEEKLY_SOFT, DIAG_WEEKLY_SPENT,
    META_RULE_MIN, bold_when, draw_scrollbar, draw_scrolled_lines, field_window,
    follow_scroll_offset, follow_scroll_offset_tail, head_cols, key_cell, line_cells, meta_line,
    meta_placeable, place_caret, right_meta_fits, title_label, with_bg,
};
use super::prose::{self, key_lit};
use crate::fallback::BlockedReason;
use crate::format::{grapheme_cells, pad_cells};

/// The stamp a published scroll bound carries: the frame area it was computed
/// for plus the modal-open generation, so the footer can tell this frame's
/// bound from a resize's or a reopen's leftover.
fn stamp(area: Rect, app: &App) -> ScrollStamp {
    ScrollStamp {
        width: area.width,
        height: area.height,
        generation: app.modal_generation.get(),
    }
}

pub(super) fn draw(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &App,
    modal: &Modal,
    toast_rects: &[Rect],
) {
    match modal {
        Modal::Confirm(state) => {
            draw_confirm(frame, area, state);
            state.scroll.stamp.set(stamp(area, app));
        }
        Modal::Divergence(form) => draw_divergence(frame, area, form),
        Modal::CaptureName(form) => draw_capture_name(frame, area, &form.input, toast_rects),
        Modal::NamePrompt(form) => draw_name_prompt(frame, area, form, toast_rects),
        Modal::PresetPicker(form) => draw_preset_picker(frame, area, form),
        Modal::LimitReset(form) => {
            draw_limit_reset(frame, area, form, app.tick_count);
            form.scroll_stamp.set(stamp(area, app));
        }
        Modal::PresetApply(form) => {
            draw_preset_apply(frame, area, form);
            form.scroll.stamp.set(stamp(area, app));
        }
        Modal::DivergenceTarget(form) => draw_divergence_target(frame, area, form),
        Modal::TokenPicker(form) => draw_token_picker(frame, area, form),
        Modal::Help => {
            draw_help(frame, area, app);
            app.help_max_scroll_stamp.set(stamp(area, app));
        }
        Modal::ActionMenu(state) => draw_action_menu(frame, area, state),
        Modal::EnvCollision(form) => {
            draw_env_collision(frame, area, form);
            // Only a review-stage frame published a bound: the list stage must
            // not re-stamp the review stage's leftover, or a resize while the
            // list is open would read the old bound as this frame's.
            if form.reviewing_overwrite {
                form.max_scroll_stamp.set(stamp(area, app));
            }
        }
        Modal::Login => draw_login_progress(frame, area, app, toast_rects),
        Modal::CodexLogin => draw_codex_login_progress(frame, area, app),
        Modal::CheckOutput(body) => {
            draw_check_output(frame, area, body, app);
            app.check_output_max_scroll_stamp.set(stamp(area, app));
        }
        Modal::Rebind(form) => draw_rebind(frame, area, form),
        Modal::LossWarning(state) => draw_loss_warning(frame, area, state),
        Modal::BareItem(form) => draw_bare_item(frame, area, form),
        Modal::BareItemOwner(form) => draw_bare_item_owner(frame, area, form),
        Modal::CaptureOwner(form) => draw_capture_owner(frame, area, form),
        Modal::TranscriptCleanup(form) => {
            // What this frame shows, published for the frame loop's record:
            // the liveness by the clock this draw reads, so a draw that runs
            // past the window's end is not the frame that shows the keys act.
            let live = app
                .transcript_cleanup
                .buttons_live(app.anim_ms(), app.focus_held);
            app.transcript_cleanup.set_drawn_live(live);
            draw_transcript_cleanup(frame, area, form, live);
        }
        Modal::UnsavedLogin(form) => draw_unsaved_login(frame, area, form),
    }
}

/// The unsaved-login question: the head naming the operation, the two
/// accounts' addresses in the CLI prompt's columns, then one pick row per
/// choice, each description in one column past the widest label.
fn draw_unsaved_login(frame: &mut Frame<'_>, area: Rect, form: &UnsavedLoginForm) {
    let choices = UnsavedLoginChoice::ALL;
    let cursor = form.cursor.min(choices.len() - 1);
    let label_w = choices
        .iter()
        .filter(|choice| choice.description().is_some())
        .map(|choice| grapheme_cells(choice.label(form.op)))
        .max()
        .unwrap_or(0);
    let mut lines: Vec<Line<'static>> = vec![Line::from(Span::styled(form.head(), theme::body()))];
    lines.extend(
        form.email_rows()
            .map(|row| Line::from(Span::styled(row, theme::body()))),
    );
    lines.push(Line::from(""));
    let first = lines.len();
    for (i, choice) in choices.iter().enumerate() {
        let selected = i == cursor;
        let tint = selected.then(theme::bg_hover);
        let caret = if selected {
            Span::styled("\u{276f} ", with_bg(theme::accent().bold(), tint))
        } else {
            Span::raw("  ")
        };
        let label = choice.label(form.op);
        let mut spans = vec![caret];
        match choice.description() {
            Some(description) => {
                spans.push(Span::styled(
                    pad_cells(label, label_w + 2, false),
                    with_bg(bold_when(theme::body(), selected), tint),
                ));
                spans.push(Span::styled(description, with_bg(theme::dim(), tint)));
            }
            None => spans.push(Span::styled(
                label,
                with_bg(bold_when(theme::body(), selected), tint),
            )),
        }
        lines.push(Line::from(spans));
    }
    draw_modal_focused(
        frame,
        area,
        "UNSAVED LOGIN",
        BodyLine::all(lines),
        first + cursor..first + cursor + 1,
        ModalFollow {
            saved: &form.scroll,
            viewport: &form.viewport,
            geometry: Some(ModalGeometry {
                base: first,
                count: choices.len(),
                starts: &form.starts,
                block_ends: &form.block_ends,
                total: &form.total,
            }),
        },
    );
}

/// In-flight login progress. Renders live from `App::login` (the stage, the
/// console login's URL and the code field land async), so the modal variant
/// carries no state of its own. An OAuth login waits on two doors at once —
/// the browser this machine opened, or the hosted link on any other device —
/// so while it waits the modal offers `r`, `c` and `p`, and `p`'s own row
/// becomes the code field once opened. The link itself is never rendered: a
/// wrapped ~440-char authorize URL isn't clickable and clips in compact mode,
/// and `c` hands it over whole. Once a door delivered a code the stage line is
/// the whole story, whichever door it was.
fn draw_login_progress(frame: &mut Frame<'_>, area: Rect, app: &App, toast_rects: &[Rect]) {
    let Some(session) = app.login.as_ref() else {
        return; // login ended this frame; the modal pops on the next drain
    };
    // One waiting text for both flows. The paste door's later stages read as
    // one act; the browser door's keep their two.
    let stage = match (session.stage, session.method) {
        (LoginStage::WaitingBrowser, _) if session.paste_field.is_some() => "pasting the code",
        (LoginStage::WaitingBrowser, _) => "continue in your browser",
        (LoginStage::ExchangingCode(_) | LoginStage::Verifying, LoginMethod::Manual) => {
            "logging in with the code"
        }
        (LoginStage::ExchangingCode(_), LoginMethod::Browser) => "exchanging the code for tokens",
        (LoginStage::Verifying, LoginMethod::Browser) => "verifying the minted token",
    };
    let mut lines: Vec<Line<'_>> = vec![
        Line::from(Span::styled(
            format!("logging in '{}'", session.name),
            theme::body(),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                format!("{} ", spinner_frame(app.tick_count)),
                theme::accent(),
            ),
            Span::styled(stage, theme::dim()),
        ]),
        Line::from(""),
    ];
    let key_row = |key: &'static str, what: &'static str| {
        Line::from(vec![
            Span::styled(key, theme::accent().bold()),
            Span::styled(what, theme::dim()),
        ])
    };
    let mut field = None;
    if let Some(shunt) = app.shunt_paste.as_ref() {
        // The shunt add: `r`/`c` only once the authorize URL is in (the codex
        // fold's shape), `p` only once the URL is in AND no paste has been sent
        // down the door — no code can exist before the link, so before the
        // announce the modal reads `opening your browser…` alone.
        match &session.url {
            Some(_) => {
                lines.push(key_row("r", "  open the browser again"));
                lines.push(key_row("c", "  copy link"));
            }
            None => lines.push(Line::from(Span::styled(
                "opening your browser…",
                theme::dim(),
            ))),
        }
        match session.paste_field.as_ref() {
            Some(input) => {
                field = Some(ModalExtra::Field {
                    at: lines.len(),
                    label: CODE_LABEL,
                    input,
                });
                lines.push(code_field_row(input));
            }
            None if !shunt.sent && session.url.is_some() => {
                lines.push(key_row("p", "  paste code"))
            }
            None => {}
        }
    } else if session.open_door().is_some() {
        lines.push(key_row("r", "  open the browser again"));
        lines.push(key_row("c", "  copy link"));
        match session.paste_field.as_ref() {
            Some(input) => {
                field = Some(ModalExtra::Field {
                    at: lines.len(),
                    label: CODE_LABEL,
                    input,
                });
                lines.push(code_field_row(input));
            }
            None => lines.push(key_row("p", "  paste code")),
        }
    } else if session.stage == LoginStage::WaitingBrowser {
        // The console login: one browser, whose URL its worker announces —
        // the retry is live once it has.
        match session.url {
            Some(_) => lines.push(key_row("r", "  open the browser again")),
            None => lines.push(Line::from(Span::styled(
                "opening your browser…",
                theme::dim(),
            ))),
        }
    } else {
        lines.pop();
    }
    let field_at = match &field {
        Some(ModalExtra::Field { at, .. }) => Some(*at),
        _ => None,
    };
    // The paste-code row is the modal's tail: on a terminal too short for the
    // whole body the follow keeps that row on screen, so the typed code and
    // its caret draw. The modal takes no scroll keys, so the offset restarts
    // from zero each frame and the follow recomputes it.
    let saved = std::cell::Cell::new(0usize);
    let focus = field_at.map(|at| (at..at + 1, &saved, FocusEnd::Head));
    draw_modal_scrolled(
        frame,
        area,
        "LOGIN",
        BodyLine::all(lines),
        0,
        focus,
        ModalTail {
            extra: field,
            toast_rects,
        },
    );
}

/// The login modal's code field label.
const CODE_LABEL: &str = "code";

/// The login modal's code field, in place of the `p  paste code` row: an edit
/// gutter, the `code` label, then the typed text verbatim, or the placeholder
/// while there is none.
fn code_field_row(field: &InputState) -> Line<'static> {
    if field.value.is_empty() {
        labelled_line(
            CODE_LABEL,
            Span::styled("(paste it here)", theme::faint()),
            true,
        )
    } else {
        labelled_input(CODE_LABEL, field, true)
    }
}

/// The codex re-login modal: the claude login shell minus the paste door. It
/// waits on the browser callback alone (`r` opens the browser again, `c` copies
/// the authorize link), so there is no code field and no stage ladder. `r`/`c`
/// render only once the worker announced the URL — `opening your browser…`
/// before (the claude modal's console-login shape).
fn draw_codex_login_progress(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(session) = app.codex_login.as_ref() else {
        return; // the login ended this frame; the modal pops on the next drain
    };
    let mut lines: Vec<Line<'_>> = vec![
        Line::from(Span::styled(
            format!("logging in '{}'", session.name),
            theme::body(),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                format!("{} ", spinner_frame(app.tick_count)),
                theme::accent(),
            ),
            Span::styled("continue in your browser", theme::dim()),
        ]),
        Line::from(""),
    ];
    match session.url {
        Some(_) => {
            lines.push(Line::from(vec![
                Span::styled("r", theme::accent().bold()),
                Span::styled("  open the browser again", theme::dim()),
            ]));
            lines.push(Line::from(vec![
                Span::styled("c", theme::accent().bold()),
                Span::styled("  copy link", theme::dim()),
            ]));
        }
        None => lines.push(Line::from(Span::styled(
            "opening your browser…",
            theme::dim(),
        ))),
    }
    // The key hints are the body's tail: on a terminal too short for the whole
    // body the follow keeps the last hint row on screen, so `c copy link` never
    // clips under the border. The modal takes no scroll keys, so the offset
    // restarts from zero each frame and the follow recomputes it.
    let saved = std::cell::Cell::new(0usize);
    let last = lines.len().saturating_sub(1);
    let focus_end = lines.len();
    draw_modal_scrolled(
        frame,
        area,
        "LOGIN",
        BodyLine::all(lines),
        0,
        Some((last..focus_end, &saved, FocusEnd::Tail)),
        ModalTail {
            extra: None,
            toast_rects: &[],
        },
    );
}

/// The modal width cap: 60% of the terminal width (integer floor) from 80
/// columns up, `area.width - 4` below — a short modal still fits its content.
fn modal_width_cap(area_w: u16) -> u16 {
    if area_w >= 80 {
        (u32::from(area_w) * 60 / 100) as u16
    } else {
        area_w.saturating_sub(4)
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(modal_width_cap(area.width));
    let h = height.min(area.height.saturating_sub(4));
    Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    }
}

/// The focus-following modal's scroll/viewport cells and, for option lists,
/// the geometry to publish — bundled so [`draw_modal_focused`] stays under the
/// argument-count lint.
struct ModalFollow<'a> {
    saved: &'a std::cell::Cell<usize>,
    viewport: &'a std::cell::Cell<usize>,
    geometry: Option<ModalGeometry<'a>>,
}

fn draw_modal_focused(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    lines: Vec<BodyLine>,
    focus: std::ops::Range<usize>,
    follow: ModalFollow<'_>,
) {
    let d = draw_modal_scrolled(
        frame,
        area,
        title,
        lines,
        0,
        Some((focus, follow.saved, FocusEnd::Head)),
        ModalTail {
            extra: None,
            toast_rects: &[],
        },
    );
    follow.viewport.set(d.viewport as usize);
    if let Some(g) = follow.geometry {
        let starts: Vec<usize> = (0..g.count).map(|i| d.line_starts[g.base + i]).collect();
        let block_ends: Vec<usize> = starts
            .iter()
            .enumerate()
            .map(|(i, _)| {
                if i + 1 < g.count {
                    d.line_starts[g.base + i + 1]
                } else {
                    d.total
                }
            })
            .collect();
        g.total.set(d.total);
        g.starts.replace(starts);
        g.block_ends.replace(block_ends);
    }
}

/// Modal sized to content: snaps to widest line/title, exact line count.
/// Chrome = rounded border (1) + `Padding::new(2,2,1,1)` = 6 cols, 4 rows.
///
/// A line wider than the modal's inner width (a capped modal, or a terminal
/// too narrow for the content) is pre-split into inner-width rows by
/// [`chunk_line`] — between words, a word wider than the row still splitting
/// by grapheme — so the height is exact by construction; ratatui's own
/// word-wrap may use MORE rows than any cheap estimate and silently clip the
/// tail. On a modal wide enough for the content nothing splits.
///
/// The content scrolls to start at row `scroll`, returning
/// a [`ModalDraw`] — the largest offset the content allows (so a caller holding
/// the offset can clamp its key handler), the visible row count the render
/// actually drew, the chunked start row of each input line, and the total line
/// count (so a key handler's page step tracks a resize and each wrapped
/// option's spans).
/// A `Field` names the line holding a [`labelled_input`] text field: once the
/// modal's width is known, that line is redrawn with the value scrolled inside
/// the cells the field gets ([`field_window`]), so it never folds into rows,
/// and the native terminal cursor lands on its caret on whichever row the
/// chunking put it, or nowhere when that row scrolled out of the viewport.
///
/// A terminal too short for the whole modal used to drop the tail with nothing
/// on screen saying so. The rows now go through the shared scrolled-lines
/// helper, which draws the overflow scrollbar, the one legal overflow signal on
/// a surface that scrolls. The focus block handed to it is the viewport window
/// itself — "keep rows `scroll..scroll + viewport` on screen" — which resolves
/// to exactly `scroll` once clamped. A modal that fits scrolls by 0 and draws
/// no bar, so it renders as before.
enum ModalExtra<'a> {
    Field {
        at: usize,
        label: &'a str,
        input: &'a InputState,
    },
    Buttons(Line<'a>),
}

/// What [`draw_modal_scrolled`] reports back: the scroll bound and viewport,
/// plus the chunked geometry the page step needs — the start row of each
/// pre-chunk line and the total chunked line count.
struct ModalDraw {
    max_scroll: u16,
    viewport: u16,
    line_starts: Vec<usize>,
    total: usize,
}

/// The option list a focus-following modal publishes for the page step: the
/// pre-chunk line index its first option sits on, the option count, and the
/// cells the chunked starts/ends/total land in.
struct ModalGeometry<'a> {
    base: usize,
    count: usize,
    starts: &'a std::cell::RefCell<Vec<usize>>,
    block_ends: &'a std::cell::RefCell<Vec<usize>>,
    total: &'a std::cell::Cell<usize>,
}

/// Which end of a focus range stays visible when it is taller than the
/// viewport: every option list keeps its head (the row's start); the re-bind
/// confirm keeps its tail (the cursor's account row), so `space` always
/// toggles a visible account's box.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusEnd {
    Head,
    Tail,
}

/// The trailing inputs [`draw_modal_scrolled`] takes past the argument-count
/// lint: the optional field/buttons extra, and the toast rects a field caret
/// must not land under.
struct ModalTail<'a> {
    extra: Option<ModalExtra<'a>>,
    toast_rects: &'a [Rect],
}

/// One body line and the grapheme ranges it wraps as a unit — a marked key or
/// command, which [`chunk_line`] keeps off a break.
struct BodyLine {
    line: Line<'static>,
    units: Vec<std::ops::Range<usize>>,
}

impl From<Line<'static>> for BodyLine {
    fn from(line: Line<'static>) -> Self {
        Self {
            line,
            units: Vec::new(),
        }
    }
}

impl From<prose::Marked> for BodyLine {
    fn from(marked: prose::Marked) -> Self {
        let (spans, units) = marked.into_parts();
        Self {
            line: Line::from(spans),
            units,
        }
    }
}

impl BodyLine {
    /// Plain lines: no unit in them, every break point a word's.
    fn all(lines: Vec<Line<'static>>) -> Vec<Self> {
        lines.into_iter().map(Self::from).collect()
    }

    /// A marked line behind `prefix` spans (an edit gutter, a help row's key
    /// cell): its units shift past them.
    fn prefixed(prefix: Vec<Span<'static>>, marked: prose::Marked) -> Self {
        let shift: usize = prefix
            .iter()
            .map(|span| {
                Span::raw(span.content.replace('\t', " "))
                    .styled_graphemes(Style::default())
                    .count()
            })
            .sum();
        let Self { line, mut units } = Self::from(marked);
        for unit in &mut units {
            unit.start += shift;
            unit.end += shift;
        }
        let spans: Vec<Span<'static>> = prefix.into_iter().chain(line.spans).collect();
        Self {
            line: Line::from(spans),
            units,
        }
    }
}

fn draw_modal_scrolled(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    lines: Vec<BodyLine>,
    scroll: u16,
    focus: Option<(std::ops::Range<usize>, &std::cell::Cell<usize>, FocusEnd)>,
    tail: ModalTail<'_>,
) -> ModalDraw {
    let content_w = lines
        .iter()
        .map(|body| line_cells(&normalize_tabs(&body.line)))
        .max()
        .unwrap_or(0) as u16;
    let button_w = match &tail.extra {
        Some(ModalExtra::Buttons(buttons)) => buttons.width() as u16,
        _ => 0,
    };
    let w = (content_w.max(button_w) + 6)
        .max(modal_title_w(title))
        .min(modal_width_cap(area.width));
    let inner_w = (w.saturating_sub(6) as usize).max(1);
    let line_count = lines.len();
    let mut caret_row = None;
    let mut focus_rows = (0, 0);
    let mut line_starts: Vec<usize> = Vec::with_capacity(line_count);
    let mut rows: Vec<Line<'static>> = Vec::new();
    for (i, body) in lines.into_iter().enumerate() {
        let mut line = body.line;
        let mut units = body.units;
        if let Some(ModalExtra::Field { at, label, input }) = &tail.extra
            && *at == i
        {
            let lead = labelled_lead_w(label);
            // A content-sized modal is exactly as wide as a fitting field, so
            // the End caret parks in the right padding rather than scroll it.
            let value = field_window(input, inner_w.saturating_sub(lead), 1);
            if !input.value.is_empty() {
                line = labelled_value(label, value, true);
                units.clear();
            }
            caret_row = Some((rows.len(), lead + head_cols(input)));
        }
        if focus.as_ref().is_some_and(|(range, _, _)| range.start == i) {
            focus_rows.0 = rows.len();
        }
        if focus.as_ref().is_some_and(|(range, _, _)| range.end == i) {
            focus_rows.1 = rows.len();
        }
        line_starts.push(rows.len());
        rows.extend(chunk_line_units(line, inner_w, &units));
    }
    if focus
        .as_ref()
        .is_some_and(|(range, _, _)| range.end >= line_count)
    {
        focus_rows.1 = rows.len();
    }
    let lines: Vec<Line<'static>> = rows
        .into_iter()
        .map(|mut line| {
            // A selected option row carries the BG_HOVER tint on its spans; pad
            // it to the modal's full content width with an explicit tinted
            // filler so the tint reaches the padding boundary (a `Line::style`
            // tint stops at the last span).
            let tinted = line
                .spans
                .iter()
                .any(|s| s.style.bg == Some(theme::bg_hover()));
            if tinted {
                let fill = inner_w.saturating_sub(line_cells(&line));
                if fill > 0 {
                    line.push_span(Span::styled(
                        " ".repeat(fill),
                        Style::default().bg(theme::bg_hover()),
                    ));
                }
            }
            line
        })
        .collect();
    let total = lines.len();
    // A button row wider than the modal's inner width stacks one button per
    // row: a `Span`-joined line has no widget that wraps at its gaps, and a
    // clipped row loses a whole button. A one-button line (an `Acknowledge`
    // confirm's ` close `) has nothing to stack and still renders as one row.
    // Reserve the rows the branch below actually draws: one per button plus
    // the spacer row every modal keeps above its buttons.
    let button_groups = match &tail.extra {
        Some(ModalExtra::Buttons(buttons)) if buttons.width() > inner_w => {
            let groups = button_stack_lines(buttons);
            (groups.len() > 1).then_some(groups)
        }
        _ => None,
    };
    let button_rows = match (&tail.extra, &button_groups) {
        (Some(ModalExtra::Buttons(_)), Some(groups)) => groups.len() as u16 + 1,
        (Some(ModalExtra::Buttons(_)), None) => 2,
        _ => 0,
    };
    let h = (lines.len() as u16 + 4 + button_rows).min(area.height.saturating_sub(4));

    let rect = centered(area, w, h);
    frame.render_widget(Clear, rect);
    let block = modal_block(title, rect.width);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let viewport = inner.height.saturating_sub(button_rows) as usize;
    // A terminal short enough to leave no inner rows at all draws nothing, and
    // `total - 0` would publish the whole content as a reachable offset.
    let max_scroll = if viewport == 0 {
        0
    } else {
        lines.len().saturating_sub(viewport).min(u16::MAX as usize) as u16
    };
    let scroll = if let Some((_, saved, end)) = focus {
        let offset = match end {
            FocusEnd::Head => follow_scroll_offset(lines.len(), viewport, focus_rows, saved.get()),
            FocusEnd::Tail => {
                follow_scroll_offset_tail(lines.len(), viewport, focus_rows, saved.get())
            }
        };
        saved.set(offset);
        offset
    } else {
        scroll.min(max_scroll) as usize
    };
    let body = Rect {
        height: viewport as u16,
        ..inner
    };
    draw_scrolled_lines(frame, body, lines, (scroll, scroll + viewport), None);
    if let Some(ModalExtra::Buttons(buttons)) = &tail.extra {
        // Rows the buttons may fill: the rect minus its top border, its top
        // padding row and its bottom border, so the bottom padding row is the
        // last row the border encloses. A terminal too short for the reserved
        // rows keeps only those, pinned to the modal's bottom, so a tighter
        // terminal cuts the rows above instead of drawing over the border.
        let last_inside = rect.height.saturating_sub(3);
        let button_area = Rect {
            y: inner.y + inner.height.saturating_sub(button_rows.saturating_sub(1)),
            height: button_rows.saturating_sub(1),
            ..inner
        };
        match &button_groups {
            Some(groups) => {
                let first = groups.len().saturating_sub(last_inside as usize);
                for (i, group) in groups.iter().enumerate().skip(first) {
                    frame.render_widget(
                        Paragraph::new(group.clone()),
                        Rect {
                            y: button_area.y + (i - first) as u16,
                            height: 1,
                            ..button_area
                        },
                    );
                }
            }
            None => {
                let height = button_area.height.min(last_inside);
                frame.render_widget(
                    Paragraph::new(buttons.clone()),
                    Rect {
                        y: inner.y + inner.height.saturating_sub(height),
                        height,
                        ..button_area
                    },
                );
            }
        }
    }
    if let Some((row, cell)) = caret_row
        && (scroll..scroll + viewport).contains(&row)
    {
        let caret = (
            inner.x.saturating_add(cell as u16),
            inner.y.saturating_add((row - scroll) as u16),
        );
        // A toast drawn over the caret hides it this frame (the shared placer
        // every editor routes through): the rects were laid out before this
        // modal drew, so the check sees the final stack.
        place_caret(frame, tail.toast_rects, Position::new(caret.0, caret.1));
    }
    ModalDraw {
        max_scroll,
        viewport: viewport as u16,
        line_starts,
        total,
    }
}

/// One line per button in a row: a span of spaces alone is the gap a stacked
/// layout drops, and each button keeps the row's alignment so it pins to the
/// same edge the single-row form does.
fn button_stack_lines<'a>(buttons: &Line<'a>) -> Vec<Line<'a>> {
    let mut groups: Vec<Vec<Span<'a>>> = Vec::new();
    let mut current: Vec<Span<'a>> = Vec::new();
    for span in &buttons.spans {
        if !span.content.is_empty() && span.content.chars().all(|c| c == ' ') {
            if !current.is_empty() {
                groups.push(std::mem::take(&mut current));
            }
        } else {
            current.push(span.clone());
        }
    }
    if !current.is_empty() {
        groups.push(current);
    }
    groups
        .into_iter()
        .map(|spans| {
            let mut line = Line::from(spans);
            line.alignment = buttons.alignment;
            line
        })
        .collect()
}

/// A tab in a modal body is one break space: ratatui drops control characters
/// from both its grapheme iterator and the buffer, so a raw tab would glue its
/// neighbours, never wrap, and render as nothing. Map `\t` to one space up
/// front so the width, the break logic and the render all agree.
fn normalize_tabs(line: &Line<'_>) -> Line<'static> {
    let mut out = Line::from(
        line.spans
            .iter()
            .map(|s| Span::styled(s.content.replace('\t', " "), s.style))
            .collect::<Vec<_>>(),
    )
    .style(line.style);
    out.alignment = line.alignment;
    out
}

/// Split one styled line into `w`-column rows between words, measured in
/// display cells, preserving span styles and the line's alignment/style: modal
/// bodies can carry a failed check's real stderr, and a CJK or emoji grapheme
/// counted as one char would overrun its row, which ratatui cuts with no `…`.
/// A word wider than `w` splits by grapheme, whole; a grapheme wider than `w`
/// takes a row of its own, whole. A tab is one break space. Only a break's
/// whitespace run is dropped: a leading indent is kept, unless its first word
/// is a marked unit that cannot share the indent's row (the unit stays whole
/// instead), trailing whitespace that fits stays and the overflow drops, and a
/// non-breaking space (U+00A0/U+202F/U+2007) is never a break point.
fn chunk_line(line: Line<'_>, w: usize) -> Vec<Line<'static>> {
    chunk_line_units(line, w, &[])
}

/// One flattened body grapheme: its text, display cells, style and the marked
/// unit it belongs to.
type Flat = (String, usize, Style, Option<usize>);

/// [`chunk_line`] over a line carrying marked units ([`prose::marked`]): a
/// grapheme inside a unit range only breaks where the unit does, so a key or
/// command that fits a row stays on one, and units joined by punctuation wrap
/// as one run from the first marked grapheme to the last. Punctuation pressed
/// against a unit is placed beside it, never measured with it: the leading
/// glue stays where it fits, the unit takes a row it fits, and the trailing
/// glue rides the unit's row when it fits there, else opens the next row
/// whole. A unit wider than the row breaks at its own spaces, then by grapheme
/// like prose, while glue pressed against its first or last word takes a row
/// of its own when that word fits one but the two together do not.
fn chunk_line_units(
    line: Line<'_>,
    w: usize,
    units: &[std::ops::Range<usize>],
) -> Vec<Line<'static>> {
    let line = normalize_tabs(&line);
    if line_cells(&line) <= w {
        return vec![line];
    }

    // Flatten to (grapheme, cells, style, unit), so a word spanning styled
    // spans still wraps as one word and each broken row re-coalesces its
    // styles.
    let mut flat: Vec<Flat> = Vec::new();
    let mut at = 0usize;
    let mut unit = 0usize;
    for span in &line.spans {
        for grapheme in Span::raw(span.content.as_ref()).styled_graphemes(Style::default()) {
            while units.get(unit).is_some_and(|range| range.end <= at) {
                unit += 1;
            }
            let held = units
                .get(unit)
                .filter(|range| range.contains(&at))
                .map(|_| unit);
            flat.push((
                grapheme.symbol.to_string(),
                grapheme_cell_width(grapheme.symbol),
                span.style,
                held,
            ));
            at += 1;
        }
    }
    // Break points are whitespace minus the glue U+00A0/U+202F/U+2007, and
    // never one a marked unit holds: a unit breaks only where it is split for
    // being wider than a row.
    let is_break_space = |sym: &str| {
        !sym.is_empty()
            && sym
                .chars()
                .all(|c| c.is_whitespace() && !matches!(c, '\u{a0}' | '\u{202f}' | '\u{2007}'))
    };

    // Split into alternating runs of break whitespace and words (everything
    // else, the glue non-breaking spaces included).
    #[derive(Clone)]
    enum Atom {
        Space(Vec<Flat>),
        Word(Vec<Flat>),
        /// A marked run that fits a row, or a piece of one cut at a join:
        /// placed whole, never cell-split unless wider than the row.
        Unit(Vec<Flat>),
        /// Punctuation joining two marked runs inside a run wider than a row:
        /// it rides the word before it or takes a row of its own, never the
        /// word after it.
        Glue(Vec<Flat>),
    }

    impl Atom {
        fn flat(&self) -> &[Flat] {
            match self {
                Self::Space(flat) | Self::Word(flat) | Self::Unit(flat) | Self::Glue(flat) => flat,
            }
        }

        fn flat_mut(&mut self) -> &mut Vec<Flat> {
            match self {
                Self::Space(flat) | Self::Word(flat) | Self::Unit(flat) | Self::Glue(flat) => flat,
            }
        }

        fn width(&self) -> usize {
            self.flat().iter().map(|g| g.1).sum()
        }
    }
    let mut atoms: Vec<Atom> = Vec::new();
    let mut idx = 0;
    while idx < flat.len() {
        let spacey = is_break_space(&flat[idx].0) && flat[idx].3.is_none();
        let mut run: Vec<Flat> = Vec::new();
        while idx < flat.len() && (is_break_space(&flat[idx].0) && flat[idx].3.is_none()) == spacey
        {
            run.push(flat[idx].clone());
            idx += 1;
        }
        atoms.push(if spacey {
            Atom::Space(run)
        } else {
            Atom::Word(run)
        });
    }
    // A word wider than a row is cut at the edges of its marked run when the
    // run alone fits a row: punctuation pressed against a command is placed
    // beside it, never measured with it. A run wider than a row still breaks
    // at its own spaces like prose, except that two runs meeting inside it
    // part where they meet, the punctuation between them riding the word
    // before it, and the word at either edge sheds the glue pressed against it
    // when that word fits a row but the two together do not, so the word is
    // never cut for the glue.
    let mut split: Vec<Atom> = Vec::with_capacity(atoms.len());
    for atom in atoms {
        match atom {
            Atom::Word(word) if word.iter().map(|g| g.1).sum::<usize>() > w => {
                let Some((start, end)) = unit_bounds(&word) else {
                    split.push(Atom::Word(word));
                    continue;
                };
                if word[start..end].iter().map(|g| g.1).sum::<usize>() <= w {
                    if start > 0 {
                        split.push(Atom::Word(word[..start].to_vec()));
                    }
                    split.push(Atom::Unit(word[start..end].to_vec()));
                    if end < word.len() {
                        split.push(Atom::Word(word[end..].to_vec()));
                    }
                    continue;
                }
                let mut unit: Vec<Atom> = Vec::new();
                let mut run: Vec<Flat> = Vec::new();
                let mut spacey = None;
                for g in &word[start..end] {
                    let now = is_break_space(&g.0);
                    if spacey.is_some_and(|last| last != now) {
                        let done = std::mem::take(&mut run);
                        unit.push(if spacey == Some(true) {
                            Atom::Space(done)
                        } else {
                            Atom::Word(done)
                        });
                    }
                    spacey = Some(now);
                    run.push(g.clone());
                }
                if !run.is_empty() {
                    unit.push(if spacey == Some(true) {
                        Atom::Space(run)
                    } else {
                        Atom::Word(run)
                    });
                }
                let mut pieces = split_joins(unit);
                let lead = &word[..start];
                if !lead.is_empty() {
                    let lead_w = lead.iter().map(|g| g.1).sum::<usize>();
                    let first_w = pieces.first().map_or(0, Atom::width);
                    if first_w > 0 && lead_w + first_w > w && first_w <= w {
                        pieces.insert(0, Atom::Unit(lead.to_vec()));
                    } else if let Some(first) = pieces
                        .first_mut()
                        .filter(|piece| matches!(piece, Atom::Word(_) | Atom::Unit(_)))
                    {
                        let rest = std::mem::take(first.flat_mut());
                        let mut fused = lead.to_vec();
                        fused.extend(rest);
                        *first.flat_mut() = fused;
                    } else {
                        // The run starts with whitespace: the pressed glue
                        // cannot join it, so it keeps a piece of its own.
                        pieces.insert(0, Atom::Unit(lead.to_vec()));
                    }
                }
                let trail = &word[end..];
                if !trail.is_empty() {
                    let mut tail = None;
                    match pieces.last_mut() {
                        Some(Atom::Word(last) | Atom::Unit(last)) => {
                            let last_w = last.iter().map(|g| g.1).sum::<usize>();
                            let trail_w = trail.iter().map(|g| g.1).sum::<usize>();
                            if last_w > 0 && last_w + trail_w > w && last_w <= w {
                                tail = Some(trail.to_vec());
                            } else {
                                last.extend_from_slice(trail);
                            }
                        }
                        _ => tail = Some(trail.to_vec()),
                    }
                    if let Some(tail) = tail {
                        pieces.push(Atom::Unit(tail));
                    }
                }
                split.extend(pieces);
            }
            other => split.push(other),
        }
    }

    // A run wider than a row parts where two marked runs meet: the punctuation
    // between them stays with the word before it, and two runs pressed together
    // part at their edge.
    fn split_joins(atoms: Vec<Atom>) -> Vec<Atom> {
        let mut out: Vec<Atom> = Vec::with_capacity(atoms.len());
        for atom in atoms {
            let Atom::Word(word) = atom else {
                out.push(atom);
                continue;
            };
            let mut piece: Vec<Flat> = Vec::new();
            for (i, g) in word.iter().enumerate() {
                if i > 0 && begins_join(&word, i) && !piece.is_empty() {
                    let glue = if word[i - 1].3.is_none() {
                        piece.iter().rev().take_while(|g| g.3.is_none()).count()
                    } else {
                        0
                    };
                    if glue == piece.len() {
                        // The glue is the whole piece: the break space before
                        // it separates it from the word it rides, and drops
                        // when it opens a row, so it never carries the word
                        // after it.
                        let mut glue = std::mem::take(&mut piece);
                        if matches!(out.last(), Some(Atom::Space(_)))
                            && let Some(Atom::Space(space)) = out.pop()
                        {
                            let mut fused = space;
                            fused.append(&mut glue);
                            glue = fused;
                        }
                        out.push(Atom::Glue(glue));
                    } else if glue > 0 {
                        let tail = piece.split_off(piece.len() - glue);
                        out.push(Atom::Unit(std::mem::take(&mut piece)));
                        out.push(Atom::Glue(tail));
                    } else {
                        out.push(Atom::Unit(std::mem::take(&mut piece)));
                    }
                }
                piece.push(g.clone());
            }
            if !piece.is_empty() {
                out.push(Atom::Unit(piece));
            }
        }
        // A prose-only word between two marked runs inside the run bounds is
        // glue, whatever kept space sits on either side of it: it rides the
        // word before it or takes its own row, never carrying the next run's
        // word.
        let mut k = 0;
        while k < out.len() {
            if !matches!(&out[k], Atom::Unit(w) if w.iter().all(|g| g.3.is_none())) {
                k += 1;
                continue;
            }
            let before = out[..k]
                .iter()
                .rev()
                .find(|a| !matches!(a, Atom::Space(_)))
                .is_some_and(|a| a.flat().iter().any(|g| g.3.is_some()));
            let after = out[k + 1..]
                .iter()
                .find(|a| !matches!(a, Atom::Space(_)))
                .is_some_and(|a| a.flat().iter().any(|g| g.3.is_some()));
            if before && after {
                let Atom::Unit(word) = out[k].clone() else {
                    k += 1;
                    continue;
                };
                let mut glue = word;
                if k > 0 && matches!(out[k - 1], Atom::Space(_)) {
                    if let Atom::Space(space) = out.remove(k - 1) {
                        let mut fused = space;
                        fused.append(&mut glue);
                        out[k - 1] = Atom::Glue(fused);
                    }
                } else {
                    out[k] = Atom::Glue(glue);
                }
            }
            k += 1;
        }
        out
    }

    // Whether the grapheme at `i` begins a marked run inside a word holding two
    // of them: the marker kind changed there, or the punctuation pressed
    // between the two runs ends where it starts.
    fn begins_join(word: &[Flat], i: usize) -> bool {
        word[i].3.is_some() && word[i - 1].3 != word[i].3
    }
    let mut atoms = split;
    // A leading indent glues to the first word: when the two don't fit one row
    // the word splits by cell and keeps the indent on its first row, unless the
    // indent leaves no room for the first grapheme of the word — then the indent
    // takes whitespace-only leading rows and the word starts the next. A marked
    // run is never cell-split for the indent's sake: it keeps the break path,
    // which drops the indent and gives the run a row it fits.
    if atoms.len() >= 2
        && let Atom::Space(indent) = atoms[0].clone()
        && let Atom::Word(word) = atoms[1].clone()
    {
        let merged_w: usize = indent.iter().chain(word.iter()).map(|g| g.1).sum();
        if !word.iter().any(|g| g.3.is_some()) || merged_w <= w {
            let mut merged = indent;
            merged.extend(word);
            atoms[0] = Atom::Word(merged);
            atoms.remove(1);
        }
    }

    let line_style = line.style;
    let alignment = line.alignment;
    let mut rows: Vec<Line<'static>> = Vec::new();
    let mut cur: Vec<(String, usize, Style, Option<usize>)> = Vec::new();
    let mut used = 0usize;

    let flush = |rows: &mut Vec<Line<'static>>,
                 cur: &mut Vec<(String, usize, Style, Option<usize>)>| {
        let mut spans: Vec<Span<'static>> = Vec::new();
        for (sym, _, style, _) in cur.drain(..) {
            match spans.last_mut() {
                Some(last) if last.style == style => last.content.to_mut().push_str(&sym),
                _ => spans.push(Span::styled(sym, style)),
            }
        }
        let mut row = Line::from(spans).style(line_style);
        row.alignment = alignment;
        rows.push(row);
    };
    let push = |g: (String, usize, Style, Option<usize>),
                used: &mut usize,
                cur: &mut Vec<(String, usize, Style, Option<usize>)>,
                rows: &mut Vec<Line<'static>>| {
        let gw = g.1;
        if *used + gw <= w {
            cur.push(g);
            *used += gw;
        } else {
            if !cur.is_empty() {
                flush(rows, cur);
                *used = 0;
            }
            cur.push(g);
            *used += gw;
        }
    };

    let mut atoms = atoms.into_iter().peekable();
    let mut after_unit = false;
    while let Some(atom) = atoms.next() {
        let follows_unit = std::mem::replace(&mut after_unit, false);
        match atom {
            Atom::Word(word) => {
                let word_w: usize = word.iter().map(|(_, cw, _, _)| *cw).sum();
                // Glue pressed against a run rides its row when it fits there
                // and opens the next row whole otherwise: it never straddles
                // the row end cell by cell.
                if follows_unit {
                    if !cur.is_empty() && used + word_w > w {
                        flush(&mut rows, &mut cur);
                        used = 0;
                    }
                    if word_w <= w {
                        used += word_w;
                        cur.extend(word);
                    } else {
                        for g in word {
                            push(g, &mut used, &mut cur, &mut rows);
                        }
                    }
                    continue;
                }
                for g in word {
                    push(g, &mut used, &mut cur, &mut rows);
                }
            }
            Atom::Unit(unit) => {
                let unit_w: usize = unit.iter().map(|(_, cw, _, _)| *cw).sum();
                if unit_w > w {
                    if !cur.is_empty() {
                        flush(&mut rows, &mut cur);
                        used = 0;
                    }
                    for g in unit {
                        push(g, &mut used, &mut cur, &mut rows);
                    }
                    continue;
                }
                if !cur.is_empty() && used + unit_w > w {
                    flush(&mut rows, &mut cur);
                    used = 0;
                }
                used += unit_w;
                cur.extend(unit);
                after_unit = true;
            }
            Atom::Glue(glue) => {
                let glue_w: usize = glue.iter().map(|(_, cw, _, _)| *cw).sum();
                // The glue rides the word before it when it fits there; on a
                // row of its own it ends the row, so it never carries the word
                // after it. The break space it carries separates the two, and
                // drops when the glue opens the row itself.
                if !cur.is_empty() && used + glue_w <= w {
                    used += glue_w;
                    cur.extend(glue);
                    continue;
                }
                if !cur.is_empty() {
                    flush(&mut rows, &mut cur);
                }
                used = 0;
                let start = glue
                    .iter()
                    .position(|g| !is_break_space(&g.0))
                    .unwrap_or(glue.len());
                for g in glue.into_iter().skip(start) {
                    push(g, &mut used, &mut cur, &mut rows);
                }
                if !cur.is_empty() {
                    flush(&mut rows, &mut cur);
                }
                used = 0;
            }
            Atom::Space(space) => {
                let sp_w: usize = space.iter().map(|(_, cw, _, _)| *cw).sum();
                match atoms.peek() {
                    Some(Atom::Word(next) | Atom::Unit(next)) => {
                        let next_w: usize = next.iter().map(|(_, cw, _, _)| *cw).sum();
                        // A break at a row start leaves nothing for its run to
                        // separate: the row already begins with the next word.
                        if cur.is_empty() && !rows.is_empty() {
                            used = 0;
                        } else if used + sp_w + next_w <= w {
                            for g in space {
                                let gw = g.1;
                                cur.push(g);
                                used += gw;
                            }
                        } else {
                            if !cur.is_empty() {
                                flush(&mut rows, &mut cur);
                            }
                            used = 0;
                        }
                    }
                    // Trailing whitespace is not a break: a run that fits the
                    // row stays, and the rest straddles the row end and drops
                    // (it would draw a blank row). An all-whitespace line
                    // keeps the cell split.
                    _ => {
                        let all_ws = cur.is_empty() && rows.is_empty();
                        for g in space {
                            if all_ws {
                                push(g, &mut used, &mut cur, &mut rows);
                            } else {
                                let gw = g.1;
                                if used + gw <= w {
                                    cur.push(g);
                                    used += gw;
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if !cur.is_empty() {
        flush(&mut rows, &mut cur);
    }
    rows
}

/// The first and last grapheme of a word's marked run: punctuation pressed
/// against the run sits outside these bounds, and prose punctuation joining two
/// marked runs sits inside them, so the runs wrap as one.
fn unit_bounds(word: &[Flat]) -> Option<(usize, usize)> {
    let start = word.iter().position(|g| g.3.is_some())?;
    let end = word.iter().rposition(|g| g.3.is_some())? + 1;
    Some((start, end))
}

/// Rounded `ACCENT_2` border, uppercase italic dim title, base `BG` fill.
/// The title opens with the corner-adjacent border dash (`╭─ TITLE`), the
/// same chrome rule the panel family follows, and fits a `width`-cell modal
/// the way a panel title does.
fn modal_block(title: &str, width: u16) -> Block<'static> {
    let label = title_label(title, true, width);
    let text = label
        .strip_prefix(' ')
        .and_then(|label| label.strip_suffix(' '))
        .unwrap_or(&label)
        .to_string();
    let title_line = Line::from(vec![
        Span::styled("─", Style::default().fg(theme::accent_2_color())),
        Span::raw(" "),
        Span::styled(text, Style::default().fg(theme::text_dim_color()).italic()),
        Span::raw(" "),
    ]);
    Block::bordered()
        .border_set(border::ROUNDED)
        .border_style(Style::default().fg(theme::accent_2_color()))
        .title(title_line)
        .style(theme::base())
        .padding(Padding::new(2, 2, 1, 1))
}

/// The narrowest modal that draws `title` whole: the corners, the
/// corner-adjacent dash and the ` TITLE ` break.
fn modal_title_w(title: &str) -> u16 {
    line_cells(&Line::from(title_label(title, true, u16::MAX))) as u16 + 3
}

/// [`modal_block`] plus the contract's title-right meta slot, for a modal whose
/// contents are scoped to one named thing. The name keeps its own case (it is a
/// proper noun, not a structural label) and stays `TEXT_DIM` — it is data about
/// the modal, so it takes neither the title's italic nor any bold. The name
/// gives way, like a panel's meta slot, when it would leave no rule.
fn modal_block_with_meta(title: &str, meta: Option<&str>, width: u16) -> Block<'static> {
    let block = modal_block(title, width);
    match meta.filter(|meta| right_meta_fits(title, 0, meta, width)) {
        // The name closes with a border cell of its own (`… name ─╮`), the
        // border token matching the modal's orange border.
        Some(meta) => block.title(meta_line(
            meta,
            Style::default().fg(theme::accent_2_color()),
        )),
        None => block,
    }
}

fn draw_confirm(frame: &mut Frame<'_>, area: Rect, state: &ConfirmState) {
    let title = match state.on_confirm {
        // The one non-confirm modal: an in-use account can't be acted on.
        ConfirmAction::Acknowledge => "IN USE",
        _ => "CONFIRM",
    };

    // Destructive/global ops carry a DANGER cue on their confirm button.
    // `CaptureOverwrite` replaces an existing profile's credentials in
    // place — irreversible like the other destructive actions here. A bind
    // restart drains in-flight requests and bounces N live sessions' gateway,
    // the same blast radius `StopShunt` is marked destructive for.
    let destructive = matches!(
        state.on_confirm,
        ConfirmAction::Switch(_)
            | ConfirmAction::RotateAll
            | ConfirmAction::RotateOne(_)
            | ConfirmAction::DisableOne(_)
            | ConfirmAction::CaptureOverwrite(..)
            | ConfirmAction::AdoptDivergence(..)
            | ConfirmAction::BlankCredentials(_)
            | ConfirmAction::DeleteLiveSession(..)
            | ConfirmAction::AddAdminTable
            | ConfirmAction::StopShunt
            | ConfirmAction::RestartBind { .. }
            | ConfirmAction::RemoveEntry { .. }
            | ConfirmAction::RemoveToken { .. }
            | ConfirmAction::AddToken { .. }
            | ConfirmAction::RequireClientTokens
    );

    // `AddChainCandidate` names the candidate in its confirm button so the
    // operator sees the exact add they are agreeing to, not a generic label;
    // the shunt card's actions name their own verb too (adopt / move / add).
    let confirm_label = match &state.on_confirm {
        ConfirmAction::AddChainCandidate(name) => format!("add '{name}'"),
        ConfirmAction::AdoptConfig(_) => "adopt".to_string(),
        ConfirmAction::MoveStoresIn(_) => "move".to_string(),
        ConfirmAction::AddAdminKey | ConfirmAction::AddAdminTable => "add".to_string(),
        ConfirmAction::StartDaemon => "start".to_string(),
        ConfirmAction::StopShunt => "stop".to_string(),
        ConfirmAction::RestartBind { .. } => "restart".to_string(),
        ConfirmAction::RenameField { .. } => "rename".to_string(),
        ConfirmAction::RemoveEntry { .. } | ConfirmAction::RemoveToken { .. } => {
            "remove".to_string()
        }
        ConfirmAction::AddToken { .. } => "overwrite".to_string(),
        ConfirmAction::RequireClientTokens => "require".to_string(),
        _ => "confirm".to_string(),
    };

    let mut lines: Vec<BodyLine> =
        vec![Line::from(Span::styled(state.message.clone(), theme::body())).into()];
    // A detail may be several lines, and each is PROSE: split on the newlines
    // the caller wrote and leave the wrapping to the modal, which breaks
    // between words and drops the break's whitespace run (`chunk_line`). No
    // pre-wrap here: it would run before the modal measures its content and
    // shrink the measurement under its 60% cap. The newline split has to stay:
    // `chunk_line` sees one line at a time, so without it the hazard and the
    // fix would be one run of prose.
    if let Some(detail) = &state.detail {
        for line in detail.lines() {
            lines.push(prose::marked(line, theme::dim()).into());
        }
    }
    // An acknowledge-only notice has nothing to cancel — a single focused `close`.
    let buttons = if matches!(state.on_confirm, ConfirmAction::Acknowledge) {
        Line::from(modal_button(" close ", true))
    } else {
        choice_buttons(state.choice, "cancel", destructive, &confirm_label)
    };

    // The body scrolls (`↑`/`↓` one line, `PageUp`/`PageDown` one page) while
    // the buttons stay pinned — the env-collision review screen's shape, so a
    // short terminal can reach a confirm's detail tail without losing the
    // decision row.
    let d = draw_modal_scrolled(
        frame,
        area,
        title,
        lines,
        state.scroll.offset,
        None,
        ModalTail {
            extra: Some(ModalExtra::Buttons(buttons.alignment(Alignment::Right))),
            toast_rects: &[],
        },
    );
    state.scroll.max_scroll.set(d.max_scroll);
    state.scroll.viewport.set(d.viewport);
}

/// The loss warning a switch or quit raises over changed work: `WARNING`
/// title, lowercase body naming every screen holding the work and the question
/// its buttons answer, and the `go back · discard · save` (or two-button
/// `go back · discard`) group under the modals button rule.
fn draw_loss_warning(frame: &mut Frame<'_>, area: Rect, state: &LossWarningState) {
    // One line per sentence so a sentence never shares a row with the next.
    let lines: Vec<BodyLine> = state
        .body_lines()
        .into_iter()
        .map(|sentence| prose::marked(&sentence, theme::body()).into())
        .collect();

    let buttons = loss_warning_buttons(state);

    draw_modal_scrolled(
        frame,
        area,
        "WARNING",
        lines,
        0,
        None,
        ModalTail {
            extra: Some(ModalExtra::Buttons(buttons.alignment(Alignment::Right))),
            toast_rects: &[],
        },
    );
}

/// The loss warning's button row: `save` is a neutral inverse block (the
/// default focus), `discard` destructive (`DANGER` focused or not), `go back`
/// neutral. Every button carries its always-on insets so none shifts when the
/// focus moves.
fn loss_warning_buttons(state: &LossWarningState) -> Line<'static> {
    let mut spans = vec![
        modal_button(" go back ", state.focus == LossWarningButton::GoBack),
        Span::raw(" "),
        danger_button(" discard ", state.focus == LossWarningButton::Discard),
    ];
    if state.drop.saveable() {
        spans.push(Span::raw(" "));
        spans.push(modal_button(
            " save ",
            state.focus == LossWarningButton::Save,
        ));
    }
    Line::from(spans)
}

/// The `TRANSCRIPT CLEANUP` question: what went missing, the number clauth
/// put back, and what letting it go costs, over `keep <n>` (the default) and
/// the destructive `remove it`. Its body never scrolls, the loss warning's
/// shape. Until a drawn frame has shown this answer for half a second, with
/// the queue seen empty past that and the terminal focused, both buttons draw
/// faint, the limit-reset modal's unpressable-button shape; the first frame
/// drawn live still refuses a key read before the loop next finds the queue
/// empty.
fn draw_transcript_cleanup(
    frame: &mut Frame<'_>,
    area: Rect,
    form: &TranscriptCleanupForm,
    live: bool,
) {
    let lines = vec![
        Line::from(Span::styled(
            "cleanupPeriodDays is gone from ~/.claude/settings.json",
            theme::body(),
        )),
        Line::from(Span::styled(
            format!("clauth put {} back", form.days),
            theme::dim(),
        )),
        Line::from(Span::styled(
            "was removing it intentional? without it claude code deletes every transcript older than 30 days",
            theme::dim(),
        )),
    ];
    let keep = format!("keep {}", form.days);
    let buttons = if live {
        choice_buttons(form.on_remove, &keep, true, "remove it")
    } else {
        Line::from(vec![
            Span::styled(format!(" {keep} "), theme::faint()),
            Span::raw(" "),
            Span::styled(" remove it ", theme::faint()),
        ])
    };
    draw_modal_scrolled(
        frame,
        area,
        "TRANSCRIPT CLEANUP",
        BodyLine::all(lines),
        0,
        None,
        ModalTail {
            extra: Some(ModalExtra::Buttons(buttons.alignment(Alignment::Right))),
            toast_rects: &[],
        },
    );
}

/// The startup re-bind confirm: grouped account moves, one checkbox row per
/// account, and a `not now` / `apply` button pair. The view follows the cursor
/// and the render publishes each account row's line geometry for the page
/// keys, the same follow/paging shape the other choice menus use.
fn draw_rebind(frame: &mut Frame<'_>, area: Rect, form: &RebindForm) {
    let row_w = form
        .blocks
        .iter()
        .flat_map(|b| &b.rows)
        .map(|m| m.row.len())
        .max()
        .unwrap_or(0);
    let old_w = form
        .blocks
        .iter()
        .flat_map(|b| &b.rows)
        .map(|m| m.old_display().len())
        .max()
        .unwrap_or(0);

    let mut lines: Vec<Line<'_>> = vec![
        Line::from(Span::styled(
            "move accounts onto the new preset models?",
            theme::body(),
        )),
        Line::from(Span::styled(
            "these accounts are on a built-in preset's endpoint. rows that are empty or hold an id an earlier release shipped take the preset's current value; ids you set stay.",
            theme::dim(),
        )),
        Line::from(""),
    ];

    // The pre-chunk line index of each account row, in flat order, plus each
    // block's first line: the first account's focus reaches back to it so the
    // block's change set (and, for block 0, the confirm's message) stays on
    // screen when the cursor returns to it.
    let mut account_row_lines: Vec<usize> = Vec::new();
    let mut block_starts: Vec<usize> = Vec::new();
    let mut flat = 0usize;
    for (bi, block) in form.blocks.iter().enumerate() {
        block_starts.push(if bi == 0 { 0 } else { lines.len() });
        for m in &block.rows {
            lines.push(Line::from(Span::styled(
                format!(
                    "  {:<row_w$}  {:<old_w$}  → {}",
                    m.row,
                    m.old_display(),
                    m.new_display(),
                ),
                theme::dim(),
            )));
        }
        for (ai, account) in block.accounts.iter().enumerate() {
            account_row_lines.push(lines.len());
            let selected = flat == form.cursor;
            // Every span carries the tint, so the scroller pads the row to the
            // padding boundary.
            let tint = selected.then(theme::bg_hover);
            let arrow = if selected {
                Span::styled(
                    format!("{} ", theme::CARET),
                    with_bg(theme::accent().bold(), tint),
                )
            } else {
                Span::raw("  ")
            };
            let checkbox = if form.checked[bi][ai] {
                Span::styled(theme::CHECKBOX_ON, with_bg(theme::accent(), tint))
            } else {
                Span::styled(theme::CHECKBOX_OFF, with_bg(theme::dim(), tint))
            };
            let name_style = if selected {
                with_bg(theme::body().bold(), tint)
            } else {
                theme::dim()
            };
            lines.push(Line::from(vec![
                arrow,
                checkbox,
                Span::styled(" ", with_bg(Style::default(), tint)),
                Span::styled(account.clone(), name_style),
            ]));
            flat += 1;
        }
        lines.push(Line::from(""));
    }

    let buttons = Line::from(vec![
        modal_button(" not now ", !form.choice),
        Span::raw(" "),
        modal_button(" apply ", form.choice),
    ])
    .alignment(Alignment::Right);

    let focus = form.account_at(form.cursor).and_then(|(bi, ai)| {
        account_row_lines.get(form.cursor).map(|&line| {
            let start = if ai == 0 { block_starts[bi] } else { line };
            (start..line + 1, &form.scroll, FocusEnd::Tail)
        })
    });
    let d = draw_modal_scrolled(
        frame,
        area,
        "CONFIRM",
        BodyLine::all(lines),
        0,
        focus,
        ModalTail {
            extra: Some(ModalExtra::Buttons(buttons)),
            toast_rects: &[],
        },
    );
    form.viewport.set(d.viewport as usize);
    form.total.set(d.total);
    let starts: Vec<usize> = account_row_lines
        .iter()
        .map(|&line| d.line_starts[line])
        .collect();
    let block_ends: Vec<usize> = starts.iter().map(|start| start + 1).collect();
    form.starts.replace(starts);
    form.block_ends.replace(block_ends);
}

fn choice_buttons(
    choice: bool,
    cancel_label: &str,
    destructive_confirm: bool,
    confirm_label: &str,
) -> Line<'static> {
    let cancel = format!(" {cancel_label} ");
    let label = format!(" {confirm_label} ");
    Line::from(vec![
        modal_button(&cancel, !choice),
        Span::raw(" "),
        if destructive_confirm {
            danger_button(&label, choice)
        } else {
            modal_button(&label, choice)
        },
    ])
}

fn modal_button(label: &str, focused: bool) -> Span<'static> {
    if focused {
        Span::styled(
            label.to_string(),
            Style::default().fg(theme::bg()).bg(theme::text_color()),
        )
    } else {
        Span::styled(label.to_string(), theme::dim())
    }
}

/// The apply-preset confirm with a third button: the fields the preset leaves
/// unset are kept or cleared. Laid out like `draw_confirm`, the body
/// scrolling over pinned buttons.
fn draw_preset_apply(frame: &mut Frame<'_>, area: Rect, form: &PresetApplyForm) {
    let mut lines = vec![Line::from(Span::styled(
        form.message.clone(),
        theme::body(),
    ))];
    if !form.replaces.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("replaces {}.", form.replaces.join(", ")),
            theme::dim(),
        )));
    }
    lines.push(Line::from(Span::styled(
        format!("the preset leaves {} unset.", form.leaves.join(", ")),
        theme::dim(),
    )));
    // The full labels overflow a phone-width modal; the body above still
    // names what keep and clear act on.
    let (keep, clear) = if super::panes::narrow(area.width) {
        (" keep ", " clear ")
    } else {
        (" keep them ", " clear them ")
    };
    let buttons = Line::from(vec![
        modal_button(" cancel ", form.focus == PresetApplyButton::Cancel),
        Span::raw(" "),
        modal_button(keep, form.focus == PresetApplyButton::Keep),
        Span::raw(" "),
        danger_button(clear, form.focus == PresetApplyButton::Clear),
    ]);
    let d = draw_modal_scrolled(
        frame,
        area,
        "CONFIRM",
        BodyLine::all(lines),
        form.scroll.offset,
        None,
        ModalTail {
            extra: Some(ModalExtra::Buttons(buttons.alignment(Alignment::Right))),
            toast_rects: &[],
        },
    );
    form.scroll.max_scroll.set(d.max_scroll);
    form.scroll.viewport.set(d.viewport);
}

/// Destructive variant of `modal_button`: DANGER fg unfocused, inverse DANGER block
/// focused. Same bar-less house style as `modal_button` (no `▐`/`▌`).
pub(super) fn danger_button(label: &str, focused: bool) -> Span<'static> {
    if focused {
        Span::styled(
            label.to_string(),
            Style::default().fg(theme::bg()).bg(theme::danger_color()),
        )
    } else {
        Span::styled(label.to_string(), theme::danger())
    }
}

fn draw_divergence(frame: &mut Frame<'_>, area: Rect, form: &DivergenceForm) {
    let actions = form.actions();
    let cursor = form.cursor.min(actions.len() - 1);

    let mut lines: Vec<Line<'_>> = vec![Line::from(vec![
        Span::styled("the live login no longer matches ", theme::dim()),
        Span::styled(
            format!("'{}'", form.active),
            Style::default().fg(theme::accent_color()),
        ),
        Span::styled(".", theme::dim()),
    ])];
    if let Some(owner) = &form.sibling {
        lines.push(Line::from(vec![
            Span::styled("it is ", theme::dim()),
            Span::styled(
                format!("'{owner}'"),
                Style::default().fg(theme::accent_color()),
            ),
            Span::styled("'s login.", theme::dim()),
        ]));
    }
    lines.push(Line::from(""));

    for (i, action) in actions.iter().enumerate() {
        let selected = i == cursor;
        lines.push(option_line(
            selected,
            divergence_action_text(action, &form.active),
        ));
    }

    let first = lines.len() - actions.len();
    draw_modal_focused(
        frame,
        area,
        "DIVERGENCE",
        BodyLine::all(lines),
        first + cursor..first + cursor + 1,
        ModalFollow {
            saved: &form.scroll,
            viewport: &form.viewport,
            geometry: Some(ModalGeometry {
                base: first,
                count: actions.len(),
                starts: &form.starts,
                block_ends: &form.block_ends,
                total: &form.total,
            }),
        },
    );
}

/// The bare-item question: what to do with a macOS Keychain login no clauth
/// account saved before the held write replaces it, or with an item that could
/// not be read at all. Each choice is one pick row in the CLI prompt's columns
/// (key, name, what it does), the picked row's name promoted.
fn draw_bare_item(frame: &mut Frame<'_>, area: Rect, form: &BareItemForm) {
    let writer = form.writer;
    let choices = BareItemChoice::offered(&form.unplaced);
    let cursor = form.cursor.min(choices.len() - 1);
    let name_w = choices
        .iter()
        .map(|choice| choice.label().len())
        .max()
        .unwrap_or(0);
    let mut lines: Vec<Line<'static>> = vec![
        Line::from(Span::styled(form.unplaced.question(), theme::body())),
        Line::from(""),
    ];
    let first = lines.len();
    for (i, choice) in choices.iter().enumerate() {
        let selected = i == cursor;
        let tint = selected.then(theme::bg_hover);
        let caret = if selected {
            Span::styled("\u{276f} ", with_bg(theme::accent().bold(), tint))
        } else {
            Span::raw("  ")
        };
        lines.push(Line::from(vec![
            caret,
            Span::styled(
                choice.key().to_string(),
                with_bg(theme::accent().bold(), tint),
            ),
            Span::styled("  ", with_bg(theme::body(), tint)),
            Span::styled(
                format!("{:<name_w$}", choice.label()),
                with_bg(bold_when(theme::body(), selected), tint),
            ),
            Span::styled("  ", with_bg(theme::body(), tint)),
            Span::styled(
                choice.description(writer, &form.unplaced),
                with_bg(theme::dim(), tint),
            ),
        ]));
    }
    // The unread item's tip speaks to a terminal command, not to this modal.
    if let Some(tip) = form.unplaced.tip().filter(|_| form.unplaced.offers_save()) {
        lines.push(Line::from(Span::styled(format!("  {tip}"), theme::dim())));
    }
    draw_modal_focused(
        frame,
        area,
        "KEYCHAIN LOGIN",
        BodyLine::all(lines),
        first + cursor..first + cursor + 1,
        ModalFollow {
            saved: &form.scroll,
            viewport: &form.viewport,
            geometry: Some(ModalGeometry {
                base: first,
                count: choices.len(),
                starts: &form.starts,
                block_ends: &form.block_ends,
                total: &form.total,
            }),
        },
    );
}

/// Which of the two profiles cached with the login's account a bare-item
/// `save` puts it into: one pick row per profile, the CLI prompt's question.
fn draw_bare_item_owner(frame: &mut Frame<'_>, area: Rect, form: &BareItemOwnerForm) {
    let cursor = form.cursor.min(form.owners.len() - 1);
    let mut lines: Vec<Line<'static>> = vec![
        Line::from(Span::styled("save it into which profile?", theme::dim())),
        Line::from(""),
    ];
    let first = lines.len();
    for (i, owner) in form.owners.iter().enumerate() {
        lines.push(option_line(i == cursor, owner.to_string()));
    }
    draw_modal_focused(
        frame,
        area,
        "SAVE LOGIN",
        BodyLine::all(lines),
        first + cursor..first + cursor + 1,
        ModalFollow {
            saved: &form.scroll,
            viewport: &form.viewport,
            geometry: Some(ModalGeometry {
                base: first,
                count: form.owners.len(),
                starts: &form.starts,
                block_ends: &form.block_ends,
                total: &form.total,
            }),
        },
    );
}

/// A capture whose login looks like `owner`'s account: the question, why it
/// is asked, then one pick row per choice. The owner's name is colored, never
/// quoted.
fn draw_capture_owner(frame: &mut Frame<'_>, area: Rect, form: &CaptureOwnerForm) {
    let choices = CaptureOwnerChoice::ALL;
    let cursor = form.cursor.min(choices.len() - 1);
    let owner = form.owner.as_str();
    let name = |base: Style| Span::styled(owner.to_string(), base.fg(theme::accent_color()));
    let mut lines: Vec<Line<'static>> = vec![
        Line::from(vec![
            Span::styled("this login looks like ", theme::body()),
            name(theme::body()),
            Span::styled("'s account", theme::body()),
        ]),
        Line::from(vec![
            Span::styled("claude code last signed in as ", theme::dim()),
            name(theme::dim()),
            Span::styled(", and this token is newer than the one ", theme::dim()),
            name(theme::dim()),
            Span::styled(" holds", theme::dim()),
        ]),
        Line::from(""),
    ];
    let first = lines.len();
    for (i, choice) in choices.iter().enumerate() {
        let selected = i == cursor;
        let mut row = option_line(
            selected,
            match choice {
                CaptureOwnerChoice::SaveInto => "save into ",
                CaptureOwnerChoice::CaptureNew => "capture as a new account",
                CaptureOwnerChoice::Cancel => "cancel",
            }
            .to_string(),
        );
        if *choice == CaptureOwnerChoice::SaveInto {
            row.spans.push(Span::styled(
                owner.to_string(),
                with_bg(
                    bold_when(theme::body().fg(theme::accent_color()), selected),
                    selected.then(theme::bg_hover),
                ),
            ));
        }
        lines.push(row);
    }
    draw_modal_focused(
        frame,
        area,
        "SAVE LOGIN",
        BodyLine::all(lines),
        first + cursor..first + cursor + 1,
        ModalFollow {
            saved: &form.scroll,
            viewport: &form.viewport,
            geometry: Some(ModalGeometry {
                base: first,
                count: choices.len(),
                starts: &form.starts,
                block_ends: &form.block_ends,
                total: &form.total,
            }),
        },
    );
}

fn divergence_action_text(action: &DivergenceAction, active: &str) -> String {
    match action {
        DivergenceAction::SwitchToOwner(owner) => {
            format!("switch to '{owner}' (this login is its account)")
        }
        DivergenceAction::Choice(DivergenceChoice::Overwrite) => {
            format!("overwrite '{active}' with this login")
        }
        DivergenceAction::Choice(DivergenceChoice::NewProfile) => {
            "save this login to another account…".to_string()
        }
        DivergenceAction::Choice(DivergenceChoice::Discard) => {
            format!("discard this login and restore '{active}'")
        }
    }
}

/// Arrow-selected menu row shared by every pick-one modal and the `+ new`
/// rows, the action-menu row look: `❯ ` in ACCENT + bold and the label in
/// `rest` + bold, both on a `BG_HOVER` tint, when selected; an unselected row
/// is `rest`, not bold, on no tint. The scrolled-modal draw pads the tint to
/// the modal's full content width.
fn pick_row(selected: bool, label: String, rest: Style) -> Line<'static> {
    let tint = selected.then(theme::bg_hover);
    let arrow = if selected {
        Span::styled("\u{276f} ", with_bg(theme::accent().bold(), tint))
    } else {
        Span::raw("  ")
    };
    let style = if selected {
        with_bg(rest.bold(), tint)
    } else {
        rest
    };
    Line::from(vec![arrow, Span::styled(label, style)])
}

fn option_line(selected: bool, label: String) -> Line<'static> {
    pick_row(selected, label, theme::body())
}

fn draw_divergence_target(frame: &mut Frame<'_>, area: Rect, form: &DivergenceTargetForm) {
    let cursor = form.cursor.min(form.targets.len());

    let mut lines: Vec<Line<'_>> = vec![
        Line::from(Span::styled("where to save the login?", theme::dim())),
        Line::from(""),
        new_row(cursor == 0, "+ new account"),
    ];
    for (i, name) in form.targets.iter().enumerate() {
        lines.push(option_line(cursor == i + 1, format!("overwrite '{name}'")));
    }

    draw_modal_focused(
        frame,
        area,
        "SAVE LOGIN",
        BodyLine::all(lines),
        cursor + 2..cursor + 3,
        ModalFollow {
            saved: &form.scroll,
            viewport: &form.viewport,
            geometry: Some(ModalGeometry {
                base: 2,
                count: form.targets.len() + 1,
                starts: &form.starts,
                block_ends: &form.block_ends,
                total: &form.total,
            }),
        },
    );
}

fn draw_token_picker(frame: &mut Frame<'_>, area: Rect, form: &TokenPickerForm) {
    // Row 0 is `+ new profile`; the profiles sit below it, one row each.
    let cursor = form.cursor.min(form.targets.len());

    let mut lines: Vec<Line<'_>> = vec![
        Line::from(Span::styled("which profile sends it?", theme::dim())),
        Line::from(""),
        new_row(cursor == 0, "+ new profile"),
    ];
    for (i, (name, has_token)) in form.targets.iter().enumerate() {
        lines.push(token_picker_row(cursor == i + 1, name, *has_token));
    }

    draw_modal_focused(
        frame,
        area,
        "ADD TOKEN",
        BodyLine::all(lines),
        cursor + 2..cursor + 3,
        ModalFollow {
            saved: &form.scroll,
            viewport: &form.viewport,
            geometry: Some(ModalGeometry {
                base: 2,
                count: form.targets.len() + 1,
                starts: &form.starts,
                block_ends: &form.block_ends,
                total: &form.total,
            }),
        },
    );
}

/// The pickers' first-class `+ new` row: `ACCENT` at rest, `ACCENT + bold`
/// while selected (the `+ new` row's color is its identity), with the
/// action-menu tint when selected.
fn new_row(selected: bool, label: &str) -> Line<'static> {
    pick_row(selected, label.to_string(), theme::accent())
}

/// One profile row of the token picker: the shared `option_line` shape (the
/// Divergence/target-picker row), plus a dim `  has a token` suffix for a
/// profile already holding one. The suffix keeps `TEXT_DIM` but rides the
/// selected row's tint.
fn token_picker_row(selected: bool, name: &str, has_token: bool) -> Line<'static> {
    let mut line = option_line(selected, name.to_string());
    if has_token {
        let style = with_bg(theme::dim(), selected.then(theme::bg_hover));
        line.push_span(Span::styled("  has a token", style));
    }
    line
}

fn draw_env_collision(frame: &mut Frame<'_>, area: Rect, form: &EnvCollisionForm) {
    if form.reviewing_overwrite {
        let (_, consequence) = env_collision_option_text(EnvCollisionChoice::Overwrite, form);
        let lines = vec![
            Line::from(Span::styled(
                format!("add '{}' to '{}' ?", form.key, form.profile),
                theme::body(),
            )),
            Line::from(""),
            Line::from(Span::styled(consequence, theme::dim())),
        ];
        // Ratatui has no button-group widget; keep the decision outside the scrolling prose.
        let d = draw_modal_scrolled(
            frame,
            area,
            "CONFIRM",
            BodyLine::all(lines),
            form.scroll.get().min(u16::MAX as usize) as u16,
            None,
            ModalTail {
                extra: Some(ModalExtra::Buttons(
                    choice_buttons(form.confirm_overwrite, "cancel", true, "add")
                        .alignment(Alignment::Right),
                )),
                toast_rects: &[],
            },
        );
        form.max_scroll.set(d.max_scroll);
        form.viewport.set(d.viewport as usize);
        return;
    }
    let options = EnvCollisionForm::options();
    let cursor = form.cursor.min(options.len() - 1);

    let mut lines: Vec<Line<'_>> = vec![
        Line::from(vec![
            Span::styled(
                format!("'{}'", form.key),
                Style::default().fg(theme::accent_color()),
            ),
            Span::styled(" is already used by ", theme::dim()),
            Span::styled(form.reason.clone(), theme::body()),
            Span::styled(".", theme::dim()),
        ]),
        Line::from(""),
    ];

    for (i, option) in options.iter().enumerate() {
        let selected = i == cursor;
        let (label, detail) = env_collision_option_text(*option, form);
        lines.push(option_line(selected, label));
        // The detail line is part of the selected option's block: it keeps
        // TEXT_DIM but rides the same tint, so a wrapped option tints every
        // line of its block.
        let tint = selected.then(theme::bg_hover);
        lines.push(Line::from(vec![
            Span::styled("    ", with_bg(Style::default(), tint)),
            Span::styled(detail, with_bg(theme::dim(), tint)),
        ]));
    }

    // Drawn cells: `lines[0]` carries the user-typed key, so a fold-class
    // key sizes the modal by what it draws.
    let content_w = lines
        .iter()
        .map(|line| line_cells(&normalize_tabs(line)))
        .max()
        .unwrap_or(0) as u16;
    let width = (content_w + 6)
        .max("KEY IN USE".len() as u16 + 4)
        .min(modal_width_cap(area.width));
    let inner_w = width.saturating_sub(6).max(1) as usize;
    let viewport = area.height.saturating_sub(8) as usize;
    let selected_rows = lines[2..4]
        .iter()
        .map(|line| chunk_line(line.clone(), inner_w).len())
        .sum::<usize>();
    form.overwrite_needs_review
        .set(selected_rows > viewport && cursor == 0);
    draw_modal_focused(
        frame,
        area,
        "KEY IN USE",
        BodyLine::all(lines),
        2 + cursor * 2..4 + cursor * 2,
        ModalFollow {
            saved: &form.scroll,
            viewport: &form.viewport,
            geometry: None,
        },
    );
}

fn env_collision_option_text(
    choice: EnvCollisionChoice,
    form: &EnvCollisionForm,
) -> (String, String) {
    match choice {
        EnvCollisionChoice::Overwrite => (
            "add the custom field anyway".to_string(),
            format!("this account's value overrides {}", form.reason),
        ),
        EnvCollisionChoice::KeepExisting => (
            "keep the existing value".to_string(),
            if form.existing_idx.is_some() {
                "jump to the existing custom field".to_string()
            } else {
                "leave it untouched; don't add the field".to_string()
            },
        ),
        EnvCollisionChoice::Cancel => ("cancel".to_string(), "back out, no change".to_string()),
    }
}

fn draw_capture_name(frame: &mut Frame<'_>, area: Rect, input: &InputState, toast_rects: &[Rect]) {
    draw_name_field(
        frame,
        area,
        "CAPTURE",
        "stores the live ~/.claude/.credentials.json under this account.",
        input,
        toast_rects,
    );
}

/// The Setup menu's shared name prompt, the capture prompt's shape.
fn draw_name_prompt(
    frame: &mut Frame<'_>,
    area: Rect,
    form: &NamePromptForm,
    toast_rects: &[Rect],
) {
    draw_name_field(
        frame,
        area,
        form.action.title(),
        &form.action.blurb(),
        &form.input,
        toast_rects,
    );
}

/// A blurb, a blank line, then the `name` field, whose caret
/// [`draw_modal_scrolled`] places on whichever row the field lands on once the
/// blurb wraps.
fn draw_name_field(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    blurb: &str,
    input: &InputState,
    toast_rects: &[Rect],
) {
    let lines = vec![
        Line::from(Span::styled(blurb.to_string(), theme::dim())),
        Line::from(""),
        labelled_input("name", input, true),
    ];
    let field = ModalExtra::Field {
        at: 2,
        label: "name",
        input,
    };
    // The field row is the body's tail: on a terminal too short for the wrapped
    // blurb the follow keeps that row on screen, so the typed name and its
    // caret draw — the login modal's focus follow, at the name prompt.
    let saved = std::cell::Cell::new(0usize);
    draw_modal_scrolled(
        frame,
        area,
        title,
        BodyLine::all(lines),
        0,
        Some((2..3, &saved, FocusEnd::Head)),
        ModalTail {
            extra: Some(field),
            toast_rects,
        },
    );
}

/// The widest reset label the pick list shows before it cuts with `…`.
const RESET_LABEL_CELLS: usize = 44;

/// `USE A LIMIT RESET`: the account and its count, one pick row per reset,
/// the focused reset's static key/value rows, then the spend's state — a
/// spinner while it runs, its refusal (or a fresh record's pin on another
/// reset) in the error colour — over `cancel` and `use reset`, the latter
/// faint while it cannot be pressed.
fn draw_limit_reset(
    frame: &mut Frame<'_>,
    area: Rect,
    form: &super::super::app::LimitResetForm,
    tick: u64,
) {
    use super::super::app::LimitResetPhase;
    let mut lines: Vec<Line<'static>> = vec![
        Line::from(Span::styled(
            format!("{} · {}", form.name, form.available),
            theme::body(),
        )),
        Line::from(""),
    ];
    let cursor = form.cursor.min(form.resets.len().saturating_sub(1));
    for (i, reset) in form.resets.iter().enumerate() {
        lines.push(option_line(
            i == cursor,
            truncate(&reset.label, RESET_LABEL_CELLS),
        ));
    }
    if let Some(reset) = form.focused() {
        lines.push(Line::from(""));
        for (key, value) in &reset.rows {
            lines.push(Line::from(vec![
                Span::styled(format!("{key:<10}"), theme::label()),
                Span::styled(value.clone(), theme::body()),
            ]));
        }
    }
    let state = match &form.phase {
        LimitResetPhase::Spending => Some(Line::from(Span::styled(
            format!("{} using the reset", spinner_frame(tick)),
            theme::accent(),
        ))),
        LimitResetPhase::Refused(line) => {
            Some(Line::from(Span::styled(line.clone(), theme::danger())))
        }
        LimitResetPhase::Idle => form
            .pinned_refusal()
            .map(|line| Line::from(Span::styled(line.to_string(), theme::danger()))),
    };
    if let Some(state) = state {
        lines.push(Line::from(""));
        lines.push(state);
    }
    let use_label = " use reset ";
    let use_button = if form.can_use() {
        modal_button(use_label, form.on_use)
    } else {
        Span::styled(use_label, theme::faint())
    };
    let buttons = Line::from(vec![
        modal_button(" cancel ", !form.on_use),
        Span::raw(" "),
        use_button,
    ]);
    let d = draw_modal_scrolled(
        frame,
        area,
        "USE A LIMIT RESET",
        BodyLine::all(lines),
        0,
        Some((2 + cursor..3 + cursor, &form.scroll, FocusEnd::Head)),
        ModalTail {
            extra: Some(ModalExtra::Buttons(buttons.alignment(Alignment::Right))),
            toast_rects: &[],
        },
    );
    form.max_scroll.set(d.max_scroll);
}

/// `apply preset` picker. Built-ins lead the list and carry a dim `built-in`
/// tail so the two groups read apart without a second rule.
fn draw_preset_picker(frame: &mut Frame<'_>, area: Rect, form: &PresetPickerForm) {
    let last = form.presets.len().saturating_sub(1);
    let cursor = form.cursor.min(last);

    let mut lines: Vec<Line<'_>> = vec![
        Line::from(Span::styled(
            format!("sets the base url and models on {}.", form.target),
            theme::dim(),
        )),
        Line::from(""),
    ];
    for (i, preset) in form.presets.iter().enumerate() {
        let selected = i == cursor;
        let mut line = option_line(selected, preset.name.clone());
        if preset.builtin {
            let style = with_bg(theme::dim(), selected.then(theme::bg_hover));
            line.push_span(Span::styled("  built-in", style));
        }
        lines.push(line);
    }
    // `d` reaches nothing else from here, so the picker has to teach it.
    lines.push(Line::from(""));
    lines.push(Line::from(prose::spans(
        concat!(key_lit!("d"), " deletes a saved preset"),
        theme::dim(),
    )));

    draw_modal_focused(
        frame,
        area,
        "PRESET",
        BodyLine::all(lines),
        2 + cursor..3 + cursor,
        ModalFollow {
            saved: &form.scroll,
            viewport: &form.viewport,
            geometry: Some(ModalGeometry {
                base: 2,
                count: form.presets.len(),
                starts: &form.starts,
                block_ends: &form.block_ends,
                total: &form.total,
            }),
        },
    );
}

/// The Usage help-modal rows, derived from the same per-row predicate set the
/// footer's hints use ([`super::footer::usage_key_facts`]), so the help never
/// promises a key the shown row ignores: `n` on claude rows only, `r` where a
/// re-read exists, `↵` on any item row, `↑ ↓` while the detail has somewhere
/// to scroll or the list a second row to walk to.
fn usage_help_rows(app: &App) -> Vec<(&'static str, &'static str)> {
    use super::footer::{UsageRefresh, usage_key_facts};
    let facts = usage_key_facts(app);
    let mut rows = Vec::new();
    if facts.arrows {
        rows.push((
            "\u{2191} \u{2193}",
            if facts.detail {
                "scroll account detail"
            } else {
                "pick account to inspect"
            },
        ));
    }
    if facts.detail {
        rows.extend([
            ("esc", "return to account selector"),
            ("\u{2190}", "return to account selector"),
        ]);
    }
    if facts.enter {
        rows.push(("\u{21b5}", "open account detail"));
    }
    match facts.r {
        Some(UsageRefresh::RefreshAccount) => rows.push(("r", "refresh account")),
        Some(UsageRefresh::ReReadPool) => rows.push(("r", "re-read the pool listing")),
        None => {}
    }
    if facts.n {
        rows.push(("n", "edit the account's note"));
    }
    rows.extend([("e", "toggle estimates"), ("p", "toggle pace marker")]);
    rows
}

/// The Tokens rows: the dashboard lists its card walk only while it has laid
/// out its cards, and its `↵` names what it does there (the cause of a failed
/// read, else the breakdown while a model exists), a model detail
/// offers `↑ ↓` only while it has somewhere to scroll, and the model list
/// past one model.
fn token_help_rows(app: &App) -> Vec<(&'static str, &'static str)> {
    let mut rows = Vec::new();
    match app.token_view {
        TokenView::Dashboard => {
            if dash_walks(app) {
                rows.extend([
                    ("\u{2191} \u{2193}", "move between cards"),
                    ("pgup/pgdn", "move a page of cards"),
                ]);
            }
            if app.tokens_failed {
                rows.push(("\u{21b5}", "show why"));
            } else if token_model_count(app) > 0 {
                rows.push(("\u{21b5}", "open per-model breakdown"));
            }
        }
        TokenView::Models if app.model_detail_focus == StatusFocus::Detail => {
            if detail_scrolls(app) {
                rows.push(("\u{2191} \u{2193}", "scroll model detail"));
            }
            rows.extend([
                ("esc", "return to model selector"),
                ("\u{2190}", "return to model selector"),
            ]);
        }
        TokenView::Models => {
            let len = token_model_count(app);
            if walk_moves(len) {
                rows.push(("\u{2191} \u{2193}", "pick model"));
            }
            if len > 0 {
                rows.push(("\u{21b5}", "open model detail"));
            }
            rows.push(("esc", "back to dashboard"));
        }
    }
    if app.wrapped_window().is_some() {
        rows.push(("w", "open in context, the yearly recap"));
    }
    rows.extend([
        ("c", "count cache in token figures"),
        (
            "t",
            "cycle period \u{b7} lifetime / daily / weekly / monthly",
        ),
        ("r", "reload on-disk stats"),
    ]);
    rows
}

/// The Setup rows for the focused pane. The account list lists its own keys;
/// a card names the focused row's `↵` in the footer's own word, lists `space`
/// and `+ / -` only while the focused row takes them, and lists the other
/// row-scoped keys while the card holds a row they act on.
fn setup_help_rows(app: &App) -> Vec<(&'static str, &'static str)> {
    const WALK: (&str, &str) = ("\u{2191} \u{2193}", "move between rows");
    const MENU: (&str, &str) = (
        "a",
        "duplicate the account \u{b7} save it as a preset \u{b7} apply one",
    );
    let mut rows = Vec::new();
    if app.config_focus == ConfigFocus::Profiles {
        if walk_moves(app.setup_items().len() + 1) {
            rows.push(WALK);
        }
        rows.push(("\u{21b5}", "open the focused account"));
        if action_menu_opens(app) {
            rows.push(MENU);
        }
        return rows;
    }
    let selection = app.setup_selection();
    let card: Vec<ConfigRow> = match selection {
        SetupSelection::Item(MainItemKind::Profile(_)) | SetupSelection::New => config_rows(app),
        SetupSelection::Item(MainItemKind::Codex(_) | MainItemKind::Shunt(..)) => Vec::new(),
    };
    if walk_moves(setup_card_row_count(app)) {
        rows.push(WALK);
    }
    if let Some((_, verb)) = super::footer::setup_card_hints(app)
        .into_iter()
        .find(|(key, _)| matches!(*key, "↵" | "space/↵"))
    {
        rows.push(("\u{21b5}", verb));
    }
    if card
        .iter()
        .any(|&row| row.is_text() && !minted_key_row(app, row))
    {
        rows.push((
            "\u{21b5} on a field",
            concat!("edit inline; ", key_lit!("\u{21b5}"), " again saves"),
        ));
    }
    // `space` and `+` / `-` act on the focused row alone, through the same
    // guards the card's key handler and its step functions check; the joined
    // `+ / -` stays while either direction moves the value.
    let focused = card.get(app.config_action_cursor).copied();
    if focused.is_some_and(ConfigRow::is_state_control) {
        rows.push(("space", "change the focused setting"));
    }
    if focused
        .is_some_and(|row| config_step_lands(app, row, true) || config_step_lands(app, row, false))
    {
        rows.push(("+ / -", "step the focused number"));
    }
    if card
        .iter()
        .any(|row| matches!(row, ConfigRow::EnvAdd | ConfigRow::EnvEntry(_)))
    {
        rows.push((
            "env",
            concat!("+ add env · ", key_lit!("\u{21b5}"), " edits a value"),
        ));
    }
    if action_menu_opens(app) {
        rows.push(MENU);
    }
    if card.contains(&ConfigRow::Disabled) && super::footer::setup_disable_verb(app).is_some() {
        rows.push((
            "disable / enable",
            concat!(
                key_lit!("\u{21b5}"),
                " arms disable, again confirms \u{b7} enable is one press \u{b7} inert while active or a live session is open",
            ),
        ));
    }
    if card.contains(&ConfigRow::Delete)
        || matches!(selection, SetupSelection::Item(MainItemKind::Codex(_)))
    {
        rows.push((
            "delete",
            concat!(key_lit!("\u{21b5}"), " once to arm, again to confirm"),
        ));
    }
    rows.push(("esc", "stop editing / back to account list"));
    rows
}

/// The Config rows for the focused row: `↵` types a value on the three typed
/// rows and mirrors `space` elsewhere, and a row another setting makes inert
/// takes neither.
fn config_help_rows(app: &App) -> Vec<(&'static str, &'static str)> {
    const SPACE: (&str, &str) = ("space", "cycle the focused setting");
    let mut rows = Vec::new();
    if walk_moves(GLOBAL_CONFIG_ROWS.len()) {
        rows.push(("\u{2191} \u{2193}", "move between settings"));
    }
    match GLOBAL_CONFIG_ROWS.get(app.global_config_cursor).copied() {
        Some(
            GlobalConfigRow::RefreshInterval
            | GlobalConfigRow::ContextNudge
            | GlobalConfigRow::WeeklyThreshold,
        ) => rows.extend([SPACE, ("\u{21b5}", "type a value")]),
        Some(row) if global_config_row_live(app, row) => {
            rows.extend([SPACE, ("\u{21b5}", concat!("same as ", key_lit!("space")))]);
        }
        Some(_) | None => {}
    }
    rows
}

/// The Status rows for the focused pane: the list names its walk and its
/// open while it holds incidents; a timeline offers `↑ ↓` only while it has
/// somewhere to scroll.
fn status_help_rows(app: &App) -> Vec<(&'static str, &'static str)> {
    const REFRESH: (&str, &str) = ("r", "refresh the feed");
    let len = app.status.incidents.len();
    let mut rows = Vec::new();
    match app.status.focus {
        StatusFocus::List => {
            if walk_moves(len) {
                rows.push(("\u{2191} \u{2193}", "pick incident"));
            }
            if len > 0 {
                rows.push(("\u{21b5}", "open incident timeline"));
            }
            rows.push(REFRESH);
        }
        StatusFocus::Detail => {
            if detail_scrolls(app) {
                rows.push(("\u{2191} \u{2193}", "scroll the timeline"));
            }
            rows.extend([REFRESH, ("esc", "back to the list")]);
        }
    }
    rows
}

/// The Services rows for the focused pane. The list lists its walk, its
/// descend and `f` on the row under the cursor; a detail lists the keys its
/// footer offers there, which each derive from their handler's own gate, in
/// the sense the footer gives them (`↑ ↓` scrolls a detail that only
/// scrolls), plus the page row its scroll bound gates, which a scroll-only
/// detail's footer leaves out, and names an `esc` that folds a shunt row
/// `go back`.
fn services_help_rows(app: &App) -> Vec<(&'static str, &'static str)> {
    const ARROWS: (&str, &str) = ("\u{2191} \u{2193}", "move between rows");
    const ENTER: (&str, &str) = ("\u{21b5}", "open or act on the focused row");
    let mut rows = Vec::new();
    match app.services.focus {
        ServicesFocus::List => {
            let len = app.services.row_count();
            if walk_moves(len) {
                rows.extend([ARROWS, ("pgup/pgdn", "move a page")]);
            }
            if len > 0 && app.services.enter_descends() {
                rows.push(ENTER);
            }
        }
        ServicesFocus::Detail => {
            let hints = super::footer::services_hints(app);
            let offers = |key: &str| hints.iter().any(|(k, _)| *k == key);
            let label = app.services.selected_check().map(|c| c.label);
            // The arrows row takes the footer's own `↑↓` sense: a detail that
            // only scrolls names the scroll, a walk names the row move.
            if let Some((_, word)) = hints.iter().find(|(k, _)| *k == "↑↓") {
                rows.push(if *word == "scroll" {
                    ("\u{2191} \u{2193}", "scroll")
                } else {
                    ARROWS
                });
            }
            if label == Some("delegates") {
                if app.services.delegates_selection_moves() {
                    rows.push(("pgup/pgdn", "move a page"));
                }
            } else if detail_scrolls(app) {
                rows.push(("pgup/pgdn", "scroll a page"));
            }
            if offers("↵") || offers("space/↵") {
                rows.push(ENTER);
            }
            if label == Some("shunt") {
                // The footer's own predicate, in the help's words: `space`
                // acts on the `enabled` toggle, an entry, or a cycle field,
                // and nowhere else on the card.
                let row = match super::footer::shunt_space(app) {
                    Some(super::footer::ShuntSpaceAction::ToggleEnabled) => {
                        Some(("space", "toggle enabled"))
                    }
                    Some(super::footer::ShuntSpaceAction::ExpandEntry) => {
                        Some(("space", "expand the entry"))
                    }
                    Some(super::footer::ShuntSpaceAction::CollapseEntry) => {
                        Some(("space", "collapse the entry"))
                    }
                    Some(super::footer::ShuntSpaceAction::CycleField) => {
                        Some(("space", "cycle the field"))
                    }
                    None => None,
                };
                if let Some(row) = row {
                    rows.push(row);
                }
            }
            if label == Some("herdr") && herdr_space_acts(app) {
                rows.push(("space", "activate the focused herdr option"));
            }
            if offers("+") || offers("-") {
                rows.push(("+ / -", "step the tag refresh"));
            }
        }
    }
    if app.services.f_moves() && services_fix_keys_act(app) {
        rows.push(("f", "next fix"));
    }
    rows.push(("r", "re-run all checks"));
    if app.services.focus == ServicesFocus::Detail {
        rows.push(if shunt_esc_folds(app) {
            ("esc", "go back")
        } else {
            ("esc", "back to the list · close the editor")
        });
    }
    rows
}

/// The Fallback rows for the focused pane. The chain lists its walk, its
/// reorder and its descend while each acts; a member card lists `↵`, `space`
/// and `+ / -` only while the focused row takes them, and its other
/// row-scoped keys while [`fallback_row_acts`] holds for their row.
fn fallback_help_rows(app: &App) -> Vec<(&'static str, &'static str)> {
    const WALK: (&str, &str) = ("\u{2191} \u{2193}", "move between rows");
    const ENTER: (&str, &str) = ("\u{21b5}", "open or change the focused row");
    let mut rows = Vec::new();
    if app.fallback_focus == FallbackFocus::Chain {
        if walk_moves(chain_items(app).len()) {
            rows.push(WALK);
        }
        if chain_reorder_moves(app) {
            rows.push(("shift \u{2191} \u{2193}", "reorder to set priority"));
        }
        if chain_enter_acts(app) {
            rows.push(ENTER);
        }
        return rows;
    }
    if matches!(
        fallback_hint(app),
        FallbackHint::Empty | FallbackHint::DetailAdd
    ) {
        // The `+ add` picker walks the accounts that can still join.
        let candidates = chain_candidates(app).len();
        if walk_moves(candidates) {
            rows.push(WALK);
        }
        // `↵` adds the focused candidate: the footer's own word there.
        if candidates > 0 {
            rows.push(("\u{21b5}", "add"));
        }
    } else {
        let acts = |row| fallback_row_acts(app, row);
        if walk_moves(FALLBACK_ROWS.len()) {
            rows.push(WALK);
        }
        // `↵`, `space` and `+` / `-` act on the focused row alone, through
        // the predicates the card's key handler reads (its cursor clamped
        // alike). `space` on a state control runs the row as `↵` does, bar
        // `preferred days`, whose `space` steps its presets (its own row
        // below).
        let focused = FALLBACK_ROWS
            .get(app.fallback_detail_cursor.min(FALLBACK_ROWS.len() - 1))
            .copied();
        if focused.is_some_and(acts) {
            rows.push(ENTER);
        }
        if focused.is_some_and(|row| {
            row.is_state_control() && row != FallbackRow::PreferredDays && acts(row)
        }) {
            rows.push(("space", "change the focused setting"));
        }
        if focused.is_some_and(|row| fallback_row_steps(app, row)) {
            rows.push(("+ / -", "step the focused number"));
        }
        if acts(FallbackRow::Threshold) {
            rows.push((
                "\u{21b5} on rotate at",
                concat!("type a value, ", key_lit!("\u{21b5}"), " saves"),
            ));
        }
        if acts(FallbackRow::WeeklyAt) {
            rows.push(("\u{21b5} on weekly at", "type a %, empty clears"));
        }
        if acts(FallbackRow::PreferredDays) {
            rows.extend([
                (
                    "space on preferred days",
                    "step never / weekdays / weekends / every day",
                ),
                (
                    "\u{21b5} on preferred days",
                    concat!(
                        "pick days: ",
                        key_lit!("\u{2190} \u{2192}"),
                        " walk \u{00b7} ",
                        key_lit!("space"),
                        " toggles and saves \u{00b7} ",
                        key_lit!("\u{21b5} esc q"),
                        " leave \u{00b7} ",
                        key_lit!("\u{2191} \u{2193}"),
                        " leave and move",
                    ),
                ),
            ]);
        }
    }
    rows.push(("esc", "back / cancel edit"));
    rows
}

/// The Overview rows: each row key while it acts on the row under the cursor,
/// and the harness filter, which acts on any roster.
fn overview_help_rows(app: &App) -> Vec<(&'static str, &'static str)> {
    let mut rows = Vec::new();
    if walk_moves(app.main_items().len()) {
        rows.push(("\u{2191} \u{2193}", "move cursor"));
    }
    if overview_enter_switches(app) {
        rows.push(("\u{21b5}", "switch to selected account (confirm)"));
    }
    if main_reorder_moves(app) {
        rows.push(("shift \u{2191} \u{2193}", "reorder account up / down"));
    }
    if overview_edit_acts(app) {
        rows.push(("e", "edit selected account in setup"));
    }
    rows.push(("c", "cycle the harness filter"));
    rows
}

/// Per-tab rows for the KEYS help modal, beneath the shared `tabs`/`global`
/// sections. A standalone builder (not inlined into `draw_help`) so tests can
/// enumerate every tab's real content without rendering a frame — see
/// `every_sub_focus_tab_documents_esc_in_help`.
fn tab_specific_rows(app: &App) -> Vec<(&'static str, Vec<(&'static str, &'static str)>)> {
    let mut sections = vec![match app.tab {
        Tab::Overview => ("accounts", overview_help_rows(app)),
        // Derived from the same per-row predicate set as the footer's hints
        // (`usage_key_facts`), so the help never promises a key the shown row
        // ignores; on an empty roster the section omits `n`, keeping the
        // global `n new account` row (matching the empty state's `n to create
        // one`).
        Tab::Usage => ("usage", usage_help_rows(app)),
        Tab::Tokens => ("tokens", token_help_rows(app)),
        Tab::Setup => ("setup", setup_help_rows(app)),
        Tab::Config => ("config", config_help_rows(app)),
        Tab::Status => ("status", status_help_rows(app)),
        Tab::Services => ("services", services_help_rows(app)),
        Tab::Fallback => ("fallback chain", fallback_help_rows(app)),
    }];
    // The overlay owns `?` while it is open, so its keys are listed where `w`
    // opens it.
    if app.tab == Tab::Tokens && app.wrapped_window().is_some() {
        sections.push(("in context", wrapped_help_rows()));
    }
    sections
}

/// The recap overlay's keys.
fn wrapped_help_rows() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "\u{2192} \u{b7} space \u{b7} \u{21b5}",
            "next card (space and \u{21b5} close the last)",
        ),
        ("\u{2190}", "previous card"),
        ("h", "hide or show folder names"),
        ("[ ]", "previous / next year"),
        ("any key", "skip a card's animation"),
        ("esc \u{b7} q", "close in context"),
    ]
}

/// The shunt card's `check output` modal: the masked failed-check stderr,
/// read-only, ↑↓ scrolling like the help modal. The body is already masked,
/// ANSI-stripped and control-escaped per line at open; its `\n` joins are the
/// real line structure, split here into rows that `draw_modal_scrolled` wraps
/// and scrolls.
fn draw_check_output(frame: &mut Frame<'_>, area: Rect, body: &str, app: &App) {
    let lines: Vec<Line<'_>> = body
        .lines()
        .map(|line| Line::from(Span::styled(line.to_string(), theme::body())))
        .collect();
    let lines = if lines.is_empty() {
        vec![Line::from("")]
    } else {
        lines
    };
    let d = draw_modal_scrolled(
        frame,
        area,
        "check output",
        BodyLine::all(lines),
        app.check_output_scroll,
        None,
        ModalTail {
            extra: None,
            toast_rects: &[],
        },
    );
    app.check_output_max_scroll.set(d.max_scroll);
    app.check_output_viewport.set(d.viewport);
}

fn draw_help(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let title = "KEYS";

    let tab_specific = tab_specific_rows(app);

    // The arrow-trap in a descended pane: `←` ascends, `→` stays on detail, and
    // in an editable pane `tab`/`⇧tab` stay too. The switch keys themselves now
    // live in GLOBAL below, so this block is descended-only.
    let nav: &[(&str, &str)] = match pane_state(app) {
        PaneState::ReadOnly => &[
            ("\u{2190}", "return to selector"),
            ("\u{2192}", "stays on detail"),
        ],
        PaneState::Editable => &[
            ("\u{2190}", "return to selector"),
            (
                "\u{2192} \u{00b7} tab \u{00b7} \u{21e7}tab",
                "stays on detail",
            ),
        ],
        PaneState::Rest => &[],
    };

    // The modal's own keys, in their own section. Not folded into `global`
    // below: the shadow filter there would drop this row wherever the tab's
    // section lists its own ↑↓ — and hanging it off another section would put
    // two ↑↓ rows with different senses a few lines apart, the exact
    // contradiction that filter exists to prevent.
    // The close keys were documented only at app level, where `q` reads
    // "back / quit" and `esc` reads "back within a sub-view" — neither tells a
    // reader how to dismiss what they are looking at.
    let modal_keys: &[(&str, &str)] = &[
        ("\u{2191} \u{2193}", "scroll"),
        ("esc \u{00b7} q \u{00b7} ?", "close"),
    ];

    // The page keys' row says what they do on this frame, read off the same
    // routing the key handler uses, and is listed only while the press moves
    // something — where the tab's own section already names the key, the
    // shadow filter below drops this row instead.
    let mut global_all: Vec<(&str, &str)> = vec![
        ("n", "new account"),
        ("r", "refresh usage now"),
        ("t", "rotate all tokens"),
        ("d", "resolve credential divergence (when flagged)"),
        ("?", "toggle this help"),
        ("a", "actions"),
        ("x", "dismiss toast / alert"),
        ("q", "back / quit"),
        ("\u{2190} \u{2192}", "switch screen"),
        ("tab", "next screen"),
        ("\u{21e7}tab", "previous screen"),
        ("\u{2325}1-9", "jump to tab"),
        ("esc", "back within a sub-view (no-op at the top level)"),
        ("\u{2303}c", "quit from anywhere"),
    ];
    let page_row = page_keys_act(app).map(|action| match action {
        PageAction::Move => ("pgup/pgdn", "move a page"),
        PageAction::Scroll => ("pgup/pgdn", "scroll a page"),
    });
    if let Some(row) = page_row {
        global_all.insert(global_all.len() - 1, row);
    }
    // A key the current tab redefines is documented in its own section above;
    // keeping the global sense too would contradict it (`t` cycles the period
    // and `r` reloads stats on Tokens, `r` refreshes one account on Usage).
    let mut shadowed: Vec<&str> = tab_specific
        .iter()
        .flat_map(|(_, rows)| rows.iter().map(|(k, _)| *k))
        .collect();
    // On the Usage tab `r` and `n` are redefined for every row (the key
    // handler routes them per selection), so the global `r refresh usage now`
    // never applies there, and `n new account` applies only to the empty
    // roster — the one case the Usage section leaves `n` to the global row.
    if app.tab == Tab::Usage {
        shadowed.push("r");
        if !app.setup_items().is_empty() {
            shadowed.push("n");
        }
    }
    // `a` opens nothing while the menu would list nothing: the footer's own
    // `a actions` predicate.
    if !action_menu_opens(app) {
        shadowed.push("a");
    }
    let global: Vec<(&str, &str)> = global_all
        .iter()
        .copied()
        .filter(|(k, _)| !shadowed.contains(k))
        .collect();

    let mut lines: Vec<BodyLine> = Vec::new();
    if !nav.is_empty() {
        lines.extend(key_section("tabs", nav));
    }
    lines.extend(key_section("this modal", modal_keys));
    for (section, entries) in tab_specific.iter().filter(|(_, rows)| !rows.is_empty()) {
        lines.extend(key_section(section, entries));
    }
    lines.extend(key_section("global", &global));
    // Last: the keys are what a reader came for, so they stay in view on a
    // terminal too short for the whole modal. ↑↓ reaches the legend from there.
    lines.extend(glyph_section("glyphs", glyph_rows()));
    lines.pop(); // trim trailing blank from last section
    let d = draw_modal_scrolled(
        frame,
        area,
        title,
        lines,
        app.help_scroll,
        None,
        ModalTail {
            extra: None,
            toast_rects: &[],
        },
    );
    app.help_max_scroll.set(d.max_scroll);
    app.help_viewport.set(d.viewport);
}

/// Legend for the 1-cell marks the account surfaces carry, with no key of their
/// own to document them: the Overview row's leading active marks and `⇄`, the
/// Overview chain's projected-switch `↲`, every blocked-reason marker on the
/// Fallback chain, and the Services selector's trailing `f`.
///
/// Each blocked-reason row takes its glyph AND its hue from [`reason_marker`]
/// itself, so the legend cannot drift from what the chain renders. `⊖` and `⊘`
/// each appear more than once there because they split their senses on hue
/// alone (see `chain::reason_marker` for why), and a legend naming one sense
/// per glyph would be worse than none; a canceled plan and an organization's
/// refusal share the red `⊖`, named apart. `⊘` comes once more for the
/// Overview row's mark before a name, a setup token in danger, which its place
/// tells apart from the chain's red `weekly spent`. `×` marks every dead login
/// at one hue: the card's pill tells their senses apart.
fn glyph_rows() -> Vec<(Span<'static>, &'static str)> {
    let reason = |r: BlockedReason, desc| (reason_marker(&r), desc);
    let active =
        |mark: &'static str| Span::styled(mark, Style::default().fg(theme::accent_2_color()));
    vec![
        (active(theme::active_claude_rest()), "active claude account"),
        (active(theme::active_codex_mark()), "active codex account"),
        (active(theme::active_shunt_mark()), "active, via shunt"),
        (
            Span::styled("\u{21c4}", theme::dim()),
            "a live session here follows the fallback chain",
        ),
        // Two rows, so the legend keeps the modal's width.
        (
            Span::styled("\u{2298}", theme::danger()),
            "before a name: setup token expired,",
        ),
        (Span::raw(" "), "mis-filled or refused"),
        (switch_mark(), "the chain switches to this account next"),
        reason(BlockedReason::Disabled, DIAG_DISABLED),
        reason(BlockedReason::Canceled, DIAG_CANCELED),
        reason(BlockedReason::OrgRefused, DIAG_ORG_REFUSED),
        reason(BlockedReason::AuthBroken, DIAG_AUTH_BROKEN),
        reason(BlockedReason::KeyRejected, DIAG_KEY_REJECTED),
        reason(BlockedReason::TokenRejected, DIAG_TOKEN_REJECTED),
        reason(BlockedReason::LoggedOut, DIAG_LOGGED_OUT),
        reason(
            BlockedReason::WeeklySpent {
                resets_in: None,
                monthly: false,
            },
            DIAG_WEEKLY_SPENT,
        ),
        reason(BlockedReason::KickRejected { lifts_in: 0 }, DIAG_KICK),
        reason(BlockedReason::BudgetSpent, DIAG_BUDGET_SPENT),
        reason(
            BlockedReason::FiveHour {
                pct: 0.0,
                resets_in: None,
            },
            "5h window spent",
        ),
        reason(
            BlockedReason::ScopedSpent {
                label: String::new(),
                pct: 0.0,
            },
            DIAG_SCOPED_SPENT_LEGEND,
        ),
        reason(BlockedReason::CreditCap, DIAG_CREDIT_CAP_LEGEND),
        reason(
            BlockedReason::WeeklySoft {
                pct: 0.0,
                monthly: false,
            },
            DIAG_WEEKLY_SOFT,
        ),
        reason(BlockedReason::Stale, DIAG_STALE),
        reason(BlockedReason::NoUsage, DIAG_NO_USAGE),
        (super::services::fix_mark(), "has a fix"),
    ]
}

fn key_section(title: &str, pairs: &[(&str, &str)]) -> Vec<BodyLine> {
    let mut lines = section_head(title);
    for (key, desc) in pairs {
        lines.push(help_row(key, desc));
    }
    lines.push(Line::from("").into());
    lines
}

fn glyph_section(title: &str, rows: Vec<(Span<'static>, &'static str)>) -> Vec<BodyLine> {
    let mut lines = section_head(title);
    lines.extend(rows.into_iter().map(|(mark, desc)| glyph_row(mark, desc)));
    lines.push(Line::from("").into());
    lines
}

fn section_head(title: &str) -> Vec<BodyLine> {
    vec![
        Line::from(Span::styled(
            title.to_uppercase(),
            Style::default().fg(theme::text_dim_color()),
        ))
        .into(),
        Line::from("").into(),
    ]
}

const HELP_KEY_W: usize = 18;
const HELP_KEY_GUTTER: usize = 2;

fn help_row(key: &str, desc: &str) -> BodyLine {
    let head = Span::styled(
        format!("  {}", key_cell(key, HELP_KEY_W, HELP_KEY_GUTTER)),
        Style::default().fg(theme::accent_color()).bold(),
    );
    BodyLine::prefixed(
        vec![head],
        prose::marked(desc, Style::default().fg(theme::text_color())),
    )
}

/// A legend row, aligned to the same description column the key rows open at.
/// The mark keeps the style its renderer gave it — a hue-split glyph read in
/// the accent every other key row wears would document the wrong thing.
fn glyph_row(mark: Span<'static>, desc: &str) -> BodyLine {
    Line::from(vec![
        Span::raw("  "),
        mark,
        // The mark already spent one of the key cell's columns.
        Span::raw(key_cell("", HELP_KEY_W - 1, HELP_KEY_GUTTER)),
        Span::styled(desc.to_string(), Style::default().fg(theme::text_color())),
    ])
    .into()
}

fn labelled_input(label: &str, input: &InputState, focused: bool) -> Line<'static> {
    labelled_value(
        label,
        crate::tui::app::escape_control(&input.value),
        focused,
    )
}

/// A [`labelled_input`] row showing `value`, the field's text or the window of
/// it a narrow modal scrolls.
fn labelled_value(label: &str, value: String, focused: bool) -> Line<'static> {
    // When focused the native terminal cursor owns the caret — no block highlight.
    // Unfocused fields still render with plain text styling (no BG_SUNKEN tint).
    let value_style = if focused {
        Style::default()
            .fg(theme::text_color())
            .bg(theme::sunken_fill())
    } else {
        Style::default().fg(theme::text_color())
    };
    labelled_line(label, Span::styled(value, value_style), focused)
}

/// The cells before a [`labelled_line`]'s value: the gutter, the label and its
/// space.
fn labelled_lead_w(label: &str) -> usize {
    2 + Span::raw(label).width() + 1
}

/// A modal form row: the gutter, the label, one space, then `value`. A focused
/// row carries the `✎` edit-mode gutter glyph (same as form rows); the 2-col
/// gutter is counted by [`labelled_lead_w`].
fn labelled_line(label: &str, value: Span<'static>, focused: bool) -> Line<'static> {
    let gutter = if focused {
        Span::styled(format!("{} ", theme::edit_glyph()), theme::accent().bold())
    } else {
        Span::raw("  ")
    };
    Line::from(vec![
        gutter,
        Span::styled(label.to_string(), theme::label()),
        Span::raw(" "),
        value,
    ])
}

fn draw_action_menu(frame: &mut Frame<'_>, area: Rect, state: &ActionMenuState) {
    const HOTKEY_W: u16 = 1; // 1 char for hotkey letter, or 1 space if none
    const GUTTER: u16 = 2; // "❯ " or "  "

    // The rule between the account-scoped items and the tab-global ones. Only
    // when both groups exist — a one-group menu needs nothing separated.
    let rule_at = (state.scoped_len > 0 && state.scoped_len < state.items.len())
        .then_some(state.scoped_len as u16);

    // Render rows with right-aligned hotkeys — can't use draw_modal_scrolled
    // because that wraps all lines in one Paragraph, preventing per-row
    // background tinting.
    // Custom draw: measure → size → clear → border → per-row widgets.
    let max_label_w = state
        .items
        .iter()
        .map(|item| Span::raw(item.label).width())
        .max()
        .unwrap_or(0) as u16;
    let content_w = GUTTER + max_label_w + 3 + HOTKEY_W;
    let title = "actions";
    // Grow to fit both border breaks, ` ACTIONS ` and ` <account> ─` with the
    // meta rule between them; a terminal too narrow for that drops the name,
    // and a name ratatui cannot place reserves nothing.
    let meta_w = state.context.as_ref().map_or(0, |c| {
        let slot = meta_line(c, Style::default());
        if meta_placeable(&slot) {
            META_RULE_MIN + line_cells(&slot)
        } else {
            0
        }
    });
    let w = (content_w + 6)
        .max(modal_title_w(title) + meta_w as u16)
        .min(modal_width_cap(area.width));
    // items rows + the rule + 4 chrome (border + padding)
    let h = (state.items.len() as u16 + u16::from(rule_at.is_some()) + 4)
        .min(area.height.saturating_sub(4));

    let rect = centered(area, w, h);
    frame.render_widget(Clear, rect);
    let block = modal_block_with_meta(title, state.context.as_deref(), rect.width);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let inner_w = inner.width;
    let total = state.items.len() + usize::from(rule_at.is_some());
    let viewport = inner.height as usize;
    state.viewport.set(viewport);
    state.total.set(total);
    // The rule line sits between the groups, so a cursor row below it renders
    // one line further down — the same geometry the page step needs.
    let starts: Vec<usize> = (0..state.items.len())
        .map(|i| i + usize::from(rule_at.is_some_and(|at| i >= at as usize)))
        .collect();
    let block_ends: Vec<usize> = starts.iter().map(|s| s + 1).collect();
    state.starts.replace(starts);
    state.block_ends.replace(block_ends);
    let selected = state.cursor.min(state.items.len().saturating_sub(1));
    let focus = selected + usize::from(rule_at.is_some_and(|at| selected >= at as usize));
    let offset = follow_scroll_offset(total, viewport, (focus, focus + 1), state.scroll.get());
    state.scroll.set(offset);
    draw_scrollbar(frame, inner, total, offset, viewport);
    if let Some(at) = rule_at {
        let y = (at as usize).saturating_sub(offset);
        if (at as usize) >= offset && y < viewport {
            let y = inner.y + y as u16;
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    "─".repeat(inner.width as usize),
                    theme::line(),
                )))
                .style(theme::base()),
                Rect {
                    y,
                    height: 1,
                    ..inner
                },
            );
        }
    }

    for (i, item) in state.items.iter().enumerate() {
        let focused = i == state.cursor;
        // Rows below the rule sit one further down; the cursor never lands on
        // it, so `items` stays the only index anything else needs.
        let row = i + usize::from(rule_at.is_some_and(|at| i >= at as usize));
        if row < offset || row >= offset + viewport {
            continue;
        }
        let y = inner.y + (row - offset) as u16;
        let row_area = Rect {
            y,
            height: 1,
            ..inner
        };

        let label_style = bold_when(Style::default().fg(theme::text_color()), focused);
        let row_bg = if focused {
            Style::default().bg(theme::bg_hover())
        } else {
            theme::base()
        };
        let glyph = if focused {
            Span::styled(
                format!("{} ", theme::CARET),
                Style::default().fg(theme::accent_color()).bold(),
            )
        } else {
            Span::styled("  ", Style::default())
        };
        let hotkey_width = usize::from(inner_w >= GUTTER + HOTKEY_W + 3);
        let label_width = (inner_w as usize).saturating_sub(GUTTER as usize + 3 + hotkey_width);
        let label = truncate(item.label, label_width);
        let label_len = Span::raw(&label).width() as u16;
        let pad = inner_w
            .saturating_sub(GUTTER)
            .saturating_sub(label_len)
            .saturating_sub(hotkey_width as u16);
        let padding = Span::styled(" ".repeat(pad as usize), Style::default());
        let hotkey_span = Span::styled(
            if hotkey_width == 0 { None } else { item.hotkey }
                .map_or_else(String::new, |c| c.to_string()),
            Style::default().fg(theme::text_dim_color()),
        );
        let line = Line::from(vec![
            glyph,
            Span::styled(label, label_style),
            padding,
            hotkey_span,
        ])
        .style(row_bg);
        frame.render_widget(Paragraph::new(line).style(row_bg), row_area);
    }
}

#[cfg(test)]
#[path = "../../../tests/inline/tui_render_modals.rs"]
pub(super) mod tests;
