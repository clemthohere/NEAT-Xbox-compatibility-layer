//! Which values of a program can be infinite or not a number (`LARP_FEWER_GUARDS`).
//!
//! The console's legacy multiply gives +0 where a factor is zero, whatever the other is. The host's
//! gives NaN for zero times infinity, so the translation tests both factors of nearly every multiply
//! against zero. Neither test does anything where neither factor can be infinite or NaN.
//! [`Module::bounded`] proves that from a value's own arithmetic, which ends at the first value read
//! from memory. This follows the few operations that make such values (a division by something that
//! can be zero, a logarithm, a reciprocal square root, a large power) through the whole program,
//! its joins, loops and groupshared memory, and takes for finite whatever none of them reaches.
//!
//! Two things are taken as given: what a program reads from memory is finite, and a product or sum
//! of finite values does not overflow. Programs for which the first does not hold keep every test
//! that [`Module::bounded`] does not answer (`by_hash::SOUND_GUARDS`), and so does any value a
//! program itself tests for infinity or NaN.

use std::collections::HashMap;

use super::{Attr, Bin, Cast, Module, Op, TypeDef, V, pred};

const PLUS: u8 = 1;
const MINUS: u8 = 2;
const NAN: u8 = 4;
const INFINITE: u8 = PLUS | MINUS;
const ANY: u8 = INFINITE | NAN;

/// What a float of these bits is, of the above.
fn kind(x: f32) -> u8 {
    match x {
        _ if x.is_nan() => NAN,
        f32::INFINITY => PLUS,
        f32::NEG_INFINITY => MINUS,
        _ => 0,
    }
}

/// `all` where `bits` has any.
fn spread(bits: u8, all: u8) -> u8 {
    if bits == 0 { 0 } else { all }
}

fn negated(bits: u8) -> u8 {
    (bits & NAN) | ((bits & PLUS) << 1) | ((bits & MINUS) >> 1)
}

fn sum(a: u8, b: u8) -> u8 {
    let apart = (a & PLUS != 0 && b & MINUS != 0) || (a & MINUS != 0 && b & PLUS != 0);
    a | b | if apart { NAN } else { 0 }
}

/// The larger of two: NaN only where both are, and only then does the other's -infinity show.
fn larger(a: u8, b: u8) -> u8 {
    let low = |x: u8, y: u8| if y & (MINUS | NAN) != 0 { x & MINUS } else { 0 };
    ((a | b) & PLUS) | low(a, b) | low(b, a) | (a & b & NAN)
}

/// How small a finite value can be.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Least {
    Any,
    /// Not below zero.
    Zero,
    /// Not below some constant of the program that is above zero.
    Positive,
}

struct Values<'a> {
    m: &'a Module,
    /// What each instruction makes out of finite values.
    made: Vec<u8>,
    bits: Vec<u8>,
    /// What is written to each groupshared or private variable.
    shared: HashMap<V, u8>,
}

impl Module {
    /// For each instruction, whether its value (or its bits as a float's) can be anything but a
    /// finite number: 0 where it cannot.
    pub(super) fn non_finite(&self, reached: &[bool]) -> Vec<u8> {
        let mut values = Values {
            m: self,
            made: vec![0; self.insts.len()],
            bits: vec![0; self.insts.len()],
            shared: HashMap::new(),
        };
        let order: Vec<u32> = self
            .blocks
            .iter()
            .zip(reached)
            .filter(|(_, reached)| **reached)
            .flat_map(|(block, _)| block.phis.iter().chain(&block.body).copied())
            .collect();
        for &i in &order {
            values.made[i as usize] |= self.makes_non_finite(&self.insts[i as usize].op);
            values.note_tested(&self.insts[i as usize].op);
        }
        for &v in &self.class_inputs {
            values.tested(v);
        }
        loop {
            let mut changed = false;
            for &i in &order {
                let new = values.made[i as usize] | values.result(i);
                changed |= new != values.bits[i as usize];
                values.bits[i as usize] = new;
                changed |= values.write(&self.insts[i as usize].op);
            }
            if !changed {
                return values.bits;
            }
        }
    }

