import { createRequire } from 'node:module';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export interface NativeTranscriptStore {
	append(eventJson: string): void;
	get(agentId: string): string;
	clearAgent(agentId: string): boolean;
	clearAll(): string;
}

interface NativeModule {
	NativeTranscriptStore: new () => NativeTranscriptStore;
}

/** Load the optional in-process Rust addon; source-only installs keep the TS implementation. */
export function createNativeTranscriptStore(): NativeTranscriptStore | undefined {
	const require = createRequire(import.meta.url);
	const directory = dirname(fileURLToPath(import.meta.url));
	const filename = `termo_core.${process.platform}-${process.arch}.node`;
	const candidates = [
		resolve(directory, '../../native/termo-core', filename),
		resolve(directory, '../native/termo-core', filename),
	];
	for (const candidate of candidates) {
		try {
			const native = require(candidate) as NativeModule;
			return new native.NativeTranscriptStore();
		} catch (error) {
			if (error && typeof error === 'object' && 'code' in error && error.code !== 'MODULE_NOT_FOUND') {
				throw error;
			}
		}
	}
	return undefined;
}