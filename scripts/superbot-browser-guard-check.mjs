// SUPERBOT-WEB-GUARD: executes the real browser_runtime.js in a minimal fake
// DOM to verify dedicated (guarded) actions: document/snapshot binding, ref
// reuse invalidation, semantic/detached/disabled/hidden/covered checks, bounded
// readiness/position wait, fast path timing and ordinary-path compatibility.
//
// Usage: node scripts/superbot-browser-guard-check.mjs
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { fileURLToPath } from 'node:url';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const runtimePath = path.join(repoRoot, 'src-tauri', 'src', 'browser_runtime.js');
const runtimeSource = fs.readFileSync(runtimePath, 'utf8');

class FakeEvent {
  constructor(type, init = {}) {
    this.type = type;
    Object.assign(this, init);
    this.defaultPrevented = false;
  }
  preventDefault() { this.defaultPrevented = true; }
  stopPropagation() {}
}

class FakeElement {
  constructor(tagName, ownerDocument) {
    this.tagName = String(tagName).toUpperCase();
    this.nodeType = 1;
    this.ownerDocument = ownerDocument || null;
    this.parentNode = null;
    this.children = [];
    this.attributes = Object.create(null);
    this.style = {};
    this.textContent = '';
    this.innerText = '';
    this.disabled = false;
    this.readOnly = false;
    this.isContentEditable = false;
    this.offsetWidth = 0;
    this.offsetHeight = 0;
    this._listeners = Object.create(null);
    this._events = [];
    this._rect = { left: 10, top: 20, width: 100, height: 30 };
    this._clicks = 0;
    this._value = '';
  }
  get id() { return this.getAttribute('id') || ''; }
  set id(value) { this.setAttribute('id', value); }
  get parentElement() { return this.parentNode; }
  get isConnected() {
    let node = this;
    while (node.parentNode) node = node.parentNode;
    return !!node && node.nodeType === 9;
  }
  setAttribute(name, value) { this.attributes[name] = String(value); }
  getAttribute(name) {
    return Object.prototype.hasOwnProperty.call(this.attributes, name) ? this.attributes[name] : null;
  }
  hasAttribute(name) { return Object.prototype.hasOwnProperty.call(this.attributes, name); }
  removeAttribute(name) { delete this.attributes[name]; }
  appendChild(child) {
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = this;
    this.children.push(child);
    return child;
  }
  insertBefore(child, ref) {
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = this;
    const index = this.children.indexOf(ref);
    if (index === -1) this.children.push(child);
    else this.children.splice(index, 0, child);
    return child;
  }
  removeChild(child) {
    const index = this.children.indexOf(child);
    if (index !== -1) this.children.splice(index, 1);
    child.parentNode = null;
    return child;
  }
  remove() { if (this.parentNode) this.parentNode.removeChild(this); }
  contains(node) {
    if (node === this) return true;
    return this.children.some((child) => child.contains(node));
  }
  addEventListener(type, listener) { (this._listeners[type] ||= []).push(listener); }
  removeEventListener(type, listener) {
    const list = this._listeners[type] || [];
    const index = list.indexOf(listener);
    if (index !== -1) list.splice(index, 1);
  }
  dispatchEvent(event) {
    if (event && typeof event.type === 'string') this._events.push(event.type);
    for (const listener of this._listeners[event && event.type] || []) listener.call(this, event);
    return true;
  }
  click() {
    this._clicks += 1;
    this.dispatchEvent(new FakeEvent('click', { target: this }));
  }
  focus() { if (this.ownerDocument) this.ownerDocument.activeElement = this; }
  select() {}
  scrollIntoView() {}
  animate() {}
  closest() { return null; }
  matches(selector) {
    const value = String(selector).trim();
    if (value.startsWith('#')) return this.getAttribute('id') === value.slice(1);
    if (value.startsWith('.')) return false;
    if (/^[a-zA-Z][\w-]*$/.test(value)) return this.tagName === value.toUpperCase();
    return false;
  }
  getBoundingClientRect() {
    const r = typeof this._rect === 'function' ? this._rect() : this._rect;
    return {
      x: r.left, y: r.top, left: r.left, top: r.top,
      right: r.left + r.width, bottom: r.top + r.height,
      width: r.width, height: r.height,
    };
  }
  querySelector(selector) {
    const found = findElement(this, selector);
    if (found) return found;
    if (this.tagName === 'DIV' && String(selector).toLowerCase() === 'path') {
      const path = new FakeElement('path', this.ownerDocument);
      this._syntheticPath = path;
      return path;
    }
    return null;
  }
  querySelectorAll(selector) {
    const found = [];
    if (this.matches(selector)) found.push(this);
    for (const child of this.children) found.push(...child.querySelectorAll(selector));
    return found;
  }
  get value() { return this._value; }
  set value(v) { this._value = String(v); }
}

