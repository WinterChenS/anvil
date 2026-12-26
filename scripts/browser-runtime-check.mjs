// Executes src-tauri/src/browser_runtime.js in a minimal fake DOM and checks
// real `window.__anvilBrowser.run(...)` paths (BROWSER-04).
//
// Usage: node scripts/browser-runtime-check.mjs
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { fileURLToPath } from 'node:url';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const runtimePath = path.join(repoRoot, 'src-tauri', 'src', 'browser_runtime.js');
const runtimeSource = fs
  .readFileSync(runtimePath, 'utf8')
  .replaceAll('__ANVIL_PORT__', '57121')
  .replaceAll('__ANVIL_TAB_ID__', JSON.stringify('t1'))
  .replaceAll('__ANVIL_TOKEN__', JSON.stringify('check-token'));

class FakeEvent {
  constructor(type, init = {}) {
    this.type = type;
    Object.assign(this, init);
    this.defaultPrevented = false;
  }
  preventDefault() {
    this.defaultPrevented = true;
  }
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
  }
  get id() {
    return this.getAttribute('id') || '';
  }
  set id(value) {
    this.setAttribute('id', value);
  }
  get parentElement() {
    return this.parentNode;
  }
  get isConnected() {
    let node = this;
    while (node.parentNode) node = node.parentNode;
    return !!node && node.nodeType === 9;
  }
  setAttribute(name, value) {
    this.attributes[name] = String(value);
  }
  getAttribute(name) {
    return Object.prototype.hasOwnProperty.call(this.attributes, name)
      ? this.attributes[name]
      : null;
  }
  hasAttribute(name) {
    return Object.prototype.hasOwnProperty.call(this.attributes, name);
  }
  appendChild(child) {
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = this;
    this.children.push(child);
    return child;
  }
  removeChild(child) {
    const index = this.children.indexOf(child);
    if (index !== -1) this.children.splice(index, 1);
    child.parentNode = null;
    return child;
  }
  contains(node) {
    if (node === this) return true;
    return this.children.some((child) => child.contains(node));
  }
  addEventListener(type, listener) {
    (this._listeners[type] ||= []).push(listener);
  }
  removeEventListener(type, listener) {
    const list = this._listeners[type] || [];
    const index = list.indexOf(listener);
    if (index !== -1) list.splice(index, 1);
  }
  dispatchEvent(event) {
    if (event && typeof event.type === 'string') this._events.push(event.type);
    for (const listener of this._listeners[event && event.type] || []) {
      listener.call(this, event);
    }
    return true;
  }
  focus() {
    if (this.ownerDocument) this.ownerDocument.activeElement = this;
  }
  select() {}
  scrollIntoView() {}
  animate() {}
  closest() {
    return null;
  }
  matches(selector) {
    const value = String(selector).trim();
    if (value.startsWith('#')) return this.getAttribute('id') === value.slice(1);
    if (/^[a-zA-Z][\w-]*$/.test(value)) {
      return this.tagName === value.toUpperCase();
    }
    return false;
  }
  getBoundingClientRect() {
    return { x: 10, y: 20, left: 10, top: 20, right: 110, bottom: 50, width: 100, height: 30 };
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
}

class HTMLInputElement extends FakeElement {
  constructor(ownerDocument) {
    super('input', ownerDocument);
    this._value = '';
  }
}
Object.defineProperty(HTMLInputElement.prototype, 'value', {
  configurable: true,
  get() {
    return this._value;
  },
  set(value) {
    this._value = String(value);
  },
});

class HTMLTextAreaElement extends FakeElement {
  constructor(ownerDocument) {
    super('textarea', ownerDocument);
    this._value = '';
  }
}
Object.defineProperty(HTMLTextAreaElement.prototype, 'value', {
  configurable: true,
  get() {
    return this._value;
  },
  set(value) {
    this._value = String(value);
  },
});

class HTMLSelectElement extends FakeElement {
  constructor(ownerDocument) {
    super('select', ownerDocument);
    this._value = '';
  }
}
Object.defineProperty(HTMLSelectElement.prototype, 'value', {
  configurable: true,
  get() {
    return this._value;
  },
  set(value) {
    this._value = String(value);
  },
});

