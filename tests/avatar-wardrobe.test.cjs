const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const source = fs.readFileSync('src/ui/avatar.js', 'utf8');

test('body shape matches case variants on all meshes', () => {
  const fn = source.slice(source.indexOf('function setAllShapeKey('), source.indexOf('async function loadSwatchTexture('));
  const lower = [0], upper = [0], unrelated = [0];
  const context = { clamp: (v, min, max) => Math.max(min, Math.min(max, v)), meshShapeKeys: new Map([
    ['body', new Map([['chubby', [{ influences: lower, index: 0 }]]])],
    ['clothing', new Map([['CHUBBY', [{ influences: upper, index: 0 }]], ['other', [{ influences: unrelated, index: 0 }]]])],
  ]) };
  vm.createContext(context);
  vm.runInContext(`${fn}\nsetAllShapeKey('chubby', 0.65);`, context);
  assert.equal(lower[0], 0.65);
  assert.equal(upper[0], 0.65);
  assert.equal(unrelated[0], 0);
});

test('wardrobe batches different controls and preserves edits during a request', async () => {
  const code = source.slice(source.indexOf('let wardrobePostTimer = null;'), source.indexOf('function renderAvatarList()'));
  const requests = [];
  let resolveFirst;
  const context = { currentAvatarId: 'sky', currentValues: {}, currentManifest: {}, studio: false,
    applyWardrobe() {}, renderWardrobeUI() {}, status() {}, setTimeout, clearTimeout,
    fetch(_url, options) {
      requests.push(JSON.parse(options.body));
      if (requests.length === 1) return new Promise(resolve => { resolveFirst = () => resolve({ ok: true, json: async () => ({}) }); });
      return Promise.resolve({ ok: true, json: async () => ({}) });
    },
  };
  vm.createContext(context);
  vm.runInContext(`${code}\nthis.api = { pushWardrobeUpdate, flushWardrobeUpdate };`, context);
  context.api.pushWardrobeUpdate({ chest_size: 0.2 }, [{ param: 'chest', value: 0.2 }]);
  context.api.pushWardrobeUpdate({ chubby: 0.3 }, [{ param: 'chubby', value: 0.3 }]);
  const first = context.api.flushWardrobeUpdate();
  assert.deepEqual(requests[0].values, { chest_size: 0.2, chubby: 0.3 });
  assert.equal(requests[0].osc.length, 2);
  context.api.pushWardrobeUpdate({ chest_size: 0.8 }, [{ param: 'chest', value: 0.8 }]);
  resolveFirst();
  await first;
  assert.deepEqual(requests[1].values, { chest_size: 0.8 });
  assert.equal(requests[1].osc[0].value, 0.8);
});
