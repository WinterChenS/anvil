(function () {
  // Fixture-only credentials; the acceptance script never prints them.
  var FIXTURE_ACCOUNT = 'agent@example.test';
  var FIXTURE_PASSWORD = 'fixture-pass-2026';
  var track = document.getElementById('captcha-track');
  var thumb = document.getElementById('captcha-thumb');
  var fill = document.getElementById('captcha-fill');
  var statusNode = document.getElementById('captcha-status');
  var captchaError = document.getElementById('captcha-error');
  var loginError = document.getElementById('login-error');
  var form = document.getElementById('login-form');
  var accountInput = document.getElementById('login-account');
  var passwordInput = document.getElementById('login-password');
  var captchaPanel = document.getElementById('captcha-panel');
  var successPanel = document.getElementById('success-panel');
  var accountName = document.getElementById('account-name');

  var state = {
    captchaShown: false,
    dragging: false,
    activeKind: null,
    pointerMoves: 0,
    mouseMoves: 0,
    intermediateSteps: 0,
    moves: 0,
    maxProgress: 0,
    maxTravel: 0,
    verified: false,
    wrongCredentials: false,
    sliderFailed: false,
    success: false,
    startedAt: 0,
    finishedAt: 0
  };
  window.loginFixtureState = state;

  var dragging = false;
  var activeKind = null;
  var startClientX = 0;
  var maxProgress = 0;
  var intermediateSteps = 0;
  var moves = 0;
  var startedAt = 0;

  function maxTravel() {
    return Math.max(1, track.clientWidth - thumb.offsetWidth);
  }
  function resetSlider() {
    dragging = false;
    activeKind = null;
    state.dragging = false;
    state.activeKind = null;
    state.pointerMoves = 0;
    state.mouseMoves = 0;
    state.intermediateSteps = 0;
    state.moves = 0;
    state.maxProgress = 0;
    maxProgress = 0;
    intermediateSteps = 0;
    moves = 0;
    thumb.style.left = '0px';
    fill.style.width = '0px';
    track.setAttribute('aria-valuenow', '0');
  }
  function showLoginError(message) {
    loginError.textContent = message;
    loginError.hidden = !message;
  }
  function showCaptchaError(message) {
    captchaError.textContent = message || '';
    captchaError.hidden = !message;
  }
  function begin(clientX, kind) {
    if (dragging || state.verified) return;
    dragging = true;
    activeKind = kind;
    state.dragging = true;
    state.activeKind = kind;
    startClientX = Number(clientX) || 0;
    maxProgress = 0;
    intermediateSteps = 0;
    moves = 0;
    state.maxProgress = 0;
    state.intermediateSteps = 0;
    state.moves = 0;
    startedAt = Date.now();
    state.startedAt = startedAt;
    showCaptchaError('');
    statusNode.textContent = '拖动中…';
  }
  function move(clientX) {
    if (!dragging) return;
    var value = Number(clientX) || 0;
    if (activeKind === 'pointer') state.pointerMoves += 1;
    else state.mouseMoves += 1;
    var travel = maxTravel();
    var left = Math.max(0, Math.min(travel, value - startClientX));
    if (left > maxProgress) maxProgress = left;
    if (left > 2 && left < travel - 2) intermediateSteps += 1;
    if (left > 0) moves += 1;
    thumb.style.left = left.toFixed(1) + 'px';
    fill.style.width = left.toFixed(1) + 'px';
    track.setAttribute('aria-valuenow', String(Math.round((left / travel) * 100)));
    state.maxProgress = Math.round(maxProgress * 10) / 10;
    state.intermediateSteps = intermediateSteps;
    state.moves = moves;
  }
  function finish() {
    if (!dragging) return;
    dragging = false;
    var kind = activeKind;
    activeKind = null;
    state.dragging = false;
    state.activeKind = kind;
    state.finishedAt = Date.now();
    var travel = maxTravel();
    state.maxTravel = travel;
    var reached = maxProgress >= travel - 3;
    if (!reached || intermediateSteps < 2) {
      state.sliderFailed = true;
      state.verified = false;
      showCaptchaError('验证失败：请按住滑块并拖到最右端（需要经过中间步骤）');
      statusNode.textContent = '验证未通过';
      resetSlider();
      return;
    }
    state.sliderFailed = false;
    state.verified = true;
    showCaptchaError('');
    statusNode.textContent = '验证通过，正在登录…';

    var account = String(accountInput.value || '').trim();
    var password = String(passwordInput.value || '');
    if (account !== FIXTURE_ACCOUNT || password !== FIXTURE_PASSWORD) {
      state.wrongCredentials = true;
      state.verified = false;
      state.success = false;
      showLoginError('账号或密码错误');
      statusNode.textContent = '登录失败';
      return;
    }
    state.wrongCredentials = false;
    window.setTimeout(function () {
      if (!state.verified) return;
      state.success = true;
      successPanel.hidden = false;
      captchaPanel.hidden = true;
      accountName.textContent = account;
      document.title = '登录成功 - Anvil Fixture Login';
      try { history.replaceState(null, '', '/login.html?success=1'); } catch (error) {}
    }, 120);
  }

  track.addEventListener('pointerdown', function (event) {
    if (dragging) return;
    begin(event.clientX, 'pointer');
    try { if (track.setPointerCapture && event.pointerId != null) track.setPointerCapture(event.pointerId); } catch (error) {}
    if (event.preventDefault) event.preventDefault();
  });
  track.addEventListener('pointermove', function (event) {
    if (!dragging || activeKind !== 'pointer') return;
    move(event.clientX);
    if (event.preventDefault) event.preventDefault();
  });
  track.addEventListener('pointerup', function (event) {
    if (!dragging || activeKind !== 'pointer') return;
    move(event.clientX);
    finish();
    if (event.preventDefault) event.preventDefault();
  });
  track.addEventListener('pointercancel', function (event) {
    if (!dragging || activeKind !== 'pointer') return;
    finish();
  });

  track.addEventListener('mousedown', function (event) {
    if (dragging) return;
    begin(event.clientX, 'mouse');
    if (event.preventDefault) event.preventDefault();
  });
  document.addEventListener('mousemove', function (event) {
    if (!dragging || activeKind !== 'mouse') return;
    move(event.clientX);
  });
  document.addEventListener('mouseup', function (event) {
    if (!dragging || activeKind !== 'mouse') return;
    move(event.clientX);
    finish();
  });

  form.addEventListener('submit', function (event) {
    event.preventDefault();
    showLoginError('');
    showCaptchaError('');
    successPanel.hidden = true;
    resetSlider();
    state.verified = false;
    state.success = false;
    state.wrongCredentials = false;
    state.sliderFailed = false;
    var account = String(accountInput.value || '').trim();
    var password = String(passwordInput.value || '');
    if (!account || !password) {
      state.wrongCredentials = true;
      showLoginError('请输入账号和密码');
      return;
    }
    captchaPanel.hidden = false;
    state.captchaShown = true;
    statusNode.textContent = '等待拖动';
  });
})();
