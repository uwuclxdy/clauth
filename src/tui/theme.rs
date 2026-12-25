//! Palette and shared style helpers.
//!
//! Catppuccin Mocha is the only palette. Two capability tiers select the color
//! depth: `full` uses 24-bit RGB; `compatible` uses the nearest xterm-256 index.
//! Every color in the TUI comes from this module — raw `Color::Rgb` or raw index
//! values anywhere else are a bug.
//!
//! # Initialization
//!
//! Call [`init`] once before the TUI starts to seed the tier from the CLI flag
//! or config file. The Config tab can later [`set_tier`] live — the holder is an
//! atomic so a re-selection re-renders in the new palette on the next frame
//! without a process restart. Renders read it via the accessor fns below.

#[cfg(test)]
use std::cell::Cell;
#[cfg(not(test))]
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use ratatui::style::{Color, Modifier, Style};

// ── Tier ──────────────────────────────────────────────────────────────────────

/// Color-depth capability tier. `full` = 24-bit RGB; `compatible` = xterm-256.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tier {
    /// 24-bit truecolor. Requires `$COLORTERM=truecolor|24bit` or an explicit
    /// CLI / config override.
    Full,
    /// Nearest xterm-256 palette index. Safe on any xterm-compatible terminal.
    Compatible,
}

impl Tier {
    /// Stable code. `0` doubles as "uninitialized": the production accessor
    /// falls back to auto-detect, the test accessor to `Full`.
    fn as_code(self) -> u8 {
        match self {
            Tier::Full => 1,
            Tier::Compatible => 2,
        }
    }

    fn from_code(code: u8) -> Option<Tier> {
        match code {
            1 => Some(Tier::Full),
            2 => Some(Tier::Compatible),
            _ => None,
        }
    }
}

/// Tier holder. In production builds a process-global atomic code (`0` = unset
/// → auto-detect), seeded by [`init`] and swappable at runtime via [`set_tier`]
/// for the live theme picker. In test builds a thread-local cell, so a
/// `TierSandbox` on one test thread never changes another thread's tier.
#[cfg(not(test))]
static TIER: AtomicU8 = AtomicU8::new(0);

/// Terminal family holder, paired with [`TIER`]. Claude Code draws a different
/// working-line set when `TERM` is `xterm-ghostty`, so the choice is made once
/// at startup rather than per frame.
#[cfg(not(test))]
static GHOSTTY: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    static TIER: Cell<u8> = const { Cell::new(0) };
    static GHOSTTY: Cell<bool> = const { Cell::new(false) };
    static COLOUR_OFF: Cell<bool> = const { Cell::new(false) };
}

/// The environment the production detection reads.
fn process_env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

/// The startup detection read through `env`, the only seam it has to the
/// process environment: the tier comes from `$COLORTERM` (`truecolor` or
/// `24bit` → [`Tier::Full`], anything else → [`Tier::Compatible`]), the
/// ghostty flag from `TERM == "xterm-ghostty"`. `NO_COLOR` is the terminal
/// library's to honour: crossterm's `Colored` display path drops colour while
/// it is set. `TERM=dumb` is no tier: crossterm 0.29 (measured 2026-10-31)
/// reads `TERM` only in `available_color_count`, which the TUI never calls,
/// and in its windows ANSI probe once VT processing fails to enable. The tier
/// ignores both.
pub(crate) fn detect_with(env: impl Fn(&str) -> Option<String>) -> (Tier, bool) {
    let tier = match env("COLORTERM").unwrap_or_default().to_lowercase().as_str() {
        "truecolor" | "24bit" => Tier::Full,
        _ => Tier::Compatible,
    };
    let ghostty = env("TERM").is_some_and(|term| term == "xterm-ghostty");
    (tier, ghostty)
}

/// Detect the tier from the process environment (see [`detect_with`]).
/// Test builds read the tier through the thread-local pin only, so the
/// fallback's caller is `cfg(not(test))` and so is this.
#[cfg(not(test))]
pub(crate) fn detect() -> Tier {
    detect_with(process_env).0
}

/// Seed the process tier and terminal family at startup.
/// Precedence (highest first): explicit override → auto-detect.
pub(crate) fn init(override_tier: Option<Tier>) {
    let (tier, ghostty) = detect_with(process_env);
    set_tier(override_tier.unwrap_or(tier));
    set_ghostty(ghostty);
}

/// Whether the terminal is the family Claude Code draws its other working-line
/// set for.
pub(crate) fn ghostty_marks() -> bool {
    #[cfg(not(test))]
    {
        GHOSTTY.load(Ordering::Relaxed)
    }
    #[cfg(test)]
    {
        GHOSTTY.with(Cell::get)
    }
}

pub(crate) fn set_ghostty(on: bool) {
    #[cfg(not(test))]
    GHOSTTY.store(on, Ordering::Relaxed);
    #[cfg(test)]
    GHOSTTY.with(|c| c.set(on));
}

/// Swap the active tier at runtime. The next render reads the new value, so the
/// Config tab's theme selector applies immediately.
pub(crate) fn set_tier(tier: Tier) {
    #[cfg(not(test))]
    TIER.store(tier.as_code(), Ordering::Relaxed);
    #[cfg(test)]
    TIER.with(|c| c.set(tier.as_code()));
}

/// Return the active tier. Falls back to auto-detect if [`init`] was not called;
/// in test builds an unset tier is `Full`, independent of the ambient
/// `$COLORTERM`.
#[inline]
pub(crate) fn tier() -> Tier {
    #[cfg(not(test))]
    {
        Tier::from_code(TIER.load(Ordering::Relaxed)).unwrap_or_else(detect)
    }
    #[cfg(test)]
    {
        Tier::from_code(TIER.with(|c| c.get())).unwrap_or(Tier::Full)
    }
}

/// Read the stored pin, `None` for unset. [`tier`] collapses unset into the
/// test default `Full`, which a restore would then write back as a real pin.
#[cfg(test)]
pub(crate) fn tier_override() -> Option<Tier> {
    Tier::from_code(TIER.with(|c| c.get()))
}

/// Put back a [`tier_override`] reading.
#[cfg(test)]
pub(crate) fn restore_tier(snapshot: Option<Tier>) {
    TIER.with(|c| c.set(snapshot.map_or(0, Tier::as_code)));
}

// ── Palette tables ────────────────────────────────────────────────────────────
//
// Each row: (full: Color::Rgb, compatible: Color::Indexed(xterm-256))
// The xterm-256 index is the nearest match to the RGB value, for 256-color terminals.

#[inline]
fn pick(full: Color, compatible: Color) -> Color {
    match tier() {
        Tier::Full => full,
        Tier::Compatible => compatible,
    }
}

