<script setup lang="ts">
import {
  CuiButton, CuiCheckbox, CuiContextMenu, CuiDropdownItem, CuiInput, CuiModal, CuiModalBody, CuiModalFooter, CuiModalHeader, CuiSelect,
  CuiTable, CuiTableBody, CuiTableCell, CuiTableHead, CuiTableRow,
} from '@itguy614/clean-ui'
import { computed, ref, watch } from 'vue'
import type { ProjectRow } from './dashboard'
import type { ProjectDetail, Slot, WorkerProfile, WorkerSettings, useProjectOperations } from './projectOperations'
import ActionMenu from './ActionMenu.vue'

const props = defineProps<{
  project: ProjectRow
  detail: ProjectDetail
  locked: boolean
  operations: ReturnType<typeof useProjectOperations>
}>()
const supports = (method: string) => props.detail.capabilities.includes(method)
const editable = computed(() => props.detail.config_owner === 'local')
const phase = computed(() => props.detail.worker_phase)
const slots = computed(() => props.detail.workers)
const blocked = computed(() => slots.value?.some((slot) => slot.recovery_blocked) ||
  props.project.observed.state === 'available' && props.project.observed.summary.workers.unresolved > 0)
const liveEditSupported = computed(() => supports('worker.profile.edit'))
const canEdit = computed(() => liveEditSupported.value || supports('worker.profile.update') &&
  props.project.desired_state === 'stopped' && (!phase.value || phase.value === 'stopped') && !blocked.value &&
  !!slots.value && slots.value.every((slot) => slot.state === 'stopped' || slot.state === 'failed'))
const stoppedCleanup = computed(() => phase.value === 'stopped' &&
  slots.value?.some((slot) => slot.state === 'stopping'))
const scaleStatusSupported = computed(() => supports('worker.project.status'))
const canScale = computed(() => scaleStatusSupported.value && !!phase.value && !!slots.value && !blocked.value && !stoppedCleanup.value &&
  !['recovering', 'recovery_failed', 'replacing'].includes(phase.value))

type EditDraft = Omit<WorkerSettings, 'queues' | 'sleep_seconds' | 'tries' | 'timeout_seconds' | 'graceful_stop_seconds'> & {
  queues: string
  sleep_seconds: string
  tries: string
  timeout_seconds: string
  graceful_stop_seconds: string
}
type ScaleEffect = 'live' | 'saved'
type Draft = { profile: WorkerProfile } & (
  { kind: 'scale'; count: string; effect: ScaleEffect; effectChanged: boolean } | { kind: 'edit'; settings: EditDraft }
)
const draft = ref<Draft>()
const origin = ref<HTMLElement>()
const latest = computed(() => props.detail.profiles?.find((profile) => profile.id === draft.value?.profile.id))
const stale = computed(() => !!draft.value && latest.value?.revision !== draft.value.profile.revision)
const canRestart = computed(() => liveEditSupported.value && !!draft.value && hasRestartableSlots(draft.value.profile))

function scaleEffect(profile: WorkerProfile): ScaleEffect {
  return profile.enabled && phase.value === 'active' ? 'live' : 'saved'
}

const draftEffect = computed(() => {
  if (draft.value?.kind !== 'scale' || !scaleStatusSupported.value) return null
  if (phase.value === 'active' || phase.value === 'stopped' || phase.value === 'dormant') return scaleEffect(draft.value.profile)
  return null
})
watch(draftEffect, (effect) => {
  if (effect && draft.value?.kind === 'scale' && effect !== draft.value.effect) draft.value.effectChanged = true
})

const numericFields = [
  { key: 'sleep_seconds', label: 'Sleep seconds', min: 0, max: 4294967295 },
  { key: 'tries', label: 'Job attempts', min: 0, max: 4294967295 },
  { key: 'timeout_seconds', label: 'Worker timeout seconds', min: 0, max: 4294967295 },
  { key: 'graceful_stop_seconds', label: 'Graceful stop seconds', min: 1, max: 60 },
] as const

const crashPolicies = [
  { value: 'never', label: 'Never' },
  { value: 'on_failure', label: 'On failure' },
  { value: 'always', label: 'Always' },
]
const codePolicies = [
  { value: 'never', label: 'Never' },
  { value: 'on_change', label: 'On change' },
]

