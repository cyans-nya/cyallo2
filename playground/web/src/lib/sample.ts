// The sources shown on first visit, one per entry kind.

export type Entry = "file" | "expression" | "statements" | "type" | "pattern" | "lex";

export const ENTRIES: { value: Entry; label: string }[] = [
  { value: "file", label: "File" },
  { value: "expression", label: "Expression" },
  { value: "statements", label: "Statements" },
  { value: "type", label: "Type" },
  { value: "pattern", label: "Pattern" },
  { value: "lex", label: "Tokens only" },
];

/** The number `analyze` takes for each entry kind. */
export const ENTRY_CODE: Record<Entry, number> = {
  lex: 0,
  expression: 1,
  type: 2,
  pattern: 3,
  statements: 4,
  file: 5,
};

const FILE_SAMPLE = `// A whole file: items. Hover a node or token to see its source.
mod geometry;
use std::io::{print, Write as _W};

const Point = record { x: f64, y: f64 };

fn length_squared(p: &Point) -> f64 {
    p.x * p.x + p.y * p.y
}

proc main() {
    let p = Point{ x: 3.0, y: 4.0 };
    let o: gc object { name: string } = gc .{ name: "Ada" };
    let v: gc dynamic { name: string, score?: i64 } = o;
    let score = v.score as? i64;
    let log = proc [&p] |msg| { std::io::print(msg) };
    std::io::print(length_squared(&p)); /* nested /* comment */ ok */
}
`;

export const SAMPLES: Record<Entry, string> = {
  statements: `// The inside of a block: statements, then an optional tail value.
let p = Point{ x: 3.0, y: 4.0 };
let o: gc object { name: string } = gc .{ name: "Ada" };
let Some(score) = o.score as? i64 else { return };
let log = proc [&p] |msg| { std::io::print(msg) };
for i in 0..score {
    log(i);
}
'outer: while let Some(x) = it.next() {
    if x > 3 { break 'outer; }
}
unsafe { std::unsafe::write(ptr, p.x) };
p.x * p.x + p.y * p.y
`,
  expression: `// One expression. Hover a node or token to see its source.
match v.score as? i64 {
    Some(s) if s >= 10 => gc .{ name: "Ada", score: s * 2 },
    Some(0..=9) | None => Point{ x: 1.0, y: -2.5 },
    _ => xs.iter().map(fn |x| x * factor).fold(0, proc [&log] |a, b| a + b),
}
`,
  type: `// One type.
gc dynamic {
    name: string,
    score?: i64,
    tags: [string; 4],
    on_event?: proc(&Event) -> bool,
    ..
}
`,
  pattern: `// One pattern.
Shape::Rect { w, h: 0.0..=1.0, .. } | Shape::Circle(r @ 1..) | .{ x, y: ref mut y2 }
`,
  file: FILE_SAMPLE,
  lex: FILE_SAMPLE,
};
