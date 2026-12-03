import type { Episode, Gauge, Generation, QueueCoverage } from './metricTypes'

export type Measurement = 'cpu_percent' | 'rss_bytes' | 'pending' | 'seconds'

const reasonLabels: Record<string, string> = {
  awaiting_sample: 'Awaiting sample',
  awaiting_probe: 'Awaiting probe',
  awaiting_cpu_baseline: 'Awaiting CPU baseline',
  first_observation: 'Awaiting CPU baseline',
  first_sample: 'Awaiting CPU baseline',
  counter_reset: 'CPU counter reset',
  sampling_gap: 'Sampling gap',
  process_unavailable: 'Process unavailable',
  driver_unsupported: 'Unsupported adapter',
  framework_unsupported: 'Unsupported Laravel version',
  custom_connector: 'Unsupported custom connector',
  capacity: 'Probe overdue',
  timeout: 'Probe timed out',
  invalid_default: 'No usable default queue',
  connection_missing: 'Connection missing',
  backend_unavailable: 'Queue backend unavailable',
  php_unavailable: 'PHP unavailable',
  project_unavailable: 'Project unavailable',
  cleanup_unconfirmed: 'Probe cleanup unconfirmed',
  output_limit: 'Probe output exceeded its limit',
  invalid_output: 'Invalid probe response',
}

const number = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 })
// Presentation only. History cursors, bucket boundaries and chart geometry use epoch time.
export function createTimeLabels(locale?: string, timeZone?: string) {
  const clock = {
    hour: 'numeric', minute: '2-digit', timeZone, timeZoneName: 'shortOffset',
  } as const
  const date = new Intl.DateTimeFormat(locale, {
    ...clock, year: '2-digit', month: 'numeric', day: 'numeric', second: '2-digit',
  })
  const time = new Intl.DateTimeFormat(locale, clock)
  const seconds = new Intl.DateTimeFormat(locale, { ...clock, second: '2-digit' })
  return {
    dateText: (at: number | null) => at === null ? '—' : date.format(at * 1_000),
    timeText: (at: number, showSeconds = false) => (showSeconds ? seconds : time).format(at * 1_000),
  }
}

export const { dateText, timeText } = createTimeLabels()

export function formatMeasurement(value: number | null, type: Measurement): string {
  if (value === null) return '—'
  if (type === 'cpu_percent') return `${number.format(value)}%`
  if (type === 'rss_bytes') return `${number.format(value / 1_048_576)} MiB`
  if (type === 'seconds') {
    if (value >= 3600) return `${number.format(value / 3600)} h`
    if (value >= 60) return `${number.format(value / 60)} min`
    return `${value} s`
  }
  return number.format(value)
}

export function gaugeLabel(gauge: Gauge): string {
  const state = { unknown: 'Unavailable', fresh: 'Fresh', stale: 'Stale', unsupported: 'Unsupported' }[gauge.state]
  const reason = gauge.reason && reasonLabels[gauge.reason]
  return reason && reason !== state ? `${state} · ${reason}` : state
}

export function identityKey(identity: Generation) {
  return JSON.stringify([identity.kind, identity.profile_id, identity.slot, identity.instance_id, identity.generation])
}

export function profileLabel(kind: Generation['kind'], id: string, profiles: { id: string; name: string }[] | null) {
  return kind === 'scheduler' ? 'Scheduler' : profiles?.find((profile) => profile.id === id)?.name ?? id
}

export function generationLabel(identity: Generation) {
  return `Slot ${identity.slot} · Generation ${identity.generation}`
}

export function restartLabel(restart: Episode['restart']) {
  return { attempt_charged: 'Attempt charged', off: 'Restart off', cooldown: 'In cooldown',
    attempt_limit: 'Attempt limit reached', other_metric: 'Other metric charged the attempt' }[restart]
}

export function transitionLabel(coverage: QueueCoverage) {
  return [
    coverage.initial && 'First observation',
    coverage.availability_changed && 'Availability changed',
    coverage.reason_changed && 'Reason changed',
    coverage.identity_changed && 'Queue identity changed',
  ].filter(Boolean).join(', ')
}
