<script setup lang="ts">
import {
  CuiButton, CuiDropdownItem, CuiModal, CuiModalBody, CuiModalFooter, CuiModalHeader,
  CuiTable, CuiTableBody, CuiTableCell, CuiTableHead, CuiTableRow,
} from '@itguy614/clean-ui'
import { invoke } from '@tauri-apps/api/core'
import { computed, onUnmounted, ref, shallowRef, watch } from 'vue'
import ActionMenu from './ActionMenu.vue'
import type { ProjectRow } from './dashboard'
import { blockerMessage, invalidSourceMessage, reviewRows, type PortablePreview, type PortableStatus } from './portableConfig'
import type { ProjectDetail, useProjectOperations } from './projectOperations'

const props = defineProps<{
  project: ProjectRow
  detail: ProjectDetail
  active: boolean
  fresh?: boolean
  locked: boolean
  operations: ReturnType<typeof useProjectOperations>
}>()
const emit = defineEmits<{ attachmentKnown: [boolean] }>()
const supports = (method: string) => props.detail.capabilities.includes(method)
const enabled = computed(() => supports('config.get'))
const connected = computed(() => props.active && props.fresh !== false)
const status = shallowRef<PortableStatus>()
const preview = shallowRef<PortablePreview>()
const reading = ref(false)
const reviewing = ref(false)
const exporting = ref(false)
const submitting = ref(false)
const readError = ref('')
const reviewError = ref('')
const exportError = ref('')
const origin = shallowRef<HTMLElement>()
const heading = ref<HTMLElement>()
const open = ref(false)
let statusScope = 0
let reviewScope = 0
let disposed = false

const current = computed(() => connected.value && status.value?.effective.project.revision === props.detail.revision
  && status.value.effective.project.id === props.project.id ? status.value : undefined)
const attachment = computed(() => current.value?.effective.attachment)
const attached = computed(() => !!attachment.value?.source_hash && current.value?.effective.project.config_owner === 'file')
const retirementCount = computed(() => attachment.value?.workers.filter(({ retired }) => retired).length ?? 0)
const source = computed(() => current.value?.source)
const fileStatus = computed(() => {
  const value = source.value
  if (!value) return reading.value ? 'Checking file…' : 'File status unavailable'
  return {
    missing: 'No file found', invalid: 'File is invalid', unattached: 'File ready to review',
    changed: 'File changed', unchanged: 'File matches applied settings',
  }[value.state]
})
const canReview = computed(() => !props.locked && connected.value && supports('config.validate') && supports('config.apply')
  && supports('mutation.receipt') && !!source.value && ['unattached', 'changed', 'unchanged'].includes(source.value.state))
const cleanupNeeded = computed(() => props.project.desired_state === 'running' || props.detail.scheduler?.desired_state === 'running' ||
  props.project.observed.state !== 'available' || props.project.observed.summary.workers.unresolved > 0 ||
  props.project.observed.summary.scheduler.unresolved > 0 || props.detail.workers === null || props.detail.scheduler === null ||
  props.detail.workers.some((slot) => slot.recovery_blocked || !['stopped', 'failed'].includes(slot.state)) ||
  !!props.detail.scheduler.process && (props.detail.scheduler.process.recovery_blocked || !['stopped', 'failed'].includes(props.detail.scheduler.process.state)))
const observations = computed(() => {
  const reviewed = preview.value?.effective
  const { profiles, scheduler } = props.detail
  if (!connected.value || !reviewed || !profiles || !scheduler
    || !Number.isInteger(props.detail.revision)
    || (scheduler.configured ? !Number.isInteger(scheduler.revision) : scheduler.revision !== null)
    || profiles.some((profile) => !Number.isInteger(profile.revision))) return 'unavailable'
  const revisions = new Map(profiles.map((profile) => [profile.id, profile.revision]))
  return reviewed.project.revision !== props.detail.revision
    || scheduler.revision !== (reviewed.scheduler?.revision ?? null)
    || profiles.length !== reviewed.workers.length
    || reviewed.workers.some((worker) => revisions.get(worker.id) !== worker.revision)
    ? 'changed' : 'current'
})
const reviewInvalidated = ref(false)
watch(observations, (value) => {
  if (preview.value?.effective && value !== 'current') reviewInvalidated.value = true
})
const reviewNeedsRefresh = computed(() => observations.value !== 'current' || reviewInvalidated.value)
const rows = computed(() => preview.value ? reviewRows(preview.value) : [])
const previewNeedsCleanup = computed(() => !!preview.value?.review && cleanupNeeded.value
  && (preview.value.effective?.project.config_owner === 'local' || rows.value.length > 0))
