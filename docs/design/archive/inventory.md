# Agentbox boundary inventory

> Historical reference for [D22](../agentbox-retirement.md). Reconcile it with each host before transfer. The [extension contract](../extensions.md) defines what a new package may request.

Recorded on 3 December 2026 from checkout `353a4e3f5a717f8621d7e2b6cd6208a151682c47`, its active manifest and read-only runtime listings. Declarations include optional components. Runtime listings describe this Docker daemon and supervisor at observation time.

## Source ownership and build surface

- **Tracked top-level directories** — `.claude`, `.devcontainer`, `.github`, `agents`, `aisp`, `bonsai-sidecar`, `browsercontainer`, `claude-zai`, `comfyui-sidecar`, `concatcontainer`, `config`, `contracts`, `crates`, `docs`, `governance`, `gui-tools-sidecar`, `homeassistant-sidecar`, `https-bridge`, `isaac-sim-sidecar`, `lib`, `management-api`, `mcp`, `ontology`, `openmed-sidecar`, `patches`, `schema`, `schemas`, `scripts`, `services`, `setup`, `skills`, `tests`, `voice`, `xr-runtime`
- **Rust service trees** — `agentbox-manifest`, `agentbox-mcp`, `agentbox-ops`, `agentbox-sessions`, `agentbox-vex`, `dream-engine`, `explainer-tools`, `motion-render`, `nostr-pod-bridge`, `podcast-ingest`, `secret-backup`, `skill-tools`
- **Local crates** — `cdp-journey`, `colloquy`, `generation-cache`, `headroom-napi`, `nostr-receipt`, `programme-mix`, `system-one`
- **Nix package and assembly modules** — `3dgs-stack.nix`, `agentbox-manifest.nix`, `agentbox-mcp.nix`, `agentbox-ops.nix`, `agentbox-sessions.nix`, `agentbox-vex.nix`, `antigravity-cli.nix`, `arnis.nix`, `bend.nix`, `blender.nix`, `cad.nix`, `claude-code-binary.nix`, `codex-binary.nix`, `colloquy.nix`, `diagram-ir.nix`, `dream-engine.nix`, `explainer-tools.nix`, `factrail.nix`, `gltf-transform.nix`, `gpu-backend.nix`, `gpu-wrap.nix`, `headroom-compress.nix`, `image-layers.nix`, `linked-data-contexts.nix`, `linkedobjects-browser.nix`, `motion-render.nix`, `nagual-qe.nix`, `nostr-pod-bridge.nix`, `npm-cli.nix`, `npm-services.nix`, `ontomark.nix`, `pele.nix`, `podcast-ingest.nix`, `poker-citizen.nix`, `prose-sanitiser.nix`, `rune.nix`, `sbomnix-python.nix`, `sbomnix.nix`, `sealmap.nix`, `secret-backup.nix`, `sidestr-agent.nix`, `sidestr-upstream.nix`, `skill-tools.nix`, `solid-pod-rs.nix`, `statcraft.nix`, `supersplat.nix`, `system-one-proxy.nix`, `systemscape.nix`, `vault.nix`, `vex-evidence.nix`, `visioncraft.nix`, `voice-paned.nix`
- **Validation domains** — `3dgs`, `artifact-probes`, `backup`, `bootstrap`, `browsercontainer`, `capability`, `cli`, `code-harness`, `config`, `contract`, `cuda`, `fixtures`, `flake`, `integration`, `isaac-sim`, `observability`, `reproducibility`, `runtime-contract`, `security`, `skills`, `sovereign`, `system-one`, `toolchains`, `tui`, `video-models`, `web`

## Configuration domains

