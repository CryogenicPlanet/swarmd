#!/usr/bin/env bash
# Optional helper for swarmd: start one agent per conflict. Runs as you, never as root,
# because it uses your Claude or Codex login (and its usage).
# Usage: resolve.sh <dir>      RESOLVE_WITH=claude|codex   (default: whichever is there)
D=$(realpath "$1") || exit 1; cd "$D" || exit 1; L=$(git rev-parse --absolute-git-dir)/swarmd/log
with=${RESOLVE_WITH:-$(command -v claude >/dev/null && echo claude || echo codex)}; mark='^(<<<<<<< saved first|>>>>>>> saved second)'
fix() { # file
  exec 9>"${XDG_RUNTIME_DIR:-/tmp}/swarm-resolve-$(echo "$D/$1" | sha1sum | cut -c1-16)"; flock 9
  for try in 1 2; do sleep 0.3; grep -qE "$mark" "$1" 2>/dev/null || return 0
    local t=$SECONDS p="The file $1 contains conflict blocks: two agents changed the same lines. Between '<<<<<<< saved first' and '||||||| before either' is the first change, then the original, then after '=======' the second change. For each block, replace the whole block with code that carries out the intent of BOTH changes, and remove the marker lines. Edit only those blocks. Other agents are editing this file: use your file-editing tool, not a script, and re-read and retry if an edit is refused. If the two changes truly contradict each other, keep the second and say so in your reply. Do not run tests. Reply with one line saying what you did."
    if [ "$with" = claude ]; then timeout 180 claude -p "$p" --model sonnet --permission-mode acceptEdits --allowedTools "Read Edit Grep" </dev/null 2>/dev/null | tail -1
    else timeout 180 codex exec -s workspace-write "$p" </dev/null 2>/dev/null | tail -1; fi
    sleep 0.3; grep -qE "$mark" "$1" || { echo "resolved $1 in $((SECONDS-t)) s"; return 0; }; done
  echo "NOT resolved: $1"; }
# A name may hold spaces, so cut off what follows it rather than taking the third word.
tail -n 0 -F "$L" 2>/dev/null | while read -r _ kind rest; do [ "$kind" = CONFLICT ] && { rest=${rest% kept *}; fix "${rest% unsound,}" & }; done
