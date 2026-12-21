#!/usr/bin/env python3
"""Independent oracle for engine_numeric::BigNum (docs/big-numbers.md, PS-N1 brief).

Python 3.9 standard library only. Exact operations come from the `decimal`
module (precision 18, ROUND_HALF_EVEN) plus the type's own range rule, applied
after every operation; transcendental expectations come from a separate
40-digit context and carry a tolerance.

    python3 scripts/dev/bignum-oracle.py --out test-assets/bignum/vectors.json
    python3 scripts/dev/bignum-oracle.py --check     # exit 1 unless the file is byte-identical
    python3 scripts/dev/bignum-oracle.py --stats     # vector counts per op
    python3 scripts/dev/bignum-oracle.py --stress 100000 --stress-dir DIR
                                                 # EI-029 stress files, never the committed file

The generator is deterministic: random.Random(20261026), driven only through
getrandbits so the stream is stable across Python versions.

Vector format (one vector per line):
  BigNum operands/results are canonical strings; f64 values are 0x + 16 hex digits
  of the IEEE bit pattern; integer operands are decimal strings; error results are
  "overflow", "divide_by_zero", "invalid", "none". A vector with "tol" is a
  transcendental: "expect" is a 36-digit decimal and the implementation must be
  within tol (relative for BigNum results, absolute for f64 results).
"""
import argparse
import json
import math
import os
import re
import struct
import sys
from collections import Counter
from decimal import (
    MAX_EMAX,
    MIN_EMIN,
    ROUND_CEILING,
    ROUND_FLOOR,
    ROUND_HALF_EVEN,
    Context,
    Decimal,
    DivisionByZero,
    InvalidOperation,
)
import random

SEED = 20261026
MAX_EXP = 9007199254740991
U64_MAX = 2 ** 64 - 1
F64_MAX_BITS = 0x7FEFFFFFFFFFFFFF

# Exact operations: 18 digits, ties to even, only InvalidOperation traps.
CTX = Context(prec=18, rounding=ROUND_HALF_EVEN, Emax=MAX_EMAX, Emin=MIN_EMIN, traps=[InvalidOperation])
# Transcendental truth: 40 digits.
HP = Context(prec=40, rounding=ROUND_HALF_EVEN, Emax=MAX_EMAX, Emin=MIN_EMIN, traps=[InvalidOperation, DivisionByZero])
# Wide context for display arithmetic (floor quantization, scaling).
WIDE = Context(prec=80, rounding=ROUND_FLOOR, Emax=MAX_EMAX, Emin=MIN_EMIN, traps=[InvalidOperation])

# Exact arithmetic on binary64 values (at most 767 significant digits) for the from_f64 tie model.
EXACT = Context(prec=1500, rounding=ROUND_HALF_EVEN, Emax=MAX_EMAX, Emin=MIN_EMIN, traps=[InvalidOperation])

ZERO = Decimal(0)
ONE = Decimal(1)
LENIENT = re.compile(r"([0-9]+)(?:\.([0-9]+))?(?:[eE]([+-]?[0-9]+))?")


# ---------------------------------------------------------------- randomness
class Rng:
    def __init__(self, seed):
        self.r = random.Random(seed)

    def bits(self, n):
        return self.r.getrandbits(n)

    def below(self, n):
        k = max(1, (n - 1).bit_length())
        while True:
            x = self.bits(k)
            if x < n:
                return x

    def range(self, lo, hi):  # inclusive
        return lo + self.below(hi - lo + 1)

    def choice(self, seq):
        return seq[self.below(len(seq))]

    def unit(self):
        return self.bits(53) / float(1 << 53)


# ------------------------------------------------------------ BigNum values
def bn(sig, exp):
    """A BigNum value: sig is 0 or an 18-digit integer, value = sig * 10^(exp-17)."""
    if sig == 0:
        return ZERO
    return Decimal((0, tuple(int(c) for c in str(sig)), exp - 17))


def lit(digits, e10):
    """Exact decimal digits * 10^e10 (any digit count)."""
    return Decimal((0, tuple(int(c) for c in str(digits)), e10))


def canon(d):
    """Canonical text of a Decimal holding at most 18 significant digits."""
    if d == 0:
        return "0"
    digits = "".join(map(str, d.as_tuple().digits)).rstrip("0")
    e = d.adjusted()
    assert len(d.as_tuple().digits) <= 18 and -MAX_EXP <= e <= MAX_EXP, "not a BigNum: %s" % d
    if 0 <= e <= 17 and len(digits) <= e + 1:
        return digits + "0" * (e + 1 - len(digits))
    text = digits[0] + ("." + digits[1:] if len(digits) > 1 else "")
    return text + "e" + str(e)


# Truth is computed at 40 digits and written at 36: the four guard digits keep the
# committed file byte-stable even if another libmpdec build differs in the last
# digit of ln/exp/power (documented as "almost always correctly rounded").
OUT = Context(prec=36, rounding=ROUND_HALF_EVEN, Emax=MAX_EMAX, Emin=MIN_EMIN, traps=[InvalidOperation])


def dec_str(d):
    """Scientific text of a (possibly signed) Decimal, rounded to 36 digits, for 'expect'."""
    if d == 0:
        return "0"
    d = OUT.plus(d)
    sign, digits, _ = d.as_tuple()
    ds = "".join(map(str, digits)).rstrip("0") or "0"
    text = ds[0] + ("." + ds[1:] if len(ds) > 1 else "") + "e" + str(d.adjusted())
    return ("-" if sign else "") + text


def norm(d):
    """Apply the type's range rule to a rounded result: Decimal, or an error name."""
    if d == 0:
        return ZERO
    adj = d.adjusted()
    if adj > MAX_EXP:
        return "overflow"
    if adj < -MAX_EXP:
        return ZERO
    return d


def enc(r):
    return canon(r) if isinstance(r, Decimal) else r


def hexbits(f):
    return "0x%016x" % struct.unpack("<Q", struct.pack("<d", f))[0]


def from_bits(bits):
    return struct.unpack("<d", struct.pack("<Q", bits))[0]


def bits_hex(bits):
    return "0x%016x" % bits


# ------------------------------------------------------------- the operations
def op_add(a, b):
    return norm(CTX.add(a, b))


def op_sub(a, b):
    if a < b:
        return "none"
    return norm(CTX.subtract(a, b))


def op_mul(a, b):
    return norm(CTX.multiply(a, b))


def op_div(a, b):
    if b == 0:
        return "divide_by_zero"
    if a == 0:
        return ZERO
    return norm(CTX.divide(a, b))


def op_powi(x, n):
    acc, base = ONE, x
    while True:
        if n & 1:
            acc = op_mul(acc, base)
            if isinstance(acc, str):
                return acc
        n >>= 1
        if n == 0:
            return acc
        base = op_mul(base, base)
        if isinstance(base, str):
            return base


MAX_TEXT = "9.99999999999999999e%d" % MAX_EXP


def sat(r):
    """saturating_*: overflow becomes MAX; other results are unchanged."""
    return MAX_TEXT if r == "overflow" else enc(r)


def op_from_u64(v):
    return norm(CTX.plus(Decimal(v)))