// ── Surfaces ──────────────────────────────────────────────────────────────────
//
// The painted surface colours are the full tier's fills and, on the compatible
// tier, the colour a surface's text rides when it sits on an inverse fill. A
// surface fill paints only on the full tier; the selected-row tint (`bg_hover`)
// and the toast glass (`bg_sunken` blended) paint on both. Otherwise the
// compatible tier leaves a surface unpainted so the terminal's own background
// shows through, and elevation falls to borders and colour alone.
#[inline]
pub(crate) fn bg() -> Color {
    pick(Color::Rgb(30, 30, 46), Color::Indexed(235))
}
#[inline]
pub(crate) fn bg_sunken() -> Color {
    pick(Color::Rgb(17, 17, 27), Color::Indexed(233))
}

/// The base surface fill (`BG`), unpainted on the compatible tier.
#[inline]
pub(crate) fn surface_fill() -> Color {
    pick(Color::Rgb(30, 30, 46), Color::Reset)
}

/// The sunken surface fill (`BG_SUNKEN`), unpainted on the compatible tier.
#[inline]
pub(crate) fn sunken_fill() -> Color {
    pick(Color::Rgb(17, 17, 27), Color::Reset)
}
#[inline]
pub(crate) fn bg_hover() -> Color {
    pick(Color::Rgb(40, 40, 56), Color::Indexed(236))
}

// ── Lines ─────────────────────────────────────────────────────────────────────
#[inline]
pub(crate) fn line_color() -> Color {
    pick(Color::Rgb(49, 50, 68), Color::Indexed(238))
}
#[inline]
pub(crate) fn line_strong_color() -> Color {
    pick(Color::Rgb(69, 71, 90), Color::Indexed(240))
}

// ── Text ──────────────────────────────────────────────────────────────────────
#[inline]
pub(crate) fn text_color() -> Color {
    pick(Color::Rgb(205, 214, 244), Color::Indexed(189))
}
#[inline]
pub(crate) fn text_dim_color() -> Color {
    pick(Color::Rgb(166, 173, 200), Color::Indexed(145))
}
#[inline]
pub(crate) fn text_faint_color() -> Color {
    pick(Color::Rgb(127, 132, 156), Color::Indexed(102))
}

// ── Accents ───────────────────────────────────────────────────────────────────
/// Sapphire primary — the cool accent that carries the UI.
#[inline]
pub(crate) fn accent_color() -> Color {
    pick(Color::Rgb(67, 171, 229), Color::Indexed(75))
}
/// Claude orange — the warm secondary, held only by a closed set of warm
/// anchors; any other orange is a passing crest, never a held color.
#[inline]
pub(crate) fn accent_2_color() -> Color {
    pick(Color::Rgb(CLAWD.0, CLAWD.1, CLAWD.2), Color::Indexed(173))
}

/// The mascot's colour, [`accent_2_color`]'s own.
const CLAWD: Paint = Paint(217, 119, 87);

/// A provider the Overview's identity wave recognizes by type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CrestProvider {
    Anthropic,
    DeepSeek,
    Zai,
    Alibaba,
    OpenRouter,
    MiniMax,
    Codex,
}

impl CrestProvider {
    /// Every variant, in declaration order. Test-only: the palette pins walk it
    /// to prove each provider a variant can name has a reviewed crest.
    #[cfg(test)]
    pub(crate) const ALL: [CrestProvider; 7] = [
        CrestProvider::Anthropic,
        CrestProvider::DeepSeek,
        CrestProvider::Zai,
        CrestProvider::Alibaba,
        CrestProvider::OpenRouter,
        CrestProvider::MiniMax,
        CrestProvider::Codex,
    ];
}

/// The full-tier RGB of a provider's identity-wave crest. Each holds 4.5:1
/// against `BG` and `BG_HOVER`; z.ai's sweeps dark, below `TEXT_DIM`.
pub(crate) fn crest_rgb(provider: CrestProvider) -> (u8, u8, u8) {
    match provider {
        CrestProvider::Anthropic => (217, 119, 87), // 5.25:1 BG, 4.64:1 BG_HOVER
        CrestProvider::DeepSeek => (0x67, 0x99, 0xFE), // 5.91:1 BG, 5.21:1 BG_HOVER
        CrestProvider::Zai => (0x8A, 0x90, 0xA6),   // 5.17:1 BG, 4.56:1 BG_HOVER
        CrestProvider::Alibaba => (0xFF, 0x6A, 0x00), // 5.71:1 BG, 5.04:1 BG_HOVER
        CrestProvider::OpenRouter => (0xC8, 0xFF, 0x00), // 13.87:1 BG, 12.24:1 BG_HOVER
        CrestProvider::MiniMax => (0xFF, 0x51, 0x51), // 5.11:1 BG, 4.51:1 BG_HOVER
        CrestProvider::Codex => (205, 214, 244),    // 11.34:1 BG, 10.01:1 BG_HOVER
    }
}

/// A provider's crest color. The wave's own tier check is the single gate that
/// keeps the crest off the compatible tier, so this answers the full-tier RGB
/// on every tier.
pub(crate) fn crest_color(provider: CrestProvider) -> Color {
    let (r, g, b) = crest_rgb(provider);
    Color::Rgb(r, g, b)
}

/// Clawd's `clawd_background` cut-out colour: `rgb(0,0,0)` in the source's dark
/// and light themes alike (its ansi themes use `ansi:black`). The compatible
/// tier uses xterm-256 index 16 (the colour cube's black), never 16-colour
/// `Black`, which a terminal theme can repaint.
#[inline]
pub(crate) fn clawd_cutout_color() -> Color {
    pick(Color::Rgb(0, 0, 0), Color::Indexed(16))
}

// ── Semantic ──────────────────────────────────────────────────────────────────
#[inline]
pub(crate) fn success_color() -> Color {
    pick(Color::Rgb(166, 227, 161), Color::Indexed(151))
}
#[inline]
pub(crate) fn warning_color() -> Color {
    pick(Color::Rgb(249, 226, 175), Color::Indexed(223))
}
#[inline]
pub(crate) fn danger_color() -> Color {
    pick(Color::Rgb(243, 139, 168), Color::Indexed(211))
}
#[inline]
pub(crate) fn info_color() -> Color {
    pick(Color::Rgb(116, 199, 236), Color::Indexed(117))
}

// ── Banner background tints ───────────────────────────────────────────────────
/// DANGER wash blended into BG — banner background for critical conditions.
#[inline]
pub(crate) fn bg_danger_color() -> Color {
    pick(Color::Rgb(75, 35, 44), Color::Indexed(52))
}
/// WARNING wash blended into BG — muted warm-amber background for warning rows.
#[inline]
pub(crate) fn bg_warning_color() -> Color {
    pick(Color::Rgb(74, 60, 33), Color::Indexed(58))
}

