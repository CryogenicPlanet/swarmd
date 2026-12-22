#!/usr/bin/env bash
# shop/ -> proj/shop: a git repository of its own, with its packages installed.
set -e; cd "$(dirname "$0")/../.."; rm -rf proj/shop; mkdir -p proj; cp -a test/agents/shop proj/shop; PATH=$PWD/npm/bin:$PATH; cd proj/shop
npm ci --no-audit --no-fund >/dev/null 2>&1; npx prettier --check . >/dev/null; npm test >/dev/null
git init -q -b main; git add -A; git -c user.name=lab -c user.email=lab@localhost commit -qm base; git status --short
