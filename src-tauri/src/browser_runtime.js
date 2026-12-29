(function () {
  if (window.__anvilBrowser) {
    if (window.__anvilBrowser.setPort) window.__anvilBrowser.setPort(__ANVIL_PORT__);
    return;
  }
  var port = __ANVIL_PORT__;
  var tabId = __ANVIL_TAB_ID__;
  var token = __ANVIL_TOKEN__;
  // Per-document identity: a navigation installs a fresh runtime, so a guard
  // captured from the previous document cannot match this one.
  var documentId = 'doc-' + Date.now().toString(36) + '-' + Math.random().toString(36).slice(2, 10);
  function setPort(value) {
    if (typeof value === 'number' && value > 0) port = value;
  }
  function post(payload) {
    payload.tab = tabId;
    payload.token = token;
    // The app's own IPC channel first. It is a message handler, not a request,
    // so an `https` page can use it — WebKit blocks a plain-http fetch from an
    // https document as mixed content, which is why every page action timed out
    // on macOS while the same page answered on Windows.
    var text = JSON.stringify(payload);
    try {
      var internals = window.__TAURI_INTERNALS__;
      if (internals && typeof internals.invoke === 'function') {
        // Not awaited: a rejection here must not surface as page noise, and
        // the loopback below still has its chance.
        var sent = internals.invoke('browser_page_reply', { reply: payload });
        if (sent && sent.catch) sent.catch(function () {});
      }
    } catch (error) { /* no IPC on this page: fall back */ }
    if (location.protocol === 'https:' && location.hostname !== '127.0.0.1' && location.hostname !== 'localhost') {
      // WebKit would refuse this as mixed content and log it; nothing to gain.
      return;
    }
    try {
      fetch('http://127.0.0.1:' + port + '/result', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: text
      });
    } catch (error) { /* the host is gone; nothing to tell */ }
  }

  // ---------------------------------------------------------------------------
  // Synchronous dialog policy (alert/confirm/prompt)
  // ---------------------------------------------------------------------------
  // Page scripts call these synchronously, so the wrapper either answers from
  // an explicit one-shot/auto policy or calls the saved native method. Default
  // `auto:false` keeps native behavior and only records what was shown.
  // Precedence is one-shot > auto policy > native: an explicit
  // `dialog {action, once:true}` must override an active auto policy for exactly
  // one dialog, then be consumed before later dialogs fall back to auto/native.
  var nativeDialogs = {
    alert: typeof window.alert === 'function' ? window.alert : null,
    confirm: typeof window.confirm === 'function' ? window.confirm : null,
    prompt: typeof window.prompt === 'function' ? window.prompt : null
  };
  var dialogPolicy = { auto: false, accept: true, promptText: undefined };
  var dialogOneShot = null;
  var dialogLog = [];
  var dialogSeq = 1;
  function recordDialog(type, message, defaultValue, response, handled) {
    var entry = {
      id: dialogSeq++,
      type: type,
      message: message == null ? '' : String(message),
      defaultValue: defaultValue == null ? null : String(defaultValue),
      response: response === undefined ? null : response,
      handled: handled,
      at: Date.now()
    };
    dialogLog.push(entry);
    if (dialogLog.length > 200) dialogLog.shift();
    return entry;
  }
  function currentDialogPolicy() {
    if (dialogOneShot) {
      var shot = dialogOneShot;
      dialogOneShot = null;
      return { accept: shot.accept, text: shot.text, mode: 'one_shot' };
    }
    if (dialogPolicy.auto) {
      return {
        accept: dialogPolicy.accept !== false,
        text: dialogPolicy.promptText,
        mode: 'policy'
      };
    }
    return null;
  }
  (function wrapNativeDialogs() {
    try {
      window.alert = function (message) {
        var policy = currentDialogPolicy();
        if (policy) {
          recordDialog('alert', message, null, null, policy.mode);
          return undefined;
        }
        recordDialog('alert', message, null, null, 'native');
        if (nativeDialogs.alert) return nativeDialogs.alert.apply(window, arguments);
        return undefined;
      };
      window.confirm = function (message) {
        var policy = currentDialogPolicy();
        if (policy) {
          recordDialog('confirm', message, null, !!policy.accept, policy.mode);
          return !!policy.accept;
        }
        var nativeResult = nativeDialogs.confirm ? nativeDialogs.confirm.apply(window, arguments) : false;
        recordDialog('confirm', message, null, !!nativeResult, 'native');
        return nativeResult;
      };
      window.prompt = function (message, defaultValue) {
        var policy = currentDialogPolicy();
        if (policy) {
          if (!policy.accept) {
            recordDialog('prompt', message, defaultValue, null, policy.mode);
            return null;
          }
          var fallback = defaultValue === undefined || defaultValue === null ? '' : String(defaultValue);
          var text = policy.text === undefined || policy.text === null ? fallback : String(policy.text);
          recordDialog('prompt', message, defaultValue, text, policy.mode);
          return text;
        }
        var nativeResult = nativeDialogs.prompt ? nativeDialogs.prompt.apply(window, arguments) : null;
        recordDialog('prompt', message, defaultValue, nativeResult, 'native');
        return nativeResult;
      };
    } catch (error) {}
  })();

  // ---------------------------------------------------------------------------
  // Structured errors, helpers, refs and traversal
  // ---------------------------------------------------------------------------

  function ToolError(code, message, delivered, retry) {
    this.code = code || 'page_error';
    this.message = String(message == null ? 'the page action failed' : message);
    this.delivered = delivered || 'not_delivered';
    this.retry = retry || (this.delivered === 'maybe_delivered' ? 'unsafe' : 'safe');
  }
  ToolError.prototype = Object.create(Error.prototype);
  ToolError.prototype.constructor = ToolError;
  ToolError.prototype.name = 'ToolError';
  function fail(code, message, delivered, retry) {
    throw new ToolError(code, message, delivered, retry);
  }
  function sleep(ms) {
    return new Promise(function (resolve) { setTimeout(resolve, Math.max(0, Number(ms) || 0)); });
  }
  function raf() {
    return new Promise(function (resolve) {
      if (typeof window.requestAnimationFrame === 'function') window.requestAnimationFrame(function () { resolve(); });
      else setTimeout(resolve, 16);
    });
  }
  function clip(text, limit) {
    var value = String(text == null ? '' : text).replace(/\s+/g, ' ').trim();
    return value.length > limit ? value.slice(0, limit) + '…' : value;
  }
  function round2(n) { return Math.round(Number(n || 0) * 100) / 100; }
  function normalizeRef(value) {
    var s = String(value == null ? '' : value).trim();
    if (!/^@?\d+$/.test(s)) return null;
    if (s.charAt(0) !== '@') s = '@' + s;
    return s;
  }
  function tagOf(el) {
    return el && el.tagName ? String(el.tagName).toLowerCase() : '';
  }
  function describe(el) {
    if (!el) return '';
    var tag = tagOf(el);
    // Password controls never expose their value in target descriptions.
    if (isPasswordField(el)) return tag;
    var text = (el.innerText || el.textContent || '').trim().replace(/\s+/g, ' ');
    return tag + (text ? ': ' + text.slice(0, 80) : '');
  }
  function isSkippedTag(el) {
    var tag = tagOf(el);
    return tag === 'script' || tag === 'style' || tag === 'noscript' || tag === 'template' || tag === 'meta' || tag === 'link' || tag === 'base' || tag === 'head';
  }
  function isAnvilUiElement(el) {
    if (!el || el.nodeType !== 1) return false;
    try {
      if (el.hasAttribute && el.hasAttribute('data-anvil-ui')) return true;
    } catch (error) {}
    var id = '';
    try { id = el.id || (el.getAttribute && el.getAttribute('id')) || ''; } catch (error) { id = ''; }
    return id === '__anvil_action' || id === '__anvil_arrow' || id === '__anvil_ripple' ||
      id === '__anvil_bubble' || id === '__anvil_context' || id === '__anvil_snapshot_overlay';
  }
  function isHiddenForText(el) {
    if (!el || el.nodeType !== 1) return false;
    try {
      if (el.hasAttribute && el.hasAttribute('hidden')) return true;
    } catch (error) {}
    if (el.style && (el.style.display === 'none' || el.style.visibility === 'hidden')) return true;
    return false;
  }
  // Visible page text used by post_state.textSummary and the `text` method.
  // Walks text nodes (or minimal DOM shim children/textContent) and skips
  // scripts/styles plus every agent-owned overlay ([data-anvil-ui] subtrees
  // and action/context/snapshot roots) so action labels never leak.
  function collectVisibleText(root, limit) {
    var max = Math.max(1, Number(limit) || 4000);
    var parts = [];
    var total = 0;
    function push(raw) {
      if (total >= max) return;
      var clean = String(raw == null ? '' : raw).replace(/\s+/g, ' ').trim();
      if (!clean) return;
      if (clean.length > max - total) clean = clean.slice(0, max - total);
      if (!clean) return;
      parts.push(clean);
      total += clean.length + 1;
    }
    function walk(node, depth) {
      if (!node || total >= max || depth > 80) return;
      var type = node.nodeType;
      if (type === 3) {
        push(node.nodeValue != null ? node.nodeValue : node.textContent);
        return;
      }
      if (type !== 1 && type !== 9 && type !== 11) return;
      if (type === 1 && (isSkippedTag(node) || isAnvilUiElement(node) || isHiddenForText(node))) return;
      var hasChildNodes = node.childNodes !== undefined && node.childNodes !== null;
      if (hasChildNodes) {
        var childNodes = node.childNodes;
        if (childNodes.length > 0) {
          for (var i = 0; i < childNodes.length && total < max; i++) walk(childNodes[i], depth + 1);
          return;
        }
        if (node.children && node.children.length > 0) {
          for (var j = 0; j < node.children.length && total < max; j++) walk(node.children[j], depth + 1);
        } else if (type === 1 && node.textContent) {
          push(node.textContent);
        }
        return;
      }
      // Minimal DOM shims used in Node vm regressions expose children/textContent but no childNodes.
      if (type === 1) push(node.innerText != null && node.innerText !== '' ? node.innerText : node.textContent);
      var kids = node.children || [];
      for (var k = 0; k < kids.length && total < max; k++) walk(kids[k], depth + 1);
    }
    if (root) walk(root, 0);
    return parts.join(' ').slice(0, max);
  }
  function labelOf(el) {
    var tag = tagOf(el);
    var id = el.getAttribute && el.getAttribute('id');
    return tag + (id ? '#' + id : '');
  }
  function joinPath(base, part) {
    if (!base) return part;
    return base + '>' + part;
  }
  function iframeLabel(el, index) {
    var id = el.getAttribute('id');
    if (id) return '#' + id;
    var name = el.getAttribute('name');
    if (name) return name;
    var src = el.getAttribute('src');
    if (src) {
      try { return new URL(src, location.href).pathname.slice(0, 60) || 'about:blank'; } catch (e) { return src.slice(0, 60); }
    }
    return String(index);
  }
  function iframeDocument(frame) {
    try {
      var d = frame.contentDocument;
      if (d && d.documentElement) return { doc: d, error: null };
      d = frame.contentWindow ? frame.contentWindow.document : null;
      if (d && d.documentElement) return { doc: d, error: null };
      return { doc: null, error: frame.getAttribute('src') ? 'cross-origin-or-not-loaded' : null };
    } catch (error) {
      return { doc: null, error: 'cross-origin' };
    }
  }

  // Recursively walks the light DOM, open shadow roots and same-origin iframes.
  function collectElements() {
    var entries = [];
    var unsupported = [];
    function walk(el, doc, win, frames, path, shadowFlag, depth) {
      if (!el || el.nodeType !== 1 || entries.length > 30000 || depth > 40) return;
      if (isSkippedTag(el) || isAnvilUiElement(el)) return;
      var tag = tagOf(el);
      if (tag === 'html') {
        var kids0 = el.children || [];
        for (var k0 = 0; k0 < kids0.length; k0++) walk(kids0[k0], doc, win, frames, path, shadowFlag, depth + 1);
        return;
      }
      var entry = { el: el, doc: doc, win: win, frames: frames, path: path || 'top', shadow: !!shadowFlag };
      entries.push(entry);
      if (tag === 'iframe' || tag === 'frame') {
        var frameIndex = 0;
        try { frameIndex = Array.prototype.indexOf.call(el.parentNode ? el.parentNode.children : [], el); } catch (e) {}
        var res = iframeDocument(el);
        if (res.doc) {
          var fpath = joinPath(entry.path, 'frame[' + iframeLabel(el, frameIndex) + ']');
          var childFrames = frames.concat([{ el: el, doc: doc, win: win }]);
          var root = res.doc.documentElement;
          if (root) {
            var kids = root.children || [];
            for (var fi = 0; fi < kids.length; fi++) walk(kids[fi], res.doc, res.doc.defaultView || win, childFrames, fpath, shadowFlag, depth + 1);
          }
        } else if (res.error) {
          unsupported.push({ el: el, entry: entry, reason: 'cross-origin-iframe' });
        }
      }
      var shadow = null;
      try { shadow = el.shadowRoot; } catch (error) { shadow = null; }
      if (shadow && shadow.children) {
        var spath = joinPath(entry.path, 'shadow(' + labelOf(el) + ')');
        var skids = shadow.children;
        for (var si = 0; si < skids.length; si++) walk(skids[si], doc, win, frames, spath, true, depth + 1);
      }
      var kids = el.children || [];
      for (var i = 0; i < kids.length; i++) walk(kids[i], doc, win, frames, path, shadowFlag, depth + 1);
    }
    if (document.documentElement) {
      var topKids = document.documentElement.children || [];
      for (var ti = 0; ti < topKids.length; ti++) walk(topKids[ti], document, window, [], 'top', false, 0);
    }
    return { entries: entries, unsupported: unsupported };
  }

  // The element's rect in the top-level viewport CSS coordinate system.
  function topRect(entry) {
    var el = entry.el;
    var r = el.getBoundingClientRect();
    var left = r.left;
    var top = r.top;
    for (var i = entry.frames.length - 1; i >= 0; i--) {
      var f = entry.frames[i];
      var fr = f.el.getBoundingClientRect();
      left += fr.left + (f.el.clientLeft || 0);
      top += fr.top + (f.el.clientTop || 0);
    }
    return { x: left, y: top, w: r.width, h: r.height };
  }
  function localCenter(entry) {
    var r = entry.el.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
  }
  function entryFor(el, doc, win) {
    return { el: el, doc: doc || (el && el.ownerDocument) || document, win: win || (doc || el && el.ownerDocument || document).defaultView || window, frames: [], path: 'top', shadow: false };
  }

  function pointInfo(x, y) {
    var doc = document, win = window, ox = x, oy = y, frames = [];
    for (var depth = 0; depth < 10; depth++) {
      var el = null;
      try { el = doc.elementFromPoint(ox, oy); } catch (error) { el = null; }
      if (!el) return { doc: doc, win: win, x: ox, y: oy, el: null, frames: frames };
      var tag = tagOf(el);
      if (tag === 'iframe' || tag === 'frame') {
        var res = iframeDocument(el);
        if (res.doc) {
          var r = el.getBoundingClientRect();
          ox = ox - r.left - (el.clientLeft || 0);
          oy = oy - r.top - (el.clientTop || 0);
          frames.push({ el: el, doc: doc, win: win });
          doc = res.doc; win = res.doc.defaultView || win;
          continue;
        }
      }
      return { doc: doc, win: win, x: ox, y: oy, el: el, frames: frames };
    }
    return { doc: doc, win: win, x: ox, y: oy, el: null, frames: frames };
  }

  function topToLocal(frames, x, y) {
    var lx = x, ly = y;
    for (var i = 0; i < frames.length; i++) {
      var r = frames[i].el.getBoundingClientRect();
      lx = lx - r.left - (frames[i].el.clientLeft || 0);
      ly = ly - r.top - (frames[i].el.clientTop || 0);
    }
    return { x: lx, y: ly };
  }

  function deepActive(doc) {
    var d = doc || document;
    var w = d.defaultView || window;
    var frames = [];
    for (var depth = 0; depth < 10; depth++) {
      var active = null;
      try { active = d.activeElement; } catch (error) { active = null; }
      if (!active) return { el: d.body || d.documentElement, doc: d, win: w, frames: frames };
      if (active.shadowRoot && active.shadowRoot.activeElement) {
        d = active.shadowRoot;
        active = active.shadowRoot.activeElement;
        // shadowRoot lacks defaultView/document; handled below by keeping ownerDocument
        var owner = active.ownerDocument || d;
        if (tagOf(active) === 'iframe' || tagOf(active) === 'frame') {
          var ires = iframeDocument(active);
          if (ires.doc) { frames.push({ el: active, doc: owner, win: (owner.defaultView || w) }); d = ires.doc; w = ires.doc.defaultView || w; continue; }
        }
        var chain = frames;
        var cur = active;
        // Walk shadow hosts upward to find enclosing iframe context; only needed
        // for coordinates and dispatch, which use the element's own document.
        return { el: cur, doc: cur.ownerDocument || owner, win: (cur.ownerDocument || owner).defaultView || w, frames: chain };
      }
      var tag = tagOf(active);
      if (tag === 'iframe' || tag === 'frame') {
        var res = iframeDocument(active);
        if (res.doc) {
          frames.push({ el: active, doc: d, win: w });
          d = res.doc; w = res.doc.defaultView || w;
          continue;
        }
      }
      return { el: active, doc: active.ownerDocument || d, win: active.ownerDocument ? active.ownerDocument.defaultView || w : w, frames: frames };
    }
    return { el: document.body || document.documentElement, doc: document, win: window, frames: [] };
  }

  var refMap = new Map();
  var elementRefs = new WeakMap();
  var nextRef = 1;
  // Monotonic snapshot identity. Rebuilding refs bumps it so a step planned
  // against an earlier snapshot cannot resolve a reused @N to a substitute;
  // identical observations reuse the previous refs (dedupe).
  var snapshotSeq = 0;
  var lastSnapshotCache = null;

  function guardFrom(params) {
    var raw = params && params.__guard;
    if (!raw || typeof raw !== 'object') return null;
    var documentIdValue = raw.documentId == null ? '' : String(raw.documentId);
    var snapshotIdValue = raw.snapshotId == null ? '' : String(raw.snapshotId);
    var waitMs = Number(raw.waitMs);
    if (!isFinite(waitMs) || waitMs < 0) waitMs = 250;
    waitMs = Math.min(waitMs, 1000);
    return {
      documentId: documentIdValue,
      snapshotId: snapshotIdValue,
      fast: raw.fast === true,
      waitMs: waitMs
    };
  }
  function isAnvilOwnedNode(node) {
    if (!node || node.nodeType !== 1) return false;
    // Walk the ancestor chain: Anvil overlays contain child markup (for example
    // the pointer arrow's <svg>), and a hit at a target center can land on one
    // of those descendants. Any node inside an agent-owned overlay subtree is
    // agent UI and never covers the guarded target.
    var current = node;
    for (var depth = 0; current && current.nodeType === 1 && depth < 16; depth++) {
      try { if (current.hasAttribute && current.hasAttribute('data-anvil-ui')) return true; } catch (error) {}
      var id = '';
      try { id = current.id || (current.getAttribute && current.getAttribute('id')) || ''; } catch (error) { id = ''; }
      if (String(id).indexOf('__anvil_') === 0) return true;
      current = current.parentElement || null;
    }
    return false;
  }
  function targetSignature(el) {
    if (!el) return '';
    var password = isPasswordField(el);
    var name = '';
    var href = '';
    try {
      name = el.getAttribute ? (el.getAttribute('name') || '') : '';
      href = el.getAttribute ? (el.getAttribute('href') || '') : '';
    } catch (error) {}
    return [
      tagOf(el),
      roleOf(el),
      password ? 'password' : '',
      password ? '' : ariaName(el),
      password ? '' : textOf(el),
      inputType(el),
      name,
      href
    ].join('|').slice(0, 512);
  }
  function rectOfEntry(entry) {
    var r = topRect(entry);
    return { x: round2(r.x), y: round2(r.y), w: round2(r.w), h: round2(r.h) };
  }
  function rectsStable(a, b) {
    return !!a && !!b &&
      Math.abs(a.x - b.x) <= 0.5 && Math.abs(a.y - b.y) <= 0.5 &&
      Math.abs(a.w - b.w) <= 0.5 && Math.abs(a.h - b.h) <= 0.5;
  }
  function isCoveredAtCenter(entry) {
    var el = entry && entry.el;
    var doc = (entry && entry.doc) || (el && el.ownerDocument) || (typeof document !== 'undefined' ? document : null);
    if (!el || !doc || typeof doc.elementFromPoint !== 'function') return false;
    var r;
    try { r = el.getBoundingClientRect(); } catch (error) { return false; }
    if (!r || r.width <= 0 || r.height <= 0) return false;
    var hit = null;
    try { hit = doc.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2); } catch (error) { return false; }
    if (!hit || hit === el) return false;
    if (hit === doc.body || hit === doc.documentElement) return false;
    if (hit.nodeType === 1 && hit.contains && hit.contains(el)) return false;
    if (hit.nodeType === 1 && el.contains && el.contains(hit)) return false;
    if (isAnvilOwnedNode(hit)) return false;
    return true;
  }
  function targetStateProblem(entry) {
    var el = entry && entry.el;
    if (!el || !el.isConnected) return 'target is detached';
    if (!isVisibleElement(el)) return 'target is hidden or has no render box';
    try {
      if (el.disabled === true || (el.getAttribute && el.getAttribute('aria-disabled') === 'true')) {
        return 'target is disabled';
      }
    } catch (error) {}
    if (isCoveredAtCenter(entry)) return 'target is covered by another element';
    return null;
  }
  function failGuarded(code, message) {
    fail(code, message, 'not_delivered', 'safe');
  }
  function checkGuardDocumentSnapshot(guard, requireSnapshot) {
    if (!guard) return;
    if (!guard.documentId || guard.documentId !== documentId) {
      failGuarded('stale_ref', 'page document changed since the observation; take a new snapshot');
    }
    if (requireSnapshot) {
      if (!guard.snapshotId || String(snapshotSeq) !== guard.snapshotId) {
        failGuarded('stale_ref', 'snapshot references changed or were reassigned; take a new snapshot');
      }
    }
  }
  function checkGuardedTarget(entry, guard) {
    if (!guard) return;
    checkGuardDocumentSnapshot(guard, true);
    if (!entry || !entry.el) failGuarded('target_not_found', 'no target for guarded action');
    var el = entry.el;
    if (!el.isConnected) failGuarded('stale_ref', 'target is detached; take a new snapshot');
    for (var i = 0; i < (entry.frames || []).length; i++) {
      var f = entry.frames[i];
      if (!f.el || !f.el.isConnected) {
        failGuarded('stale_ref', 'target frame is detached; take a new snapshot');
      }
    }
    var ref = elementRefs.get(el);
    var snapshotEntry = ref ? refMap.get(ref) : null;
    if (!snapshotEntry || snapshotEntry.el !== el) {
      failGuarded('stale_ref', 'target is not part of the current snapshot; take a new snapshot');
    }
    if (String(snapshotEntry.snapshotId) !== guard.snapshotId || snapshotEntry.documentId !== documentId) {
      failGuarded('stale_ref', 'ref belongs to an older snapshot or document; take a new snapshot');
    }
    if (snapshotEntry.signature !== targetSignature(el)) {
      failGuarded('stale_ref', 'target identity changed since snapshot; take a new snapshot');
    }
  }
  function waitGuardedReady(entry, guard) {
    var waitMs = guard && guard.waitMs != null ? guard.waitMs : 250;
    var deadline = Date.now() + waitMs;
    return new Promise(function (resolve, reject) {
      function rejectWith(code, message) {
        reject(new ToolError(code, message, 'not_delivered', 'safe'));
      }
      function checkOrReject() {
        try { checkGuardedTarget(entry, guard); } catch (error) { reject(error); return false; }
        return true;
      }
      function readyProblemOrReject() {
        var problem = targetStateProblem(entry);
        if (problem) return problem;
        return null;
      }
      function attempt() {
        if (!checkOrReject()) return;
        var problem = readyProblemOrReject();
        if (problem) {
          if (Date.now() >= deadline) { rejectWith('target_not_ready', problem); return; }
          setTimeout(attempt, 16);
          return;
        }
        var first = rectOfEntry(entry);
        function stableCheck() {
          if (!checkOrReject()) return;
          var nextProblem = readyProblemOrReject();
          if (nextProblem) {
            if (Date.now() >= deadline) { rejectWith('target_not_ready', nextProblem); return; }
            setTimeout(attempt, 16);
            return;
          }
          var second = rectOfEntry(entry);
          if (rectsStable(first, second)) { resolve(); return; }
          if (Date.now() >= deadline) {
            rejectWith('target_unstable', 'target position did not stabilize within ' + waitMs + 'ms');
            return;
          }
          first = second;
          raf().then(stableCheck, function () {
            rejectWith('target_unstable', 'animation frame failed while checking target stability');
          });
        }
        raf().then(stableCheck, function () {
          rejectWith('target_unstable', 'animation frame failed while checking target stability');
        });
      }
      attempt();
    });
  }
  function revalidateGuardedTarget(entry, guard) {
    checkGuardedTarget(entry, guard);
    var problem = targetStateProblem(entry);
    if (problem) failGuarded('target_not_ready', problem);
  }
  function lookupRef(refValue) {
    var ref = normalizeRef(refValue);
    if (!ref) return { error: 'stale_ref', message: 'invalid ref: ' + String(refValue) };
    var entry = refMap.get(ref);
    if (!entry || !entry.el || !entry.el.isConnected) {
      return { error: 'stale_ref', message: 'ref ' + ref + ' is stale or detached; take a new snapshot' };
    }
    for (var i = 0; i < entry.frames.length; i++) {
      var f = entry.frames[i];
      if (!f.el || !f.el.isConnected) {
        return { error: 'stale_ref', message: 'ref ' + ref + ' belongs to a frame that is no longer attached' };
      }
    }
    return { ref: ref, entry: entry };
  }
  function resolveTarget(params, allowMissing) {
    if (params && params.ref != null && params.ref !== '') {
      var found = lookupRef(params.ref);
      if (found.error) fail(found.error, found.message);
      return found.entry;
    }
    if (params && params.selector != null && params.selector !== '') {
      var selector = String(params.selector);
      var all = collectElements().entries;
      for (var i = 0; i < all.length; i++) {
        var m = false;
        try { m = all[i].el.matches(selector); } catch (error) {
          fail('param_error', 'invalid selector: ' + selector);
        }
        if (m) {
          var idx = typeof params.index === 'number' ? params.index : 0;
          if (idx === 0) return all[i];
          idx -= 1;
        }
      }
      if (allowMissing) return null;
      fail('target_not_found', 'no element matches selector ' + selector);
    }
    if (params && params.text != null && params.text !== '') {
      var hit = findByText(String(params.text));
      if (hit) return hit;
      if (allowMissing) return null;
      fail('target_not_found', 'no element matches text ' + JSON.stringify(String(params.text).slice(0, 120)));
    }
    if (allowMissing) return null;
    fail('target_not_found', 'no target given (use ref, selector, text or x/y)');
  }
  function findByText(text) {
    var wanted = String(text).trim();
    if (!wanted) return null;
    var entries = collectElements().entries;
    var exactInteractive = null, containsInteractive = null, exactLeaf = null, containsLeaf = null;
    for (var i = 0; i < entries.length; i++) {
      var e = entries[i];
      var el = e.el;
      var tag = tagOf(el);
      var content = '';
      try { content = String((el.innerText || el.textContent || '')).replace(/\s+/g, ' ').trim(); } catch (error) { content = ''; }
      if (!content) continue;
      var exact = content === wanted;
      var contains = content.indexOf(wanted) !== -1;
      if (!exact && !contains) continue;
      var interactive = isInteractive(el);
      var leaf = !el.children || el.children.length === 0;
      var isVisible = isVisibleElement(el);
      if (exact && interactive && isVisible) { exactInteractive = e; break; }
      if (contains && interactive && isVisible && !containsInteractive) containsInteractive = e;
      if (exact && leaf && !exactLeaf) exactLeaf = e;
      if (contains && leaf && !containsLeaf) containsLeaf = e;
    }
    return exactInteractive || containsInteractive || exactLeaf || containsLeaf;
  }
  function isInteractive(el) {
    var tag = tagOf(el);
    if (tag === 'a' && el.hasAttribute('href')) return true;
    if (tag === 'button' || tag === 'input' || tag === 'textarea' || tag === 'select' || tag === 'summary' || tag === 'label' || tag === 'option') return true;
    if (el.isContentEditable) return true;
    if (el.hasAttribute('onclick') || el.hasAttribute('tabindex')) return true;
    var role = (el.getAttribute('role') || '').toLowerCase();
    return role === 'button' || role === 'link' || role === 'tab' || role === 'menuitem' || role === 'checkbox' || role === 'radio' || role === 'switch' || role === 'textbox' || role === 'combobox' || role === 'slider';
  }
  function isVisibleElement(el) {
    if (!el || !el.isConnected) return false;
    var r;
    try { r = el.getBoundingClientRect(); } catch (error) { return false; }
    if (r.width < 0.5 || r.height < 0.5) return false;
    var cs = null;
    try { cs = (el.ownerDocument.defaultView || window).getComputedStyle(el); } catch (error) { cs = null; }
    if (cs && (cs.visibility === 'hidden' || cs.display === 'none' || Number(cs.opacity) === 0)) return false;
    return true;
  }

  // ---------------------------------------------------------------------------
  // Snapshot
  // ---------------------------------------------------------------------------

  function textOf(el) {
    try { return String((el.innerText != null ? el.innerText : el.textContent) || '').replace(/\s+/g, ' ').trim(); } catch (error) { return ''; }
  }
  function isPasswordField(el) {
    if (tagOf(el) !== 'input') return false;
    return String(el.getAttribute('type') || '').toLowerCase() === 'password';
  }
  function inputType(el) {
    if (tagOf(el) !== 'input') return '';
    return String(el.getAttribute('type') || 'text').toLowerCase();
  }
  function roleOf(el) {
    var explicit = (el.getAttribute('role') || '').trim().split(/\s+/)[0];
    if (explicit) return explicit.toLowerCase();
    var tag = tagOf(el);
    if (tag === 'a') return el.hasAttribute('href') ? 'link' : 'generic';
    if (tag === 'button') return 'button';
    if (tag === 'summary') return 'button';
    if (tag === 'input') {
      var type = inputType(el);
      if (type === 'button' || type === 'submit' || type === 'reset' || type === 'image' || type === 'file') return 'button';
      if (type === 'checkbox') return 'checkbox';
      if (type === 'radio') return 'radio';
      if (type === 'range') return 'slider';
      if (type === 'number') return 'spinbutton';
      if (type === 'search') return 'searchbox';
      if (type === 'hidden') return 'hidden';
      return 'textbox';
    }
    if (tag === 'textarea') return 'textbox';
    if (tag === 'select') return el.multiple ? 'listbox' : 'combobox';
    if (tag === 'option') return 'option';
    if (tag === 'img') return 'img';
    if (tag === 'canvas') return 'img';
    if (tag === 'iframe' || tag === 'frame') return 'iframe';
    if (/^h[1-6]$/.test(tag)) return 'heading';
    if (tag === 'nav') return 'navigation';
    if (tag === 'main') return 'main';
    if (tag === 'form') return 'form';
    if (tag === 'table') return 'table';
    if (tag === 'li') return 'listitem';
    if (tag === 'ul' || tag === 'ol') return 'list';
    if (tag === 'label') return 'label';
    if (el.isContentEditable) return 'textbox';
    return '';
  }
  function ariaName(el) {
    var labelledBy = el.getAttribute && el.getAttribute('aria-labelledby');
    if (labelledBy) {
      var ownerDoc = el.ownerDocument || document;
      var parts = labelledBy.split(/\s+/).map(function (id) {
        var target = null;
        try {
          if (el.getRootNode && el.getRootNode().getElementById) target = el.getRootNode().getElementById(id);
          if (!target) target = ownerDoc.getElementById(id);
        } catch (error) {}
        return target ? textOf(target) : '';
      }).filter(Boolean);
      if (parts.length) return clip(parts.join(' '), 160);
    }
    var aria = el.getAttribute && el.getAttribute('aria-label');
    if (aria && aria.trim()) return clip(aria, 160);
    if (el.labels && el.labels.length) {
      var labelTexts = Array.prototype.map.call(el.labels, function (l) { return textOf(l); }).filter(Boolean);
      if (labelTexts.length) return clip(labelTexts.join(' '), 160);
    }
    var id = el.getAttribute && el.getAttribute('id');
    if (id && el.ownerDocument) {
      try {
        var escaped = (window.CSS && CSS.escape) ? CSS.escape(id) : id.replace(/"/g, '\\"');
        var label = el.ownerDocument.querySelector('label[for="' + escaped + '"]');
        if (label) {
          var lt = textOf(label);
          if (lt) return clip(lt, 160);
        }
      } catch (error) {}
    }
    var tag = tagOf(el);
    if (tag === 'input') {
      if (isPasswordField(el)) {
        return clip(el.getAttribute('placeholder') || el.getAttribute('title') || el.getAttribute('name') || '', 160);
      }
      var type = inputType(el);
      if (type === 'submit' || type === 'button' || type === 'reset') {
        return clip(el.value || el.getAttribute('value') || type, 160);
      }
      if (type === 'image') return clip(el.getAttribute('alt') || el.getAttribute('title') || 'image', 160);
      return clip(el.getAttribute('placeholder') || el.getAttribute('title') || el.getAttribute('name') || '', 160);
    }
    if (tag === 'textarea') return clip(el.getAttribute('placeholder') || el.getAttribute('title') || '', 160);
    if (tag === 'select') {
      var sel = '';
      try { sel = el.options[el.selectedIndex] ? el.options[el.selectedIndex].text : ''; } catch (error) {}
      return clip(sel || el.getAttribute('title') || '', 160);
    }
    if (tag === 'img') return clip(el.getAttribute('alt') || el.getAttribute('title') || '', 160);
    if (tag === 'iframe' || tag === 'frame') return clip(el.getAttribute('title') || el.getAttribute('name') || '', 160);
    if (tag === 'canvas') return clip(el.getAttribute('aria-label') || el.getAttribute('title') || textOf(el) || '', 160);
    var title = el.getAttribute && el.getAttribute('title');
    var text = textOf(el);
    if (text) return clip(text, 160);
    if (title) return clip(title, 160);
    return '';
  }
  function valueOf(el) {
    var tag = tagOf(el);
    if (isPasswordField(el)) return '••••';
    if (tag === 'input') {
      var type = inputType(el);
      if (type === 'checkbox' || type === 'radio') return el.checked ? clip(el.value || 'on', 200) : '';
      return clip(el.value == null ? '' : el.value, 200);
    }
    if (tag === 'textarea' || tag === 'select') return clip(el.value == null ? '' : el.value, 200);
    if (el.isContentEditable) return clip(textOf(el), 200);
    return '';
  }
  function isCheckedNode(el) {
    return !!(el.checked || ((el.getAttribute && el.getAttribute('aria-checked') === 'true') ? true : false));
  }
  function isSelectedNode(el) {
    return !!(el.selected || ((el.getAttribute && el.getAttribute('aria-selected') === 'true') ? true : false));
  }
  function selectedTextOf(el) {
    if (tagOf(el) !== 'select') return '';
    try {
      var options = el.options || [];
      var opt = options[el.selectedIndex >= 0 ? el.selectedIndex : 0];
      return clip(opt ? (opt.text != null ? opt.text : opt.textContent || '') : '', 60);
    } catch (error) {
      return '';
    }
  }
  function isCandidate(el) {
    var tag = tagOf(el);
    if (tag === 'a' || tag === 'button' || tag === 'input' || tag === 'textarea' || tag === 'select' || tag === 'option' ||
        tag === 'label' || tag === 'summary' || tag === 'details' || tag === 'img' || tag === 'canvas' || tag === 'iframe' || tag === 'frame' ||
        /^h[1-6]$/.test(tag)) return true;
    if (el.isContentEditable) return true;
    if (el.hasAttribute('role') || el.hasAttribute('aria-label') || el.hasAttribute('aria-labelledby') ||
        el.hasAttribute('onclick') || el.hasAttribute('tabindex')) return true;
    if (tag.indexOf('-') !== -1) return true;
    return false;
  }
  function candidatePriority(el) {
    if (isInteractive(el)) return 0;
    var tag = tagOf(el);
    if (/^h[1-6]$/.test(tag) || tag === 'img' || tag === 'canvas' || tag === 'iframe' || tag === 'frame') return 1;
    return 2;
  }
  function buildSnapshot(limit, includeBounds) {
    var max = Math.max(1, Math.min(Number(limit) || 80, 128));
    var collected = collectElements();
    var unsupportedByEl = new Map();
    collected.unsupported.forEach(function (u) { unsupportedByEl.set(u.el, u.reason); });
    var candidates = [];
    for (var i = 0; i < collected.entries.length; i++) {
      var entry = collected.entries[i];
      var el = entry.el;
      var tag = tagOf(el);
      var unsup = unsupportedByEl.get(el) || null;
      var isIframe = tag === 'iframe' || tag === 'frame';
      if (!isIframe && !unsup && !isCandidate(el)) continue;
      if (tag === 'input' && inputType(el) === 'hidden') continue;
      var visible = isVisibleElement(el);
      var interactive = isInteractive(el);
      if (!visible && !interactive && !unsup && tag !== 'canvas') continue;
      candidates.push({ entry: entry, visible: visible, priority: unsup ? 1 : candidatePriority(el), order: i, unsup: unsup });
    }
    candidates.sort(function (a, b) {
      if (a.priority !== b.priority) return a.priority - b.priority;
      return a.order - b.order;
    });
    var selected = candidates.slice(0, max);
    var keys = [];
    var elements = [];
    for (var k = 0; k < selected.length; k++) {
      var item = selected[k];
      var node = item.entry.el;
      var rect = topRect(item.entry);
      elements.push(node);
      keys.push([
        tagOf(node), roleOf(node), ariaName(node), textOf(node), valueOf(node),
        round2(rect.x), round2(rect.y), round2(rect.w), round2(rect.h),
        item.visible ? 1 : 0, item.unsup || '',
        (node.disabled || (node.getAttribute && node.getAttribute('aria-disabled') === 'true')) ? 1 : 0,
        isCheckedNode(node) ? 1 : 0,
        isSelectedNode(node) ? 1 : 0,
        selectedTextOf(node),
        isFocusedNode(node) ? 1 : 0,
        item.entry.path, item.entry.shadow ? 1 : 0, item.entry.frames.length,
        includeBounds ? 1 : 0
      ].join('|'));
    }
    if (lastSnapshotCache &&
        lastSnapshotCache.limit === max &&
        lastSnapshotCache.includeBounds === !!includeBounds &&
        lastSnapshotCache.elements.length === elements.length &&
        lastSnapshotCache.keys.length === keys.length) {
      var same = true;
      for (var d = 0; d < elements.length; d++) {
        if (lastSnapshotCache.elements[d] !== elements[d] || lastSnapshotCache.keys[d] !== keys[d]) {
          same = false;
          break;
        }
      }
      if (same) return lastSnapshotCache.rows;
    }
    snapshotSeq += 1;
    var currentSnapshotId = String(snapshotSeq);
    refMap.clear();
    elementRefs = new WeakMap();
    nextRef = 1;
    var rows = [];
    for (var c = 0; c < selected.length; c++) {
      var item2 = selected[c];
      var e = item2.entry;
      var rowNode = e.el;
      var t = tagOf(rowNode);
      var ref = '@' + nextRef;
      nextRef += 1;
      var storedEntry = {
        el: e.el, doc: e.doc, win: e.win, frames: e.frames, path: e.path, shadow: e.shadow,
        snapshotId: currentSnapshotId,
        documentId: documentId,
        signature: targetSignature(rowNode)
      };
      refMap.set(ref, storedEntry);
      elementRefs.set(rowNode, ref);
      var rect2 = topRect(e);
      var bbox = { x: round2(rect2.x), y: round2(rect2.y), w: round2(rect2.w), h: round2(rect2.h) };
      var row = {
        ref: ref,
        tag: t,
        role: roleOf(rowNode),
        name: ariaName(rowNode),
        type: t === 'input' ? inputType(rowNode) : (rowNode.getAttribute('type') || ''),
        text: isPasswordField(rowNode) ? '' : clip(textOf(rowNode), 120),
        value: valueOf(rowNode),
        href: rowNode.getAttribute ? (rowNode.getAttribute('href') || '') : '',
        nameAttr: rowNode.getAttribute ? (rowNode.getAttribute('name') || '') : '',
        bbox: bbox,
        visible: item2.visible,
        disabled: !!(rowNode.disabled || rowNode.getAttribute('aria-disabled') === 'true'),
        checked: isCheckedNode(rowNode),
        selected: isSelectedNode(rowNode),
        selectedText: selectedTextOf(rowNode),
        focused: isFocusedNode(rowNode),
        context: e.path,
        shadow: !!e.shadow,
        frame: e.frames.length > 0
      };
      // Keep the old `name` field as the element's name attribute when present,
      // but never drop the accessible name derived above.
      if (row.nameAttr && !row.name) row.name = row.nameAttr;
      if (includeBounds) {
        row.center = { x: round2(rect2.x + rect2.w / 2), y: round2(rect2.y + rect2.h / 2) };
        row.pageBBox = { x: round2(rect2.x + window.scrollX), y: round2(rect2.y + window.scrollY), w: round2(rect2.w), h: round2(rect2.h) };
      }
      if (t === 'canvas') {
        row.placeholder = true;
        row.unsupported = 'canvas-content-not-readable';
        row.hint = 'canvas pixels are not DOM; use its bbox/center for pointer actions or take a screenshot';
      } else if (item2.unsup) {
        row.placeholder = true;
        row.unsupported = item2.unsup;
        row.hint = item2.unsup === 'cross-origin-iframe'
          ? 'cross-origin iframe content is not accessible; interact via top-level coordinates or a screenshot'
          : 'frame content is not accessible yet';
      } else if (t.indexOf('-') !== -1 && !rowNode.shadowRoot && !rowNode.children.length && !textOf(rowNode)) {
        row.placeholder = true;
        row.unsupported = 'closed-shadow-or-empty-custom-element';
        row.hint = 'closed shadow roots cannot be read from outside; this host has no accessible light DOM';
      }
      rows.push(row);
    }
    lastSnapshotCache = {
      limit: max,
      includeBounds: !!includeBounds,
      elements: elements,
      keys: keys,
      rows: rows
    };
    return rows;
  }
  function isFocusedNode(node) {
    try {
      var root = node.getRootNode ? node.getRootNode() : null;
      if (root && root.activeElement) return root.activeElement === node;
      if (node.ownerDocument) return node.ownerDocument.activeElement === node;
    } catch (error) {}
    return false;
  }

  // ---------------------------------------------------------------------------
  // Event dispatch (pointer + mouse + keyboard + click actions)
  // ---------------------------------------------------------------------------

  var lastHoverEl = null;
  var cursor = { x: 0, y: 0, buttons: 0 };

  function pointerInit(opts) {
    opts = opts || {};
    return {
      bubbles: opts.bubbles !== false,
      cancelable: true,
      composed: true,
      view: opts.win || window,
      clientX: Number(opts.x || 0),
      clientY: Number(opts.y || 0),
      button: opts.button == null ? 0 : opts.button,
      buttons: opts.buttons == null ? 0 : opts.buttons,
      detail: opts.detail == null ? 0 : opts.detail,
      pointerId: opts.pointerId == null ? 1 : opts.pointerId,
      pointerType: 'mouse',
      isPrimary: true,
      width: 1,
      height: 1,
      pressure: opts.pressure == null ? (opts.buttons ? 0.5 : 0) : opts.pressure,
      ctrlKey: !!opts.ctrlKey,
      shiftKey: !!opts.shiftKey,
      altKey: !!opts.altKey,
      metaKey: !!opts.metaKey,
      relatedTarget: opts.relatedTarget || null
    };
  }
  function firePointer(target, type, opts) {
    if (!target || !target.dispatchEvent) return null;
    var win = (target.ownerDocument && target.ownerDocument.defaultView) || window;
    var init = pointerInit(Object.assign({ win: win }, opts || {}));
    try {
      var Ctor = win.PointerEvent;
      var event;
      if (Ctor) {
        try { event = new Ctor(type, init); }
        catch (error) { event = new win.MouseEvent(type, init); }
      } else {
        event = new win.MouseEvent(type, init);
      }
      target.dispatchEvent(event);
      return event;
    } catch (error) { return null; }
  }
  function fireMouse(target, type, opts) {
    if (!target || !target.dispatchEvent) return null;
    opts = opts || {};
    var win = (target.ownerDocument && target.ownerDocument.defaultView) || window;
    var init = {
      bubbles: opts.bubbles !== false,
      cancelable: true,
      composed: true,
      view: win,
      clientX: Number(opts.x || 0),
      clientY: Number(opts.y || 0),
      button: opts.button == null ? 0 : opts.button,
      buttons: opts.buttons == null ? 0 : opts.buttons,
      detail: opts.detail == null ? 0 : opts.detail,
      ctrlKey: !!opts.ctrlKey,
      shiftKey: !!opts.shiftKey,
      altKey: !!opts.altKey,
      metaKey: !!opts.metaKey,
      relatedTarget: opts.relatedTarget || null
    };
    try {
      target.dispatchEvent(new win.MouseEvent(type, init));
    } catch (error) { return null; }
  }
  function buttonNumber(button) {
    var b = String(button == null ? 'left' : button).toLowerCase();
    if (b === 'middle' || b === '1') return 1;
    if (b === 'right' || b === '2') return 2;
    if (b === 'back') return 3;
    if (b === 'forward') return 4;
    return 0;
  }
  function buttonMask(button) {
    var n = buttonNumber(button);
    if (n === 1) return 4;
    if (n === 2) return 2;
    return 1;
  }
  function moveHoverTo(point) {
    var el = point.el;
    if (lastHoverEl === el) return;
    var prev = lastHoverEl;
    if (prev && prev.isConnected) {
      var prevDoc = prev.ownerDocument || document;
      var prevWin = prevDoc.defaultView || window;
      var p = pointInfo(cursor.x, cursor.y);
      firePointer(prev, 'pointerout', { x: p.x, y: p.y, relatedTarget: el, win: prevWin, pressure: 0 });
      fireMouse(prev, 'mouseout', { x: p.x, y: p.y, relatedTarget: el });
      firePointer(prev, 'pointerleave', { x: p.x, y: p.y, bubbles: false, win: prevWin, pressure: 0 });
      fireMouse(prev, 'mouseleave', { x: p.x, y: p.y, bubbles: false });
    }
    if (el) {
      var win = (el.ownerDocument && el.ownerDocument.defaultView) || window;
      firePointer(el, 'pointerover', { x: point.x, y: point.y, relatedTarget: prev, win: win });
      fireMouse(el, 'mouseover', { x: point.x, y: point.y, relatedTarget: prev });
      firePointer(el, 'pointerenter', { x: point.x, y: point.y, bubbles: false, relatedTarget: prev, win: win });
      fireMouse(el, 'mouseenter', { x: point.x, y: point.y, bubbles: false, relatedTarget: prev });
    }
    lastHoverEl = el;
  }
  function moveToPoint(x, y, buttons, button, extra) {
    var point = pointInfo(x, y);
    moveHoverTo(point);
    var target = point.el || point.doc.documentElement || point.doc.body;
    var opts = Object.assign({
      x: point.x, y: point.y, buttons: buttons == null ? 0 : buttons,
      button: button == null ? 0 : button, win: point.win
    }, extra || {});
    if (target) {
      firePointer(target, 'pointermove', opts);
      fireMouse(target, 'mousemove', opts);
    }
    cursor.x = x; cursor.y = y; cursor.buttons = buttons == null ? 0 : buttons;
    return point;
  }
  function activeTargetFor(params) {
    if (params && (params.ref != null || params.selector != null || params.text != null)) {
      return resolveTarget(params);
    }
    var active = deepActive(document);
    return { el: active.el, doc: active.doc, win: active.win, frames: active.frames, path: 'top', shadow: false };
  }
  function pointOrTarget(params) {
    var hasX = params && typeof params.x === 'number' && typeof params.y === 'number';
    if (hasX) {
      var p = pointInfo(Number(params.x), Number(params.y));
      return {
        entry: p.el ? { el: p.el, doc: p.doc, win: p.win, frames: p.frames, path: 'top', shadow: false } : null,
        x: p.x, y: p.y, topX: Number(params.x), topY: Number(params.y),
        doc: p.doc, win: p.win
      };
    }
    var entry = resolveTarget(params);
    var center = localCenter(entry);
    var top = topRect(entry);
    return {
      entry: entry,
      x: center.x, y: center.y,
      topX: top.x + top.w / 2, topY: top.y + top.h / 2,
      doc: entry.doc, win: entry.win
    };
  }
  function activateElement(el) {
    if (!el) return;
    var target = el;
    try {
      if (el.closest) {
        var interactive = el.closest('button,a[href],input,label,summary,[role="button"],[role="link"]');
        if (interactive) target = interactive;
      }
    } catch (error) {}
    try {
      if (typeof target.click === 'function') target.click();
      else {
        var ev = new (target.ownerDocument.defaultView.MouseEvent)('click', { bubbles: true, cancelable: true, view: target.ownerDocument.defaultView });
        target.dispatchEvent(ev);
      }
    } catch (error) {}
  }
  function focusIfPossible(el) {
    try { if (el && typeof el.focus === 'function') el.focus({ preventScroll: true }); } catch (error) {}
  }
  function dispatchClickSequence(entry, x, y, opts) {
    opts = opts || {};
    var el = entry.el;
    var win = entry.win;
    var btn = buttonNumber(opts.button);
    var mask = buttonMask(opts.button);
    var base = { x: x, y: y, button: btn, win: win, detail: opts.detail == null ? 1 : opts.detail };
    firePointer(el, 'pointerdown', Object.assign({}, base, { buttons: mask, pressure: 0.5 }));
    fireMouse(el, 'mousedown', Object.assign({}, base, { buttons: mask }));
    focusIfPossible(el);
    if (opts.holdMs) return sleep(opts.holdMs).then(function () {
      firePointer(el, 'pointerup', Object.assign({}, base, { buttons: 0, pressure: 0 }));
      fireMouse(el, 'mouseup', Object.assign({}, base, { buttons: 0 }));
      if (!opts.noClick) activateElement(el);
    });
    firePointer(el, 'pointerup', Object.assign({}, base, { buttons: 0, pressure: 0 }));
    fireMouse(el, 'mouseup', Object.assign({}, base, { buttons: 0 }));
    if (!opts.noClick) {
      if (opts.detail && opts.detail > 1) {
        fireMouse(el, 'click', Object.assign({}, base, { buttons: 0 }));
      } else {
        activateElement(el);
      }
    }
    return Promise.resolve();
  }
  // Super Bot persistent pointer: `pointerMode {enabled}` keeps the arrow
  // visible across actions (and page reloads, via host re-enable) until the
  // host disables it. Default mode keeps the original auto-hide timer.
  function applyPointerMode(enabled) {
    if (enabled !== true) {
      persistentPointer = false;
      if (actionTimer) { clearTimeout(actionTimer); actionTimer = null; }
      if (actionRoot) actionRoot.style.opacity = '0';
      if (actionBubble) { actionBubble.style.opacity = ''; actionBubble.textContent = ''; }
      lastPointer = null;
      return { enabled: false, persistent: false, visible: false };
    }
    var wasPersistent = persistentPointer;
    persistentPointer = true;
    if (!wasPersistent && actionTimer) { clearTimeout(actionTimer); actionTimer = null; }
    ensureActionUi();
    var point = lastPointer || { x: window.innerWidth / 2, y: window.innerHeight / 2 };
    if (!actionPlaced) actionArrow.style.transition = 'none';
    if (actionPath) {
      var dark = underIsDark(point.x, point.y);
      actionPath.setAttribute('fill', dark ? '#ffffff' : '#141416');
      actionPath.setAttribute('stroke', dark ? '#141416' : '#ffffff');
    }
    actionRoot.style.opacity = '1';
    actionArrow.style.transform = 'translate(' + Math.round(point.x) + 'px,' + Math.round(point.y) + 'px)';
    if (!lastPointer) {
      actionBubble.style.opacity = '0';
      actionBubble.textContent = '';
    }
    if (!actionPlaced) {
      actionPlaced = true;
      window.requestAnimationFrame(function () {
        if (actionArrow) actionArrow.style.transition = 'transform .34s cubic-bezier(.22,.7,.2,1)';
      });
    }
    return {
      enabled: true,
      persistent: true,
      visible: true,
      x: Math.round(point.x),
      y: Math.round(point.y)
    };
  }
  function showAction(x, y, label, opts) {
    ensureActionUi();
    opts = opts || {};
    if (!actionPlaced) actionArrow.style.transition = 'none';
    actionBubble.textContent = label;
    var w = actionBubble.offsetWidth, h = actionBubble.offsetHeight;
    var bx = x + 15, by = y + 9;
    if (bx + w > window.innerWidth - 8) bx = x - w - 12;
    if (by + h > window.innerHeight - 8) by = y - h - 8;
    if (actionPath) {
      var dark = underIsDark(x, y);
      actionPath.setAttribute('fill', dark ? '#ffffff' : '#141416');
      actionPath.setAttribute('stroke', dark ? '#141416' : '#ffffff');
    }
    actionRoot.style.opacity = '1';
    actionArrow.style.transform = 'translate(' + Math.round(x) + 'px,' + Math.round(y) + 'px)';
    actionBubble.style.transform = 'translate(' + Math.round(bx) + 'px,' + Math.round(by) + 'px)';
    if (!actionPlaced) {
      actionPlaced = true;
      window.requestAnimationFrame(function () {
        if (actionArrow) actionArrow.style.transition = 'transform .34s cubic-bezier(.22,.7,.2,1)';
      });
    }
    if (opts.ripple) rippleAt(x, y);
    if (actionTimer) clearTimeout(actionTimer);
    if (persistentPointer) {
      lastPointer = { x: x, y: y };
      actionBubble.style.opacity = '1';
      actionTimer = setTimeout(function () {
        if (actionBubble) actionBubble.style.opacity = '0';
      }, Number(opts.hold || 3200));
      return;
    }
    actionTimer = setTimeout(function () {
      if (actionRoot) actionRoot.style.opacity = '0';
    }, Number(opts.hold || 3200));
  }

  // ---------------------------------------------------------------------------
  // Human hand-off banner (non-blocking overlay)
  // ---------------------------------------------------------------------------

  var handoffState = { active: false, reason: '' };

  function handoffLayer() {
    var existing = document.querySelector('[data-anvil-ui="handoff"]');
    if (existing) return existing;
    var layer = document.createElement('div');
    layer.setAttribute('data-anvil-ui', 'handoff');
    layer.setAttribute('role', 'status');
    layer.setAttribute('aria-live', 'polite');
    layer.style.cssText = 'all:initial;position:fixed;left:0;right:0;top:0;z-index:2147483646;display:flex;align-items:center;justify-content:center;box-sizing:border-box;padding:10px 18px;background:#f59e0b;color:#1f1300;font:600 13px/1.45 system-ui,-apple-system,"Segoe UI",sans-serif;letter-spacing:.1px;text-align:center;box-shadow:0 2px 12px rgba(0,0,0,.28);pointer-events:none;cursor:default;user-select:none';
    (document.body || document.documentElement).appendChild(layer);
    return layer;
  }

  function showHandoff(reason) {
    var text = String(reason == null ? '' : reason).trim() || '请人工检查当前页面并完成处理';
    handoffState = { active: true, reason: text };
    try {
      var layer = handoffLayer();
      layer.textContent = '需要人工处理：' + text;
      layer.style.display = 'flex';
    } catch (error) {}
    return text;
  }

  function clearHandoff() {
    var previous = handoffState.reason || '';
    handoffState = { active: false, reason: '' };
    try {
      var layers = document.querySelectorAll('[data-anvil-ui="handoff"]');
      for (var i = 0; i < layers.length; i++) {
        if (layers[i].parentNode) layers[i].parentNode.removeChild(layers[i]);
      }
    } catch (error) {}
    return previous;
  }

  // ---------------------------------------------------------------------------
  // Legacy action overlay / context menu
  // ---------------------------------------------------------------------------

  var actionRoot = null, actionArrow = null, actionPath = null, actionBubble = null, actionTimer = null;
  var actionRipple = null, actionPlaced = false;
  var persistentPointer = false, lastPointer = null;
  function ensureActionUi() {
    if (actionRoot && document.documentElement.contains(actionRoot)) return;
    actionRoot = document.createElement('div');
    actionRoot.id = '__anvil_action';
    actionRoot.setAttribute('data-anvil-ui', '1');
    actionRoot.style.cssText = 'all:initial;position:fixed;left:0;top:0;z-index:2147483647;pointer-events:none;opacity:0;transition:opacity .12s ease';
    actionArrow = document.createElement('div');
    actionArrow.id = '__anvil_arrow';
    // `all:initial` resets pointer-events to auto, so each overlay layer must
    // set pointer-events:none itself; otherwise elementFromPoint can hit the
    // agent's own pointer arrow and make the guarded target look covered.
    actionArrow.style.cssText = 'all:initial;position:absolute;left:0;top:0;width:22px;height:22px;pointer-events:none;filter:drop-shadow(0 2px 5px rgba(0,0,0,.35));transition:transform .34s cubic-bezier(.22,.7,.2,1)';
    actionArrow.innerHTML = '<svg width="22" height="22" viewBox="0 0 20 20" fill="none" xmlns="http://www.w3.org/2000/svg"><path d="M3.4 2.2 L3.4 15.6 L7.6 11.5 L10.6 17.7 L12.9 16.6 L10 10.6 L15.6 10.6 Z" fill="#141416" stroke="#ffffff" stroke-width="1.7" stroke-linejoin="round"/></svg>';
    actionPath = actionArrow.querySelector('path');
    actionRipple = document.createElement('div');
    actionRipple.id = '__anvil_ripple';
    actionRipple.style.cssText = 'all:initial;position:absolute;left:0;top:0;width:22px;height:22px;border-radius:999px;border:2px solid rgba(59,110,245,.9);opacity:0;pointer-events:none';
    actionBubble = document.createElement('div');
    actionBubble.id = '__anvil_bubble';
    actionBubble.style.cssText = 'all:initial;position:absolute;left:0;top:0;pointer-events:none;max-width:320px;padding:6px 12px;border-radius:999px;background:rgba(22,22,24,.88);color:#ffffff;font:12.5px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif;letter-spacing:.2px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;box-shadow:0 0 0 1px rgba(255,255,255,.16),0 4px 16px rgba(0,0,0,.45);transition:transform .34s cubic-bezier(.22,.7,.2,1)';
    actionRoot.appendChild(actionRipple);
    actionRoot.appendChild(actionArrow);
    actionRoot.appendChild(actionBubble);
    (document.body || document.documentElement).appendChild(actionRoot);
  }
  function rippleAt(x, y) {
    if (!actionRipple) return;
    var from = 'translate(' + Math.round(x - 11) + 'px,' + Math.round(y - 11) + 'px) scale(.35)';
    var to = 'translate(' + Math.round(x - 11) + 'px,' + Math.round(y - 11) + 'px) scale(2.1)';
    try {
      actionRipple.animate(
        [{ transform: from, opacity: .9 }, { transform: to, opacity: 0 }],
        { duration: 560, easing: 'cubic-bezier(.22,.7,.2,1)' }
      );
    } catch (error) { actionRipple.style.opacity = '0'; }
  }
  function underIsDark(x, y) {
    var node = document.elementFromPoint(x, y);
    while (node) {
      var bg = '';
      try { bg = getComputedStyle(node).backgroundColor || ''; } catch (error) { bg = ''; }
      var parts = /rgba?\(([\d.]+),\s*([\d.]+),\s*([\d.]+)(?:,\s*([\d.]+))?\)/.exec(bg);
      if (parts) {
        var alpha = parts[4] === undefined ? 1 : Number(parts[4]);
        if (alpha > 0.5) {
          var luminance = (0.2126 * Number(parts[1]) + 0.7152 * Number(parts[2]) + 0.0722 * Number(parts[3])) / 255;
          return luminance < 0.5;
        }
      }
      node = node.parentElement;
    }
    return false;
  }
  function shortOf(el) {
    if (isPasswordField(el)) {
      var safeLabel = el.getAttribute('aria-label') || el.getAttribute('placeholder') || '';
      var cleanSafe = String(safeLabel).replace(/\s+/g, ' ').trim();
      return cleanSafe ? clip(cleanSafe, 16) : '密码框';
    }
    var text = el.getAttribute('aria-label') || el.getAttribute('placeholder') || (el.tagName === 'INPUT' ? el.value : '') || el.innerText || '';
    var clean = String(text).replace(/\s+/g, ' ').trim();
    if (clean) return clip(clean, 16);
    var tag = tagOf(el);
    if (tag === 'input' || tag === 'textarea') return '输入框';
    if (tag === 'a') return '链接';
    if (tag === 'button') return '按钮';
    return tag;
  }
  function actWithHint(verb, label) {
    showAction(window.innerWidth / 2, 56, label, { hold: 2400 });
    window.setTimeout(function () {
      try {
        if (verb === 'back') history.back();
        else if (verb === 'forward') history.forward();
        else if (verb === 'reload') location.reload();
      } catch (error) {}
    }, 380);
  }
  var contextRoot = null, contextDismiss = null;
  var CONTEXT_ICONS = {
    back: '<path d="M14 5 7 12l7 7" />',
    forward: '<path d="m10 5 7 7-7 7" />',
    reload: '<path d="M18 12a6 6 0 1 1-2-4.5M18 4v4h-4" />',
    open: '<path d="M13 5h6v6M19 5l-9 9M18 13v6H5V6h6" />',
    link: '<path d="M10 14a4 4 0 0 0 6 .4l2-2a4 4 0 0 0-5.7-5.7L11 8M14 10a4 4 0 0 0-6-.4l-2 2A4 4 0 0 0 11.7 17L13 16" />',
    copy: '<rect x="8" y="8" width="12" height="12" rx="2" /><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2" />',
    select: '<path d="M4 6h16M4 12h10M4 18h7" />'
  };
  function contextIcon(name) {
    return '<svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
      (CONTEXT_ICONS[name] || CONTEXT_ICONS.copy) + '</svg>';
  }
  function legacyCopy(text) {
    try {
      var field = document.createElement('textarea');
      field.value = text;
      field.setAttribute('readonly', '');
      field.style.cssText = 'position:fixed;top:-1000px;opacity:0';
      document.body.appendChild(field);
      field.select();
      var ok = typeof document.execCommand === 'function' ? document.execCommand('copy') : false;
      field.remove();
      return ok;
    } catch (error) { return false; }
  }
  function contextCopy(text, x, y) {
    if (!text) return;
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).catch(function () { legacyCopy(text); });
      } else legacyCopy(text);
    } catch (error) { legacyCopy(text); }
    if (typeof showAction === 'function') showAction(x, y, '已复制');
  }
  function contextItems(event) {
    var node = event.target && event.target.nodeType === 1 ? event.target : document.elementFromPoint(event.clientX, event.clientY);
    var link = node && node.closest ? node.closest('a[href]') : null;
    var image = node && node.closest ? node.closest('img[src]') : null;
    var editable = node && node.closest ? node.closest('input,textarea,[contenteditable="true"]') : null;
    var selected = String((window.getSelection() || {}).toString() || '').trim();
    var items = [
      { icon: 'back', label: '返回', action: 'back' },
      { icon: 'forward', label: '前进', action: 'forward' },
      { icon: 'reload', label: '重新加载', action: 'reload' }
    ];
    if (link) {
      items.push({ divider: true });
      items.push({ icon: 'open', label: '在此面板打开链接', action: 'openLink', href: link.href });
      items.push({ icon: 'link', label: '复制链接地址', action: 'copy', value: link.href });
    }
    if (image) {
      items.push({ divider: true });
      items.push({ icon: 'open', label: '查看图片', action: 'openLink', href: image.src });
      items.push({ icon: 'link', label: '复制图片地址', action: 'copy', value: image.src });
    }
    if (selected) {
      items.push({ divider: true });
      items.push({ icon: 'copy', label: '复制选中内容', action: 'copy', value: selected });
    }
    if (editable) {
      items.push({ divider: true });
      items.push({ icon: 'select', label: '全选', action: 'selectAll', field: editable });
    }
    items.push({ divider: true });
    items.push({ icon: 'link', label: '复制页面地址', action: 'copy', value: location.href });
    return items;
  }
  function closeContext() {
    if (!contextRoot) return;
    var root = contextRoot;
    contextRoot = null;
    if (contextDismiss) { document.removeEventListener('pointerdown', contextDismiss, true); contextDismiss = null; }
    root.style.opacity = '0';
    root.style.transform = 'scale(.97)';
    window.setTimeout(function () { root.remove(); }, 120);
  }
  function openContext(event) {
    if (event && event.preventDefault) event.preventDefault();
    if (event && event.stopPropagation) event.stopPropagation();
    closeContext();
    var items = contextItems(event);
    var root = document.createElement('div');
    root.id = '__anvil_context';
    root.setAttribute('data-anvil-ui', '1');
    root.setAttribute('role', 'menu');
    root.style.cssText = 'all:initial;position:fixed;left:0;top:0;z-index:2147483646;display:block;min-width:172px;max-width:min(280px,90vw);padding:5px;border-radius:12px;background:rgba(24,25,29,.94);border:1px solid rgba(255,255,255,.14);box-shadow:0 12px 34px rgba(0,0,0,.38);color:#f5f6f8;font:12.5px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif;opacity:0;transform:scale(.97);transform-origin:top left;transition:opacity .12s ease,transform .12s ease;backdrop-filter:blur(10px)';
    items.forEach(function (item) {
      if (item.divider) {
        var line = document.createElement('div');
        line.style.cssText = 'height:1px;margin:4px 6px;background:rgba(255,255,255,.12)';
        root.appendChild(line);
        return;
      }
      var button = document.createElement('button');
      button.type = 'button';
      button.setAttribute('role', 'menuitem');
      button.setAttribute('data-action', item.action);
      button.setAttribute('data-label', item.label);
      button.style.cssText = 'all:unset;display:flex;align-items:center;gap:9px;width:100%;box-sizing:border-box;padding:6px 9px;border-radius:8px;color:inherit;cursor:pointer;white-space:nowrap';
      button.innerHTML = contextIcon(item.icon) + '<span>' + item.label + '</span>';
      button.addEventListener('mouseenter', function () { button.style.background = 'rgba(255,255,255,.12)'; });
      button.addEventListener('mouseleave', function () { button.style.background = 'transparent'; });
      button.addEventListener('click', function (clickEvent) {
        clickEvent.preventDefault();
        clickEvent.stopPropagation();
        var x = clickEvent.clientX || event.clientX, y = clickEvent.clientY || event.clientY;
        if (item.action === 'back') history.back();
        else if (item.action === 'forward') history.forward();
        else if (item.action === 'reload') location.reload();
        else if (item.action === 'openLink' && item.href) location.href = item.href;
        else if (item.action === 'copy') contextCopy(item.value, x, y);
        else if (item.action === 'selectAll') {
          try { item.field.focus(); item.field.select(); } catch (error) {}
        }
        closeContext();
      });
      root.appendChild(button);
    });
    (document.body || document.documentElement).appendChild(root);
    var box = root.getBoundingClientRect();
    var x = Math.max(6, Math.min(event.clientX, window.innerWidth - box.width - 6));
    var y = Math.max(6, Math.min(event.clientY, window.innerHeight - box.height - 6));
    root.style.transform = 'translate(' + Math.round(x) + 'px,' + Math.round(y) + 'px) scale(.97)';
    contextRoot = root;
    window.requestAnimationFrame(function () {
      if (contextRoot === root) root.style.transform = 'translate(' + Math.round(x) + 'px,' + Math.round(y) + 'px) scale(1)';
    });
    root.style.opacity = '1';
    contextDismiss = function (pointer) {
      if (!root.contains(pointer.target)) closeContext();
    };
    document.addEventListener('pointerdown', contextDismiss, true);
  }
  document.addEventListener('contextmenu', openContext, true);
  document.addEventListener('keydown', function (event) {
    if (event.key === 'Escape') closeContext();
  }, true);
  window.addEventListener('scroll', closeContext, true);
  window.addEventListener('resize', closeContext);

  // ---------------------------------------------------------------------------
  // Value setting and keyboard/paste helpers
  // ---------------------------------------------------------------------------

  function setValue(el, value) {
    var tag = tagOf(el);
    if (el.isContentEditable && tag !== 'input' && tag !== 'textarea') {
      try { el.focus(); } catch (error) {}
      el.textContent = String(value == null ? '' : value);
      el.dispatchEvent(new Event('input', { bubbles: true }));
      el.dispatchEvent(new Event('change', { bubbles: true }));
      return;
    }
    var proto = tag === 'textarea' ? HTMLTextAreaElement.prototype
      : tag === 'select' ? HTMLSelectElement.prototype
      : HTMLInputElement.prototype;
    var setter = Object.getOwnPropertyDescriptor(proto, 'value');
    if (setter && setter.set) setter.set.call(el, value); else el.value = value;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  }
  function isEditable(el) {
    if (!el) return false;
    var tag = tagOf(el);
    if (tag === 'textarea') return !el.disabled && !el.readOnly;
    if (tag === 'input') {
      var type = inputType(el);
      if (['checkbox', 'radio', 'button', 'submit', 'reset', 'file', 'hidden', 'image', 'range', 'color'].indexOf(type) !== -1) return false;
      return !el.disabled && !el.readOnly;
    }
    return !!el.isContentEditable;
  }
  function isSelectable(el) {
    if (!el || tagOf(el) !== 'select') return false;
    if (el.disabled || el.readOnly) return false;
    return !(el.getAttribute && el.getAttribute('aria-disabled') === 'true');
  }
  function selectOptionOrFail(el, rawValue) {
    var want = String(rawValue == null ? '' : rawValue).replace(/\s+/g, ' ').trim();
    if (!want) fail('param_error', 'select fill requires a non-empty option value or label');
    var options = [];
    try { options = Array.prototype.slice.call(el.options || []); } catch (error) { options = []; }
    var folded = want.toLowerCase();
    var match = null;
    for (var i = 0; i < options.length; i++) {
      var value = String(options[i].value == null ? '' : options[i].value).replace(/\s+/g, ' ').trim();
      if (value === want || value.toLowerCase() === folded) { match = options[i]; break; }
    }
    if (!match) {
      for (var j = 0; j < options.length; j++) {
        var label = String((options[j].text != null ? options[j].text : options[j].textContent) || '').replace(/\s+/g, ' ').trim();
        if (label === want || label.toLowerCase() === folded) { match = options[j]; break; }
      }
    }
    if (!match) fail('option_not_found', 'select has no option matching "' + clip(want, 40) + '"');
    var next = String(match.value == null ? (match.text || match.textContent || '') : match.value);
    setValue(el, next);
    return match;
  }
  function insertTextInto(el, text) {
    var tag = tagOf(el);
    if (tag === 'input' || tag === 'textarea') {
      var start = typeof el.selectionStart === 'number' ? el.selectionStart : el.value.length;
      var end = typeof el.selectionEnd === 'number' ? el.selectionEnd : start;
      var value = String(el.value == null ? '' : el.value);
      var next = value.slice(0, start) + text + value.slice(end);
      setValue(el, next);
      try { el.setSelectionRange(start + text.length, start + text.length); } catch (error) {}
      return true;
    }
    if (el.isContentEditable) {
      try { el.focus(); } catch (error) {}
      var inserted = false;
      try {
        if (typeof document.execCommand === 'function') inserted = document.execCommand('insertText', false, text);
      } catch (error) { inserted = false; }
      if (!inserted) {
        var selection = window.getSelection ? window.getSelection() : null;
        if (selection && selection.rangeCount && el.contains(selection.anchorNode)) {
          var range = selection.getRangeAt(0);
          range.deleteContents();
          var node = document.createTextNode(text);
          range.insertNode(node);
          range.setStartAfter(node);
          range.collapse(true);
          selection.removeAllRanges();
          selection.addRange(range);
        } else {
          el.textContent = (el.textContent || '') + text;
        }
        try { el.dispatchEvent(new Event('input', { bubbles: true })); } catch (error) {}
      }
      return true;
    }
    return false;
  }
  function keyInfo(key) {
    var k = String(key == null ? '' : key);
    var lower = k.toLowerCase();
    var map = {
      enter: [13, 'Enter', 'Enter'], tab: [9, 'Tab', 'Tab'], escape: [27, 'Escape', 'Escape'], esc: [27, 'Escape', 'Escape'],
      backspace: [8, 'Backspace', 'Backspace'], delete: [46, 'Delete', 'Delete'], insert: [45, 'Insert', 'Insert'],
      arrowleft: [37, 'ArrowLeft', 'ArrowLeft'], left: [37, 'ArrowLeft', 'ArrowLeft'],
      arrowup: [38, 'ArrowUp', 'ArrowUp'], up: [38, 'ArrowUp', 'ArrowUp'],
      arrowright: [39, 'ArrowRight', 'ArrowRight'], right: [39, 'ArrowRight', 'ArrowRight'],
      arrowdown: [40, 'ArrowDown', 'ArrowDown'], down: [40, 'ArrowDown', 'ArrowDown'],
      home: [36, 'Home', 'Home'], end: [35, 'End', 'End'], pageup: [33, 'PageUp', 'PageUp'], pagedown: [34, 'PageDown', 'PageDown'],
      shift: [16, 'Shift', 'ShiftLeft'], control: [17, 'Control', 'ControlLeft'], ctrl: [17, 'Control', 'ControlLeft'],
      alt: [18, 'Alt', 'AltLeft'], meta: [91, 'Meta', 'MetaLeft'], cmd: [91, 'Meta', 'MetaLeft'], command: [91, 'Meta', 'MetaLeft'],
      space: [32, ' ', 'Space'], spacebar: [32, ' ', 'Space']
    };
    if (map[lower]) return { key: map[lower][1], code: map[lower][2], keyCode: map[lower][0], printable: map[lower][1].length === 1 };
    if (/^f([1-9]|1[0-2])$/.test(lower)) {
      var n = Number(lower.slice(1));
      return { key: 'F' + n, code: 'F' + n, keyCode: 111 + n, printable: false };
    }
    if (k.length === 1) {
      var upper = k.toUpperCase();
      var code = /[a-z]/i.test(k) ? 'Key' + upper : (/[0-9]/.test(k) ? 'Digit' + k : '');
      return { key: k, code: code, keyCode: k.charCodeAt(0), printable: true };
    }
    var fallback = k || 'Unidentified';
    return { key: fallback, code: fallback, keyCode: 0, printable: false };
  }
  function modifierFlags(modifiers) {
    var flags = { ctrlKey: false, metaKey: false, shiftKey: false, altKey: false };
    if (!modifiers) return flags;
    var list = Array.isArray(modifiers) ? modifiers : [modifiers];
    list.forEach(function (value) {
      var m = String(value).toLowerCase();
      if (m === 'control' || m === 'ctrl') flags.ctrlKey = true;
      else if (m === 'meta' || m === 'cmd' || m === 'command') flags.metaKey = true;
      else if (m === 'shift') flags.shiftKey = true;
      else if (m === 'alt' || m === 'option') flags.altKey = true;
    });
    return flags;
  }
  function fireKey(target, type, info, flags, repeat) {
    var win = (target.ownerDocument && target.ownerDocument.defaultView) || window;
    var init = {
      key: info.key, code: info.code, keyCode: info.keyCode, which: info.keyCode,
      bubbles: true, cancelable: true, composed: true, view: win, repeat: !!repeat, detail: 0,
      ctrlKey: !!flags.ctrlKey, metaKey: !!flags.metaKey, shiftKey: !!flags.shiftKey, altKey: !!flags.altKey
    };
    var event;
    try {
      event = new win.KeyboardEvent(type, init);
    } catch (error) {
      try { event = new win.Event(type, { bubbles: true, cancelable: true }); } catch (error2) { return null; }
    }
    try { target.dispatchEvent(event); } catch (error) { return null; }
    return event;
  }
  function applyKeyboardDefault(target, info, flags, keydownEvent) {
    if (keydownEvent && keydownEvent.defaultPrevented) return;
    if (flags.ctrlKey || flags.metaKey || flags.altKey) return;
    if (isEditable(target)) {
      if (info.printable && info.key.length === 1) {
        var ch = flags.shiftKey ? info.key : info.key;
        insertTextInto(target, ch);
      } else if (info.key === 'Backspace' || info.key === 'Delete') {
        var tag = tagOf(target);
        if (tag === 'input' || tag === 'textarea') {
          var start = typeof target.selectionStart === 'number' ? target.selectionStart : target.value.length;
          var end = typeof target.selectionEnd === 'number' ? target.selectionEnd : start;
          if (start === end) {
            if (info.key === 'Backspace' && start > 0) start -= 1;
            else if (info.key === 'Delete' && end < target.value.length) end += 1;
          }
          if (end > start) {
            var next = target.value.slice(0, start) + target.value.slice(end);
            setValue(target, next);
            try { target.setSelectionRange(start, start); } catch (error) {}
          }
        }
      }
    } else if (info.key === 'Enter' || info.key === ' ') {
      var interactive = null;
      try { interactive = target.closest ? target.closest('button,a[href],summary,[role="button"]') : null; } catch (error) {}
      if (interactive && interactive !== target) activateElement(interactive);
      else if (tagOf(target) === 'button' || tagOf(target) === 'a' || (target.getAttribute && target.getAttribute('role') === 'button')) activateElement(target);
    }
  }
  function pressKey(target, key, params) {
    var info = keyInfo(key);
    var flags = modifierFlags(params && params.modifiers);
    var repeat = params && params.repeat;
    var total = 1;
    if (typeof repeat === 'number' && repeat > 1) total = Math.min(Math.floor(repeat), 20);
    else if (repeat === true) total = 2;
    var keydownEvent = null;
    for (var i = 0; i < total; i++) {
      keydownEvent = fireKey(target, 'keydown', info, flags, i > 0);
      if (info.printable || info.key === 'Enter') fireKey(target, 'keypress', info, flags, i > 0);
      if (i === total - 1) applyKeyboardDefault(target, info, flags, keydownEvent);
      fireKey(target, 'keyup', info, flags, false);
    }
    return info;
  }

  // ---------------------------------------------------------------------------
  // Evaluate / readOnly sandbox
  // ---------------------------------------------------------------------------

  function readonlyError(name) {
    var error = new Error('readOnly evaluation blocks ' + name);
    error.__anvilCode = 'readonly_violation';
    return error;
  }
  var READONLY_PATTERNS = [
    /\bfetch\s*\(/,
    /\bXMLHttpRequest\b/,
    /\bWebSocket\b/,
    /\bEventSource\b/,
    /\bsendBeacon\b/,
    /\bwindow\s*\.\s*open\b/,
    /\b(self|top|parent|globalThis)\s*\.\s*open\b/,
    /\blocation\s*=(?!=)/,
    /\blocation\s*\.\s*href\s*=(?!=)/,
    /\blocation\s*\.\s*(assign|replace|reload)\s*\(/,
    /\bhistory\s*\.\s*(pushState|replaceState|back|forward|go)\b/,
    /\bdocument\s*\.\s*cookie\s*=/,
    /\bimportScripts\b/,
    /\beval\s*\(/,
    /\bnew\s+Function\b/,
    /\bFunction\s*\(/,
    /\bserviceWorker\b/,
    /\bindexedDB\b/,
    /\bcaches\s*\./
  ];
  function checkReadonlySource(source) {
    for (var i = 0; i < READONLY_PATTERNS.length; i++) {
      if (READONLY_PATTERNS[i].test(source)) {
        fail('readonly_violation', 'readOnly evaluation rejects network/navigation/dangerous API (' + READONLY_PATTERNS[i].source + ')');
      }
    }
  }
  function makeReadonlyShims() {
    function blocked(name) {
      return function () { throw readonlyError(name); };
    }
    function BlockedCtor(name) {
      return function () { throw readonlyError(name); };
    }
    var realLocation = location;
    var locationProxy = new Proxy({}, {
      get: function (_target, prop) {
        if (prop === 'assign' || prop === 'replace' || prop === 'reload') {
          return blocked('location.' + String(prop));
        }
        var value = realLocation[prop];
        if (typeof value === 'function') return value.bind(realLocation);
        return value;
      },
      set: function (_target, prop) {
        throw readonlyError('location.' + String(prop) + ' assignment');
      }
    });
    var realHistory = history;
    var historyProxy = new Proxy({}, {
      get: function (_target, prop) {
        if (prop === 'pushState' || prop === 'replaceState' || prop === 'back' || prop === 'forward' || prop === 'go') {
          return blocked('history.' + String(prop));
        }
        var value = realHistory[prop];
        if (typeof value === 'function') return value.bind(realHistory);
        return value;
      },
      set: function (_target, prop, value) {
        realHistory[prop] = value;
        return true;
      }
    });
    var realNavigator = navigator;
    var navigatorProxy = new Proxy({}, {
      get: function (_target, prop) {
        if (prop === 'sendBeacon' || prop === 'serviceWorker') return blocked('navigator.' + String(prop));
        if (prop === 'clipboard') {
          return { writeText: blocked('navigator.clipboard.writeText'), write: blocked('navigator.clipboard.write'), readText: blocked('navigator.clipboard.readText') };
        }
        var value = realNavigator[prop];
        if (typeof value === 'function') return value.bind(realNavigator);
        return value;
      }
    });
    var realDocument = document;
    var documentProxy = new Proxy({}, {
      get: function (_target, prop) {
        if (prop === 'location') return locationProxy;
        if (prop === 'cookie') return '';
        var value = realDocument[prop];
        if (typeof value === 'function') return value.bind(realDocument);
        return value;
      },
      set: function (_target, prop, value) {
        if (prop === 'location' || prop === 'cookie') throw readonlyError('document.' + String(prop) + ' assignment');
        realDocument[prop] = value;
        return true;
      }
    });
    var realWindow = window;
    var windowProxy = new Proxy({}, {
      get: function (_target, prop) {
        if (prop === 'fetch') return blocked('fetch');
        if (prop === 'XMLHttpRequest') return BlockedCtor('XMLHttpRequest');
        if (prop === 'WebSocket') return BlockedCtor('WebSocket');
        if (prop === 'EventSource') return BlockedCtor('EventSource');
        if (prop === 'open') return blocked('window.open');
        if (prop === 'eval' || prop === 'Function') return blocked('window.' + String(prop));
        if (prop === 'location') return locationProxy;
        if (prop === 'history') return historyProxy;
        if (prop === 'navigator') return navigatorProxy;
        if (prop === 'document') return documentProxy;
        if (prop === 'window' || prop === 'self' || prop === 'globalThis') return windowProxy;
        var value = realWindow[prop];
        if (typeof value === 'function') return value.bind(realWindow);
        return value;
      },
      set: function (_target, prop, value) {
        if (prop === 'location') throw readonlyError('window.location assignment');
        realWindow[prop] = value;
        return true;
      }
    });
    return {
      names: ['fetch', 'XMLHttpRequest', 'WebSocket', 'EventSource', 'window', 'self', 'globalThis', 'location', 'history', 'navigator', 'document'],
      values: [blocked('fetch'), BlockedCtor('XMLHttpRequest'), BlockedCtor('WebSocket'), BlockedCtor('EventSource'), windowProxy, windowProxy, windowProxy, locationProxy, historyProxy, navigatorProxy, documentProxy]
    };
  }
  function mapEvaluationError(error) {
    if (error instanceof ToolError) return error;
    if (error && error.__anvilCode) return new ToolError(error.__anvilCode, error.message || String(error));
    if (error && error.name === 'SyntaxError') return new ToolError('expression_error', 'syntax error: ' + error.message);
    return new ToolError('expression_error', String((error && error.message) || error));
  }
  function serializeValue(value, depth, seen) {
    depth = depth || 0; seen = seen || [];
    if (value === null) return null;
    var t = typeof value;
    if (t === 'string') return value.length > 100000 ? value.slice(0, 100000) : value;
    if (t === 'number') return isFinite(value) ? value : null;
    if (t === 'boolean') return value;
    if (t === 'undefined') return null;
    if (t === 'bigint') return String(value);
    if (t === 'function') fail('not_serializable', 'function values cannot be returned as JSON');
    if (t === 'symbol') fail('not_serializable', 'symbol values cannot be returned as JSON');
    if (depth > 8) fail('not_serializable', 'value is nested too deeply to serialize');
    if (value === window) fail('not_serializable', 'window cannot be returned as JSON');
    if (typeof value.nodeType === 'number' && typeof value.nodeName === 'string') {
      fail('not_serializable', 'DOM nodes cannot be returned as JSON');
    }
    if (value && value.window === value) fail('not_serializable', 'window cannot be returned as JSON');
    if (seen.indexOf(value) !== -1) fail('not_serializable', 'value contains a circular reference');
    var tag = Object.prototype.toString.call(value);
    if (tag === '[object Date]') {
      var time = value.getTime();
      return isNaN(time) ? null : value.toISOString();
    }
    if (tag === '[object RegExp]') return String(value);
    if (tag === '[object Error]') return { name: value.name, message: value.message };
    seen.push(value);
    try {
      if (Array.isArray(value)) {
        if (value.length > 5000) fail('result_too_large', 'array is too large to serialize');
        var arr = [];
        for (var i = 0; i < value.length; i++) arr.push(serializeValue(value[i], depth + 1, seen));
        return arr;
      }
      if (typeof Map !== 'undefined' && value instanceof Map) {
        if (value.size > 1000) fail('result_too_large', 'Map is too large to serialize');
        var entries = [];
        value.forEach(function (v, k) { entries.push([serializeValue(k, depth + 1, seen), serializeValue(v, depth + 1, seen)]); });
        return entries;
      }
      if (typeof Set !== 'undefined' && value instanceof Set) {
        if (value.size > 1000) fail('result_too_large', 'Set is too large to serialize');
        var vals = [];
        value.forEach(function (v) { vals.push(serializeValue(v, depth + 1, seen)); });
        return vals;
      }
      var proto = Object.getPrototypeOf(value);
      if (proto !== Object.prototype && proto !== null) {
        var ctorName = value.constructor && value.constructor.name ? value.constructor.name : 'object';
        if (ctorName !== 'Object') fail('not_serializable', 'non-plain object (' + ctorName + ') cannot be returned as JSON');
      }
      var keys = Object.keys(value);
      if (keys.length > 1000) fail('result_too_large', 'object has too many keys to serialize');
      var out = {};
      for (var k = 0; k < keys.length; k++) {
        var key = keys[k];
        var propValue;
        try { propValue = value[key]; } catch (error) { fail('not_serializable', 'property ' + key + ' could not be read'); }
        out[key] = serializeValue(propValue, depth + 1, seen);
      }
      return out;
    } finally {
      seen.pop();
    }
  }
  function serializeResult(value) {
    var encoded = serializeValue(value, 0, []);
    var text;
    try { text = JSON.stringify(encoded); } catch (error) { fail('not_serializable', 'value is not JSON serializable'); }
    if (text == null) fail('not_serializable', 'value is not JSON serializable');
    if (text.length > 262144) fail('result_too_large', 'serialized result exceeds 256 KiB limit');
    return JSON.parse(text);
  }
  function buildEvaluation(params) {
    var readOnly = !!params.readOnly;
    var hasBody = params.functionBody != null;
    var hasExpr = params.expression != null;
    if (!hasBody && !hasExpr) fail('param_error', 'evaluate requires expression or functionBody');
    var source = String(hasBody ? params.functionBody : params.expression);
    if (readOnly) checkReadonlySource(source);
    var args = params.args == null ? null : params.args;
    var fn;
    var shim = null;
    var paramNames = ['args'];
    var callArgs = [args];
    if (readOnly) {
      shim = makeReadonlyShims();
      paramNames = paramNames.concat(shim.names);
      callArgs = callArgs.concat(shim.values);
    }
    try {
      if (hasBody) {
        fn = Function.apply(null, paramNames.concat([source]));
      } else {
        fn = Function.apply(null, paramNames.concat(['return (' + source + ');']));
      }
    } catch (error) {
      throw mapEvaluationError(error);
    }
    var result;
    try {
      result = fn.apply(null, callArgs);
    } catch (error) {
      throw mapEvaluationError(error);
    }
    var awaitPromise = params.awaitPromise !== false;
    if (result && typeof result.then === 'function') {
      if (!awaitPromise) fail('not_serializable', 'evaluation returned a Promise; set awaitPromise:true to await it');
      return Promise.resolve(result).then(function (value) {
        try { return serializeResult(value); } catch (error) { throw mapEvaluationError(error); }
      }, function (error) {
        throw mapEvaluationError(error);
      });
    }
    return serializeResult(result);
  }

  // ---------------------------------------------------------------------------
  // Snapshot overlay for screenshot snapshotImage:true
  // ---------------------------------------------------------------------------

  function overlaySnapshot() {
    clearOverlay();
    if (refMap.size === 0) buildSnapshot(80, false);
    var overlay = document.createElement('div');
    overlay.id = '__anvil_snapshot_overlay';
    overlay.setAttribute('data-anvil-ui', '1');
    overlay.style.cssText = 'all:initial;position:absolute;left:0;top:0;width:0;height:0;z-index:2147483645;pointer-events:none';
    var count = 0;
    refMap.forEach(function (entry, ref) {
      if (!entry || !entry.el || !entry.el.isConnected) return;
      var rect = topRect(entry);
      if (rect.w < 1 || rect.h < 1) return;
      var box = document.createElement('div');
      box.setAttribute('data-anvil-ref', ref);
      box.style.cssText = 'all:initial;position:absolute;box-sizing:border-box;pointer-events:none;border:2px solid rgba(59,110,245,.95);background:rgba(59,110,245,.06);left:' +
        round2(rect.x + window.scrollX) + 'px;top:' + round2(rect.y + window.scrollY) + 'px;width:' + round2(rect.w) + 'px;height:' + round2(rect.h) + 'px';
      var label = document.createElement('div');
      label.textContent = ref;
      label.style.cssText = 'all:initial;position:absolute;left:-2px;top:-18px;padding:1px 5px;border-radius:4px;background:#3b6ef5;color:#fff;font:11px/16px system-ui,-apple-system,"Segoe UI",sans-serif;white-space:nowrap;pointer-events:none';
      box.appendChild(label);
      overlay.appendChild(box);
      count += 1;
    });
    (document.body || document.documentElement).appendChild(overlay);
    return { count: count, refs: refMap.size };
  }
  function clearOverlay() {
    var nodes = document.querySelectorAll('[data-anvil-ui="snapshot"], #__anvil_snapshot_overlay');
    for (var i = 0; i < nodes.length; i++) {
      try { nodes[i].remove(); } catch (error) {}
    }
    if (document.body) {
      var all = document.body.querySelectorAll('#__anvil_snapshot_overlay');
      for (var j = 0; j < all.length; j++) { try { all[j].remove(); } catch (error) {} }
    }
    return true;
  }

  // ---------------------------------------------------------------------------
  // Wait probes
  // ---------------------------------------------------------------------------

  function probeWait(params) {
    var state = String(params.state || 'visible').toLowerCase();
    if (['visible', 'hidden', 'attached', 'detached'].indexOf(state) === -1) {
      fail('param_error', 'state must be visible, hidden, attached or detached');
    }
    var entries = null;
    function collect() {
      if (!entries) entries = collectElements().entries;
      return entries;
    }
    function matchesFor(selector) {
      var all = collect();
      var out = [];
      for (var i = 0; i < all.length; i++) {
        var m = false;
        try { m = all[i].el.matches(selector); } catch (error) { fail('param_error', 'invalid selector: ' + String(selector)); }
        if (m) out.push(all[i]);
      }
      return out;
    }
    function stateCheck(foundList) {
      if (state === 'attached') return foundList.length > 0;
      if (state === 'detached') return foundList.length === 0;
      if (state === 'visible') return foundList.some(function (entry) { return isVisibleElement(entry.el); });
      if (state === 'hidden') return !foundList.some(function (entry) { return isVisibleElement(entry.el); });
      return false;
    }
    var matched = true;
    var detail = { state: state, url: location.href, title: document.title };
    if (params.selector != null && params.selector !== '') {
      var found = matchesFor(String(params.selector));
      if (!stateCheck(found)) matched = false;
      detail.count = found.length;
      detail.visible = found.some(function (entry) { return isVisibleElement(entry.el); });
    }
    if (params.text != null && params.text !== '') {
      var wanted = String(params.text);
      var all = collect();
      var textEntries = all.filter(function (entry) {
        var el = entry.el;
        var text = '';
        try { text = String((el.innerText || el.textContent || '')).replace(/\s+/g, ' ').trim(); } catch (error) { text = ''; }
        return text.indexOf(wanted) !== -1;
      });
      if (!stateCheck(textEntries)) matched = false;
      detail.textMatches = textEntries.length;
    }
    if (params.condition != null && params.condition !== '') {
      var conditionValue;
      try {
        conditionValue = buildEvaluation({ expression: String(params.condition), args: params.args, readOnly: true, awaitPromise: true });
      } catch (error) {
        throw mapEvaluationError(error);
      }
      if (conditionValue && typeof conditionValue.then === 'function') {
        return conditionValue.then(function (v) {
          detail.condition = !!v;
          if (!v) matched = false;
          detail.matched = matched;
          return detail;
        });
      }
      detail.condition = !!conditionValue;
      if (!conditionValue) matched = false;
    }
    detail.matched = matched;
    return detail;
  }

  // ---------------------------------------------------------------------------
  // Scroll helpers / overlay
  // ---------------------------------------------------------------------------

  function scrollToPoint(params) {
    var x = Number(params.x || 0);
    var y = Number(params.y || 0);
    window.scrollTo(x, y);
    return raf().then(function () {
      return { scrollX: window.scrollX, scrollY: window.scrollY, innerWidth: window.innerWidth, innerHeight: window.innerHeight };
    });
  }
  function scrollToElement(params) {
    var entry = resolveTarget(params);
    try { entry.el.scrollIntoView({ block: 'center', inline: 'center' }); } catch (error) {}
    return raf().then(function () {
      var rect = topRect(entry);
      return { x: round2(rect.x), y: round2(rect.y), w: round2(rect.w), h: round2(rect.h), scrollX: window.scrollX, scrollY: window.scrollY };
    });
  }

  // ---------------------------------------------------------------------------
  // Post state and run loop
  // ---------------------------------------------------------------------------

  function focusedInfo() {
    var active = deepActive(document);
    var el = active.el;
    if (!el || el === document.body || el === document.documentElement) return null;
    return {
      tag: tagOf(el),
      ref: elementRefs.get(el) || null,
      name: clip(ariaName(el), 60),
      role: roleOf(el)
    };
  }
  function buildPostState() {
    var body = document.body;
    var summary = '';
    try { summary = collectVisibleText(body, 400); } catch (error) { summary = ''; }
    return {
      url: location.href,
      title: document.title,
      focused: focusedInfo(),
      textSummary: summary,
      refs: refMap.size,
      documentId: documentId,
      snapshotId: String(snapshotSeq)
    };
  }
  function errorPayload(error) {
    if (!(error instanceof ToolError)) {
      error = new ToolError('page_error', String((error && error.message) || error));
    }
    var payload = {
      code: error.code,
      message: error.message,
      disposition: {
        delivered: error.delivered || 'not_delivered',
        retry: error.retry || (error.delivered === 'maybe_delivered' ? 'unsafe' : 'safe')
      }
    };
    return { error: payload };
  }
  function replyError(id, error) {
    var out = { id: id, ok: false };
    var payload = errorPayload(error);
    out.error = payload.error;
    out.value = payload.error.message;
    try { out.post_state = buildPostState(); } catch (e) {}
    post(out);
  }
  function replySuccess(id, value) {
    var out = { id: id, ok: true, value: value == null ? null : value };
    try { out.post_state = buildPostState(); } catch (error) {}
    post(out);
  }

  // ---------------------------------------------------------------------------
  // Byte/base64 helpers for uploads, downloads and drop events
  // ---------------------------------------------------------------------------
  var MAX_TRANSFER_BYTES = 25 * 1024 * 1024;
  function base64ToBytes(data) {
    var binary = atob(String(data == null ? '' : data));
    var bytes = new Uint8Array(binary.length);
    for (var i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    return bytes;
  }
  function bytesToBase64(bytes) {
    var out = '';
    for (var i = 0; i < bytes.length; i += 0x8000) {
      var chunk = bytes.subarray(i, Math.min(i + 0x8000, bytes.length));
      var binary = '';
      for (var j = 0; j < chunk.length; j++) binary += String.fromCharCode(chunk[j]);
      out += btoa(binary);
    }
    return out;
  }
  function safePageFilename(name) {
    var raw = String(name == null ? '' : name);
    var parts = raw.split(/[\/\\]+/).filter(Boolean);
    var base = parts.length ? parts[parts.length - 1] : '';
    base = base.replace(/[\u0000-\u001f<>:"|?*]/g, '_').trim().replace(/^[. ]+|[. ]+$/g, '');
    if (!base) base = 'download';
    return base.slice(0, 180);
  }
  function filenameFromUrl(raw) {
    var url = String(raw == null ? '' : raw);
    if (url.indexOf('data:') === 0) {
      var header = url.slice(5).split(',')[0] || '';
      var mime = header.split(';')[0] || '';
      var ext = mime === 'text/plain' ? '.txt' : mime === 'text/html' ? '.html' : mime === 'application/json' ? '.json' : mime === 'image/png' ? '.png' : mime === 'image/jpeg' ? '.jpg' : '';
      return 'download' + ext;
    }
    if (url.indexOf('blob:') === 0) return 'download';
    try {
      var parsed = new URL(url, location.href);
      var last = parsed.pathname.split('/').filter(Boolean).pop() || '';
      try { last = decodeURIComponent(last); } catch (error) {}
      return safePageFilename(last || 'download');
    } catch (error) {
      return 'download';
    }
  }
  function parseContentDisposition(value) {
    if (!value) return '';
    var star = /filename\*\s*=\s*(?:UTF-8''|utf-8'')?([^;]+)/i.exec(String(value));
    if (star) {
      try { return safePageFilename(decodeURIComponent(star[1].trim().replace(/^"|"$/g, ''))); } catch (error) {}
    }
    var plain = /filename\s*=\s*"([^"]*)"|filename\s*=\s*([^;]+)/i.exec(String(value));
    if (plain) return safePageFilename((plain[1] || plain[2] || '').trim());
    return '';
  }
  function fetchDownloadBytes(href) {
    var url = String(href == null ? '' : href);
    if (!url) fail('param_error', 'download requires a URL or an element with href');
    if (url.indexOf('data:') === 0) {
      var comma = url.indexOf(',');
      if (comma < 0) fail('param_error', 'malformed data URL');
      var header = url.slice(5, comma);
      var payload = url.slice(comma + 1);
      var mime = header.split(';')[0] || 'application/octet-stream';
      var isBase64 = /;base64/i.test(header);
      var bytes;
      if (isBase64) {
        try { bytes = base64ToBytes(decodeURIComponent(payload)); }
        catch (error) { bytes = base64ToBytes(payload); }
      } else {
        try { bytes = new TextEncoder().encode(decodeURIComponent(payload)); }
        catch (error) { bytes = new TextEncoder().encode(payload); }
      }
      if (bytes.length > MAX_TRANSFER_BYTES) fail('download_too_large', 'download exceeds the 25 MiB limit');
      return Promise.resolve({
        bytes: bytes,
        mime: mime,
        url: url.length > 2048 ? url.slice(0, 2048) : url,
        headerFilename: ''
      });
    }
    return fetch(url, { credentials: 'include', cache: 'no-store' }).then(function (response) {
      if (!response.ok) {
        fail('download_fetch_failed', 'download fetch failed with HTTP ' + response.status);
      }
      var length = Number(response.headers.get('content-length') || 0);
      if (length > MAX_TRANSFER_BYTES) fail('download_too_large', 'download exceeds the 25 MiB limit');
      var mime = response.headers.get('content-type') || '';
      var headerFilename = parseContentDisposition(response.headers.get('content-disposition'));
      var finalUrl = response.url || url;
      return response.arrayBuffer().then(function (buffer) {
        if (buffer.byteLength > MAX_TRANSFER_BYTES) fail('download_too_large', 'download exceeds the 25 MiB limit');
        return {
          bytes: new Uint8Array(buffer),
          mime: mime,
          url: finalUrl.length > 2048 ? finalUrl.slice(0, 2048) : finalUrl,
          headerFilename: headerFilename
        };
      });
    }, function (error) {
      fail('download_fetch_failed', 'could not fetch download URL: ' + String((error && error.message) || error));
    });
  }
  var downloadTransferSeq = 0;
  function nextDownloadTransferId() {
    downloadTransferSeq += 1;
    return 'dl-' + Date.now() + '-' + downloadTransferSeq;
  }
  function postDownloadError(href, filename, error, transferId) {
    var code = error && error.code ? error.code : 'download_failed';
    var message = String((error && error.message) || error || 'download failed');
    post({
      type: 'download',
      ok: false,
      source: 'click',
      transferId: transferId || nextDownloadTransferId(),
      filename: safePageFilename(filename || filenameFromUrl(href)),
      url: String(href || '').slice(0, 2048),
      code: code,
      message: message
    });
  }
  function stagedFilesToTransfer(params, win) {
    if (!Array.isArray(params.files) || !params.files.length) {
      fail('param_error', 'files must be a non-empty staged files array');
    }
    var dt;
    try { dt = new win.DataTransfer(); }
    catch (error) { fail('unsupported_platform', 'DataTransfer is unavailable in this page: ' + String((error && error.message) || error)); }
    var names = [];
    var total = 0;
    for (var i = 0; i < params.files.length; i++) {
      var entry = params.files[i] || {};
      if (typeof entry.data !== 'string') fail('param_error', 'staged file is missing base64 data');
      var bytes = base64ToBytes(entry.data);
      var name = safePageFilename(entry.name || 'file');
      var file;
      var init = { type: String(entry.mime || ''), lastModified: Date.now() };
      try { file = new win.File([bytes], name, init); }
      catch (error) {
        try { file = new File([bytes], name, init); }
        catch (error2) { fail('param_error', 'could not construct File for upload: ' + String((error2 && error2.message) || error2)); }
      }
      dt.items.add(file);
      names.push(file.name);
      total += bytes.length;
    }
    return { transfer: dt, names: names, total: total };
  }
  function dispatchDropFiles(entry, params) {
    var win = entry.win || window;
    var built = stagedFilesToTransfer(params, win);
    var dt = built.transfer;
    var local = localCenter(entry);
    function dragEvent(type) {
      try {
        return new win.DragEvent(type, {
          bubbles: true, cancelable: true, composed: true,
          dataTransfer: dt, clientX: local.x, clientY: local.y
        });
      } catch (error) {
        var event;
        try { event = new win.Event(type, { bubbles: true, cancelable: true, composed: true }); }
        catch (error2) {
          event = document.createEvent('Event');
          event.initEvent(type, true, true);
        }
        try { Object.defineProperty(event, 'dataTransfer', { value: dt }); } catch (error3) {}
        try { Object.defineProperty(event, 'clientX', { value: local.x }); } catch (error4) {}
        try { Object.defineProperty(event, 'clientY', { value: local.y }); } catch (error5) {}
        return event;
      }
    }
    entry.el.dispatchEvent(dragEvent('dragenter'));
    entry.el.dispatchEvent(dragEvent('dragover'));
    entry.el.dispatchEvent(dragEvent('drop'));
    return {
      target: describe(entry.el),
      files: built.names,
      count: built.names.length,
      bytes: built.total,
      x: round2(local.x),
      y: round2(local.y)
    };
  }

  function handle(method, params) {
    params = params || {};
    if (method === 'pointerMode') {
      return applyPointerMode(params.enabled === true);
    }
    if (method === 'handOff') {
      if (params.resume === true || String(params.resume || '').toLowerCase() === 'true') {
        var previousReason = clearHandoff();
        return {
          handedOff: false,
          active: false,
          resumed: true,
          reason: previousReason,
          url: location.href,
          title: document.title
        };
      }
      var appliedReason = showHandoff(params.reason);
      return {
        handedOff: true,
        active: true,
        resumed: false,
        reason: appliedReason,
        url: location.href,
        title: document.title
      };
    }
    if (method === 'focusTarget') {
      var focusEntry = resolveTarget(params);
      try { focusEntry.el.scrollIntoView({ block: 'center', inline: 'center' }); } catch (error) {}
      focusIfPossible(focusEntry.el);
      return { focused: describe(focusEntry.el), target: describe(focusEntry.el) };
    }
    if (method === 'menu') {
      var mx = Number(params.x || 120), my = Number(params.y || 120);
      if (params.selector) {
        var anchor = resolveTarget(params, true);
        if (anchor) {
          var rect = topRect(anchor);
          mx = rect.x + rect.w / 2; my = rect.y + rect.h / 2;
        }
      }
      openContext({
        clientX: mx, clientY: my,
        target: document.elementFromPoint(mx, my),
        preventDefault: function () {},
        stopPropagation: function () {}
      });
      return { items: document.querySelectorAll('#__anvil_context [role="menuitem"]').length };
    }
    if (method === 'text') {
      if (params.selector) {
        var textTarget = resolveTarget({ selector: params.selector }, true);
        if (!textTarget) fail('target_not_found', 'text selector did not match any element');
        return collectVisibleText(textTarget.el, 30000);
      }
      return collectVisibleText(document.body, 30000);
    }
    if (method === 'title') return document.title;
    if (method === 'url') return location.href;
    if (method === 'html') {
      if (params.selector) {
        var found = resolveTarget(params, true);
        return found ? found.el.outerHTML.slice(0, 60000) : '';
      }
      if (params.ref != null) {
        var byRef = resolveTarget(params, true);
        return byRef ? byRef.el.outerHTML.slice(0, 60000) : '';
      }
      return document.documentElement ? document.documentElement.outerHTML.slice(0, 60000) : '';
    }
    if (method === 'metrics') {
      var docEl = document.documentElement;
      var bodyEl = document.body;
      var dpr = window.devicePixelRatio || 1;
      return {
        url: location.href,
        title: document.title,
        width: window.innerWidth,
        height: window.innerHeight,
        viewportWidth: window.innerWidth,
        viewportHeight: window.innerHeight,
        scrollX: Math.round(window.scrollX),
        scrollY: Math.round(window.scrollY),
        dpr: dpr,
        devicePixelRatio: dpr,
        contentWidth: Math.max(docEl ? docEl.scrollWidth : 0, bodyEl ? bodyEl.scrollWidth : 0, window.innerWidth),
        contentHeight: Math.max(docEl ? docEl.scrollHeight : 0, bodyEl ? bodyEl.scrollHeight : 0, window.innerHeight)
      };
    }
    if (method === 'snapshot') {
      return buildSnapshot(params.limit || 80, !!params.includeBounds);
    }
    if (method === 'boundingBox') {
      var bTarget = resolveTarget(params);
      var bRect = topRect(bTarget);
      return { x: round2(bRect.x), y: round2(bRect.y), w: round2(bRect.w), h: round2(bRect.h), width: round2(bRect.w), height: round2(bRect.h) };
    }
    if (method === 'click') {
      var clicked;
      var hasPoint = typeof params.x === 'number' && typeof params.y === 'number';
      if (hasPoint) {
        var p = pointInfo(Number(params.x), Number(params.y));
        if (!p.el) fail('target_not_found', 'no element at ' + params.x + ',' + params.y);
        clicked = { el: p.el, doc: p.doc, win: p.win, frames: p.frames, path: 'top', shadow: false };
      } else {
        clicked = resolveTarget(params);
      }
      var clickGuard = guardFrom(params);
      if (clickGuard) {
        // Dedicated path: bind to the observed document/snapshot, wait boundedly
        // for interactability and a stable position, re-validate, then execute
        // without the fixed 180 ms hint sleep. Feedback stays visible.
        checkGuardedTarget(clicked, clickGuard);
        try { clicked.el.scrollIntoView({ block: 'center', inline: 'center' }); } catch (error) {}
        var clickTop = topRect(clicked);
        showAction(clickTop.x + clickTop.w / 2, clickTop.y + clickTop.h / 2, '点击「' + shortOf(clicked.el) + '」', { ripple: true });
        return waitGuardedReady(clicked, clickGuard).then(function () {
          revalidateGuardedTarget(clicked, clickGuard);
          var clickCenter = localCenter(clicked);
          return dispatchClickSequence(clicked, clickCenter.x, clickCenter.y, { detail: 1 }).then(function () {
            return describe(clicked.el);
          });
        });
      }
      try { clicked.el.scrollIntoView({ block: 'center', inline: 'center' }); } catch (error) {}
      var center = localCenter(clicked);
      var top = topRect(clicked);
      var topX = top.x + top.w / 2, topY = top.y + top.h / 2;
      showAction(topX, topY, '点击「' + shortOf(clicked.el) + '」', { ripple: true });
      return sleep(180).then(function () {
        return dispatchClickSequence(clicked, center.x, center.y, { detail: 1 }).then(function () {
          return describe(clicked.el);
        });
      });
    }
    if (method === 'fill') {
      var field = resolveTarget(params);
      var selecting = tagOf(field.el) === 'select';
      if (!isEditable(field.el) && !isSelectable(field.el)) {
        fail('not_editable', 'target ' + describe(field.el) + ' is not an editable field');
      }
      var fillGuard = guardFrom(params);
      var text = params.value == null ? '' : String(params.value);
      var fillLabel = isPasswordField(field.el) ? '输入密码' : '输入「' + clip(text, 20) + '」';
      if (fillGuard) {
        checkGuardedTarget(field, fillGuard);
        var guardedFieldBox = topRect(field);
        showAction(guardedFieldBox.x + guardedFieldBox.w / 2, guardedFieldBox.y + guardedFieldBox.h / 2, fillLabel);
        return waitGuardedReady(field, fillGuard).then(function () {
          revalidateGuardedTarget(field, fillGuard);
          if (!isEditable(field.el) && !isSelectable(field.el)) {
            fail('not_editable', 'target ' + describe(field.el) + ' is not an editable field');
          }
          try { field.el.focus({ preventScroll: true }); } catch (error) {}
          if (selecting) selectOptionOrFail(field.el, text); else setValue(field.el, text);
          return describe(field.el);
        });
      }
      try { field.el.focus({ preventScroll: true }); } catch (error) {}
      var fieldBox = topRect(field);
      showAction(fieldBox.x + fieldBox.w / 2, fieldBox.y + fieldBox.h / 2, fillLabel);
      return sleep(120).then(function () {
        if (selecting) selectOptionOrFail(field.el, text); else setValue(field.el, text);
        return describe(field.el);
      });
    }
    if (method === 'press') {
      var key = String(params.key == null ? 'Enter' : params.key);
      var target = activeTargetFor(params);
      var keyBox = topRect(target);
      showAction(keyBox.x + keyBox.w / 2, keyBox.y + keyBox.h / 2, '按下 ' + key, { ripple: true });
      var pressGuard = guardFrom(params);
      if (pressGuard) {
        checkGuardedTarget(target, pressGuard);
        return waitGuardedReady(target, pressGuard).then(function () {
          revalidateGuardedTarget(target, pressGuard);
          focusIfPossible(target.el);
          pressKey(target.el, key, params);
          return key;
        });
      }
      return sleep(90).then(function () {
        focusIfPossible(target.el);
        pressKey(target.el, key, params);
        return key;
      });
    }
    if (method === 'keyDown') {
      var kdKey = String(params.key == null ? '' : params.key);
      if (!kdKey) fail('param_error', 'keyDown requires key');
      var kdTarget = activeTargetFor(params);
      focusIfPossible(kdTarget.el);
      fireKey(kdTarget.el, 'keydown', keyInfo(kdKey), modifierFlags(params.modifiers), !!params.repeat);
      return kdKey;
    }
    if (method === 'keyUp') {
      var kuKey = String(params.key == null ? '' : params.key);
      if (!kuKey) fail('param_error', 'keyUp requires key');
      var kuTarget = activeTargetFor(params);
      focusIfPossible(kuTarget.el);
      fireKey(kuTarget.el, 'keyup', keyInfo(kuKey), modifierFlags(params.modifiers), !!params.repeat);
      return kuKey;
    }
    if (method === 'mouseMove') {
      var mmX = Number(params.x), mmY = Number(params.y);
      if (!isFinite(mmX) || !isFinite(mmY)) fail('param_error', 'mouseMove requires numeric x and y');
      var mmSteps = Math.max(1, Math.min(Number(params.steps) || 1, 200));
      var mmDuration = Math.max(0, Number(params.durationMs) || 0);
      var mmStartX = cursor.x, mmStartY = cursor.y;
      var stepDelay = mmDuration > 0 ? mmDuration / mmSteps : 0;
      var chain = Promise.resolve();
      for (var mi = 1; mi <= mmSteps; mi++) {
        (function (i) {
          var t = i / mmSteps;
          var nx = mmStartX + (mmX - mmStartX) * t;
          var ny = mmStartY + (mmY - mmStartY) * t;
          chain = chain.then(function () {
            return stepDelay > 0 ? sleep(stepDelay) : Promise.resolve();
          }).then(function () {
            moveToPoint(nx, ny, cursor.buttons, 0);
          });
        })(mi);
      }
      return chain.then(function () { return { x: mmX, y: mmY, steps: mmSteps }; });
    }
    if (method === 'mouseDown') {
      var mdX = Number(params.x), mdY = Number(params.y);
      if (!isFinite(mdX) || !isFinite(mdY)) fail('param_error', 'mouseDown requires numeric x and y');
      var mdButton = buttonNumber(params.button);
      var mdMask = buttonMask(params.button);
      var mdPoint = pointInfo(mdX, mdY);
      var mdTarget = mdPoint.el || mdPoint.doc.documentElement;
      firePointer(mdTarget, 'pointerdown', { x: mdPoint.x, y: mdPoint.y, button: mdButton, buttons: mdMask, pressure: 0.5, win: mdPoint.win });
      fireMouse(mdTarget, 'mousedown', { x: mdPoint.x, y: mdPoint.y, button: mdButton, buttons: mdMask });
      focusIfPossible(mdTarget);
      cursor.x = mdX; cursor.y = mdY; cursor.buttons = mdMask;
      return { x: mdX, y: mdY };
    }
    if (method === 'mouseUp') {
      var muX = Number(params.x), muY = Number(params.y);
      if (!isFinite(muX) || !isFinite(muY)) fail('param_error', 'mouseUp requires numeric x and y');
      var muButton = buttonNumber(params.button);
      var muPoint = pointInfo(muX, muY);
      var muTarget = muPoint.el || document.documentElement;
      firePointer(muTarget, 'pointerup', { x: muPoint.x, y: muPoint.y, button: muButton, buttons: 0, pressure: 0, win: muPoint.win });
      fireMouse(muTarget, 'mouseup', { x: muPoint.x, y: muPoint.y, button: muButton, buttons: 0 });
      cursor.x = muX; cursor.y = muY; cursor.buttons = 0;
      return { x: muX, y: muY };
    }
    if (method === 'drag') {
      var startEntry = null;
      if (params.ref != null || params.fromRef != null || params.selector != null || params.fromSelector != null || params.text != null) {
        var startParams = {
          ref: params.fromRef != null ? params.fromRef : params.ref,
          selector: params.fromSelector != null ? params.fromSelector : params.selector,
          text: params.fromText != null ? params.fromText : params.text
        };
        startEntry = resolveTarget(startParams);
      }
      var endEntry = null;
      if (params.toRef != null || params.toSelector != null) {
        endEntry = resolveTarget({ ref: params.toRef, selector: params.toSelector });
      }
      var from = startEntry
        ? (function () { var r = topRect(startEntry); return { x: r.x + r.w / 2, y: r.y + r.h / 2 }; })()
        : { x: Number(params.fromX), y: Number(params.fromY) };
      var to = endEntry
        ? (function () { var r = topRect(endEntry); return { x: r.x + r.w / 2, y: r.y + r.h / 2 }; })()
        : { x: Number(params.toX), y: Number(params.toY) };
      if (!isFinite(from.x) || !isFinite(from.y) || !isFinite(to.x) || !isFinite(to.y)) {
        fail('param_error', 'drag requires numeric fromX/fromY/toX/toY or a ref/selector start');
      }
      var steps = Math.max(1, Math.min(Number(params.steps) || 12, 200));
      var durationMs = Math.max(0, Number(params.durationMs) || 0);
      var holdMs = Math.max(0, Number(params.holdMs) || 0);
      var dragButton = params.button == null ? 'left' : params.button;
      var btn = buttonNumber(dragButton);
      var mask = buttonMask(dragButton);
      var jitter = params.jitter;
      var jitterAmp = 0;
      if (jitter === true) jitterAmp = 1.5;
      else if (typeof jitter === 'number' && isFinite(jitter)) jitterAmp = Math.abs(jitter);
      var startPoint = pointInfo(from.x, from.y);
      var downEl = (startEntry && startEntry.el) || startPoint.el || document.documentElement;
      var downPoint = startEntry ? localCenter(startEntry) : { x: startPoint.x, y: startPoint.y };
      var downWin = (downEl.ownerDocument && downEl.ownerDocument.defaultView) || window;
      var downFrames = startEntry ? startEntry.frames : startPoint.frames;
      function localForDown(x, y) {
        return downFrames && downFrames.length ? topToLocal(downFrames, x, y) : { x: x, y: y };
      }
      firePointer(downEl, 'pointerdown', { x: downPoint.x, y: downPoint.y, button: btn, buttons: mask, pressure: 0.5, win: downWin });
      fireMouse(downEl, 'mousedown', { x: downPoint.x, y: downPoint.y, button: btn, buttons: mask });
      focusIfPossible(downEl);
      cursor.x = from.x; cursor.y = from.y; cursor.buttons = mask;
      var dragStartTime = (typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now();
      var dragDuration = durationMs > 0 ? durationMs : steps * 12;
      var chain2 = holdMs > 0 ? sleep(holdMs) : Promise.resolve();
      var nowMs = function () { return (typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now(); };
      for (var di = 1; di <= steps; di++) {
        (function (i) {
          var t = i / steps;
          var jx = 0, jy = 0;
          if (jitterAmp > 0 && i < steps) {
            jx = ((Math.sin(i * 12.9898) * 43758.5453) % 1) * jitterAmp;
            jy = ((Math.sin((i + 7) * 78.233) * 12543.123) % 1) * jitterAmp;
          }
          var nx = from.x + (to.x - from.x) * t + jx;
          var ny = from.y + (to.y - from.y) * t + jy;
          chain2 = chain2.then(function () {
            var targetTime = dragStartTime + dragDuration * t;
            var wait = targetTime - nowMs();
            return wait > 0 ? sleep(wait) : Promise.resolve();
          }).then(function () {
            var p = pointInfo(nx, ny);
            moveHoverTo(p);
            var local = localForDown(nx, ny);
            var moveEl = p.el || downEl;
            var moveLocal = p.el ? { x: p.x, y: p.y } : local;
            firePointer(moveEl, 'pointermove', { x: moveLocal.x, y: moveLocal.y, button: 0, buttons: mask, win: p.el ? p.win : downWin });
            fireMouse(moveEl, 'mousemove', { x: moveLocal.x, y: moveLocal.y, button: 0, buttons: mask });
            if (moveEl !== downEl) {
              firePointer(downEl, 'pointermove', { x: local.x, y: local.y, button: 0, buttons: mask, win: downWin });
              fireMouse(downEl, 'mousemove', { x: local.x, y: local.y, button: 0, buttons: mask });
            }
            cursor.x = nx; cursor.y = ny; cursor.buttons = mask;
          });
        })(di);
      }
      return chain2.then(function () {
        var endPoint = pointInfo(to.x, to.y);
        var upEl = (endPoint.el && endPoint.win === downWin) ? endPoint.el : downEl;
        var local = localForDown(to.x, to.y);
        var upLocal = upEl === endPoint.el ? { x: endPoint.x, y: endPoint.y } : local;
        var upWin = upEl === endPoint.el ? endPoint.win : downWin;
        firePointer(upEl, 'pointerup', { x: upLocal.x, y: upLocal.y, button: btn, buttons: 0, pressure: 0, win: upWin });
        fireMouse(upEl, 'mouseup', { x: upLocal.x, y: upLocal.y, button: btn, buttons: 0 });
        if (upEl !== downEl) {
          firePointer(downEl, 'pointerup', { x: local.x, y: local.y, button: btn, buttons: 0, pressure: 0, win: downWin });
          fireMouse(downEl, 'mouseup', { x: local.x, y: local.y, button: btn, buttons: 0 });
        }
        cursor.x = to.x; cursor.y = to.y; cursor.buttons = 0;
        return { steps: steps, from: { x: from.x, y: from.y }, to: { x: to.x, y: to.y }, durationMs: dragDuration, holdMs: holdMs };
      });
    }
    if (method === 'hover') {
      var hoverPos = pointOrTarget(params);
      var hoverGuard = guardFrom(params);
      if (hoverGuard) {
        if (!hoverPos.entry) failGuarded('target_not_found', 'hover requires an observed target');
        checkGuardedTarget(hoverPos.entry, hoverGuard);
        return waitGuardedReady(hoverPos.entry, hoverGuard).then(function () {
          revalidateGuardedTarget(hoverPos.entry, hoverGuard);
          var currentHover = topRect(hoverPos.entry);
          moveHoverTo({ el: hoverPos.entry.el, x: currentHover.x + currentHover.w / 2, y: currentHover.y + currentHover.h / 2, win: hoverPos.win });
          moveToPoint(currentHover.x + currentHover.w / 2, currentHover.y + currentHover.h / 2, cursor.buttons, 0);
          return { x: currentHover.x + currentHover.w / 2, y: currentHover.y + currentHover.h / 2, target: describe(hoverPos.entry.el) };
        });
      }
      moveHoverTo({ el: hoverPos.entry ? hoverPos.entry.el : null, x: hoverPos.x, y: hoverPos.y, win: hoverPos.win });
      moveToPoint(hoverPos.topX, hoverPos.topY, cursor.buttons, 0);
      return { x: hoverPos.topX, y: hoverPos.topY, target: hoverPos.entry ? describe(hoverPos.entry.el) : null };
    }
    if (method === 'dblclick') {
      var dblPos = pointOrTarget(params);
      var dblEntry = dblPos.entry;
      if (!dblEntry) fail('target_not_found', 'dblclick requires a target');
      var dblGuard = guardFrom(params);
      if (dblGuard) {
        checkGuardedTarget(dblEntry, dblGuard);
        showAction(dblPos.topX, dblPos.topY, '双击「' + shortOf(dblEntry.el) + '」', { ripple: true });
        return waitGuardedReady(dblEntry, dblGuard).then(function () {
          revalidateGuardedTarget(dblEntry, dblGuard);
          return dispatchClickSequence(dblEntry, dblPos.x, dblPos.y, { detail: 1 }).then(function () {
            return sleep(45);
          }).then(function () {
            return dispatchClickSequence(dblEntry, dblPos.x, dblPos.y, { detail: 2, noClick: true });
          }).then(function () {
            fireMouse(dblEntry.el, 'dblclick', { x: dblPos.x, y: dblPos.y, detail: 2 });
            return { x: dblPos.topX, y: dblPos.topY, target: describe(dblEntry.el) };
          });
        });
      }
      showAction(dblPos.topX, dblPos.topY, '双击「' + shortOf(dblEntry.el) + '」', { ripple: true });
      return sleep(60).then(function () {
        return dispatchClickSequence(dblEntry, dblPos.x, dblPos.y, { detail: 1 }).then(function () {
          return sleep(45);
        }).then(function () {
          return dispatchClickSequence(dblEntry, dblPos.x, dblPos.y, { detail: 2, noClick: true });
        }).then(function () {
          fireMouse(dblEntry.el, 'dblclick', { x: dblPos.x, y: dblPos.y, detail: 2 });
          return { x: dblPos.topX, y: dblPos.topY, target: describe(dblEntry.el) };
        });
      });
    }
    if (method === 'longPress') {
      var lpPos = pointOrTarget(params);
      var lpEntry = lpPos.entry;
      if (!lpEntry) fail('target_not_found', 'longPress requires a target');
      var lpMs = Math.max(50, Math.min(Number(params.durationMs) || 600, 10000));
      showAction(lpPos.topX, lpPos.topY, '长按「' + shortOf(lpEntry.el) + '」', { ripple: true });
      return dispatchClickSequence(lpEntry, lpPos.x, lpPos.y, { holdMs: lpMs, noClick: true }).then(function () {
        return { durationMs: lpMs, target: describe(lpEntry.el) };
      });
    }
    if (method === 'scroll') {
      var dy = Number(params.dy || 600);
      var scrollGuard = guardFrom(params);
      showAction(window.innerWidth / 2, window.innerHeight / 2, (dy < 0 ? '向上滚动 ' : '向下滚动 ') + Math.abs(dy) + 'px');
      if (scrollGuard) {
        checkGuardDocumentSnapshot(scrollGuard, true);
        return raf().then(function () {
          checkGuardDocumentSnapshot(scrollGuard, true);
          window.scrollBy(0, dy);
          return Math.round(window.scrollY);
        });
      }
      return sleep(60).then(function () {
        window.scrollBy(0, dy);
        return Math.round(window.scrollY);
      });
    }
    if (method === 'hint') {
      var hx = typeof params.x === 'number' ? Number(params.x) : window.innerWidth / 2;
      var hy = typeof params.y === 'number' ? Number(params.y) : window.innerHeight / 2;
      showAction(hx, hy, String(params.label || '操作'), { hold: Number(params.hold || 2200), ripple: !!params.ripple });
      return true;
    }
    if (method === 'navigate') {
      var navUrl = String(params.url || '');
      var shown = navUrl;
      try { shown = new URL(navUrl).host || navUrl; } catch (error) { shown = navUrl; }
      var navGuard = guardFrom(params);
      if (navGuard) checkGuardDocumentSnapshot(navGuard, true);
      showAction(window.innerWidth / 2, 56, '打开 ' + shown, { hold: 2400 });
      window.setTimeout(function () {
        try {
          if (navGuard) checkGuardDocumentSnapshot(navGuard, true);
          location.href = navUrl;
        } catch (error) {}
      }, 380);
      return { url: navUrl };
    }
    if (method === 'act') {
      var verb = String(params.verb || '');
      var labels = { back: '返回上一页', forward: '前进一页', reload: '重新加载' };
      actWithHint(verb, labels[verb] || '操作');
      return verb;
    }
    if (method === 'wait') {
      var ms = Math.min(Number(params.ms || 500), 5000);
      showAction(window.innerWidth / 2, window.innerHeight / 2, '等待 ' + ms + 'ms', { hold: ms + 900 });
      return sleep(ms).then(function () { return ms; });
    }
    if (method === 'evaluate') return buildEvaluation(params);
    if (method === 'probe') return probeWait(params);
    if (method === 'paste') {
      var pasteText = params.text == null ? '' : String(params.text);
      var pasteEntry = null;
      if (params.ref != null || params.selector != null || params.textTarget != null) {
        pasteEntry = resolveTarget({ ref: params.ref, selector: params.selector, text: params.textTarget });
      } else {
        var active = deepActive(document);
        if (active.el && active.el !== document.body && active.el !== document.documentElement) {
          pasteEntry = { el: active.el, doc: active.doc, win: active.win, frames: active.frames, path: 'top', shadow: false };
        }
      }
      if (!pasteEntry || !isEditable(pasteEntry.el)) {
        fail('not_editable', 'paste requires an editable input, textarea or contenteditable target');
      }
      try { pasteEntry.el.focus({ preventScroll: true }); } catch (error) {}
      var pasteWin = pasteEntry.win;
      var dataTransfer = null;
      try {
        dataTransfer = new pasteWin.DataTransfer();
        dataTransfer.setData('text/plain', pasteText);
      } catch (error) { dataTransfer = null; }
      var pasteEvent = null;
      try {
        pasteEvent = new pasteWin.ClipboardEvent('paste', { bubbles: true, cancelable: true, composed: true, clipboardData: dataTransfer });
      } catch (error) {
        try { pasteEvent = new pasteWin.Event('paste', { bubbles: true, cancelable: true, composed: true }); } catch (error2) { pasteEvent = null; }
      }
      if (pasteEvent && dataTransfer && !pasteEvent.clipboardData) {
        try { Object.defineProperty(pasteEvent, 'clipboardData', { value: dataTransfer }); } catch (error) {}
      }
      var accepted = true;
      if (pasteEvent) {
        try { accepted = pasteEntry.el.dispatchEvent(pasteEvent); } catch (error) { accepted = true; }
      }
      var inserted = false;
      if (accepted) inserted = insertTextInto(pasteEntry.el, pasteText);
      return { inserted: inserted, handledByPage: !accepted, target: describe(pasteEntry.el) };
    }
    if (method === 'setDialogPolicy') {
      if (typeof params.auto === 'boolean') dialogPolicy.auto = params.auto;
      if (typeof params.accept === 'boolean') dialogPolicy.accept = params.accept;
      if (Object.prototype.hasOwnProperty.call(params, 'promptText')) {
        dialogPolicy.promptText = params.promptText == null ? undefined : String(params.promptText);
      }
      return {
        auto: dialogPolicy.auto,
        accept: dialogPolicy.accept,
        promptText: dialogPolicy.promptText === undefined ? null : dialogPolicy.promptText,
        oneShot: dialogOneShot
          ? {
              accept: !!dialogOneShot.accept,
              text: dialogOneShot.text === undefined ? null : dialogOneShot.text
            }
          : null
      };
    }
    if (method === 'dialogs') {
      var logged = dialogLog.slice();
      if (params.clear === true) dialogLog = [];
      return {
        dialogs: logged,
        count: logged.length,
        policy: {
          auto: dialogPolicy.auto,
          accept: dialogPolicy.accept,
          promptText: dialogPolicy.promptText === undefined ? null : dialogPolicy.promptText
        },
        oneShot: dialogOneShot
          ? {
              accept: !!dialogOneShot.accept,
              text: dialogOneShot.text === undefined ? null : dialogOneShot.text
            }
          : null
      };
    }
    if (method === 'dialog') {
      var dialogAction = String(params.action == null ? '' : params.action).toLowerCase();
      if (dialogAction !== 'accept' && dialogAction !== 'dismiss') {
        fail('param_error', 'dialog requires action accept or dismiss');
      }
      if (params.id != null && params.id !== '') {
        var recorded = null;
        for (var di = 0; di < dialogLog.length; di++) {
          if (String(dialogLog[di].id) === String(params.id)) { recorded = dialogLog[di]; break; }
        }
        if (!recorded) fail('target_not_found', 'no recorded dialog with id ' + String(params.id));
        var followup = {
          action: dialogAction,
          text: dialogAction === 'accept' && params.text != null ? String(params.text) : null,
          applied: false,
          at: Date.now()
        };
        recorded.followup = followup;
        return {
          id: recorded.id,
          type: recorded.type,
          message: recorded.message,
          response: recorded.response,
          action: dialogAction,
          applied: false,
          followup: followup,
          note: 'synchronous alert/confirm/prompt already returned; use setDialogPolicy or dialog {action, text, once:true} for future dialogs'
        };
      }
      dialogOneShot = {
        accept: dialogAction === 'accept',
        text: dialogAction === 'accept' && params.text != null ? String(params.text) : undefined
      };
      return {
        once: true,
        action: dialogAction,
        accept: dialogOneShot.accept,
        text: dialogOneShot.text === undefined ? null : dialogOneShot.text
      };
    }
    if (method === 'cookies') {
      if (params.authorize !== true) fail('authorization_required', 'cookies requires explicit authorize:true');
      var cookieOrigin = location.origin;
      if (params.url != null && params.url !== '') {
        var cookieUrlOrigin;
        try { cookieUrlOrigin = new URL(String(params.url), location.href).origin; }
        catch (error) { fail('param_error', 'invalid cookie url: ' + String(params.url).slice(0, 120)); }
        if (cookieUrlOrigin !== cookieOrigin) {
          fail('origin_not_allowed', 'cookies are limited to the current page origin ' + cookieOrigin + ', not ' + cookieUrlOrigin);
        }
      }
      var cookieAction = String(params.action || 'list').toLowerCase();
      var cookieMeta = window.__anvilCookieMeta || (window.__anvilCookieMeta = {});
      function parseDocumentCookies() {
        var raw = '';
        try { raw = document.cookie || ''; } catch (error) { fail('cookie_unavailable', 'document.cookie is not readable: ' + String((error && error.message) || error)); }
        if (!raw) return [];
        var out = [];
        var parts = raw.split(';');
        for (var ci = 0; ci < parts.length; ci++) {
          var part = parts[ci].trim();
          if (!part) continue;
          var eq = part.indexOf('=');
          if (eq <= 0) continue;
          var cname = part.slice(0, eq).trim();
          var cvalue = part.slice(eq + 1);
          var meta = cookieMeta[cname] || {};
          out.push({
            name: cname,
            value: cvalue,
            path: meta.path || null,
            domain: meta.domain || null,
            expires: meta.expires || null,
            secure: !!meta.secure,
            sameSite: meta.sameSite || null,
            httpOnly: false
          });
        }
        return out;
      }
      if (cookieAction === 'list') {
        var listed = parseDocumentCookies();
        return {
          origin: cookieOrigin,
          action: 'list',
          cookies: listed,
          count: listed.length,
          note: 'only cookies visible to document.cookie on the current origin (non-HttpOnly) are listed; attributes are unknown unless set through this runtime'
        };
      }
      if (cookieAction === 'set') {
        var setterName = params.name == null ? '' : String(params.name).trim();
        if (!setterName || !/^[^\s=;,\u0000-\u001f]+$/.test(setterName)) {
          fail('param_error', 'cookie name is required and must not contain whitespace, =, ; or commas');
        }
        var setterValue = params.value == null ? '' : String(params.value);
        if (/[;\u0000-\u001f]/.test(setterValue)) {
          fail('param_error', 'cookie value must not contain ; or control characters');
        }
        var setterPath = params.path == null ? '/' : String(params.path);
        if (!setterPath || setterPath.charAt(0) !== '/' || /[;\s\u0000-\u001f]/.test(setterPath)) {
          fail('param_error', 'cookie path must start with / and contain no whitespace or ;');
        }
        var setterDomain = '';
        if (params.domain != null && String(params.domain).trim() !== '') {
          var normalizedDomain = String(params.domain).trim().toLowerCase().replace(/^\./, '');
          var host = String(location.hostname || '').toLowerCase();
          if (!normalizedDomain || !(host === normalizedDomain || host.endsWith('.' + normalizedDomain))) {
            fail('origin_not_allowed', 'cookie domain ' + normalizedDomain + ' is outside the current site ' + host);
          }
          setterDomain = normalizedDomain;
        }
        var setterExpires = null;
        if (params.expires != null && params.expires !== '') {
          var expiryDate;
          if (typeof params.expires === 'number') expiryDate = new Date(params.expires);
          else expiryDate = new Date(String(params.expires));
          if (isNaN(expiryDate.getTime())) fail('param_error', 'cookie expires must be epoch milliseconds or a valid date string');
          setterExpires = expiryDate;
        }
        var secureFlag = params.secure === true;
        var sameSite = params.sameSite == null ? '' : String(params.sameSite);
        if (sameSite && ['lax', 'strict', 'none'].indexOf(sameSite.toLowerCase()) === -1) {
          fail('param_error', 'cookie sameSite must be lax, strict or none');
        }
        var cookieText = setterName + '=' + setterValue + '; path=' + setterPath;
        if (setterDomain) cookieText += '; domain=' + setterDomain;
        if (setterExpires) cookieText += '; expires=' + setterExpires.toUTCString();
        if (secureFlag) cookieText += '; secure';
        if (sameSite) cookieText += '; samesite=' + sameSite.toLowerCase();
        try { document.cookie = cookieText; }
        catch (error) { fail('cookie_unavailable', 'document.cookie is not writable: ' + String((error && error.message) || error)); }
        cookieMeta[setterName] = {
          path: setterPath,
          domain: setterDomain || null,
          expires: setterExpires ? setterExpires.toISOString() : null,
          secure: secureFlag,
          sameSite: sameSite ? sameSite.toLowerCase() : null
        };
        return {
          origin: cookieOrigin,
          action: 'set',
          name: setterName,
          path: setterPath,
          domain: setterDomain || null,
          expires: setterExpires ? setterExpires.toISOString() : null,
          secure: secureFlag,
          sameSite: sameSite ? sameSite.toLowerCase() : null,
          set: true
        };
      }
      if (cookieAction === 'clear') {
        var targetName = params.name == null ? '' : String(params.name).trim();
        var current = parseDocumentCookies();
        var names = [];
        for (var cj = 0; cj < current.length; cj++) {
          var cookie = current[cj];
          if (targetName && cookie.name !== targetName) continue;
          if (names.indexOf(cookie.name) === -1) names.push(cookie.name);
        }
        if (targetName && names.length === 0) names.push(targetName);
        var cleared = [];
        var fallbackPath = params.path != null && String(params.path).charAt(0) === '/' ? String(params.path) : '/';
        for (var ck = 0; ck < names.length; ck++) {
          var expireText = names[ck] + '=; expires=Thu, 01 Jan 1970 00:00:00 GMT; path=' + fallbackPath;
          var entryMeta = cookieMeta[names[ck]] || {};
          if (entryMeta.path && entryMeta.path !== fallbackPath) {
            try { document.cookie = names[ck] + '=; expires=Thu, 01 Jan 1970 00:00:00 GMT; path=' + entryMeta.path; } catch (error) {}
          }
          try { document.cookie = expireText; } catch (error) {}
          delete cookieMeta[names[ck]];
          cleared.push(names[ck]);
        }
        return { origin: cookieOrigin, action: 'clear', cleared: cleared, count: cleared.length };
      }
      fail('param_error', 'cookies action must be list, set or clear');
    }
    if (method === 'storage') {
      if (params.authorize !== true) fail('authorization_required', 'storage requires explicit authorize:true');
      var storageArea = String(params.area || 'local').toLowerCase();
      if (storageArea !== 'local' && storageArea !== 'session') {
        fail('param_error', 'storage area must be local or session');
      }
      var store;
      try { store = storageArea === 'session' ? window.sessionStorage : window.localStorage; }
      catch (error) { fail('storage_unavailable', storageArea + 'Storage is not accessible: ' + String((error && error.message) || error)); }
      if (!store) fail('storage_unavailable', storageArea + 'Storage is unavailable');
      var storageAction = String(params.action || 'get').toLowerCase();
      try {
        if (storageAction === 'get') {
          if (Object.prototype.hasOwnProperty.call(params, 'key') && params.key !== undefined && params.key !== null) {
            var getKey = String(params.key);
            var stored = store.getItem(getKey);
            return {
              area: storageArea,
              action: 'get',
              key: getKey,
              found: stored !== null,
              value: stored
            };
          }
          var entries = {};
          for (var si = 0; si < store.length; si++) {
            var keyName = store.key(si);
            if (keyName == null) continue;
            entries[keyName] = store.getItem(keyName);
          }
          return { area: storageArea, action: 'get', entries: entries, count: store.length };
        }
        if (storageAction === 'set') {
          if (params.key == null || String(params.key) === '') fail('param_error', 'storage set requires a non-empty key');
          if (params.value === undefined) fail('param_error', 'storage set requires value');
          var setKey = String(params.key);
          var storedValue;
          if (typeof params.value === 'string') storedValue = params.value;
          else if (params.value === null) storedValue = '';
          else if (typeof params.value === 'object') storedValue = JSON.stringify(params.value);
          else storedValue = String(params.value);
          store.setItem(setKey, storedValue);
          return { area: storageArea, action: 'set', key: setKey, stored: true, length: storedValue.length };
        }
        if (storageAction === 'remove') {
          if (params.key == null || String(params.key) === '') fail('param_error', 'storage remove requires a non-empty key');
          var removeKey = String(params.key);
          var existed = store.getItem(removeKey) !== null;
          store.removeItem(removeKey);
          return { area: storageArea, action: 'remove', key: removeKey, removed: existed };
        }
        if (storageAction === 'clear') {
          var countBefore = store.length;
          store.clear();
          return { area: storageArea, action: 'clear', cleared: countBefore };
        }
        fail('param_error', 'storage action must be get, set, remove or clear');
      } catch (error) {
        if (error instanceof ToolError) throw error;
        fail('storage_unavailable', storageArea + 'Storage operation failed: ' + String((error && error.message) || error));
      }
    }
    if (method === 'setInputFiles') {
      if (params.ref == null && params.selector == null) {
        fail('target_not_found', 'setInputFiles requires ref or selector for an <input type=file>');
      }
      var fileEntry = resolveTarget(params);
      var input = fileEntry.el;
      if (tagOf(input) !== 'input' || inputType(input) !== 'file') {
        fail('wrong_input_type', 'target ' + describe(input) + ' is not an <input type="file">');
      }
      var uploadWin = fileEntry.win || window;
      var uploaded = stagedFilesToTransfer(params, uploadWin);
      try { input.files = uploaded.transfer.files; }
      catch (error) {
        try { Object.defineProperty(input, 'files', { value: uploaded.transfer.files, configurable: true }); }
        catch (error2) {
          fail('page_error', 'could not assign files to input: ' + String((error2 && error2.message) || error2));
        }
      }
      try { input.dispatchEvent(new uploadWin.Event('input', { bubbles: true, composed: true })); } catch (error) {}
      try { input.dispatchEvent(new uploadWin.Event('change', { bubbles: true, composed: true })); } catch (error) {}
      return {
        target: describe(input),
        files: uploaded.names,
        count: uploaded.names.length,
        bytes: uploaded.total
      };
    }
    if (method === 'dropFiles') {
      var dropEntry = null;
      if (params.ref != null || params.selector != null || params.text != null) {
        dropEntry = resolveTarget(params);
      } else if (typeof params.x === 'number' && typeof params.y === 'number') {
        var dropPoint = pointInfo(Number(params.x), Number(params.y));
        if (!dropPoint.el) fail('target_not_found', 'no element at drop point ' + params.x + ',' + params.y);
        dropEntry = { el: dropPoint.el, doc: dropPoint.doc, win: dropPoint.win, frames: dropPoint.frames, path: 'top', shadow: false };
      } else {
        fail('param_error', 'dropFiles requires ref, selector or numeric x and y');
      }
      return dispatchDropFiles(dropEntry, params);
    }
    if (method === 'download') {
      if (params.url == null && params.ref == null && params.selector == null && params.text == null) {
        fail('param_error', 'download requires url, ref, selector or text');
      }
      var downloadHref = params.url != null && String(params.url) !== '' ? String(params.url) : '';
      var requestedName = params.filename != null ? String(params.filename) : '';
      if (!downloadHref) {
        var downloadEntry = resolveTarget(params);
        var downloadEl = downloadEntry.el;
        downloadHref = (downloadEl.getAttribute &&
          (downloadEl.getAttribute('href') || downloadEl.getAttribute('data-download-url') || downloadEl.getAttribute('src'))) || '';
        if (!requestedName && downloadEl.getAttribute) {
          requestedName = downloadEl.getAttribute('download') || downloadEl.getAttribute('data-download-filename') || '';
        }
      }
      if (!downloadHref) fail('param_error', 'download target has no href/url');
      return fetchDownloadBytes(downloadHref).then(function (result) {
        var finalName = safePageFilename(requestedName || result.headerFilename || filenameFromUrl(result.url));
        return {
          filename: finalName,
          url: result.url,
          mime: result.mime || '',
          bytes: result.bytes.length,
          base64: bytesToBase64(result.bytes),
          source: 'explicit'
        };
      });
    }
    if (method === 'snapshotOverlay') return overlaySnapshot();
    if (method === 'clearOverlay') return clearOverlay();
    if (method === 'scrollTo') return scrollToPoint(params);
    if (method === 'scrollIntoView') return scrollToElement(params);
    return fail('unknown_method', 'unknown method: ' + method);
  }

  // ---------------------------------------------------------------------------
  // Click capture for anchor/button downloads (a[download], blob:, data:)
  // ---------------------------------------------------------------------------
  document.addEventListener('click', function (event) {
    var node = event.target && event.target.nodeType === 1 ? event.target : null;
    if (!node || !node.closest) return;
    var trigger = null;
    try {
      trigger = node.closest('a[download],a[href^="blob:"],a[href^="data:"],[data-download-url]');
    } catch (error) { trigger = null; }
    if (!trigger) return;
    var href = tagOf(trigger) === 'a' ? trigger.href : trigger.getAttribute('data-download-url');
    if (!href) {
      href = trigger.getAttribute('href') || trigger.getAttribute('src') || '';
    }
    if (!href) return;
    event.preventDefault();
    var requested = trigger.getAttribute('download') || trigger.getAttribute('data-download-filename') || '';
    if (!requested) requested = filenameFromUrl(href);
    var transferId = nextDownloadTransferId();
    fetchDownloadBytes(href).then(function (result) {
      var finalName = safePageFilename(requested || result.headerFilename || filenameFromUrl(result.url));
      post({
        type: 'download',
        ok: true,
        source: 'click',
        transferId: transferId,
        filename: finalName,
        url: result.url,
        mime: result.mime || '',
        bytes: result.bytes.length,
        data: bytesToBase64(result.bytes)
      });
    }).catch(function (error) {
      postDownloadError(href, requested, error, transferId);
    });
  }, true);

  // Keep the host's tab strip and address bar in step with in-page navigation.
  var lastReportedState = '';
  function reportState() {
    try {
      var next = location.href + '\n' + document.title;
      if (next === lastReportedState) return;
      lastReportedState = next;
      post({ type: 'state', url: location.href, title: document.title });
    } catch (error) {}
  }
  try {
    var originalPush = history.pushState;
    history.pushState = function () {
      var result = originalPush.apply(this, arguments);
      window.setTimeout(reportState, 0);
      return result;
    };
    var originalReplace = history.replaceState;
    history.replaceState = function () {
      var result = originalReplace.apply(this, arguments);
      window.setTimeout(reportState, 0);
      return result;
    };
  } catch (error) {}
  // Tell the host when this document starts unloading for a new page, so a
  // post-action observation waits for the new document instead of reading the
  // page that is being replaced.
  function reportNavigating() {
    try {
      post({ type: 'navigating' });
    } catch (error) {}
  }
  window.addEventListener('pagehide', reportNavigating);
  window.addEventListener('popstate', reportState);
  window.addEventListener('hashchange', reportState);
  window.addEventListener('load', reportState);
  window.setTimeout(reportState, 0);
  window.setInterval(reportState, 700);

  window.__anvilBrowser = {
    setPort: setPort,
    act: function (verb) {
      var labels = { back: '返回上一页', forward: '前进一页', reload: '重新加载' };
      actWithHint(verb, labels[verb] || '操作');
    },
    run: function (id, method, params, currentPort) {
      // Every call carries the port the host is listening on now: a pane can be
      // rebuilt under a page, and the runtime installed earlier would otherwise
      // keep posting to a number nothing listens on.
      setPort(currentPort);
      params = params || {};
      var result;
      try {
        result = handle(method, params);
      } catch (error) {
        replyError(id, error);
        return;
      }
      Promise.resolve(result).then(function (value) {
        replySuccess(id, value);
      }, function (error) {
        replyError(id, error);
      });
    }
  };
})();