- **Top-level manifest tables** — `core`, `adapters`, `sovereign_mesh`, `ontology_monitor`, `mesh`, `networking`, `llm_marketplace`, `desktop`, `skills`, `memory`, `integrations`, `memory_learning`, `memory_hygiene`, `features`, `claude_code`, `system_one`, `home_assistant`, `vault`, `diagram_review`, `user_cron`, `seo_watch`, `providers`, `gpu`, `resources`, `consultants`, `model_routing`, `privacy_filter`, `linked_data`, `payments`, `sidechain`, `poker_citizen`, `poker_coach`, `project_tracking`, `interaction_plane`, `voice`, `voicelink`, `toolchains`, `plugins`, `compression`, `observability`, `security`, `dream_machine`
- **Projections and readers** — `agents_md.rs`, `cred_sync.rs`, `deepsec_gate.rs`, `hooks.rs`, `instructions.rs`, `jsonio.rs`, `main.rs`, `mcp.rs`, `mcp_hub.rs`, `permissions.rs`, `plugins.rs`, `proxy.rs`, `role_accounts.rs`, `routing.rs`, `sso.rs`, `stacks.rs`, `stacks_env.rs`, `system_one.rs`, `tomlval.rs`, `tui_fields.rs`, `tui_read.rs`, `tui_sections.rs`, `tui_write.rs`, `visioncraft_source.rs`
- **Checked schema files** — `agentbox.toml.apply.json`, `agentbox.toml.schema.json`, `agentbox.toml.ui.json`, `federation-kinds.json`

## Compose declarations and mount destinations

These are individual fragments before override merging or profile selection. Mounts include code, configuration, secrets and state.

| Fragment | Service | Declared dependencies | Mount destinations |
|---|---|---|---|
| docker-compose.android.yml | android | — | /data |
| docker-compose.bonsai.yml | bonsai | — | /models |
| docker-compose.browsercontainer.yml | browsercontainer | — | /home/devuser/exchange, /home/devuser/chrome-profile |
| docker-compose.comfyui.yml | comfyui | — | /opt/ComfyUI/models, /opt/ComfyUI/output, /opt/ComfyUI/input, /opt/ComfyUI/user |
| docker-compose.comfyui.yml | model-provision | — | /opt/ComfyUI/models |
| docker-compose.concat.yml | concatcontainer | — | /home/devuser/projects, /home/devuser/exchange |
| docker-compose.gui-tools.yml | gui-tools-service | — | /home/devuser/exchange |
| docker-compose.homeassistant.yml | homeassistant | — | /config, /tenants |
| docker-compose.isaac-sim.yml | isaac-sim | — | /exchange, /isaac-cache |
| docker-compose.openmed.yml | openmed | — | — |
| docker-compose.override.yml | agentbox | — | /home/devuser/workspace/project, /home/devuser/workspace/project2, /home/devuser/workspace/project3, /home/devuser/workspace/project4, /home/devuser/workspace/project5, /home/devuser/.claude, /var/lib/agentbox/host-claude, /home/devuser/.config/claude, /home/devuser/.codex/auth.json, /home/devuser/.ssh, /var/run/docker.sock, /home/devuser/workspace, /home/devuser/exchange, /home/devuser/gui-tools, a host data mount |
| docker-compose.solid-pods.yml | cloudflared-pod | — | — |
| docker-compose.speech-ming.yml | ming-tts-05b | — | /models |
| docker-compose.speech-ming.yml | ming-tts-tiny | — | /models |
| docker-compose.speech-ming.yml | ming-asr | — | /models |
| docker-compose.speech.yml | speech-to-text | — | /models |
| docker-compose.speech.yml | pocket-tts | — | /root/.cache |
| docker-compose.system-one.yml | systemone | — | /models |
| docker-compose.system-one.yml | openjev | systemone | /models |
| docker-compose.voice.yml | voice-console | — | /etc/caddy/Caddyfile, /srv, /certs, /data |
| docker-compose.xr-runtime.yml | xr-runtime | — | /workspace/xr-client, /workspace/crates, /workspace/xr-client/rust/target, /home/devuser/.cargo/registry |
| docker-compose.yml | ruvector-postgres | — | /var/lib/postgresql/data |
| docker-compose.yml | agentbox | ruvector-postgres | /etc/agentbox.toml, /etc/agentbox/instructions, /etc/agentbox/systemscape, /home/devuser/workspace, /projects, /var/lib/ruvector, /var/lib/solid, /var/lib/agentbox/identities, /var/lib/agentbox/secrets, /var/lib/agentbox/code-harness, /var/lib/agentbox/events, /var/lib/agentbox/consultations, /var/lib/agentbox/telemetry, /home/devuser/.cache/huggingface, /home/devuser/.local, /home/devuser/.local/share/opencode, /home/devuser/.codex, /home/devuser/.codex/packages, /home/devuser/.gemini, /home/devuser/.local/share/code-server, /var/lib/nostr-relay, /var/lib/tailscale |

