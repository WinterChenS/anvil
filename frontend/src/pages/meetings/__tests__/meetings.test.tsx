import { describe, expect, it } from 'vitest'
import { translate } from '../../../i18n/catalogue'
import {
  errorCode,
  formatDuration,
  formatStamp,
  isJobActive,
  isPlayable,
  type Meeting,
} from '../../../meetings/client'
import {
  CHANNELS_ROUTE,
  MEETINGS_ROUTE,
  PRODUCT_ROUTES,
  SHELL_ROUTES,
  SIDE_NAV_ROUTES,
  SUPERBOT_ROUTE,
  resolveRoute,
} from '../../../shell/routes'
import { dockVisible } from '../RecordingDock'
import { errorText, formatBytes, formatWhen } from '../MeetingsPage'

const zh = (key: Parameters<typeof translate>[1]) => translate('zh-CN', key)

function meeting(overrides: Partial<Meeting> = {}): Meeting {
  return {
    id: 'mtg-0000000000001-0000',
    title: '周会',
    source: 'recorded',
    createdAt: '2026-12-09T10:00:00Z',
    updatedAt: '2026-12-09T10:30:00Z',
    durationMs: 1_800_000,
    audioState: 'ready',
    audioRelPath: 'audio.wav',
    activeTranscriptVersion: 1,
    lastErrorCode: '',
    recordingMode: 'dual',
    inputDevice: '',
    outputDevice: '',
    ...overrides,
  }
}

describe('meetings route', () => {
  it('is an addition to the prototype, not a replacement for it', () => {
    // The manifest-frozen nine stay exactly as they were: the acceptance
    // evidence for G0 depends on it.
    expect(SHELL_ROUTES).toHaveLength(9)
    expect(SHELL_ROUTES.some((route) => route.id === 'meetings')).toBe(false)
    expect(PRODUCT_ROUTES).toEqual([MEETINGS_ROUTE, CHANNELS_ROUTE, SUPERBOT_ROUTE])
    expect(CHANNELS_ROUTE.group).toBe('tools')
    // Super Bot takes the Bot slot in the primary sidebar; the old Bot page
    // stays at /agents from the tools menu, and channels remains a tool.
    expect(SIDE_NAV_ROUTES.map((route) => route.id)).toEqual([
      'workbench',
      'chat',
      'meetings',
      'superbot',
    ])
    expect(SIDE_NAV_ROUTES.some((route) => route.id === 'channels')).toBe(false)
    expect(SIDE_NAV_ROUTES.some((route) => route.id === 'agents')).toBe(false)
  })

  it('resolves the list and every detail URL to the meetings screen', () => {
    expect(resolveRoute('/meetings')?.id).toBe('meetings')
    expect(resolveRoute('/meetings/mtg-0000000000001-0000')?.id).toBe('meetings')
    // Prefix matching must not swallow a neighbouring screen.
    expect(resolveRoute('/meetingsomething')).toBeUndefined()
    expect(resolveRoute('/channels')?.id).toBe('channels')
    expect(resolveRoute('/channelsomething')).toBeUndefined()
    expect(resolveRoute('/chat')?.id).toBe('chat')
  })

  it('has a title the shell can render in both languages', () => {
    for (const language of ['zh-CN', 'en-US'] as const) {
      for (const route of PRODUCT_ROUTES) {
        expect(translate(language, route.titleKey).length).toBeGreaterThan(0)
        expect(translate(language, route.navKey).length).toBeGreaterThan(0)
      }
    }
  })
})

describe('the floating recorder shows up where it is needed', () => {
  it('hides on the meetings page, where the same controls are already on screen', () => {
    expect(dockVisible('/meetings', 'recording')).toBe(false)
    expect(dockVisible('/meetings/mtg-0000000000001-0000', 'paused')).toBe(false)
  })

  it('shows on every other screen while a recording is live', () => {
    expect(dockVisible('/chat', 'recording')).toBe(true)
    expect(dockVisible('/', 'paused')).toBe(true)
    expect(dockVisible('/settings', 'finalizing')).toBe(true)
  })

  it('stays out of the way when nothing is being recorded', () => {
    expect(dockVisible('/chat', 'idle')).toBe(false)
    expect(dockVisible('/chat', '')).toBe(false)
  })
})

describe('meeting formatting', () => {
  it('measures a meeting in the clock people read meetings in', () => {
    expect(formatDuration(0)).toBe('00:00')
    expect(formatDuration(-5)).toBe('00:00')
    expect(formatDuration(9_000)).toBe('00:09')
    expect(formatDuration(249_000)).toBe('04:09')
    expect(formatDuration(3_849_000)).toBe('1:04:09')
    expect(formatStamp(12_000)).toBe('[00:12]')
  })

  it('sizes a model download the way a download list does', () => {
    expect(formatBytes(0)).toBe('0 B')
    expect(formatBytes(900)).toBe('900 B')
    expect(formatBytes(252 * 1024)).toBe('252 KB')
    expect(formatBytes(9 * 1024)).toBe('9.0 KB')
    // Above ten, whole numbers: a download size does not need decimals.
    expect(formatBytes(574_041_195)).toBe('547 MB')
  })

  it('writes a timestamp without a locale library', () => {
    expect(formatWhen('2026-12-09T10:05:00')).toMatch(/^12-09 \d{2}:\d{2}$/)
    // An unparseable value is shown as it arrived rather than as "Invalid Date".
    expect(formatWhen('not a date')).toBe('not a date')
  })

  it('turns a host error code into one sentence per language', () => {
    expect(errorText(zh, 'unsupported_audio')).toBe('这个文件不是可读取的音频。')
    expect(errorText(zh, 'model_missing')).toBe('请先准备本地模型。')
    // A code this build does not know is shown, not swallowed.
    expect(errorText(zh, 'something_new')).toBe('something_new')
    expect(errorText(zh, null)).toBe('')
    expect(errorCode({ code: 'job_busy', message: 'x' })).toBe('job_busy')
    expect(errorCode('bare string')).toBe('unknown')
  })

  it('decides playability and activity from the host vocabulary', () => {
    expect(isPlayable(meeting())).toBe(true)
    expect(isPlayable(meeting({ audioState: 'interrupted' }))).toBe(true)
    expect(isPlayable(meeting({ audioState: 'recoverable' }))).toBe(true)
    expect(isPlayable(meeting({ audioState: 'recording' }))).toBe(false)
    expect(isPlayable(meeting({ audioState: 'missing' }))).toBe(false)
    expect(isJobActive(null)).toBe(false)
    expect(isJobActive({ status: 'running' } as never)).toBe(true)
    expect(isJobActive({ status: 'succeeded' } as never)).toBe(false)
  })
})
