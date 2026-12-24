import { useEffect, useRef, useState } from 'react'
import { LoaderCircle, Trash2 } from 'lucide-react'
import { confirm } from '@tauri-apps/plugin-dialog'
import { useI18n } from '../../i18n'
import { useAppStore } from '../../store'
import type { CheckpointStatus, Instance } from '../../store/types'
import {
  canClearCheckpoint,
  checkpointOperationLabel,
  checkpointOutcomeLabel,
  checkpointPhaseLabel,
  checkpointReasonLabel,
  formatCheckpointBytes,
} from '../../checkpointView'
import { Badge, Button } from '../ui'

function HitCount({ label, cached, input }: { label: string; cached: number; input: number }) {
  const rate = (cached / input).toLocaleString(undefined, { style: 'percent', maximumFractionDigits: 1 })
  return (
    <div className="min-w-0">
      <span className="block text-ui-muted">{label}</span>
      <span className="block break-words text-sm tabular-nums">
        <strong className={cached ? 'text-ui-positive' : 'text-ui-ink'}>{cached.toLocaleString()}</strong>
        {' / '}{input.toLocaleString()} · {rate}
      </span>
    </div>
  )
}

function RestoreHits({ status }: { status: CheckpointStatus }) {
  const { t } = useI18n()
  const labels = t.checkpoint
  const reuse = status.restore_reuse
  const first = reuse?.first_response
  const latest = reuse?.latest_response
  const samples = Object.values(reuse?.first_by_slot ?? {})
  const observation = status.reuse_observation
  const lastTask = useAppStore(state => state.lastCompletedTaskByInstance[status.instance_id])
  const prefillMs = observation && lastTask?.task_id === observation.task_id
    && lastTask.slot_id === observation.slot_id && lastTask.started_at_ms >= status.updated_at
    ? lastTask.prompt_time_ms : undefined
  const slotDetails = (
    <div className="space-y-1">
      {observation?.slot_id !== undefined && <div>Slot {observation.slot_id}</div>}
      <div>{labels.observedCachedTokens}: {observation?.cached_tokens.toLocaleString() ?? '--'}</div>
      <div>{labels.observedProcessedTokens}: {observation?.processed_tokens.toLocaleString() ?? '--'}</div>
      <div>{labels.observedPrefill}: {prefillMs == null ? '--' : `${prefillMs.toLocaleString()} ms`}</div>
    </div>
  )
  return (
    <div className="space-y-2 border-t border-ui-line pt-3 text-xs leading-5">
      <div className="flex flex-wrap justify-between gap-x-2">
        <strong className="text-ui-ink">{labels.reuseTitle}</strong>
        <span className="text-ui-muted">{labels.hitUnit}</span>
      </div>
      {!first && !observation && <p className="text-ui-muted">{labels.waitingForReuse}</p>}
      {first && <HitCount label={labels.firstResponse} cached={first.cached_tokens} input={first.input_tokens} />}
      {latest && reuse && reuse.measured_responses > 1 && (
        <HitCount label={labels.latestResponse} cached={latest.cached_tokens} input={latest.input_tokens} />
      )}
      {samples.map(sample => (
        <HitCount key={sample.slot_id} label={`Slot ${sample.slot_id} · ${labels.firstSlot}`}
          cached={sample.cached_tokens} input={sample.cached_tokens + sample.processed_tokens} />
      ))}
      {reuse ? observation && (
        <details open={!first}>
          <summary className="cursor-pointer text-ui-muted">{labels.slotDetails}</summary>
          {slotDetails}
        </details>
      ) : slotDetails}
      <p className="text-ui-muted">{labels.observationHint}</p>
    </div>
  )
}