/// Per-channel RGB blend of `over` onto `beneath`, weighted by `alpha`
/// (the weight of `over`, clamped to `0.0..=1.0`). The full tier blends two
/// `Color::Rgb`s and returns `over` unchanged otherwise — the call shape the
/// identity-wave crest uses. The compatible tier resolves both colors to RGB
/// (an indexed color to the RGB its xterm index stands in for, an unknown or
/// `Reset` one to `BG`), blends, and snaps to the nearest xterm-256 index.
pub(crate) fn blend_over(beneath: Color, over: Color, alpha: f64) -> Color {
    let a = alpha.clamp(0.0, 1.0);
    let mix = |o: u8, b: u8| -> u8 { (a * f64::from(o) + (1.0 - a) * f64::from(b)).round() as u8 };
    match tier() {
        Tier::Full => {
            let (Color::Rgb(br, bg, bb), Color::Rgb(or, og, ob)) = (beneath, over) else {
                return over;
            };
            Color::Rgb(mix(or, br), mix(og, bg), mix(ob, bb))
        }
        Tier::Compatible => {
            let (br, bg, bb) = rgb_of(beneath);
            let (or, og, ob) = rgb_of(over);
            Color::Indexed(nearest_index((mix(or, br), mix(og, bg), mix(ob, bb))))
        }
    }
}

/// The RGB a color resolves to for the compatible-tier blend. An indexed color
/// resolves to the RGB its xterm index stands in for; an unknown or `Reset`
/// one counts as `BG`.
fn rgb_of(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(i) => indexed_rgb(i),
        _ => (30, 30, 46),
    }
}

/// The RGB column of the theme token whose nearest xterm-256 index is `i` —
/// the same RGB the accessors above pair with that index. An index the theme
/// did not mint resolves from the standard xterm-256 palette instead.
fn indexed_rgb(i: u8) -> (u8, u8, u8) {
    match i {
        235 => (30, 30, 46),
        16 => (0, 0, 0),
        234 => (24, 24, 37),
        233 => (17, 17, 27),
        236 => (40, 40, 56),
        238 => (49, 50, 68),
        240 => (69, 71, 90),
        189 => (205, 214, 244),
        145 => (166, 173, 200),
        102 => (127, 132, 156),
        75 => (67, 171, 229),
        173 => (217, 119, 87),
        151 => (166, 227, 161),
        223 => (249, 226, 175),
        211 => (243, 139, 168),
        117 => (116, 199, 236),
        52 => (75, 35, 44),
        58 => (74, 60, 33),
        _ => standard_palette_rgb(i),
    }
}

/// The VGA/web 16-color set `standard_palette_rgb` maps to indices 0–15. Those
/// indices are terminal-defined, so [`nearest_index`] never targets them; this
/// table only resolves a `Color::Indexed(0..=15)` beneath to a fixed RGB.
const ANSI_RGB: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (128, 0, 0),
    (0, 128, 0),
    (128, 128, 0),
    (0, 0, 128),
    (128, 0, 128),
    (0, 128, 128),
    (192, 192, 192),
    (128, 128, 128),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (0, 0, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
];

/// The six cube levels of the standard xterm-256 palette.
const CUBE_LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

/// The standard xterm-256 palette value for one index: 16 ANSI colors, a
/// 6×6×6 cube, then a grayscale ramp.
fn standard_palette_rgb(i: u8) -> (u8, u8, u8) {
    match i {
        0..=15 => ANSI_RGB[usize::from(i)],
        16..=231 => {
            let n = i - 16;
            (
                CUBE_LEVELS[usize::from(n / 36)],
                CUBE_LEVELS[usize::from((n / 6) % 6)],
                CUBE_LEVELS[usize::from(n % 6)],
            )
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            (v, v, v)
        }
    }
}

/// The xterm-256 index nearest to `rgb` by squared distance, the lower index
/// winning a tie. Looks at 16..=255 only: indices 0..15 are terminal-defined,
/// so they are never a snap target. A scene snaps tens of thousands of pixels
/// a frame, so this never walks the palette: the nearest cube colour is each
/// channel's nearest level, the nearest gray the one nearest the mean channel.
fn nearest_index(rgb: (u8, u8, u8)) -> u8 {
    let (r, g, b) = rgb;
    let distance = |(pr, pg, pb): (u8, u8, u8)| {
        let dr = i32::from(r) - i32::from(pr);
        let dg = i32::from(g) - i32::from(pg);
        let db = i32::from(b) - i32::from(pb);
        dr * dr + dg * dg + db * db
    };
    // Half way between two levels belongs to the lower one.
    let level = |v: u8| match v {
        0..=47 => 0,
        48..=115 => 1,
        116..=155 => 2,
        156..=195 => 3,
        196..=235 => 4,
        236..=255 => 5,
    };
    let cube: u8 = 16 + 36 * level(r) + 6 * level(g) + level(b);
    // The ramp is 8, 18, … 238. Its nearest step to the mean channel m is
    // round((m - 8) / 10) with a half rounding down; 3m keeps it in integers.
    let sum = i32::from(r) + i32::from(g) + i32::from(b);
    let step = (sum - 24 + 14).div_euclid(30).clamp(0, 23);
    let gray = 232 + u8::try_from(step).unwrap_or(0);
    if distance(standard_palette_rgb(gray)) < distance(standard_palette_rgb(cube)) {
        gray
    } else {
        cube
    }
}

// ── Wrapped's scenes ──────────────────────────────────────────────────────────

/// Whether the terminal library drops every colour (`NO_COLOR`): a picture
/// made of coloured half blocks is noise then, so wrapped tells its story in
/// text. A test build reads its thread's pin instead, so one test's pin never
/// changes another's frames.
pub(crate) fn colour_off() -> bool {
    #[cfg(not(test))]
    {
        colour_switch()
    }
    #[cfg(test)]
    {
        COLOUR_OFF.with(Cell::get)
    }
}

/// The terminal library's own reading of `NO_COLOR`.
pub(crate) fn colour_switch() -> bool {
    ratatui::crossterm::style::Colored::ansi_color_disabled_memoized()
}

/// Pins [`colour_off`] on this thread for its lifetime, and puts the previous
/// pin back on drop, a panic included.
#[cfg(test)]
pub(crate) struct ColourOffSandbox {
    prev: bool,
    _not_send: std::marker::PhantomData<*const ()>,
}

#[cfg(test)]
impl ColourOffSandbox {
    pub(crate) fn new(off: bool) -> Self {
        Self {
            prev: COLOUR_OFF.with(|c| c.replace(off)),
            _not_send: std::marker::PhantomData,
        }
    }
}

#[cfg(test)]
impl Drop for ColourOffSandbox {
    fn drop(&mut self) {
        COLOUR_OFF.with(|c| c.set(self.prev));
    }
}

