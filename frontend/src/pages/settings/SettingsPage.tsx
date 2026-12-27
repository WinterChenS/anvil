import { useEffect, useState, type ReactNode } from 'react'
import { getHostPreferences, isTauriHost, notificationTest, setHostPreferences } from '../../host/tauri'
import { revealExportedPath } from '../../host/reveal'
import { useLocation, useNavigate } from 'react-router-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import type { MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import ThemeSettings from './ThemeSettings'
import UpdateCard from '../../updates/UpdateCard'
import MemoryPanel from './MemoryPanel'
import MeetingSettingsPanel from './MeetingSettingsPanel'
import SuperbotSettingsPanel from './SuperbotSettingsPanel'
import {
  describeSessionError,
  exportSessionAudit,
  type AuditPeriod,
} from '../../chat/client'
import {
  sampleEnvVars,
  samplePermissions,
  sampleProviders,
  sampleRuntimes,
  useSettingsSample,
} from './settingsData'
import ObservabilityPanel from './ObservabilityPanel'
import { Card, Empty } from './SettingsPrimitives'
import './settings.css'
import { useCatalog } from '../../catalog/useCatalog'
import { PREF_AUDIT_MASK, PREF_AUTO_SYNC, PREF_SHOW_TIMELINE, PREF_SHOW_USAGE, useBoolPreference, useSendShortcut, type SendShortcut } from '../../preferences/flags'
import {
  CatalogModelsPanel,
  CatalogRuntimeTable,
  CatalogSummary,
  PiLegacyImport,
} from '../../catalog/CatalogPanels'

type SectionId = 'general' | 'models' | 'runtime' | 'meeting' | 'superbot' | 'observability' | 'memory' | 'security'

/** What the page-level bar is reporting. A saved setting, a job that finished
 *  and one that failed are three different events and must not share a tone. */
type NoticeKind = 'info' | 'ok' | 'error'
type Notice = { text: string; kind: NoticeKind; path?: string }
type Announce = (message: string, kind?: NoticeKind, path?: string) => void

const SECTIONS: Array<{ id: SectionId; icon: string; labelKey: MessageKey; keywords: string }> = [
  { id: 'general', icon: 'settings', labelKey: 'settings.nav.general', keywords: '通用 工作区 外观 通知' },
  { id: 'models', icon: 'brain', labelKey: 'settings.nav.models', keywords: '模型 供应商 API 密钥 目录' },
  { id: 'runtime', icon: 'terminal', labelKey: 'settings.nav.runtime', keywords: '运行时 并发 环境 权限 沙箱' },
  { id: 'meeting', icon: 'mic', labelKey: 'settings.nav.meeting', keywords: '会议 录制 转写 模型 悬浮 录音' },
  { id: 'superbot', icon: 'sparkle', labelKey: 'settings.nav.superbot', keywords: '超级 Bot 主动跟进 空闲 提醒 proactive superbot' },
  { id: 'observability', icon: 'zap', labelKey: 'settings.nav.observability', keywords: '观测 Token 用量 审计 链路 执行' },
  { id: 'memory', icon: 'database', labelKey: 'settings.nav.memory', keywords: '记忆 长期记忆 偏好 会话 memory' },
  { id: 'security', icon: 'shield', labelKey: 'settings.nav.security', keywords: '安全 权限 确认 审计 数据' },
]

function sectionFromHash(hash: string): SectionId {
  const raw = hash.replace('#', '')
  const key = raw === 'obs' ? 'observability' : raw
  return (SECTIONS.find((section) => section.id === key)?.id ?? 'general') as SectionId
}

