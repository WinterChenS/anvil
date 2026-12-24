#!/usr/bin/env node
// Browser-agent smoke test for a running Anvil instance.
//
// It talks to the app ONLY through ~/.anvil/bin/anvil-browser.mjs (the same
// CLI an agent uses), never starts or replaces the app, and verifies the
// fixture page's state with evaluate/waitForFunction plus screenshots.
//
// Usage:
//   node scripts/browser-agent-smoke.mjs [--cli <path>] [--base-url <url>]
//                                        [--screenshot-dir <dir>] [--no-fullpage]
// Exit: 0 all steps passed, 1 step failed, 2 configuration/argument error.
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { spawnSync } from 'node:child_process'
import { startFixtureServerProcess } from './browser-fixtures/server.mjs'

function parseArgs(argv) {
  const options = {
    cli: process.env.ANVIL_BROWSER_CLI || join(homedir(), '.anvil', 'bin', 'anvil-browser.mjs'),
    config: join(homedir(), '.anvil', 'browser.json'),
    baseUrl: null,
    screenshotDir: join(tmpdir(), 'anvil-browser-smoke'),
    fullPage: true,
  }
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]
    if (arg === '--cli') options.cli = resolve(argv[++i] || '')
    else if (arg === '--base-url') options.baseUrl = argv[++i]
    else if (arg === '--screenshot-dir') options.screenshotDir = resolve(argv[++i] || '')
    else if (arg === '--no-fullpage') options.fullPage = false
    else throw new Error('unknown argument: ' + arg)
  }
  return options
}

function readBridgePort(configPath) {
  if (!existsSync(configPath)) {
    throw new Error(`browser bridge config not found: ${configPath} (is Anvil running?)`)
  }
  const parsed = JSON.parse(readFileSync(configPath, 'utf8'))
  if (!parsed || !Number.isFinite(Number(parsed.port))) {
    throw new Error(`browser bridge config has no port: ${configPath}`)
  }
  return Number(parsed.port)
}

function runCli(cli, method, params) {
  const args = [cli, method]
  if (params !== undefined) args.push(JSON.stringify(params))
  const child = spawnSync(process.execPath, args, {
    encoding: 'utf8',
    env: process.env,
    timeout: 180000,
  })
  let response = null
  try {
    response = JSON.parse(child.stdout || '')
  } catch {}
  return {
    exitCode: child.status == null ? 1 : child.status,
    response,
    stderr: (child.stderr || '').trim(),
    stdout: (child.stdout || '').trim(),
  }
}