def rust_shortest(f, report=None):
    """Rust's `{:e}` digits for a positive finite f, as a Decimal (EI-030).

    Both languages produce the shortest round-trip digit count n; they differ only on an
    exact tie between the two n-digit neighbours of the exact value, where Python's repr
    keeps the even digit and Rust takes the upper one. So: take n from repr, find the two
    n-digit neighbours of the exact value, keep those that parse back to f, take the
    nearest and, on an exact tie, the upper one. `report`, a list, receives True for a tie.
    """
    n = len(Decimal(repr(f)).normalize().as_tuple().digits)
    exact = Decimal(f)
    q = exact.adjusted() - (n - 1)
    scaled = EXACT.divide(exact, Decimal(1).scaleb(q, context=EXACT))
    lower = int(scaled.to_integral_value(rounding=ROUND_FLOOR))
    # lower + 1 may reach 10^n: the carry is the n-digit value 10^(n-1) at quantum q + 1.
    candidates = [Decimal((0, digits_of(m), q)) for m in (lower, lower + 1)]
    candidates = [c for c in candidates if float(c) == f]
    assert candidates, "no n-digit neighbour parses back to %r" % f
    distance = [abs(EXACT.subtract(c, exact)) for c in candidates]
    tie = len(candidates) == 2 and distance[0] == distance[1]
    best = candidates[-1] if tie else candidates[distance.index(min(distance))]
    assert len(best.normalize().as_tuple().digits) <= n
    if report is not None:
        report.append(tie)
    return best


def op_from_f64(bits, report=None):
    f = from_bits(bits)
    if math.isnan(f) or math.isinf(f) or f < 0:
        return "invalid"
    if f == 0:
        return ZERO
    return norm(CTX.plus(rust_shortest(f, report)))


def op_to_f64(d):
    f = float(canon(d))
    if math.isinf(f):
        f = sys.float_info.max
    return hexbits(f)


def int_part(d, rounding):
    if d.adjusted() >= 17:
        return d
    return d.to_integral_value(rounding=rounding)


def op_to_u64(d):
    if d == 0:
        return "0"
    if d.adjusted() > 25:
        return "none"
    v = int(d.to_integral_value(rounding=ROUND_FLOOR))
    return str(v) if v <= U64_MAX else "none"


def op_parse(s):
    if len(s) > 64:
        return "invalid"
    m = LENIENT.fullmatch(s)
    if not m:
        return "invalid"
    ip, fp, ex = m.group(1), m.group(2) or "", m.group(3)
    digits = (ip + fp).lstrip("0")
    if not digits:
        return ZERO
    e10 = int(ex or "0") - len(fp)
    e10 = max(-10 ** 17, min(10 ** 17, e10))  # far outside the range either way
    return norm(CTX.plus(lit(digits, e10)))


def op_deserialize(s):
    r = op_parse(s)
    if isinstance(r, str):
        return "invalid"
    return s if canon(r) == s else "invalid"


def op_cmp(a, b):
    return "lt" if a < b else ("gt" if a > b else "eq")


# -------------------------------------------------------------------- display
SUFFIXES = ["K", "M", "B", "T", "Qa", "Qi", "Sx", "Sp", "Oc", "No", "Dc"]


