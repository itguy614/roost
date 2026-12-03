import { formatMeasurement, gaugeLabel, transitionLabel, type Measurement } from './metricDisplay'
import type { Aggregate, Gauge, ProcessHistory, QueueHistory, Window } from './metricTypes'

export interface HistoryPoint {
  at: number
  end: number
  value: number | null
  state: string
  coverage: string
  sequence: string
  transition: boolean
  periodic: boolean
  cadence: number
}

export function windowBounds(window: Window): [number, number] {
  return 'observed_at' in window ? [window.observed_at, window.observed_at] : [window.from, window.to]
}

function reading(metric: Gauge | Aggregate, measurement: Measurement) {
  const value = metric.state === 'fresh' ? ('mean' in metric ? metric.mean : metric.value) : null
  const coverage = 'mean' in metric
    ? `${metric.samples}/${metric.expected_samples} valid · ${formatMeasurement(metric.min, measurement)} min · ${formatMeasurement(metric.max, measurement)} max`
    : ''
  const state = 'mean' in metric ? value === null ? 'Unavailable' : 'Mean' : gaugeLabel(metric)
  return { value, coverage, state }
}

export function historyPoint(row: ProcessHistory | QueueHistory, measurement: Measurement): HistoryPoint {
  const [at, end] = windowBounds(row)
  const common = { sequence: row.sequence, at, end }
  if ('cpu_percent' in row) {
    const metric = measurement === 'rss_bytes' ? row.rss_bytes : row.cpu_percent
    return { ...common, ...reading(metric, measurement), transition: false, periodic: true, cadence: end > at ? 300 : 2 }
  }
  const data = reading(row.pending, measurement)
  if ('mean' in row.pending) {
    const pending = row.pending
    const policy = pending.periodic_observations === null
      ? 'Legacy ten-second rollup'
      : `${pending.periodic_observations}/${pending.expected_samples} periodic observations`
    return { ...common, ...data,
      coverage: `${data.coverage} · ${policy} · ${pending.transition_observations} transitions · ${pending.legacy_observations} legacy observations`,
      transition: false, periodic: true, cadence: 300 }
  }
  const transition = row.coverage ? transitionLabel(row.coverage) : ''
  const policy = row.coverage?.legacy ? 'Legacy observation' : row.coverage?.periodic ? 'Periodic' : 'Transition only'
  return { ...common, ...data, coverage: [policy, transition].filter(Boolean).join(' · '),
    transition: !!transition, periodic: !!(row.coverage?.periodic || row.coverage?.legacy),
    cadence: row.coverage?.legacy ? 10 : 30 }
}

export function orderPoints(points: HistoryPoint[]): HistoryPoint[] {
  return points.sort((a, b) => a.at - b.at || a.sequence.length - b.sequence.length || a.sequence.localeCompare(b.sequence))
}

export function plotSeries(points: HistoryPoint[], range: { from: number; to: number }, measurement: Measurement) {
  const unit = measurement === 'rss_bytes' ? 1_048_576 : 1
  const max = Math.max(0, ...points.map((point) => (point.value ?? 0) / unit))
  const step = 10 ** Math.floor(Math.log10(max || 1))
  const top = Math.max(measurement === 'cpu_percent' ? 100 : 1, Math.ceil(max / step) * step)
  const span = Math.max(1, range.to - range.from)
  const x = (at: number) => 52 + 548 * (at - range.from) / span
  const y = (value: number) => 140 - 124 * (value / unit) / top
  const path: string[] = []
  const markers: { x: number; y: number; sequence: string; transition: boolean }[] = []
  let previous: HistoryPoint | undefined
  for (const point of points) {
    if (point.value === null) {
      previous = undefined
      continue
    }
    const position = { x: x((point.at + point.end) / 2), y: y(point.value), sequence: point.sequence,
      transition: point.transition }
    if (point.transition) markers.push(position)
    if (!point.periodic) continue
    const connected = previous && point.at > previous.at && point.at - previous.at <= point.cadence
      && previous.cadence === point.cadence
    markers.push({ ...position, sequence: `periodic-${point.sequence}`, transition: false })
    path.push(`${connected ? 'L' : 'M'}${position.x.toFixed(2)} ${position.y.toFixed(2)}`)
    previous = point
  }
  return { path: path.join(' '), markers, ticks: [top, top / 2, 0] }
}