const canApply = computed(() => connected.value && !props.locked && !submitting.value && !reviewing.value && !reviewNeedsRefresh.value
  && !!preview.value?.review && (preview.value.source.state !== 'unchanged' || rows.value.length > 0)
  && preview.value.blockers.length === 0 && !previewNeedsCleanup.value && supports('config.apply') && supports('mutation.receipt'))

function readFailure(error: unknown) {
  return error === 'busy' ? 'The daemon is busy. Check the file again shortly.'
    : error === 'unsupported' ? 'Update the daemon to use portable configuration here.'
    : 'Could not check the file. Verify the daemon connection and check again.'
}

async function readStatus() {
  if (disposed || !connected.value || !enabled.value || reading.value) return
  const scope = statusScope
  reading.value = true
  readError.value = ''
  try {
    const result = await invoke<PortableStatus>('read_portable_config', { id: props.project.id })
    if (scope === statusScope) status.value = result
  } catch (error) {
    if (scope === statusScope) {
      status.value = undefined
      readError.value = readFailure(error)
    }
  } finally {
    reading.value = false
    if (scope !== statusScope) void readStatus()
  }
}
watch([connected, enabled, () => props.detail.revision, () => props.project.id,
  () => props.operations.portableStatusRefresh.value?.projectId === props.project.id ? props.operations.portableStatusRefresh.value : undefined,
], () => {
  statusScope += 1
  status.value = undefined
  readError.value = ''
  void readStatus()
}, { immediate: true })
watch(attached, (value) => emit('attachmentKnown', value), { immediate: true })
watch(connected, (value) => { if (!value && !submitting.value) close() })
onUnmounted(() => {
  disposed = true
  statusScope += 1
  reviewScope += 1
  emit('attachmentKnown', false)
})

async function readReview() {
  if (!open.value || !connected.value || reviewing.value) return
  const scope = reviewScope
  reviewing.value = true
  reviewError.value = ''
  preview.value = undefined
  reviewInvalidated.value = false
  try {
    const result = await invoke<PortablePreview>('review_portable_config', { id: props.project.id })
    if (scope === reviewScope && open.value && result.effective?.project.id === props.project.id) preview.value = result
    else if (scope === reviewScope && open.value) reviewError.value = 'This review no longer matches the project. Check the file again.'
  } catch (error) {
    if (scope === reviewScope && open.value) reviewError.value = readFailure(error)
  } finally {
    reviewing.value = false
  }
}

function openReview(event: MouseEvent) {
  if (!canReview.value || reviewing.value) return
  origin.value = event.currentTarget as HTMLElement
  open.value = true
  void readReview()
}
function close() {
  open.value = false
  preview.value = undefined
  reviewScope += 1
}
function returnFocus() {
  if (!connected.value) return null
  return origin.value?.isConnected && !origin.value.matches(':disabled') ? origin.value : heading.value ?? null
}

async function apply() {
  const review = preview.value?.review
  if (!canApply.value || !review) return
  submitting.value = true
  // Close the reviewed snapshot before recovery controls outside the modal can receive focus.
  close()
  await props.operations.act({ kind: 'apply_portable', id: props.project.id, review }, 'Apply portable settings', props.project)
  submitting.value = false
}

function detach() {
  if (props.locked || !current.value || !attached.value || cleanupNeeded.value || !supports('config.detach') || !supports('mutation.receipt')) return
  void props.operations.act({
    kind: 'detach_portable', id: props.project.id, configuration_hash: current.value.effective.configuration_hash,
  }, 'Detach portable file', props.project,
  'Keep the effective settings as local settings? The file stays on disk and retired services stay disabled.',
  heading.value)
}

async function exportFile() {
  if (props.locked || exporting.value || !connected.value || !supports('config.export')) return
  exporting.value = true
  exportError.value = ''
  try {
    if (await invoke<boolean>('export_portable_config', { id: props.project.id })) {
      props.operations.reportSuccess('Export portable settings', props.project.path, 'Portable settings exported.')
    }
  } catch (error) {
    exportError.value = error === 'destination_source' ? 'Choose a destination separate from the project’s .roost.json.'
      : error === 'destination_exists' ? 'Choose a new filename. Roost preserves existing files.'
      : error === 'unrepresentable' ? 'The current settings cannot be exported in the v1 file format.'
      : 'Export failed. Check the daemon connection or choose a writable destination.'
  } finally {
    exporting.value = false
  }
}
</script>

