import { createRequire } from 'node:module';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export interface NativeTranscriptStore {
	append(eventJson: string): void;
	get(agentId: string): string;
	clearAgent(agentId: string): boolean;
	clearAll(): string;
}

export interface NativeContextEngine {
	estimateContextTokens(messagesJson: string, toolsJson: string | null, calibrationFactor: number): number;
	makeContextCompactionSnapshot(messagesJson: string, keepRecentTurns: number): string | null;
}

export interface NativeSessionEngine {
	repairSessionMessages(messagesJson: string): string;
	searchSessionMessages(messagesJson: string, archiveJsonl: string | null, query: string, limit: number, sessionId: string, title: string): string;
}

interface NativeModule {
	NativeTranscriptStore: new () => NativeTranscriptStore;
	estimateContextTokens?: NativeContextEngine['estimateContextTokens'];
	makeContextCompactionSnapshot?: NativeContextEngine['makeContextCompactionSnapshot'];
	repairSessionMessages?: NativeSessionEngine['repairSessionMessages'];
	searchSessionMessages?: NativeSessionEngine['searchSessionMessages'];
}

let loadedModule: NativeModule | null | undefined;

function loadNativeModule(): NativeModule | undefined {
	if (loadedModule !== undefined) return loadedModule ?? undefined;
	const require = createRequire(import.meta.url);
	const directory = dirname(fileURLToPath(import.meta.url));
	const filename = `termo_core.${process.platform}-${process.arch}.node`;
	const candidates = [
		resolve(directory, '../../native/termo-core', filename),
		resolve(directory, '../native/termo-core', filename),
	];
	for (const candidate of candidates) {
		try {
			loadedModule = require(candidate) as NativeModule;
			return loadedModule;
		} catch (error) {
			if (error && typeof error === 'object' && 'code' in error && error.code !== 'MODULE_NOT_FOUND') {
				throw error;
			}
		}
	}
	loadedModule = null;
	return undefined;
}

/** Load the optional in-process Rust addon; source-only installs keep the TS implementation. */
export function createNativeTranscriptStore(): NativeTranscriptStore | undefined {
	const native = loadNativeModule();
	return native ? new native.NativeTranscriptStore() : undefined;
}

/** Context estimation/compaction functions are optional until all packaged targets include them. */
export function getNativeContextEngine(): NativeContextEngine | undefined {
	const native = loadNativeModule();
	if (!native?.estimateContextTokens || !native.makeContextCompactionSnapshot) return undefined;
	return {
		estimateContextTokens: native.estimateContextTokens.bind(native),
		makeContextCompactionSnapshot: native.makeContextCompactionSnapshot.bind(native),
	};
}

/** Session parsing/search helpers run in the same native library as the context engine. */
export function getNativeSessionEngine(): NativeSessionEngine | undefined {
	const native = loadNativeModule();
	if (!native?.repairSessionMessages || !native.searchSessionMessages) return undefined;
	return {
		repairSessionMessages: native.repairSessionMessages.bind(native),
		searchSessionMessages: native.searchSessionMessages.bind(native),
	};
}
