# Step 3b-1 review fixes: `deploy/` and `stratum-e2e` (S25 check, S26, S27, S28, S29 e2e half, S33, S37 e2e parts)

Date: 4 December 2026. Scope: `deploy/` (not `deploy/host/`, not `deploy/Cargo.lock`) and `crates/stratum-e2e`, in the primary checkout. Nothing is staged or committed. The findings are in [step-3b1-code-review.md](../../expectations/step-3b1-code-review.md), and the contract is [step-3b.md](../../expectations/step-3b.md), revision 1 (3b-1 parts).

Docker cannot be run here. Every Compose and Dockerfile change is checked by the repaired Compose test (E3b.33, below) and by reading. None has been built or started.

## Read first: what changed that other crates see

- **New image target `signer` (S26).** `deploy/Dockerfile` gains a fourth runtime stage, `signer`, tagged `stratum-signer:0.1.0-alpha.3`.
  - It holds `stratum-signer` alone and the mount points of its three volumes (`/keys`, `/run/signer-admin`, `/run/signer-app`), each empty, owned by 65532 and mode `0700`.
  - It declares no `VOLUME`.
  - The `signer` and `signer-recipients` services now build it. `node`, `restore`, `purge` and `keymove` stay on the node image. Each of those four mounts `state` at `/var/lib/stratum`, over the `VOLUME` the node image declares.
  - The host trial and any release script that lists images now has four images to build, not three. I did not check `deploy/host/`, which is not mine, for image names.
- **The gate's proxy listener is bound through a network alias (adapting to the gate engineer's report).**
  - `--proxy-listen gate-proxy-listener:7462` replaces `0.0.0.0:7462`.
  - The gate's `networks:` is now a mapping, so it can carry `aliases: [gate-proxy-listener]` on `proxy-gate` alone.
  - The host trial should confirm with `ss -ltn` inside the gate that 7462 is bound only on the `proxy-gate` address.