function findElement(root, selector) {
  const value = String(selector).trim();
  if (!value.startsWith('#') && !/^[a-zA-Z][\w-]*$/.test(value)) return null;
  if (value.startsWith('#')) {
    const stack = [...root.children];
    while (stack.length) {
      const node = stack.shift();
      if (node.getAttribute('id') === value.slice(1)) return node;
      stack.push(...node.children);
    }
    return null;
  }
  if (root.tagName === value.toUpperCase()) return root;
  return null;
}

function makeStorage() {
  const data = new Map();
  return {
    get length() {
      return data.size;
    },
    key(index) {
      return [...data.keys()][index] ?? null;
    },
    getItem(key) {
      return data.has(String(key)) ? data.get(String(key)) : null;
    },
    setItem(key, value) {
      data.set(String(key), String(value));
    },
    removeItem(key) {
      data.delete(String(key));
    },
    clear() {
      data.clear();
    },
  };
}

const documentObject = {
  nodeType: 9,
  title: 'Runtime Check',
  cookie: '',
  activeElement: null,
  documentElement: null,
  body: null,
  defaultView: null,
  _listeners: Object.create(null),
  addEventListener(type, listener) {
    (this._listeners[type] ||= []).push(listener);
  },
  removeEventListener(type, listener) {
    const list = this._listeners[type] || [];
    const index = list.indexOf(listener);
    if (index !== -1) list.splice(index, 1);
  },
  createElement(tagName) {
    const tag = String(tagName).toLowerCase();
    if (tag === 'input') return new HTMLInputElement(documentObject);
    if (tag === 'textarea') return new HTMLTextAreaElement(documentObject);
    if (tag === 'select') return new HTMLSelectElement(documentObject);
    return new FakeElement(tag, documentObject);
  },
  querySelector(selector) {
    if (String(selector).includes('handoff')) return null;
    return findElement(documentObject.documentElement, selector);
  },
  querySelectorAll(selector) {
    if (String(selector).includes('handoff')) return [];
    return documentObject.documentElement
      ? documentObject.documentElement.querySelectorAll(selector)
      : [];
  },
  elementFromPoint() {
    return documentObject.activeElement || documentObject.body;
  },
};

const html = new FakeElement('html', documentObject);
const body = new FakeElement('body', documentObject);
documentObject.documentElement = html;
documentObject.body = body;
html.appendChild(body);
const emailInput = new HTMLInputElement(documentObject);
emailInput.setAttribute('id', 'email');
emailInput.setAttribute('type', 'text');
emailInput.textContent = 'Email';
body.appendChild(emailInput);
const pageTextElement = new FakeElement('p', documentObject);
pageTextElement.textContent = '普通页面文本 Normal page text 中文内容';
body.appendChild(pageTextElement);
documentObject.activeElement = body;

const listeners = Object.create(null);
const pendingReplies = new Map();
const invocations = [];

const longTimers = new Map();
let nextLongTimerId = 1;

function fakeSetTimeout(fn, ms) {
  const delay = Number(ms) || 0;
  // Action overlay hide timers (3.2s) are irrelevant to the older assertions
  // and would otherwise keep the Node process alive; keep them invocable on
  // demand for the persistent-pointer checks below.
  if (delay > 1000) {
    const id = nextLongTimerId++;
    longTimers.set(id, { fn, delay });
    return id;
  }
  return setTimeout(fn, delay);
}

function fakeClearTimeout(id) {
  if (longTimers.delete(id)) return;
  clearTimeout(id);
}

function runLongTimers() {
  const pending = [...longTimers.values()];
  longTimers.clear();
  for (const entry of pending) entry.fn();
}