function findElement(root, selector) {
  const value = String(selector).trim();
  if (!value.startsWith('#') && !/^[a-zA-Z][\w-]*$/.test(value)) return null;
  if (value.startsWith('#')) {
    const stack = [root];
    while (stack.length) {
      const node = stack.shift();
      if (!node) continue;
      if (node.getAttribute && node.getAttribute('id') === value.slice(1)) return node;
      stack.push(...(node.children || []));
    }
    return null;
  }
  if (root.tagName === value.toUpperCase()) return root;
  const stack = [...(root.children || [])];
  while (stack.length) {
    const node = stack.shift();
    if (!node) continue;
    if (node.tagName === value.toUpperCase()) return node;
    stack.push(...(node.children || []));
  }
  return null;
}

function makeStorage() {
  const data = new Map();
  return {
    get length() { return data.size; },
    key(index) { return [...data.keys()][index] ?? null; },
    getItem(key) { return data.has(String(key)) ? data.get(String(key)) : null; },
    setItem(key, value) { data.set(String(key), String(value)); },
    removeItem(key) { data.delete(String(key)); },
    clear() { data.clear(); },
  };
}

function createPage({ url = 'http://127.0.0.1/a', title = 'Page A', tabId = 'tab-a' } = {}) {
  const documentObject = {
    nodeType: 9,
    title,
    cookie: '',
    activeElement: null,
    documentElement: null,
    body: null,
    defaultView: null,
    _listeners: Object.create(null),
    addEventListener(type, listener) { (this._listeners[type] ||= []).push(listener); },
    removeEventListener(type, listener) {
      const list = this._listeners[type] || [];
      const index = list.indexOf(listener);
      if (index !== -1) list.splice(index, 1);
    },
    createElement(tagName) { return new FakeElement(String(tagName).toLowerCase(), documentObject); },
    querySelector(selector) {
      if (String(selector).includes('handoff')) return null;
      return findElement(documentObject.documentElement, selector);
    },
    querySelectorAll(selector) {
      if (String(selector).includes('handoff')) return [];
      return documentObject.documentElement ? documentObject.documentElement.querySelectorAll(selector) : [];
    },
    elementFromPoint(x, y) {
      if (page.hitOverride) return page.hitOverride;
      const stack = [...documentObject.body.children].reverse();
      for (const node of stack) {
        if (isAnvilOwned(node)) continue;
        if (!node.isConnected) continue;
        if (node.style && (node.style.display === 'none' || node.style.visibility === 'hidden')) continue;
        const r = node.getBoundingClientRect();
        if (r.width <= 0 || r.height <= 0) continue;
        if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) return node;
      }
      return documentObject.body;
    },
  };
  const isAnvilOwned = (node) => {
    if (!node || node.nodeType !== 1) return false;
    if (node.hasAttribute && node.hasAttribute('data-anvil-ui')) return true;
    const id = String(node.id || '');
    return id.startsWith('__anvil_');
  };

  const html = new FakeElement('html', documentObject);
  const body = new FakeElement('body', documentObject);
  documentObject.documentElement = html;
  documentObject.body = body;
  html.parentNode = documentObject;
  html.appendChild(body);
  documentObject.activeElement = body;

  const pendingReplies = new Map();
  const invocations = [];
  const listeners = Object.create(null);
  const nativeDialogs = { alert: [], confirm: [], prompt: [] };
  function fakeSetTimeout(fn, ms) {
    const delay = Number(ms) || 0;
    if (delay > 1000) return 0;
    return setTimeout(fn, delay);
  }
  const windowObject = {
    devicePixelRatio: 1,
    Event: FakeEvent,
    MouseEvent: FakeEvent,
    PointerEvent: FakeEvent,
    KeyboardEvent: FakeEvent,
    alert(message) { nativeDialogs.alert.push(message); return undefined; },
    confirm(message) { nativeDialogs.confirm.push(message); return false; },
    prompt(message, defaultValue) { nativeDialogs.prompt.push([message, defaultValue]); return null; },
    innerWidth: 1024,
    innerHeight: 768,
    scrollX: 0,
    scrollY: 0,
    localStorage: makeStorage(),
    sessionStorage: makeStorage(),
    addEventListener(type, listener) { (listeners[type] ||= []).push(listener); },
    removeEventListener(type, listener) {
      const list = listeners[type] || [];
      const index = list.indexOf(listener);
      if (index !== -1) list.splice(index, 1);
    },
    setTimeout: fakeSetTimeout,
    clearTimeout,
    setInterval() { return 0; },
    clearInterval() {},
    scrollTo() {},
    scrollBy(dx, dy) { this.scrollX += Number(dx) || 0; this.scrollY += Number(dy) || 0; },
    requestAnimationFrame(callback) { return fakeSetTimeout(() => callback(0), 0); },
    getComputedStyle(el) {
      const style = (el && el.style) || {};
      return {
        backgroundColor: 'rgb(255, 255, 255)',
        visibility: style.visibility || 'visible',
        display: style.display || 'block',
        opacity: style.opacity != null ? String(style.opacity) : '1',
      };
    },
    __TAURI_INTERNALS__: {
      invoke(command, args) {
        const reply = args && args.reply;
        invocations.push({ command, reply });
        if (reply && reply.id != null && pendingReplies.has(reply.id)) {
          const resolve = pendingReplies.get(reply.id);
          pendingReplies.delete(reply.id);
          resolve(reply);
        }
        return Promise.resolve();
      },
    },
  };
  windowObject.window = windowObject;
  documentObject.defaultView = windowObject;

  const locationObject = {
    href: url,
    protocol: 'http:',
    hostname: '127.0.0.1',
    origin: 'http://127.0.0.1',
    pathname: new URL(url).pathname,
    reload() {},
  };
  const historyObject = { pushState() {}, replaceState() {}, back() {}, forward() {} };
  const sandbox = {
    window: windowObject,
    document: documentObject,
    location: locationObject,
    history: historyObject,
    navigator: {},
    performance: { now: () => Date.now() },
    fetch() { return Promise.resolve({ ok: true }); },
    Event: FakeEvent,
    MouseEvent: FakeEvent,
    DataTransfer: class DataTransfer {
      constructor() { this._data = new Map(); }
      setData(type, value) { this._data.set(type, String(value)); }
      getData(type) { return this._data.get(type) || ''; }
    },
    ClipboardEvent: FakeEvent,
    HTMLElement: FakeElement,
    HTMLInputElement: FakeElement,
    HTMLTextAreaElement: FakeElement,
    HTMLSelectElement: FakeElement,
    Element: FakeElement,
    Node: FakeElement,
    CSS: { escape: (value) => String(value) },
    URL,
    getComputedStyle: windowObject.getComputedStyle,
    setTimeout: fakeSetTimeout,
    clearTimeout,
    setInterval: windowObject.setInterval,
    clearInterval: windowObject.clearInterval,
  };
  vm.createContext(sandbox);
  const source = runtimeSource
    .replaceAll('__ANVIL_PORT__', '57121')
    .replaceAll('__ANVIL_TAB_ID__', JSON.stringify(tabId))
    .replaceAll('__ANVIL_TOKEN__', JSON.stringify(`token-${tabId}`));
  vm.runInContext(source, sandbox, { filename: 'browser_runtime.js' });

  let nextRunId = 1;
  function run(id, method, params) {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        pendingReplies.delete(id);
        reject(new Error(`timed out waiting for ${method} reply (id=${id})`));
      }, 2500);
      pendingReplies.set(id, (reply) => {
        clearTimeout(timer);
        resolve(reply);
      });
      windowObject.__anvilBrowser.run(id, method, params || {}, 57121);
    });
  }
  function make(tag, id, text, attributes = {}) {
    const el = new FakeElement(tag, documentObject);
    if (id) el.setAttribute('id', id);
    for (const [k, v] of Object.entries(attributes)) el.setAttribute(k, v);
    if (text != null) { el.textContent = text; el.innerText = text; }
    const index = body.children.length;
    el._rect = { left: 10 + index * 120, top: 20, width: 100, height: 30 };
    body.appendChild(el);
    return el;
  }
  const page = {
    window: windowObject,
    document: documentObject,
    body,
    run,
    runId: () => nextRunId++,
    send: (method, params) => run(nextRunId++, method, params),
    make,
    hitOverride: null,
    invocations,
    pendingReplies,
    plain: (value) => JSON.parse(JSON.stringify(value)),
    guard: (reply, extra = {}) => ({
      documentId: reply.post_state && reply.post_state.documentId,
      snapshotId: reply.post_state && reply.post_state.snapshotId,
      fast: true,
      waitMs: 200,
      ...extra,
    }),
  };
  return page;
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const errCode = (reply) => reply && reply.error && reply.error.code;
const errDisposition = (reply) => (reply && reply.error && reply.error.disposition) || {};
const errMessage = (reply) => String((reply && reply.error && reply.error.message) || '');

