#!/usr/bin/env bash
# own_line.sh <swarmd> <new empty folder> [port]: the real Claude Code, 6 subagents, each changes its own line
# EDITS times (6), THINK ms apart on average (1500). No login, no paid calls. Every line must end up there once.
S=$(cd "$(dirname "$0")" && pwd); export PATH=/run/wrappers/bin:$PATH:/omnibin/bin:/run/current-system/sw/bin; B=$(realpath "$1"); mkdir -p "$2"; D=$(realpath "$2"); P=${3:-18899}
export EDITS=${EDITS:-6} THINK=${THINK:-1500}; mkdir -p "$D/p" "$D/home"; cd "$D/p" || exit 1; git init -q
printf 'slot %s\n' 0 1 2 3 4 5 | tee shared.txt own1.txt own3.txt >own5.txt
sudo -n setsid env ${DEBUG:+SWARM_DEBUG=1} "$B" watch "$D/p" >"$D/daemon.log" 2>&1 & sleep 1.5
node "$S/mock.js" "$D/p" $P & M=$!; sleep 1
env -i PATH="$PATH" HOME="$D/home" ANTHROPIC_API_KEY=sk-ant-none ANTHROPIC_BASE_URL=http://127.0.0.1:$P CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 DISABLE_AUTOUPDATER=1 \
  timeout 150 claude -p "MAINTASK" --permission-mode acceptEdits --allowedTools "Read,Edit,Write,Agent,Task" >"$D/out" 2>&1 </dev/null
sleep .5; kill $M; sudo -n pkill -TERM -f "watch $D/p\$"; bad=0
for i in 0 1 2 3 4 5; do f=shared.txt; [ $((i % 2)) = 1 ] && f=own$i.txt; g=$(grep -c "^mine $i " $f); [ "$g" = 1 ] && grep -q "^mine $i v$EDITS$" $f || { bad=$((bad+1)); echo "agent $i ($f): $(grep "^mine $i " $f | tr '\n' ',')"; }; done
echo "agents whose line is wrong: $bad of 6"; exit $((bad > 0))