const nativeDialogCalls = { alert: [], confirm: [], prompt: [] };
const windowObject = {
  devicePixelRatio: 1,
  alert(message) {
    nativeDialogCalls.alert.push(message);
    return undefined;
  },
  confirm(message) {
    nativeDialogCalls.confirm.push(message);
    return false;
  },
  prompt(message, defaultValue) {
    nativeDialogCalls.prompt.push([message, defaultValue]);
    return 'native-prompt-result';
  },
  innerWidth: 1024,
  innerHeight: 768,
  scrollX: 0,
  scrollY: 0,
  localStorage: makeStorage(),
  sessionStorage: makeStorage(),
  addEventListener(type, listener) {
    (listeners[type] ||= []).push(listener);
  },
  removeEventListener(type, listener) {
    const list = listeners[type] || [];
    const index = list.indexOf(listener);
    if (index !== -1) list.splice(index, 1);
  },
  setTimeout: fakeSetTimeout,
  clearTimeout: fakeClearTimeout,
  setInterval() {
    return 0;
  },
  clearInterval() {},
  requestAnimationFrame(callback) {
    return fakeSetTimeout(() => callback(0), 0);
  },
  getComputedStyle() {
    return {
      backgroundColor: 'rgb(255, 255, 255)',
      visibility: 'visible',
      display: 'block',
      opacity: '1',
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
  href: 'http://127.0.0.1/fixture.html',
  protocol: 'http:',
  hostname: '127.0.0.1',
  origin: 'http://127.0.0.1',
  pathname: '/fixture.html',
  reload() {},
};
const historyObject = {
  pushState() {},
  replaceState() {},
  back() {},
  forward() {},
};

const sandbox = {
  window: windowObject,
  document: documentObject,
  location: locationObject,
  history: historyObject,
  navigator: {},
  fetch() {
    return Promise.resolve({ ok: true });
  },
  Event: FakeEvent,
  MouseEvent: FakeEvent,
  DataTransfer: class DataTransfer {
    constructor() {
      this._data = new Map();
    }
    setData(type, value) {
      this._data.set(type, String(value));
    }
    getData(type) {
      return this._data.get(type) || '';
    }
  },
  ClipboardEvent: FakeEvent,
  HTMLInputElement,
  HTMLTextAreaElement,
  HTMLSelectElement,
  HTMLElement: FakeElement,
  Element: FakeElement,
  Node: FakeElement,
  CSS: { escape: (value) => String(value) },
  getComputedStyle: windowObject.getComputedStyle,
  setTimeout: fakeSetTimeout,
  clearTimeout: fakeClearTimeout,
  setInterval: windowObject.setInterval,
  clearInterval: windowObject.clearInterval,
};

vm.createContext(sandbox);
vm.runInContext(runtimeSource, sandbox, { filename: 'browser_runtime.js' });

assert.ok(windowObject.__anvilBrowser, 'runtime did not install window.__anvilBrowser');
assert.equal(typeof windowObject.__anvilBrowser.run, 'function', 'runtime run() missing');

function plain(value) {
  return JSON.parse(JSON.stringify(value));
}

function subtreeText(node) {
  if (!node) return '';
  const own = [node.textContent, node.innerText].filter((value) => typeof value === 'string' && value).join(' ');
  const children = (node.children || []).map(subtreeText).filter(Boolean).join(' ');
  return [own, children].filter(Boolean).join(' ');
}

function runAndWait(id, method, params) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      pendingReplies.delete(id);
      reject(new Error(`timed out waiting for ${method} reply (id=${id})`));
    }, 1500);
    pendingReplies.set(id, (reply) => {
      clearTimeout(timer);
      resolve(reply);
    });
    windowObject.__anvilBrowser.run(id, method, params, 57121);
  });
}

const fillReply = await runAndWait(1, 'fill', { selector: '#email', value: 'filled by runtime check' });
assert.equal(fillReply.ok, true, `fill failed: ${JSON.stringify(fillReply.error || fillReply)}`);
assert.match(
  String(fillReply.value || ''),
  /^input\b/,
  `unexpected fill target description: ${fillReply.value}`
);
assert.equal(emailInput.value, 'filled by runtime check', 'fill did not set the input value');
assert.ok(emailInput._events.includes('input'), 'fill did not dispatch input event');
assert.ok(emailInput._events.includes('change'), 'fill did not dispatch change event');
assert.ok(documentObject.activeElement === emailInput, 'fill did not focus the target');
const fillSummary = String((fillReply.post_state && fillReply.post_state.textSummary) || '');
assert.ok(fillSummary.includes('普通页面文本'), `fill textSummary dropped page text: ${fillSummary}`);
assert.ok(fillSummary.includes('中文内容'), `fill textSummary dropped Chinese text: ${fillSummary}`);
assert.ok(!fillSummary.includes('输入「'), `fill textSummary leaked action overlay label: ${fillSummary}`);

