//! Presentation text. Display floors, so a player never sees an amount they
//! cannot afford, and uses integer arithmetic only.

use crate::BigNum;
use crate::arith::POW10;
use crate::text::write_u64;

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

/// Write `n / 10^places` as decimal text into `out`, stripping trailing zeros and point.
fn write_plain(out: &mut [u8], n: u64, places: u32) -> usize {
    let scale = POW10[places as usize] as u64;
    let (whole, mut fraction) = (n / scale, n % scale);
    let mut pos = write_u64(out, 0, whole);
    if fraction != 0 {
        out[pos] = b'.';
        pos += 1;
        let width = places as usize;
        for slot in out[pos..pos + width].iter_mut().rev() {
            *slot = b'0' + (fraction % 10) as u8;
            fraction /= 10;
        }
        pos += width;
        while out[pos - 1] == b'0' {
            pos -= 1;
        }
    }
    pos
}

/// Write the floored mantissa of `sig × 10^(int_digits − 18)` into `out`.
fn write_mantissa(out: &mut [u8], sig: u64, int_digits: u32, digits: u32) -> usize {
    let places = digits.max(int_digits) - int_digits;
    let n = sig / POW10[(18 - int_digits - places) as usize] as u64;
    write_plain(out, n, places)
}

/// Write letter pair `index` (`0` is `aa`, `675` is `zz`) into `out` at `pos`.
fn write_letter_pair(out: &mut [u8], pos: usize, index: u64) -> usize {
    out[pos] = b'a' + (index / 26) as u8;
    out[pos + 1] = b'a' + (index % 26) as u8;
    pos + 2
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
        let mut buf = [0u8; 40];
        let len = if self.exp < 0 {
            let places = (digits as i128 - self.exp as i128 - 1).min(6);
            let shift = 17 - self.exp as i128 - places;
            let n = if shift > 18 {
                0
            } else {
                self.sig / POW10[shift as usize] as u64
            };
            if n == 0 {
                return "0".to_string();
            }
            write_plain(&mut buf, n, places as u32)
        } else if self.exp < 3 {
            write_mantissa(&mut buf, self.sig, self.exp as u32 + 1, digits)
        } else {
            let group = (self.exp / 3) as u64;
            let grouped_digits = (self.exp % 3) as u32 + 1;
            match notation {
                Notation::Suffix if group <= SUFFIXES.len() as u64 => {
                    let pos = write_mantissa(&mut buf, self.sig, grouped_digits, digits);
                    let suffix = SUFFIXES[group as usize - 1].as_bytes();
                    buf[pos..pos + suffix.len()].copy_from_slice(suffix);
                    pos + suffix.len()
                }
                Notation::Suffix if group <= LAST_SUFFIX_GROUP => {
                    let pos = write_mantissa(&mut buf, self.sig, grouped_digits, digits);
                    write_letter_pair(&mut buf, pos, group - SUFFIXES.len() as u64 - 1)
                }
                Notation::Letters if group <= LAST_LETTER_GROUP => {
                    let pos = write_mantissa(&mut buf, self.sig, grouped_digits, digits);
                    write_letter_pair(&mut buf, pos, group - 1)
                }
                Notation::Engineering => {
                    let mut pos = write_mantissa(&mut buf, self.sig, grouped_digits, digits);
                    buf[pos] = b'e';
                    pos += 1;
                    write_u64(&mut buf, pos, group * 3)
                }
                _ => {
                    let mut pos = write_mantissa(&mut buf, self.sig, 1, digits);
                    buf[pos] = b'e';
                    pos += 1;
                    write_u64(&mut buf, pos, self.exp as u64)
                }
            }
        };
        core::str::from_utf8(&buf[..len]).expect("ASCII").to_owned()
    }
}
