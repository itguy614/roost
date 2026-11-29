<script setup lang="ts">
import { CuiButton, CuiInput, CuiModal, CuiModalBody, CuiModalFooter, CuiModalHeader, CuiSelect } from '@itguy614/clean-ui'
import { computed, ref } from 'vue'
import type { ProjectRow } from './dashboard'
import type { ProjectDetail, useProjectOperations } from './projectOperations'

const props = defineProps<{
  project: ProjectRow
  detail: ProjectDetail
  locked: boolean
  canCreate: boolean
  origin: HTMLElement
  operations: ReturnType<typeof useProjectOperations>
}>()
const emit = defineEmits<{ close: [] }>()

const profileName = ref('')
const connection = ref('')
const queues = ref('')
const instances = ref('1')
const count = computed(() => Number(instances.value))
const manualConnection = -1
const selectedConnection = ref<string | number | null>(manualConnection)
const connections = computed(() => props.detail.connections?.connections.map(({ name }) => ({ label: name, value: name })) ?? [])
const connectionChoices = computed(() => [...connections.value, { value: manualConnection, label: 'Enter a connection name' }])
const useManualConnection = computed(() => !connections.value.some(({ value }) => value === selectedConnection.value))
const chosenConnection = computed(() => useManualConnection.value
  ? connection.value.trim()
  : connections.value.find((option) => option.value === selectedConnection.value)?.value ?? '')
const profileValid = computed(() => profileName.value.trim() && chosenConnection.value &&
  Number.isInteger(count.value) && count.value >= 1 && count.value <= 16)

const discovered = ref<Awaited<ReturnType<typeof props.operations.discover>>>()
const discoveryFailed = ref(false)
async function discoverQueues() {
  const value = await props.operations.discover(props.project, false)
  discovered.value = value
  discoveryFailed.value = !value
  if (!connection.value.trim() && selectedConnection.value === manualConnection && value?.connections.default &&
      value.connections.connections.some(({ name }) => name === value.connections.default)) {
    selectedConnection.value = value.connections.default
  }
}

function createProfile() {
  if (!profileValid.value || props.locked || !props.canCreate) return
  props.operations.act({
    kind: 'create_profile', id: props.project.id, name: profileName.value.trim(), connection: chosenConnection.value,
    queues: queues.value.split(',').map((queue) => queue.trim()).filter(Boolean), instances: count.value,
  }, 'Create worker profile', props.project)
  emit('close')
}
</script>

<template>
  <CuiModal visible size="md" aria-label="New worker profile" initial-focus="input"
    :return-focus="() => origin" @update:visible="!$event && emit('close')">
    <form class="profile-dialog" @submit.prevent="createProfile">
      <CuiModalHeader title="New worker profile" @close="emit('close')" />
      <CuiModalBody>
        <div class="profile-form">
          <label>Profile name<CuiInput v-model="profileName" size="sm" :disabled="locked" required /></label>
          <label>Instances<CuiInput v-model="instances" size="sm" :disabled="locked" inputmode="numeric" /></label>
          <label v-if="connections.length" class="profile-queues">Queue connection
            <CuiSelect :model-value="selectedConnection" :options="connectionChoices" size="sm" :disabled="locked"
              aria-label="Queue connection" @update:model-value="selectedConnection = Array.isArray($event) ? null : $event" />
          </label>
          <label v-if="useManualConnection" class="profile-queues">Connection name
            <CuiInput v-model="connection" size="sm" :disabled="locked" required />
          </label>
          <label class="profile-queues">Queues in priority order<CuiInput v-model="queues" size="sm"
            :disabled="locked" placeholder="Use connection default" /></label>
        </div>
        <CuiButton v-if="detail.capabilities.includes('queue.discover')" class="profile-discovery" type="button" size="sm"
          variant="ghost" :disabled="locked" @click="discoverQueues">Discover queue connections</CuiButton>
        <p v-if="discoveryFailed" class="attention" role="status">Queue discovery failed. Enter a connection name to continue.</p>
        <p v-if="discovered && detail.connections && discovered.connections.observed_at === detail.connections.observed_at && discovered.suggestions" class="subtitle">
          Queue suggestions (incomplete): {{ discovered.suggestions.suggestions.map(({ name }) => name).join(', ') || 'None found' }}.
        </p>
        <p v-if="!canCreate" class="attention" role="status">Profile creation is unavailable for this project.</p>
      </CuiModalBody>
      <CuiModalFooter>
        <div class="operation-actions">
          <CuiButton type="button" size="sm" @click="emit('close')">Cancel</CuiButton>
          <CuiButton type="submit" size="sm" variant="solid" :disabled="locked || !canCreate || !profileValid">Create profile</CuiButton>
        </div>
      </CuiModalFooter>
    </form>
  </CuiModal>
</template>
