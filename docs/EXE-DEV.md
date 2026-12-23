# One exe.dev VM, one folder

Use an existing VM with a [persistent disk](https://exe.dev/docs/serverful.md).
Run swarmd and all agents directly on that VM. They share one folder and
swarmd can see their processes. Only SSH needs to reach the VM.

## Pick the VM

Run these commands on your laptop. Paste the full `ssh_dest` value from
[the VM list](https://exe.dev/docs/api.md) at the prompt.

```sh
ssh exe.dev ls --json
printf 'SSH destination? '
read -r VM
ssh "$VM" 'uname -m && systemctl show --property=Version --value'
```

Use a Linux VM with systemd and sudo. The kernel must let root use fanotify
permission events. Prefer btrfs. Tests on ext4 are more limited.

## Set up once

These examples use two paths relative to the VM login folder.
Put your project in `work` and a trusted swarmd source tree in `swarmd`.
Use an existing checkout or [transfer files over SSH](https://exe.dev/docs/customization.md).
Keep a backup of the project. Finish setup before launching any agents.

Place a release build for the VM's Linux architecture at
`swarmd/target/release/swarmd`. See [Get started](../README.md#get-started)
for the build step. Then run this from the laptop.

```sh
ssh -t "$VM" 'bash swarmd/deploy/exe-dev-setup.sh work'
```

The script installs the binary and systemd unit, reloads systemd and runs
`doctor` in the project. It leaves the watch stopped on a fresh install.
If a check fails, fix it before continuing. The installed files stay in place.

## Start and check

```sh
ssh -t "$VM" 'swarmd on work'
ssh "$VM" 'swarmd status'
ssh "$VM" 'swarmd status --json'
```

Check that the project is running before the first edit. If it is missing,
check `ssh "$VM" 'cd work && sudo swarmd doctor'` and the log below.
The watch runs under systemd and survives an SSH disconnect.

## Run agents and watch

Open a laptop terminal for each agent. Set `VM` in each shell as above.
For example, if both tools are installed and signed in on the VM, run one
of these commands in each terminal.

```sh
ssh -t "$VM" 'cd work && exec codex'
ssh -t "$VM" 'cd work && exec claude'
```

Run agents as your regular account. Use tmux on the VM if they need to
keep working after you disconnect. In another terminal, follow the log.

```sh
ssh -t "$VM" 'swarmd log -f work'
```

Ctrl-C ends the live log. Use `swarmd log work` on the VM for recent
entries. Resolve any conflict markers and run the project's tests.

## Stop the watch

Let the agents finish first. Then run these from the laptop. swarmd merges
what was saved before it stops, and warns you if agents are still at work.

```sh
ssh -t "$VM" 'swarmd off work'
ssh "$VM" 'swarmd status'
```

Check that the project is no longer active. The VM and files remain.
Future saves can overwrite each other until you run `on` again.
