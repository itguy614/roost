import { describe, expect, it } from 'vitest'
import { crashReportAvailability, notificationTitle } from './notificationPresentation'
import type { NotificationEvent, NotificationRouteNotice } from './notificationRoutes'

const event: NotificationEvent = {
  id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', sequence: '1',
  project_id: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb',
  profile_id: 'cccccccc-cccc-4ccc-8ccc-cccccccccccc', process_kind: 'scheduler',
  slot: 0, kind: 'process_crash', at: 1_797_343_000,
  crash_id: 'dddddddd-dddd-4ddd-8ddd-dddddddddddd',
}

describe('notification event presentation', () => {
  it('uses the event process kind in crash titles', () => {
    const route = { revision: 1, status: 'resolved', result: { event, display: { project_name: null, profile_name: null } } } as NotificationRouteNotice
    expect(notificationTitle(route)).toBe('Scheduler process crashed')
  })

  it('distinguishes unchecked, available and unretained crash reports', () => {
    expect(crashReportAvailability(event, undefined)).toContain(`${event.crash_id} · not checked`)
    expect(crashReportAvailability(event, 'available')).toBe('Report is available in Diagnostics.')
    expect(crashReportAvailability(event, 'unavailable')).toBe('This report is no longer retained.')
  })
})
