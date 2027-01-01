#!/usr/bin/env node
// 本地测试用假 MCP stdio 服务器（仅测试夹具，不是产品代码）。
// 用法：node fake-mcp-server.mjs <stdio|slow|error|garbage|exit> [expectedCwd]
import { spawn } from 'node:child_process';
import { writeFileSync } from 'node:fs';

const mode = process.argv[2] || 'stdio';
const expectCwd = process.argv[3] || '';
let buffer = '';

function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n');
}

function handle(message) {
  if (message.method === 'initialize') {
    if (mode === 'error') {
      send({ jsonrpc: '2.0', id: message.id, error: { code: -32000, message: 'boom' } });
      return;
    }
    if (process.env.FAKE_MCP_TOKEN !== 'resolved-secret') {
      send({ jsonrpc: '2.0', id: message.id, error: { code: -32001, message: 'missing token env' } });
      return;
    }
    if (expectCwd) {
      const actual = process.cwd().replace(/\\/g, '/').toLowerCase();
      const expected = expectCwd.replace(/\\/g, '/').toLowerCase();
      if (actual !== expected) {
        send({ jsonrpc: '2.0', id: message.id, error: { code: -32002, message: `wrong cwd ${actual}` } });
        return;
      }
    }
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        protocolVersion: '2025-06-18',
        capabilities: { tools: {} },
        serverInfo: { name: 'fake-mcp', version: '1.0.0' },
      },
    });
    return;
  }
  if (message.method === 'notifications/initialized') {
    return;
  }
  if (message.method === 'tools/list') {
    if (mode === 'bad-tools') {
      send({ jsonrpc: '2.0', id: message.id, result: {} });
      return;
    }
    const cursor = message.params && message.params.cursor;
    if (!cursor) {
      send({
        jsonrpc: '2.0',
        id: message.id,
        result: {
          tools: [
            { name: 'alpha', description: 'Alpha tool' },
            { name: 'beta', description: 'Beta tool' },
          ],
          nextCursor: 'page-2',
        },
      });
    } else if (cursor === 'page-2') {
      send({
        jsonrpc: '2.0',
        id: message.id,
        result: { tools: [{ name: 'gamma', description: 'Gamma tool' }] },
      });
    } else {
      send({ jsonrpc: '2.0', id: message.id, error: { code: -32602, message: 'bad cursor' } });
    }
    return;
  }
  if (message.id !== undefined) {
    send({ jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'method not found' } });
  }
}

if (mode === 'slow') {
  const pidFile = process.env.FAKE_MCP_PID_FILE;
  const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], {
    stdio: 'ignore',
    windowsHide: true,
  });
  if (pidFile) {
    writeFileSync(pidFile, String(child.pid));
  }
  process.stdin.resume();
  setInterval(() => {}, 1000);
} else if (mode === 'exit') {
  process.stderr.write('fatal: missing dependency\n');
  process.exit(2);
} else if (mode === 'garbage') {
  process.stdout.write('this is not json-rpc\n');
  process.exit(3);
} else {
  process.stdin.setEncoding('utf8');
  process.stdin.on('data', (chunk) => {
    buffer += chunk;
    let newline;
    while ((newline = buffer.indexOf('\n')) >= 0) {
      const line = buffer.slice(0, newline).trim();
      buffer = buffer.slice(newline + 1);
      if (!line) continue;
      let message;
      try {
        message = JSON.parse(line);
      } catch {
        continue;
      }
      handle(message);
    }
  });
  process.stdin.on('end', () => process.exit(0));
  process.stdin.resume();
}
