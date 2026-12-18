# Memory grants: reading a member's memory from a federated node

For a separate, jointly editable notebook, see [team memory](team-memory.md).

A member can let one principal on a trusted peer node read chosen namespaces of their memory. The principal asks from their own node; the request and its answer travel as federation messages; the granting node checks every request against the grant before it reads anything, and reads only through a read-only socket. What it promises, and how each promise is checked: [the contract](../expectations/step-4e.md). Built and run on two hosts ([record](../evidence/step-4/step-4e-two-host-run.md)); the limits of that run are in the roadmap.

**Pre-release.** The two federation message kinds, **24510** (request) and **24511** (answer), are provisional (the step was ticked with them so) and may change in a later release. Nodes on different numbers cannot talk.

## What a grant is, and what it is not

- **Read only.** A grant allows `search` and `retrieve` in the namespaces it names, and nothing else: no write, no list, no other namespace.
- **One principal, one peer.** The grantee is a key. Every request must carry that key's own signature, made for the granting node, so the peer node cannot ask in the grantee's name without the key. If the peer node holds the grantee's key, it *is* the grantee: no check can tell them apart.
- **Answers rest briefly on the asking node.** An answer waits in plaintext in the asking node's database until the grantee reads it, or unread for about ten minutes (at most eleven: it is hidden at ten and deleted by the node's memory prune, which runs every minute whether or not federation TLS is configured), and that node's operator can read it there. It is shown once, then deleted (with SQLite's `secure_delete`; older page images can remain in the write-ahead log until it is checkpointed).
- **Small answers.** One message each way. A search returns at most 10 entries of at most 300 characters; a retrieve at most about 3,000 bytes of a value, cut, with its stored length. Everything is fitted to 4,096 bytes as it sits in the message.
- **At most 90 days, at most 32 live grants.** A new grant to the same peer and grantee replaces the old one.
- **Revocation stops the next request.** An answer already sent is not recalled. Withdrawing the peer, or archiving or removing the member, revokes their grants for good; suspending the member pauses them.
- **Tenant memory only.** A shared corpus is never granted (decision D16).

## For the administrator: switching it on

Each node needs four things.

1. **Federation with the peer, both ways, for both kinds.** On each node, trust the other with kinds 24510 and 24511 in both directions. `--kind` replaces the default list, so repeat any kind already allowed, such as 14:

   ```sh
   stratum federation peer add did:nostr:<other node hex> --relay wss://relay.stratum.example \
       --directions both --kind 14 --kind 24510 --kind 24511 --yes
   stratum config apply --set federation.egress_enabled=true --yes
   ```

   Removing either memory kind, or narrowing the direction, revokes every grant that names the peer, and adding them back revives none.

2. **A distinct canonical origin** (`node.canonical_origin`) on each node. A grantee's request is signed for the granting node's origin.

3. **Clocks within a minute.** A request older or newer than 60 seconds on arrival answers `stale`. Run time synchronisation on both hosts.