export function CheckpointStatusCard({ instance }: { instance: Instance }) {
  const { t } = useI18n()
  const status = useAppStore(state => state.checkpointStatuses[instance.id])
  const lifecycle = useAppStore(state => state.instanceLifecycle[instance.id])
  const clearCheckpoint = useAppStore(state => state.clearCheckpoint)
  const [clearing, setClearing] = useState(false)
  const mountedRef = useRef(true)
  const canClear = canClearCheckpoint(instance.status, lifecycle, status)

  useEffect(() => {
    mountedRef.current = true
    return () => { mountedRef.current = false }
  }, [])

  const handleClear = async () => {
    if (!await confirm(t.checkpoint.clearConfirm, { title: t.checkpoint.clear, kind: 'warning' })) return
    setClearing(true)
    try {
      await clearCheckpoint(instance.id)
    } catch (error) {
      useAppStore.getState().addRuntimeWarning(`${t.checkpoint.clear}: ${String(error)}`)
    } finally {
      if (mountedRef.current) setClearing(false)
    }
  }

  return (
    <div className="space-y-3 rounded-lg border border-ui-line bg-ui-inset p-3 text-sm">
      <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1">
        <div className="shrink-0 text-xs font-semibold text-ui-body">{t.checkpoint.statusTitle}</div>
        {status && (
          <Badge tone={status.last_outcome === 'failed' ? 'red' : status.phase === 'ready' ? 'emerald' : status.phase === 'ready_cold' ? 'amber' : 'violet'}>
            {checkpointPhaseLabel(status.phase, t.checkpoint)}
          </Badge>
        )}
      </div>
      {status?.unverified && <Badge tone="amber">{t.checkpoint.unverifiedBadge}</Badge>}
      {status ? (
        <div className="grid grid-cols-2 gap-x-4 gap-y-2 text-xs">
          <div>
            <div className="text-ui-muted">{t.checkpoint.routable}</div>
            <div className="mt-0.5 text-ui-ink">{status.routable ? t.checkpoint.yes : t.checkpoint.no}</div>
          </div>
          <div>
            <div className="text-ui-muted">{t.checkpoint.lastOperation}</div>
            <div className="mt-0.5 text-ui-ink">
              {checkpointOperationLabel(status.last_operation, t.checkpoint)} · {checkpointOutcomeLabel(status.last_outcome, t.checkpoint)}
            </div>
          </div>
          {status.slot_count !== undefined && (
            <div className="col-span-2">
              <div className="text-ui-muted">{t.checkpoint.savedSlots}</div>
              <div className="mt-0.5 text-ui-ink">
                {status.checkpoint_slots?.length ?? 0} / {status.slot_count}
                {!!status.checkpoint_slots?.length && ` · Slot ${status.checkpoint_slots.join(', ')}`}
              </div>
            </div>
          )}
          <div>
            <div className="text-ui-muted">{t.checkpoint.promptTokens}</div>
            <div className="mt-0.5 text-ui-ink">{status.prompt_tokens?.toLocaleString() ?? '--'}</div>
          </div>
          <div>
            <div className="text-ui-muted">{t.checkpoint.bytes}</div>
            <div className="mt-0.5 text-ui-ink">{formatCheckpointBytes(status.bytes)}</div>
          </div>
          <div>
            <div className="text-ui-muted">{t.checkpoint.duration}</div>
            <div className="mt-0.5 text-ui-ink">{status.duration_ms === undefined ? '--' : `${status.duration_ms.toLocaleString()} ms`}</div>
          </div>
          <div>
            <div className="text-ui-muted">{t.checkpoint.updatedAt}</div>
            <div className="mt-0.5 break-words text-ui-ink">{status.updated_at > 0 ? new Date(status.updated_at).toLocaleString() : '--'}</div>
          </div>
          <div className="col-span-2">
            <div className="text-ui-muted">{t.checkpoint.reason}</div>
            <div className="mt-0.5 leading-5 text-ui-ink">{checkpointReasonLabel(status, t.checkpoint)}</div>
          </div>
        </div>
      ) : (
        <p className="text-xs leading-5 text-ui-muted">{t.checkpoint.noData}</p>
      )}
      {status?.phase === 'ready' && <RestoreHits status={status} />}
      <Button
        onClick={() => void handleClear()}
        disabled={!canClear || clearing}
        variant="danger"
        size="sm"
        className="w-full"
        icon={clearing ? <LoaderCircle className="h-3.5 w-3.5 animate-spin" /> : <Trash2 className="h-3.5 w-3.5" />}
      >
        {t.checkpoint.clear}
      </Button>
    </div>
  )
}
