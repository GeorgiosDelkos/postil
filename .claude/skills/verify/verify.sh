#!/bin/bash
# Runs Postil from this checkout as a user would, in a browser, isolated from the engineer's
# own Postil: its own HOME, config dir (XDG_CONFIG_HOME), port and project, and a fake agent.
#
#   verify.sh build          build this checkout's site with an HTTP front (serve.rs)
#   verify.sh start [DIR]    start it on DIR's repository, or on a new sample repository
#   verify.sh drive FILE|-   run a Playwright script against the page (see drive.mjs)
#   verify.sh stop           stop it, and delete its HOME, config and sample repository
#
# State lives in $VERIFY_STATE (default target/verify, which cargo clean removes); the port is
# $VERIFY_PORT (default 17561). Screenshots stay in $VERIFY_STATE/shots after stop.
set -euo pipefail

skill=$(cd "$(dirname "$0")" && pwd)
root=$(git -C "$skill" rev-parse --show-toplevel)
state=${VERIFY_STATE:-$root/target/verify}
port=${VERIFY_PORT:-17561}
bin=$root/target/debug/examples/verify_serve

build() {
  # A copy of the working tree, so the crate gains the module without the checkout changing.
  local tree=$state/tree
  mkdir -p "$tree"
  rsync -a --delete --exclude /target --exclude /.git --exclude node_modules \
    --exclude /tools/layout-check/target "$root/" "$tree/"
  cp "$skill/serve.rs" "$tree/src/verify_serve.rs"
  printf '\n#[allow(missing_docs, missing_debug_implementations, clippy::all)]\npub mod verify_serve;\n' \
    >>"$tree/src/lib.rs"
  mkdir -p "$tree/examples"
  cat >"$tree/examples/verify_serve.rs" <<'EOF'
//! verify.sh's server: verify_serve PORT TOKEN [DIR].
fn main() {
    let mut args = std::env::args().skip(1);
    let port = args.next().and_then(|port| port.parse().ok()).expect("a port");
    let token = args.next().expect("a token");
    let dir = args.next().map(std::path::PathBuf::from);
    postil::verify_serve::serve(dir.as_deref(), port, &token);
}
EOF
  # The checkout's target, so the dependencies built for its tests are reused.
  (cd "$tree" && CARGO_TARGET_DIR=$root/target CARGO_BUILD_WARNINGS=warn \
    cargo build --locked --example verify_serve)
  echo "built $bin"
}

start() {
  [ -x "$bin" ] || { echo "not built: run verify.sh build first" >&2; exit 1; }
  [ -f "$state/pid" ] && kill -0 "$(cat "$state/pid")" 2>/dev/null &&
    { echo "already running (pid $(cat "$state/pid")): run verify.sh stop first" >&2; exit 1; }
  curl -s -o /dev/null "http://127.0.0.1:$port/" &&
    { echo "port $port is in use: set VERIFY_PORT" >&2; exit 1; }
  [ -d "$root/tests/e2e/node_modules/playwright-core" ] ||
    { echo "no Playwright: (cd tests/e2e && npm ci --ignore-scripts && npx --no-install playwright-core install webkit)" >&2; exit 1; }

  local node home=$state/home xdg=$state/xdg
  node=$(command -v node)
  case "$node$skill" in *" "*) echo "a path with a space cannot be an agent command" >&2; exit 1 ;; esac
  mkdir -p "$home" "$xdg/postil" "$state/shots"
  printf '[user]\n\tname = Postil Verify\n\temail = verify@example.invalid\n' >"$home/.gitconfig"

  local dir=${1:-}
  if [ -z "$dir" ]; then
    dir=$state/project
    rm -rf "$dir"
    mkdir -p "$dir/src"
    printf '# Sample\n\nA project for verify.sh.\n' >"$dir/README.md"
    printf 'fn main() {\n    println!("hello");\n}\n' >"$dir/src/main.rs"
    HOME=$home git -C "$dir" init -q -b main
    HOME=$home git -C "$dir" add -A
    HOME=$home git -C "$dir" commit -q -m "Start the sample"
  fi
  dir=$(cd "$dir" && pwd)
  echo "$dir" >"$state/dir"

  # The fake agent is the only agent, the author and the reviewer; nothing reaches the network.
  cat >"$xdg/postil/settings.json" <<EOF
{
  "version": 6,
  "settings": {
    "checkForUpdates": false,
    "customAgents": [
      { "name": "Fake", "command": "$node $skill/fake-agent.mjs plain" },
      { "name": "FakeEdit", "command": "$node $skill/fake-agent.mjs edit" },
      { "name": "FakeAsk", "command": "$node $skill/fake-agent.mjs ask" },
      { "name": "FakeHold", "command": "$node $skill/fake-agent.mjs hold" }
    ],
    "enabledAgents": ["Fake", "FakeEdit", "FakeAsk", "FakeHold"],
    "agent": { "name": "Fake", "model": null },
    "reviewers": [{ "name": "Fake", "model": null }],
    "agentMemory": false
  }
}
EOF

  local token
  token=$(openssl rand -hex 12)
  echo "http://127.0.0.1:$port/$token/" >"$state/url"

  # A clean environment: no tokens or keys of the engineer's reach the app or its agents, and
  # a search path that finds no real agent.
  env -i PATH="$(dirname "$node"):/usr/bin:/bin:/usr/sbin:/sbin" HOME="$home" XDG_CONFIG_HOME="$xdg" TMPDIR="${TMPDIR:-/tmp}" \
    LANG="${LANG:-en_US.UTF-8}" POSTIL_UI_DIR="$root/ui" \
    nohup "$bin" "$port" "$token" "$dir" >"$state/server.log" 2>&1 &
  echo $! >"$state/pid"

  for _ in $(seq 50); do
    curl -s -o /dev/null "$(cat "$state/url")" && break
    sleep 0.2
  done
  curl -s -o /dev/null "$(cat "$state/url")" ||
    { echo "did not start; see $state/server.log" >&2; exit 1; }
  echo "started pid $(cat "$state/pid") on $dir, at $(cat "$state/url") (log: $state/server.log)"
}

drive() {
  [ -f "$state/url" ] || { echo "not started" >&2; exit 1; }
  VERIFY_STATE=$state VERIFY_ROOT=$root node "$skill/drive.mjs" "${1:?a script, or - for stdin}"
}

stop() {
  if [ -f "$state/pid" ]; then
    local pid
    pid=$(cat "$state/pid")
    curl -s -o /dev/null "$(cat "$state/url")shutdown" || true
    for _ in $(seq 25); do
      kill -0 "$pid" 2>/dev/null || break
      sleep 0.2
    done
    kill "$pid" 2>/dev/null || true
    rm -f "$state/pid" "$state/url"
    echo "stopped pid $pid"
  fi

  # The runs' worktrees were in the deleted HOME: the repository forgets them.
  rm -rf "${state:?}/home" "${state:?}/xdg" "${state:?}/project"
  if [ -f "$state/dir" ]; then
    git -C "$(cat "$state/dir")" worktree prune 2>/dev/null || true
    rm -f "$state/dir"
  fi
}

case "${1:-}" in
  build) build ;;
  start) start "${2:-}" ;;
  drive) drive "${2:-}" ;;
  stop) stop ;;
  *) sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac
