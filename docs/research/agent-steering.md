# Steering coding agents in this repo

Researched 2026-12-21. Tags: **[M]** measured study, **[R]** practitioner or vendor report, **[V]** official docs or tested here, **[O]** our judgement.

**Decision:** keep prose tiny, put rules in one Rust binary (`cargo xtask`), derive status instead of writing it down, and land through one local command, because GitHub cannot gate this repo.

## Evidence that shapes the design

- [M] Context files did not generally raise success and added over 20% cost. Instructions in them were followed; repository overviews did not help ([Gloaguen](https://arxiv.org/abs/2602.11988)). A 288-run ablation agrees ([2607.27250](https://arxiv.org/abs/2607.27250)).
- [M] Against: one study saw 29% lower median runtime with AGENTS.md ([2601.20404](https://arxiv.org/abs/2601.20404)), and guidance tuned against probe tasks raised resolve rate from 25.5% to 33.0% on a small model ([2606.20512](https://arxiv.org/abs/2606.20512)).
- [M] Stale prose is obeyed: 90% of choices followed the file over contradicting code. One precedence sentence raised code-following from 4% to 91% ([2610.30571](https://arxiv.org/abs/2610.30571)).
- [M] 18% of dependency rules in context files were already false when written ([2611.29916](https://arxiv.org/abs/2611.29916)).
- [R] OpenAI's agent-written product used a ~100-line AGENTS.md as a map, custom lints whose errors teach the fix, and recurring cleanup agents ([post](https://openai.com/index/harness-engineering/)).
- [R] Cursor's agents held shared locks too long and avoided hard work when self-organising; planners plus workers fixed most of it ([post](https://cursor.com/blog/scaling-agents)).
- [V] This repo is private on a plan without rulesets (the API returns 403), and [merge queues](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/configuring-pull-request-merges/managing-a-merge-queue) need an organisation. CI can report but not block.

## 1. Documents

- **AGENTS.md only; no CLAUDE.md anywhere.** Claude Code ≥2.1.277 reads AGENTS.md natively, but by default any `CLAUDE.md` or `CLAUDE.local.md` in or above the working directory stops that, nested files included ([V, docs](https://code.claude.com/docs/en/memory)). `doctor` checks this and requires ≥2.1.281 on both machines.
- **Budget [O]:** root ≤100 lines and 6 KB; nested crate files ≤40 lines, only for traps the code cannot show. Nested files load only when an agent reads a file there, which gives progressive disclosure.
- **Root contents:** the goal, the commands, the landing procedure, non-negotiables, pointers. Include: "If a document and existing code disagree, follow the code and report the conflict." (It was tested in the user-level file; using it here is extrapolation.) Any rule that must beat existing code therefore has to be a check.
- **Prose or check?** If a program can decide it, it is a check, and the prose is deleted.
- **ADRs:** one page, one file per decision, named by date and slug. Accepted ADRs are superseded, never rewritten. Name the enforcing check, or say "unenforced".
- **Capabilities:** one TOML file each, with observable acceptance criteria. Tests carry the ID in their name (`cap_board_drag__ac1_*`). Status is computed from test results and never stored. Anthropic found agents less likely to tamper with JSON than Markdown, and a feature list countered premature "done" ([R](https://www.anthropic.com/engineering/effective-harnesses-for-long-running-agents)); TOML is our substitute.

## 2. Mechanical enforcement

Every failure prints `what / why / fix / see` in a few lines and logs the rest to a file; verbose output pollutes context ([R](https://www.anthropic.com/engineering/building-c-compiler)).

| Tool | Setting |
|---|---|
| `[workspace.lints]` | deny `unsafe_code`, clippy `all`, `unwrap_used`, `todo`, `dbg_macro`, `print_stdout`, `disallowed_methods`, `disallowed_types`, `allow_attributes`. Exceptions use `#[expect(lint, reason = "…")]`. Not `pedantic` wholesale. |
| `clippy.toml` | [`disallowed-methods`](https://doc.rust-lang.org/clippy/lint_configuration.html) with `reason` and `replacement`: blocking sleep or I/O, raw clock reads, HTTP outside the API crate |
| cargo-deny | licences, advisories, duplicate and banned crates |
| cargo-shear | unused dependencies, including workspace entries ([docs](https://docs.rs/crate/cargo-shear/latest)) |
| rustfmt, typos | defaults |

- Crates must opt in with `lints.workspace = true`; `check arch` verifies that.
- **Architecture:** an allowed-edges table in `xtask/arch.toml`, compared with `cargo metadata`. Only the UI crates may depend on `gtk4`; the UI may not depend on the HTTP crate.
- **File size [O]:** 600 non-test lines.

**Hooks.** Plain scripts in `.githooks/` call xtask. A relative `core.hooksPath` worked from a linked worktree in our test.

| Stage | Runs | Target [O] |
|---|---|---|
| pre-commit | format, typos, docs, hygiene | <3 s |
| commit-msg | message and attribution | <0.1 s |
| pre-push | rejects direct pushes to `main` | instant |
| `land` | full gate on the exact tree | <5 min |
| CI | clean Fedora build, full gate, commit audit; nightly advisories and mutation tests | any |

Claude Code hooks: `SessionStart` runs `xtask brief`; `PreToolUse` denies `--no-verify`. No compiling `Stop` hook: it would run every turn, for every agent.

## 3. Commits, PRs, attribution

- [Conventional Commits](https://conventionalcommits.org/en/v1.0.0/), scope = crate name, and one squashed commit per task on `main`.
- Trailers are native and queryable: `git log --grep '^Capability: board-drag'`. Using them as agent memory is a [proposal](https://arxiv.org/abs/2603.15566); we found no measured benefit, so keep the set small.
- Larger PRs conflict more, and 27.7% of 107K agent PRs conflicted ([M](https://arxiv.org/abs/2604.03551)). Aim for under 400 changed lines, excluding goldens and the lockfile.

**No attribution, in four layers:**

1. `.claude/settings.json`: `"attribution": {"commit": "", "pr": "", "sessionUrl": false}`. The shorter `false` form makes older versions [skip the whole file](https://code.claude.com/docs/en/settings-reference#attribution).
2. AGENTS.md states the rule. Claude Code's injected attribution text defers to repository instructions, except where managed settings impose it.
3. `commit-msg` uses an **allowlist** of trailer keys, so any co-author line fails without a list of vendors. It also rejects "generated with/by" lines and session URLs. Bare tool names are allowed.
4. `land` and CI repeat the check on every commit and the PR title and body, and require author and committer to be the owner. This catches `--no-verify`.

## 4. Parallel work

- **Roles:** one planner, many workers, fresh reviewers.
- **Decompose by ownership.** 19.8% of same-agent concurrent PR pairs conflicted, and 84% of conflicted files were source, not manifests ([M](https://arxiv.org/abs/2607.04697)). Each task lists `owns` globs, and `land` rejects changes outside them. The planner never opens two tasks with overlapping globs.
- **Contract first:** land types, traits, fakes and module stubs in one serial task, then fan out against the fakes.
- **Tasks are files; claims are branches.** A task file on `main` is open. Its remote branch is the claim. The landing commit deletes the file, so no status field can go stale.
- **Atomic claim:** push a *unique* commit with `--force-with-lease=refs/heads/task/<slug>:` (empty means "must not exist"). In our test the second claimant was rejected, but pushing the *same* commit twice succeeded for both, hence unique. Release claims with no push for 4 hours, using a lease on the old commit.
- **GitHub issues** are the owner's inbox only. The planner converts them into tasks.

**Landing.** `land` squashes onto current `origin/main`, runs the gate on that tree, pushes the commit to the PR branch, then pushes the same commit to `main` without force. If `main` moved, it retries. GitHub [marks such PRs merged](https://docs.github.com/en/pull-requests/collaborating-with-pull-requests/incorporating-changes-from-a-pull-request/about-pull-request-merges); test this once here. Gate time caps throughput.

**Shared files:** `members = ["crates/*"]`; on a lockfile conflict take `main`'s and regenerate; one file per task, lesson, ADR and capability; slugs instead of numbers, so two machines cannot collide.

**Build cost:** use a target directory per worktree, because a shared one serialises on Cargo's lock. This machine uses btrfs, so try seeding `target/` with `cp --reflink`; measure first.

**Review:** the reviewer gets the capability, task and diff, not the author's summary. Anthropic found a separate sceptical evaluator easier to tune than self-critique, and worth its cost only near the model's limits ([R](https://www.anthropic.com/engineering/harness-design-long-running-apps)). Require it for contracts, writes to Wrike, migrations, goldens and harness changes; sample the rest. The verdict is a PR comment naming the diff's `git patch-id`, which `land` compares, so it survives a clean rebase but not an edit.

## 5. Goal drift

- One task per session, then a fresh start. `brief` re-injects the goal, task, unmet criteria and recent landings.
- **Workers cannot move the goalposts:** a landing that changes both `docs/capabilities/` and `crates/` fails, so spec changes land alone. A proven criterion that loses its test fails.
- **Give an honourable exit:** `task release --blocked "<reason>"`. An abort option cut test-cheating from 54% to 9% for GPT-5, with much less effect on Claude Opus 4.1 ([M](https://arxiv.org/html/2510.20270)).
- Weekly, the planner deletes tasks that serve no capability.

## 6. A harness that evolves without bloating

**Lesson path**

1. First failure: fix it and add a `Lesson:` trailer. No document changes.
2. Second occurrence: add `docs/lessons/<slug>.toml` and the strongest feasible fix, in this order: type or API change, lint, test, better error message, nested AGENTS.md line, root line.
3. Each entry records evidence commits, the enforcing check, the model involved and `retest_by` (90 days).
4. At `retest_by` or a model upgrade, replay the failure without the rule. If it does not recur, delete the rule.

Why retire: in a six-week case study, three of four completed replays no longer failed even without their fix, while documentation drift persisted ([M, one repo, exploratory](https://arxiv.org/abs/2610.32578)).

**Freshness:** `check docs` resolves every path, link, crate, ID and `cargo xtask` command in Markdown. "Current status" prose is banned. Mechanical checks miss meaning, and one model audit found only about half of known drift (same study), so the gardener makes two independent passes.

**Ratchets:** a rise in `#[expect]` count or unenforced ADRs requires review. Compute the baseline from the merge base; a committed baseline file would conflict constantly.

**Budgets are hard:** once full, a new root line must displace another. Expiry dates appear only in `garden`; a date must never break an unrelated landing.

**Gardening**, weekly or every 50 landings: run `garden`, merge duplicate helpers, retire lessons, open small PRs.

## 7. GUI feedback

- Run under `mutter --headless --virtual-monitor 1280x800` on a private D-Bus session. The flags exist in the installed Mutter 51.1; the pipeline is unproven, so **spike it first**.
- Capture in process: [`WidgetPaintable`](https://docs.gtk.org/gtk4/class.WidgetPaintable.html) → render node → [`CairoRenderer`](https://docs.gtk.org/gsk4/class.CairoRenderer.html) → PNG. Popovers are separate surfaces and need their own capture.
- Emit a text widget tree (role, label, state, bounds) beside each PNG. Text diffs are cheap.
- Fix the font, scale, theme, locale, clock and fixtures, and disable animations. Compare goldens with a small tolerance, only inside the pinned Fedora container.
- Changed goldens require review, with before, after and diff images in the PR.
- Fixtures are synthetic. Never commit real Wrike data.

## Proposed tree

```text
AGENTS.md                  map and non-negotiables, ≤100 lines
clippy.toml  deny.toml  typos.toml  cliff.toml
.cargo/config.toml         alias: xtask
.claude/settings.json      attribution off, two hooks
.githooks/{pre-commit,commit-msg,pre-push}
.github/workflows/ci.yml
crates/<name>/AGENTS.md    only where needed, ≤40 lines
docs/{adr,capabilities,tasks,lessons,research}/
tests/golden/
xtask/{src/,arch.toml}
```

## xtask subcommands

| Command | Does / checks |
|---|---|
| `setup` | hooks path, tools, target seeding |
| `doctor` | tool versions, hooks active, no CLAUDE.md in scope, git identity, disk space |
| `brief` | goal, claimed task, unmet criteria, recent landings; ≤40 lines |
| `check` | fast gate: format, clippy and tests for changed crates and dependents, all checks below |
| `check --full` | whole workspace, cargo-deny, cargo-shear, goldens |
| `check arch` | dependency edges, lint opt-in |
| `check docs` | references resolve, size budgets, banned status prose |
| `check caps` | schema, unique IDs, test links, no lost criteria, spec/code separation |
| `check commits [range] [--pr N]` | format, trailers, attribution, identity |
| `check hygiene` | file size, ratchets, secrets, databases, real data |
| `caps` | prints computed capability status |
| `task new\|next\|claim\|release` | validates task and overlap; lists unblocked; claims branch and worktree; frees it |
| `shot <view>` | PNG and widget tree |
| `golden [--accept]` | compares or updates goldens |
| `land` | scope, required review, full gate, squash, push |
| `garden` | expired lessons, stale claims, unenforced ADRs, slowest checks |

## Commit message

`type(scope): imperative summary`, ≤72 characters. Types: `feat fix perf refactor test docs build ci chore spec`. `Task` is required except for `chore docs spec`; `Why` is required for `feat fix perf refactor`. Optional: `Capability`, `Rejected`, `Lesson`, `BREAKING CHANGE`. All other trailers fail.

```text
fix(sync): keep local edits when a poll returns older data

The poller replaced rows without comparing revisions.

Task: sync-stale-poll
Capability: offline-edit
Why: users lost edits made while a poll was in flight
Rejected: pausing polls during edits; long edits would starve sync
Lesson: compare revisions at the store boundary, not in callers
```

## Task template: `docs/tasks/<slug>.toml`

```toml
goal = "Dragging a card to another column changes its status"
capability = "board-drag"
criteria = ["ac1", "ac2"]
owns = ["crates/ui-board/**"]
needs = ["board-contract"]        # task slugs; done = landed on main
out_of_scope = ["reordering within a column"]
review = true
context = ["docs/adr/2026-12-22-optimistic-writes.md"]
```

## Capability template: `docs/capabilities/<slug>.toml`

```toml
id = "board-drag"
outcome = "A user can change task status by dragging, without waiting"

[[criteria]]
id = "ac1"
given = "a task in New and a slow server"
when = "the card is dropped on Active"
then = "it appears in Active within 100 ms"
proof = "test"                    # test | golden

[[criteria]]
id = "ac2"
given = "the server rejects the change"
when = "the response arrives"
then = "the card returns to New and an error is shown"
proof = "test"
```

## Deliberately not adding

- **CLAUDE.md, `.claude/rules/`:** they shadow or duplicate AGENTS.md.
- **Repository overview in the root file:** measured as unhelpful, and it rots.
- **Progress logs, status fields, committed changelog or dashboards:** they go stale and conflict. git-cliff builds the changelog at release.
- **[Beads](https://github.com/steveyegge/beads) or a lock server:** a git ref is already an atomic claim, without a Dolt database.
- **Lefthook, `just`, Dylint:** a second hook runner, a second command list, and lints tied to compiler internals.
- **A standing integrator agent:** Cursor removed theirs as a bottleneck. `land` is a command.
- **A skills or persona library:** add a skill only for a repeated procedure that cannot be an xtask command.
- **Coverage targets:** easy to game; use criteria-linked and [mutation tests](https://mutants.rs/pr-diff.html).

## Build order

1. `AGENTS.md`, settings, hooks, `check commits`, `check arch`, `land`.
2. Capability schema, task claims, and the headless screenshot spike.
3. Fan out workers.
4. `garden` and ratchets, once there is something to tend.

Revisit if the repo becomes public or the plan is upgraded: then require CI through rulesets and keep `land` as the client.
