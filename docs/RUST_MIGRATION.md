# Rust Performance Migration

This branch is the incremental Rust migration track. It keeps `master` and the
existing CLI usable while each native component is checked against the current
TypeScript implementation.

## Goals

- Lower idle and interactive memory use, not just move CPU work to another process.
- Reduce CPU spent updating large transcript and conversation state.
- Keep the current provider APIs, tool behavior, permissions, sessions, and CLI
  commands compatible during the transition.
- Avoid a persistent Rust sidecar: a second process would add its own runtime
  overhead and could make total memory use worse.

## Architecture decision

The first step is an in-process Rust library exposed through Node-API (`napi-rs`).
This lets the current Bun CLI call native code without starting another runtime.
The TypeScript implementation remains the fallback when a matching native addon
is not installed. Native artifacts are platform-specific and must be built for
the target OS and CPU architecture.

## Phases

| Phase | Scope | Status |
|---|---|---|
| 0 | Establish correctness baseline and startup measurement | Complete: the original 65 test files / 615 tests passed; current regression totals are recorded by CI. |
| 1 | Native bounded per-agent transcript store | Implemented; TypeScript store contract and fallback retained. |
| 2 | Context estimation, conversation compaction, and session repair/history search | Implemented inside the standalone Rust preview without N-API serialization. The default TypeScript runtime remains unchanged because earlier JSON/N-API bridge benchmarks regressed. |
| 3 | Provider streaming and tool/process execution hot paths | Not yet migrated in the default TypeScript runtime. The Anthropic LF/CRLF data-line parsing bug is fixed in TypeScript; the default CLI's provider HTTP/SSE, process execution, terminal output, and tool dispatch remain TypeScript after native bridge benchmarks regressed. The standalone preview has its own Rust provider and basic tool path. |
| 4 | Replace the JavaScript terminal UI/runtime and remove Bun from the shipped executable | In progress: a separate Rust executable owns an event-driven Ratatui UI, OpenAI-compatible streaming, provider config, project file tools, persistent sessions, archive search/fork, context budgeting/compaction, and permission-gated shell execution. It is a preview, not feature parity; the default CLI has not switched. |
| 5 | Cross-platform packaging and release automation | CI and npm-release matrices now build both the Node-API addon and Rust executable for Linux x64/ARM64, macOS ARM64/x64, and Windows x64. Hosted matrix execution and a real release run remain outstanding. |

## Phase 1: transcript store

`native/termo-core` owns each agent's bounded event transcript in a Rust
`VecDeque`. Byte totals are maintained incrementally when entries are added,
changed, or removed. This replaces the TypeScript reducer's repeated array
copies and full transcript byte-count scans on every streaming update.

The public TypeScript `AgentTranscriptStore` contract remains unchanged. The
existing pure reducer stays in place as a fallback and as a reference for parity
tests. The addon returns snapshots as JSON so the existing UI can consume the
same entry shape.

## Context and session migration decision

Rust implementations of context estimation/compaction and session repair/search
were prototyped, but are not called by the current TypeScript runtime. The N-API
boundary required serializing complete message arrays to JSON, parsing them into
Rust values, serializing the result, and parsing it back in JavaScript. This
cost dominated the small TypeScript loops. The standalone Rust app now owns
these structures directly and avoids that repeated JSON/N-API round trip.

On the development Mac, a synthetic 150-message context-estimation workload
took 5.84 ms for 500 TypeScript calls versus 386.54 ms for the Rust JSON bridge.
A 900-message compaction workload took 1.24 ms/op in TypeScript versus 3.43
ms/op in Rust. For 1,800 messages, Rust session repair took 244.19 ms versus
4.61 ms in TypeScript across 100 runs; archive search took 177.80 ms versus
23.35 ms. These are microbenchmarks, not application-wide measurements, but
  they are enough to reject the current bridge-based route. The default CLI keeps
  the proven TypeScript path; the standalone Rust app runs its own implementations
  directly without serializing full message arrays through N-API.

## Provider streaming and process boundaries

The default TypeScript runtime's provider transport and event framing remain in
TypeScript: the OpenAI SDK owns OpenAI-compatible streaming and the existing
Fetch reader owns Anthropic streaming. The Anthropic data-line parser now
correctly handles LF and CRLF event headers. A Rust SSE framing prototype was
measured but not retained in the live TypeScript runtime: for 12,000 events
(1.5 MB split into 8 KB chunks), TypeScript framing took 20.53 ms versus
329.24 ms through the Rust/N-API bridge. The separate Rust preview uses Reqwest
and owns its own OpenAI-compatible SSE parser without an N-API round trip.

The default runtime's terminal output capture and retention also remain in
TypeScript. Benchmarks showed the N-API output-buffer bridge slower than the
existing bounded string-tail implementation for both small and large streams,
so that prototype was removed. Node's `spawn`, process-group termination,
Windows `taskkill`, tool validation, approval gates, and orchestration remain
in the default TypeScript runtime.

## Standalone Rust runtime preview

