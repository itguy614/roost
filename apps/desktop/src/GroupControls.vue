<script setup lang="ts">
import {
  CuiAlert, CuiButton, CuiCheckbox, CuiDropdownItem, CuiEmptyState, CuiInput, CuiPagination, CuiSelect,
  CuiTable, CuiTableBody, CuiTableCell, CuiTableHead, CuiTableRow,
} from '@itguy614/clean-ui'
import { computed, ref, watch } from 'vue'
import { discrepancy, type ProjectLink } from './dashboard'
import type { GroupDirectory, GroupOperation, GroupPanel } from './groupTypes'
import type { useProjectOperations } from './projectOperations'
import ActionMenu from './ActionMenu.vue'

const props = defineProps<{
  directory: GroupDirectory
  panel: GroupPanel | null
  projects: ProjectLink[]
  locked: boolean
  contextRestart?: boolean
  operations: ReturnType<typeof useProjectOperations>
}>()
const emit = defineEmits<{ group: [id: string]; project: [id: string]; page: [page: number]; contextHandled: []; restartGroup: [id: string] }>()
const name = ref('')
const attach = ref<string | null>(null)
const horizon = ref<string[]>([])
const supports = (method: string) => props.directory.capabilities.includes(method)
const selected = computed(() => props.panel?.group)
const eligible = computed(() => props.projects.filter((project) => project.config_owner === 'local' && project.group_id === null))
const membershipOptions = computed(() => eligible.value.map((project) => ({ label: project.path ?? project.name, value: project.id })))
const memberRows = computed(() => props.panel?.members.filter((member) => member.observed !== null) ?? [])
const members = computed(() => props.panel?.members.map((member) => member.project) ?? [])
const runningIntent = computed(() => props.panel?.members.some((member) =>
  member.workers === 'running' || member.scheduler === 'running',
))
const configurationUnknown = computed(() => props.panel?.members.some((member) => !member.launchable))
const configured = computed(() => props.panel?.members.some(({ launchable }) => launchable?.workers || launchable?.scheduler))
const needsStart = computed(() => configurationUnknown.value || props.panel?.members.some(({ launchable, workers, scheduler }) =>
  (launchable?.workers && workers === 'stopped') || (launchable?.scheduler && scheduler !== 'running'),
))
const canRestart = computed(() => runningIntent.value && (configured.value || configurationUnknown.value))
const workerMembers = computed(() => props.panel?.members
  .filter(({ launchable }) => !launchable || launchable.workers)
  .map(({ project }) => project) ?? [])
const launchTooLarge = computed(() => members.value.length > 32)
const memberLabel = (project: ProjectLink) => project.path ?? project.name
const intentLabel = (value: 'running' | 'stopped' | null) =>
  value === null ? 'Unconfigured' : value === 'running' ? 'Running requested' : 'Stopped requested'
const services = ['workers', 'scheduler'] as const

function saveName() {
  const target = selected.value
  if (props.locked || !name.value.trim()) return
  if (target) props.operations.group({ kind: 'group_rename', id: target.id, revision: target.revision, name: name.value.trim() }, 'Rename group', target.name)
  else props.operations.group({ kind: 'group_create', name: name.value.trim() }, 'Create group', name.value.trim())
  name.value = ''
}

function addMember() {
  const target = selected.value
  const project = eligible.value.find(({ id }) => id === attach.value)
  if (!target || !project || props.locked) return
  props.operations.group({ kind: 'group_membership', attach: true, id: target.id, revision: target.revision, project_id: project.id },
    'Add project to group', `${target.name} · ${memberLabel(project)}`)
  attach.value = null
}

function removeMember(project: ProjectLink, button: HTMLElement) {
  const target = selected.value
  if (!target || props.locked) return
  props.operations.group({ kind: 'group_membership', attach: false, id: target.id, revision: target.revision, project_id: project.id },
    'Remove project from group', target.name, `Remove ${memberLabel(project)} from this group? It remains registered.`, button)
}

function deleteGroup(button: HTMLElement) {
  const target = selected.value
  if (!target || props.locked) return
  props.operations.group({ kind: 'group_delete', id: target.id, revision: target.revision },
    'Delete group', target.name, 'Delete this empty group?', button)
}

function setHorizon(id: string, allow: boolean) {
  horizon.value = allow ? [...new Set([...horizon.value, id])] : horizon.value.filter((member) => member !== id)
}

