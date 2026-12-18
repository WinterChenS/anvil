import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useI18n } from '../../i18n/LanguageProvider'
import type { CatalogSkill } from '../../catalog/client'
import Icon from '../../shell/Icon'
import { Markdown } from '../chat/Markdown'
import { readSkill, readSkillFile, saveSkillFile, type SkillDetail } from './client'

interface FrontmatterView {
  fields: Array<{ key: string; value: string }>
  body: string
  valid: boolean
}

/** Split a standard SKILL.md into its YAML header fields and markdown body. */
function splitFrontmatter(text: string): FrontmatterView {
  const lines = text.replace(/\r\n/g, '\n').split('\n')
  if (lines[0]?.trim() !== '---') return { fields: [], body: text, valid: false }
  const end = lines.findIndex((line, index) => index > 0 && line.trim() === '---')
  if (end < 0) return { fields: [], body: text, valid: false }
  const fields: Array<{ key: string; value: string }> = []
  let current: { key: string; value: string[] } | null = null
  const flush = () => {
    if (current) fields.push({ key: current.key, value: current.value.join(' ').trim() })
    current = null
  }
  for (const line of lines.slice(1, end)) {
    const match = /^([A-Za-z0-9_-]+):\s*(.*)$/.exec(line)
    if (match) {
      flush()
      const value = match[2].trim()
      current = { key: match[1], value: value === '>' || value === '|' || value === '>-' || value === '|-' ? [] : [value.replace(/^["']|["']$/g, '')] }
    } else if (current && (line.startsWith(' ') || line.startsWith('\t'))) {
      const value = line.trim()
      if (value) current.value.push(value)
    }
  }
  flush()
  const body = lines.slice(end + 1).join('\n').replace(/^\n+/, '')
  return { fields, body, valid: fields.some((field) => field.key === 'name' && field.value.trim() !== '') }
}

function fileKind(path: string): 'md' | 'code' | 'text' {
  if (/\.(md|markdown)$/i.test(path)) return 'md'
  if (/\.(ts|tsx|js|jsx|py|sh|bash|zsh|json|ya?ml|css|html|toml|rs|go|sql)$/i.test(path)) return 'code'
  return 'text'
}

function fileIcon(path: string): 'file' | 'code' | 'terminal' {
  if (/\.(sh|bash|zsh|py)$/i.test(path)) return 'terminal'
  if (fileKind(path) === 'code') return 'code'
  return 'file'
}

export default function SkillEditor({
  skill,
  onClose,
  onSaved,
  onNotice,
}: {
  skill: CatalogSkill
  onClose: () => void
  onSaved: () => Promise<void> | void
  onNotice: (message: string) => void
}) {
  const { t } = useI18n()
  const rootRef = useRef<HTMLDivElement>(null)
  const gutterRef = useRef<HTMLPreElement>(null)
  const [detail, setDetail] = useState<SkillDetail | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')
  const [activeFile, setActiveFile] = useState('SKILL.md')
  const [loadingFile, setLoadingFile] = useState('')
  const [mode, setMode] = useState<'edit' | 'preview'>('edit')
  const [drafts, setDrafts] = useState<Record<string, string>>({})
  const [originals, setOriginals] = useState<Record<string, string>>({})
  const [busy, setBusy] = useState(false)
  const [savedFile, setSavedFile] = useState('')
  const [confirmClose, setConfirmClose] = useState(false)

  useEffect(() => {
    let cancelled = false
    setLoading(true)
    setError('')
    readSkill(skill.path)
      .then((next) => {
        if (cancelled) return
        setDetail(next)
        setOriginals({ 'SKILL.md': next.text })
        setDrafts({ 'SKILL.md': next.text })
        setActiveFile('SKILL.md')
        setMode('edit')
      })
      .catch((cause: unknown) => {
        if (!cancelled) setError(t('skills.editor.loadFailed', { message: cause instanceof Error ? cause.message : String(cause) }))
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [skill.path, t])

  useEffect(() => {
    const timer = window.setTimeout(() => rootRef.current?.focus(), 0)
    return () => window.clearTimeout(timer)
  }, [])

  const dirtyFiles = useMemo(
    () => Object.keys(drafts).filter((file) => drafts[file] !== originals[file]),
    [drafts, originals],
  )
  const activeContent = drafts[activeFile] ?? ''
  const activeOriginal = originals[activeFile] ?? ''
  const activeDirty = drafts[activeFile] !== undefined && activeContent !== activeOriginal
  const activeLoaded = drafts[activeFile] !== undefined
  const lineCount = activeContent.split('\n').length
  const frontmatter = useMemo(() => splitFrontmatter(activeContent), [activeContent])

  const openFile = useCallback(
    async (file: string) => {
      if (!detail || busy) return
      setActiveFile(file)
      setMode('edit')
      setError('')
      setSavedFile('')
      if (drafts[file] !== undefined) return
      setLoadingFile(file)
      try {
        const next = await readSkillFile(detail.path, file)
        setOriginals((current) => ({ ...current, [file]: next.content }))
        setDrafts((current) => ({ ...current, [file]: next.content }))
      } catch (cause) {
        setError(t('skills.editor.fileFailed', { file, message: cause instanceof Error ? cause.message : String(cause) }))
      } finally {
        setLoadingFile('')
      }
    },
    [busy, detail, drafts, t],
  )

  const save = useCallback(async () => {
    if (!detail || busy || loadingFile || !activeDirty) return
    setBusy(true)
    setError('')
    setSavedFile('')
    try {
      const content = drafts[activeFile] ?? ''
      await saveSkillFile(detail.path, activeFile, content)
      setOriginals((current) => ({ ...current, [activeFile]: content }))
      setSavedFile(activeFile)
      if (activeFile === 'SKILL.md') {
        // A manifest edit can rename the skill or repair frontmatter; reload
        // the header and file list, while keeping any drafts of other files.
        const next = await readSkill(detail.path)
        setDetail(next)
        setOriginals((current) => ({ ...current, 'SKILL.md': next.text }))
        setDrafts((current) => ({ ...current, 'SKILL.md': next.text }))
      }
      await onSaved()
      onNotice(t('skills.editor.savedFile', { file: activeFile }))
    } catch (cause) {
      setError(t('skills.editor.saveFailed', { message: cause instanceof Error ? cause.message : String(cause) }))
    } finally {
      setBusy(false)
    }
  }, [activeDirty, activeFile, busy, detail, drafts, loadingFile, onNotice, onSaved, t])

  const requestClose = useCallback(() => {
    if (dirtyFiles.length > 0) {
      setConfirmClose(true)
      return
    }
    onClose()
  }, [dirtyFiles.length, onClose])

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (confirmClose) {
        if (event.key === 'Escape') {
          event.preventDefault()
          setConfirmClose(false)
        }
        return
      }
      if (event.key === 'Escape') {
        event.preventDefault()
        requestClose()
        return
      }
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 's') {
        event.preventDefault()
        void save()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [confirmClose, requestClose, save])

  return (
    <div
      className="skills-editor-backdrop"
      role="presentation"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) requestClose()
      }}
    >
      <section
        ref={rootRef}
        className="skills-editor"
        role="dialog"
        aria-modal="true"
        aria-label={t('skills.editor.kicker', { name: skill.name })}
        tabIndex={-1}
      >
        <header className="ske-head">
          <div className="ske-head-main">
            <span className="ske-kicker">
              <Icon name="puzzle" size={13} />
              {t('skills.editor.kicker', { name: skill.name })}
            </span>
            <div className="ske-title-row">
              <h2 title={detail?.name || skill.name}>{detail?.name || skill.name}</h2>
              <span className={`ske-state is-${detail?.state ?? skill.state}`}>{detail?.state ?? skill.state}</span>
              {dirtyFiles.length > 0 ? <span className="ske-unsaved-dot">{t('skills.editor.unsaved')}</span> : null}
            </div>
            <p className="ske-path mono" title={detail?.path || skill.path}>{detail?.path || skill.path}</p>
            {detail?.description ? <p className="ske-desc">{detail.description}</p> : null}
            {detail?.reason ? <p className="ske-reason">{detail.reason}</p> : null}
          </div>
          <div className="ske-head-actions">
            {savedFile && !activeDirty ? <span className="ske-saved" role="status">{t('skills.editor.saved')}</span> : null}
            <button
              type="button"
              className="skills-btn skills-btn-primary skills-btn-sm"
              data-testid="skill-editor-save"
              disabled={!activeDirty || busy || Boolean(loadingFile)}
              title={t('skills.editor.shortcut')}
              onClick={() => void save()}
            >
              <Icon name="check" size={13} />
              {busy ? t('skills.editor.saving') : t('skills.editor.save')}
            </button>
            <button
              type="button"
              className="skills-iconbtn"
              data-testid="skill-editor-close"
              aria-label={t('skills.editor.close')}
              title={t('skills.editor.close')}
              onClick={requestClose}
            >
              <Icon name="x" size={15} />
            </button>
          </div>
        </header>

        {error ? <div className="ske-error" role="alert">{error}</div> : null}

        {loading ? (
          <div className="ske-loading" role="status"><i className="ske-spinner" aria-hidden="true" />{t('skills.editor.loading')}</div>
        ) : detail ? (
          <div className="ske-body">
            <aside className="ske-sidebar">
              <div className="ske-sidebar-label">
                <span>{t('skills.editor.files')}</span>
                <span>{detail.files.length}</span>
              </div>
              <div className="ske-files" role="tree" aria-label={t('skills.editor.files')}>
                {detail.files.map((file) => {
                  const dirty = drafts[file.path] !== undefined && drafts[file.path] !== originals[file.path]
                  const selected = file.path === activeFile
                  return (
                    <button
                      key={file.path}
                      type="button"
                      role="treeitem"
                      aria-selected={selected}
                      className={`ske-file${selected ? ' is-active' : ''}`}
                      title={file.path}
                      data-testid="skill-editor-file"
                      onClick={() => void openFile(file.path)}
                    >
                      <Icon name={fileIcon(file.path)} size={13} />
                      <span className="ske-file-name">{file.path === 'SKILL.md' ? 'SKILL.md' : file.path}</span>
                      {dirty ? <i className="ske-file-dot" aria-hidden="true" /> : null}
                      <span className="ske-file-size">{file.size < 1024 ? `${file.size} B` : `${(file.size / 1024).toFixed(1)} KB`}</span>
                    </button>
                  )
                })}
              </div>
              <div className="ske-sidebar-foot">
                <span className="mono">{t('skills.editor.root')}</span>
                <span className="mono ske-root" title={detail.root}>{detail.root}</span>
              </div>
            </aside>

            <div className="ske-main">
              <div className="ske-tabbar">
                <div className="ske-tab is-active">
                  <Icon name={fileIcon(activeFile)} size={13} />
                  <span>{activeFile}</span>
                  {activeDirty ? <i className="ske-file-dot" aria-hidden="true" /> : null}
                </div>
                {fileKind(activeFile) === 'md' ? (
                  <div className="ske-modes" role="tablist" aria-label={t('skills.editor.mode')}>
                    <button
                      type="button"
                      role="tab"
                      aria-selected={mode === 'edit'}
                      className={`ske-mode${mode === 'edit' ? ' is-active' : ''}`}
                      onClick={() => setMode('edit')}
                    >
                      {t('skills.editor.edit')}
                    </button>
                    <button
                      type="button"
                      role="tab"
                      aria-selected={mode === 'preview'}
                      className={`ske-mode${mode === 'preview' ? ' is-active' : ''}`}
                      onClick={() => setMode('preview')}
                    >
                      {t('skills.editor.preview')}
                    </button>
                  </div>
                ) : null}
              </div>

              {loadingFile === activeFile ? (
                <div className="ske-loading" role="status"><i className="ske-spinner" aria-hidden="true" />{t('skills.editor.fileLoading', { file: activeFile })}</div>
              ) : !activeLoaded ? (
                <div className="ske-loading">{t('skills.editor.fileLoading', { file: activeFile })}</div>
              ) : mode === 'preview' && fileKind(activeFile) === 'md' ? (
                <div className="ske-preview" data-testid="skill-editor-preview">
                  {frontmatter.valid ? (
                    <section className="ske-frontmatter" aria-label={t('skills.editor.meta')}>
                      <div className="ske-preview-label">{t('skills.editor.meta')}</div>
                      <dl>
                        {frontmatter.fields.map((field) => (
                          <div key={field.key}>
                            <dt className="mono">{field.key}</dt>
                            <dd>{field.value || '—'}</dd>
                          </div>
                        ))}
                      </dl>
                    </section>
                  ) : (
                    <div className="ske-frontmatter is-warning" role="status">
                      <Icon name="clock" size={13} />
                      <span>{t('skills.editor.frontmatterMissing')}</span>
                    </div>
                  )}
                  <div className="ske-preview-body">
                    <div className="ske-preview-label">{t('skills.editor.instructions')}</div>
                    {frontmatter.body.trim() ? <Markdown text={frontmatter.body} /> : <p className="ske-preview-empty">{t('skills.editor.empty')}</p>}
                  </div>
                </div>
              ) : (
                <div className="ske-editor-wrap">
                  <pre ref={gutterRef} className="ske-gutter mono" aria-hidden="true">{Array.from({ length: lineCount }, (_, index) => index + 1).join('\n')}</pre>
                  <textarea
                    className="ske-textarea mono"
                    data-testid="skill-editor-textarea"
                    aria-label={activeFile}
                    spellCheck={false}
                    value={activeContent}
                    onChange={(event) => {
                      const value = event.target.value
                      setDrafts((current) => ({ ...current, [activeFile]: value }))
                      setSavedFile('')
                      setError('')
                    }}
                    onScroll={(event) => {
                      if (gutterRef.current) gutterRef.current.scrollTop = event.currentTarget.scrollTop
                    }}
                  />
                </div>
              )}

              <footer className="ske-status">
                <span className="mono">{t('skills.editor.lines', { count: lineCount })}</span>
                <span>{activeDirty ? t('skills.editor.unsaved') : t('skills.editor.synced')}</span>
                <span className="ske-status-spacer" />
                <span className="mono">{t('skills.editor.shortcut')}</span>
              </footer>
            </div>
          </div>
        ) : (
          <div className="ske-loading">{t('skills.editor.loading')}</div>
        )}

        {confirmClose ? (
          <div className="ske-confirm-backdrop" role="presentation">
            <div className="ske-confirm" role="alertdialog" aria-modal="true" aria-labelledby="ske-confirm-title" aria-describedby="ske-confirm-body">
              <h3 id="ske-confirm-title">{t('skills.editor.unsavedTitle')}</h3>
              <p id="ske-confirm-body">{t('skills.editor.unsavedBody')}</p>
              <div className="ske-confirm-actions">
                <button type="button" className="skills-btn skills-btn-sm" onClick={() => setConfirmClose(false)}>{t('skills.editor.continue')}</button>
                <button type="button" className="skills-btn skills-btn-sm skills-btn-danger" data-testid="skill-editor-discard" onClick={onClose}>{t('skills.editor.discard')}</button>
              </div>
            </div>
          </div>
        ) : null}
      </section>
    </div>
  )
}
