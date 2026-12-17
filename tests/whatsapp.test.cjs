const test = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const script = readFileSync(require.resolve('../src/drivers/whatsapp.js'), 'utf8');

function fixture() {
  const node = title => ({ title, getClientRects: () => [1], closest: () => null });
  const field = { ...node(), innerText: 'Alex' };
  const editor = node();
  const header = node('Alex');
  const row = title => {
    const label = node(title);
    return { ...node(), querySelector: () => label };
  };
  const rows = [row('Alexandra'), row('Alex')];
  const document = {
    querySelectorAll(selector) {
      if (selector.startsWith('#side ')) return [field];
      if (selector.startsWith('#main header')) return [header];
      if (selector.startsWith('#main footer')) return [editor];
      if (selector.includes('aria-busy')) return [];
      return rows;
    },
  };
  const location = { origin: 'https://web.whatsapp.com' };
  const window = {};
  const find = runInNewContext(script, { document, location, window, top: window });
  return { find, rows, row, field, header, editor, location };
}

test('only one exact visible contact can be selected', () => {
  const { find, rows, row } = fixture();
  assert.equal(find('result', 'alex'), rows[1].querySelector());
  rows.push(rows[1]);
  assert.equal(find('result', 'Alex'), rows[1].querySelector());
  rows.push(row('Alex'));
  assert.equal(find('result', 'Alex'), 'ambiguous contact');
  rows.splice(1);
  assert.equal(find('result', 'Alex'), null);
});

test('wrong chat, changed search and wrong origin block drafting', () => {
  const { find, field, header, editor, location } = fixture();
  assert.equal(find('editor', 'Alex'), editor);
  header.title = 'Alexandra';
  assert.equal(find('editor', 'Alex'), null);
  field.innerText = 'Other';
  assert.equal(find('search', 'Alex'), 'search already in use');
  assert.equal(find('result', 'Alex'), 'search changed');
  location.origin = 'https://example.com';
  assert.equal(find('editor', 'Alex'), 'wrong site');
});