const storageSetReply = await runAndWait(2, 'storage', {
  authorize: true,
  area: 'local',
  action: 'set',
  key: 'profile',
  value: { name: 'anvil' },
});
assert.equal(
  storageSetReply.ok,
  true,
  `storage set failed: ${JSON.stringify(storageSetReply.error || storageSetReply)}`
);
assert.equal(storageSetReply.value.stored, true);
assert.equal(storageSetReply.value.length, '{"name":"anvil"}'.length);
assert.equal(windowObject.localStorage.getItem('profile'), '{"name":"anvil"}');

const storageGetReply = await runAndWait(3, 'storage', {
  authorize: true,
  area: 'local',
  action: 'get',
  key: 'profile',
});
assert.equal(
  storageGetReply.ok,
  true,
  `storage get failed: ${JSON.stringify(storageGetReply.error || storageGetReply)}`
);
assert.equal(storageGetReply.value.found, true);
assert.equal(storageGetReply.value.value, '{"name":"anvil"}');

// --- BROWSER-06: synchronous dialog policy precedence (one-shot > auto > native) ---
// Default policy (no auto, no one-shot) keeps native dialogs and logs them.
assert.equal(windowObject.confirm('native confirm'), false, 'native confirm result changed');
assert.equal(windowObject.prompt('native prompt', 'native-default'), 'native-prompt-result');
assert.equal(windowObject.alert('native alert'), undefined);
assert.deepEqual(
  nativeDialogCalls,
  {
    alert: ['native alert'],
    confirm: ['native confirm'],
    prompt: [['native prompt', 'native-default']],
  },
  'default policy did not delegate to native dialogs'
);
const nativeDialogsReply = await runAndWait(4, 'dialogs', { clear: true });
assert.equal(nativeDialogsReply.ok, true, `dialogs failed: ${JSON.stringify(nativeDialogsReply.error || nativeDialogsReply)}`);
assert.deepEqual(
  plain(nativeDialogsReply.value.dialogs.map((entry) => [entry.type, entry.handled])),
  [
    ['confirm', 'native'],
    ['prompt', 'native'],
    ['alert', 'native'],
  ],
  'default policy did not record native dialogs'
);
assert.deepEqual(plain(nativeDialogsReply.value.policy), { auto: false, accept: true, promptText: null });
assert.equal(nativeDialogsReply.value.oneShot, null);

// Auto policy still answers alerts/confirms/prompts when no one-shot is set.
const autoPolicyReply = await runAndWait(5, 'setDialogPolicy', {
  auto: true,
  accept: true,
  promptText: 'fixture-prompt-reply',
});
assert.equal(autoPolicyReply.ok, true, `setDialogPolicy failed: ${JSON.stringify(autoPolicyReply.error || autoPolicyReply)}`);
assert.deepEqual(plain(autoPolicyReply.value), {
  auto: true,
  accept: true,
  promptText: 'fixture-prompt-reply',
  oneShot: null,
});
assert.equal(windowObject.alert('auto alert'), undefined);
assert.equal(windowObject.confirm('auto confirm'), true, 'auto confirm did not return true');
assert.equal(windowObject.prompt('auto prompt', 'fallback'), 'fixture-prompt-reply');
assert.equal(nativeDialogCalls.alert.length, 1, 'auto policy called native alert');
assert.equal(nativeDialogCalls.confirm.length, 1, 'auto policy called native confirm');
assert.equal(nativeDialogCalls.prompt.length, 1, 'auto policy called native prompt');
const autoDialogsReply = await runAndWait(6, 'dialogs', { clear: true });
assert.deepEqual(
  plain(autoDialogsReply.value.dialogs.map((entry) => [entry.type, entry.response, entry.handled])),
  [
    ['alert', null, 'policy'],
    ['confirm', true, 'policy'],
    ['prompt', 'fixture-prompt-reply', 'policy'],
  ]
);
assert.deepEqual(plain(autoDialogsReply.value.policy), {
  auto: true,
  accept: true,
  promptText: 'fixture-prompt-reply',
});
assert.equal(autoDialogsReply.value.oneShot, null);

// One-shot dismiss overrides an active auto-accept policy once, then is cleared.
const oneShotReply = await runAndWait(7, 'dialog', { action: 'dismiss', once: true });
assert.equal(oneShotReply.ok, true);
assert.deepEqual(plain(oneShotReply.value), { once: true, action: 'dismiss', accept: false, text: null });
const oneShotStateReply = await runAndWait(8, 'dialogs', {});
assert.deepEqual(plain(oneShotStateReply.value.oneShot), { accept: false, text: null });
assert.equal(oneShotStateReply.value.policy.auto, true);
assert.equal(windowObject.confirm('one-shot confirm'), false, 'one-shot dismiss was ignored under auto policy');
assert.equal(windowObject.confirm('after one-shot confirm'), true, 'auto policy did not resume after one-shot');
const oneShotConsumedReply = await runAndWait(9, 'dialogs', { clear: true });
assert.deepEqual(
  plain(oneShotConsumedReply.value.dialogs.map((entry) => [entry.message, entry.response, entry.handled])),
  [
    ['one-shot confirm', false, 'one_shot'],
    ['after one-shot confirm', true, 'policy'],
  ]
);
assert.equal(oneShotConsumedReply.value.oneShot, null, 'one-shot was not cleared after use');

// One-shot dismiss affects prompt (null) and alert (undefined) and is consumed each time.
await runAndWait(10, 'dialog', { action: 'dismiss', once: true });
assert.equal(windowObject.prompt('one-shot prompt', 'fallback'), null);
assert.equal(windowObject.prompt('after one-shot prompt', 'fallback'), 'fixture-prompt-reply');
await runAndWait(11, 'dialog', { action: 'dismiss', once: true });
assert.equal(windowObject.alert('one-shot alert'), undefined);
assert.equal(windowObject.alert('after one-shot alert'), undefined);
const alertConsumedReply = await runAndWait(12, 'dialogs', { clear: true });
assert.deepEqual(
  plain(alertConsumedReply.value.dialogs.map((entry) => [entry.type, entry.message, entry.handled])),
  [
    ['prompt', 'one-shot prompt', 'one_shot'],
    ['prompt', 'after one-shot prompt', 'policy'],
    ['alert', 'one-shot alert', 'one_shot'],
    ['alert', 'after one-shot alert', 'policy'],
  ]
);

// One-shot accept/text overrides an auto-dismiss policy and returns accept semantics.
const autoDismissReply = await runAndWait(13, 'setDialogPolicy', {
  auto: true,
  accept: false,
  promptText: 'should-not-be-used',
});
assert.equal(autoDismissReply.value.accept, false);
assert.deepEqual(autoDismissReply.value.oneShot, null);
await runAndWait(14, 'dialog', { action: 'accept', text: 'one-shot-text', once: true });
assert.equal(windowObject.prompt('one-shot accept prompt', 'fallback'), 'one-shot-text');
assert.equal(windowObject.confirm('one-shot accept confirm'), false, 'auto dismiss did not resume');
assert.equal(windowObject.alert('one-shot accept alert'), undefined);
await runAndWait(15, 'dialog', { action: 'accept', once: true });
assert.equal(windowObject.confirm('one-shot accept confirm 2'), true);
const acceptConsumedReply = await runAndWait(16, 'dialogs', { clear: true });
assert.deepEqual(
  plain(acceptConsumedReply.value.dialogs.map((entry) => [entry.type, entry.message, entry.response, entry.handled])),
  [
    ['prompt', 'one-shot accept prompt', 'one-shot-text', 'one_shot'],
    ['confirm', 'one-shot accept confirm', false, 'policy'],
    ['alert', 'one-shot accept alert', null, 'policy'],
    ['confirm', 'one-shot accept confirm 2', true, 'one_shot'],
  ]
);
assert.equal(acceptConsumedReply.value.oneShot, null);