/// One pixel's colour in a wrapped scene. A scene mixes light, shade and
/// fades in 24-bit colour whatever the tier, and [`Paint::color`] answers what
/// the tier can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Paint(u8, u8, u8);

/// All of a weight, in the 256ths a scene's pixels are mixed by: tens of
/// thousands of them a frame, so their channels stay whole numbers.
const WHOLE: u32 = 256;

fn weight(share: f64) -> u32 {
    (share.clamp(0.0, 1.0) * f64::from(WHOLE)).round() as u32
}

impl Paint {
    /// `self` with `over` laid on it at `alpha` (`0.0` none, `1.0` all of it).
    pub(crate) fn mix(self, over: Self, alpha: f64) -> Self {
        let a = weight(alpha);
        let ch = |under: u8, over: u8| {
            let sum = u32::from(under) * (WHOLE - a) + u32::from(over) * a;
            u8::try_from((sum + WHOLE / 2) / WHOLE).unwrap_or(u8::MAX)
        };
        Self(ch(self.0, over.0), ch(self.1, over.1), ch(self.2, over.2))
    }

    /// `self` with `light` falling on it: each channel moves toward full by
    /// as much as the light holds of it, so light adds and never darkens.
    pub(crate) fn lit(self, light: Self, strength: f64) -> Self {
        let s = weight(strength);
        let full = 255 * WHOLE;
        let ch = |under: u8, light: u8| {
            let gains = u32::from(255 - under) * u32::from(light) * s;
            let lit = u32::from(under) + (gains + full / 2) / full;
            u8::try_from(lit).unwrap_or(u8::MAX)
        };
        Self(
            ch(self.0, light.0),
            ch(self.1, light.1),
            ch(self.2, light.2),
        )
    }

    /// `self` with `by` of its light taken away.
    pub(crate) fn shaded(self, by: f64) -> Self {
        self.mix(Self(0, 0, 0), by)
    }

    /// How far apart two colours are, as a squared distance.
    pub(crate) fn distance(self, other: Self) -> u32 {
        let ch = |a: u8, b: u8| u32::from(a.abs_diff(b)).pow(2);
        ch(self.0, other.0) + ch(self.1, other.1) + ch(self.2, other.2)
    }

    /// The average of `paints`; black for none.
    pub(crate) fn mean(paints: &[Self]) -> Self {
        let n = u32::try_from(paints.len()).unwrap_or(u32::MAX).max(1);
        let ch = |of: fn(&Self) -> u8| {
            let sum: u32 = paints.iter().map(|p| u32::from(of(p))).sum();
            u8::try_from((sum + n / 2) / n).unwrap_or(u8::MAX)
        };
        Self(ch(|p| p.0), ch(|p| p.1), ch(|p| p.2))
    }

    /// How light it looks, from 0 to 255.
    fn light(self) -> f64 {
        let [red, green, blue] = [self.0, self.1, self.2].map(f64::from);
        0.114f64.mul_add(blue, 0.299f64.mul_add(red, 0.587 * green))
    }

    /// The colour this tier draws it in. The 256 colours hold no dark blue or
    /// brown but the cube's own, so there a dark paint's hue is drawn out
    /// first: a night sky snaps to blue, never to gray.
    pub(crate) fn color(self) -> Color {
        let Self(r, g, b) = self;
        match tier() {
            Tier::Full => Color::Rgb(r, g, b),
            Tier::Compatible => {
                let light = self.light();
                let drawn_out = 0.9f64.mul_add((1.0 - light / 110.0).max(0.0), 1.0);
                let ch = |v: u8| (f64::from(v) - light).mul_add(drawn_out, light).round() as u8;
                Color::Indexed(nearest_index((ch(r), ch(g), ch(b))))
            }
        }
    }

    /// The paint a terminal shows for [`Self::color`].
    fn drawn(self) -> Self {
        match self.color() {
            Color::Indexed(index) => {
                let (r, g, b) = standard_palette_rgb(index);
                Self(r, g, b)
            }
            _ => self,
        }
    }
}

/// The colours the recap's scenes are painted in. Every one is named for what it
/// paints, or for its colour where several things share it; a scene reaches for
/// no colour that is not here.
pub(crate) mod scene {
    use super::super::wrapped::{Family, Tone};
    use super::{CLAWD, Paint};

    /// Round the picture: the dark the house lights leave.
    pub(crate) const HOUSE: Paint = Paint(8, 8, 13);
    pub(crate) const SHADOW: Paint = Paint(5, 5, 11);
    pub(crate) const INK: Paint = Paint(8, 7, 12);
    pub(crate) const WHITE: Paint = Paint(255, 255, 255);

    // Sentences.
    pub(crate) const CREAM: Paint = Paint(255, 248, 228);
    pub(crate) const MOONLIT: Paint = Paint(212, 222, 255);
    pub(crate) const GOLD: Paint = Paint(255, 209, 102);
    pub(crate) const MINT: Paint = Paint(158, 232, 182);
    /// The strokes beside a speaking face.
    pub(crate) const VOICE: Paint = Paint(238, 231, 212);

    // Progress line.
    pub(crate) const DONE: Paint = Paint(176, 104, 78);
    pub(crate) const CURRENT: Paint = Paint(255, 214, 140);
    pub(crate) const AHEAD: Paint = Paint(62, 64, 84);

    // Creatures.
    pub(crate) const HAIKU: Paint = Paint(255, 178, 134);
    pub(crate) const WHALE: Paint = Paint(74, 122, 240);
    pub(crate) const WHALE_BELLY: Paint = Paint(190, 205, 244);
    pub(crate) const OWL: Paint = Paint(88, 186, 140);
    pub(crate) const OWL_WING: Paint = Paint(58, 124, 94);
    pub(crate) const OWL_BELLY: Paint = Paint(170, 216, 186);
    pub(crate) const OWL_EYE: Paint = Paint(250, 244, 226);
    pub(crate) const BEAK: Paint = Paint(244, 184, 92);
    pub(crate) const RABBIT: Paint = Paint(190, 132, 238);
    pub(crate) const RABBIT_PALE: Paint = Paint(226, 208, 242);
    pub(crate) const PINK: Paint = Paint(255, 156, 186);
    pub(crate) const JELLY: Paint = Paint(222, 240, 224);
    pub(crate) const JELLY_FRILL: Paint = Paint(244, 234, 212);
    pub(crate) const JELLY_ARM: Paint = Paint(132, 156, 164);
    /// One tint per guest family, round again past the last.
    const GUESTS: [Paint; 6] = [
        Paint(94, 206, 214),
        Paint(236, 118, 118),
        Paint(228, 196, 96),
        Paint(150, 168, 244),
        Paint(240, 150, 204),
        Paint(158, 206, 106),
    ];
    pub(crate) const BOW: Paint = Paint(196, 34, 62);
    pub(crate) const CAP: Paint = Paint(98, 116, 214);
    pub(crate) const CAP_PALE: Paint = Paint(212, 214, 240);