function integer(text: string, min: number, max: number) {
  return /^\d+$/.test(text) && Number(text) >= min && Number(text) <= max
}

const table = ref<HTMLElement>()
function actionOrigin(profile: WorkerProfile) {
  return table.value?.querySelector<HTMLElement>(`[data-worker-profile="${profile.id}"] .row-actions button[aria-haspopup="menu"]`) ?? undefined
}

function startDraft(profile: WorkerProfile, kind: Draft['kind'], button?: HTMLElement) {
  origin.value = button
  draft.value = kind === 'scale'
    ? { kind, profile, count: String(profile.desired_instances), effect: scaleEffect(profile), effectChanged: false }
    : { kind, profile, settings: {
      name: profile.name, connection: profile.connection, queues: profile.queues.join(', '),
      sleep_seconds: String(profile.sleep_seconds), tries: String(profile.tries),
      timeout_seconds: String(profile.timeout_seconds), graceful_stop_seconds: String(profile.graceful_stop_seconds),
      crash_restart: profile.crash_restart, code_restart: profile.code_restart,
      enabled: profile.enabled, notifications: profile.notifications,
    } }
}

const ready = computed(() => {
  const value = draft.value
  if (!value || stale.value || props.locked || !editable.value) return false
  if (value.kind === 'scale') {
    return canScale.value && !value.effectChanged && scaleEffect(value.profile) === value.effect &&
      integer(value.count, 0, 16) && Number(value.count) !== value.profile.desired_instances
  }
  const s = value.settings
  return canEdit.value && !!s.name.trim() && !!s.connection.trim() &&
    numericFields.every(({ key, min, max }) => integer(s[key], min, max))
})

function submit(restart = false) {
  const value = draft.value
  if (!value || !ready.value || (restart && (value.kind !== 'edit' || !canRestart.value))) return
  const { id: profile_id, revision, name } = value.profile
  const target = { id: props.project.id, profile_id, revision }
  if (value.kind === 'scale') {
    props.operations.act({ ...target, kind: 'scale_profile', instances: Number(value.count) },
      `Scale worker profile “${name}”`, props.project)
  } else {
    const s = value.settings
    const settings = {
      ...s, name: s.name.trim(), connection: s.connection.trim(),
      queues: s.queues.split(',').map((queue) => queue.trim()).filter(Boolean),
      sleep_seconds: Number(s.sleep_seconds), tries: Number(s.tries), timeout_seconds: Number(s.timeout_seconds),
      graceful_stop_seconds: Number(s.graceful_stop_seconds),
    }
    const action = liveEditSupported.value
      ? { ...target, kind: 'edit_profile' as const, settings, restart }
      : { ...target, kind: 'update_profile' as const, settings }
    const label = restart ? settings.enabled ? 'Save and restart workers' : 'Save and stop workers' : 'Edit worker profile'
    props.operations.act(action, `${label} “${name}”`, props.project)
  }
  draft.value = undefined
}

const phaseLabel = computed(() => {
  switch (phase.value) {
    case 'active': return 'Worker supervision is active.'
    case 'dormant': return 'Workers are dormant. Saved capacity takes effect on the next Start.'
    case 'stopped': return stoppedCleanup.value
      ? 'Workers are draining. Wait for cleanup before scaling.'
      : 'Workers are stopped. Saved capacity takes effect on the next Start.'
    case 'replacing': return 'Worker restart in progress. Wait for replacement before scaling.'
    case 'recovering': return 'Worker recovery in progress. Wait for recovery before scaling.'
    case 'recovery_failed': return 'Worker recovery failed. Restore the PHP runtime and explicitly start workers, or stop workers to save capacity for the next Start.'
    default: return scaleStatusSupported.value ? 'Worker supervision observations are temporarily unavailable.' : 'Worker supervision status is unsupported by this daemon.'
  }
})

function profileSlots(profile: WorkerProfile) {
  return slots.value?.filter((slot) => slot.profile_id === profile.id) ?? []
}

type ContextTarget = { kind: 'worker'; worker: Slot } | { kind: 'profile'; profile: WorkerProfile }

