// 设置 → 记忆.
//
// Two layers, on purpose:
//
// * 长期记忆 is injected into every turn. It is written by the user here, or by
//   the agent through `anvil-memory.mjs` when the user says 记住…, and the list
//   you see is exactly what the prompt will carry.
// * 会话记忆 is one conclusion per conversation, written by the host from the
//   assistant's own answer. It is a record to review, not an input: nothing in
//   this tab reaches the model until the user promotes it.
//
// That split is the answer to the usual failure of memory UIs — an invisible
// recall layer nobody can audit. Deleting here deletes the row the prompt reads.

import { useEffect, useMemo, useRef, useState } from 'react'
import { useI18n } from '../../i18n/LanguageProvider'
import type { MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import {
  clearMemories,
  deleteMemory,
  loadMemories,
  memoryError,
  saveMemory,
  setMemorySwitches,
  updateMemory,
  type MemoryKind,
  type MemoryOverview,
  type MemoryRow,
  type MemoryScope,
} from './memoryClient'
import MemorySkeleton from './MemorySkeleton'
import './memory.css'

const KINDS: Array<{ id: MemoryKind; key: MessageKey }> = [
  { id: 'preference', key: 'memory.kind.preference' },
  { id: 'fact', key: 'memory.kind.fact' },
  { id: 'constraint', key: 'memory.kind.constraint' },
  { id: 'workflow', key: 'memory.kind.workflow' },
]

const MAX_TEXT = 500

function day(value: string): string {
  return value.length >= 10 ? value.slice(0, 10) : value
}

function kindIcon(kind: MemoryKind): string {
  if (kind === 'preference') return 'sparkle'
  if (kind === 'fact') return 'file'
  if (kind === 'constraint') return 'shield'
  if (kind === 'workflow') return 'layers'
  return 'check'
}

function sourceIcon(source: string): string {
  if (source === 'agent') return 'message'
  if (source === 'session') return 'brain'
  return 'pen'
}

/** Grows a textarea with its content while keeping a scroll ceiling. */
function useAutoResize(value: string) {
  const ref = useRef<HTMLTextAreaElement | null>(null)
  useEffect(() => {
    const node = ref.current
    if (!node) return
    node.style.height = 'auto'
    if (node.scrollHeight > 0) node.style.height = `${Math.min(node.scrollHeight, 220)}px`
  }, [value])
  return ref
}

interface EditDraft {
  id: string
  text: string
  kind: MemoryKind
  pinned: boolean
}

export default function MemoryPanel() {
  const { t } = useI18n()
  const [overview, setOverview] = useState<MemoryOverview | null>(null)
  const [loading, setLoading] = useState(true)
  const [reloadToken, setReloadToken] = useState(0)
  const [query, setQuery] = useState('')
  const [tab, setTab] = useState<MemoryScope>('user')
  const [text, setText] = useState('')
  const [kind, setKind] = useState<MemoryKind>('preference')
  const [pinned, setPinned] = useState(false)
  const [editing, setEditing] = useState<EditDraft | null>(null)
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const [confirmClear, setConfirmClear] = useState(false)
  const requestSeq = useRef(0)
  const draftRef = useAutoResize(text)
  const editRef = useAutoResize(editing?.text ?? '')
  const editingId = editing?.id ?? ''

  const apply = (next: MemoryOverview) => {
    setOverview(next)
    setError('')
  }

  useEffect(() => {
    let active = true
    const seq = ++requestSeq.current
    setLoading(true)
    loadMemories()
      .then((next) => {
        if (!active || seq !== requestSeq.current) return
        apply(next)
        setLoading(false)
      })
      .catch((cause) => {
        if (!active || seq !== requestSeq.current) return
        setError(memoryError(cause))
        setLoading(false)
      })
    return () => {
      active = false
    }
  }, [reloadToken])

  useEffect(() => {
    if (editingId) editRef.current?.focus()
  }, [editingId, editRef])

  // Searching re-reads the ledger instead of filtering a stale copy: the agent
  // can add a memory mid-conversation, and the list has to be able to find it.
  // A sequence guard keeps a slow earlier search from overwriting the latest.
  const runSearch = (value: string) => {
    setQuery(value)
    setConfirmClear(false)
    const seq = ++requestSeq.current
    loadMemories(value.trim())
      .then((next) => {
        if (seq === requestSeq.current) apply(next)
      })
      .catch((cause) => {
        if (seq === requestSeq.current) setError(memoryError(cause))
      })
  }

  const rows = useMemo(
    () => (tab === 'user' ? overview?.user ?? [] : overview?.session ?? []),
    [overview, tab],
  )

  const run = async (work: () => Promise<MemoryOverview>, message: string): Promise<boolean> => {
    if (busy) return false
    setBusy(true)
    setError('')
    try {
      apply(await work())
      setNotice(message)
      return true
    } catch (cause) {
      setError(memoryError(cause))
      return false
    } finally {
      setBusy(false)
    }
  }

  const add = () => {
    const value = text.trim()
    if (!value || busy) return
    void run(
      () => saveMemory({ scope: 'user', kind, text: value, pinned }, query.trim() || undefined),
      t('memory.notice.saved'),
    ).then((ok) => {
      if (!ok) return
      setText('')
      setPinned(false)
    })
  }

  const saveEdit = (row: MemoryRow) => {
    if (!editing || busy) return
    const value = editing.text.trim()
    if (!value) return
    void run(
      () =>
        updateMemory(
          row.id,
          { text: value, kind: editing.kind, pinned: editing.pinned },
          query.trim() || undefined,
        ),
      t('memory.notice.updated'),
    ).then((ok) => {
      if (ok) setEditing(null)
    })
  }

  /** Promote = copy into 长期记忆, then drop the session row it came from. */
  const promote = async (row: MemoryRow) => {
    if (busy) return
    setBusy(true)
    setError('')
    try {
      apply(await saveMemory({ scope: 'user', kind: 'fact', text: row.text }, query.trim() || undefined))
      apply(await deleteMemory(row.id, query.trim() || undefined))
      setTab('user')
      setNotice(t('memory.notice.promoted'))
    } catch (cause) {
      setError(memoryError(cause))
    } finally {
      setBusy(false)
    }
  }

  const retry = () => {
    setError('')
    setLoading(true)
    setReloadToken((value) => value + 1)
  }

  if (!overview) {
    return (
      <div className="st-stack memory-panel" data-testid="memory-panel">
        {loading ? (
          <MemorySkeleton />
        ) : (
          <div className="card memory-state-card" data-testid="memory-unavailable">
            <div className="memory-state-icon is-error">
              <Icon name="alert" size={22} />
            </div>
            <h3>{t('memory.error.title')}</h3>
            <p className="memory-state-error" role="alert" data-testid="memory-error">
              {error}
            </p>
            <button type="button" className="st-btn st-btn-sm" onClick={retry}>
              <Icon name="refresh" size={12} />
              {t('memory.retry')}
            </button>
          </div>
        )}
      </div>
    )
  }

  const switches = overview.settings

  return (
    <div className="st-stack memory-panel" data-testid="memory-panel">
      {notice ? (
        <div className="st-notice-bar is-ok" role="status" data-testid="memory-notice">
          <Icon name="check" size={12} />
          <span className="st-notice-text">{notice}</span>
        </div>
      ) : null}
      {error ? (
        <div className="st-notice-bar is-error" role="alert" data-testid="memory-error">
          <Icon name="alert" size={12} />
          <span className="st-notice-text">{error}</span>
        </div>
      ) : null}

      <section className="card memory-hero">
        <div className="memory-hero-top">
          <div className="memory-hero-icon">
            <Icon name="brain" size={20} />
          </div>
          <div className="memory-hero-copy">
            <h3>{t('memory.title')}</h3>
            <p>{t('memory.sub')}</p>
          </div>
        </div>
        <div className="memory-stats">
          <div className="memory-stat is-user">
            <span className="memory-stat-label">
              <Icon name="layers" size={11} />
              {t('memory.stats.user')}
            </span>
            <span className="memory-stat-value">{overview.counts.user}</span>
          </div>
          <div className="memory-stat is-session">
            <span className="memory-stat-label">
              <Icon name="message" size={11} />
              {t('memory.stats.session')}
            </span>
            <span className="memory-stat-value">{overview.counts.session}</span>
          </div>
          <div className="memory-stat is-enabled">
            <span className="memory-stat-label">
              <Icon name="check" size={11} />
              {t('memory.stats.enabled')}
            </span>
            <span className="memory-stat-value">{overview.counts.enabled}</span>
          </div>
        </div>
      </section>

      <div className="memory-switches">
        <div className={`card memory-switch-card${switches.inject ? ' is-on' : ''}`}>
          <div className="memory-switch-icon">
            <Icon name="sparkle" size={15} />
          </div>
          <div className="memory-switch-copy">
            <div className="memory-switch-title">{t('memory.switch.inject')}</div>
            <div className="memory-switch-sub">{t('memory.switch.injectSub')}</div>
          </div>
          <button
            type="button"
            className="st-switch"
            role="switch"
            aria-checked={switches.inject}
            aria-label={t('memory.switch.inject')}
            data-testid="memory-switch-inject"
            disabled={busy}
            onClick={() =>
              void run(
                () => setMemorySwitches({ inject: !switches.inject }),
                t('memory.notice.switched'),
              )
            }
          >
            <span />
          </button>
        </div>

        <div className={`card memory-switch-card${switches.recordSessions ? ' is-on' : ''}`}>
          <div className="memory-switch-icon">
            <Icon name="clock" size={15} />
          </div>
          <div className="memory-switch-copy">
            <div className="memory-switch-title">{t('memory.switch.record')}</div>
            <div className="memory-switch-sub">{t('memory.switch.recordSub')}</div>
          </div>
          <button
            type="button"
            className="st-switch"
            role="switch"
            aria-checked={switches.recordSessions}
            aria-label={t('memory.switch.record')}
            data-testid="memory-switch-record"
            disabled={busy}
            onClick={() =>
              void run(
                () => setMemorySwitches({ recordSessions: !switches.recordSessions }),
                t('memory.notice.switched'),
              )
            }
          >
            <span />
          </button>
        </div>
      </div>

      <section className="card memory-list-card" data-testid="memory-list-card">
        <div className="card-head memory-list-head">
          <div className="memory-list-title">
            <h3>{t('memory.list.title')}</h3>
            <span className="card-head-sub">
              {t('memory.countHint', { enabled: overview.counts.enabled })}
            </span>
          </div>
          <div className="memory-toolbar">
            <label className="memory-search">
              <span className="memory-search-icon">
                <Icon name="search" size={13} />
              </span>
              <input
                value={query}
                placeholder={t('memory.search')}
                aria-label={t('memory.search')}
                data-testid="memory-search"
                onChange={(event) => runSearch(event.target.value)}
              />
            </label>
            <button
              type="button"
              className={`st-btn st-btn-sm memory-clear-btn${confirmClear ? ' is-confirming' : ''}`}
              data-testid="memory-clear"
              disabled={busy || rows.length === 0}
              onClick={() => {
                if (!confirmClear) {
                  setConfirmClear(true)
                  return
                }
                setConfirmClear(false)
                void run(
                  () => clearMemories(tab, query.trim() || undefined),
                  t('memory.notice.cleared'),
                )
              }}
            >
              <Icon name="trash" size={12} />
              {confirmClear ? t('memory.clearConfirm') : t('memory.clear')}
            </button>
          </div>
        </div>

        <div className="memory-tabs" role="tablist" aria-label={t('memory.list.title')}>
          {(['user', 'session'] as MemoryScope[]).map((scope) => (
            <button
              key={scope}
              type="button"
              role="tab"
              aria-selected={tab === scope}
              className={`memory-tab${tab === scope ? ' is-active' : ''}`}
              data-testid={`memory-tab-${scope}`}
              onClick={() => {
                setTab(scope)
                setConfirmClear(false)
                setEditing(null)
              }}
            >
              {t(scope === 'user' ? 'memory.tab.user' : 'memory.tab.session', {
                count: scope === 'user' ? overview.counts.user : overview.counts.session,
              })}
            </button>
          ))}
          <span className="memory-tabs-hint">
            {t('memory.countHint', { enabled: overview.counts.enabled })}
          </span>
        </div>

        {tab === 'user' ? (
          <div className="memory-compose">
            <div className="memory-compose-head">
              <span className="memory-compose-title">{t('memory.compose.title')}</span>
              <span className="memory-shortcut">{t('memory.shortcutHint')}</span>
            </div>
            <textarea
              ref={draftRef}
              className="memory-textarea"
              value={text}
              placeholder={t('memory.placeholder')}
              aria-label={t('memory.placeholder')}
              data-testid="memory-draft-text"
              rows={2}
              maxLength={MAX_TEXT}
              onChange={(event) => setText(event.target.value)}
              onKeyDown={(event) => {
                if (
                  event.key === 'Enter' &&
                  (event.metaKey || event.ctrlKey) &&
                  !event.nativeEvent.isComposing
                ) {
                  event.preventDefault()
                  add()
                }
              }}
            />
            <div className="memory-compose-row">
              <label className="memory-field">
                <span>{t('memory.kindLabel')}</span>
                <select
                  className="st-select memory-select"
                  value={kind}
                  aria-label={t('memory.kindLabel')}
                  data-testid="memory-draft-kind"
                  onChange={(event) => setKind(event.target.value as MemoryKind)}
                >
                  {KINDS.map((entry) => (
                    <option key={entry.id} value={entry.id}>
                      {t(entry.key)}
                    </option>
                  ))}
                </select>
              </label>
              <label className={`memory-pin${pinned ? ' is-on' : ''}`}>
                <input
                  type="checkbox"
                  checked={pinned}
                  aria-label={t('memory.pin')}
                  data-testid="memory-draft-pinned"
                  onChange={(event) => setPinned(event.target.checked)}
                />
                <Icon name="pin" size={11} />
                {t('memory.pin')}
              </label>
              <span className="memory-char-count">
                {t('memory.charCount', { count: text.length, max: MAX_TEXT })}
              </span>
              <button
                type="button"
                className="st-btn st-btn-sm st-btn-primary"
                data-testid="memory-save"
                disabled={busy || !text.trim()}
                onClick={add}
              >
                <Icon name="plus" size={12} />
                {t('memory.save')}
              </button>
            </div>
            <p className="st-hint memory-hint">{t('memory.hint.user')}</p>
          </div>
        ) : (
          <p className="st-hint memory-session-hint">
            <span className="memory-session-hint-icon">
              <Icon name="message" size={13} />
            </span>
            <span>{t('memory.hint.session')}</span>
          </p>
        )}

        {rows.length === 0 ? (
          <div className="memory-empty" data-testid="memory-empty">
            <div className="memory-empty-icon">
              <Icon name={tab === 'user' ? 'brain' : 'message'} size={20} />
            </div>
            <p className="memory-empty-title">
              {t(tab === 'user' ? 'memory.empty.user' : 'memory.empty.session')}
            </p>
            <p className="memory-empty-guide">
              {t(tab === 'user' ? 'memory.empty.userGuide' : 'memory.empty.sessionGuide')}
            </p>
          </div>
        ) : (
          <ul className="memory-list" data-testid="memory-rows">
            {rows.map((row) => (
              <li
                key={row.id}
                className={`memory-row${row.pinned ? ' is-pinned' : ''}${row.enabled ? '' : ' is-off'}`}
                data-testid="memory-row"
                data-kind={row.kind}
                data-pinned={row.pinned ? 'true' : 'false'}
                data-enabled={row.enabled ? 'true' : 'false'}
              >
                <div className="memory-row-head">
                  <span className={`memory-kind is-${row.kind}`}>
                    <Icon name={kindIcon(row.kind)} size={11} />
                    {t(`memory.kind.${row.kind}` as MessageKey)}
                  </span>
                  {row.pinned ? (
                    <span className="memory-chip is-pinned">
                      <Icon name="pin" size={10} />
                      {t('memory.pinned')}
                    </span>
                  ) : null}
                  {!row.enabled ? (
                    <span className="memory-chip is-off">
                      <Icon name="pause" size={10} />
                      {t('memory.disabled')}
                    </span>
                  ) : null}
                  <span className="memory-row-date">
                    <Icon name="clock" size={10} />
                    <time dateTime={row.updatedAt}>{day(row.updatedAt)}</time>
                  </span>
                </div>

                <div className="memory-row-body">
                  {editing?.id === row.id ? (
                    <div
                      className="memory-edit"
                      onKeyDown={(event) => {
                        if (event.key === 'Escape') {
                          event.preventDefault()
                          event.stopPropagation()
                          setEditing(null)
                        }
                      }}
                    >
                      <div className="memory-edit-head">
                        <span className="memory-edit-title">
                          <Icon name="pen" size={12} />
                          {t('memory.edit.title')}
                        </span>
                        <span className="memory-edit-sub">{t('memory.edit.sub')}</span>
                      </div>
                      <textarea
                        ref={editRef}
                        className="memory-textarea"
                        rows={2}
                        value={editing.text}
                        maxLength={MAX_TEXT}
                        aria-label={t('memory.edit.textLabel')}
                        data-testid="memory-edit-text"
                        onChange={(event) =>
                          setEditing({ ...editing, text: event.target.value })
                        }
                        onKeyDown={(event) => {
                          if (
                            event.key === 'Enter' &&
                            (event.metaKey || event.ctrlKey) &&
                            !event.nativeEvent.isComposing
                          ) {
                            event.preventDefault()
                            saveEdit(row)
                          }
                        }}
                      />
                      <div className="memory-edit-controls">
                        <label className="memory-field">
                          <span>{t('memory.kindLabel')}</span>
                          <select
                            className="st-select memory-select"
                            value={editing.kind}
                            aria-label={t('memory.kindLabel')}
                            data-testid="memory-edit-kind"
                            onChange={(event) =>
                              setEditing({
                                ...editing,
                                kind: event.target.value as MemoryKind,
                              })
                            }
                          >
                            {KINDS.map((entry) => (
                              <option key={entry.id} value={entry.id}>
                                {t(entry.key)}
                              </option>
                            ))}
                          </select>
                        </label>
                        <label className={`memory-pin${editing.pinned ? ' is-on' : ''}`}>
                          <input
                            type="checkbox"
                            checked={editing.pinned}
                            aria-label={t('memory.pin')}
                            data-testid="memory-edit-pin"
                            onChange={(event) =>
                              setEditing({ ...editing, pinned: event.target.checked })
                            }
                          />
                          <Icon name="pin" size={11} />
                          {t('memory.pin')}
                        </label>
                        <span className="memory-char-count">
                          {t('memory.charCount', { count: editing.text.length, max: MAX_TEXT })}
                        </span>
                      </div>
                      <div className="memory-edit-actions">
                        <button
                          type="button"
                          className="st-btn st-btn-sm"
                          onClick={() => setEditing(null)}
                        >
                          {t('memory.cancel')}
                        </button>
                        <button
                          type="button"
                          className="st-btn st-btn-sm st-btn-primary"
                          data-testid="memory-edit-save"
                          disabled={busy || !editing.text.trim()}
                          onClick={() => saveEdit(row)}
                        >
                          <Icon name="check" size={12} />
                          {t('memory.save')}
                        </button>
                      </div>
                    </div>
                  ) : (
                    <p className={`memory-text${row.enabled ? '' : ' is-off'}`}>{row.text}</p>
                  )}
                </div>

                <div className="memory-row-foot">
                  <div className="memory-meta">
                    <span className="memory-meta-item">
                      <Icon name={sourceIcon(row.source)} size={11} />
                      {t(`memory.source.${row.source}` as MessageKey)}
                    </span>
                    {row.sessionTitle ? (
                      <span className="memory-meta-item is-session" title={row.sessionTitle}>
                        <Icon name="message" size={11} />
                        <span>{row.sessionTitle}</span>
                      </span>
                    ) : null}
                    {row.agentId ? (
                      <span className="memory-meta-item">
                        <Icon name="bot" size={11} />
                        {row.agentId}
                      </span>
                    ) : null}
                  </div>
                  <div className="memory-actions">
                    {tab === 'session' ? (
                      <button
                        type="button"
                        className="st-btn st-btn-sm memory-promote"
                        data-testid="memory-promote"
                        disabled={busy}
                        onClick={() => void promote(row)}
                      >
                        <Icon name="upload" size={12} />
                        {t('memory.promote')}
                      </button>
                    ) : null}
                    <button
                      type="button"
                      className="memory-action-btn"
                      aria-label={t('memory.pin')}
                      aria-pressed={row.pinned}
                      title={t('memory.pin')}
                      disabled={busy}
                      onClick={() =>
                        void run(
                          () =>
                            updateMemory(
                              row.id,
                              { pinned: !row.pinned },
                              query.trim() || undefined,
                            ),
                          t('memory.notice.updated'),
                        )
                      }
                    >
                      <Icon name="pin" size={13} />
                      <span>{t('memory.pin')}</span>
                    </button>
                    <button
                      type="button"
                      className="memory-action-btn"
                      aria-label={row.enabled ? t('memory.disable') : t('memory.enable')}
                      title={row.enabled ? t('memory.disable') : t('memory.enable')}
                      disabled={busy}
                      onClick={() =>
                        void run(
                          () =>
                            updateMemory(
                              row.id,
                              { enabled: !row.enabled },
                              query.trim() || undefined,
                            ),
                          t('memory.notice.updated'),
                        )
                      }
                    >
                      <Icon name={row.enabled ? 'pause' : 'eye'} size={13} />
                      <span>{row.enabled ? t('memory.disable') : t('memory.enable')}</span>
                    </button>
                    <button
                      type="button"
                      className="memory-action-btn"
                      aria-label={t('memory.edit')}
                      title={t('memory.edit')}
                      disabled={busy}
                      onClick={() =>
                        setEditing({
                          id: row.id,
                          text: row.text,
                          kind: row.kind,
                          pinned: row.pinned,
                        })
                      }
                    >
                      <Icon name="pen" size={13} />
                      <span>{t('memory.edit')}</span>
                    </button>
                    <button
                      type="button"
                      className="memory-action-btn is-danger"
                      aria-label={t('memory.delete')}
                      title={t('memory.delete')}
                      disabled={busy}
                      onClick={() =>
                        void run(
                          () => deleteMemory(row.id, query.trim() || undefined),
                          t('memory.notice.deleted'),
                        )
                      }
                    >
                      <Icon name="trash" size={13} />
                      <span>{t('memory.delete')}</span>
                    </button>
                  </div>
                </div>
              </li>
            ))}
          </ul>
        )}
        <p className="st-hint memory-path" title={overview.database}>
          <Icon name="database" size={11} />
          <span>{t('memory.path', { path: overview.database })}</span>
        </p>
      </section>
    </div>
  )
}
