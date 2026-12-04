import { invoke } from '@tauri-apps/api/core'
import { listen, type Event } from '@tauri-apps/api/event'
import { effectScope, ref } from 'vue'
import { expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }))

it('shares interests and acknowledges a stalled old notification without applying its result', async () => {
  vi.resetModules()
  const { useDiagnosticFeed } = await import('./feeds')
  Object.defineProperty(window, '__TAURI_INTERNALS__', { value: {}, configurable: true })
  const handlers = new Map<string, (event: Event<unknown>) => void>()
  vi.mocked(listen).mockImplementation(async (name, callback) => {
    handlers.set(name, callback as (event: Event<unknown>) => void)
    return () => { handlers.delete(name) }
  })
  const send = (event: string, payload: unknown) => handlers.get(event)?.({ event, payload, id: 0 })
  const controls = vi.mocked(invoke)
  const reports = new Map<number, unknown>()
  let resolveOld!: (value: unknown) => void
  let resolveNew!: (value: unknown) => void
  const old = new Promise((resolve) => { resolveOld = resolve })
  const current = new Promise((resolve) => { resolveNew = resolve })
  controls.mockImplementation((name, args) => {
    if (name === 'diagnostic_feed_visibility') return Promise.resolve({ epoch: 1, visible: true })
    if (name === 'diagnostic_feed_drain') {
      const { ticket } = args as { ticket: number }
      return ticket === 2 ? old : ticket === 5 ? current : Promise.resolve(reports.get(ticket))
    }
    return Promise.resolve()
  })
  const mount = effectScope()
  const peers = effectScope()
  const project = ref('first')
  const reading = mount.run(() => useDiagnosticFeed(() => ({ family: 'metrics', project: project.value })))!
  peers.run(() => useDiagnosticFeed(() => ({ family: 'metrics', project: project.value })))
  const update = (epoch: number, revision: number, project: string, references: number) =>
    expect(controls).toHaveBeenCalledWith('diagnostic_feed_interests', {
      epoch, revision, interests: { events: null, metrics: { project, references } },
    })
  const change = (epoch: number, revision: number, project: string) => ({
    visibility: { epoch, visible: true }, interest_revision: revision, events: null,
    metrics: { project, health: 'live', revision: 20, lineage_epoch: 0 },
  })
  try {
    await vi.waitFor(() => update(1, 1, 'first', 2))
    peers.stop()
    update(1, 2, 'first', 1)
    send('roost://diagnostic-feed-changed', 2)
    let hiddenDelivered = false
    reports.set(3, {
      ...change(2, 2, 'first'),
      get visibility() {
        hiddenDelivered = true
        return { epoch: 2, visible: false }
      },
      metrics: null,
    })
    send('roost://diagnostic-feed-changed', 3)
    await vi.waitFor(() => expect(hiddenDelivered).toBe(true))
    project.value = 'second'
    expect(controls.mock.calls.filter(([method]) => method === 'diagnostic_feed_interests')).toHaveLength(2)
    reports.set(4, change(3, 2, 'first'))
    send('roost://diagnostic-feed-changed', 4)
    await vi.waitFor(() => update(3, 3, 'second', 1))
    send('roost://diagnostic-feed-changed', 5)
    resolveNew(change(3, 3, 'second'))
    await vi.waitFor(() => expect(reading.value?.project).toBe('second'))
    resolveOld(change(1, 2, 'first'))
    await old
    expect(reading.value?.project).toBe('second')
    expect(controls).toHaveBeenCalledWith('diagnostic_feed_drain', { ticket: 2 })
  } finally {
    mount.stop()
    peers.stop()
    Reflect.deleteProperty(window, '__TAURI_INTERNALS__')
  }
})

const changed = 'roost://diagnostic-feed-changed'

