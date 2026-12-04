import { invoke } from '@tauri-apps/api/core'
import { computed, effectScope, nextTick, reactive, ref } from 'vue'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import type { FeedChange } from './feeds'
import { type DiagnosticConnection, type Snapshot, type Source, useDiagnosticRead } from './reads'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
const ipc = vi.mocked(invoke)
const feed = ref<FeedChange>()
vi.mock('./feeds', () => ({
  recoverDiagnosticFeed: vi.fn(),
  useDiagnosticFeed: (scope: () => { project: string } | undefined) =>
    computed(() => scope() && feed.value?.project === scope()?.project ? feed.value : undefined),
}))
let dispose = () => {}
const logs = (text: string): Snapshot => ({
  kind: 'logs', output: { truncated: false, rows: [{ instance_id: 'instance', at: 42, generation: 1, stream: 'stdout', text }] },
})
function setup(initial = true) {
  const scope = effectScope()
  dispose = () => scope.stop()
  const active = ref(initial)
  const supported = ref(true)
  const target = reactive({ project: 'one', source: 'workers' as Source, read: { kind: 'logs' as 'logs' | 'crashes' } })
  const state = scope.run(() => useDiagnosticRead(() => ({
    project: target.project, source: target.source, read: { ...target.read },
  }), () => active.value, () => supported.value))!
  return { active, supported, target, state }
}

beforeEach(() => { ipc.mockReset(); feed.value = undefined; vi.useFakeTimers() })
afterEach(() => { dispose(); vi.useRealTimers() })

it('ignores a response from the previous project and waits for the same flight before reading the new scope', async () => {
  let finish!: (state: Snapshot) => void
  const waiting = new Promise<Snapshot>((resolve) => { finish = resolve })
  ipc.mockReturnValueOnce(waiting).mockResolvedValueOnce(logs('new'))
  const { target, state } = setup()
  target.project = 'two'
  target.source = 'scheduler'
  await nextTick()
  expect(ipc).toHaveBeenCalledTimes(1)
  await state.refresh()
  expect(ipc).toHaveBeenCalledTimes(1)
  finish(logs('old'))
  await vi.advanceTimersByTimeAsync(0)
  expect(ipc).toHaveBeenLastCalledWith('project_diagnostics', {
    project: 'two', source: 'scheduler', read: { kind: 'logs' },
  })
  expect(state.snapshot.value).toEqual(logs('new'))
})

it('shows same-scope stale output during disconnect and a new snapshot after backoff', async () => {
  ipc.mockResolvedValueOnce(logs('retained')).mockRejectedValueOnce('disconnected').mockResolvedValueOnce(logs('new'))
  const { state } = setup()
  await vi.advanceTimersByTimeAsync(5_000)
  expect(state.stale.value).toBe(true)
  expect(state.snapshot.value).toEqual(logs('retained'))
  expect(state.fault.value).toBe('disconnected')
  await vi.advanceTimersByTimeAsync(10_000)
  expect(state.stale.value).toBe(false)
  expect(state.snapshot.value).toEqual(logs('new'))
})

it('pauses automatic reads while paused or hidden and stops after disposal', async () => {
  ipc.mockResolvedValue(logs('output'))
  const { state, active } = setup()
  await vi.advanceTimersByTimeAsync(0)
  state.togglePause()
  await vi.advanceTimersByTimeAsync(30_000)
  expect(ipc).toHaveBeenCalledTimes(1)
  await state.refresh()
  expect(ipc).toHaveBeenCalledTimes(2)
  state.togglePause()
  await vi.advanceTimersByTimeAsync(0)
  active.value = false
  await nextTick()
  await vi.advanceTimersByTimeAsync(30_000)
  expect(ipc).toHaveBeenCalledTimes(3)
  active.value = true
  await nextTick()
  await vi.advanceTimersByTimeAsync(0)
  expect(ipc).toHaveBeenCalledTimes(4)
  dispose()
  await vi.advanceTimersByTimeAsync(30_000)
  expect(ipc).toHaveBeenCalledTimes(4)
})

