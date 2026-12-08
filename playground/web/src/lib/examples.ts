// Example programs for the Examples menu. Each one is a `.ya` file in
// `examples/`, parsed as a whole file; `playground/wasm` has a test that
// every example except `recovery.ya` parses and lowers without a problem.

import type { OutputTab, PipelineStage } from "./output";
import buildingTypes from "./examples/building-types.ya?raw";
import closures from "./examples/closures.ya?raw";
import desugar from "./examples/desugar.ya?raw";
import fibonacci from "./examples/fibonacci.ya?raw";
import fizzbuzz from "./examples/fizzbuzz.ya?raw";
import generics from "./examples/generics.ya?raw";
import memory from "./examples/memory.ya?raw";
import patterns from "./examples/patterns.ya?raw";
import pipes from "./examples/pipes.ya?raw";
import primes from "./examples/primes.ya?raw";
import recovery from "./examples/recovery.ya?raw";
import shapes from "./examples/shapes.ya?raw";
import sorting from "./examples/sorting.ya?raw";
import tour from "./examples/tour.ya?raw";
import worlds from "./examples/worlds.ya?raw";

export type ExampleGroup = "runnable" | "language";

export interface Example {
  title: string;
  /** What it shows, in a few words. */
  blurb: string;
  group: ExampleGroup;
  /** The output tab worth opening first. */
  tab: OutputTab;
  /** Which pipeline stage to open when `tab` is `'pipeline'`. */
  stage?: PipelineStage;
  source: string;
}

export const EXAMPLES: Example[] = [
  {
    title: "Prime numbers",
    blurb: "Trial division and a sieve",
    group: "runnable",
    tab: "run",
    source: primes,
  },
  {
    title: "FizzBuzz",
    blurb: "for, if and printing",
    group: "runnable",
    tab: "run",
    source: fizzbuzz,
  },
  {
    title: "Fibonacci",
    blurb: "Recursion and a loop",
    group: "runnable",
    tab: "run",
    source: fibonacci,
  },
  {
    title: "Sorting and search",
    blurb: "Arrays, slices, Option",
    group: "runnable",
    tab: "run",
    source: sorting,
  },
  {
    title: "Shapes",
    blurb: "Records, enums and match",
    group: "runnable",
    tab: "run",
    source: shapes,
  },
  {
    title: "Pipes",
    blurb: "|> chains with $",
    group: "runnable",
    tab: "run",
    source: pipes,
  },
  {
    title: "Tour",
    blurb: "Records, enums, fn and proc",
    group: "language",
    tab: "pipeline",
    stage: "ast",
    source: tour,
  },
  {
    title: "Generics and traits",
    blurb: "[T: Ord], ::[..], .[..], impl[T]",
    group: "language",
    tab: "pipeline",
    stage: "ast",
    source: generics,
  },
  {
    title: "Building types",
    blurb: "Record arguments, without, |>",
    group: "language",
    tab: "pipeline",
    stage: "air",
    source: buildingTypes,
  },
  {
    title: "Components and worlds",
    blurb: "#![world(..)], world { .. }",
    group: "language",
    tab: "pipeline",
    stage: "ast",
    source: worlds,
  },
  {
    title: "Desugaring",
    blurb: "for, while, ranges, ? and |> in HIR",
    group: "language",
    tab: "pipeline",
    stage: "hir",
    source: desugar,
  },
  {
    title: "Memory and views",
    blurb: "gc, rc, weak, dynamic, delete",
    group: "language",
    tab: "pipeline",
    stage: "ast",
    source: memory,
  },
  {
    title: "Closures",
    blurb: "fn closures and capture lists",
    group: "language",
    tab: "pipeline",
    stage: "ast",
    source: closures,
  },
  {
    title: "Patterns",
    blurb: "match, ranges, bindings",
    group: "language",
    tab: "pipeline",
    stage: "ast",
    source: patterns,
  },
  {
    title: "Error recovery",
    blurb: "Broken code and its diagnostics",
    group: "language",
    tab: "problems",
    source: recovery,
  },
];
