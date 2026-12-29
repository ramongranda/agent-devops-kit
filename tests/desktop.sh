#!/usr/bin/env bash
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost -addext subjectAltName=IP:127.0.0.1 -keyout "$tmp/key" -out "$tmp/cert" 2>/dev/null
mkdir -p "$tmp/bin" "$tmp/Obsidian/SharedAgentMemory"
ln -s "$(command -v basic-memory)" "$tmp/bin/basic-memory"
env -i ADK_DISPOSABLE=1 HF_HUB_OFFLINE=1 HOME="$tmp" PATH="$tmp/bin:/usr/bin:/bin" SSL_CERT_FILE="$tmp/cert" XDG_RUNTIME_DIR="$tmp" dbus-run-session -- bash -ec '
  printf fixture | gnome-keyring-daemon --foreground --unlock --components=secrets >/dev/null &
  daemon=$!
  trap "kill $daemon" EXIT
  basic-memory project add global "$HOME/Obsidian/SharedAgentMemory" --local
  python3 tests/desktop.py
'