// 1. Dedicated first action (A page): snapshot binds doc+snapshot, fast click
//    hits only @1 (A's button, same visible text as B's) and keeps feedback.
const pageA = createPage({ url: 'http://127.0.0.1/a', title: 'Page A', tabId: 'tab-a' });
const a1 = pageA.make('button', 'go-a', '查看');
const a2 = pageA.make('button', 'go-b', '查看');
const snapA1 = await pageA.send('snapshot', { limit: 10 });
assert.equal(snapA1.ok, true, JSON.stringify(snapA1));
assert.equal(typeof snapA1.post_state.documentId, 'string', 'snapshot post_state must expose documentId');
assert.ok(snapA1.post_state.documentId.length >= 6, 'documentId must be a real per-document token');
assert.ok(Number(snapA1.post_state.snapshotId) >= 1, 'snapshotId must be monotonic');
const rowsA1 = pageA.plain(snapA1.value);
assert.equal(rowsA1.length, 2, JSON.stringify(rowsA1));
assert.equal(rowsA1[0].ref, '@1');
assert.equal(rowsA1[0].nameAttr, '');
assert.equal(rowsA1[0].name, '查看'); // same visible text intentionally
const snapA1b = await pageA.send('snapshot', { limit: 10 });
assert.equal(Number(snapA1b.post_state.snapshotId), Number(snapA1.post_state.snapshotId), 'identical snapshot should dedupe');
assert.deepEqual(pageA.plain(snapA1b.value), rowsA1, 'deduped snapshot rows changed');
const fastStart = Date.now();
const fastClick = await pageA.send('click', { ref: '@1', __guard: pageA.guard(snapA1) });
const fastMs = Date.now() - fastStart;
assert.equal(fastClick.ok, true, `dedicated click failed: ${JSON.stringify(fastClick)}`);
assert.equal(a1._clicks, 1, 'dedicated click did not hit @1 target');
assert.equal(a2._clicks, 0, 'dedicated click hit the same-named sibling');
assert.ok(fastClick.post_state.documentId === snapA1.post_state.documentId, 'document changed unexpectedly');
const bubble = pageA.document.querySelector('#__anvil_bubble');
assert.ok(bubble && String(bubble.textContent).includes('点击'), 'dedicated click dropped visible action feedback');