<template>
  <section class="portable-settings" aria-label="Portable configuration">
    <h2 ref="heading" tabindex="-1">Portable configuration</h2>
    <p v-if="!enabled" class="secondary">Update the daemon to review portable project settings here.</p>
    <template v-else>
      <div class="preference-row"><span>Source</span><p><code>.roost.json</code></p></div>
      <div class="preference-row"><span>Status</span>
        <div>
          <p :class="{ attention: source?.state === 'changed' || source?.state === 'invalid' }" role="status">{{ fileStatus }}</p>
          <p v-if="attached && source?.state !== 'unchanged'" class="secondary">Last applied settings remain active.</p>
          <p v-else-if="source?.state === 'missing'" class="secondary">Place a file in the registered root or export portable settings.</p>
          <p v-else-if="source?.state === 'unattached'" class="secondary">Review the file to attach it to this project.</p>
          <p v-if="source?.state === 'invalid'" class="secondary">{{ invalidSourceMessage(source) }}</p>
        </div>
      </div>
      <p v-if="readError || exportError" class="attention" role="alert">{{ readError || exportError }}</p>
      <div class="operation-actions portable-actions">
        <CuiButton v-if="canReview || !!source && ['unattached', 'changed', 'unchanged'].includes(source.state)"
          size="sm" :variant="source?.state === 'unchanged' ? 'outline' : 'solid'" :disabled="!canReview || reviewing || exporting"
          @click="openReview">{{ source?.state === 'unattached' ? 'Review and attach…' : source?.state === 'changed' ? 'Review file changes…' : 'Review file…' }}</CuiButton>
        <CuiButton v-else size="sm" :disabled="locked || reading" @click="readStatus">Check file</CuiButton>
        <ActionMenu label="More actions" show-label :disabled="locked || exporting || !connected">
          <CuiDropdownItem v-if="canReview" :disabled="reading" @select="readStatus">Check file again</CuiDropdownItem>
          <CuiDropdownItem v-if="supports('config.export')" @select="exportFile">Export portable settings…</CuiDropdownItem>
          <CuiDropdownItem v-if="attached && supports('config.detach') && supports('mutation.receipt')"
            :disabled="cleanupNeeded" @select="detach">Detach portable file…</CuiDropdownItem>
        </ActionMenu>
      </div>
      <p v-if="attached && cleanupNeeded" class="secondary">Stop workers and the scheduler and wait for cleanup to detach.</p>
      <p v-if="source && (!supports('config.validate') || !supports('config.apply') || !supports('mutation.receipt'))" class="secondary">Update the daemon to review and apply portable settings.</p>
      <details v-if="retirementCount || attachment?.scheduler_retired" class="portable-retired">
        <summary>Retired services</summary>
        <ul>
          <li v-for="worker in current?.effective.workers.filter(({ id }) => attachment?.workers.some((binding) => binding.id === id && binding.retired))"
            :key="worker.id">{{ worker.name }} · History kept</li>
          <li v-if="attachment?.scheduler_retired">Scheduler · History kept</li>
        </ul>
      </details>
    </template>
  </section>

  <CuiModal :visible="open" size="lg" aria-label="Review portable changes" initial-focus=".portable-cancel"
    :return-focus="returnFocus" @update:visible="!$event && close()">
    <CuiModalHeader title="Review portable changes" @close="close" />
    <CuiModalBody class="portable-body">
      <p class="secondary portable-context">{{ project.name }} · <code>.roost.json</code></p>
      <p v-if="reviewing" role="status">Checking the portable file…</p>
      <p v-else-if="reviewError" class="attention" role="alert">{{ reviewError }}</p>
      <template v-else-if="preview">
        <div v-if="preview.blockers.length || previewNeedsCleanup || reviewNeedsRefresh || preview.source.state === 'invalid' || preview.source.state === 'missing'"
          class="portable-blockers" role="alert">
          <p v-if="observations === 'unavailable'">Saved worker or scheduler settings are unavailable. Close this review, refresh Project Settings, then review the file again.</p>
          <p v-else-if="observations === 'changed'">Saved settings changed. Review the file again.</p>
          <p v-else-if="reviewInvalidated">Review the file again to use the latest saved settings.</p>
          <p v-if="previewNeedsCleanup && !preview.blockers.length && !reviewNeedsRefresh">Stop workers and the scheduler in Overview, then wait for cleanup.</p>
          <p v-if="preview.source.state === 'invalid'">{{ invalidSourceMessage(preview.source) }}</p>
          <p v-if="preview.source.state === 'missing'">The file is missing. Restore it and review again.</p>
          <p v-for="reason in preview.blockers" :key="reason">{{ blockerMessage(reason) }}</p>
        </div>
        <template v-if="preview.manifest">
          <h3 v-if="rows.length">Changes to apply</h3>
          <CuiTable v-if="rows.length" class="portable-table" size="sm" fixed-layout>
            <CuiTableHead><CuiTableRow>
              <CuiTableCell width="31%" scope="col">Setting</CuiTableCell>
              <CuiTableCell scope="col">Applied now</CuiTableCell>
              <CuiTableCell scope="col">From file</CuiTableCell>
            </CuiTableRow></CuiTableHead>
            <CuiTableBody>
              <CuiTableRow v-for="row in rows" :key="row.key">
                <CuiTableCell header scope="row" align="left">{{ row.setting }}</CuiTableCell>
                <CuiTableCell><p v-for="(line, index) in row.current" :key="index">{{ line }}</p></CuiTableCell>
                <CuiTableCell><p v-for="(line, index) in row.proposed" :key="index">{{ line }}</p></CuiTableCell>
              </CuiTableRow>
            </CuiTableBody>
          </CuiTable>
          <p v-else-if="preview.source.state === 'unattached'">Attach the file and let it own the matching saved settings.</p>
          <p v-else-if="preview.source.state === 'changed'">The file changed. The review shows the same effective settings.</p>
          <p v-else>No changes to effective settings.</p>
          <details class="portable-local">
            <summary>Local settings kept</summary>
            <p class="secondary">Group placement, daemon autostart, notification preferences and alert thresholds.</p>
            <p v-if="preview.effective?.project.php_override" class="secondary">
              Saved executable override <code>{{ preview.effective.project.php_override }}</code> takes precedence over the file’s preferred provider.
            </p>
          </details>
        </template>
      </template>
    </CuiModalBody>
    <CuiModalFooter>
      <CuiButton v-if="!reviewing && (reviewError || reviewNeedsRefresh || !preview?.review)"
        size="sm" :disabled="locked || !connected || (!!preview?.effective && observations === 'unavailable')" @click="readReview">Review again</CuiButton>
      <CuiButton class="portable-cancel" size="sm" @click="close">Cancel</CuiButton>
      <CuiButton size="sm" variant="solid" :disabled="!canApply" :aria-label="`Apply to ${project.name}`" @click="apply">
        <span class="portable-apply-label">Apply to {{ project.name }}</span>
      </CuiButton>
    </CuiModalFooter>
  </CuiModal>