async function main() {
  let options
  try {
    options = parseArgs(process.argv.slice(2))
  } catch (error) {
    console.error(String(error.message || error))
    process.exit(2)
  }
  if (!existsSync(options.cli)) {
    console.error(`anvil-browser CLI not found: ${options.cli}`)
    process.exit(2)
  }
  let bridgePort
  try {
    bridgePort = readBridgePort(options.config)
  } catch (error) {
    console.error(String(error.message || error))
    process.exit(2)
  }
  mkdirSync(options.screenshotDir, { recursive: true })

  const fixture = options.baseUrl
    ? { url: options.baseUrl, close: async () => {} }
    : await startFixtureServerProcess(0)
  const steps = []
  const screenshots = []
  const state = { fixtureUrl: fixture.url, bridgePort, screenshotDir: options.screenshotDir, p1: {} }

  function call(name, method, params) {
    const result = runCli(options.cli, method, params)
    const ok = result.exitCode === 0 && result.response && result.response.ok === true
    steps.push({
      name,
      method,
      exitCode: result.exitCode,
      ok,
      code: result.response && result.response.code,
      error: result.response && result.response.error,
    })
    if (!ok) {
      const detail = result.response
        ? JSON.stringify(result.response).slice(0, 1200)
        : (result.stderr || result.stdout || 'no output').slice(0, 1200)
      throw new Error(`${name} (${method}) failed: exit=${result.exitCode} ${detail}`)
    }
    return result.response
  }

  function expectFailure(name, method, params, expectedCode) {
    const result = runCli(options.cli, method, params)
    const response = result.response
    const ok = result.exitCode !== 0 && response && response.ok === false && response.code === expectedCode
    steps.push({
      name,
      method,
      exitCode: result.exitCode,
      ok,
      code: response && response.code,
      error: response && response.error,
    })
    if (!ok) {
      throw new Error(`${name} (${method}) expected ${expectedCode}, got exit=${result.exitCode} ${JSON.stringify(response).slice(0, 1200)}`)
    }
    if (response.disposition && (response.disposition.delivered !== 'not_delivered' || response.disposition.retry !== 'safe')) {
      throw new Error(`${name} (${method}) returned unexpected disposition: ${JSON.stringify(response.disposition)}`)
    }
    return response
  }

  async function pollTabs(predicate, timeoutMs = 8000) {
    const start = Date.now()
    let last = null
    while (Date.now() - start < timeoutMs) {
      const result = runCli(options.cli, 'tabs', {})
      if (result.exitCode === 0 && result.response && result.response.ok === true) {
        last = result.response.value
        if (predicate(last)) return last
      }
      await new Promise((resolve) => setTimeout(resolve, 150))
    }
    throw new Error('timed out waiting for tabs: ' + JSON.stringify(last))
  }

  async function waitFor(name, params) {
    const response = call(name, 'waitFor', params)
    return response
  }

  async function waitForFunction(name, expression, timeoutMs = 10000) {
    return call(name, 'waitForFunction', { expression, timeoutMs, intervalMs: 100 })
  }

  async function scrollTargetIntoView(name, selector) {
    const selectorLiteral = JSON.stringify(selector)
    call(`${name} scroll into view`, 'evaluate', {
      expression: `(() => { const el = document.querySelector(${selectorLiteral}); if (!el) throw new Error('target not found: ' + ${selectorLiteral}); el.scrollIntoView({ block: 'center', inline: 'center' }); return true; })()`,
      readOnly: true,
    })
    const visibilityExpression = `(() => { const el = document.querySelector(${selectorLiteral}); if (!el) return false; const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0 && r.left >= 0 && r.top >= 0 && r.right <= window.innerWidth && r.bottom <= window.innerHeight; })()`
    await waitForFunction(`${name} in viewport`, visibilityExpression, 5000)
    const viewport = call(`${name} viewport`, 'metrics', {}).value
    const box = call(`${name} bounding box`, 'boundingBox', { selector }).value
    if (!viewport || !Number.isFinite(Number(viewport.width)) || !Number.isFinite(Number(viewport.height))) {
      throw new Error(`${name}: viewport metrics are missing: ${JSON.stringify(viewport)}`)
    }
    if (!box || !(box.w > 0 && box.h > 0)) {
      throw new Error(`${name}: invalid bounding box for ${selector}: ${JSON.stringify(box)}`)
    }
    const epsilon = 0.5
    if (box.x < -epsilon || box.y < -epsilon || box.x + box.w > viewport.width + epsilon || box.y + box.h > viewport.height + epsilon) {
      throw new Error(`${name}: target ${selector} is not inside viewport after scrollIntoView: box=${JSON.stringify(box)} viewport=${JSON.stringify(viewport)}`)
    }
    return box
  }

  try {
    const fixtureOpened = call('open fixture tab', 'newTab', { url: fixture.url })
    state.fixtureTabId = fixtureOpened.value && fixtureOpened.value.activeId
    await waitForFunction('fixture ready', "document.readyState === 'complete' && !!window.fixtureState && !!document.getElementById('slider-pointer')", 15000)
    call('wait for fixture url', 'waitFor', { url: fixture.url, timeoutMs: 10000 })

    const snapshot = call('snapshot', 'snapshot', { limit: 128, includeBounds: true })
    const rows = Array.isArray(snapshot.value) ? snapshot.value : []
    state.snapshotCount = rows.length
    const frameButton = rows.find((row) => row.tag === 'button' && /Frame Button/i.test(row.name || row.text || ''))
    const shadowButton = rows.find((row) => row.tag === 'button' && /Shadow Button/i.test(row.name || row.text || ''))
    const nameInput = rows.find((row) => row.tag === 'input' && row.nameAttr === 'name')
    if (!frameButton || !frameButton.ref) throw new Error('snapshot did not expose the same-origin iframe button ref')
    if (!shadowButton || !shadowButton.ref) throw new Error('snapshot did not expose the shadow DOM button ref')
    if (!nameInput || !nameInput.ref) throw new Error('snapshot did not expose the name input ref')
    if (!String(frameButton.context || '').includes('frame')) throw new Error('iframe button context is missing frame identifier')
    if (!String(shadowButton.context || '').includes('shadow')) throw new Error('shadow button context is missing shadow identifier')
    const passwordRow = rows.find((row) => row.tag === 'input' && row.type === 'password')
    if (!passwordRow) throw new Error('snapshot did not include the password input')
    if (passwordRow.value !== '••••' && passwordRow.value !== '') {
      throw new Error('snapshot leaked a password value')
    }
    if (String(passwordRow.value).includes('fixture-secret-value')) throw new Error('snapshot leaked the fixture password')
    const canvasRow = rows.find((row) => row.tag === 'canvas')
    if (!canvasRow) throw new Error('snapshot did not include the canvas placeholder')
    if (!canvasRow.placeholder || !canvasRow.unsupported) throw new Error('canvas row is missing its placeholder/unsupported hint')
    state.refs = { frameButton: frameButton.ref, shadowButton: shadowButton.ref, name: nameInput.ref }

    call('click iframe button by ref', 'click', { ref: frameButton.ref })
    await waitForFunction('iframe click counted', 'window.fixtureState.iframeClicks >= 1')

    call('click shadow button by ref', 'click', { ref: shadowButton.ref })
    await waitForFunction('shadow click counted', 'window.fixtureState.shadowClicks >= 1')

    call('fill name by ref', 'fill', { ref: nameInput.ref, value: 'Anvil Agent' })
    call('press ctrl+shift+a', 'press', { ref: nameInput.ref, key: 'a', modifiers: ['Control', 'Shift'] })
    await waitForFunction('key modifiers recorded', "window.fixtureState.lastKey && window.fixtureState.lastKey.ctrlKey === true && window.fixtureState.lastKey.shiftKey === true")

    const pointerBox = await scrollTargetIntoView('pointer slider', '#slider-pointer')
    call('drag pointer slider', 'drag', {
      fromX: pointerBox.x + 18,
      fromY: pointerBox.y + pointerBox.h / 2,
      toX: pointerBox.x + 150,
      toY: pointerBox.y + pointerBox.h / 2,
      steps: 10,
      durationMs: 220,
      jitter: 0.8,
    })
    await waitForFunction('pointer slider moved', 'window.fixtureState.sliderPointer > 50')

    const mouseBox = await scrollTargetIntoView('mouse slider', '#slider-mouse')
    call('drag mouse slider', 'drag', {
      fromX: mouseBox.x + 18,
      fromY: mouseBox.y + mouseBox.h / 2,
      toX: mouseBox.x + 150,
      toY: mouseBox.y + mouseBox.h / 2,
      steps: 10,
      durationMs: 220,
    })
    await waitForFunction('mouse slider moved', 'window.fixtureState.sliderMouse > 50')

    await scrollTargetIntoView('hover target', '#hover-box')
    call('hover', 'hover', { selector: '#hover-box' })
    await scrollTargetIntoView('double click target', '#dbl-box')
    call('double click', 'dblclick', { selector: '#dbl-box' })
    await scrollTargetIntoView('long press target', '#long-box')
    call('long press', 'longPress', { selector: '#long-box', durationMs: 600 })
    await waitForFunction('interactions counted', 'window.fixtureState.hoverEvents >= 1 && window.fixtureState.dblClicks >= 1 && window.fixtureState.longPresses >= 1')

    call('click reveal', 'click', { selector: '#reveal' })
    await waitFor('waitFor delayed visible', { selector: '#delayed', state: 'visible', timeoutMs: 5000 })

    // --- P1 capabilities: dialogs, uploads, downloads, authorization, tabs ---
    call('set auto dialog policy', 'setDialogPolicy', { auto: true, accept: true, promptText: 'fixture-prompt-reply' })
    call('trigger alert', 'click', { selector: '#alert-btn' })
    call('trigger confirm', 'click', { selector: '#confirm-btn' })
    call('trigger prompt', 'click', { selector: '#prompt-btn' })
    const dialogList = call('list dialogs', 'dialogs', { clear: true }).value
    const dialogs = (dialogList && dialogList.dialogs) || []
    const alertDialog = dialogs.find((entry) => entry.type === 'alert')
    const confirmDialog = dialogs.find((entry) => entry.type === 'confirm')
    const promptDialog = dialogs.find((entry) => entry.type === 'prompt')
    if (!alertDialog || !confirmDialog || !promptDialog) {
      throw new Error('dialog log did not record all three synchronous dialogs: ' + JSON.stringify(dialogs))
    }
    if (confirmDialog.response !== true) throw new Error('auto confirm did not return true')
    if (promptDialog.response !== 'fixture-prompt-reply') throw new Error('auto prompt did not return promptText')
    call('set one-shot dismiss', 'dialog', { action: 'dismiss', once: true })
    call('trigger one-shot confirm', 'click', { selector: '#confirm-btn' })
    await waitForFunction('one-shot confirm dismissed', "window.fixtureState.dialogResults.confirm === false")
    call('restore native dialog policy', 'setDialogPolicy', { auto: false, accept: true })
    state.p1.dialogs = { count: dialogs.length, confirm: confirmDialog.response, prompt: promptDialog.response }

    expectFailure('cookies require authorize', 'cookies', { action: 'list' }, 'authorization_required')
    expectFailure('storage require authorize', 'storage', { action: 'get', area: 'local' }, 'authorization_required')
    call('set authorized cookie', 'cookies', {
      authorize: true,
      action: 'set',
      name: 'anvil_fixture_cookie',
      value: 'fixture-cookie-value',
      path: '/',
      expires: Date.now() + 60000,
    })
    const cookieList = call('list authorized cookies', 'cookies', { authorize: true, action: 'list' }).value
    if (!cookieList || !Array.isArray(cookieList.cookies) || !cookieList.cookies.some((cookie) => cookie.name === 'anvil_fixture_cookie')) {
      throw new Error('cookie list did not include the cookie set on the current origin')
    }
    call('clear authorized cookie', 'cookies', { authorize: true, action: 'clear', name: 'anvil_fixture_cookie' })

    call('set local storage', 'storage', { authorize: true, action: 'set', area: 'local', key: 'anvil_fixture_key', value: 'fixture-storage' })
    const localStored = call('get local storage', 'storage', { authorize: true, action: 'get', area: 'local', key: 'anvil_fixture_key' }).value
    if (!localStored || localStored.value !== 'fixture-storage') throw new Error('localStorage get did not return the value')
    call('remove local storage', 'storage', { authorize: true, action: 'remove', area: 'local', key: 'anvil_fixture_key' })
    call('set session storage', 'storage', { authorize: true, action: 'set', area: 'session', key: 'anvil_fixture_session', value: 'session-value' })
    const sessionStored = call('get session storage', 'storage', { authorize: true, action: 'get', area: 'session', key: 'anvil_fixture_session' }).value
    if (!sessionStored || sessionStored.value !== 'session-value') throw new Error('sessionStorage get did not return the value')
    call('clear session storage', 'storage', { authorize: true, action: 'clear', area: 'session' })
    state.p1.cookies = { authorizedListed: true }
    state.p1.storage = { local: localStored.value !== undefined, session: sessionStored.value !== undefined }

    const uploadPath = join(options.screenshotDir, 'anvil-upload-fixture.txt')
    writeFileSync(uploadPath, 'anvil upload fixture content\n')
    call('set input files', 'setInputFiles', { selector: '#upload', files: [uploadPath] })
    await waitForFunction('upload files recorded', "Array.isArray(window.fixtureState.uploadedFiles) && window.fixtureState.uploadedFiles.length === 1 && window.fixtureState.uploadedFiles[0].name === 'anvil-upload-fixture.txt'")
    call('drop files on zone', 'dropFiles', { selector: '#drop-zone', files: [uploadPath] })
    await waitForFunction('drop files recorded', "Array.isArray(window.fixtureState.droppedFiles) && window.fixtureState.droppedFiles.length === 1 && window.fixtureState.droppedFiles[0].name === 'anvil-upload-fixture.txt'")
    state.p1.files = { uploaded: true, dropped: true }

    const downloadDir = join(options.screenshotDir, 'downloads')
    const downloadDirResponse = call('set download dir', 'setDownloadDir', { dir: downloadDir })
    if (!downloadDirResponse.value || !downloadDirResponse.value.dir) throw new Error('setDownloadDir did not return an absolute dir')
    call('clear downloads', 'downloads', { clear: true })
    call('click download link', 'click', { selector: '#download' })
    const waitedDownload = call('wait for click download', 'waitForDownload', { timeoutMs: 10000, pathContains: 'fixture' })
    if (!waitedDownload.value || !Array.isArray(waitedDownload.value.paths) || waitedDownload.value.paths.length < 1) {
      throw new Error('waitForDownload did not return a path for the fixture download')
    }
    const clickedDownloadPath = waitedDownload.value.paths[0]
    if (!existsSync(clickedDownloadPath) || statSync(clickedDownloadPath).size <= 0) {
      throw new Error('click-intercepted download did not write a non-empty file: ' + clickedDownloadPath)
    }
    const explicitDownload = call('explicit data download', 'download', { selector: '#data-download' })
    if (!explicitDownload.value || !explicitDownload.value.path || !existsSync(explicitDownload.value.path)) {
      throw new Error('explicit download did not write a file')
    }
    if (!readFileSync(explicitDownload.value.path, 'utf8').includes('anvil data download')) {
      throw new Error('explicit data download content did not match')
    }
    call('click blob download', 'click', { selector: '#blob-download' })
    const blobDownload = call('wait for blob download', 'waitForDownload', { timeoutMs: 10000, pathContains: 'fixture-blob' })
    const blobPath = blobDownload.value && blobDownload.value.paths && blobDownload.value.paths[0]
    if (!blobPath || !existsSync(blobPath) || !readFileSync(blobPath, 'utf8').includes('anvil blob download')) {
      throw new Error('blob click download did not produce the expected file')
    }
    const allDownloads = call('list downloads', 'downloads', {}).value
    if (!allDownloads || allDownloads.count < 3) throw new Error('downloads list did not record all downloads')
    state.p1.downloads = { click: clickedDownloadPath, explicit: explicitDownload.value.path, blob: blobPath, count: allDownloads.count }

    const tabsBefore = call('tabs before window open', 'tabs', {}).value
    call('click blank link', 'click', { selector: '#blank-link' })
    const tabsWithBlank = await pollTabs((value) => Array.isArray(value.tabs) && value.tabs.some((tab) => tab.id !== state.fixtureTabId && String(tab.url || '').includes('window-target.html')))
    const blankTab = tabsWithBlank.tabs.find((tab) => tab.id !== state.fixtureTabId && String(tab.url || '').includes('window-target.html'))
    call('switch tab by url', 'switchTab', { url: 'window-target.html' })
    const activeBlank = call('verify active window target tab', 'tabs', {}).value
    if (!activeBlank || activeBlank.activeId !== blankTab.id) throw new Error('switchTab by url did not activate the window target tab')
    call('wait window target loaded', 'waitFor', { selector: '#window-target', state: 'visible', timeoutMs: 8000 })
    await pollTabs((value) => Array.isArray(value.tabs) && value.tabs.some((tab) => tab.id === blankTab.id && String(tab.title || '').includes('Anvil Window Target')))
    call('switch tab by title', 'switchTab', { title: 'Anvil Window Target' })
    call('switch back to fixture by id', 'switchTab', { id: state.fixtureTabId })
    call('close blank target tab', 'closeTab', { id: blankTab.id })

    call('click open window button', 'click', { selector: '#open-window' })
    const tabsAfterOpen = await pollTabs((value) => Array.isArray(value.tabs) && value.tabs.some((tab) => !tabsBefore.tabs.some((old) => old.id === tab.id) && String(tab.url || '').includes('window-target.html')))
    const openedTab = tabsAfterOpen.tabs.find((tab) => !tabsBefore.tabs.some((old) => old.id === tab.id) && String(tab.url || '').includes('window-target.html'))
    const openedIndex = tabsAfterOpen.tabs.findIndex((tab) => tab.id === openedTab.id)
    call('switch window tab by index', 'switchTab', { index: openedIndex })
    call('wait window.open target loaded', 'waitFor', { selector: '#window-target', state: 'visible', timeoutMs: 8000 })
    call('switch back to fixture after window.open', 'switchTab', { id: state.fixtureTabId })
    call('close window.open tab', 'closeTab', { id: openedTab.id })
    state.p1.tabs = { blank: blankTab.id, windowOpen: openedTab.id }

    // P2: policy, handOff banner, isolated profile, audit, trusted failure semantics.
    call('switch back to fixture before P2', 'switchTab', { id: state.fixtureTabId })
    const policyBefore = call('read policy', 'policy', {}).value
    if (!policyBefore || policyBefore.allowAll !== true || policyBefore.requireConfirm !== false) {
      throw new Error('default browser policy is not allow-all/confirm-false: ' + JSON.stringify(policyBefore))
    }
    call('set deny policy', 'setPolicy', { allowedDomains: ['example.invalid'] })
    expectFailure('policy denies open', 'open', { url: fixture.url }, 'policy_denied')
    call('reset policy after deny', 'setPolicy', {})
    call('set confirm policy', 'setPolicy', { requireConfirm: true })
    expectFailure('dangerous evaluate requires confirm', 'evaluate', { expression: '1 + 1' }, 'confirmation_required')
    call('confirmed evaluate allowed', 'evaluate', { expression: '1 + 1', confirm: true, readOnly: true })
    call('reset policy after confirm', 'setPolicy', {})
    const handoffResponse = call('handOff to user', 'handOff', { reason: 'smoke fixture check' })
    if (!handoffResponse.value || handoffResponse.value.handedOff !== true || handoffResponse.value.reason !== 'smoke fixture check') {
      throw new Error('handOff did not return handedOff:true with reason: ' + JSON.stringify(handoffResponse.value))
    }
    const bannerCheck = call('evaluate handoff banner', 'evaluate', {
      expression: "(() => { var el = document.querySelector('[data-anvil-ui=\"handoff\"]'); if (!el) return null; return { text: el.textContent, pointerEvents: getComputedStyle(el).pointerEvents }; })()",
      readOnly: true,
    }).value
    if (!bannerCheck || !String(bannerCheck.text).includes('需要人工处理：') || bannerCheck.pointerEvents !== 'none') {
      throw new Error('handOff banner is missing or blocks pointer events: ' + JSON.stringify(bannerCheck))
    }
    const resumed = call('handOff resume', 'handOff', { resume: true })
    if (!resumed.value || resumed.value.resumed !== true || resumed.value.handedOff !== false) {
      throw new Error('handOff resume did not clear state: ' + JSON.stringify(resumed.value))
    }
    const bannerGone = call('evaluate handoff banner cleared', 'evaluate', {
      expression: "!!document.querySelector('[data-anvil-ui=\"handoff\"]')",
      readOnly: true,
    }).value
    if (bannerGone !== false) throw new Error('handOff resume left the banner in the DOM')

    const isolatedUrl = new URL('window-target.html', fixture.url).href
    const isolatedOpen = call('newTab isolated profile', 'newTab', { url: isolatedUrl, profile: 'isolated' })
    const isolatedTab = isolatedOpen.value && isolatedOpen.value.active
    if (!isolatedTab || isolatedTab.profile !== 'isolated') {
      throw new Error('newTab profile:isolated did not report an isolated tab: ' + JSON.stringify(isolatedOpen.value))
    }
    call('switch back to fixture after isolated', 'switchTab', { id: state.fixtureTabId })
    call('close isolated tab', 'closeTab', { id: isolatedTab.id })

    const auditListing = call('audit recent entries', 'audit', { limit: 20 }).value
    if (!auditListing || !Array.isArray(auditListing.entries) || auditListing.entries.length < 1) {
      throw new Error('audit did not return recent entries: ' + JSON.stringify(auditListing))
    }
    const trustedUnsupported = runCli(options.cli, 'evaluate', { expression: '1 + 1', readOnly: true, inputMode: 'trusted' })
    steps.push({
      name: 'trusted unsupported action is refused',
      method: 'evaluate',
      exitCode: trustedUnsupported.exitCode,
      ok: trustedUnsupported.exitCode !== 0 && trustedUnsupported.response && trustedUnsupported.response.code === 'trusted_input_unavailable',
      code: trustedUnsupported.response && trustedUnsupported.response.code,
    })
    if (!(trustedUnsupported.exitCode !== 0 && trustedUnsupported.response && trustedUnsupported.response.code === 'trusted_input_unavailable')) {
      throw new Error('trusted input on an unsupported action did not fail structured: ' + JSON.stringify(trustedUnsupported.response))
    }
    const badMode = runCli(options.cli, 'text', { inputMode: 'not-a-mode' })
    steps.push({
      name: 'invalid inputMode is a param_error',
      method: 'text',
      exitCode: badMode.exitCode,
      ok: badMode.exitCode !== 0 && badMode.response && badMode.response.code === 'param_error',
      code: badMode.response && badMode.response.code,
    })
    if (!(badMode.exitCode !== 0 && badMode.response && badMode.response.code === 'param_error')) {
      throw new Error('invalid inputMode did not return param_error: ' + JSON.stringify(badMode.response))
    }
    state.p2 = {
      policyReset: true,
      handOff: true,
      isolatedTabId: isolatedTab.id,
      auditEntries: auditListing.count,
      trustedUnsupportedCode: trustedUnsupported.response.code,
    }

    const evaluated = call('evaluate read-only', 'evaluate', {
      expression: '({ title: document.title, slider: window.fixtureState.sliderPointer, url: location.href })',
      readOnly: true,
    })
    state.evaluate = evaluated.value

    const rejected = runCli(options.cli, 'evaluate', {
      expression: "fetch('/should-not-run')",
      readOnly: true,
    })
    steps.push({ name: 'readOnly rejects fetch', method: 'evaluate', exitCode: rejected.exitCode, ok: rejected.exitCode !== 0 && rejected.response && rejected.response.code === 'readonly_violation', code: rejected.response && rejected.response.code })
    if (!(rejected.exitCode !== 0 && rejected.response && rejected.response.code === 'readonly_violation')) {
      throw new Error('readOnly evaluate did not reject fetch with readonly_violation')
    }

    const shotPath = join(options.screenshotDir, 'browser-agent-smoke.png')
    const shot = call('screenshot snapshotImage', 'screenshot', { path: shotPath, format: 'png', snapshotImage: true })
    if (!shot.value || !shot.value.path || !existsSync(shot.value.path) || statSync(shot.value.path).size <= 0) {
      throw new Error('screenshot did not write a non-empty file')
    }
    if (!(shot.value.width > 0 && shot.value.height > 0 && shot.value.cssWidth > 0 && shot.value.dpr > 0)) {
      throw new Error('screenshot metadata is incomplete: ' + JSON.stringify(shot.value))
    }
    screenshots.push({ path: shot.value.path, width: shot.value.width, height: shot.value.height, cssWidth: shot.value.cssWidth, cssHeight: shot.value.cssHeight, dpr: shot.value.dpr })
    const overlayLeft = call('overlay removed', 'evaluate', { expression: "!!document.getElementById('__anvil_snapshot_overlay')", readOnly: true })
    if (overlayLeft.value !== false) throw new Error('snapshot overlay was not removed after screenshot')

    if (options.fullPage) {
      const fullPath = join(options.screenshotDir, 'browser-agent-smoke-full.png')
      const full = call('screenshot fullPage', 'screenshot', { path: fullPath, format: 'png', fullPage: true })
      if (!existsSync(fullPath) || statSync(fullPath).size <= 0) throw new Error('full-page screenshot was not written')
      screenshots.push({ path: full.value.path, width: full.value.width, height: full.value.height, cssWidth: full.value.cssWidth, cssHeight: full.value.cssHeight, dpr: full.value.dpr })
      state.fullPage = full.value
    }

    const metrics = call('metrics', 'metrics', {}).value
    state.metrics = metrics
    state.fixtureState = (call('fixture state', 'evaluate', { expression: 'window.fixtureState', readOnly: true }).value)
    if (!passes(state.fixtureState)) {
      throw new Error('fixture state did not record all expected interactions: ' + JSON.stringify(state.fixtureState))
    }
    console.log(JSON.stringify({ ok: true, cli: options.cli, steps, screenshots, state }, null, 2))
    process.exitCode = 0
  } catch (error) {
    console.log(JSON.stringify({ ok: false, cli: options.cli, error: String(error && error.message || error), steps, screenshots, state }, null, 2))
    process.exitCode = 1
  } finally {
    await fixture.close()
  }
}

function passes(s) {
  if (!s) return false
  return s.iframeClicks >= 1 && s.shadowClicks >= 1 && s.sliderPointer > 50 && s.sliderMouse > 50 &&
    s.hoverEvents >= 1 && s.dblClicks >= 1 && s.longPresses >= 1 && s.delayedVisible === true && s.keyLogs >= 1
}

main().catch((error) => {
  console.error(String(error && error.stack || error))
  process.exit(1)
})
