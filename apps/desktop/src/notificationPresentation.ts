import type { NotificationEvent, NotificationRouteNotice } from './notificationRoutes'

export function notificationTitle(route: NotificationRouteNotice): string {
  if (route.status !== 'resolved') {
    if (route.status === 'incompatible' || route.status === 'unsupported') return 'Update Roost to open this event'
    if (route.status === 'lineage_changed') return 'Event history changed'
    if (route.status === 'unavailable') return 'Event is no longer available'
    if (route.status === 'invalid') return 'Invalid Roost event link'
    if (route.status === 'lookup_failed') return 'Could not open this event'
    if (route.status === 'timeout') return 'Event lookup timed out'
    if (route.status === 'offline') return 'Waiting for the Roost daemon'
    return 'Opening notification event'
  }
  const process = route.result.event.process_kind === 'scheduler' ? 'Scheduler' : 'Worker'
  switch (route.result.event.kind) {
    case 'process_crash': return `${process} process crashed`
    case 'permanent_recovery_failure': return `${process} recovery stopped`
    case 'resource_threshold': return `${process} resource threshold exceeded`
    default: return 'Roost event'
  }
}

export function crashReportAvailability(event: NotificationEvent, status: string | undefined): string {
  if (status === 'available') return 'Report is available in Diagnostics.'
  if (status === 'unavailable') return 'This report is no longer retained.'
  if (status === 'unsupported') return 'This daemon cannot read crash report details.'
  if (status === 'offline') return 'Report availability could not be checked while disconnected.'
  if (status === 'checking') return 'Checking report availability…'
  return `Report ${event.crash_id} · not checked`
}