export default function SettingsPage() {
  const { t, language, setLanguage } = useI18n()
  const sample = useSettingsSample()
  const location = useLocation()
  const navigate = useNavigate()
  const section = sectionFromHash(location.hash)
  const [navQuery, setNavQuery] = useState('')
  const [notice, setNotice] = useState<Notice | null>(null)

  const sections = SECTIONS.filter((entry) => {
    const query = navQuery.trim().toLowerCase()
    if (!query) return true
    return `${t(entry.labelKey)} ${entry.keywords}`.toLowerCase().includes(query)
  })

  // The isolated sample entry must survive a section switch; otherwise the
  // fixtures disappear as soon as the user opens another section.
  const base = sample ? '/__sample/settings' : '/settings'
  const open = (id: SectionId) => navigate({ pathname: base, search: location.search, hash: id === 'general' ? '' : `#${id}` })
  const announce = (message: string, kind: NoticeKind = 'info', path?: string) =>
    setNotice({ text: message, kind, ...(path ? { path } : {}) })

  return (
    <section className="st-page" data-testid="settings-page" data-sample={sample ? 'true' : 'false'}>
      <span className="st-sr-only" id="route-marker" data-testid="page-marker">
        R0-12 settings · /settings
      </span>
      <div className="st-page-head">
        <div>
          <h1>{t('settings.title')}</h1>
          <p>{t('settings.description')}</p>
        </div>
      </div>

      {sample ? (
        <div className="st-sample-banner" data-testid="sample-banner" role="status">
          <Icon name="sparkle" size={12} />
          {t('settings.sampleBanner')}
        </div>
      ) : null}
      {notice ? (
        <div
          className={`st-notice-bar is-${notice.kind}`}
          data-testid="settings-notice"
          data-kind={notice.kind}
          role={notice.kind === 'error' ? 'alert' : 'status'}
        >
          <span className="st-notice-text">{notice.text}</span>
          {notice.path ? (
            <button
              type="button"
              className="st-btn st-btn-sm st-btn-ghost st-notice-action"
              data-testid="settings-notice-reveal"
              onClick={() => {
                const target = notice.path
                if (!target) return
                void revealExportedPath(target).catch((cause: unknown) => {
                  announce(
                    t('common.openFolderFailed', {
                      message: cause instanceof Error ? cause.message : String(cause),
                    }),
                    'error',
                  )
                })
              }}
            >
              <Icon name="folder" size={12} />
              {t('common.openFolder')}
            </button>
          ) : null}
        </div>
      ) : null}

      <div className="st-layout">
        <nav className="st-nav" aria-label={t('settings.nav.label')}>
          <label className="st-nav-search">
            <Icon name="search" size={12} />
            <input
              data-testid="settings-nav-search"
              type="search"
              value={navQuery}
              placeholder={t('settings.nav.search')}
              aria-label={t('settings.nav.search')}
              onChange={(event) => setNavQuery(event.target.value)}
            />
          </label>
          {sections.map((entry) => (
            <button
              key={entry.id}
              type="button"
              className={`st-nav-item${section === entry.id ? ' is-active' : ''}`}
              aria-current={section === entry.id ? 'true' : undefined}
              data-testid={`settings-nav-${entry.id}`}
              onClick={() => open(entry.id)}
            >
              <Icon name={entry.icon} size={14} />
              {t(entry.labelKey)}
            </button>
          ))}
          {sections.length === 0 ? <div className="st-nav-empty" data-testid="settings-nav-empty">{t('settings.nav.empty')}</div> : null}
        </nav>

        <div className="st-content">
          {section === 'general' ? (
            <>
              <GeneralPanel
                sample={sample}
                language={language}
                onLanguage={setLanguage}
                onNotice={announce}
              />
              <BehaviourCard sample={sample} onNotice={announce} />
              <ThemeSettings />
              <NotificationsCard sample={sample} onNotice={announce} />
            </>
          ) : null}
          {section === 'models' ? <ModelsPanel sample={sample} onNotice={announce} /> : null}
          {section === 'runtime' ? <RuntimePanel sample={sample} onNotice={announce} /> : null}
          {section === 'meeting' ? <MeetingSettingsPanel /> : null}
          {section === 'superbot' ? <SuperbotSettingsPanel sample={sample} /> : null}
          {section === 'observability' ? <ObservabilityPanel sample={sample} onNotice={announce} /> : null}
          {section === 'memory' ? <MemoryPanel /> : null}
          {section === 'security' ? <SecurityPanel sample={sample} onNotice={announce} /> : null}
        </div>
      </div>
    </section>
  )
}

/** Real UI preferences. These are not sample-only switches: both change the
 *  running app, so they stay enabled outside the prototype fixture mode. */
