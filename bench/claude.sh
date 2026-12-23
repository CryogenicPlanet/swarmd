# How the benchmark starts Claude Code. run.sh loads this. Nothing else differs from codex.sh.
MODEL=${MODEL:-claude-sonnet-5-6} EFFORT=${EFFORT:-medium}
SKILL_DIR=.claude/skills/swarmd
version() { claude --version; }

# An empty config folder: no personal CLAUDE.md, skills, plugins, hooks, or MCP servers.
# The login is passed on as the current access token only, so a run can't change or end your real login.
clean_home() {
  mkdir -p "$RUN/home"
  local file=$HOME/.claude/.credentials.json left
  left=$(jq '(.claudeAiOauth.expiresAt / 1000 - now) / 60 | floor' "$file")
  [ "$left" -gt $((LIMIT + 10)) ] || { echo "The login on this machine runs out in $left minutes. Start claude once by hand, then try again."; exit 1; }
  export CLAUDE_CONFIG_DIR=$RUN/home CLAUDE_CODE_OAUTH_TOKEN; CLAUDE_CODE_OAUTH_TOKEN=$(jq -r .claudeAiOauth.accessToken "$file")
}

# One session. Lets subagents that work in the background finish, in all setups.
start() { # reads the prompt from standard input
  CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS=0 claude -p --model "$MODEL" --effort "$EFFORT" \
    --strict-mcp-config --dangerously-skip-permissions --output-format stream-json --verbose
}
