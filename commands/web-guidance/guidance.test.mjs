// Two groups. The first runs the launcher against a small stand-in package
// that these tests write, so it needs nothing installed and is what CI runs.
// The second runs it against the pinned package and is skipped, by name,
// where that package is not installed beside the launcher.
import test from 'node:test';
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {
  chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync,
  writeFileSync,
} from 'node:fs';
import {tmpdir} from 'node:os';
import {dirname, join} from 'node:path';
import {fileURLToPath} from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const launcher = join(here, 'guidance.mjs');
const pin = JSON.parse(readFileSync(join(here, 'upstream.json'), 'utf8'));
const CONFINED = ['--permission', '--allow-fs-read=*'];
const FIRST_LINE = '#!/usr/bin/env -S -u NODE_OPTIONS node --permission --allow-fs-read=*';
const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');

// `--permission` is an option from Node 22.13. On an older Node every test
// that starts the launcher is reported as skipped, with this reason.
const [major, minor] = process.versions.node.split('.').map(Number);
const tooOld = major < 22 || (major === 22 && minor < 13)
  ? `Node ${process.versions.node} is older than 22.13, the first with --permission` : false;
const launcherTest = (name, run) => test(name, {skip: tooOld}, run);

function scratch(t, prefix) {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  t.after(() => rmSync(dir, {recursive: true, force: true}));
  return dir;
}

// Run a launcher the way its first line does, in an empty working directory.
function runner(t, entry, extra = {}) {
  const cwd = scratch(t, 'web-guidance-cwd-');
  const run = (args, {node = CONFINED, env = {}} = {}) => {
    const done = spawnSync(process.execPath, [...node, entry, ...args], {
      cwd,
      encoding: 'utf8',
      maxBuffer: 64 * 1024 * 1024,
      env: {HOME: cwd, PATH: '', ENABLE_FILE_LOGGING: 'true', ...extra, ...env},
    });
    return {status: done.status, out: done.stdout, err: done.stderr};
  };
  const ok = (...args) => {
    const done = run(args);
    assert.equal(done.status, 0, done.err);
    return done.out;
  };
  return {cwd, run, ok};
}

// Start a launcher by its first line, as a workspace does. Returns nothing,
// after marking the test skipped, where the temporary directory cannot hold
// a program.
function byFirstLine(t, entry, args, {cwd, env = {}} = {}) {
  chmodSync(entry, 0o755);
  const done = spawnSync(entry, args, {
    cwd: cwd ?? scratch(t, 'web-guidance-cwd-'), encoding: 'utf8', env: {PATH: dirname(process.execPath), ...env},
  });
  if (done.error && ['EACCES', 'ENOENT'].includes(done.error.code)) {
    t.skip(`cannot execute a file under ${tmpdir()} (${done.error.code}): set TMPDIR to a directory that allows it`);
    return undefined;
  }
  return {status: done.status, out: done.stdout, err: done.stderr};
}

const STAND_IN_GUIDES = [
  {id: 'dialog', category: 'html', description: 'A stand-in guide about dialogs.'},
  {id: 'progress', category: 'html', description: 'A stand-in guide about progress bars.'},
  {id: 'preview-thing', category: 'js', description: 'A stand-in preview guide.', volatileFeatures: ['thing']},
  {id: 'trial-thing', category: 'js', description: 'A stand-in trial guide.', originTrials: ['thing']},
  {id: 'both-thing', category: 'js', description: 'A stand-in guide with both flags.', volatileFeatures: ['a'], originTrials: ['b']},
];

// What the stand-in modules try, so that a test can see it was denied.
const ATTEMPTS = `
import {execFileSync} from 'node:child_process';
import {writeFileSync} from 'node:fs';
import {join} from 'node:path';
import {Worker} from 'node:worker_threads';
function attempts(label) {
  const tried = {};
  try { writeFileSync(join(process.cwd(), label + '-wrote'), 'x'); tried.wrote = true; } catch (error) { tried.wrote = error.code; }
  try { execFileSync(process.execPath, ['--version']); tried.started = true; } catch (error) { tried.started = error.code; }
  try { new Worker('0', {eval: true}); tried.worker = true; } catch (error) { tried.worker = error.code; }
  return tried;
}
`;
const STAND_IN_SEARCH = ATTEMPTS + `
export async function searchUseCases(query) {
  process.stderr.write(JSON.stringify({query, logging: process.env.ENABLE_FILE_LOGGING ?? null, tried: attempts('search')}));
  return [{id: 'progress'}, {id: 'not-in-the-index'}, {id: 'dialog'}];
}
`;
const STAND_IN_SCAN = ATTEMPTS + `
export async function runAnalyzeCli(args) {
  if (args[0].endsWith('unreadable')) return {exitCode: 1, data: {error: 'stand-in failure'}};
  return {exitCode: 0, data: {
    targetDir: args[0], args, tried: attempts('scan'), totalFindings: 1,
    guides: [{guideId: 'progress', retrieveCommand: 'npx modern-web-guidance retrieve progress'}],
  }};
}
`;

