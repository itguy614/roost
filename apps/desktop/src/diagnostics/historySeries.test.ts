import { expect, it } from 'vitest'
import { historyPoint, plotSeries, type HistoryPoint } from './historySeries'
import type { QueueHistory } from './metricTypes'

const point = (at: number, value: number | null): HistoryPoint => ({
  at, end: at, value, sequence: String(at), coverage: '', state: '',
  transition: false, periodic: true, cadence: 2,
})

it('uses actual timestamps, extends above one CPU core, and breaks on absent samples', () => {
  const series = plotSeries([point(0, 0), point(2, 140), point(4, null), point(6, 42), point(10, 120)],
    { from: 0, to: 10 }, 'cpu_percent')
  expect(series.ticks[0]).toBeGreaterThan(140)
  expect(series.markers.map((marker) => marker.x)).toEqual([52, 161.6, 380.8, 600])
  expect(series.path.match(/M/g)).toHaveLength(3)
  expect(series.path.match(/L/g)).toHaveLength(1)
})

it('preserves periodic counts, overlapping transitions, and legacy rollup coverage', () => {
  const row = {
    connection: 'database', queue: 'ready', sequence: '1', from: 0, to: 300, coverage: null,
    pending: { state: 'fresh', mean: 7, min: 0, max: 10, samples: 9, expected_samples: 10, observations: 12,
      periodic_observations: 10, transition_observations: 3, legacy_observations: 0 },
  } satisfies QueueHistory
  expect(historyPoint(row, 'pending')).toMatchObject({
    at: 0, end: 300, value: 7, coverage: expect.stringContaining('10/10 periodic observations · 3 transitions'),
  })
  const legacy = historyPoint({ ...row, pending: { ...row.pending,
    periodic_observations: null, expected_samples: 30, legacy_observations: 9 } }, 'pending')
  expect(legacy.coverage).toContain('9/30 valid')
  expect(legacy.coverage).toContain('Legacy ten-second rollup')
})

it('renders a transition marker without adding it to the periodic line or treating a failure as zero', () => {
  const transition = {
    ...point(1, 7), periodic: false, transition: true,
  }
  const unavailable = { ...point(3, null), periodic: false, transition: true }
  const series = plotSeries([point(0, 0), transition, point(2, 6), unavailable, point(4, 3)], { from: 0, to: 5 }, 'pending')
  expect(series.markers.filter((marker) => marker.transition).map((marker) => marker.sequence)).toEqual(['1'])
  expect(series.path.match(/M/g)).toHaveLength(2)
  expect(series.path.match(/L/g)).toHaveLength(1)
})