    // Skies, each from its top to the horizon, dark enough all the way down
    // for pale words to read on them.
    pub(crate) const NIGHT: [Paint; 2] = [Paint(8, 10, 32), Paint(42, 48, 108)];
    pub(crate) const DAWN: [Paint; 2] = [Paint(34, 42, 96), Paint(126, 68, 94)];
    pub(crate) const DAY: [Paint; 2] = [Paint(20, 56, 108), Paint(44, 94, 142)];
    pub(crate) const DUSK: [Paint; 2] = [Paint(34, 26, 80), Paint(128, 54, 84)];
    pub(crate) const STAR: Paint = Paint(190, 200, 236);
    pub(crate) const MOON: Paint = Paint(232, 224, 186);
    pub(crate) const MOONLIGHT: Paint = Paint(120, 134, 214);
    pub(crate) const SUN: Paint = Paint(255, 216, 120);
    pub(crate) const CLOUD: Paint = Paint(214, 228, 242);

    // The desk by the window.
    pub(crate) const ROOM: Paint = Paint(24, 18, 40);
    pub(crate) const ROOM_SEAM: Paint = Paint(17, 13, 30);
    pub(crate) const WOOD: [Paint; 3] = [Paint(150, 98, 74), Paint(124, 72, 50), Paint(78, 46, 34)];
    pub(crate) const DESK: [Paint; 3] = [Paint(156, 92, 66), Paint(132, 70, 42), Paint(82, 46, 28)];
    pub(crate) const DESK_FRONT: [Paint; 2] = [Paint(44, 30, 28), Paint(22, 18, 20)];
    pub(crate) const CASE: Paint = Paint(50, 48, 60);
    pub(crate) const CASE_LIT: Paint = Paint(84, 88, 104);
    pub(crate) const CLOCK_FACE: Paint = Paint(28, 9, 12);
    pub(crate) const CLOCK_LED: Paint = Paint(255, 90, 66);
    pub(crate) const SCREEN: [Paint; 2] = [Paint(20, 44, 88), Paint(13, 27, 58)];
    pub(crate) const SCREEN_LIGHT: Paint = Paint(92, 138, 232);
    pub(crate) const FOLDER: [Paint; 3] = [
        Paint(226, 168, 78),
        Paint(255, 212, 96),
        Paint(196, 142, 64),
    ];
    pub(crate) const CODE: [Paint; 4] = [
        Paint(120, 190, 250),
        Paint(250, 184, 110),
        Paint(146, 226, 160),
        Paint(190, 164, 250),
    ];
    pub(crate) const KEYS: [Paint; 3] = [
        Paint(148, 156, 190),
        Paint(116, 122, 152),
        Paint(70, 74, 100),
    ];
    pub(crate) const MUG: Paint = Paint(186, 176, 160);
    pub(crate) const STEAM: Paint = Paint(120, 120, 144);
    pub(crate) const LAMP: Paint = Paint(255, 154, 84);
    pub(crate) const LAMP_RIM: Paint = Paint(255, 246, 190);
    pub(crate) const LAMP_STEM: Paint = Paint(122, 92, 70);
    pub(crate) const LAMPLIGHT: Paint = Paint(255, 140, 70);

    // Card 2: Size (library backdrop, 200K context window frame, ornate books).
    pub(crate) const LIBRARY: [Paint; 2] = [Paint(12, 22, 20), Paint(24, 36, 30)];
    pub(crate) const SHELF_BACK: Paint = Paint(17, 29, 25);
    pub(crate) const SHELF_LEDGE: Paint = Paint(34, 44, 38);
    pub(crate) const CTX_FRAME: Paint = Paint(86, 214, 236);
    pub(crate) const CTX_GLOW: Paint = Paint(56, 178, 210);
    pub(crate) const CTX_FILL: Paint = Paint(14, 32, 42);
    pub(crate) const CTX_BADGE_BG: Paint = Paint(12, 22, 32);
    pub(crate) const BOOK_COVERS: [Paint; 6] = [
        Paint(192, 58, 66),
        Paint(58, 114, 204),
        Paint(52, 150, 98),
        Paint(208, 134, 52),
        Paint(132, 74, 166),
        Paint(46, 122, 138),
    ];
    pub(crate) const BOOK_RING_COVER: Paint = Paint(48, 82, 122);
    pub(crate) const BOOK_PAGES: Paint = Paint(232, 220, 194);
    pub(crate) const BOOK_CLASP: Paint = Paint(244, 196, 86);
    pub(crate) const SPARKLE: Paint = Paint(255, 238, 164);

    // Card 3: Hours (city skyline and apartment building across night, dawn, day).
    pub(crate) const CITY_NIGHT: [Paint; 2] = [Paint(18, 22, 44), Paint(28, 32, 58)];
    pub(crate) const CITY_DAWN: [Paint; 2] = [Paint(46, 36, 68), Paint(68, 48, 84)];
    pub(crate) const CITY_DAY: [Paint; 2] = [Paint(64, 92, 126), Paint(94, 116, 144)];
    pub(crate) const BLDG_NIGHT: [Paint; 2] = [Paint(34, 38, 62), Paint(54, 58, 86)];
    pub(crate) const BLDG_DAWN: [Paint; 2] = [Paint(58, 46, 74), Paint(92, 70, 94)];
    pub(crate) const BLDG_DAY: [Paint; 2] = [Paint(102, 112, 134), Paint(142, 150, 170)];
    pub(crate) const APT_WALL: [Paint; 2] = [Paint(248, 214, 126), Paint(214, 154, 78)];
    pub(crate) const APT_DARK: Paint = Paint(18, 20, 38);
    pub(crate) const PANE_SLEEP: Paint = Paint(20, 24, 44);
    pub(crate) const CURTAIN: Paint = Paint(40, 44, 72);
    pub(crate) const PANE_DAY: Paint = Paint(132, 182, 224);
    pub(crate) const PANE_DAY_TRIM: Paint = Paint(202, 224, 242);