    /// What `op` can give for finite operands.
    fn makes_non_finite(&self, op: &Op) -> u8 {
        const DEPTH: u32 = 6;
        match op {
            Op::Bin(Bin::SDiv | Bin::URem, a, b) if matches!(self.type_def(*a), TypeDef::Float) => {
                if self.is_provably_nonzero_float(*b, DEPTH) || self.least(*b, DEPTH) == Least::Positive {
                    0
                } else if self.is_provably_nonzero_float(*a, DEPTH) {
                    INFINITE
                } else {
                    ANY
                }
            }
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.as_str();
                let code = args.first().and_then(|&code| self.int_value(code));
                let least = |x: V| self.least(x, DEPTH);
                let positive = |x: V| least(x) == Least::Positive || self.min_positive_bound(x, DEPTH).is_some();
                let not_negative = |x: V| least(x) == Least::Zero || self.is_nonneg_not_nan(x, DEPTH);
                match (name, code, args.get(1)) {
                    ("dx.op.unary.f32", Some(15 | 16), Some(&x)) => {
                        if self.bounded(x, DEPTH).is_some_and(|b| b <= 0.0) { 0 } else { NAN }
                    }
                    ("dx.op.unary.f32", Some(18 | 19), _) => INFINITE,
                    ("dx.op.unary.f32", Some(21), Some(&x)) => {
                        let held = self.is_nonpos_not_nan(x, DEPTH)
                            || self.bounded(x, DEPTH).is_some_and(|b| b <= 6.0)
                            || self.float_bounds(x, DEPTH).is_some_and(|(_, hi)| hi <= 120.0);
                        if held { 0 } else { PLUS }
                    }
                    ("dx.op.unary.f32", Some(23), Some(&x)) => match () {
                        () if positive(x) => 0,
                        () if not_negative(x) => MINUS,
                        () => MINUS | NAN,
                    },
                    ("dx.op.unary.f32", Some(24), Some(&x)) => {
                        if not_negative(x) || positive(x) { 0 } else { NAN }
                    }
                    ("dx.op.unary.f32", Some(25), Some(&x)) => match () {
                        () if positive(x) => 0,
                        () if not_negative(x) => INFINITE,
                        () => ANY,
                    },
                    // Past the largest half.
                    ("dx.op.legacyF32ToF16", _, Some(&x)) => {
                        if self.bounded(x, DEPTH).is_some_and(|b| b <= 15.0) { 0 } else { INFINITE }
                    }
                    // The length of a ray that hit nothing is the one the title gave it.
                    ("dx.op.rayQuery_StateScalar.f32", ..) => PLUS,
                    _ if name.ends_with(".f16") || name.ends_with(".f64") => ANY,
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    /// How small `v` can be where all it is made of is finite.
    fn least(&self, v: V, depth: u32) -> Least {
        use Least::{Any, Positive, Zero};
        if let Some(k) = self.float_k(v) {
            return if k > 0.0 { Positive } else if k == 0.0 { Zero } else { Any };
        }
        let (Some(op), Some(depth)) = (self.op_of(v), depth.checked_sub(1)) else { return Any };
        let of = |v: V| self.least(v, depth);
        // (Of two small numbers it can be zero.)
        let product = |a: V, b: V| if a == b || (of(a) >= Zero && of(b) >= Zero) { Zero } else { Any };
        let sum = |a: Least, b: Least| if a.min(b) == Any { Any } else { a.max(b) };
        match op {
            Op::Cast(Cast::UiToFp, _) => Zero,
            Op::Bin(Bin::Mul | Bin::ExactMul, a, b) if matches!(self.type_def(*a), TypeDef::Float) => product(*a, *b),
            Op::Bin(Bin::Add | Bin::ExactAdd, a, b) if matches!(self.type_def(*a), TypeDef::Float) => sum(of(*a), of(*b)),
            Op::Bin(Bin::SDiv, a, b) if matches!(self.type_def(*a), TypeDef::Float) => of(*a).min(of(*b)).min(Zero),
            Op::Select(_, a, b) => of(*a).min(of(*b)),
            Op::Phi(arms) if arms.len() <= 4 => arms.iter().map(|arm| of(arm.0)).min().unwrap_or(Any),
            Op::Call(f, args) => {
                let code = args.first().and_then(|&code| self.int_value(code));
                match (self.funcs[*f as usize].name.as_str(), code, args.get(1..).unwrap_or_default()) {
                    // Absolute value, saturated, a power, a fraction, a reciprocal root.
                    ("dx.op.unary.f32", Some(6 | 7 | 21 | 22 | 25), _) => Zero,
                    ("dx.op.unary.f32", Some(24), &[x]) => of(x),
                    ("dx.op.binary.f32", Some(35), &[a, b]) => of(a).max(of(b)),
                    ("dx.op.binary.f32", Some(36), &[a, b]) => of(a).min(of(b)),
                    ("dx.op.tertiary.f32", Some(46), &[a, b, c]) => sum(product(a, b), of(c)),
                    ("dx.op.dot2.f32" | "dx.op.dot3.f32" | "dx.op.dot4.f32", _, all) => {
                        let (a, b) = all.split_at(all.len() / 2);
                        if a == b { Zero } else { Any }
                    }
                    _ => Any,
                }
            }
            _ => Any,
        }
    }

    fn type_def(&self, v: V) -> &TypeDef {
        &self.types[self.type_of(v).0 as usize]
    }

    /// The factor `test` compares with zero.
    fn tested_for_zero(&self, test: V) -> Option<V> {
        match *self.op_of(test)? {
            Op::Cmp(pred::OEQ, x, k) if self.f32_value(k) == Some(0.0) => Some(x),
            Op::Cmp(pred::OEQ, k, x) if self.f32_value(k) == Some(0.0) => Some(x),
            _ => None,
        }
    }
}

impl Values<'_> {
    fn note_tested(&mut self, op: &Op) {
        match op {
            Op::Cmp(pred::ORD | pred::UNO, a, b) => {
                self.tested(*a);
                self.tested(*b);
            }
            Op::Call(f, args) if self.m.funcs[*f as usize].name.starts_with("dx.op.isSpecialFloat.") => {
                self.tested(args[1]);
            }
            _ => {}
        }
    }

    /// The program tests `v` for infinity or NaN: it, and what it is the bits of, can be either.
    fn tested(&mut self, mut v: V) {
        while let V::Inst(i) = v {
            self.made[i as usize] = ANY;
            let Op::Cast(Cast::Bitcast, inner) = self.m.insts[i as usize].op else { break };
            v = inner;
        }
    }

    /// Of a value read as a float.
    fn of(&self, v: V) -> u8 {
        match v {
            V::Inst(i) => self.bits[i as usize],
            _ => self.m.float_k(v).map_or(0, kind),
        }
    }

    /// Of an operand that is no float by itself: its own constants (masks, shifts, codes) are none.
    fn of_bits(&self, v: V) -> u8 {
        match v {
            V::Inst(i) => self.bits[i as usize],
            _ => self.m.f32_value(v).map_or(0, kind),
        }
    }

    /// Of `a * b`, where `a` (`b`) is known not to be zero if `not_zero.0` (`.1`).
    fn product(&self, a: V, b: V, not_zero: (bool, bool)) -> u8 {
        let (x, y) = (self.of(a), self.of(b));
        let mut bits = (x | y) & NAN;
        for (inf, other, not_zero) in [(x & INFINITE, b, not_zero.1), (y & INFINITE, a, not_zero.0)] {
            let k = self.m.float_k(other).filter(|k| k.is_finite() && *k != 0.0);
            bits |= match k {
                Some(k) if k > 0.0 => inf,
                Some(_) => negated(inf),
                None => spread(inf, if not_zero { INFINITE } else { ANY }),
            };
        }
        bits
    }

    fn result(&self, i: u32) -> u8 {
        let inst = &self.m.insts[i as usize];
        let (of, of_bits) = (|v: V| self.of(v), |v: V| self.of_bits(v));
        match &inst.op {
            Op::Bin(op, a, b) => match (&self.m.types[inst.ty.0 as usize], op) {
                (TypeDef::Float, Bin::Add | Bin::ExactAdd) => sum(of(*a), of(*b)),
                (TypeDef::Float, Bin::Sub) => sum(of(*a), negated(of(*b))),
                (TypeDef::Float, Bin::Mul | Bin::ExactMul) => self.product(*a, *b, (false, false)),
                (TypeDef::Float, Bin::SDiv) => {
                    let (a, b) = (of(*a), of(*b));
                    let both = a & INFINITE != 0 && b & INFINITE != 0;
                    spread(a & INFINITE, INFINITE) | ((a | b) & NAN) | if both { NAN } else { 0 }
                }
                (TypeDef::Float, _) => spread(of(*a) | of(*b), ANY),
                (TypeDef::Half | TypeDef::Double, _) => ANY,
                _ => spread(of_bits(*a) | of_bits(*b), ANY),
            },
            Op::Cast(Cast::Bitcast, x) => of(*x),
            Op::Cast(Cast::Trunc | Cast::ZExt | Cast::SExt, x) => spread(of_bits(*x), ANY),
            Op::Cast(..) | Op::Cmp(..) | Op::Gep(..) | Op::Store(..) => 0,
            Op::Select(test, a, b) => match self.guarded(*test, *a, *b) {
                Some(bits) => bits,
                None => of(*a) | of(*b),
            },
            Op::Phi(arms) => arms.iter().fold(0, |bits, &(v, _)| bits | of(v)),
            Op::Extract(v, _) => of(*v),
            Op::Load(p) | Op::AtomicRmw(_, p, _) | Op::CmpXchg(p, ..) => {
                self.shared.get(&self.variable(*p)).copied().unwrap_or(0)
            }
            Op::Call(f, args) => self.call(*f, args, inst.ty),
        }
    }

    /// Of a multiply whose tests against zero are still there.
    fn guarded(&self, test: V, zero: V, product: V) -> Option<u8> {
        let &Op::Bin(Bin::Mul | Bin::ExactMul, a, b) = self.m.op_of(product)? else { return None };
        if self.m.f32_value(zero) != Some(0.0) {
            return None;
        }
        let tested = match *self.m.op_of(test)? {
            Op::Bin(Bin::Or, x, y) => [self.m.tested_for_zero(x), self.m.tested_for_zero(y)],
            _ => [self.m.tested_for_zero(test), None],
        };
        Some(self.product(a, b, (tested.contains(&Some(a)), tested.contains(&Some(b)))))
    }

    fn call(&self, f: u32, args: &[V], ty: super::Ty) -> u8 {
        let func = &self.m.funcs[f as usize];
        let name = func.name.as_str();
        if matches!(self.m.types[ty.0 as usize], TypeDef::Int(1)) {
            return 0;
        }
        let any = || spread(args.iter().fold(0, |bits, &v| bits | self.of_bits(v)), ANY);
        match (name, self.m.int_value(args[0]), &args[1..]) {
            ("dx.op.unary.f32", Some(code), &[x]) => {
                let x = self.of(x);
                match code {
                    // Absolute value.
                    6 => spread(x & INFINITE, PLUS) | (x & NAN),
                    // Saturated: NaN gives 0.
                    7 => 0,
                    // Cosine, sine, tangent, arc cosine and sine, fraction.
                    12..=16 | 22 => spread(x, NAN),
                    // Arc tangent and hyperbolic tangent.
                    17 | 20 => x & NAN,
                    // A power of two.
                    21 => x & (PLUS | NAN),
                    // Logarithm and square root.
                    23 | 24 => (x & PLUS) | spread(x & (MINUS | NAN), NAN),
                    25 => spread(x & (MINUS | NAN), NAN),
                    // Rounded.
                    26..=29 => x,
                    _ => spread(x, ANY),
                }
            }
            ("dx.op.binary.f32", Some(35), &[a, b]) => larger(self.of(a), self.of(b)),
            ("dx.op.binary.f32", Some(36), &[a, b]) => {
                negated(larger(negated(self.of(a)), negated(self.of(b))))
            }
            ("dx.op.tertiary.f32", Some(46), &[a, b, c]) => {
                sum(self.product(a, b, (false, false)), self.of(c))
            }
            // Memory, inputs and handles; but other lanes hold what this one does.
            _ if func.attr != Some(Attr::ReadNone)
                && !name.starts_with("dx.op.wave")
                && !name.starts_with("dx.op.quad") =>
            {
                0
            }
            _ => any(),
        }
    }

    /// The variable that `p` points into.
    fn variable(&self, mut p: V) -> V {
        while let Some(&Op::Gep(_, base, _)) = self.m.op_of(p) {
            p = base;
        }
        p
    }

    /// Notes what `op` writes to groupshared or private memory; whether that is new.
    fn write(&mut self, op: &Op) -> bool {
        let (p, bits) = match *op {
            Op::Store(p, v) | Op::AtomicRmw(_, p, v) => (p, self.of(v)),
            Op::CmpXchg(p, _, v) => (p, self.of(v)),
            _ => return false,
        };
        let var = self.variable(p);
        let known = self.shared.entry(var).or_default();
        let new = *known | bits;
        std::mem::replace(known, new) != new
    }
}

#[cfg(test)]
mod tests {
    use super::super::opt::ALL;
    use super::super::{Term, Ty};
    use super::*;
    use crate::emit::shader::Shader;

    #[test]
    fn sums_and_maxima_tell_every_kind_they_give() {
        let some = [(0, 0.0), (0, 3.0), (0, -3.0), (PLUS, f32::INFINITY), (MINUS, f32::NEG_INFINITY), (NAN, f32::NAN)];
        for a in 0..=ANY {
            for b in 0..=ANY {
                for &(x, p) in some.iter().filter(|(x, _)| x & a == *x) {
                    for &(y, q) in some.iter().filter(|(y, _)| y & b == *y) {
                        let told = |bits: u8, r: f32| kind(r) & !bits == 0;
                        assert!(told(sum(a, b), p + q), "{p} + {q} of {x} {y}");
                        assert!(told(sum(a, negated(b)), p - q), "{p} - {q}");
                        assert!(told(larger(a, b), p.max(q)), "max {p} {q}");
                        assert!(told(negated(larger(negated(a), negated(b))), p.min(q)), "min {p} {q}");
                    }
                }
            }
        }
        // A clamp by finite numbers leaves nothing.
        assert_eq!(negated(larger(negated(larger(ANY, 0)), 0)), 0);
    }

    struct Program {
        s: Shader,
        inputs: u32,
    }

    impl Program {
        fn new() -> Self {
            let mut s = Shader::new(false);
            s.m.set_fast_fp(true);
            s.m.set_finite_memory(true);
            Self { s, inputs: 0 }
        }
        fn f32t(&self) -> Ty {
            self.s.t.f32
        }
        /// A number from memory.
        fn read(&mut self) -> V {
            self.inputs += 1;
            let p = self.s.m.global(&format!("in{}", self.inputs), self.f32t(), 3);
            self.s.m.load(self.s.entry, p)
        }
        fn write(&mut self, v: V) {
            self.inputs += 1;
            let p = self.s.m.global(&format!("out{}", self.inputs), self.f32t(), 3);
            self.s.m.store(self.s.entry, p, v);
        }
        fn unary(&mut self, code: u32, x: V) -> V {
            self.s.op(self.s.entry, "unary.f32", Attr::ReadNone, self.f32t(), code, &[x])
        }
        fn binary(&mut self, code: u32, x: V, y: V) -> V {
            self.s.op(self.s.entry, "binary.f32", Attr::ReadNone, self.f32t(), code, &[x, y])
        }
        fn one_over(&mut self, x: V) -> V {
            let one = self.s.m.f32(1.0f32.to_bits());
            self.s.m.bin(self.s.entry, Bin::SDiv, one, x)
        }
        /// The console's multiply, both factors tested.
        fn legacy(&mut self, a: V, b: V) -> V {
            let (at, m) = (self.s.entry, &mut self.s.m);
            let zero = m.f32(0);
            let product = m.bin(at, Bin::Mul, a, b);
            let (x, y) = (m.cmp(at, pred::OEQ, a, zero), m.cmp(at, pred::OEQ, b, zero));
            let either = m.bin(at, Bin::Or, x, y);
            m.select(at, either, zero, product)
        }
        /// The tests against zero left in the finished program.
        fn tests(mut self) -> usize {
            self.s.m.terminate(self.s.entry, Term::Ret);
            self.s.m.optimise(ALL);
            let reached = self.s.m.reached();
            self.s.m.blocks.iter().zip(reached).filter(|(_, reached)| *reached).flat_map(|(b, _)| &b.body)
                .filter(|&&i| matches!(self.s.m.insts[i as usize].op, Op::Cmp(pred::OEQ, ..)))
                .count()
        }
    }

    /// The tests left where `make` gives the factors of one multiply.
    fn left(make: impl FnOnce(&mut Program) -> (V, V)) -> usize {
        let mut p = Program::new();
        let (a, b) = make(&mut p);
        let r = p.legacy(a, b);
        p.write(r);
        p.tests()
    }

    #[test]
    fn memory_needs_no_test_and_what_can_be_infinite_one() {
        assert_eq!(left(|p| (p.read(), p.read())), 0);
        // Through a product, a sum and a maximum of them.
        assert_eq!(
            left(|p| {
                let (a, b, c) = (p.read(), p.read(), p.read());
                let ab = p.legacy(a, b);
                let sum = p.s.m.bin(p.s.entry, Bin::Add, ab, c);
                (p.binary(35, sum, a), b)
            }),
            0
        );
        // A quotient, a logarithm, a reciprocal root and a large power can each be infinite: the
        // finite factor alone is tested.
        assert_eq!(left(|p| { let (a, b) = (p.read(), p.read()); (a, p.one_over(b)) }), 1);
        for code in [21, 23, 25] {
            assert_eq!(left(|p| { let (a, b) = (p.read(), p.read()); (a, p.unary(code, b)) }), 1, "{code}");
        }
        assert_eq!(left(|p| { let (a, b) = (p.read(), p.read()); (p.one_over(a), p.unary(23, b)) }), 2);
        // Held between finite numbers it is finite again.
        assert_eq!(
            left(|p| {
                let (a, b, c) = (p.read(), p.read(), p.read());
                let q = p.one_over(b);
                let q = p.binary(35, q, c);
                (a, p.binary(36, q, c))
            }),
            0
        );
    }

    #[test]
    fn a_kind_goes_through_groupshared_memory_and_a_test_for_it_tells_it() {
        // Another lane reads what this one stored.
        assert_eq!(
            left(|p| {
                let (a, b) = (p.read(), p.read());
                let q = p.one_over(b);
                let (at, ty) = (p.s.entry, p.f32t());
                let shared = p.s.m.global("shared", ty, 3);
                let before = p.s.m.load(at, shared);
                p.s.m.store(at, shared, q);
                (a, before)
            }),
            1
        );
        // The program asks whether what it read is a number, so it may not be.
        assert_eq!(
            left(|p| {
                let (a, b) = (p.read(), p.read());
                let (at, zero) = (p.s.entry, p.s.m.f32(0));
                let number = p.s.m.cmp(at, pred::ORD, b, zero);
                let shown = p.s.m.select(at, number, a, zero);
                p.write(shown);
                (a, b)
            }),
            1
        );
    }

    /// `v / |v|`, as the title writes it.
    fn normalised(p: &mut Program, v: [V; 3]) -> [V; 3] {
        let at = p.s.entry;
        let squares = v.map(|x| p.legacy(x, x));
        let xy = p.s.m.bin(at, Bin::Add, squares[0], squares[1]);
        let dot = p.s.m.bin(at, Bin::Add, xy, squares[2]);
        let r = p.unary(25, dot);
        v.map(|x| p.legacy(x, r))
    }

    #[test]
    fn a_direction_is_made_as_long_as_one_without_a_test() {
        // Nor does what is made of it need one.
        let mut p = Program::new();
        let v = [p.read(), p.read(), p.read()];
        let n = normalised(&mut p, v);
        let other = p.read();
        let r = p.legacy(n[0], other);
        [n[1], n[2], r].into_iter().for_each(|v| p.write(v));
        assert_eq!(p.tests(), 0);
        // Of numbers that can be infinite it keeps them: one for each, and the one of the root that they share.
        let mut p = Program::new();
        let v = [p.read(), p.read(), p.read()].map(|x| p.one_over(x));
        normalised(&mut p, v).into_iter().for_each(|v| p.write(v));
        assert_eq!(p.tests(), 4);
    }

    #[test]
    fn what_a_square_a_magnitude_and_a_constant_leave_out_is_not_looked_for() {
        // 1 / (x * x + k), log2(max(x, k)), sqrt(|x|).
        let k = |p: &mut Program| p.s.m.f32(1e-4f32.to_bits());
        assert_eq!(
            left(|p| {
                let (a, x, k) = (p.read(), p.read(), k(p));
                let square = p.legacy(x, x);
                let below = p.s.m.bin(p.s.entry, Bin::Add, square, k);
                (a, p.one_over(below))
            }),
            0
        );
        assert_eq!(left(|p| { let (a, x, k) = (p.read(), p.read(), k(p)); let x = p.binary(35, x, k); (a, p.unary(23, x)) }), 0);
        assert_eq!(left(|p| { let (a, x) = (p.read(), p.read()); let x = p.unary(6, x); (a, p.unary(24, x)) }), 0);
        assert_eq!(left(|p| { let (a, x) = (p.read(), p.read()); (a, p.unary(24, x)) }), 1);
    }

    #[test]
    fn a_product_that_is_divided_by_keeps_its_zero_positive() {
        let mut p = Program::new();
        let (a, b) = (p.read(), p.read());
        let r = p.legacy(a, b);
        let q = p.one_over(r);
        p.write(q);
        assert_eq!(p.tests(), 2);
    }
}
