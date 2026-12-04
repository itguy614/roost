import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { computed, onScopeDispose, shallowRef, watch } from 'vue'

export type FeedFamily = 'events' | 'metrics'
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
}
interface Interest { project: string; references: number }

const consumers = new Map<symbol, Scope>()
const changes = shallowRef<Changes>()
const visibility = shallowRef<Visibility>()
let sentKey: string | undefined
let revision = 0
let newestTicket = 0
let setup: Promise<void> | undefined

function reconcile() {
  if (!visibility.value?.visible) return
  const interests: Record<FeedFamily, Interest | null> = { events: null, metrics: null }
  for (const { family, project } of consumers.values()) {
    const previous = interests[family]
    interests[family] = { project, references: previous?.project === project ? previous.references + 1 : 1 }
  }
  const epoch = visibility.value.epoch
  const key = JSON.stringify({ epoch, interests })
  if (key === sentKey) return
  sentKey = key
  // Ignore responses for an interest set that the view has already replaced.
  changes.value = undefined
  void invoke('diagnostic_feed_interests', { epoch, revision: ++revision, interests }).catch(() => {
    if (sentKey === key) sentKey = undefined
  })
}

function setVisibility(next: Visibility) {
  if (visibility.value && next.epoch <= visibility.value.epoch) return
  visibility.value = next
  changes.value = undefined
  reconcile()
}

function start() {
  if (!setup) {
    setup = (async () => {
      const stop = await listen<number>('roost://diagnostic-feed-changed', ({ payload: ticket }) => {
        newestTicket = Math.max(newestTicket, ticket)
        void invoke<Changes | null>('diagnostic_feed_drain', { ticket }).then((value) => {
          if (!value || ticket !== newestTicket) return
          setVisibility(value.visibility)
          if (value.visibility.epoch === visibility.value?.epoch &&
              value.interest_revision === revision) changes.value = value
        }).catch(() => { /* Canonical reads remain available. */ })
      })
      try {
        setVisibility(await invoke<Visibility>('diagnostic_feed_visibility'))
      } catch (error) {
        stop()
        throw error
      }
    })().catch(() => { setup = undefined })
  }
}

export function useDiagnosticFeed(scope: () => Scope | undefined) {
  const id = Symbol('diagnostic feed interest')
  watch(() => {
    const next = scope()
    return next ? [next.family, next.project] as const : undefined
  }, (next) => {
    consumers.delete(id)
    if (next && '__TAURI_INTERNALS__' in window) {
      consumers.set(id, { family: next[0], project: next[1] })
      start()
    }
    reconcile()
  }, { immediate: true, flush: 'sync' })
  onScopeDispose(() => {
    if (consumers.delete(id)) reconcile()
  })
  return computed(() => {
    const target = scope()
    const change = target && changes.value?.[target.family]
    return visibility.value?.visible && change?.project === target?.project ? change : undefined
  })
}