function BehaviourCard({
  sample,
  onNotice,
}: {
  sample: boolean
  onNotice: Announce
}) {
  const { t } = useI18n()
  const [showTimeline, setShowTimeline] = useBoolPreference(PREF_SHOW_TIMELINE, false)
  const [showUsage, setShowUsage] = useBoolPreference(PREF_SHOW_USAGE, true)
  const [autoSync, setAutoSync] = useBoolPreference(PREF_AUTO_SYNC, true)
  const [sendShortcut, setSendShortcut] = useSendShortcut()
  const [closeToBackground, setCloseToBackground] = useState(true)
  useEffect(() => {
    if (sample || !isTauriHost()) return
    let active = true
    void getHostPreferences()
      .then((preferences) => {
        if (active) setCloseToBackground(preferences.closeToBackground !== false)
      })
      .catch(() => {
        // Keep the default resident behaviour when the host cannot answer.
      })
    return () => {
      active = false
    }
  }, [sample])
  const toggleCloseToBackground = () => {
    const next = !closeToBackground
    setCloseToBackground(next)
    if (!isTauriHost()) {
      if (sample) onNotice(t('settings.notice.toggle'))
      return
    }
    void setHostPreferences({ closeToBackground: next })
      .then((preferences) => {
        setCloseToBackground(preferences.closeToBackground !== false)
        onNotice(
          t(preferences.closeToBackground !== false
            ? 'settings.behaviour.closeToBackgroundOn'
            : 'settings.behaviour.closeToBackgroundOff'),
          'ok',
        )
      })
      .catch((cause: unknown) => {
        setCloseToBackground(!next)
        onNotice(describeSessionError(cause), 'error')
      })
  }
  return (
    <Card title={t('settings.behaviour.title')} sub={t('settings.behaviour.sub')} testId="settings-behaviour">
      <div className="st-rows">
        <SettingRow
          title={t('settings.behaviour.sendShortcut')}
          sub={t('settings.behaviour.sendShortcutSub')}
        >
          <select
            className="st-select"
            aria-label={t('settings.behaviour.sendShortcut')}
            data-testid="settings-send-shortcut"
            value={sendShortcut}
            onChange={(event) => setSendShortcut(event.target.value as SendShortcut)}
          >
            <option value="enter">{t('settings.behaviour.sendShortcut.enter')}</option>
            <option value="ctrl-enter">{t('settings.behaviour.sendShortcut.ctrlEnter')}</option>
          </select>
        </SettingRow>
        <SettingRow title={t('settings.behaviour.usage')} sub={t('settings.behaviour.usageSub')}>
          <PrefSwitch
            checked={showUsage}
            label={t('settings.behaviour.usage')}
            testId="settings-show-usage"
            onChange={() => setShowUsage(!showUsage)}
          />
        </SettingRow>
        <SettingRow title={t('settings.behaviour.timeline')} sub={t('settings.behaviour.timelineSub')}>
          <PrefSwitch
            checked={showTimeline}
            label={t('settings.behaviour.timeline')}
            testId="settings-show-timeline"
            onChange={() => setShowTimeline(!showTimeline)}
          />
        </SettingRow>
        <SettingRow title={t('settings.behaviour.autoSync')} sub={t('settings.behaviour.autoSyncSub')}>
          <PrefSwitch
            checked={autoSync}
            label={t('settings.behaviour.autoSync')}
            testId="settings-auto-sync"
            onChange={() => setAutoSync(!autoSync)}
          />
        </SettingRow>
        <SettingRow
          title={t('settings.behaviour.closeToBackground')}
          sub={t('settings.behaviour.closeToBackgroundSub')}
        >
          <PrefSwitch
            checked={closeToBackground}
            label={t('settings.behaviour.closeToBackground')}
            testId="settings-close-to-background"
            disabled={sample}
            onChange={toggleCloseToBackground}
          />
        </SettingRow>
      </div>
    </Card>
  )
}

/** Controlled switch: unlike the sample-only Switch above it has no local state. */
function PrefSwitch({
  checked,
  label,
  testId,
  disabled,
  onChange,
}: {
  checked: boolean
  label: string
  testId: string
  disabled?: boolean
  onChange: () => void
}) {
  return (
    <button
      type="button"
      className="st-switch"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      data-testid={testId}
      disabled={disabled}
      onClick={onChange}
    >
      <span />
    </button>
  )
}

