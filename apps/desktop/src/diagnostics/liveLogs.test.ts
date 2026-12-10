import { effectScope, ref, shallowRef } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { LogBatch, LogRecord } from './feeds'
import { LogExcerpt, useLiveLogs } from './liveLogs'

const bridge = vi.hoisted(() => ({
  useLiveLogFeed: vi.fn(),
  recoverDiagnosticFeed: vi.fn(),
  acknowledgeLog: vi.fn(),
}))
vi.mock('./feeds', () => bridge)

function output(sequence: number | string, text = 'message'): LogRecord {
  return {
    kind: 'output', sequence: String(sequence), profile_id: 'profile', instance_id: 'instance',
    generation: 3, slot: 2, at: 1_000, stream: 'stdout', text,
  }
}
function batch(id: number, items: LogRecord[], lineage = 'boot', checkpoint = items.at(-1)?.sequence ?? '0'): LogBatch {
  return { id, items, lineage, checkpoint, notices: [] }
}

describe('bounded log excerpt', () => {
  it('deduplicates checkpoint replay even across distinct batches and JS integer limits', () => {
    const excerpt = new LogExcerpt()
    const first = output('9007199254740992')
    const second = output('9007199254740993')
    excerpt.apply(batch(1, [first, second]))
    excerpt.apply(batch(2, [first, second, output('9007199254740994')]))
    expect(excerpt.items.map((row) => row.key)).toEqual([
      'boot/9007199254740992', 'boot/9007199254740993', 'boot/9007199254740994',
    ])
  })

  it('acknowledges filtered empty progress without replacing the display', () => {
    const excerpt = new LogExcerpt()
    excerpt.apply(batch(1, [output(1)]))
    expect(excerpt.apply(batch(2, [], 'boot', '4'))).toBe(false)
    expect(excerpt.apply(batch(3, [output(3), output(4)]))).toBe(false)
    expect(excerpt.items.map((row) => row.key)).toEqual(['boot/1'])
  })

  it('retains the latest 128 rows and caps UTF-8 bytes independently', () => {
    const excerpt = new LogExcerpt()
    excerpt.apply(batch(1, Array.from({ length: 140 }, (_, i) => output(i + 1))))
    expect(excerpt.items).toHaveLength(128)
    expect(excerpt.items[0].key).toBe('boot/13')
    const long = 'é'.repeat(300)
    excerpt.apply(batch(2, Array.from({ length: 128 }, (_, i) => output(i + 141, long))))
    expect(excerpt.items).toHaveLength(109)
    expect(excerpt.items.reduce((count, row) => count + row.weight, 0)).toBe(65_400)
    expect(excerpt.evicted).toBe(true)
  })

  it('counts astral Unicode text as four UTF-8 bytes per character', () => {
    const excerpt = new LogExcerpt()
    excerpt.apply(batch(1, [output(1, '🦊'.repeat(16_385))]))
    expect(excerpt.items).toEqual([])
    expect(excerpt.evicted).toBe(true)
  })

  it('preserves scoped capture loss and replaces the transcript on lineage change', () => {
    const excerpt = new LogExcerpt()
    const gap: LogRecord = { ...output(1), kind: 'capture_gap', reason: 'ingress_limit', omitted: 47 }
    excerpt.apply({ ...batch(1, [gap, output(2)]), notices: [{ kind: 'retention', through: '1' }, { kind: 'recent', through: '2' }] })
    expect(excerpt.items[0]).toMatchObject({ gap: true, text: '47 summaries omitted at capture.', slot: 2, stream: 'stdout', generation: 3 })
    expect(excerpt.notices.map((notice) => notice.kind)).toEqual(['retention', 'recent'])
    excerpt.apply(batch(2, [output(1, 'new')], 'replacement'))
    expect(excerpt.items.map((row) => row.text)).toEqual(['new'])
    expect(excerpt.notices.map((notice) => notice.kind)).toEqual(['lineage'])
  })
})

