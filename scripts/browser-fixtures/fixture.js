(function () {
  window.fixtureState = {
    sliderPointer: 0,
    sliderMouse: 0,
    iframeClicks: 0,
    shadowClicks: 0,
    formSubmitted: 0,
    lastForm: null,
    keyLogs: 0,
    lastKey: null,
    hoverEvents: 0,
    dblClicks: 0,
    longPresses: 0,
    revealed: false,
    delayedVisible: false,
    uploadedFiles: [],
    droppedFiles: [],
    dialogCount: 0,
    dialogResults: { alert: null, confirm: null, prompt: null },
    windowOpenAttempts: 0
  };
  var posted = false;
  function postState() {
    try {
      fetch('/state', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(window.fixtureState)
      }).catch(function () {});
    } catch (error) {}
  }
  window.fixtureRecord = function (kind, detail) {
    if (kind === 'iframe-click') window.fixtureState.iframeClicks += 1;
    if (kind === 'shadow-click') window.fixtureState.shadowClicks += 1;
    if (kind === 'hover') window.fixtureState.hoverEvents += 1;
    if (kind === 'dblclick') window.fixtureState.dblClicks += 1;
    if (kind === 'longpress') window.fixtureState.longPresses += 1;
    if (kind === 'key' && detail) {
      window.fixtureState.keyLogs += 1;
      window.fixtureState.lastKey = detail;
    }
    postState();
  };
  window.fixtureRefresh = postState;

  function setupSlider(id, kind) {
    var track = document.getElementById(id);
    var thumb = track.querySelector('.thumb');
    var dragging = false;
    var startX = 0;
    var startLeft = 0;
    var max = track.clientWidth - thumb.offsetWidth;
    function pointEvent(event) {
      return event.touches && event.touches[0] ? event.touches[0].clientX : event.clientX;
    }
    function begin(event) {
      dragging = true;
      startX = pointEvent(event);
      startLeft = parseFloat(thumb.style.left || '0') || 0;
      event.preventDefault();
      if (track.setPointerCapture && event.pointerId != null) {
        try { track.setPointerCapture(event.pointerId); } catch (error) {}
      }
    }
    function move(event) {
      if (!dragging) return;
      var dx = pointEvent(event) - startX;
      var left = Math.max(0, Math.min(max, startLeft + dx));
      thumb.style.left = left + 'px';
      var value = Math.round(left);
      track.setAttribute('aria-valuenow', String(value));
      if (kind === 'pointer') window.fixtureState.sliderPointer = value;
      else window.fixtureState.sliderMouse = value;
      postState();
      event.preventDefault();
    }
    function end(event) {
      if (!dragging) return;
      dragging = false;
      if (kind === 'pointer') window.fixtureState.sliderPointer = parseFloat(thumb.style.left || '0') || 0;
      else window.fixtureState.sliderMouse = parseFloat(thumb.style.left || '0') || 0;
      postState();
      event.preventDefault();
    }
    if (kind === 'pointer') {
      track.addEventListener('pointerdown', begin);
      track.addEventListener('pointermove', move);
      track.addEventListener('pointerup', end);
      track.addEventListener('pointercancel', end);
    } else {
      track.addEventListener('mousedown', begin);
      document.addEventListener('mousemove', move);
      document.addEventListener('mouseup', end);
    }
  }
  setupSlider('slider-pointer', 'pointer');
  setupSlider('slider-mouse', 'mouse');

  var host = document.getElementById('shadow-host');
  var shadow = host.attachShadow({ mode: 'open' });
  shadow.innerHTML = '<style>button{padding:8px 12px;border-radius:6px}</style><button id="shadow-btn" type="button">Shadow Button</button><span id="shadow-result"></span>';
  shadow.getElementById('shadow-btn').addEventListener('click', function () {
    window.fixtureRecord('shadow-click');
    shadow.getElementById('shadow-result').textContent = ' shadow clicks: ' + window.fixtureState.shadowClicks;
  });

  var form = document.getElementById('form');
  form.addEventListener('submit', function (event) {
    event.preventDefault();
    window.fixtureState.formSubmitted += 1;
    window.fixtureState.lastForm = {
      name: document.getElementById('name').value,
      passwordLength: document.getElementById('password').value.length
    };
    document.getElementById('form-result').textContent = 'submitted: ' + window.fixtureState.lastForm.name;
    postState();
  });
  document.getElementById('name').addEventListener('keydown', function (event) {
    window.fixtureRecord('key', {
      key: event.key,
      ctrlKey: event.ctrlKey,
      metaKey: event.metaKey,
      shiftKey: event.shiftKey,
      altKey: event.altKey,
      repeat: event.repeat
    });
    document.getElementById('key-log').textContent = 'keys: ' + window.fixtureState.keyLogs + ' last=' + event.key;
  });
  document.getElementById('submit').addEventListener('keydown', function (event) {
    if (event.key === 'Enter' || event.key === ' ') {
      window.fixtureRecord('key', { key: event.key, on: 'submit' });
    }
  });

  document.getElementById('reveal').addEventListener('click', function () {
    window.fixtureState.revealed = true;
    setTimeout(function () {
      var delayed = document.getElementById('delayed');
      delayed.style.display = 'block';
      window.fixtureState.delayedVisible = true;
      postState();
    }, 250);
  });

  function hoverRecord() { window.fixtureRecord('hover'); }
  document.getElementById('hover-box').addEventListener('pointerenter', hoverRecord);
  document.getElementById('hover-box').addEventListener('mouseenter', function () {
    if (!window.fixtureState.hoverEvents) hoverRecord();
  });
  document.getElementById('dbl-box').addEventListener('dblclick', function () {
    window.fixtureRecord('dblclick');
  });
  var longStart = 0;
  var longTimer = null;
  document.getElementById('long-box').addEventListener('pointerdown', function () {
    longStart = Date.now();
    longTimer = setTimeout(function () {
      if (Date.now() - longStart >= 300) window.fixtureRecord('longpress');
    }, 400);
  });
  document.getElementById('long-box').addEventListener('pointerup', function () {
    if (longStart && Date.now() - longStart >= 300) window.fixtureRecord('longpress');
    longStart = 0;
    if (longTimer) clearTimeout(longTimer);
  });

  var uploadInput = document.getElementById('upload');
  uploadInput.addEventListener('change', function () {
    window.fixtureState.uploadedFiles = Array.prototype.map.call(uploadInput.files || [], function (file) {
      return { name: file.name, size: file.size, type: file.type };
    });
    postState();
  });

  var dropZone = document.getElementById('drop-zone');
  dropZone.addEventListener('dragover', function (event) { event.preventDefault(); });
  dropZone.addEventListener('drop', function (event) {
    event.preventDefault();
    var transfer = event.dataTransfer;
    var files = transfer && transfer.files ? Array.prototype.slice.call(transfer.files) : [];
    window.fixtureState.droppedFiles = files.map(function (file) {
      return { name: file.name, size: file.size, type: file.type };
    });
    postState();
  });

  document.getElementById('alert-btn').addEventListener('click', function () {
    var result = window.alert('fixture alert message');
    window.fixtureState.dialogResults.alert = result === undefined ? null : result;
    window.fixtureState.dialogCount += 1;
    postState();
  });
  document.getElementById('confirm-btn').addEventListener('click', function () {
    var result = window.confirm('fixture confirm message');
    window.fixtureState.dialogResults.confirm = result;
    window.fixtureState.dialogCount += 1;
    postState();
  });
  document.getElementById('prompt-btn').addEventListener('click', function () {
    var result = window.prompt('fixture prompt message', 'fixture-default');
    window.fixtureState.dialogResults.prompt = result;
    window.fixtureState.dialogCount += 1;
    postState();
  });

  document.getElementById('blob-download').addEventListener('click', function () {
    var blob = new Blob(['anvil blob download'], { type: 'text/plain' });
    var url = URL.createObjectURL(blob);
    var anchor = document.createElement('a');
    anchor.href = url;
    anchor.download = 'fixture-blob.txt';
    anchor.style.display = 'none';
    document.body.appendChild(anchor);
    anchor.click();
    document.body.removeChild(anchor);
    window.setTimeout(function () { URL.revokeObjectURL(url); }, 1500);
  });

  document.getElementById('blank-link').addEventListener('click', function () {
    window.fixtureState.windowOpenAttempts += 1;
    postState();
  });
  document.getElementById('open-window').addEventListener('click', function () {
    window.fixtureState.windowOpenAttempts += 1;
    postState();
    window.open('/window-target.html', '_blank');
  });

  var canvas = document.getElementById('fixture-canvas');
  var ctx = canvas.getContext('2d');
  ctx.fillStyle = '#3b6ef5';
  ctx.fillRect(0, 0, 120, 60);
  ctx.fillStyle = '#fff';
  ctx.fillText('fixture canvas', 12, 34);

  postState();
})();
