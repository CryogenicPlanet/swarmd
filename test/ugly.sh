#!/usr/bin/env bash
# Ugly cases. Usage: ugly.sh <scratch dir>
B=$(cd "$(dirname "$0")/.." && pwd)/target/release/swarmd; mkdir -p "$1"; D=$(realpath "$1")/ugly
up() { sudo rm -rf "$D" "$D.missing"; mkdir -p "$D"; "$B" seed "$D" 4; sudo env SWARM_TRACE=1 "$B" watch "$D" >"$D.log" 2>&1 & sleep 0.5; }
down() { sudo pkill -${1:-TERM} -f "^[^ ]*swarmd watch $D\$"; wait 2>/dev/null; }
echo "queue limit $(cat /proc/sys/fs/inotify/max_queued_events)"
echo "-- 60,000 files created while 16 agents edit"
up; ( mkdir -p "$D/bulk"; cd "$D/bulk"; for d in $(seq 60); do mkdir $d; ( cd $d; seq 1000 | xargs touch; for i in $(seq 1000); do echo x >$i; done ) & done; wait ) & b=$!
timeout 60 "$B" hammer "$D" 16 40 4 rename; wait $b; sleep 1; grep -h panicked -A1 "$D.log"; echo "rescans $(sudo grep -c rescan "$D/.swarm/log") files $(find "$D/bulk" -type f | wc -l)"
down
echo "-- daemon killed (SIGKILL) mid-swarm: do the agents carry on?"
up; ( sleep 1; sudo pkill -KILL -f "^[^ ]*swarmd watch $D\$" ) & s=$(date +%s%N); timeout 30 "$B" hammer "$D" 32 20 4 inplace; echo "exit $? after $(( ($(date +%s%N)-s)/1000000 )) ms"; down
echo "-- git checkout, stash, rebase-like churn under the daemon"
up; cd "$D"; git init -q .; echo .swarm >.gitignore; git add -A; git -c user.name=l -c user.email=l@l commit -qm a; cp src/f0.rs /dev/shm/f0.$$
echo "// extra" >>src/f0.rs; sleep 0.2; git checkout -q src/f0.rs; sleep 0.3; cmp src/f0.rs /dev/shm/f0.$$ && echo "checkout 0.2 s after an edit: restored"
echo "// extra" >>src/f0.rs; sleep 3; git checkout -q src/f0.rs; sleep 0.3; cmp src/f0.rs /dev/shm/f0.$$ && echo "checkout 3 s after an edit: restored"
echo "// one" >>src/f0.rs; echo "// two" >>src/f0.rs; sleep 0.2; git stash -q 2>/dev/null || git -c user.name=l -c user.email=l@l stash -q; sleep 0.3; cmp src/f0.rs /dev/shm/f0.$$ && echo "stash after two edits: restored"
git stash pop -q; sleep 0.3; [ "$(tail -2 src/f0.rs | tr '\n' ' ')" = "// one // two " ] && echo "stash pop: both edits back" || tail -3 src/f0.rs
echo "-- an agent undoing its own two edits"
git checkout -q src/f0.rs; sleep 2.5; python3 - <<P
import os,time
p="src/f0.rs"
def save(b): open(p+".tmp","w").write(b); os.rename(p+".tmp",p); time.sleep(.3)
a=open(p).read(); save(a+"// one\n"); b=open(p).read(); save(b+"// two\n"); open(p).read(); save(a)
print("undone" if open(p).read()==a else "NOT undone: "+open(p).read()[-60:])
P
cd - >/dev/null; down; rm -f /dev/shm/f0.$$; sudo rm -rf "$D" "$D.log" "$D.missing"
