// The output panes on the right, in the order of their tabs, and small
// helpers the panes share for counts and positions.

import type { AstNode } from "./analysis";
import type { ProblemStage } from "./problems";
import type { Entry } from "./sample";

export const OUTPUT_TABS = [
  { value: "run", label: "Run" },
  { value: "pipeline", label: "Pipeline" },
  { value: "problems", label: "Problems" },
] as const;

export type OutputTab = (typeof OUTPUT_TABS)[number]["value"];

export function isOutputTab(value: string | null): value is OutputTab {
  return OUTPUT_TABS.some((t) => t.value === value);
}

/** Compiler pipeline stages shown in order inside the Pipeline tab. */
export const PIPELINE_STAGES = [
  { value: "tokens", label: "Tokens", problemStage: "lexer" },
  { value: "ast", label: "AST", problemStage: "parser" },
  { value: "hir", label: "HIR", problemStage: "hir" },
  { value: "air", label: "AIR", problemStage: "air" },
  { value: "mir", label: "MIR", problemStage: "mir" },
  { value: "bytecode", label: "Bytecode", problemStage: "bytecode" },
] as const satisfies readonly { value: string; label: string; problemStage: ProblemStage }[];

export type CompilerStage = (typeof PIPELINE_STAGES)[number]["value"];
export type PipelineStage = CompilerStage | "json";

export function isPipelineStage(value: string | null): value is PipelineStage {
  return value === "json" || PIPELINE_STAGES.some((s) => s.value === value);
}

/** Whether a pipeline stage produces output for `entry`. */
export function isStageAvailable(stage: PipelineStage, entry: Entry): boolean {
  switch (stage) {
    case "tokens":
    case "json":
      return true;
    case "ast":
      return entry !== "lex";
    case "hir":
      return entry === "file" || entry === "expression" || entry === "statements";
    case "air":
    case "mir":
    case "bytecode":
      return entry === "file";
  }
}

/** Why a stage is unavailable for `entry`, for tooltips. */
export function stageUnavailableReason(stage: CompilerStage): string {
  switch (stage) {
    case "tokens":
      return "";
    case "ast":
      return "Not available for Tokens only";
    case "hir":
      return "Available for File, Expression and Statements";
    case "air":
    case "mir":
    case "bytecode":
      return "Available when parsing a whole File";
  }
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
