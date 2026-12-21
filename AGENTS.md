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
- **Complete adversarial PR & code review while the PR is still a draft.**
  1. Push the feature branch and open the PR with `--draft`.
  2. Perform an independent adversarial PR/code review and fix all valid findings locally.
  3. Verify locally before marking ready: `cargo fmt --check`, `scripts/comment-width.sh`, `cargo run --locked --release --manifest-path tools/layout-check/Cargo.toml -- src tests tools/layout-check/src`, `CARGO_BUILD_WARNINGS=deny cargo clippy --locked --all-targets --all-features`, `CARGO_BUILD_WARNINGS=deny cargo clippy --locked --all-targets --no-default-features`, `oxfmt --check`, `oxlint --deny-warnings` (which runs `layout/blank-before-return`), `node --test ui/*.test.js`, and targeted `cargo test --locked --lib`.
  4. Push the finalized commits, **then** promote the PR with `gh pr ready <N>` to trigger CI once.
- **Merge only after all CI checks pass green** (regular merge commit, delete feature branch).
