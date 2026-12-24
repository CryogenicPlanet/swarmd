# How the benchmark starts Codex. run.sh loads this. Nothing else differs from claude.sh.
MODEL=${MODEL:-gpt-6.2-sol} EFFORT=${EFFORT:-medium}
SKILL_DIR=.agents/skills/swarmd
version() { codex --version; }

# An empty home: no personal AGENTS.md, config, skills, or MCP servers. Codex looks in $HOME/.agents too.
# The login goes without its refresh token, so a run can't change or end your real login.
clean_home() {
  mkdir -p "$RUN/home/.codex"
  ( umask 077; jq '.tokens.refresh_token = ""' "${CODEX_HOME:-$HOME/.codex}/auth.json" >"$RUN/home/.codex/auth.json" )
  export HOME=$RUN/home CODEX_HOME=$RUN/home/.codex
}

# One session. Codex may run 64 subagents at once in all setups, as many as Claude Code allows.
start() { # reads the prompt from standard input
  codex exec -m "$MODEL" -c model_reasoning_effort="$EFFORT" -c agents.max_concurrent_threads_per_session=64 \
    --dangerously-bypass-approvals-and-sandbox --json -
}
