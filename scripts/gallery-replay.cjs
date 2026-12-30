// Opt-in Windows browser replay. Requires Node 22+, Chrome/Brave and OpenSSL.
const { spawn, execFileSync } = require('node:child_process');
const { createServer } = require('node:https');
const { createServer: createHttpServer } = require('node:http');
const { mkdtempSync, readFileSync, realpathSync, writeFileSync } = require('node:fs');
const { rm } = require('node:fs/promises');
const { tmpdir } = require('node:os');
const { dirname, join, resolve } = require('node:path');
const { createInterface } = require('node:readline');
const { setTimeout: delay } = require('node:timers/promises');
const { once } = require('node:events');

const root = resolve(__dirname, '..');
const exe = resolve(process.argv[2] || join(root, 'target', 'release', 'skyrise.exe'));
const repeats = Number(process.argv[3] || 5);
const baseline = process.argv.includes('--baseline');
const daily = process.argv.includes('--daily');
const liveText = process.argv.includes('--text-model') || daily;
const diagnostic = process.argv.includes('--diagnostic');
const watchTest = process.argv.includes("--watch-image");
const liveVision = watchTest || process.argv.includes('--vision-model') || daily;
const visionTextOnly = process.argv.includes('--vision-text-only');
const mockVision = process.argv.includes('--mock-vision') || visionTextOnly;
const visionDisabled = process.argv.includes('--vision-disabled');
const visionRemote = process.argv.includes('--vision-remote');
const visual = liveVision || mockVision || visionDisabled || visionRemote;
const browserExe = process.env.SKYRISE_TEST_BROWSER ||
  join(process.env.ProgramFiles, 'Google', 'Chrome', 'Application', 'chrome.exe');
const openssl = process.env.SKYRISE_TEST_OPENSSL || 'openssl';
const fixture = readFileSync(join(root, 'tests', 'fixtures', 'gallery.html'));
const offlineCases = [
  ['grid', 'open the second picture', 'b'],
  ['grid', 'open the top-right picture', 'c'],
  ['masonry', 'open the second picture', 'b'],
  ['masonry', 'open the top-right picture', 'c'],
  ['compact', 'open the bottom-left picture', 'c'],
  ['rtl', 'open the first picture', 'a'],
  ['wrapper', 'open the second picture', 'b'],
  ['modal', 'open the first picture', 'modal'],
  ['grid', 'open a picture', null, 'no unique visible item'],
  ['bare', 'open the first picture', null, 'no supported visible item'],
  ['unchanged', 'open the second picture', null, 'unverified'],
];
const textCases = [
  ['grid', 'open the picture called Sunset', 'b'],
  ['masonry', 'could you pull up the picture of the lake', 'a'],
  ['compact', 'would you bring up the picture about an open grassy field', 'd'],
  ['rtl', 'let me see the violet picture', 'c'],
  ['masonry', 'view the photograph of a body of water', 'a'],
  ['compact', 'take me to the photo showing dusk', 'b'],
  ['grid', 'show the picture of the ocean liner', null, 'no matching visible description'],
  ['grid', 'open the picture below Lake', 'd'],
];
const carCommand = 'open the picture of the black sports car';
const visionCases = [
  ['vision-unique', carCommand, 'b', '', 1],
  ['vision-ambiguous', carCommand, null, 'no unique visible item', 1],
  ['vision-missing', carCommand, null, 'no match in inspected images', 1],
  ['vision-private', carCommand, null, 'visual selection unavailable', 0],
  ['vision-unique', 'open the top-right picture', 'b', '', 0],
];
if (mockVision) {
  visionCases.push(['vision-stale', carCommand, null, 'content layout changed before dispatch', 1]);
  visionCases.push(['vision-cancel', carCommand, null, 'cancelled; state = Idle', 1]);
}
const only = process.argv.find(arg => arg.startsWith('--only='))?.slice('--only='.length);
const dailyCases = daily ? JSON.parse(readFileSync(join(root, 'tests', 'fixtures', 'daily-cases.json'), 'utf8'))
  .filter(c => !only || c.category === only) : null;
