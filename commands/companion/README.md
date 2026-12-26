# Member coding consultations

Install `stratum-companion` on a trusted Linux client with the Stratum CLI for managed requests or the Codex CLI for direct subscriptions. Build with `cargo build --locked --release --target x86_64-unknown-linux-musl`. The [skill](../../skills/engineering/codex-companion/SKILL.md) contains a walkthrough and an offline planning example. Run `cargo test --locked` to exercise the command protocol with a local shell fixture. No provider calls are needed for these tests.

## Managed consultation

Use a self-hosted credential broker and a member’s approved model-tools installation. Neither is published in this repository: they are a provider and a model application a node installs, and without them only the direct route below applies. The provider bearer stays with the operator. Run this client where the member already holds their signing key. Keep private keys out of agent workspaces. The client requires a trusted PATH and a node with a certificate trusted by the Stratum CLI. It clears inherited configuration including proxy, login, origin and loopback overrides.

Copy [managed.json](../../skills/engineering/codex-companion/examples/managed.json) alongside the files you wish to review. Choose an approved HTTPS origin, installation, revision and expected model. Confirm the grant with the operator before sharing code. The grant selects the actual model. The signed call includes the plan’s `expected_model`. The model broker checks it against the grant before charging quota or forwarding code to the credential broker. The client checks the name again on receipt. The node and worker still receive the selected code. A matching name cannot establish which weights a provider runs. Review the destination, selected lines and byte limits in the frozen plan. Keep the printed digest separately.

```sh
umask 077
run="$(mktemp -d)/consult"
digest=$(stratum-companion plan managed.json "$run")
cat "$run/plan.json"
```

After reviewing and approving the whole plan, use the member’s own mode 0600 signing key.

```sh
stratum-companion run "$run" --approve "$digest" --member-key "$HOME/.config/stratum/member.nsec"
stratum-companion result "$run" --approve "$digest"
```

`result` prints the stored answer without carriage returns, bidirectional controls and invisible format characters. The stored answer, and the `answer_sha256` that `status` reports, are as received. This also removes joiners and direction marks that some scripts and emoji sequences use; the text as received is in the run's `state.json`.

The plan fixes one operation ID. The client invokes shared_chat once with the managed data class. It verifies the operation, model and SHA-256 receipt for the exact prompt. Status records those fields in usage. Token counts are unavailable on this route. Limit the prompt to 8192 UTF-8 bytes, the encoded call to 16 KiB and the answer to 15000 bytes. The upstream generation limit is 256 tokens. An incomplete response, a refusal or a timeout consumes the attempt. There is no direct provider fallback.

## Direct Codex subscription

Use this option for a member authorised to share selected code through their own Codex subscription. The workspace needs a trusted PATH, direct provider access, a working member login in an absolute CODEX_HOME or HOME/.codex and a CLI supporting the flags below. Use a dedicated login directory without unrelated skills or instructions. Check operator policy for authentication, egress and billing. The catalogue checks command availability. It cannot establish a valid subscription or sufficient quota.

The client invokes `codex exec` once from a fresh temporary directory with an ephemeral session, JSON events, a read-only sandbox, user configuration disabled and no Git repository requirement. It disables shell tools, unified execution, apps, multi-agent features and web search. It passes only PATH, a temporary HOME and CODEX_HOME in the environment. It does not provide an API key, alternate endpoint or proxy configuration. A workspace requiring custom settings for policy or routing should use its approved service instead.

Inspect `plan.json` to see the exact prompt sent on stdin. The Codex runtime may supply instructions and metadata of its own. These controls limit what the client supplies. They cannot isolate an untrusted CLI. Use an operator-controlled worker without unrelated mounts and enforce network policy outside the client. The client never edits the source or applies a patch.

## Review and limits

The specification selects up to 16 regular UTF-8 files under its directory with one-based inclusive line ranges. Sources can be up to 4 MiB each. Hidden path components, traversal and symlinks are rejected. Inspect the selected content for secrets. For direct Codex requests use explicit limits of up to 131072 bytes for the serialised prompt, 65536 bytes for the final answer and 900 seconds for the local process. The client rejects JSON event streams over 2 MiB and incomplete turns. It retains the final agent message, token counts and plan digest. Tool activity in the event stream disqualifies the result.

The budget covers one invocation per private run directory. Provider-side retries, charges, system context and generation length are outside this limit. If a strict spending limit is required, use an account with that limit enforced upstream. A cancelled or failed attempt consumes the run. Cancellation requests a local process group stop. It cannot withdraw data already sent or reverse charges.

Keep the printed digest independently. The coordinator owns the run directory and must protect it from edits or copies. State changes are locked and saved by atomic rename. Status reports the last saved phase. If the supervisor disappears in `running` or `stopping`, confirm the actual process state and account activity before retrying. Do not reuse or reset the checkpoint.
