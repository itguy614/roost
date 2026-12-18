<script setup lang="ts">
import {
  CuiAlert, CuiButton, CuiConfirmDialog, CuiContextMenu, CuiDropdownItem, CuiEmptyState, CuiList, CuiListItem, CuiPagination,
  CuiSidebar, CuiSidebarContent, CuiSidebarFooter, CuiSidebarHeader, CuiStatusDot,
  CuiTable, CuiTableBody, CuiTableCell, CuiTableHead, CuiTableRow, CuiToast, CuiTooltip,
} from '@itguy614/clean-ui'
import { emit, listen } from '@tauri-apps/api/event'
import { invoke } from '@tauri-apps/api/core'
import { computed, defineAsyncComponent, nextTick, onMounted, onUnmounted, reactive, ref, shallowRef, watch } from 'vue'
import { discrepancy, useDashboard, type Fault } from './dashboard'
import ProjectControls from './ProjectControls.vue'
import ActionMenu from './ActionMenu.vue'
import ProjectSummary from './ProjectSummary.vue'
import NotificationEventRoute from './NotificationEventRoute.vue'
import { acceptsNotificationRouteUpdate, isNotificationRouteNotice, type NotificationRouteNotice } from './notificationRoutes'
import { activateNewCrashRoute, beginCrashReportRequest, completeCrashReportRequest, createNotificationCrashNavigation,
  dismissCrashRoute, reconcileCrashProjectRegistration, selectedCrashProjectChanged } from './notificationCrash'
import GroupControls from './GroupControls.vue'
import { useProjectOperations } from './projectOperations'
import icon from '../src-tauri/icons/icon.png'

const ProjectOnboarding = defineAsyncComponent(() => import('./onboarding/ProjectOnboarding.vue'))
const onboardingOrigin = shallowRef<HTMLElement>()
function addProject(event: MouseEvent) {
  if (actionsLocked.value || !(event.currentTarget instanceof HTMLElement)) return
  onboardingOrigin.value = event.currentTarget
}
function openOnboarded(id: string) {
  onboardingOrigin.value = undefined
  navigate(id)
}
function reportUnresolved(target: string, action: string) {
  operations.reportUnavailable(action, target, 'The original request remains unconfirmed. Check current daemon status before another action. Later changes can make the original receipt unavailable through the wizard.')
}
const dashboard = useDashboard()
type ContextTarget = { project: string } | { group: string }
const contextRestart = ref<ContextTarget>()
const heading = ref<HTMLElement | null>(null)
const snapshot = computed(() => dashboard.snapshot)
const activeProject = computed(() => {
  const id = dashboard.selectedId
  if (snapshot.value?.selected?.id === id) return snapshot.value.selected
  return snapshot.value?.projects.find((project) => project.id === id)
})
const activeGroup = computed(() => snapshot.value?.group?.group.id === dashboard.selectedGroupId ? snapshot.value.group : null)
const selectedTitle = computed(() => dashboard.groupsOpen
  ? activeGroup.value?.group.name ?? snapshot.value?.groups?.entries.find((group) => group.id === dashboard.selectedGroupId)?.name ?? 'Groups'
  : activeProject.value?.name ??
  snapshot.value?.directory.find((project) => project.id === dashboard.selectedId)?.name ??
  (dashboard.selectedId ? 'Project' : 'Dashboard'))
