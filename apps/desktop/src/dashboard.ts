import { invoke } from '@tauri-apps/api/core'
import { defineStore } from 'pinia'
import { computed, ref, shallowRef } from 'vue'

import type { GroupDirectory, GroupPanel } from './groupTypes'
import type { ProjectDetail } from './projectOperations'

export type Fault =
  | 'offline' | 'disconnected' | 'incompatible' | 'unsupported'
  | 'timeout' | 'access_denied' | 'invalid_response' | 'unavailable' | 'busy'

export interface Counts {
  desired: number
  running: number
  unresolved: number
}

export interface ProjectLink {
  id: string
  name: string
  path?: string
  group_id?: string | null
  config_owner?: 'local' | 'file'
}

export interface ProjectRow extends ProjectLink {
  path: string
  desired_state: 'running' | 'stopped'
  observed:
    | { state: 'available'; summary: { workers: Counts; scheduler: Counts } }
    | { state: 'unsupported' | 'unavailable' }
}

export interface Dashboard {
  daemon: { pid: number; uptime_seconds: number; protocol_version: number }
  can_add_project?: boolean
  detail?: ProjectDetail | null
  directory: ProjectLink[]
  projects: ProjectRow[]
  selected: ProjectRow | null
  page: number
  total: number
  pages: number
  groups?: GroupDirectory | null
  group?: GroupPanel | null
}

const faults: readonly Fault[] = [
  'offline', 'disconnected', 'incompatible', 'unsupported', 'timeout',
  'access_denied', 'invalid_response', 'unavailable', 'busy',
]

function faultOf(error: unknown): Fault {
  return typeof error === 'string' && faults.includes(error as Fault) ? error as Fault : 'unavailable'
}

export function discrepancy(counts: Counts) {
  if (counts.unresolved > 0) return 'Recovery blocked'
  if (counts.running < counts.desired) return 'Below desired'
  if (counts.running > counts.desired) return 'Above desired'
}

export const useDashboard = defineStore('dashboard', () => {
  const snapshot = shallowRef<Dashboard | null>(null)
  const fault = ref<Fault | null>(null)
  const receivedAt = ref<number | null>(null)
  const verifying = ref(true)
  const busy = ref(false)
  const requestedPage = ref(0)
  const selectedId = ref<string | null>(null)
  const selectedGroupId = ref<string | null>(null)
  const groupsOpen = ref(false)
  const stale = computed(() => snapshot.value !== null && (verifying.value || fault.value !== null))
  let active = false
  let revision = 0
  let retry = 2_000
  let timer: ReturnType<typeof setTimeout> | undefined

  function refresh() {
    if (!active || busy.value) return
    clearTimeout(timer)
    busy.value = true
    const scope = revision
    void invoke<Dashboard>('dashboard_snapshot', {
      page: requestedPage.value, selectedId: selectedId.value,
      ...(selectedGroupId.value ? { groupId: selectedGroupId.value } : {}),
    })
      .then((result) => {
        if (scope !== revision) return
        snapshot.value = result
        requestedPage.value = selectedGroupId.value ? (result.group?.page ?? 0) : result.page
        receivedAt.value = Date.now()
        fault.value = null
        verifying.value = false
        retry = 2_000
      })
      .catch((error: unknown) => {
        if (scope !== revision) return
        fault.value = faultOf(error)
        verifying.value = false
      })
      .finally(() => {
        busy.value = false
        if (!active) return
        if (scope !== revision) {
          refresh()
          return
        }
        timer = setTimeout(refresh, fault.value ? retry : 5_000)
        if (fault.value) retry = Math.min(retry * 2, 15_000)
      })
  }

  function setActive(next: boolean) {
    if (active === next) return
    active = next
    revision += 1
    verifying.value = true
    clearTimeout(timer)
    if (next) {
      // A formerly offline or incompatible daemon could have started while hidden.
      fault.value = null
      retry = 2_000
      refresh()
    }
  }

  function invalidate() {
    revision += 1
    verifying.value = true
    refresh()
  }

  function selectPage(page: number) {
    if (page < 0 || page === requestedPage.value) return
    requestedPage.value = page
    revision += 1
    refresh()
  }

  function selectProject(id: string | null) {
    if (!groupsOpen.value && id === selectedId.value) return
    if (groupsOpen.value) requestedPage.value = 0
    groupsOpen.value = false
    selectedGroupId.value = null
    selectedId.value = id
    revision += 1
    refresh()
  }

  function selectGroup(id: string | null) {
    if (groupsOpen.value && id === selectedGroupId.value) return
    groupsOpen.value = true
    selectedGroupId.value = id
    selectedId.value = null
    requestedPage.value = 0
    revision += 1
    refresh()
  }

  return { snapshot, fault, receivedAt, verifying, stale, busy, selectedId, selectedGroupId, groupsOpen,
    refresh, invalidate, selectPage, selectProject, selectGroup, setActive }
})
