import { invoke } from '@tauri-apps/api/core'
import { effectScope, nextTick, reactive, ref } from 'vue'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { type Snapshot, type Source, useDiagnosticRead } from './reads'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
const ipc = vi.mocked(invoke)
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

beforeEach(() => { ipc.mockReset(); vi.useFakeTimers() })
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
