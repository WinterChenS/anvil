// Finding file paths in an answer.
//
// The chip this feeds opens a file on the reader's disk, so the interesting
// cases are the ones that must *not* become a chip: a URL, a route, a folder,
// the sentence's own full stop.

import { describe, expect, it } from 'vitest'
import { fileNameOf, findFilePaths, isPreviewablePath } from '../fileLinks'

const WINDOWS_SAMPLE =
  'C:\\Users\\winte\\.anvil\\meetings\\items\\mtg-7f3a\\notes\\上半年AIGC短卡片盘点.html'

function pathsIn(text: string): string[] {
  return findFilePaths(text).map((hit) => hit.path)
}

describe('findFilePaths', () => {
  it('finds a Windows path with a Chinese file name inside a sentence', () => {
    // Chinese prose leaves no space around the path, so the full-width colon has
    // to open it and the comma has to close it.
    const text = `盘点结果已写入：${WINDOWS_SAMPLE}，可以直接打开。`
    const hits = findFilePaths(text)
    expect(hits).toHaveLength(1)
    expect(hits[0].path).toBe(WINDOWS_SAMPLE)
    expect(text.slice(hits[0].start, hits[0].end)).toBe(WINDOWS_SAMPLE)
  })

  it('finds a path that a space separates from the sentence', () => {
    const text = `open ${WINDOWS_SAMPLE} to see the summary`
    expect(pathsIn(text)).toEqual([WINDOWS_SAMPLE])
  })

  it('finds a Windows path written with forward slashes', () => {
    expect(pathsIn('C:/Users/winte/notes/a.md')).toEqual(['C:/Users/winte/notes/a.md'])
  })

  it('finds a POSIX path', () => {
    const text = 'see /Volumes/x/notes/a.html first'
    const hits = findFilePaths(text)
    expect(hits.map((hit) => hit.path)).toEqual(['/Volumes/x/notes/a.html'])
    expect(text.slice(hits[0].start, hits[0].end)).toBe('/Volumes/x/notes/a.html')
  })

  it('finds a home-relative path', () => {
    expect(pathsIn('读一下 ~/x.md')).toEqual(['~/x.md'])
  })

  it('drops the sentence punctuation that follows the path', () => {
    expect(pathsIn('报告在 /Volumes/x/notes/a.html。')).toEqual(['/Volumes/x/notes/a.html'])
    expect(pathsIn('见 (/Volumes/x/notes/a.md).')).toEqual(['/Volumes/x/notes/a.md'])
    expect(pathsIn('见「/Volumes/x/notes/a.md」')).toEqual(['/Volumes/x/notes/a.md'])
    expect(pathsIn('list (/a/b.csv, /a/c.tsv)')).toEqual(['/a/b.csv', '/a/c.tsv'])
  })

  it('ignores URLs, including their path segments', () => {
    expect(pathsIn('https://example.com/notes/a.html')).toEqual([])
    expect(pathsIn('read http://example.com/a/b.pdf now')).toEqual([])
    expect(pathsIn('(see https://example.com/notes/a.md)')).toEqual([])
  })

  it('ignores things that are not files', () => {
    expect(pathsIn('GET /v1/models returns the list')).toEqual([])
    expect(pathsIn('the folder C:\\Users\\winte stays closed')).toEqual([])
    expect(pathsIn('//example.com/a/b.md')).toEqual([])
    expect(pathsIn('and/or')).toEqual([])
  })

  it('takes a whole backticked path, spaces included', () => {
    const text = '打开 `C:\\Program Files\\Anvil\\report.html` 看看'
    expect(pathsIn(text)).toEqual(['C:\\Program Files\\Anvil\\report.html'])
    // The span covers the backticks so the quoting goes with the link.
    const hit = findFilePaths(text)[0]
    expect(text.slice(hit.start, hit.end)).toBe('`C:\\Program Files\\Anvil\\report.html`')
  })

  it('does not link a backticked command that names no file', () => {
    expect(pathsIn('run `npm run build` then `/v1/models`')).toEqual([])
  })

  it('reports every path once, in order', () => {
    expect(pathsIn('/a/one.md then /b/two.pdf')).toEqual(['/a/one.md', '/b/two.pdf'])
  })
})

describe('fileNameOf', () => {
  it('is the last segment, whatever the separator', () => {
    expect(fileNameOf('/Volumes/x/notes/a.html')).toBe('a.html')
    expect(fileNameOf(WINDOWS_SAMPLE)).toBe('上半年AIGC短卡片盘点.html')
    expect(fileNameOf('a.html')).toBe('a.html')
  })
})

describe('isPreviewablePath', () => {
  it('accepts the families the preview pane draws', () => {
    for (const path of [
      '/a/shot.png',
      '/a/notes.md',
      '/a/report.html',
      '/a/table.csv',
      '/a/table.xlsx',
      '/a/doc.docx',
      '/a/paper.pdf',
      '/a/app.ts',
      '/a/data.json',
      WINDOWS_SAMPLE,
    ]) {
      expect(isPreviewablePath(path), path).toBe(true)
    }
  })

  it('refuses an unknown extension even though the host would read it as text', () => {
    for (const path of ['/a/blob.bin', '/a/lib.so', '/a/noextension', '/a/x.tar.gz.zz']) {
      expect(isPreviewablePath(path), path).toBe(false)
    }
  })

  it('ignores case and a URL fragment', () => {
    expect(isPreviewablePath('/a/REPORT.HTML')).toBe(true)
    expect(isPreviewablePath('/a/notes.md#L3')).toBe(true)
  })
})
