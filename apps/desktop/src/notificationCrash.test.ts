import { describe, expect, it } from 'vitest'
import {
  activateNewCrashRoute, beginCrashReportRequest, completeCrashReportRequest, createNotificationCrashNavigation,
  dismissCrashRoute, reconcileCrashProjectRegistration, selectedCrashProjectChanged,
} from './notificationCrash'

describe('notification crash navigation', () => {
  it('consumes a successful exact report request and closes the overlay without leaving Diagnostics', () => {
    const state = createNotificationCrashNavigation()
    const request = beginCrashReportRequest(state, 'project-a', 'report-a', 'workers', 12)
    const completion = completeCrashReportRequest(state, request.requestId, 'available', 12, 'project-a')
    expect(completion).toEqual({
      accepted: true, status: 'available', dismissRoute: true, consumeRequest: true,
    })
    expect(state.request).toBeUndefined()
    expect(state.status).toBe('available')
  })

  it.each(['unavailable', 'unsupported', 'offline'] as const)(
    'consumes a %s crash-report result while retaining the event summary and feedback', (status) => {
      const state = createNotificationCrashNavigation()
      const request = beginCrashReportRequest(state, 'project-a', 'report-a', 'workers', 12)
      expect(completeCrashReportRequest(state, request.requestId, status, 12, 'project-a')).toEqual({
        accepted: true, status, dismissRoute: false, consumeRequest: true,
      })
      expect(state.request).toBeUndefined()
      expect(state.status).toBe(status)
    })

  it('ignores completion after dismissal or a newer activation', () => {
    const dismissed = createNotificationCrashNavigation()
    const request = beginCrashReportRequest(dismissed, 'project-a', 'report-a', 'workers', 12)
    dismissCrashRoute(dismissed, 12)
    expect(completeCrashReportRequest(dismissed, request.requestId, 'available', undefined, 'project-a')).toEqual({ accepted: false })

    const replaced = createNotificationCrashNavigation()
    const old = beginCrashReportRequest(replaced, 'project-a', 'report-a', 'workers', 12)
    activateNewCrashRoute(replaced)
    expect(completeCrashReportRequest(replaced, old.requestId, 'available', 13, 'project-a')).toEqual({ accepted: false })
    expect(replaced.status).toBe('not_checked')
  })

  it('consumes a request when navigation leaves its project so reentry cannot replay it', () => {
    const state = createNotificationCrashNavigation()
    const request = beginCrashReportRequest(state, 'project-a', 'report-a', 'workers', 12)
    selectedCrashProjectChanged(state, 'project-b')
    expect(state.request).toBeUndefined()
    expect(state.status).toBe('unavailable')
    selectedCrashProjectChanged(state, 'project-a')
    expect(state.request).toBeUndefined()
    expect(completeCrashReportRequest(state, request.requestId, 'available', 12, 'project-a')).toEqual({ accepted: false })
  })

  it('recognizes a project removed from the fresh complete directory', () => {
    const state = createNotificationCrashNavigation()
    beginCrashReportRequest(state, 'project-a', 'report-a', 'workers', 12)
    reconcileCrashProjectRegistration(state, [{ id: 'project-b' }], 'project-b')
    expect(state.request).toBeUndefined()
    expect(state.status).toBe('unavailable')
  })
})