## Runtime snapshot

- **EXITED** — `bootstrap-seal`, `docker-read-proxy`, `ruvector-aggregate-sweep`, `ruvector-pattern-distill`, `serve-identity`, `tailscale-up`, `tmux-autostart`
- **RUNNING** — `agentbox-hook-drain`, `agentbox-mcp-hub`, `agentbox-sessions`, `blender-mcp`, `bootstrap`, `cad-engine`, `claude-cred-sync`, `code-server`, `diagram-review-cron`, `dream-engine`, `forum-backup-cron`, `https-bridge`, `i3wm`, `imagemagick-mcp`, `jupyter-lab`, `management-api`, `nip98-proxy`, `nostr-gateway`, `nostr-relay`, `ontology-condense-scheduler`, `opf-router`, `podcast-cron`, `poker-citizen`, `poker-citizen-dreamlab-txbt4`, `poker-coach`, `qgis-mcp`, `seo-watch-cron`, `sidestr-faucet`, `sidestr-faucet-dreamlab-txbt4`, `sidestr-mirror`, `sidestr-mirror-dreamlab-txbt4`, `sidestr-producer`, `sidestr-producer-dreamlab-txbt4`, `solid-pod`, `supersplat`, `system-one-proxy`, `tab0-bridge`, `tailscaled`, `target-gc`, `teammate-gc`, `user-cron`, `xvnc`
- **Running containers** — `agentbox`, `xinference`, `bonsai`, `comfyui`, `browsercontainer`, `homeassistant`, `nemotron-asr`, `pocket-tts`, `systemone`, `email-mcp-gateway`, `gui-tools-service`, `agentbox-build-registry`, `ruvector-postgres`, `agentbox-voice-backend-1`

## Management routes

Literal registrations in route modules. Boot-time gates, prefixes, middleware and inline registrations also live in `management-api/server.js`.

- **admin-users.js** — `POST /admin/users/provision`, `POST /admin/users/:pubkey/git-init`, `POST /admin/users/:pubkey/suspend`, `POST /admin/users/:pubkey/archive`
- **agent-events.js** — `GET /v1/agent-events/stream`, `GET /v1/agent-events`, `POST /v1/agent-events/emit`, `POST /v1/agent-events/batch`, `POST /v1/agent-events/trajectory`, `POST /v1/agent-events/routing-label`, `GET /v1/agent-events/types`, `POST /v1/agent-events/hook`, `GET /v1/agent-events/registry`, `GET /v1/agent-events/status`
- **approvals.js** — `GET /v1/approvals`, `POST /v1/approvals/:id/decide`
- **beads.js** — `GET /v1/beads`, `GET /v1/beads/:id`, `POST /v1/beads/epics`, `POST /v1/beads/:id/children`, `POST /v1/beads/:id/deps`, `POST /v1/beads/:id/claim`, `POST /v1/beads/:id/close`
- **briefing.js** — `POST /v1/briefs`, `POST /v1/briefs/:brief_id/execute`, `POST /v1/briefs/:brief_id/debrief`
- **broker-bridge.js** — `GET /api/broker/bridge/inbox`, `GET /api/broker/bridge/cases/:id`, `POST /api/broker/bridge/cases/:id/decide`, `GET /api/broker/bridge/events`, `GET /api/broker/bridge/cases/:id/history`
- **chain-payments.js** — `POST /v1/chain/pay`, `POST /v1/chain/payments/:id/decide`, `GET /v1/chain/payments`, `GET /v1/chain/sessions`
- **chain.js** — `GET /v1/chain/info`
- **comfyui.js** — `POST /v1/comfyui/workflow`, `GET /v1/comfyui/workflow/:workflowId`, `GET /v1/comfyui/models`, `GET /v1/comfyui/outputs`, `DELETE /v1/comfyui/workflow/:workflowId`, `GET /v1/comfyui/stream`
- **dream.js** — `GET /dream/status`
- **exec-record.js** — `POST /v1/exec/record`
- **git-bridge.js** — `POST /v1/git/clone`, `POST /v1/git/submit-enrichment`, `GET /v1/git/case-status/:caseId`, `POST /v1/git/approve-callback`
- **kg-elevation.js** — `GET /v1/kg-elevation/federation`, `POST /v1/kg-elevation/scan`
- **linked-objects.js** — `GET /lo/*`
- **llm-marketplace.js** — `POST /v1/llm/advertise`, `DELETE /v1/llm/advertise`, `GET /v1/llm/discover`, `POST /v1/llm/request`, `POST /v1/llm/grant`, `POST /v1/llm/deny`, `POST /v1/llm/receipt`, `POST /v1/llm/revoke`, `GET /v1/llm/grants`, `GET /v1/llm/stats`
- **mandate.js** — `POST /v1/mandate`, `POST /v1/mandate/revoke`, `GET /v1/mandate`
- **memory.js** — `POST /v1/memory`, `GET /v1/memory/:key`, `POST /v1/memory/search`, `GET /v1/memory`
- **payments.js** — `GET /v1/pay/info`, `GET /v1/pay/balance`, `POST /v1/pay/deposit`, `POST /v1/pay/estimate`, `POST /v1/pay/buy`, `POST /v1/pay/withdraw`
- **pod-git.js** — `GET /pods/:npub/.git/info/refs`, `POST /pods/:npub/.git/git-upload-pack`, `POST /pods/:npub/.git/git-receive-pack`, `GET /pods/:npub/.git/HEAD`, `GET /pods/:npub/clone-url`
- **projects.js** — `GET /v1/projects`, `GET /v1/projects/:id`, `GET /v1/projects/:id/activity`, `POST /v1/projects/scan`, `POST /v1/projects/:id/primer`, `POST /v1/projects/:id/publish`
- **sessions-boundary.js** — `POST /v1/sessions/boundary`
- **status.js** — `GET /v1/status`
- **system.js** — `GET /v1/system`, `GET /v1/system/audit-chain`
- **tasks.js** — `POST /v1/tasks`, `GET /v1/tasks/:taskId`, `GET /v1/tasks`, `DELETE /v1/tasks/:taskId`, `GET /v1/tasks/:taskId/logs/stream`
- **uri-resolver.js** — `GET /v1/uri/:urn`, `GET /v1/uri`
- **voice-intent.js** — `POST /v1/voice-intent`
- **well-known.js** — `GET /.well-known/x402.json`