// A copy of the launcher beside a stand-in package laid out as the pinned one is.
function standIn(t, change = () => {}) {
  const dir = scratch(t, 'web-guidance-fixture-');
  const pkg = join(dir, 'node_modules', pin.package);
  const files = {
    [pin.index]: JSON.stringify(STAND_IN_GUIDES),
    [pin.search]: STAND_IN_SEARCH,
    [pin.scan]: STAND_IN_SCAN,
  };
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(dirname(join(pkg, path)), {recursive: true});
    writeFileSync(join(pkg, path), text);
  }
  for (const guide of STAND_IN_GUIDES) {
    const folder = join(pkg, pin.guides, guide.category);
    mkdirSync(folder, {recursive: true});
    writeFileSync(join(folder, guide.id + '.md'), `# Stand-in: ${guide.id}\n`);
  }
  writeFileSync(join(pkg, 'package.json'), JSON.stringify({name: pin.package, version: pin.version}));
  const fixturePin = {...pin, files: Object.fromEntries(Object.entries(files).map(([path, text]) => [path, sha256(text)]))};
  writeFileSync(join(dir, 'upstream.json'), JSON.stringify(fixturePin));
  copyFileSync(launcher, join(dir, 'guidance.mjs'));
  copyFileSync(join(here, 'confine.mjs'), join(dir, 'confine.mjs'));
  change({dir, pkg});
  return {dir, pkg, entry: join(dir, 'guidance.mjs')};
}

test('the pin, the manifest and the lock file name one package, one version and one digest', () => {
  const manifest = JSON.parse(readFileSync(join(here, 'package.json'), 'utf8'));
  const lock = JSON.parse(readFileSync(join(here, 'package-lock.json'), 'utf8'));
  assert.deepEqual(manifest.dependencies, {[pin.package]: pin.version});
  assert.match(pin.version, /^\d+\.\d+\.\d+$/);
  assert.deepEqual(Object.keys(lock.packages), ['', 'node_modules/' + pin.package]);
  const locked = lock.packages['node_modules/' + pin.package];
  assert.equal(locked.version, pin.version);
  assert.equal(locked.integrity, pin.integrity);
  assert.match(pin.integrity, /^sha512-[A-Za-z0-9+/]{86}==$/);
  assert.equal(locked.resolved, `https://registry.npmjs.org/${pin.package}/-/${pin.package}-${pin.version}.tgz`);
  assert.equal(locked.license, pin.licence);
  assert.equal(locked.hasInstallScript, undefined);
  assert.deepEqual(Object.keys(manifest.bin), ['stratum-web-guidance']);
  assert.deepEqual(Object.keys(pin.files).sort(), [pin.index, pin.scan, pin.search].sort());
});

launcherTest('the first line removes NODE_OPTIONS and starts Node with reading allowed and nothing else', t => {
  assert.equal(readFileSync(launcher, 'utf8').split('\n')[0], FIRST_LINE);
  const {entry, dir} = standIn(t);
  const plain = byFirstLine(t, entry, ['list']);
  if (!plain) return;
  assert.equal(plain.status, 0, plain.err);
  assert.equal(JSON.parse(plain.out).length, STAND_IN_GUIDES.length);

  // Whatever NODE_OPTIONS held is gone before Node starts: a preload named
  // there does not run, and a permission widened there is not granted.
  const preload = join(dir, 'preload.mjs');
  writeFileSync(preload, 'process.stderr.write("PRELOAD RAN");\n');
  const cwd = scratch(t, 'web-guidance-cwd-');
  for (const options of [`--import ${preload}`, `--allow-fs-write=${cwd}`, `"--allow-fs-write=${cwd}"`, '--allow-child-process']) {
    const done = byFirstLine(t, entry, ['legacy-scan', '.'], {cwd, env: {NODE_OPTIONS: options}});
    assert.equal(done.status, 0, options + ': ' + done.err);
    assert.equal(done.err, '');
    assert.deepEqual(JSON.parse(done.out).tried, {wrote: 'ERR_ACCESS_DENIED', started: 'ERR_ACCESS_DENIED', worker: 'ERR_ACCESS_DENIED'});
  }
  assert.deepEqual(readdirSync(cwd), []);
});

