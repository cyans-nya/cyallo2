// Unified compiler problems across every stage (lexer, parser, HIR, AIR,
// MIR, bytecode), so the Problems pane, header badge, stage indicators and
// editor underlines all agree.

import type { Report } from "./analysis";

export const PROBLEM_STAGES = ["lexer", "parser", "hir", "air", "mir", "bytecode"] as const;

export type ProblemStage = (typeof PROBLEM_STAGES)[number];

export const STAGE_LABELS: Record<ProblemStage, string> = {
  lexer: "Lexer",
  parser: "Parser",
  hir: "HIR",
  air: "AIR",
  mir: "MIR",
  bytecode: "Bytecode",
};

export type ProblemSeverity = "error" | "warning";

export interface UnifiedProblem {
  stage: ProblemStage;
  severity: ProblemSeverity;
  message: string;
  code: string | null;
  start: number | null;
  end: number | null;
  fix: { start: number; end: number; text: string }[] | null;
}

export interface ProblemCounts {
  errors: number;
  warnings: number;
  total: number;
}

/** Cascade message emitted by `playground/wasm` when MIR or bytecode is
 *  skipped because an earlier stage already failed. Not a real error of its own. */
export function isNotBuiltError(message: string): boolean {
  return message.startsWith("not built:");
}

/** Collects every real error and warning from a report in pipeline order. */
export function collectProblems(report: Report | null): UnifiedProblem[] {
  if (!report) return [];
  const out: UnifiedProblem[] = [];

  if (report.error) {
    out.push({
      stage: "lexer",
      severity: "error",
      message: report.error,
      code: null,
      start: null,
      end: null,
      fix: null,
    });
  }

  for (const d of report.diagnostics) {
    out.push({
      stage: d.stage,
      severity: "error",
      message: d.message,
      code: d.code,
      start: d.start,
      end: d.end,
      fix: d.fix,
    });
  }

  if (report.air) {
    for (const e of report.air.errors) {
      out.push({
        stage: "air",
        severity: e.warning ? "warning" : "error",
        message: e.message,
        code: null,
        start: e.start,
        end: e.end,
        fix: null,
      });
    }
  }

  if (report.mir) {
    for (const e of report.mir.errors) {
      if (isNotBuiltError(e.message)) continue;
      out.push({
        stage: "mir",
        severity: e.warning ? "warning" : "error",
        message: e.message,
        code: null,
        start: e.start,
        end: e.end,
        fix: null,
      });
    }
  }

  if (report.bytecode) {
    for (const e of report.bytecode.errors) {
      if (isNotBuiltError(e.message)) continue;
      out.push({
        stage: "bytecode",
        severity: "error",
        message: e.message,
        code: null,
        start: e.start,
        end: e.end,
        fix: null,
      });
    }
  }

  return out;
}

export function countBySeverity(problems: readonly UnifiedProblem[]): ProblemCounts {
  let errors = 0;
  let warnings = 0;
  for (const p of problems) {
    if (p.severity === "warning") warnings++;
    else errors++;
  }
  return { errors, warnings, total: errors + warnings };
}

/** Returns `'error'` if `stage` has any error, `'warning'` if it only has
 *  warnings, or `null` if it is clean. */
export function stageTone(
  problems: readonly UnifiedProblem[],
  stage: ProblemStage,
): ProblemSeverity | null {
  let tone: ProblemSeverity | null = null;
  for (const p of problems) {
    if (p.stage !== stage) continue;
    if (p.severity === "error") return "error";
    tone = "warning";
  }
  return tone;
}
