// Provider accounts for the models page.
//
// Pi authenticates per provider, so a model list alone cannot explain why
// nothing answers: the account behind the model is the missing half. This panel
// lists every provider pi ships with, says which ones this machine already has a
// credential for, and offers the two ways pi accepts one — an API key typed here
// (`auth.json`), or the provider's own browser sign-in, streamed from the host
// while it waits on the browser.

import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import type { ReactNode } from 'react'
import { useI18n } from '../i18n/LanguageProvider'
import Icon from '../shell/Icon'
import { THINKING_LEVELS, isThinkingLevel } from '../shell/thinking'
import { formatTokens } from './tokens'
import type { MessageKey } from '../i18n'
import { invokeHost, listenHost } from '../host/tauri'
import {
  PROVIDER_LOGIN_EVENT,
  cancelProviderLogin,
  fetchProviderModels,
  importProviderModels,
  listProviderModels,
  loadProviders,
  logoutProvider,
  removeCustomProvider,
  saveCustomProvider,
  setProviderKey,
  setProviderModelLimits,
  startProviderLogin,
  submitProviderLogin,
  type ProviderAccount,
  type ProviderLoginEvent,
  type ProviderModelList,
  type ProviderSnapshot,
  type CatalogSnapshot,
} from './client'

type Filter = 'all' | 'connected' | 'login' | 'custom'

/** A sign-in in progress, reduced from the host's event stream. */
interface LoginState {
  provider: ProviderAccount
  sessionId: string | null
  status: 'starting' | 'waiting' | 'done' | 'error'
  prompt: ProviderLoginEvent | null
  answer: string
  url: string | null
  device: { code: string; uri: string | null } | null
  log: string[]
  message: string | null
}

/**
 * What a provider carries, compressed into the table cell.
 *
 * A gateway can answer with four hundred aliases, and the row used to print all
 * of them on one line: the cell grew into a paragraph and pushed the actions out
 * of sight. Three tags plus a count say the same thing, and the full list is
 * still one hover away.
 */
function ProviderTags({ account }: { account: ProviderAccount }) {
  const { t } = useI18n()
  const models = account.models
  const limits = account.modelLimits ?? []
  if (models.length === 0 && limits.length === 0) return null
  const shown = models.slice(0, 3)
  const rest = models.length - shown.length
  const title = [
    models.length > 0 ? t('catalog.providers.customModelsList', { models: models.join(', ') }) : '',
    limits.length > 0
      ? t('catalog.providers.limitsTagTitle', {
          models: limits
            .map(
              (limit) =>
                `${limit.id} · ${limit.contextWindow ? formatTokens(limit.contextWindow) : '—'} / ${
                  limit.maxTokens ? formatTokens(limit.maxTokens) : '—'
                }`,
            )
            .join(', '),
        })
      : '',
  ]
    .filter(Boolean)
    .join('\n')
  return (
    <span className="cat-provider-tags" title={title} data-testid={`provider-models-${account.id}`}>
      {shown.map((id) => (
        <span className="cat-model-tag mono" key={id}>
          {id}
        </span>
      ))}
      {rest > 0 && (
        <span className="cat-model-tag is-more">{t('catalog.providers.modelsMore', { count: rest })}</span>
      )}
      {limits.length > 0 && (
        <span
          className="cat-model-tag is-accent"
          data-testid={`provider-limits-badge-${account.id}`}
        >
          {t('catalog.providers.limitsTag', { count: limits.length })}
        </span>
      )}
    </span>
  )
}

export function providerInitial(account: ProviderAccount): string {
  const source = account.name.trim() || account.id
  return source.slice(0, 1).toUpperCase()
}

/** Providers that can be signed in with a browser, in catalogue order. */
export function oauthProviders(accounts: ProviderAccount[]): ProviderAccount[] {
  return accounts.filter((account) => Boolean(account.oauthLabel))
}

/** Connected first, then the ones that can sign in, then by name. */
export function sortProviders(accounts: ProviderAccount[]): ProviderAccount[] {
  return [...accounts].sort((left, right) => {
    const connected =
      Number(Boolean(right.credential)) - Number(Boolean(left.credential))
    if (connected !== 0) return connected
    const oauth = Number(Boolean(right.oauthLabel)) - Number(Boolean(left.oauthLabel))
    if (oauth !== 0) return oauth
    return left.name.localeCompare(right.name)
  })
}

/** Whether a row matches the search and the active filter. */
export function providerMatches(
  account: ProviderAccount,
  query: string,
  filter: Filter,
): boolean {
  if (filter === 'connected' && !account.credential) return false
  if (filter === 'login' && !account.oauthLabel) return false
  if (filter === 'custom' && account.source !== 'custom') return false
  const needle = query.trim().toLowerCase()
  if (!needle) return true
  return (
    account.name.toLowerCase().includes(needle) ||
    account.id.toLowerCase().includes(needle)
  )
}

/** Fold one host event into the running sign-in. */
function reduceLogin(current: LoginState, event: ProviderLoginEvent): LoginState {
  if (event.sessionId !== current.sessionId) return current
  const pushLog = (line: string | null) => {
    if (!line) return current.log
    return [...current.log, line].slice(-6)
  }
  switch (event.kind) {
    case 'prompt':
      return { ...current, prompt: event, answer: '', status: 'waiting' }
    case 'auth_url':
      return {
        ...current,
        url: event.url ?? current.url,
        log: pushLog(event.instructions),
        status: 'waiting',
      }
    case 'device_code':
      return {
        ...current,
        device: { code: event.userCode ?? '', uri: event.verificationUri },
        log: pushLog(event.message),
        status: 'waiting',
      }
    case 'done':
      return { ...current, status: 'done', prompt: null, message: event.message }
    case 'error':
      return {
        ...current,
        status: 'error',
        prompt: null,
        message: event.message ?? 'sign-in failed',
      }
    default:
      return { ...current, log: pushLog(event.message) }
  }
}

