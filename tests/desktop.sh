#!/usr/bin/env bash
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost -addext subjectAltName=IP:127.0.0.1 -keyout "$tmp/key" -out "$tmp/cert" 2>/dev/null
env -i ADK_DISPOSABLE=1 HOME="$tmp" PATH=/usr/bin:/bin SSL_CERT_FILE="$tmp/cert" XDG_RUNTIME_DIR="$tmp" dbus-run-session -- bash -ec '
  printf fixture | gnome-keyring-daemon --foreground --unlock --components=secrets >/dev/null &
  daemon=$!
  trap "kill $daemon" EXIT
  sleep 1
  python3 tests/desktop.py
'
