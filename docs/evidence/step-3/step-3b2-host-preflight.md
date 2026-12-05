# Step 3b-2 host preflight

On 5 December 2026 the host installer from `910c2fa` prepared the bridges for a second Compose project on the target host. The installation uses separate rootless Docker daemons for the node and its tenants.

| Check | Observation |
|---|---|
| Daemon users and subordinate IDs | Items 0–4 passed. The ranges are disjoint, lingering is enabled and the tenant manager has CPU, memory and PID controllers on cgroup v2. |
| Tenant daemon | Docker 29.9.2, systemd cgroup driver, seccomp enabled and live-restore off. The extras archive matched the upstream distribution, and slirp4netns matched the upstream 1.3.7 checksum. Item 5 passed with those inputs. |
| Socket bridges | The first check found the trial bridges absent. The dry run identified the required directories and ACLs. Preparation created them, the next check passed item 6, and a second preparation reported no changes. |
| Existing deployment | The node daemon’s container IDs, start times, published ports, mounts, network attachments, volume names and network IDs matched before and after preparation. |
| Trial images | No image archives were loaded in this preflight. Item 8 lists images. Item 7 belongs to Step 3b-3 and was skipped. |

The bridges and installer state are retained for the trial. The runtime measurements in [Wave 3 of the build plan](step-3b2-plan.md#54-wave-3-host-trial-real-tenant-daemon) still require the registry-backed alpha.4 images.

## Installer output

Read-only check before preparation, with machine-specific values replaced.

```text
host facts:
      systemd: systemd 262 (262.1-1-arch)
      cgroup filesystem: cgroup2fs
      docker engine (dockerd --version): 29.9.2
PASS  item 0 node daemon user: uid <node uid>, home <node home> (checked, never changed)
PASS  item 1 cgroups: cgroup v2 unified; delegated: cpuset cpu io memory pids
PASS  item 2 tenant daemon user: uid <tenant uid>, home <tenant home>, password locked, no SSH key, cannot write the rootful socket
PASS  item 3 subordinate ranges: tenant uid <tenant sub>+65536 gid <tenant sub>+65536; node uid <node sub>+65536 gid <node sub>+65536; no overlap; tenant-mapped 65532 = <tenant mapped>:<tenant mapped>, node-mapped 65532 = <node mapped>:<node mapped>
      subuid: tenant <tenant sub>+65536; node <node sub>+65536
      subgid: tenant <tenant sub>+65536; node <node sub>+65536
PASS  item 4 lingering: lingering on, user@<tenant uid>.service active
PASS  item 5 tenant daemon: rootless daemon installed, checksums match, unit enabled, cgroup v2 with systemd, live-restore off, seccomp on
      user unit docker.service: enabled
      docker info: version 29.9.2, cgroup v2, cgroup driver systemd, live-restore false, storage driver overlayfs, data root <tenant home>/.local/share/docker
      security options: name=seccomp,profile=builtin;name=rootless;name=cgroupns
FAIL  item 6 bridge directories: <bridge parent> does not exist
SKIP  item 7 workspace slots: no --slot-dir/--workspace-root given (3b-3 only)
```

The subsequent check recorded these bridge ACLs.

```text
PASS  item 6 bridge directories: <trial bridge>/lease owner <node mapped>:<node mapped> and <trial bridge>/runner owner <tenant uid>:<tenant uid>, both drwx--x---+ with the contract's access and default ACLs
      acl <trial bridge>/lease: default:group::---,default:mask::rwx,default:other::---,default:user:<tenant mapped>:rwx,default:user::rwx,group::---,mask::--x,other::---,user:<tenant mapped>:--x,user:<tenant uid>:--x,user::rwx
      acl <trial bridge>/runner: default:group::---,default:mask::rwx,default:other::---,default:user:<node mapped>:rw-,default:user::rwx,group::---,mask::--x,other::---,user:<node mapped>:--x,user::rwx
```
