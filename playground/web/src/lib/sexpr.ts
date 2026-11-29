// Pretty-prints the one-line S-expressions the parser and HIR printers
// write: a list that fits on a line stays on it, a longer one puts each
// child on its own indented line.

/** Lists longer than this are broken over several lines. */
const WIDTH = 72;
const INDENT = "  ";

type Sexpr = string | Sexpr[];

/** Splits the text into `(`, `)` and atoms. String and char literals and
 *  `<lang ..>` names are single atoms even when they contain spaces or
 *  parentheses. */
function tokenize(text: string): string[] {
  const out: string[] = [];
  let i = 0;
  while (i < text.length) {
    const c = text[i];
    if (c === " " || c === "\n" || c === "\t") {
      i++;
    } else if (c === "(" || c === ")") {
      out.push(c);
      i++;
    } else if (c === '"') {
      let j = i + 1;
      while (j < text.length && text[j] !== '"') j += text[j] === "\\" ? 2 : 1;
      out.push(text.slice(i, j + 1));
      i = j + 1;
    } else if (text.startsWith("<lang ", i)) {
      // A lang item, plus any marker written right after it (`<lang X>#for`).
      const j = text.indexOf(">", i);
      let end = j < 0 ? text.length : j + 1;
      while (end < text.length && !" \n\t()".includes(text[end])) end++;
      out.push(text.slice(i, end));
      i = end;
    } else if (c === "'" && text[i + 2] === "'") {
      out.push(text.slice(i, i + 3));
      i += 3;
    } else if (c === "'" && text[i + 1] === "\\") {
      const j = text.indexOf("'", i + 2);
      const end = j < 0 ? text.length : j + 1;
      out.push(text.slice(i, end));
      i = end;
    } else {
      let j = i;
      while (j < text.length && !" \n\t()".includes(text[j])) j++;
      out.push(text.slice(i, j));
      i = j;
    }
  }
  return out;
}

function parse(tokens: string[]): Sexpr[] {
  const root: Sexpr[] = [];
  const stack: Sexpr[][] = [root];
  for (const t of tokens) {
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
