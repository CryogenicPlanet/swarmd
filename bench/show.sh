#!/usr/bin/env bash
# What does the agent get in each setup? Starts it exactly as run.sh does, but with a fake model that answers "ok",
# so it costs nothing. Prints the prompt, what else was in its first request, and saves that request. No login is needed.
# Usage: show.sh <claude|codex>
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) TOOL=$1 LIMIT=1 OUT=$(mktemp -d); source "$HERE/$TOOL.sh"; port=$((20000 + RANDOM % 20000))
echo "$(version), model $MODEL, effort $EFFORT. The first requests are in $OUT"
for s in $(jq -r keys[] "$HERE/setups.json"); do (
  RUN=$OUT/$s; mkdir -p "$RUN/commander" "$RUN/home/.codex"; cd "$RUN/commander"; git init -q
  [ "$(jq -r --arg s "$s" '.[$s].skill' "$HERE/setups.json")" = true ] && { mkdir -p "$SKILL_DIR"; cp "$HERE/../skill/swarmd/SKILL.md" "$SKILL_DIR/"; }
  { cat "$HERE/task/prompt.md"; jq -r --arg s "$s" '.[$s].add | if . == "" then empty else "\n" + . end' "$HERE/setups.json"; } >"$RUN/prompt.txt"
  p=$((port + ${s%%-*})); node "$HERE/fake-api.mjs" $p "$RUN/request.json" & api=$!; trap 'kill $api' EXIT; sleep .5
  if [ "$TOOL" = claude ]; then export CLAUDE_CONFIG_DIR=$RUN/home ANTHROPIC_API_KEY=fake ANTHROPIC_BASE_URL=http://127.0.0.1:$p
  else export HOME=$RUN/home CODEX_HOME=$RUN/home/.codex FAKE=x; printf 'model_provider = "fake"\n[model_providers.fake]\nname = "fake"\nbase_url = "http://127.0.0.1:%s"\nwire_api = "responses"\nenv_key = "FAKE"\n' $p >"$CODEX_HOME/config.toml"; fi
  export GIT_CONFIG_GLOBAL=$RUN/gitconfig; printf '[user]\nname = bench\nemail = bench@localhost\n' >"$GIT_CONFIG_GLOBAL"
  start <"$RUN/prompt.txt" >"$RUN/out.jsonl" 2>"$RUN/err.txt" || cat "$RUN/err.txt"
  all=$(jq -r '[.. | strings] | join("\n")' "$RUN/request.json"); task=$(cat "$HERE/task/prompt.md")
  echo; echo "== $s"
  echo "   the whole task is in the request: $([[ "$all" == *"$task"* ]] && echo yes || echo NO)"
  echo "   added after it: $(tail -n +$(($(wc -l <"$HERE/task/prompt.md") + 2)) "$RUN/prompt.txt" | grep . || echo '(nothing)')"
  echo "   sees swarmd's skill: $(grep -q 'swarmd: ' <<<"$all" && echo yes || echo no)     can start subagents: $(grep -qE 'spawn_agent|general-purpose' <<<"$all" && echo yes || echo no)"
  echo "   instructions from this computer's user: $(grep -ciE '# claudeMd|AGENTS.md instructions for|Contents of /' <<<"$all" || true)"
  # What is left when the paths and ids that change every time are taken out: the same in 3 and 4, and in 5 the skill and the sentence that names it.
  sed -E "s#$RUN##g; s/[0-9a-f]{8}-[0-9a-f-]{27}/ID/g; s/(cch|cc_version)=[^;\"]*//g" <<<"$all" >"$OUT/$s.txt" ); done
for x in "3-shared 4-shared-swarmd" "4-shared-swarmd 5-shared-swarmd-skill"; do set -- $x; echo; echo "== Everything that differs between $1 and $2:"; diff "$OUT/$1.txt" "$OUT/$2.txt" | cut -c1-420 || true; done