    // Card 4: Streak (twilight sky, rolling hills, path, lanterns, cozy bed).
    pub(crate) const TWILIGHT: [Paint; 2] = [Paint(28, 24, 66), Paint(96, 56, 98)];
    pub(crate) const HILL_FAR: Paint = Paint(18, 34, 40);
    pub(crate) const HILL_DARK: Paint = Paint(22, 46, 36);
    pub(crate) const HILL_MID: Paint = Paint(32, 64, 46);
    pub(crate) const HILL_LIT: Paint = Paint(46, 84, 54);
    pub(crate) const PATH_BASE: Paint = Paint(94, 80, 62);
    pub(crate) const PATH_LIT: Paint = Paint(134, 114, 86);
    pub(crate) const LANTERN_POST: Paint = Paint(48, 52, 62);
    pub(crate) const LANTERN_CORE: Paint = Paint(255, 248, 206);
    pub(crate) const LANTERN_GLOW: Paint = Paint(255, 184, 72);
    pub(crate) const LANTERN_DARK: Paint = Paint(66, 74, 96);
    pub(crate) const BED_FRAME: Paint = Paint(118, 72, 46);
    pub(crate) const BLANKET: Paint = Paint(86, 116, 198);
    pub(crate) const BLANKET_STRIPE: Paint = Paint(164, 188, 236);
    pub(crate) const PILLOW: Paint = Paint(236, 230, 218);

    // Card 5: The Day (time-lapse sky, brick wall, colorful mugs, laptop).
    pub(crate) const LAPSE_MORNING: [Paint; 2] = [Paint(28, 74, 134), Paint(116, 168, 204)];
    pub(crate) const LAPSE_NOON: [Paint; 2] = [Paint(22, 64, 124), Paint(96, 154, 204)];
    pub(crate) const LAPSE_SUNSET: [Paint; 2] = [Paint(56, 38, 96), Paint(232, 116, 84)];
    pub(crate) const WALL_TOP: Paint = Paint(132, 92, 66);
    pub(crate) const WALL_BRICK: Paint = Paint(108, 68, 48);
    pub(crate) const WALL_MORTAR: Paint = Paint(66, 44, 34);
    pub(crate) const TIMELINE_BG: Paint = Paint(20, 18, 28);
    pub(crate) const MUG_PALETTE: [Paint; 6] = [
        Paint(102, 194, 152),
        Paint(224, 126, 88),
        Paint(98, 164, 224),
        Paint(238, 194, 86),
        Paint(226, 112, 136),
        Paint(216, 212, 198),
    ];
    pub(crate) const LAPTOP: [Paint; 2] = [Paint(118, 126, 146), Paint(168, 214, 255)];

    // Card 6: the eras (a house cut open, a floor to an era, the street).
    pub(crate) const HOUSE_BEAM: Paint = Paint(96, 54, 42);
    pub(crate) const FLOOR_WATER: [Paint; 2] = [Paint(84, 128, 196), Paint(52, 86, 150)];
    pub(crate) const FLOOR_PLAIN: [Paint; 2] = [Paint(146, 132, 136), Paint(104, 92, 104)];
    pub(crate) const FLOOR_UNLIT: Paint = Paint(26, 22, 36);
    pub(crate) const WINDOW_FRAME: Paint = Paint(236, 226, 200);
    pub(crate) const STREET: [Paint; 2] = [Paint(30, 50, 52), Paint(16, 28, 34)];
    pub(crate) const STREET_EDGE: Paint = Paint(92, 132, 112);

    // Card 7: the bill (a theatre, price tags, the ticket).
    pub(crate) const BACKSTAGE: [Paint; 2] = [Paint(34, 10, 24), Paint(66, 18, 36)];
    pub(crate) const CURTAINS: [Paint; 2] = [Paint(128, 26, 38), Paint(84, 14, 28)];
    pub(crate) const BOARDS: [Paint; 2] = [Paint(176, 118, 76), Paint(92, 56, 38)];
    pub(crate) const TICKET: Paint = Paint(244, 234, 206);
    pub(crate) const TICKET_EDGE: Paint = Paint(196, 182, 152);
    pub(crate) const TICKET_INK: Paint = Paint(42, 32, 40);
    pub(crate) const TICKET_NOTE: Paint = Paint(110, 96, 100);
    pub(crate) const TOTAL_INK: Paint = Paint(198, 62, 38);
    pub(crate) const TOP_HAT: Paint = Paint(24, 22, 36);

    // Card 8: your type (the dealer's room, the green table, the dealt card,
    // and the eight pictures a card face can hold).
    pub(crate) const PARLOR: [Paint; 2] = [Paint(58, 28, 50), Paint(26, 13, 26)];
    pub(crate) const FELT: [Paint; 2] = [Paint(40, 128, 84), Paint(16, 66, 44)];
    pub(crate) const FELT_RAIL: Paint = Paint(98, 56, 36);
    pub(crate) const SHADE: Paint = Paint(52, 152, 98);
    pub(crate) const SHADE_RIM: Paint = Paint(255, 240, 198);
    pub(crate) const VISOR: Paint = Paint(66, 172, 108);
    pub(crate) const CARD_BACK: [Paint; 2] = [Paint(122, 70, 168), Paint(64, 32, 100)];
    /// The card's gold frame: its lit edge, its face, its shaded edge.
    pub(crate) const CARD_GOLD: [Paint; 3] = [
        Paint(255, 234, 160),
        Paint(228, 172, 74),
        Paint(146, 96, 36),
    ];
    /// The plain panel the card's words stand on.
    pub(crate) const CARD_FACE: Paint = Paint(20, 18, 36);
    pub(crate) const CARD_TAB: Paint = Paint(38, 32, 60);
    pub(crate) const CARD_HASH: Paint = Paint(204, 152, 86);
    pub(crate) const PIN: Paint = Paint(226, 62, 74);
    pub(crate) const SUNRISE: [Paint; 2] = [Paint(70, 46, 112), Paint(240, 136, 96)];
    pub(crate) const ALARM: Paint = Paint(228, 74, 66);
    pub(crate) const HAND: Paint = Paint(228, 74, 66);
    pub(crate) const RACE_SKY: [Paint; 2] = [Paint(70, 132, 200), Paint(150, 196, 230)];
    pub(crate) const INFIELD: Paint = Paint(70, 150, 82);
    pub(crate) const TICK: Paint = Paint(70, 150, 82);
    pub(crate) const TRACK: Paint = Paint(186, 84, 62);
    pub(crate) const SEA: [Paint; 2] = [Paint(48, 170, 196), Paint(28, 118, 166)];
    pub(crate) const SAND: Paint = Paint(236, 206, 140);
    pub(crate) const UMBRELLA: [Paint; 2] = [Paint(232, 70, 78), Paint(250, 244, 232)];
    pub(crate) const VELVET: [Paint; 2] = [Paint(52, 20, 70), Paint(30, 12, 44)];
    pub(crate) const GEMS: [Paint; 6] = [
        Paint(96, 226, 236),
        Paint(244, 92, 128),
        Paint(132, 232, 112),
        Paint(255, 200, 70),
        Paint(160, 120, 255),
        Paint(255, 140, 64),
    ];
    pub(crate) const ROSE: [Paint; 2] = [Paint(120, 40, 78), Paint(206, 96, 132)];
    pub(crate) const HEART: [Paint; 2] = [Paint(236, 40, 76), Paint(255, 150, 170)];
    pub(crate) const VOLT: [Paint; 2] = [Paint(10, 22, 70), Paint(26, 92, 170)];
    pub(crate) const STREAK: Paint = Paint(170, 236, 255);
    pub(crate) const BOLT: Paint = Paint(255, 230, 60);
    pub(crate) const WATCH: Paint = Paint(196, 204, 220);
    pub(crate) const POLE: Paint = Paint(196, 204, 220);
    pub(crate) const CAFE: [Paint; 2] = [Paint(112, 70, 46), Paint(150, 98, 62)];
    pub(crate) const CHALK: [Paint; 2] = [Paint(30, 58, 46), Paint(214, 226, 216)];
    pub(crate) const IVORY: Paint = Paint(246, 240, 226);
    pub(crate) const STOOL: Paint = Paint(200, 64, 58);