const contexts = {
  repository: ['https://github.com/example/demo/tree/main', 'https://github.com/example/demo/issues'],
  mailbox: ['https://mail.google.com/mail/u/2/#inbox', 'https://mail.google.com/mail/u/2/#drafts'],
  project: ['https://vercel.com/example/demo/settings', 'https://vercel.com/example/demo/deployments'],
  channel: ['https://www.youtube.com/watch?v=example', 'https://www.youtube.com/@owner'],
};
const navigation = process.argv.includes('--navigation');
const interactions = process.argv.includes('--interactions') ? require('../tests/fixtures/interactions.cjs') : null;
const cases = watchTest ? [['vision-watch','open the pic of a watch in chrome','d','',1]] : interactions ? Object.entries(interactions).map(([id,c]) =>
  [id,c.command,c.rejected ? null : id,c.status || 'no unique supported site target']) : navigation ? [
  ['navigation', 'open my profile in chrome', 'profile'],
  ['navigation', 'open create page in chrome', 'create'],
  ['navigation', 'open the team directory page in chrome', 'directory'],
  ['navigation', 'open unavailable section in chrome', null, 'no matching section'],
  ['navigation', 'open my profile in pinterest in chrome', null, 'focus requested site'],
  ['navigation', 'open settings in chrome', 'settings'],
  ['navigation', 'open link Quick Start in chrome', 'start'],
  ['navigation', 'open help in chrome', null, 'no unique navigation link'],
  ['navigation', 'open link Archive in chrome', null, 'content destination blocked'],
  ['navigation', 'open link Missing in chrome', null, 'no matching section'],
  ['repository', 'open issues in chrome', 'repository'],
  ['mailbox', 'show my drafts in chrome', 'mailbox'],
  ['project', 'open deployments in chrome', 'project'],
  ['channel', 'open this channel in chrome', 'channel'],
] : dailyCases ? dailyCases.map(c => [c.layout, c.command, c.target, c.status, c.captures, c])
  : visionDisabled || visionRemote || visionTextOnly
  ? [['vision-unique', carCommand, null, 'visual selection unavailable', 0]]
  : visual ? visionCases : liveText ? textCases : offlineCases;

async function until(read) {
  const deadline = performance.now() + 8000;
  while (performance.now() < deadline) {
    try {
      const value = await read();
      if (value) return value;
    } catch { /* Browser startup may precede the endpoint. */ }
    await delay(25);
  }
  throw new Error('Timed out waiting for replay condition');
}

