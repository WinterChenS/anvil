import { describe, expect, it } from 'vitest'
import { translate } from '../../../i18n/catalogue'
import { isUntitledMeetingTitle, meetingDisplayTitle } from '../title'

describe('meeting title helpers', () => {
  it('treats blank and legacy untitled placeholders as unnamed', () => {
    for (const title of ['', '   ', '未命名', '未命名会议', 'Untitled', 'Untitled meeting']) {
      expect(isUntitledMeetingTitle(title), title).toBe(true)
    }
    for (const title of ['产品周会', 'Untitled draft review', '未命名方案']) {
      expect(isUntitledMeetingTitle(title), title).toBe(false)
    }
  })

  it('localizes unnamed titles and keeps real names untouched', () => {
    const zh = (key: Parameters<typeof translate>[1]) => translate('zh-CN', key)
    const en = (key: Parameters<typeof translate>[1]) => translate('en-US', key)
    for (const title of ['', '未命名', 'Untitled', 'Untitled meeting']) {
      expect(meetingDisplayTitle(title, zh)).toBe('未命名会议')
      expect(meetingDisplayTitle(title, en)).toBe('Untitled meeting')
    }
    expect(meetingDisplayTitle('产品周会', en)).toBe('产品周会')
  })
})
