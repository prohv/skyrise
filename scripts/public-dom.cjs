// Opt-in live checks. npm install --prefix target/browser-tests playwright
// Chrome is isolated. Only Skyrise performs the tested actions.
const { chromium } = require('../target/browser-tests/node_modules/playwright');
const { spawn, execFile } = require('node:child_process');
const { promisify } = require('node:util');
const { mkdtempSync, readFileSync, writeFileSync } = require('node:fs');
const { rm } = require('node:fs/promises');
const { join, resolve } = require('node:path');
const { tmpdir } = require('node:os');
const { setTimeout: delay } = require('node:timers/promises');
const exe = resolve('target/debug/skyrise.exe');
const vision = process.env.SKYRISE_TEST_VISION;
const cases = [
  ['news.ycombinator.com', 'new'],
  ['en.wikipedia.org', 'View history'],
  ['developer.mozilla.org', 'Blog'],
  ['github.com', 'Pricing'],
  ['www.pinterest.com', 'Explore'],
  ['www.google.com', 'Search', 'type'],
  ['www.amazon.com', 'Customer Service'],
  ['www.youtube.com', 'Search', 'type'],
  ['www.pinterest.com', 'Create', 'blocked'],
  ['www.pinterest.com', 'my profile', 'absent'],
  ['developer.mozilla.org', 'All', 'expand'],
  ['www.reddit.com', 'Popular'],
  ['stackoverflow.com', 'Questions'],
];
async function check([host, label, kind]) {
  const dir = mkdtempSync(join(tmpdir(), 'skyrise-public-'));
  const config = join(dir, 'test.toml');
  const sample = readFileSync('config.example.toml', 'utf8');
  writeFileSync(
    config,
    sample
      .replace(/auto_start = true/, 'auto_start = false')
      .replace(
        /base_url = ".*"/,
        vision ? 'base_url = "http://127.0.0.1:1234/v1"' : 'base_url = "http://127.0.0.1:1/v1"',
      )
      .replace(
        /user_data_dir = ".*"/g,
        (_, i) =>
          'user_data_dir = ' +
          JSON.stringify(join(dir, i < sample.indexOf('[browsers.work]') ? 'chrome' : 'unused')),
      ),
  );
  let ctx, child;
  const result = { host, label };
  try {
    ctx = await chromium.launchPersistentContext(join(dir, 'chrome'), {
      channel: 'chrome',
      headless: true,
      args: ['--remote-debugging-port=0'],
    });
    const page = ctx.pages()[0];
    await page.goto('https://' + host, { waitUntil: 'domcontentloaded', timeout: 30000 });
    await delay(2000);
    if (/prove your humanity|just a moment|captcha|access denied/i.test(await page.title()))
      throw Error('challenge');
    const initial = page.url();
    const negative = kind === 'blocked' || kind === 'absent';
    const locator =
      kind === 'blocked'
        ? page.locator('a[target=_blank]').filter({ hasText: /^Create/i })
        : kind === 'absent'
          ? page.getByRole('link', { name: /^(my |your )?profile$/i })
          : kind === 'expand'
            ? page.getByRole('button', { name: label, exact: true })
            : kind === 'type'
              ? page.locator('textarea:visible,input[type=search]:visible,input[name=search_query]:visible')
              : page.locator('a').filter({ hasText: new RegExp('^\\s*' + label + '\\s*$', 'i') });
    if (kind !== 'absent')
      await locator
        .first()
        .waitFor({ state: 'visible', timeout: 6000 })
        .catch(() => {});
    const expected =
      kind === 'type'
        ? null
        : await locator.evaluateAll((ls) => [
            ...new Set(
              ls
                .filter(
                  (l) =>
                    l.getBoundingClientRect().width &&
                    l.getBoundingClientRect().bottom > 0 &&
                    l.getBoundingClientRect().top < innerHeight,
                )
                .map((l) => l.href),
            ),
          ]);
    if (kind === 'expand' && (await locator.getAttribute('aria-expanded', { timeout: 1500 })) !== 'false')
      throw Error('no collapsed control');
    if (
      kind === 'absent'
        ? expected.length !== 0
        : kind === 'type' || kind === 'expand'
          ? (await locator.count()) !== 1
          : expected.length !== 1
    )
      throw Error('independent target unavailable: ' + (await page.title()).slice(0, 45));
    const { stdout } = await promisify(execFile)(exe, ['inspect', '--config', config], {
      timeout: 10000,
      windowsHide: true,
    });
    const { context, inspection_ms } = JSON.parse(stdout);
    Object.assign(result, {
      inspection_ms,
      visible: context.rows.length,
      found: context.rows.some((r) => r.evidence.some((e) => e.text.toLowerCase() === label.toLowerCase())),
    });
    let opened = 0;
    ctx.on('page', () => opened++);
    if (negative)
      await page.evaluate(() => {
        window.__skyriseTestInputs = 0;
        for (const name of ['pointerdown', 'input'])
          addEventListener(
            name,
            (e) => {
              if (e.isTrusted) window.__skyriseTestInputs++;
            },
            true,
          );
      });
    child = spawn(exe, ['--text', '--config', config, ...(vision ? ['--vision', vision] : [])], {
      windowsHide: true,
      env: { ...process.env, RUST_LOG: 'skyrise::engine=info' },
    });
    const command =
      kind === 'expand'
        ? 'click ' + label
        : kind === 'type'
          ? 'type Skyrise Demo into ' + label
          : 'open ' + label;
    const start = performance.now();
    if (vision)
      child.stdout.on('data', (data) => {
        for (const line of data.toString().split('\n')) if (line.includes('vision ')) console.log(line);
      });
    const status = await new Promise((done, fail) => {
      const timer = setTimeout(() => fail(Error('no terminal status')), 11000);
      child.stdout.on('data', (b) => {
        const line = b.toString().replace(/\x1b\[[0-9;]*m/g, '');
        if (line.includes('engine started')) child.stdin.write(command + ' in chrome\n');
        if (/page action |planner failed|command timed out/.test(line)) {
          clearTimeout(timer);
          done(line.split('\n').find((l) => /page action |planner failed|command timed out/.test(l)));
        }
      });
    });
    result.ms = Math.round(performance.now() - start);
    await delay(500);
    result.changed = negative
      ? page.url() !== initial
      : kind === 'expand'
        ? (await locator.getAttribute('aria-expanded', { timeout: 1500 })) === 'true'
        : kind === 'type'
          ? (await locator.inputValue({ timeout: 1500 })) === 'Skyrise Demo'
          : page.url() === expected[0];
    result.done = status.includes('outcome=') && !status.includes('unverified');
    result.tabs = ctx.pages().length;
    if (negative) result.inputs = await page.evaluate(() => window.__skyriseTestInputs);
    result.ok =
      opened === 0 &&
      result.tabs === 1 &&
      (negative
        ? result.inputs === 0 && !result.done && !result.changed && status.includes('page action unsupported')
        : result.done && result.changed);
    if (kind === 'blocked') result.ok &&= status.includes('content destination blocked');
    if (kind === 'absent')
      result.ok &&= status.includes('no matching section') || status.includes('vision uncertain');
    if (negative) result.reason = status.split('reason=').at(-1);
    if (!result.ok) result.status = status.slice(-130);
  } catch (e) {
    result.error = e.message.split('\n')[0].slice(0, 155);
  } finally {
    child?.kill();
    await ctx?.close();
    await rm(dir, { recursive: true, force: true, maxRetries: 5 });
  }
  console.log(JSON.stringify(result));
  if (!result.ok) process.exitCode = 1;
}
(async () => {
  const jobs = cases.filter(([host]) => !process.argv[2] || host.includes(process.argv[2]));
  while (jobs.length) await Promise.all(jobs.splice(0, 1).map(check));
})();
