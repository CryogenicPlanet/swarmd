#!/usr/bin/env bash
# What N places to work cost before any agent runs: N worktrees against one shared folder.
# Usage: footprint.sh <git project with node_modules> <scratch dir> <agents...>
# worktree        git worktree add, node_modules shared through a link
# worktree+deps   the same with its own node_modules (hardest on disk, and what npm install gives)
# worktree+clone  the same, node_modules cloned copy-on-write (btrfs)
# shared          one folder. swarmd's own memory is in cost.sh and totals.sh
P=$(realpath "$1"); mkdir -p "${2:?scratch folder}"; S=$(realpath "$2")/foot; shift 2
used() { sync; sudo btrfs filesystem sync "$S"; df --output=used -k "$S" | tail -1; }
cached() { awk '/^(Cached|SReclaimable|SUnreclaim):/{s+=$2} END{print s}' /proc/meminfo; }
for n in "$@"; do for how in shared worktree worktree+clone worktree+deps; do
  [ $how = worktree+deps ] && [ "$n" -gt 256 ] && continue
  sudo rm -rf "$S"; mkdir -p "$S"; cp -a --reflink=never "$P" "$S/main"; cd "$S/main" || exit 1
  k=$(used); t=$(date +%s%N); dirs=("$S/main")
  [ $how != shared ] && for i in $(seq "$n"); do T=$S/trees/$i; git worktree add -q -b "a$i" "$T" || exit 1; dirs+=("$T")
    case $how in worktree) ln -s "$S/main/node_modules" "$T/node_modules";; *clone) cp -a --reflink=always node_modules "$T/";; *deps) cp -a --reflink=never node_modules "$T/";; esac; done
  ms=$((($(date +%s%N)-t)/1000000)); k=$(($(used)-k)); files=$([ $how = shared ] && echo 0 || find "$S/trees" -type f | wc -l)
  # Every agent reads the source once: worktrees fill the file cache with a copy each.
  sync; echo 3 | sudo tee /proc/sys/vm/drop_caches >/dev/null; sleep 1; c=$(cached)
  for i in $(seq "$n"); do d=${dirs[$(( ${#dirs[@]} > 1 ? i : 0 ))]}; ( cd "$d" && git ls-files -z | xargs -0 cat >/dev/null ); done
  echo "agents $n $how: setup $ms ms, disk $((k/1024)) MB, files $files, cache after reading the source $((($(cached)-c)/1024)) MB"
done; done; cd /; sudo rm -rf "$S"
