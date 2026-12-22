#!/usr/bin/env bash
# Folders on the skip list are left alone, also when they get that name by a rename. Usage: skip.sh <scratch dir>
H=$(cd "$(dirname "$0")/.." && pwd); B=$H/target/release/swarmd; mkdir -p "${1:?scratch folder}"; D=$(realpath "$1")/skip
sudo rm -rf "$D"; mkdir -p "$D/.git" "$D/src/.tmp1/deep"; echo a >"$D/src/.tmp1/deep/f"
sudo env SWARM_TRACE=1 "$B" watch "$D" >/dev/null 2>&1 & sleep 0.5
mkdir -p "$D/src/.tmp2"; echo a >"$D/src/.tmp2/f"; sleep 0.2
mv "$D/src/.tmp1" "$D/src/target"; mv "$D/src/.tmp2" "$D/src/dist"; mkdir "$D/build"; mv "$D/build" "$D/kept"; sleep 0.3
echo b >"$D/src/target/deep/f"; echo b >"$D/src/target/new"; echo b >"$D/src/dist/f"; echo b >"$D/kept/f"; sleep 0.3
sudo pkill -f "^[^ ]*swarmd watch $D\$"
grep -q '"file":"src/\(target\|dist\)' "$D/.git/swarmd/trace.jsonl" && echo "BAD: watched a skipped folder" || echo "skipped folders left alone"
grep -q '"file":"kept/f"' "$D/.git/swarmd/trace.jsonl" && echo "renamed folder still watched" || echo "BAD: lost a renamed folder"
