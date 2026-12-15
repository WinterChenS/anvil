// Settings → Agent, live mode.
//
// This is the prototype's five-tab agent page, wired to the real catalog and
// the real session ledger. Everything the user can change is saved; the persona
// fields (system prompt, thinking, tools, skills, model, runtime) are also what
// `session_open` resolves and the pi adapter puts on the command line. Fields
// the runtime has no switch for are saved too, but the page says so rather than
// showing a switch that changes nothing.

import { useEffect, useMemo, useRef, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import type { MessageKey } from '../../i18n/catalogue'
import {
  AGENT_AVATARS,
  agentToDraft,
  blankAgentDraft,
  deleteCatalogAgent,
  loadAgentRuns,
  loadProviders,
  loadSubagentOverview,
  normalizeAgent,
  saveCatalogAgent,
  type AgentRun,
  type CatalogAgent,
  type CatalogAgentDraft,
  type CatalogModel,
  type CatalogRuntime,
  type CatalogSkill,
  type SubagentOverview,
  type SubagentRowState,
} from '../../catalog/client'
import { formatTokens } from '../../catalog/tokens'
import { useCatalog } from '../../catalog/useCatalog'
import Icon from '../../shell/Icon'
import AgentAvatar from '../../shell/AgentAvatar'
import { THINKING_LABELS, supportedThinkingLevels } from '../../shell/thinking'
import { ROUTES_BY_ID } from '../../shell/routes'
import './agents.css'

type AgentTab = 'basic' | 'prompt' | 'sub' | 'perm' | 'runs'
type Thinking = CatalogAgent['thinking']
type Permission = CatalogAgent['permission']

interface Editor {
  /** `null` while the user is creating a new agent. */
  id: string | null
  draft: CatalogAgentDraft
  /** The draft as it was opened: what saving would replace, so the difference
   *  between the two is exactly what is not on disk yet. */
  base: CatalogAgentDraft
}

/** Which field a rejected save sends the cursor to. */
type FocusField = 'name' | 'slug' | 'description' | 'model'

const ARRAY_FIELDS = ['tools', 'skills'] as const

/** Whether two drafts would write the same bot.
 *
 *  Tools and skills are compared as sets: the order they were ticked in is not
 *  part of what the host stores, and a re-ordered list is not a change. */
function sameDraft(left: CatalogAgentDraft, right: CatalogAgentDraft): boolean {
  const asSet = (values: string[]) => [...values].sort().join('\u0000')
  const keys = Object.keys(left) as Array<keyof CatalogAgentDraft>
  for (const key of keys) {
    if ((ARRAY_FIELDS as readonly string[]).includes(key)) continue
    if (left[key] !== right[key]) return false
  }
  return ARRAY_FIELDS.every((key) => asSet(left[key] ?? []) === asSet(right[key] ?? []))
}

const PERMISSIONS: Array<{ id: Permission; label: MessageKey; desc: MessageKey }> = [
  { id: 'readonly', label: 'agents.perm.readonly', desc: 'agents.perm.readonlyDesc' },
  { id: 'medium', label: 'agents.perm.medium', desc: 'agents.perm.mediumDesc' },
  { id: 'high', label: 'agents.perm.high', desc: 'agents.perm.highDesc' },
  { id: 'full', label: 'agents.perm.full', desc: 'agents.perm.fullDesc' },
]
const PERMISSION_KEYS: Record<Permission, MessageKey> = {
  readonly: 'chat.composer.permission.readonly',
  medium: 'chat.composer.permission.medium',
  high: 'chat.composer.permission.high',
  full: 'chat.composer.permission.full',
}
const POLICIES: Array<{ id: CatalogAgent['delegationPolicy']; key: MessageKey }> = [
  { id: 'auto', key: 'agents.sub.policy.auto' },
  { id: 'explicit', key: 'agents.sub.policy.explicit' },
  { id: 'never', key: 'agents.sub.policy.never' },
]
const VARIABLES = ['{{repo_path}}', '{{model}}', '{{agent}}', '{{date}}']

/** pi's built-in tools, labelled with the prototype's copy and risk levels. */
const TOOLS: Array<{ name: string; desc: MessageKey; risk: 'low' | 'medium' | 'high' }> = [
  { name: 'read', desc: 'agents.tool.read.desc', risk: 'low' },
  { name: 'grep', desc: 'agents.tool.search.desc', risk: 'low' },
  { name: 'find', desc: 'agents.tool.search.desc', risk: 'low' },
  { name: 'ls', desc: 'agents.tool.search.desc', risk: 'low' },
  { name: 'write', desc: 'agents.tool.write.desc', risk: 'medium' },
  { name: 'edit', desc: 'agents.tool.write.desc', risk: 'medium' },
  { name: 'bash', desc: 'agents.tool.shell.desc', risk: 'high' },
  // Registered by the runtime's own extension, not built in. Named here so a
  // narrowed tool list does not silently hide delegation from the model.
  { name: 'subagent', desc: 'agents.tool.subagent.desc', risk: 'medium' },
]
const RISK_KEYS = {
  low: 'agents.risk.low',
  medium: 'agents.risk.medium',
  high: 'agents.risk.high',
} as const

function useNarrow() {
  const [narrow, setNarrow] = useState(() =>
    typeof window.matchMedia === 'function' ? window.matchMedia('(max-width: 900px)').matches : false,
  )
  useEffect(() => {
    if (typeof window.matchMedia !== 'function') return
    const query = window.matchMedia('(max-width: 900px)')
    const update = () => setNarrow(query.matches)
    update()
    query.addEventListener?.('change', update)
    return () => query.removeEventListener?.('change', update)
  }, [])
  return narrow
}

function Switch({
  checked,
  onChange,
  label,
  testId,
}: {
  checked: boolean
  onChange: () => void
  label: string
  testId?: string
}) {
  return (
    <button
      type="button"
      className="agents-switch"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      data-testid={testId}
      onClick={onChange}
    >
      <span />
    </button>
  )
}

export default function AgentsLive() {
  const { t } = useI18n()
  const navigate = useNavigate()
  const catalog = useCatalog(true)
  const snapshot = catalog.snapshot
  const narrow = useNarrow()
  const agents = (snapshot?.agents ?? []).map(normalizeAgent)
  const runtimes = useMemo<CatalogRuntime[]>(
    () => (snapshot?.runtimes ?? []).filter((runtime) => runtime.status !== 'not_installed'),
    [snapshot],
  )
  const modelsFor = (runtimeId: string): CatalogModel[] =>
    (snapshot?.models ?? []).filter((model) => model.runtimeId === runtimeId)
  const skillsFor = (runtimeId: string): CatalogSkill[] =>
    (snapshot?.skills ?? []).filter((skill) => skill.runtimeId === runtimeId && skill.state !== 'broken')

  const [editorState, setEditorState] = useState<Editor | null>(null)
  /** Edits that are not on disk yet, kept per bot: switching to another row and
   *  back must not silently drop them. */
  const [unsaved, setUnsaved] = useState<Record<string, CatalogAgentDraft>>({})
  /** The field a rejected save hands the cursor to, and a counter so asking for
   *  the same field twice still moves it. */
  const [focusField, setFocusField] = useState<{ field: FocusField; at: number } | null>(null)
  const errorBar = useRef<HTMLDivElement | null>(null)
  const [errorAt, setErrorAt] = useState(0)
  const [tab, setTab] = useState<AgentTab>('basic')
  const [query, setQuery] = useState('')
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const [saving, setSaving] = useState(false)
  const [confirming, setConfirming] = useState<string | null>(null)
  const [mobilePane, setMobilePane] = useState<'list' | 'detail'>('detail')
  const [runs, setRuns] = useState<AgentRun[]>([])
  const [overview, setOverview] = useState<SubagentOverview | null>(null)
  const [runsState, setRunsState] = useState<'idle' | 'loading' | 'ready' | 'error'>('idle')
  /**
   * pi's auto-compaction switch, read from its own `settings.json`.
   *
   * It is one switch for the whole install — every bot reads it — so this page
   * shows it and does not pretend a bot owns it. `null` is "this build could not
   * ask" (a browser, say), which the line says instead of inventing a state.
   */
  const [compactionEnabled, setCompactionEnabled] = useState<boolean | null>(null)

  useEffect(() => {
    let alive = true
    void (async () => {
      try {
        const providers = await loadProviders()
        if (alive) setCompactionEnabled(providers.compactionEnabled ?? true)
      } catch {
        if (alive) setCompactionEnabled(null)
      }
    })()
    return () => {
      alive = false
    }
  }, [])

  const mainAgents = agents.filter((agent) => agent.groupKind !== 'sub')
  const subAgents = agents.filter((agent) => agent.groupKind === 'sub')
  const needle = query.trim().toLowerCase()
  const matches = (agent: CatalogAgent) =>
    !needle ||
    `${agent.name} ${agent.slug} ${agent.description} ${agent.modelId}`.toLowerCase().includes(needle)

  // The prototype always shows a selected detail pane. Derive the initial
  // selection during render instead of in an effect: the first paint after the
  // catalog arrives must already have the tabs, not one frame of an empty pane.
  const editor: Editor | null =
    editorState ??
    (agents.length > 0
      ? { id: agents[0].id, draft: agentToDraft(agents[0]), base: agentToDraft(agents[0]) }
      : null)

  useEffect(() => {
    if (tab !== 'runs' || !editor?.id) return
    let alive = true
    setRunsState('loading')
    loadAgentRuns(editor.id, 20, editor.draft.slug)
      .then((rows) => {
        if (!alive) return
        setRuns(rows)
        setRunsState('ready')
      })
      .catch(() => {
        if (alive) setRunsState('error')
      })
    return () => {
      alive = false
    }
  }, [tab, editor?.id, editor?.draft.slug, notice])

  // Which sub agents pi can be asked for right now. Read-only: saving an agent
  // is what writes the file, so this refreshes after every save/delete.
  const subCount = subAgents.length
  useEffect(() => {
    let alive = true
    loadSubagentOverview()
      .then((next) => {
        if (alive) setOverview(next)
      })
      .catch(() => {
        if (alive) setOverview(null)
      })
    return () => {
      alive = false
    }
  }, [subCount, notice])

  const patch = (change: Partial<CatalogAgentDraft>) =>
    setEditorState((current) => {
      const base = current ?? editor
      return base ? { ...base, draft: { ...base.draft, ...change } } : current
    })

  /** Park the open draft if it has unsaved edits, so another row can be opened. */
  const stash = () => {
    const current = editorState
    if (!current?.id || sameDraft(current.draft, current.base)) return
    const id = current.id
    const parked = current.draft
    setUnsaved((previous) => ({ ...previous, [id]: parked }))
  }

  const select = (agent: CatalogAgent) => {
    // Re-opening the row that is already open (the narrow layout goes back to
    // the list and returns) must not discard what was typed on it.
    const reopened = editorState?.id === agent.id ? editorState : null
    stash()
    const opened = agentToDraft(agent)
    // A row that was edited and left without saving reopens with those edits.
    setEditorState({
      id: agent.id,
      draft: reopened?.draft ?? unsaved[agent.id] ?? opened,
      base: opened,
    })
    setTab('basic')
    setNotice('')
    setError('')
    setMobilePane('detail')
  }

  const begin = (groupKind: 'main' | 'sub' = 'main') => {
    stash()
    // One runtime is bundled with the app, so a new bot is bound to it instead of
    // asking a question with a single honest answer. A saved bot keeps whatever
    // runtime it already had; editing must not rewrite it behind the reader.
    const runtimeId = runtimes.some((runtime) => runtime.runtimeId === 'pi')
      ? 'pi'
      : runtimes[0]?.runtimeId ?? 'pi'
    const draft: CatalogAgentDraft = {
      ...blankAgentDraft(),
      runtimeId,
      modelId: modelsFor(runtimeId)[0]?.modelId ?? '',
      groupKind,
      // A sub agent cannot own another sub agent in pi. If one is selected,
      // put the new child under its parent (or the default main agent) instead
      // of filing it under a row that can never delegate.
      delegatedFrom:
        groupKind === 'sub'
          ? editor && editor.draft.groupKind === 'sub'
            ? editor.draft.delegatedFrom || 'default'
            : editor?.id ?? 'default'
          : '',
    }
    setEditorState({ id: null, draft, base: draft })
    setTab('basic')
    setNotice('')
    setError('')
    setMobilePane('detail')
  }

  /** A save that stopped on a field: say why and put the cursor in it. */
  const reject = (field: FocusField, message: string) => {
    setError(message)
    // The field that stopped the save is the one to fix; the basic tab holds
    // the name, the slug, the description and the model, so show it first.
    setTab('basic')
    setFocusField({ field, at: Date.now() })
  }

  const save = async () => {
    if (!editor) return
    const { draft } = editor
    if (!draft.name.trim()) {
      reject('name', t('agents.live.nameRequired'))
      return
    }
    if (!draft.slug.trim()) {
      reject('slug', t('agents.validation.slugRequired'))
      return
    }
    if (!/^[a-z0-9-]+$/.test(draft.slug)) {
      reject('slug', t('agents.validation.slugInvalid'))
      return
    }
    if (draft.groupKind === 'sub' && !draft.description.trim()) {
      // The description is the whole selection input: pi drops a file without
      // one, and the parent has nothing to choose the agent by.
      reject('description', t('agents.validation.subDescription'))
      return
    }
    if (!draft.modelId) {
      // The runtime is the bundled one; the only binding left to choose is the
      // model, so that is the one the error names.
      reject('model', t('agents.validation.modelRequired'))
      return
    }
    setSaving(true)
    setError('')
    try {
      const next = await saveCatalogAgent(draft)
      catalog.apply(next)
      // Never fall back to `agents[0]`: after a failed lookup that would leave
      // the user editing the default main agent while believing the sub agent
      // was just saved. Keep the exact row that was open, or the old editor.
      const saved =
        next.agents.find((agent) => agent.id === draft.id) ??
        next.agents.find((agent) => agent.slug === draft.slug) ??
        null
      if (saved && (saved.id === editor.id || saved.slug === draft.slug)) {
        const asSaved = agentToDraft(saved)
        // The edits are on disk now: nothing left to restore, and the row as
        // saved is the new baseline.
        setUnsaved((previous) => {
          const rest = { ...previous }
          delete rest[saved.id]
          if (draft.id) delete rest[draft.id]
          return rest
        })
        setEditorState({ id: saved.id, draft: asSaved, base: asSaved })
      } else {
        setEditorState(editor)
      }
      setNotice(t('agents.live.savedPersona'))
    } catch (cause) {
      // The fields stay as they are: nothing was written, and retyping a
      // persona because the host refused it is the failure this page cannot
      // afford. The banner holds the reason and takes the focus with it.
      setError(cause instanceof Error ? cause.message : String(cause))
      setErrorAt((count) => count + 1)
    } finally {
      setSaving(false)
    }
  }

  const remove = async () => {
    if (!editor?.id) return
    if (confirming !== editor.id) {
      setConfirming(editor.id)
      return
    }
    setConfirming(null)
    setSaving(true)
    setError('')
    try {
      const next = await deleteCatalogAgent(editor.id)
      catalog.apply(next)
      setEditorState(null)
      setNotice(t('agents.live.deleted'))
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause))
      setErrorAt((count) => count + 1)
    } finally {
      setSaving(false)
    }
  }

  /** A sub agent's enable switch writes that agent's row, not the open draft. */
  const toggleSubAgent = async (agent: CatalogAgent) => {
    setError('')
    try {
      const next = await saveCatalogAgent({ ...agentToDraft(agent), enabled: !agent.enabled })
      catalog.apply(next)
      setNotice(t('agents.live.savedPersona'))
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause))
    }
  }

  const draft = editor?.draft ?? null
  /** Anything typed but not written. The save button is weighed by this, and the
   *  hero says it in words so a reader knows the row is not what is on screen. */
  const dirty = editor ? !sameDraft(editor.draft, editor.base) : false

  // A rejected save left its reason in the banner: the cursor follows it. Field
  // errors go to the field itself, which the same handler has already shown.
  useEffect(() => {
    if (errorAt === 0) return
    errorBar.current?.focus()
  }, [errorAt])
  const selected = editor?.id ? agents.find((agent) => agent.id === editor.id) ?? null : null
  // Delegation policy belongs to the parent. A sub agent cannot have children
  // of its own in pi, so the 子 Agent tab must not list the selected sub agent
  // as if it were one, and must not offer controls that edit the wrong row.
  const nestedSub = draft?.groupKind === 'sub'
  const subRows = subAgents.filter((agent) => {
    if (agent.id === editor?.id) return false
    if (nestedSub) return agent.delegatedFrom === editor?.id
    return agent.delegatedFrom === editor?.id || !agent.delegatedFrom
  })
  const subStates = new Map((overview?.rows ?? []).map((row) => [row.slug, row]))
  const draftModels = draft ? modelsFor(draft.runtimeId) : []
  const draftSkills = draft ? skillsFor(draft.runtimeId) : []
  const tabs: Array<{ id: AgentTab; label: string }> = [
    { id: 'basic', label: t('agents.tab.basic') },
    { id: 'prompt', label: t('agents.tab.prompt') },
    { id: 'sub', label: t('agents.tab.sub', { count: nestedSub ? subRows.length : subAgents.length }) },
    { id: 'perm', label: t('agents.tab.perm') },
    { id: 'runs', label: t('agents.tab.runs') },
  ]

  return (
    <section className="agents-page" data-testid="agents-page" data-mode="live">
      <span className="sr-only" id="route-marker" data-testid="page-marker">
        {ROUTES_BY_ID.get('agents')?.marker}
      </span>
      <div className="agents-page-head">
        <div>
          <h1>{t('agents.title')}</h1>
          <p>{t('agents.description')}</p>
        </div>
        <div className="agents-head-actions">
          <button
            type="button"
            className="agents-btn"
            disabled
            title={t('agents.action.unavailable')}
            data-testid="agent-import"
          >
            <Icon name="upload" size={14} />
            {t('agents.import')}
          </button>
          {/* Secondary weight: creating a bot is a different job from finishing
              the one in the editor, and only one of them can be the loud one. */}
          <button
            type="button"
            className="agents-btn"
            data-testid="agents-live-new"
            disabled={saving || runtimes.length === 0}
            onClick={() => begin('main')}
          >
            <Icon name="plus" size={14} />
            {t('agents.new')}
          </button>
        </div>
      </div>

      {notice ? (
        <div className="agents-notice-bar" role="status" data-testid="agents-live-notice">
          {notice}
        </div>
      ) : null}
      {error ? (
        <div
          className="agents-notice-bar is-error"
          role="alert"
          data-testid="agents-live-error"
          // The reason a save was refused lands here, so the cursor has to be
          // able to reach it (and be moved to it by the save that failed).
          ref={errorBar}
          tabIndex={-1}
        >
          {error}
        </div>
      ) : null}

      {catalog.status === 'unavailable' ? (
        <p className="agents-list-empty">{t('agents.live.unavailable')}</p>
      ) : catalog.status === 'loading' && !snapshot ? (
        <p className="agents-list-empty">{t('agents.live.loading')}</p>
      ) : (
        <div
          className="agents-layout"
          data-mobile-pane={narrow ? mobilePane : 'both'}
          data-testid="agents-layout"
        >
          <section className="agents-list-card" data-testid="agents-list" aria-label={t('agents.title')}>
            <label className="agents-filter">
              <Icon name="search" size={12} />
              <input
                data-testid="agent-filter"
                type="search"
                value={query}
                placeholder={t('agents.searchPlaceholder')}
                aria-label={t('agents.searchLabel')}
                onChange={(event) => setQuery(event.target.value)}
              />
            </label>
            <div data-testid="agents-live-list">
            <div className="agents-group-label">{t('agents.group.main', { count: mainAgents.length })}</div>
            {mainAgents.filter(matches).map((agent) => (
              <AgentRow
                key={agent.id}
                agent={agent}
                active={editor?.id === agent.id}
                onSelect={() => select(agent)}
              />
            ))}
            <div className="agents-group-label agents-group-sub">
              <span>{t('agents.group.sub', { count: subAgents.length })}</span>
              <button
                type="button"
                className="agents-iconbtn"
                aria-label={t('agents.addSub')}
                onClick={() => begin('sub')}
              >
                <Icon name="plus" size={13} />
              </button>
            </div>
            {subAgents.filter(matches).map((agent) => (
              <AgentRow
                key={agent.id}
                agent={agent}
                active={editor?.id === agent.id}
                onSelect={() => select(agent)}
              />
            ))}
            </div>
            {agents.length === 0 ? (
              <div className="agents-list-empty" data-testid="agent-empty-list">
                <Icon name="bot" size={20} />
                <b>{t('agents.live.noRuntime')}</b>
              </div>
            ) : null}
          </section>

          <section className="agents-detail-card" data-testid="agents-detail">
            {narrow ? (
              <button type="button" className="agents-back" data-testid="agents-back" onClick={() => setMobilePane('list')}>
                <Icon name="arrowLeft" size={13} />
                {t('agents.backToList')}
              </button>
            ) : null}
            {draft ? (
              <>
                <div className="agents-hero">
                  <span className="agents-badge agents-hero-badge"><AgentAvatar avatar={draft.avatar || 'bot-1'} name={draft.name} size={18} /></span>
                  <div className="agents-hero-main">
                    <h2>{draft.name || t('agents.live.new')}</h2>
                    <p>{draft.description || t('agents.form.description')}</p>
                    {/* Name first, then the four settings that change what the
                        bot does. Model ids and the reader's own names stay as
                        they are; the permission is the one that always has to
                        be legible, because it is the one that bounds the bot. */}
                    <div className="agents-chips">
                      <span className="agents-chip" data-kind="model">
                        {draft.modelId || t('chat.live.noModel')}
                      </span>
                      <span className="agents-chip" data-kind="thinking">
                        {THINKING_LABELS[draft.thinking]}
                      </span>
                      <span className="agents-chip" data-kind="permission">
                        {t('agents.permissionChip', { level: t(PERMISSION_KEYS[draft.permission]) })}
                      </span>
                      <span className="agents-chip" data-kind="skills">
                        {t('agents.skills', { count: draft.skills.length })}
                      </span>
                    </div>
                  </div>
                  <div className="agents-hero-actions">
                    {dirty ? (
                      <span className="agents-dirty" role="status" data-testid="agent-dirty">
                        {t('agents.live.unsaved')}
                      </span>
                    ) : null}
                    <button
                      type="button"
                      className="agents-btn agents-btn-sm"
                      data-testid="agent-start-chat"
                      disabled={!editor?.id}
                      title={!editor?.id ? t('agents.live.saveFirst') : undefined}
                      onClick={() => editor?.id && navigate(`/chat?agent=${encodeURIComponent(editor.id)}`)}
                    >
                      <Icon name="message" size={13} />
                      {t('agents.startChat')}
                    </button>
                    {/* Save carries the accent only while there is something to
                        save: a permanently primary button claims work that is
                        already done. */}
                    <button
                      type="button"
                      className={`agents-btn agents-btn-sm${dirty ? ' agents-btn-primary' : ''}`}
                      data-testid="agent-save"
                      data-dirty={dirty ? 'true' : 'false'}
                      aria-busy={saving}
                      disabled={saving}
                      onClick={() => void save()}
                    >
                      {saving ? t('agents.live.saving') : t('agents.save')}
                    </button>
                    {selected && !selected.isDefault ? (
                      <button
                        type="button"
                        className={`agents-btn agents-btn-sm${confirming === editor?.id ? ' is-danger' : ''}`}
                        data-testid="agent-delete"
                        disabled={saving}
                        onClick={() => void remove()}
                      >
                        {confirming === editor?.id ? t('agents.live.deleteConfirm') : t('agents.live.delete')}
                      </button>
                    ) : null}
                  </div>
                </div>

                <div className="agents-tabs" role="tablist" aria-label={t('agents.title')}>
                  {tabs.map((entry) => (
                    <button
                      key={entry.id}
                      type="button"
                      role="tab"
                      id={`agent-tab-${entry.id}`}
                      aria-selected={tab === entry.id}
                      aria-controls={`agent-pane-${entry.id}`}
                      className={`agents-tab${tab === entry.id ? ' is-active' : ''}`}
                      onClick={() => setTab(entry.id)}
                    >
                      {entry.label}
                    </button>
                  ))}
                </div>

                <div role="tabpanel" id={`agent-pane-${tab}`} aria-labelledby={`agent-tab-${tab}`}>
                  {tab === 'basic' ? (
                    <BasicPanel
                      draft={draft}
                      patch={patch}
                      models={draftModels}
                      compactionEnabled={compactionEnabled}
                      focus={focusField}
                      onFocused={() => setFocusField(null)}
                      t={t}
                    />
                  ) : null}
                  {tab === 'prompt' ? (
                    <PromptPanel draft={draft} patch={patch} skills={draftSkills} t={t} />
                  ) : null}
                  {tab === 'sub' ? (
                    <SubPanel
                      draft={draft}
                      patch={patch}
                      rows={subRows}
                      subTotal={nestedSub ? subRows.length : subAgents.length}
                      onNew={() => begin('sub')}
                      onToggleSub={(agent) => void toggleSubAgent(agent)}
                      states={subStates}
                      dir={overview?.dir ?? ''}
                      nested={nestedSub}
                      t={t}
                    />
                  ) : null}
                  {tab === 'perm' ? <PermPanel draft={draft} patch={patch} t={t} /> : null}
                  {tab === 'runs' ? (
                    <RunsPanel rows={runs} state={runsState} t={t} />
                  ) : null}
                </div>
              </>
            ) : (
              <div className="agents-detail-empty" data-testid="agent-empty-detail">
                <Icon name="bot" size={22} />
                <h2>{t('agents.live.empty')}</h2>
                <p>{t('agents.live.noRuntime')}</p>
              </div>
            )}
          </section>
        </div>
      )}
    </section>
  )
}