</template>

<style scoped>
.portable-settings { border-bottom: 1px solid var(--cui-border); padding-bottom: 12px; }
.portable-actions { margin-block: 8px 2px; flex-wrap: wrap; }
.portable-retired, .portable-local { margin-top: 8px; }
.portable-retired summary, .portable-local summary { color: var(--cui-primary); cursor: pointer; width: fit-content; }
.portable-retired ul { margin: 4px 0 0; padding-inline-start: 20px; }
.portable-body { --cui-modal-body-py: 6px; min-height: 0; overflow-wrap: anywhere; }
.portable-body .portable-context { margin: 0 0 8px; }
.portable-apply-label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-inline-size: min(43vw, 20rem); }
.portable-body h3 { font-size: .875rem; margin-block: 8px 4px; }
.portable-table :deep(:is(th, td)) { vertical-align: top; overflow-wrap: anywhere; }
.portable-table :deep(tbody th) { text-align: start; font-weight: 600; }
.portable-table :deep(tbody tr:not(:last-child) th) { border-bottom: 1px solid var(--cui-border); }
.portable-table p, .portable-blockers p, .portable-local p { margin: 0; }
.portable-table p + p, .portable-blockers p + p { margin-top: 3px; }
.portable-blockers { color: var(--cui-warning); background: var(--cui-warning-bg); border: 1px solid var(--cui-warning-border); border-radius: var(--cui-radius-md); padding: 8px; }
</style>
