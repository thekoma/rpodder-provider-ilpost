#!/usr/bin/env bash
# Manual check of the Il Post plugin against the real account, run by the
# owner before merge (design doc "Provider plugins", "Il Post plugin").
#
# The credentials come only from the exported environment variables
# ILPOST_EMAIL and ILPOST_PASSWORD. jq reads them with `env`, so they appear in
# no command line, and nothing here prints them. Never pass them as arguments.
#
# Usage, from anywhere:  scripts/manual-check.sh
set -euo pipefail

for name in ILPOST_EMAIL ILPOST_PASSWORD; do
  if ! printenv "$name" > /dev/null; then
    echo "export $name first (from your password manager, not on a command line)" >&2
    exit 1
  fi
done
for tool in docker jq curl; do
  command -v "$tool" > /dev/null || { echo "$tool is required" >&2; exit 1; }
done

cd "$(dirname "$0")/.."
sdk="$(cd ../rpodder-provider-sdk && pwd)"

# The debug binary, built as every other cargo command of this repo.
docker run --rm --init -v "$PWD":/src -w /src \
  -v rpodder-claude-cargo-registry:/usr/local/cargo/registry \
  -v rpodder-provider-ilpost-target:/src/target \
  -v "$sdk":/rpodder-provider-sdk:ro \
  rpodder-rust-tools:bookworm cargo build --bin rpodder-provider-ilpost

# The check itself, as the design doc gives it.
run() { docker run --rm -i -v rpodder-provider-ilpost-target:/src/target \
          rpodder-rust-tools:bookworm /src/target/debug/rpodder-provider-ilpost; }
req() { jq -nc --argjson id "$1" --arg m "$2" --arg pod "${3:-}" \
  '{jsonrpc: "2.0", id: $id, method: $m,
    params: ({config: {email: env.ILPOST_EMAIL, password: env.ILPOST_PASSWORD}}
             + (if $pod == "" then {} else {podcast: $pod, since: null} end))}'; }
out=$(mktemp -d)/ilpost.jsonl
{ req 1 check; req 2 podcasts; } | run > "$out"

echo "replies:  $out"
echo "check:    $(jq -c 'select(.id == 1) | {result, error}' "$out")"
echo "podcasts: $(jq 'select(.id == 2) | .result | length' "$out")" \
  "(first: $(jq -r 'select(.id == 2) | .result[0].title' "$out"))"

pod=$(jq -r 'select(.id == 2) | .result[0].id' "$out")
media=$(req 3 episodes "$pod" | run | jq -r '.result[0].media // empty')
if [ -z "$media" ]; then
  echo "the first podcast's newest episode has no media URL" >&2
  exit 1
fi
echo "media of the newest episode of podcast $pod, fetched with no headers:"
curl -sI "$media" | head -n 5 || true
