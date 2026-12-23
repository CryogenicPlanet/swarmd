#!/usr/bin/env bash
# Appends next to formatters, at several speeds, all at once so that the machine is busy.
# usage: append_format.sh <swarmd> <empty dir on the disk to test>
B=$(realpath "$1"); W=$(realpath "$2"); HERE=$(cd "$(dirname "$0")" && pwd)
one() {
    D=$W/$1-$2; mkdir -p "$D"; git -C "$D" init -q
    sudo -n "$B" watch "$D" > "$D.log" 2>&1 &
    sleep 2
    python3 "$HERE/append_format.py" "$D" "$1" 25 "$2"; local rc=$?
    sudo -n pkill -TERM -f "watch $D\$"; wait
    return $rc
}
pids=(); for x in "20 50" "20 300" "20 3000" "60 100" "60 1000" "8 200"; do one $x & pids+=($!); done
bad=0; for p in "${pids[@]}"; do wait "$p" || bad=1; done
exit $bad