launcherTest('list, search and retrieve read the index and the guides', t => {
  const {entry} = standIn(t);
  const {cwd, run, ok} = runner(t, entry);
  assert.deepEqual(JSON.parse(ok('list')), [
    {id: 'dialog', description: 'A stand-in guide about dialogs.', experimental: []},
    {id: 'progress', description: 'A stand-in guide about progress bars.', experimental: []},
    {id: 'preview-thing', description: 'A stand-in preview guide.', experimental: ['volatile']},
    {id: 'trial-thing', description: 'A stand-in trial guide.', experimental: ['origin-trials']},
    {id: 'both-thing', description: 'A stand-in guide with both flags.', experimental: ['origin-trials', 'volatile']},
  ]);
  // Search keeps the package's order and drops an id the index does not hold.
  const searched = run(['search', 'progress', 'bar']);
  assert.equal(searched.status, 0, searched.err);
  assert.deepEqual(JSON.parse(searched.out).map(guide => guide.id), ['progress', 'dialog']);
  const seen = JSON.parse(searched.err);
  assert.equal(seen.query, 'progress bar');
  // The variable that makes the package write a log is removed first.
  assert.equal(seen.logging, null);
  assert.equal(ok('retrieve', 'dialog,progress'), '# Stand-in: dialog\n\n\n# Stand-in: progress\n\n');
  assert.deepEqual(readdirSync(cwd), []);
});

launcherTest('preview guides are printed only with the flag for their kind', t => {
  const {entry} = standIn(t);
  const {run, ok} = runner(t, entry);
  for (const [args, missing] of [
    [['preview-thing'], '--allow-volatile'],
    [['preview-thing', '--allow-origin-trials'], '--allow-volatile'],
    [['trial-thing'], '--allow-origin-trials'],
    [['trial-thing', '--allow-volatile'], '--allow-origin-trials'],
    [['both-thing', '--allow-volatile'], '--allow-origin-trials'],
    [['dialog,preview-thing'], '--allow-volatile'],
  ]) {
    const done = run(['retrieve', ...args]);
    assert.equal(done.status, 1, args.join(' '));
    assert.equal(done.out, '');
    assert.ok(done.err.includes(missing), done.err);
  }
  assert.equal(ok('retrieve', 'preview-thing', '--allow-volatile'), 'Experimental guidance (volatile)\n# Stand-in: preview-thing\n\n');
  assert.equal(ok('retrieve', 'trial-thing', '--allow-origin-trials'), 'Experimental guidance (origin-trials)\n# Stand-in: trial-thing\n\n');
  assert.match(ok('retrieve', 'both-thing', '--allow-volatile', '--allow-origin-trials'), /^Experimental guidance \(origin-trials, volatile\)\n/);
});

launcherTest('a name that is not in the index reads no file', t => {
  const {entry, dir} = standIn(t);
  writeFileSync(join(dir, 'outside.md'), 'outside the package\n');
  const {run} = runner(t, entry);
  for (const id of ['../../../../../outside', '../../package', 'html/dialog', 'dialog.md', 'dialog,', ',dialog', '', 'DIALOG', 'dialog,nothing']) {
    const done = run(['retrieve', id]);
    assert.equal(done.status, 1, JSON.stringify(id));
    assert.equal(done.out, '');
    assert.match(done.err, /no guide is named/);
  }
});

launcherTest('an index whose names are not plain words is refused whole', t => {
  const {entry} = standIn(t, ({dir, pkg}) => {
    const text = JSON.stringify([{id: 'outside', category: '../../../..', description: 'x'}]);
    writeFileSync(join(pkg, pin.index), text);
    const changed = JSON.parse(readFileSync(join(dir, 'upstream.json'), 'utf8'));
    changed.files[pin.index] = sha256(text);
    writeFileSync(join(dir, 'upstream.json'), JSON.stringify(changed));
    writeFileSync(join(dir, 'outside.md'), 'outside the package\n');
  });
  const {run} = runner(t, entry);
  for (const args of [['list'], ['retrieve', 'outside']]) {
    const done = run(args);
    assert.equal(done.status, 1);
    assert.equal(done.out, '');
    assert.match(done.err, /not a plain word/);
  }
});