function lifecycle(operation: GroupOperation, button?: HTMLElement) {
  const target = selected.value
  if (!target || !members.value.length || props.locked || (operation !== 'stop' && launchTooLarge.value)) return
  const reviewed = members.value
  const allowed = operation === 'stop' ? [] : horizon.value.filter((id) => workerMembers.value.some((member) => member.id === id))
  const labels = Object.fromEntries(reviewed.map((project) => [project.id, memberLabel(project)]))
  const label = operation === 'start' ? 'Start group' : operation === 'restart' ? 'Restart group' : 'Stop group'
  const action = operation === 'stop' ? 'Request a stop for workers and schedulers in these projects?'
    : `Request a ${operation} for configured workers and schedulers in these projects?`
  const membership = reviewed.map(memberLabel).join(', ')
  const horizonPermission = allowed.length ? ` Allow running alongside Horizon for ${allowed.map((id) => labels[id]).join(', ')}.` : ''
  horizon.value = []
  props.operations.group({
    kind: 'group_lifecycle', id: target.id, revision: target.revision, operation,
    members: reviewed.map(({ id }) => id), horizon: allowed,
  }, label, target.name, `${action} ${membership}.${horizonPermission}`, button, labels)
}

watch(() => props.contextRestart, (requested) => {
  if (!requested || !selected.value) return
  emit('contextHandled')
  if (supports('group.restart') && canRestart.value && !launchTooLarge.value) lifecycle('restart')
  else props.operations.reportUnavailable('Restart group', selected.value.name, 'Restart is unavailable for the current group membership and service state.')
}, { immediate: true })
</script>

