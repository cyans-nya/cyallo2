// The sources shown on first visit, one per entry kind. Longer programs are
// in the Examples menu (`examples.ts`).

import primes from "./examples/primes.ya?raw";

export type Entry = "file" | "expression" | "statements" | "type" | "pattern" | "lex";

export const ENTRIES: { value: Entry; label: string }[] = [
  { value: "file", label: "File" },
  { value: "expression", label: "Expression" },
  { value: "statements", label: "Statements" },
  { value: "type", label: "Type" },
  { value: "pattern", label: "Pattern" },
  { value: "lex", label: "Tokens only" },
];

export function entryLabel(entry: Entry): string {
  return ENTRIES.find((e) => e.value === entry)?.label ?? entry;
}

/** The number `analyze` takes for each entry kind. */
export const ENTRY_CODE: Record<Entry, number> = {
  lex: 0,
  expression: 1,
  type: 2,
  pattern: 3,
  statements: 4,
  file: 5,
};

const FILE_SAMPLE = primes;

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
unsafe { raw::write(ptr, p.x) };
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