function GeneralPanel({
  sample,
  language,
  onLanguage,
  onNotice,
}: {
  sample: boolean
  language: 'zh-CN' | 'en-US'
  onLanguage: (language: 'zh-CN' | 'en-US') => void
  onNotice: Announce
}) {
  const { t } = useI18n()
  return (
    <div className="st-stack">
      <Card title={t('settings.general.workspace')} sub={t('settings.general.workspaceSub')} testId="settings-workspace">
        <div className="st-rows">
          <SettingRow title={t('settings.general.workspaceName')} sub={t('settings.general.workspaceNameSub')}>
            <input
              className="st-input"
              aria-label={t('settings.general.workspaceName')}
              defaultValue={sample ? 'Anvil 个人工作区' : ''}
              placeholder={sample ? undefined : t('settings.action.unavailable')}
              disabled={!sample}
              onChange={() => undefined}
            />
          </SettingRow>
          <SettingRow title={t('settings.language.title')} sub={t('settings.language.subtitle')}>
            <select
              className="st-select"
              aria-label={t('settings.language.subtitle')}
              value={language}
              onChange={(event) => onLanguage(event.target.value as 'zh-CN' | 'en-US')}
            >
              <option value="zh-CN">{t('settings.language.zh')}</option>
              <option value="en-US">{t('settings.language.en')}</option>
            </select>
          </SettingRow>
          <SettingRow title={t('settings.general.autoArchive')} sub={t('settings.general.autoArchiveSub')}>
            <Switch checked={sample} label={t('settings.general.autoArchive')} disabled={!sample} onChange={() => onNotice(t('settings.notice.toggle'))} />
          </SettingRow>
        </div>
      </Card>
      {/* The update card talks to the host, so the isolated sample page (which
          must render without one) does not include it. */}
      {!sample ? <UpdateCard /> : null}
      {!sample ? <p className="st-hint">{t('settings.general.onlyReal')}</p> : null}
    </div>
  )
}

function NotificationsCard({ sample, onNotice }: { sample: boolean; onNotice: Announce }) {
  const { t } = useI18n()
  const [notifyOnCompletion, setNotifyOnCompletion] = useState(true)
  const [testing, setTesting] = useState(false)

  useEffect(() => {
    if (sample || !isTauriHost()) return
    let active = true
    void getHostPreferences()
      .then((preferences) => {
        if (active && preferences) {
          setNotifyOnCompletion(preferences.notifyOnCompletion !== false)
        }
      })
      .catch(() => {
        // Keep the default enabled behaviour when the host cannot answer.
      })
    return () => {
      active = false
    }
  }, [sample])

  const toggleNotifyOnCompletion = () => {
    const next = !notifyOnCompletion
    setNotifyOnCompletion(next)
    if (!isTauriHost()) {
      if (sample) onNotice(t('settings.notice.toggle'))
      return
    }
    void setHostPreferences({ notifyOnCompletion: next })
      .then((preferences) => {
        setNotifyOnCompletion(preferences.notifyOnCompletion !== false)
        onNotice(
          t(preferences.notifyOnCompletion !== false
            ? 'settings.notify.completionOn'
            : 'settings.notify.completionOff'),
          'ok',
        )
      })
      .catch((cause: unknown) => {
        setNotifyOnCompletion(!next)
        onNotice(describeSessionError(cause), 'error')
      })
  }

  const sendTestNotification = () => {
    if (!isTauriHost()) {
      onNotice(t('settings.notify.testUnavailable'), 'error')
      return
    }
    setTesting(true)
    void notificationTest()
      .then(() => {
        onNotice(t('settings.notify.testSent'), 'ok')
      })
      .catch((cause: unknown) => {
        onNotice(
          t('settings.notify.testFailed', { message: describeSessionError(cause) }),
          'error',
        )
      })
      .finally(() => {
        setTesting(false)
      })
  }

  return (
    <Card title={t('settings.notify.title')} testId="settings-notifications">
      {sample ? (
        <div className="st-rows">
          <SettingRow title={t('settings.notify.pending')} sub={t('settings.notify.pendingSub')}>
            <Switch checked label={t('settings.notify.pending')} onChange={() => onNotice(t('settings.notice.toggle'))} />
          </SettingRow>
          <SettingRow title={t('settings.notify.failed')} sub={t('settings.notify.failedSub')}>
            <Switch checked label={t('settings.notify.failed')} onChange={() => onNotice(t('settings.notice.toggle'))} />
          </SettingRow>
          <SettingRow title={t('settings.notify.weekly')} sub={t('settings.notify.weeklySub')}>
            <Switch checked={false} label={t('settings.notify.weekly')} onChange={() => onNotice(t('settings.notice.toggle'))} />
          </SettingRow>
        </div>
      ) : (
        <div className="st-rows">
          <SettingRow
            title={t('settings.notify.completion')}
            sub={t('settings.notify.completionSub')}
          >
            <PrefSwitch
              checked={notifyOnCompletion}
              label={t('settings.notify.completion')}
              testId="settings-notify-completion"
              onChange={toggleNotifyOnCompletion}
            />
          </SettingRow>
          <SettingRow
            title={t('settings.notify.testTitle')}
            sub={t('settings.notify.testSub')}
          >
            <button
              type="button"
              className="st-btn st-btn-sm"
              data-testid="settings-notify-test"
              disabled={testing}
              onClick={sendTestNotification}
            >
              {testing ? t('settings.notify.testing') : t('settings.notify.test')}
            </button>
          </SettingRow>
        </div>
      )}
    </Card>
  )
}