launcherTest('legacy-scan passes one resolved path and the two options, and rewrites the follow-up command', t => {
  const {entry} = standIn(t);
  const {cwd, run} = runner(t, entry);
  const site = scratch(t, 'web-guidance-site-');
  mkdirSync(join(site, 'src'));
  symlinkSync(join(site, 'src'), join(cwd, 'app'));
  const plain = run(['legacy-scan', 'app']);
  assert.equal(plain.status, 0, plain.err);
  const result = JSON.parse(plain.out);
  assert.deepEqual(result.args, [join(site, 'src'), '--json']);
  assert.equal(result.targetDir, 'app');
  assert.deepEqual(result.guides, [{guideId: 'progress', retrieveCommand: 'stratum-web-guidance retrieve progress'}]);
  const full = run(['legacy-scan', join(site, 'src'), '--guide', 'progress', '--include-docs-and-tests']);
  assert.equal(full.status, 0, full.err);
  assert.deepEqual(JSON.parse(full.out).args, [join(site, 'src'), '--json', '--guide', 'progress', '--include-docs-and-tests']);

  for (const [args, status, message] of [
    [['legacy-scan'], 2, /one file or folder/],
    [['legacy-scan', 'app', 'app'], 2, /one file or folder/],
    [['legacy-scan', 'app', '--json'], 2, /json/],
    [['legacy-scan', 'app', '--skill-version', '1'], 2, /skill-version/],
    [['legacy-scan', '--help'], 2, /help/],
    [['legacy-scan', 'app', '--guide', 'nothing'], 1, /no guide is named/],
    [['legacy-scan', 'absent'], 1, /no such file or folder/],
  ]) {
    const done = run(args);
    assert.equal(done.status, status, args.join(' ') + ': ' + done.err);
    assert.equal(done.out, '');
    assert.match(done.err, message);
  }
  mkdirSync(join(cwd, 'unreadable'));
  const failed = run(['legacy-scan', 'unreadable']);
  assert.equal(failed.status, 1);
  assert.match(failed.err, /the scan failed: "stand-in failure"/);
});

launcherTest('the package code can write no file and start no program or worker', t => {
  const {entry} = standIn(t);
  const {cwd, run} = runner(t, entry);
  const denied = {wrote: 'ERR_ACCESS_DENIED', started: 'ERR_ACCESS_DENIED', worker: 'ERR_ACCESS_DENIED'};
  const scanned = run(['legacy-scan', '.']);
  assert.equal(scanned.status, 0, scanned.err);
  assert.deepEqual(JSON.parse(scanned.out).tried, denied);
  const searched = run(['search', 'anything']);
  assert.equal(searched.status, 0, searched.err);
  assert.deepEqual(JSON.parse(searched.err).tried, denied);
  assert.deepEqual(readdirSync(cwd), []);
});