export function CatalogProvidersPanel({
  onChanged,
  onCatalog,
  installed = [],
}: {
  onChanged?: () => void
  /** A sync already returned the new catalog; apply it instead of re-reading. */
  onCatalog?: (snapshot: CatalogSnapshot) => void
  /** Model ids already in the catalog, so the sync dialog can mark them. */
  installed?: string[]
}) {
  const { t } = useI18n()
  const [snapshot, setSnapshot] = useState<ProviderSnapshot | null>(null)
  const [error, setError] = useState('')
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState<Filter>('all')
  const [notice, setNotice] = useState('')
  const [busy, setBusy] = useState('')
  const [keyTarget, setKeyTarget] = useState<ProviderAccount | null>(null)
  /** Provider whose models' window/output budget is being corrected. */
  const [limitsTarget, setLimitsTarget] = useState<ProviderAccount | null>(null)
  const [customOpen, setCustomOpen] = useState(false)
  const [syncTarget, setSyncTarget] = useState<ProviderAccount | null>(null)
  const [login, setLogin] = useState<LoginState | null>(null)
  const openedUrl = useRef('')
  const loginOff = useRef<(() => void) | null>(null)

  const stopListening = useCallback(() => {
    loginOff.current?.()
    loginOff.current = null
  }, [])

  // A dialog that unmounts mid-flow must not leave a listener behind.
  useEffect(() => stopListening, [stopListening])

  const reload = useCallback(async () => {
    try {
      const next = await loadProviders()
      setSnapshot(next)
      setError('')
      return next
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause))
      return null
    }
  }, [])

  useEffect(() => {
    void reload()
  }, [reload])

  // One listener for the sign-in in flight. It is opened by `startLogin` before
  // the helper starts, because the helper's first prompt can arrive before the
  // command that spawns it has even returned.

  const accounts = snapshot?.accounts ?? []
  const connected = accounts.filter((account) => account.credential).length
  const visible = useMemo(
    () => sortProviders(accounts.filter((account) => providerMatches(account, query, filter))),
    [accounts, query, filter],
  )

  const startLogin = async (account: ProviderAccount) => {
    setNotice('')
    setBusy(`login:${account.id}`)
    stopListening()
    openedUrl.current = ''
    // The helper emits its first prompt as soon as node has loaded pi, which can
    // be before this function has the session id the events are keyed by. Park
    // anything that arrives early and replay it once the id is known; dropping
    // it left the dialog spinning while the sign-in waited for an answer.
    const early: ProviderLoginEvent[] = []
    let sessionId: string | null = null
    const apply = (event: ProviderLoginEvent) => {
      if (event.kind === 'auth_url' && event.url && openedUrl.current !== event.url) {
        openedUrl.current = event.url
        // pi's CLI opens the browser itself; here the page owns that decision.
        void invokeHost('open_external', { url: event.url }).catch(() => undefined)
      }
      setLogin((current) => (current ? reduceLogin(current, event) : current))
      if (event.kind === 'done') {
        void reload()
        onChanged?.()
      }
    }
    try {
      loginOff.current = await listenHost<ProviderLoginEvent>(PROVIDER_LOGIN_EVENT, (event) => {
        if (!event || event.providerId !== account.id) return
        if (sessionId === null) {
          early.push(event)
          return
        }
        if (event.sessionId !== sessionId) return
        apply(event)
      })
    } catch {
      loginOff.current = null
    }
    setLogin({
      provider: account,
      sessionId: null,
      status: 'starting',
      prompt: null,
      answer: '',
      url: null,
      device: null,
      log: [],
      message: null,
    })
    try {
      const id = await startProviderLogin(account.id)
      sessionId = id
      setLogin((current) =>
        current && current.provider.id === account.id
          ? { ...current, sessionId: id, status: current.prompt ? current.status : 'waiting' }
          : current,
      )
      for (const event of early.splice(0)) {
        if (event.sessionId === id) apply(event)
      }
    } catch (cause) {
      setLogin((current) =>
        current
          ? {
              ...current,
              status: 'error',
              message: cause instanceof Error ? cause.message : String(cause),
            }
          : current,
      )
    } finally {
      setBusy('')
    }
  }

  const answerPrompt = async () => {
    if (!login?.prompt?.promptId || !login.sessionId) return
    const value = login.answer.trim()
    if (!value) return
    setBusy('answer')
    try {
      await submitProviderLogin(login.sessionId, login.prompt.promptId, value)
      setLogin((current) => (current ? { ...current, prompt: null, answer: '' } : current))
    } catch (cause) {
      setLogin((current) =>
        current
          ? {
              ...current,
              status: 'error',
              message: cause instanceof Error ? cause.message : String(cause),
            }
          : current,
      )
    } finally {
      setBusy('')
    }
  }

  const closeLogin = async () => {
    const sessionId = login?.sessionId
    setLogin(null)
    stopListening()
    if (sessionId) await cancelProviderLogin(sessionId).catch(() => undefined)
  }

  const logout = async (account: ProviderAccount) => {
    setBusy(`logout:${account.id}`)
    setNotice('')
    try {
      const next = await logoutProvider(account.id)
      setSnapshot(next)
      setNotice(t('catalog.providers.loggedOut', { name: account.name }))
      onChanged?.()
    } catch (cause) {
      setNotice(cause instanceof Error ? cause.message : String(cause))
    } finally {
      setBusy('')
    }
  }

  const removeCustom = async (account: ProviderAccount) => {
    setBusy(`remove:${account.id}`)
    setNotice('')
    try {
      const next = await removeCustomProvider(account.id)
      setSnapshot(next)
      setNotice(t('catalog.providers.customRemoved', { name: account.name }))
      onChanged?.()
    } catch (cause) {
      setNotice(cause instanceof Error ? cause.message : String(cause))
    } finally {
      setBusy('')
    }
  }

  return (
    <section className="cat-panel cat-providers" data-testid="catalog-providers">
      <div className="cat-panel-head">
        <div>
          <h3>{t('catalog.providers.title')}</h3>
          <p className="cat-sub">
            {t('catalog.providers.sub', {
              connected,
              total: accounts.length,
            })}
          </p>
        </div>
        <button
          type="button"
          className="cat-btn"
          data-testid="catalog-providers-refresh"
          disabled={Boolean(busy)}
          onClick={() => void reload()}
        >
          {t('catalog.providers.refresh')}
        </button>
        <button
          type="button"
          className="cat-btn cat-btn-primary"
          data-testid="catalog-providers-custom"
          onClick={() => setCustomOpen(true)}
        >
          {t('catalog.providers.addCustom')}
        </button>
      </div>

      {snapshot?.warnings.map((warning) => (
        <p key={warning} className="cat-notice is-warn" data-testid="catalog-providers-warning">
          {warning}
        </p>
      ))}
      {error && (
        <p className="cat-notice is-warn" data-testid="catalog-providers-error">
          {error}
        </p>
      )}
      {notice && (
        <p className="cat-notice" role="status">
          {notice}
        </p>
      )}

      <div className="cat-provider-tools">
        <input
          className="cat-provider-search"
          value={query}
          aria-label={t('catalog.providers.search')}
          placeholder={t('catalog.providers.searchPlaceholder')}
          onChange={(event) => setQuery(event.target.value)}
        />
        <div className="cat-chips" role="group" aria-label={t('catalog.providers.filter')}>
          {(
            [
              ['all', 'catalog.providers.filterAll'],
              ['connected', 'catalog.providers.filterConnected'],
              ['login', 'catalog.providers.filterLogin'],
              ['custom', 'catalog.providers.filterCustom'],
            ] as [Filter, MessageKey][]
          ).map(([value, key]) => (
            <button
              key={value}
              type="button"
              className={`cat-chip${filter === value ? ' is-active' : ''}`}
              aria-pressed={filter === value}
              onClick={() => setFilter(value)}
            >
              {t(key)}
            </button>
          ))}
        </div>
      </div>

      {snapshot === null && !error ? (
        <p className="cat-empty">{t('catalog.providers.loading')}</p>
      ) : visible.length === 0 ? (
        <p className="cat-empty">{t('catalog.providers.empty')}</p>
      ) : (
        <div className="cat-table-wrap cat-provider-wrap">
          <table className="cat-table cat-provider-table" aria-label={t('catalog.providers.title')}>
            <thead>
              <tr>
                <th>{t('catalog.providers.provider')}</th>
                <th>{t('catalog.providers.method')}</th>
                <th>{t('catalog.providers.state')}</th>
                <th className="cat-num">{t('catalog.providers.actions')}</th>
              </tr>
            </thead>
            <tbody>
              {visible.map((account) => {
                const key = `key:${account.id}`
                const signIn = `login:${account.id}`
                const out = `logout:${account.id}`
                const custom = account.source === 'custom'
                return (
                  <tr key={account.id} data-testid={`provider-row-${account.id}`}>
                    <td>
                      <span className="cat-provider-name">
                        <span className="cat-provider-avatar" aria-hidden="true">
                          {providerInitial(account)}
                        </span>
                        <span>
                          <strong>{account.name}</strong>
                          <span className="cat-sub mono">{account.id}</span>
                          {account.baseUrlOverride && (
                            <span className="cat-sub mono" title={account.baseUrlOverride}>
                              {t('catalog.providers.endpointOverride', {
                                url: account.baseUrlOverride,
                              })}
                            </span>
                          )}
                          <ProviderTags account={account} />
                        </span>
                      </span>
                    </td>
                    <td>
                      <span className="cat-methods">
                        {account.supportsKey && (
                          <span className="cat-badge">{t('catalog.providers.methodKey')}</span>
                        )}
                        {account.oauthLabel && (
                          <span className="cat-badge is-accent">
                            {account.oauthLabel}
                            {account.oauthSubscription ? ' · Pro' : ''}
                          </span>
                        )}
                        {custom && (
                          <span className="cat-badge is-success">
                            {t('catalog.providers.custom')}
                          </span>
                        )}
                      </span>
                      {account.keyEnv && (
                        <span className="cat-sub mono">{account.keyEnv}</span>
                      )}
                    </td>
                    <td>
                      {account.credential === 'oauth' ? (
                        <span className="cat-badge is-success">
                          <i />
                          {t('catalog.providers.signedIn')}
                        </span>
                      ) : account.credential ? (
                        <span className="cat-badge is-success">
                          <i />
                          {account.keyHint
                            ? t('catalog.providers.keyStored', { hint: account.keyHint })
                            : t('catalog.providers.keyStoredPlain')}
                        </span>
                      ) : (
                        <span className="cat-sub">{t('catalog.providers.notConfigured')}</span>
                      )}
                    </td>
                    <td className="cat-num">
                      <button
                        type="button"
                        className="cat-btn"
                        data-testid={`provider-sync-${account.id}`}
                        disabled={!account.credential || busy === `sync:${account.id}`}
                        title={
                          account.credential
                            ? t('catalog.providers.syncHint')
                            : t('catalog.providers.syncNeedsCredential')
                        }
                        onClick={() => setSyncTarget(account)}
                      >
                        {t('catalog.providers.syncRow')}
                      </button>
                      {account.supportsKey && (
                        <button
                          type="button"
                          className="cat-btn"
                          data-testid={`provider-key-${account.id}`}
                          disabled={busy === key}
                          onClick={() => setKeyTarget(account)}
                        >
                          {account.credential
                            ? t('catalog.providers.replaceKey')
                            : t('catalog.providers.setKey')}
                        </button>
                      )}
                      {account.oauthLabel && (
                        <button
                          type="button"
                          className="cat-btn"
                          data-testid={`provider-login-${account.id}`}
                          disabled={busy === signIn}
                          onClick={() => void startLogin(account)}
                        >
                          {busy === signIn
                            ? t('catalog.providers.starting')
                            : t('catalog.providers.signIn')}
                        </button>
                      )}
                      {account.credential && (
                        <button
                          type="button"
                          className="cat-btn"
                          data-testid={`provider-logout-${account.id}`}
                          disabled={busy === out}
                          onClick={() => void logout(account)}
                        >
                          {t('catalog.providers.logout')}
                        </button>
                      )}
                      {(custom || account.credential) && (
                        <button
                          type="button"
                          className="cat-btn"
                          data-testid={`provider-limits-${account.id}`}
                          title={t('catalog.providers.limitsHint')}
                          onClick={() => setLimitsTarget(account)}
                        >
                          {t('catalog.providers.limits')}
                        </button>
                      )}
                      {custom && (
                        <button
                          type="button"
                          className="cat-btn"
                          data-testid={`provider-remove-${account.id}`}
                          disabled={busy === `remove:${account.id}`}
                          onClick={() => void removeCustom(account)}
                        >
                          {t('catalog.providers.remove')}
                        </button>
                      )}
                    </td>
                  </tr>
                )
              })}
            </tbody>
          </table>
        </div>
      )}

      <p className="cat-sub cat-provider-foot">{t('catalog.providers.hint')}</p>
      <p className="cat-sub cat-provider-foot">
        {t('catalog.providers.files', {
          auth: snapshot?.authPath ?? '',
          models: snapshot?.modelsPath ?? '',
        })}
      </p>

      {limitsTarget && (
        <ModelLimitsDialog
          account={limitsTarget}
          onClose={() => setLimitsTarget(null)}
          onSaved={(next) => {
            setSnapshot(next)
            setLimitsTarget(null)
            setNotice(t('catalog.providers.limitsSaved'))
            onChanged?.()
          }}
        />
      )}

      {keyTarget && (
        <KeyDialog
          account={keyTarget}
          onClose={() => setKeyTarget(null)}
          onSaved={(next) => {
            setSnapshot(next)
            setKeyTarget(null)
            setNotice(t('catalog.providers.keySaved', { name: keyTarget.name }))
            onChanged?.()
          }}
        />
      )}

      {syncTarget && (
        <ProviderModelsDialog
          account={syncTarget}
          installed={installed}
          onClose={() => setSyncTarget(null)}
          onImported={(snapshot, count) => {
            setSyncTarget(null)
            setNotice(t('catalog.providers.syncImported', { name: syncTarget.name, count }))
            if (onCatalog) onCatalog(snapshot)
            else onChanged?.()
          }}
        />
      )}

      {customOpen && (
        <CustomProviderDialog
          apis={snapshot?.customApis ?? ['openai-completions']}
          onClose={() => setCustomOpen(false)}
          onSaved={(next) => {
            setSnapshot(next)
            setCustomOpen(false)
            setNotice(t('catalog.providers.customSaved'))
            onChanged?.()
          }}
        />
      )}

      {login && (
        <LoginDialog
          state={login}
          busy={busy === 'answer'}
          onAnswer={setLogin}
          onSubmit={() => void answerPrompt()}
          onClose={() => void closeLogin()}
          onRetry={() => {
            void closeLogin().then(() => startLogin(login.provider))
          }}
        />
      )}
    </section>
  )
}