it('discards an automatic read that finishes after Pause and allows a manual refresh', async () => {
  let finish!: (state: Snapshot) => void
  ipc.mockResolvedValueOnce(logs('frozen'))
    .mockImplementationOnce(() => new Promise<Snapshot>((resolve) => { finish = resolve }))
    .mockResolvedValueOnce(logs('manual'))
    .mockResolvedValueOnce(logs('resumed'))
  const { state } = setup()
  await vi.advanceTimersByTimeAsync(5_000)
  const timestamp = state.receivedAt.value
  state.togglePause()
  expect(state.busy.value).toBe(true)
  finish(logs('late'))
  await vi.advanceTimersByTimeAsync(30_000)
  expect(state.snapshot.value).toEqual(logs('frozen'))
  expect(state.receivedAt.value).toBe(timestamp)
  expect(ipc).toHaveBeenCalledTimes(2)
  await state.refresh()
  expect(state.snapshot.value).toEqual(logs('manual'))
  expect(state.paused.value).toBe(true)
  await vi.advanceTimersByTimeAsync(30_000)
  expect(ipc).toHaveBeenCalledTimes(3)
  state.togglePause()
  await vi.advanceTimersByTimeAsync(0)
  expect(state.snapshot.value).toEqual(logs('resumed'))
})

it('waits for a discarded automatic read before reading on Resume', async () => {
  let finish!: (state: Snapshot) => void
  ipc.mockImplementationOnce(() => new Promise<Snapshot>((resolve) => { finish = resolve }))
    .mockResolvedValueOnce(logs('resumed'))
  const { state } = setup()
  state.togglePause()
  state.togglePause()
  expect(ipc).toHaveBeenCalledTimes(1)
  finish(logs('discarded'))
  await vi.advanceTimersByTimeAsync(0)
  expect(ipc).toHaveBeenCalledTimes(2)
  expect(state.snapshot.value).toEqual(logs('resumed'))
})

it('keeps a paused snapshot across visibility and capability changes', async () => {
  ipc.mockResolvedValueOnce(logs('frozen'))
  const { state, active, supported } = setup()
  await vi.advanceTimersByTimeAsync(0)
  state.togglePause()
  const timestamp = state.receivedAt.value
  active.value = false
  await nextTick()
  active.value = true
  await nextTick()
  supported.value = false
  await nextTick()
  supported.value = true
  await vi.advanceTimersByTimeAsync(30_000)
  expect(ipc).toHaveBeenCalledTimes(1)
  expect(state.snapshot.value).toEqual(logs('frozen'))
  expect(state.receivedAt.value).toBe(timestamp)
})

it.each(['project', 'source'] as const)('clears paused output when the %s scope changes', async (field) => {
  ipc.mockResolvedValueOnce(logs('old')).mockResolvedValueOnce(logs('new'))
  const { state, target } = setup()
  await vi.advanceTimersByTimeAsync(0)
  state.togglePause()
  if (field === 'project') target.project = 'two'
  else target.source = 'scheduler'
  await vi.advanceTimersByTimeAsync(30_000)
  expect(state.snapshot.value).toBeUndefined()
  expect(state.receivedAt.value).toBeUndefined()
  expect(ipc).toHaveBeenCalledTimes(1)
  await state.refresh()
  expect(ipc).toHaveBeenLastCalledWith('project_diagnostics', target)
  expect(state.snapshot.value).toEqual(logs('new'))
})

it('releases hidden or unsupported views and reads a crash list only once', async () => {
  ipc.mockResolvedValue({ kind: 'crashes', reports: [] })
  const { active, supported, state, target } = setup(false)
  supported.value = false
  active.value = true
  await nextTick()
  expect(ipc).not.toHaveBeenCalled()
  target.read.kind = 'crashes'
  supported.value = true
  await nextTick()
  await vi.advanceTimersByTimeAsync(30_000)
  expect(state.snapshot.value).toEqual({ kind: 'crashes', reports: [] })
  expect(ipc).toHaveBeenCalledExactlyOnceWith('project_diagnostics', {
    project: 'one', source: 'workers', read: { kind: 'crashes' },
  })
})

