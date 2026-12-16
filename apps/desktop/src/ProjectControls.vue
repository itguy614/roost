<script setup lang="ts">
import { CuiButton, CuiDropdownItem, CuiStatusDot, CuiTab, CuiTabs, CuiToggle } from '@itguy614/clean-ui'
import { computed, defineAsyncComponent, ref, watch } from 'vue'
import type { ProjectRow } from './dashboard'
import ActionMenu from './ActionMenu.vue'
import WorkerProfiles from './WorkerProfiles.vue'
import CreateWorkerProfile from './CreateWorkerProfile.vue'
import ProjectConfiguration from './ProjectConfiguration.vue'
import type { ProjectDetail, useProjectOperations } from './projectOperations'

const ProjectDiagnostics = defineAsyncComponent(() => import('./diagnostics/ProjectDiagnostics.vue'))
const PortableConfiguration = defineAsyncComponent(() => import('./PortableConfiguration.vue'))

const props = defineProps<{
  project: ProjectRow
  detail: ProjectDetail
  locked: boolean
  contextRestart?: boolean
  windowActive?: boolean
  snapshotFresh?: boolean
  diagnosticConnection?: import('./diagnostics/reads').DiagnosticConnection
  notificationCrash?: { reportId: string; source: 'workers' | 'scheduler'; requestId: number }
  operations: ReturnType<typeof useProjectOperations>
}>()
const emit = defineEmits<{ contextHandled: []; crashReportStatus: [requestId: number, status: 'available' | 'unavailable' | 'unsupported' | 'offline'] }>()
const tab = ref(props.notificationCrash ? 'diagnostics' : 'overview')
const portableAttachment = ref(false)
const settingsActive = computed(() => tab.value === 'settings' && props.windowActive !== false)
const createOrigin = ref<HTMLElement>()
watch(() => props.notificationCrash?.requestId, (requestId) => {
  if (requestId !== undefined) tab.value = 'diagnostics'
})
const slots = computed(() => props.detail.workers)
const blocked = computed(() => props.project.observed.state === 'available' &&
  props.project.observed.summary.workers.unresolved > 0 || slots.value?.some((slot) => slot.recovery_blocked))
const schedulerBlocked = computed(() => props.project.observed.state === 'available' &&
  props.project.observed.summary.scheduler.unresolved > 0 || props.detail.scheduler?.process?.recovery_blocked)
const active = computed(() => slots.value?.some((slot) => !['stopped', 'failed'].includes(slot.state)))
const workerIntent = computed(() => props.project.desired_state === 'running' || !!active.value)
const schedulerSlot = computed(() => props.detail.scheduler?.process)
const schedulerIntent = computed(() => props.detail.scheduler?.desired_state === 'running' ||
  !!schedulerSlot.value && !['stopped', 'failed'].includes(schedulerSlot.value.state))
const transitioning = (slot: { state: string } | null | undefined) => slot?.state === 'starting' || slot?.state === 'stopping'
const canResume = computed(() => props.detail.worker_phase === 'dormant' || props.detail.worker_phase === 'recovery_failed')
const workerLaunchBlocked = computed(() => blocked.value || slots.value === null || slots.value.some(transitioning) ||
  !props.detail.profiles?.some((profile) => profile.enabled && profile.desired_instances > 0))
const schedulerLaunchBlocked = computed(() => schedulerBlocked.value || transitioning(schedulerSlot.value) || !props.detail.scheduler?.enabled)
const supports = (method: string) => props.detail.capabilities.includes(method)
const canLaunch = computed(() => supports('provider.resolvePhp'))
const canRestartWorkers = computed(() => workerIntent.value && !canResume.value && canLaunch.value && supports('project.restart'))
const canStartWorkers = computed(() => (!workerIntent.value || canResume.value) && canLaunch.value && supports('project.start'))
const workerCounts = computed(() => props.project.observed.state === 'available' ? props.project.observed.summary.workers : null)
const workerActivity = computed(() => {
  const labels = { starting: 'starting', stopping: 'draining', backoff: 'waiting to retry', failed: 'failed' } as const
  return (Object.entries(labels) as [keyof typeof labels, string][]).flatMap(([state, label]) => {
    const count = slots.value?.filter((slot) => slot.state === state && !slot.recovery_blocked).length ?? 0
    return count ? [`${count} ${label}`] : []
  }).join(' · ')
})
const schedulerStatus = computed(() => {
  if (!props.detail.scheduler) return 'Unavailable'
  if (schedulerBlocked.value) return 'Cleanup pending'
  if (schedulerSlot.value) {
    return { backoff: 'Waiting to retry', starting: 'Starting', stopping: 'Stopping',
      running: 'Running', failed: 'Failed', stopped: 'Stopped' }[schedulerSlot.value.state]
  }
  return props.detail.scheduler.configured ? 'No observed process' : 'Not configured'
})
const schedulerCanStop = computed(() => schedulerIntent.value && supports('scheduler.stop'))
const schedulerCanRestart = computed(() => schedulerIntent.value && canLaunch.value && supports('scheduler.restart'))
function launchWorkers(restart: boolean, system: boolean, origin?: HTMLElement) {
  const allowed = restart ? canRestartWorkers.value : canStartWorkers.value
  if (props.locked || !allowed || workerLaunchBlocked.value) return
  void props.operations.launch(restart ? 'restart_workers' : 'start_workers', props.project,
    restart ? 'Restart workers' : 'Start workers', system, origin)
}
watch(() => props.contextRestart, (requested) => {
  if (!requested) return
  emit('contextHandled')
  if (canRestartWorkers.value && !workerLaunchBlocked.value) {
    void props.operations.launch('restart_workers', props.project, 'Restart workers', false)
  } else {
    props.operations.reportUnavailable('Restart workers', props.project.path, 'Restart is unavailable for the current worker configuration or process state.')
  }
}, { immediate: true })
const editable = computed(() => props.detail.config_owner === 'local')
const canCreateProfile = computed(() => editable.value && supports('worker.profile.create') && props.detail.profiles !== null)
const schedulerRequested = computed(() => props.detail.scheduler?.desired_state === 'running')
const canConfigureScheduler = computed(() => !props.detail.scheduler?.configured && editable.value && supports('scheduler.configure'))
const canStartScheduler = computed(() => canLaunch.value && supports('scheduler.start') && !schedulerIntent.value &&
  !schedulerBlocked.value && (props.detail.scheduler?.enabled || canConfigureScheduler.value))

