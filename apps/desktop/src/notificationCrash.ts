export type NotificationCrashRequest = {
  projectId: string
  reportId: string
  source: 'workers' | 'scheduler'
  requestId: number
  routeRevision: number
}

export type CrashReportStatus = 'available' | 'unavailable' | 'unsupported' | 'offline'
export type NotificationCrashStatus = 'not_checked' | 'checking' | CrashReportStatus

export type NotificationCrashNavigation = {
  request: NotificationCrashRequest | undefined
  status: NotificationCrashStatus
  nextRequestId: number
}

export type CrashReportCompletion =
  | { accepted: false }
  | { accepted: true; status: CrashReportStatus; dismissRoute: boolean; consumeRequest: true }

export function createNotificationCrashNavigation(): NotificationCrashNavigation {
  return { request: undefined, status: 'not_checked', nextRequestId: 0 }
}

export function beginCrashReportRequest(
  state: NotificationCrashNavigation,
  projectId: string,
  reportId: string,
  source: 'workers' | 'scheduler',
  routeRevision: number,
): NotificationCrashRequest {
  const request = { projectId, reportId, source, routeRevision, requestId: ++state.nextRequestId }
  state.request = request
  state.status = 'checking'
  return request
}

export function dismissCrashRoute(state: NotificationCrashNavigation, routeRevision: number): void {
  if (state.request?.routeRevision === routeRevision) state.request = undefined
  state.status = 'not_checked'
}

export function activateNewCrashRoute(state: NotificationCrashNavigation): void {
  state.request = undefined
  state.status = 'not_checked'
}

export function canApplyCrashReportStatus(
  request: NotificationCrashRequest | undefined,
  requestId: number,
  routeRevision: number | undefined,
  selectedProjectId: string | null,
): request is NotificationCrashRequest {
  return request !== undefined && request.requestId === requestId &&
    request.routeRevision === routeRevision && selectedProjectId === request.projectId
}

export function completeCrashReportRequest(
  state: NotificationCrashNavigation,
  requestId: number,
  status: CrashReportStatus,
  routeRevision: number | undefined,
  selectedProjectId: string | null,
): CrashReportCompletion {
  if (!canApplyCrashReportStatus(state.request, requestId, routeRevision, selectedProjectId)) return { accepted: false }
  state.request = undefined
  state.status = status
  return { accepted: true, status, dismissRoute: status === 'available', consumeRequest: true }
}

export function crashRequestWasDisplaced(
  request: NotificationCrashRequest,
  selectedProjectId: string | null,
): boolean {
  return request.projectId !== selectedProjectId
}

export function selectedCrashProjectChanged(state: NotificationCrashNavigation, selectedProjectId: string | null): void {
  if (state.request && crashRequestWasDisplaced(state.request, selectedProjectId)) {
    state.request = undefined
    state.status = 'unavailable'
  }
}

export function projectRemainsRegistered(
  projectId: string,
  directory: readonly { id: string }[],
  selectedProjectId: string | null,
): boolean {
  return directory.some((project) => project.id === projectId) || selectedProjectId === projectId
}

export function reconcileCrashProjectRegistration(
  state: NotificationCrashNavigation,
  directory: readonly { id: string }[],
  selectedProjectId: string | null,
): void {
  const request = state.request
  if (request && !projectRemainsRegistered(request.projectId, directory, selectedProjectId)) {
    state.request = undefined
    state.status = 'unavailable'
  }
}