function metricsSetup(initial: import('./metricTypes').MetricRead) {
  const scope = effectScope()
  dispose = () => scope.stop()
  const active = ref(true)
  const request = ref(initial)
  const capability = ref(true)
  const connection = ref<DiagnosticConnection>('ready')
  const state = scope.run(() => useDiagnosticRead(() => ({
    project: 'one', source: 'workers', read: request.value,
  }), () => active.value, () => capability.value, () => connection.value))!
  return { active, request, state, capability, connection }
}

const requested = {
  kind: 'process_history', profile_id: 'profile', range: { from: 0, to: 1200, resolution: 'raw' },
} as const
const page = (offset: number, more = true): Snapshot => ({
  kind: 'process_history', result: {
    resolution: 'raw', has_more: more, next_cursor: `cursor-${offset}`, retention_floor: 0,
    items: Array.from({ length: 128 }, (_, index) => ({
      kind: 'worker', profile_id: 'profile', slot: index % 2, instance_id: index % 2 ? 'sibling' : offset ? 'replacement' : 'first',
      generation: !offset || index % 2 ? 1 : 2, sequence: String(offset + index + 1), observed_at: offset + index,
      cpu_percent: { state: 'fresh', value: 120 }, rss_bytes: { state: 'unknown', value: null },
    })),
  },
})

it('uses one flight across metrics views and polls queue current every ten seconds', async () => {
  let finish!: (data: Snapshot) => void
  const next = { kind: 'queue_current', result: { enabled: true, queues: [], polling: { state: 'ready' } } } as const
  ipc.mockImplementationOnce(() => new Promise<Snapshot>((resolve) => { finish = resolve })).mockResolvedValue(next)
  const { request, state, active } = metricsSetup({ kind: 'process_current' })
  request.value = { kind: 'queue_current' }
  await nextTick()
  expect(ipc).toHaveBeenCalledTimes(1)
  finish({ kind: 'process_current', result: { processes: [] } })
  await vi.advanceTimersByTimeAsync(9_999)
  expect(ipc).toHaveBeenCalledTimes(2)
  expect(state.snapshot.value).toEqual(next)
  await vi.advanceTimersByTimeAsync(1)
  expect(ipc).toHaveBeenCalledTimes(3)
  active.value = false
  await nextTick()
  await vi.advanceTimersByTimeAsync(30_000)
  expect(ipc).toHaveBeenCalledTimes(3)
})

it('pins the profile and range, retaining at most 512 interleaved worker and generation rows', async () => {
  ipc.mockResolvedValueOnce(page(0)).mockResolvedValueOnce(page(128)).mockResolvedValueOnce(page(256)).mockResolvedValueOnce(page(384))
  const { state } = metricsSetup(requested)
  await vi.advanceTimersByTimeAsync(0)
  for (const offset of [0, 128, 256]) {
    await state.loadMore()
    expect(ipc).toHaveBeenLastCalledWith('project_diagnostics', {
      project: 'one', source: 'workers', read: requested, cursor: `cursor-${offset}`,
    })
  }
  const result = state.snapshot.value
  expect(result?.kind).toBe('process_history')
  if (result?.kind !== 'process_history') throw Error('expected history')
  expect(result.result.items).toHaveLength(512)
  expect(result.result.has_more).toBe(true)
  expect(new Set(result.result.items.map(({ instance_id }) => instance_id))).toEqual(new Set(['sibling', 'first', 'replacement']))
  expect(state.capacity.value).toBe(true)
  await state.loadMore()
  await vi.advanceTimersByTimeAsync(60_000)
  expect(ipc).toHaveBeenCalledTimes(4)
})

