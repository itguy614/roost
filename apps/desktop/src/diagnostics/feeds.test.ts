import { invoke } from '@tauri-apps/api/core'
import { listen, type Event } from '@tauri-apps/api/event'
import { effectScope, ref } from 'vue'
import { expect, it, vi } from 'vitest'
import { useDiagnosticFeed } from './feeds'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }))

it('shares interests and acknowledges a stalled old notification without applying its result', async () => {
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
    reports.set(3, { ...change(2, 2, 'first'), visibility: { epoch: 2, visible: false }, metrics: null })
    send('roost://diagnostic-feed-changed', 3)
    await Promise.resolve()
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
