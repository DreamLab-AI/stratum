# Step 3b-2, wave 0: gate reuse surface and member listener (engineer 0c)

Date: 2026-12-05
Contract: `docs/expectations/step-3b.md` revision 2 ("The pod proxy", "Gate decisions", and the "Contract changes" row on the member listener).
Plan: `docs/evidence/step-3/step-3b2-plan.md` §3.5, Q2, §5.1.

This part makes two changes to `crates/stratum-gate`. Neither changes how the gate handles any existing request.

1. A documented public module, `stratum_gate::wire`. It re-exports the gate's own request grammar, upstream exchange, relay and token bucket, so that the pod proxy runs the same code. No file was moved.
2. `--listen` now accepts `HOST:PORT` as well as a literal address. The name is resolved once at start through the same function that `--proxy-listen` uses. The deployment now binds the member listener to the gate's `gate-edge` address alone.

No `Cargo.toml` or `Cargo.lock` was edited.

---

## What other crates see

### `stratum_gate::wire` (new public module)

Every item below is the gate's own code, used by the gate on every request. Each public enum is `#[non_exhaustive]`. `RequestHead` and `ResponseHead` are `#[non_exhaustive]` structs, so only the gate's parsers make them.

**Reading a request**

```rust
pub const MAX_HEAD_BYTES: usize;                 // 16 KiB
pub const REQUEST_HEAD_TIMEOUT: Duration;        // 10 s (gate's)
pub const REQUEST_BODY_TIMEOUT: Duration;        // 10 s stall (gate's)
pub const REQUEST_BODY_DEADLINE: Duration;       // 300 s whole body (gate's; the proxy uses its own 60 s)
pub const UPSTREAM_TIMEOUT: Duration;            // 60 s

pub struct Conn<S> { /* private */ }
impl<S: AsyncRead + AsyncWrite + Unpin> Conn<S> {
    pub fn new(stream: S) -> Self;
    pub async fn read_head(&mut self, limit: usize, deadline: tokio::time::Instant)
        -> Result<Vec<u8>, HeadError>;
    pub async fn read_body_within(&mut self, n: usize, stall: Duration, total: Duration)
        -> io::Result<Vec<u8>>;                  // NEW: stall bound + whole-body deadline; both -> ErrorKind::TimedOut
    pub async fn read_body_exact(&mut self, n: usize, stall: Duration) -> io::Result<Vec<u8>>;
    pub async fn write_all_within(&mut self, data: &[u8], stall: Duration) -> io::Result<()>;
    pub async fn shutdown(&mut self, linger: Duration);   // flush, FIN, drain ≤ 1 MiB for ≤ linger (gate: 500 ms)
}

#[non_exhaustive] pub enum HeadError { Closed, Grammar(GrammarError), TimedOut, Io }

pub fn parse_request_head(head: &[u8]) -> Result<RequestHead, GrammarError>;

#[non_exhaustive] pub struct RequestHead {
    pub method: String,
    pub target: String,                          // path and query exactly as received
    pub headers: Vec<(String, String)>,          // names lowercased, values trimmed
    pub content_length: Option<u64>,
    pub close: bool,
}
impl RequestHead {
    pub fn get(&self, name: &str) -> Option<&str>;
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a;
    pub fn path(&self) -> &str;
    pub fn query(&self) -> Option<&str>;
}

#[non_exhaustive] pub enum GrammarError {
    HeadTooLarge, BareLineFeed, RequestLine, Version, TargetForm, HeaderField, Folded,
    Duplicate, TransferEncoding, Connection, UpgradeOrExpect, MissingHost, ContentLength,
    PutWithoutLength, UnexpectedBody, Query,
}   // Display: a fixed text, never taken from the request (safe to log or return)
```

**Writing a response**

`Conn::write_all_within` is the only write. Each write must make progress within `stall`, so a job that stops reading for 10 s is cut off, which is the contract's rule. `Conn::shutdown` is the lingering close.

```rust
pub fn reason(status: u16) -> &'static str;      // the gate's reason phrases; "" if none
```

**Upstream (one exchange, TCP or Unix)**

