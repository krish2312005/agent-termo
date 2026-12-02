import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { executeTool } from '../../src/tools/index.js';

const roots: string[] = [];

function temporaryRoot(): string {
  const root = mkdtempSync(join(tmpdir(), 'agent-termo-memory-'));
  roots.push(root);
  return root;
}

afterEach(() => {
  for (const root of roots.splice(0)) rmSync(root, { recursive: true, force: true });
});

describe('project memory persistence', () => {
  it('creates docs/MEMORY.md and appends a durable entry through memory:remember', async () => {
    const projectRoot = temporaryRoot();
    const result = await executeTool(
      'memory:remember',
      { entry: 'The project uses a typed service layer for API persistence.' },
      projectRoot,
    );
    const memoryPath = join(projectRoot, 'docs', 'MEMORY.md');

    expect(result.success).toBe(true);
    expect(result.output).toContain('docs/MEMORY.md');
    expect(existsSync(memoryPath)).toBe(true);
    expect(readFileSync(memoryPath, 'utf8')).toContain(
      'The project uses a typed service layer for API persistence.',
    );
  });

  it('returns a failed tool result instead of claiming success when the memory path is not writable', async () => {
    const container = temporaryRoot();
    const projectRoot = join(container, 'project-root-file');
    writeFileSync(projectRoot, 'not a directory', 'utf8');

    const result = await executeTool(
      'memory:remember',
      { entry: 'This entry cannot be persisted.' },
      projectRoot,
    );

    expect(result.success).toBe(false);
    expect(result.error).toContain('Could not save project memory');
    expect(result.error).toContain('docs/MEMORY.md');
  });
});
