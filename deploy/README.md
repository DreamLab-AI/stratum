# Running the Step 1 node in a container

One container, reachable only from the host it runs on. There is no TLS and no remote access in this step.

## Start

From the repository root:

```sh
docker compose -f deploy/compose.yml up -d --build
docker compose -f deploy/compose.yml logs node    # prints the node DID
```

The image is built from this repository plus crates.io: the two libraries are pinned by checksum in `deploy/Cargo.lock`, and the `stratum` client is installed from crates.io and checked against `deploy/stratum-node-cli.sha256`. Both base images are pinned by digest.

## Claim the node

The client runs on the host and talks to `http://127.0.0.1:7460`. Install it with `cargo install stratum-node-cli --version 0.1.0-alpha.1 --locked`, or copy it out of the image:

```sh
docker compose -f deploy/compose.yml cp node:/usr/local/bin/stratum ./stratum
```

The one-time bootstrap token is inside the volume. Copy it out, keep it private, and claim the node with the DID from the log:

```sh
umask 077
docker compose -f deploy/compose.yml cp node:/var/lib/stratum/state/bootstrap-token ./bootstrap-token
stratum key generate --out ./operator.nsec
stratum --key-file ./operator.nsec setup --token-file ./bootstrap-token --expect-node did:nostr:<node>
```

The setup page is at <http://127.0.0.1:7460/setup>.

## Back up

Backups encrypt the node key to post-quantum `age` recipients, so one must be configured first. `age` 1.3 or later creates them:

```sh
age-keygen -pq -o age-identity.txt
stratum --key-file ./operator.nsec config apply \
  --set "backup.age_recipients=$(age-keygen -y age-identity.txt)"
stratum --key-file ./operator.nsec backup
```

Keep `age-identity.txt` somewhere other than this host. Backups are written inside the state volume; copy them off it.

## Restore

Restore is offline: it runs in a one-off container with no network, into an empty directory.

```sh
docker run --rm --network none \
  -v stratum_state:/var/lib/stratum:ro -v "$PWD/restore:/work" \
  stratum-node:0.1.0-alpha.1 restore \
  --from /var/lib/stratum/backups/<backup directory> \
  --state-dir /work/state --identity-file /work/identity \
  --expect-node-did did:nostr:<node>
```

Run `verify-restore` with the same mounts before serving the restored state. The identity file and the destination must belong to the user the container runs as; under rootless Docker, add `--user 0:0` so that is your own user.
