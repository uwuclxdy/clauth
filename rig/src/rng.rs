//! The crate's only random source: splitmix64 streams forked per item, so the
//! plan of item `n` depends on the seed and `n` alone and never on what was
//! drawn before it. No clock, no OS entropy.

use std::fmt::Write as _;

/// One splitmix64 stream.
#[derive(Clone, Copy, Debug)]
pub struct Rng(u64);

const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

impl Rng {
    /// The root stream of a seed.
    pub const fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(GOLDEN))
    }

    /// An independent stream for item `n` of this home.
    pub fn derive(self, n: u64) -> Self {
        Self(mix(self.0 ^ n.wrapping_mul(GOLDEN)))
    }

    /// The next value of the stream.
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(GOLDEN);
        mix(self.0)
    }

    /// Uniform in `lo..hi` (empty ranges answer `lo`).
    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        if hi <= lo {
            return lo;
        }
        lo + self.next_u64() % (hi - lo)
    }

    /// Uniform in `lo..hi` as a `usize`, clamped to `usize::MAX` past it.
    pub fn span(&mut self, lo: usize, hi: usize) -> usize {
        let lo = u64::try_from(lo).unwrap_or(u64::MAX);
        let hi = u64::try_from(hi).unwrap_or(u64::MAX);
        usize::try_from(self.range(lo, hi)).unwrap_or(usize::MAX)
    }

    /// True for `pct` draws in a hundred.
    pub fn chance(&mut self, pct: u8) -> bool {
        self.range(0, 100) < u64::from(pct)
    }

    /// `n` lowercase hex digits.
    pub fn hex(&mut self, n: usize) -> String {
        let mut out = String::with_capacity(n + 16);
        while out.len() < n {
            let _ = write!(out, "{:016x}", self.next_u64());
        }
        out.truncate(n);
        out
    }

    /// A uuid v4's shape: the version and variant bits set like a real one.
    pub fn uuid(&mut self) -> String {
        let mut b = [0u8; 16];
        b[..8].copy_from_slice(&self.next_u64().to_le_bytes());
        b[8..].copy_from_slice(&self.next_u64().to_le_bytes());
        b[6] = (b[6] & 0x0F) | 0x40;
        b[8] = (b[8] & 0x3F) | 0x80;
        let mut out = String::with_capacity(36);
        for (i, byte) in b.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                out.push('-');
            }
            let _ = write!(out, "{byte:02x}");
        }
        out
    }

    /// One of `xs`.
    pub fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs.get(self.span(0, xs.len())).copied().unwrap_or_default()
    }

    /// A standard normal draw (Box-Muller over two exact 53-bit uniforms).
    pub fn normal(&mut self) -> f64 {
        let u1 = unit(self.next_u64()).max(f64::MIN_POSITIVE);
        let u2 = unit(self.next_u64());
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}

/// A uniform in `0..1` with 53 exact bits.
fn unit(x: u64) -> f64 {
    f64::from_bits((x >> 11) | 0x3FF0_0000_0000_0000) - 1.0
}

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
