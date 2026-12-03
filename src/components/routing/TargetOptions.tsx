import type { ProxyTarget } from './model'

type Props = {
  targets: ProxyTarget[]
  labels: Record<ProxyTarget['status'], string>
}

export default function TargetOptions({ targets, labels }: Props) {
  return (['running', 'stopped', 'unknown'] as const).map((status) => {
    const group = targets.filter((target) => target.status === status)
    if (group.length === 0) return null

    return (
      <optgroup
        key={status}
        label={`${labels[status]} (${group.length})`}
        className={status === 'running' ? 'text-ui-positive' : undefined}
      >
        {group.map((target) => (
          <option key={target.instanceId} value={target.instanceId}>
            {target.name} · {labels[status]}
          </option>
        ))}
      </optgroup>
    )
  })
}
