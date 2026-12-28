//! Random programs on ranged integers, and on whole ones for comparison.
//! Lowering leaves out the checks a range makes needless (Q61.5), so each
//! program must give what working it out exactly gives, or trap where that
//! leaves the range.

use std::fmt::Write as _;

use cyallo_interp::{Compile, Trap, Vm};

use super::lowered;

/// A small generator of numbers (xorshift), the same on every run.
struct Random(u64);

impl Random {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below as u64) as usize
    }

    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.next(of.len())]
    }
}

/// An integer type: its name and its values, and its base's least.
#[derive(Clone, Copy)]
struct Kind {
    ty: &'static str,
    first: i128,
    last: i128,
    least: i128,
}

/// The variables, each a parameter's value at first.
const VARIABLES: [&str; 3] = ["x", "y", "z"];

/// How many turns all loops of a run take together.
const TURNS: u32 = 12;

/// What an operator or comparison takes on its right.
#[derive(Clone, Copy)]
enum Term {
    Variable(usize),
    Literal(i128),
}

#[derive(Clone, Copy)]
struct Test {
    left: usize,
    op: &'static str,
    right: Term,
}

enum Statement {
    /// `x op= term;`
    Compute(usize, char, Term),
    /// `x = term;`
    Set(usize, Term),
    If(Test, Vec<Statement>, Vec<Statement>),
    /// Goes on while the test holds and turns are left.
    While(Test, Vec<Statement>),
}

/// The values programs are run on and written with.
fn edges(kind: &Kind) -> Vec<i128> {
    let near = [kind.first, kind.first + 1, -1, 0, 1, 2, 10];
    let mut edges: Vec<i128> = near.into_iter().chain([kind.last - 1, kind.last]).collect();
    edges.retain(|v| (kind.first..=kind.last).contains(v));
    edges.sort_unstable();
    edges.dedup();
    edges
}

fn statements(random: &mut Random, edges: &[i128], count: usize, depth: usize) -> Vec<Statement> {
    let mut all = Vec::new();
    for _ in 0..count {
        let to = random.next(VARIABLES.len());
        let right = match random.next(2) {
            0 => Term::Variable(random.next(VARIABLES.len())),
            _ => Term::Literal(random.pick(edges)),
        };
        let test = Test {
            left: to,
            op: random.pick(&["<", "<=", ">", ">=", "==", "!="]),
            right,
        };
        all.push(match random.next(if depth == 0 { 6 } else { 9 }) {
            0..=4 => Statement::Compute(to, random.pick(&['+', '-', '*', '/', '%']), right),
            5 => Statement::Set(to, right),
            6 | 7 => Statement::If(
                test,
                statements(random, edges, 2, depth - 1),
                statements(random, edges, 1, depth - 1),
            ),
            _ => Statement::While(test, statements(random, edges, 2, depth - 1)),
        });
    }
    all
}

impl Term {
    fn text(self) -> String {
        match self {
            Self::Variable(v) => VARIABLES[v].to_owned(),
            Self::Literal(value) => value.to_string(),
        }
    }

    fn value(self, variables: &[i128; 3]) -> i128 {
        match self {
            Self::Variable(v) => variables[v],
            Self::Literal(value) => value,
        }
    }
}

impl Test {
    fn text(self) -> String {
        format!("{} {} {}", VARIABLES[self.left], self.op, self.right.text())
    }

    fn holds(self, variables: &[i128; 3]) -> bool {
        let (a, b) = (variables[self.left], self.right.value(variables));
        match self.op {
            "<" => a < b,
            "<=" => a <= b,
            ">" => a > b,
            ">=" => a >= b,
            "==" => a == b,
            "!=" => a != b,
            other => panic!("no comparison {other}"),
        }
    }
}

fn write(out: &mut String, statements: &[Statement]) {
    for statement in statements {
        match statement {
            Statement::Compute(to, op, term) => {
                writeln!(out, "{} {op}= {};", VARIABLES[*to], term.text()).unwrap();
            }
            Statement::Set(to, term) => {
                writeln!(out, "{} = {};", VARIABLES[*to], term.text()).unwrap();
            }
            Statement::If(test, yes, no) => {
                writeln!(out, "if {} {{", test.text()).unwrap();
                write(out, yes);
                writeln!(out, "}} else {{").unwrap();
                write(out, no);
                writeln!(out, "}}").unwrap();
            }
            Statement::While(test, body) => {
                writeln!(out, "while {} {{", test.text()).unwrap();
                writeln!(out, "if turns == 0 {{ break; }} turns -= 1;").unwrap();
                write(out, body);
                writeln!(out, "}}").unwrap();
            }
        }
    }
}