/** Backdrop + dialog shell shared by the three provider dialogs. */
function Shell({
  title,
  description,
  width,
  testId,
  onClose,
  children,
  foot,
}: {
  title: string
  description?: string
  width?: number
  testId: string
  onClose: () => void
  children: ReactNode
  foot?: ReactNode
}) {
  return (
    <div
      className="cat-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose()
      }}
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.stopPropagation()
          onClose()
        }
      }}
    >
      <div
        className="cat-dialog"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        data-testid={testId}
        style={width ? { width: `min(${width}px, calc(100vw - 32px))` } : undefined}
      >
        <div className="cat-dialog-head">
          <div>
            <h2>{title}</h2>
            {description && <p>{description}</p>}
          </div>
          <button type="button" className="cat-btn" aria-label="close" onClick={onClose}>
            ✕
          </button>
        </div>
        <div className="cat-dialog-body">{children}</div>
        {foot && <div className="cat-dialog-foot">{foot}</div>}
      </div>
    </div>
  )
}

/**
 * Pick the models a provider offers and add them to the catalog.
 *
 * This is the step that was missing: connecting an account never listed its
 * models, because pi keeps a built-in provider's list in code and the app had
 * no way to ask. Nothing is added until the reader confirms — a gateway can
 * report hundreds of aliases, and a model list is a choice, not a dump.
 */
