#!/usr/bin/env bash
# Puts mathjs into proj/cross-script and proj/cross-read for these two jobs (cross.js). Run prepare-port.sh first: it is the same project.
set -e; cd "$(dirname "$0")/../.."; H=$PWD
for JOB in cross-script cross-read; do export JOB; cd "$H"; rm -rf proj/$JOB; cp -a --reflink=auto proj/port-mid proj/$JOB; cd proj/$JOB
rm -f MIGRATION.md files.json tsconfig.port.json src/types.ts CLAUDE.md
echo 'mathjs, a math library. The code is in `src/`, the unit tests in `test/unit-tests/`: `npx mocha test/unit-tests` runs them in about 10 seconds. Format with `npx prettier --write <files>`.' > AGENTS.md; cp AGENTS.md CLAUDE.md
node "$H/test/agents/cross.js" base .; echo cross.json >> .git/info/exclude
git add -A; git -c user.name=lab -c user.email=lab@localhost commit -qm base; done; echo ready
