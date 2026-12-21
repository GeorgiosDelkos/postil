#!/bin/bash
# Runs Postil from this checkout as a user would, in a browser, isolated from the engineer's
# own Postil: its own HOME, config dir (XDG_CONFIG_HOME), port and project, and a fake agent.
#
#   verify.sh build          build this checkout's site with an HTTP front (serve.rs)
#   verify.sh start [DIR]    start it on a new sample repository, or on a clone of DIR's
#   verify.sh drive FILE|-   run a Playwright script against the page (see drive.mjs)
#   verify.sh stop           stop it and every process it started, then delete its state
#
# State lives in $VERIFY_STATE (default target/verify, which cargo clean removes); the port is
# $VERIFY_PORT (default 17561). Screenshots stay in $VERIFY_STATE/shots after stop.
set -euo pipefail

skill=$(cd "$(dirname "$0")" && pwd)
root=$(git -C "$skill" rev-parse --show-toplevel)
state=${VERIFY_STATE:-$root/target/verify}
port=${VERIFY_PORT:-17561}
bin=$root/target/debug/examples/verify_serve

# Copies $1 to $2 only when their contents differ, so cargo sees no change otherwise.
install_if_changed() {
  mkdir -p "$(dirname "$2")"
  cmp -s "$1" "$2" || cp "$1" "$2"
}