- **Restore takes both identity files (adapting to the controller's in-progress `stratumd restore`).**
  - The e2e restore helper now passes `--signer-identity-file`.
  - The Compose `restore` service passes `--signer-identity-file /restore/signer-identity`, and its comment lists the file.
  - The README's restore layout and commands require it.
  - The Compose test checks both flags (`e3b_33_check_refuses_restore_without_signer_identity`).
- **New dev-dependency `yaml-rust2 = "=0.13.2"`, `default-features = false`, in the unpublished `stratum-e2e` only (S33).**
  - It is declared in the crate's own manifest, not the workspace table.
  - The root `Cargo.lock` gains `yaml-rust2 0.13.2` and `arraydeque 0.5.1`. Its other dependency, `hashlink`, was already locked.
  - Why this crate: it is pure Rust and maintained, and its MSRV is 1.85, within the workspace's 1.89. `serde_yaml` is archived, and `serde_yml` has an advisory history.
- **E3b.9's Step 3a gate is built from history.** The test runs `git archive` and `git rev-parse` (both read-only) on this repository, then `cargo build --locked` in cargo's per-target temporary directory.
  - On a cold run (no unpacked source, no target directory) the helper unpacked and built the gate, and the whole test took 14 s on this 56-core host. Later runs reuse the build.
  - `STRATUM_TEST_STEP3A_GATE` may name a prebuilt Step 3a gate instead.
  - A checkout without history (a shallow clone, a crate tarball) fails this one test with a message saying why.
- **E3b.11a is now two tests.**
  - `e3b_11a_rate_limits_hold_under_short_scaled_load` runs in the default suite: two phases of 15 s each.
  - `e3b_11a_rate_limits_hold_for_the_specified_200_s` is `#[ignore]`d and must be run with `--ignored`: two phases of 200 s each.
- **The E3b.33 Compose test moved** from `step3b1.rs` to a new module, `compose.rs`, and is renamed `e3b_33_compose_networks_mounts_and_identity_match_contract`.
- **No change to any other crate.** No `unsafe`.

## Outcome

| Finding | Verdict | Test (fails before, passes after) | Mutation or evidence |
|---|---|---|---|
| S25 | Lead's (lockfile refreshed at release). Checked: nothing else in `deploy/` pins alpha.2 | — | `grep -rn 'alpha\.2' deploy/` outside `Cargo.lock`: no match |
| S26 | Confirmed, **fixed** (own image stage) | `compose::e3b_33_compose_networks_mounts_and_identity_match_contract` | Before: "signer: image stage node declares VOLUME /var/lib/stratum, which the service does not mount", and the same for `signer-recipients`. Kept as `e3b_33_check_refuses_signer_on_node_image` |
| S27 | Confirmed by reading. **Fixed where Compose can express it**; the rest is documented, and one item needs the lead | `compose::e3b_33_check_refuses_depends_on` pins the decision | The Step 1 and Step 2 upgrade procedures skipped `keymove`. Compose cannot order a profile-gated service, and the signer has no probe for a health check |
| S28 | Confirmed, **fixed** | `step3b1::e3b_11a_rate_limits_hold_under_short_scaled_load`; `step3b1::e3b_11a_rate_limits_hold_for_the_specified_200_s` (ignored, run once) | Mutation M1: every scaled limit raised to 1,000. Fails with "principal 0: no 401 from the pod server … ok: 168, limited: 0, pod_401: 603" |
| S29 (e2e half) | Confirmed, **fixed** | `step3b1::e3b_9_step3a_gate_as_built_refuses_app_key_not_member_and_keeps_serving_members` | Mutation M2: the current gate given as the "Step 3a gate". Fails with "the Step 3a gate must refuse --proxy-listen; it kept running" |
| S33 | Confirmed (reproduced), **fixed** | The compose module: the main test and ten refusal cases | Before: the old indentation test **passed** with a long-form `keys` mount added to `node`. Now `e3b_33_check_refuses_long_form_keys_mount_on_node` refuses it |
| S37 (e2e parts) | Confirmed, **fixed** | `step3b1::e3b_8a_direct_signing_app_key_grants_and_gate_confinement` | Mutation M3: an extra file in `reports/` fails the listing assertion. Mutation M4: a `profile.acl` granting the key fails with "profile.acl names the application key" |

## Per finding

### S25: deploy lockfile at alpha.2. LEAD'S; CHECKED

- **Not touched**, as instructed. `deploy/refresh-lock.sh` regenerates `deploy/Cargo.lock` and `deploy/stratum-node-cli.sha256` at release.
- **Checked.** `grep -rn 'alpha\.2' deploy/`, excluding `Cargo.lock`, finds nothing.
  - The Dockerfile's `STRATUM_VERSION` is `0.1.0-alpha.3`, and so is every `image:` tag in `compose.yml`.
  - The README names `0.1.0-alpha.1` once, as the Step 1 image to remove after the Step 1 upgrade.
  - `deploy/stratum-node-cli.sha256` is a bare checksum. It names no version, so it cannot be read for one. `refresh-lock.sh` rewrites it together with the lock.

### S26: the signer's anonymous volume. CONFIRMED, FIXED

- **Claim checked.**
  - The node stage ends with `VOLUME ["/var/lib/stratum"]`.
  - `signer` and `signer-recipients` were built from that stage and mount nothing at `/var/lib/stratum`. Docker therefore gives each an anonymous, writable volume there.
  - `read_only: true` does not cover a volume.
- **Choice: a separate image stage, not a tmpfs.**
  - Compose cannot remove a `VOLUME` an image declares. Mounting a tmpfs over it would leave a writable mount the signer has no use for, and a `tmpfs:` key on the service replaces the merged hardening list, so `/tmp` would have to be listed again by hand.
  - Dropping the declaration from the node image would change the Step 1 behaviour that the node image's comments rely on.
  - The new `signer` stage carries only `stratum-signer` and its three mount points, created in the image as empty `0700` directories owned by 65532. A new named volume takes its owner and mode from the image of the first container that mounts it, so first start still needs no `chown`.
  - The signer process also no longer has `stratumd` or `stratum` in its image.
- **`keymove` stays on the node image.** It needs `/var/lib/stratum` as a mount point for `state`, which shadows the `VOLUME`.
- **Test.** The Compose test reads the Dockerfile's stages (`FROM … AS`, `VOLUME`, the global `ARG STRATUM_VERSION`). For every service it requires two things:
  - every path its build stage declares as a `VOLUME` is the target of one of its mounts;
  - its image is `stratum-<target>:<version>`.
- **Failing before.** Against the Compose file before the change (and the new Dockerfile), the main test failed with exactly six lines, for `signer` and `signer-recipients`: the build target, the image, and "image stage node declares VOLUME /var/lib/stratum, which the service does not mount, so Docker adds an anonymous writable volume there". Nothing else in the table differed.
- **Kept as a regression case.** `e3b_33_check_refuses_signer_on_node_image` puts `signer` back on the node image and requires that violation.

### S27: ordering of the controller after `keymove` and a live signer. CONFIRMED BY READING; FIXED WITHIN COMPOSE, REST DOCUMENTED

- **Reproduced by reading.** The README's "Upgrading a Step 2 deployment" and "Upgrading a Step 1 deployment" went straight to starting the new node. Both deployments hold a version 1 `node-key` in `state`, so the Step 3b-1 `stratumd` would refuse to start and restart forever.
- **What Compose can express, and why each is or is not used:**
  - **`depends_on: keymove: condition: service_completed_successfully`.** Not used. `keymove` is profile-gated by the contract ("`signer-recipients` and `keymove`: profile-gated one-offs"). A dependency on a profile-gated service either fails `up` or pulls it into every `up`, and `keymove` must run with the signer stopped.
  - **`depends_on: signer` from `node`.** Not used. It ties the node's lifecycle to the signer's: Compose may stop or restart a dependent together with the service it depends on. E3b.35a's host trial stops the signer and needs the node to stay up and report `degraded`.
    - I believe Compose v2's `stop` takes dependents down with the service, but I could not confirm that here (no Docker).
    - The README, the Compose comment and the test's rustdoc state it as a risk, not a fact.
    - "Needs the lead" item 4 adds a host-trial step that tests it directly.
  - **A health check on the signer.** Not expressible. The signer image is distroless: it has no shell, and `stratum-signer` has no probe subcommand. See "Needs the lead" item 2.
  - **What holds instead.** The controller fails closed on both conditions.
    - It refuses to start with legacy key material in `state`.
    - It exits with `signer unavailable at boot` when `signer-admin.sock` does not answer.
    - `restart: unless-stopped` retries it.
    - Once running, it reports a dead signer through `/readyz` (`stratum status` exits 4).
- **Fix.**
  - The Step 1 and Step 2 upgrade procedures now run `keymove` and `signer-recipients` with the node stopped, then start the signer with the node.
  - The README's "What runs" section has a new passage. It names the two refusals as they appear in `logs node`, says that both fail closed, and says why there is no `depends_on` and no health check.
  - The Compose header comment says the same.
  - The legacy-key wording follows the signer engineer's wider rule (any top-level file that begins as a keystore does) and their new `keymove` refusal of a key stored under another name.
- **Pinned.** The Compose test refuses `depends_on` on any service (`e3b_33_check_refuses_depends_on`), with the reason given at `ALLOWED_KEYS`.

### S28: E3b.11a ran 4 s and 20 s and discarded outcomes. CONFIRMED, FIXED

- **Claim checked.**
  - The positive phase was capped at 120 requests per principal or 4 s, and the negative phase at 220 requests or 20 s.
  - Counters were aggregate.
  - Any status other than 200, 401 and 429 was dropped, and so was a request with no response.
  - A 401 was counted whoever sent it.
- **Repaired test.** `e3b_11a_load(duration)` holds both phases, in one run, as the contract asks. Each phase starts with a fresh pod server whose replay cache holds 1,000 entries and a fresh gate, and the six principals send for the whole duration. Counts are kept **per principal**.
  - **Counted as:**
    - 200: forwarded;
    - 429 with an integer `Retry-After` of at least 1: limited;
    - 401 with an empty body and `WWW-Authenticate: Nostr…`: the pod server's 401.
  - **Unexpected, failing the phase:**
    - every other status;
    - a 429 without a valid `Retry-After`;
    - a 401 from the gate (JSON body);
    - no response at all.
  - **Negative control (limits removed).** For every principal: no 429, nothing unexpected, and at least one pod-server 401. In all, at least 990 requests are forwarded, about the cache's 1,000.
  - **Scaled limits.**
    - For every principal: no 401, nothing unexpected, at least one 429, and at most 2 + 1·T forwarded.
    - For the node: at most 4 + 4·T forwarded, and at least 4·(T − 1) − 4, which shows the load really sits above the node's allowance.
    - T is the measured length of the phase, rounded up to whole seconds.
- **Pacing.** Each principal waits at least 10 ms between requests, so it sends up to 100 a second against a limit of 1.
  - Without a floor, a 200 s phase opens hundreds of thousands of loopback connections. It could then fail on port exhaustion, which is not what it tests.
  - This is how "flat out" is read here. It is stated at `LOAD_GAP`.
- **Default suite.** `e3b_11a_rate_limits_hold_under_short_scaled_load` runs 15 s per phase. Its rustdoc states what it cannot show: that the cache never fills while the limits are in place. A replay entry lives 122 s, so the cache only reaches its steady state after that.
- **Specified length.** `e3b_11a_rate_limits_hold_for_the_specified_200_s` is `#[ignore = "E3b.11a at the contract's length: two 200 s load phases, about seven minutes; run with --ignored"]`.
  - **Run once,** with `--ignored`. Passed in 400.7 s. The counts per principal are (forwarded, 429, pod 401, other):
    - **Negative control, 200.01 s:** (335 0 10663 0) (332 0 10641 0) (333 0 10650 0) (336 0 10658 0) (333 0 10641 0) (330 0 10677 0).
      - That is 1,999 forwarded and about 64,000 pod-server 401s.
      - The cache filled within the first seconds. It admitted about 1,000 more once the first entries expired at 122 s.
    - **Scaled limits, 200.01 s:** (133 17143 0 0) (131 17173 0 0) (154 17102 0 0) (136 17097 0 0) (109 17163 0 0) (140 17126 0 0).
      - That is 803 forwarded against the node's bound of 4 + 4 × 201 = 808. No principal exceeded 2 + 201.
      - No pod-server 401 and no other outcome. Every principal was refused about 17,100 times.
- **Mutation M1.** Every scaled limit set to 1,000, burst 1,000 (the limits in effect removed). The short test fails at the first per-principal check: "scaled limits, principal 0: no 401 from the pod server and no other outcome: PrincipalOutcome { ok: 168, limited: 0, pod_401: 603, unexpected: 0 }". Reverted.

### S29, e2e half: the "Step 3a gate" was the current library. CONFIRMED, FIXED

- **Claim checked.**
  - Step 7 of the E3b.8a test started `stratum_gate::start` (the current library) against a stub directory whose `app_keys` was empty.
  - So it showed only that the current gate refuses an unlisted key. A Step 3a parser that rejected the new field would not have been caught.
  - That step is removed.
- **A real Step 3a gate.**
  - The pinned build is commit `91f966d`. It is the last commit before Step 3b-1 work began, and an ancestor of the 3b-1 gate commit.
  - `git rev-parse 91f966d:crates/stratum-gate` is `33995ed…`. That is byte-for-byte the gate tree at `3fca387`, the Step 3a gate review-fix commit, which is the last change to the gate before 3b-1.
  - The helper (`support/step3a_gate.rs`) checks that tree hash. It then unpacks the commit with `git archive` into cargo's per-target temporary directory and builds `stratum-gate` there, with that commit's own lock file (`--locked`) and its own target directory.
- **New test** `e3b_9_step3a_gate_as_built_refuses_app_key_not_member_and_keeps_serving_members`:
  1. **Proof it predates 3b-1.** Given `--proxy-listen`, the binary must exit unsuccessfully within ten seconds with clap's "unexpected argument '--proxy-listen'". Seen: exit 2.
  2. **Positive control.** A static directory lists the owner as a member and the application key in `app_keys`, in the controller's shape (`pk` and `owner` in lower-case hex). The **current** gate binary, given that directory and the same pod server, forwards the key's signed `GET` on its proxy listener (200, "hello notes"). So the request is valid and the `app_keys` entry is well formed.
  3. **The check itself.** The Step 3a gate, on the same directory and pod server, refuses the key's request 403 `forbidden`, "requester is not an active member". That is Step 3a's `not_member` refusal, read from its source at that commit.
  4. **Earlier refusals unchanged.** A key listed nowhere gets the identical status and body.
  5. **Members still served.** Before and after the refusal, the Step 3a gate serves the member's read, write and container listing.
- **Mutation M2.** `STRATUM_TEST_STEP3A_GATE` pointed at the current gate binary fails at step 1: "the Step 3a gate must refuse --proxy-listen; it kept running". Without step 1, the current gate would still fail step 3, because its member listener answers 403 `app_forbidden`, not `forbidden`, for an application key (asserted in E3b.8a step 6).
- **What it does not show.** The Step 3a gate here is a debug build from the tree, not the image the Step 3a host ran. It is the same source and lock file.

### S33: the Compose test's indentation parser. CONFIRMED, FIXED

- **Reproduced.** The old `parse_compose` was run in a scratch crate against the Compose file with a long-form mount added to `node` (`type: volume`, `source: keys`, `target: /keys`). It **passed**. The parser read only `- name:target` strings at fixed indents, and it checked no `user`, `read_only`, `cap_drop` or `security_opt`.
- **Repaired test.** `compose.rs` parses `deploy/compose.yml` with `yaml-rust2`, which resolves anchors and aliases. Then:
  - **Merge keys.** `resolve_merges` handles `<<` as Compose does: explicit keys win, and in a list of mappings an earlier one wins. Merge keys are YAML 1.1 and the parser leaves them alone, so this is needed. `resolve_merges_follows_merge_key_rules` covers the rule.
  - **Mounts.** Both forms are normalised to (kind, source, target, read-only). That covers short form (`${VAR:-./dir}:/x:ro` included) and long form (`type: volume|bind|tmpfs`), plus service `tmpfs:`. Any other type or mode is a violation.
  - **Networks.** Both the list and the mapping form of `networks:` are read, with `aliases`.
  - **The exact table, every service.**
    - Build context, Dockerfile and target; image tag; restart policy; profile.
    - `network_mode: none` or the exact network set.
    - The exact mount set, `/tmp` included.
    - Ports.
    - Entrypoint for the signer's services.
  - **Process identity** (E3b.4: "Compose test of mounts and process identity"): `user: 65532:65532`, `read_only: true`, `cap_drop: [ALL]`, `security_opt: [no-new-privileges:true]` on every service.
  - **Allowed keys only.** `privileged`, `cap_add`, `pid`, `devices`, `volumes_from`, `environment`, `depends_on` and anything else unlisted are refused.
  - **Top level.** The project name; exactly seven plain named volumes, none external or driver-backed; exactly five networks, of which three are internal and the two edges have masquerading off.
  - **The contract's rules, stated generically over the parsed project:**
    - among long-running services, only the signer mounts `keys` and `signer-app`;
    - `signer-admin` is mounted only by the signer and, read-only, by the node;
    - only the gate is on `proxy-gate`;
    - `--proxy-listen` names the gate's alias on `proxy-gate`, and that alias is the only one in the project.
- **Refusal cases.** Each changes the real file once (and fails if the change does not apply) and requires the violation:
  1. long-form `keys` mount on `node`;
  2. `signer` without `<<: *hardening`;
  3. a `tmpfs:` override on the signer;
  4. the signer on the node image (S26);
  5. a further network in mapping form;
  6. the list form of the gate's networks (read correctly, refused for the lost alias);
  7. `--proxy-listen 0.0.0.0:7462`;
  8. the alias on `gate-edge` too;
  9. `depends_on`.
- **What it cannot show.** Compose's own interpolation and resolved configuration (`docker compose config`, `docker inspect`). The review suggested comparing `docker compose config`; Docker is not available here, and the contract's E3b.33 already puts `docker inspect` in the host trial.

### S37, e2e parts: listing and `profile/` grant. CONFIRMED, FIXED

- **Listing.**
  - The key reads `reports/` through the proxy listener. The children named by `ldp:contains` must be exactly `{out.txt, seed.txt}`.
  - The pod server answers a container read in JSON-LD whatever `Accept` says. A first version asked for Turtle and failed against the real server, showing the JSON-LD body. The parser reads JSON-LD.
  - **Mutation M3.** The fixture writes a third file, `reports/extra.txt`. The test fails with the listing shown. Reverted.
- **No grant to `profile/`.**
  - The owner reads every ACL that could govern `profile/`: the pod root's ACL, `profile.acl` and `profile/card.acl`. Each must be 404, or 200 without the key, in either the `did:nostr:` or the hex form.
  - A `PUT` to `profile/card` signed by the signer for the key is refused 403.
  - The card is not asserted unreadable, as the contract says.
  - **Mutation M4.** The fixture writes a `profile.acl` granting the key Read. The test fails with "profile.acl names the application key". Reverted.
- **The limiter and retry halves of S37** belong to the gate and client engineer (their report).

## Checks

All run with this work's own target directory and the pinned pod server binary (0.5.0-alpha.26), against the other three engineers' trees as they stood at 23:16 UTC.

- **`cargo fmt -p stratum-e2e -- --check`:** clean.
- **`cargo clippy -p stratum-e2e --all-targets --locked -- -D warnings`:** clean. Three new `#[expect]`s carry reasons:
  - `too_many_lines` on `check` (the whole table, rule by rule) and on `parse_service`;
  - `print_stderr` on `e3b_11a_load` (one line of counts per phase, the evidence of a long run).
- **`RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-e2e --no-deps`:** clean.
- **`cargo test -p stratum-e2e --no-fail-fast`:** 42 passed, 4 failed, 1 ignored (the 200 s E3b.11a). Took 128 s.
  - All four failures are "the backup manifest has format version 3; this client reads versions 1 and 2" (4 of 4 failure messages): the controller's new backup format against the client. See "Needs the lead" item 1.
  - The same four failed for the same reason in the earlier full run at 23:01. I have no run of them against the client and controller together at a matching format, so I cannot say how they behave once the client accepts format 3. Every test this work added or changed passes.
- **`cargo test -p stratum-e2e --test e2e -- --ignored e3b_11a_rate_limits_hold_for_the_specified_200_s`:** 1 passed, in 400.7 s. Counts are under S28.
  - That run's binary was compiled before the last clippy-only edits: one `#[expect(clippy::print_stderr)]` attribute and one removed `.clone()` in the E3b.9 test.
  - It was also compiled before the restore-flag and alias additions to the Compose module.
  - None of these touches E3b.11a's logic. The short E3b.11a passed again in the final full run.
- **Compose module:** 12 tests, all pass: the main table test, `resolve_merges_follows_merge_key_rules`, and ten refusal cases (the nine listed under S33 plus the restore identity case).
- **Mutations M1 to M4:** each failed as stated, and each was reverted. The reverted file was compared byte for byte with the copy taken before the mutations.
- **Docker:** not run. The Compose and Dockerfile changes are checked by the Compose test and by reading only.
- **Exit code 37 (`lease_expired`):** the e2e crate does not refer to it (`grep` for `37` and `lease_expired` finds nothing). Nothing to adapt.

## Needs the lead

1. **Backup format 3 against the client (from the controller's S43).** The controller now writes `format_version` 3, and `stratum backup` refuses it: exit 7, "this client reads versions 1 and 2". The client's `check_manifest_content` must accept version 3 (the controller report's "Needs the lead" item 1).
   - Four e2e scenarios take a backup through the client, and all four fail on this one cause: `backup::backup_under_traffic_and_restore_with_pods`, `restore3a::e3a_8_…`, `restore3a::e3a_9_…` and `step3b1::e3b_30_…`.
   - Nothing in the e2e crate can or should work round it.
2. **A signer probe, if a Compose health check is wanted (S27).**
   - A subcommand such as `stratum-signer probe --admin-socket <path>` would make `healthcheck:` expressible in the distroless image. It would connect, ask for the key list and exit 0 or 1. It belongs in the signer crate.
   - Even with it, `depends_on` from the node should stay out, for the stop cascade described under S27.
3. **Member listener reachable from `proxy-gate` (passed on from the gate engineer's item 5; not changed).**
   - `--listen 0.0.0.0:7461` binds the member listener on all three of the gate's networks, `proxy-gate` included.
   - The same alias technique could bind it to a `gate-edge` alias. Whether the published port then still reaches it needs a host trial.
   - I left `--listen` as it is.
4. **For the host trial (nothing here could run Docker):**
   - `docker compose config` parses the file.
   - `docker inspect` on the signer shows exactly `keys`, `signer-admin`, `signer-app` and the `/tmp` tmpfs, and no anonymous volume. The same for `signer-recipients`.
   - Inside the gate, `ss -ltn` shows 7462 bound only on the `proxy-gate` address.
   - `docker compose stop signer` leaves the node running, and `stratum status` exits 4.
   - The premise behind leaving out `depends_on`: in a scratch project, add `depends_on: [signer]` to `node`, run `docker compose stop signer`, and see whether the node stops. If it does not, the decision can be revisited.
   - The four images build.
   - A restore with `restore-input/signer-identity` works.
5. **The root `Cargo.lock` changed** (`yaml-rust2`, `arraydeque`) for the e2e dev-dependency. It is a shared file: anyone running `--locked` before this change is merged in sees it.
6. **Where the pinned Step 3a binary comes from (raised by the gate engineer for S30, and for this S29 half).** I decided it for E3b.9: it is built from history at the pinned commit, with the tree hash checked, and a prebuilt binary can be given instead. If the lead prefers another source, only `support/step3a_gate.rs` changes. The same helper, with another commit and package, could serve S30's Step 3a store check (`b9e1712`).
7. **E3b.9 needs git history.** CI that clones shallowly must fetch commit `91f966d` (or set `STRATUM_TEST_STEP3A_GATE` to a gate built from it). Otherwise that test fails with a message naming the commit.
8. **`deploy/host/` was not checked** for image names. There are now four images (`stratum-signer` is new).
9. **The 3b-1 build report** (`step-3b1-build.md`) still describes E3b.9's compatibility check and E3b.11a as before. It should cite the tests named here, and the 200 s run's result.
10. **S25** stays with the lead: run `deploy/refresh-lock.sh` at release. The new `signer` stage builds from the same `workspace` stage, so it adds nothing to the lock.
