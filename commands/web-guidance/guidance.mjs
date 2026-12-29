#!/usr/bin/env -S -u NODE_OPTIONS node --permission --allow-fs-read=*
// stratum-web-guidance: a launcher over one pinned npm package of web
// platform guides. It reads the package's index and guide files, and loads
// two of its modules: the local search and the legacy-pattern scanner. It
// never starts the package's own command line, which fetches and reports.
//
// The first line removes NODE_OPTIONS and starts Node with its permission
// model: every file may be read, none may be written, and no program, worker
// or native add-on may be started. The launcher refuses to run unless Node
// was given exactly those two options and no others, reports every other
// permission as denied, and refuses a write when one is tried. README.md
// says what that does not defend against; the network is not restricted.
import {createHash} from 'node:crypto';
import {readFile, realpath} from 'node:fs/promises';
import {basename} from 'node:path';
import {parseArgs} from 'node:util';
import {NODE_OPTIONS, unconfined} from './confine.mjs';

const USAGE = `Usage: stratum-web-guidance COMMAND

  list                                 every guide: id, description, preview flags
  search QUERY                         guides that match a few words, best first
  retrieve ID[,ID...] [--allow-origin-trials] [--allow-volatile]
                                       the full text of the guides named
  legacy-scan PATH [--guide ID] [--include-docs-and-tests]
                                       legacy patterns in one file or folder
  pin                                  the package this launcher expects

Output is JSON, except retrieve, which prints Markdown. Exit status: 0 done,
1 refused or failed, 2 usage.`;

class Refusal extends Error {
  constructor(message, status = 1) {
    super(message);
    this.status = status;
  }
}
const usage = message => new Refusal(message, 2);

const NAME = /^[a-z0-9][a-z0-9-]*$/;
const GATES = {originTrials: 'origin-trials', volatileFeatures: 'volatile'};
// The package's scanner runs itself when the program is called by these names.
const SCANNER_NAMES = ['legacy-scan.mjs', 'analyze.mjs'];

const shown = text => JSON.stringify(String(text));

const pin = JSON.parse(await readFile(new URL('./upstream.json', import.meta.url), 'utf8'));
const root = new URL(`./node_modules/${pin.package}/`, import.meta.url);
const NOT_INSTALLED = `${pin.package} ${pin.version} is not installed beside this command. In its directory run: npm ci --ignore-scripts --no-bin-links --no-audit --no-fund`;

// One file of the package, only if it is byte for byte the pinned one.
async function pinned(path) {
  const expected = pin.files[path];
  if (!expected) throw new Refusal(`${path} is not a pinned file of ${pin.package}`);
  let bytes;
  try {
    bytes = await readFile(new URL(path, root));
  } catch {
    throw new Refusal(NOT_INSTALLED);
  }
  if (createHash('sha256').update(bytes).digest('hex') !== expected) {
    throw new Refusal(`${path} is not the file of ${pin.package} ${pin.version} that this command was checked with. Install the package again from the lock file.`);
  }
  return bytes;
}

async function loadIndex() {
  let manifest;
  try {
    manifest = await readFile(new URL('package.json', root), 'utf8');
  } catch {
    throw new Refusal(NOT_INSTALLED);
  }
  let installed;
  try {
    installed = JSON.parse(manifest);
  } catch {
    installed = null;
  }
  if (installed === null || typeof installed !== 'object') {
    throw new Refusal(`the package.json of the installed ${pin.package} cannot be read as JSON. Install the package again from the lock file.`);
  }
  if (installed.name !== pin.package || installed.version !== pin.version) {
    throw new Refusal(`found ${installed.name} ${installed.version}; this command was checked with ${pin.package} ${pin.version}`);
  }
  const guides = JSON.parse((await pinned(pin.index)).toString('utf8'));
  const byId = new Map();
  for (const guide of guides) {
    if (!NAME.test(guide.id) || !NAME.test(guide.category)) throw new Refusal('the guide index holds a name that is not a plain word');
    byId.set(guide.id, guide);
  }
  return {guides, byId};
}

const flags = guide => Object.entries(GATES).filter(([field]) => guide[field]?.length).map(([, flag]) => flag);
const summary = guide => ({id: guide.id, description: guide.description, experimental: flags(guide)});
const print = value => process.stdout.write(JSON.stringify(value) + '\n');

function options(args, spec) {
  try {
    return parseArgs({args, allowPositionals: true, options: spec});
  } catch (error) {
    // The message repeats what the caller typed.
    throw usage('bad arguments: ' + shown(error.message));
  }
}

