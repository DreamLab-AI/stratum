# stratum-federation

The TLS 1.3 transport of Step 4a federation: a Nostr relay client for the controller, and a minimal in-memory relay server for a LAN. Internal to the node: it is not published to crates.io (`publish = false`). What the messages mean, and who may send them, is in the [controller](stratum-controller.md) and `stratum-node-core`'s federation types; the host trial is [recorded](../evidence/step-4/step-4a-lan-federation-trial.md); this crate only moves signed events.

## What it is for

Two Stratum nodes that trust each other (`stratum federation peer add`) exchange NIP-59 gift-wrapped events through a relay they share. The controller publishes wraps to a peer's relay URL and subscribes for wraps addressed to it. This crate is that client, and `stratum-relay`, a relay small enough to run on the LAN for nodes that have no other.

## Public surface

- **`client`**: `RelayEndpoint::parse` (a `wss://` URL only), `publish_event` (sends `["EVENT", event]` and waits for the relay's NIP-20 `["OK", id, accepted, message]`) and `subscribe_wraps` (a `REQ` for wraps addressed to this node), with `RelayError` and `PublishOutcome`.
- **`tls`**: `client_config` (trusts the CA certificates in a PEM file) and `server_config` (a certificate chain and a private key, both PEM). Both are TLS 1.3 only, on `rustls` with the `aws-lc-rs` provider, and prefer the hybrid `X25519MLKEM768` key exchange. `HandshakeInfo` reports what was negotiated.
- **`relay`**: `RelayServer::start` and `RelayHandle` (`local_addr`, `shutdown`).

## The relay

| Item | Behaviour |
|---|---|
| Messages | `EVENT` (stored if it parses as a `SignedEvent`, which verifies the event ID and the signature on deserialising; answered `["OK", id, true, ""]`, or `false` with a reason), `REQ` with `kinds` and `#p` filters (stored events replayed, then `EOSE`, then new matches live) and `CLOSE`. |
| Storage | In memory, at most 4,096 events, replayed on `REQ`. Nothing is written to disk. Stored events are shared, not copied: a replay takes them in steps of at most 32 and sends each as it goes, so a client that stops reading holds one step, not the history. The whole replay has the idle limit as its deadline and stops for shutdown, so a client that reads just fast enough cannot hold its connection through a long history. Events evicted from the store while a replay is paused are skipped: a replay sends the events still stored when it reaches them, then `EOSE`. |
| Writes | Every frame written to a client (an event, `EOSE`, `OK`, a ping, a pong) is bounded by `RelayLimits::write_timeout` (default 10 s); a client that does not read is dropped when it passes. A `CLOSE` to a client is best effort for at most one second, after which the transport is dropped. The client side (`subscribe_wraps`) bounds its writes the same way and ends a relay that is silent for 360 s with a timeout, so its owner reconnects; a full receiving channel does not hold off shutdown. |
| Handshake | An HTTP upgrade head over 8,192 bytes is refused. |

## Command

`stratum-relay --listen <addr:port> --cert <chain.pem> --key <key.pem>` binds one TLS listener and serves until SIGTERM or SIGINT, then shuts down gracefully.

`stratum-relay --version` prints `stratum-relay <crate version>` and exits 0 without binding anything (a build before `0.1.0-alpha.24` rejects the flag).

**It is a host binary that an operator must rebuild and replace on upgrade.** `deploy/host/stratum-relay.service` is its hardened unit (a dedicated `stratum-relay` account, no capability, the listen address and the certificate and key paths from `/etc/stratum/relay.env`), installed as in [Federation relay](../../deploy/README.md#federation-relay). Build it with `cargo build --release --target x86_64-unknown-linux-musl -p stratum-federation --bin stratum-relay`, install it as `/usr/local/bin/stratum-relay`, replace the installed binary and restart the unit; peers reconnect by themselves. `stratum-host.sh check` (item 10) runs `--version` on the installed binary and fails it if it differs from the release or is too old to answer. Its limits changed in `0.1.0-alpha.22` and `0.1.0-alpha.23`, so a node that kept an older build runs none of them, and an alpha.23 controller subscribed to a relay older than alpha.22 reconnects every 360 s while no federation traffic flows (see [the upgrade guide](../../deploy/README.md#upgrading-from-010-alpha22)). Do not bind a wildcard address on a public host: this relay has no accounts and no rate limits, and is for a trusted LAN.

## What it deliberately does not do

- No TLS below 1.3, and no plain `ws://`.
- No persistence and no authentication of publishers beyond each event's own signature.
- No judgement of content: whether a wrap may be opened, and what a message means, belongs to the signer and the controller.
