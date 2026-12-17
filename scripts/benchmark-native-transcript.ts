import assert from 'node:assert/strict';
import { performance } from 'node:perf_hooks';
import {
	applyTranscriptEvent,
	type AgentTranscriptEntry,
	type AgentTranscriptEvent,
} from '../src/runtime/agent-transcript.js';
import { createNativeTranscriptStore } from '../src/runtime/native-transcript.js';

const native = createNativeTranscriptStore();
if (!native) {
	throw new Error('Build the native addon first with `bun run build`.');
}

const events: AgentTranscriptEvent[] = [];
for (let index = 0; index < 400; index++) {
	events.push({ type: 'user', agentId: 'benchmark', text: `history ${index}`, at: index });
}
events.push({ type: 'assistant.start', agentId: 'benchmark', messageId: 'stream', at: 401 });
for (let index = 0; index < 4_100; index++) {
	events.push({ type: 'assistant.delta', agentId: 'benchmark', messageId: 'stream', text: 'ab', at: 402 + index });
}
events.push({ type: 'assistant.end', agentId: 'benchmark', messageId: 'stream', finalText: 'final answer', at: 4_502 });

function runTypeScript(): AgentTranscriptEntry[] {
	let entries: AgentTranscriptEntry[] = [];
	for (let index = 0; index < events.length; index++) {
		entries = applyTranscriptEvent(entries, events[index]!);
		if (index % 128 === 0) void [...entries];
	}
	return entries;
}

function runRust(): AgentTranscriptEntry[] {
	const store = createNativeTranscriptStore();
	if (!store) throw new Error('Native addon became unavailable.');
	for (let index = 0; index < events.length; index++) {
		store.append(JSON.stringify(events[index]));
		if (index % 128 === 0) void JSON.parse(store.get('benchmark'));
	}
	return JSON.parse(store.get('benchmark')) as AgentTranscriptEntry[];
}

function measure(label: string, run: () => AgentTranscriptEntry[]): { label: string; ms: number } {
	const start = performance.now();
	const result = run();
	const ms = performance.now() - start;
	assert.equal(result.at(-1)?.text, 'final answer');
	return { label, ms };
}

// Warm the addon and JIT before collecting the measured runs.
runTypeScript();
runRust();

const typescript = measure('TypeScript reducer', runTypeScript);
const rust = measure('Rust addon + N-API', runRust);
assert.deepEqual(runRust(), runTypeScript(), 'Native and TypeScript transcript snapshots must match.');

console.log(`Workload: ${events.length.toLocaleString()} events, 400 prior entries, snapshots every 128 events`);
console.log(`${typescript.label}: ${typescript.ms.toFixed(2)} ms`);
console.log(`${rust.label}: ${rust.ms.toFixed(2)} ms`);
console.log(`Relative speed: ${(typescript.ms / rust.ms).toFixed(2)}x`);