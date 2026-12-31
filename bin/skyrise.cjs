#!/usr/bin/env node
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const args = process.argv.slice(2);
const exe = path.join(__dirname, 'skyrise.exe');
const config = path.join(process.env.APPDATA || require('node:os').homedir(), 'Skyrise', 'config.toml');

function setup(options) {
  let contents = fs.readFileSync(path.join(__dirname, '..', 'config.example.toml'), 'utf8');
  for (let i = 1; i < options.length; i++) {
    if (options[i] === '--manual-server') {
      contents = contents.replace('auto_start = true', 'auto_start = false');
    } else if (options[i] === '--model' && /^[\w./:@-]+$/.test(options[i+1] || '')) {
      contents = contents.replace(/^model = .*$/m, 'model = ' + JSON.stringify(options[++i]));
    } else {
      throw Error('Usage: skyrise --setup [--model MODEL_ID] [--manual-server]');
    }
  }
  fs.mkdirSync(path.dirname(config), {recursive:true});
  try {
    fs.writeFileSync(config, contents, {flag:'wx'});
    console.log('Created', config);
  } catch (e) {
    if (e.code !== 'EEXIST') throw e;
    console.log('Existing settings preserved. Edit', config);
  }
  console.log('Start Chrome or Brave with local remote debugging enabled. Run skyrise to open the bar.');
}

function main() {
  if (args[0] === '--setup') return setup(args);
  const help = args.includes('--help') || args.includes('-h');
  if (help) console.log('skyrise --setup [--model MODEL_ID] [--manual-server]\nDefault mode: --overlay\nConfig:', config);
  if (!help && !args.includes('--version') && !args.includes('-V') && !args.includes('--list-sites')) {
    if (!args.some(a => a === '--config' || a.startsWith('--config='))) {
      if (!fs.existsSync(config)) setup([]);
      args.push('--config', config);
    }
    if (!['setup','scope','browsers','profiles','route','inspect','probe'].includes(args[0]) && !args.includes('--text') && !args.includes('--overlay') && !args.includes('--check-vision')) args.push('--overlay');
  }
  const result = spawnSync(exe, args, {stdio:'inherit'});
  if (result.error) throw result.error;
  process.exitCode = result.status ?? 1;
}

try { main(); } catch (e) {
  console.error('Skyrise:', e.message);
  process.exitCode = 1;
}
