#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
runtime_dir="${XDG_RUNTIME_DIR:?XDG_RUNTIME_DIR must point to your private user runtime directory}"
socket_path="$runtime_dir/loveme/daemon.sock"
daemon_pid=""

cleanup() {
  if [[ -n "$daemon_pid" ]] && kill -0 "$daemon_pid" 2>/dev/null; then
    kill -INT "$daemon_pid" 2>/dev/null || true
    wait "$daemon_pid" 2>/dev/null || true
  fi
}
trap cleanup EXIT INT TERM

cd "$repo_root"
export LOVEME_PROVIDER="${LOVEME_PROVIDER:-ovh}"
cargo build -p lovemed
./target/debug/lovemed &
daemon_pid=$!

ready=false
for _ in {1..100}; do
  if [[ -S "$socket_path" ]]; then
    ready=true
    break
  fi
  if ! kill -0 "$daemon_pid" 2>/dev/null; then
    wait "$daemon_pid"
    exit 1
  fi
  sleep 0.1
done
if [[ "$ready" != true ]]; then
  echo "lovemed did not create its socket at $socket_path" >&2
  exit 1
fi

cd "$repo_root/apps/desktop"
pnpm tauri dev
