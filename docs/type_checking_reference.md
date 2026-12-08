# Type checking reference: Rust, Zig and the languages between

Research notes for the type checker in AIR's second half (see [Analyzed IR](./design_note.md#analyzed-ir) in the design note). They prepare decisions that are still open, and make none. Gathered November 2026.

**Sources.** Primary sources only, each linked where it is used:

- **Rust:** the [rustc dev guide](https://rustc-dev-guide.rust-lang.org/), the [Rust Reference](https://doc.rust-lang.org/reference/), and `compiler/` in [rust-lang/rust](https://github.com/rust-lang/rust/tree/7f04ca52bddaf079d06bb4b9c8088089117ed8af/compiler) at commit `7f04ca52`.
- **Zig:** the [0.17.1 language reference](https://ziglang.org/documentation/0.17.1/), and `src/Sema.zig` and `src/InternPool.zig` in [ziglang/zig on Codeberg](https://codeberg.org/ziglang/zig/src/commit/6f284f8deff52ccd6d5a690e6e5ce9e152efed1b/src) at commit `6f284f8d`.
- **Lean 4:** the [Lean language reference](https://lean-lang.org/doc/reference/latest/). **Idris 2:** the [tutorial](https://idris2.readthedocs.io/en/latest/tutorial/typesfuns.html).
- **C++:** [cppreference on constraints](https://en.cppreference.com/w/cpp/language/constraints), the [draft standard](https://eel.is/c++draft/temp.res.general), and Stroustrup's [P0557R1](https://www.stroustrup.com/good_concepts.pdf).
- **Swift:** `docs/` in [swiftlang/swift](https://github.com/swiftlang/swift/tree/8c77426ffb28cfd6898230c54f0200870823a8a1/docs) at commit `8c77426f`.
- **Papers:** Dunfield and Krishnaswami, [*Bidirectional Typing*](https://arxiv.org/abs/1908.05839) (ACM Computing Surveys, 2021), and Pierce and Turner, [*Local Type Inference*](https://www.cis.upenn.edu/~bcpierce/papers/lti-toplas.pdf) (TOPLAS, 2000).

## 1. How Rust checks types

### Where it runs

- **Two steps.** *Type collection* turns the types written in signatures into the compiler's internal `Ty`, without looking at any body. Checking bodies is a separate crate, `rustc_hir_typeck` ([dev guide: HIR type checking](https://rustc-dev-guide.rust-lang.org/hir-typeck/summary.html)). That chapter is still marked "TODO: actually talk about type checking", so the order below comes from the source.
- **On HIR, one body at a time.** The `typeck` query checks one body. It checks the body, runs fallback for unsolved variables, checks casts, analyses closures, reports ambiguous obligations, and then writes the solved types into a side table ([`lib.rs`, `typeck_with_inspect`](https://github.com/rust-lang/rust/blob/7f04ca52bddaf079d06bb4b9c8088089117ed8af/compiler/rustc_hir_typeck/src/lib.rs#L236-L280)).
- **THIR comes after.** THIR is HIR with every type filled in. Auto-refs and auto-derefs are explicit in it, and method calls and overloaded operators are plain function calls. It holds only bodies, and is used to build MIR ([dev guide: THIR](https://rustc-dev-guide.rust-lang.org/thir.html)). Cyallo's AIR would play both roles: HIR plus types, before MIR.

### Inference variables and unification

- **Hindley–Milner, extended.** Inference is "based on the standard Hindley-Milner (HM) type inference algorithm", with extensions for subtyping, regions and higher-ranked types ([dev guide: type inference](https://rustc-dev-guide.rust-lang.org/type-inference.html)).
- **Kinds of variable.** General type variables unify with any type. *Integral* variables come from integer literals and unify only with integer types; *float* variables likewise with float types. Region and const variables are kept too (same page).
- **Snapshots.** Changes to the inference tables can be rolled back, in stack order, so the checker can try something and undo it (`probe`, `commit_if_ok`) (same page).
- **Regions are solved last.** Lifetime constraints are collected and solved at the end, not unified eagerly (same page). Cyallo has no borrow rules yet, so this part can wait.

### Trait solving and obligations

- **An obligation** is a trait bound that must hold. Selection gives a resolution, an error, or *ambiguity* ("not yet sure"), usually because a type is still an inference variable ([dev guide: trait resolution](https://rustc-dev-guide.rust-lang.org/traits/resolution.html)).
- **The fulfillment context** is a worklist of pending obligations. Solving one may add nested ones, and solving them "constrains inference variables" (same page). The checker retries the worklist as it goes, and again after fallback, because fallback can unblock stalled goals ([`fallback.rs`](https://github.com/rust-lang/rust/blob/7f04ca52bddaf079d06bb4b9c8088089117ed8af/compiler/rustc_hir_typeck/src/fallback.rs#L22-L45)).
- **Candidates.** A goal is proved by an `Impl` candidate (a written `impl`) or a `ParamEnv` candidate (a bound assumed in the current generic body). Inside `fn f<T: Clone>`, `T: Clone` is assumed, because callers prove it ([dev guide: the new solver](https://rustc-dev-guide.rust-lang.org/solve/trait-solving.html)). This is what "checked once against the bounds" means in practice. The same page lists equality on associated items (`<Vec<T> as IntoIterator>::Item == T`) as another kind of goal, which is the kind of bound Q23.6 asks about.
- **A type that must be known.** When a type is still an inference variable where its structure is needed, or an obligation stays ambiguous after fallback, rustc reports E0282, "type annotations needed" ([error index: E0282](https://doc.rust-lang.org/error_codes/E0282.html)).
- **Two solvers.** The old solver is still documented, and a new one is in progress (same pages). Both share the shape that matters here: goals, a parameter environment, and success, ambiguity or error.

### Literal fallback

- **Integer literals** without a suffix take their type from inference. If the context under-constrains it, the type is `i32`; if it over-constrains it, that is an error ([Reference: integer literals](https://doc.rust-lang.org/reference/expressions/literal-expr.html#integer-literal-expressions)). **Float literals** default to `f64` the same way ([floating-point literals](https://doc.rust-lang.org/reference/expressions/literal-expr.html#floating-point-literal-expressions)).
- **Fallback runs once per body, after everything else.** Unconstrained integer variables become `i32`, float variables `f64`, and other variables may become `()` or `!`. If the body already had errors, every variable falls back to the error type instead ([`fallback.rs`](https://github.com/rust-lang/rust/blob/7f04ca52bddaf079d06bb4b9c8088089117ed8af/compiler/rustc_hir_typeck/src/fallback.rs#L47-L66)).
- **The default is fragile.** rustc falls back to `f32` instead of `f64` when a bound `f32: From<{float}>` is pending, with a future-compatibility warning, so that adding `impl From<f16> for f32` doesn't break code ([`fallback.rs`](https://github.com/rust-lang/rust/blob/7f04ca52bddaf079d06bb4b9c8088089117ed8af/compiler/rustc_hir_typeck/src/fallback.rs#L130-L145)). Defaulting interacts with trait solving: adding an `impl` can change which type a literal gets.

### Coercions and expected types

- **Coercion sites** are places where "the desired type is explicit or can be derived by propagation from explicit types": typed `let`, `const` and `static`, call arguments, struct fields, function results and assignments, and inside them array elements, tuple fields and block tails ([Reference: coercion sites](https://doc.rust-lang.org/reference/type-coercions.html#coercion-sites)).
- **Two kinds.** A one-to-one coercion goes to a known target. A *LUB* coercion takes several source types (the arms of a `match`, the branches of an `if`) and computes a target they all coerce to ([dev guide: coercions](https://rustc-dev-guide.rust-lang.org/hir-typeck/coercions.html)).
- **Adjustments.** A coercion records what it did (auto-deref, unsizing, ..) in the type-check results, and THIR makes the steps explicit. After that, there are no coercions, only casts and subtyping (same page).
- **Expected types flow down.** Every expression is checked with an `Expectation`: none, "has type T", "castable to T", or "will be borrowed and unsized to T" ([`expectation.rs`](https://github.com/rust-lang/rust/blob/7f04ca52bddaf079d06bb4b9c8088089117ed8af/compiler/rustc_hir_typeck/src/expectation.rs#L8-L24)). It is only a hint. For branches, an expected type that is still a bare variable is dropped, since filling it from one arm could clash with the other (same file).

## 2. How Zig evaluates types during semantic analysis

### Comptime parameters are generics

- "Compile-time parameters is how Zig implements generics. It is compile-time duck typing." A `comptime` argument must be known at the call site, and inside the function its value is known ([langref: compile-time parameters](https://ziglang.org/documentation/0.17.1/#Compile-Time-Parameters)).
- **Each instantiation is analysed with its arguments.** `max(bool, true, false)` fails with `operator > not allowed for type 'bool'`, reported *inside `max`'s body*, with a "referenced by" note that points at the caller. A branch on a comptime-known condition is skipped entirely when not taken (same section).
- **Generic types are functions that return `type`**: `fn List(comptime T: type) type { return struct { .. }; }` ([langref: generic data structures](https://ziglang.org/documentation/0.17.1/#Generic-Data-Structures)).

### Memoization

- "Functions called at compile-time are memoized", so `LinkedList(i32) == LinkedList(i32)` ([langref: struct](https://ziglang.org/documentation/0.17.1/#struct)).
- **In Sema**, a comptime call is memoized only when no argument can change comptime-variable state. The result is interned under the function and its argument values, with the number of branches the call used. A cache hit still charges that branch count to the caller ([`Sema.zig`](https://codeberg.org/ziglang/zig/src/commit/6f284f8deff52ccd6d5a690e6e5ce9e152efed1b/src/Sema.zig#L7182-L7218), [`InternPool.zig`, `MemoizedCall`](https://codeberg.org/ziglang/zig/src/commit/6f284f8deff52ccd6d5a690e6e5ce9e152efed1b/src/InternPool.zig#L2594-L2598)). So the fuel used doesn't depend on what is already cached.
- **Memoization is off under incremental compilation**, because callers don't record a dependency on the cached call. The comment adds that whether memoization is worth keeping should be checked ([`Sema.zig`](https://codeberg.org/ziglang/zig/src/commit/6f284f8deff52ccd6d5a690e6e5ce9e152efed1b/src/Sema.zig#L7182-L7192)). Type identity in Zig therefore doesn't rest on the call cache alone.
- **Runtime instances of generic functions** are interned separately, keyed by the generic function and its comptime arguments ([`getFuncInstance`](https://codeberg.org/ziglang/zig/src/commit/6f284f8deff52ccd6d5a690e6e5ce9e152efed1b/src/InternPool.zig#L9553-L9600), called from [`Sema.zig`](https://codeberg.org/ziglang/zig/src/commit/6f284f8deff52ccd6d5a690e6e5ce9e152efed1b/src/Sema.zig#L7014-L7021)).

### The eval branch quota

- `@setEvalBranchQuota` raises "the maximum number of backwards branches that compile-time code execution can use before giving up". The default is 1000, and a value below the current quota is ignored ([langref: @setEvalBranchQuota](https://ziglang.org/documentation/0.17.1/#setEvalBranchQuota)). In Sema, `default_branch_quota = 1000` ([`Sema.zig`](https://codeberg.org/ziglang/zig/src/commit/6f284f8deff52ccd6d5a690e6e5ce9e152efed1b/src/Sema.zig#L206)), and an inline call also counts as a branch (`emitBackwardBranch` at the call, [line 7180](https://codeberg.org/ziglang/zig/src/commit/6f284f8deff52ccd6d5a690e6e5ce9e152efed1b/src/Sema.zig#L7180)).
- **A known gap.** Unbounded comptime recursion should hit the quota, but the langref says "there is a design flaw in the compiler causing it to stack overflow instead" ([langref: compile-time expressions](https://ziglang.org/documentation/0.17.1/#Compile-Time-Expressions)). Fuel counted in steps doesn't bound the depth of the evaluator's own stack.

### Lazy analysis

- Analysis follows "discovery" rules: an analysed `@import` analyses the file, an analysed type analyses its `comptime` and `export` declarations, and an analysed reference to a declaration analyses that declaration ([langref: file and declaration discovery](https://ziglang.org/documentation/0.17.1/#File-and-Declaration-Discovery)). Namespace-level variables are "order-independent and lazily analyzed" ([langref](https://ziglang.org/documentation/0.17.1/#Namespace-Level-Variables)).

### Error-reporting trade-offs

- **The error is in the body; the cause is the caller.** In the `max(bool, ..)` example the error is in `max`, and the caller only appears in the "referenced by" trace (above). The author of `max` sees nothing until a caller instantiates it with a bad type.
- **Comptime failures read as stack traces**: the failing line, then "called at comptime here (7 times)" ([langref: compile-time expressions](https://ziglang.org/documentation/0.17.1/#Compile-Time-Expressions)).
- **Unreferenced code is never checked**, which is the rule Cyallo already has ([When errors are reported](./design_note.md#when-errors-are-reported)).
- Zig core-team writing on these trade-offs wasn't found; the points above come from the langref's own examples.

## 3. Mixing both: type-level evaluation with generic bodies checked once

The hard case for Cyallo is a call like `List(T)` inside a generic body, where `T` is a parameter: the body is checked once, so the call can't simply be run.

### Lean 4: normalise during checking, control what unfolds

- **Definitional equality** is "the mechanically-checkable relation that syntactically equates terms modulo their computational behavior". Conversion uses it, so types can be the result of computation. Its reductions are β, δ (unfolding definitions), ι (recursors on constructors) and ζ (`let`), plus η ([reference: the type system](https://lean-lang.org/doc/reference/latest/The-Type-System/)).
- **Reducibility controls unfolding.** Irreducible definitions "are not unfolded at all during elaboration". Semireducible ones (the default) are unfolded when checking definitional equality, but not by "potentially expensive automation such as type class instance synthesis". Definitions by well-founded recursion are irreducible by default ([reference: reducibility](https://lean-lang.org/doc/reference/latest/Definitions/Recursive-Definitions/#reducibility)).
- **Why.** Well-founded definitions are "frequently slow to compute with because they require reducing proof terms that are often very large", and `partial` functions are "opaque constants" that are "neither unfolded nor reduced" ([reference: recursive definitions](https://lean-lang.org/doc/reference/latest/Definitions/Recursive-Definitions/)).
- **Fuel is counted in allocations.** `synthInstance.maxHeartbeats` (default 20000) limits each type-class problem, where a heartbeat is a count of small memory allocations, in thousands ([reference: instance synthesis options](https://lean-lang.org/doc/reference/latest/Type-Classes/Instance-Synthesis/)).
- **What goes wrong:** whether two types are equal depends on how far the checker unfolds, so performance and even success depend on reducibility settings. The reference documents reducibility, but not the elaborator's normalisation algorithm itself (weak head normal form and so on); that wasn't found in a primary source.

### Idris 2: evaluate only total functions

- "Types are first-class, meaning that they can be computed and manipulated", for example `isSingleton : Bool -> Type` ([tutorial: first-class types](https://idris2.readthedocs.io/en/latest/tutorial/typesfuns.html#first-class-types)).
- "Only total functions will be evaluated during type checking. Partial functions can still be used in types, but will not be evaluated further" ([tutorial: totality](https://idris2.readthedocs.io/en/latest/tutorial/typesfuns.html#totality)).
- **What goes wrong:** a type built by a partial function stays stuck, so two such types are equal only if they are written the same way. Totality is a proof obligation that Cyallo's `fn` doesn't have (a `fn` may loop; [What a `fn` may not do](./design_note.md#what-a-fn-may-not-do)).

### Rust: const generics and const evaluation

- **Const parameter types** are limited to the integer types, `char` and `bool` on stable ([Reference: const generics](https://doc.rust-lang.org/reference/items/generics.html#const-generics)).
- **No expressions over parameters.** A const parameter may appear in a type only "as a standalone argument", as `N` or `{N}`, "they cannot be combined with other expressions" (same page). In the compiler, an expression like `N + 1` is an *anon const* that doesn't inherit the item's generic parameters, and name resolution refuses to resolve them inside it ([dev guide: const generics](https://rustc-dev-guide.rust-lang.org/const-generics.html)).
- **The general feature failed.** The dev guide calls `generic_const_exprs` "now dead": it "would have allowed for anon consts with types referencing generic parameters, but that design wound up unworkable". A narrower replacement is being tried (same page).
- **No reasoning by cases.** Even when `impl Bar for Foo<true>` and `impl Bar for Foo<false>` both exist, `Foo<B>: Bar` doesn't hold for a parameter `B` ([Reference: exhaustiveness](https://doc.rust-lang.org/reference/items/generics.html#r-items.generics.const.exhaustiveness)).
- **Evaluation** happens after the item's MIR is built and borrow-checked, through a MIR interpreter, and results used by the type system are *valtrees* ([dev guide: constant evaluation](https://rustc-dev-guide.rust-lang.org/const-eval.html)). Rust has no fuel in the language; a deny-by-default lint, `long_running_const_eval`, stops evaluation that runs too long, and can be allowed per constant ([`builtin.rs`](https://github.com/rust-lang/rust/blob/7f04ca52bddaf079d06bb4b9c8088089117ed8af/compiler/rustc_lint_defs/src/builtin.rs#L3283-L3315)).
- **What goes wrong:** keeping generic bodies checkable once has meant forbidding computation on parameters in types, and the attempt to lift that failed.

### C++ concepts: checked at use, not at definition

- Constraints select overloads and specializations, and "violations of constraints are detected at compile time, early in the template instantiation process". An atomic constraint is checked by substituting the arguments; an invalid substitution means "not satisfied". Subsumption between constraints is syntactic: "`N > 0` does not subsume `N >= 0`" ([cppreference: constraints](https://en.cppreference.com/w/cpp/language/constraints)).
- **Bodies are not checked against their concepts.** Stroustrup: "not checking template definitions against the template's concepts was a deliberate design choice". His reasons: gradual adoption (a constrained template must be able to call an unconstrained one), and "scaffolding code" (logging, debug aids, counters) that would otherwise change a template's interface ([P0557R1 §8.2](https://www.stroustrup.com/good_concepts.pdf)). He also notes that complete separate compilation "presupposes definition checking" (§8.3).
- **What is checked early** is only what doesn't depend on a parameter. A template for which no valid specialization can exist is "ill-formed, no diagnostic required" ([temp.res.general ¶6](https://eel.is/c++draft/temp.res.general)).
- **What goes wrong:** body errors are found "only uncomfortably late", at instantiation (P0557R1 §8.2), the Zig trade-off again.

### Swift: checked once, run once through witness tables

- In the original design, every operation in a generic body "type-checks to either an operation on some concrete type", an operation through a protocol's table, or one on a generic type. Each body is compiled once, so checking time "scales with the amount of code written rather than the amount of code instantiated". Specializing is an optimisation, done "at compile-time, link-time, or (if we have a JIT) run-time" ([`docs/archive/Generics.rst`, implementation model](https://github.com/swiftlang/swift/blob/8c77426ffb28cfd6898230c54f0200870823a8a1/docs/archive/Generics.rst#implementation-model)). That document is archived.
- **Value witness tables** hold a type's copy, destroy and allocation functions, and its size, alignment and stride ([`docs/ABI/TypeMetadata.rst`](https://github.com/swiftlang/swift/blob/8c77426ffb28cfd6898230c54f0200870823a8a1/docs/ABI/TypeMetadata.rst)). Protocol witness tables are keyed by protocol conformance ([`docs/SIL/SIL.md`, witness tables](https://github.com/swiftlang/swift/blob/8c77426ffb28cfd6898230c54f0200870823a8a1/docs/SIL/SIL.md#witness-tables)). This matches the "later, possibly" in [How generic code runs](./design_note.md#how-generic-code-runs).
- Swift has no type-building functions, so it doesn't face the `List(T)` question.

## 4. Bidirectional type checking

- **Two modes.** Checking verifies a term against a known type; synthesis infers a type from the term. Checking supports features where inference is undecidable, synthesis keeps annotations light, and the split "improves error locality" ([Dunfield and Krishnaswami, abstract](https://arxiv.org/abs/1908.05839)).
- **The Pfenning recipe**: introduction forms (a lambda, a pair, a record literal) *check*; elimination forms (application, field access) *synthesize*. Then "an annotation is required on a subterm if and only if an introduction form meets an elimination form", which is decidable from the term and its parent alone, so annotation needs are local and stable (§3.4, §4 and §4.5.4 of the survey).
- **Literals in practice.** "Many practical systems synthesize types for literals", against the strict recipe; this can be justified by treating literals as constants with given types (§6.5.1).
- **Local type inference** (Pierce and Turner) uses two local methods: type arguments of a polymorphic call are found by a local constraint solver, and expected types flow down into function arguments, so closure parameters need no annotations. Both work "without long-distance constraints such as unification variables" ([abstract and §1](https://www.cis.upenn.edu/~bcpierce/papers/lti-toplas.pdf)).
- **Mixing with unification.** Bidirectional systems can still have inference variables. The survey's own system instantiates them greedily, which can depend on argument order when subtyping is present: with `∀α. α → α → α`, a `Tabby` then a `Cat` fails where a `Cat` then a `Tabby` succeeds (§5.1.1). Rust's `Expectation` (section 1) is a bidirectional hint on top of HM unification.
- **Why it suits Cyallo's `.{ .. }`.** A literal with no type of its own is an introduction form that can only be checked. Zig works this way: an anonymous struct literal takes its type from its *result type*, which flows down through `const x: T = ..`, `@as(T, ..)`, struct fields and `&e` ([langref: result types](https://ziglang.org/documentation/0.17.1/#Result-Types), [anonymous struct literals](https://ziglang.org/documentation/0.17.1/#Anonymous-Struct-Literals)). Where branches meet, Zig uses *peer type resolution* to find a common type ([langref](https://ziglang.org/documentation/0.17.1/#Peer-Type-Resolution)), Rust a LUB coercion (section 1).

## 5. Literals, operators and methods

### Numeric literals

| Language | Unsuffixed integer literal | When nothing constrains it |
| --- | --- | --- |
| Rust | Integral inference variable | `i32` (floats `f64`), by fallback after the body ([Reference](https://doc.rust-lang.org/reference/expressions/literal-expr.html#integer-literal-expressions)) |
| Zig | Type `comptime_int`, "the type of integer literals", with no size limit ([primitive types](https://ziglang.org/documentation/0.17.1/#Primitive-Types), [runtime integer values](https://ziglang.org/documentation/0.17.1/#Runtime-Integer-Values)) | Stays `comptime_int`; it coerces to a fixed type when the value is known to fit ([coercion of comptime-known numbers](https://ziglang.org/documentation/0.17.1/#Type-Coercion-Compile-Time-Known-Numbers)) |
| Lean 4 | `OfNat α n`, a type class: any type with an instance accepts literals | A *default instance* of `OfNat Nat` picks `Nat` "in the absence of other type information" ([instance declarations](https://lean-lang.org/doc/reference/latest/Type-Classes/Instance-Declarations/), [default instances](https://lean-lang.org/doc/reference/latest/Type-Classes/Instance-Synthesis/)) |

### Operators

- **Rust: built in, and through traits.** On primitive types the operators are built in; for other types they go through `std::ops` and `std::cmp` (`Add`, `PartialEq`, `PartialOrd`, ..) ([Reference: operator expressions](https://doc.rust-lang.org/reference/expressions/operator-expr.html)). Except for `&&` and `||`, the checker "always treat[s] operators as if they are overloaded" and looks up the trait method. When both sides are already known primitive types, it then also enforces the built-in typing rules ([`op.rs`](https://github.com/rust-lang/rust/blob/7f04ca52bddaf079d06bb4b9c8088089117ed8af/compiler/rustc_hir_typeck/src/op.rs#L103-L148)).
- **Why the split.** The comment on `is_builtin_binop` says built-in operations "can trivially be evaluated in constants on stable", unlike the trait impls, and the split is meant to go once const trait impls are stable ([`op.rs`](https://github.com/rust-lang/rust/blob/7f04ca52bddaf079d06bb4b9c8088089117ed8af/compiler/rustc_hir_typeck/src/op.rs#L1328-L1339)). Cyallo runs `fn`s during checking, so it has the same pressure.
- **Zig: no overloading.** "There is no operator overloading" ([langref: operators](https://ziglang.org/documentation/0.17.1/#Operators)). Inside a generic body, `a > b` is checked per instantiation (section 2).

### Method resolution

- **The Reference's algorithm.** Build candidate receiver types by repeatedly dereferencing, then a final array unsizing; after each type `T`, add `&T` and `&mut T`. For each candidate, look first at `T`'s inherent methods, then at methods of visible traits (for a type parameter, its bounds first). Several matches at one step are an error ([Reference: method-call expressions](https://doc.rust-lang.org/reference/expressions/method-call-expr.html)).
- **Its surprise.** Because the search is per candidate type, a trait's `&self` method is found before an inherent `&mut self` method of the same name (same page, note). An inherent method on a trait object with a trait method's name can't be called at all (same page, warning).
- **In rustc,** a *probe* phase picks the method and the receiver adjustment, and a *confirm* phase applies it. The pick contains no inference variables, so it can be cached across call sites ([dev guide: method lookup](https://rustc-dev-guide.rust-lang.org/hir-typeck/method-lookup.html)).
- **The receiver must be known.** Method lookup resolves the receiver's type "by a single level", and reports an error if it is still a type variable; only numeric variables may stay unresolved ([`structurally_resolve_type`](https://github.com/rust-lang/rust/blob/7f04ca52bddaf079d06bb4b9c8088089117ed8af/compiler/rustc_hir_typeck/src/fn_ctxt/_impl.rs#L1597-L1605)). This is why checking order matters in Rust.

## What carries over to Cyallo

Options, with what each costs. None is chosen here; where the checker has since chosen, the [design note](./design_note.md#analyzed-ir) says so.

**Overall shape of the checker**

- **Signatures first, then bodies (Rust).** Each reachable body gets its own inference tables. Fits the reachability pass that already exists, and keeps bodies independent, so they could be checked in parallel.
- **Inference engine.** (a) HM unification with expected types as hints, as rustc does: strongest inference, but errors can appear far from their cause, and checking order matters for methods. (b) Bidirectional with local inference only (Pierce and Turner): predictable annotation rules and local errors, but fewer programs typecheck without annotations. (c) Bidirectional with inference variables solved greedily (the survey's §5.1): in between, but order-sensitive with subtyping, and Cyallo has width subtyping on views.

**`List(T)` inside a generic body** (the design's central question)

- **(a) Run only closed calls.** Evaluate a type-building call when all its `const` arguments are known; otherwise keep it as a stuck term, equal only to the same call with equal arguments. Rust's `ConstKind::Alias` and Idris' partial functions behave this way. Simple, but inside the body nothing is known about `List(T)` beyond its name, not even its fields.
- **(b) Evaluate open terms (Lean, Idris).** Run `List`'s body with `T` as a symbol, and stop where it branches on `T`. Field access on `List(T)` then works in the generic body. It needs an evaluator over symbolic values, and rules (like Lean's reducibility) for what unfolds, since success then depends on how far evaluation goes.
- **(c) Check each instance (Zig, C++).** Simplest and most expressive, but errors land in the body's component at a caller's request, which the [Checking](./design_note.md#checking) decision rules out across components. It could still be an option inside one component.
- **(d) Restrict, as Rust does.** Allow parameters in types only as standalone arguments. Rust's experience (`generic_const_exprs`, "unworkable") suggests that loosening this later is hard.

**Fuel and memoization**

- **What to count.** Branches and calls (Zig, already chosen), allocations (Lean's heartbeats), or a time-like lint (Rust). Zig's stack-overflow note suggests that a depth limit is needed as well as a step limit.
- **Cache hits.** Charging the cached branch count on a hit, as Zig does, keeps fuel use independent of evaluation order and of what other declarations ran first.
- **Incremental checking.** Zig turns memoization off under incremental compilation, because callers don't depend on cached calls. A language server that re-checks after edits would need either dependency edges from callers to cached calls, or type identity that doesn't rely on the cache.

**Numeric literals**

- **Rust-style.** Integral and float inference variables, defaulted after the body. Familiar; but the default interacts with trait solving (rustc's `f32` fallback warning).
- **Zig-style.** An unbounded literal type that coerces when the value fits. Works naturally for values computed during checking; but a literal with no context then has no runtime type.
- **Lean-style.** Literals through a lang-item trait (a `FromIntLiteral`, say), with a default. User types accept literals, at the cost of trait solving on every literal.

**Operators (Q23.7)**

- **Traits only.** One mechanism, and `fn max[T: Ord]` can use `>` in a body checked once. Primitive operations must then be evaluable during checking through trait impls, which is what Rust is still working towards.
- **Built in for primitives, traits for the rest (Rust today).** Fast paths for the interpreter and for evaluation during checking; two code paths in the checker.
- **No overloading (Zig).** Doesn't fit bodies checked once: `a > b` on a `T: Ord` needs some trait.

**Method resolution**

- **Rust's algorithm** (auto-deref steps, `&T` and `&mut T` per step, inherent before trait) is fully specified and could be copied, with its surprises (above). Its need for a known receiver type makes the checking order part of the language.
- **What Cyallo adds.** `gc` and `rc` pointers would be deref steps; a `dynamic` view has no static methods, so a call on it would be a runtime lookup; a trait as a type (`dyn`) has the same inherent-versus-trait clash as in Rust.

**`.{ .. }` literals and implicit conversions**

- **Checking mode only (Zig).** Without an expected type, the literal is an error that asks for an annotation. Predictable, by the Pfenning recipe's rule.
- **Or synthesize a structural record.** With no expected type, `.{ x: 1.0 }` would get the structural type `record { x: f64 }`, which can convert to a nominal record later. More programs work, but the literal's type then depends on whether context is present.
- **Conversions as coercions.** The implicit view conversions in [Conversions](./design_note.md#conversions) could be coercions at Rust's coercion sites, recorded as adjustments in AIR so MIR sees them explicitly. Branches then need a LUB rule (Rust) or peer type resolution (Zig).

## Not found in primary sources

- rustc's dev guide doesn't describe body checking itself (its chapter is a TODO); the order above is read from `rustc_hir_typeck`.
- The Lean reference doesn't document the elaborator's normalisation (weak head normal form, lazy unfolding during definitional-equality checks).
- No Zig core-team writing on the error-reporting trade-offs of per-instantiation checking was found; only the langref's examples.
- Swift's statement that generic bodies are type-checked once against their requirements is in an archived design document; no current Swift compiler doc that says so was found.
