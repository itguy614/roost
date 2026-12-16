export interface NotificationEvent {
  id: string
  sequence: string
  project_id: string
  profile_id: string
  process_kind: 'worker' | 'scheduler'
  slot: number
  kind: 'process_crash' | 'permanent_recovery_failure' | 'resource_threshold' | string
  at: number
  crash_id: string | null
}

export interface ResolvedNotificationEvent {
  event: NotificationEvent
  display: { project_name: string | null; profile_name: string | null }
}

export type NotificationRouteNotice =
  | { revision: number; status: 'loading' | 'invalid' | 'offline' | 'timeout' | 'incompatible' | 'unsupported' | 'unavailable' | 'lineage_changed' | 'lookup_failed' }
  | { revision: number; status: 'resolved'; result: ResolvedNotificationEvent }

const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/

export function isNotificationRouteNotice(value: unknown): value is NotificationRouteNotice {
  if (!value || typeof value !== 'object') return false
  const notice = value as Record<string, unknown>
  if (!Number.isSafeInteger(notice.revision) || (notice.revision as number) < 1 || typeof notice.status !== 'string') return false
  if (['loading', 'invalid', 'offline', 'timeout', 'incompatible', 'unsupported', 'unavailable', 'lineage_changed', 'lookup_failed'].includes(notice.status)) return true
  if (notice.status !== 'resolved' || !notice.result || typeof notice.result !== 'object') return false
  const result = notice.result as Record<string, unknown>
  if (!result.event || typeof result.event !== 'object' || !result.display || typeof result.display !== 'object') return false
  const event = result.event as Record<string, unknown>
  const display = result.display as Record<string, unknown>
  return typeof event.id === 'string' && uuid.test(event.id) &&
    typeof event.sequence === 'string' && /^\d+$/.test(event.sequence) &&
    typeof event.project_id === 'string' && uuid.test(event.project_id) &&
    typeof event.profile_id === 'string' && uuid.test(event.profile_id) &&
    (event.process_kind === 'worker' || event.process_kind === 'scheduler') &&
    Number.isSafeInteger(event.slot) && (event.slot as number) >= 0 &&
    typeof event.kind === 'string' && Number.isSafeInteger(event.at) && (event.at as number) >= 0 &&
    (event.crash_id === null || (typeof event.crash_id === 'string' && uuid.test(event.crash_id))) &&
    (display.project_name === null || typeof display.project_name === 'string') &&
    (display.profile_name === null || typeof display.profile_name === 'string')
}

export function acceptsNotificationRouteUpdate(
  current: NotificationRouteNotice | undefined,
  incoming: NotificationRouteNotice,
): boolean {
  if (!current) return false
  if (incoming.revision > current.revision) return true
  return incoming.revision === current.revision && current.status === 'loading' && incoming.status !== 'loading'
}