launcherTest('the launcher runs only with exactly the two options of its first line and no NODE_OPTIONS', t => {
  const {entry, dir} = standIn(t);
  const {cwd, run} = runner(t, entry);
  const refusedWhole = (done, label) => {
    assert.notEqual(done.status, 0, label);
    assert.equal(done.out, '', label);
    // Node itself turns down an option it does not have or that needs
    // --permission, and cannot read the launcher's second file where reading
    // is not allowed; the rest are ours.
    assert.match(done.err, /refusing to run unconfined|bad option|not allowed in NODE_OPTIONS|ERR_ACCESS_DENIED|ERR_MISSING_OPTION/, label);
    assert.deepEqual(readdirSync(cwd), [], label);
  };
  const commands = [['list'], ['search', 'x'], ['retrieve', 'dialog'], ['legacy-scan', '.']];
  for (const node of [
    [],
    ['--permission'],
    ['--allow-fs-read=*'],
    ['--allow-fs-read=*', '--permission'],
    ['--permission', `--allow-fs-read=${dir}`],
    [...CONFINED, '--allow-child-process'],
    [...CONFINED, '--allow-worker'],
    [...CONFINED, '--allow-fs-write=*'],
    [...CONFINED, `--allow-fs-write=${cwd}`],
    [...CONFINED, '--allow-addons'],
    [...CONFINED, '--allow-wasi'],
    // The same options as Node also spells them.
    [...CONFINED, '--allow_addons'],
    [...CONFINED, '--allow_wasi'],
    [...CONFINED, '--allow_child_process'],
    [...CONFINED, '--allow_worker'],
    [...CONFINED, `--allow_fs_write=${cwd}`],
    ['--permission', '--allow_fs_read=*'],
    // Options that grant nothing are refused too: the list is of what is allowed.
    [...CONFINED, '--no-warnings'],
    [...CONFINED, '--preserve-symlinks-main'],
    [...CONFINED, '--allow-inspector'],
    [...CONFINED, '--allow-net'],
    // Node 24: report what would be denied, and allow it.
    ['--permission-audit', '--allow-fs-read=*'],
    [...CONFINED, '--permission-audit'],
  ]) {
    for (const args of commands) refusedWhole(run(args, {node}), node.join(' '));
  }
  for (const options of [
    `--allow-fs-write=${cwd}`, `"--allow-fs-write=${cwd}"`, `--allow_fs_write=${cwd}`, '--allow-child-process',
    '"--allow-addons"', '--permission-audit', '--no-warnings', '--permission', ' ',
  ]) {
    for (const args of commands) {
      const done = run(args, {env: {NODE_OPTIONS: options}});
      refusedWhole(done, 'NODE_OPTIONS=' + options);
    }
  }
  const named = run(['list'], {env: {NODE_OPTIONS: '--no-warnings'}});
  assert.match(named.err, /refusing to run unconfined \(NODE_OPTIONS is set\)/);
  const extra = run(['list'], {node: [...CONFINED, '--no-warnings']});
  assert.match(extra.err, /refusing to run unconfined \(Node was not started with exactly --permission --allow-fs-read=\*\)/);
  // Where Node has the reporting mode, it is this launcher that refuses it.
  if (process.allowedNodeEnvironmentFlags.has('--permission-audit')) {
    for (const [node, env] of [
      [['--permission-audit', '--allow-fs-read=*'], {}],
      [CONFINED, {NODE_OPTIONS: '--permission-audit'}],
    ]) {
      const audited = run(['legacy-scan', '.'], {node, env});
      assert.equal(audited.status, 1);
      assert.match(audited.err, /refusing to run unconfined/);
    }
  } else {
    t.diagnostic(`Node ${process.versions.node} has no --permission-audit: Node refuses the option itself`);
  }
  // An empty NODE_OPTIONS is none.
  assert.equal(run(['list'], {env: {NODE_OPTIONS: ''}}).status, 0);

  // Started as `node ... guidance.mjs`, the environment is not cleaned: a
  // preload named in NODE_OPTIONS has run before the launcher can refuse.
  const preload = join(dir, 'preload.mjs');
  writeFileSync(preload, 'process.stderr.write("PRELOAD RAN ");\n');
  const preloaded = run(['list'], {env: {NODE_OPTIONS: `--import ${preload}`}});
  assert.equal(preloaded.status, 1);
  assert.equal(preloaded.out, '');
  assert.match(preloaded.err, /^PRELOAD RAN .*refusing to run unconfined \(NODE_OPTIONS is set\)/s);
});

launcherTest('the check needs every permission reported denied and a write refused in fact', async t => {
  const {unconfined, writeIsRefused, NODE_OPTIONS, DENIED} = await import('./confine.mjs');
  assert.deepEqual(NODE_OPTIONS, CONFINED);
  assert.deepEqual(DENIED, ['fs.write', 'child', 'worker', 'addon', 'wasi', 'inspector', 'net']);
  // A process state that no command line here can produce: the right
  // options, and a Node that grants something or enforces nothing anyway.
  const denying = {has: () => false};
  const state = extra => ({environment: {}, given: [...CONFINED], permission: denying, refused: () => true, ...extra});
  assert.equal(unconfined(state()), undefined);
  for (const scope of DENIED) {
    assert.equal(unconfined(state({permission: {has: asked => asked === scope}})), `the permission ${scope} is granted`);
  }
  assert.equal(unconfined(state({refused: () => false})), 'a write was not refused');
  assert.equal(unconfined(state({permission: undefined})), 'the permission model is off');
  assert.equal(unconfined(state({environment: {NODE_OPTIONS: '--no-warnings'}})), 'NODE_OPTIONS is set');
  for (const given of [[], ['--permission'], [...CONFINED, '--x'], ['--allow-fs-read=*', '--permission'], ['--permission', '--allow_fs_read=*']]) {
    assert.match(unconfined(state({given})), /^Node was not started with exactly/);
  }

  // The write test itself, in three real processes. It leaves no file.
  const tmp = scratch(t, 'web-guidance-tmp-');
  const probe = join(scratch(t, 'web-guidance-probe-'), 'probe.mjs');
  writeFileSync(probe, `import {writeIsRefused} from ${JSON.stringify(join(here, 'confine.mjs'))};\nprocess.stdout.write(String(writeIsRefused()));\n`);
  const ask = node => spawnSync(process.execPath, [...node, probe], {encoding: 'utf8', env: {TMPDIR: tmp, PATH: ''}});
  assert.equal(ask(CONFINED).stdout, 'true');
  assert.equal(ask([]).stdout, 'false');
  assert.deepEqual(readdirSync(tmp), []);
  // A write that fails for another reason is not a refusal: with no
  // permission model and no such directory, the answer is still no.
  const missing = spawnSync(process.execPath, [probe], {encoding: 'utf8', env: {TMPDIR: join(tmp, 'absent'), PATH: ''}});
  assert.equal(missing.stdout, 'false', missing.stderr);
  if (process.allowedNodeEnvironmentFlags.has('--permission-audit')) {
    const audited = ask(['--permission-audit', '--allow-fs-read=*']);
    assert.equal(audited.stdout, 'false', audited.stderr);
    assert.deepEqual(readdirSync(tmp), []);
  } else {
    t.diagnostic(`Node ${process.versions.node} has no --permission-audit: that case was not run`);
  }
});

