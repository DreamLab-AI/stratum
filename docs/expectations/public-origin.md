# Public origin expectations: the client reaches the canonical name over TLS

Roadmap: [Public origin](../design/roadmap.md). Decision: [ADR D14](../design/ADR.md) (public origin, TLS that Stratum itself opens, the acceptance paragraph). Plan row: [scope, "Public origin"](../design/scope.md). How an operator sets it up: [quick start, step 6](../guides/quick-start.md) and [the client reference](../crates/stratum-node-cli.md#public-origin).

## Status of this contract

Revision 2 (8 December 2026). Revision 1 was written before the build and corrected against it; revision 2 adds PO28 to PO32 and tightens PO8, after a security review of the first build. It covers the client half of the roadmap item: a TLS transport in `stratum`. The tunnel itself, its DNS name and the D14 acceptance run are the operator's and are listed here as **host** cases; all have since been run on a host, PO24 through a forwarder and not through the tunnel (see the results below).

Cases marked **unit** are checked by unit tests inside `stratum-node-cli`. Cases marked **tests** are checked by `cargo test -p stratum-node-cli --test public_origin`, which runs the `stratum` binary against a TLS listener on loopback that forwards plain HTTP to the client's stand-in gate, as a tunnel connector does. Cases marked **gate** are already checked by `cargo test -p stratum-gate` and are cited, not repeated. Cases marked **host** need the real origin. The stand-in gate answers 400 to any request it would not accept and records why; the status the real gate gives (401 for a signature, 421 for a `Host`) is pinned by the gate's own tests, which is why PO15 and PO16 cite both. The test certificates are made with `openssl` when the tests run; nothing secret is checked in, and without `openssl` the tests say they were skipped.

## What was already there, and what this adds

The gate already binds a request to the configured name and to nothing the caller sends. It builds the URL a signature must cover as `node.canonical_origin` followed by the request target, and it refuses a `Host` other than the canonical authority. It reads no `Forwarded`, `X-Forwarded-*` or `CF-*` header for any decision, and forwards none of them to the pod server. A tunnel connector that delivers a request to the gate's loopback listener with the public `Host` is therefore handled exactly as a local client that sends the same bytes. **Nothing in the node changes.**

Missing was a way for the client to get there. Until now `stratum` spoke plain HTTP to a loopback address and refused an `https://` origin without `--connect`. This contract adds the TLS transport for the tenant commands (those that take `--origin`).

## Terms

- **Canonical origin**: the value of `node.canonical_origin`, such as `https://stratum.example`. Every tenant URL is signed for it.
- **Loopback transport**: plain HTTP to `--connect <loopback host>:<port>`, or to an `http://` origin that is itself a loopback address. Unchanged.
- **TLS transport**: TLS to the canonical origin's own host and port, used for an `https://` origin when `--connect` is not given.
- **Hybrid group**: the TLS 1.3 key exchange group `X25519MLKEM768`.
- **Connector**: the tunnel's process on the node's host. It makes an outbound connection to the tunnel provider and delivers each request to the gate's loopback listener.

## Choosing the transport

| # | Expectation | Checked by |
|---|---|---|
| PO1 | An `https://` origin without `--connect` uses the TLS transport: the client connects to the origin's host and port (443 when the origin names none), sends `Host: <canonical authority>` and signs `<canonical origin><target>`. | tests |
| PO2 | An `https://` origin with `--connect` uses the loopback transport, as before: plain HTTP to the loopback address, the same `Host` and the same signed URL. The TLS options are refused with `--connect`, because they would have no effect. | unit, tests |
| PO3 | Plain `http://` to anything but a loopback address stays refused, before any connection: an `http://` origin that is not a loopback address without `--connect`, a `--connect` that is not a loopback address, and a `--url` that is not `http://` on loopback. | unit, tests |
| PO4 | The administrator commands (`--url`) stay on the loopback transport. An `https://` value for `--url` is refused with a message that names `--origin` for tenant commands. | unit |

## The TLS session

| # | Expectation | Checked by |
|---|---|---|
| PO5 | The client offers TLS 1.3 and nothing older. A peer that offers only TLS 1.2 is refused during the handshake, and no request is sent. | tests |
| PO6 | The peer's certificate must chain to a trusted root and name the origin's host. By default the roots are the Mozilla set compiled in through `webpki-roots`. A certificate from an untrusted root, or for another name, is refused during the handshake, and no request, so no signature, is sent. | tests |
| PO7 | There is no option, flag, environment variable or build feature that turns certificate verification off. | unit (the option set is closed), review |
| PO8 | `--ca-file <FILE>` (`STRATUM_CA_FILE`) replaces the compiled-in roots with the certificates in a PEM file, for a private deployment and for these tests. It replaces, it does not add. A file that cannot be read, holds no certificate, or that its group or others may write, is refused before any connection. So is one that belongs to neither the user running the client nor root (its owner can rewrite it), one that is a symbolic link, and anything that is not a regular file. The file is opened once without blocking, and checked on the open descriptor: a FIFO is refused at once instead of waiting for a writer, and nothing can be swapped in between the check and the read. The directory that holds the file is not checked. | unit, tests |
| PO9 | The client prefers the hybrid group: it is offered first, and a peer that supports it negotiates it. | tests |
| PO10 | When the peer does not offer the hybrid group the client, by default, completes the handshake with a classical group the peer does offer. TLS 1.3 authenticates the negotiation, so only the certificate holder can cause this. | tests |
| PO11 | `--require-hybrid` (`STRATUM_REQUIRE_HYBRID=true`) makes the client offer the hybrid group alone. A peer without it is refused during the handshake and no request is sent. A request that succeeds in this mode was carried under the hybrid group. | tests |
| PO12 | The client uses the workspace's one TLS stack: `rustls` with the `aws-lc-rs` provider. TLS 1.2 stays compiled out of `rustls` for the whole workspace. | review (`cargo tree -e features -i rustls`) |
| PO13 | Redirects are never followed and no proxy is used, on either transport, so a signed request goes only to the origin it was signed for. | tests |

## Signed requests through the origin

| # | Expectation | Checked by |
|---|---|---|
| PO14 | A signed request sent over the TLS transport, delivered to the gate on loopback as plain HTTP with the public `Host`, is accepted: the gate verifies it against the canonical `https://` URL. | tests |
| PO15 | A request signed for another origin is refused by the gate with 401 and nothing is forwarded, whatever `Host` it carries. | gate (`tests/gate/decisions.rs`), tests |
| PO16 | A request whose `Host` is not the canonical authority is refused by the gate with 421, before the signature is read. | gate (`tests/gate/grammar.rs`), tests |
| PO17 | The gate takes the origin from `node.canonical_origin` alone. No forwarded header takes part in any decision, and none reaches the pod server. | gate (`POD_FORWARDED` allow-list, `check_host_origin`), review |

## Streaming

| # | Expectation | Checked by |
|---|---|---|
| PO18 | `stratum attach` works over the TLS transport: the ticket request, then the WebSocket upgrade on a second TLS connection under the same rules (PO5 to PO11), then the terminal stream in both directions. | tests |
| PO19 | Over the TLS transport the upgrade is sent as HTTP/1.1 (the only protocol the client offers in ALPN), so an edge cannot move it to a protocol without `Upgrade`. | unit |
| PO28 | The stream ticket the node returns is used only if it is exactly 64 lowercase hex digits, the form the node issues. Any other value (a line break, another header, a second request, uppercase, another length) is refused with the protocol exit code (5) before the stream request is signed or any second connection is opened, and its text is not printed. On both transports. | unit, tests |
| PO29 | Setting the stream up has one wall-clock deadline of 30 seconds, counted from before the connection: connecting, the TLS handshake, sending the upgrade and reading the whole answer, including an error body. A peer that keeps each read alive by sending a byte at a time is still cut off at the deadline, with the unreachable exit code (2). On both transports. Looking the host name up is the system resolver's and is outside the deadline. | unit |
| PO30 | Once the stream is open it has no deadline: a session lasts as long as the member keeps it. | tests (PO18) |
| PO31 | A session ends well, with exit 0, only when the node sends a WebSocket Close frame or, over TLS, when the peer closes the TLS session itself (`close_notify`). A connection dropped without that, a record that fails authentication, and a stream that ends part-way through a frame all exit with the unreachable code (2) and a line saying the stream was cut. On loopback, where there is no TLS close, only the Close frame counts. No new exit code. | tests |
| PO32 | Terminal output that arrives with the upgrade answer, or in a TLS record larger than one read, is shown at once. The client reads until nothing is left before each wait, because the wait watches the socket and cannot see what TLS has already decrypted. | tests |

## Failures the operator sees

| # | Expectation | Checked by |
|---|---|---|
| PO20 | A handshake failure exits with the unreachable code and one line that names the origin and the reason (untrusted certificate, wrong name, no shared protocol version, no shared key exchange group). The reason never includes key material or the `Authorization` value. | tests |

## On the host

These are for the operator, with the tunnel up. All passed on a host: all but PO24 on 8 December 2026, and PO24 at `0.1.0-alpha.17` ([record](../evidence/public-origin/host-run.md)).

| # | Expectation | Checked by |
|---|---|---|
| PO21 | A handshake against the canonical origin negotiates TLS 1.3 and the hybrid group: `stratum profile show --origin https://stratum.example --require-hybrid <did>` succeeds, and `openssl s_client -connect stratum.example:443 -tls1_3 -groups X25519MLKEM768` reports the group. (D14 acceptance.) | host: passed, [record](../evidence/public-origin/host-run.md) |
| PO22 | The host's own addresses expose no Stratum listener: from another machine, a connection to each of the host's non-loopback addresses on the gate port and the controller port is refused, and `ss -ltn` on the host shows both bound to loopback only. (D14 acceptance.) | host: passed, [record](../evidence/public-origin/host-run.md) |
| PO23 | A signed request through the tunnel is accepted: `stratum pod ls --origin https://stratum.example` as a member lists the pod. | host: passed, [record](../evidence/public-origin/host-run.md) |
| PO24 | A request signed for another origin, sent through the tunnel, is refused with 401. | host: passed at alpha.17, [record](../evidence/public-origin/host-run.md#po24-at-alpha17) |
| PO25 | The connector delivers a request body with `Content-Length` and without `Transfer-Encoding`: `stratum pod put` of a file through the tunnel succeeds. The gate refuses `Transfer-Encoding`, so a connector that re-frames bodies would fail here. | host: passed, [record](../evidence/public-origin/host-run.md) |
| PO26 | `stratum attach` through the tunnel opens a terminal, and it survives a minute idle. | host: passed, [record](../evidence/public-origin/host-run.md) |
| PO27 | With tunnel ingress disabled, every request to the canonical origin fails and the same commands with `--connect` on the host still work. | host: passed, [record](../evidence/public-origin/host-run.md) |

## What this does not do, stated so that nobody relies on it

- The administrator API is not served through the origin. The controller accepts only a loopback `Host`, and this contract leaves that alone. D14 mentions an optional access policy in front of "administrator and admission routes"; serving administrator routes publicly is a separate decision and is not taken here.
- The client does not pin the origin's certificate or key. It trusts the root set.
- `--require-hybrid` is not the default. D14 says "preferring" for the TLS Stratum opens; the strict mode is there for the acceptance run and for an operator who wants it always, through the environment variable.
- The client does not report which group a default-mode session negotiated. PO11 and PO21 are the way to know.
- Nothing here protects the leg between the tunnel provider's edge and the connector; D14 assigns that to the tunnel's own key agreement.
- The gate's per-member rate limit is keyed by signer, so it does not need the caller's address. Limits that count unauthenticated requests are node-wide, as before. Nothing reads the connector's `CF-Connecting-IP`.