/// Works out `statements` exactly.
fn work_out(
    kind: &Kind,
    statements: &[Statement],
    variables: &mut [i128; 3],
    turns: &mut u32,
) -> Result<(), Trap> {
    for statement in statements {
        match statement {
            Statement::Compute(to, op, term) => {
                let (a, b) = (variables[*to], term.value(variables));
                let exact = match op {
                    '+' => a + b,
                    '-' => a - b,
                    '*' => a.saturating_mul(b),
                    '/' | '%' if b == 0 => return Err(Trap::DivideByZero),
                    // As in Rust, `%` overflows where its division does.
                    '%' if a == kind.least && b == -1 => return Err(Trap::Overflow),
                    '/' => a / b,
                    '%' => a % b,
                    other => panic!("no operator {other}"),
                };
                if !(kind.first..=kind.last).contains(&exact) {
                    return Err(Trap::Overflow);
                }
                variables[*to] = exact;
            }
            Statement::Set(to, term) => variables[*to] = term.value(variables),
            Statement::If(test, yes, no) => {
                let taken = if test.holds(variables) { yes } else { no };
                work_out(kind, taken, variables, turns)?;
            }
            Statement::While(test, body) => {
                while test.holds(variables) && *turns > 0 {
                    *turns -= 1;
                    work_out(kind, body, variables, turns)?;
                }
            }
        }
    }
    Ok(())
}

/// Runs random programs on `kind` with values at its ends, interpreted and
/// with the baseline JIT.
fn exact(kind: &Kind, seed: u64) {
    const PROGRAMS: usize = 60;
    let mut random = Random(seed);
    let edges = edges(kind);
    let mut source = format!("const T = {};\n", kind.ty);
    let mut programs = Vec::new();
    for n in 0..PROGRAMS {
        let program = statements(&mut random, &edges, 5, 2);
        writeln!(source, "fn f{n}(a: T, b: T, c: T) -> T {{").unwrap();
        writeln!(source, "let mut x = a; let mut y = b; let mut z = c;").unwrap();
        writeln!(source, "let mut turns = {TURNS}u32;").unwrap();
        write(&mut source, &program);
        writeln!(source, "if x < y {{ x }} else {{ z }} }}").unwrap();
        programs.push(program);
    }
    let (_, lowered) = lowered(&source);
    assert!(lowered.errors.is_empty(), "everything lowers: {source}");
    let mut plain = Vm::new(&lowered.module).expect("the bytecode verifies");
    let mut native = Vm::new(&lowered.module)
        .expect("the bytecode verifies")
        .with_baseline(Compile::Wait);
    let (mut gave, mut trapped) = (0, 0);
    for (n, program) in programs.iter().enumerate() {
        let f = lowered.module.function(&format!("f{n}")).expect("lowered");
        for at in 0..edges.len().pow(3) {
            let args = [0, 1, 2].map(|place| edges[at / edges.len().pow(place) % edges.len()]);
            let (mut variables, mut turns) = (args, TURNS);
            let worked = work_out(kind, program, &mut variables, &mut turns);
            let [x, y, z] = variables;
            let want = worked.map(|()| vec![if x < y { x } else { z } as u64]);
            match want {
                Ok(_) => gave += 1,
                Err(_) => trapped += 1,
            }
            let registers = args.map(|value| value as u64);
            assert_eq!(plain.call(f, &registers), want, "f{n}{args:?} in {source}");
            assert_eq!(native.call(f, &registers), want, "f{n}{args:?} in {source}");
        }
    }
    assert!(
        gave > 200 && trapped > 200,
        "{gave} gave, {trapped} trapped"
    );
}

/// A test of random programs for each type: its name, first and last
/// value, and base.
macro_rules! random_programs {
    ($($name:ident: $ty:literal, $first:expr, $last:expr, $base:ty;)*) => {$(
        #[test]
        fn $name() {
            let kind = Kind {
                ty: $ty,
                first: i128::from($first),
                last: i128::from($last),
                least: i128::from(<$base>::MIN),
            };
            for seed in [0x9E37_79B9_7F4A_7C15, 0xD1B5_4A32_D192_ED03, 42] {
                exact(&kind, seed);
            }
        }
    )*};
}

random_programs! {
    random_programs_on_u8: "u8", u8::MIN, u8::MAX, u8;
    random_programs_on_i64: "i64", i64::MIN, i64::MAX, i64;
    random_programs_on_a_narrow_range: "u8 in 0..=100", 0, 100, u8;
    random_programs_on_a_signed_range: "i16 in -300..=9", -300, 9, i16;
    random_programs_on_a_32_bit_range: "i32 in -5..", -5, i32::MAX, i32;
    random_programs_on_a_64_bit_range: "u64 in 0..=1000", 0, 1000, u64;
    random_programs_on_an_open_range: "u64 in 1..", 1, u64::MAX, u64;
    random_programs_on_a_range_from_the_least: "i64 in ..=5", i64::MIN, 5, i64;
}