// Restoring auto:false keeps the existing policy/oneShot response shape.
const restoreReply = await runAndWait(17, 'setDialogPolicy', { auto: false, accept: true });
assert.equal(restoreReply.ok, true);
assert.deepEqual(plain(restoreReply.value), {
  auto: false,
  accept: true,
  promptText: 'should-not-be-used',
  oneShot: null,
});
assert.equal(windowObject.confirm('native after restore'), false);
assert.equal(nativeDialogCalls.confirm.at(-1), 'native after restore', 'auto:false did not delegate to native');
const restoredDialogsReply = await runAndWait(18, 'dialogs', { clear: true });
assert.deepEqual(plain(restoredDialogsReply.value.policy), {
  auto: false,
  accept: true,
  promptText: 'should-not-be-used',
});
assert.equal(restoredDialogsReply.value.oneShot, null);
assert.deepEqual(
  plain(restoredDialogsReply.value.dialogs.map((entry) => [entry.type, entry.handled])),
  [['confirm', 'native']]
);

// --- BROWSER-07: password/overlay redaction ---
const testPassword = 'browser-07-test-password-中文';
const passwordInput = new HTMLInputElement(documentObject);
passwordInput.setAttribute('id', 'password');
passwordInput.setAttribute('type', 'password');
passwordInput.setAttribute('placeholder', '账户密码');
body.appendChild(passwordInput);

const staleActionOverlay = new FakeElement('div', documentObject);
staleActionOverlay.setAttribute('data-anvil-ui', '1');
staleActionOverlay.setAttribute('id', '__anvil_previous_overlay');
staleActionOverlay.textContent = '输入「' + testPassword + '」 点击「提交」';
body.appendChild(staleActionOverlay);

const contextOverlay = new FakeElement('div', documentObject);
contextOverlay.setAttribute('id', '__anvil_context');
contextOverlay.textContent = '点击「登录」 输入「menu-overlay-only」';
body.appendChild(contextOverlay);

const handoffOverlay = new FakeElement('div', documentObject);
handoffOverlay.setAttribute('data-anvil-ui', 'handoff');
handoffOverlay.textContent = '需要人工处理：overlay handoff text';
body.appendChild(handoffOverlay);

const snapshotOverlay = new FakeElement('div', documentObject);
snapshotOverlay.setAttribute('id', '__anvil_snapshot_overlay');
snapshotOverlay.textContent = '@1 @2 snapshot overlay';
body.appendChild(snapshotOverlay);

const passwordFillReply = await runAndWait(19, 'fill', { selector: '#password', value: testPassword });
assert.equal(passwordFillReply.ok, true, `password fill failed: ${JSON.stringify(passwordFillReply.error || passwordFillReply)}`);
assert.equal(passwordInput.value, testPassword, 'password fill did not set the input value');
assert.equal(passwordFillReply.value, 'input', `password fill description leaked value: ${passwordFillReply.value}`);
const actionBubble = documentObject.querySelector('#__anvil_bubble');
assert.ok(actionBubble, 'action bubble missing after password fill');
const actionUiText = subtreeText(actionBubble.parentNode);
assert.ok(actionUiText.includes('输入密码'), `password fill action label was not redacted: ${actionUiText}`);
assert.ok(!actionUiText.includes(testPassword), `password action UI leaked password: ${actionUiText}`);
assert.ok(!subtreeText(actionBubble).includes(testPassword), 'action bubble text leaked password');
assert.ok(!JSON.stringify(passwordFillReply).includes(testPassword), 'fill response leaked password');
assert.equal(passwordFillReply.post_state.focused.name, '账户密码', 'focused name should be safe placeholder');
const passwordSummary = String(passwordFillReply.post_state.textSummary || '');
assert.ok(passwordSummary.includes('普通页面文本'), `password fill textSummary dropped page text: ${passwordSummary}`);
assert.ok(passwordSummary.includes('Normal page text'), `password fill textSummary dropped English text: ${passwordSummary}`);
assert.ok(passwordSummary.includes('中文内容'), `password fill textSummary dropped Chinese text: ${passwordSummary}`);
for (const forbidden of [testPassword, '输入「', '点击「', '需要人工处理：overlay handoff text', '@1 @2 snapshot overlay']) {
  assert.ok(!passwordSummary.includes(forbidden), `password fill textSummary leaked ${forbidden}: ${passwordSummary}`);
}

