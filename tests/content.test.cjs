const test = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const script = readFileSync(require.resolve('../src/drivers/content.js'), 'utf8');

function fixture() {
  const location = new URL('https://feed.example/home');
  const window = {};
  const links = [];
  const document = { querySelector: () => null, querySelectorAll: selector => selector === 'a[href]' ? links : [] };
  const capture = runInNewContext(script, { document, location, window, top: window,
    innerWidth: 900, innerHeight: 700 });
  const scan = () => capture()?.data ?? null;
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
      ...node('', x, y), origin: url.origin, href: url.href, username: url.username, protocol:url.protocol, pathname:url.pathname,
      matches: () => false, hasAttribute: () => false, getAttribute: () => null,
      querySelector: selector => selector === 'img' ? photo : null,
    };
    links.push(a);
    return a;
  }
  return { capture, scan, links, link, location, node, document };
}

test('navigation uses exact visible labels, detects ambiguity and rechecks the DOM', () => {
  const { capture, link, links } = fixture();
  const a = link('/settings', 10, 10);
  a.innerText = 'Account  Settings';
  a.closest = selector => selector.includes('nav') ? {} : null;
  const options = {label:'account settings'};
  assert.equal(capture().data.items.length, 0);
  assert.equal(capture({label:'settings'}).data.items.length, 0);
  assert.equal(capture(options).pick(0), a);
  link('/settings', 10, 120).innerText = a.innerText;
  link('https://outside.example/config', 10, 300).innerText = a.innerText;
  const original = capture(options);
  assert.equal(original.data.items.length, 1);
  link('/other', 10, 460).innerText = a.innerText;
  assert.equal(capture(options).data.items.length, 2);
  assert.equal(original.pick(0), null);
  links.pop();
  a.href += '?changed';
  assert.equal(original.pick(0), null);
});

test('channel navigation requires a YouTube watch page and a visible owner link', () => {
  const {capture, link, location} = fixture();
  const options = {channel:true};
  location.href = 'https://www.youtube.com/watch?v=abc';
  link('/@sidebar', 10, 10);
  const owner = link('/@author', 10, 150);
  owner.closest = selector => selector.includes('video-owner-renderer') ? {} : null;
  assert.equal(capture(options).pick(0), owner);
  location.pathname = '/feed';
  assert.equal(capture(options).data.items.length, 0);
});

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
  const { capture, links, link, location } = fixture();
  const chosen = link('/a', 0, 60, 'Lake');
  const original = capture();
  assert.equal(original.pick(0), chosen);
  link('/b', 0, 0, 'Mountain');
  assert.equal(original.pick(0), null);
  links.pop();
  chosen.querySelector('img').alt = 'Changed';
  assert.equal(original.pick(0), null);
  chosen.querySelector('img').alt = 'Lake';
  const href = chosen.href;
  chosen.href = 'https://feed.example/replaced';
  assert.equal(original.pick(0), null);
  chosen.href = href;
  links[0] = { ...chosen };
  assert.equal(original.pick(0), null);
  links[0] = chosen;
  location.pathname = '/elsewhere';
  assert.equal(original.pick(0), null);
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
    const { capture, node, link, links } = fixture();
    const title = node('Rust release', 0, 150);
    link('/story', 0, 150).closest = selector => selector.startsWith('h1') ? title : null;
    const image = link('/story', 0, 0, 'Crab');
    if (reverse) links.reverse();
    const observed = capture();
    const { items } = observed.data;
    assert.equal(items.length, 1);
    assert.equal(items[0].kind, 'article');
    assert.equal(items[0].image, true);
    assert.equal(items[0].text, 'Rust release | Crab');
    assert.equal(observed.pick(0), image);
  }
});

test('a figure can have an unlinked picture, one open link and a separate save button', () => {
  const { scan, node, link } = fixture();
  const figure = node('', 0, 0);
  const photo = { ...node('', 0, 0), alt: '' };
  const owner = link('/detail', 0, 120);
  owner.closest = selector => selector.startsWith('figure') ? figure : null;
  figure.querySelector = selector => selector === 'a[href]' ? owner : null;
  figure.querySelectorAll = selector => selector === 'a[href]' ? [owner] : selector === 'img' ? [photo] : [];
  assert.equal(scan().items[0].image, true);
  assert.equal(scan().items[0].text, '');
});

test('a picture cannot acquire an action from an ambiguous figure', () => {
  const { scan, node, link } = fixture();
  const figure = node('', 0, 0);
  const first = link('/first', 0, 120);
  const second = link('/second', 0, 160);
  first.closest = second.closest = selector => selector.startsWith('figure') ? figure : null;
  figure.querySelector = selector => selector === 'a[href]' ? first : null;
  figure.querySelectorAll = selector => selector === 'img' ? [node('', 0, 0)] : [first, second];
  assert.equal(scan().items.some(item => item.image), false);
});

test('a cropped image keeps clipped bounds and a covered image is excluded', () => {
  const { scan, document, link } = fixture();
  const open = link('/first', 0, -30, 'Cropped');
  const covered = link('/second', 300, 0, 'Covered');
  const photo = open.querySelector('img');
  open.contains = el => el === photo;
  photo.contains = el => el === photo;
  covered.contains = covered.querySelector('img').contains = () => false;
  const overlay = { contains: () => false };
  document.elementFromPoint = x => x < 200 ? photo : overlay;
  const { items } = scan();
  assert.deepEqual(Array.from(items, item => item.text), ['Cropped']);
  assert.deepEqual({ ...items[0].bounds }, { x: 0, y: 0, width: 200, height: 70 });
});

test('section names tolerate possessives and page suffixes but reject ambiguous destinations', () => {
  const {capture, link} = fixture();
  const account = link('/me', 10, 10);
  account.innerText = 'Your profile';
  const section = {section:true, label:'profile'};
  assert.equal(capture(section).pick(0), account);
  assert.equal(capture({label:'profile'}).data.items.length, 0);
  link('/settings', 10, 120).innerText = 'Edit profile';
  assert.equal(capture(section).pick(0), account);
  link('/different', 10, 250).innerText = 'Profile page';
  assert.equal(capture(section).data.items.length, 2);
});
