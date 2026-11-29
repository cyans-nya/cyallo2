// Example programs for the Examples menu. Each one is a `.ya` file in
// `examples/`, parsed as a whole file; `playground/wasm` has a test that
// every example except `recovery.ya` parses and lowers without a problem.

import type { OutputTab } from "./output";
import closures from "./examples/closures.ya?raw";
import desugar from "./examples/desugar.ya?raw";
import generics from "./examples/generics.ya?raw";
import memory from "./examples/memory.ya?raw";
import patterns from "./examples/patterns.ya?raw";
import recovery from "./examples/recovery.ya?raw";
import tour from "./examples/tour.ya?raw";
import worlds from "./examples/worlds.ya?raw";

export interface Example {
  title: string;
  /** What it shows, in a few words. */
  blurb: string;
  /** The output tab worth opening first. */
  tab: OutputTab;
  source: string;
}

export const EXAMPLES: Example[] = [
  { title: "Tour", blurb: "Records, enums, fn and proc", tab: "ast", source: tour },
  {
    title: "Generics and traits",
    blurb: "[T: Ord], ::[..], .[..], impl[T]",
    tab: "ast",
    source: generics,
  },
  {
    title: "Components and worlds",
    blurb: "#![world(..)], world { .. }",
    tab: "ast",
    source: worlds,
  },
  { title: "Desugaring", blurb: "for, while, ranges and ? in HIR", tab: "hir", source: desugar },
  { title: "Memory and views", blurb: "gc, rc, weak, dynamic, delete", tab: "ast", source: memory },
  { title: "Closures", blurb: "fn closures and capture lists", tab: "ast", source: closures },
  { title: "Patterns", blurb: "match, ranges, bindings", tab: "ast", source: patterns },
  {
    title: "Error recovery",
    blurb: "Broken code and its diagnostics",
    tab: "diagnostics",
    source: recovery,
  },
];
