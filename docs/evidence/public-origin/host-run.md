# Public origin: host run (8 December 2026)

A slim node at `0.1.0-alpha.11` (five node services under rootless Docker, a runner with one 10 GiB workspace slot and the slim workspace image) was served at its canonical name through a Cloudflare Tunnel. The client was built from `main` at `ddc3597`, which carries the TLS transport, and ran on a different machine from the node. The name is written `stratum.example` here.

## Setup observed

| Observed | |
|---|---|
| Canonical origin | Set with `config apply --set node.canonical_origin=…` on a node with no members, then the node, pod server, proxy and gate were restarted. |
| Tunnel | A remotely configured tunnel with one public hostname routed to `http://127.0.0.1:7461` and a catch-all 404; no host-header override. The connector (`cloudflared` 2026.12.0) runs under a systemd unit with `DynamicUser`, an empty capability set and `--post-quantum`, and registered four connections. |
| Listeners | `ss -ltn` on the host: the gate and the administrative API on `127.0.0.1` only. |
| Member | Invited by the administrator over loopback; `stratum join --require-hybrid` over the public name, with no `--connect`, read the notice, redeemed the invitation, and wrote, read and deleted the probe. |

## Host cases

| Case | Observed | Result |
|---|---|---|
| PO21 | `stratum profile show --require-hybrid <did>` exit 0. `openssl s_client -tls1_3 -groups X25519MLKEM768`: `Protocol: TLSv1.3`, `Negotiated TLS1.3 group: X25519MLKEM768`, `Verification: OK`. | passed |
| PO22 | From another machine, connections to the host's public address on the gate port and the administrative port did not open (SSH on the same address did). Both listeners are bound to loopback. | passed |
| PO23 | `stratum pod ls --require-hybrid` listed the member's pod, exit 0. | passed |
| PO24 | Not run as written. The client sends a request only to the origin it signed, so a request signed for another origin was delivered to the gate's loopback listener instead. It carried the other origin in `Host` and was refused as `misdirected_request` (exit 28), which is the check before the signature. The same command with the right origin on the same path listed the pod. The case as written, the canonical `Host` with a signature for another origin, needs a hand-built request. | open |
| PO25 | `stratum pod put` of a 405,264-byte file through the tunnel: created, and `pod get` returned bytes with the same SHA-256. | passed |
| PO26 | `stratum attach --require-hybrid` opened the workspace's tmux with the node's eight tabs and a shell in `/workspace`. After 75 seconds with no traffic a typed command ran and printed. Detaching returned exit 0. | passed |
| PO27 | With the connector stopped: `pod ls` at the public name failed (`http_530`, exit 21) and the same command with `--connect` to the gate's loopback listener listed the pod. With the connector started again the public name worked. | passed |

## What this run does not show

- PO24's signature refusal through the tunnel (since run: [PO24 at alpha.17](#po24-at-alpha17), through a forwarder rather than the tunnel).
- The edge's minimum TLS version. It was left at the zone's setting, below 1.3; the client itself refuses anything below 1.3.
- Anything about a node that already has members: the origin was set before the first member joined.
- More than one member, or a session held for longer than a few minutes.

<a id="po24-at-alpha17"></a>

## PO24 at `0.1.0-alpha.17`

Run on a third node (**node C**, 11 December 2026) with a small forwarder between the client and the gate, so that a request signed for one origin could carry the canonical `Host`. Control: a request signed for the right origin through the forwarder reached the gate and answered 200. Case: a request signed for another origin with the canonical `Host` was refused by the gate with 401 `unauthorized` ("signed request is not valid"; client exit 11). **PO24 passes as written.** One node, one request pair; the edge's TLS minimum is not part of it.
