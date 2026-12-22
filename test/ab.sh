#!/usr/bin/env bash
# Flat out on 4 files: does the code-aware merge lose edits the line merge keeps?
# Usage: ab.sh <scratch dir> [rounds]. Builds a copy with the code-aware merge off.
H=$(cd "$(dirname "$0")/.." && pwd); mkdir -p "${1:?scratch folder}"; S=$(realpath "$1"); X=$S/ab
mkdir -p "$X"; cp -r "$H"/src "$H"/Cargo.* "$X/"; sed -i 's/match p.extension()?.to_str()? {/match "" {/' "$X/src/layout.rs"
grep -q 'match "" {' "$X/src/layout.rs" && (cd "$X" && cargo build --release 2>&1 | grep -E '^error') ; [ -x "$X/target/release/swarmd" ] || exit 1
for i in $(seq "${2:-12}"); do for v in code line; do [ $v = code ] && B=$H/target/release/swarmd || B=$X/target/release/swarmd
D=$S/$v-$i; sudo rm -rf "$D" "$D.missing"; mkdir "$D"; "$B" seed "$D" 4; sudo env SWARM_TRACE=1 "$B" watch "$D" >"$D.log" 2>&1 & sleep 0.4
echo -n "$v "; PAUSE_MS=0 "$B" hammer "$D" 32 40 4 rename | head -1; sudo pkill -f "^[^ ]*swarmd watch $D\$"; sleep 0.2; done; done |
awk '{for(i=2;i<=NF;i++)if(split($i,k,"=")==2)n[$1" "k[1]]+=k[2]} END{split("code line",V," ");for(j in V)printf "%s merge: edits %d LOST %d kept-aside %d duplicated %d markers %d\n",V[j],n[V[j]" edits"],n[V[j]" LOST"],n[V[j]" kept-aside"],n[V[j]" duplicated"],n[V[j]" markers"]}'
