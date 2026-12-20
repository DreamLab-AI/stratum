# Quick start

Five small containers on one machine (`node`, `signer`, `gate`, `pod` and `proxy`), and a sixth (`runner`) on a second, rootless Docker daemon that exists only to run members' jobs. Everything is driven from a terminal, so it works over SSH on a headless host. You need Linux with cgroup v2 and systemd, Docker with Compose (rootless, under a dedicated user), `git`, `jq`, [`age`](https://age-encryption.org) 1.3 or later, and root once, to prepare the host. The steps below were run from a fresh clone on a real host, start to finish; the captures are from that run, with identifiers shortened. Nothing here opens a port to the network: `node` and `gate` answer on the host's loopback address only, `pod` and `proxy` sit on internal networks only, and `signer` and `runner` have no network at all.

**1. Prepare the host.** Root creates the tenant daemon user, its rootless daemon and two socket directories (the bridges) that join the two daemons. The script checks before it changes anything, shows a dry run, and can undo what it created. It reads its settings from the environment: copy [deploy/examples/host.env.example](../../deploy/examples/host.env.example) and fill it in. It always needs Docker's rootless extras archive and a static `slirp4netns`, each with its published SHA-256, even where the tenant daemon is already installed, because it verifies the installed files against them ([deploy/host/README.md](../../deploy/host/README.md)).

```sh
git clone https://github.com/DreamLab-AI/stratum && cd stratum
cp deploy/examples/host.env.example ~/stratum-host.env      # then edit it
set -a; . ~/stratum-host.env; set +a
sudo -E deploy/host/stratum-host.sh check
sudo -E deploy/host/stratum-host.sh prepare --dry-run
sudo -E deploy/host/stratum-host.sh prepare
sudo -E deploy/host/stratum-host.sh check                   # every item passes
```

<p align="center"><img src="../../assets/setup/01-host.svg" alt="Terminal: the host check after preparation. Items 0 to 6 pass: users, cgroup v2, subordinate ranges, lingering, the rootless tenant daemon and the bridge directories." width="820"></p>

**2. Start the node.** The Compose file needs the two bridge paths, which are `<bridge-parent>/<project>/runner` and `<bridge-parent>/<project>/lease`. Keep them in an env file outside the repository, starting from [deploy/examples/node.env.example](../../deploy/examples/node.env.example); every `docker compose -f deploy/compose.yml` command below needs `--env-file` with it, so set an alias. The first build takes a few minutes.

```sh
cp deploy/examples/node.env.example ~/stratum-node.env      # then edit it
alias dc='docker compose -f deploy/compose.yml --env-file ~/stratum-node.env'
dc up -d --build
```

A second node on a host that already runs one needs its own project name and ports: the example file has the three lines, and host preparation must be run for the same project name. The client then needs `STRATUM_URL` and `STRATUM_CONNECT` set to those ports.

**3. Get the client.** It is in the image; copy it onto your path.

```sh
mkdir -p ~/.local/bin
dc cp node:/usr/local/bin/stratum ~/.local/bin/stratum
export PATH="$HOME/.local/bin:$PATH"
```

**4. Choose the administrator key.** This key will own the node. Either generate one:

```sh
mkdir -p -m 700 ~/.config/stratum
stratum key generate --out ~/.config/stratum/operator.nsec
```

or use a Nostr key you already hold, by putting its `nsec1…` line in that file yourself (`chmod 600` it; paste it into an editor, not onto a command line). Then:

```sh
export STRATUM_KEY_FILE=~/.config/stratum/operator.nsec
```

**5. Claim the node.** A fresh node writes a one-time token and prints its own identity. Fetch both, then claim:

```sh
(umask 077; dc cp node:/var/lib/stratum/state/bootstrap-token ~/.config/stratum/bootstrap-token)
NODE=$(dc logs node | grep -o 'did:nostr:[0-9a-f]\{64\}' | head -1)
echo "$NODE"

stratum setup --token-file ~/.config/stratum/bootstrap-token --expect-node "$NODE" --set node.name=my-node
```


