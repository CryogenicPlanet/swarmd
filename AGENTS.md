# swarmd

Rust daemon that merges concurrent edits in one folder. Read `docs/DESIGN.md` first.

- `src/daemon.rs`: fanotify gate thread, inotify names thread, one merge thread (`Core`)
- `src/lines.rs`: how far apart two versions are. `src/layout.rs`: merging as code
- `src/load.rs`: simulated agents. `test/`: stress scripts. `test/agents/`: real agents
- `page/`: the results page. Edit `text.json` and `race.html`, then run `build.py`

Rules:

- **No AgentFS code.** This is a clean-room project that shares only its ideas.
- **No hooks and nothing agents must know.** They do ordinary file calls.
- **Correctness first.** After any change to the daemon run `cargo test`, `test/soak.sh`,
  `test/flat.sh`, `test/stall.sh` and `test/ugly.sh`. The target is 0 lost, 0 doubled.
- Report losses with the number of edits beside them. Do not hide a bad run.
- Measure speed on an idle machine. Correctness tests can share one.
- btrfs first. ext4, a Docker image and an Omarchy package come later.
- Keep machine names and logins out of the repo; `local/` is ignored by git.
