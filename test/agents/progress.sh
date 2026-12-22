#!/usr/bin/env bash
# Every 20 s, how many files the port runs have finished: rows that say done in any MIGRATION.md.
# Usage: progress.sh <runs dir>     Writes <run>/done.jsonl
while sleep 20; do for W in "$1"/{port,engine,stdlib}-*/; do [ -f "$W/start" ] && [ ! -f "$W/result.txt" ] || continue
  n=$(cat "$W"/tree/MIGRATION.md "$W"/trees/*/MIGRATION.md 2>/dev/null | grep -iE '^\|[^|]*\|\s*done\b' | cut -d'|' -f2 | sort -u | wc -l)
  echo "{\"t\":$(($(date +%s) - $(cut -d. -f1 "$W/start"))),\"done\":$n}" >>"$W/done.jsonl"; done; done