```rust
#[non_exhaustive] pub enum Target { Tcp(String), Unix(PathBuf) }
#[non_exhaustive] pub enum UpstreamError { Connect, Timeout, Protocol, Io }

pub struct Outgoing {                            // fields public: the proxy builds one
    pub method: String,
    pub target: String,
    pub headers: Vec<(&'static str, String)>,    // already filtered; Host and Connection added on write
    pub host: String,
    pub body: Vec<u8>,
}
pub struct Answer { pub head: ResponseHead, pub framing: Framing, /* private conn */ }

pub async fn exchange(target: &Target, request: &Outgoing, timeout: Duration)
    -> Result<Answer, UpstreamError>;           // one new connection, sent once, never retried
pub async fn relay<S: AsyncRead + AsyncWrite + Unpin>(
    answer: Answer, caller: &mut Conn<S>, end: ConnectionEnd,
    stall: Duration, caller_stall: Duration,
) -> Result<u64, (RelayError, u64)>;
pub async fn read_limited(answer: Answer, limit: usize, stall: Duration)
    -> Result<Option<Vec<u8>>, UpstreamError>;  // None when longer than limit

#[non_exhaustive] pub enum RelayError { Upstream, Caller }
#[non_exhaustive] pub enum ConnectionEnd { KeepAlive, Close }
#[non_exhaustive] pub enum Framing { Empty, Length(u64), Chunked, Close }
#[non_exhaustive] pub struct ResponseHead { pub status: u16, pub headers: Vec<(String, Vec<u8>)> }
impl ResponseHead { pub fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a [u8]> + 'a; }

pub fn parse_response_head(head: &[u8]) -> Option<ResponseHead>;
pub fn response_framing(head: &ResponseHead, method: &str) -> Option<Framing>;
pub fn is_dropped_response_field(name: &str) -> bool;  // hop-by-hop, framing, cookies, CORS
```

`relay` writes the status, every field of `answer.head` that `is_dropped_response_field` does not drop, and then framing it generates itself. The contract gives the proxy an allow-list (`Content-Type`, `Content-Length`, `ETag`, `Retry-After`; "nothing else"), so a proxy must remove every other field from `answer.head.headers` before it calls `relay`. The dropped-field rule still applies on top of that. The two 401s can be told apart from the head alone: `answer.head.status` and `answer.head.values("www-authenticate")` (with `Content-Length: 0`), before deciding whether to `relay` it. `read_limited` consumes the `Answer`, so use it only for an answer the proxy will not relay.

**Rate limits and time**

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenBucket { /* private */ }
impl TokenBucket {
    pub fn new(rate: u32, burst: u32, now: Duration) -> Self;   // starts full
    pub fn wait_secs(&mut self, now: Duration) -> u64;          // refill; 0 = a token is there, else Retry-After (≥ 1)
    pub fn try_take(&mut self, now: Duration) -> Result<(), u64>;
}
pub const DEFAULT_PRINCIPAL_RATE: u32;  // 10
pub const DEFAULT_PRINCIPAL_BURST: u32; // 20
pub const DEFAULT_APP_KEYS_RATE: u32;   // 20
pub const DEFAULT_APP_KEYS_BURST: u32;  // 20
pub const DEFAULT_NODE_RATE: u32;       // 40
pub const DEFAULT_NODE_BURST: u32;      // 40

pub trait Clock: Send + Sync + Debug { fn now(&self) -> UnixTime; fn monotonic(&self) -> Duration; }
pub struct SystemClock;
pub struct ManualClock;                 // new(secs), set(secs), advance(secs); clones share one value
```

The proxy needs two buckets, one per application key and one for all keys, taken all or nothing as the gate does. To take one request:

1. Call `wait_secs(now)` on both buckets with the same `now`.
2. If either answer is above 0, refuse with 429 and use the larger figure as `Retry-After`.
3. Otherwise call `try_take(now)` on both. That cannot fail at the same `now`.

`ManualClock` moves only in whole seconds. To test below one second, pass `Duration` readings straight to the bucket.

**Paths**

```rust
pub use stratum_node_core::PodPath;     // PodPath::parse, is_acl, owner, …
```

### Usage sketch for the proxy author

```rust
use stratum_gate::wire::*;

