#!/usr/bin/env bash
# swarmd and git share a folder: off without .git, unseen by git, survives `git clean`, works in a worktree, and stops when .git goes.
# Usage: git.sh <scratch dir>
H=$(cd "$(dirname "$0")/.." && pwd); B=$H/target/release/swarmd; mkdir -p "${1:?scratch folder}"; S=$(realpath "$1")/git; sudo rm -rf "$S"; mkdir -p "$S/a/src" "$S/bare"
up() { sudo "$B" watch "$1" >"$S/log" 2>&1 & for _ in {1..150}; do grep -q "swarmd: watching" "$S/log" && return; sleep 0.1; done; echo "BAD  no daemon: $(head -1 "$S/log")"; }; down() { sudo pkill -f "^[^ ]*swarmd watch $S"; sleep 0.3; }
ok() { if [ "$1" = "$2" ]; then echo "ok   $3"; else echo "BAD  $3: wanted '$2', got '$1'"; fi; }
G="git -c user.name=l -c user.email=l@l"; cd "$S/a" || exit 1
sudo timeout 5 "$B" watch "$S/bare" 2>/dev/null; ok "$?" 3 "off without .git"; ok "$(ls -A "$S/bare")" "" "and leaves nothing behind"
"$B" seed . 4; rm -rf .git; git init -q .; git add -A; $G commit -qm a; up "$S/a/src"; ok "$(grep -c "watching $S/a " "$S/log")" 1 "a folder inside a project stands for the project"
ok "$(git status --short --ignored)" "" "git sees nothing"
touch junk; git clean -fdxq; ok "$("$B" hammer . 16 10 4 rename | grep -o 'LOST=[0-9]*')" LOST=0 "merges after git clean -fdx"; down
git add -A; $G commit -qm b; git worktree add -q "$S/tree"; cd "$S/tree" || exit 1; up "$S/tree"
ok "$("$B" hammer . 16 10 4 rename | grep -o 'LOST=[0-9]*')" LOST=0 "merges in a worktree"; ok "$(git status --short | grep -vc '^ M src/')" 0 "git sees only the edits"; down
cd "$S/a" || exit 1; up "$S/a"; sudo rm -rf .git; sleep 2; ok "$(pgrep -fc "^[^ ]*swarmd watch $S")" 0 "stops when .git is deleted"; down
