#!/usr/bin/env bash
# Where can the daemon run when agents live in containers? Each layout runs the same crowd.
# Usage: IMAGE=swarmd:local test/docker.sh <scratch dir> [agents] [edits each]   see docker/README.md
: "${1:?scratch folder}"
S=$(realpath "$1") A=${2:-32} K=${3:-10}; I=${IMAGE:-swarmd-lab}; d="sudo docker"
B=$(cd "$(dirname "$0")/.." && pwd)/target/release/swarmd
new() { sudo rm -rf "$S/box"; mkdir -p "$S/box"; "$B" seed "$S/box" 4 >/dev/null; }
off() { $d rm -f sw-daemon sw-a sw-b >/dev/null 2>&1; sudo pkill -f "^[^ ]*swarmd watch $S/box\$"; sleep 0.2; }
load="swarmd hammer /work $A $K 4"
show() { echo "$1: $(grep -hE "LOST|rror|denied|panic" | tail -${2:-1} | sed "s/ agents=.*edits=/ edits=/; s/ markers.*//" | cut -c1-200)"; }
run() { $d run --rm -e PAUSE_MS=1 "$@" 2>&1; }
message=$(run --cap-drop SYS_ADMIN "$I" sh -c 'mkdir -p /tmp/.git && exec swarmd watch /tmp')
if [[ $? != 1 || $message != *CAP_SYS_ADMIN* || $message != *"--cap-add SYS_ADMIN"* ]]; then
  echo "expected a capability error, got: $message" >&2
  exit 1
fi
off
new; run -v "$S/box:/work" $I sh -c "mkdir -p /work/.git/swarmd; $load rename" | show "no daemon"
new; sudo "$B" watch "$S/box" >"$S/box.log" 2>&1 & sleep 0.6
run -v "$S/box:/work" $I $load rename | show "daemon on the host, agents in a container"; off
new; sudo "$B" watch "$S/box" >"$S/box.log" 2>&1 & sleep 0.6
run -v "$S/box:/work" $I $load inplace | show "  the same, writing in place"; off
new; run --cap-add SYS_ADMIN -v "$S/box:/work" $I sh -c "swarmd watch /work 2>&1 & sleep 0.6; $load rename" | show "daemon and agents in one container, shared folder from the host"; off
run --cap-add SYS_ADMIN $I sh -c "mkdir -p /work; swarmd seed /work 4; swarmd watch /work 2>&1 & sleep 0.6; $load rename" | show "daemon and agents in one container, folder inside it (overlayfs)"
new; sudo "$B" watch "$S/box" >"$S/box.log" 2>&1 & sleep 0.6
$d run -d --name sw-a --user "$(id -u):$(id -g)" -v "$S/box/src:/elsewhere" $I sh -c 'for i in $(seq 100); do s=$(cat /elsewhere/f0.rs); printf "%s\n// a %s\n" "$s" $i >/elsewhere/t$i; mv /elsewhere/t$i /elsewhere/f0.rs; done' >/dev/null
for i in $(seq 100); do s=$(cat "$S/box/src/f0.rs"); printf "%s\n// b %s\n" "$s" $i >"$S/box/src/f0.rs"; done; $d wait sw-a >/dev/null; sleep 1
echo "host and a container that sees only one folder of it: $(grep -c '^// a' "$S/box/src/f0.rs") and $(grep -c '^// b' "$S/box/src/f0.rs") of 100 lines"; off
for w in own container host; do new
  p=; [ $w = host ] && p=--pid=host
  $d run -d --name sw-daemon $p --cap-add SYS_ADMIN -v "$S/box:/work" $I swarmd watch /work >/dev/null; sleep 0.8
  p=; [ $w = container ] && p=--pid=container:sw-daemon
  run $p -v "$S/box:/work" $I $load rename | show "daemon in its own container, agents in another, pid namespace: $w"; $d logs sw-daemon 2>&1 | tail -2; off
done
new; $d run -d --name sw-daemon --pid=host --cap-add SYS_ADMIN -v "$S/box:/work" $I swarmd watch /work >/dev/null; sleep 0.8
$d run -d --name sw-a -e PAUSE_MS=1 -v "$S/box:/work" $I sh -c 'for i in $(seq 200); do echo "a $i" >>/work/log.txt; done' >/dev/null
$d run -d --name sw-b -e PAUSE_MS=1 -v "$S/box:/work" $I sh -c 'for i in $(seq 200); do s=$(cat /work/log.txt); printf "%s\nb %s\n" "$s" $i >/work/t$i; mv /work/t$i /work/log.txt; done' >/dev/null
$d wait sw-a sw-b >/dev/null; sleep 2; echo "two containers, one appends and one replaces the same file: $(grep -c '^a' "$S/box/log.txt") and $(grep -c '^b' "$S/box/log.txt") of 200 lines, $(sort "$S/box/log.txt" | uniq -d | grep -c .) doubled"; off
