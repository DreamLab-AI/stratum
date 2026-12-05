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
