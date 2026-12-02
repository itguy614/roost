import { invoke } from '@tauri-apps/api/core'
import { computed, onScopeDispose, ref, shallowRef, watch } from 'vue'

export type Source = 'workers' | 'scheduler'
export interface LogRow {
  instance_id: string
  generation: number
  at: number
  stream: 'stdout' | 'stderr'
  text: string
}
interface Output { rows: LogRow[]; truncated: boolean }
export interface CrashReport {
  id: string
  profile_id: string
  slot: number
  exit: { at: number; code: number | null; signal: number | null; forced: boolean }
  reason: string
}
type Read = { kind: 'logs' | 'crashes' } | { kind: 'crash'; crash_id: string }
export type Snapshot = { kind: 'logs'; output: Output } | { kind: 'crashes'; reports: CrashReport[] } |
  { kind: 'crash'; report: CrashReport; output: Output; output_state: 'captured' | 'unavailable' }

interface Scope { project: string; source: Source; read: Read }
const cadence = 5_000

export function useDiagnosticRead(scope: () => Scope, active: () => boolean, supported: () => boolean) {
  const snapshot = shallowRef<Snapshot>()
  const receivedAt = ref<number>()
  const fault = ref<string>()
  const busy = ref(false)
  const paused = ref(false)
  const stale = ref(false)
  let timer: ReturnType<typeof setTimeout> | undefined
  let epoch = 0
  let delay = cadence
  let disposed = false
  let automaticInFlight = false

  const frozen = computed(() => scope().read.kind === 'logs' && paused.value)

  function clearTimer() { clearTimeout(timer) }

  async function read(automatic: boolean) {
    if (disposed || !active() || !supported() || busy.value || (automatic && frozen.value)) return
    clearTimer()
    busy.value = true
    automaticInFlight = automatic
    const token = epoch
    const target = scope()
    try {
      const result = await invoke<Snapshot>('project_diagnostics', { ...target })
      if (token !== epoch) return
      if (result.kind !== target.read.kind) {
        fault.value = 'invalid_response'
        stale.value = !!snapshot.value
        return
      }
      snapshot.value = result
      receivedAt.value = Date.now()
      fault.value = undefined
      stale.value = false
      delay = cadence
    } catch (error) {
      if (token !== epoch) return
      fault.value = typeof error === 'string' ? error : 'unavailable'
      stale.value = !!snapshot.value
      delay = Math.min(delay * 2, 30_000)
    } finally {
      automaticInFlight = false
      busy.value = false
      if (!disposed && active() && supported()) {
        if (token !== epoch) void read(true)
        else if (scope().read.kind === 'logs' && !frozen.value && !['unsupported', 'not_found'].includes(fault.value ?? '')) {
          timer = setTimeout(() => void read(true), delay)
        }
      }
    }
  }

  watch([() => JSON.stringify(scope()), active, supported], ([key, visible, available], [oldKey, , oldAvailable]) => {
    clearTimer()
    epoch += 1
    delay = cadence
    if (key !== oldKey || (!available && oldAvailable && !frozen.value)) {
      snapshot.value = undefined
      receivedAt.value = undefined
      fault.value = undefined
      stale.value = false
    } else {
      stale.value = !!snapshot.value
    }
    if (visible && available) void read(true)
  }, { immediate: true })

  function togglePause() {
    paused.value = !paused.value
    clearTimer()
    if (paused.value && automaticInFlight) epoch += 1
    if (!paused.value) void read(true)
  }

  onScopeDispose(() => {
    disposed = true
    epoch += 1
    clearTimer()
  })

  return { snapshot, receivedAt, fault, busy, paused, stale, refresh: () => read(false), togglePause }
}
