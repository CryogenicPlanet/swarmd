# Agents in Docker

Use Docker Engine on Linux and a writable project on btrfs. Pick **one**
daemon per folder. The examples use a bind mount at `/work` and leave
your files on the host when the containers stop.

From the swarmd source tree, build the image and pick your project.

```sh
docker build -f docker/Dockerfile -t swarmd:local .
export PROJECT=/path/to/project
export AGENT_UID=$(id -u) AGENT_GID=$(id -g)
```

The image provides a shell and swarmd. For your own tools, change the
`agents` image in [host.yaml](host.yaml) or [sidecar.yaml](sidecar.yaml)
to your development image. For [together.yaml](together.yaml), build on
`FROM swarmd:local` so the container still starts `swarmd watch /work`.

| Layout | Where swarmd runs | What it needs |
|---|---|---|
| [Host](host.yaml) | On the machine running Docker | Run `sudo swarmd watch "$PROJECT"` in a separate terminal. Agent containers need no extra capabilities. |
| [Sidecar](sidecar.yaml) | In a separate container | Only the daemon container adds `SYS_ADMIN` and `SYS_PTRACE`, and uses `pid: host` so it can identify writers in other containers. |
| [Together](together.yaml) | In the same container as the agents | This container adds `SYS_ADMIN` and `SYS_PTRACE`. The daemon can already see its agents' process IDs. Keep all writers inside it. |

Linux requires `CAP_SYS_ADMIN` for fanotify permission events, which let
swarmd pause an open while it reads a previous save. `CAP_SYS_PTRACE` lets
it look up whether a program still has a file open. Without it swarmd runs,
but can lose a save that was closed under another process's number, and says
so when it starts. These are broad privileges. Only run a trusted daemon image and project. Host PID access
also exposes host processes to the sidecar. The examples run agents as
your non-root UID. Never grant the agents extra capabilities.

## Start, edit, stop

Pick `sidecar`, `host` or `together`. For `host`, start the daemon as
shown above first. Wait for `swarmd: watching` in the container logs or
the host terminal before opening the first agent shell.

```sh
export COMPOSE_FILE=docker/sidecar.yaml
docker compose up -d
docker compose logs
docker compose exec --user "$AGENT_UID:$AGENT_GID" agents sh
```

Run the last command from more terminals with the same environment to
open more shells. Start your agents in `/work`. For a quick test with
the included binary, use an **empty scratch project** and run
`swarmd seed /work 4` followed by `swarmd hammer /work 16 8 4 mixed`
in one shell. The seed command overwrites four files under `src/`.

Check progress where the daemon runs. Use `swarmd status` on the host,
`docker compose exec daemon swarmd status` for a sidecar or
`docker compose exec agents swarmd status` for the shared container.
Each container keeps its own counters in `/run/swarmd/`. Removing the
container clears those counters.

Exit the shells, then run `docker compose down`. For the host layout,
stop the host daemon with Ctrl-C. Both let swarmd merge what was saved
before it exits. Don't use `docker kill` while agents work.
