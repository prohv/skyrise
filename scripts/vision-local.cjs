const { chromium } = require('../target/browser-tests/node_modules/playwright');
const { spawn } = require('node:child_process');
const { mkdtempSync, readFileSync, writeFileSync } = require('node:fs');
const { rm } = require('node:fs/promises');
const { join, resolve } = require('node:path');
const { tmpdir } = require('node:os');
const { setTimeout: delay } = require('node:timers/promises');
const { createInterface } = require('node:readline');
const { createServer } = require('node:http');
(async () => {
  const dir = mkdtempSync(join(tmpdir(), 'skyrise-visual-'));
  const config = join(dir, 'test.toml');
  let sample = readFileSync('config.example.toml', 'utf8');
  const mock = process.argv.includes('--conflict');
  let server;
  let uploads = 0;
  if (mock) {
    server = createServer(async (req, res) => {
      res.setHeader('Content-Type', 'application/json');
      if (req.url === '/api/v1/models')
        return res.end(
          JSON.stringify({
            models: [
              {
                key: 'qwen3.5-4b',
                type: 'llm',
                capabilities: { vision: true },
                loaded_instances: [{ id: 'qwen3.5-4b' }],
              },
            ],
          }),
        );
      let body = '';
      for await (const part of req) body += part;
      if (!body.includes('data:image/jpeg;base64,')) {
        res.statusCode = 400;
        return res.end();
      }
      uploads++;
      res.end(JSON.stringify({ choices: [{ finish_reason: 'stop', message: { content: '{"id":1}' } }] }));
    });
    await new Promise((r) => server.listen(0, '127.0.0.1', r));
    sample = sample.replace('127.0.0.1:1234', '127.0.0.1:' + server.address().port);
  }

  writeFileSync(
    config,
    sample
      .replace(/auto_start = true/, 'auto_start = false')
      .replace(
        /user_data_dir = ".*"/g,
        (_, i) =>
          'user_data_dir = ' +
          JSON.stringify(join(dir, i < sample.indexOf('[browsers.work]') ? 'chrome' : 'unused')),
      ),
  );
  let ctx, child;
  try {
    ctx = await chromium.launchPersistentContext(join(dir, 'chrome'), {
      channel: 'chrome',
      headless: true,
      args: ['--remote-debugging-port=0'],
    });
    const page = ctx.pages()[0];
    await ctx.route('**/*', (route) =>
      route.fulfill({
        contentType: 'text/html',
        body: '<!doctype html><style>body{font:24px Arial;padding:60px}a{display:block;margin:24px;width:200px;padding:12px;border:1px solid #ccc}</style><h1>Projects</h1><nav><a href="/explore">Explore</a><a href="/me">Your profile</a><a href="/create">Create</a></nav>',
      }),
    );
    const base = 'https://test.example';
    await page.goto(base);
    child = spawn(resolve('target/debug/skyrise.exe'), ['--text', '--config', config, '--vision', 'always'], {
      windowsHide: true,
      env: { ...process.env, RUST_LOG: 'info' },
    });
    child.stderr.pipe(process.stderr);
    const lines = [];
    createInterface({ input: child.stdout }).on('line', (s) => {
      const line = s.replace(/\x1b\[[0-9;]*m/g, '');
      lines.push(line);
      if (/vision|timing|page action/.test(line)) console.log(line);
    });
    async function wait(pattern) {
      for (let n = 0; n < 250; n++) {
        if (lines.some((l) => pattern.test(l))) return;
        await delay(50);
      }
      throw Error('timeout ' + pattern);
    }
    await wait(/engine started/);
    for (const [mode, cmd, dest, vision] of mock
      ? [
          ['always', 'open my profile', '/', true],
          ['shadow', 'open my profile', '/me', true],
          ['always', 'open missing calendar', '/', true],
          ['off', 'open my profile', '/me', false],
          ['always', 'open my profile', '/login', false],
        ]
      : [
          ['always', 'open my profile', '/me', true],
          ['shadow', 'open create page', '/create', true],
          ['auto', 'open explore', '/explore', false],
          ['auto', 'open personal user area', '/me', true],
          ['off', 'open my profile', '/me', false],
          ['always', 'open missing calendar', '/', true],
          ['always', 'open create page', '/login', false],
        ]) {
      await page.goto(base + (dest === '/login' ? '/login' : '/'));
      await delay(150);
      lines.length = 0;
      child.stdin.write('/vision ' + mode + '\n');
      await wait(/vision mode/);
      lines.length = 0;
      child.stdin.write(cmd + ' in chrome\n');
      await wait(/page action |timed out|planner failed/);
      await delay(150);
      const actual = new URL(page.url()).pathname;
      const predicted = lines.some((l) => l.includes('vision prediction'));
      const done = lines.some((l) => l.includes('outcome='));
      const ok =
        lines.some((l) => l.includes('vision image')) === vision &&
        actual === dest &&
        ctx.pages().length === 1 &&
        predicted === vision &&
        done === (dest !== '/' && dest !== '/login');
      console.log({ mode, cmd, actual, predicted, done, ok });
      if (!ok) process.exitCode = 1;
    }
    if (mock && uploads !== 3) throw Error('unexpected image count ' + uploads);
  } finally {
    server?.close();
    child?.kill();
    await ctx?.close();
    await rm(dir, { recursive: true, force: true, maxRetries: 5 });
  }
})();