4. **On the granting node: grant sockets for the controller.** For each member who may grant:

   - First make the member's directory in the shared memory directory the runner mounts (the one set as `STRATUM_WORKSPACE_MEMORY_DIR`). As root on the host, naming the user that will run the member's memory server (the runner has no mount of that directory and cannot make it; without it the member's workspace attach is refused with "the node's shared memory has no directory for you"):

     ```sh
     stratum-host.sh member-dirs --tenant-user <tenant user> \
         --memory-dir <memory dir> --memory-user <memory server user> --member <member hex>
     ```

     (`stratum-instance <instance> host member-dirs --memory-user <user> --member <member hex>` takes the rest from the instance file.) It makes `<memory dir>/<member hex>`, owned by that user, with the tenant-mapped group and mode 0750, so the server can bind its socket there and the workspace can traverse it; `stratum-host.sh check --memory-dir <memory dir> --member <member hex>` confirms it. Until the server below is running, the member's workspace attaches with memory shown as unavailable; once it is, it shows connected.

   - Run their memory server with a second, read-only socket, in a directory tree of its own:

     ```sh
     stratum-memory --socket /var/lib/stratum-memory/<member hex>/memory.sock \
         --grant-socket /srv/stratum-mg/<member hex>/memory-grant.sock \
         --pg-db <database> --pg-user <user> --pg-password-file <file>
     ```

     The whole grant socket path must fit a Unix socket address (107 bytes): the member's key takes 64 of them and the file name 18, so keep the directory to 24 bytes, as for the controller below. The grant socket must not be in the directory of `--socket` or below it: the runner mounts that directory into the member's workspace, and the server refuses to start otherwise. It refuses too on a shared `agentbox` corpus unless `--own-database` states that the database is the member's own. `--grant-socket-mode` defaults to `600`; the controller (user `65532` in `deploy/compose.yml`) must be able to connect, so run the server as that user or give the socket a group both share.

   - Start the controller with `--memory-grant-dir <dir>`, where `<dir>/<member hex>/memory-grant.sock` is each member's grant socket. The directory path must be at most 24 bytes long (a Unix socket address holds 107 bytes), such as `/run/stratum-mg`. `deploy/compose.yml` mounts no grant directory: add a read-only bind of `/srv/stratum-mg` to `/run/stratum-mg` on the `node` service, beside the federation override's `--federation-ca-file`. Never mount it into a workspace.

     Adding the flag means setting the node's `command` in your own override file, and Compose replaces a `command` list rather than appending to it, so the file carries a full copy of the node's command. Copy it from the release's `compose.yml` and `compose.federation.yml` of the release you run, and keep `--listen node-admin-listener:7460`: that alias is on the one network that carries the published port, while an older copy's `--listen 0.0.0.0:7460` binds every network the node joins, the pod server's included. Edit a copy in the new release's `deploy/` directory and switch the instance file to it in the same edit as `STRATUM_RELEASE_DIR`, not the live file (see "Unreleased" in `deploy/README.md`). `stratum-instance` refuses to start the node when the copy keeps `0.0.0.0`. Do not set the node's `networks` in this file (the alias would be lost); if you must, keep the `node-admin-listener` alias on the same network the release files give it.

   Without `--memory-grant-dir`, members cannot grant (403 "memory grants are not enabled on this node"); a grant made before a restart without the flag answers `unavailable` and nothing is read.

The asking node needs no grant directory: its controller only carries requests and keeps answers.

**What the administrator sees.** Every grant, revocation, read and refusal is in the hash-chained audit log in `stratum.db` (no client command lists it yet) (`memory_grant.created`, `memory_grant.revoked`, `memory_grant.read`, `memory_grant.refused` with a reason), without the query, key or any content. A request refused before any grant is identified (the node cannot answer, or the envelope, signature, freshness or binding fails, or no live grant names its signer) is not recorded one by one: each peer has at most one `memory_grant.refused` record of them a minute, naming the peer, the reasons and their counts (`counts`, `count`, `since`), and nothing the request supplied; their answers write no `federation.message_queued` record. Memory messages appear in `stratum federation messages` with empty content.

## For a member: granting

Through your node's gate, with your own key (`--origin`, `--connect` and `--key-file` as for every tenant command):

```sh
stratum memory grant create --origin https://node-a.stratum.example \
    --peer did:nostr:<peer node hex> --grantee did:nostr:<principal hex> \
    --namespace project-notes --expires-in 30d
```

It says what a grant cannot promise, asks, and prints the grant and the command the grantee runs, with your node's DID and origin and your DID. `--yes` grants without asking; to retry after a lost response, pass the printed `--operation-id` and `--expires-at`. `stratum memory grant list` shows your grants; `stratum memory grant revoke <grant id>` revokes one. A suspended member cannot revoke through the gate; their grants answer nothing until they are resumed.

## For the grantee: asking

On your own node, as one of its active members, with the key the grant names:

```sh
stratum memory remote search "release plan" --origin https://node-b.stratum.example \
    --peer did:nostr:<granting node hex> --grantor did:nostr:<grantor hex> \
    --grantor-origin https://node-a.stratum.example --namespace project-notes
stratum memory remote retrieve plan ...the same flags...
```

It waits up to `--wait-secs` (default 30, at most 120) and prints the answer. With `--wait-secs 0` it prints the request's identifier; `stratum memory remote show <id>` reads the answer within two minutes of sending. Exit codes: 0 answered, 53 refused (no live grant, wrong key, grantor not active or namespace not granted: the granting node does not say which), 54 stale (clocks), 55 busy (over 30 requests a minute on the grant), 56 unavailable (the memory could not be read), 57 no answer within two minutes, 8 the wait ended first.

## A run on two nodes

Contract cases MG31 to MG37 need two real nodes and a relay. All have been run: MG35 at `0.1.0-alpha.19`, the rest at `0.1.0-alpha.12` ([record](../evidence/step-4/step-4e-two-host-run.md)). Node A grants, node B asks.

**Setup.** On both: the federation override (`deploy/compose.federation.yml`, `STRATUM_FEDERATION_CA_FILE`), distinct canonical origins (`https://node-a.stratum.example`, `https://node-b.stratum.example`), synchronised clocks, peers added both ways with kinds 14, 24510 and 24511, and `federation.egress_enabled = true`. On A: member **A** active, their memory server running with `--grant-socket` as above with entries in `project-notes` and in `private`, and the controller started with `--memory-grant-dir /run/stratum-mg` and that directory mounted. On B: member **G** active (the grantee) and a second active member **T**. Record each node's DID (`stratum status`).

1. **MG31.** A: `stratum memory grant create --peer <B> --grantee <G> --namespace project-notes --expires-in 1d --yes`. G on B: `stratum memory remote search <word in project-notes> --peer <A node> --grantor <A> --grantor-origin https://node-a.stratum.example --namespace project-notes` prints A's snippets, exit 0. The same with `--namespace private` exits 53.
2. **MG32.** A: `stratum memory grant revoke <grant id> --yes`. G: the search exits 53. A grants again; G's search exits 0.
3. **MG33.** Administrator of A: `stratum member suspend <A> --yes`; G's search exits 53. `stratum member resume <A> --yes`; it exits 0. `stratum federation peer withdraw <B> --yes`; G's search gets no answer (57 or 8). Add B again with the same kinds; G's search still exits 53 until A grants again.
4. **MG34.** G: search with `--wait-secs 0` and note the identifier. Stop B's controller as soon as B's administrator sees the request `published` in `stratum federation messages` (stopped earlier, the request leaves after the restart and is answered `stale` instead). An answer usually returns within a second, so to make room pause A's controller (`docker pause`) before G asks and release it once B is stopped, within the minute. Start it after two minutes and before ten: after ten, the prune that runs at start-up deletes the pending row and `show` answers 404 (exit 13). `stratum memory remote show <id>` reports `expired` (57); B's log shows the answer arrived and was dropped, and A's `stratum federation messages` shows it published late.
5. **MG35.** Set B's clock 90 seconds ahead (time synchronisation off); G's search exits 54. Correct it; exit 0.
6. **MG36.** Time 20 searches by G with the default wait and record the distribution. No figure is assumed.
7. **MG37.** T on B runs G's search with T's own key: exit 53. On A, the `audit` table of the state directory's `stratum.db`, opened read-only (the client has no command that lists audit records), holds a `memory_grant.refused` record whose `reason` includes `grant` for it (an aggregated record for B: it names no grantor or grantee, and counts within a minute share one record) and no `memory_grant.read`.

Record the run under `docs/evidence/` and mark each case in the contract.