it('uses the same scope for retention recovery, then discards every accumulated row on lineage change', async () => {
  ipc.mockResolvedValueOnce(page(0))
    .mockRejectedValueOnce({ history_expired: { recovery_cursor: 'retained', retention_floor: 256 } })
    .mockResolvedValueOnce(page(256)).mockRejectedValueOnce('history_lineage_changed').mockResolvedValueOnce(page(0, false))
  const { state, active } = metricsSetup(requested)
  await vi.advanceTimersByTimeAsync(0)
  await state.loadMore()
  expect(state.snapshot.value).toEqual(page(0))
  expect(state.fault.value).toBe('history_expired')
  await state.recover()
  expect(ipc).toHaveBeenLastCalledWith('project_diagnostics', {
    project: 'one', source: 'workers', read: requested, cursor: 'retained',
  })
  expect(state.gap.value).toBe(256)
  expect(state.snapshot.value).toEqual(page(256))
  await state.loadMore()
  expect(state.snapshot.value).toBeUndefined()
  expect(state.gap.value).toBeUndefined()
  expect(state.boundary.value).toBeUndefined()
  active.value = false
  await nextTick()
  active.value = true
  await vi.advanceTimersByTimeAsync(60_000)
  await state.loadMore()
  expect(ipc).toHaveBeenCalledTimes(4)
  await state.refresh()
  expect(ipc).toHaveBeenLastCalledWith('project_diagnostics', { project: 'one', source: 'workers', read: requested })
  expect(state.snapshot.value).toEqual(page(0, false))
})

it('reads the latest healthy episode list on entry and manually pages without scheduling polling', async () => {
  ipc.mockResolvedValueOnce({ kind: 'alerts', result: { alerts: [], next_cursor: 'older' } })
    .mockResolvedValueOnce({ kind: 'alerts', result: { alerts: [], next_cursor: null } })
  const { state } = metricsSetup({ kind: 'alerts' })
  feed.value = feedChange(0)
  await vi.advanceTimersByTimeAsync(60_000)
  expect(ipc).toHaveBeenCalledTimes(1)
  await state.loadMore()
  expect(ipc).toHaveBeenLastCalledWith('project_diagnostics', {
    project: 'one', source: 'workers', read: { kind: 'alerts' }, cursor: 'older',
  })
  await vi.advanceTimersByTimeAsync(60_000)
  expect(ipc).toHaveBeenCalledTimes(2)
})

it('keeps a multi-page history scan through disconnect and validates the original cursor on each reconnect', async () => {
  ipc.mockResolvedValueOnce(page(0)).mockResolvedValueOnce(page(128)).mockResolvedValueOnce(page(256))
    .mockRejectedValueOnce('history_lineage_changed')
  const { state, capability, connection } = metricsSetup(requested)
  await vi.advanceTimersByTimeAsync(0)
  await state.loadMore()
  const data = state.snapshot.value
  const timestamp = state.receivedAt.value

  connection.value = 'disconnected'
  capability.value = false
  await nextTick()
  expect(state.availability.value).toBe('disconnected')
  expect(state.snapshot.value).toBe(data)
  expect(state.receivedAt.value).toBe(timestamp)
  expect(state.stale.value).toBe(true)
  await state.loadMore()
  expect(ipc).toHaveBeenCalledTimes(2)

  capability.value = true
  connection.value = 'ready'
  await nextTick()
  expect(ipc).toHaveBeenCalledTimes(2)
  await state.loadMore()
  expect(ipc.mock.calls[2]?.[1]).toMatchObject({ read: requested, cursor: 'cursor-128' })
  const continued = state.snapshot.value
  expect(continued?.kind === 'process_history' && continued.result.items.length).toBe(384)
  expect(state.stale.value).toBe(false)

  connection.value = 'disconnected'
  await nextTick()
  connection.value = 'ready'
  await nextTick()
  await state.loadMore()
  expect(ipc.mock.calls[3]?.[1]).toMatchObject({ read: requested, cursor: 'cursor-256' })
  expect(state.snapshot.value).toBeUndefined()
  expect(state.receivedAt.value).toBeUndefined()
  expect(state.fault.value).toBe('history_lineage_changed')
  await state.loadMore()
  expect(ipc).toHaveBeenCalledTimes(4)
})

