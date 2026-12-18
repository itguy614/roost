import { describe, expect, it } from 'vitest'
import { acceptsNotificationRouteUpdate, isNotificationRouteNotice, type NotificationRouteNotice } from './notificationRoutes'

const response = {
  event: {
    id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', sequence: '12',
    project_id: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb',
    profile_id: 'cccccccc-cccc-4ccc-8ccc-cccccccccccc',
    process_kind: 'worker', slot: 0, kind: 'process_crash', at: 1_797_343_000,
    crash_id: null,
  },
  display: { project_name: 'Admin', profile_name: null },
} as const

describe('notification event route bridge payload', () => {
  it('accepts a typed privacy-reviewed event result and nullable display metadata', () => {
    expect(isNotificationRouteNotice({ revision: 3, status: 'resolved', result: response })).toBe(true)
  })

  it('accepts bounded navigation states without event data', () => {
    for (const status of ['loading', 'invalid', 'offline', 'timeout', 'incompatible', 'unsupported', 'unavailable', 'lineage_changed', 'lookup_failed']) {
      expect(isNotificationRouteNotice({ revision: 1, status })).toBe(true)
    }
  })

  it('rejects malformed revisions and incomplete or malformed event projections', () => {
    expect(isNotificationRouteNotice({ revision: 0, status: 'offline' })).toBe(false)
    expect(isNotificationRouteNotice({ revision: 1, status: 'resolved', result: { ...response, event: { ...response.event, slot: -1 } } })).toBe(false)
    expect(isNotificationRouteNotice({ revision: 1, status: 'resolved', result: { ...response, display: { project_name: 4, profile_name: null } } })).toBe(false)
    expect(isNotificationRouteNotice({ revision: 1, status: 'resolved', result: { ...response, event: { ...response.event, id: 'not-an-id' } } })).toBe(false)
    expect(isNotificationRouteNotice({ revision: 1, status: 'resolved', result: { event: response.event } })).toBe(false)
  })

  it('allows same-revision loading completion but fences stale or duplicate route updates', () => {
    const loading: NotificationRouteNotice = { revision: 7, status: 'loading' }
    const resolved: NotificationRouteNotice = { revision: 7, status: 'resolved', result: response }
    const newer: NotificationRouteNotice = { revision: 8, status: 'offline' }
    expect(acceptsNotificationRouteUpdate(loading, resolved)).toBe(true)
    expect(acceptsNotificationRouteUpdate(resolved, loading)).toBe(false)
    expect(acceptsNotificationRouteUpdate(resolved, resolved)).toBe(false)
    expect(acceptsNotificationRouteUpdate(resolved, newer)).toBe(true)
    expect(acceptsNotificationRouteUpdate(undefined, loading)).toBe(false)
  })
})