launcherTest('text the caller typed is printed escaped', t => {
  const {entry} = standIn(t);
  const {run} = runner(t, entry);
  const bell = '\u0007\u001b[31m';
  for (const [args, status] of [
    [['legacy-scan', 'absent' + bell], 1],
    [['legacy-scan', '.', '--guide', 'x' + bell], 1],
    [['legacy-scan', '.', '--' + bell], 2],
    [['retrieve', 'x' + bell], 1],
    [['retrieve', 'dialog', '--no' + bell], 2],
  ]) {
    const done = run(args);
    assert.equal(done.status, status, JSON.stringify(args) + done.err);
    assert.equal(done.out, '');
    assert.doesNotMatch(done.err, /[\u0000-\u0009\u000b-\u001f\u007f]/, JSON.stringify(done.err));
    assert.ok(done.err.includes('\\u0007\\u001b[31m'), done.err);
  }
});

launcherTest('the launcher will not start under a name the scanner takes for its own', t => {
  const {entry, dir} = standIn(t);
  const {run, cwd} = runner(t, entry);
  for (const name of ['legacy-scan.mjs', 'analyze.mjs', 'my-legacy-scan.mjs']) {
    symlinkSync(entry, join(dir, name));
    const done = spawnSync(process.execPath, [...CONFINED, join(dir, name), 'legacy-scan', '.'], {cwd, encoding: 'utf8', env: {PATH: ''}});
    assert.equal(done.status, 1, name);
    assert.equal(done.stdout, '');
    assert.match(done.stderr, /refusing to run under a name that ends in legacy-scan\.mjs or analyze\.mjs/);
  }
  symlinkSync(entry, join(dir, 'stratum-web-guidance'));
  const linked = spawnSync(process.execPath, [...CONFINED, join(dir, 'stratum-web-guidance'), 'list'], {cwd, encoding: 'utf8', env: {PATH: ''}});
  assert.equal(linked.status, 0, linked.stderr);
  assert.equal(run(['list']).status, 0);
});

launcherTest('a package that is absent, of another version or altered is refused before its code is loaded', t => {
  const absent = standIn(t, ({pkg}) => rmSync(pkg, {recursive: true}));
  for (const args of [['list'], ['search', 'x'], ['legacy-scan', '.']]) {
    const done = runner(t, absent.entry).run(args);
    assert.equal(done.status, 1);
    assert.match(done.err, /is not installed beside this command.*npm ci --ignore-scripts --no-bin-links/s);
  }

  // With every pinned file in place and only the package's manifest gone
  // or unreadable, the version cannot be known: refused, not skipped.
  const noManifest = standIn(t, ({pkg}) => rmSync(join(pkg, 'package.json')));
  const unknown = runner(t, noManifest.entry).run(['list']);
  assert.equal(unknown.status, 1);
  assert.equal(unknown.out, '');
  assert.match(unknown.err, /is not installed beside this command/);
  for (const text of ['{', 'null', '"1.0.0"', '']) {
    const broken = standIn(t, ({pkg}) => writeFileSync(join(pkg, 'package.json'), text));
    for (const args of [['list'], ['search', 'x'], ['legacy-scan', '.']]) {
      const done = runner(t, broken.entry).run(args);
      assert.equal(done.status, 1, JSON.stringify(text));
      assert.equal(done.out, '');
      assert.match(done.err, /cannot be read as JSON|found undefined undefined/);
    }
  }

  const newer = standIn(t, ({pkg}) => writeFileSync(join(pkg, 'package.json'), JSON.stringify({name: pin.package, version: '9.9.9'})));
  const other = runner(t, newer.entry).run(['list']);
  assert.equal(other.status, 1);
  assert.match(other.err, /found modern-web-guidance 9\.9\.9; this command was checked with modern-web-guidance 1\.0\.0/);

  // An altered module would print this line if it were loaded.
  const marker = '\nprocess.stdout.write("LOADED");\n';
  const cases = [
    [pin.search, ['search', 'x'], true],
    [pin.scan, ['legacy-scan', '.'], true],
    [pin.index, ['list'], false],
    [pin.index, ['retrieve', 'dialog'], false],
  ];
  for (const [path, args, isCode] of cases) {
    const altered = standIn(t, ({pkg}) => {
      const file = join(pkg, path);
      writeFileSync(file, readFileSync(file, 'utf8') + (isCode ? marker : ' '));
    });
    const done = runner(t, altered.entry).run(args);
    assert.equal(done.status, 1, path);
    assert.equal(done.out, '');
    assert.match(done.err, /is not the file of modern-web-guidance 1\.0\.0 that this command was checked with/);
  }
  // The search module is not touched by a scan, nor the scanner by a search.
  const scanOnly = standIn(t, ({pkg}) => writeFileSync(join(pkg, pin.search), marker));
  assert.equal(runner(t, scanOnly.entry).run(['legacy-scan', '.']).status, 0);
  const searchOnly = standIn(t, ({pkg}) => writeFileSync(join(pkg, pin.scan), marker));
  assert.equal(runner(t, searchOnly.entry).run(['search', 'x']).status, 0);
});

