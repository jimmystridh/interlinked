#!/bin/bash
# Run after bundle.sh in a logged-in macOS session.
set -euo pipefail
app=${1:-target/release/bundle/Interlinked.app}
exe="$app/Contents/MacOS/interlinked"
test -x "$exe"
home=$(mktemp -d)
env -i HOME="$home" CFFIXED_USER_HOME="$home" TMPDIR="$home/" \
  XDG_CONFIG_HOME="$home/.config" XDG_DATA_HOME="$home/.local/share" \
  CODEX_HOME="$home/.codex" CLAUDE_CONFIG_DIR="$home/.claude" \
  CODEX_BINARY=/usr/bin/false CLAUDE_BINARY=/usr/bin/false AGY_BINARY=/usr/bin/false \
  PATH=/usr/bin:/bin INTERLINKED_TRACE_STARTUP=1 \
  "$exe" >"$home/startup.log" 2>&1 &
pid=$!
cleanup() {
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  rm -rf "$home"
}
trap cleanup EXIT
for ((i=0; i<100; i++)); do
  if grep -Fqx 'Check for Updates: app index=1 visible=1 enabled=1 status=1' "$home/startup.log"; then
    echo 'Check for Updates is enabled below About and present in the status menu.'
    exit 0
  fi
  kill -0 "$pid" 2>/dev/null || break
  sleep 0.2
done
cat "$home/startup.log" >&2
exit 1
