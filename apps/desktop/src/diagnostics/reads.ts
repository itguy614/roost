import { invoke } from '@tauri-apps/api/core'
import { computed, onScopeDispose, ref, shallowRef, watch } from 'vue'
import { recoverDiagnosticFeed, useDiagnosticFeed } from './feeds'
import { historyLimit, isHistory, type MetricRead, type MetricSnapshot } from './metricTypes'

export type DiagnosticConnection = 'ready' | 'disconnected' | 'incompatible'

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
type Read = { kind: 'logs' | 'crashes' } | { kind: 'crash'; crash_id: string } | MetricRead
export type Snapshot = { kind: 'logs'; output: Output } | { kind: 'crashes'; reports: CrashReport[] } |
  { kind: 'crash'; report: CrashReport; output: Output; output_state: 'captured' | 'unavailable' } | MetricSnapshot

interface Scope { project: string; source: Source; read: Read }
type Page = 'replace' | 'append' | 'recover'
interface Boundary { retention_floor: number; recovery_cursor: string }

function historyBoundary(error: unknown): Boundary | undefined {
  if (typeof error !== 'object' || !error || !('history_expired' in error)) return
  const boundary = error.history_expired
  if (typeof boundary !== 'object' || !boundary ||
    !('recovery_cursor' in boundary) || typeof boundary.recovery_cursor !== 'string' ||
    !('retention_floor' in boundary) || typeof boundary.retention_floor !== 'number') return
  return { recovery_cursor: boundary.recovery_cursor, retention_floor: boundary.retention_floor }
}

function appendHistory(before: Snapshot | undefined, after: Snapshot): Snapshot {
  if (before?.kind === 'process_history' && after.kind === 'process_history') {
    return { ...after, result: { ...after.result, items: [...before.result.items, ...after.result.items] } }
  }
  if (before?.kind === 'queue_history' && after.kind === 'queue_history') {
    return { ...after, result: { ...after.result, items: [...before.result.items, ...after.result.items] } }
  }
  return after
}

export function useDiagnosticRead(
  scope: () => Scope,
  active: () => boolean,
  supported: () => boolean,
  connection: () => DiagnosticConnection = () => 'ready',
) {
  const snapshot = shallowRef<Snapshot>()
  const receivedAt = ref<number>()
  const fault = ref<string>()
  const busy = ref(false)
  const paused = ref(false)
  const stale = ref(false)
  let timer: ReturnType<typeof setTimeout> | undefined
  let epoch = 0
  let failures = 0
  let disposed = false
  let automaticInFlight = false
  let activationNeedsRead = false
  let appliedRevision = 0
  let lineageEpoch = 0
  let lastFinished: number | undefined
  const automaticSnapshot = ref(false)

  const gap = ref<number>()
  const boundary = shallowRef<Boundary>()
  const olderAlerts = ref(false)
  const history = computed(() => ['process_history', 'queue_history'].includes(scope().read.kind))
  const availability = computed(() => {
    if (history.value && connection() !== 'ready') return connection()
    return supported() ? 'ready' : 'unsupported'
  })
  const capacity = computed(() => isHistory(snapshot.value) && snapshot.value.result.items.length >= historyLimit)
  const feed = useDiagnosticFeed(() => {
    const target = scope()
    if (!active() || availability.value !== 'ready' || connection() !== 'ready') return
    if (target.read.kind === 'process_current') return { project: target.project, family: 'metrics' }
    if (target.read.kind === 'alerts' && !olderAlerts.value) return { project: target.project, family: 'events' }
  })
  const cadence = computed(() => {
    const kind = scope().read.kind
    if (kind === 'process_current') return feed.value?.health === 'live' ? 10_000 : 5_000
    if (kind === 'queue_current') return 10_000
    if (kind === 'logs') return 5_000
    if (kind === 'alerts' && !olderAlerts.value &&
        (feed.value?.health !== 'live' || (snapshot.value?.kind === 'alerts' &&
          snapshot.value.result.alerts.some((episode) => episode.state === 'active')))) return 30_000
    return 0
  })
  const frozen = computed(() => scope().read.kind === 'logs' && paused.value)

  const shouldReadOnActivation = () => !boundary.value && fault.value !== 'history_lineage_changed' &&
    (cadence.value > 0 || scope().read.kind === 'alerts' && !olderAlerts.value || !snapshot.value || scope().read.kind === 'crashes' || scope().read.kind === 'crash')

  function clearSnapshot() {
    snapshot.value = undefined
    receivedAt.value = undefined
    boundary.value = undefined
    gap.value = undefined
    olderAlerts.value = false
    stale.value = false
    appliedRevision = 0
    lineageEpoch = 0
    lastFinished = undefined
  }

  function clearTimer() { clearTimeout(timer) }

  function schedule() {
    clearTimer()
    if (disposed || !active() || availability.value !== 'ready' || busy.value || frozen.value ||
        ['unsupported', 'not_found'].includes(fault.value ?? '')) return
    const dirty = !olderAlerts.value && (feed.value?.revision ?? 0) > appliedRevision
    const interval = dirty ? 5_000 : cadence.value
    if (!interval) return
    const due = lastFinished === undefined ? Date.now() :
      lastFinished + Math.min(interval * 2 ** failures, 30_000)
    timer = setTimeout(() => void read(true), Math.max(0, due - Date.now()))
  }

  watch(feed, (change) => {
    if (change && change.lineage_epoch > lineageEpoch) {
      lineageEpoch = change.lineage_epoch
      epoch += 1
      stale.value = !!snapshot.value
    }
    schedule()
  })

  function pageCursor(page: Page, before: Snapshot | undefined) {
    if (page === 'recover') return boundary.value?.recovery_cursor
    if (page !== 'append') return
    if (before?.kind === 'alerts') return before.result.next_cursor
    if (isHistory(before) && before.result.has_more && !capacity.value && !boundary.value) return before.result.next_cursor
  }

  async function read(automatic: boolean, page: Page = 'replace') {
    if (disposed || !active() || availability.value !== 'ready' || busy.value || (automatic && frozen.value)) return
    const before = snapshot.value
    const cursor = pageCursor(page, before)
    if (page !== 'replace' && !cursor) return
    clearTimer()
    busy.value = true
    activationNeedsRead = false
    automaticInFlight = automatic
    const token = epoch
    const revisionAtStart = feed.value?.revision ?? 0
    const target = scope()
    if (target.read.kind === 'process_current' || (target.read.kind === 'alerts' && !olderAlerts.value)) recoverDiagnosticFeed()
    try {
      const result = await invoke<Snapshot>('project_diagnostics', { ...target, ...(cursor ? { cursor } : {}) })
      if (token !== epoch) return
      if (result.kind !== target.read.kind) throw 'invalid_response'
      const next = page === 'append' ? appendHistory(before, result) : result
      if (isHistory(next) && next.result.items.length > historyLimit) throw 'invalid_response'
      if (page === 'recover') gap.value = boundary.value?.retention_floor
      else if (page === 'replace') gap.value = undefined
      boundary.value = undefined
      automaticSnapshot.value = automatic
      snapshot.value = next
      olderAlerts.value = next.kind === 'alerts' && page === 'append'
      receivedAt.value = Date.now()
      fault.value = undefined
      stale.value = false
      if (page === 'replace') appliedRevision = Math.max(appliedRevision, revisionAtStart)
      failures = 0
    } catch (error) {
      if (token !== epoch) return
      const expired = historyBoundary(error)
      if (expired) {
        boundary.value = expired
        fault.value = 'history_expired'
      } else {
        fault.value = typeof error === 'string' ? error : 'unavailable'
        if (fault.value === 'history_lineage_changed' ||
          (history.value && ['unsupported', 'incompatible'].includes(fault.value))) clearSnapshot()
      }
      stale.value = !!snapshot.value
      failures = Math.min(failures + 1, 3)
    } finally {
      automaticInFlight = false
      busy.value = false
      if (token === epoch || JSON.stringify(target) === JSON.stringify(scope())) lastFinished = Date.now()
      if (!disposed && active() && availability.value === 'ready') {
        if (activationNeedsRead) void read(true)
        else schedule()
      }
    }
  }

  watch([() => JSON.stringify(scope()), active, availability], ([key, visible, available], [oldKey, , oldAvailable]) => {
    clearTimer()
    epoch += 1
    failures = 0
    if (key !== oldKey || (available !== oldAvailable && !frozen.value &&
      (available === 'unsupported' || available === 'incompatible'))) {
      clearSnapshot()
      fault.value = undefined
    } else {
      stale.value = !!snapshot.value
    }
    activationNeedsRead = visible && available === 'ready' && !frozen.value && shouldReadOnActivation()
    if (activationNeedsRead) void read(true)
  }, { immediate: true })

  function togglePause() {
    paused.value = !paused.value
    clearTimer()
    if (paused.value && automaticInFlight) epoch += 1
    if (!paused.value) {
      activationNeedsRead = true
      void read(true)
    }
  }

  onScopeDispose(() => {
    disposed = true
    epoch += 1
    clearTimer()
  })

  return {
    snapshot, receivedAt, fault, busy, paused, stale, automaticSnapshot, feedNotice: computed(() => feed.value?.notice), catchingUp: computed(() => feed.value?.health === 'catching_up'), gap, boundary, capacity, availability, olderAlerts, togglePause,
    refresh: () => read(false), loadMore: () => read(false, 'append'), recover: () => read(false, 'recover'),
  }
}