type Translate = (key: MessageKey, vars?: Record<string, string | number>) => string

function AgentRow({
  agent,
  active,
  onSelect,
}: {
  agent: CatalogAgent
  active: boolean
  onSelect: () => void
}) {
  const { t } = useI18n()
  return (
    <button
      type="button"
      className={`agents-item${active ? ' is-active' : ''}`}
      data-testid={`agents-live-row-${agent.id}`}
      aria-pressed={active}
      onClick={onSelect}
    >
      <span className={`agents-badge${agent.enabled ? ' is-ready' : ''}`}><AgentAvatar avatar={agent.avatar || 'bot-1'} name={agent.name} size={15} /></span>
      <span className="agents-item-main">
        <span className="agents-item-name">
          {agent.name}
          {agent.groupKind === 'sub' ? <span className="agents-sub-badge">{t('agents.subBadge')}</span> : null}
          {agent.isDefault ? <span className="agents-ready"><i />{t('agents.live.builtIn')}</span> : null}
        </span>
        <span className="agents-item-sub">
          {t('agents.listMeta', {
            model: agent.modelId || t('chat.live.noModel'),
            count: agent.skills.length,
          })}
        </span>
      </span>
    </button>
  )
}

function BasicPanel({
  draft,
  patch,
  models,
  compactionEnabled,
  focus,
  onFocused,
  t,
}: {
  draft: CatalogAgentDraft
  patch: (change: Partial<CatalogAgentDraft>) => void
  models: CatalogModel[]
  /** pi's global auto-compaction switch; `null` when this host cannot say. */
  compactionEnabled: boolean | null
  /** The field a refused save pointed at, if any. */
  focus: { field: 'name' | 'slug' | 'description' | 'model'; at: number } | null
  onFocused: () => void
  t: Translate
}) {
  // The bound model decides which levels the agent may be saved with: one it
  // never declared would fail on the agent's first turn. Before a model is
  // picked there is nothing to filter by, so the whole ladder is offered.
  const bound = models.find((model) => model.modelId === draft.modelId)
  const thinkingLevels = supportedThinkingLevels(bound?.thinkingLevels)
  const nameField = useRef<HTMLInputElement | null>(null)
  const slugField = useRef<HTMLInputElement | null>(null)
  const descriptionField = useRef<HTMLTextAreaElement | null>(null)
  const modelField = useRef<HTMLSelectElement | null>(null)

  useEffect(() => {
    if (!focus) return
    const fields: Record<typeof focus.field, HTMLElement | null> = {
      name: nameField.current,
      slug: slugField.current,
      description: descriptionField.current,
      model: modelField.current,
    }
    fields[focus.field]?.focus()
    onFocused()
  }, [focus, onFocused])

  return (
    <div className="agents-panel">
      <div className="agents-form-grid">
        <label className="agents-field">
          <span>{t('agents.form.name')}</span>
          <input
            ref={nameField}
            data-testid="agent-field-name"
            aria-label={t('agents.form.name')}
            value={draft.name}
            onChange={(event) => patch({ name: event.target.value })}
          />
        </label>
        <label className="agents-field">
          <span>{t('agents.form.slug')}</span>
          <input
            ref={slugField}
            className="mono"
            data-testid="agent-field-slug"
            aria-label={t('agents.form.slug')}
            value={draft.slug}
            onChange={(event) => patch({ slug: event.target.value })}
          />
        </label>
        <div className="agents-field agents-field-wide" data-testid="agent-field-avatar">
          <span>{t('agents.form.avatar')}</span>
          <div className="agents-avatar-picker">
            {AGENT_AVATARS.map((id) => (
              <button
                type="button"
                key={id}
                className={`agents-avatar-option${(draft.avatar || 'bot-1') === id ? ' is-active' : ''}`}
                aria-label={t(`agents.avatar.${id}` as MessageKey)}
                title={t(`agents.avatar.${id}` as MessageKey)}
                aria-pressed={(draft.avatar || 'bot-1') === id}
                onClick={() => patch({ avatar: id })}
              >
                <AgentAvatar avatar={id} name={id} size={32} />
              </button>
            ))}
          </div>
          <small className="agents-hint">{t('agents.form.avatarHint')}</small>
        </div>
      </div>
      <label className="agents-field">
        <span>{t('agents.form.description')}</span>
        <textarea
          ref={descriptionField}
          rows={2}
          aria-label={t('agents.form.description')}
          value={draft.description}
          onChange={(event) => patch({ description: event.target.value })}
        />
      </label>
      <div className="agents-form-grid">
        <label className="agents-field agents-field-wide">
          <span>{t('agents.form.model')}</span>
          <select
            ref={modelField}
            aria-label={t('agents.form.model')}
            data-testid="agents-live-model"
            value={draft.modelId}
            disabled={!draft.runtimeId}
            onChange={(event) => patch({ modelId: event.target.value })}
          >
            <option value="">{t('agents.live.pickModel')}</option>
            {models.map((model) => (
              <option key={model.modelId} value={model.modelId}>
                {model.modelId}{model.enabled ? '' : ` · ${t('agents.live.modelDisabled')}`}
              </option>
            ))}
          </select>
          <small>{t('agents.live.bindingHint')}</small>
        </label>
      </div>
      <div className="agents-form-grid">
        <label className="agents-field">
          <span>{t('agents.form.thinking')}</span>
          <select
            aria-label={t('agents.form.thinking')}
            data-testid="agent-field-thinking"
            value={draft.thinking}
            onChange={(event) => patch({ thinking: event.target.value as Thinking })}
          >
            {thinkingLevels.map((level) => (
              <option key={level} value={level}>{THINKING_LABELS[level]}</option>
            ))}
          </select>
          <small>{t('agents.form.thinkingHint')}</small>
        </label>
        <div className="agents-field">
          <span>{t('agents.form.context')}</span>
          {/* Read-only on purpose: pi takes the window from the model it runs,
              so a preset here was a number the runtime never saw. */}
          <div className="agents-static" data-testid="agent-field-context">
            {bound?.contextWindow
              ? formatTokens(bound.contextWindow)
              : t('agents.form.contextFromModel')}
          </div>
          <small>{t('agents.form.contextFromModelDesc')}</small>
        </div>
      </div>
      <div className="agents-setting-row">
        <div>
          <b>{t('agents.form.memory')}</b>
          <span>{t('agents.form.memoryDesc')}</span>
        </div>
        <Switch
          checked={draft.memory}
          label={t('agents.form.memory')}
          testId="agent-switch-memory"
          onChange={() => patch({ memory: !draft.memory })}
        />
      </div>
      <div className="agents-setting-row">
        <div>
          <b>{t('agents.form.autoCompact')}</b>
          <span>{t('agents.form.autoCompactDesc')}</span>
        </div>
        {/* Not a switch: this is pi's own `compaction.enabled`, one value for
            the whole install. A per-bot toggle here was saved and never read. */}
        <span className="agents-static" data-testid="agent-compact-state">
          {compactionEnabled === null
            ? t('agents.form.autoCompactUnknown')
            : t('agents.form.autoCompactGlobal', {
                state: compactionEnabled
                  ? t('agents.form.autoCompactOn')
                  : t('agents.form.autoCompactOff'),
              })}
        </span>
      </div>
      <div className="agents-notice is-muted" data-testid="agent-compact-hint">
        <Icon name="alert" size={13} />
        <span>{t('agents.live.compactHint')}</span>
      </div>
      <div className="agents-notice" data-testid="agent-persona-hint">
        <Icon name="sparkle" size={13} />
        <span>{t('agents.live.personaHint')}</span>
      </div>
    </div>
  )
}

