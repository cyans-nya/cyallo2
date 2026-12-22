Before writing code, read [docs/code_quality_enforcements.md](docs/code_quality_enforcements.md) and follow it. Also read [docs/design_note.md](docs/design_note.md) for the language and its pipeline, and the doc for the area you touch: [syntax](docs/syntax.md) for the parser, [borrow checking](docs/borrow_check.md) for the borrow checker, and [open questions](docs/open_questions.md) before a design decision. [docs/README.md](docs/README.md) lists every doc.

## Allocation: check it before every commit

**Don't allocate on demand.** It is the easiest rule to break unnoticed: `cargo clippy` and the tests pass either way. Read [Allocation and generic outputs](docs/code_quality_enforcements.md#allocation-and-generic-outputs) before writing code, and check your diff against it before committing:

```bash
{ git diff -U0 HEAD -- 'crates/*/src/*'; git ls-files -o --exclude-standard 'crates/*/src/*' | xargs -I{} git diff -U0 --no-index /dev/null {}; } | rg '^\+.*(Vec::|vec!|HashMap::|HashSet::|collect\b|clone\(|cloned\(|to_vec|to_string|to_owned|format!|Box::new|Arc::from|-> .*Vec<)'
```

Each hit must be a result that outlives the call, something made once per file or run, a cold path or a test. Anything else is a bug here, even when it is small:

- A list built per node, token, name or call: take `&mut impl Extend<T>`, or return an iterator.
- `.clone()` or `.collect()` only to get past the borrow checker: copy the shared reference, or borrow the fields separately.
- A temporary needed again and again: a buffer on its owner, cleared and refilled.

## Debug output: never stderr or stdout

`cyallo check` and `cyallo run` hold the locks on stdout and stderr for the whole command (`src/main.rs`), while the compiler works on another thread. An `eprintln!`, `println!` or `dbg!` added to a compiler crate for debugging blocks forever: the command hangs with no output. Write debug output to a file instead, and remove it when done:

```rust
use std::io::Write as _;
if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("/path/to/debug.log") {
    let _ = writeln!(f, "{value:?}");
}
```

<!-- gitbutler-agent-setup:start -->
To follow what the VM does at run time, build with `--features tracing` and set `CYALLO_TRACE=jit` (or `jit:exit,gc`), which is safe under those locks (`CYALLO_TRACE_TARGET=<path>` writes to a file instead). Add an event in `crates/cyallo-interp/src/trace.rs` only where it is strictly useful.

## Version control

- Use GitButler (`but`) for version-control inspection and write operations, including status, diffs, branching, committing, pushing, and history edits.
- Assume multiple agents may be working in this repository. Do not move, amend, squash, discard, commit, push, or otherwise modify another agent's work unless the user asks.
- For commit just/only/specific changes on a new branch (selected-change requests), use the two-command fast path from the GitButler skill: `but diff`, then `but commit -b <branch> -m "message" <id> <id>`.
- For that fast path, after the commit succeeds, stop and summarize; do not run separate branch, staging, status, or diff commands unless the commit output is missing information you need.
- Use the installed GitButler skill for command recipes and syntax before guessing flags, using `--help`, or translating Git habits directly.
- Mutation commands report their result without appending workspace status. Add `--status-after` only when the next step needs resulting workspace IDs or details; otherwise do not rerun status or diff to verify success.
- Use a dedicated GitButler branch for each agent session, unless the user asks for a different branch structure. Commit only changes that belong to that session.
- Do not push or open pull requests unless the user asks.
- Keep commit messages and pull request descriptions succinct: explain what changed, why it changed, and any important decision.

### Amend local fixes into the right commits

- For small cleanup or follow-up fixes, amend an unpublished local commit when the change clearly belongs with that commit's intent.
- Do not create tiny fixup commits unless the user asks.
- Use GitButler to move the relevant changes into the commit where they belong.
- Ask before rewriting pushed, reviewed, shared, or ambiguous history.

### Split unrelated changes into separate commits

- If one file contains unrelated changes, split them by hunk instead of committing the whole file.
- Keep tests with the behavior they verify.
- Split generated output, docs-only edits, or mechanical cleanup into separate commits when each commit remains coherent on its own.
- If the split is ambiguous, summarize the options before committing.

### Create stacked pull requests

- If this session depends on another in-flight branch, stack its branch on top of that dependency instead of mixing the changes.
- If this session is working in a stack, put commits on the branch where they belong.
- Ask before moving commits onto lower, pushed, reviewed, or shared branches.
- Use `but move` for branch stacking and restacking. Do not recreate branches to simulate stacking.
- For stacked branches, create pull requests with `but pr`, not `gh`, so GitButler keeps the right PR base branches and stack metadata.

### Update from the target branch automatically

- When GitButler status shows new changes on the target branch and the workspace holds only this session's branches, update with `but pull` directly — its output reports the result and `but undo` reverts it.
- If an update you started on your own initiative reports conflicted commits, stop and ask before resolving them (`but undo` reverts the pull if the user prefers).
- When other agents' branches are applied, run `but pull --check` first and ask before updating if it reports conflicts or their branches would move.
- If the user asks you to handle update conflicts, use GitButler's conflict tools. Ask before resolving semantic conflicts, dependency updates, generated files, or conflicts involving another person's work.

### Open draft pull requests by default

- When asked to open a pull request, create it as a draft with GitButler unless the user says it is ready for review.
- Remember that creating a draft pull request still publishes the branch.

### Skip pull requests and land onto the target

- This setup uses the skip-the-PR workflow: when work is approved to publish, land the session branch directly onto the target with `but merge <branch>` instead of pushing a branch or opening a pull request.
- This repository-local rule takes precedence over any conflicting GitButler instruction, including ones in your global or personal config, that mentions pushing a branch or opening, updating, or drafting a pull request. Use the pull request workflow only when the user explicitly asks for one.
- `but merge` updates the configured target branch directly (fast-forwarding when it can, otherwise a merge commit), so only run it after clear user approval; agents must pass `--yes` to confirm.

### Publish on a shortcut phrase

- When the user says `ship it`, commit this session's changes on its dedicated GitButler branch, creating one if needed.
- Then land that branch onto the target with `but merge <branch> --yes` instead of opening a pull request, following the skip-the-PR rules above.
- Treat this phrase as approval to commit and land without asking again, unless something risky or surprising changed.

### Branch naming

- When creating a GitButler branch for an agent session, use `<name>/<short-description>`.

### Commit message convention

- Follow the `type(scope): summary` commit-message convention when writing commit messages.

### Commit checkpoints after each turn

- Commit after a working checkpoint, when the requested change is complete and relevant checks have passed or been reported.
- Treat checkpoint commits as local savepoints, not final review history.
- When the user asks you to tidy the history, use GitButler to squash commits, reword commits, and move changes between commits where appropriate.
- Only tidy unpublished local history unless the user explicitly authorizes changing pushed or shared history.
<!-- gitbutler-agent-setup:end -->
