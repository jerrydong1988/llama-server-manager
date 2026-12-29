import type { ReactNode } from 'react'
import { Activity, ChevronRight, GitFork, Globe, Plug, PowerOff, Server } from 'lucide-react'
import { useI18n } from '../../i18n'
import { getProxyLabels } from '../../i18n/pageLabels'
import { getRouterManagementLabels } from '../../i18n/routerManagement'
import { getRoutingWorkspaceLabels } from '../../i18n/routingWorkspace'
import { Button, SelectInput, TextInput } from '../ui'
import { routerSettingBounds, type NumericProxyConfigKey, type ProxyConfig, type ProxyTarget, type RuntimeServiceView } from './model'
import TargetOptions from './TargetOptions'

function Group({
  title,
  summary,
  icon,
  children,
}: {
  title: string
  summary: string
  icon: ReactNode
  children: ReactNode
}) {
  return (
    <details className="router-setting">
      <summary>
        {icon}
        <span className="flex-1">{title}</span>
        <span className="router-setting-summary router-muted truncate font-normal">{summary}</span>
        <ChevronRight className="router-chevron" size={16} />
      </summary>
      <div className="router-setting-body">{children}</div>
    </details>
  )
}

type Props = {
  config: ProxyConfig
  draft: ProxyConfig
  invalid: ReadonlySet<NumericProxyConfigKey | 'port'>
  targets: ProxyTarget[]
  endpoint: string
  requiresLoopback: boolean
  runtime: RuntimeServiceView
  runtimeFresh: boolean
  running: boolean
  busy: boolean
  onChange: (patch: Partial<ProxyConfig>) => void
  onStopRuntime: () => void
}
export default function RouterSettings({
  config,
  draft,
  invalid,
  targets,
  endpoint,
  requiresLoopback,
  runtime,
  runtimeFresh,
  running,
  busy,
  onChange,
  onStopRuntime,
}: Props) {
  const { lang, t } = useI18n()
  const l = getProxyLabels(lang),
    w = getRoutingWorkspaceLabels(lang),
    m = getRouterManagementLabels(lang)
  const originCount = draft.corsAllowedOrigins.filter(origin => origin.trim()).length
  const strategies = {
    priorityFailover: l.priorityFailover,
    roundRobin: l.roundRobin,
    leastBusy: l.leastBusy,
    weighted: l.weighted,
  }
  const bounds = routerSettingBounds(draft)
  const fields: Array<[NumericProxyConfigKey, string]> = [
    ['maxConcurrentRequests', l.maxConcurrentRequests],
    ['requestsPerMinute', l.requestsPerMinute],
    ['queueTimeoutMs', l.queueTimeout],
    ['connectTimeoutMs', l.connectTimeout],
    ['timeoutMs', l.timeout],
    ['streamingIdleTimeoutMs', l.streamingIdleTimeout],
    ['healthCheckIntervalMs', l.healthCheckInterval],
    ['healthCheckTimeoutMs', l.healthCheckTimeout],
    ['unhealthyThreshold', l.unhealthyThreshold],
    ['recoveryCooldownMs', l.recoveryCooldown],
  ]
  function numberField(key: NumericProxyConfigKey | 'port', title: string) {
    const [min, max] = bounds[key]
    const errorId = `router-${key}-error`
    return (
      <label key={key}>
        <span className="router-label">{title}</span>
        <TextInput
          type="number" step={1} min={min} max={max} required
          aria-label={title}
          aria-invalid={invalid.has(key)}
          aria-describedby={invalid.has(key) ? errorId : undefined}
          value={Number.isNaN(draft[key]) ? '' : draft[key]}
          onChange={(e) => onChange({ [key]: e.target.valueAsNumber })}
        />
        {invalid.has(key) && (
          <span id={errorId} role="alert" className="text-xs text-ui-danger">
            {key === 'port' ? t.instanceWorkspace.invalidPort : w.integerRange(min, max)}
          </span>
        )}
      </label>
    )
  }
  return (
    <section aria-labelledby="router-settings-title">
      <header className="router-section-header">
        <h2 id="router-settings-title">{w.settings}</h2>
      </header>
      <div className="router-panel">
        <Group title={w.listen} summary={endpoint} icon={<Plug size={16} />}>
          <div className="grid max-w-xl grid-cols-[minmax(0,1fr)_7rem] gap-3">
            <label>
              <span className="router-label">{l.host}</span>
              <TextInput value={draft.host} onChange={(e) => onChange({ host: e.target.value })} />
            </label>
            {numberField('port', l.port)}
          </div>
          {requiresLoopback && (
            <p role="alert" className="text-sm text-amber-700 dark:text-amber-300">
              {l.loopbackOnlyHint}
            </p>
          )}
          <details className="router-setting">
            <summary>
              {l.apiCompatibility}
              <ChevronRight size={15} className="router-chevron" />
            </summary>
            <section className="space-y-2 px-4 pb-2" aria-label={l.apiCompatibility}>
              <p className="router-hint">{l.apiCompatibilityDesc}</p>
              <dl className="grid gap-1 text-sm">
                {[
                  [l.openAiEndpoint, '/v1/chat/completions'],
                  [l.responsesEndpoint, '/v1/responses'],
                  [l.anthropicEndpoint, '/v1/messages'],
                  [l.tokenCountEndpoint, '/v1/messages/count_tokens'],
                  [l.modelDiscoveryEndpoint, '/v1/models'],
                  [l.slotsEndpoint, '/slots'],
                  [l.readinessEndpoint, '/ready'],
                  [l.metricsEndpoint, '/metrics'],
                ].map(([label, path]) => (
                  <div key={path} className="flex flex-wrap items-baseline gap-x-4">
                    <dt className="min-w-48">{label}</dt>
                    <dd className="break-all font-mono text-xs">
                      {endpoint}
                      {path}
                    </dd>
                  </div>
                ))}
              </dl>
              <p className="router-hint">
                {l.anthropicToolsHint} {l.anthropicScopeHint}
              </p>
            </section>
          </details>
        </Group>
        <Group
          title={w.scheduling}
          summary={strategies[draft.routingStrategy as keyof typeof strategies] ?? draft.routingStrategy}
          icon={<GitFork size={16} />}
        >
          <div className="grid max-w-3xl gap-3 sm:grid-cols-2">
            <label className="min-w-0">
              <span className="router-label">{l.defaultTarget}</span>
              <SelectInput
                className="w-full"
                value={draft.defaultInstanceId}
                onChange={(e) => onChange({ defaultInstanceId: e.target.value })}
              >
                <option value="">{l.noDefault}</option>
                <TargetOptions targets={targets} labels={l} />
              </SelectInput>
            </label>
            <label>
              <span className="router-label">{l.routingStrategy}</span>
              <SelectInput
                className="w-full"
                value={draft.routingStrategy}
                onChange={(e) => onChange({ routingStrategy: e.target.value })}
              >
                {Object.entries(strategies).map(([value, label]) => (
                  <option key={value} value={value}>
                    {label}
                  </option>
                ))}
              </SelectInput>
            </label>
          </div>
          <p className="router-hint">{l.defaultTargetHint}</p>
          <label className="flex items-center gap-3 text-sm">
            <input
              type="checkbox"
              className="router-switch"
              role="switch"
              checked={draft.strictModelRouting}
              onChange={(e) => onChange({ strictModelRouting: e.target.checked })}
            />
            {l.strictRouting}
          </label>
          <p className="router-hint">{l.strictRoutingHint}</p>
        </Group>
        <Group
          title={w.traffic}
          summary={`${l.maxConcurrentRequests} · ${Number.isFinite(draft.maxConcurrentRequests) ? draft.maxConcurrentRequests : '—'}`}
          icon={<Activity size={16} />}
        >
          <p className="router-hint">{l.resilienceHint}</p>
          <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
            {fields.map(([key, title]) => numberField(key, title))}
          </div>
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              checked={draft.fairQueueEnabled}
              onChange={(e) => onChange({ fairQueueEnabled: e.target.checked })}
            />
            {m.fairQueue}
          </label>
          <p className="router-hint">{m.fairHint}</p>
        </Group>
        <Group
          title={w.origins}
          summary={originCount ? originCount.toLocaleString(lang) : w.noOrigins}
          icon={<Globe size={16} />}
        >
          <label className="block">
            <span className="router-label">{l.corsOrigins}</span>
            <TextInput
              aria-label={l.corsOrigins}
              placeholder="https://app.example.com, https://admin.example.com"
              value={draft.corsAllowedOrigins.join(',')}
              onChange={(e) => onChange({ corsAllowedOrigins: e.target.value.split(',') })}
            />
          </label>
          <p className="router-hint">{l.corsOriginsHint}</p>
          <p className="router-hint">{l.apiKeyRelationshipHint}</p>
        </Group>
        <Group
          title={l.keepAliveTitle}
          summary={draft.runtimeServiceEnabled ? l.enabled : l.disabled}
          icon={<Server size={16} />}
        >
          <label className="flex items-center gap-3 text-sm">
            <input
              type="checkbox"
              role="switch"
              className="router-switch"
              checked={draft.runtimeServiceEnabled}
              onChange={(e) => onChange({ runtimeServiceEnabled: e.target.checked })}
            />
            {l.keepAliveTitle}
          </label>
          <p className="router-hint">{l.keepAliveDesc}</p>
          <dl className="flex flex-wrap gap-x-6 gap-y-2 text-sm">
            {[
              [l.runtimeProcess, runtimeFresh && runtime.servicePid > 0 ? `PID ${runtime.servicePid}` : l.unavailable],
              [
                l.loginRecovery,
                !runtimeFresh ? l.unknown : runtime.registeredForLogin ? l.registered : l.notRegistered,
              ],
              [l.managedInstances, runtimeFresh ? runtime.managedInstances : '—'],
            ].map(([name, value]) => (
              <div key={name}>
                <dt className="router-muted">{name}</dt>
                <dd>{value}</dd>
              </div>
            ))}
          </dl>
          {(draft.runtimeServiceEnabled !== config.runtimeServiceEnabled ||
            config.runtimeServiceEnabled !== runtime.backgroundEnabled) && (
            <p className="router-hint">{l.runtimeSyncPending}</p>
          )}
          {runtime.lastError && (
            <p role="alert" className="text-sm text-rose-700 dark:text-rose-300">
              {l.runtimeLastError} · {runtime.lastError}
            </p>
          )}
          {(config.runtimeServiceEnabled || runtime.backgroundEnabled || runtime.managedInstances > 0 || running) && (
            <div className="router-divider">
              <p className="mb-2 text-xs">{l.stopRuntimeDesc}</p>
              <Button variant="danger" size="sm" icon={<PowerOff size={15} />} disabled={busy} onClick={onStopRuntime}>
                {l.stopRuntimeAction}
              </Button>
            </div>
          )}
        </Group>
      </div>
    </section>
  )
}