// Per accepted UnixStream on <lease>/pod.sock:
let mut conn = Conn::new(stream);
let raw = match conn.read_head(MAX_HEAD_BYTES, Instant::now() + REQUEST_HEAD_TIMEOUT).await {
    Ok(raw) => raw,
    Err(HeadError::Grammar(_)) => { /* write 400 with write_all_within, then */ conn.shutdown(linger).await; return; }
    Err(_) => return,
};
let head = parse_request_head(&raw)?;            // Err(GrammarError) -> 400
// Bearer secret check, then exact-target dispatch; for a pod route:
let path = PodPath::parse(head.path())?;         // and path.is_acl() -> 403 outside_grant
// Head-time buckets: wait_secs on the key's and the all-keys bucket; > 0 -> 429 rate_limited.
let body = conn.read_body_within(n, REQUEST_BODY_TIMEOUT, Duration::from_secs(60)).await; // TimedOut -> 408
// Sign through the signer, then:
let request = Outgoing { method, target, headers: vec![("Authorization", auth), ("Content-Type", ct), ("Content-Length", len)], host: authority, body };
let mut answer = exchange(&Target::Tcp("gate-proxy-listener:7462".into()), &request, UPSTREAM_TIMEOUT).await?;
// Tell the two 401s apart from the head alone: the pod server's has an empty
// body (Content-Length: 0) and WWW-Authenticate: Nostr realm="Solid"; the
// gate's own has Content-Type: application/json and a body.
let pod_401 = answer.head.status == 401
    && answer.head.values("www-authenticate").any(|v| v == b"Nostr realm=\"Solid\"");
if pod_401 {
    drop(answer);                                // write our own 503 pod_auth_refused, Retry-After: 5
    return;
}
// Anything else (the gate's 401 included, logged as a fault) is relayed as it is:
answer.head.headers.retain(|(n, _)| ["content-type", "content-length", "etag", "retry-after"].iter().any(|k| n.eq_ignore_ascii_case(k)));
relay(answer, &mut conn, end, UPSTREAM_TIMEOUT, REQUEST_BODY_TIMEOUT).await;
```

The two compiling examples in the module's rustdoc show the same steps. One parses and answers a request on a stream. The other filters a forwarded response.

### Gate API changes (not in `wire`)

| Item | Shape |
|---|---|
| `GateOptions::with_listen_at` | `pub fn with_listen_at(self, listen: ProxyListen) -> Self` (new). `with_listen(SocketAddr)` is unchanged. |
| `GateHandle::local_addrs` | `pub fn local_addrs(&self) -> &[SocketAddr]` (new, never empty). `local_addr()` returns the first. |
| `StartError::ListenUnresolved` | `{ host: String, source: io::Error }` (new variant; the enum was already `#[non_exhaustive]`). Message: `the member listener's host name "<host>" resolved to no address`. |
| `ProxyListen` | Unchanged type. Its docs now cover both listeners. |

### Flag

`stratum-gate --listen ADDR_OR_HOST:PORT` (default `127.0.0.1:7461`) accepts the same forms as `--proxy-listen`: `IP:PORT`, `[IPv6]:PORT`, or `HOST:PORT` with a DNS name.

- A name is resolved once at start, and every distinct address it resolves to is bound.
- All member addresses share the gate-wide 256 connections. The member listener has no separate limit of its own, as before.
- A name that resolves to nothing stops the gate at start with `ListenUnresolved`.
- Every resolved address must be loopback unless `--bind-private-network` is given.
- A literal non-loopback address is still refused first, before anything is resolved, so the order of refusals is unchanged.

### Deployment (`deploy/compose.yml`, gate service only)

- `--listen gate-member-listener:7461`, in place of `0.0.0.0:7461`.
- The `gate-edge` network entry gains `aliases: [gate-member-listener]`. `gate-pod` and `proxy-gate` are unchanged.
- The comments on the command and the network table at the foot of the file are updated.
- `deploy/README.md`: the `gate` row of the services table and the `gate-edge` row of the networks table are updated.
- The Compose test now requires exactly two aliases in the project: `gate`/`gate-edge`/`gate-member-listener` and `gate`/`proxy-gate`/`gate-proxy-listener`. It also requires `--listen` to name `gate-member-listener`.

