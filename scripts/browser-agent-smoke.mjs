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
import { existsSync, mkdirSync, readFileSync, statSync } from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { spawnSync } from 'node:child_process'
import { startFixtureServer } from './browser-fixtures/server.mjs'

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
    : await startFixtureServer(0)
  const steps = []
  const screenshots = []
  const state = { fixtureUrl: fixture.url, bridgePort, screenshotDir: options.screenshotDir }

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

  async function waitFor(name, params) {
    const response = call(name, 'waitFor', params)
    return response
  }

  async function waitForFunction(name, expression, timeoutMs = 10000) {
    return call(name, 'waitForFunction', { expression, timeoutMs, intervalMs: 100 })
  }

  try {
    call('open fixture tab', 'newTab', { url: fixture.url })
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

    const pointerBox = call('bounding box pointer slider', 'boundingBox', { selector: '#slider-pointer' }).value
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

    const mouseBox = call('bounding box mouse slider', 'boundingBox', { selector: '#slider-mouse' }).value
    call('drag mouse slider', 'drag', {
      fromX: mouseBox.x + 18,
      fromY: mouseBox.y + mouseBox.h / 2,
      toX: mouseBox.x + 150,
      toY: mouseBox.y + mouseBox.h / 2,
      steps: 10,
      durationMs: 220,
    })
    await waitForFunction('mouse slider moved', 'window.fixtureState.sliderMouse > 50')

    call('hover', 'hover', { selector: '#hover-box' })
    call('double click', 'dblclick', { selector: '#dbl-box' })
    call('long press', 'longPress', { selector: '#long-box', durationMs: 600 })
    await waitForFunction('interactions counted', 'window.fixtureState.hoverEvents >= 1 && window.fixtureState.dblClicks >= 1 && window.fixtureState.longPresses >= 1')

    call('click reveal', 'click', { selector: '#reveal' })
    await waitFor('waitFor delayed visible', { selector: '#delayed', state: 'visible', timeoutMs: 5000 })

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