function startScheduler(system = false) {
  if (!canStartScheduler.value || props.locked) return
  void props.operations.launch('start_scheduler', props.project, 'Start scheduler', system, undefined, canConfigureScheduler.value)
}
</script>

<template>
  <CuiTabs v-model="tab" transition="none" class="project-tabs" aria-label="Project detail">
    <CuiTab value="overview" label="Overview">
      <div class="project-overview">
        <section aria-label="Worker capacity" class="worker-capacity">
          <div class="status-row">
            <div>
              <h2>Workers</h2>
              <p v-if="workerCounts" class="capacity-value">
                <strong>{{ workerCounts.running }}</strong><span>running / {{ workerCounts.desired }} desired</span>
              </p>
              <p v-else class="capacity-value unavailable"><strong>Unavailable</strong></p>
              <p class="subtitle">{{ project.desired_state === 'running' ? 'Running requested' : 'Stopped requested' }}<span v-if="workerActivity"> · {{ workerActivity }}</span></p>
            </div>
            <div class="operation-actions">
              <CuiButton v-if="canStartWorkers" size="sm" variant="solid"
                :disabled="locked || !!workerLaunchBlocked" @click="launchWorkers(false, false, $event.currentTarget as HTMLElement)">Start workers</CuiButton>
              <CuiButton v-else-if="workerIntent && supports('project.stop')" size="sm" variant="solid" :disabled="locked"
                @click="operations.act({ kind: 'stop_workers', id: project.id }, 'Stop workers', project)">Stop workers</CuiButton>
              <ActionMenu v-if="canStartWorkers || workerIntent" label="Worker actions" :disabled="locked">
                <CuiDropdownItem v-if="canRestartWorkers" :disabled="!!workerLaunchBlocked" @select="launchWorkers(true, false)">Restart workers</CuiDropdownItem>
                <CuiDropdownItem v-if="canStartWorkers" :disabled="!!workerLaunchBlocked" @select="launchWorkers(false, true)">Start with System PHP</CuiDropdownItem>
                <CuiDropdownItem v-if="canRestartWorkers" :disabled="!!workerLaunchBlocked" @select="launchWorkers(true, true)">Restart with System PHP</CuiDropdownItem>
                <CuiDropdownItem v-if="canStartWorkers && workerIntent && supports('project.stop')"
                  @select="operations.act({ kind: 'stop_workers', id: project.id }, 'Stop workers', project)">Stop workers</CuiDropdownItem>
              </ActionMenu>
            </div>
          </div>
          <p v-if="blocked" class="attention">Worker launch is blocked pending process cleanup.</p>
          <p v-if="detail.worker_phase === 'recovery_failed'" class="attention">Worker recovery failed. Restore PHP and start workers, or clear the running request in Worker actions.</p>
          <p v-else-if="detail.worker_phase === 'dormant'" class="subtitle">Dormant · Start workers to apply saved capacity.</p>
          <p v-else-if="detail.profiles && !detail.profiles.some((p) => p.enabled && p.desired_instances > 0)" class="subtitle">Set an enabled profile’s capacity in Workers.</p>
        </section>

        <section class="status-row" aria-label="Scheduler status">
          <div>
            <h2>Scheduler</h2>
            <p class="service-state"><CuiStatusDot :tone="schedulerBlocked ? 'warning' : schedulerSlot?.state === 'running' ? 'success' : 'neutral'" />
              {{ schedulerStatus }}
              <span v-if="detail.scheduler?.configured" class="secondary">· {{ schedulerRequested ? 'Running requested' : 'Stopped requested' }}</span>
            </p>
            <p v-if="schedulerBlocked" class="attention">Scheduler launch is blocked pending process cleanup.</p>
            <p v-else-if="canStartScheduler && canConfigureScheduler" class="subtitle">Starting saves the default configuration.</p>
          </div>
          <div v-if="detail.scheduler" class="operation-actions">
            <CuiButton v-if="schedulerCanStop" size="sm" :disabled="locked"
              @click="operations.act({ kind: 'stop_scheduler', id: project.id }, 'Stop scheduler', project)">Stop scheduler</CuiButton>
            <CuiButton v-else-if="canStartScheduler" size="sm" :disabled="locked" @click="startScheduler()">Start scheduler</CuiButton>
            <ActionMenu v-if="schedulerCanRestart || canStartScheduler && !schedulerRequested" label="Scheduler actions" :disabled="locked">
              <CuiDropdownItem v-if="schedulerCanRestart" :disabled="!!schedulerLaunchBlocked"
                @select="operations.launch('restart_scheduler', project, 'Restart scheduler', false)">Restart scheduler</CuiDropdownItem>
              <CuiDropdownItem v-if="schedulerCanRestart" :disabled="!!schedulerLaunchBlocked"
                @select="operations.launch('restart_scheduler', project, 'Restart scheduler', true)">Restart with System PHP</CuiDropdownItem>
              <CuiDropdownItem v-if="canStartScheduler && !schedulerRequested"
                @select="startScheduler(true)">Start with System PHP</CuiDropdownItem>
            </ActionMenu>
          </div>
        </section>

        <section v-if="detail.watch" class="status-row" aria-label="Watch status">
          <div>
            <h2>File watching</h2>
            <p class="capitalize">{{ detail.watch.state }}<span v-if="detail.watch.pending"> · Change batch pending</span></p>
            <ul v-if="detail.watch.shared?.length" class="profile-list">
              <li v-for="watch in detail.watch.shared" :key="watch.group_id + watch.path">{{ watch.path }} · {{ watch.state }}</li>
            </ul>
          </div>
        </section>
      </div>
    </CuiTab>

    <CuiTab value="workers" label="Workers">
      <section class="project-controls">
        <WorkerProfiles :project="project" :detail="detail" :locked="locked" :operations="operations">
          <CuiButton v-if="canCreateProfile" size="sm" variant="solid" :disabled="locked"
            @click="createOrigin = $event.currentTarget as HTMLElement">New profile…</CuiButton>
        </WorkerProfiles>
        <CreateWorkerProfile v-if="createOrigin" :project="project" :detail="detail" :locked="locked"
          :can-create="canCreateProfile" :operations="operations" :origin="createOrigin" @close="createOrigin = undefined" />
      </section>
    </CuiTab>

    <CuiTab value="diagnostics" label="Diagnostics">
      <ProjectDiagnostics v-if="tab === 'diagnostics'" :project="project.id" :detail="detail" :active="windowActive !== false"
        :connection="diagnosticConnection" :notification-crash="notificationCrash"
        @crash-report-status="(requestId, status) => emit('crashReportStatus', requestId, status)" />
    </CuiTab>

    <CuiTab value="settings" label="Settings">
      <div class="project-controls">
        <PortableConfiguration v-if="tab === 'settings'" :project="project" :detail="detail" :active="settingsActive"
          :fresh="snapshotFresh" :locked="locked" :operations="operations" @attachment-known="portableAttachment = $event" />
        <ProjectConfiguration :project="project" :detail="detail" :active="settingsActive"
          :portable-attachment="portableAttachment && settingsActive" :fresh="snapshotFresh" :locked="locked" :operations="operations" />
        <section v-if="detail.scheduler" class="status-row">
          <h2>Scheduler configuration</h2>
          <p class="secondary">{{ detail.scheduler.configured ? detail.scheduler.enabled ? 'Enabled' : 'Disabled' : 'Defaults saved on first start' }}</p>
        </section>
        <section v-if="detail.watch">
          <h2>Watching</h2>
          <CuiToggle label="Watch project files" :model-value="detail.watch_enabled"
            :disabled="locked || !editable || !supports(detail.watch_enabled ? 'watch.disable' : 'watch.enable')"
            @update:model-value="operations.act({ kind: 'watch', id: project.id, revision: detail.revision, enabled: $event }, 'Change watcher setting', project)" />
        </section>

        <section>
          <h2>Project settings</h2>
          <CuiToggle label="Daemon autostart" :model-value="detail.autostart"
            description="Restore saved running intent when the Roost daemon starts."
            :disabled="locked || !(editable || portableAttachment) || !supports('project.setAutostart')"
            @update:model-value="operations.act({ kind: 'set_autostart', id: project.id, revision: detail.revision, enabled: $event }, 'Change autostart', project)" />
          <div v-if="supports('project.remove')" class="operation-actions project-settings-actions">
            <CuiButton size="sm" color="error" :disabled="locked || !!blocked || !!schedulerBlocked || workerIntent || schedulerIntent"
              @click="operations.act({ kind: 'remove', id: project.id, revision: detail.revision }, 'Remove project', project, 'Remove this registration and its saved Roost settings? Laravel files stay on disk.', $event.currentTarget as HTMLElement)">
              Remove project
            </CuiButton>
          </div>
        </section>
      </div>
    </CuiTab>
  </CuiTabs>
</template>
