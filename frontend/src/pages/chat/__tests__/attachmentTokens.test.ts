import { describe, expect, it } from 'vitest'
import {
  aliasRanges,
  insertAttachmentTokens,
  isImageAttachment,
  nextAttachmentAlias,
  removeAttachmentToken,
} from '../attachmentTokens'

describe('attachment placeholders', () => {
  it('numbers pictures, files and folders independently', () => {
    expect(
      nextAttachmentAlias({ name: 'shot.png', kind: 'file', path: 'C:/a/shot.png' }, []),
    ).toBe('[图片1]')
    expect(
      nextAttachmentAlias({ name: 'report.pdf', kind: 'file', path: 'C:/a/report.pdf' }, [
        { alias: '[文件1]' },
      ]),
    ).toBe('[文件2]')
    expect(
      nextAttachmentAlias({ name: 'docs', kind: 'dir', path: 'C:/a/docs' }, [{ alias: '[文件夹1]' }]),
    ).toBe('[文件夹2]')
    expect(isImageAttachment({ name: 'photo', path: 'C:/a/photo.JPG' })).toBe(true)
    expect(isImageAttachment({ name: 'notes.md', path: 'C:/a/notes.md' })).toBe(false)
  })

  it('uses English prefixes when the interface is English', () => {
    expect(
      nextAttachmentAlias({ name: 'shot.png', kind: 'file', path: 'C:/a/shot.png' }, [], 'en-US'),
    ).toBe('[Image1]')
    expect(
      nextAttachmentAlias({ name: 'report.pdf', kind: 'file', path: 'C:/a/report.pdf' }, [
        { alias: '[File1]' },
      ], 'en-US'),
    ).toBe('[File2]')
    expect(
      nextAttachmentAlias({ name: 'docs', kind: 'dir', path: 'C:/a/docs' }, [{ alias: '[Folder1]' }], 'en-US'),
    ).toBe('[Folder2]')
  })

  it('inserts tokens at the caret with breathing room and a caret after them', () => {
    expect(insertAttachmentTokens('请对比 ', 4, 4, ['[图片1]', '[文件1]'])).toEqual({
      value: '请对比 [图片1] [文件1] ',
      caret: 16,
    })
    expect(insertAttachmentTokens('look at @', 8, 9, ['[文件1]'])).toEqual({
      value: 'look at [文件1] ',
      caret: 14,
    })
    // Replacing a selection and sitting before punctuation does not add a space.
    expect(insertAttachmentTokens('看看@，谢谢', 2, 3, ['[图片1]'])).toEqual({
      value: '看看 [图片1]，谢谢',
      caret: 8,
    })
  })

  it('finds every reference to an alias and removes it cleanly', () => {
    expect(aliasRanges('a [图片1] b [图片1]', ['[图片1]'])).toEqual([
      { alias: '[图片1]', start: 2, end: 7 },
      { alias: '[图片1]', start: 10, end: 15 },
    ])
    expect(removeAttachmentToken('看看 [图片1] 这张图', '[图片1]')).toBe('看看 这张图')
    expect(removeAttachmentToken('no token', '[文件1]')).toBe('no token')
  })
})
