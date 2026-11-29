<script setup lang="ts">
import { CuiButton, CuiCheckbox, CuiInput, CuiSelect, CuiTab, CuiTabs, CuiToggle } from '@itguy614/clean-ui'
import { computed, ref, watch } from 'vue'
import type { ProjectRow } from './dashboard'
import ProjectSummary from './ProjectSummary.vue'
import WorkerProfiles from './WorkerProfiles.vue'
import type { ProjectDetail, useProjectOperations } from './projectOperations'

const props = defineProps<{
  project: ProjectRow
  detail: ProjectDetail
  locked: boolean
  contextRestart?: boolean
  operations: ReturnType<typeof useProjectOperations>
}>()
const emit = defineEmits<{ contextHandled: [] }>()
const system = ref(false)
const tab = ref('overview')
const profileName = ref('')
const connection = ref('')
const queues = ref('')
const instances = ref('1')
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
watch(() => props.contextRestart, (requested) => {
  if (!requested) return
  emit('contextHandled')
  if (canRestartWorkers.value && !workerLaunchBlocked.value) {
    void props.operations.launch('restart_workers', props.project, 'Restart workers', system.value)
  } else {
    props.operations.reportUnavailable('Restart workers', props.project.path, 'Restart is unavailable for the current worker configuration or process state.')
  }
}, { immediate: true })
const editable = computed(() => props.detail.config_owner === 'local')
const schedulerRequested = computed(() => props.detail.scheduler?.desired_state === 'running')
const canConfigureScheduler = computed(() => !props.detail.scheduler?.configured && editable.value && supports('scheduler.configure'))
const canToggleScheduler = computed(() => schedulerRequested.value ? supports('scheduler.stop') :
  canLaunch.value && supports('scheduler.start') && !schedulerIntent.value &&
    !schedulerBlocked.value && (props.detail.scheduler?.enabled || canConfigureScheduler.value))

function setSchedulerRunning(running: boolean) {
  if (!canToggleScheduler.value || props.locked || running === schedulerRequested.value) return
  if (running) {
    void props.operations.launch('start_scheduler', props.project, 'Start scheduler', system.value, undefined, canConfigureScheduler.value)
  } else {
    props.operations.act({ kind: 'stop_scheduler', id: props.project.id }, 'Stop scheduler', props.project)
  }
}
const count = computed(() => Number(instances.value))
const manualConnection = -1
const selectedConnection = ref<string | number | null>(null)
const connections = computed(() => props.detail.connections?.connections.map(({ name }) => ({ label: name, value: name })) ?? [])
const connectionChoices = computed(() => [...connections.value, { value: manualConnection, label: 'Enter a connection name' }])
const useManualConnection = computed(() => !connections.value.length || selectedConnection.value === manualConnection)
const chosenConnection = computed(() => useManualConnection.value
  ? connection.value.trim()
  : connections.value.find((option) => option.value === selectedConnection.value)?.value ?? '')
const profileValid = computed(() => profileName.value.trim() && chosenConnection.value &&
  Number.isInteger(count.value) && count.value >= 1 && count.value <= 16)

const discovered = ref<Awaited<ReturnType<typeof props.operations.discover>>>()
async function discoverQueues() {
  const value = await props.operations.discover(props.project, system.value)
  discovered.value = value
}

function createProfile() {
  if (!profileValid.value || props.locked) return
  props.operations.act({
    kind: 'create_profile', id: props.project.id, name: profileName.value.trim(), connection: chosenConnection.value,
    queues: queues.value.split(',').map((queue) => queue.trim()).filter(Boolean), instances: count.value,
  }, 'Create worker profile', props.project)
}
</script>