// 2. Clicking changed focus, so the next snapshot bumps identity and invalidates
//    the old guard; a fresh snapshot/guard can act, and ordinary (unguarded)
//    click still uses the old hint wait and succeeds.
const snapA2 = await pageA.send('snapshot', { limit: 10 });
assert.ok(Number(snapA2.post_state.snapshotId) > Number(snapA1.post_state.snapshotId), 'focus change should refresh snapshot');
const staleAfterAction = await pageA.send('click', { ref: '@2', __guard: pageA.guard(snapA1) });
assert.equal(staleAfterAction.ok, false, 'old guard after focus refresh must fail');
assert.equal(errCode(staleAfterAction), 'stale_ref');
assert.equal(a2._clicks, 0);
const snapA2b = await pageA.send('snapshot', { limit: 10 });
assert.equal(Number(snapA2b.post_state.snapshotId), Number(snapA2.post_state.snapshotId), 'identical snapshot should dedupe');
const guardedAgain = await pageA.send('click', { ref: '@2', __guard: pageA.guard(snapA2b) });
assert.equal(guardedAgain.ok, true, JSON.stringify(guardedAgain));
assert.equal(a2._clicks, 1, 'second guarded click missed @2');
const slowStart = Date.now();
const ordinaryClick = await pageA.send('click', { ref: '@1' });
const slowMs = Date.now() - slowStart;
assert.equal(ordinaryClick.ok, true, JSON.stringify(ordinaryClick));
assert.equal(a1._clicks, 2, 'ordinary click regressed');
assert.ok(slowMs >= 160, `ordinary click timing changed: ${slowMs}ms`);