`native/termo-app` is a separate executable rather than an N-API sidecar. It
uses Ratatui/Crossterm for terminal input and rendering, a single-thread Tokio
executor for asynchronous work, and Reqwest for provider HTTP/SSE. The Rust
process owns UI state, conversation and session persistence, context budgeting
and compaction, streamed model output, tool-call assembly, project file tools,
shell-command approval, and shell execution.

The preview reads the existing `~/.agent-termo/config.json` provider entries
and project `.env` values. It currently supports OpenAI-compatible chat
completion providers, including NVIDIA NIM, OpenAI-compatible custom endpoints,
OpenRouter, Gemini's OpenAI-compatible endpoint, DeepSeek, Groq, Mistral, xAI,
Together, Fireworks, and Cerebras. Native tools currently include `file_read`,
`file_write`, `file_edit`, `file_glob`, literal `grep`, `git_status`, and
`bash_execute`. Project file paths are constrained to the project root; file
reads and search results are bounded; edits require one unique exact match.
Ask mode prompts before writes and shell commands; Files mode prompts before
shell commands but applies file writes automatically; Auto mode runs both
without per-call approval. LF and CRLF SSE event framing are handled in Rust.

Before each provider request the Rust runtime estimates prompt size, applies the
saved per-model `contextWindows` override and provider output limits, reserves
output tokens and a safety margin, shortens oversized tool results, and compacts
older turns when needed. It keeps the system prompt, original and latest user
request, recent turns, important tool evidence, and complete tool-call/result
groups. Full removed messages are archived before a compacted conversation is
checkpointed. Token counting is a heuristic, not the provider's exact tokenizer;
the provider remains authoritative.

Project conversations are stored in the same `.agent-termo/sessions/<uuid>.json`
format used by the TypeScript runtime. The Rust app resumes the latest session
on startup and supports `/sessions`, `/resume [id-prefix]`, `/fork [id-prefix]`,
`/search <query>`, and `/new` (also `/clear`). Session snapshots are written
atomically with private directory and file permissions on Unix, preserve
unrecognized TypeScript session metadata, and repair unfinished tool calls with
a safe placeholder result after a restart. Tool-call batches are checkpointed
before execution. Compacted messages are appended to the compatible per-session
JSONL archive; `/search` searches the latest 40 project sessions and returns up
to 8 recent matches. Session files larger than 16 MB are not loaded or saved;
archives are capped at 64 MB.

Build and launch the preview from the repository:

```sh
cargo run --release --locked --manifest-path native/termo-app/Cargo.toml -- .
```

The normal `bun run build` also builds the Rust executable when Cargo is
available and stages a platform-specific binary under `native/termo-app/bin/`.
The npm package exposes it separately as `termo-rust`; the existing `agent-termo`
and `termo` commands still use the established TypeScript/OpenTUI runtime.

The Rust preview does **not** yet port Anthropic's native Messages protocol,
Git/Agit operations beyond read-only `git_status`, MCP, custom agents or
delegation, skills, plans/checkpoints, project memory/timeline,
terminal-session management and process-group lifecycle, model/provider pickers,
or the full existing slash-command set.
Unsupported model tool calls return
an explicit tool-not-implemented result. The current TUI is a compact
conversation/composer/status layout; it is not an OpenTUI feature-for-feature
replacement. Keep the TypeScript CLI for those workflows.

This is the first vertical slice of the standalone runtime, not evidence of an
application-wide memory reduction. Measure the packaged process and a long
interactive session against the Bun/OpenTUI CLI before switching the default
entry point or claiming lower idle RSS.

Build with Rust installed:

```sh
cargo test --locked --manifest-path native/termo-app/Cargo.toml
cargo clippy --locked --manifest-path native/termo-app/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path native/termo-core/Cargo.toml
bun run build
bun run typecheck
bun run test
bun run benchmark:native-transcript
```

Without Cargo, the build uses the TypeScript fallback and skips staging the Rust
preview executable. The `.node` addon and Rust executable are local build
artifacts ignored by Git. CI builds both artifacts for `linux-x64`,
`linux-arm64`, `darwin-arm64`, `darwin-x64`, and `win32-x64`. The tagged npm
release workflow downloads all five platform artifacts before packaging; a
real tag run is still required to verify the published package end-to-end.

## Performance measurement rules

- Measure startup separately from interactive runtime behavior.
- Benchmark both append/update work and snapshot reads, including the N-API
  serialization boundary.
- Use identical event sequences and assert that TypeScript and Rust snapshots
  are equal before comparing timings.
- Record peak RSS and CPU on a real long-running session before claiming an
  overall application memory or CPU reduction.
- Keep a migration only when end-to-end measurements improve and behavior stays
  compatible.

The `--help` baseline on the initial branch checkout was approximately 167 MiB
maximum RSS and 0.82 seconds elapsed. That command exits before creating agent
transcripts, so this transcript-store migration is not expected to change that
startup figure. The later runtime/UI phases are necessary to materially reduce
the application's baseline runtime footprint.

On the development Mac (Apple Silicon), the synthetic 4,502-event streaming
benchmark ran in 34.66–35.36 ms in TypeScript and 27.41–27.93 ms through the
Rust addon (about 1.24×–1.29× faster across three runs). This is a microbenchmark
for the transcript path, not an end-to-end agent or memory benchmark.