it.each(['unsupported', 'incompatible', 'scope'] as const)('clears a history excerpt on confirmed %s', async (reason) => {
  ipc.mockResolvedValueOnce(page(0))
  const { state, capability, connection, request } = metricsSetup(requested)
  await vi.advanceTimersByTimeAsync(0)
  connection.value = 'disconnected'
  await nextTick()
  expect(state.snapshot.value).toEqual(page(0))
  if (reason === 'unsupported') {
    capability.value = false
    connection.value = 'ready'
  } else if (reason === 'incompatible') {
    connection.value = 'incompatible'
  } else {
    request.value = { ...requested, range: { ...requested.range, to: 100 } }
  }
  await nextTick()
  expect(state.snapshot.value).toBeUndefined()
  expect(state.receivedAt.value).toBeUndefined()
})

it('preserves an initial recovery boundary without a snapshot through disconnect', async () => {
  ipc.mockRejectedValueOnce({ history_expired: { recovery_cursor: 'retained', retention_floor: 20 } })
    .mockResolvedValueOnce(page(0))
  const { state, capability, connection } = metricsSetup(requested)
  await vi.advanceTimersByTimeAsync(0)
  expect(state.snapshot.value).toBeUndefined()
  connection.value = 'disconnected'
  capability.value = false
  await nextTick()
  expect(state.boundary.value?.recovery_cursor).toBe('retained')
  capability.value = true
  connection.value = 'ready'
  await vi.advanceTimersByTimeAsync(0)
  expect(ipc).toHaveBeenCalledTimes(1)
  await state.recover()
  expect(ipc.mock.calls[1]?.[1]).toMatchObject({ read: requested, cursor: 'retained' })
  expect(state.gap.value).toBe(20)
})

const current: Snapshot = { kind: 'process_current', result: { processes: [] } }
const feedChange = (revision: number, health: FeedChange['health'] = 'live'): FeedChange =>
  ({ project: 'one', revision, health, lineage_epoch: 0 })

it('coalesces burst invalidations and retains those arriving during a read or failed retry', async () => {
  ipc.mockResolvedValueOnce(current)
  let fail!: (fault: unknown) => void
  ipc.mockReturnValueOnce(new Promise((_resolve, reject) => { fail = reject }))
    .mockResolvedValue(current)
  const { state } = metricsSetup({ kind: 'process_current' })
  await vi.advanceTimersByTimeAsync(0)
  for (let revision = 1; revision <= 20; revision++) feed.value = feedChange(revision)
  await vi.advanceTimersByTimeAsync(4_999)
  expect(ipc).toHaveBeenCalledTimes(1)
  await vi.advanceTimersByTimeAsync(1)
  expect(ipc).toHaveBeenCalledTimes(2)
  feed.value = feedChange(21)
  await vi.advanceTimersByTimeAsync(2_000)
  expect(ipc).toHaveBeenCalledTimes(2)
  fail('disconnected')
  await vi.advanceTimersByTimeAsync(9_999)
  expect(state.stale.value).toBe(true)
  expect(ipc).toHaveBeenCalledTimes(2)
  await vi.advanceTimersByTimeAsync(1)
  expect(ipc).toHaveBeenCalledTimes(3)
  expect(state.stale.value).toBe(false)
  await vi.advanceTimersByTimeAsync(9_999)
  expect(ipc).toHaveBeenCalledTimes(3)
})

it('requires follow-up for a revision received during a successful canonical read', async () => {
  let finish!: (value: Snapshot) => void
  ipc.mockReturnValueOnce(new Promise((resolve) => { finish = resolve })).mockResolvedValue(current)
  const { state } = metricsSetup({ kind: 'process_current' })
  feed.value = feedChange(7, 'fallback')
  finish(current)
  await vi.advanceTimersByTimeAsync(4_999)
  expect(ipc).toHaveBeenCalledTimes(1)
  expect(state.stale.value).toBe(false)
  await vi.advanceTimersByTimeAsync(1)
  expect(ipc).toHaveBeenCalledTimes(2)
})