function resolveContextTarget(element: Element): ContextTarget | undefined {
  const id = element.closest<HTMLElement>('[data-worker-instance]')?.dataset.workerInstance
  if (id) {
    const worker = slots.value?.find((slot) => slot.id === id)
    return worker && { kind: 'worker', worker }
  }
  const profileId = element.closest<HTMLElement>('[data-worker-profile]')?.dataset.workerProfile
  const profile = props.detail.profiles?.find((profile) => profile.id === profileId)
  return profile && { kind: 'profile', profile }
}

function hasRestartableSlots(profile: WorkerProfile) {
  const matching = profileSlots(profile)
  return phase.value === 'active' && !blocked.value &&
    matching.some((slot) => slot.desired_state === 'running') &&
    !matching.some((slot) => slot.state === 'starting' || slot.state === 'stopping')
}

function canRestartProfile(profile: WorkerProfile) {
  return !props.locked && supports('worker.profile.restart') && profile.enabled && profile.desired_instances > 0 &&
    props.detail.profiles?.find(({ id }) => id === profile.id)?.revision === profile.revision &&
    hasRestartableSlots(profile)
}

function restartProfile(profile: WorkerProfile) {
  if (!canRestartProfile(profile)) return
  props.operations.act({ kind: 'restart_profile', id: props.project.id, profile_id: profile.id, revision: profile.revision },
    'Restart profile', { ...props.project, path: `${props.project.path} · ${profile.name}` },
    'Gracefully restart the workers in this profile?')
}

function canRestartContext(target: unknown) {
  const item = target as ContextTarget | undefined
  return item?.kind === 'profile' ? canRestartProfile(item.profile) : canRestartWorker(item?.worker)
}

function restartContext(target: unknown) {
  const item = target as ContextTarget | undefined
  if (item?.kind === 'profile') restartProfile(item.profile)
  else restartWorker(item?.worker)
}

function canRestartWorker(target: Slot | undefined): target is Slot & { generation: number; slot: number } {
  if (props.locked || !supports('process.restart') || phase.value !== 'active' ||
    target?.generation === undefined || target.slot === undefined) return false
  const current = slots.value?.find((slot) => slot.id === target.id)
  const profile = props.detail.profiles?.find((profile) => profile.id === target.profile_id)
  return !!profile?.enabled && target.slot < profile.desired_instances && current?.generation === target.generation &&
    current.state === 'running' && current.desired_state === 'running' && !current.recovery_blocked
}

function restartWorker(target: Slot | undefined) {
  if (!canRestartWorker(target)) return
  const profile = props.detail.profiles?.find((profile) => profile.id === target.profile_id)
  const name = `${profile?.name} · Worker ${target.slot + 1}`
  props.operations.act({ kind: 'restart_worker', id: props.project.id, instance_id: target.id, generation: target.generation },
    'Restart worker', { ...props.project, path: `${props.project.path} · ${name}` },
    'Gracefully restart this worker?')
}

function observed(profile: WorkerProfile) {
  if (!slots.value) return 'Unavailable'
  const matches = profileSlots(profile)
  const running = matches.filter((slot) => slot.state === 'running' && !slot.recovery_blocked).length
  const draining = matches.filter((slot) => slot.state === 'stopping' && !slot.recovery_blocked).length
  const extra = [
    matches.some((slot) => slot.recovery_blocked) && 'Recovery blocked',
    draining > 0 && `${draining} draining`,
    matches.some((slot) => !slot.recovery_blocked && slot.state === 'failed') && 'Failed',
    matches.some((slot) => slot.state === 'starting') && 'Starting',
    matches.some((slot) => slot.state === 'backoff') && 'Backoff',
  ].filter(Boolean)
  return [`${running} running`, ...extra].join(' · ')
}
</script>

