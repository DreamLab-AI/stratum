# Step 4f: `0.1.0-alpha.19` host run, the upgrade, egress and the volume fix (11 December 2026)

One host, rootless Docker with two daemons (a node daemon and a tenant daemon), an upgrade in place from `0.1.0-alpha.18` to `0.1.0-alpha.19`, test members and a stand-in model upstream. One run of each case below, by one person, except where the table says a case was run more than once. This file is the record that the claims in [the deployment guide](../../../deploy/README.md), the [scheduled jobs guide](../../scheduled-jobs.md), the [Step 4f contract](../../expectations/step-4f.md), the [time zones contract](../../expectations/step-4f-zones.md) and the [roadmap](../../design/roadmap.md) point to. Nothing here was run on a rootful Docker host.

The values below are counts, status codes, modes and refusal reasons. The record leaves out host names, user names, addresses, numeric user IDs, host paths, installation, lease, job and period identifiers, backup names, image digests and any value or hash of a value. No secret value was copied from the host's output. Host users are named by role: the runner's user, the node-mapped 65532 (the egress service's host user) and the tenant-mapped 65532 (the jobs' host user).

## Setup

- The images were built on the host from a source export of the release tag. The node's own readiness report gave a build lock hash equal to the hash of the tag's deployment lock (`deploy/Cargo.lock`), which differs from the lock of the commit before the tag, and the latter hash appears nowhere in the output.
- The node and the tenant runner were upgraded from `0.1.0-alpha.18` to `0.1.0-alpha.19` (runner first, then node, as the deployment guide orders it). The node already ran with the egress overlays.
- The probes used a purpose-built test application whose job image was built for the run, a tools image on both daemons, and test members. The model upstream was a **stand-in**, not a model.
- The egress bridge was the one left from the alpha.18 run (owned by the runner's user, mode 0755, default ACL with an entry for the node-mapped 65532 and one for the tenant-mapped 65532, group and other none). The clean-install stage below made it again from the guide's text.
- The egress switch was on only inside the stages that needed it (the consent made before the upgrade, the egress stage and the clean-install stage), and was off again at the end of each.

## How the run was corrected

Probe faults were found and fixed in the scripts, and the runs they spoiled are not counted. The egress stage was run three times; the result table below is taken from the third.

- **Run 1.** The stage stopped before testing anything: the scripts' list of members was not copied into place (the first row reads that the member is not in the list). Nothing was tested. The egress switch was put back off.
- **Run 2.** Two rows failed for the probe's reasons:
  - **The service-write row** (`SJ115-svc-write`). The probe reached the service's view of the bridge through its process directory under `/proc`. The service's process could not be listed that way (`Permission denied`), and the control, the same credentials writing in a lease directory, failed through the same path. The row says so and was correctly **not counted**: a refusal that its own positive control cannot tell from a fault shows nothing. In run 3 the same credentials were applied at the bridge's path on the host, and the control passed.
  - **The server-name row.** The helper that printed audit records cut each at about 160 characters of the record, so the reason field was not printed and the row found no record naming `server_name`. The same run's usage rows already showed `server_name` for both ports. In run 3 the records were printed whole.
- Run 2 did not switch the local resolver on, so it has no SJ118 or private-address rows; its other rows, SJ115, SJ117, SJ116, SJ172 and SJ173, read the same as in run 3.
- The final output of the stage is identical to the third run's output file (compared by checksum).

## Cases

| Case | Result | Observed |
|---|---|---|
| **Backup before** | passed | `stratum backup` exited 0 before anything was stopped, and the node's state volume held one more backup directory than before (4 before, 5 after). |
| **Schema** | passed | The live store was at schema 9 before the upgrade and at schema 10 after it (the controller migrated it at its first start). The node container then ran the `0.1.0-alpha.19` image. |
| **`egress-run` volume, control** | passed | The volume was reset to what alpha.18 made (owner 0:0 as seen inside the node daemon, mode 0755, empty). The **alpha.18** node on it restarted 4 times, did not become ready, and logged `controller socket could not be bound: Permission denied (os error 13)`. The fault is reproduced, so the next row is a test. |
| **`egress-run` volume, upgrade without removing it** | passed | The volume was reset again and the stack was upgraded **without removing the volume**. The `0.1.0-alpha.19` node came up, 0 restarts, with its `egress.sock` in the volume. The volume's root went from 0:0, mode 0755, to owned by 65532, **mode 0755 (unchanged)**: Docker copied the image's owner onto the existing empty volume at its first use. The measured mode is not 0700; see the product finding. |
| **Runner paths** | passed | The runner at alpha.19 ran with the `--workspace-*` arguments the deployment files ship, 0 restarts, and its log held 0 lines of the overlap refusal. |
| **Consent kept** | passed | An installation consented under the alpha.18 terms (8 destinations) before the upgrade. After it, the stored consent row was unchanged (destinations and every hash and version column, compared as digests); the node did not ask for a second consent; the same 8 destinations were in force, and the client's text agreed. |
| **Old client** | passed | An alpha.18 client making a first consent under the version 2 terms against the alpha.19 node exited **67** and wrote nothing (`the node's hash of the egress terms is not the hash of the terms it sent`). |
| **SJ115** | passed | The bridge root was owned by the runner's user, not the service's user, mode 0755 with no group or other write; the default ACL named the node-mapped 65532 and the tenant-mapped 65532, group none. A real job fetched `https://example.org/` through the read-only mount (tunnel 200, HTTP 200, page found). The live lease directory was mode 0770 owned by the runner's user, with both entries; the socket was mode 0660 owned by the service's user, with both users `rw-` after the mask; the job's container had `network_mode: none`, ran as 65532 and mounted the egress directory read-only. |
| **SJ115, the service cannot write the root** | passed, with a stated limit | The real egress service's own credentials, read from its running process (user, group and groups all the node-mapped 65532, no capabilities, `no_new_privs` on), could list the bridge root, but `touch` and `mkdir` there were refused with `Permission denied` and nothing was created. **Positive control:** the same credentials did write (`touch` exit 0) in a lease directory the runner made. **Limit:** the attempt was made from the host with those credentials, not by a command inside the service's container (the image has no shell), and no security module profile was applied. |
| **SJ116** | passed | A real job through the service on `egress-out` fetched `https://example.org/` over a validated TLS session (the service counted 751 bytes up and 5,907 down). Names that resolve to a private, a loopback, a CGNAT and a LAN-class address, and to a public address together with a link-local one, were each refused 403 `address_class`; a control fetch of `example.org` through the same resolver path worked. The private-address half used the local throwaway resolver of the SJ118 row. |
| **SJ117** | passed | A real job opened a tunnel and fetched `https://example.org/` (tunnel 200, HTTP 200, 589 bytes, page found). A host that is not listed, a listed host on another port and an IP literal were each refused (403 `not_listed`). The service's usage rows for the listed host showed 751 bytes up and 5,907 down; the audit trail counted 2 `egress.used` and 5 `egress.refused` records after the stage's job. |
| **Server-name check on plaintext** | passed | An external tunnel that opened with plaintext, not a TLS hello, got 200 and was then closed, on port 443 and on port 80 of the listed host. The service's usage rows for both ports carried reason `server_name`, and the audit trail held an `egress.refused` record with reason `server_name` for each (2 records). A TLS client to the listed name through a tunnel still worked afterwards. |
| **SJ172** | passed | A real TLS handshake through the tunnel to the listed name completed with the page, and its certificate validated against the public roots, so the hello reached the real server and its answer came back. A hello naming a different host (`www.iana.org`) through the same tunnel, as a job of its own, was cut after the 200 (`unexpected end of file`), and the service's own count of `server_name` refusals for the listed destination rose from 1 to 2 for that job alone. **The proof is the real server's answer, not a byte comparison of the forwarded hello.** |
| **SJ173, network half** | passed | From a container on `egress-out`, `169.254.169.254:80`, the bridge's gateway on the two loopback-service ports and on port 22, and the same two ports on slirp4netns's host address were **not reachable**. A public destination on 443 was reachable, and so was slirp4netns's DNS address on port 53 (an observation, not asked of the contract). The **hostile-view half was not run**: it needs a controller that writes a hostile view, which does not exist on the host. |
| **SJ118**, DNS rebinding only | passed | A local throwaway resolver (no outside service) answered one name with a public address, then with a private one. The first tunnel succeeded (200); the second and third were refused (403 `address_class`). The resolver's log shows one public and two private answers for that name. **No firewall rule was tested.** |
| **Clean install of the egress parts, from the guide's text** | passed | See the next section. |
| **SJ211** | **not run** | See the section after next. |
| **SJ170, SJ171, SJ174** | **not run** | The LAN class was not switched on in any run. |

## Clean install of the egress parts, from the guide's text

The test application's installations and applications were withdrawn; the node project was recreated without `compose.egress.yml`, which removed the egress service, the `egress-run` volume and the `egress-out` network; the runner was recreated without the egress overlay; the bridge setting was taken out of both env files and the bridge directory was removed. The node was ready afterwards. Then, with the guide's text only:

- **Bridge.** Made by root for the runner's user at mode **0750** (`stat` showed 750, no group or other write), with the one service entry `r-x` on the root and the **one-line default ACL** the guide gives, which set both mapped 65532 users `rwx` and group none.
- **Volume.** `docker compose -f compose.yml -f compose.egress.yml up -d` made a **new** `egress-run` volume with no ownership change by hand: owned by 65532, **mode 0755**, `egress.sock` in it, the node ready with **0 restarts**. The runner then came up with the egress overlay, 0 restarts.
- **One job.** A real job fetched `https://example.org/` through its tunnel (200, page found); the service counted 751 bytes up and 5,906 down.
- **Egress off again.** The egress switch read false and the limits were put back.

## SJ211: time zones, armed and not run

SJ211 needs a real clock change, so it was **not run**. Two installations were armed, each as a second test member's application with no egress, on a schedule held in an IANA zone, set to run once a year:

| Installation | Zone | Real change | Expected job |
|---|---|---|---|
| SJ202, change forward | America/New_York | 2027-03-14 07:00 UTC | 2027-03-14 07:00 UTC |
| SJ203, change back | Australia/Sydney | 2027-04-03 16:00 UTC | 2027-04-03 15:30 UTC |

**The node's own preview of its next runs matched the instants SJ202 and SJ203 state** (2027-03-14 07:00 UTC for the first; 2027-04-03 15:30 UTC for the second). **A preview is not the case:** it shows what the node computes today for a time that does not exist (or is repeated) in the zone, not that a job runs once, at that instant, across the real change. SJ211 passes only when both installations have run across their changes and a check afterwards finds exactly one succeeded job in each at the expected period. Both are armed with `--missed skip`, so a node restart across a change that makes the run more than 300 seconds late would skip it, and the check would then report a fault, not a pass.

## Probe faults

- **Run 1: the members list was not copied.** The stage stopped before any case (above).
- **Run 2, the audit helper cut records at 160 characters.** The reason field was not printed, so the server-name row failed for the probe's reason (above).
- **Run 2, the service-write probe went through `/proc/<pid>/root`.** The service's process directory could not be traversed from another process of the same user, so the positive control failed and the row was not counted. The cause given for that refusal, that a process which is not dumpable cannot be traversed that way by another process of the same user, is the usual explanation and was **not** itself tested. In run 3 the probe applied the same credentials at the bridge's path on the host.
- **The source label was stale.** The first stage printed a label saying the source was an export of the commit before the tag. The label came from a marker file that was not refreshed; the source actually used was the tag's export (see Setup). A label fault, not a content fault.

## Findings

| Finding | State |
|---|---|
| **Volume mount points are mode 0755 in the images, not 0700.** `deploy/Dockerfile` makes `/vol/*` with `install -d -o 65532 -g 65532 -m 0700` in the `workspace` stage, but each runtime stage takes them with `COPY --from=workspace --chown=65532:65532 /vol/<x> <mount point>`, and `COPY` of a directory copies its contents and creates the destination with the default mode, so every mount point in the built images is `drwxr-xr-x 65532/65532`. **Evidence in this run's output:** the fresh `egress-run` volume of the clean install was `65532:65532 755`, and the upgraded one ended at 0755 (the stage's own expectation of 700 was a prediction and was wrong). **Evidence from a separate measurement on the same host, not in this run's output files:** the listing of the built `stratum-node` and `stratum-egress-jobs` images (`docker export` piped to `tar -tv`) showed every such mount point as above, and a throwaway build gave three results: the `COPY` as written, 755; the same with `--chmod=0700`, 700; copying the parent directory, 700 for the child. The Dockerfile's comment, the deployment guide and the alpha.18 record's fix text all said 0700. **Impact: low.** Each container has the one user, and the volumes sit under the daemon's data root. But the mount points of `keys`, `state`, `pods`, `control` and the socket directories were more open than documented, and the documentation was wrong. (The signer sets the `secrets` directory to 0700 itself at every start and stops if it cannot, and the alpha.18 record measured that volume at 0700, so that one was not affected.) | **Fixed after the tag; the fixed `node` and `egress-jobs` images were built and listed on one host, and no node has been run from them.** `--chmod=0700` is added to every `COPY` of a `/vol/*` mount point, and a test fails if one lacks it. A volume that **already holds files** keeps its mode whatever the image says, so a node installed before the fix keeps mode 0755 on those volumes until the operator changes the mode inside the volume or recreates it. For an **empty** existing volume, Docker took the image's owner at first use in the upgrade above; the mode of an existing volume was not measured with the fixed images. **Measured with the fixed `Dockerfile` on 11 December 2026, on the same rootless host** (main at `d7fbea7d`, the source otherwise the `0.1.0-alpha.19` tag): the `node` and `egress-jobs` targets were built under throwaway tags. Every volume mount point in the built `node` image (`/keys`, `/run/egress`, `/run/proxy`, `/run/signer-admin`, `/run/signer-app`, `/var/lib/stratum`, `/var/lib/stratum-control`, `/var/lib/stratum-pods`, `/var/lib/stratum-run`) and `/run/egress` in the `egress-jobs` image were listed as mode 0700, owned by 65532; and a new named volume first mounted by the fixed `egress-jobs` image came up `65532:65532`, mode 700. The images and the volume were then removed. Only those two targets were built, no node was run from the fixed images, and existing volumes were not changed. |

## What the cases above do not show

- No rootful Docker host was run.
- No node was run from the fixed images (mode 0700 for the mount points): only the `node` and `egress-jobs` targets were built and their mount points and one new volume listed, so that a service starts and binds its sockets on 0700 volumes created by the fixed image is not shown on a host. Existing volumes were not changed.
- Whether the upgrade repairs an `egress-run` volume that is **not** empty was not tested, and neither was a rootful host's behaviour.
- The service's refusal to write the bridge root was shown from the host with the service's credentials, not by a command inside its container.
- SJ211 has not run; two installations are armed. SJ170, SJ171 and SJ174 (the LAN class) have not run, and SJ173's hostile-view half has not run.
- SJ118 covers DNS rebinding with a local resolver only, and no firewall rule was tested.
- The model upstream was a stand-in, so nothing here shows a real model request through the gateway.
- One host, test members, one run of each case (three for the egress stage, as above).
