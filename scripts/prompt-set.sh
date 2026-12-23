#!/usr/bin/env bash
# Runs the prompt set by hand: small tasks with known answers (tests/prompt-set/), sent to a
# real agent with the prompts Postil sends, to see what a prompt, a model or an effort does.
# It is no part of CI, and it uses the agent's quota: without --go it only says what it would
# run.
#
# Usage: scripts/prompt-set.sh --agent NAME [OPTION...]
#   --agent NAME      a built-in agent (Claude, Codex, Antigravity, Grok, OpenCode), or any
#                     other name together with --command
#   --command LINE    the command that starts an agent that is not built in
#   --model ID        the model, by the agent's own id; its default when left out
#   --effort WORD     light, normal or deep, or one of the model's own levels; when left out,
#                     what Postil's settings start with for each kind of task
#   --task NAME       only the tasks whose name starts so (review, build-csv); may be repeated
#   --runs N          how many times each task is run, 1 when left out
#   --minutes N       how long one run may take, 20 when left out
#   --go              start the runs
set -euo pipefail

cd "$(dirname "$0")/.."

# One argument a line, so one may hold spaces.
POSTIL_PROMPT_SET=$(printf '%s\n' "$@")
export POSTIL_PROMPT_SET

exec cargo test --quiet --locked --lib -- \
  run::pipeline::prompt_set::by_hand --exact --ignored --nocapture