Wave-1 engineers adding the proxy and runner services must leave the two aliases as they are. The check compares the alias list exactly, so a new alias on any service fails it.

---

## Decisions I took

1. **Re-export, don't move.** `http.rs`, `upstream.rs` and `ratelimit.rs` keep their places. Items the proxy needs went from `pub(crate)` to `pub` and are re-exported from `src/wire.rs`. The modules themselves stay private. Kept `pub(crate)`: `read_body`, `read_some`, `read_chunk*`, `Chunk`, `parse_content_length`, `MAX_UPSTREAM_HEAD_BYTES`, `read_whole`, the `Io` trait, `PodRateLimiter` and `RateLimiter`.
2. **`TokenBucket` extracted from `PodRateLimiter`'s private `Bucket`.** The bucket now stores its own rate and burst. `PodRateLimiter` still creates buckets lazily and keeps its burst-0 handling, refill order and pruning exactly as before. The bucket unit tests (`e3b_11a_*` and `peek_consumes_nothing_and_refusal_is_atomic`) are textually unchanged and pass.
3. **The bucket API is check-then-take** (`wait_secs` and `try_take`), not one atomic call, so a caller with several buckets can take all or nothing as the gate does.
4. **No filtered-relay function.** `Answer::head` is public, and the proxy removes fields before calling `relay`. That adds no code path to the gate. The dropped-field rule always applies on top of the filter.
5. **One small new helper, `Conn::read_body_within`.** It is a `tokio::time::timeout(total, read_body_exact(n, stall))` with the elapsed case mapped to `TimedOut`. That is the same composition as the gate's `read_pod_body`. `handler.rs` is not touched and keeps its own copy, because the handler belongs to a wave-1 engineer.
6. **No response-encoding helper.** The plan's list does not include one, and the gate's `Refusal` is handler logic. The proxy formats its own JSON error responses and writes them with `write_all_within` and `reason`.
7. **`ProxyListen` reused for `--listen`, not renamed.** No new type, and no churn for callers. The docs say it serves both listeners.
8. **A separate error variant (`ListenUnresolved`).** The refusal then names the member listener, and `ProxyUnresolved` and its tests stay byte-identical. One function, `resolve_listen`, serves both listeners and takes the variant to build.
9. **The outside-the-crate test is a new standalone target, `tests/wire.rs`.** Cargo auto-discovers it, so no `Cargo.toml` edit is needed. The member-listener tests are a new module in `tests/gate/`, declared in `tests/gate/main.rs` as my brief allows.
10. **`start_resolved` split.** Clippy's line limit was crossed, so the bind loop, now run for both listeners, moved into `bind_all`.

### Published port with the listener bound to `gate-edge` only (verify in the host trial)

What I relied on:

- Docker forwards a published port to the container's address on the endpoint that provides its default gateway. For the userland proxy, that is the address it dials.
- An `internal: true` network provides no gateway.
- The gate joins `gate-pod` (internal), `proxy-gate` (internal) and `gate-edge` (not internal). So `gate-edge` is the only possible gateway endpoint, and `127.0.0.1:7461` on the host reaches the gate's `gate-edge` address, which is the address `gate-member-listener` resolves to.
- Alias resolution inside the gate container uses the same Docker embedded DNS mechanism the 3b-1 host trial already used for `gate-proxy-listener`.

I could not run Docker here. **Flag for the host trial:**

1. Inside the gate container, `ss -ltn` shows 7461 only on the `gate-edge` address, and 7462 only on the `proxy-gate` address.
2. From the host, a client on `127.0.0.1:7461` is answered, as before.
3. From a container on `proxy-gate` or `gate-pod`, a connection to the gate on 7461 is refused.
4. The gate starts with no `ListenUnresolved`. If `gate-edge` has IPv6 enabled, both families are bound.

---

## Expectations