const problems: Record<Fault, { title: string; description: string }> = {
  offline: { title: 'Roost daemon is offline', description: 'Start the daemon, then retry the connection.' },
  disconnected: { title: 'Connection lost', description: 'Roost will try to reconnect automatically.' },
  incompatible: { title: 'Incompatible daemon version', description: 'Run a daemon that supports Roost IPC v1, then retry.' },
  unsupported: { title: 'Dashboard unavailable', description: 'This daemon does not provide the dashboard’s required reads.' },
  timeout: { title: 'Dashboard refresh timed out', description: 'Roost couldn’t refresh project status. It will retry automatically when possible. If the problem persists, quit and relaunch Roost. Supervised workers and schedulers will continue running.' },
  access_denied: { title: 'Cannot access the daemon socket', description: 'Check that both apps use the same private state directory.' },
  invalid_response: { title: 'Unexpected daemon response', description: 'Check the daemon version and try again.' },
  unavailable: { title: 'Dashboard temporarily unavailable', description: 'Retry to refresh project status.' },
  busy: { title: 'Dashboard is busy', description: 'Roost will try this read again.' },
}
const operations = useProjectOperations(dashboard.invalidate, navigate, navigateGroup)
const { busy: operationBusy, confirmation, confirmationOrigin, notice, replay, locked: operationLocked } = operations
const toastNotice = computed(() => !notice.value?.error && !replay.value ? notice.value : undefined)
const toastKey = ref(0)
watch(toastNotice, () => { toastKey.value += 1 })
const snapshotFresh = computed(() => !dashboard.stale && !dashboard.verifying && !dashboard.fault)
const actionsLocked = computed(() => operationLocked.value || !snapshotFresh.value)
watch(() => dashboard.fault, (fault) => { if (fault) contextRestart.value = undefined })
const problem = computed(() => dashboard.fault && problems[dashboard.fault])
const status = computed(() => {
  if (dashboard.verifying) return 'Checking connection'
  if (dashboard.fault === 'offline') return 'Daemon offline'
  if (problem.value) return 'Daemon unavailable'
  return 'Daemon connected'
})
const receivedTime = computed(() => dashboard.receivedAt === null ? null :
  new Date(dashboard.receivedAt).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit', second: '2-digit' }))
const services = ['workers', 'scheduler'] as const

const windowActive = ref(true)
let nativeVisible = true
let mounted = false
let unlistenVisibility: (() => void) | undefined
let unlistenNavigation: (() => void) | undefined
let unlistenNotificationRoute: (() => void) | undefined
let lastNavigationRevision = 0
let lastNotificationRouteRevision = 0
const notificationRoute = shallowRef<NotificationRouteNotice>()
const crashNavigation = reactive(createNotificationCrashNavigation())
const notificationCrash = computed(() => crashNavigation.request)
const notificationCrashStatus = computed(() => crashNavigation.status)

function applyNotificationRouteNotice(payload: unknown) {
  if (!isNotificationRouteNotice(payload) || payload.revision < lastNotificationRouteRevision) return
  if (payload.revision === lastNotificationRouteRevision &&
    !acceptsNotificationRouteUpdate(notificationRoute.value, payload)) return
  if (payload.revision > lastNotificationRouteRevision) {
    activateNewCrashRoute(crashNavigation)
  }
  lastNotificationRouteRevision = payload.revision
  notificationRoute.value = payload
}

function syncVisibility() {
  const visible = nativeVisible && !document.hidden
  windowActive.value = visible
  if (!visible) contextRestart.value = undefined
  dashboard.setActive(visible)
}

onMounted(() => {
  mounted = true
  document.addEventListener('visibilitychange', syncVisibility)
  syncVisibility()
  // Return the retained native state as well as registering for subsequent
  // changes. This makes a cold-start route resilient to listener setup order.
  void invoke<unknown>('notification_route_frontend_ready').then(applyNotificationRouteNotice).catch(() => {})
  void listen<boolean>('roost://window-visible', ({ payload }) => {
    nativeVisible = payload
    syncVisibility()
  }).then((stop) => {
    if (mounted) unlistenVisibility = stop
    else stop()
  }).catch(() => {
    // Document visibility remains available in a browser.
  })
  void listen<unknown>('roost://navigate-project', ({ payload }) => {
    if (!isNativeNavigation(payload)) return
    if (payload.revision > lastNavigationRevision) {
      lastNavigationRevision = payload.revision
      navigate(payload.project_id)
    }
    void emit('roost://navigation-applied', { revision: payload.revision }).catch(() => {})
  }).then((stop) => {
    if (mounted) unlistenNavigation = stop
    else stop()
    if (mounted) void emit('roost://navigation-ready').catch(() => {})
  }).catch(() => {
    // Native tray navigation is unavailable outside the desktop host.
  })
  void listen<unknown>('roost://notification-route', ({ payload }) => {
    applyNotificationRouteNotice(payload)
  }).then((stop) => {
    if (mounted) {
      unlistenNotificationRoute = stop
      void invoke<unknown>('notification_route_frontend_ready').then(applyNotificationRouteNotice).catch(() => {})
    } else stop()
  }).catch(() => {
    // Notification click-through is available only in the native desktop host.
  })
})

onUnmounted(() => {
  mounted = false
  document.removeEventListener('visibilitychange', syncVisibility)
  unlistenVisibility?.()
  unlistenNavigation?.()
  unlistenNotificationRoute?.()
  dashboard.setActive(false)
})

function navigate(id: string | null, removed?: string) {
  if (removed && dashboard.selectedId !== removed) return
  contextRestart.value = undefined
  dashboard.selectProject(id)
  void nextTick(() => heading.value?.focus())
}

function dismissNotificationRoute(revision: number) {
  dismissCrashRoute(crashNavigation, revision)
  if (notificationRoute.value?.revision === revision) notificationRoute.value = undefined
  void invoke('notification_route_dismiss', { revision }).catch(() => {})
}

function retryNotificationRoute(revision: number) {
  void invoke<unknown>('notification_route_retry', { revision }).then((payload) => {
    if (payload) {
      applyNotificationRouteNotice(payload)
    } else if (notificationRoute.value?.revision === revision) {
      // Ask the native coordinator to republish its current revision; don't
      // replace the visible route based on a stale retry response.
      void invoke<unknown>('notification_route_frontend_ready').then(applyNotificationRouteNotice).catch(() => {})
    }
  }).catch(() => {})
}

function openRouteProject(projectId: string) {
  const current = notificationRoute.value
  if (current?.status !== 'resolved' || current.result.display.project_name === null) return
  dismissNotificationRoute(current.revision)
  navigate(projectId)
}

function openRouteCrash(projectId: string, reportId: string, source: 'workers' | 'scheduler') {
  const current = notificationRoute.value
  if (current?.status !== 'resolved' || current.result.display.project_name === null || current.result.event.crash_id !== reportId) return
  const request = beginCrashReportRequest(crashNavigation, projectId, reportId, source, current.revision)
  navigate(projectId)
  const fault = dashboard.fault
  if (fault) updateNotificationCrashStatus(request.requestId,
    fault === 'unsupported' || fault === 'incompatible' ? 'unsupported' : 'offline')
}

function updateNotificationCrashStatus(requestId: number, status: 'available' | 'unavailable' | 'unsupported' | 'offline') {
  const request = crashNavigation.request
  if (!request) return
  const completion = completeCrashReportRequest(crashNavigation, requestId, status, notificationRoute.value?.revision, dashboard.selectedId)
  if (!completion.accepted) return
  // Consume the exact report request once its read completes. Keeping it in
  // App state would replay it when Diagnostics or the project remounts.
  if (completion.dismissRoute) {
    notificationRoute.value = undefined
    void invoke('notification_route_dismiss', { revision: request.routeRevision }).catch(() => {})
  }
}

watch(() => dashboard.selectedId, (selectedId) => {
  selectedCrashProjectChanged(crashNavigation, selectedId)
})

watch(() => dashboard.fault, (fault) => {
  const request = crashNavigation.request
  if (!fault || !request) return
  updateNotificationCrashStatus(request.requestId,
    fault === 'unsupported' || fault === 'incompatible' ? 'unsupported' : 'offline')
})

watch([() => dashboard.snapshot, snapshotFresh], ([current, fresh]) => {
  const request = crashNavigation.request
  if (!request || !fresh || dashboard.selectedId !== request.projectId || !current) return
  reconcileCrashProjectRegistration(crashNavigation, current.directory, current.selected?.id ?? null)
})

type NativeNavigation = { project_id: string | null; revision: number }
function isNativeNavigation(value: unknown): value is NativeNavigation {
  if (!value || typeof value !== 'object') return false
  const candidate = value as Record<string, unknown>
  return Number.isSafeInteger(candidate.revision) && (candidate.revision as number) > 0 &&
    (candidate.project_id === null || (typeof candidate.project_id === 'string' &&
      /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(candidate.project_id)))
}

function navigateGroup(id: string | null, removed?: string) {
  if (removed && dashboard.selectedGroupId !== removed) return
  contextRestart.value = undefined
  dashboard.selectGroup(id)
  void nextTick(() => heading.value?.focus())
}

function resolveContextTarget(element: Element): ContextTarget | null {
  const row = element.closest<HTMLElement>('[data-context-project], [data-context-group]')
  if (row?.dataset.contextProject) return { project: row.dataset.contextProject }
  if (row?.dataset.contextGroup) return { group: row.dataset.contextGroup }
  return null
}

function openContext(target: unknown, restart: boolean) {
  const selected = target as ContextTarget | null
  if (!selected || (restart && actionsLocked.value)) return
  const alreadyOpen = 'project' in selected
    ? !dashboard.groupsOpen && dashboard.selectedId === selected.project
    : dashboard.groupsOpen && dashboard.selectedGroupId === selected.group
  if ('project' in selected) navigate(selected.project)
  else navigateGroup(selected.group)
  if (restart) {
    if (alreadyOpen) dashboard.invalidate()
    contextRestart.value = selected
  }
}

function selectPage(page: number) {
  if (!dashboard.busy && !problem.value && !dashboard.verifying) dashboard.selectPage(page - 1)
}
</script>

<template>
  <CuiContextMenu :resolve-target="resolveContextTarget">
    <template #menu="{ target }">
      <CuiDropdownItem @select="openContext(target, false)">Open {{ target && 'group' in (target as ContextTarget) ? 'group' : 'project' }}</CuiDropdownItem>
      <CuiDropdownItem :disabled="actionsLocked" @select="openContext(target, true)">{{ target && 'group' in (target as ContextTarget) ? 'Restart group…' : 'Restart project workers' }}</CuiDropdownItem>
    </template>
  <div class="shell antialiased">
    <CuiSidebar label="Roost sidebar" collapse-below="never">
      <CuiSidebarHeader title="Roost">
        <template #icon><img :src="icon" alt="" width="25" height="25"></template>
      </CuiSidebarHeader>
      <CuiSidebarContent>
        <CuiList>
          <CuiListItem title="Dashboard" :aria-current="!dashboard.groupsOpen && dashboard.selectedId === null ? 'page' : undefined" @click="navigate(null)" />
        </CuiList>
        <template v-if="snapshot?.groups">
          <CuiList aria-label="Groups">
            <CuiListItem title="Groups" :aria-current="dashboard.groupsOpen && !dashboard.selectedGroupId ? 'page' : undefined" @click="navigateGroup(null)" />
            <CuiListItem v-for="group in snapshot.groups.entries" :key="group.id" :title="group.name"
              :data-context-group="group.id"
              :aria-current="dashboard.selectedGroupId === group.id ? 'page' : undefined" @click="navigateGroup(group.id)" />
          </CuiList>
        </template>
        <template v-if="snapshot?.directory.length">
          <p class="nav-label" id="project-nav">Projects</p>
          <CuiList aria-labelledby="project-nav">
            <CuiListItem
              v-for="project in snapshot.directory"
              :key="project.id"
              :title="project.name"
              :data-context-project="project.id"
              :aria-current="dashboard.selectedId === project.id ? 'page' : undefined"
              @click="navigate(project.id)"
            />
          </CuiList>
        </template>
      </CuiSidebarContent>
      <CuiSidebarFooter>
        <p class="sidebar-status" role="status">
          <CuiStatusDot :tone="dashboard.verifying ? 'info' : problem ? 'neutral' : 'success'" />
          {{ status }}
        </p>
      </CuiSidebarFooter>
    </CuiSidebar>

    <main>
      <header class="page-header">
        <div class="min-w-0" :data-context-project="activeProject?.id" :data-context-group="activeGroup?.group.id">
          <h1 ref="heading" tabindex="-1">{{ selectedTitle }}</h1>
          <p v-if="activeProject" class="subtitle truncate" :title="activeProject.path">{{ activeProject.path }}</p>
          <p v-else-if="snapshot && !dashboard.selectedId && !dashboard.groupsOpen" class="subtitle">{{ snapshot.total }} {{ snapshot.total === 1 ? 'project' : 'projects' }}</p>
          <p v-if="receivedTime" class="freshness" :class="{ stale: dashboard.stale }">
            {{ dashboard.stale ? 'Stale snapshot from' : 'Last updated at' }} {{ receivedTime }}
          </p>
        </div>
        <div class="operation-actions">
        <ActionMenu v-if="activeGroup" :label="`Actions for ${activeGroup.group.name}`" :disabled="actionsLocked">
          <CuiDropdownItem @select="openContext({ group: activeGroup.group.id }, true)">Restart group…</CuiDropdownItem>
        </ActionMenu>
        <CuiButton v-if="snapshot && !dashboard.selectedId && !dashboard.groupsOpen && snapshot.total" size="sm" variant="solid"
          :disabled="actionsLocked" @click="addProject">Add project</CuiButton>
        <CuiTooltip v-if="snapshot && !problem && !dashboard.verifying" text="Read current state from the daemon" placement="bottom">
          <CuiButton size="sm" color="surface-dark" :disabled="dashboard.busy" focusable-when-disabled @click="dashboard.invalidate()">
            Refresh
          </CuiButton>
        </CuiTooltip>
        </div>
      </header>

      <CuiAlert v-if="problem" class="view-notice" :title="problem.title" color="warning" entrance="none" live="polite">
        <p>{{ problem.description }}</p>
        <p v-if="snapshot">Showing the last successful project snapshot.</p>
        <template #actions>
          <CuiButton size="sm" variant="solid" :disabled="dashboard.busy" focusable-when-disabled @click="dashboard.invalidate()">
            Retry connection
          </CuiButton>
        </template>
      </CuiAlert>
      <div v-else-if="dashboard.verifying" class="view-notice subtitle" role="status">
        <p>Checking daemon connection</p>
        <p v-if="snapshot">Showing the previous snapshot until a new read succeeds.</p>
      </div>

      <CuiConfirmDialog
        :visible="!!confirmation" :variant="confirmation?.action.kind === 'remove' || confirmation?.action.kind === 'group_delete' ? 'danger' : 'warning'"
        :title="confirmation?.label" :message="confirmation && `${confirmation.target}. ${confirmation.message}`"
        :confirm-text="confirmation?.label" initial-focus=".cui-modal-footer button" :return-focus="confirmationOrigin ? () => confirmationOrigin ?? null : undefined"
        :loading="dashboard.stale || dashboard.verifying || !!dashboard.fault"
        @confirm="operations.confirm()" @update:visible="!$event && operations.cancel()"
      />
      <CuiAlert v-if="notice?.error || replay" class="view-notice" :title="notice?.title ?? (replay && `${replay.label} — ${replay.target}`)"
        color="warning" entrance="none" live="polite">
        {{ notice?.text ?? 'Checking the earlier request…' }}
        <ul v-if="notice?.outcomes?.length" class="group-outcomes">
          <li v-for="outcome in notice.outcomes" :key="outcome.name"><strong>{{ outcome.name }}</strong> · {{ outcome.text }}</li>
        </ul>
        <template v-if="replay" #actions>
          <CuiButton size="sm" :disabled="operationBusy || dashboard.stale || dashboard.verifying || !!dashboard.fault"
            @click="operations.reconcile()">Check receipt</CuiButton>
          <CuiButton size="sm" color="surface-dark" :disabled="operationBusy" @click="operations.reconcile(true)">
            Return to current status
          </CuiButton>
        </template>
      </CuiAlert>
      <Teleport to="body">
        <div v-if="toastNotice" class="operation-toast">
          <CuiToast :key="toastKey" :title="toastNotice.title"
            :color="toastNotice.informational ? 'info' : 'success'" :auto-dismiss="toastNotice.outcomes?.length ? 12_000 : 6_000"
            live="polite" dismissible @dismiss="notice = undefined">
            <p>{{ toastNotice.text }}</p>
            <ul v-if="toastNotice.outcomes?.length" class="group-outcomes toast-outcomes" tabindex="0" aria-label="Group results">
              <li v-for="outcome in toastNotice.outcomes" :key="outcome.name"><strong>{{ outcome.name }}</strong> · {{ outcome.text }}</li>
            </ul>
          </CuiToast>
        </div>
      </Teleport>

      <template v-if="dashboard.groupsOpen">
        <GroupControls v-if="snapshot?.groups && (!dashboard.selectedGroupId || activeGroup)"
          :key="dashboard.selectedGroupId ?? 'group-index'" :directory="snapshot.groups" :panel="activeGroup"
          :projects="snapshot.directory" :locked="actionsLocked" :operations="operations"
          :context-restart="!actionsLocked && !dashboard.busy && !!contextRestart && 'group' in contextRestart && contextRestart.group === activeGroup?.group.id"
          @context-handled="contextRestart = undefined"
          @project="navigate" @group="navigateGroup" @page="selectPage" @restart-group="(id) => openContext({ group: id }, true)" />
        <p v-else-if="dashboard.busy" class="subtitle" role="status">Reading group status…</p>
        <CuiEmptyState v-else-if="!problem && !dashboard.verifying" title="Group unavailable"
          description="Choose another group from the sidebar." size="sm" />
      </template>

      <section v-else-if="dashboard.selectedId" class="project-detail" aria-label="Project status">
        <ProjectControls v-if="activeProject && snapshot?.selected?.id === activeProject.id && snapshot.detail"
          :key="activeProject.id" :project="activeProject" :detail="snapshot.detail" :locked="actionsLocked" :operations="operations" :window-active="windowActive"
          :snapshot-fresh="snapshotFresh"
          :diagnostic-connection="dashboard.fault === 'incompatible' ? 'incompatible' : snapshotFresh ? 'ready' : 'disconnected'"
          :notification-crash="notificationCrash?.projectId === activeProject.id ? notificationCrash : undefined"
          :context-restart="!actionsLocked && !dashboard.busy && !!contextRestart && 'project' in contextRestart && contextRestart.project === activeProject.id"
          @context-handled="contextRestart = undefined" @crash-report-status="updateNotificationCrashStatus" />
        <ProjectSummary v-else-if="activeProject" :project="activeProject" />
        <p v-else-if="!activeProject && dashboard.busy" class="subtitle" role="status">Reading project status…</p>
        <CuiEmptyState
          v-else-if="!activeProject && !problem && !dashboard.verifying" size="sm" title-as="h2"
          title="Project no longer registered" description="Choose another project from the sidebar."
        />
      </section>

      <section v-else-if="snapshot?.total" aria-label="Registered projects">
        <CuiTable class="dashboard-table" size="sm" hoverable fixed-layout min-width="28rem">
          <caption class="sr-only">Registered projects and their latest observed processes</caption>
          <CuiTableHead>
            <CuiTableRow>
              <CuiTableCell width="35%" scope="col">Project</CuiTableCell>
              <CuiTableCell width="22%" scope="col">Worker intent</CuiTableCell>
              <CuiTableCell width="18%" scope="col">Workers <small>running / desired</small></CuiTableCell>
              <CuiTableCell width="18%" scope="col">Scheduler <small>running / desired</small></CuiTableCell>
              <CuiTableCell width="7%" scope="col"><span class="sr-only">Actions</span></CuiTableCell>
            </CuiTableRow>
          </CuiTableHead>
          <CuiTableBody>
            <CuiTableRow v-for="project in snapshot.projects" :key="project.id" :data-context-project="project.id">
              <CuiTableCell header scope="row">
                <CuiButton class="project-link" size="sm" variant="ghost" @click="navigate(project.id)">{{ project.name }}</CuiButton>
                <span class="path truncate" :title="project.path">{{ project.path }}</span>
              </CuiTableCell>
              <CuiTableCell>{{ project.desired_state === 'running' ? 'Running requested' : 'Stopped requested' }}
                <small v-if="project.desired_state === 'running' && project.observed.state === 'available' && project.observed.summary.workers.desired === 0">
                  No instances requested
                </small>
              </CuiTableCell>
              <template v-if="project.observed.state === 'available'">
                <CuiTableCell v-for="service in services" :key="service">
                  {{ project.observed.summary[service].running }} / {{ project.observed.summary[service].desired }}
                  <span v-if="discrepancy(project.observed.summary[service])" class="attention">
                    {{ discrepancy(project.observed.summary[service]) }}
                  </span>
                </CuiTableCell>
              </template>
              <CuiTableCell v-else :colspan="2" class="subtitle capitalize">{{ project.observed.state }}</CuiTableCell>
              <CuiTableCell class="row-actions">
                <ActionMenu :label="`Actions for ${project.name}`" :disabled="actionsLocked">
                  <CuiDropdownItem @select="openContext({ project: project.id }, false)">Open project</CuiDropdownItem>
                  <CuiDropdownItem @select="openContext({ project: project.id }, true)">Restart project workers</CuiDropdownItem>
                </ActionMenu>
              </CuiTableCell>
            </CuiTableRow>
          </CuiTableBody>
        </CuiTable>
        <CuiPagination v-if="snapshot.pages > 1" class="pager" size="sm" hide-per-page hide-info
          :current-page="snapshot.page + 1" :total-pages="snapshot.pages" @update:current-page="selectPage"
        />
      </section>
      <CuiEmptyState v-else-if="snapshot && !problem && !dashboard.verifying" size="sm" title-as="h2"
        title="No projects yet" description="Register a local Laravel project to see it here."
      >
        <template #actions>
          <CuiButton size="sm" variant="solid" :disabled="actionsLocked" @click="addProject">Add project</CuiButton>
        </template>
      </CuiEmptyState>
    </main>
  </div>
  <ProjectOnboarding v-if="onboardingOrigin" :origin="onboardingOrigin"
    :supported="!!snapshot?.can_add_project" :connected="!dashboard.fault" :active="windowActive"
    :daemon-pid="snapshot?.daemon.pid"
    @close="onboardingOrigin = undefined" @open="openOnboarded" @refresh="dashboard.invalidate()" @unresolved="reportUnresolved" />
  <NotificationEventRoute v-if="notificationRoute" :route="notificationRoute" :crash-report-status="notificationCrashStatus"
    @dismiss="dismissNotificationRoute(notificationRoute.revision)"
    @retry="retryNotificationRoute" @open-project="openRouteProject" @open-crash-report="openRouteCrash" />
  </CuiContextMenu>
</template>