it('uses one watchdog for a quiet live project and keeps retention visible after a fresh read', async () => {
  ipc.mockResolvedValue(current)
  const { state, active } = metricsSetup({ kind: 'process_current' })
  await vi.advanceTimersByTimeAsync(0)
  feed.value = feedChange(0)
  await vi.advanceTimersByTimeAsync(9_999)
  expect(ipc).toHaveBeenCalledTimes(1)
  await vi.advanceTimersByTimeAsync(1)
  expect(ipc).toHaveBeenCalledTimes(2)
  feed.value = { ...feedChange(1, 'fallback'), notice: { kind: 'retention', pruned_through: '123' } }
  await vi.advanceTimersByTimeAsync(5_000)
  expect(state.stale.value).toBe(false)
  expect(state.feedNotice.value?.kind).toBe('retention')
  active.value = false
  await vi.advanceTimersByTimeAsync(30_000)
  expect(ipc).toHaveBeenCalledTimes(3)
})

const alerts = (state: 'active' | 'closed', next_cursor: string | null = null) => ({
  kind: 'alerts', result: { alerts: [{ state }], next_cursor },
})

it('reconciles latest active Alerts every thirty seconds and stops once closed', async () => {
  ipc.mockResolvedValueOnce(alerts('active')).mockResolvedValueOnce(alerts('closed'))
  metricsSetup({ kind: 'alerts' })
  feed.value = feedChange(0)
  await vi.advanceTimersByTimeAsync(29_999)
  expect(ipc).toHaveBeenCalledTimes(1)
  await vi.advanceTimersByTimeAsync(1)
  expect(ipc).toHaveBeenCalledTimes(2)
  await vi.advanceTimersByTimeAsync(60_000)
  expect(ipc).toHaveBeenCalledTimes(2)
})

it('suspends closure checks and feed-driven reads on older Alerts pages', async () => {
  ipc.mockResolvedValueOnce(alerts('active', 'older')).mockResolvedValueOnce(alerts('active'))
  const { state } = metricsSetup({ kind: 'alerts' })
  await vi.advanceTimersByTimeAsync(0)
  await state.loadMore()
  feed.value = feedChange(30)
  await vi.advanceTimersByTimeAsync(90_000)
  expect(state.olderAlerts.value).toBe(true)
  expect(ipc).toHaveBeenCalledTimes(2)
})

it('discards a read from before a feed lineage change and keeps its notice after rehydration', async () => {
  ipc.mockResolvedValueOnce(current)
  let finish!: (value: Snapshot) => void
  ipc.mockReturnValueOnce(new Promise((resolve) => { finish = resolve })).mockResolvedValue(current)
  const { state } = metricsSetup({ kind: 'process_current' })
  await vi.advanceTimersByTimeAsync(0)
  const previousStamp = state.receivedAt.value
  await vi.advanceTimersByTimeAsync(5_000)
  feed.value = { ...feedChange(9, 'catching_up'), lineage_epoch: 1, notice: { kind: 'lineage' } }
  await nextTick()
  finish(current)
  await vi.advanceTimersByTimeAsync(0)
  expect(state.receivedAt.value).toBe(previousStamp)
  expect(state.stale.value).toBe(true)
  await vi.advanceTimersByTimeAsync(5_000)
  expect(state.stale.value).toBe(false)
  expect(state.feedNotice.value).toEqual({ kind: 'lineage' })
})

it.each([undefined, 'fallback', 'connecting', 'catching_up'] as const)(
  'discovers new alerts from an initially empty page with %s push and idles an empty healthy page',
  async (health) => {
    const empty = { kind: 'alerts', result: { alerts: [], next_cursor: null } } as const
    ipc.mockResolvedValueOnce(empty).mockResolvedValueOnce(alerts('active')).mockResolvedValue(empty)
    const { state } = metricsSetup({ kind: 'alerts' })
    if (health) feed.value = feedChange(0, health)
    await vi.advanceTimersByTimeAsync(29_999)
    expect(ipc).toHaveBeenCalledTimes(1)
    await vi.advanceTimersByTimeAsync(1)
    expect(ipc).toHaveBeenCalledTimes(2)
    expect(state.snapshot.value).toEqual(alerts('active'))
    feed.value = feedChange(0)
    await vi.advanceTimersByTimeAsync(30_000)
    expect(ipc).toHaveBeenCalledTimes(3)
    expect(state.snapshot.value).toEqual(empty)
    await vi.advanceTimersByTimeAsync(60_000)
    expect(ipc).toHaveBeenCalledTimes(3)
  },
)
