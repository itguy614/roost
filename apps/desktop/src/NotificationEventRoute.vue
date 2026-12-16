<script setup lang="ts">
import { CuiAlert, CuiButton, CuiModal, CuiModalBody, CuiModalFooter, CuiModalHeader } from '@itguy614/clean-ui'
import { computed } from 'vue'
import type { NotificationRouteNotice } from './notificationRoutes'

const props = defineProps<{ route: NotificationRouteNotice }>()
const emit = defineEmits<{
  dismiss: []
  retry: [revision: number]
  openProject: [projectId: string]
}>()

const isResolved = computed(() => props.route.status === 'resolved')
const event = computed(() => props.route.status === 'resolved' ? props.route.result.event : undefined)
const display = computed(() => props.route.status === 'resolved' ? props.route.result.display : undefined)
const title = computed(() => {
  if (props.route.status === 'resolved') {
    switch (props.route.result.event.kind) {
      case 'process_crash': return 'Worker process crashed'
      case 'permanent_recovery_failure': return 'Worker recovery stopped'
      case 'resource_threshold': return 'Resource threshold exceeded'
      default: return 'Roost event'
    }
  }
  if (props.route.status === 'incompatible') return 'Update Roost to open this event'
  if (props.route.status === 'unsupported') return 'Update Roost to open this event'
  if (props.route.status === 'lineage_changed') return 'Event history changed'
  if (props.route.status === 'unavailable') return 'Event is no longer available'
  if (props.route.status === 'invalid') return 'Invalid Roost event link'
  if (props.route.status === 'lookup_failed') return 'Could not open this event'
  if (props.route.status === 'timeout') return 'Event lookup timed out'
  if (props.route.status === 'offline') return 'Waiting for the Roost daemon'
  return 'Opening notification event'
})
const message = computed(() => {
  switch (props.route.status) {
    case 'loading': return 'Checking this event with the daemon…'
    case 'invalid': return 'This link does not match a supported Roost event route.'
    case 'offline': return 'The event remains available to retry. Reconnect the daemon, then try again.'
    case 'timeout': return 'The read-only event lookup exceeded its deadline. You can retry.'
    case 'incompatible': return 'The daemon uses an incompatible IPC version. Update Roost and its daemon, then retry.'
    case 'unsupported': return 'This daemon does not support exact event lookup. Update Roost to open this event.'
    case 'unavailable': return 'The event is not retained in the matching event history.'
    case 'lineage_changed': return 'This event belongs to a different event-history lineage than the daemon currently has.'
    case 'lookup_failed': return 'The read-only event lookup failed. You can retry.'
    case 'resolved': return ''
    default: return ''
  }
})
const observedAt = computed(() => event.value ? new Date(event.value.at * 1000).toLocaleString() : '')
const retryable = computed(() => ['offline', 'timeout', 'lookup_failed'].includes(props.route.status))
</script>

<template>
  <CuiModal :visible="true" size="md" aria-label="Notification event" initial-focus=".notification-event-close"
    @update:visible="!$event && emit('dismiss')">
    <CuiModalHeader :title="title" @close="emit('dismiss')" />
    <CuiModalBody>
      <CuiAlert v-if="!isResolved" color="warning" :title="title" :description="message" />
      <dl v-else-if="event && display" class="event-details">
        <div><dt>Project</dt><dd>{{ display.project_name ?? 'Removed project' }}</dd></div>
        <div v-if="event.process_kind === 'worker'"><dt>Profile</dt><dd>{{ display.profile_name ?? 'Removed profile' }}</dd></div>
        <div><dt>Process</dt><dd>{{ event.process_kind === 'scheduler' ? 'Scheduler' : `Worker · slot ${event.slot + 1}` }}</dd></div>
        <div><dt>Observed</dt><dd>{{ observedAt }}</dd></div>
        <div v-if="event.crash_id !== null"><dt>Crash report</dt><dd>A report reference was recorded</dd></div>
      </dl>
    </CuiModalBody>
    <CuiModalFooter>
      <CuiButton v-if="retryable" size="sm" variant="solid" @click="emit('retry', route.revision)">Retry lookup</CuiButton>
      <CuiButton v-if="route.status === 'resolved' && display?.project_name !== null" size="sm"
        @click="emit('openProject', route.result.event.project_id)">Open project</CuiButton>
      <CuiButton class="notification-event-close" size="sm" @click="emit('dismiss')">Close</CuiButton>
    </CuiModalFooter>
  </CuiModal>
</template>

<style scoped>
.event-details { display: grid; gap: 0; margin: 0; }
.event-details > div { display: grid; grid-template-columns: 7rem minmax(0, 1fr); gap: .75rem; padding: .65rem 0; border-bottom: 1px solid var(--cui-border); }
.event-details > div:last-child { border-bottom: 0; }
.event-details dt { color: var(--cui-text-secondary); }
.event-details dd { margin: 0; overflow-wrap: anywhere; }
</style>