// Re-snapshot so #3 uses the latest document/snapshot identity.
const snapA2c = await pageA.send('snapshot', { limit: 10 });

// 3. Snapshot reuse: removing @1 reassigns @1 to another same-named button;
//    an old guard must not click the substitute.
pageA.body.removeChild(a1);
const snapA3 = await pageA.send('snapshot', { limit: 10 });
const rowsA3 = pageA.plain(snapA3.value);
assert.equal(rowsA3[0].ref, '@1');
assert.equal(rowsA3[0].nameAttr, '');
assert.equal(rowsA3[0].name, '查看');
assert.ok(Number(snapA3.post_state.snapshotId) > Number(snapA1.post_state.snapshotId), 'changed DOM must bump snapshotId');
const staleBefore = a2._clicks;
const staleClick = await pageA.send('click', { ref: '@1', __guard: pageA.guard(snapA2c) });
assert.equal(staleClick.ok, false, 'old snapshot guard must be rejected after refs were reassigned');
assert.equal(errCode(staleClick), 'stale_ref', JSON.stringify(staleClick));
assert.equal(errDisposition(staleClick).delivered, 'not_delivered');
assert.equal(errDisposition(staleClick).retry, 'safe');
assert.equal(a2._clicks, staleBefore, 'stale guard clicked the substituted same-named button');

// 4. Semantic change without a new snapshot: target text changes; guard fails
//    before any side effect.
a2.textContent = '删除';
a2.innerText = '删除';
const semanticBefore = a2._clicks;
const semanticEventsBefore = a2._events.length;
const semanticClick = await pageA.send('click', { ref: '@1', __guard: pageA.guard(snapA3) });
assert.equal(semanticClick.ok, false, 'semantic change must reject guarded click');
assert.equal(errCode(semanticClick), 'stale_ref', JSON.stringify(semanticClick));
assert.equal(a2._clicks, semanticBefore, 'semantic mismatch still clicked');
assert.equal(a2._events.length, semanticEventsBefore, 'semantic mismatch still dispatched events');