function PromptPanel({
  draft,
  patch,
  skills,
  t,
}: {
  draft: CatalogAgentDraft
  patch: (change: Partial<CatalogAgentDraft>) => void
  skills: CatalogSkill[]
  t: Translate
}) {
  const toggleTool = (name: string) =>
    patch({
      tools: draft.tools.includes(name)
        ? draft.tools.filter((item) => item !== name)
        : [...draft.tools, name],
    })
  const toggleSkill = (name: string) =>
    patch({
      skills: draft.skills.includes(name)
        ? draft.skills.filter((item) => item !== name)
        : [...draft.skills, name],
    })
  return (
    <div className="agents-panel agents-panel-stack">
      <label className="agents-field">
        <span>{t('agents.prompt.system')}</span>
        <textarea
          className="mono"
          rows={9}
          aria-label={t('agents.prompt.system')}
          data-testid="agent-field-system-prompt"
          value={draft.systemPrompt}
          placeholder={t('agents.live.promptPlaceholder')}
          onChange={(event) => patch({ systemPrompt: event.target.value })}
        />
        <small>{t('agents.live.promptHint')}</small>
      </label>
      <div className="agents-pills">
        {VARIABLES.map((variable) => (
          <button
            key={variable}
            type="button"
            className="agents-chip mono"
            title={t('agents.live.insertVariable')}
            onClick={() => patch({ systemPrompt: `${draft.systemPrompt}${draft.systemPrompt ? ' ' : ''}${variable}` })}
          >
            {variable}
          </button>
        ))}
      </div>
      <div className="agents-section-label">{t('agents.prompt.tools')}</div>
      <div className="agents-table-wrap">
        <table className="agents-table">
          <thead>
            <tr>
              <th>{t('agents.prompt.tool')}</th>
              <th>{t('agents.prompt.desc')}</th>
              <th>{t('agents.prompt.risk')}</th>
              <th className="is-right">{t('agents.prompt.enabled')}</th>
            </tr>
          </thead>
          <tbody>
            {TOOLS.map((tool) => (
              <tr key={tool.name}>
                <td className="mono">{tool.name}</td>
                <td>{t(tool.desc)}</td>
                <td><span className={`agents-badge-risk is-${tool.risk}`}>{t(RISK_KEYS[tool.risk])}</span></td>
                <td className="is-right">
                  <Switch
                    checked={draft.tools.includes(tool.name)}
                    label={`${tool.name} ${t('agents.prompt.enabled')}`}
                    testId={`agent-tool-${tool.name}`}
                    onChange={() => toggleTool(tool.name)}
                  />
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="agents-section-label agents-skill-head">
        <span>{t('agents.prompt.skillCount', { count: draft.skills.length })}</span>
        <span className="agents-skill-counter" data-testid="agent-skill-counter">
          {t('agents.prompt.skillSelected', {
            selected: skills.filter((skill) => draft.skills.includes(skill.name)).length,
            total: skills.length,
          })}
        </span>
        <span className="agents-skill-actions">
          <button
            type="button"
            className="agents-mini-btn"
            data-testid="agent-skill-select-all"
            disabled={skills.every((skill) => draft.skills.includes(skill.name))}
            onClick={() => patch({ skills: [...new Set(skills.map((skill) => skill.name))] })}
          >
            {t('agents.prompt.selectAll')}
          </button>
          <button
            type="button"
            className="agents-mini-btn"
            data-testid="agent-skill-clear-all"
            disabled={draft.skills.length === 0}
            onClick={() => patch({ skills: [] })}
          >
            {t('agents.prompt.clearAll')}
          </button>
        </span>
      </div>
      {skills.length === 0 ? (
        <div className="agents-list-empty" data-testid="agent-skill-empty">{t('agents.live.skillEmpty')}</div>
      ) : (
        <div className="agents-skill-grid">
          {skills.map((skill) => (
            <label key={skill.path} className="agents-check-row">
              <input
                type="checkbox"
                checked={draft.skills.includes(skill.name)}
                aria-label={skill.name}
                onChange={() => toggleSkill(skill.name)}
              />
              <span><b>{skill.name}</b><small>{skill.description || skill.path}</small></span>
            </label>
          ))}
        </div>
      )}
    </div>
  )
}

const SUB_STATE_KEYS: Record<string, MessageKey> = {
  ready: 'agents.sub.state.ready',
  pending: 'agents.sub.state.pending',
  conflict: 'agents.sub.state.conflict',
  'no-description': 'agents.sub.state.noDescription',
  disabled: 'agents.sub.state.disabled',
  'other-runtime': 'agents.sub.state.otherRuntime',
}

function SubPanel({
  draft,
  patch,
  rows,
  subTotal,
  onNew,
  onToggleSub,
  states,
  dir,
  nested,
  t,
}: {
  draft: CatalogAgentDraft
  patch: (change: Partial<CatalogAgentDraft>) => void
  rows: CatalogAgent[]
  subTotal: number
  onNew: () => void
  onToggleSub: (agent: CatalogAgent) => void
  states: Map<string, SubagentRowState>
  dir: string
  nested: boolean
  t: Translate
}) {
  return (
    <div className="agents-panel agents-panel-stack">
      <div className="agents-notice">
        <Icon name="branch" size={14} />
        <span>{t('agents.sub.notice')}</span>
      </div>
      <div className="agents-notice is-muted" data-testid="agent-sub-limit">
        <Icon name="alert" size={13} />
        <span>{t('agents.live.delegationHint')}</span>
      </div>
      <div className="agents-notice is-muted" data-testid="agent-sub-dir">
        <Icon name="folder" size={13} />
        <span>{t('agents.sub.stateHint', { dir: dir || '~/.pi/agent/agents' })}</span>
      </div>
      {nested ? (
        <div className="agents-notice is-muted" data-testid="agent-sub-nested">
          <Icon name="alert" size={13} />
          <span>{t('agents.sub.nestedHint')}</span>
        </div>
      ) : null}
      <div className="agents-table-wrap">
        <table className="agents-table">
          <thead>
            <tr>
              <th>{t('agents.sub.table.agent')}</th>
              <th>{t('agents.sub.table.runtime')}</th>
              <th>{t('agents.sub.table.model')}</th>
              <th>{t('agents.sub.table.concurrency')}</th>
              <th className="is-right">{t('agents.sub.table.enabled')}</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((agent) => {
              const state = states.get(agent.slug)
              const key = state ? SUB_STATE_KEYS[state.state] : undefined
              return (
              <tr key={agent.id}>
                <td>
                  <span className="agents-table-agent">
                    <span className="agents-badge agents-badge-sm">{agent.name.slice(0, 1)}</span>
                    {agent.name}
                    {state && key ? (
                      <span
                        className="agents-sub-state"
                        data-state={state.state}
                        title={state.detail || t(key)}
                      >
                        {t(key)}
                      </span>
                    ) : null}
                  </span>
                </td>
                <td>{agent.runtimeId}</td>
                <td className="mono">{agent.modelId}</td>
                <td className="mono">{agent.concurrency}</td>
                <td className="is-right">
                  <Switch checked={agent.enabled} label={`${agent.name} ${t('agents.sub.table.enabled')}`} onChange={() => onToggleSub(agent)} />
                </td>
              </tr>
              )
            })}
            {rows.length === 0 ? (
              <tr>
                <td colSpan={5} className="agents-list-empty" data-testid="agent-sub-empty">
                  {nested ? t('agents.sub.nestedEmpty') : t('agents.live.subEmpty', { count: subTotal })}
                </td>
              </tr>
            ) : null}
          </tbody>
        </table>
      </div>
      {!nested ? (
        <>
          <div className="agents-form-grid">
          <label className="agents-field">
            <span>{t('agents.sub.policy')}</span>
            <select
              aria-label={t('agents.sub.policy')}
              value={draft.delegationPolicy}
              onChange={(event) => patch({ delegationPolicy: event.target.value as CatalogAgent['delegationPolicy'] })}
            >
              {POLICIES.map((policy) => <option key={policy.id} value={policy.id}>{t(policy.key)}</option>)}
            </select>
            <small>{t('agents.sub.policyHint')}</small>
          </label>
          <label className="agents-field">
            <span>{t('agents.sub.concurrency')}</span>
            <select
              aria-label={t('agents.sub.concurrency')}
              value={draft.concurrency}
              onChange={(event) => patch({ concurrency: Number(event.target.value) })}
            >
              {[2, 4, 8].map((limit) => <option key={limit} value={limit}>{limit}</option>)}
            </select>
            <small>{t('agents.sub.concurrencyHint')}</small>
          </label>
          </div>
          <button type="button" className="agents-btn" onClick={onNew}>
            <Icon name="plus" size={13} />
            {t('agents.sub.new')}
          </button>
        </>
      ) : null}
    </div>
  )
}

function PermPanel({
  draft,
  patch,
  t,
}: {
  draft: CatalogAgentDraft
  patch: (change: Partial<CatalogAgentDraft>) => void
  t: Translate
}) {
  return (
    <div className="agents-panel agents-panel-stack">
      <div className="agents-section-label">{t('agents.perm.mode')}</div>
      <div className="agents-perm-grid" role="radiogroup" aria-label={t('agents.perm.mode')}>
        {PERMISSIONS.map((entry) => (
          <button
            key={entry.id}
            type="button"
            role="radio"
            aria-checked={draft.permission === entry.id}
            className={`agents-perm-option${draft.permission === entry.id ? ' is-selected' : ''}`}
            onClick={() => patch({ permission: entry.id })}
          >
            <span className="agents-radio" aria-hidden="true" />
            <span><b>{t(entry.label)}</b><small>{t(entry.desc)}</small></span>
          </button>
        ))}
      </div>
      <div className="agents-notice is-muted">
        <Icon name="alert" size={13} />
        <span>{t('agents.live.permissionHint')}</span>
      </div>
      <label className="agents-field">
        <span>{t('agents.perm.writable')}</span>
        <input
          className="mono"
          aria-label={t('agents.perm.writable')}
          value={draft.writableDirs}
          onChange={(event) => patch({ writableDirs: event.target.value })}
        />
        <small>{t('agents.perm.writableHint')}</small>
      </label>
      <label className="agents-field">
        <span>{t('agents.perm.allowlist')}</span>
        <input
          className="mono"
          aria-label={t('agents.perm.allowlist')}
          value={draft.commandAllowlist}
          onChange={(event) => patch({ commandAllowlist: event.target.value })}
        />
      </label>
      <div className="agents-setting-row">
        <div><b>{t('agents.perm.network')}</b><span>{t('agents.perm.networkDesc')}</span></div>
        <Switch checked={draft.network} label={t('agents.perm.network')} onChange={() => patch({ network: !draft.network })} />
      </div>
      <div className="agents-setting-row">
        <div><b>{t('agents.perm.confirm')}</b><span>{t('agents.perm.confirmDesc')}</span></div>
        <Switch checked={draft.confirmDangerous} label={t('agents.perm.confirm')} onChange={() => patch({ confirmDangerous: !draft.confirmDangerous })} />
      </div>
      <div className="agents-notice is-muted" data-testid="agent-permission-limit">
        <Icon name="alert" size={13} />
        <span>{t('agents.live.limited')}</span>
      </div>
    </div>
  )
}

function RunsPanel({
  rows,
  state,
  t,
}: {
  rows: AgentRun[]
  state: 'idle' | 'loading' | 'ready' | 'error'
  t: Translate
}) {
  const statusKey = (status: string): MessageKey => {
    if (status === 'failed' || status === 'aborted' || status === 'error') return 'agents.runs.failed'
    if (status === 'archived') return 'agents.runs.archived'
    if (status === 'running' || status === 'pending') return 'agents.runs.pending'
    return 'agents.runs.done'
  }
  return (
    <div className="agents-panel">
      <div className="agents-table-wrap">
        <table className="agents-table" data-testid="agent-runs-table">
          <thead>
            <tr>
              <th>{t('agents.runs.time')}</th>
              <th>{t('agents.runs.source')}</th>
              <th>{t('agents.runs.chat')}</th>
              <th>{t('agents.runs.turns')}</th>
              <th>{t('agents.runs.tools')}</th>
              <th>{t('agents.runs.tokens')}</th>
              <th>{t('agents.runs.status')}</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((run) => (
              <tr key={run.runKey || run.sessionId}>
                <td className="mono">{run.at}</td>
                <td>
                  <span className={`agents-run-kind is-${run.kind}`}>
                    {t(run.kind === 'sub' ? 'agents.runs.sub' : 'agents.runs.main')}
                  </span>
                  {run.kind === 'sub' && run.agentName ? (
                    <span className="agents-run-agent">{run.agentName}</span>
                  ) : null}
                </td>
                <td>{run.title}</td>
                <td className="mono is-right">{run.turns}</td>
                <td className="mono is-right">{run.toolCalls}</td>
                <td className="mono is-right">{run.tokens}</td>
                <td><span className={`agents-run-status is-${run.status}`}>{t(statusKey(run.status))}</span></td>
              </tr>
            ))}
            {rows.length === 0 && state !== 'loading' ? (
              <tr>
                <td colSpan={7} className="agents-list-empty" data-testid="agent-runs-empty">
                  {state === 'error' ? t('agents.live.runsError') : t('agents.live.runsEmpty')}
                </td>
              </tr>
            ) : null}
          </tbody>
        </table>
      </div>
    </div>
  )
}

