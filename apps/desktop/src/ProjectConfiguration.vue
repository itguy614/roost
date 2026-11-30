<script setup lang="ts">
import { CuiButton, CuiCheckbox, CuiInput, CuiModal, CuiModalBody, CuiModalFooter, CuiModalHeader, CuiSelect, CuiTooltip } from '@itguy614/clean-ui'
import { computed, onUnmounted, ref, shallowRef, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import type { ProjectRow } from './dashboard'
import type { PhpConfiguration, ProjectDetail, useProjectOperations } from './projectOperations'

const props = defineProps<{
  project: ProjectRow
  detail: ProjectDetail
  active: boolean
  fresh?: boolean
  portableAttachment?: boolean
  locked: boolean
  operations: ReturnType<typeof useProjectOperations>
}>()

type PhpCheck = {
  project_revision: number
  runtime: { path: string; source: 'herd' | 'system' | 'override' }
  version: string
  info?: string
}
const providerOptions = [
  { value: 'herd', label: 'Laravel Herd' },
  { value: 'system', label: 'System PHP' },
]
const providerLabel = (provider: PhpConfiguration['provider']) => provider === 'herd' ? 'Laravel Herd' : 'System PHP'
const runtimeSource = computed(() => runtime.value?.runtime.source === 'override' ? 'Explicit executable' :
  runtime.value?.runtime.source ? providerLabel(runtime.value.runtime.source) : '')
const saved = computed(() => ({
  revision: props.detail.revision,
  name: props.project.name,
  provider: props.detail.provider,
  php_override: props.detail.php_override ?? null,
}))
const baseline = shallowRef(saved.value)
const name = ref(baseline.value.name)
const provider = ref(baseline.value.provider)
const executable = ref(baseline.value.php_override ?? '')
const useExecutable = ref(baseline.value.php_override !== null)
const php = computed<PhpConfiguration>(() => ({
  provider: provider.value,
  php_override: useExecutable.value ? executable.value : null,
}))
const phpDirty = computed(() => php.value.provider !== baseline.value.provider || php.value.php_override !== baseline.value.php_override)
const nameDirty = computed(() => name.value !== baseline.value.name)
const dirty = computed(() => nameDirty.value || phpDirty.value)
const stale = computed(() => saved.value.revision !== baseline.value.revision)
const editable = computed(() => props.detail.config_owner === 'local' && props.detail.capabilities.includes('project.update'))
const canEditPhp = computed(() => (editable.value || props.portableAttachment) && props.detail.capabilities.includes('project.update'))
const supportsCheck = computed(() => props.detail.capabilities.includes('provider.checkPhp'))
const restriction = computed(() => {
  const { workers, worker_phase, scheduler } = props.detail
  const { observed, desired_state } = props.project
  if (desired_state === 'running' || scheduler?.desired_state === 'running') {
    return 'Stop workers and the scheduler in Overview, then wait for cleanup.'
  }
  if (workers === null || !scheduler || observed.state !== 'available') {
    return 'Waiting for worker and scheduler observations before PHP settings can be changed.'
  }
  if (observed.summary.workers.unresolved || observed.summary.scheduler.unresolved ||
      worker_phase !== 'stopped' || [...workers, scheduler.process].some((slot) =>
        slot && (slot.recovery_blocked || !['stopped', 'failed'].includes(slot.state)))) {
    return 'Wait for worker and scheduler cleanup before changing saved PHP.'
  }
  return null
})
const pending = ref(false)
const checking = ref(false)
const runtime = shallowRef<PhpCheck>()
const checkError = ref('')
const infoOpen = ref(false)
const infoOrigin = shallowRef<HTMLButtonElement>()
const runtimeHeading = ref<HTMLElement>()
const nameField = ref<{ $el?: HTMLElement }>()
const providerSelect = ref<{ close: () => void }>()
const providerDisabled = computed(() => props.locked || pending.value || !!restriction.value)
let readScope = 0

const checkMessages: Record<string, string> = {
  executable_unavailable: 'PHP executable unavailable. Check the path and its execute permissions.',
  herd_unavailable: 'Laravel Herd is unavailable. Open or reinstall Herd, or select System PHP.',
  herd_resolution_failed: 'Herd could not resolve PHP for this site. Check the site and its PHP version in Herd.',
  system_unavailable: 'System PHP is unavailable. Install PHP or enter its absolute executable path.',
  project_unavailable: 'The registered project root is unavailable. Check that it still contains artisan.',
  version_unavailable: 'The selected executable did not return PHP runtime information. Choose a working PHP binary.',
  invalid_configuration: 'Enter an absolute path to the PHP executable.',
  stale: 'Project settings changed. Refresh the project before checking PHP.',
  disconnected: 'The daemon connection was lost. Reconnect and try again.',
  unsupported: 'Update the daemon to check PHP here.',
  busy: 'PHP checking is busy. Try again shortly.',
  timed_out: 'PHP took too long to respond. Check your PHP installation and try again.',
  output_limit: 'PHP returned too much output. Check its configuration and try again.',
}

function invalidateCheck() {
  readScope += 1
  runtime.value = undefined
  checkError.value = ''
}
watch([php, () => saved.value.revision], () => {
  invalidateCheck()
  infoOpen.value = false
})
watch(() => props.active, (active) => {
  if (!active) {
    invalidateCheck()
    infoOpen.value = false
    providerSelect.value?.close()
  }
})
watch(providerDisabled, (disabled) => {
  if (disabled) providerSelect.value?.close()
})
watch(() => props.fresh, (fresh) => {
  if (fresh === false) {
    invalidateCheck()
    infoOpen.value = false
  }
})
onUnmounted(invalidateCheck)

function reset() {
  baseline.value = saved.value
  name.value = saved.value.name
  provider.value = saved.value.provider
  executable.value = saved.value.php_override ?? ''
  useExecutable.value = saved.value.php_override !== null
  pending.value = false
}
watch(saved, (next) => {
  const applied = next.name === name.value && next.provider === php.value.provider && next.php_override === php.value.php_override
  if (!dirty.value || applied) reset()
  else if (next.revision !== baseline.value.revision) pending.value = false
})
function cancelDraft() {
  reset()
  const field = nameField.value?.$el?.querySelector('input') ?? runtimeHeading.value
  field?.focus()
}

const invalidName = computed(() => !name.value || name.value.trim() !== name.value || /[\x00-\x1f\x7f-\x9f]/u.test(name.value))
const invalidPath = computed(() => useExecutable.value && (!executable.value.startsWith('/') || /[\x00-\x1f\x7f-\x9f]/u.test(executable.value)))
const saveDisabled = computed(() => props.locked || !(editable.value || canEditPhp.value) || !dirty.value || stale.value ||
  pending.value || checking.value || nameDirty.value && (!editable.value || invalidName.value) ||
  phpDirty.value && (!canEditPhp.value || invalidPath.value || !!restriction.value || !editable.value && provider.value !== saved.value.provider))
const checkDisabled = computed(() => props.locked || !supportsCheck.value || stale.value || checking.value || invalidPath.value)
async function save() {
  if (saveDisabled.value) return
  const revision = baseline.value.revision
  const accepted = await props.operations.act({
    kind: 'edit_project', id: props.project.id, revision,
    name: nameDirty.value ? name.value : null, php: phpDirty.value ? php.value : null,
  }, 'Save project settings', props.project)
  if (accepted && saved.value.revision === revision) pending.value = true
}
async function runCheck(includeInfo: boolean, origin?: HTMLButtonElement) {
  if (!props.active || checkDisabled.value) return
  if (includeInfo) {
    infoOrigin.value = origin
    infoOpen.value = true
  }
  invalidateCheck()
  const scope = readScope
  checking.value = true
  const expectedRevision = baseline.value.revision
  try {
    const value = await invoke<PhpCheck>('check_project_php', {
      params: { id: props.project.id, expected_revision: expectedRevision, php: phpDirty.value ? php.value : null, include_info: includeInfo },
    })
    if (scope === readScope && props.active && value.project_revision === saved.value.revision) runtime.value = value
  } catch (error) {
    if (scope === readScope && props.active) checkError.value = checkMessages[error instanceof Error ? error.message : String(error)] ?? 'PHP could not be checked. Check your installation and try again.'
  } finally {
    checking.value = false
  }
}
function closeInfo() {
  infoOpen.value = false
  if (checking.value) invalidateCheck()
}
function returnFromInfo() {
  if (!props.active) return null
  return infoOrigin.value?.disabled ? runtimeHeading.value ?? null : infoOrigin.value ?? null
}
function selectProvider(value: unknown) {
  if (!providerDisabled.value && (value === 'herd' || value === 'system')) provider.value = value
}
</script>

<template>
  <form class="project-configuration" @submit.prevent="save">
    <p v-if="detail.config_owner === 'local' && !editable" class="subtitle">Update the daemon to edit saved project settings.</p>
    <p v-if="stale" class="attention" role="status">Project settings changed. Review the latest settings before saving.</p>
    <section aria-label="Project identity">
      <h2>Project identity</h2>
      <label class="preference-row">
        <span>Display name</span>
        <p v-if="detail.config_owner === 'file'">{{ project.name }} <span class="secondary">· File-owned</span></p>
        <CuiInput v-else ref="nameField" v-model="name" size="sm" :disabled="locked || !editable || pending" />
      </label>
      <p v-if="nameDirty && invalidName" class="preference-note attention">Enter a name without surrounding whitespace or control characters.</p>
      <div class="preference-row"><span>Registered root</span><p class="secondary">{{ project.path }}</p></div>
    </section>
    <section aria-label="PHP runtime">
      <h2 ref="runtimeHeading" tabindex="-1">PHP runtime</h2>
      <div class="preference-row"><span>Saved selection</span>
        <p class="secondary">{{ providerLabel(detail.provider) }}<span v-if="detail.config_owner === 'file'"> · File-owned</span><template v-if="detail.php_override"> · <code>{{ detail.php_override }}</code></template></p>
      </div>
      <label class="preference-row" v-if="editable">
        <span>Provider</span>
        <CuiSelect ref="providerSelect" :model-value="provider" :options="providerOptions" size="sm" aria-label="PHP provider"
          :disabled="providerDisabled" @update:model-value="selectProvider" />
      </label>
      <p v-if="canEditPhp && restriction" class="preference-note attention" role="status">{{ restriction }}</p>
      <div v-if="canEditPhp" class="preference-row"><span>Advanced</span>
        <CuiCheckbox v-model="useExecutable" label="Use a specific PHP executable" size="sm"
          :disabled="locked || pending || !!restriction" />
      </div>
      <label v-if="canEditPhp && useExecutable" class="preference-row"><span>Executable</span>
        <div>
          <CuiInput v-model="executable" size="sm" placeholder="/absolute/path/to/php" aria-describedby="php-executable-trust"
            :disabled="locked || pending || !!restriction" />
          <p id="php-executable-trust" class="secondary">Runtime checks execute this file locally. Choose a trusted PHP executable.</p>
        </div>
      </label>
      <p v-if="canEditPhp && useExecutable && invalidPath" class="preference-note attention">Enter an absolute path to a PHP executable.</p>
      <div v-if="supportsCheck" class="preference-row">
        <span>Runtime check</span>
        <div>
          <div class="operation-actions">
            <CuiButton type="button" size="sm" :disabled="checkDisabled" aria-describedby="php-check-scope" @click="runCheck(false)">Check PHP</CuiButton>
            <CuiTooltip text="PHP Info">
              <CuiButton type="button" size="sm" variant="ghost" aria-label="PHP Info" :disabled="checkDisabled"
                @click="runCheck(true, $event.currentTarget as HTMLButtonElement)"><span aria-hidden="true">ⓘ</span></CuiButton>
            </CuiTooltip>
            <p v-if="checking" role="status" class="secondary">Checking PHP…</p>
            <p v-else-if="runtime" role="status" class="secondary">{{ phpDirty ? 'Draft' : 'Saved' }} · PHP {{ runtime.version }} · {{ runtimeSource }}</p>
          </div>
          <p id="php-check-scope" class="secondary">Checks executable response and PHP version with PHP configuration bypassed.</p>
          <details v-if="runtime"><summary>Runtime details</summary>
            <code>{{ runtime.runtime.path }}</code>
            <p class="secondary">Runtime resolved by this check.</p>
          </details>
        </div>
      </div>
      <p v-else-if="editable" class="secondary">Update the daemon to check the PHP runtime here.</p>
      <p v-if="checkError" class="preference-note attention" role="alert">{{ checkError }}</p>
    </section>
    <div v-if="(editable || canEditPhp) && dirty" class="configuration-actions operation-actions">
      <CuiButton type="button" size="sm" :disabled="pending" @click="cancelDraft">{{ stale ? 'Discard draft and reload' : 'Cancel' }}</CuiButton>
      <CuiButton type="submit" variant="solid" size="sm" :disabled="saveDisabled">Save Changes</CuiButton>
    </div>
  </form>

  <CuiModal :visible="infoOpen" size="md" aria-label="PHP Info"
    :return-focus="returnFromInfo" @update:visible="!$event && closeInfo()">
    <CuiModalHeader title="PHP Info" @close="closeInfo" />
    <CuiModalBody>
      <p class="subtitle">Selected fields from php -i using normal CLI configuration. Environment and request variables are omitted.</p>
      <p v-if="checking" role="status">Checking PHP…</p>
      <p v-else-if="checkError" class="attention" role="alert">{{ checkError }}</p>
      <pre v-else-if="runtime?.info" class="php-info-output" tabindex="0" aria-label="PHP configuration output"><code>{{ runtime.info }}</code></pre>
    </CuiModalBody>
    <CuiModalFooter><CuiButton size="sm" @click="closeInfo">Close</CuiButton></CuiModalFooter>
  </CuiModal>
</template>