// 5. Dedicated fill/press validate before side effects; stale fill leaves value untouched.
const pageF = createPage({ url: 'http://127.0.0.1/f', title: 'Form', tabId: 'tab-f' });
const input = pageF.make('input', 'name', '', { type: 'text', placeholder: '姓名' });
const snapF = await pageF.send('snapshot', { limit: 10 });
const fillStart = Date.now();
const fillOk = await pageF.send('fill', { ref: '@1', value: 'Ada', __guard: pageF.guard(snapF) });
const fillMs = Date.now() - fillStart;
assert.equal(fillOk.ok, true, JSON.stringify(fillOk));
assert.equal(input.value, 'Ada');
assert.ok(fillMs < 120, `dedicated fill still waited for old hint: ${fillMs}ms`);
const snapF2 = await pageF.send('snapshot', { limit: 10 });
assert.ok(Number(snapF2.post_state.snapshotId) > Number(snapF.post_state.snapshotId), 'input value change must refresh snapshot');
const staleFill = await pageF.send('fill', { ref: '@1', value: 'Mallory', __guard: pageF.guard(snapF) });
assert.equal(staleFill.ok, false, 'stale guarded fill must fail');
assert.equal(errCode(staleFill), 'stale_ref');
assert.equal(input.value, 'Ada', 'stale guarded fill mutated the input');
await pageF.send('focusTarget', { ref: '@1' });
const pressSnap = await pageF.send('snapshot', { limit: 10 });
const pressEventsBefore = input._events.filter((type) => type.startsWith('key')).length;
const stalePress = await pageF.send('press', { key: 'Enter', ref: '@1', __guard: pageF.guard(snapF) });
assert.equal(stalePress.ok, false, 'stale guarded press must fail');
assert.equal(input._events.filter((type) => type.startsWith('key')).length, pressEventsBefore, 'stale press dispatched keyboard events');
const pressOk = await pageF.send('press', { key: 'Enter', ref: '@1', __guard: pageF.guard(pressSnap) });
assert.equal(pressOk.ok, true, JSON.stringify(pressOk));
assert.ok(input._events.some((type) => type === 'keydown'), 'guarded press did not dispatch keydown');

// 6. Detached, hidden, disabled, covered states fail closed (bounded wait, no action).
const pageS = createPage({ url: 'http://127.0.0.1/s', title: 'States', tabId: 'tab-s' });
const det = pageS.make('button', 'det', '查看', { name: 'det' });
const hidden = pageS.make('button', 'hid', '打开', { name: 'hid' });
const disabled = pageS.make('button', 'dis', '确认', { name: 'dis' });
const covered = pageS.make('button', 'cov', '继续', { name: 'cov' });
const snapS = await pageS.send('snapshot', { limit: 10 });
const rowsS = pageS.plain(snapS.value);
const refByName = (nameAttr) => rowsS.find((row) => row.nameAttr === nameAttr).ref;
pageS.body.removeChild(det);
const detachedClick = await pageS.send('click', { ref: refByName('det'), __guard: pageS.guard(snapS) });
assert.equal(detachedClick.ok, false, JSON.stringify(detachedClick));
assert.equal(errCode(detachedClick), 'stale_ref');
assert.equal(det._clicks, 0);
assert.equal(det._events.length, 0, 'detached target received events');
hidden.style.display = 'none';
const hiddenStart = Date.now();
const hiddenClick = await pageS.send('click', { ref: refByName('hid'), __guard: pageS.guard(snapS, { waitMs: 30 }) });
const hiddenMs = Date.now() - hiddenStart;
assert.equal(hiddenClick.ok, false, JSON.stringify(hiddenClick));
assert.equal(errCode(hiddenClick), 'target_not_ready');
assert.equal(errDisposition(hiddenClick).not_delivered, undefined);
assert.equal(errDisposition(hiddenClick).delivered, 'not_delivered');
assert.equal(hidden._clicks, 0);
assert.equal(hidden._events.length, 0, 'hidden target received events');
assert.ok(hiddenMs < 250, `hidden wait was not bounded: ${hiddenMs}ms`);
hidden.style.display = 'block';
disabled.disabled = true;
const disabledClick = await pageS.send('click', { ref: refByName('dis'), __guard: pageS.guard(snapS, { waitMs: 20 }) });
assert.equal(disabledClick.ok, false, JSON.stringify(disabledClick));
assert.equal(errCode(disabledClick), 'target_not_ready');
assert.equal(disabled._clicks, 0);
assert.equal(disabled._events.length, 0, 'disabled target received events');
disabled.disabled = false;
const overlay = new FakeElement('div', pageS.document);
overlay.setAttribute('id', 'overlay');
pageS.body.appendChild(overlay);
pageS.hitOverride = overlay;
const coveredClick = await pageS.send('click', { ref: refByName('cov'), __guard: pageS.guard(snapS, { waitMs: 20 }) });
assert.equal(coveredClick.ok, false, JSON.stringify(coveredClick));
assert.equal(errCode(coveredClick), 'target_not_ready');
assert.match(errMessage(coveredClick), /covered|遮挡/i);
assert.equal(covered._clicks, 0);
assert.equal(covered._events.length, 0, 'covered target received events');
pageS.hitOverride = null;
overlay.remove();

