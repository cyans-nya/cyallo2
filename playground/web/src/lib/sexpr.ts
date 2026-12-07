// Pretty-prints the one-line S-expressions the parser and HIR printers
// write: a list that fits on a line stays on it, a longer one puts each
// child on its own indented line.

/** Lists longer than this are broken over several lines. */
const WIDTH = 72;
const INDENT = "  ";

type Sexpr = string | Sexpr[];

/** An atom or parenthesis, and where it starts in the text. */
interface Token {
  text: string;
  start: number;
}

/** Splits the text into `(`, `)` and atoms. String and char literals,
 *  `<lang ..>` names and `#[..]` attributes are single atoms even when they
 *  contain spaces or parentheses. */
function tokenize(text: string): Token[] {
  const out: Token[] = [];
  const push = (start: number, end: number) => out.push({ text: text.slice(start, end), start });
  let i = 0;
  while (i < text.length) {
    const c = text[i];
    if (c === " " || c === "\n" || c === "\t") {
      i++;
    } else if (c === "(" || c === ")") {
      push(i, i + 1);
      i++;
    } else if (c === '"') {
      let j = i + 1;
      while (j < text.length && text[j] !== '"') j += text[j] === "\\" ? 2 : 1;
      push(i, j + 1);
      i = j + 1;
    } else if (text.startsWith("#[", i) || text.startsWith("#![", i)) {
      // An attribute, `#[cyallo::runtime(x)]` or `#![world(sdk::W)]`, up to its `]`.
      let depth = 0;
      let j = i;
      for (; j < text.length; j++) {
        if (text[j] === "[") depth++;
        else if (text[j] === "]" && --depth === 0) break;
      }
      push(i, j + 1);
      i = j + 1;
    } else if (text.startsWith("<lang ", i)) {
      // A lang item, plus any marker written right after it (`<lang X>#for`).
      const j = text.indexOf(">", i);
      let end = j < 0 ? text.length : j + 1;
      while (end < text.length && !" \n\t()".includes(text[end])) end++;
      push(i, end);
      i = end;
    } else if (c === "'" && text[i + 2] === "'") {
      push(i, i + 3);
      i += 3;
    } else if (c === "'" && text[i + 1] === "\\") {
      const j = text.indexOf("'", i + 2);
      const end = j < 0 ? text.length : j + 1;
      push(i, end);
      i = end;
    } else {
      let j = i;
      while (j < text.length && !" \n\t()".includes(text[j])) j++;
      push(i, j);
      i = j;
    }
  }
  return out;
}

function parse(tokens: Token[]): Sexpr[] {
  const root: Sexpr[] = [];
  const stack: Sexpr[][] = [root];
  for (const { text: t } of tokens) {
    const top = stack[stack.length - 1];
    if (t === "(") {
      const list: Sexpr[] = [];
      top.push(list);
      stack.push(list);
    } else if (t === ")") {
      // An unbalanced `)` is kept as an atom rather than dropped.
      if (stack.length > 1) stack.pop();
      else top.push(t);
    } else {
      top.push(t);
    }
  }
  return root;
}

function flat(e: Sexpr): string {
  return typeof e === "string" ? e : `(${e.map(flat).join(" ")})`;
}

function format(e: Sexpr, indent: string): string {
  const one = flat(e);
  if (typeof e === "string" || one.length + indent.length <= WIDTH || e.length === 0) return one;
  const [head, ...rest] = e;
  const inner = indent + INDENT;
  const lines = rest.map((child) => inner + format(child, inner));
  return `(${format(head, inner)}\n${lines.join("\n")})`;
}

/** The text, pretty-printed. */
export function prettySexpr(text: string): string {
  return parse(tokenize(text))
    .map((e) => format(e, ""))
    .join("\n");
}

/** A run of text and the class that colours it (empty for plain text). */
export interface Segment {
  text: string;
  cls: string;
}

/** Where a `#marker` suffix starts in an atom such as `block#for` or
 *  `<lang None>#for`, or -1. A `#` inside a string or char literal is not
 *  a marker. */
function markerStart(atom: string): number {
  if (atom.startsWith('"') || atom.startsWith("'")) return -1;
  const from = atom.startsWith("<") ? Math.max(atom.indexOf(">"), 0) : 0;
  return atom.indexOf("#", from);
}

/** The class of an atom without its marker. `head` is true for the first
 *  atom of a list, which names the node. */
function atomClass(atom: string, head: boolean): string {
  if (atom.startsWith("<lang ")) return "sx-lang";
  if (/^<_\d+>$/.test(atom)) return "sx-gen";
  if (atom.startsWith('"') || /^'(\\.+|.)'$/.test(atom)) return "sx-string";
  if (atom.startsWith("'")) return "sx-label";
  if (/^-?\d/.test(atom)) return "sx-number";
  return head ? "sx-head" : "";
}

/** Colours an S-expression text, such as the output of `prettySexpr`,
 *  keeping its layout. */
export function highlightSexpr(text: string): Segment[] {
  const out: Segment[] = [];
  let at = 0;
  let afterOpen = false;
  for (const { text: t, start } of tokenize(text)) {
    if (start > at) out.push({ text: text.slice(at, start), cls: "" });
    at = start + t.length;
    if (t === "(" || t === ")") {
      out.push({ text: t, cls: "sx-paren" });
      afterOpen = t === "(";
      continue;
    }
    const mark = markerStart(t);
    const atom = mark < 0 ? t : t.slice(0, mark);
    out.push({ text: atom, cls: atomClass(atom, afterOpen) });
    if (mark >= 0) out.push({ text: t.slice(mark), cls: "sx-mark" });
    afterOpen = false;
  }
  if (at < text.length) out.push({ text: text.slice(at), cls: "" });
  return out;
}
