// Run with node --test checks/discovery_offline.mjs. WebView2 covers DOM
// events, focus and layout. Here we vary the data behind the same UI actions.
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import test from 'node:test';
import {createContext, runInContext} from 'node:vm';

const ui = file => readFileSync(new URL('../console/ui/' + file, import.meta.url), 'utf8');
const kit = ui('kit.js');
const discover = ui('discover.js');
const item = {day: 5, mikan: 310, title: '云海车站'};
const season = {year: 2033, quarter: 3};

function fixture(rpc) {
  const input = {value: ''};
  const catalog = {contains: () => false, querySelector: () => ({focus() {}})};
  const surface = {querySelector: () => input};
  const nodes = {'#surface': surface, '#panel': {open: false}, '#catalog': catalog, '[data-form=find] input': input};
  const context = createContext({document: {querySelector: key => nodes[key]}});
  const ac = runInContext(kit + '\nAC', context, {filename: 'kit.js'});
  Object.assign(ac, {mount: {}, rpc, message: String, failure: (error, action) => ac.empty(error, '', action)});
  Object.assign(ac.s, {page: 'discover', data: {shows: []}});
  runInContext(discover, context, {filename: 'discover.js'});
  Object.assign(ac.discovery, season);
  return {ac, state: ac.discovery, markup: () => catalog.innerHTML};
}

test('all 15 nonempty quarter sets × 4 previous quarters select a listed season', async () => {
  const target = new Date().getFullYear() + 1;
  for (let mask = 1; mask < 16; mask++) {
    const listed = [1, 2, 3, 4].filter(q => mask & (1 << (q - 1)));
    const seasons = listed.map(quarter => ({year: target, quarter}));
    const requests = [];
    const {ac, state, markup} = fixture(async (method, input) => {
      requests.push([method, input.year, input.quarter]);
      return {...input, items: [item]};
    });
    for (const previous of [1, 2, 3, 4]) {
      Object.assign(state, {index: seasons, indexAt: Date.now(), quarter: previous, year: target - 1, day: 2});
      await ac.changes.year(String(target));
      const expected = listed.includes(previous) ? previous : listed.at(-1);
      assert.deepEqual(requests.splice(0), [['calendar', target, expected]]);
      assert.equal(state.day, -1);
      assert.match(markup(), /云海车站/);
      const select = markup().match(/<select name="quarter"[^>]*>(.*?)<\/select>/s)[1];
      assert.deepEqual(Array.from(select.matchAll(/<option value="(\d)"/g), m => Number(m[1])), listed);
    }
  }
});

test('switching years during initial load resolves against the winning directory', async () => {
  const year = new Date().getFullYear() - 4;
  const pending = [], requests = [];
  const {ac, state, markup} = fixture(async (method, input) => {
    if (method === 'seasons') return new Promise(resolve => pending.push(resolve));
    requests.push([input.year, input.quarter]);
    return {...input, items: input.quarter === 2 ? [item] : []};
  });
  const initial = ac.actions.refetch();
  const switched = ac.changes.year(String(year));
  assert.equal(pending.length, 2);
  pending[1]({seasons: [{year, quarter: 2}]});
  await switched;
  pending[0]({seasons: [{year, quarter: 4}]});
  await initial;
  assert.deepEqual(requests, [[year, 2]]);
  assert.equal(state.quarter, 2);
  assert.match(markup(), /云海车站/);
});

test('retry rechecks an automatic choice but leaves a manual quarter alone', async () => {
  const year = new Date().getFullYear() - 1;
  let online = false;
  const {ac, state} = fixture(async (method, input) => {
    if (method === 'seasons') {
      if (!online) throw new Error('offline');
      return {seasons: [{year, quarter: 2}]};
    }
    return {...input, items: input.quarter === 2 ? [item] : []};
  });
  await ac.changes.year(String(year));
  assert.ok(state.indexFailed);
  online = true;
  await ac.actions.refetch();
  assert.equal(state.quarter, 2);
  online = false;
  await ac.actions.refetch();
  await ac.changes.quarter('4');
  online = true;
  await ac.actions.refetch();
  assert.equal(state.quarter, 4);
  assert.equal(state.result.items.length, 0);
});

test('resource-only results survive a failed second source and preserve the day on return', async () => {
  const calls = [];
  const {ac, state, markup} = fixture(async (method, input) => {
    calls.push(method);
    if (method === 'seasons') return {seasons: [season]};
    if (method === 'calendar') return {...input, items: [item]};
    return {mikan: [], bangumi: [], available: {mikan: true, bangumi: false}, partial: true,
      failed: ['bangumi_failed'], resourceCount: 1, resources: [{title: '[组] ' + input.q + ' 03~05'}]};
  });
  await ac.actions.refetch();
  ac.actions.weekday('5');
  await ac.forms.find({q: ' 星岸列车 '});
  assert.match(markup(), /星岸列车 03~05/);
  assert.match(markup(), /已保留可读取的结果/);
  assert.doesNotMatch(markup(), /没有匹配条目/);
  await ac.actions.calendar();
  assert.deepEqual([state.year, state.quarter, state.day], [season.year, season.quarter, 5]);
  assert.match(markup(), /云海车站/);
  assert.deepEqual(calls, ['seasons', 'calendar', 'search']);
});

test('empty schedules and failures preserve navigation and the last good snapshot', async () => {
  let mode = 'ok';
  const {ac, state, markup} = fixture(async (method, input) => {
    if (method === 'seasons') return {seasons: [season, {...season, quarter: 4}]};
    if (mode === 'error') throw new Error('calendar_incomplete');
    return {...input, items: mode === 'ok' ? [item] : []};
  });
  await ac.actions.refetch();
  for (mode of ['empty', 'error']) {
    await ac.changes.quarter(4);
    assert.match(markup(), mode === 'empty' ? /本季暂无排期/ : /calendar_incomplete/);
    for (const control of ['name="year"', 'name="quarter"', 'data-go="calendar"', 'data-go="currentSeason"']) {
      assert.ok(markup().includes(control), control);
    }
    await ac.actions.calendar();
    assert.equal(state.quarter, season.quarter);
    assert.match(markup(), /云海车站/);
  }
});