<p align="center"><img src="../../assets/setup/02-claim.svg" alt="Terminal: the five services up, the node reporting unconfigured, then stratum setup showing the configuration change and the claim body, asking for confirmation and binding the administrator." width="820"></p>

`setup` shows the configuration change and the claim it is about to sign, and asks you to confirm before sending. (In a script, where there is no terminal to ask on, add `--yes`.) The token is now spent, so remove your copy: `rm ~/.config/stratum/bootstrap-token`.

**6. Name the node.** Pods are addressed under one canonical name, fixed when the first member joins. Every member request is signed for this name and carries it in `Host`, whether it arrives on loopback or through the public origin, so choose the name you intend to serve from. Set it, then restart the node so the pod server starts:

```sh
stratum config apply --set "node.canonical_origin=https://stratum.example"
dc restart node
```

`config apply` shows the change and asks before applying.

Until the name is served publicly, members reach the node on its host with `--connect 127.0.0.1:7461`. To serve it, run a tunnel connector on the host that points the public name at the gate's loopback listener (`http://127.0.0.1:7461`) and leaves the `Host` header as the public name; the node opens no inbound port. Members then need only `--origin https://stratum.example`, and the client opens TLS 1.3 to that name. The details and the checks to run afterwards are in [the client reference](../crates/stratum-node-cli.md#public-origin) and [its contract](../expectations/public-origin.md). A tunnel connector has been run on a host ([public-origin record](../evidence/public-origin/host-run.md)).

**7. Start the runner.** It runs on the tenant daemon, as the tenant daemon user, and needs the node's identity. Build its image and the report application's, and save both where the tenant daemon user can read them:

```sh
docker build -f deploy/Dockerfile --target runner -t stratum-runner:0.1.0-alpha.31 .
docker build -f deploy/Dockerfile --target report -t stratum-report:0.1.0-alpha.31 .
docker save -o <archives>/images.tar stratum-runner:0.1.0-alpha.31 stratum-report:0.1.0-alpha.31
cp deploy/tenant-compose.yml deploy/examples/tenant.env.example <archives>/
```