describe('live log application and acknowledgement', () => {
  const lane = shallowRef<{
    generation: number; refresh: number | null; health: 'live' | 'fallback'; batch: LogBatch
  }>()
  const target = ref({ project: 'project', source: 'workers' as 'workers' | 'scheduler' })
  const visible = ref(true)
  let effects: ReturnType<typeof effectScope>

  beforeEach(() => {
    vi.useFakeTimers()
    vi.clearAllMocks()
    lane.value = undefined
    target.value = { project: 'project', source: 'workers' }
    visible.value = true
    bridge.useLiveLogFeed.mockReturnValue(lane)
    bridge.acknowledgeLog.mockResolvedValue(true)
    effects = effectScope()
  })
  afterEach(() => {
    effects.stop()
    vi.useRealTimers()
  })

  it('freezes on pause, permits one explicit refresh and stays paused', async () => {
    const logs = effects.run(() => useLiveLogs(() => target.value, () => visible.value))!
    const interest = bridge.useLiveLogFeed.mock.calls[0][0]
    lane.value = { generation: 1, refresh: null, health: 'live', batch: batch(1, [output(1)]) }
    await vi.advanceTimersByTimeAsync(200)
    logs.togglePause()
    expect(interest()).toBeUndefined()
    lane.value = undefined
    expect(logs.rows.value.map((row) => row.key)).toEqual(['boot/1'])
    logs.refresh()
    const refresh = interest().refresh
    lane.value = { generation: 2, refresh, health: 'fallback', batch: batch(2, [output(2)]) }
    await Promise.resolve()
    expect(logs.rows.value.map((row) => row.key)).toEqual(['boot/1', 'boot/2'])
    expect(logs.paused.value).toBe(true)
    expect(interest()).toBeUndefined()
  })

  it('coalesces display updates for 200 ms without dropping applied records', async () => {
    const logs = effects.run(() => useLiveLogs(() => target.value, () => visible.value))!
    lane.value = { generation: 1, refresh: null, health: 'live', batch: batch(1, [output(1)]) }
    await vi.advanceTimersByTimeAsync(100)
    lane.value = { generation: 1, refresh: null, health: 'live', batch: batch(2, [output(2)]) }
    await vi.advanceTimersByTimeAsync(99)
    expect(logs.rows.value).toHaveLength(0)
    await vi.advanceTimersByTimeAsync(1)
    expect(logs.rows.value.map((row) => row.key)).toEqual(['boot/1', 'boot/2'])
    expect(logs.receivedAt.value).toBeDefined()
  })

  it('paints an accepted hidden batch on a quiet reopen without waiting for new output', async () => {
    const logs = effects.run(() => useLiveLogs(() => target.value, () => visible.value))!
    lane.value = { generation: 1, refresh: null, health: 'live', batch: batch(1, [output(1)]) }
    await vi.advanceTimersByTimeAsync(1)
    visible.value = false
    lane.value = undefined
    await vi.advanceTimersByTimeAsync(200)
    expect(logs.rows.value).toHaveLength(0)
    visible.value = true
    expect(logs.rows.value.map((row) => row.key)).toEqual(['boot/1'])
  })

  it('ignores an acknowledgement response delivered after a scope change', async () => {
    let complete: (ok: boolean) => void = () => undefined
    bridge.acknowledgeLog.mockImplementationOnce(() => new Promise<boolean>((resolve) => { complete = resolve }))
    const logs = effects.run(() => useLiveLogs(() => target.value, () => visible.value))!
    lane.value = { generation: 1, refresh: null, health: 'live', batch: batch(1, [output(1)]) }
    await vi.advanceTimersByTimeAsync(200)
    const signal = bridge.acknowledgeLog.mock.calls[0][2] as AbortSignal
    target.value = { project: 'other', source: 'workers' }
    lane.value = undefined
    complete(false)
    await Promise.resolve()
    expect(signal.aborted).toBe(true)
    expect(logs.rows.value).toHaveLength(0)
    expect(logs.fault.value).toBe(false)
  })

  it('re-applies a lost acknowledgement safely and aborts the old acknowledgement on displacement', async () => {
    bridge.acknowledgeLog.mockResolvedValueOnce(false)
    const logs = effects.run(() => useLiveLogs(() => target.value, () => visible.value))!
    lane.value = { generation: 1, refresh: null, health: 'live', batch: batch(1, [output(1)]) }
    await vi.advanceTimersByTimeAsync(200)
    expect(logs.fault.value).toBe(true)
    logs.refresh()
    await vi.advanceTimersByTimeAsync(200)
    expect(logs.rows.value.map((row) => row.key)).toEqual(['boot/1'])
    expect(bridge.acknowledgeLog.mock.calls.map((args) => args.slice(0, 2))).toEqual([[1, 1], [1, 1]])
    const signal = bridge.acknowledgeLog.mock.calls.at(-1)?.[2] as AbortSignal
    lane.value = undefined
    target.value = { project: 'project', source: 'scheduler' }
    expect(signal.aborted).toBe(true)
    expect(logs.rows.value).toHaveLength(0)
  })
})