const delayedTextElement = new FakeElement('div', documentObject);
delayedTextElement.textContent = '延迟显示的页面内容';
body.appendChild(delayedTextElement);
const textReply = await runAndWait(20, 'text', {});
assert.equal(textReply.ok, true, `text failed: ${JSON.stringify(textReply.error || textReply)}`);
const pageText = String(textReply.value || '');
assert.ok(pageText.includes('普通页面文本'), `text method dropped page text: ${pageText}`);
assert.ok(pageText.includes('中文内容'), `text method dropped Chinese text: ${pageText}`);
assert.ok(pageText.includes('延迟显示的页面内容'), `text method dropped delayed page text: ${pageText}`);
for (const forbidden of [testPassword, '输入「', '点击「', '需要人工处理：overlay handoff text', '@1 @2 snapshot overlay', 'menu-overlay-only']) {
  assert.ok(!pageText.includes(forbidden), `text method leaked ${forbidden}: ${pageText}`);
}
assert.ok(pageText.length <= 30000, `text method exceeded length limit: ${pageText.length}`);

const passwordClickReply = await runAndWait(21, 'click', { selector: '#password' });
assert.equal(passwordClickReply.ok, true, `password click failed: ${JSON.stringify(passwordClickReply.error || passwordClickReply)}`);
const clickBubble = documentObject.querySelector('#__anvil_bubble');
assert.ok(clickBubble, 'action bubble missing after password click');
assert.ok(String(clickBubble.textContent).includes('账户密码'), `shortOf password should use safe placeholder: ${clickBubble.textContent}`);
assert.ok(!String(clickBubble.textContent).includes(testPassword), `shortOf password leaked value: ${clickBubble.textContent}`);
assert.ok(!JSON.stringify(passwordClickReply).includes(testPassword), 'click response leaked password');

const passwordDialogsReply = await runAndWait(22, 'dialogs', {});
assert.equal(passwordDialogsReply.ok, true, `dialogs failed: ${JSON.stringify(passwordDialogsReply.error || passwordDialogsReply)}`);
assert.ok(!JSON.stringify(passwordDialogsReply).includes(testPassword), 'dialogs response leaked password');
assert.equal(passwordDialogsReply.post_state.focused.name, '账户密码', 'dialogs post_state focused name leaked password');

const passwordSnapshotReply = await runAndWait(23, 'snapshot', {});
assert.equal(passwordSnapshotReply.ok, true, `snapshot failed: ${JSON.stringify(passwordSnapshotReply.error || passwordSnapshotReply)}`);
assert.ok(!JSON.stringify(passwordSnapshotReply).includes(testPassword), 'snapshot response leaked password');
const passwordRow = plain(passwordSnapshotReply.value).find((row) => row.type === 'password');
assert.ok(passwordRow, 'snapshot missing password input row');
assert.equal(passwordRow.value, '••••', `snapshot password value not masked: ${passwordRow.value}`);
assert.equal(passwordRow.name, '账户密码', `snapshot password name leaked value: ${passwordRow.name}`);
assert.equal(passwordRow.text, '', `snapshot password text should be empty: ${passwordRow.text}`);

// --- U2: persistent browser pointer overlay ---
// Host-only runtime command; default ordinary behavior stays auto-hide.
longTimers.clear();
const pointerReset = await runAndWait(24, 'pointerMode', { enabled: false });
assert.equal(pointerReset.ok, true, JSON.stringify(pointerReset.error || pointerReset));
assert.deepEqual(plain(pointerReset.value), { enabled: false, persistent: false, visible: false });
const pointerRoot = documentObject.querySelector('#__anvil_action');
assert.ok(pointerRoot, 'action overlay missing after pointerMode(false)');
assert.equal(pointerRoot.style.opacity, '0');
assert.ok(String(pointerRoot.style.cssText).includes('pointer-events:none'), pointerRoot.style.cssText);
const pointerArrow = documentObject.querySelector('#__anvil_arrow');
const pointerBubble = documentObject.querySelector('#__anvil_bubble');
assert.ok(pointerArrow && pointerBubble, 'pointer arrow/bubble missing');

// Enabling with no prior action puts the arrow at the viewport center and
// keeps an empty hidden label bubble.
const pointerOn = await runAndWait(25, 'pointerMode', { enabled: true });
assert.equal(pointerOn.ok, true, JSON.stringify(pointerOn.error || pointerOn));
assert.deepEqual(plain(pointerOn.value), {
  enabled: true,
  persistent: true,
  visible: true,
  x: 512,
  y: 384,
});
assert.equal(pointerRoot.style.opacity, '1');
assert.equal(pointerArrow.style.transform, 'translate(512px,384px)');
assert.equal(pointerBubble.style.opacity, '0');
assert.equal(String(pointerBubble.textContent), '');

