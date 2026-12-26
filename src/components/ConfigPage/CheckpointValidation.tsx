import { useEffect, useId, useRef, useState } from 'react'
import { confirm } from '@tauri-apps/plugin-dialog'
import type { Translations } from '../../i18n'
import type { CheckpointEligibility, InstanceConfig, KvCheckpointConfig } from '../../store'
import { invokeApp } from '../../lib/ipc'
import { Button } from '../ui'

type Policy = 'standard' | 'local' | 'unverified'

export function CheckpointValidation({ config, engineExe, eligibility, labels, onChange, onValidated }: {
  config: InstanceConfig
  engineExe: string
  eligibility: CheckpointEligibility | null
  labels: Translations['checkpoint']
  onChange: (policy: KvCheckpointConfig) => void
  onValidated: () => void
}) {
  const [running, setRunning] = useState(false)
  const [confirming, setConfirming] = useState(false)
  const group = useId()
  const policy = config.kv_checkpoint
  const selected: Policy = policy.allow_local_validation ? 'local' : policy.accept_unverified_risk ? 'unverified' : 'standard'
  const [message, setMessage] = useState('')
  const mounted = useRef(true)
  const currentConfig = useRef(config)
  const validationId = useRef<string | null>(null)
  useEffect(() => { mounted.current = true; return () => { mounted.current = false } }, [])
  useEffect(() => { currentConfig.current = config; setMessage('') }, [config, engineExe])

  const selectPolicy = async (next: Policy) => {
    if (next === 'unverified') {
      setConfirming(true)
      try {
        if (!await confirm(labels.riskWarning, {
          title: labels.forceUnverified, kind: 'warning', okLabel: labels.acceptRisk, cancelLabel: labels.cancelRisk,
        })) return
      } catch {
        if (mounted.current) setMessage(labels.confirmationFailed)
        return
      } finally {
        if (mounted.current) setConfirming(false)
      }
    }
    if (mounted.current && currentConfig.current === config) {
      onChange({ ...policy, allow_local_validation: next === 'local', accept_unverified_risk: next === 'unverified' })
    }
  }

  const validate = async () => {
    validationId.current = crypto.randomUUID()
    setRunning(true)
    setMessage(labels.validationRunning)
    try {
      await invokeApp('validate_checkpoint_locally', { config, engineExe, validationId: validationId.current })
      if (mounted.current) { setMessage(labels.validationPassed) }
    } catch (error) {
      if (mounted.current) setMessage(`${labels.validationFailed}: ${error instanceof Error ? error.message : String(error)}`)
    } finally {
      validationId.current = null
      if (mounted.current) { setRunning(false); onValidated() }
    }
  }
  const cancel = async () => {
    const id = validationId.current
    setMessage(labels.validationCancelling)
    try {
      await invokeApp('cancel_checkpoint_validation', { validationId: id })
    } catch (error) {
      if (mounted.current && validationId.current === id) setMessage(`${labels.validationFailed}: ${error instanceof Error ? error.message : String(error)}`)
    }
  }
  const qualification = eligibility?.qualification
  return (
    <div className="mt-5 space-y-3 border-t border-ui-line pt-4">
      <fieldset disabled={!policy.enabled || running || confirming} className="min-w-0 disabled:opacity-60">
        <legend className="mb-2 text-sm font-semibold text-ui-ink">{labels.strategy}</legend>
        <div className="grid gap-2 xl:grid-cols-3">
          {(['standard', 'local', 'unverified'] as const).map(mode => (
            <label key={mode} className={`flex min-w-0 items-center gap-2 rounded-lg border px-3 py-3 text-sm leading-5 has-[:focus-visible]:ring-2 ${selected !== mode
              ? 'border-ui-line text-ui-body' : mode === 'unverified' ? 'border-current text-ui-warn' : 'border-current bg-ui-inset text-ui-info'}`}>
              <input type="radio" name={group} value={mode} checked={selected === mode}
                className="h-4 w-4 shrink-0 accent-current" onChange={() => void selectPolicy(mode)} />
              {mode === 'standard' ? labels.standardOnly : mode === 'local' ? labels.allowLocalValidation : labels.forceUnverified}
            </label>
          ))}
        </div>
      </fieldset>
      <p className={`max-w-3xl text-xs leading-5 ${selected === 'unverified' ? 'text-ui-warn' : 'text-ui-muted'}`}>
        {selected === 'standard' ? labels.standardTip : selected === 'local' ? labels.localValidationTip : labels.riskWarning}
      </p>
      {qualification && <p className="text-sm font-medium text-ui-body">{labels.qualification[qualification]}</p>}
      {selected === 'local' && policy.enabled && (
        <div className="flex flex-wrap items-center gap-3">
          <Button type="button" variant="secondary" size="sm" disabled={running || !eligibility?.can_validate || !engineExe}
            onClick={() => void validate()}>{running ? labels.validationRunning : labels.validateLocally}</Button>
          {running && <Button type="button" variant="secondary" size="sm" onClick={() => void cancel()}>{labels.cancelValidation}</Button>}
        </div>
      )}
      {message && <p role="status" aria-live="polite" className="max-w-3xl break-words text-xs leading-5 text-ui-muted">{message}</p>}
    </div>
  )
}