// 7. Bounded wait recovers when a target becomes ready; position instability fails explainably.
hidden.style.display = 'none';
setTimeout(() => { hidden.style.display = 'block'; }, 25);
const recoverStart = Date.now();
const recovered = await pageS.send('click', { ref: refByName('hid'), __guard: pageS.guard(snapS, { waitMs: 180 }) });
const recoverMs = Date.now() - recoverStart;
assert.equal(recovered.ok, true, `bounded recovery failed: ${JSON.stringify(recovered)}`);
assert.equal(hidden._clicks, 1);
assert.ok(recoverMs >= 20 && recoverMs < 200, `bounded recovery timing unexpected: ${recoverMs}ms`);

const pageM = createPage({ url: 'http://127.0.0.1/m', title: 'Moving', tabId: 'tab-m' });
const mover = pageM.make('button', 'move', '查看');
let calls = 0;
mover._rect = () => {
  calls += 1;
  return { left: 10 + calls * 2, top: 20, width: 100, height: 30 };
};
const snapM = await pageM.send('snapshot', { limit: 5 });
const unstable = await pageM.send('click', { ref: '@1', __guard: pageM.guard(snapM, { waitMs: 40 }) });
assert.equal(unstable.ok, false, JSON.stringify(unstable));
assert.equal(errCode(unstable), 'target_unstable');
assert.equal(errDisposition(unstable).delivered, 'not_delivered');
assert.equal(mover._clicks, 0);

// 8. A new document with the same-named button rejects the old document guard.
const pageB = createPage({ url: 'http://127.0.0.1/b', title: 'Page B', tabId: 'tab-b' });
const b1 = pageB.make('button', 'go-a', '查看');
const snapB = await pageB.send('snapshot', { limit: 5 });
assert.notEqual(snapB.post_state.documentId, snapA1.post_state.documentId, 'fresh document must get a fresh documentId');
const crossDoc = await pageB.send('click', { ref: '@1', __guard: pageA.guard(snapA1) });
assert.equal(crossDoc.ok, false, 'old document guard must fail on new document');
assert.equal(errCode(crossDoc), 'stale_ref');
assert.equal(b1._clicks, 0, 'old guard clicked a same-named button on another document');

// 9. Ordinary snapshot/action interleaved with guarded snapshots/actions keep old protocol.
const snapOrd = await pageB.send('snapshot', { limit: 5 });
assert.equal(Number(snapOrd.post_state.snapshotId), Number(snapB.post_state.snapshotId), 'ordinary snapshot after guarded snapshot did not dedupe unchanged page');
const ordClick = await pageB.send('click', { ref: '@1' });
assert.equal(ordClick.ok, true, JSON.stringify(ordClick));
assert.equal(b1._clicks, 1);
const guardAfterOrd = await pageB.send('click', { ref: '@1', __guard: pageB.guard(snapB) });
assert.equal(guardAfterOrd.ok, true, JSON.stringify(guardAfterOrd));
assert.equal(b1._clicks, 2);

console.log(JSON.stringify({
  ok: true,
  timingsMs: {
    dedicatedClick: fastMs,
    ordinaryClick: slowMs,
    dedicatedFill: fillMs,
    hiddenWait: hiddenMs,
    recoveredWait: recoverMs,
  },
  documentIds: {
    a: snapA1.post_state.documentId,
    b: snapB.post_state.documentId,
  },
  snapshotIds: {
    a1: Number(snapA1.post_state.snapshotId),
    a3: Number(snapA3.post_state.snapshotId),
    b: Number(snapB.post_state.snapshotId),
  },
}));
