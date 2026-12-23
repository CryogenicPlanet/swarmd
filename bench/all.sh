#!/usr/bin/env bash
# All five setups, one after the other, in a new random order each round. Usage: BATCH=name all.sh <claude|codex|script> <rounds>
# Stops at the first run that the harness itself couldn't do. Finished runs are kept, and it goes on from there when started again.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); : "${BATCH:?give the batch a name}" "${DIR:=$HOME/swarmd-bench}" "${LIMIT:=60}"; export BATCH DIR LIMIT
left() { jq '(.claudeAiOauth.expiresAt / 1000 - now) / 60 | floor' ~/.claude/.credentials.json; }
for round in $(seq "$2"); do for setup in $(jq -r keys[] "$HERE/setups.json" | shuf); do
  for f in "$DIR/$BATCH"/*/counts.json; do [ -s "$f" ] && jq -e --arg s "$setup" --argjson r "$round" '.setup == $s and .round == $r' "${f%counts.json}run.json" >/dev/null && continue 2; done
  # Claude's login lasts 8 hours and is renewed only just before it runs out. Wait for that if it wouldn't last for the whole run.
  if [ "$1" = claude ]; then while [ "$(left)" -le $((LIMIT + 10)) ]; do if [ "$(left)" -gt 3 ]; then sleep 60; else claude -p "Say ok" --model haiku >/dev/null </dev/null || sleep 60; fi; done; fi
  echo "$(date +%T) round $round, $setup"; "$HERE/run.sh" "$1" "$setup" "$round"
done; done; echo "all done"
