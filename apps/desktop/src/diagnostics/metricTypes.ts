export type Resolution = 'raw' | '5m'

export interface Range {
  from: number
  to: number
  resolution: Resolution
}

export type MetricRead =
  | { kind: 'process_current' }
  | { kind: 'queue_current' }
  | { kind: 'process_history'; profile_id: string | null; range: Range }
  | { kind: 'queue_history'; connection: string | null; queue: string | null; range: Range }
  | { kind: 'alerts' }

export const metricMethods = {
  process_current: 'metrics.process.current',
  queue_current: 'metrics.queue.current',
  process_history: 'metrics.process.history',
  queue_history: 'metrics.queue.history',
  alerts: 'metrics.alerts.list',
} as const

export interface Generation {
  kind: 'worker' | 'scheduler'
  profile_id: string
  slot: number
  instance_id: string
  generation: number
}

export interface Gauge {
  state: 'fresh' | 'unknown' | 'stale' | 'unsupported'
  value: number | null
  reason?: string | null
}

export interface Aggregate {
  state: 'fresh' | 'unknown' | 'stale' | 'unsupported'
  mean: number | null
  min: number | null
  max: number | null
  samples: number
  expected_samples: number
}

export interface ProcessReading {
  identity: Generation
  observed_at: number | null
  cpu_percent: Gauge
  rss_bytes: Gauge
  peak_rss_bytes: Gauge
  uptime_seconds: Gauge
}

interface QueueReading {
  connection: string
  queue: string | null
  requested_queue: string | null
  pending: Gauge & {
    observed_at: number | null
    last_known: { value: number; observed_at: number } | null
  }
}

export interface QueueCurrent {
  enabled: boolean
  polling: { state: 'disabled' | 'ready' } | { state: 'degraded'; cleanup: 'retrying' | 'blocked' }
  queues: QueueReading[]
}

export type Window = { observed_at: number } | { from: number; to: number }
export type ProcessHistory = Generation & Window & {
  sequence: string
  cpu_percent: Gauge | Aggregate
  rss_bytes: Gauge | Aggregate
}

export interface QueueAggregate extends Aggregate {
  observations: number
  periodic_observations: number | null
  transition_observations: number
  legacy_observations: number
}

export interface QueueCoverage {
  periodic: boolean
  legacy: boolean
  initial: boolean
  availability_changed: boolean
  reason_changed: boolean
  identity_changed: boolean
}

export type QueueHistory = Window & {
  sequence: string
  connection: string
  queue: string | null
  pending: Gauge | QueueAggregate
  coverage: QueueCoverage | null
}

export interface History<T> {
  resolution: Resolution
  items: T[]
  next_cursor: string
  has_more: boolean
  retention_floor: number
}

type AlertMetric = 'cpu_percent' | 'rss_bytes'
export interface Episode {
  id: string
  identity: Generation
  rule: { metric: AlertMetric; breach_at: number; clear_at: number; restart: boolean }
  rule_revision: number
  opened_at: number
  breach_observed_at: number
  breach_evidence: { metric: AlertMetric; value: number }
  closed_at: number | null
  closed_reason: string | null
  state: 'active' | 'closed'
  restart: 'attempt_charged' | 'off' | 'cooldown' | 'attempt_limit' | 'other_metric'
  evidence: Gauge
}

export type MetricSnapshot =
  | { kind: 'process_current'; result: { processes: ProcessReading[] } }
  | { kind: 'queue_current'; result: QueueCurrent }
  | { kind: 'process_history'; result: History<ProcessHistory> }
  | { kind: 'queue_history'; result: History<QueueHistory> }
  | { kind: 'alerts'; result: { alerts: Episode[]; next_cursor: string | null } }

export type HistorySnapshot = Extract<MetricSnapshot, { kind: 'process_history' | 'queue_history' }>
export const historyLimit = 512

export function isHistory(snapshot: { kind: string } | undefined): snapshot is HistorySnapshot {
  return snapshot?.kind === 'process_history' || snapshot?.kind === 'queue_history'
}
