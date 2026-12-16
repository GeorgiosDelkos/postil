# Postil Agent Guidelines

## Pull Request & CI Workflow

- **Always open pull requests as drafts (`gh pr create --draft`).**
  GitHub Actions CI (`.github/workflows/check.yml`, `test.yml`, `deny.yml`, `mutants.yml`) intentionally skips draft PRs (`!github.event.pull_request.draft`) so we do not spend CI minutes on unreviewed code.
- **Complete adversarial PR & code review while the PR is still a draft.**
  1. Push the feature branch and open the PR with `--draft`.
  2. Perform an independent adversarial PR/code review and fix all valid findings locally.
  3. Verify locally before marking ready: `cargo fmt --check`, `scripts/comment-width.sh`, `CARGO_BUILD_WARNINGS=deny cargo clippy --locked --all-targets --all-features`, `CARGO_BUILD_WARNINGS=deny cargo clippy --locked --all-targets --no-default-features`, `oxfmt --check`, `oxlint --deny-warnings`, `node --test ui/*.test.js`, and targeted `cargo test --locked --lib`.
  4. Push the finalized commits, **then** promote the PR with `gh pr ready <N>` to trigger CI once.
- **Merge only after all CI checks pass green** (regular merge commit, delete feature branch).