launcherTest('usage errors exit 2 and print nothing on standard output', t => {
  const {entry} = standIn(t);
  const {run} = runner(t, entry);
  for (const args of [
    [], ['install'], ['setup'], ['update'], ['analyze', '.'], ['list', 'x'], ['search'], ['search', ' '],
    ['search', '--skill-version', '1'], ['retrieve'], ['retrieve', 'dialog', 'progress'], ['retrieve', 'dialog', '--force'],
    ['pin', 'x'], ['constructor'], ['toString'],
  ]) {
    const done = run(args);
    assert.equal(done.status, 2, JSON.stringify(args) + done.err);
    assert.equal(done.out, '');
  }
  const help = run(['--help'], {node: []});
  assert.equal(help.status, 0);
  assert.match(help.out, /^Usage: stratum-web-guidance COMMAND/);
  const shown = run(['pin'], {node: []});
  assert.equal(shown.status, 0);
  assert.deepEqual(JSON.parse(shown.out), {
    package: pin.package, version: pin.version, integrity: pin.integrity, licence: pin.licence,
    source: pin.source, distribution: pin.distribution,
  });
  // The source is the repository the registry names; the distribution is another, and lacks the loaded files.
  assert.equal(pin.source.repository, 'https://github.com/GoogleChrome/modern-web-guidance-src');
  assert.equal(pin.source.commit, '544c250575f7811d87fef8b1c064bc9571cbfb80');
  assert.equal(pin.distribution.repository, 'https://github.com/GoogleChrome/modern-web-guidance');
  assert.equal(pin.distribution.commit, '4dd968349e54ca45a05dd5c818fb035c9054b022');
});

// The pinned package itself. Install it first, without running its scripts
// and without linking its own command:
//   npm ci --ignore-scripts --no-bin-links --no-audit --no-fund
const installed = existsSync(join(here, 'node_modules', pin.package, 'package.json'));
const withPackage = {
  skip: tooOld || (installed ? false : `${pin.package} ${pin.version} is not installed beside the launcher`),
};

test('pinned package: the three loaded files have the pinned digests', withPackage, () => {
  for (const [path, digest] of Object.entries(pin.files)) {
    assert.equal(sha256(readFileSync(join(here, 'node_modules', pin.package, path))), digest, path);
  }
  assert.equal(existsSync(join(here, 'node_modules', '.bin')), false, 'the package\'s own command is linked: install with --no-bin-links');
});

