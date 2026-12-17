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
| 0 | Establish correctness baseline and startup measurement | Complete: 65 test files / 616 tests, type-check clean; `--help` baseline recorded separately. |
| 1 | Native bounded per-agent transcript store | Implemented on this branch; native tests and TypeScript regression suite pass. |
| 2 | Profile long-session context estimation, compaction, and session serialization; migrate only measured hot paths | Not started. |
| 3 | Replace runtime orchestration and tool/process lifecycle with Rust modules while keeping provider/tool contracts stable | Not started. |
| 4 | Replace the JavaScript terminal UI/runtime and remove Bun from the shipped executable | Not started; required for the largest baseline memory reduction. |
| 5 | Cross-platform packaging, CI artifacts, and before/after CPU/RSS gates | Not started. |

## Phase 1: transcript store

`native/termo-core` owns each agent's bounded event transcript in a Rust
`VecDeque`. Byte totals are maintained incrementally when entries are added,
changed, or removed. This replaces the TypeScript reducer's repeated array
copies and full transcript byte-count scans on every streaming update.

The public TypeScript `AgentTranscriptStore` contract remains unchanged. The
existing pure reducer stays in place as a fallback and as a reference for parity
tests. The addon returns snapshots as JSON so the existing UI can consume the
same entry shape.

Build with Rust installed:

```sh
cargo test --manifest-path native/termo-core/Cargo.toml
bun run build
bun run typecheck
bun run test
bun run benchmark:native-transcript
```

Without Cargo, the build uses the TypeScript fallback. The `.node` addon is a
local build artifact and is ignored by Git. Release automation still needs to
produce/install matching artifacts for each supported OS/architecture; a
single macOS ARM build must not be distributed as a universal binary.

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