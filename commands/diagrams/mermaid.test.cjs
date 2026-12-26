const { test } = require('node:test');
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');

function sandbox(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'member-diagram-'));
  t.after(() => fs.rmSync(dir, {recursive: true, force: true}));
  const run = (...args) => spawnSync(process.execPath, [path.join(__dirname, 'mermaid.cjs'), ...args],
    { cwd: dir, encoding: 'utf8', env: { PATH: '', PELE_VENDOR_DIR: '/missing' } });
  return {dir, run};
}

test('local renderer checks and exports Markdown without a browser or a global renderer', t => {
  const { dir, run } = sandbox(t);
  const block = '```mermaid\nflowchart LR\n  A --> B\n```\n';
  fs.writeFileSync(path.join(dir, 'notes.md'), block + block);
  assert.equal(run('--check', 'notes.md').status, 0);
  assert.deepEqual(fs.readdirSync(dir), ['notes.md']);
  const result = run('-t', 'dark', 'notes.md', '-o', 'out');
  assert.equal(result.status, 0, result.stderr);
  for (const i of [1, 2]) {
    const svg = fs.readFileSync(path.join(dir, 'out', 'notes-' + i + '.svg'), 'utf8');
    assert.match(svg, /^<svg /);
    assert.doesNotMatch(svg, /<script/i);
  }
});

test('empty and malformed inputs fail and existing files survive output collisions', t => {
  const {dir, run} = sandbox(t);
  fs.writeFileSync(path.join(dir, 'empty.md'), 'hello');
  assert.equal(run('--check', 'empty.md').status, 4);
  const src = path.join(dir, 'map.mmd');
  fs.writeFileSync(src, 'unknown-diagram');
  assert.equal(run('--check', 'map.mmd').status, 4);
  const text = 'flowchart LR\n A --> B';
  fs.writeFileSync(src, text);
  assert.equal(run('map.mmd', '-o', 'map.mmd').status, 5);
  assert.equal(fs.readFileSync(src, 'utf8'), text);
});