    // Card 9: the poster (a framed dusk sheet, the share bar's words).
    pub(crate) const POSTER_SKY: [Paint; 2] = [Paint(36, 24, 70), Paint(112, 58, 102)];
    pub(crate) const POSTER_RIM: Paint = Paint(240, 196, 112);
    pub(crate) const POSTER_RIM_DARK: Paint = Paint(150, 102, 58);

    /// The least squared distance between two neighbouring poster fills as
    /// drawn: under it, two of the 256 colours' grays read as one segment.
    const POSTER_APART: u32 = 600;

    /// A family's poster tint after a segment filled with `previous`: its own
    /// colour, else that colour bent toward white, else toward black, the first
    /// whose fill reads apart from `previous` once drawn.
    pub(crate) fn poster_tint(of: Family, previous: Option<Paint>) -> Paint {
        let tint = family(of);
        [tint, tint.mix(WHITE, 0.5)]
            .into_iter()
            .find(|&tint| {
                previous.is_none_or(|previous| {
                    poster_fill(tint).drawn().distance(previous.drawn()) >= POSTER_APART
                })
            })
            .unwrap_or_else(|| tint.shaded(0.4))
    }

    /// The strip fill of a tinted poster segment.
    pub(crate) fn poster_fill(tint: Paint) -> Paint {
        tint.shaded(0.22)
    }

    /// The legend ink of a tinted poster segment, lifted over the brightest
    /// rays of the dusk sheet.
    pub(crate) fn poster_ink(tint: Paint) -> Paint {
        brighten(tint).mix(WHITE, 0.42)
    }

    // Card 10: the goodbye (ridges, the floppy, the glow, the thought cloud).
    pub(crate) const RIDGE: [Paint; 2] = [Paint(70, 50, 104), Paint(40, 32, 72)];
    pub(crate) const GROUND_STRIP: Paint = Paint(200, 134, 84);
    pub(crate) const FLOPPY: [Paint; 3] = [
        Paint(44, 50, 82),
        Paint(196, 200, 216),
        Paint(250, 240, 214),
    ];
    /// The light at the right edge of the picture.
    pub(crate) const GLOW: Paint = Paint(104, 186, 238);
    /// Its far edge, and its middle.
    pub(crate) const GLOW_HALO: Paint = Paint(58, 118, 208);
    pub(crate) const GLOW_CORE: Paint = Paint(226, 244, 255);
    /// The thought cloud, the shade under it, its ink, the eyes in it, and
    /// their passing crest.
    pub(crate) const THOUGHT: Paint = Paint(230, 240, 252);
    pub(crate) const THOUGHT_SHADE: Paint = Paint(174, 194, 232);
    pub(crate) const THOUGHT_INK: Paint = Paint(38, 30, 44);
    pub(crate) const THOUGHT_EYE: Paint = Paint(24, 88, 170);
    pub(crate) const THOUGHT_EYE_CREST: Paint = Paint(46, 132, 208);
    pub(crate) const CARET: Paint = Paint(74, 144, 226);
    /// The sky the evening ends in, from its top to the horizon.
    pub(crate) const NIGHTFALL: [Paint; 2] = [Paint(7, 9, 30), Paint(38, 46, 104)];
    pub(crate) const RIDGE_NIGHT: [Paint; 2] = [Paint(22, 20, 46), Paint(12, 12, 28)];
    pub(crate) const GROUND_NIGHT: Paint = Paint(108, 116, 158);
    pub(crate) const CLAWD_NIGHT: Paint = Paint(168, 98, 96);

    // The compactor (a workshop, the machine, its cartridge).
    pub(crate) const WORKSHOP: [Paint; 2] = [Paint(20, 14, 28), Paint(40, 26, 38)];
    pub(crate) const STEEL: [Paint; 3] =
        [Paint(96, 106, 142), Paint(54, 62, 92), Paint(28, 32, 52)];
    pub(crate) const BRASS: [Paint; 2] = [Paint(240, 188, 96), Paint(172, 114, 54)];
    pub(crate) const CHAMBER: Paint = Paint(14, 12, 22);
    pub(crate) const GAUGE: [Paint; 2] = [Paint(110, 204, 255), Paint(38, 112, 226)];
    pub(crate) const LED: [Paint; 3] = [
        Paint(150, 240, 190),
        Paint(150, 240, 190),
        Paint(255, 120, 96),
    ];
    pub(crate) const LEVER_KNOB: Paint = Paint(222, 70, 56);
    pub(crate) const LAMP_SHADE: Paint = Paint(92, 168, 112);
    pub(crate) const CARTRIDGE: Paint = Paint(20, 18, 30);

    /// A family's own colour, in its creature and in its name.
    pub(crate) fn family(family: Family) -> Paint {
        match family {
            Family::Claude => CLAWD,
            Family::Haiku => HAIKU,
            Family::DeepSeek => WHALE,
            Family::Glm => OWL,
            Family::Qwen => RABBIT,
            Family::Gpt => JELLY,
            Family::Guest(i) => GUESTS[i % GUESTS.len()],
        }
    }

    /// The colour words are spoken in: a family's own, as bright as it gets
    /// and lifted toward white until a name reads on every sky.
    pub(crate) fn tone(tone: Tone) -> Paint {
        match tone {
            Tone::Cream => CREAM,
            Tone::Moon => MOONLIT,
            Tone::Gold => GOLD,
            Tone::Mint => MINT,
            Tone::Family(of) => brighten(family(of)),
        }
    }

    /// `paint` at full brightness, lifted toward white until its light reads
    /// on every sky.
    fn brighten(paint: Paint) -> Paint {
        let Paint(r, g, b) = paint;
        let full = 255.0 / f64::from(r.max(g).max(b).max(1));
        let ch = |v: u8| (f64::from(v) * full).round() as u8;
        let bright = Paint(ch(r), ch(g), ch(b));
        let light = bright.light();
        bright.mix(WHITE, ((180.0 - light) / (255.0 - light)).max(0.12))
    }
}

