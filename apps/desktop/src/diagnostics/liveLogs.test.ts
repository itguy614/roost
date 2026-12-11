import { effectScope, nextTick, ref, shallowRef } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { LogBatch, LogRecord } from './feeds'
import { LogExcerpt, readingPosition, useLiveLogs } from './liveLogs'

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
  const identities: LogBatch['identities'] = []
  const indices = new Map<string, number>()
  const compact = items.map((item) => {
    const attribution = { profile_id: item.profile_id, instance_id: item.instance_id, slot: item.slot, generation: item.generation }
    const key = JSON.stringify(Object.values(attribution))
    let identity = indices.get(key)
    if (identity === undefined) {
      identity = identities.length
      identities.push(attribution)
      indices.set(key, identity)
    }
    const base = { sequence: item.sequence, identity, at: item.at, stream: item.stream }
    return item.kind === 'output'
      ? { ...base, kind: item.kind, text: item.text }
      : { ...base, kind: item.kind, reason: item.reason, omitted: item.omitted }
  })
  return { id, identities, items: compact, lineage, checkpoint, notices: [] }
}

describe('bounded log excerpt', () => {
  it.each([
    { position: 'bottom', top: 396, lost: true, expected: { followsBottom: true, lostAnchor: false } },
    { position: 'new reading location', top: 120, lost: true, expected: { followsBottom: false, lostAnchor: false } },
    { position: 'still displaced at top', top: 0, lost: true, expected: { followsBottom: false, lostAnchor: true } },
  ])('resolves lost-anchor notice when operator is at $position', ({ top, lost, expected }) => {
    expect(readingPosition(top, 500, 100, lost)).toEqual(expected)
  })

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

  it('rejects an invalid trailing identity atomically and can apply the corrected original replay', () => {
    const excerpt = new LogExcerpt()
    excerpt.apply(batch(1, [output(1, 'kept')]))
    const malformed = batch(2, [output(2, 'prefix'), output(3, 'bad suffix')], 'replacement')
    malformed.items[1]!.identity = malformed.identities.length + 3

    expect(() => excerpt.apply(malformed)).toThrow('missing worker attribution')
    expect(excerpt.items.map((row) => row.text)).toEqual(['kept'])
    expect(excerpt.notices.map((notice) => notice.kind)).toEqual([])

    const replay = batch(2, [output(2, 'prefix'), output(3, 'suffix')], 'replacement')
    expect(excerpt.apply(replay)).toBe(true)
    expect(excerpt.items.map((row) => row.text)).toEqual(['prefix', 'suffix'])
    expect(excerpt.notices.map((notice) => notice.kind)).toEqual(['lineage'])
    expect(excerpt.apply(replay)).toBe(false)
    expect(excerpt.items.map((row) => row.key)).toEqual(['replacement/2', 'replacement/3'])
  })

  it('never acknowledges a malformed dictionary batch or partially applies its valid prefix', async () => {
    vi.useFakeTimers()
    const localTarget = ref({ project: 'project', source: 'workers' as const })
    const localVisible = ref(true)
    const localLane = shallowRef<{ generation: number; refresh: number | null; health: 'live'; batch: LogBatch }>()
    bridge.useLiveLogFeed.mockReturnValue(localLane)
    bridge.acknowledgeLog.mockResolvedValue(true)
    const scope = effectScope()
    try {
      const logs = scope.run(() => useLiveLogs(() => localTarget.value, () => localVisible.value))!
      localLane.value = { generation: 1, refresh: null, health: 'live', batch: batch(1, [output(1, 'initial')]) }
      await vi.advanceTimersByTimeAsync(200)
      expect(bridge.acknowledgeLog).toHaveBeenCalledTimes(1)

      const malformed = batch(2, [output(2, 'prefix'), output(3, 'bad suffix')])
      malformed.items[1]!.identity = 9
      localLane.value = { generation: 1, refresh: null, health: 'live', batch: malformed }
      await nextTick()
      expect(logs.rows.value.map((row) => row.text)).toEqual(['initial'])
      expect(logs.fault.value).toBe(true)
      expect(bridge.acknowledgeLog).toHaveBeenCalledTimes(1)

      localLane.value = { generation: 1, refresh: null, health: 'live', batch: batch(2, [output(2, 'prefix'), output(3, 'suffix')]) }
      await vi.advanceTimersByTimeAsync(200)
      expect(logs.rows.value.map((row) => row.text)).toEqual(['initial', 'prefix', 'suffix'])
      expect(bridge.acknowledgeLog.mock.calls.map(([generation, id]) => [generation, id])).toEqual([[1, 1], [1, 2]])
    } finally {
      scope.stop()
      vi.useRealTimers()
    }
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

  it('keeps adjacent capture-gap rows distinct with their own counts and attribution', () => {
    const excerpt = new LogExcerpt()
    const first: LogRecord = { ...output(1), kind: 'capture_gap', reason: 'ingress_limit', omitted: 47 }
    const second: LogRecord = { ...output(2), profile_id: 'other-profile', slot: 7, stream: 'stderr', kind: 'capture_gap', reason: 'ingress_limit', omitted: 13 }
    excerpt.apply(batch(1, [first, second]))
    expect(excerpt.items.map((row) => ({ key: row.key, text: row.text, profile_id: row.profile_id, slot: row.slot, stream: row.stream }))).toEqual([
      { key: 'boot/1', text: '47 summaries omitted at capture.', profile_id: 'profile', slot: 2, stream: 'stdout' },
      { key: 'boot/2', text: '13 summaries omitted at capture.', profile_id: 'other-profile', slot: 7, stream: 'stderr' },
    ])
  })

  it('formats each row timestamp once using the current local time zone', () => {
    const at = 1_000
    const excerpt = new LogExcerpt()
    excerpt.apply(batch(1, [output(1)]))
    expect(excerpt.items[0]?.timeLabel).toBe(new Intl.DateTimeFormat(undefined, { timeStyle: 'medium' }).format(new Date(at * 1000)))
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