<template>
  <section class="worker-profiles" aria-label="Worker profiles">
    <div class="status-row">
      <h2>Worker profiles</h2>
      <slot />
    </div>
    <p class="subtitle" :class="{ attention: phase === 'recovery_failed' }">{{ phaseLabel }}</p>
    <p v-if="editable && supports('worker.profile.scale') && !scaleStatusSupported" class="subtitle">Update Roost’s daemon to enable desktop scaling.</p>
    <p v-if="blocked" class="attention">Scaling is blocked pending process cleanup.</p>
    <p v-if="!editable" class="subtitle">Profiles are read-only because this project uses portable configuration.</p>
    <p v-else-if="supports('worker.profile.update') && !canEdit" class="subtitle">Update the daemon to edit profiles while workers are running.</p>
    <div v-if="detail.profiles?.length" ref="table">
    <CuiContextMenu :resolve-target="resolveContextTarget">
      <template #menu="{ target }">
        <CuiDropdownItem :disabled="!canRestartContext(target)"
          :description="(target as ContextTarget)?.kind === 'profile' && !supports('worker.profile.restart') ? 'Restart Roost’s daemon with the updated build.' : undefined"
          @select="restartContext(target)">{{ (target as ContextTarget)?.kind === 'profile' ? 'Restart profile…' : 'Restart worker…' }}</CuiDropdownItem>
      </template>
    <CuiTable class="dashboard-table profile-table" size="sm" hoverable fixed-layout>
      <caption class="sr-only">Saved worker capacity and observed worker processes</caption>
      <CuiTableHead><CuiTableRow>
        <CuiTableCell width="40%" scope="col">Profile</CuiTableCell>
        <CuiTableCell width="17%" scope="col">Saved capacity</CuiTableCell>
        <CuiTableCell width="34%" scope="col">Observed workers</CuiTableCell>
        <CuiTableCell width="9%" scope="col"><span class="sr-only">Actions</span></CuiTableCell>
      </CuiTableRow></CuiTableHead>
      <CuiTableBody>
        <CuiTableRow v-for="profile in detail.profiles" :key="profile.id" :data-worker-profile="profile.id" tabindex="0">
          <CuiTableCell header scope="row">
            {{ profile.name }}
            <small>{{ profile.connection }} · {{ profile.queues.length ? profile.queues.join(', ') : 'Connection default queue' }}</small>
            <small v-if="!editable">Read-only</small>
          </CuiTableCell>
          <CuiTableCell>{{ profile.desired_instances }}
            <small v-if="!profile.enabled">Disabled</small>
            <small v-else-if="profile.desired_instances === 0">Scaled to zero</small>
          </CuiTableCell>
          <CuiTableCell>
            {{ observed(profile) }}
            <details v-if="supports('process.restart') && profileSlots(profile).some((slot) => slot.slot !== undefined)" class="worker-instances">
              <summary>Instances</summary>
              <ul>
                <li v-for="slot in profileSlots(profile)" :key="slot.id" :data-worker-instance="slot.id" tabindex="0">
                  <span>Worker {{ (slot.slot ?? 0) + 1 }} · {{ slot.recovery_blocked ? 'Recovery blocked' : slot.state }}</span>
                  <ActionMenu :label="`Actions for ${profile.name} worker ${(slot.slot ?? 0) + 1}`" :disabled="locked">
                    <CuiDropdownItem :disabled="!canRestartWorker(slot)" @select="restartWorker(slot)">Restart worker…</CuiDropdownItem>
                  </ActionMenu>
                </li>
              </ul>
            </details>
          </CuiTableCell>
          <CuiTableCell class="row-actions">
            <ActionMenu :label="`Actions for ${profile.name}`" :disabled="locked">
              <CuiDropdownItem v-if="editable && (liveEditSupported || supports('worker.profile.update'))" :disabled="!canEdit"
                @select="startDraft(profile, 'edit', actionOrigin(profile))">Edit profile…</CuiDropdownItem>
              <CuiDropdownItem v-if="editable && supports('worker.profile.scale')" :disabled="!canScale"
                @select="startDraft(profile, 'scale', actionOrigin(profile))">Scale profile…</CuiDropdownItem>
              <CuiDropdownItem :disabled="!canRestartProfile(profile)"
                :description="!supports('worker.profile.restart') ? 'Restart Roost’s daemon with the updated build.' : undefined"
                @select="restartProfile(profile)">Restart profile…</CuiDropdownItem>
            </ActionMenu>
          </CuiTableCell>
        </CuiTableRow>
      </CuiTableBody>
    </CuiTable>
    </CuiContextMenu>
    </div>
    <p v-else-if="detail.profiles" class="subtitle">No worker profiles yet.</p>
    <p v-else class="subtitle">Worker profiles are unavailable.</p>

    <CuiModal :visible="!!draft" size="md" initial-focus="input" :return-focus="() => origin ?? null"
      :aria-label="draft?.kind === 'scale' ? 'Scale worker profile' : 'Edit worker profile'"
      @update:visible="!$event && (draft = undefined)">
      <form v-if="draft" class="profile-dialog" @submit.prevent="submit()">
        <CuiModalHeader :title="draft.kind === 'scale' ? 'Scale worker profile' : 'Edit worker profile'" @close="draft = undefined" />
        <CuiModalBody>
          <p class="subtitle">{{ draft.profile.name }} · {{ project.path }}</p>
          <p v-if="stale" role="status" class="attention">This profile changed. Close this dialog and reopen it to review the latest settings.</p>
          <template v-if="draft.kind === 'scale'">
            <p v-if="draft.effectChanged && !stale" role="status" class="attention">The effect of scaling changed. Close this dialog and reopen it to review the current worker state.</p>
            <p class="subtitle" v-if="!draft.profile.enabled">Capacity will be saved for when this profile is enabled and started.</p>
            <p class="subtitle" v-else-if="phase === 'active'">The daemon will add or drain only the slots needed for this count.</p>
            <p class="subtitle" v-else>{{ phaseLabel }}</p>
            <label class="profile-scale-field">Instances (0–16)
              <CuiInput v-model="draft.count" size="sm" inputmode="numeric" :disabled="locked" />
            </label>
            <p v-if="canScale && integer(draft.count, 0, 16) && Number(draft.count) === 0" class="attention">
              {{ scaleEffect(draft.profile) === 'live' ? 'Zero drains this profile.' : 'Zero saves no worker slots for the next launch.' }}
              Project and scheduler intent stay unchanged.
            </p>
          </template>
          <template v-else>
            <p v-if="liveEditSupported" class="subtitle">Save Changes keeps current processes running. Updated settings apply to future launches.</p>
            <div class="profile-form">
              <label>Profile name<CuiInput v-model="draft.settings.name" size="sm" :disabled="locked" required /></label>
              <label>Queue connection<CuiInput v-model="draft.settings.connection" size="sm" :disabled="locked" required /></label>
              <label class="profile-queues">Queues in priority order<CuiInput v-model="draft.settings.queues" size="sm" :disabled="locked" placeholder="Use connection default" /></label>
              <label v-for="{ key, label } in numericFields" :key="key">{{ label }}
                <CuiInput v-model="draft.settings[key]" size="sm" inputmode="numeric" :disabled="locked" />
              </label>
              <label>Crash restart
                <CuiSelect :model-value="draft.settings.crash_restart" :options="crashPolicies" size="sm" aria-label="Crash restart" :disabled="locked"
                  @update:model-value="($event === 'never' || $event === 'on_failure' || $event === 'always') && (draft.settings.crash_restart = $event)" />
              </label>
              <label>Code restart
                <CuiSelect :model-value="draft.settings.code_restart" :options="codePolicies" size="sm" aria-label="Code restart" :disabled="locked"
                  @update:model-value="($event === 'never' || $event === 'on_change') && (draft.settings.code_restart = $event)" />
              </label>
              <CuiCheckbox v-model="draft.settings.enabled" label="Enabled" size="sm" :disabled="locked" />
              <CuiCheckbox v-model="draft.settings.notifications" label="Crash notifications" size="sm" :disabled="locked" />
            </div>
          </template>
        </CuiModalBody>
        <CuiModalFooter>
          <div class="operation-actions">
            <CuiButton size="sm" @click="draft = undefined">Cancel</CuiButton>
            <CuiButton :variant="canRestart && draft.kind === 'edit' ? 'outline' : 'solid'" size="sm" type="submit" :disabled="!ready">{{ draft.kind === 'scale' ? 'Apply scale' : 'Save Changes' }}</CuiButton>
            <CuiButton v-if="draft.kind === 'edit' && canRestart" variant="solid" size="sm" :disabled="!ready"
              @click="submit(true)">{{ draft.settings.enabled ? 'Save and Restart Workers' : 'Save and Stop Workers' }}</CuiButton>
          </div>
        </CuiModalFooter>
      </form>
    </CuiModal>
  </section>
</template>