## Other execution and integration surfaces

- **Management services** — `action-plane.js`, `agent-action-pipeline.js`, `agent-control-surface.js`, `agent-event-auth.js`, `agent-id-hash.js`, `agent-identity.js`, `approval-review-jev.js`, `audit-chain.js`, `authority-consumer.js`, `authority-journal.js`, `authority.js`, `authz.js`, `bc20-provenance-bridge.js`, `capability-scope.js`, `dream-ledger.js`, `elevation-publisher.js`, `elevation-stage.js`, `execution-coverage.js`, `execution-journal.js`, `execution-projections.js`, `failure-taxonomy.js`, `governance-application-receipts.js`, `governance-contract.js`, `governance-correlation.js`, `governance-decision-waiter.js`, `governance-evidence-rubric.js`, `governance-manual-continue.js`, `governance-receipt-publisher.js`, `headroom-evidence.js`, `headroom.js`, `identity-port.js`, `journal-append.js`, `journal-lock.js`, `junkiejarvis-agent.js`, `junkiejarvis-clarify.js`, `kg-proposal-extractor.js`, `llm-marketplace.js`, `mandate-acl.js`, `mandate-grant.js`, `mandate-publish.js`, `mandate-registry.js`, `mandate-revocation.js`, `mandate-runtime.js`, `mandate-signer.js`, `mandate.js`, `memory-flash-notifier.js`, `nip98-url.js`, `ontology-apply.js`, `ontology-propose.js`, `pay402.js`, `per-user-agent.js`, `pg-config.js`, `pod-signer.js`, `project-primer.js`, `project-tracker.js`, `rate-limit-key.js`, `receipt-minter.js`, `role-secret.js`, `routing-label-store.js`, `sidechain-health.js`, `sidestr-agent-cli.js`, `sidestr-payee.js`, `sidestr-payments-store.js`, `sidestr-rail.js`, `sidestr-spend-key.js`, `system-manifest.js`, `task-action-tokens.js`, `task-properties.js`, `trajectory-store.js`, `uris.js`, `voice-intent-jev.js`, `voice-intent.js`, `zone-keys.js`
- **Middleware** — `auth.js`, `consumer-payer.js`, `cost-gate.js`, `linked-data`, `payment-gate.js`, `privacy-filter.js`, `spend-policy.js`
- **beads** — `external.js`, `local-sqlite.js`, `off.js`, `placeholder.js`
- **pods** — `_solid-http-base.js`, `external.js`, `local-solid-rs.js`, `off.js`, `placeholder.js`
- **memory** — `embedded-ruvector.js`, `external-pg.js`, `off.js`, `placeholder.js`
- **events** — `external.js`, `local-jsonl.js`, `off.js`, `placeholder.js`
- **orchestrator** — `local-process-manager.js`, `off.js`, `placeholder.js`, `stdio-bridge.js`
- **MCP servers** — `continual-harness.cjs`, `ontology-workingset.cjs`, `ruflo-memory-cli.cjs`, `ruvector-mcp.cjs`, `decision-tools.js`, `governance-bridge.js`, `harness-bridge.js`, `mcp-ws-relay.js`, `nostr-bridge.js`, `substrate-tools.js`
- **Hooks** — `CLAUDE.md`, `README.md`, `activity-sink.cjs`, `claude-flow-hook-adapter.cjs`, `colloquy-reflect-candidates.cjs`, `decline-recorder.cjs`, `dream-inbox-surface.cjs`, `fleet-session-start.sh`, `fleet-tab-name.sh`, `lib`, `nostr-live-mirror.cjs`, `ontology-monitor.cjs`, `project-tracking-publish.cjs`, `routing-label-recorder.cjs`, `ruvnet-brain-ground.cjs`, `session-state.cjs`, `skill-route.cjs`, `trajectory-recorder.cjs`, `transcript-repair.cjs`, `trust-seed.cjs`
- **Host and maintenance scripts** — `_get-nodemods-hash.nix`, `activation`, `adr-index-gen.js`, `adr-ratchet.sh`, `agentbox`, `agentbox-config-validate.js`, `agentbox-config-validate.sh`, `bake-ruflo-console.sh`, `bump-codex-version.sh`, `bump-npm-cli-versions.sh`, `cad-wheels-lock.js`, `check-upstream-releases.sh`, `ci`, `cloud-init.yaml`, `config-plan.cjs`, `corpus-memory-ingest.mjs`, `dream-forum-suggestions.mjs`, `dream-harvest.mjs`, `dream-hooks-syntax.sh`, `dream-inbox.mjs`, `dream-machine-nightly.mjs`, `emudhra-trust-gate.sh`, `experiments`, `factrail-store-migrate.mjs`, `fix-nodemodules-hashes.sh`, `gen-setup-apply.cjs`, `hp-loom-reconcile.sh`, `lib`, `manual-tests`, `memory-qa-harness.mjs`, `migrate-codex-home.sh`, `migrate-local-home.sh`, `mmdc-pele.cjs`, `model-router-fetch.sh`, `nar-hash.py`, `nix-build-budget.cjs`, `npx-stale-scan.sh`, `ontology-condense-refresh.sh`, `ontology-condense-scheduler.mjs`, `opf-router.py`, `pele-render.cjs`, `post-deploy-cleanup.sh`, `prefetch-hashes.sh`, `project-mcp-servers.mjs`, `project-skill-roots.mjs`, `provision-antigravity.cjs`, `provision-bare.sh`, `provision-fly.sh`, `provision-hetzner.sh`, `provision-oci.sh`, `qgis_mcp_standalone.py`, `reap-cargo-targets.sh`, `recall-fixtures`, `recall-gate.mjs`, `reconcile-agents.sh`, `reconcile-commands.sh`, `reconcile-skills.sh`, `refresh-compose.sh`, `ruflo-console-project.mjs`, `run-junkiejarvis.cjs`, `run-per-user-agent.cjs`, `runtime-delivery.cjs`, `runtime-delivery.sh`, `ruvector-aggregate-sweep.mjs`, `ruvector-pattern-distill.mjs`, `ruvector-recall-harness.mjs`, `ruvector-sidecar-update.sh`, `ruvector-sona-feeder.mjs`, `ruvnet-brain-ingest.mjs`, `schema-describe.cjs`, `security-scan.sh`, `session-control.cjs`, `session-provision.mjs`, `sidechain`, `skill-count-check.js`, `sql`, `start-agentbox.sh`, `sync-fixtures.sh`, `telemetry-backfill.mjs`, `test-web-interfaces.sh`, `visioncraft-deepsec-gate.sh`
- **Skill packages** — `agentdb-advanced`, `agentdb-memory-patterns`, `agentdb-vector-search`, `agentic-jujutsu`, `anatomy`, `architecture-studio`, `art`, `autoresearch`, `bencium-aeo`, `bencium-code-conventions`, `bencium-controlled-ux-designer`, `bencium-creative`, `bhil-methodology`, `blender`, `book-publishing`, `browser`, `browser-automation`, `cad`, `cad-drawing`, `cad-fea`, `cad-pcb`, `cad-print`, `cad-render`, `cad-robot`, `ceramic-search`, `chrome-cdp`, `codeact`, `codebase-memory`, `codebase-video`, `codex-companion`, `comfyui`, `context7`, `cost-estimation`, `cuda`, `daisyui`, `deep-research`, `deepseek-reasoning`, `design-audit`, `diagram-design`, `diagrams-as-code`, `docs-alignment`, `dream-machine`, `email-search`, `expel-lesson-extractor`, `explainer`, `ffmpeg-processing`, `fossflow`, `game-dev`, `gcloud`, `gemini-url-context`, `github-code-review`, `github-multi-repo`, `github-project-management`, `github-release-management`, `github-workflow-automation`, `godot-development`, `hermes-scheduler`, `hive-mind-advanced`, `hooks-automation`, `host-webserver-debug`, `imagemagick`, `isaac-sim`, `jupyter-notebooks`, `latex-documents`, `lazy-fetch`, `leptos`, `linkedin`, `manim`, `mermaid-diagrams`, `meta-xr-sdk`, `modern-web-guidance`, `motion-designer`, `ontology-augment`, `ontology-core`, `ontology-enrich`, `open-design`, `paper-orchestra`, `payment-router`, `pdf-signing`, `performance-analysis`, `perplexity-research`, `podcast-bulk-ingest`, `podcast-knowledge-ingest`, `prd2build`, `prose-sanitiser`, `provenance-tracking`, `pytorch-ml`, `qe-browser`, `qgis`, `reddit`, `relationship-design`, `report-builder`, `rust-development`, `ruvector-catalog`, `ruvnet-brain`, `sealmap-review`, `security-testing`, `skill-builder`, `skill-router`, `skill-tuning`, `sparc-methodology`, `spark-scene`, `statcraft`, `stream-chain`, `supersplat`, `swarm-advanced`, `system-one`, `terracraft`, `token-audit`, `toprank`, `tree-search-coder`, `typography`, `ui-ux-pro-max-skill`, `uk-solar-planner`, `unreal-engine`, `vanity-engineering-review`, `verification-quality`, `video-production`, `visioncraft`, `voyager-skill-library`, `wardley-maps`, `wasm-js`, `web-researcher`, `web-summary`, `youtube-transcript-archiver`