// A real page action moves the persistent arrow; the hold timer expires only
// the label bubble, never the arrow overlay.
longTimers.clear();
const pointerClickReply = await runAndWait(26, 'click', { selector: '#email' });
assert.equal(
  pointerClickReply.ok,
  true,
  `pointer click failed: ${JSON.stringify(pointerClickReply.error || pointerClickReply)}`
);
const movedArrow = String(pointerArrow.style.transform || '');
assert.match(movedArrow, /^translate\(\d+px,\d+px\)$/, movedArrow);
assert.notEqual(movedArrow, 'translate(512px,384px)', 'persistent arrow did not move to the action point');
assert.equal(pointerRoot.style.opacity, '1');
assert.equal(pointerBubble.style.opacity, '1');
assert.ok(String(pointerBubble.textContent).length > 0, 'action label bubble missing');
assert.ok(longTimers.size >= 1, 'persistent hold timer was not scheduled');
runLongTimers();
assert.equal(pointerRoot.style.opacity, '1', 'persistent arrow overlay hid after hold');
assert.equal(pointerBubble.style.opacity, '0', 'label bubble did not expire after hold');
assert.equal(String(pointerArrow.style.transform || ''), movedArrow, 'arrow moved when bubble hid');

// Re-enabling resumes at the last action point instead of the viewport center.
const pointerAgain = await runAndWait(27, 'pointerMode', { enabled: true });
assert.equal(pointerAgain.ok, true, JSON.stringify(pointerAgain.error || pointerAgain));
const movedMatch = movedArrow.match(/translate\((\d+)px,(\d+)px\)/);
assert.equal(pointerAgain.value.x, Number(movedMatch[1]));
assert.equal(pointerAgain.value.y, Number(movedMatch[2]));
assert.equal(pointerRoot.style.opacity, '1');

// Missing/invalid enabled defaults to disabled (never throws) and restores
// the ordinary auto-hide behavior for later actions.
const pointerInvalid = await runAndWait(28, 'pointerMode', {});
assert.equal(pointerInvalid.ok, true, JSON.stringify(pointerInvalid.error || pointerInvalid));
assert.deepEqual(plain(pointerInvalid.value), { enabled: false, persistent: false, visible: false });
assert.equal(pointerRoot.style.opacity, '0');
assert.equal(pointerBubble.style.opacity, '');
assert.equal(String(pointerBubble.textContent), '');

longTimers.clear();
const ordinaryClickReply = await runAndWait(29, 'click', { selector: '#email' });
assert.equal(
  ordinaryClickReply.ok,
  true,
  `ordinary click failed: ${JSON.stringify(ordinaryClickReply.error || ordinaryClickReply)}`
);
assert.equal(pointerRoot.style.opacity, '1', 'ordinary action did not show the overlay');
assert.equal(pointerBubble.style.opacity, '', 'ordinary label bubble stayed hidden');
runLongTimers();
assert.equal(pointerRoot.style.opacity, '0', 'ordinary action overlay must auto-hide again');

const errorReplies = invocations.filter((entry) => entry.reply && entry.reply.id != null && entry.reply.ok === false);
assert.deepEqual(errorReplies, [], `unexpected runtime errors: ${JSON.stringify(errorReplies)}`);

console.log(
  JSON.stringify({
    ok: true,
    fill: { ok: fillReply.ok, target: fillReply.value, value: emailInput.value, events: emailInput._events },
    storage: { set: storageSetReply.value, get: storageGetReply.value },
    dialogs: {
      native: nativeDialogsReply.value.count,
      auto: autoDialogsReply.value.count,
      oneShot: oneShotConsumedReply.value.count,
    },
    redaction: {
      actionLabel: actionBubble.textContent,
      focusedName: passwordFillReply.post_state.focused.name,
      textSummaryLength: passwordSummary.length,
      pageTextLength: pageText.length,
      passwordSnapshotValue: passwordRow.value,
    },
  })
);
