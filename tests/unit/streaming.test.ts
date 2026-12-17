import { describe, expect, it } from 'vitest';
import { extractSseDataLine, splitSseEvents, ToolCallStreamAccumulator } from '../../src/llm/client.js';

describe('Anthropic server-sent events', () => {
  it('extracts data when an event header precedes it with LF or CRLF separators', () => {
    expect(extractSseDataLine('event: content_block_delta\ndata: {"type":"content_block_delta"}'))
      .toBe('data: {"type":"content_block_delta"}');
    expect(extractSseDataLine('event: message_start\r\ndata: {"type":"message_start"}'))
      .toBe('data: {"type":"message_start"}');
    expect(extractSseDataLine(': keepalive\n\n')).toBeUndefined();
  });

  it('splits LF and CRLF event boundaries across fragmented reads', () => {
    const first = splitSseEvents('event: one\r\ndata: first\r\n\r');
    expect(first.events).toEqual([]);
    expect(first.remainder).toBe('event: one\r\ndata: first\r\n\r');

    const second = splitSseEvents(first.remainder + '\nevent: two\ndata: second\n\npartial');
    expect(second.events).toEqual([
      'event: one\r\ndata: first',
      'event: two\ndata: second',
    ]);
    expect(second.remainder).toBe('partial');
  });
});

describe('streamed tool-call parsing', () => {
  it('joins fragmented names, IDs, and JSON arguments by tool index', () => {
    const calls = new ToolCallStreamAccumulator();
    calls.add({ index: 0, id: 'call_1', function: { name: 'file_', arguments: '{"path":' } });
    calls.add({ index: 0, function: { name: 'read', arguments: '"src/main.ts"}' } });
    calls.add({ index: 1, id: 'call_2', function: { name: 'grep', arguments: '{"pattern":"plan"}' } });

    expect(calls.toToolCalls()).toEqual([
      { id: 'call_1', name: 'file:read', arguments: { path: 'src/main.ts' } },
      { id: 'call_2', name: 'grep', arguments: { pattern: 'plan' } },
    ]);
  });

  it('keeps incomplete arguments available as raw input rather than dropping the call', () => {
    const calls = new ToolCallStreamAccumulator();
    calls.add({ index: 0, id: 'call_1', function: { name: 'file_read', arguments: '{"path":' } });
    expect(calls.toToolCalls()[0]?.arguments).toEqual({ _raw: '{"path":' });
  });
});