function ModelsPanel({ sample, onNotice }: { sample: boolean; onNotice: Announce }) {
  const { t } = useI18n()
  const catalog = useCatalog(!sample)
  const [query, setQuery] = useState('')
  const providers = sample
    ? sampleProviders.filter((provider) => {
        const value = query.trim().toLowerCase()
        if (!value) return true
        return `${provider.name} ${provider.host} ${provider.models.join(' ')}`.toLowerCase().includes(value)
      })
    : []

  return (
    <div className="st-stack">
      <Card
        title={t('settings.models.title')}
        sub={sample ? t('settings.models.sub') : undefined}
        testId="settings-models"
        actions={
          <>
            <input
              className="st-input st-input-sm"
              type="search"
              value={query}
              disabled={!sample}
              placeholder={t('settings.models.search')}
              aria-label={t('settings.models.search')}
              onChange={(event) => setQuery(event.target.value)}
            />
            <button type="button" className="st-btn st-btn-sm" disabled={!sample} onClick={() => onNotice(t('settings.notice.addProvider'))}>
              <Icon name="plus" size={12} />
              {t('settings.models.add')}
            </button>
          </>
        }
      >
        {sample ? (
          providers.length > 0 ? (
            <div className="st-table-wrap">
              <table className="st-table" aria-label={t('settings.models.title')}>
                <thead>
                  <tr>
                    <th>{t('settings.table.provider')}</th>
                    <th>{t('settings.table.models')}</th>
                    <th>{t('settings.table.credential')}</th>
                    <th>{t('settings.table.status')}</th>
                    <th className="st-num">{t('settings.table.actions')}</th>
                  </tr>
                </thead>
                <tbody>
                  {providers.map((provider) => (
                    <tr key={provider.id} data-testid="settings-provider-row">
                      <td>
                        <div className="st-provider">
                          <span className="st-mark">{provider.mark}</span>
                          <span>
                            <span className="st-row-title">{provider.name}</span>
                            <span className="st-row-sub">{provider.host}</span>
                          </span>
                        </div>
                      </td>
                      <td>
                        <span className="st-chips">
                          {provider.models.map((model) => <span key={model} className="st-chip mono">{model}</span>)}
                        </span>
                      </td>
                      <td><span className="st-row-sub mono">{provider.key}</span></td>
                      <td><span className="st-badge is-success"><i />{t('settings.models.available')}</span></td>
                      <td className="st-num">
                        <button type="button" className="st-btn st-btn-sm st-btn-ghost" onClick={() => onNotice(t('settings.notice.testProvider', { name: provider.name }))}>
                          {t('settings.models.test')}
                        </button>
                        <button type="button" className="st-iconbtn" aria-label={t('settings.models.more', { name: provider.name })} onClick={() => onNotice(t('settings.notice.providerMenu'))}>
                          <Icon name="more" size={14} />
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <Empty text={t('settings.models.noMatch')} />
          )
        ) : catalog.status === 'ready' ? (
          <div className="st-catalog" data-testid="settings-models-catalog">
            <CatalogSummary view={catalog} />
            <CatalogModelsPanel view={catalog} />
          </div>
        ) : (
          <Empty
            text={
              catalog.status === 'loading' ? t('catalog.loading')
                : catalog.status === 'error' ? t('catalog.error', { message: catalog.error ?? '' })
                  : t('settings.models.empty')
            }
            testId="settings-models-empty"
          />
        )}
      </Card>
    </div>
  )
}

function RuntimePanel({ sample, onNotice }: { sample: boolean; onNotice: Announce }) {
  const { t } = useI18n()
  const catalog = useCatalog(!sample)
  const [permission, setPermission] = useState('balanced')
  const current = samplePermissions.find((entry) => entry.id === permission) ?? samplePermissions[1]

  return (
    <div className="st-stack">
      <Card
        title={t('settings.runtime.title')}
        sub={t('settings.runtime.sub')}
        testId="settings-runtime"
        actions={
          <button type="button" className="st-btn st-btn-sm" disabled={!sample} onClick={() => onNotice(t('settings.notice.addRuntime'))}>
            <Icon name="plus" size={12} />
            {t('settings.runtime.add')}
          </button>
        }
      >
        {sample ? (
          <div className="st-runtimes">
            {sampleRuntimes.map((runtime) => (
              <article key={runtime.id} className={`st-runtime${runtime.isDefault ? ' is-default' : ''}`} data-testid="settings-runtime-card">
                <div className="st-runtime-head">
                  <span className="st-runtime-mark">{runtime.mark}</span>
                  <span className="st-runtime-title">
                    <span className="st-row-title">{runtime.name}</span>
                    <span className="st-row-sub mono">{runtime.cli}</span>
                  </span>
                  <span className={`st-badge ${runtime.state === 'running' ? 'is-success' : ''}`}>
                    <i />{runtime.state === 'running' ? t('settings.runtime.running') : t('settings.runtime.installed')}
                  </span>
                </div>
                <p className="st-runtime-desc">{runtime.description}</p>
                <span className="st-chips">
                  {runtime.models.map((model) => <span key={model} className="st-chip mono">{model}</span>)}
                </span>
                <div className="st-runtime-foot">
                  <span className="st-row-sub">{runtime.usage}</span>
                  <button type="button" className="st-btn st-btn-sm st-btn-ghost" onClick={() => onNotice(t('settings.notice.checkRuntime'))}>{t('settings.runtime.check')}</button>
                  <button type="button" className="st-btn st-btn-sm" onClick={() => onNotice(t('settings.notice.configureRuntime'))}>{t('settings.runtime.configure')}</button>
                </div>
              </article>
            ))}
          </div>
        ) : catalog.status === 'ready' ? (
          <div className="st-catalog" data-testid="settings-runtime-catalog">
            <CatalogSummary view={catalog} />
            <CatalogRuntimeTable view={catalog} onNotice={onNotice} />
            {/* The legacy import is offered only when `~/.pi` still has
                something to carry over; the component hides itself otherwise. */}
            <PiLegacyImport onNotice={onNotice} />
          </div>
        ) : (
          <Empty
            text={catalog.status === 'loading' ? t('catalog.loading') : t('settings.runtime.empty')}
            testId="settings-runtime-empty"
          />
        )}
      </Card>

      <Card title={t('settings.runtime.defaults')} sub={t('settings.runtime.defaultsSub')} testId="settings-runtime-defaults">
        <div className="st-rows">
          <SettingRow title={t('settings.runtime.defaultRuntime')} sub={t('settings.runtime.defaultRuntimeSub')}>
            <select className="st-select" aria-label={t('settings.runtime.defaultRuntime')} disabled={!sample}>
              {sampleRuntimes.map((runtime) => <option key={runtime.id}>{runtime.name}</option>)}
            </select>
          </SettingRow>
          <SettingRow title={t('settings.runtime.cwd')} sub={t('settings.runtime.cwdSub')}>
            <input className="st-input mono" aria-label={t('settings.runtime.cwd')} defaultValue={sample ? '~/work' : ''} disabled={!sample} readOnly />
          </SettingRow>
          <SettingRow title={t('settings.runtime.concurrency')} sub={t('settings.runtime.concurrencySub')}>
            <select className="st-select" aria-label={t('settings.runtime.concurrency')} disabled={!sample}>
              <option>{t('settings.runtime.processes', { count: 4 })}</option>
              <option>{t('settings.runtime.processes', { count: 2 })}</option>
              <option>{t('settings.runtime.processes', { count: 8 })}</option>
            </select>
          </SettingRow>
          <SettingRow title={t('settings.runtime.recover')} sub={t('settings.runtime.recoverSub')}>
            <Switch checked={sample} label={t('settings.runtime.recover')} disabled={!sample} onChange={() => onNotice(t('settings.notice.toggle'))} />
          </SettingRow>
        </div>
      </Card>

      <Card title={t('settings.perm.title')} sub={t('settings.perm.sub')} testId="settings-permissions">
        {sample ? (
          <>
            <div className="st-perms" role="radiogroup" aria-label={t('settings.perm.title')}>
              {samplePermissions.map((entry) => (
                <button
                  key={entry.id}
                  type="button"
                  role="radio"
                  aria-checked={permission === entry.id}
                  className={`st-perm${permission === entry.id ? ' is-selected' : ''}`}
                  onClick={() => {
                    setPermission(entry.id)
                    onNotice(t('settings.notice.permission', { name: t(entry.titleKey as MessageKey) }))
                  }}
                >
                  <span className="st-perm-mark" aria-hidden="true">{permission === entry.id ? '✓' : ''}</span>
                  <span className="st-perm-copy">
                    <span className="st-perm-title">
                      <span>{t(entry.titleKey as MessageKey)}</span>
                      {entry.badgeKey ? <span className="st-badge is-accent">{t(entry.badgeKey as MessageKey)}</span> : null}
                    </span>
                    <span className="st-row-sub">{t(entry.subKey as MessageKey)}</span>
                  </span>
                </button>
              ))}
            </div>
            <div className="st-perm-foot">
              <Icon name="shield" size={13} />
              <span data-testid="settings-permission-summary">{t('settings.perm.current', { name: t(current.titleKey as MessageKey) })}</span>
            </div>
          </>
        ) : (
          <Empty text={t('settings.perm.empty')} testId="settings-perm-empty" />
        )}
      </Card>

      <Card title={t('settings.env.title')} sub={sample ? t('settings.env.sub') : undefined} testId="settings-env">
        {sample ? (
          <div className="st-table-wrap">
            <table className="st-table">
              <thead>
                <tr>
                  <th>{t('settings.env.key')}</th>
                  <th>{t('settings.env.scope')}</th>
                  <th>{t('settings.env.updated')}</th>
                  <th className="st-num">{t('settings.table.actions')}</th>
                </tr>
              </thead>
              <tbody>
                {sampleEnvVars.map((entry) => (
                  <tr key={entry.key} data-testid="settings-env-row">
                    <td className="mono">{entry.key}</td>
                    <td>{entry.scope}</td>
                    <td className="st-row-sub">{entry.updated}</td>
                    <td className="st-num">
                      <button type="button" className="st-btn st-btn-sm st-btn-ghost" onClick={() => onNotice(t('settings.notice.editEnv'))}>{t('settings.env.edit')}</button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <Empty text={t('settings.env.empty')} testId="settings-env-empty" />
        )}
      </Card>
    </div>
  )
}

function SecurityPanel({ sample, onNotice }: { sample: boolean; onNotice: Announce }) {
  const { t } = useI18n()
  const [auditMask, setAuditMask] = useBoolPreference(PREF_AUDIT_MASK, true)
  const [auditPeriod, setAuditPeriod] = useState<AuditPeriod>('30')
  const [exporting, setExporting] = useState(false)
  const generateAudit = async () => {
    if (sample) {
      onNotice(t('settings.notice.auditExport'))
      return
    }
    setExporting(true)
    try {
      const result = await exportSessionAudit(auditPeriod, auditMask)
      onNotice(t('settings.security.exportDone', { count: result.rows, path: result.path }), 'ok', result.path)
    } catch (cause) {
      onNotice(t('settings.security.exportFailed', { message: describeSessionError(cause) }), 'error')
    } finally {
      setExporting(false)
    }
  }
  const rules = [
    { titleKey: 'settings.security.external', subKey: 'settings.security.externalSub' },
    { titleKey: 'settings.security.files', subKey: 'settings.security.filesSub' },
    { titleKey: 'settings.security.credentials', subKey: 'settings.security.credentialsSub' },
    { titleKey: 'settings.security.paid', subKey: 'settings.security.paidSub' },
  ] as const

  return (
    <div className="st-stack">
      <Card title={t('settings.security.rules')} sub={t('settings.security.rulesSub')} testId="settings-security-rules">
        {sample ? (
          <div className="st-rows">
            {rules.map((rule) => (
              <SettingRow key={rule.titleKey} title={t(rule.titleKey)} sub={t(rule.subKey)}>
                <select className="st-select" aria-label={t(rule.titleKey)}>
                  <option>{t('settings.security.mediumFirst')}</option>
                  <option>{t('settings.security.highEach')}</option>
                  <option>{t('settings.security.deny')}</option>
                </select>
              </SettingRow>
            ))}
          </div>
        ) : (
          <Empty text={t('settings.security.empty')} testId="settings-security-empty" />
        )}
      </Card>

      <Card title={t('settings.security.audit')} testId="settings-audit">
        <div className="st-rows">
          <SettingRow title={t('settings.security.exportScope')} sub={t('settings.security.exportScopeSub')}>
            <select
              className="st-select"
              aria-label={t('settings.security.exportScope')}
              data-testid="settings-audit-scope"
              value={auditPeriod}
              onChange={(event) => setAuditPeriod(event.target.value as AuditPeriod)}
            >
              <option value="7">{t('settings.obs.period7')}</option>
              <option value="30">{t('settings.obs.period30')}</option>
              <option value="month">{t('settings.obs.periodMonth')}</option>
            </select>
          </SettingRow>
          <SettingRow title={t('settings.security.mask')} sub={t('settings.security.maskSub')}>
            <Switch
              checked={auditMask}
              value={auditMask}
              label={t('settings.security.mask')}
              onChange={() => {
                setAuditMask(!auditMask)
                onNotice(t(!auditMask ? 'settings.security.maskOn' : 'settings.security.maskOff'))
              }}
            />
          </SettingRow>
          <SettingRow title={t('settings.security.export')} sub={t('settings.security.exportSub')}>
            <button
              type="button"
              className="st-btn"
              data-testid="settings-audit-generate"
              disabled={exporting}
              onClick={() => void generateAudit()}
            >
              <Icon name="download" size={13} />
              {exporting ? t('settings.security.exporting') : t('settings.security.generate')}
            </button>
          </SettingRow>
        </div>
      </Card>

      <Card title={t('settings.security.data')} testId="settings-data">
        {sample ? (
          <div className="st-rows">
            <SettingRow title={t('settings.security.clear')} sub={t('settings.security.clearSub')} danger>
              <button type="button" className="st-btn st-btn-danger" onClick={() => onNotice(t('settings.notice.clear'))}>
                {t('settings.security.choose')}
              </button>
            </SettingRow>
          </div>
        ) : (
          <Empty text={t('settings.security.empty')} />
        )}
      </Card>
    </div>
  )
}

function SettingRow({ title, sub, children, danger }: { title: string; sub: string; children: ReactNode; danger?: boolean }) {
  return (
    <div className={`st-row${danger ? ' is-danger' : ''}`}>
      <div className="st-row-main">
        <div className="st-row-title">{title}</div>
        <div className="st-row-sub">{sub}</div>
      </div>
      <div className="st-row-control">{children}</div>
    </div>
  )
}

function Switch({
  checked,
  label,
  disabled,
  value,
  onChange,
}: {
  checked: boolean
  label: string
  disabled?: boolean
  /** Controlled state, for a preference that must survive other pages. */
  value?: boolean
  onChange: () => void
}) {
  const [on, setOn] = useState(checked)
  const shown = value ?? on
  return (
    <button
      type="button"
      className="st-switch"
      role="switch"
      aria-checked={shown}
      aria-label={label}
      disabled={disabled}
      onClick={() => {
        if (value === undefined) setOn((previous) => !previous)
        onChange()
      }}
    >
      <span />
    </button>
  )
}

/** Exported for the settings test so the section list stays in sync. */
export const SETTINGS_SECTIONS = SECTIONS.map((entry) => entry.id)