async function retryFixture() {
  vi.resetModules()
  const { useDiagnosticFeed, recoverDiagnosticFeed } = await import('./feeds')
  vi.useFakeTimers()
  Object.defineProperty(window, '__TAURI_INTERNALS__', { value: {}, configurable: true })
  const controls = vi.mocked(invoke)
  controls.mockReset()
  let emit: (ticket: number) => void = () => {}
  vi.mocked(listen).mockImplementation(async (name, callback) => {
    expect(name).toBe(changed)
    emit = (ticket) => (callback as (event: Event<number>) => void)({ event: name, payload: ticket, id: 0 })
    return () => {}
  })
  const makeChanges = (revision: number, dirty: number, options = { visible: true, epoch: 1, project: 'first' }) => ({
    visibility: { visible: options.visible, epoch: options.epoch },
    interest_revision: revision,
    events: null,
    metrics: options.visible ? { project: options.project, health: 'live', revision: dirty, lineage_epoch: 0 } : null,
  })
  const owner = effectScope()
  const selected = ref<string | undefined>('first')
  function mount() {
    return owner.run(() => useDiagnosticFeed(() =>
      selected.value ? { project: selected.value, family: 'metrics' } : undefined
    ))!
  }
  const calls = (name: string) => controls.mock.calls.filter(([command]) => command === name).map(([, args]) => args)
  async function cleanup() {
    owner.stop()
    await vi.advanceTimersByTimeAsync(12_000)
    vi.clearAllTimers()
    vi.useRealTimers()
    Reflect.deleteProperty(window, '__TAURI_INTERNALS__')
  }
  return { controls, selected, mount, makeChanges, calls, cleanup, send: (ticket: number) => emit(ticket), recoverDiagnosticFeed }
}

it.each(['rejected before execution', 'executed with lost response'] as const)(
  'retries a drain %s using the same ticket and delivers subsequent invalidations',
  async (failure) => {
    const h = await retryFixture()
    let firstAttempt = true
    h.controls.mockImplementation((name, args) => {
      if (name === 'diagnostic_feed_visibility') return Promise.resolve({ epoch: 1, visible: true })
      if (name !== 'diagnostic_feed_drain') return Promise.resolve()
      const { ticket } = args as { ticket: number }
      if (ticket === 2 && firstAttempt) {
        firstAttempt = false
        return failure === 'rejected before execution' ? Promise.reject(new Error('unavailable')) : new Promise(() => {})
      }
      return Promise.resolve(h.makeChanges(1, ticket * 10))
    })
    try {
      const reading = h.mount()
      await vi.advanceTimersByTimeAsync(0)
      h.send(2)
      await vi.advanceTimersByTimeAsync(failure === 'rejected before execution' ? 250 : 2_250)
      expect(h.calls('diagnostic_feed_drain')).toEqual([{ ticket: 2 }, { ticket: 2 }])
      expect(reading.value?.revision).toBe(20)
      h.send(3)
      await vi.advanceTimersByTimeAsync(0)
      expect(reading.value?.revision).toBe(30)
    } finally {
      await h.cleanup()
    }
  },
)

it.each(['rejected before execution', 'executed with lost response'] as const)(
  'retries interest registration %s with its original revision and scope',
  async (failure) => {
    const h = await retryFixture()
    let firstAttempt = true
    h.controls.mockImplementation((name) => {
      if (name === 'diagnostic_feed_visibility') return Promise.resolve({ epoch: 1, visible: true })
      if (name === 'diagnostic_feed_interests' && firstAttempt) {
        firstAttempt = false
        return failure === 'rejected before execution' ? Promise.reject(new Error('unavailable')) : new Promise(() => {})
      }
      return Promise.resolve(name === 'diagnostic_feed_drain' ? h.makeChanges(1, 21) : undefined)
    })
    try {
      const reading = h.mount()
      await vi.advanceTimersByTimeAsync(0)
      await vi.advanceTimersByTimeAsync(failure === 'rejected before execution' ? 250 : 2_250)
      const registrations = h.calls('diagnostic_feed_interests')
      expect(registrations).toHaveLength(2)
      expect(registrations[0]).toEqual(registrations[1])
      h.send(2)
      await vi.advanceTimersByTimeAsync(0)
      expect(reading.value?.revision).toBe(21)
    } finally {
      await h.cleanup()
    }
  },
)