| ID | Tests | Mutation that fails them (tried and reverted) |
|---|---|---|
| E3b.33 (member listener bound on `gate-edge` only) | `tests/gate/member_listener.rs`: `e3b_33_member_listen_host_binds_only_what_it_names`, `e3b_33_member_listen_host_that_resolves_to_nothing_is_refused`, `e3b_33_member_listen_literal_address_behaves_as_before`; `src/main.rs`: `e3b_33_listen_flag_takes_a_host_name_or_an_address` | **Tried:** (a) resolving a name to `0.0.0.0` → `binds_only_what_it_names` fails (`NotLoopback(0.0.0.0:0)`). (b) Binding `0.0.0.0` while reporting the named address → it fails on the probe of `127.0.0.2:<port>` ("is not bound: the name names only [127.0.0.1:…]"). (c) Building `ProxyUnresolved` for the member listener → `resolves_to_nothing_is_refused` fails. |
| E3b.33 (Compose) | `crates/stratum-e2e/tests/e2e/compose.rs`: `e3b_33_compose_networks_mounts_and_identity_match_contract`, new `e3b_33_check_refuses_member_listener_on_every_interface`, `e3b_33_check_refuses_member_alias_on_another_network`, `e3b_33_check_refuses_member_listener_without_its_alias`; existing `reads_mapping_form_networks`, `reads_list_form_networks` and `refuses_proxy_alias_on_another_network` rewritten to apply to the new text | Each `check_refuses_*` case is itself a mutation of the real file: `--listen 0.0.0.0:7461`, the member alias added on `proxy-gate`, and the alias removed from `gate-edge`. Each must be refused. |
| Q2 (reuse surface stays public and sufficient) | `tests/wire.rs`: `q2_wire_reads_parses_and_answers_a_request_on_a_unix_socket`, `q2_wire_refuses_a_head_that_breaks_the_grammar`, `q2_wire_body_read_ends_at_its_stall_bound_and_deadline`, `q2_wire_token_buckets_run_on_a_manual_clock`, `q2_wire_exchange_and_relay_pass_only_what_is_kept`; plus the 2 doctests in `wire` and the `TokenBucket` doctest | **Tried:** (d) making `relay` pass dropped fields → `q2_wire_exchange_and_relay_pass_only_what_is_kept` fails ("dropped: …Set-Cookie…"). Making any re-exported item private fails the target at compile time. |
| E3b.11a (no behaviour change in buckets) | Existing `ratelimit::tests::e3b_11a_*`, `peek_consumes_nothing_and_refusal_is_atomic` and `tests/gate/limits.rs`, all unchanged | Not re-mutated. These tests already pin exact bounds and atomic refusal. |

---

## Check results

Run on the gate with this part's target directory.

| Check | Result |
|---|---|
| `cargo fmt -p stratum-gate -- --check` | clean |
| `rustfmt --check` on `crates/stratum-e2e/tests/e2e/compose.rs` | clean |
| `cargo clippy -p stratum-gate --all-targets --locked -- -D warnings` | clean |
| `cargo fmt -p stratum-e2e -- --check` | no hunk in `compose.rs` (other e2e files not mine) |
| Compose anchors | every `violations_after` source string occurs exactly once in the edited `deploy/compose.yml` (checked by script) |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-gate --no-deps` | clean |
| `cargo test -p stratum-gate --no-fail-fast` | lib 35, bin 1, `gate` 96, `real_pod` 3, `wire` 5, doctests 7: **all pass**. In the first full run, `real_pod::e2_9_isolation_matrix_through_the_gate` failed once on its fixture's direct connection to the pod server (`real_pod.rs:294` → `send`, before any gate request; the pod server's port is picked free, then released). It passed 6 of 6 reruns. That path does not use the gate's listener. |
| `cargo test -p stratum-e2e --test e2e compose` | 15 passed, 0 failed (run once the store compiled again; without `--locked`) |

---

## Not done

Nothing. The e2e Compose test was blocked for a while by engineer 0b's half-finished store crate. It ran as soon as the store compiled again, and passed.

## Needs the lead

- `docs/crates/stratum-gate.md` and the root `README.md` describe `--listen` as an address. They should say it also takes `HOST:PORT`, and that the deployment uses `gate-member-listener:7461`. I don't own either file.
- Wave-1 compose owner: keep the two gate aliases as they are. The Compose check compares the alias list exactly, and the `proxy-gate joins` check will need the proxy added. That second change is theirs.
- Host trial: the four checks above for the published port and the member listener's binding.