<template>
  <CuiTabs v-model="tab" transition="none" class="project-tabs" aria-label="Project detail">
    <CuiTab value="overview" label="Overview">
      <ProjectSummary :project="project" :scheduler-counts="!detail.scheduler" />
      <div class="project-controls">
        <section aria-label="Worker lifecycle">
          <div class="operation-actions">
            <CuiButton v-if="workerIntent && supports('project.stop')" size="sm" :variant="canResume ? 'ghost' : 'solid'" :disabled="locked"
              @click="operations.act({ kind: 'stop_workers', id: project.id }, 'Stop workers', project)">Stop workers</CuiButton>
            <CuiButton v-if="(!workerIntent || canResume) && canLaunch && supports('project.start')" size="sm" variant="solid"
              :disabled="locked || !!workerLaunchBlocked"
              @click="operations.launch('start_workers', project, 'Start workers', system, $event.currentTarget as HTMLElement)">Start workers</CuiButton>
            <CuiButton v-if="canRestartWorkers" size="sm" variant="ghost"
              :disabled="locked || !!workerLaunchBlocked"
              @click="operations.launch('restart_workers', project, 'Restart workers', system, $event.currentTarget as HTMLElement)">Restart workers</CuiButton>
          </div>
          <p v-if="detail.worker_phase === 'recovery_failed'" class="attention">Worker recovery failed. Restore the PHP runtime and explicitly start workers, or stop workers to clear the failed intent.</p>
          <p v-else-if="detail.worker_phase === 'dormant'" class="subtitle">Workers are dormant. Start workers to apply saved capacity.</p>
          <p v-if="blocked" class="attention">Worker launch is blocked pending process cleanup.</p>
          <p v-if="detail.profiles && !detail.profiles.some((p) => p.enabled && p.desired_instances > 0)" class="subtitle">Set a positive capacity on an enabled profile before starting workers.</p>
          <p v-if="slots === null" class="subtitle">Worker observations are unavailable.</p>
          <p v-else-if="!slots.length" class="subtitle">No observed worker slots.</p>
          <ul v-else class="slot-list" aria-label="Observed worker states">
            <li v-for="slot in slots" :key="slot.id">{{ slot.recovery_blocked ? 'Recovery blocked' : slot.state }}</li>
          </ul>
        </section>

        <section aria-label="Scheduler status">
          <h2>Scheduler</h2>
          <p v-if="detail.scheduler?.configured">
            {{ detail.scheduler.desired_state === 'running' ? 'Running requested' : 'Stopped requested' }}
            · {{ detail.scheduler.process?.state ?? 'No observed process' }}
          </p>
          <p v-else-if="detail.scheduler">Scheduler is unconfigured.</p>
          <p v-else class="subtitle">Scheduler status is unavailable.</p>
          <p v-if="detail.scheduler?.configured && !detail.scheduler.enabled" class="subtitle">The saved scheduler profile is disabled.</p>
          <p v-if="schedulerBlocked" class="attention">Scheduler launch is blocked pending process cleanup.</p>
          <div class="operation-actions">
            <CuiButton v-if="!schedulerRequested && schedulerIntent && supports('scheduler.stop')" size="sm" :disabled="locked"
              @click="operations.act({ kind: 'stop_scheduler', id: project.id }, 'Stop scheduler', project)">Stop scheduler</CuiButton>
            <CuiButton v-if="schedulerIntent && canLaunch && supports('scheduler.restart')" size="sm" :disabled="locked || !!schedulerLaunchBlocked"
              @click="operations.launch('restart_scheduler', project, 'Restart scheduler', system)">Restart scheduler</CuiButton>
          </div>
        </section>

        <section v-if="detail.watch" aria-label="Watch status">
          <h2>File watching</h2>
          <p class="capitalize">{{ detail.watch.state }}<span v-if="detail.watch.pending"> · Change batch pending</span></p>
          <ul v-if="detail.watch.shared?.length" class="profile-list">
            <li v-for="watch in detail.watch.shared" :key="watch.group_id + watch.path">{{ watch.path }} · {{ watch.state }}</li>
          </ul>
        </section>

        <section>
          <h2>PHP runtime</h2>
          <p>Configured provider: {{ detail.provider === 'herd' ? 'Laravel Herd' : 'System PHP' }}</p>
          <CuiCheckbox v-if="canLaunch" v-model="system" size="sm" :disabled="locked" label="Use System PHP for this launch" />
        </section>
      </div>
    </CuiTab>

    <CuiTab value="workers" label="Workers">
      <section class="project-controls">
        <WorkerProfiles :project="project" :detail="detail" :locked="locked" :operations="operations" />
        <section v-if="detail.profiles">
          <h2>Queue discovery and new profiles</h2>
          <CuiButton v-if="supports('queue.discover')" size="sm" :disabled="locked" @click="discoverQueues">
            Discover queue connections
          </CuiButton>
          <div v-if="detail.connections" class="discovery-result">
            <p>Laravel connections: {{ detail.connections.connections.map((item) => item.name).join(', ') || 'None returned' }}.</p>
            <p v-if="detail.connections.default">Default connection: {{ detail.connections.default }}.</p>
            <p v-if="discovered?.suggestions && discovered.connections.observed_at === detail.connections.observed_at">
              Queue-name suggestions are incomplete: {{ discovered.suggestions.suggestions.map((item) => item.name).join(', ') || 'None found' }}.
            </p>
          </div>
          <form v-if="editable && supports('worker.profile.create')" class="profile-form" @submit.prevent="createProfile">
            <label>Profile name<CuiInput v-model="profileName" size="sm" :disabled="locked" required /></label>
            <div class="connection-field">
              <label v-if="connections.length">Queue connection
                <CuiSelect :model-value="selectedConnection" :options="connectionChoices" size="sm" :disabled="locked"
                  aria-label="Queue connection" placeholder="Choose a connection"
                  @update:model-value="selectedConnection = Array.isArray($event) ? null : $event" />
              </label>
              <label v-if="useManualConnection">Connection name
                <CuiInput v-model="connection" size="sm" :disabled="locked" required />
              </label>
            </div>
            <label>Queues in priority order<CuiInput v-model="queues" size="sm" :disabled="locked" placeholder="critical, default" /></label>
            <label>Instances<CuiInput v-model="instances" size="sm" :disabled="locked" inputmode="numeric" /></label>
            <CuiButton type="submit" size="sm" :disabled="locked || !profileValid">Create profile</CuiButton>
          </form>
        </section>
      </section>
    </CuiTab>

    <CuiTab value="settings" label="Settings">
      <div class="project-controls">
        <section v-if="detail.scheduler">
          <h2>Scheduler</h2>
          <CuiToggle label="Run scheduler" :model-value="schedulerRequested" :disabled="locked || !canToggleScheduler"
            @update:model-value="setSchedulerRunning" />
          <p class="subtitle" v-if="!detail.scheduler.configured && canConfigureScheduler">Turning this on saves the default scheduler settings and requests a start.</p>
        </section>
        <section v-if="detail.watch">
          <h2>Watching</h2>
          <CuiToggle label="Watch project files" :model-value="detail.watch_enabled"
            :disabled="locked || !editable || !supports(detail.watch_enabled ? 'watch.disable' : 'watch.enable')"
            @update:model-value="operations.act({ kind: 'watch', id: project.id, revision: detail.revision, enabled: $event }, 'Change watcher setting', project)" />
        </section>

        <section>
          <h2>Project settings</h2>
          <p v-if="!editable">Configuration is owned by a portable file.</p>
          <CuiToggle label="Daemon autostart" :model-value="detail.autostart"
            description="Restore saved running intent when the Roost daemon starts."
            :disabled="locked || !editable || !supports('project.setAutostart')"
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
