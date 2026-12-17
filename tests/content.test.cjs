const test = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const script = readFileSync(require.resolve('../src/drivers/content.js'), 'utf8');

function fixture() {
  const location = new URL('https://feed.example/home');
  const window = {};
  const links = [];
  const document = { querySelector: () => null, querySelectorAll: () => links };
  const scan = runInNewContext(script, { document, location, window, top: window,
    innerWidth: 900, innerHeight: 700 });
  function node(text, x, y, width = 200, height = 100) {
    return {
      innerText: text, closest: () => null, querySelector: () => null,
      getBoundingClientRect: () => ({ left: x, top: y, right: x + width, bottom: y + height, width, height }),
    };
  }
  function link(path, x, y, alt) {
    const url = new URL(path, location);
    const photo = alt == null ? null : { ...node('', x, y), alt };
    const a = {
      ...node('', x, y), origin: url.origin, href: url.href, username: url.username,
      matches: () => false, hasAttribute: () => false, getAttribute: () => null,
      querySelector: selector => selector === 'img' ? photo : null,
    };
    links.push(a);
    return a;
  }
  return { scan, links, link, location, node, document };
}

test('pictures follow viewport order, collapse duplicate links and exclude unavailable targets', () => {
  const { scan, link } = fixture();
  link('/b', 300, 10, 'Right');
  link('/c', 0, 200, 'Below');
  link('/a', 0, 10, 'Left');
  link('/a', 0, 20, 'Duplicate');
  link('/outside', 0, 900, 'Below viewport');
  link('/hidden', 0, 0, 'Hidden').checkVisibility = () => false;
  link('/new', 0, 0, 'New tab').target = '_blank';
  link('/download', 0, 0, 'Download').hasAttribute = name => name === 'download';
  link('/button', 0, 0, 'Action').matches = () => true;
  link('https://other.example/path', 0, 0, 'Offsite');
  link('/home', 0, 0, 'Same page');
  assert.deepEqual(Array.from(scan().items, row => row.text), ['Left', 'Right', 'Below']);
});

test('live resolution fails closed after reordering, replacement or navigation', () => {
  const { scan, links, link, location } = fixture();
  const chosen = link('/a', 0, 60, 'Lake');
  const expected = { ...scan().items[0], index: 0, page: location.href };
  assert.equal(scan(expected), chosen);
  link('/b', 0, 0, 'Mountain');
  assert.equal(scan(expected), null);
  links.pop();
  chosen.querySelector('img').alt = 'Changed';
  assert.equal(scan(expected), null);
  chosen.querySelector('img').alt = 'Lake';
  chosen.href = 'https://feed.example/replaced';
  assert.equal(scan(expected), null);
  chosen.href = expected.href;
  location.pathname = '/elsewhere';
  assert.equal(scan(expected), null);
});

test('feed post uses the timestamp permalink and its own excerpt, skipping profile links', () => {
  const { scan, node, link } = fixture();
  const article = node('', 0, 0);
  const body = node('Rust    news', 0, 60);
  article.querySelector = selector => selector.startsWith('p,') ? body : null;
  const profile = link('/user', 0, 0);
  const permalink = link('/user/status/1', 200, 0);
  profile.closest = permalink.closest = selector => selector.startsWith('article') ? article : null;
  permalink.querySelector = selector => selector === 'time' ? {} : null;
  const { items } = scan();
  assert.equal(items.length, 1);
  assert.equal(items[0].kind, 'post');
  assert.equal(items[0].href, permalink.href);
  assert.equal(items[0].text, 'Rust news');
  body.closest = () => ({});
  assert.equal(scan().items[0].text, '');
});

test('headline and figure caption supply context and the result is bounded', () => {
  const { scan, node, link, document } = fixture();
  const headline = node('Local news', 0, 0);
  link('/news', 0, 0).closest = selector => selector.startsWith('h1') ? headline : null;
  const figure = node('', 0, 120);
  figure.querySelector = selector => selector === 'figcaption' ? node('Island', 0, 230) : null;
  link('/island', 0, 120, 'Beach').closest = selector => selector.startsWith('figure') ? figure : null;
  for (let i = 0; i < 100; i++) link('/pin/' + i, 0, 300, 'Pin');
  const { items } = scan();
  assert.equal(items.length, 64);
  assert.equal(items[0].kind, 'article');
  assert.equal(items[0].text, 'Local news');
  assert.equal(items[1].text, 'Beach | Island');
  document.querySelector = () => ({});
  assert.equal(scan(), null);
});

test('a linked headline and separate thumbnail retain both article and image identity', () => {
  for (const reverse of [true, false]) {
    const { scan, node, link, links } = fixture();
    const title = node('Rust release', 0, 150);
    link('/story', 0, 150).closest = selector => selector.startsWith('h1') ? title : null;
    const image = link('/story', 0, 0, 'Crab');
    if (reverse) links.reverse();
    const { items, url } = scan();
    assert.equal(items.length, 1);
    assert.equal(items[0].kind, 'article');
    assert.equal(items[0].image, true);
    assert.equal(items[0].text, 'Rust release | Crab');
    assert.equal(scan({ ...items[0], page: url, index: 0 }), image);
  }
});
