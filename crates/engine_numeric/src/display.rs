//! Presentation text. Display floors, so a player never sees an amount they
//! cannot afford, and uses integer arithmetic only.

use crate::BigNum;
use crate::arith::POW10;

/// How values of one thousand and above are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Notation {
    /// `K M B T Qa Qi Sx Sp Oc No Dc`, then letter pairs `aa ..= zz`; `Scientific` beyond.
    Suffix,
    /// `aa ..= zz` from one thousand; `Scientific` beyond.
    Letters,
    /// One integer digit: `1.23e45`.
    Scientific,
    /// Exponent a multiple of three: `12.3e45`.
    Engineering,
}

const SUFFIXES: [&str; 11] = ["K", "M", "B", "T", "Qa", "Qi", "Sx", "Sp", "Oc", "No", "Dc"];
/// The last group (thousands power) `Suffix` names: 11 words, then 676 pairs.
const LAST_SUFFIX_GROUP: u64 = 11 + 676;
/// The last group `Letters` names.
const LAST_LETTER_GROUP: u64 = 676;

/// `n / 10^places` as decimal text, trailing zeros and a trailing point stripped.
fn plain(n: u64, places: u32) -> String {
    let scale = POW10[places as usize] as u64;
    let (whole, fraction) = (n / scale, n % scale);
    let mut text = whole.to_string();
    if fraction != 0 {
        let mut digits = format!("{fraction:0width$}", width = places as usize);
        while digits.ends_with('0') {
            digits.pop();
        }
        text.push('.');
        text.push_str(&digits);
    }
    text
}

/// The floored mantissa of `sig × 10^(int_digits − 18)` (so with `int_digits`
/// integer digits), keeping `max(digits, int_digits)` significant digits.
fn mantissa(sig: u64, int_digits: u32, digits: u32) -> String {
    let places = digits.max(int_digits) - int_digits;
    let n = sig / POW10[(18 - int_digits - places) as usize] as u64;
    plain(n, places)
}

/// Letter pair number `index` (`0` is `aa`, `675` is `zz`).
fn letter_pair(index: u64) -> String {
    let (first, second) = (index / 26, index % 26);
    [(b'a' + first as u8) as char, (b'a' + second as u8) as char]
        .iter()
        .collect()
}

impl BigNum {
    /// Presentation text, floored: `digits` (clamped to `1..=6`) significant
    /// digits, at least the integer digits of the mantissa, trailing zeros stripped.
    ///
    /// Zero is `"0"`. Below one: plain decimal with at most six decimal places
    /// (`"0"` when that floors to nothing). Below one thousand: plain. From one
    /// thousand the notation decides: group `g = floor(exp / 3)` with a mantissa
    /// in `[1, 1000)`.
    pub fn display(self, notation: Notation, digits: u8) -> String {
        let digits = u32::from(digits.clamp(1, 6));
        if self.sig == 0 {
            return "0".to_string();
        }
        if self.exp < 0 {
            let places = (digits as i128 - self.exp as i128 - 1).min(6);
            let shift = 17 - self.exp as i128 - places;
            let n = if shift > 18 {
                0
            } else {
                self.sig / POW10[shift as usize] as u64
            };
            return if n == 0 {
                "0".to_string()
            } else {
                plain(n, places as u32)
            };
        }
        if self.exp < 3 {
            return mantissa(self.sig, self.exp as u32 + 1, digits);
        }
        let group = (self.exp / 3) as u64;
        let scientific = || format!("{}e{}", mantissa(self.sig, 1, digits), self.exp);
        let grouped = || mantissa(self.sig, (self.exp % 3) as u32 + 1, digits);
        match notation {
            Notation::Suffix if group <= SUFFIXES.len() as u64 => {
                grouped() + SUFFIXES[group as usize - 1]
            }
            Notation::Suffix if group <= LAST_SUFFIX_GROUP => {
                grouped() + &letter_pair(group - SUFFIXES.len() as u64 - 1)
            }
            Notation::Letters if group <= LAST_LETTER_GROUP => grouped() + &letter_pair(group - 1),
            Notation::Engineering => format!("{}e{}", grouped(), group * 3),
            _ => scientific(),
        }
    }
}