it('cancels displaced and hidden registrations and drains visibility without restoring the old scope', async () => {
  const h = await retryFixture()
  h.controls.mockImplementation((name, args) => {
    if (name === 'diagnostic_feed_visibility') return Promise.resolve({ epoch: 1, visible: true })
    if (name === 'diagnostic_feed_interests') return Promise.reject(new Error('unavailable'))
    const { ticket } = args as { ticket: number }
    return Promise.resolve(ticket === 2 ? h.makeChanges(2, 21, { visible: false, epoch: 2, project: 'second' }) :
      h.makeChanges(2, 21, { visible: true, epoch: 3, project: 'second' }))
  })
  try {
    const reading = h.mount()
    await vi.advanceTimersByTimeAsync(0)
    h.selected.value = 'second'
    await vi.advanceTimersByTimeAsync(0)
    h.send(2)
    await vi.advanceTimersByTimeAsync(20_000)
    expect(h.calls('diagnostic_feed_interests')).toHaveLength(2)
    expect(reading.value).toBeUndefined()
    h.send(3)
    await vi.advanceTimersByTimeAsync(0)
    expect(h.calls('diagnostic_feed_interests').at(-1)).toMatchObject({
      epoch: 3, revision: 3, interests: { metrics: { project: 'second' } },
    })
  } finally {
    await h.cleanup()
  }
})

it('bounds a failed inactive drain and recovers it on new scope activation', async () => {
  const h = await retryFixture()
  let fail = true
  h.controls.mockImplementation((name) => {
    if (name === 'diagnostic_feed_visibility') return Promise.resolve({ epoch: 1, visible: true })
    if (name === 'diagnostic_feed_drain') return fail ? Promise.reject(new Error('unavailable')) : Promise.resolve(h.makeChanges(3, 32, { visible: true, epoch: 1, project: 'second' }))
    return Promise.resolve()
  })
  try {
    const reading = h.mount()
    await vi.advanceTimersByTimeAsync(0)
    h.send(2)
    await vi.advanceTimersByTimeAsync(0)
    h.selected.value = undefined
    await vi.advanceTimersByTimeAsync(20_000)
    expect(h.calls('diagnostic_feed_drain')).toEqual([{ ticket: 2 }])
    fail = false
    h.selected.value = 'second'
    await vi.advanceTimersByTimeAsync(0)
    expect(reading.value?.revision).toBe(32)
  } finally {
    await h.cleanup()
  }
})

it('stops a failed burst and lets canonical fallback retry the unchanged ticket', async () => {
  const h = await retryFixture()
  let fail = true
  h.controls.mockImplementation((name) => {
    if (name === 'diagnostic_feed_visibility') return Promise.resolve({ epoch: 1, visible: true })
    if (name === 'diagnostic_feed_drain') return fail ? Promise.reject(new Error('unavailable')) : Promise.resolve(h.makeChanges(1, 40))
    return Promise.resolve()
  })
  try {
    const reading = h.mount()
    await vi.advanceTimersByTimeAsync(0)
    h.send(2)
    await vi.advanceTimersByTimeAsync(25_000)
    expect(h.calls('diagnostic_feed_drain')).toEqual(Array.from({ length: 4 }, () => ({ ticket: 2 })))
    fail = false
    h.recoverDiagnosticFeed()
    await vi.advanceTimersByTimeAsync(0)
    expect(reading.value?.revision).toBe(40)
    expect(h.calls('diagnostic_feed_drain').at(-1)).toEqual({ ticket: 2 })
  } finally {
    await h.cleanup()
  }
})