async function main() {
  const tempRoot = realpathSync(tmpdir());
  const profile = mkdtempSync(join(tempRoot, 'skyrise-gallery-'));
  const key = join(profile, 'key.pem'), cert = join(profile, 'cert.pem');
  execFileSync(openssl, ['req', '-x509', '-newkey', 'rsa:2048', '-nodes',
    '-keyout', key, '-out', cert, '-days', '1', '-subj', '/CN=localhost'], { stdio: 'ignore' });
  let dispatches = 0, unintended = 0;
  const server = createServer({ key: readFileSync(key), cert: readFileSync(cert) }, (req, res) => {
    if (req.url.startsWith('/dispatch')) dispatches++;
    if (req.url.startsWith('/unexpected/')) unintended++;
    if (req.url.startsWith('/detail/') || req.url.startsWith('/gallery')) {
      res.setHeader('content-type', 'text/html');
      return res.end(req.url.startsWith('/gallery') ? fixture : '<title>Detail</title><p>Gallery detail</p>');
    }
    res.end();
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const origin = 'https://127.0.0.1:' + server.address().port;
  const chrome = spawn(browserExe, ['--headless=new', '--disable-background-networking',
    '--ignore-certificate-errors', '--no-first-run', '--disable-extensions', '--disable-gpu',
    ...(process.argv.includes('--device-scale') ? ['--force-device-scale-factor=1.5'] : []),
    '--window-size=1200,900', '--remote-debugging-port=0', '--user-data-dir=' + join(profile, 'chrome'),
    origin + '/gallery'], { stdio: 'ignore', windowsHide: true });
  let skyrise, ws;
  let model, layoutInFlight, mutatePage;
  let uploads = 0;
  try {
    if (mockVision) {
      model = createHttpServer(async (req, res) => {
        res.setHeader('content-type', 'application/json');
        if (req.url === '/api/v1/models') {
          return res.end(JSON.stringify({ models: [{ type:'llm', key:'qwen3.5-4b',
            loaded_instances:[{id:'qwen3.5-4b'}], capabilities:{vision:!visionTextOnly} }] }));
        }
        try {
          let body = '';
          for await (const chunk of req) body += chunk;
          const content = JSON.parse(body).messages[1].content;
          if (content.filter(part => part.type === 'image_url' &&
              part.image_url.url.startsWith('data:image/jpeg;base64,')).length !== 1) {
            throw new Error('expected one JPEG contact sheet');
          }
          uploads++;
          if (layoutInFlight === 'vision-stale') await mutatePage();
          if (layoutInFlight === 'vision-cancel') {
            skyrise.stdin.write('cancel\n');
            await delay(180);
          }
          const selection = layoutInFlight === 'vision-ambiguous' ? '@ambiguous'
            : layoutInFlight === 'vision-missing' ? '' : '2';
          res.end(JSON.stringify({ choices:[{ finish_reason:'stop',
            message:{ content:JSON.stringify({ evidence:'Controlled reply', selection }) } }] }));
        } catch {
          res.writeHead(400).end('{}');
        }
      });
      model.listen(0, '127.0.0.1');
      await once(model, 'listening');
    }
    const port = await until(() => readFileSync(join(profile, 'chrome', 'DevToolsActivePort'), 'utf8').split(/\r?\n/)[0]);
    const devtools = 'http://127.0.0.1:' + port;
    const [tab] = await until(async () => {
      const tabs = await (await fetch(devtools + '/json/list')).json();
      return tabs.some(tab => tab.url.startsWith(origin)) && tabs.filter(tab => tab.url.startsWith(origin));
    });
    ws = new WebSocket(tab.webSocketDebuggerUrl);
    await once(ws, 'open');
    let messageId = 0;
    const cdp = (method, params) => new Promise((done, fail) => {
      const id = ++messageId;
      const timeout = setTimeout(() => {
        ws.removeEventListener('message', receive);
        fail(new Error('No CDP response: ' + method));
      }, 4000);
      function receive(event) {
        const message = JSON.parse(event.data);
        if (message.id !== id) return;
        clearTimeout(timeout);
        ws.removeEventListener('message', receive);
        if (message.error) fail(new Error(message.error.message));
        else done(message.result);
      }
      ws.addEventListener('message', receive);
      ws.send(JSON.stringify({ id, method, params }));
    });
    const read = async expression => (await cdp('Runtime.evaluate', { expression, returnByValue: true })).result.value;
    if (navigation || interactions) {
      // Serve synthetic documents in the disposable tab, including every
      // destination. No site credentials or external services are involved.
      const body = Buffer.from('<!doctype html><title>Context</title><ytd-video-owner-renderer><a href="/@owner">Owner</a></ytd-video-owner-renderer>').toString('base64');
      ws.addEventListener('message', event => {
        const {method, params} = JSON.parse(event.data);
        if (method !== 'Fetch.requestPaused') return;
        const {requestId, request} = params;
        if (new URL(request.url).origin === origin) void cdp('Fetch.continueRequest', {requestId});
        else {
          const test = interactions?.[layoutInFlight];
          const html = test && '<!doctype html><style>[contenteditable]{min-height:40px}</style>' +
            '<script>window.submitted=false;addEventListener("submit",e=>{e.preventDefault();window.submitted=true})</script>' + test.html;
          void cdp('Fetch.fulfillRequest', {requestId, responseCode:200, body:html?Buffer.from(html).toString('base64'):body,
          responseHeaders:[{name:'Content-Type',value:'text/html'}]});
        }
      });
      await cdp('Fetch.enable', {patterns:[{urlPattern:'*'}]});
    }
    mutatePage = () => read("document.querySelector('.second a').replaceWith(document.querySelector('.second a').cloneNode(true)); true");
    const config = join(profile, 'config.toml');
    const example = readFileSync(join(root, 'config.example.toml'), 'utf8');
    const endpoint = mockVision ? 'http://127.0.0.1:' + model.address().port + '/v1'
      : liveText || liveVision ? 'http://127.0.0.1:1234/v1'
      : visionRemote ? 'http://example.invalid/v1' : 'http://127.0.0.1:1/v1';
    writeFileSync(config, example.replace(/auto_start = true/, 'auto_start = false')
      .replace(/base_url = ".*"/, 'base_url = ' + JSON.stringify(endpoint))
      .replace(/vision_enabled = false/, 'vision_enabled = ' + String(visual && !visionDisabled))
      .replace(/user_data_dir = ".*"/g, (_, offset) => 'user_data_dir = ' +
        JSON.stringify(join(profile, offset < example.indexOf('[browsers.work]') ? 'chrome' : 'unused'))));
    skyrise = spawn(exe, ['--text', '--config', config, ...(watchTest?['--vision','always']:[]), ...(diagnostic ? ['--llm-only'] : [])], {
      env: { ...process.env, RUST_LOG: 'warn,skyrise::stages=debug,skyrise::engine=info' }, windowsHide: true,
    });
    skyrise.stderr.resume();
    let finish, running = false, output = [];
    const logs = createInterface({ input: skyrise.stdout });
    logs.on('line', raw => {
      const line = raw.replace(/\x1b\[[0-9;]*m/g, '');
      if (line.includes('engine started')) running = true;
      if (finish) {
        output.push(line);
        if (/page action( |$)|command timed out|planner failed|unsupported command|cancelled; state = Idle/.test(line)) finish();
      }
    });
    await until(() => running);
    const rows = [];
    for (let run = 0; run < repeats; run++) {
      for (const [layout, command, expected, expectedStatus, expectedCapture = 0, metadata] of cases) {
        const tags = metadata && { id:metadata.id, category:metadata.category, heldOutLayout:!!metadata.heldOutLayout };
        if (metadata?.skip) {
          rows.push({ ...tags, layout, command, expected, skipped:metadata.skip });
          continue;
        }
        layoutInFlight = layout;
        const context = navigation && contexts[layout];
        const interaction = interactions?.[layout];
        const source = interaction ? new URL(interaction.url).href : context ? context[0] : origin + '/gallery?layout=' + layout;
        await cdp('Page.navigate', { url: source });
        await until(() => read(`location.href === ${JSON.stringify(source)} && document.readyState === 'complete' && [...document.images].every(i => i.naturalWidth > 0)`));
        if (interaction?.html.includes('<audio')) await until(() => read('document.querySelector("audio")?.readyState>=2'));
        const before = dispatches;
        const uploadsBefore = uploads;
        output = [];
        let failure;
        const started = performance.now();
        await new Promise(resolve => {
          const timeout = setTimeout(() => { failure = 'no terminal log'; finish = null; resolve(); }, visual ? 7200 : 4200);
          finish = () => { clearTimeout(timeout); finish = null; resolve(); };
          skyrise.stdin.write(command + '\n');
        });
        const ms = performance.now() - started;
        if (layout === 'vision-cancel') await delay(250);
        const path = await read('location.pathname');
        let actual = path?.startsWith('/detail/') ? path.split('/').at(-1) : null;
        if (context && await read('location.href') === context[1]) actual = layout;
        if (interaction) {
          const ok = await read('!window.submitted && (' + interaction.check + ')');
          actual = ok ? (interaction.rejected ? null : layout) : 'unexpected outcome';
        }
        if (!actual && layout?.startsWith('controls')) {
          const active = await read(`['compact','wide','dark','settings'].filter(id => {
            const el=document.getElementById(id);
            return el && (el.checked || el.getAttribute('aria-checked') === 'true' ||
              el.getAttribute('aria-expanded') === 'true' && !document.getElementById('options').hidden);
          })`);
          if (active?.length) actual = 'control:' + active[0];
        }
        const status = output.at(-1) || failure || '';
        const clickCount = dispatches - before;
        const verified = status.includes('outcome=') && !status.includes('unverified');
        const captures = output.filter(line => /visual capture requested/.test(line)).length;
        const pointerDispatches = output.filter(line => /pointer dispatch/.test(line)).length;
        const visualDiscard = output.find(line => /visual capture discarded/.test(line));
        const imageUploads = uploads - uploadsBefore;
        const correct = expected === actual && !failure && (expected ? verified :
            status.includes(expectedStatus) && clickCount === Number(layout === 'unchanged'))
            && (baseline || captures === expectedCapture) && (!mockVision || imageUploads === expectedCapture);
        const failureStage = correct ? null : failure ? 'terminal status'
          : status.includes('timed out') ? 'timeout'
          : verified && expected !== actual ? 'target selection'
          : status.includes('planner failed') ? 'routing'
          : status.includes('unverified') ? 'verification'
          : status.includes('unsupported') ? 'resolution or policy'
          : 'observation or execution';
        rows.push({ ...tags, layout, command, expected, actual, finalPath:path?.startsWith('/') ? path : null,
          ms: Math.round(ms), cold: !rows.some(row => !row.skipped), correct, failureStage,
          clickCount,
          modelRequests: baseline ? null : output.filter(line => /model request/.test(line)).length,
          captures: baseline ? null : captures,
          pointerDispatches: baseline ? null : pointerDispatches,
          imageUploads: mockVision ? imageUploads : null,
          visualDiscard: visualDiscard?.split(/ DEBUG /).at(-1),
          status: status.split(/ INFO | WARN | ERROR /).at(-1),
        });
      }
    }
    const warm = rows.filter(row => !row.skipped && !row.cold && row.expected).map(row => row.ms).sort((a,b) => a-b);
    const percentile = p => warm[Math.ceil(p * warm.length) - 1];
    const memory = JSON.parse(execFileSync('powershell.exe', ['-NoProfile', '-Command',
      `Get-Process -Id ${skyrise.pid} | Select-Object WorkingSet64,PeakWorkingSet64 | ConvertTo-Json -Compress`],
      { encoding: 'utf8' }));
    console.log(JSON.stringify({ exe, cases: cases.length, repeats, unintended, memory,
      warm_open_p50_ms: percentile(.50), warm_open_p95_ms: percentile(.95),
      correct: rows.filter(row => row.correct).length, total: rows.length,
      skipped:rows.filter(row => row.skipped).length, rows }, null, 2));
    if (!baseline && (unintended || rows.some(row => !row.skipped && (!row.correct ||
        (!liveText && !visual && row.modelRequests))))) {
      process.exitCode = 1;
    }
  } finally {
    skyrise?.kill();
    if (ws?.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ id: 0, method: 'Browser.close' }));
      await Promise.race([once(chrome, 'exit'), delay(2000)]);
      ws.close();
    }
    if (chrome.exitCode === null) chrome.kill();
    server.close();
    model?.close();
    // Remove only the profile created above, after the browser stops using it.
    if (dirname(realpathSync(profile)) === tempRoot) {
      await rm(profile, { recursive: true, maxRetries: 5, retryDelay: 100 })
        .catch(error => console.error('Temporary profile cleanup:', error.code));
    }
  }
}

main().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