function ProviderModelsDialog({
  account,
  installed,
  onClose,
  onImported,
}: {
  account: ProviderAccount
  installed: string[]
  onClose: () => void
  onImported: (snapshot: CatalogSnapshot, count: number) => void
}) {
  const { t } = useI18n()
  const [list, setList] = useState<ProviderModelList | null>(null)
  const [error, setError] = useState('')
  const [query, setQuery] = useState('')
  const [picked, setPicked] = useState<string[]>([])
  const [busy, setBusy] = useState(false)

  // `installed` arrives as a fresh array on every parent render; keying the read
  // on its contents keeps the fetch to once per provider.
  const installedKey = installed.join('\u0000')
  useEffect(() => {
    const known = new Set(installedKey ? installedKey.split('\u0000') : [])
    let alive = true
    void (async () => {
      try {
        const reply = await listProviderModels(account.id)
        if (!alive) return
        setList(reply)
        // Everything not already in the catalog starts selected: the reader
        // opened this dialog to add models, not to start from an empty list.
        setPicked(reply.models.filter((model) => !known.has(model.id)).map((model) => model.id))
      } catch (cause) {
        if (alive) setError(cause instanceof Error ? cause.message : String(cause))
      }
    })()
    return () => {
      alive = false
    }
  }, [account.id, installedKey])

  const known = new Set(installed)
  const needle = query.trim().toLowerCase()
  const rows = (list?.models ?? []).filter(
    (model) =>
      !needle ||
      model.id.toLowerCase().includes(needle) ||
      model.name.toLowerCase().includes(needle),
  )
  const fresh = rows.filter((model) => !known.has(model.id))
  const chosen = fresh.filter((model) => picked.includes(model.id))

  const toggle = (id: string) => {
    setPicked((current) =>
      current.includes(id) ? current.filter((entry) => entry !== id) : [...current, id],
    )
  }

  const save = async () => {
    if (chosen.length === 0) return
    setBusy(true)
    setError('')
    try {
      const snapshot = await importProviderModels(account.id, chosen)
      onImported(snapshot, chosen.length)
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Shell
      title={t('catalog.providers.syncTitle', { name: account.name })}
      description={
        list?.source === 'endpoint'
          ? t('catalog.providers.syncSourceEndpoint')
          : t('catalog.providers.syncSourceCatalogue')
      }
      width={560}
      testId="provider-models-dialog"
      onClose={onClose}
      foot={
        <>
          <button type="button" className="cat-btn" onClick={onClose}>
            {t('catalog.providers.cancel')}
          </button>
          <button
            type="button"
            className="cat-btn cat-btn-primary"
            data-testid="provider-models-add"
            disabled={busy || chosen.length === 0}
            onClick={() => void save()}
          >
            {busy
              ? t('catalog.providers.saving')
              : t('catalog.providers.syncAddCount', { count: chosen.length })}
          </button>
        </>
      }
    >
      {error && (
        <p className="cat-notice is-warn" data-testid="provider-models-error">
          {error}
        </p>
      )}
      {!list && !error && <p className="cat-empty">{t('catalog.providers.syncLoading')}</p>}
      {list && (
        <div className="cat-model-picker is-dialog" data-testid="provider-models-list">
          <div className="cat-model-picker-head">
            <input
              className="cat-model-search"
              type="search"
              value={query}
              aria-label={t('catalog.providers.syncSearch')}
              placeholder={t('catalog.providers.syncSearch')}
              onChange={(event) => setQuery(event.target.value)}
            />
            <span className="cat-model-picker-actions">
              <button
                type="button"
                className="cat-btn"
                disabled={fresh.length === 0}
                onClick={() => setPicked(fresh.map((model) => model.id))}
              >
                {t('catalog.providers.syncAll')}
              </button>
              <button
                type="button"
                className="cat-btn"
                disabled={picked.length === 0}
                onClick={() => setPicked([])}
              >
                {t('catalog.providers.syncNone')}
              </button>
            </span>
          </div>
          {rows.length === 0 ? (
            <p className="cat-empty">{t('catalog.providers.syncListEmpty')}</p>
          ) : (
            <ul className="cat-model-picker-list">
              {rows.map((model) => {
                const added = known.has(model.id)
                return (
                  <li key={model.id}>
                    <label className={added ? 'is-added' : undefined} title={model.id}>
                      <input
                        type="checkbox"
                        checked={added || picked.includes(model.id)}
                        disabled={added}
                        onChange={() => toggle(model.id)}
                      />
                      <span className="cat-model-option">
                        <span>{model.name}</span>
                        {model.name !== model.id && (
                          <span className="cat-sub mono">{model.id}</span>
                        )}
                      </span>
                      {model.contextWindow ? (
                        <small className="cat-model-window" title={t('catalog.providers.syncWindowHint')}>
                          {formatTokens(model.contextWindow)}
                        </small>
                      ) : null}
                      {added && <small>{t('catalog.providers.modelsAlready')}</small>}
                    </label>
                  </li>
                )
              })}
            </ul>
          )}
          <div className="cat-model-picker-foot is-plain">
            <span className="cat-sub">
              {t('catalog.providers.syncCount', {
                count: list.models.length,
                added: list.models.filter((model) => known.has(model.id)).length,
              })}
            </span>
            {list.models.some((model) => model.contextWindow) && (
              <span className="cat-sub" data-testid="provider-models-windows">
                {t('catalog.providers.syncWithLimits', {
                  count: list.models.filter((model) => model.contextWindow).length,
                })}
              </span>
            )}
          </div>
        </div>
      )}
    </Shell>
  )
}

/**
 * Correct what a provider's models run under: window, output budget, thinking
 * ladder and compaction budget.
 *
 * All of it is pi's. Its own auto-compaction triggers at `contextWindow -
 * reserve`, the chat's gauge divides by the same window, and the ladder is what
 * the composer offers. A window declared far above the real route is why a turn
 * can be cut with the gauge reading five percent. The window, the budget and the
 * ladder are written to `modelOverrides`, which is the one layer pi reads for a
 * provider it ships with too — its model list lives in pi's code, and a `models`
 * array here would replace it. The compaction budget is a second file: pi keeps
 * it in `settings.json` under `compaction.modelOverrides`.
 *
 * The list comes from the provider rather than from `models.json`, so a model
 * that was never corrected is still listed, with the numbers the catalogue
 * reports shown as the value it would run under. Empty clears a correction.
 */
/** A number the reader typed in the limits dialog, still as text. */
type NumberField = 'contextWindow' | 'maxTokens' | 'reserveTokens' | 'keepRecentTokens'

/** What pi holds back for the answer when a model carries no compaction
 * correction. The reserve placeholder and the derived trigger point both read
 * it, so the box and the number under it cannot disagree. */
const DEFAULT_RESERVE_TOKENS = 16384

/** One row of the limits dialog, and what an edit of it carries. */
interface RowDraft extends Record<NumberField, string> {
  reasoning: boolean
  levels: string[]
}

interface LimitRow {
  id: string
  name: string
  window: number | null
  output: number | null
  overridden: boolean
  reasoning: boolean
  levels: string[]
  reserve: number | null
  keepRecent: number | null
  /** What pi would use with no correction: the catalogue's own numbers. */
  suggested: { contextWindow: number | null; maxTokens: number | null }
}

function ModelLimitsDialog({
  account,
  onClose,
  onSaved,
}: {
  account: ProviderAccount
  onClose: () => void
  onSaved: (snapshot: ProviderSnapshot) => void
}) {
  const { t } = useI18n()
  const [catalogue, setCatalogue] = useState<ProviderModelList | null>(null)
  const [catalogueError, setCatalogueError] = useState('')
  const [query, setQuery] = useState('')
  const [edited, setEdited] = useState<Record<string, RowDraft>>({})
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    let alive = true
    void (async () => {
      try {
        const reply = await listProviderModels(account.id)
        if (alive) setCatalogue(reply)
      } catch (cause) {
        if (alive) setCatalogueError(cause instanceof Error ? cause.message : String(cause))
      }
    })()
    return () => {
      alive = false
    }
  }, [account.id])

  /** Every model this provider can be asked about, with what is stored now. */
  const rows = useMemo(() => {
    const stored = new Map((account.modelLimits ?? []).map((limit) => [limit.id, limit]))
    const seen = new Set<string>()
    const out: LimitRow[] = []
    const push = (
      id: string,
      name?: string,
      suggestedWindow?: number | null,
      suggestedMax?: number | null,
      suggestedLevels?: readonly string[],
    ) => {
      if (!id || seen.has(id)) return
      seen.add(id)
      const limit = stored.get(id)
      // The catalogue knows a built-in model's ladder even though `models.json`
      // says nothing about it; with nothing stored, that is what the boxes start
      // from, so ticking "supports thinking" offers the rungs pi really has.
      const levels = limit?.thinkingLevels ?? [...(suggestedLevels ?? [])]
      out.push({
        id,
        name: name && name !== id ? name : id,
        window: limit?.contextWindow ?? null,
        output: limit?.maxTokens ?? null,
        overridden: Boolean(limit?.overridden),
        reasoning: limit?.reasoning ?? levels.filter(isThinkingLevel).length > 1,
        levels,
        reserve: limit?.reserveTokens ?? null,
        keepRecent: limit?.keepRecentTokens ?? null,
        suggested: {
          contextWindow: suggestedWindow ?? null,
          maxTokens: suggestedMax ?? null,
        },
      })
    }
    for (const model of catalogue?.models ?? []) {
      push(model.id, model.name, model.contextWindow, model.maxTokens, model.thinkingLevels)
    }
    // A stored correction for a model the catalogue no longer lists still has to
    // be reachable, or it can never be taken back out.
    for (const limit of account.modelLimits ?? []) push(limit.id)
    for (const id of account.models) push(id)
    return out
  }, [account.modelLimits, account.models, catalogue])

  const text = (id: string, key: NumberField, fallback: number | null) => {
    const draft = edited[id]
    if (draft) return draft[key]
    return fallback === null ? '' : String(fallback)
  }

  /** A draft row, seeded from what is stored so one edit does not clear the rest. */
  const seed = (row: LimitRow): RowDraft => ({
    contextWindow: row.window === null ? '' : String(row.window),
    maxTokens: row.output === null ? '' : String(row.output),
    reasoning: row.reasoning,
    levels: [...row.levels],
    reserveTokens: row.reserve === null ? '' : String(row.reserve),
    keepRecentTokens: row.keepRecent === null ? '' : String(row.keepRecent),
  })

  const draftOf = (row: LimitRow): RowDraft => edited[row.id] ?? seed(row)

  const edit = (id: string, change: (draft: RowDraft) => RowDraft) => {
    setEdited((current) => {
      const row = rows.find((entry) => entry.id === id)
      if (!row) return current
      return { ...current, [id]: change(current[id] ?? seed(row)) }
    })
  }

  const change = (id: string, key: NumberField, value: string) =>
    edit(id, (draft) => ({ ...draft, [key]: value }))

  const toggleLevel = (id: string, level: string) =>
    edit(id, (draft) => ({
      ...draft,
      levels: draft.levels.includes(level)
        ? draft.levels.filter((value) => value !== level)
        : [...draft.levels, level],
    }))

  const parse = (text: string): number | null => {
    const trimmed = text.trim()
    if (trimmed === '') return null
    const value = Number(trimmed)
    if (!Number.isInteger(value) || value <= 0) {
      throw new Error(t('catalog.providers.limitsNumber'))
    }
    return value
  }

  /** Same reading as `parse`, without throwing: a half-typed number is not an
   * error yet, it is just a row that cannot be saved. */
  const read = (text: string): number | null | typeof NaN => {
    try {
      return parse(text)
    } catch {
      return Number.NaN
    }
  }

  /** Where pi starts compacting: the window the model runs under, less what is
   * held back for the answer. A blank box falls back to the model's own numbers;
   * a half-typed one is not a threshold yet, so the line does not appear. */
  const compactionPoint = (row: LimitRow, draft: RowDraft): number | null => {
    const window =
      draft.contextWindow.trim() === '' ? row.suggested.contextWindow : read(draft.contextWindow)
    const reserve =
      draft.reserveTokens.trim() === '' ? DEFAULT_RESERVE_TOKENS : read(draft.reserveTokens)
    if (window === null || reserve === null || Number.isNaN(window) || Number.isNaN(reserve)) {
      return null
    }
    return window - reserve
  }

  const dirty = Object.keys(edited).filter((id) => {
    const row = rows.find((entry) => entry.id === id)
    if (!row) return false
    const draft = edited[id]
    return (
      read(draft.contextWindow) !== row.window ||
      read(draft.maxTokens) !== row.output ||
      read(draft.reserveTokens) !== row.reserve ||
      read(draft.keepRecentTokens) !== row.keepRecent ||
      draft.reasoning !== row.reasoning ||
      draft.levels.length !== row.levels.length ||
      draft.levels.some((level) => !row.levels.includes(level))
    )
  })

  const save = async () => {
    setBusy(true)
    setError('')
    try {
      let next: ProviderSnapshot | null = null
      for (const id of dirty) {
        const draft = edited[id]
        // A model with thinking switched off offers exactly one level, which is
        // what pi itself does for `reasoning: false`.
        const levels = draft.reasoning
          ? THINKING_LEVELS.filter((level) => draft.levels.includes(level))
          : ['off']
        next = await setProviderModelLimits(account.id, id, {
          contextWindow: parse(draft.contextWindow),
          maxTokens: parse(draft.maxTokens),
          reasoning: draft.reasoning,
          thinkingLevels: levels,
          reserveTokens: parse(draft.reserveTokens),
          keepRecentTokens: parse(draft.keepRecentTokens),
        })
      }
      if (next) onSaved(next)
      else onClose()
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      setBusy(false)
    }
  }

  const needle = query.trim().toLowerCase()
  const visible = rows.filter(
    (row) => !needle || row.id.toLowerCase().includes(needle) || row.name.toLowerCase().includes(needle),
  )
  const unit = t('catalog.providers.limitsUnit')

  return (
    <Shell
      title={t('catalog.providers.limitsTitle', { name: account.name })}
      width={720}
      testId="provider-limits-dialog"
      onClose={onClose}
      foot={
        <>
          <span className="cat-sub">
            {dirty.length > 0
              ? t('catalog.providers.limitsChanged', { count: dirty.length })
              : t('catalog.providers.limitsCount', { count: rows.length })}
          </span>
          <button type="button" className="cat-btn" onClick={onClose}>
            {t('catalog.providers.cancel')}
          </button>
          <button
            type="button"
            className="cat-btn cat-btn-primary"
            data-testid="provider-limits-save"
            disabled={busy || dirty.length === 0}
            onClick={() => void save()}
          >
            {busy ? t('catalog.providers.saving') : t('catalog.providers.save')}
          </button>
        </>
      }
    >
      <div className="cat-form-stack">
        {/* The paragraph that explains both files is reference, not a step: it
            sits in one muted band at the top instead of pushing the first model
            below the fold. */}
        <p className="cat-limits-note">{t('catalog.providers.limitsDesc')}</p>
        {rows.length > 6 && (
          <input
            className="cat-model-search"
            type="search"
            value={query}
            aria-label={t('catalog.providers.limitsSearch')}
            placeholder={t('catalog.providers.limitsSearch')}
            onChange={(event) => setQuery(event.target.value)}
          />
        )}
        {!catalogue && !catalogueError && (
          <p className="cat-empty">{t('catalog.providers.limitsLoading')}</p>
        )}
        {catalogueError && (
          <p className="cat-sub">{t('catalog.providers.limitsCatalogueMissing', { detail: catalogueError })}</p>
        )}
        {visible.map((row) => {
          const draft = draftOf(row)
          const suggestedWindow = row.suggested.contextWindow
          const suggestedOutput = row.suggested.maxTokens
          const point = compactionPoint(row, draft)
          return (
            <div className="cat-limits-card" key={row.id} data-testid={`provider-limit-${row.id}`}>
              <div className="cat-limits-head">
                <span className="cat-limits-id mono" title={row.id}>
                  {row.id}
                </span>
                <span className="cat-limits-tags">
                  {row.overridden && (
                    <span className="cat-badge is-accent">
                      {t('catalog.providers.limitsOverridden')}
                    </span>
                  )}
                  {suggestedWindow !== null ? (
                    <span>
                      {t('catalog.providers.limitsSuggested', {
                        value: formatTokens(suggestedWindow),
                      })}
                    </span>
                  ) : (
                    // Nothing comes from the catalogue, so the window the card
                    // would run under is the stored correction, when there is one.
                    row.window !== null && <span className="mono">{formatTokens(row.window)}</span>
                  )}
                </span>
              </div>

              <div className="cat-limits-fields">
                <label className="cat-limits-field">
                  <span className="cat-limits-label">{t('catalog.providers.limitsWindow')}</span>
                  <span className="cat-limits-input">
                    <input
                      inputMode="numeric"
                      value={text(row.id, 'contextWindow', row.window)}
                      aria-label={t('catalog.providers.limitsWindowFor', { id: row.id })}
                      placeholder={suggestedWindow === null ? '200000' : String(suggestedWindow)}
                      onChange={(event) => change(row.id, 'contextWindow', event.target.value)}
                    />
                    <span className="cat-limits-unit">{unit}</span>
                  </span>
                </label>
                <label className="cat-limits-field">
                  <span className="cat-limits-label">{t('catalog.providers.limitsOutput')}</span>
                  <span className="cat-limits-input">
                    <input
                      inputMode="numeric"
                      value={text(row.id, 'maxTokens', row.output)}
                      aria-label={t('catalog.providers.limitsOutputFor', { id: row.id })}
                      placeholder={suggestedOutput === null ? '8192' : String(suggestedOutput)}
                      onChange={(event) => change(row.id, 'maxTokens', event.target.value)}
                    />
                    <span className="cat-limits-unit">{unit}</span>
                  </span>
                </label>
              </div>
              {(suggestedWindow !== null || suggestedOutput !== null) && (
                <p className="cat-limits-hint">
                  {t('catalog.providers.limitsBlankHint', {
                    window: suggestedWindow === null ? '—' : formatTokens(suggestedWindow),
                    output: suggestedOutput === null ? '—' : formatTokens(suggestedOutput),
                  })}
                </p>
              )}

              {/* Thinking and compaction are the same model's limits, so they stay
                  on the same card rather than behind a second dialog. */}
              <div className="cat-limits-section is-row">
                <label className="cat-limits-toggle">
                  <input
                    type="checkbox"
                    checked={draft.reasoning}
                    aria-label={t('catalog.providers.limitsThinkingFor', { id: row.id })}
                    onChange={(event) =>
                      edit(row.id, (current) => ({ ...current, reasoning: event.target.checked }))
                    }
                  />
                  <span className="cat-limits-section-title">
                    {t('catalog.providers.limitsThinking')}
                  </span>
                  <span className="cat-switch" aria-hidden="true" />
                </label>
                <div className="cat-limits-pills">
                  {THINKING_LEVELS.map((level) => (
                    <label className="cat-pill" key={level}>
                      <input
                        type="checkbox"
                        // A model that does not think has one level, and pretending
                        // otherwise would offer a rung pi answers with an error.
                        disabled={!draft.reasoning}
                        checked={draft.reasoning && draft.levels.includes(level)}
                        aria-label={t('catalog.providers.limitsLevelFor', { id: row.id, level })}
                        onChange={() => toggleLevel(row.id, level)}
                      />
                      <span className="cat-pill-label">{level}</span>
                    </label>
                  ))}
                </div>
              </div>

              <div className="cat-limits-section">
                <div className="cat-limits-fields">
                  <label className="cat-limits-field">
                    <span className="cat-limits-label">{t('catalog.providers.limitsReserve')}</span>
                    <span className="cat-limits-input">
                      <input
                        inputMode="numeric"
                        value={text(row.id, 'reserveTokens', row.reserve)}
                        aria-label={t('catalog.providers.limitsReserveFor', { id: row.id })}
                        placeholder={String(DEFAULT_RESERVE_TOKENS)}
                        onChange={(event) => change(row.id, 'reserveTokens', event.target.value)}
                      />
                      <span className="cat-limits-unit">{unit}</span>
                    </span>
                  </label>
                  <label className="cat-limits-field">
                    <span className="cat-limits-label">
                      {t('catalog.providers.limitsKeepRecent')}
                    </span>
                    <span className="cat-limits-input">
                      <input
                        inputMode="numeric"
                        value={text(row.id, 'keepRecentTokens', row.keepRecent)}
                        aria-label={t('catalog.providers.limitsKeepRecentFor', { id: row.id })}
                        placeholder="20000"
                        onChange={(event) => change(row.id, 'keepRecentTokens', event.target.value)}
                      />
                      <span className="cat-limits-unit">{unit}</span>
                    </span>
                  </label>
                </div>
                {point !== null && (
                  <p className="cat-limits-threshold mono">
                    {t('catalog.providers.limitsThreshold', { value: formatTokens(point) })}
                  </p>
                )}
              </div>
            </div>
          )
        })}
        {rows.length === 0 && !catalogueError && catalogue && (
          <p className="cat-empty">{t('catalog.providers.limitsNone')}</p>
        )}
        {rows.length > 0 && visible.length === 0 && (
          <p className="cat-empty">{t('catalog.providers.syncListEmpty')}</p>
        )}
        {error && (
          <p className="cat-notice is-warn" data-testid="provider-limits-error">
            {error}
          </p>
        )}
      </div>
    </Shell>
  )
}