build() {
  # A copy of the working tree, so the crate gains the front without the checkout changing.
  # rsync keeps the times of unchanged files, and the files made here are written only when
  # they change, so a second build compiles nothing.
  local tree=$state/tree made=$state/made
  local excludes=(--exclude target/ --exclude .git/ --exclude node_modules/
    --exclude /.claude/worktrees/ --exclude /src/lib.rs --exclude /src/agents.rs
    --exclude /src/verify_serve.rs --exclude /examples/)
  case "$state/" in
    "$root"/*) excludes+=(--exclude "/${state#"$root"/}/") ;;
  esac
  mkdir -p "$tree" "$made"
  rsync -a --delete "${excludes[@]}" "$root/" "$tree/"

  cp "$root/src/lib.rs" "$made/lib.rs"
  printf '\n#[allow(missing_docs, missing_debug_implementations, clippy::all)]\npub mod verify_serve;\n' \
    >>"$made/lib.rs"

  # Postil adds Homebrew's folders to every agent search path; here the search path is only
  # the one start gives, so no agent installed on this machine is found.
  local fallback='let fallback = Some(OsString::from("/opt/homebrew/bin:/usr/local/bin"));'
  grep -qF "$fallback" "$root/src/agents.rs" ||
    { echo "src/agents.rs no longer has the search path fallback verify.sh removes" >&2; exit 1; }
  sed "s|$fallback|let fallback: Option<OsString> = None;|" "$root/src/agents.rs" >"$made/agents.rs"

  cat >"$made/example.rs" <<'EOF'
//! verify.sh's server: verify_serve PORT TOKEN [DIR].
fn main() {
    let mut args = std::env::args().skip(1);
    let port = args.next().and_then(|port| port.parse().ok()).expect("a port");
    let token = args.next().expect("a token");
    let dir = args.next().map(std::path::PathBuf::from);
    postil::verify_serve::serve(dir.as_deref(), port, &token);
}
EOF

  install_if_changed "$made/lib.rs" "$tree/src/lib.rs"
  install_if_changed "$made/agents.rs" "$tree/src/agents.rs"
  install_if_changed "$skill/serve.rs" "$tree/src/verify_serve.rs"
  install_if_changed "$made/example.rs" "$tree/examples/verify_serve.rs"
  echo "copy: $(du -sh "$tree" | cut -f1) in $tree"

  # The checkout's target, so the dependencies built for its tests are reused.
  (cd "$tree" && CARGO_TARGET_DIR=$root/target CARGO_BUILD_WARNINGS=warn \
    cargo build --locked --example verify_serve)
  echo "built $bin"
}

# The start time and command line of process $1, or nothing when it is gone.
identity() {
  ps -o lstart=,command= -p "$1" 2>/dev/null || true
}

# Whether the pid file names this instance's server, still running: the same process, by its
# start time and command line, and not another that took its number since.
server_alive() {
  [ -f "$state/pid" ] && [ -f "$state/identity" ] || return 1
  local now
  now=$(identity "$(cat "$state/pid")")
  [ -n "$now" ] && [ "$now" = "$(cat "$state/identity")" ]
}

# The processes that carry this instance's mark in their environment: the server and every
# process it started (its agents run in process groups of their own, and may outlive it).
instance_pids() {
  [ -f "$state/instance" ] || return 0
  local mark snapshot
  mark="POSTIL_VERIFY_INSTANCE=$(cat "$state/instance")"
  snapshot=$(mktemp)
  ps -Eww -axo pid=,command= >"$snapshot"
  grep -F -- "$mark" "$snapshot" | awk -v self=$$ '$1 != self { print $1 }' || true
  rm -f "$snapshot"
}

# Signals $2 to each pid in $1, then waits up to $3 tenths of a second for all to be gone.
signal_and_wait() {
  local pids=$1 signal=$2 tenths=$3 pid
  for pid in $pids; do kill "-$signal" "$pid" 2>/dev/null || true; done
  for _ in $(seq "$tenths"); do
    [ -z "$(instance_pids)" ] && ! server_alive && return 0
    sleep 0.1
  done
}

stop() {
  if server_alive; then
    local pid
    pid=$(cat "$state/pid")
    # Postil's own close first: it stops the agents it started.
    curl -s -m 5 -o /dev/null "$(cat "$state/url")shutdown" || true
    for _ in $(seq 50); do
      server_alive || break
      sleep 0.1
    done
    server_alive && signal_and_wait "$pid" TERM 30
    server_alive && signal_and_wait "$pid" KILL 30
    server_alive && { echo "pid $pid is still running: state kept" >&2; exit 1; }
    echo "server pid $pid stopped"
  elif [ -f "$state/pid" ]; then
    echo "pid $(cat "$state/pid") is no longer this instance's server: not signalled"
  fi

  local left
  left=$(instance_pids)
  if [ -n "$left" ]; then
    echo "stopping what the instance left running: $(echo "$left" | tr '\n' ' ')"
    signal_and_wait "$left" TERM 30
    left=$(instance_pids)
    [ -n "$left" ] && signal_and_wait "$left" KILL 30
    left=$(instance_pids)
    [ -n "$left" ] && { echo "still running: $left: state kept" >&2; exit 1; }
  fi

  rm -rf "${state:?}/home" "${state:?}/xdg" "${state:?}/project"
  rm -f "$state/pid" "$state/identity" "$state/url" "$state/instance"
  echo "stopped: no process of the instance is left"
}

start() {
  [ -x "$bin" ] || { echo "not built: run verify.sh build first" >&2; exit 1; }
  if server_alive; then
    echo "already running (pid $(cat "$state/pid")): run verify.sh stop first" >&2
    exit 1
  fi
  rm -f "$state/pid" "$state/identity"
  curl -s -m 2 -o /dev/null "http://127.0.0.1:$port/" &&
    { echo "port $port is in use: set VERIFY_PORT" >&2; exit 1; }
  [ -d "$root/tests/e2e/node_modules/playwright-core" ] ||
    { echo "no Playwright: (cd tests/e2e && npm ci --ignore-scripts && npx --no-install playwright-core install webkit)" >&2; exit 1; }

  local node git home=$state/home xdg=$state/xdg dir=$state/project
  node=$(command -v node)
  git=$(command -v git)
  case "$node$skill" in *" "*) echo "a path with a space cannot be an agent command" >&2; exit 1 ;; esac

  # From here on, a failure stops what was started.
  trap 'echo "start failed: stopping" >&2; stop >&2' ERR
  mkdir -p "$home/bin" "$xdg/postil" "$state/shots"
  ln -sf "$node" "$home/bin/node"
  ln -sf "$git" "$home/bin/git"
  printf '[user]\n\tname = Postil Verify\n\temail = verify@example.invalid\n' >"$home/.gitconfig"
  openssl rand -hex 12 >"$state/instance"

  # The project is always one of the instance's own, so its notes and runs stay out of DIR.
  rm -rf "$dir"
  if [ -n "${1:-}" ]; then
    HOME=$home git clone -q "$1" "$dir"
    # Without a remote, nothing in the instance can push back into DIR.
    HOME=$home git -C "$dir" remote remove origin
  else
    mkdir -p "$dir/src"
    printf '# Sample\n\nA project for verify.sh.\n' >"$dir/README.md"
    printf 'fn main() {\n    println!("hello");\n}\n' >"$dir/src/main.rs"
    HOME=$home git -C "$dir" init -q -b main
    HOME=$home git -C "$dir" add -A
    HOME=$home git -C "$dir" commit -q -m "Start the sample"
  fi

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

  # A clean environment: no token, key or SSH agent of the engineer's, no system git config
  # (its credential helper), and a search path of node, git and the system's own folders,
  # where no agent is installed. The mark lets stop find every process the instance started.
  env -i PATH="$home/bin:/usr/bin:/bin:/usr/sbin:/sbin" HOME="$home" XDG_CONFIG_HOME="$xdg" \
    TMPDIR="${TMPDIR:-/tmp}" LANG="${LANG:-en_US.UTF-8}" POSTIL_UI_DIR="$root/ui" \
    GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0 GIT_SSH_COMMAND=/usr/bin/false \
    POSTIL_VERIFY_INSTANCE="$(cat "$state/instance")" \
    nohup "$bin" "$port" "$token" "$dir" >"$state/server.log" 2>&1 &
  echo $! >"$state/pid"

  local up=false
  for _ in $(seq 50); do
    curl -s -m 2 -o /dev/null "$(cat "$state/url")" && { up=true; break; }
    sleep 0.2
  done
  if [ "$up" != true ]; then
    echo "did not start; see $state/server.log" >&2
    tail -5 "$state/server.log" >&2
    trap - ERR
    stop >&2
    exit 1
  fi

  # Only now: env and nohup each replaced themselves with the next program under this pid,
  # so its command line is the server's once it answers.
  identity "$(cat "$state/pid")" >"$state/identity"
  trap - ERR
  echo "started pid $(cat "$state/pid") on $dir, at $(cat "$state/url") (log: $state/server.log)"
}

drive() {
  [ -f "$state/url" ] || { echo "not started" >&2; exit 1; }
  VERIFY_STATE=$state VERIFY_ROOT=$root node "$skill/drive.mjs" "${1:?a script, or - for stdin}"
}

case "${1:-}" in
  build) build ;;
  start) start "${2:-}" ;;
  drive) drive "${2:-}" ;;
  stop) stop ;;
  *) sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac
