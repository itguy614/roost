import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { computed, onScopeDispose, shallowRef, watch } from 'vue'

export type FeedFamily = 'events' | 'metrics'
type LogSource = 'workers' | 'scheduler'
export type LogInterest = { project: string; source: LogSource; owner: number; refresh?: number }
export type LogRecord = {
  sequence: string; profile_id: string; instance_id: string; slot: number; generation: number
  stream: 'stdout' | 'stderr'; at: number
} & ({ kind: 'output'; text: string } | {
  kind: 'capture_gap'; omitted: number | null
  reason: 'ingress_limit' | 'pipe_read_interrupted' | 'exit_drain_interrupted'
})
export type LogNotice = { kind: 'lineage' } | { kind: 'recent' | 'retention'; through: string }
export interface LogAttribution { profile_id: string; instance_id: string; slot: number; generation: number }
export type CompactLogRecord = {
  sequence: string; identity: number; at: number; stream: 'stdout' | 'stderr'
} & ({ kind: 'output'; text: string } | {
  kind: 'capture_gap'; omitted: number | null
  reason: 'ingress_limit' | 'pipe_read_interrupted' | 'exit_drain_interrupted'
})
export interface LogBatch { id: number; identities: LogAttribution[]; items: CompactLogRecord[]; lineage: string; checkpoint: string; notices: LogNotice[] }
interface LogChange extends Omit<LogInterest, 'refresh'> {
  generation: number
  refresh: number | null
  health: FeedChange['health'] | 'unavailable'
  batch: LogBatch | null
}
export type FeedNotice = { kind: 'lineage' } | { kind: 'retention'; pruned_through: string; earliest_at?: number | null }
interface Scope { project: string; family: FeedFamily }
export interface FeedChange {
  project: string
  health: 'connecting' | 'live' | 'catching_up' | 'fallback'
  notice?: FeedNotice | null
  revision: number
  lineage_epoch: number
}
interface Visibility { visible: boolean; epoch: number }
interface Changes {
  visibility: Visibility
  interest_revision: number
  events: FeedChange | null
  metrics: FeedChange | null
  logs?: LogChange | null
}
interface Interest { project: string; references: number }

const consumers = new Map<symbol, Scope | LogInterest>()
const changes = shallowRef<Changes>()
const visibility = shallowRef<Visibility>()
interface Registration {
  key: string
  epoch: number
  revision: number
  interests: Record<FeedFamily, Interest | null> & { logs?: LogInterest }
  acknowledged: boolean
}

const retryDelays = [250, 1_000, 2_000]
const responseDeadline = 2_000

let desired: Registration | undefined
let revision = 0
let newestTicket = 0
let pendingTicket: number | undefined
let registration: AbortController | undefined
let drain: AbortController | undefined
let setup: Promise<void> | undefined

function attempt<T>(request: () => Promise<T>, signal: AbortSignal): Promise<T> {
  return new Promise((resolve, reject) => {
    const abort = () => finish(() => reject(new Error('Bridge request cancelled')))
    function finish(result: () => void) {
      clearTimeout(timer)
      signal.removeEventListener('abort', abort)
      result()
    }
    const timer = setTimeout(() => finish(() => reject(new Error('Bridge request timed out'))), responseDeadline)
    if (signal.aborted) return abort()
    signal.addEventListener('abort', abort, { once: true })
    void request().then((value) => finish(() => resolve(value)), (error: unknown) => finish(() => reject(error)))
  })
}

function backoff(delay: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    function done() {
      clearTimeout(timer)
      signal.removeEventListener('abort', done)
      resolve()
    }
    const timer = setTimeout(done, delay)
    if (signal.aborted) done()
    else signal.addEventListener('abort', done, { once: true })
  })
}

async function retry<T>(
  controller: AbortController, command: () => Promise<T>, canRetry: () => boolean,
  onFailure: () => void,
): Promise<T | undefined> {
  const { signal } = controller
  for (const delay of [...retryDelays, undefined]) {
    try {
      return await attempt(command, signal)
    } catch {
      if (signal.aborted) return
      onFailure()
      if (delay === undefined || !canRetry()) return
      await backoff(delay, signal)
      if (signal.aborted || !canRetry()) return
    }
  }
}

function sendInterests() {
  const target = desired
  if (!target || target.acknowledged || registration) return
  const task = new AbortController()
  registration = task
  const { epoch, revision, interests } = target
  void retry(task, () => invoke('diagnostic_feed_interests', { epoch, revision, interests }).then(() => true),
    () => desired === target, () => {}).then((acknowledged) => {
    if (desired === target && acknowledged) target.acknowledged = true
  }).finally(() => {
    if (registration === task) registration = undefined
  })
}

function reconcile() {
  if (!visibility.value?.visible) return
  const interests: Registration['interests'] = { events: null, metrics: null }
  for (const consumer of consumers.values()) {
    if ('source' in consumer) {
      interests.logs = consumer
      continue
    }
    const { family, project } = consumer
    const previous = interests[family]
    interests[family] = { project, references: previous?.project === project ? previous.references + 1 : 1 }
  }
  const epoch = visibility.value.epoch
  const key = JSON.stringify({ epoch, interests })
  if (key !== desired?.key) {
    registration?.abort()
    registration = undefined
    desired = { key, epoch, revision: ++revision, interests, acknowledged: false }
    changes.value = undefined
  }
  sendInterests()
}

function setVisibility(next: Visibility) {
  if (visibility.value && next.epoch <= visibility.value.epoch) return
  visibility.value = next
  changes.value = undefined
  if (next.visible) reconcile()
  else {
    registration?.abort()
    registration = undefined
    desired = undefined
  }
}

function markUnverified() {
  if (!changes.value) return
  const { events, metrics, logs } = changes.value
  changes.value = {
    ...changes.value,
    events: events && { ...events, health: 'fallback' },
    metrics: metrics && { ...metrics, health: 'fallback' },
    logs: logs && { ...logs, health: 'connecting' },
  }
}

function drainTicket() {
  const ticket = pendingTicket
  if (ticket === undefined || drain) return
  const task = new AbortController()
  drain = task
  // A ticket is window-wide. Retry that same ticket while a view needs it;
  // a new scope may still need to drain it before native can notify again.
  void retry(task, () => invoke<Changes | null>('diagnostic_feed_drain', { ticket }),
    () => consumers.size > 0, markUnverified).then((value) => {
    if (value === undefined || ticket !== newestTicket) return
    pendingTicket = undefined
    if (!value) return
    setVisibility(value.visibility)
    if (value.visibility.epoch === visibility.value?.epoch && value.interest_revision === revision) changes.value = value
  }).finally(() => {
    if (drain === task) drain = undefined
  })
}

function start() {
  if (!setup) {
    setup = (async () => {
      const stop = await listen<number>('roost://diagnostic-feed-changed', ({ payload: ticket }) => {
        if (ticket <= newestTicket) return
        newestTicket = ticket
        pendingTicket = ticket
        drain?.abort()
        drain = undefined
        drainTicket()
      })
      try {
        setVisibility(await attempt(() => invoke<Visibility>('diagnostic_feed_visibility'), new AbortController().signal))
      } catch (error) {
        stop()
        throw error
      }
    })().catch(() => { setup = undefined })
  }
}

// Exhaustion keeps the native ticket and revision intact. An existing
// canonical refresh or a new interest can try again without a polling loop.
export function recoverDiagnosticFeed() {
  if (!consumers.size) return
  start()
  sendInterests()
  drainTicket()
}

function useInterest(scope: () => Scope | LogInterest | undefined) {
  const id = Symbol('diagnostic feed interest')
  watch(() => JSON.stringify(scope()), () => {
    const next = scope()
    consumers.delete(id)
    if (next && '__TAURI_INTERNALS__' in window) {
      consumers.set(id, next)
      start()
    }
    reconcile()
    if (next && consumers.has(id)) drainTicket()
  }, { immediate: true, flush: 'sync' })
  onScopeDispose(() => {
    if (consumers.delete(id)) reconcile()
  })
}

export function useDiagnosticFeed(scope: () => Scope | undefined) {
  useInterest(scope)
  return computed(() => {
    const target = scope()
    const change = target && changes.value?.[target.family]
    return visibility.value?.visible && change?.project === target?.project ? change : undefined
  })
}


export function useLiveLogFeed(scope: () => LogInterest | undefined) {
  useInterest(scope)
  return computed(() => {
    const target = scope()
    const current = changes.value?.logs
    return visibility.value?.visible && target && current?.project === target.project &&
      current.source === target.source && current.owner === target.owner && (current.refresh ?? undefined) === target.refresh ? current : undefined
  })
}

export async function acknowledgeLog(generation: number, batch: number, signal: AbortSignal) {
  const controller = new AbortController()
  const cancel = () => controller.abort()
  if (signal.aborted) return false
  signal.addEventListener('abort', cancel, { once: true })
  try {
    return await retry(controller, () => invoke<boolean>('diagnostic_log_acknowledge', { generation, batch }),
      () => !signal.aborted, recoverDiagnosticFeed) === true
  } finally {
    signal.removeEventListener('abort', cancel)
  }
}
