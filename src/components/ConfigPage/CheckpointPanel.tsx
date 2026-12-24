import { useEffect, useRef, useState } from 'react'
import { AlertTriangle, DatabaseZap, ShieldCheck } from 'lucide-react'
import { confirm } from '@tauri-apps/plugin-dialog'
import type { Translations } from '../../i18n'
import { useAppStore, type CheckpointEligibility, type InstanceConfig, type KvCheckpointConfig } from '../../store'
import { invokeApp as invoke } from '../../lib/ipc'
import { Badge, Button, InsetSurface, SectionHeader, Surface, TextInput } from '../ui'
import { Toggle, matchesParameter } from './shared'
import { CheckpointValidation } from './CheckpointValidation'

const REQUIRED_SETTING_REASONS = new Set([
  'parallel_must_be_one',
  'prompt_cache_required',
  'prompt_cache_retention_required',
  'multi_slot_idle_cache_unsupported',
  'slots_required',
  'sliding_window_requires_full_cache',
  'context_checkpoints_required',
])

const boundedInteger = (value: string, minimum: number, maximum: number) => {
  const parsed = Number.parseInt(value, 10)
  if (!Number.isFinite(parsed)) return minimum
  return Math.min(maximum, Math.max(minimum, parsed))
}

export function CheckpointPanel({
  config,
  engineExe,
  searchQuery = '',
  instanceId,
  labels,
  onCheckpointChange,
  onApplyRequirements,
}: {
  config: InstanceConfig
  searchQuery?: string
  engineExe?: string
  instanceId: string
  labels: Translations['checkpoint']
  onCheckpointChange: (next: KvCheckpointConfig) => void
  onApplyRequirements: (reasons: string[]) => void
}) {
  const [eligibility, setEligibility] = useState<CheckpointEligibility | null>(null)
  const [loading, setLoading] = useState(false)
  const [validationRevision, setValidationRevision] = useState(0)
  const mountedRef = useRef(true)
  const policy = config.kv_checkpoint
  const reasons = eligibility?.reasons ?? []
  const canRepair = policy.enabled && !loading && !eligibility?.eligible
    && reasons.some(reason => REQUIRED_SETTING_REASONS.has(reason))
  const update = <K extends keyof KvCheckpointConfig>(key: K, value: KvCheckpointConfig[K]) => {
    onCheckpointChange({ ...policy, [key]: value })
  }

  useEffect(() => {
    mountedRef.current = true
    return () => { mountedRef.current = false }
  }, [])

  useEffect(() => {
    let disposed = false
    if (!policy.enabled) {
      setEligibility({ eligible: false, reason_code: 'disabled', reasons: ['disabled'] })
      setLoading(false)
      return () => { disposed = true }
    }
    if (config.launch_mode !== 'managed') {
      setEligibility({ eligible: false, reason_code: 'manual_launch_unsupported', reasons: ['manual_launch_unsupported'] })
      setLoading(false)
      return () => { disposed = true }
    }
    if (!engineExe) {
      setEligibility({ eligible: false, reason_code: 'engine_capability_missing', reasons: ['engine_capability_missing'] })
      setLoading(false)
      return () => { disposed = true }
    }

    setLoading(true)
    const timer = setTimeout(() => {
      void invoke<CheckpointEligibility>('get_checkpoint_eligibility', { config, engineExe })
        .then(result => { if (!disposed) setEligibility(result) })
        .catch(() => {
          if (!disposed) setEligibility({
            eligible: false,
            reason_code: 'unsupported_configuration',
            reasons: ['unsupported_configuration'],
          })
        })
        .finally(() => { if (!disposed) setLoading(false) })
    }, 250)
    return () => {
      disposed = true
      clearTimeout(timer)
    }
  }, [config, engineExe, policy.enabled, validationRevision])

  const applyRequirements = async () => {
    if (!await confirm(labels.applyRequirementsConfirm, { title: labels.configTitle, kind: 'warning' })) return
    if (mountedRef.current && useAppStore.getState().activeConfigInstanceId === instanceId) onApplyRequirements(reasons)
  }

  return (
    <Surface as="section" id="config-checkpoint" data-config-field="kv_checkpoint" data-config-search-match={matchesParameter(searchQuery, labels.configTitle, 'kv_checkpoint') || undefined} className="p-5">
      <div className="flex flex-col gap-4 lg:flex-row lg:items-start lg:justify-between">
        <div className="flex min-w-0 items-start gap-3">
          <div className="rounded-lg border border-ui-line bg-ui-muted p-3 text-ui-body">
            <DatabaseZap className="h-5 w-5" />
          </div>
          <SectionHeader title={labels.configTitle} description={labels.configDescription} />
        </div>
        <Badge tone="violet" className="shrink-0">{labels.experimentalBadge}</Badge>
      </div>

      <div className="mt-4 grid gap-3 lg:grid-cols-3">
        <InsetSurface className="p-3 text-xs leading-5 text-ui-warn">
          <AlertTriangle className="mb-2 h-4 w-4" />
          {labels.experimental}
        </InsetSurface>
        <InsetSurface className="p-3 text-xs leading-5 text-ui-muted">
          <ShieldCheck className="mb-2 h-4 w-4 text-ui-positive" />
          {labels.sensitive}
        </InsetSurface>
        <InsetSurface className="p-3 text-xs leading-5 text-ui-info">
          <DatabaseZap className="mb-2 h-4 w-4" />
          {labels.proxyRequirement}
        </InsetSurface>
      </div>

      <div className="mt-5 grid gap-4 sm:grid-cols-2 xl:grid-cols-5">
        <Toggle searchMatch={matchesParameter(searchQuery, labels.enabled, 'enabled')} label={labels.enabled} value={policy.enabled} onChange={value => update('enabled', value)} title={labels.enabledTip} />
        <Toggle searchMatch={matchesParameter(searchQuery, labels.autoSave, 'auto_save')} label={labels.autoSave} value={policy.auto_save} onChange={value => update('auto_save', value)} title={labels.autoSaveTip} disabled={!policy.enabled} />
        <Toggle searchMatch={matchesParameter(searchQuery, labels.autoRestore, 'auto_restore')} label={labels.autoRestore} value={policy.auto_restore} onChange={value => update('auto_restore', value)} title={labels.autoRestoreTip} disabled={!policy.enabled} />
        <label className={!policy.enabled ? 'opacity-50' : ''} title={labels.storageLimitTip} data-config-search-match={matchesParameter(searchQuery, labels.storageLimit, 'storage_limit_gib') || undefined}>
          <span className="mb-1 block text-xs font-medium text-ui-muted">{labels.storageLimit}</span>
          <TextInput
            type="number"
            min={1}
            max={1024}
            step={1}
            value={policy.storage_limit_gib}
            disabled={!policy.enabled}
            onChange={event => update('storage_limit_gib', boundedInteger(event.target.value, 1, 1024))}
            className="h-10 w-full"
          />
        </label>
        <label className={!policy.enabled ? 'opacity-50' : ''} title={labels.minimumTokensTip} data-config-search-match={matchesParameter(searchQuery, labels.minimumTokens, 'minimum_prompt_tokens') || undefined}>
          <span className="mb-1 block text-xs font-medium text-ui-muted">{labels.minimumTokens}</span>
          <TextInput
            type="number"
            min={1}
            max={1_048_576}
            step={1}
            value={policy.minimum_prompt_tokens}
            disabled={!policy.enabled}
            onChange={event => update('minimum_prompt_tokens', boundedInteger(event.target.value, 1, 1_048_576))}
            className="h-10 w-full"
          />
        </label>
      </div>

      <div className="mt-4 grid gap-4 sm:grid-cols-2">
        <label className={!policy.enabled || !policy.auto_save ? 'opacity-50' : ''} title={labels.idleSaveTip} data-config-search-match={matchesParameter(searchQuery, labels.idleSave, 'idle_save_seconds') || undefined}>
          <span className="mb-1 block text-xs font-medium text-ui-muted">{labels.idleSave}</span>
          <TextInput type="number" min={0} max={86_400} step={1}
            value={policy.idle_save_seconds ?? 0} disabled={!policy.enabled || !policy.auto_save}
            onChange={event => update('idle_save_seconds', boundedInteger(event.target.value, 0, 86_400))}
            className="h-10 w-full" />
          <span className="mt-1 block text-xs text-ui-muted">{labels.idleSaveTip}</span>
        </label>
        <Toggle searchMatch={matchesParameter(searchQuery, labels.preserveLonger, 'preserve_longer')} label={labels.preserveLonger} value={policy.preserve_longer ?? false}
          onChange={value => update('preserve_longer', value)} title={labels.preserveLongerTip}
          disabled={!policy.enabled} />
      </div>

      <CheckpointValidation key={instanceId} config={config} engineExe={engineExe ?? ''} eligibility={loading ? null : eligibility} labels={labels}
        onChange={onCheckpointChange}
        onValidated={() => setValidationRevision(value => value + 1)} />

      {policy.enabled && (
        <InsetSurface className="mt-5 p-4">
          <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
            <div className="min-w-0">
              <p className="text-xs font-semibold uppercase tracking-wide text-ui-muted">{labels.eligibility}</p>
              <p className={`mt-1 text-sm font-medium ${eligibility?.eligible && !policy.accept_unverified_risk ? 'text-ui-positive' : 'text-ui-warn'}`}>
                {loading ? labels.checking : !eligibility?.eligible ? labels.ineligible
                  : eligibility.qualification === 'unverified' ? labels.unverifiedEligible : labels.eligible}
              </p>
              {!loading && reasons.length > 0 && (
                <ul className="mt-2 space-y-1 text-xs text-ui-muted">
                  {reasons.map(reason => (
                    <li key={reason}>
                      • {labels.reasons[reason as keyof typeof labels.reasons] || reason}
                      {reason === 'custom_arguments_unsupported' && (eligibility?.custom_argument_blockers?.length ?? 0) > 0 && (
                        <span className="ml-1 inline-flex flex-wrap gap-1 align-middle">
                          {eligibility?.custom_argument_blockers?.map(blocker => (
                            <code key={blocker} className="rounded bg-ui-inset px-1 py-0.5 text-[11px]">{blocker}</code>
                          ))}
                        </span>
                      )}
                    </li>
                  ))}
                </ul>
              )}
              <p className="mt-3 text-xs text-ui-muted">{labels.requiredSettings}</p>
            </div>
            {canRepair && (
              <Button type="button" onClick={() => void applyRequirements()} variant="secondary" size="sm" className="shrink-0">
                {labels.applyRequirements}
              </Button>
            )}
          </div>
        </InsetSurface>
      )}
    </Surface>
  )
}