<template>
  <section v-if="!panel" class="group-controls" aria-label="Project groups">
    <CuiTable v-if="directory.entries.length" class="dashboard-table" size="sm" hoverable>
      <CuiTableHead><CuiTableRow><CuiTableCell scope="col">Group</CuiTableCell><CuiTableCell scope="col"><span class="sr-only">Actions</span></CuiTableCell></CuiTableRow></CuiTableHead>
      <CuiTableBody>
        <CuiTableRow v-for="group in directory.entries" :key="group.id" :data-context-group="group.id">
          <CuiTableCell header scope="row">
            <CuiButton variant="ghost" size="sm" @click="emit('group', group.id)">{{ group.name }}</CuiButton>
          </CuiTableCell>
          <CuiTableCell class="row-actions">
            <ActionMenu :label="`Actions for ${group.name}`" :disabled="locked">
              <CuiDropdownItem @select="emit('group', group.id)">Open group</CuiDropdownItem>
              <CuiDropdownItem v-if="supports('group.restart')" @select="emit('restartGroup', group.id)">Restart group…</CuiDropdownItem>
            </ActionMenu>
          </CuiTableCell>
        </CuiTableRow>
      </CuiTableBody>
    </CuiTable>
    <CuiEmptyState v-else title="No groups yet" description="Create a group to manage registered projects together." size="sm" />
    <form v-if="supports('group.create')" class="group-form" @submit.prevent="saveName">
      <label>Group name<CuiInput v-model="name" size="sm" :disabled="locked" required /></label>
      <CuiButton type="submit" variant="solid" size="sm" :disabled="locked || !name.trim()">Create group</CuiButton>
    </form>
  </section>

  <section v-else class="group-controls" aria-label="Group details">
    <div v-if="members.length" class="operation-actions">
      <CuiButton v-if="supports('group.stop')" :variant="runningIntent ? 'solid' : 'ghost'" size="sm" :disabled="locked"
        @click="lifecycle('stop', $event.currentTarget as HTMLElement)">Stop group</CuiButton>
      <CuiButton v-if="supports('group.start') && needsStart" :variant="runningIntent ? 'ghost' : 'solid'" size="sm"
        :disabled="locked || launchTooLarge" @click="lifecycle('start', $event.currentTarget as HTMLElement)">Start group</CuiButton>
      <CuiButton v-if="supports('group.restart') && canRestart" size="sm" :disabled="locked || launchTooLarge"
        @click="lifecycle('restart', $event.currentTarget as HTMLElement)">Restart group</CuiButton>
    </div>
    <p v-if="launchTooLarge" class="attention">Start and restart support up to 32 projects in desktop groups.</p>
    <p v-if="members.length && configurationUnknown" class="subtitle">This daemon does not report enabled services. It will validate launch eligibility.</p>
    <p v-else-if="members.length && !configured" class="subtitle">No workers or schedulers are enabled in this group.</p>
    <details v-if="workerMembers.length && !launchTooLarge && (supports('group.start') || supports('group.restart'))" class="group-horizon">
      <summary>Horizon permissions for this launch</summary>
      <p class="subtitle">Allow running alongside Horizon only for the projects you select.</p>
      <CuiCheckbox v-for="project in workerMembers" :key="project.id" :label="memberLabel(project)"
        :model-value="horizon.includes(project.id)" size="sm" :disabled="locked"
        @update:model-value="setHorizon(project.id, $event === true)" />
    </details>
    <CuiTable v-if="members.length" class="dashboard-table group-table" size="sm" hoverable fixed-layout min-width="29rem">
      <caption class="sr-only">Group members, desired intent, and observed processes</caption>
      <CuiTableHead>
        <CuiTableRow>
          <CuiTableCell width="37%" scope="col">Project</CuiTableCell>
          <CuiTableCell width="22%" scope="col">Workers <small>running / desired</small></CuiTableCell>
          <CuiTableCell width="24%" scope="col">Scheduler <small>running / desired</small></CuiTableCell>
          <CuiTableCell width="17%" scope="col">Membership</CuiTableCell>
        </CuiTableRow>
      </CuiTableHead>
      <CuiTableBody>
        <CuiTableRow v-for="member in memberRows" :key="member.project.id" :data-context-project="member.project.id">
          <CuiTableCell header scope="row">
            <CuiButton class="project-link" size="sm" variant="ghost" @click="emit('project', member.project.id)">{{ member.project.name }}</CuiButton>
            <span class="path truncate" :title="member.project.path">{{ member.project.path }}</span>
          </CuiTableCell>
          <CuiTableCell v-for="service in services" :key="service">
            <small>{{ intentLabel(member[service]) }}</small>
            <template v-if="member.observed?.state === 'available' && member[service] !== null">
              {{ member.observed.summary[service].running }} / {{ member.observed.summary[service].desired }}
              <span v-if="discrepancy(member.observed.summary[service])" class="attention">{{ discrepancy(member.observed.summary[service]) }}</span>
            </template>
            <small v-else-if="member[service] !== null">Observation {{ member.observed?.state ?? 'unavailable' }}</small>
          </CuiTableCell>
          <CuiTableCell>
            <small v-if="member.project.config_owner === 'file'">File-owned</small>
            <CuiButton v-else-if="supports('group.removeProject')" variant="ghost" size="sm" :disabled="locked"
              :aria-label="`Remove ${memberLabel(member.project)} from ${panel.group.name}`"
              @click="removeMember(member.project, $event.currentTarget as HTMLElement)">Remove</CuiButton>
          </CuiTableCell>
        </CuiTableRow>
      </CuiTableBody>
    </CuiTable>
    <CuiPagination v-if="panel.pages > 1" class="pager" size="sm" hide-per-page hide-info
      :current-page="panel.page + 1" :total-pages="panel.pages" @update:current-page="emit('page', $event)" />
    <CuiEmptyState v-if="!members.length" title="No projects in this group" description="Add a registered project to manage it here." size="sm" />
    <form v-if="supports('group.addProject') && eligible.length" class="group-form" @submit.prevent="addMember">
      <label>Registered project
        <CuiSelect :model-value="attach" :options="membershipOptions" size="sm" aria-label="Registered project"
          placeholder="Choose a project" :disabled="locked" @update:model-value="attach = typeof $event === 'string' ? $event : null" />
      </label>
      <CuiButton type="submit" size="sm" :disabled="locked || !attach">Add to group</CuiButton>
    </form>
    <section class="group-settings">
      <h2>Shared watching</h2>
      <p class="subtitle">Edit shared-watch settings through the Roost CLI.</p>
      <p v-if="panel.group.root_path" class="path">{{ panel.group.root_path }}</p>
      <ul v-if="panel.group.shared_paths?.length">
        <li v-for="mapping in panel.group.shared_paths" :key="mapping.path">
          {{ mapping.path }} · {{ mapping.projects.map((id) => members.find((project) => project.id === id)?.name ?? id).join(', ') }}
        </li>
      </ul>
      <p v-else class="subtitle">No shared directories configured.</p>
    </section>
    <section v-if="supports('group.update') || supports('group.delete')" class="group-settings">
      <h2>Group settings</h2>
      <form v-if="supports('group.update')" class="group-form" @submit.prevent="saveName">
        <label>New group name<CuiInput v-model="name" size="sm" :disabled="locked" required /></label>
        <CuiButton type="submit" size="sm" :disabled="locked || !name.trim() || name.trim() === panel.group.name">Rename group</CuiButton>
      </form>
      <CuiButton v-if="supports('group.delete') && !members.length" variant="ghost" color="error" size="sm" :disabled="locked"
        @click="deleteGroup($event.currentTarget as HTMLElement)">Delete group</CuiButton>
    </section>
    <CuiAlert v-if="!directory.capabilities.length" color="warning" entrance="none">This daemon provides read-only group access.</CuiAlert>
  </section>
</template>
