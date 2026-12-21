# Postil Agent Guidelines

## Code Layout

Write code in its final form from the first edit, matching the surrounding code; the formatters
and linters only confirm it, they do not lay it out for you. `.postil/rules.md` states the same
rule for the agents Postil itself runs on this repository.

- **Separate logical blocks inside a function with blank lines.**
- **In long functions, put a blank line before every return**: an explicit `return`, or a Rust
  trailing return expression.
- **Short functions of two or three statements stay compact**, with no extra blank line before
  their return.

CI enforces the blank line before a return, the part of the rule a tool can decide: in the Rust
with `tools/layout-check` (`--fix` inserts the missing lines), and in the JavaScript with the
oxlint rule `layout/blank-before-return` (`scripts/oxlint-layout.mjs`, fixed by `oxlint --fix`).
The blank lines between logical blocks stay a matter of review.

## Pull Request & CI Workflow

- **Always open pull requests as drafts (`gh pr create --draft`).**
  GitHub Actions CI (`.github/workflows/check.yml`, `test.yml`, `deny.yml`, `mutants.yml`) intentionally skips draft PRs (`!github.event.pull_request.draft`) so we do not spend CI minutes on unreviewed code.
  GitHub counts a skipped check as passed, so `check.yml` and `test.yml` each end in a gate job, shown on GitHub as `gate / check` and `gate / test`, that posts a commit status, `ci-passed/check` or `ci-passed/test`: `success` only when every job before it succeeded, `failure` otherwise. The ruleset requires those statuses, posted by the GitHub Actions app, not the gate jobs' own checks, and one never posted blocks the merge, so a PR whose jobs were all skipped cannot merge. The job skips drafts like the others, so a draft shows no failing check. On a PR from a fork the workflow's token cannot post a status, so the job skips it and the owner merges past the rule.
- **Complete adversarial PR & code review while the PR is still a draft.**
  1. Push the feature branch and open the PR with `--draft`.
  2. Perform an independent adversarial PR/code review and fix all valid findings locally.
  3. Verify locally before marking ready with `scripts/check.sh` (all of it, or its parts `fast`, `clippy` and `test`): rustfmt, comment width, the layout check, oxlint (which runs `layout/blank-before-return`), oxfmt, `node --test ui/*.test.js`, both clippy runs and `cargo test --locked --lib`, with CI's commands and pins. A change to the page also runs its end-to-end tests (README, "Development"), which CI runs in `macos / page e2e`.
  4. Push the finalized commits, **then** promote the PR with `gh pr ready <N>` to trigger CI once.
- **Merge only after all CI checks pass green** (regular merge commit, delete feature branch).

## Claude Code Setup

`.claude/settings.json` holds this repository's Claude Code settings, the same for everyone who
works on it:

- **A Stop hook runs `scripts/check.sh fast` before Claude ends a turn that changed code.** A
  failure sends Claude back to fix it, with the output, so a broken format or lint is caught
  while the change is fresh rather than in CI. It sends Claude back at most three times for one
  state of the code, and does not check a state that passed again, so a failure Claude cannot
  fix does not hold every turn, and a turn that changed nothing stops at once. It looks at the
  working tree and at the branch's commits since it left main, since agents here commit, and
  often push, before they stop. `fast` runs every part even after one fails, so one try shows
  every failure.
- **Deny rules block the commands that cannot be taken back**: `git clean`, `git checkout --`,
  `git restore`, dropping or clearing a stash, `git reset --hard`, force pushes and
  `git branch -D`. What they discard, uncommitted work or pushed commits, may have no other
  copy. The rule on `git restore` also stops `git restore --staged`; to unstage a file, use
  `git reset -- <file>`. Merging through `gh pr merge` stays allowed, after CI is green.
- **Claude's edit tools cannot change the hook, the settings or `scripts/check.sh`**, so the
  checks are not loosened by accident in the course of other work. That rule does not reach a
  shell command that writes the file, so it is no guard on its own: CI runs the checks on
  every ready PR, and CODEOWNERS asks the owner's review for `.claude/`, `scripts/` and the
  workflows.

`scripts/check.sh` is the one place the checks are defined: the hook, prek and CI's jobs run
its parts, so they cannot drift apart.
