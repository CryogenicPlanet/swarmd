#!/usr/bin/env bash
# One daemon per project, many projects. Linux gives a user 128 fanotify groups in all, so an idle
# daemon must not hoard them. many.sh <swarmd> <scratch dir> [projects]
B=$(realpath "$1"); mkdir -p "${2:?scratch folder}"; S=$(realpath "$2")/many; N=${3:-40}; bad=0; sudo rm -rf "$S"
for i in $(seq "$N"); do
  mkdir -p "$S/p$i/.git"; echo a > "$S/p$i/a.txt"; sudo "$B" watch "$S/p$i" > "$S/p$i.log" 2>&1 &
  for _ in $(seq 50); do grep -qE "watching|failed" "$S/p$i.log" && break; sleep 0.1; done
done
for i in $(seq "$N"); do grep -q "swarmd: watching" "$S/p$i.log" || { [ $bad = 0 ] && echo "p$i: $(tail -1 "$S/p$i.log")"; bad=$((bad + 1)); }; done
n=0; for p in $(pgrep -f "^[^ ]*swarmd watch $S/"); do n=$((n + $(sudo ls -l "/proc/$p/fd" | grep -c fanotify))); done
echo "$((N - bad)) of $N started, $n groups in use, limit $(cat /proc/sys/fs/fanotify/max_user_groups)"
sudo pkill -f "^[^ ]*swarmd watch $S/"; wait 2>/dev/null; [ $bad = 0 ]
