const fs = require('node:fs');
const path = require('node:path');
const { execFileSync } = require('node:child_process');
const pkg = require('../package.json');
if (process.platform !== 'win32' || process.arch !== 'x64') throw Error('Build on Windows x64');
const exe = path.resolve(process.env.CARGO_TARGET_DIR || 'target', 'release', 'skyrise.exe');
if (execFileSync(exe, ['--version'], {encoding:'utf8'}).trim() !== 'skyrise ' + pkg.version) {
  throw Error('Cargo and npm versions differ');
}
fs.copyFileSync(exe, 'bin/skyrise.exe');