def pair(i):
    return chr(97 + i // 26) + chr(97 + i % 26)


def floor_text(d, int_digits, digits):
    """d floored to max(digits, int_digits) significant digits, zeros stripped."""
    places = max(digits, int_digits) - int_digits
    q = Decimal(1).scaleb(-places, context=WIDE)
    text = format(d.quantize(q, rounding=ROUND_FLOOR, context=WIDE), "f")
    if "." in text:
        text = text.rstrip("0").rstrip(".")
    return text


def op_display(d, notation, digits):
    if d == 0:
        return "0"
    adj = d.adjusted()
    if adj < 0:
        places = min(6, digits + (-adj) - 1)
        q = Decimal(1).scaleb(-places, context=WIDE)
        text = format(d.quantize(q, rounding=ROUND_FLOOR, context=WIDE), "f")
        return text.rstrip("0").rstrip(".") if "." in text else text
    if adj < 3:
        return floor_text(d, adj + 1, digits)
    g = adj // 3
    mant = floor_text(d.scaleb(-3 * g, context=WIDE), adj % 3 + 1, digits)
    sci = floor_text(d.scaleb(-adj, context=WIDE), 1, digits) + "e" + str(adj)
    if notation == "suffix":
        if g <= 11:
            return mant + SUFFIXES[g - 1]
        if g <= 11 + 676:
            return mant + pair(g - 12)
        return sci
    if notation == "letters":
        return mant + pair(g - 1) if g <= 676 else sci
    if notation == "engineering":
        return mant + "e" + str(3 * g)
    return sci


# ------------------------------------------------------------ transcendentals
def abs_tol(true):
    return 1e-15 * max(1.0, abs(float(true)))


def op_log10(d):
    if d == 0:
        return "none", None
    t = HP.log10(d)
    return dec_str(t), abs_tol(t)


def op_ln(d):
    if d == 0:
        return "none", None
    t = HP.ln(d)
    return dec_str(t), abs_tol(t)


POW_F64_K = 1.5  # EI-029: pow_f64's bound is K * 1e-15 * max(1, |log10 result|)


def big_result(log_true, factor=1.0):
    """Expectation for a BigNum result 10^log_true: (expect, tol) or None when too
    close to the range border to assert (the implementation's f64 error could cross it).
    The tolerance is the design's 1e-15 * max(1, |log10 result|), times `factor`."""
    margin = 1000
    k = int(log_true.to_integral_value(rounding=ROUND_FLOOR))
    if k > MAX_EXP + margin:
        return "overflow", None
    if k < -MAX_EXP - margin:
        return "0", None
    if k > MAX_EXP - margin or k < -MAX_EXP + margin:
        return None
    true = HP.power(Decimal(10), log_true)
    return dec_str(true), 1e-15 * max(1.0, abs(float(log_true))) * factor


def op_exp10(bits):
    y = from_bits(bits)
    if math.isnan(y) or math.isinf(y):
        return "invalid", None
    k = math.floor(y)
    if k > MAX_EXP:
        return "overflow", None
    if k < -MAX_EXP:
        return "0", None
    # |y| >= 2^52 is an integer, so the result is exactly 10^k and the border is exact.
    true = HP.power(Decimal(10), Decimal(y))
    return dec_str(true), 1e-15 * max(1.0, abs(float(HP.log10(true))))


def op_pow_f64(x, bits):
    p = from_bits(bits)
    if math.isnan(p) or math.isinf(p):
        return "invalid", None
    if p == 1:
        return canon(x), None
    if p == 0 or x == ONE:
        return "1", None
    if x == 0:
        if p > 0:
            return "0", None
        return ("1", None) if p == 0 else ("divide_by_zero", None)
    # A product beyond f64 (+-inf) and a finite one beyond MAX_EXP give the same answer by
    # sign (overflow / 0), so no skip band is needed at f64::MAX.
    return big_result(HP.multiply(HP.log10(x), Decimal(p)), POW_F64_K)


def op_root(x, n):
    if n == 0:
        return "invalid", None
    if n == 1:
        return canon(x), None
    if x == 0:
        return "0", None
    return big_result(HP.divide(HP.log10(x), Decimal(n)))


# -------------------------------------------------------------- value sources
EDGE_SIGS = [
    10 ** 17, 10 ** 17 + 1, 10 ** 17 + 5, 15 * 10 ** 16, 2 * 10 ** 17, 25 * 10 ** 16, 5 * 10 ** 17,
    5 * 10 ** 17 + 1, 10 ** 18 - 1, 10 ** 18 - 2, 999999999999999990, 999999999999999995, 123456789012345678,
    100000000000000005, 314159265358979323, 271828182845904523, 999999999999999500, 500000000000000000,
]
EDGE_EXPS = [
    -MAX_EXP, -MAX_EXP + 1, -MAX_EXP + 17, -MAX_EXP + 18, -MAX_EXP + 19, -1000, -100, -37, -36, -19, -18, -17, -16,
    -3, -2, -1, 0, 1, 2, 3, 16, 17, 18, 19, 20, 36, 37, 38, 100, 1000, MAX_EXP - 19, MAX_EXP - 18, MAX_EXP - 1, MAX_EXP,
]


def rand_sig(r):
    m = r.below(14)
    if m == 0:
        return 10 ** 17
    if m == 1:
        return 10 ** 17 + r.below(1000)
    if m == 2:
        return 10 ** 18 - 1 - r.below(1000)
    if m == 3:
        nd = r.range(1, 6)
        return (r.below(9 * 10 ** (nd - 1)) + 10 ** (nd - 1)) * 10 ** (18 - nd)
    if m == 4:
        return (r.below(9 * 10 ** 16) + 10 ** 16) * 10 + 5
    if m == 5:
        k = r.range(1, 18)
        return int("9" * k + "0" * (18 - k)) if k < 18 else 10 ** 18 - 1
    if m == 6:
        return 5 * 10 ** 17 + r.below(100)
    if m == 7:
        return r.choice(EDGE_SIGS)
    return 10 ** 17 + r.below(9 * 10 ** 17)


def rand_exp(r):
    m = r.below(12)
    if m < 4:
        return r.range(-40, 45)
    if m == 4:
        return r.range(-1000, 1000)
    if m == 5:
        return r.range(-MAX_EXP, MAX_EXP)
    if m == 6:
        return r.choice(EDGE_EXPS)
    if m == 7:
        return MAX_EXP - r.below(40)
    if m == 8:
        return -MAX_EXP + r.below(40)
    return r.range(0, 20)


def rand_bn(r, zero_chance=True):
    if zero_chance and r.below(40) == 0:
        return ZERO
    return bn(rand_sig(r), rand_exp(r))


def mid_bn(r):
    """Values that keep products, quotients and powers mostly in range."""
    if r.below(30) == 0:
        return ZERO
    return bn(rand_sig(r), r.range(-60, 60))


def sig_of(d):
    return int("".join(map(str, d.as_tuple().digits)).ljust(18, "0"))


def clamp_exp(e):
    return max(-MAX_EXP, min(MAX_EXP, e))


def digits_of(v):
    return tuple(int(c) for c in str(v))


# ------------------------------------------------------------------ the vectors
class Vectors:
    def __init__(self):
        self.items = []

    def add(self, **kw):
        self.items.append(kw)

    def count(self, op):
        return sum(1 for v in self.items if v["op"] == op)


def pair_with_gap(r):
    """Two BigNums with a chosen exponent gap (extra weight on 18, 19, 20)."""
    a = rand_bn(r, zero_chance=False)
    gap = r.range(0, 25) if r.below(2) else r.choice([17, 18, 19, 20, 21, 19, 20])
    b = bn(rand_sig(r), clamp_exp(int(a.adjusted()) - gap))
    return (a, b) if r.below(2) else (b, a)


def tie_pair(r):
    """big and a small value of exactly (m + 1/2) ulps of big: an exact rounding tie."""
    s = rand_sig(r)
    eb = r.range(-60, 60) if r.below(4) else clamp_exp(rand_exp(r))
    nd = r.range(1, 17)
    m = r.below(10 ** nd)
    small = lit((2 * m + 1) * 5, eb - 18)
    big = bn(s, eb)
    return (big, small) if r.below(2) else (small, big)


def carry_pair(r):
    nines = bn(10 ** 18 - 1 - r.choice([0, 0, 0, 1, 9, 90]), r.choice([0, 17, 18, 3, -3, r.range(-50, 50), MAX_EXP - 1, MAX_EXP, -MAX_EXP]))
    ulp = nines.adjusted() - 17
    half = lit(5, ulp - 1)
    options = [half, lit(4, ulp - 1), lit(6, ulp - 1), lit(5 * 10 ** r.range(0, 17) + r.below(3), ulp - 1 - 17 + r.range(0, 17)),
               lit(1, ulp), lit(1, ulp - 1), lit(1, ulp - 18), lit(1, ulp - 19), lit(1, ulp - 20)]
    other = r.choice(options)
    return (nines, other) if r.below(2) else (other, nines)


def limit_pair(r):
    top = bn(rand_sig(r), r.choice([MAX_EXP, MAX_EXP, MAX_EXP - 1, MAX_EXP - 18, MAX_EXP - 19, MAX_EXP - 20]))
    bot = bn(rand_sig(r), r.choice([-MAX_EXP, -MAX_EXP, -MAX_EXP + 1, -MAX_EXP + 18, -MAX_EXP + 19, -MAX_EXP + 20]))
    other = r.choice([top, bot, bn(10 ** 17, 0), bn(rand_sig(r), r.range(-5, 5)), ZERO, bn(10 ** 17, 17)])
    first = r.choice([top, bot])
    return (first, other) if r.below(2) else (other, first)


def valid(d):
    """An operand below the range is not a BigNum; it is the zero the type flushes it to."""
    return ZERO if d != 0 and d.adjusted() < -MAX_EXP else d


def gen_addsub_pair(r):
    a, b = gen_addsub_raw(r)
    return valid(a), valid(b)


def gen_addsub_raw(r):
    m = r.below(20)
    if m < 8:
        return pair_with_gap(r)
    if m < 11:
        return tie_pair(r)
    if m < 13:
        return carry_pair(r)
    if m < 14:
        return (ZERO, rand_bn(r)) if r.below(2) else (rand_bn(r), ZERO)
    if m < 16:
        return limit_pair(r)
    if m < 17:
        a = rand_bn(r)
        return (a, a)
    if m < 18:
        return r.choice(EDGE_SIGS_BN), r.choice(EDGE_SIGS_BN)
    return rand_bn(r), rand_bn(r)


EDGE_SIGS_BN = [bn(s, e) for s in EDGE_SIGS[:8] for e in (0, 17, 18)] + [ZERO]


def gen_add(v, r, n):
    for i in range(n):
        a, b = gen_addsub_pair(r)
        op = "checked_add" if i % 4 else "saturating_add"
        res = op_add(a, b)
        v.add(op=op, a=canon(a), b=canon(b), expect=enc(res) if op == "checked_add" else sat(res))


def gen_sub(v, r, n):
    for i in range(n):
        a, b = gen_addsub_pair(r)
        if r.below(10) < 7 and a < b:
            a, b = b, a
        res = op_sub(a, b)
        if i % 4:
            v.add(op="checked_sub", a=canon(a), b=canon(b), expect=enc(res))
        else:
            v.add(op="saturating_sub", a=canon(a), b=canon(b), expect=canon(ZERO) if res == "none" else enc(res))


def mul_tie_pair(r):
    """sig_a = 5*a'*10^i, sig_b = b'*10^j with 5*a'*b' (odd a', b') of exactly 17 digits:
    the 35-36 digit product then has exactly 5 followed by zeros below the 18 kept digits."""
    while True:
        ap = r.range(10 ** 6, 10 ** 8) | 1
        lo = (2 * 10 ** 15 + ap - 1) // ap
        hi = (2 * 10 ** 16 - 1) // ap
        if hi <= lo:
            continue
        bp = r.range(lo, hi) | 1
        x = 5 * ap * bp
        if len(str(x)) == 17:
            break
    sa = 5 * ap * 10 ** (18 - len(str(5 * ap)))
    sb = bp * 10 ** (18 - len(str(bp)))
    ea, eb = r.range(-40, 40), r.range(-40, 40)
    return bn(sa, ea), bn(sb, eb)


def gen_mul(v, r, n):
    for i in range(n):
        m = r.below(16)
        if m < 5:
            a, b = mid_bn(r), mid_bn(r)
        elif m < 8:
            a, b = mul_tie_pair(r)
        elif m < 9:
            a, b = r.choice(EDGE_SIGS_BN), r.choice(EDGE_SIGS_BN)
        elif m < 11:  # near MAX
            a = bn(rand_sig(r), r.range(MAX_EXP // 2 - 3, MAX_EXP // 2 + 3))
            b = bn(rand_sig(r), MAX_EXP - a.adjusted() + r.range(-3, 3))
        elif m < 13:  # flush border
            a = bn(rand_sig(r), r.range(-MAX_EXP // 2 - 3, -MAX_EXP // 2 + 3))
            b = bn(rand_sig(r), -MAX_EXP - a.adjusted() + r.range(-3, 3))
        elif m < 14:
            a, b = (ZERO, rand_bn(r)) if r.below(2) else (rand_bn(r), ZERO)
        elif m < 15:
            a, b = limit_pair(r)
        else:
            a, b = bn(10 ** 17, r.range(-30, 30)), bn(rand_sig(r), r.range(-30, 30))
        if i % 7 == 0:
            v.add(op="saturating_mul", a=canon(a), b=canon(b), expect=sat(op_mul(a, b)))
        else:
            v.add(op="checked_mul", a=canon(a), b=canon(b), expect=enc(op_mul(a, b)))


DIV_TIE_DIVISORS = [4, 8, 16, 2, 5, 25, 125, 32, 64, 128, 1250, 3125, 625]


def gen_div(v, r, n):
    for i in range(n):
        m = r.below(16)
        if m < 5:
            a, b = mid_bn(r), mid_bn(r)
        elif m < 7:  # exact quotient: a = q * b
            b = bn(rand_sig(r), r.range(-20, 20))
            q = r.range(1, 10 ** r.range(1, 8))
            a = op_mul(b, Decimal(q))
            if isinstance(a, str):
                a = bn(rand_sig(r), 3)
        elif m < 8:  # repeating
            a = bn(r.choice([10 ** 17, 2 * 10 ** 17, 5 * 10 ** 17, 123456789 * 10 ** 9]), r.range(-5, 5))
            b = bn(r.choice([3, 7, 9, 11, 13, 17, 19, 27, 81]) * 10 ** 16, r.range(-5, 5))
        elif m < 10:  # ties: divisor with a terminating expansion
            d = r.choice(DIV_TIE_DIVISORS)
            b = bn(d * 10 ** (18 - len(str(d))), r.range(-10, 10))
            a = bn(rand_sig(r), r.range(-10, 10))
        elif m < 11:
            a, b = rand_bn(r), ZERO
        elif m < 12:
            a, b = ZERO, rand_bn(r, zero_chance=False)
        elif m < 13:  # near the range limits
            a = bn(rand_sig(r), r.choice([MAX_EXP, MAX_EXP - 1, -MAX_EXP, -MAX_EXP + 1, 0]))
            b = bn(rand_sig(r), r.choice([-1, 0, 1, 2, MAX_EXP, -MAX_EXP, MAX_EXP - 1, -MAX_EXP + 1]))
        elif m < 14:
            a = rand_bn(r, zero_chance=False)
            b = a if r.below(2) else bn(min(10 ** 18 - 1, max(10 ** 17, sig_of(a) + r.range(-2, 2))), a.adjusted())
        elif m < 15:
            a, b = r.choice(EDGE_SIGS_BN), r.choice(EDGE_SIGS_BN)
        else:
            a, b = rand_bn(r), rand_bn(r)
        v.add(op="checked_div", a=canon(a), b=canon(b), expect=enc(op_div(a, b)))


def gen_powi(v, r, n):
    near_one = [bn(10 ** 17 + 1, 0), bn(10 ** 17 + 2, 0), bn(999999999999999990, -1), bn(999999999999999999, -1),
                bn(10 ** 17 + 123456789, 0), bn(10 ** 17, 0), bn(10 ** 17 + 1, 0), bn(999999999999999999, 0)]
    for i in range(n):
        m = r.below(12)
        if m < 4:
            x = r.choice(near_one)
        elif m < 8:
            x = mid_bn(r)
        elif m < 10:
            x = bn(rand_sig(r), r.range(-3, 3))
        elif m < 11:
            x = bn(rand_sig(r), r.choice([MAX_EXP, MAX_EXP // 2, MAX_EXP // 3, -MAX_EXP, -MAX_EXP // 2, 10 ** 12]))
        else:
            x = r.choice([ZERO, bn(10 ** 17, 0), bn(10 ** 17, 1), bn(5 * 10 ** 17, 0), bn(10 ** 17, 17)])
        k = r.below(10)
        if k < 5:
            e = r.range(0, 1000)
        elif k < 7:
            e = r.choice([0, 1, 2, 3, 4, 5, 7, 8, 16, 31, 32, 37, 64, 100, 127, 128, 255, 256, 999, 1000])
        elif k < 9:
            e = r.range(0, 40)
        else:
            e = r.choice([2 ** 31, 2 ** 32 - 1, 2 ** 32 - 2, 10 ** 6, 10 ** 9])
        res = op_powi(x, e)
        if i % 5 == 0:
            v.add(op="saturating_powi", a=canon(x), n=str(e), expect=sat(res))
        else:
            v.add(op="checked_powi", a=canon(x), n=str(e), expect=enc(res))


def gen_from_u64(v, r, n):
    edges = [0, 1, 9, 10, U64_MAX, U64_MAX - 1, 2 ** 63, 2 ** 63 - 1, 2 ** 53, 2 ** 53 + 1, 2 ** 32, 2 ** 32 - 1]
    for k in range(1, 20):
        edges += [10 ** k, 10 ** k - 1, 10 ** k + 1]
    edges += [999999999999999999, 1000000000000000000, 999999999999999995, 1000000000000000005, 1000000000000000015,
              1000000000000000050, 9999999999999999995, 18446744073709551615, 12345678901234567895, 12345678901234567885]
    for i in range(n):
        if i < len(edges):
            x = edges[i]
        else:
            k = r.below(8)
            if k < 3:
                x = r.bits(64)
            elif k < 6:
                x = r.bits(r.range(1, 64))
            elif k < 7:  # exact ties at 19-20 digits
                x = (r.range(10 ** 17, 10 ** 18 - 1) * 10 + 5) if r.below(2) else (r.range(10 ** 17, 1844674407370955160) * 100 + 50)
                x = min(x, U64_MAX)
            else:
                x = r.range(10 ** 18 - 5000, 10 ** 18 + 5000)
        v.add(op="from_u64", u64=str(x), expect=enc(op_from_u64(x)))


def special_f64_bits(r):
    return r.choice([
        0, 1 << 63, 1, (1 << 63) | 1, 0x000FFFFFFFFFFFFF, 0x0010000000000000, F64_MAX_BITS, (1 << 63) | F64_MAX_BITS,
        0x7FF0000000000000, 0xFFF0000000000000, 0x7FF8000000000000, 0xFFF8000000000000, 0x7FF0000000000001,
        0x7FFFFFFFFFFFFFFF, 0x3FF0000000000000, 0xBFF0000000000000, 0x3FB999999999999A, 0x4024000000000000,
        0x4340000000000000, 0x433FFFFFFFFFFFFF, 0x43E0000000000000, 0x3CA0000000000000, 0x36A0000000000000,
        0x4415AF1D78B58C40, 0x7E37E43C8800759C, 0x0000000000000002, 0x000000000000000A,
    ])


def rand_f64_bits(r):
    k = r.below(10)
    if k < 4:
        return r.bits(64) & ~(1 << 63) if r.below(10) else r.bits(64)
    if k < 6:  # moderate magnitudes, 1e-20 .. 1e20
        return struct.unpack("<Q", struct.pack("<d", math.ldexp(1.0 + r.unit(), r.range(-70, 70))))[0]
    if k < 7:  # subnormals
        return r.bits(52) | (r.bits(1) << 63 if r.below(10) == 0 else 0)
    if k < 8:  # decimal-looking values
        return struct.unpack("<Q", struct.pack("<d", float("%de%d" % (r.range(1, 10 ** r.range(1, 15)), r.range(-30, 30)))))[0]
    return special_f64_bits(r)


def gen_from_f64(v, r, n):
    for i in range(n):
        bits = special_f64_bits(r) if i < 60 else rand_f64_bits(r)
        v.add(op="from_f64", f64=bits_hex(bits), expect=enc(op_from_f64(bits)))


def gen_mul_f64(v, r, n):
    for i in range(n):
        a = mid_bn(r) if r.below(4) else rand_bn(r)
        bits = special_f64_bits(r) if r.below(6) == 0 else rand_f64_bits(r)
        parsed = op_from_f64(bits)
        res = parsed if isinstance(parsed, str) else op_mul(a, parsed)
        v.add(op="mul_f64", a=canon(a), f64=bits_hex(bits), expect=enc(res))


def gen_to_f64(v, r, n):
    fixed = [ZERO, bn(10 ** 17, 0), bn(179769313486231570, 308), bn(179769313486231580, 308),
             bn(179769313486231590, 308), bn(10 ** 17, 309), bn(10 ** 17, MAX_EXP), bn(10 ** 18 - 1, MAX_EXP),
             bn(10 ** 17, -MAX_EXP), bn(494065645841246540, -324), bn(247032822920623270, -324), bn(247032822920623280, -324),
             bn(10 ** 17, -325), bn(10 ** 17, -400), bn(222507385850720140, -308), bn(222507385850720130, -308)]
    for i in range(n):
        if i < len(fixed):
            d = fixed[i]
        else:
            k = r.below(8)
            if k < 3:
                d = bn(rand_sig(r), r.range(-30, 30))
            elif k < 5:
                d = bn(rand_sig(r), r.range(-330, 330))
            elif k < 6:
                d = bn(rand_sig(r), r.choice([307, 308, 309, -307, -308, -309, -322, -323, -324, -325]))
            elif k < 7:
                d = bn(rand_sig(r), rand_exp(r))
            else:
                d = bn(rand_sig(r), r.range(15, 20))
        v.add(op="to_f64", a=canon(d), expect=op_to_f64(d))


def gen_parse(v, r, n):
    fixed = ["0", "00", "0.0", "0e5", "0.000e-99999999999999999999", "1", "01", "1.", ".5", "", " ", "e5", "1e", "1e+", "1e-",
             "-1", "+1", "1 ", " 1", "1_0", "0x10", "1.5.2", "NaN", "inf", "1e5.5", "１", "1ｅ5", "1E5", "1e+5", "1e-5", "1.50",
             "999999999999999999.5", "999999999999999999.4999", "999999999999999999.50000001", "0.1234567890123456785",
             "0.1234567890123456795", "1234567890123456785", "1234567890123456775", "12345678901234567851",
             "1e9007199254740991", "1e9007199254740992", "9.99999999999999999e9007199254740991",
             "9.9999999999999999951e9007199254740991", "1e-9007199254740991", "1e-9007199254740992",
             "9.99999999999999999e-9007199254740993", "1e99999999999999999999999999999999999999999999",
             "1e-99999999999999999999999999999999999999999999", "0e99999999999999999999999999999999999999999999",
             "1" + "0" * 62, "1" + "0" * 63, "1" + "0" * 64, "0." + "0" * 61 + "1", "0." + "0" * 62 + "1", "0" * 63 + "5", "0" * 64 + "5"]
    for i in range(n):
        if i < len(fixed):
            s = fixed[i]
        else:
            k = r.below(12)
            if k < 3:
                s = str(r.bits(r.range(1, 80)))
                if r.below(2):
                    p = r.range(0, len(s))
                    s = s[:p] + "." + s[p:]
                    if s.startswith("."):
                        s = "0" + s
                    if s.endswith("."):
                        s += "0"
                if r.below(2):
                    s += "e" + r.choice(["", "-", "+"]) + str(r.range(0, 400))
            elif k < 5:  # leading zeros
                s = "0" * r.range(1, 20) + str(r.range(1, 10 ** r.range(1, 25)))
                if r.below(2):
                    s += "." + "0" * r.range(0, 10) + str(r.range(1, 10 ** r.range(1, 20)))
            elif k < 7:  # more than 18 digits with ties and near-ties
                head = str(r.range(10 ** 17, 10 ** 18 - 1))
                tail = r.choice(["5", "50", "500000", "4999999", "5000001", "5" + "0" * r.range(1, 30), "49" + "9" * r.range(1, 30),
                                 "50" + "0" * r.range(1, 30) + "1", str(r.below(10 ** r.range(1, 20)))])
                s = head + tail
                p = r.range(1, len(s))
                if r.below(2):
                    s = s[:p] + "." + s[p:]
                if r.below(3) == 0:
                    s += "e" + str(r.range(-30, 30))
            elif k < 8:  # huge exponents
                s = str(r.range(1, 10 ** r.range(1, 18))) + "e" + r.choice(["", "-", "+"]) + str(r.range(10 ** 15, 10 ** r.range(16, 55)))
            elif k < 9:  # around the range limit
                s = str(rand_sig(r) // 10 ** r.range(0, 17)) + "e" + str(r.choice([MAX_EXP, MAX_EXP + 1, -MAX_EXP, -MAX_EXP - 1, MAX_EXP - 17, MAX_EXP + 17]) + r.range(-3, 3))
            elif k < 10:  # length bound
                body = str(r.range(1, 10 ** 5))
                s = body + "0" * (r.range(58, 66) - len(body))
            elif k < 11:  # invalid text
                alphabet = "0123456789.eE+- x"
                s = "".join(alphabet[r.below(len(alphabet))] for _ in range(r.range(1, 12)))
            else:
                s = canon(rand_bn(r))
        v.add(op="parse_lenient", s=s, expect=enc(op_parse(s)))


def gen_deserialize(v, r, n):
    fixed = ["0", "1", "1.5e1", "1.50e1", "15", "1e3", "1000", "01", "+1", "1E3", "1e+3", "1.5E1", "0.5", "5e-1", "05e-1", "1e0", "1.0e0",
             "999999999999999999", "9.99999999999999999e17", "1e18", "1e9007199254740991", "1e9007199254740992", "1e-9007199254740991",
             "1e-9007199254740992", "0e0", "0.0", "00", "", "1.", "1.e5", "-1", "-0", "1e-0", "12e1", "1.2e1", "120", "1e17", "1e16", "100000000000000000",
             "1.5e0", "1.5", "2.5e-3", "1.25e1", "null", "true"]
    for i in range(n):
        if i < len(fixed):
            s = fixed[i]
        else:
            d = rand_bn(r)
            c = canon(d)
            k = r.below(10)
            if k < 5:
                s = c  # canonical: accepted
            elif k == 5:
                s = "0" + c if c[0] != "0" else c + "0"
            elif k == 6:
                s = c.replace("e", "E") if "e" in c else c + ".0"
            elif k == 7:
                s = c.replace("e", "e+") if "e" in c else c + "e0"
            elif k == 8:
                s = c + "0" if "." in c else (c[0] + ".0" + c[1:] if "e" in c and len(c) > 1 and c[1] == "e" else c + "e0")
            else:
                s = c[:-1] if len(c) > 1 else "x"
        v.add(op="deserialize", s=s, expect=op_deserialize(s))


def int_rounding_values(r):
    k = r.below(10)
    if k < 3:
        return bn(rand_sig(r), r.range(-3, 20))
    if k < 6:  # halves and near halves
        e = r.range(0, 16)
        whole = r.range(0, 10 ** min(e + 1, 12) - 1) if e > 0 else r.range(0, 9)
        frac = r.choice(["5", "4999999", "5000001", "50000000000000000", "5", "49999999999999999", "50000000000000001"])
        text = "%d.%s" % (whole, frac)
        return CTX.plus(Decimal(text))
    if k < 7:
        return bn(rand_sig(r), r.choice([-1, -2, -5, -100, -MAX_EXP, 0]))
    if k < 8:
        return bn(5 * 10 ** 17 + r.choice([0, 1, -1]), -1)
    if k < 9:  # around u64::MAX
        base = U64_MAX + r.range(-3, 3)
        return CTX.plus(Decimal(base)) if r.below(2) else lit(base * 10 + r.below(10), -1)
    return r.choice([ZERO, bn(10 ** 17, 0), bn(10 ** 18 - 1, 17), bn(10 ** 17, 17), bn(10 ** 17, 18), bn(18446744073709551615 // 100, 19)])


def gen_int_ops(v, r, n):
    for i in range(n):
        d = int_rounding_values(r)
        d = CTX.plus(d) if d != 0 else ZERO
        d = norm(d)
        if isinstance(d, str):
            d = bn(10 ** 17, 5)
        which = i % 4
        if which == 0:
            v.add(op="floor", a=canon(d), expect=canon(int_part(d, ROUND_FLOOR)))
        elif which == 1:
            v.add(op="ceil", a=canon(d), expect=canon(int_part(d, ROUND_CEILING)))
        elif which == 2:
            v.add(op="round", a=canon(d), expect=canon(int_part(d, ROUND_HALF_EVEN)))
        else:
            v.add(op="to_u64_checked", a=canon(d), expect=op_to_u64(d))


def gen_cmp(v, r, n):
    for i in range(n):
        m = r.below(5)
        if m == 0:
            a = rand_bn(r)
            b = a
        elif m == 1:
            a, b = gen_addsub_pair(r)
        elif m == 2:
            a, b = rand_bn(r), rand_bn(r)
        elif m == 3:
            a, b = bn(rand_sig(r), r.range(-3, 3)), bn(rand_sig(r), r.range(-3, 3))
        else:
            a, b = r.choice([ZERO, bn(10 ** 17, -MAX_EXP), bn(10 ** 17, 0), bn(10 ** 18 - 1, -MAX_EXP)]), rand_bn(r)
        which = i % 3
        if which == 0:
            v.add(op="cmp", a=canon(a), b=canon(b), expect=op_cmp(a, b))
        elif which == 1:
            v.add(op="min", a=canon(a), b=canon(b), expect=canon(min(a, b)))
        else:
            v.add(op="max", a=canon(a), b=canon(b), expect=canon(max(a, b)))


NOTATIONS = ["suffix", "letters", "scientific", "engineering"]


def display_value(r):
    k = r.below(14)
    if k < 3:
        return bn(rand_sig(r), r.range(-8, 40))
    if k < 5:  # group boundaries: 999.999...K and 1000 exactly
        g = r.range(0, 12)
        nines = r.range(1, 18)
        text = "9" * min(3, nines) + "." + "9" * r.range(1, 15)
        return CTX.plus(lit(int("9" * r.range(3, 18)), 3 * g - r.range(0, 3) - 0)) if r.below(2) else CTX.plus(Decimal(text).scaleb(3 * g, context=WIDE))
    if k < 6:
        return bn(10 ** 17, 3 * r.range(0, 700))
    if k < 8:  # big groups, letter ranges and their ends
        g = r.choice([11, 12, 13, 25, 26, 27, 37, 38, 100, 675, 676, 677, 686, 687, 688, 689, 1000, 10 ** 12])
        return bn(rand_sig(r), 3 * g + r.range(0, 2))
    if k < 9:
        return bn(rand_sig(r), r.range(-20, -1))
    if k < 10:
        return bn(rand_sig(r), r.choice([-MAX_EXP, -7, -6, -5, -1, 0, 1, 2, 3]))
    if k < 11:
        return r.choice([ZERO, bn(10 ** 17, 0), bn(10 ** 17, 3), bn(10 ** 18 - 1, 2), bn(10 ** 18 - 1, 3), bn(10 ** 18 - 1, 5)])
    if k < 12:  # a few significant digits followed by zeros
        nd = r.range(1, 7)
        return bn((r.below(9 * 10 ** (nd - 1)) + 10 ** (nd - 1)) * 10 ** (18 - nd), r.range(-8, 40))
    return bn(rand_sig(r), rand_exp(r))


def gen_display(v, r, n):
    for i in range(n):
        d = norm(CTX.plus(display_value(r)))
        if isinstance(d, str):
            d = bn(10 ** 18 - 1, MAX_EXP)
        notation = NOTATIONS[i % 4] if i % 7 else r.choice(NOTATIONS)
        digits = r.range(1, 6)
        v.add(op="display", a=canon(d), notation=notation, digits=digits, expect=op_display(d, notation, digits))


def transcend_operand(r):
    k = r.below(10)
    if k < 4:
        return bn(rand_sig(r), r.range(-20, 40))
    if k < 5:  # near one
        return r.choice([bn(10 ** 17 + 1, 0), bn(999999999999999999, -1), bn(10 ** 17 + 123456, 0), bn(999999999999999000, -1)])
    if k < 6:
        return bn(10 ** 17, r.range(-30, 30))
    if k < 7:
        return bn(rand_sig(r), r.range(-1000, 1000))
    if k < 9:
        return bn(rand_sig(r), rand_exp(r))
    return r.choice([ZERO, bn(10 ** 17, 0), bn(2 * 10 ** 17, 0), bn(271828182845904523, 0), bn(5 * 10 ** 17, -1)])


def f64_bits_of(f):
    return struct.unpack("<Q", struct.pack("<d", f))[0]


def gen_log(v, r, n, op, fn):
    for i in range(n):
        d = transcend_operand(r)
        expect, tol = fn(d)
        if tol is None:
            v.add(op=op, a=canon(d), expect=expect)
        else:
            v.add(op=op, a=canon(d), expect=expect, tol=tol)


def exp10_operand(r):
    k = r.below(14)
    if k < 3:
        return r.unit() * 600 - 300
    if k < 5:
        return (r.unit() - 0.5) * 2 * 10 ** r.range(0, 5)
    if k < 6:
        return float(r.range(-400, 400))
    if k < 8:
        return float(r.range(-100, 100)) + r.choice([1e-12, -1e-12, 1e-15, 0.5, 0.25, 0.999999999999999, 1e-9])
    if k < 9:
        return (r.unit() - 0.5) * 2e-9
    if k < 10:
        return (r.unit() - 0.5) * 2 * 10 ** r.range(6, 13)
    if k < 11:
        return r.choice([MAX_EXP, MAX_EXP + 1, MAX_EXP - 1, -MAX_EXP, -MAX_EXP - 1, -MAX_EXP - 2, -MAX_EXP + 1, 2.0 ** 52, -(2.0 ** 52),
                         2.0 ** 53, -(2.0 ** 53), 1e300, -1e300, 4503599627370495.5, -4503599627370495.5]) * 1.0
    return r.choice([0.0, -0.0, 1.0, -1.0, 0.5, 1e-300, -1e-300, 308.25, -323.5, 2.0, 3.0, 0.30102999566398114])


def gen_exp10(v, r, n):
    for i in range(n):
        if r.below(30) == 0:
            bits = r.choice([0x7FF8000000000000, 0x7FF0000000000000, 0xFFF0000000000000, 0xFFF8000000000000])
        else:
            bits = f64_bits_of(exp10_operand(r))
        expect, tol = op_exp10(bits)
        if tol is None:
            v.add(op="exp10", f64=bits_hex(bits), expect=expect)
        else:
            v.add(op="exp10", f64=bits_hex(bits), expect=expect, tol=tol)


def pow_exponent(r):
    k = r.below(12)
    if k < 4:
        return (r.unit() - 0.5) * 10
    if k < 6:
        return (r.unit() - 0.5) * 200
    if k < 8:
        return float(r.range(-12, 12))
    if k < 9:
        return r.choice([0.5, 1.5, 0.25, 1.0 / 3.0, 2.0 / 3.0, 3.5, -0.5, 1.0, 0.0, -0.0, 1e-10, 1e-300])
    if k < 10:
        return (r.unit() - 0.5) * 2 * 10 ** r.range(2, 9)
    if k < 11:
        return r.choice([1e300, -1e300, 1e308, -1e308, 1e15, -1e15, 1e16, 1e17, -1e17, float("inf"), float("-inf"), float("nan")])
    return (r.unit() - 0.5) * 2e-12


def gen_pow(v, r, n):
    emitted = 0
    while emitted < n:
        x = transcend_operand(r)
        if r.below(6) == 0:
            x = bn(rand_sig(r), r.choice([MAX_EXP, -MAX_EXP, 10 ** 15, -(10 ** 15), 10 ** 300 % MAX_EXP]))
        p = pow_exponent(r)
        bits = f64_bits_of(p)
        res = op_pow_f64(x, bits)
        if res is None or res[0] is None:
            continue
        expect, tol = res
        item = dict(op="pow_f64", a=canon(x), f64=bits_hex(bits), expect=expect)
        if tol is not None:
            item["tol"] = tol
        v.add(**item)
        emitted += 1


def gen_root(v, r, n):
    emitted = 0
    while emitted < n:
        x = transcend_operand(r)
        k = r.below(10)
        if k < 6:
            deg = r.range(2, 40)
        elif k < 8:
            deg = r.choice([0, 1, 2, 3, 4, 5, 10, 100, 1000, 2 ** 32 - 1, 2 ** 31, 10 ** 6])
        else:
            deg = r.range(2, 10 ** r.range(2, 9))
        res = op_root(x, deg)
        if res is None or res[0] is None:
            continue
        expect, tol = res
        item = dict(op="root", a=canon(x), n=str(deg), expect=expect)
        if tol is not None:
            item["tol"] = tol
        v.add(**item)
        emitted += 1


NEAR_ONE_BASES = ["1.07", "1.08", "1.12", "1.15", "0.95", "1.01", "1.001", "0.999"]


def decimal_base(text):
    d = Decimal(text)
    return bn(int(d.scaleb(17 - d.adjusted())), d.adjusted())


def gen_pow_near_one(v, r, n):
    """pow_f64 with bases in (0.78, 1.29) (the usual growth rates, bases a few ulps from one,
    random ones) and |p| from 10 to 1e6: log10(x) must carry no absolute error there."""
    for i in range(n):
        k = r.below(4)
        if k < 2:
            x = decimal_base(r.choice(NEAR_ONE_BASES))
        elif k == 2:
            x = r.choice([bn(10 ** 17 + 1, 0), bn(10 ** 17 + 12345, 0), bn(999999999999999999, -1), bn(999999999999990000, -1)])
        else:
            x = decimal_base("%.*f" % (r.range(2, 15), 0.78 + 0.51 * r.unit()))
        p = float(r.range(10, 10 ** r.range(2, 6)))
        if r.below(3) == 0:
            p += r.unit()
        if r.below(5) == 0:
            p = -p
        bits = f64_bits_of(p)
        expect, tol = op_pow_f64(x, bits)
        item = dict(op="pow_f64", a=canon(x), f64=bits_hex(bits), expect=expect)
        if tol is not None:
            item["tol"] = tol
        v.add(**item)


def gen_low_band(v, r, n):
    """n pow_f64 vectors, plus a log10 vector for every third one, with bases in [0.1, 0.5) at
    exp -1 (random sig, sig just above 10^17, sig either side of the log1p guard at 5x10^17)
    and p chosen so |p x log10 x| is in [0.3, 10]: log10 must keep its relative accuracy there.
    p comes from integer draws and 40-digit decimal division only, so --check stays byte-stable."""
    for i in range(n):
        k = r.below(6)
        if k < 3:
            sig = r.range(10 ** 17, 5 * 10 ** 17 - 1)
        elif k < 5:
            sig = 10 ** 17 + r.range(1, 10 ** r.range(1, 12))
        else:
            step = 10 ** r.range(0, 10)
            sig = 5 * 10 ** 17 + r.range(-step, step)
        x = bn(sig, -1)
        y = HP.divide(Decimal(r.range(300, 10000)), Decimal(1000))
        p = float(HP.divide(y, abs(HP.log10(x))))
        if r.below(2) == 0:
            p = -p
        bits = f64_bits_of(p)
        expect, tol = op_pow_f64(x, bits)
        v.add(op="pow_f64", a=canon(x), f64=bits_hex(bits), expect=expect, tol=tol)
        if i % 3 == 0:
            expect, tol = op_log10(x)
            v.add(op="log10", a=canon(x), expect=expect, tol=tol)


REGIONS = ["below_half", "half_one", "low_band", "one_ten", "wide"]

# The gate's worst case for bases just below 0.5 (EI-029): 1.149x the 1e-15 base.
GATE_BASE_SIG = 499999999999967329
GATE_P_BITS = 0xC04AFCDF1030A020


def region_base(r, region):
    """A pow_f64 base from one EI-029 region."""
    if region == "below_half":
        return bn(5 * 10 ** 17 - r.range(1, 10 ** r.range(1, 15)), -1)
    if region == "half_one":
        return bn(r.range(5 * 10 ** 17, 10 ** 18 - 1), -1)
    if region == "low_band":
        return bn(r.range(10 ** 17, 5 * 10 ** 17 - 1), -1)
    if region == "one_ten":
        return bn(r.range(10 ** 17 + 1, 10 ** 18 - 1), 0)
    while True:  # wide
        e = r.range(-300, 300)
        if e not in (-1, 0):
            return bn(r.range(10 ** 17, 10 ** 18 - 1), e)


def region_exponent(r, x):
    """p with |p * log10 x| = m * 10^e for m in [1000, 9999], e in [-3, 2], from integer
    draws and 40-digit decimal division only, so the output is byte-stable."""
    target = Decimal(r.range(1000, 9999)).scaleb(r.range(-3, 2), context=HP)
    p = float(HP.divide(target, abs(HP.log10(x))))
    return -p if r.below(2) == 0 else p


def gen_pow_regions(v, r, n):
    """EI-029: n pow_f64 vectors in each of five base regions, with |p x log10 x| in [1, 1e6],
    then the gate's worst base as a fixed vector. pow_f64 is held to K = 1.5 times the base."""
    for region in REGIONS:
        for _ in range(n):
            x = region_base(r, region)
            bits = f64_bits_of(region_exponent(r, x))
            expect, tol = op_pow_f64(x, bits)
            v.add(op="pow_f64", a=canon(x), f64=bits_hex(bits), expect=expect, tol=tol)
    x = bn(GATE_BASE_SIG, -1)
    expect, tol = op_pow_f64(x, GATE_P_BITS)
    v.add(op="pow_f64", a=canon(x), f64=bits_hex(GATE_P_BITS), expect=expect, tol=tol)


# Rust's `{:e}` for the three EI-030 bit patterns, from Rust 1.98.1. The model must reproduce them.
TIE_BITS = {
    0x42EC0E0BDF4D8014: "2.4677323442892863e14",
    0x42B6C9AD25CB3F10: "2.5055449172799063e13",
    0x424CDA5FDFDB4A00: "2.4784560120657813e11",
}


def gen_f64_ties(v, r, searched, as_mul):
    """EI-030: from_f64 vectors on exact ties at the shortest length, where Rust and Python's
    repr disagree. The three known patterns, then `searched` more found by a deterministic
    search over odd m * 2^-k, and `as_mul` of the searched ones again as mul_f64 vectors."""
    for bits, rust in TIE_BITS.items():
        res = op_from_f64(bits)
        assert canon(res) == rust, "tie model disagrees with Rust for %s" % bits_hex(bits)
        v.add(op="from_f64", f64=bits_hex(bits), expect=enc(res))
    found = []
    while len(found) < searched:
        k = r.range(1, 8)
        m = r.range(2 ** 52, 2 ** 53 - 1) | 1
        bits = f64_bits_of(math.ldexp(float(m), -k))
        report = []
        res = op_from_f64(bits, report)
        if report == [True] and bits not in TIE_BITS and bits not in found:
            found.append(bits)
            v.add(op="from_f64", f64=bits_hex(bits), expect=enc(res))
    for bits in found[:as_mul]:
        a = mid_bn(r)
        res = op_mul(a, op_from_f64(bits))
        v.add(op="mul_f64", a=canon(a), f64=bits_hex(bits), expect=enc(res))


PLAN = [
    ("add", gen_add, 3000),
    ("sub", gen_sub, 3000),
    ("mul", gen_mul, 3000),
    ("div", gen_div, 3000),
    ("powi", gen_powi, 1000),
    ("from_u64", gen_from_u64, 500),
    ("from_f64", gen_from_f64, 1500),
    ("mul_f64", gen_mul_f64, 200),
    ("to_f64", gen_to_f64, 1000),
    ("parse_lenient", gen_parse, 2000),
    ("deserialize", gen_deserialize, 1000),
    ("int_ops", gen_int_ops, 1000),
    ("cmp", gen_cmp, 300),
    ("display", gen_display, 1200),
]


def generate():
    r = Rng(SEED)
    v = Vectors()
    for _, fn, n in PLAN:
        fn(v, r, n)
    gen_log(v, r, 300, "log10", op_log10)
    gen_log(v, r, 300, "ln", op_ln)
    gen_exp10(v, r, 300)
    gen_pow(v, r, 300)
    gen_root(v, r, 300)
    gen_pow_near_one(v, r, 250)
    gen_low_band(v, r, 300)
    # Exact algebraic identities must not pass merely under a float tolerance.
    for x in [ZERO, ONE, bn(10 ** 18 - 1, MAX_EXP), bn(10 ** 17, -MAX_EXP),
              lit(123456789012345678, -17)]:
        for p in [0.0, -0.0, 1.0]:
            expected, _ = op_pow_f64(x, f64_bits_of(p))
            v.add(op="pow_f64", a=canon(x), f64=bits_hex(f64_bits_of(p)), expect=expected)
    gen_pow_regions(v, r, 400)
    gen_f64_ties(v, r, 120, 20)
    return v.items


def render(items, generator="scripts/dev/bignum-oracle.py", seed=SEED):
    head = '{"format":"engine.bignum-vectors@1","generator":"%s","seed":%d,"count":%d,\n"vectors":[\n' % (generator, seed, len(items))
    lines = [json.dumps(item, separators=(",", ":"), ensure_ascii=True) for item in items]
    return head + ",\n".join(lines) + "\n]}\n"


STRESS_SEED = 20261028  # region i uses STRESS_SEED + i


def stress_vectors(region_index, n):
    """n pow_f64 vectors from one region's generator, plus a log10 and a root vector
    (n from 2 to 9) for every tenth base. Deterministic and independent of the committed file."""
    r = Rng(STRESS_SEED + region_index)
    region = REGIONS[region_index]
    v = Vectors()
    for i in range(n):
        x = region_base(r, region)
        bits = f64_bits_of(region_exponent(r, x))
        expect, tol = op_pow_f64(x, bits)
        v.add(op="pow_f64", a=canon(x), f64=bits_hex(bits), expect=expect, tol=tol)
        if i % 10 == 0:
            expect, tol = op_log10(x)
            v.add(op="log10", a=canon(x), expect=expect, tol=tol)
            degree = r.range(2, 9)
            expect, tol = op_root(x, degree)
            item = dict(op="root", a=canon(x), n=str(degree), expect=expect)
            if tol is not None:
                item["tol"] = tol
            v.add(**item)
    return v.items


def write_stress(directory, n):
    os.makedirs(directory, exist_ok=True)
    for index, region in enumerate(REGIONS):
        items = stress_vectors(index, n)
        path = os.path.join(directory, "stress-%s.json" % region)
        with open(path, "w", encoding="ascii", newline="\n") as f:
            f.write(render(items, "scripts/dev/bignum-oracle.py --stress", STRESS_SEED + index))
        print("wrote %d vectors to %s" % (len(items), path))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", help="write the vectors file")
    parser.add_argument("--check", action="store_true", help="regenerate in memory and compare with --path")
    parser.add_argument("--path", default="test-assets/bignum/vectors.json", help="committed file for --check")
    parser.add_argument("--stats", action="store_true", help="print the vector count per op")
    parser.add_argument("--stress", type=int, metavar="N", help="write N pow_f64 vectors per EI-029 region to --stress-dir")
    parser.add_argument("--stress-dir", help="output directory for --stress (stress-<region>.json)")
    args = parser.parse_args()
    if args.stress is not None:
        if args.stress < 1 or not args.stress_dir:
            parser.error("--stress needs N >= 1 and --stress-dir")
        write_stress(args.stress_dir, args.stress)
        if not (args.out or args.check or args.stats):
            return 0  # stress mode never touches the committed file
    items = generate()
    text = render(items)
    if args.stats:
        for op, n in sorted(Counter(i["op"] for i in items).items()):
            print("%-16s %5d" % (op, n))
        print("%-16s %5d" % ("total", len(items)))
    if args.out:
        os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
        with open(args.out, "w", encoding="ascii", newline="\n") as f:
            f.write(text)
        print("wrote %d vectors to %s" % (len(items), args.out))
    if args.check:
        try:
            with open(args.path, "r", encoding="ascii", newline="") as f:
                committed = f.read()
        except OSError as e:
            print("cannot read %s: %s" % (args.path, e))
            return 1
        if committed != text:
            print("%s is not byte-identical to the regenerated vectors" % args.path)
            return 1
        print("ok: %s matches (%d vectors)" % (args.path, len(items)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