async function search(args, {byId}) {
  const query = args.join(' ').trim();
  if (!query) throw usage('search needs a few words');
  if (args.some(arg => arg.startsWith('--'))) throw usage('search takes words only');
  await pinned(pin.search);
  const {searchUseCases} = await import(new URL(pin.search, root));
  const hits = await searchUseCases(query);
  print(hits.filter(hit => byId.has(hit.id)).map(hit => summary(byId.get(hit.id))));
}

async function retrieve(args, {byId}) {
  const {positionals, values} = options(args, {
    'allow-origin-trials': {type: 'boolean'},
    'allow-volatile': {type: 'boolean'},
  });
  if (positionals.length !== 1) throw usage('retrieve takes guide ids separated by commas, as one argument');
  const chosen = positionals[0].split(',').map(id => {
    const guide = byId.get(id);
    if (!guide) throw new Refusal(`no guide is named ${shown(id)}; see list`);
    for (const flag of flags(guide)) {
      if (!values['allow-' + flag]) throw new Refusal(`${id} is preview guidance (${flag}); it is printed only with --allow-${flag}`);
    }
    return guide;
  });
  const sections = [];
  for (const guide of chosen) {
    let body;
    try {
      body = await readFile(new URL(`${pin.guides}${guide.category}/${guide.id}.md`, root), 'utf8');
    } catch {
      throw new Refusal(`the text of ${guide.id} is missing from the installed package`);
    }
    const warning = flags(guide).length ? `Experimental guidance (${flags(guide).join(', ')})\n` : '';
    sections.push(warning + body);
  }
  process.stdout.write(sections.join('\n\n') + '\n');
}

async function legacyScan(args, {byId}) {
  const {positionals, values} = options(args, {
    guide: {type: 'string'},
    'include-docs-and-tests': {type: 'boolean'},
  });
  if (positionals.length !== 1) throw usage('legacy-scan takes one file or folder');
  const given = positionals[0];
  if (values.guide !== undefined && !byId.has(values.guide)) {
    throw new Refusal(`no guide is named ${shown(values.guide)}; see list`);
  }
  let target;
  try {
    target = await realpath(given);
  } catch {
    throw new Refusal(`${shown(given)}: no such file or folder`);
  }
  const scan = [target, '--json'];
  if (values.guide !== undefined) scan.push('--guide', values.guide);
  if (values['include-docs-and-tests']) scan.push('--include-docs-and-tests');
  await pinned(pin.scan);
  const {runAnalyzeCli} = await import(new URL(pin.scan, root));
  const result = await runAnalyzeCli(scan);
  if (result.exitCode || !result.data) {
    throw new Refusal('the scan failed: ' + shown(result.data?.error ?? 'no result'));
  }
  result.data.targetDir = given;
  for (const guide of result.data.guides) {
    guide.retrieveCommand = 'stratum-web-guidance retrieve ' + guide.guideId;
  }
  print(result.data);
}

async function run([command, ...args]) {
  if (command === '--help' || command === '-h' || command === 'help') {
    process.stdout.write(USAGE + '\n');
    return;
  }
  if (command === 'pin' && !args.length) {
    print({
      package: pin.package, version: pin.version, integrity: pin.integrity, licence: pin.licence,
      source: pin.source, distribution: pin.distribution,
    });
    return;
  }
  const commands = {list: null, search, retrieve, 'legacy-scan': legacyScan};
  if (!Object.hasOwn(commands, command ?? '')) throw usage(USAGE);
  if (command === 'list' && args.length) throw usage('list takes no argument');
  if (SCANNER_NAMES.some(name => basename(process.argv[1] ?? '').endsWith(name))) {
    throw new Refusal(`refusing to run under a name that ends in ${SCANNER_NAMES.join(' or ')}: the package's scanner would start itself`);
  }
  const why = unconfined();
  if (why) {
    throw new Refusal(`refusing to run unconfined (${why}). Start this command by its own name, or with NODE_OPTIONS unset as: node ${NODE_OPTIONS.join(' ')} guidance.mjs`);
  }
  // The package's search appends a log to the current directory when asked to.
  delete process.env.ENABLE_FILE_LOGGING;
  const index = await loadIndex();
  if (command === 'list') print(index.guides.map(summary));
  else await commands[command](args, index);
}

run(process.argv.slice(2)).catch(error => {
  const refused = error instanceof Refusal;
  process.stderr.write(`stratum-web-guidance: ${refused ? error.message : shown(error.message)}\n`);
  process.exitCode = refused ? error.status : 1;
});