## Onboarding and deployment ownership

| Agentbox entry point | Responsibility | Relevant Stratum boundary |
|---|---|---|
| scripts/start-agentbox.sh and setup/frontend/dist | Browser launcher and schema-driven pre-boot editor; explicit legacy TUI | Local administrator bootstrap |
| setup/server/src/main.rs and lib.rs | Seed/read, draft edits, atomic save, shutdown and management proxy | Config edit/validate/save; separate runtime admission |
| setup/agentbox.default.toml, schema/agentbox.toml.*.json | Seed, field descriptions, UI groups and generated apply classes | One versioned host policy; drift checks against schema |
| scripts/agentbox-config-validate.js and management-api/lib/system-manifest.js | Cross-field validation and capability catalogue | Shared semantic validation at save and boot |
| management-api/routes/admin-users.js and native pod provision API | Host-mediated provisioning and local Git initialisation | Resumable gated tenant lifecycle |
| agentbox.toml `[mesh]` table (`federated_kinds`), `services/nostr-pod-bridge` and `contracts/governance/v1/manifest.json` | Peer declarations, Nostr event vocabulary, relay and inbox admission (note: `schema/federation-kinds.json` is the ADR-2061 `urn:agentbox:*` → `urn:visionclaw:*` URN crossing table, not Nostr relay event kinds) | HP node and Agentbox interoperate across a narrow signed-event contract |