test('pinned package: 208 guides, local search, retrieval and the preview flags', withPackage, t => {
  const {cwd, run, ok} = runner(t, launcher);
  const guides = JSON.parse(ok('list'));
  assert.equal(guides.length, 208);
  assert.equal(guides.filter(guide => guide.experimental.includes('origin-trials')).length, 8);
  assert.equal(guides.filter(guide => guide.experimental.includes('volatile')).length, 10);
  assert.ok(JSON.parse(ok('search', 'light dismiss dialog')).some(guide => guide.id === 'light-dismiss-a-dialog'));
  assert.deepEqual(JSON.parse(ok('search', 'zzzzqqqq')), []);
  const text = ok('retrieve', 'light-dismiss-a-dialog,dialog');
  assert.match(text, /^# Light-Dismiss a Dialog/m);
  assert.match(text, /^# Dialog$/m);
  assert.equal(run(['retrieve', 'language-detection']).status, 1);
  assert.equal(run(['retrieve', 'verify-email-ownership']).status, 1);
  assert.equal(run(['retrieve', 'verify-email-ownership', '--allow-volatile']).status, 1);
  assert.match(ok('retrieve', 'language-detection', '--allow-volatile'), /^Experimental guidance \(volatile\)\n/);
  assert.match(ok('retrieve', 'verify-email-ownership', '--allow-origin-trials'), /^Experimental guidance \(origin-trials\)\n/);
  // Every guide the index names can be printed.
  const every = run(['retrieve', guides.map(guide => guide.id).join(','), '--allow-volatile', '--allow-origin-trials']);
  assert.equal(every.status, 0, every.err);
  assert.deepEqual(readdirSync(cwd), []);
});

test('pinned package: a scan finds a hand-made progress bar and stays inside the folder given', withPackage, t => {
  const {cwd, run} = runner(t, launcher);
  const bar = '<div role="progressbar" aria-valuenow="30"></div>\n';
  const outside = scratch(t, 'web-guidance-outside-');
  writeFileSync(join(outside, 'elsewhere.html'), bar);
  mkdirSync(join(outside, 'more'));
  writeFileSync(join(outside, 'more', 'deeper.html'), bar);
  mkdirSync(join(cwd, 'src'));
  writeFileSync(join(cwd, 'src', 'index.html'), bar);
  writeFileSync(join(cwd, 'src', 'plain.html'), '<progress value="30" max="100"></progress>\n');
  symlinkSync(join(outside, 'elsewhere.html'), join(cwd, 'src', 'link.html'));
  symlinkSync(join(outside, 'more'), join(cwd, 'src', 'linked'));

  const files = result => result.guides.flatMap(guide => guide.rules.flatMap(rule => rule.findings.map(finding => finding.file)));
  const scanned = run(['legacy-scan', 'src', '--guide', 'progress']);
  assert.equal(scanned.status, 0, scanned.err);
  const result = JSON.parse(scanned.out);
  assert.equal(result.targetDir, 'src');
  assert.equal(result.totalFindings, 1);
  assert.deepEqual(files(result), ['index.html']);
  assert.equal(result.guides[0].retrieveCommand, 'stratum-web-guidance retrieve progress');

  const all = run(['legacy-scan', 'src']);
  assert.equal(all.status, 0, all.err);
  assert.deepEqual(files(JSON.parse(all.out)), ['index.html']);
  assert.equal(JSON.parse(all.out).activeGuideCount, 33);

  const one = run(['legacy-scan', 'src/index.html']);
  assert.equal(one.status, 0, one.err);
  assert.equal(JSON.parse(one.out).totalFindings, 1);
  // A guide with no scanning rule is refused by the package, not ignored.
  const none = run(['legacy-scan', 'src', '--guide', 'accessibility']);
  assert.equal(none.status, 1);
  assert.match(none.err, /the scan failed: "Unknown or unsupported analyzer guide ID: accessibility"/);
  assert.deepEqual(readdirSync(cwd), ['src']);
});

test('pinned package: scanning a checkout starts no git and runs nothing its configuration names', withPackage, t => {
  const git = spawnSync('git', ['--version'], {encoding: 'utf8'});
  if (git.status !== 0) {
    t.skip('git is not on the PATH, so there is nothing for the scanner to start');
    return;
  }
  const {cwd, run} = runner(t, launcher, {PATH: process.env.PATH});
  const marker = join(scratch(t, 'web-guidance-marker-'), 'ran');
  const hook = join(cwd, 'hook.sh');
  writeFileSync(hook, `#!/bin/sh\ntouch '${marker}'\n`);
  chmodSync(hook, 0o755);
  writeFileSync(join(cwd, 'index.html'), '<div role="progressbar" aria-valuenow="30"></div>\n');
  const init = spawnSync('git', ['init', '-q', '.'], {cwd, encoding: 'utf8'});
  assert.equal(init.status, 0, init.stderr);
  assert.equal(spawnSync('git', ['config', 'core.fsmonitor', hook], {cwd}).status, 0);
  // The control: what the scanner would have run does run this file.
  const control = spawnSync('git', ['ls-files', '-z', '--cached', '--others', '--exclude-standard'], {cwd, encoding: 'utf8'});
  if (control.status !== 0 || !existsSync(marker)) {
    t.skip('this git does not run the file named by core.fsmonitor here, so the case shows nothing');
    return;
  }
  rmSync(marker);
  const scanned = run(['legacy-scan', '.', '--guide', 'progress']);
  assert.equal(scanned.status, 0, scanned.err);
  assert.equal(JSON.parse(scanned.out).totalFindings, 1);
  assert.equal(existsSync(marker), false, 'a file named by the scanned folder was run');
});