// ── Marks (tier-independent) ──────────────────────────────────────────────────

/// Selection caret, drawn only inside the focused pane.
pub(crate) const CARET: &str = "❯";
/// Filled status dot — active / online.
pub(crate) const DOT_ON: &str = "●";
/// Hollow status dot — inactive / disconnected.
pub(crate) const DOT_OFF: &str = "○";
/// Done / captured mark.
pub(crate) const DONE: &str = "✓";
/// Collapsed disclosure arrow.
pub(crate) const DISCLOSURE_SHUT: &str = "▶";
/// Expanded disclosure arrow.
pub(crate) const DISCLOSURE_OPEN: &str = "▼";
/// Heavy vertical: the toast's left bar and the scrollbar's thumb.
pub(crate) const BAR: &str = "┃";
/// Scrollbar track.
pub(crate) const TRACK: &str = "┊";
/// Static waiting mark — `queued` / `idle`.
pub(crate) const WAITING: &str = "◌";
/// Ticked checkbox of a multi-select row.
pub(crate) const CHECKBOX_ON: &str = "[x]";
/// Unticked checkbox of a multi-select row.
pub(crate) const CHECKBOX_OFF: &str = "[ ]";

// ── Toggle glyphs (tier-sensitive) ────────────────────────────────────────────

/// Toggle switch in the **on** state.
/// `full`: `─●`  `compatible`: `[on]`
pub(crate) fn toggle_on() -> &'static str {
    match tier() {
        Tier::Full => "─●",
        Tier::Compatible => "[on]",
    }
}

/// Toggle switch in the **off** state.
/// `full`: `○─`  `compatible`: `[off]`
pub(crate) fn toggle_off() -> &'static str {
    match tier() {
        Tier::Full => "○─",
        Tier::Compatible => "[off]",
    }
}

// Claude Code's working-line marks, in its default terminals and in the set it
// draws when `TERM` is `xterm-ghostty`.
const CLAUDE_WORKING_FRAMES: [&str; 6] = ["·", "✢", "*", "✶", "✻", "✽"];
const CLAUDE_WORKING_FRAMES_GHOSTTY: [&str; 6] = ["·", "✢", "✳", "✶", "✻", "✻"];
const CLAUDE_WORKING_PERIOD_MS: u64 = 2_000;
const CLAUDE_WORKING_SNAP_MS: u64 = 64;

/// The active claude account's mark `elapsed_ms` into its working animation:
/// six frames over a 2 s period, eased in and out by a cosine.
pub(crate) fn active_claude_frame(elapsed_ms: u64, ghostty: bool) -> &'static str {
    let phase =
        elapsed_ms / CLAUDE_WORKING_SNAP_MS * CLAUDE_WORKING_SNAP_MS % CLAUDE_WORKING_PERIOD_MS;
    let turn = std::f64::consts::TAU * phase as f64 / CLAUDE_WORKING_PERIOD_MS as f64;
    let index = ((1.0 - turn.cos()) / 2.0 * 5.0).round() as usize;
    let frames = if ghostty {
        &CLAUDE_WORKING_FRAMES_GHOSTTY
    } else {
        &CLAUDE_WORKING_FRAMES
    };
    frames[index.min(frames.len() - 1)]
}

/// The mark an active claude account rests on while it spends nothing.
pub(crate) fn active_claude_rest() -> &'static str {
    CLAUDE_WORKING_FRAMES[4]
}

/// The active codex account's mark. Static on both tiers.
pub(crate) fn active_codex_mark() -> &'static str {
    "⏣"
}

/// An active claude account while the client-token store holds a token for it.
/// Static: only the claude account's own mark moves.
pub(crate) fn active_shunt_mark() -> &'static str {
    "⥋"
}

/// Gutter glyph for a row in edit mode — replaces the `❯` selection caret while
/// a text/stepper field is being typed into. Same on both tiers.
pub(crate) fn edit_glyph() -> &'static str {
    "✎"
}

/// Compact blocked-reason marker for a dead login credential — `AuthBroken`
/// and `KeyRejected` deliberately share it (the detail pill and the help-modal
/// legend carry which credential class failed). Same on both tiers.
pub(crate) fn dead_credential_glyph() -> &'static str {
    "×"
}

// ── Style helpers ─────────────────────────────────────────────────────────────

pub(crate) fn base() -> Style {
    Style::default().fg(text_color()).bg(surface_fill())
}

/// Plain body text — foreground only.
pub(crate) fn body() -> Style {
    Style::default().fg(text_color())
}

/// Hairline chrome — tooltip `└ ` leaders and borders at `line_color()`.
pub(crate) fn line() -> Style {
    Style::default().fg(line_color())
}

/// Stronger line color — empty-gauge track and structural fills above `line_color()`.
pub(crate) fn line_strong() -> Style {
    Style::default().fg(line_strong_color())
}

pub(crate) fn dim() -> Style {
    Style::default().fg(text_dim_color())
}

pub(crate) fn faint() -> Style {
    Style::default().fg(text_faint_color())
}

/// Eyebrow label — bold + dim.
pub(crate) fn label() -> Style {
    Style::default()
        .fg(text_dim_color())
        .add_modifier(Modifier::BOLD)
}

/// Eyebrow label while focus rests in its section — bold + text.
pub(crate) fn label_active() -> Style {
    body().add_modifier(Modifier::BOLD)
}

pub(crate) fn accent() -> Style {
    Style::default().fg(accent_color())
}

pub(crate) fn warning() -> Style {
    Style::default().fg(warning_color())
}

pub(crate) fn danger() -> Style {
    Style::default().fg(danger_color())
}

/// Background for the selected list row.
pub(crate) fn selected_row() -> Style {
    Style::default().bg(bg_hover())
}

/// Utilization color: dim <60%, warning 60–80%, danger >80%.
pub(crate) fn util_color(pct: f64) -> Color {
    let pct = pct.clamp(0.0, 100.0);
    if pct >= 80.0 {
        danger_color()
    } else if pct >= 60.0 {
        warning_color()
    } else {
        text_dim_color()
    }
}

/// `util_color` as a ready-to-use foreground style.
pub(crate) fn util(pct: f64) -> Style {
    Style::default().fg(util_color(pct))
}

/// Sapphire info accent; spinner color for refresh ops.
pub(crate) fn info() -> Style {
    Style::default().fg(info_color())
}

/// Catppuccin green — success tint; spinner color for auto-start.
pub(crate) fn success() -> Style {
    Style::default().fg(success_color())
}

#[cfg(test)]
#[path = "../../tests/inline/tui_theme.rs"]
mod tests;
