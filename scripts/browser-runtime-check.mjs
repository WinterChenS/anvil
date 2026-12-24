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
documentObject.activeElement = body;

const listeners = Object.create(null);
const pendingReplies = new Map();
const invocations = [];

function fakeSetTimeout(fn, ms) {
  const delay = Number(ms) || 0;
  // Action overlay hide timers (3.2s) are irrelevant to the assertions and
  // would otherwise keep the Node process alive.
  if (delay > 1000) return 0;
  return setTimeout(fn, delay);
}

const windowObject = {
  devicePixelRatio: 1,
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
  clearTimeout,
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
  clearTimeout,
  setInterval: windowObject.setInterval,
  clearInterval: windowObject.clearInterval,
};

vm.createContext(sandbox);
vm.runInContext(runtimeSource, sandbox, { filename: 'browser_runtime.js' });

assert.ok(windowObject.__anvilBrowser, 'runtime did not install window.__anvilBrowser');
assert.equal(typeof windowObject.__anvilBrowser.run, 'function', 'runtime run() missing');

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

const errorReplies = invocations.filter((entry) => entry.reply && entry.reply.id != null && entry.reply.ok === false);
assert.deepEqual(errorReplies, [], `unexpected runtime errors: ${JSON.stringify(errorReplies)}`);

console.log(
  JSON.stringify({
    ok: true,
    fill: { ok: fillReply.ok, target: fillReply.value, value: emailInput.value, events: emailInput._events },
    storage: { set: storageSetReply.value, get: storageGetReply.value },
  })
);
