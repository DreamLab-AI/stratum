// The check that stratum-web-guidance makes before it loads anything of the
// package: that this Node process can read files and do nothing else the
// permission model governs. Kept apart so that its tests can give it a
// process state that no command line can produce.
import {randomBytes} from 'node:crypto';
import {closeSync, openSync, unlinkSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';

// The only options Node may have been started with, in this order.
export const NODE_OPTIONS = ['--permission', '--allow-fs-read=*'];
// Every scope `process.permission.has` answers for on Node 22 and 24, other
// than reading. Node answers false for a scope it does not know, so the two
// last names cost nothing there and count on a Node that knows them.
export const DENIED = ['fs.write', 'child', 'worker', 'addon', 'wasi', 'inspector', 'net'];

// Why this process is not confined as the first line asks, or nothing.
export function unconfined({
  environment = process.env, given = process.execArgv, permission = process.permission, refused = writeIsRefused,
} = {}) {
  if (environment.NODE_OPTIONS) return 'NODE_OPTIONS is set';
  if (given.length !== NODE_OPTIONS.length || given.some((option, at) => option !== NODE_OPTIONS[at])) {
    return 'Node was not started with exactly ' + NODE_OPTIONS.join(' ');
  }
  if (!permission) return 'the permission model is off';
  const granted = DENIED.find(scope => permission.has(scope));
  if (granted) return `the permission ${granted} is granted`;
  if (!refused()) return 'a write was not refused';
  return undefined;
}

// A report of denial is not denial: Node 24 has a mode that reports and
// allows. Try to create a file with a random name. Confined, the attempt
// fails before anything is made; if it does not, the file is taken away.
export function writeIsRefused() {
  const path = join(tmpdir(), 'stratum-web-guidance-' + randomBytes(16).toString('hex'));
  let opened;
  try {
    opened = openSync(path, 'wx', 0o600);
  } catch (error) {
    return error.code === 'ERR_ACCESS_DENIED';
  }
  try {
    closeSync(opened);
    unlinkSync(path);
  } catch {
    // Nothing more to do: the caller refuses to go on.
  }
  return false;
}