function KeyDialog({
  account,
  onClose,
  onSaved,
}: {
  account: ProviderAccount
  onClose: () => void
  onSaved: (snapshot: ProviderSnapshot) => void
}) {
  const { t } = useI18n()
  const [key, setKey] = useState('')
  const [extra, setExtra] = useState<Record<string, string>>(() =>
    Object.fromEntries(account.extra.map((field) => [field.env, ''])),
  )
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  const save = async () => {
    if (!key.trim()) {
      setError(t('catalog.providers.keyRequired'))
      return
    }
    setBusy(true)
    setError('')
    try {
      const values = account.extra
        .map((field) => ({ name: field.env, value: (extra[field.env] ?? '').trim() }))
        .filter((item) => item.value.length > 0)
      const next = await setProviderKey(account.id, key.trim(), values)
      onSaved(next)
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Shell
      title={t('catalog.providers.keyTitle', { name: account.name })}
      description={
        account.keyEnv
          ? t('catalog.providers.keyDesc', { env: account.keyEnv })
          : t('catalog.providers.keyDescPlain')
      }
      testId="provider-key-dialog"
      onClose={onClose}
      foot={
        <>
          <button type="button" className="cat-btn" onClick={onClose}>
            {t('catalog.providers.cancel')}
          </button>
          <button
            type="button"
            className="cat-btn cat-btn-primary"
            data-testid="provider-key-save"
            disabled={busy}
            onClick={() => void save()}
          >
            {busy ? t('catalog.providers.saving') : t('catalog.providers.save')}
          </button>
        </>
      }
    >
      <div className="cat-form-stack">
        <label>
          <span>{t('catalog.providers.apiKey')}</span>
          <input
            type="password"
            value={key}
            autoFocus
            autoComplete="off"
            aria-label={t('catalog.providers.apiKey')}
            placeholder="sk-…"
            onChange={(event) => setKey(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter') void save()
            }}
          />
        </label>
        {account.extra.map((field) => (
          <label key={field.env}>
            <span>
              {field.label}
              {field.required ? ' *' : ''}
            </span>
            <input
              value={extra[field.env] ?? ''}
              aria-label={field.label}
              placeholder={field.env}
              onChange={(event) =>
                setExtra((current) => ({ ...current, [field.env]: event.target.value }))
              }
            />
            <small className="cat-sub mono">{field.env}</small>
          </label>
        ))}
        {account.oauthLabel && (
          <p className="cat-sub">{t('catalog.providers.keyOrSignIn', { label: account.oauthLabel })}</p>
        )}
        {error && <p className="cat-notice is-warn">{error}</p>}
      </div>
    </Shell>
  )
}

/** Model ids arrive one per line or comma separated; blanks are noise. */
function splitModelIds(text: string): string[] {
  return text
    .split(/[\n,]+/)
    .map((value) => value.trim())
    .filter(Boolean)
}

function CustomProviderDialog({
  apis,
  onClose,
  onSaved,
}: {
  apis: string[]
  onClose: () => void
  onSaved: (snapshot: ProviderSnapshot) => void
}) {
  const { t } = useI18n()
  const [id, setId] = useState('')
  const [name, setName] = useState('')
  const [baseUrl, setBaseUrl] = useState('')
  const [api, setApi] = useState(apis[0] ?? 'openai-completions')
  const [models, setModels] = useState<string[]>([])
  const [draft, setDraft] = useState('')
  const [options, setOptions] = useState<Array<{ id: string; checked: boolean }> | null>(null)
  /** What the last sync reported for each id: the route's own numbers. */
  const [probed, setProbed] = useState<
    Record<string, { contextWindow: number | null; maxTokens: number | null }>
  >({})
  const [apiKey, setApiKey] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [syncing, setSyncing] = useState(false)
  const [syncNote, setSyncNote] = useState('')
  const [syncError, setSyncError] = useState('')

  // Ids are chips, not lines of text: a fetched list can be long, and typing
  // into a textarea that something else rewrites is how the old form felt.
  const addIds = (ids: string[]) => {
    setModels((current) => {
      const next = [...current]
      for (const id of ids) {
        const value = id.trim()
        if (value && !next.includes(value)) next.push(value)
      }
      return next
    })
  }

  const commitDraft = () => {
    const ids = splitModelIds(draft)
    if (ids.length === 0) return
    addIds(ids)
    setDraft('')
  }

  // Fetch the provider's own list and offer it as a checklist. Nothing is
  // added until the reader picks: a gateway can report hundreds of aliases run
  // the first time. The host tries the common API shapes in order, so an
  // unusual auth header or a Gemini-style path still answers.
  const syncModels = async () => {
    if (!baseUrl.trim()) {
      setSyncError(t('catalog.providers.syncNeedsUrl'))
      return
    }
    commitDraft()
    setSyncing(true)
    setSyncNote('')
    setSyncError('')
    setOptions(null)
    try {
      const report = await fetchProviderModels({
        baseUrl: baseUrl.trim(),
        api,
        apiKey: apiKey.trim() || undefined,
      })
      if (report.models.length === 0) {
        const detail = report.attempts
          .filter((attempt) => attempt.detail)
          .slice(0, 3)
          .map((attempt) => `${attempt.label}: ${attempt.detail}`)
          .join(' · ')
        setSyncError(t('catalog.providers.syncEmpty', { detail: detail || '—' }))
        return
      }
      const unique = [...new Set(report.models.map((id) => id.trim()).filter(Boolean))]
      const fresh = unique.filter((id) => !models.includes(id))
      if (fresh.length === 0) {
        setSyncNote(t('catalog.providers.syncNoNew', { count: unique.length }))
        return
      }
      setOptions(unique.map((id) => ({ id, checked: fresh.includes(id) })))
      setProbed(report.limits ?? {})
      const known = unique.filter((id) => report.limits?.[id]?.contextWindow).length
      setSyncNote(
        known > 0
          ? t('catalog.providers.syncDoneWithLimits', { count: unique.length, known })
          : t('catalog.providers.syncDone', { count: unique.length }),
      )
    } catch (cause) {
      setSyncError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      setSyncing(false)
    }
  }

  const addChecked = () => {
    if (!options) return
    const picked = options
      .filter((option) => option.checked && !models.includes(option.id))
      .map((option) => option.id)
    addIds(picked)
    setOptions(null)
    setSyncNote(t('catalog.providers.modelsAdded', { count: picked.length }))
  }

  const pickedCount = options?.filter(
    (option) => option.checked && !models.includes(option.id),
  ).length ?? 0

  const save = async () => {
    if (!id.trim() || !baseUrl.trim()) {
      setError(t('catalog.providers.customRequired'))
      return
    }
    // What is still in the input counts too: pressing save should not need a
    // second Enter first.
    const list = [...models]
    for (const id of splitModelIds(draft)) {
      if (!list.includes(id)) list.push(id)
    }
    if (list.length === 0) {
      setError(t('catalog.providers.customModelsRequired'))
      return
    }
    setBusy(true)
    setError('')
    try {
      const next = await saveCustomProvider({
        id: id.trim(),
        name: name.trim() || undefined,
        baseUrl: baseUrl.trim(),
        api,
        apiKey: apiKey.trim() || undefined,
        // An id the sync found goes in with the numbers it published; an id the
        // reader typed stays a bare id, because nothing is known about it.
        models: list.map((model) =>
          probed[model]?.contextWindow
            ? {
                id: model,
                contextWindow: probed[model].contextWindow,
                maxTokens: probed[model].maxTokens,
              }
            : model,
        ),
      })
      onSaved(next)
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Shell
      title={t('catalog.providers.customTitle')}
      description={t('catalog.providers.customDesc')}
      width={560}
      testId="provider-custom-dialog"
      onClose={onClose}
      foot={
        <>
          <button type="button" className="cat-btn" onClick={onClose}>
            {t('catalog.providers.cancel')}
          </button>
          <button
            type="button"
            className="cat-btn cat-btn-primary"
            data-testid="provider-custom-save"
            disabled={busy}
            onClick={() => void save()}
          >
            {busy ? t('catalog.providers.saving') : t('catalog.providers.save')}
          </button>
        </>
      }
    >
      <div className="cat-form-stack">
        <label>
          <span>{t('catalog.providers.customId')}</span>
          <input
            value={id}
            autoFocus
            aria-label={t('catalog.providers.customId')}
            placeholder="my-gateway"
            onChange={(event) => setId(event.target.value)}
          />
          <small className="cat-sub">{t('catalog.providers.customIdHint')}</small>
        </label>
        <label>
          <span>{t('catalog.providers.customName')}</span>
          <input
            value={name}
            aria-label={t('catalog.providers.customName')}
            placeholder={t('catalog.providers.customNamePlaceholder')}
            onChange={(event) => setName(event.target.value)}
          />
        </label>
        <label>
          <span>{t('catalog.providers.customBaseUrl')}</span>
          <input
            value={baseUrl}
            aria-label={t('catalog.providers.customBaseUrl')}
            placeholder="https://api.example.com/v1"
            onChange={(event) => setBaseUrl(event.target.value)}
          />
        </label>
        <label>
          <span>{t('catalog.providers.customApi')}</span>
          <select
            value={api}
            aria-label={t('catalog.providers.customApi')}
            onChange={(event) => setApi(event.target.value)}
          >
            {apis.map((value) => (
              <option key={value} value={value}>
                {value}
              </option>
            ))}
          </select>
        </label>
        <div>
          <div className="cat-model-field-label">
            <span>{t('catalog.providers.customModels')}</span>
          </div>
          <div className="cat-model-field" data-testid="provider-custom-models">
            {models.map((model) => (
              <span className="cat-model-chip" key={model}>
                <span className="mono">{model}</span>
                <button
                  type="button"
                  className="cat-model-chip-x"
                  aria-label={t('catalog.providers.modelsRemove', { model })}
                  onClick={() =>
                    setModels((current) => current.filter((entry) => entry !== model))
                  }
                >
                  <Icon name="x" size={9} />
                </button>
              </span>
            ))}
            <input
              className="cat-model-input"
              value={draft}
              aria-label={t('catalog.providers.customModels')}
              placeholder={
                models.length === 0 ? t('catalog.providers.modelsPlaceholder') : undefined
              }
              onChange={(event) => setDraft(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Enter' || event.key === ',') {
                  event.preventDefault()
                  commitDraft()
                }
                // Backspace in an empty box takes the last chip back, so a model
                // does not need a mouse to remove.
                if (event.key === 'Backspace' && draft === '' && models.length > 0) {
                  setModels((current) => current.slice(0, -1))
                }
              }}
              onBlur={commitDraft}
            />
          </div>
          <small className="cat-sub">{t('catalog.providers.customModelsHint')}</small>
          <div className="cat-sync-row">
            <button
              type="button"
              className="cat-btn"
              data-testid="provider-custom-sync"
              disabled={syncing || !baseUrl.trim()}
              onClick={() => void syncModels()}
            >
              {syncing ? t('catalog.providers.syncing') : t('catalog.providers.syncModels')}
            </button>
            <small className="cat-sub">{t('catalog.providers.syncHint')}</small>
          </div>
          {options && (
            <div className="cat-model-picker" data-testid="provider-custom-model-picker">
              <div className="cat-model-picker-head">
                <span>{t('catalog.providers.modelsPick')}</span>
                <span className="cat-model-picker-actions">
                  <button
                    type="button"
                    className="cat-btn"
                    onClick={() =>
                      setOptions((current) =>
                        current ? current.map((entry) => ({ ...entry, checked: true })) : current,
                      )
                    }
                  >
                    {t('catalog.providers.modelsSelectAll')}
                  </button>
                  <button
                    type="button"
                    className="cat-btn"
                    onClick={() =>
                      setOptions((current) =>
                        current ? current.map((entry) => ({ ...entry, checked: false })) : current,
                      )
                    }
                  >
                    {t('catalog.providers.modelsSelectNone')}
                  </button>
                </span>
              </div>
              <ul className="cat-model-picker-list">
                {options.map((option) => {
                  const added = models.includes(option.id)
                  return (
                    <li key={option.id}>
                      <label className={added ? 'is-added' : undefined}>
                        <input
                          type="checkbox"
                          checked={added || option.checked}
                          disabled={added}
                          onChange={() =>
                            setOptions((current) =>
                              current
                                ? current.map((entry) =>
                                    entry.id === option.id
                                      ? { ...entry, checked: !entry.checked }
                                      : entry,
                                  )
                                : current,
                            )
                          }
                        />
                        <span className="mono">{option.id}</span>
                        {probed[option.id]?.contextWindow ? (
                          <small
                            className="cat-model-window"
                            title={t('catalog.providers.syncWindowHint')}
                          >
                            {formatTokens(probed[option.id].contextWindow as number)}
                          </small>
                        ) : null}
                        {added && <small>{t('catalog.providers.modelsAlready')}</small>}
                      </label>
                    </li>
                  )
                })}
              </ul>
              <div className="cat-model-picker-foot">
                <button
                  type="button"
                  className="cat-btn cat-btn-primary"
                  data-testid="provider-custom-models-add"
                  disabled={pickedCount === 0}
                  onClick={addChecked}
                >
                  {t('catalog.providers.modelsAdd', { count: pickedCount })}
                </button>
              </div>
            </div>
          )}
          {syncNote && (
            <p className="cat-notice is-ok" data-testid="provider-custom-sync-note">
              {syncNote}
            </p>
          )}
          {syncError && (
            <p className="cat-notice is-warn" data-testid="provider-custom-sync-error">
              {syncError}
            </p>
          )}
        </div>
        <label>
          <span>{t('catalog.providers.customKey')}</span>
          <input
            type="password"
            value={apiKey}
            autoComplete="off"
            aria-label={t('catalog.providers.customKey')}
            placeholder="sk-…"
            onChange={(event) => setApiKey(event.target.value)}
          />
          <small className="cat-sub">{t('catalog.providers.customKeyHint')}</small>
        </label>
        {error && <p className="cat-notice is-warn">{error}</p>}
      </div>
    </Shell>
  )
}

function LoginDialog({
  state,
  busy,
  onAnswer,
  onSubmit,
  onClose,
  onRetry,
}: {
  state: LoginState
  busy: boolean
  onAnswer: (next: (current: LoginState | null) => LoginState | null) => void
  onSubmit: () => void
  onClose: () => void
  onRetry: () => void
}) {
  const { t } = useI18n()
  const prompt = state.prompt
  const secret = prompt?.promptKind === 'secret' || prompt?.promptKind === 'manual_code'

  return (
    <Shell
      title={t('catalog.providers.loginTitle', { name: state.provider.name })}
      description={state.provider.oauthLabel ?? undefined}
      width={520}
      testId="provider-login-dialog"
      onClose={onClose}
      foot={
        <>
          {state.status === 'error' && (
            <button type="button" className="cat-btn" onClick={onRetry}>
              {t('catalog.providers.retry')}
            </button>
          )}
          <button
            type="button"
            className="cat-btn"
            data-testid="provider-login-close"
            onClick={onClose}
          >
            {state.status === 'done' ? t('catalog.providers.close') : t('catalog.providers.cancel')}
          </button>
          {prompt && (
            <button
              type="button"
              className="cat-btn cat-btn-primary"
              data-testid="provider-login-submit"
              disabled={busy || state.answer.trim().length === 0}
              onClick={onSubmit}
            >
              {busy ? t('catalog.providers.submitting') : t('catalog.providers.submit')}
            </button>
          )}
        </>
      }
    >
      <div className="cat-login">
        {state.status === 'starting' && (
          <p className="cat-login-status" data-testid="provider-login-starting">
            <span className="cat-spinner" aria-hidden="true" />
            {t('catalog.providers.loginStarting')}
          </p>
        )}

        {state.status === 'waiting' && !prompt && (
          <p className="cat-login-status">
            <span className="cat-spinner" aria-hidden="true" />
            {t('catalog.providers.loginWaiting')}
          </p>
        )}

        {state.url && (
          <div className="cat-login-block">
            <p>{t('catalog.providers.loginBrowser')}</p>
            <button
              type="button"
              className="cat-btn cat-btn-primary"
              data-testid="provider-login-open"
              onClick={() => void invokeHost('open_external', { url: state.url! }).catch(() => undefined)}
            >
              {t('catalog.providers.openBrowser')}
            </button>
          </div>
        )}

        {state.device && (
          <div className="cat-login-block">
            <p>{t('catalog.providers.loginDevice')}</p>
            <code className="cat-login-code" data-testid="provider-login-code">
              {state.device.code}
            </code>
            {state.device.uri && (
              <button
                type="button"
                className="cat-btn"
                onClick={() =>
                  void invokeHost('open_external', { url: state.device!.uri! }).catch(() => undefined)
                }
              >
                {t('catalog.providers.openVerification')}
              </button>
            )}
          </div>
        )}

        {prompt && (
          <div className="cat-login-block">
            <p>{prompt.message}</p>
            {prompt.options.length > 0 ? (
              <div className="cat-chips">
                {prompt.options.map((option) => (
                  <button
                    key={option.id}
                    type="button"
                    className={`cat-chip${state.answer === option.id ? ' is-active' : ''}`}
                    data-testid={`provider-login-option-${option.id}`}
                    onClick={() =>
                      onAnswer((current) => (current ? { ...current, answer: option.id } : current))
                    }
                    title={option.description ?? undefined}
                  >
                    {option.label}
                  </button>
                ))}
              </div>
            ) : (
              <input
                type={secret ? 'password' : 'text'}
                value={state.answer}
                autoFocus
                autoComplete="off"
                aria-label={prompt.message ?? undefined}
                data-testid="provider-login-answer"
                placeholder={prompt.placeholder ?? ''}
                onChange={(event) =>
                  onAnswer((current) =>
                    current ? { ...current, answer: event.target.value } : current,
                  )
                }
                onKeyDown={(event) => {
                  if (event.key === 'Enter') onSubmit()
                }}
              />
            )}
            {prompt.promptKind === 'manual_code' && (
              <small className="cat-sub">{t('catalog.providers.manualCodeHint')}</small>
            )}
          </div>
        )}

        {state.status === 'done' && (
          <p className="cat-login-done" data-testid="provider-login-done">
            {t('catalog.providers.loginDone', { name: state.provider.name })}
          </p>
        )}

        {state.status === 'error' && (
          <p className="cat-notice is-warn" data-testid="provider-login-error">
            {state.message ?? t('catalog.providers.loginFailed')}
          </p>
        )}

        {state.log.length > 0 && (
          <ul className="cat-login-log">
            {state.log.map((line, index) => (
              <li key={`${index}-${line}`}>{line}</li>
            ))}
          </ul>
        )}
      </div>
    </Shell>
  )
}
