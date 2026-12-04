// The output panes on the right, in the order of their tabs, and small
// helpers the panes share for counts and positions.

import type { AstNode } from "./analysis";

export const OUTPUT_TABS = [
  { value: "tokens", label: "Tokens" },
  { value: "ast", label: "AST" },
  { value: "hir", label: "HIR" },
  { value: "air", label: "AIR" },
  { value: "mir", label: "MIR" },
  { value: "bytecode", label: "Bytecode" },
  { value: "run", label: "Run" },
  { value: "diagnostics", label: "Diagnostics" },
  { value: "json", label: "JSON" },
] as const;

export type OutputTab = (typeof OUTPUT_TABS)[number]["value"];

export function isOutputTab(value: string | null): value is OutputTab {
  return OUTPUT_TABS.some((t) => t.value === value);
}

/** How a tree pane shows its tree: as rows, as an S-expression, or as JSON. */
export type TreeView = "tree" | "text" | "json";

/** Long lists are rendered this many rows at a time, so a large file stays
 *  responsive. */
export const ROWS_PER_PAGE = 1000;

/** `1 token`, `157 tokens`, `1,024 tokens`. */
export function count(n: number, one: string, many = `${one}s`): string {
  return `${n.toLocaleString("en-US")} ${n === 1 ? one : many}`;
}

/** The number of nodes in a tree, the root included. */
export function nodeCount(root: AstNode): number {
  let n = 0;
  const stack = [root];
  for (let node = stack.pop(); node; node = stack.pop()) {
    n++;
    for (const c of node.children) stack.push(c.node);
  }
  return n;
}

/** The number of nodes a desugaring generated (HIR only). */
export function generatedCount(root: AstNode): number {
  let n = 0;
  const stack = [root];
  for (let node = stack.pop(); node; node = stack.pop()) {
    if (node.props.desugaring !== undefined) n++;
    for (const c of node.children) stack.push(c.node);
  }
  return n;
}
