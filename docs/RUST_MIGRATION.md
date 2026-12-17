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
| 2 | Context estimation, conversation compaction, and session repair/history search | Rust prototypes exist, but the live runtime keeps these operations in TypeScript because the JSON/N-API bridge was slower in local benchmarks. |
| 3 | Provider streaming and tool/process execution hot paths | Not yet migrated in the live runtime. The Anthropic LF/CRLF data-line parsing bug is fixed in TypeScript; provider HTTP/SSE, process execution, terminal output, and tool dispatch remain TypeScript after native bridge benchmarks regressed. |
| 4 | Replace the JavaScript terminal UI/runtime and remove Bun from the shipped executable | Not implemented. This is the largest remaining migration and the main prerequisite for reducing idle runtime memory. |
| 5 | Cross-platform packaging and release automation | CI and npm-release matrices added for Linux x64/ARM64, macOS ARM64/x64, and Windows x64. Whole-process CPU/RSS gates and a real release run remain outstanding. |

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
cost dominated the small TypeScript loops.

On the development Mac, a synthetic 150-message context-estimation workload
took 5.84 ms for 500 TypeScript calls versus 386.54 ms for the Rust JSON bridge.
A 900-message compaction workload took 1.24 ms/op in TypeScript versus 3.43
ms/op in Rust. For 1,800 messages, Rust session repair took 244.19 ms versus
4.61 ms in TypeScript across 100 runs; archive search took 177.80 ms versus
23.35 ms. These are microbenchmarks, not application-wide measurements, but
they are enough to reject the current bridge-based route. Keep those algorithms
in TypeScript until a standalone Rust runtime can pass structured data without
the extra JSON round trip.

## Provider streaming and process boundaries

Provider HTTP transport and event framing remain in TypeScript: the OpenAI SDK
owns OpenAI-compatible streaming and the existing Fetch reader owns Anthropic
streaming. The Anthropic data-line parser now correctly handles LF and CRLF
event headers. A Rust SSE framing prototype was measured but not retained in
the live runtime: for 12,000 events (1.5 MB split into 8 KB chunks), TypeScript
framing took 20.53 ms versus 329.24 ms through the Rust/N-API bridge.

Terminal output capture and retention also remain in TypeScript. Benchmarks
showed the N-API output-buffer bridge slower than the existing bounded
string-tail implementation for both small and large streams, so that prototype
was removed. Node's `spawn`, process-group termination, Windows `taskkill`,
tool validation, approval gates, and orchestration remain in TypeScript.

Build with Rust installed:

```sh
cargo test --manifest-path native/termo-core/Cargo.toml
bun run build
bun run typecheck
bun run test
bun run benchmark:native-transcript
```

Without Cargo, the build uses the TypeScript fallback. The `.node` addon is a
local build artifact and is ignored by Git. CI builds separate Node-API addons
for `linux-x64`, `linux-arm64`, `darwin-arm64`, `darwin-x64`, and `win32-x64`.
The tagged npm release workflow downloads all five artifacts before packaging;
a real tag run is still required to verify the published package end-to-end.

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