Then, as the tenant daemon user (with `DOCKER_HOST` pointing at that user's own daemon), load them, fill in the env file and start the runner:

```sh
docker load -i <archives>/images.tar
cp <archives>/tenant-compose.yml <archives>/tenant.env.example . && mv tenant.env.example tenant.env   # then edit it
docker compose -f tenant-compose.yml --env-file tenant.env up -d
docker image inspect --format '{{.Id}}' stratum-report:0.1.0-alpha.31    # keep this for step 10
```

Until the runner answers, the node reports `degraded`: that is expected. Now, back as the node's administrator, check:

```sh
stratum status
```

<p align="center"><img src="../../assets/setup/03-ready.svg" alt="Terminal: stratum status reporting ready, and the readiness document showing the pod server, proxy, runner and signer each reachable." width="820"></p>

**8. Set up backups.** A backup encrypts pod archives to the node's `backup.age_recipients` and the v2 keystore inside `stratum-signer` to the signer's own post-quantum [`age`](https://age-encryption.org) recipients (`age` 1.3 or later); a backup is refused until both are configured.

```sh
age-keygen -pq -o ~/.config/stratum/backup-identity.txt
RECIPIENT=$(age-keygen -y ~/.config/stratum/backup-identity.txt)
dc --profile signer-recipients run --rm signer-recipients \
  recipients --keys /keys set "$RECIPIENT"
stratum config apply --set "backup.age_recipients=$RECIPIENT"
stratum backup
```

Move `backup-identity.txt` off this machine: it is what decrypts the keystore and pod archive in every backup.

**9. Admit a tenant.** A tenant is any Nostr key you invite. Here it is a second key on the same machine:

```sh
stratum key generate --out ~/.config/stratum/tenant.nsec
TENANT=$(stratum --key-file ~/.config/stratum/tenant.nsec key show | grep -o 'did:nostr:[0-9a-f]\{64\}')
stratum invite create "$TENANT"          # prints the invitation
```

The tenant joins through the gate, reads the node's admission notice, and gets a pod only they can read and write:

```sh
export STRATUM_ORIGIN=https://stratum.example STRATUM_CONNECT=127.0.0.1:7461
stratum --key-file ~/.config/stratum/tenant.nsec join --invitation <invitation> --node "$NODE"
echo "hello from my pod" > hello.txt
stratum --key-file ~/.config/stratum/tenant.nsec pod put notes/hello.txt ./hello.txt
stratum --key-file ~/.config/stratum/tenant.nsec pod ls
stratum --key-file ~/.config/stratum/tenant.nsec export -o my-pod.tar
```


<p align="center"><img src="../../assets/setup/04-tenant.svg" alt="Terminal: the administrator invites a key; the tenant reads the admission notice, joins, writes a file to their pod, lists it and exports the pod." width="820"></p>

`stratum member list` shows who is admitted. From now on `stratum backup` also archives every pod.

**10. Run an application.** The repository ships one, `stratum-report`, which lists a container in the member's pod and writes a digest of the listing back. Step 7 built it and loaded it into the tenant daemon. An application is approved by image ID, so put the ID step 7 printed into its manifest, then approve it as the administrator:

```sh
jq --arg id <image ID> '.image_id = $id' crates/stratum-report/manifests/report.json > report.manifest.json
stratum application add report.manifest.json     # prints the application's ID
```

The tenant installs it, which shows the two access-control documents it will write to their own pod and asks before writing them, then runs it:

```sh
alias me='stratum --key-file ~/.config/stratum/tenant.nsec'
me pod put reports-input/data.txt ./hello.txt
me app install <application>                     # prints the installation's ID
me app run <installation> --period 1
me app jobs <installation>
me pod get reports/<installation>-1.json
```

<p align="center"><img src="../../assets/setup/05-app.svg" alt="Terminal: the administrator approves stratum-report by image ID; the tenant installs it, consents to two access-control documents, runs it, and reads the result the job wrote to their pod." width="820"></p>

`me app withdraw <installation>` stops any running job, destroys the application's key and removes its access.

**From here.** `stratum config show`, `stratum config preview --set path=value` and `stratum config apply --set path=value` change the configuration; `stratum audit checkpoint` shows the head of the audit log. [deploy/README.md](../../deploy/README.md) covers restore, upgrades and the start order, and the client's [README](../../crates/stratum-node-cli/README.md) lists every command.

<details>
<summary>The setup page, from a headless host</summary>

<img src="../../assets/screenshots/setup-page-fresh-node.png" alt="Setup page showing the node identity and configuration fields before claim" width="720">

The node also serves a read-only setup page that describes every field and prints the commands to run. It is on loopback, so from another machine forward the port over SSH and open <code>http://127.0.0.1:7460/setup</code> locally:

```sh
ssh -L 7460:127.0.0.1:7460 you@the-host
```

It never handles a key, and nothing in the quick start needs it.
</details>

<details>
<summary>Starting again, or running from source</summary>

To throw the node away, including its identity and state:

```sh
dc down -v
```

The tenant project is stopped the same way with its own file, and `stratum-host.sh undo` removes what host preparation created.

Without a container (Rust 1.89 or later):

```sh
cargo build --release
mkdir -p -m 700 ./keys ./secrets ./run
./target/release/stratum-signer serve \
  --keys ./keys \
  --secrets ./secrets \
  --admin-socket ./run/signer-admin.sock \
  --app-socket ./run/signer-app.sock &
./target/release/stratumd serve \
  --state-dir ./state \
  --signer-admin-socket ./run/signer-admin.sock \
  --listen 127.0.0.1:7460
```

The bootstrap token is then at `./state/bootstrap-token` and the client at `./target/release/stratum`. Started this way there is no gate, pod server, proxy or runner: it is enough to claim and configure a node, not to admit members.
</details>
