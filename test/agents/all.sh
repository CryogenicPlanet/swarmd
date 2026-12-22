#!/usr/bin/env bash
# The whole comparison. Usage: all.sh <first run> <last run>      Needs both prepare scripts run.
# Lone agents hardly load the machine, so those four go side by side. Swarms go one at a time.
# Then one recorded round (run r) of the shop job, for the replay page.
cd "$(dirname "$0")/../.." || exit 1; mkdir -p runs; T=./test/agents/totals.sh
for n in $(seq "$1" "$2"); do
  for j in shop refactor; do for t in claude codex; do JOB=$j $T $t solo "$n" & done; done; wait
  for j in shop refactor; do for w in worktree plain swarmd; do for t in claude codex; do JOB=$j $T $t $w "$n"; done; done; done
done
for t in claude codex; do JOB=shop ./test/agents/ways.sh $t solo r & done; wait
for w in worktree plain swarmd; do for t in claude codex; do JOB=shop ./test/agents/ways.sh $t $w r; done; done
echo ALL DONE
