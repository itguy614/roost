<script setup lang="ts">
import {
  CuiAlert, CuiButton, CuiCheckbox, CuiInput, CuiModal, CuiModalBody, CuiModalFooter, CuiModalHeader, CuiSelect, CuiStepper,
} from '@itguy614/clean-ui'
import { computed, nextTick, ref, watch } from 'vue'
import { invalidSourceMessage } from '../portableConfig'
import SetupSummary from './SetupSummary.vue'
import { eligibilityText, problem, providerNames, serviceNames, steps, useOnboarding } from './setup'

const props = defineProps<{ origin: HTMLElement; supported: boolean; connected: boolean; active: boolean; daemonPid?: number }>()
const emit = defineEmits<{ close: []; open: [id: string]; refresh: []; unresolved: [target: string, action: string] }>()
const {
  step, candidate, chosenPath, owner, name, provider, worker, workerEnabled, scheduler, watching,
  explicitQueues, queues, advanced, discovery, review, reviewCurrent, receipt, services, selection, outcomes, pending,
  status, message, reading, busy, recoveryChecked, recoveryProject, verifyFolder, validProject, validSetup, canStart, discoveryPhpFailed,
  horizonRequired, allowHorizon, selectFolder, selectOwner, selectProvider, go, discover, prepareReview, finish, start,
  checkReceipt, checkCurrent, observeServices, invalidateReview, ignoreReads, editWorker,
} = useOnboarding(() => emit('refresh'))

const stepHeading = ref<HTMLElement>()
const warningFocus = ref<HTMLElement>()
const visible = ref(true)
const navigateTo = ref<string>()
const focusStep = () => void nextTick(() => stepHeading.value?.focus())
watch(step, focusStep)
watch([message, pending], ([text, request]) => {
  if (props.active && (text || request)) void nextTick(() => warningFocus.value?.focus())
})
watch(() => props.daemonPid, (pid, previous) => {
  if (previous !== undefined && pid !== previous) invalidateReview()
})
watch(() => props.connected, (connected) => { if (!connected) invalidateReview() })
watch(() => props.active, (active) => {
  if (!active && !pending.value && !busy.value) ignoreReads()
})
const working = computed(() => busy.value || reading.value)
const canContact = computed(() => props.supported && props.connected && props.active)
const selectedPath = computed(() => candidate.value?.root.path)
const duplicate = computed(() => verifyFolder.value ? null : candidate.value?.existing_project)
const connectionOptions = computed(() => {
  const found = discovery.value?.connections
  return (found?.connections ?? []).map(({ name: value }) => ({ value, label: value === found?.default ? `${value} · Laravel default` : value }))
})
const defaultDriver = computed(() => discovery.value?.connections?.connections.find(
  ({ name }) => name === discovery.value?.connections?.default)?.driver)
const discoveredQueueApplies = computed(() => worker.connection === discovery.value?.connections?.default && discovery.value?.default_queue)
const useManualConnection = ref(false)
watch(() => candidate.value?.root.identity, () => { useManualConnection.value = false })
const manualEntry = computed(() => useManualConnection.value || !connectionOptions.value.some(({ value }) => value === worker.connection))
const php = computed(() => discovery.value?.php_version
  ? `PHP ${discovery.value.php_version}` : discovery.value?.runtime ? 'Resolved · Version unavailable' : 'Unavailable')
const problemText = computed(() => pending.value?.kind === 'finish'
  ? 'Roost did not receive confirmation that setup was saved. Check the original receipt or current registration before taking another action.'
  : 'Roost did not receive confirmation of the start request. Remaining starts are paused until you reconcile this request.')
const warnings: Record<string, string> = {
  runtime_unverified: 'Roost resolves the saved PHP runtime again before starting services.',
  worker_connections_unverified: 'Worker connections and queues are saved as reviewed. Laravel determines their availability at runtime.',
  no_services_configured: 'No services will be configured.',
}
const advancedNumbers = [
  { field: 'sleep_seconds', label: 'Sleep (seconds)' },
  { field: 'tries', label: 'Tries' },
  { field: 'timeout_seconds', label: 'Timeout (seconds)' },
  { field: 'graceful_stop_seconds', label: 'Graceful stop (seconds)' },
] as const
const choice = (value: string | number | (string | number)[] | null) => typeof value === 'string' ? value : ''
const cap = (key: 'workers' | 'scheduler') => services.value?.[key]
const displayEligibility = (key: 'workers' | 'scheduler') => {
  const state = cap(key)
  if (key === 'workers' && state === 'ready' && selection.workers && horizonRequired.value && !allowHorizon.value) {
    return cap('scheduler') === 'ready'
      ? 'Uncheck to start only the scheduler.'
      : 'Horizon approval required for queue workers.'
  }
  return state ? eligibilityText[state] : 'Status unavailable'
}

function close() {
  if (busy.value || pending.value) return
  visible.value = false
}
function openProject(id: string) {
  navigateTo.value = id
  visible.value = false
}
function afterClose() {
  if (navigateTo.value) emit('open', navigateTo.value)
  else emit('close')
}
function leaveUncertain() {
  if (!pending.value || !recoveryChecked.value || working.value) return
  const path = selectedPath.value ?? 'Selected project'
  const action = pending.value.kind === 'finish' ? 'Finish setup' : `Start ${serviceNames[pending.value.service].toLowerCase()}`
  emit('unresolved', path, action)
  const id = pending.value.kind === 'finish' ? recoveryProject.value : receipt.value?.result.project.id
  if (id) openProject(id)
  else visible.value = false
}
function reviewAgain() {
  if (verifyFolder.value) {
    go(0)
    void selectFolder(true)
  } else {
    void prepareReview()
  }
}
function updateConnection(value: string) {
  editWorker()
  worker.connection = value
}
function selectConnection(value: string) {
  useManualConnection.value = !value
  updateConnection(value)
}
</script>

<template>
  <CuiModal :visible="visible" size="40rem" aria-labelledby="roost-setup-title"
    :persistent="busy || !!pending" :initial-focus="() => stepHeading ?? null"
    :return-focus="navigateTo ? false : () => origin" @update:visible="!$event && close()" @after-leave="afterClose">
    <div class="setup-wizard">
      <CuiModalHeader title="Add Laravel project" title-id="roost-setup-title" no-close-button />
      <div class="setup-stepper">
        <CuiStepper :steps="steps" :model-value="step" :clickable="false" size="sm" />
      </div>
      <CuiModalBody class="setup-body">
        <div class="setup-content">
        <h2 ref="stepHeading" class="setup-heading" tabindex="-1">
          {{ ['Project folder', 'Laravel discovery', 'Services to configure', 'Review setup', 'Project saved'][step] }}
        </h2>

        <CuiAlert v-if="!supported" color="warning" live="polite" title="Guided setup unavailable">{{ problem('unsupported') }}</CuiAlert>
        <CuiAlert v-else-if="!connected" color="warning" live="polite" title="Daemon connection unavailable">
          Reconnect to continue. Any submitted request still needs reconciliation.
        </CuiAlert>
        <div v-if="pending || message" ref="warningFocus" tabindex="-1" class="setup-warnings">
          <CuiAlert v-if="pending" color="warning" live="polite" :title="`${pending.kind === 'finish' ? 'Setup' : serviceNames[pending.service] + ' start'} unconfirmed`">
            <p class="setup-path">{{ selectedPath }}</p><p>{{ problemText }}</p>
          </CuiAlert>
          <CuiAlert v-if="message" color="warning" live="polite" title="Action needed">{{ message }}</CuiAlert>
        </div>
        <p v-if="status" class="setup-muted" role="status">{{ status }}</p>

        <template v-if="step === 0 && supported">
          <div class="setup-row">
            <span>Laravel folder</span>
            <div>
              <CuiButton size="sm" :disabled="!canContact || working" @click="selectFolder()">{{ chosenPath ? 'Choose another folder…' : 'Choose folder…' }}</CuiButton>
              <CuiButton v-if="chosenPath && verifyFolder" size="sm" variant="ghost" :disabled="!canContact || working" @click="selectFolder(true)">Check folder again</CuiButton>
              <p v-if="chosenPath" class="setup-path">{{ verifyFolder ? chosenPath : selectedPath }}</p>
              <p v-else class="setup-muted">Choose the application folder that contains <code>artisan</code>.</p>
            </div>
          </div>
          <CuiAlert v-if="duplicate" color="warning" title="Already registered">
            This canonical Laravel folder is already registered.
            <template #actions><CuiButton size="sm" @click="openProject(duplicate)">Open project</CuiButton></template>
          </CuiAlert>
          <CuiAlert v-else-if="candidate?.blockers.includes('shared_watch_root') && !verifyFolder" color="warning" title="Shared watch folder">
            {{ problem('shared_watch_root') }}
          </CuiAlert>
          <template v-else-if="candidate && !verifyFolder">
            <CuiAlert v-if="candidate.source.state === 'invalid'" color="warning" title="Portable file unavailable">
              {{ invalidSourceMessage(candidate.source) }} You can set up locally and leave the file untouched.
            </CuiAlert>
            <div v-if="candidate.source.state !== 'missing'" class="setup-row">
              <span id="setup-owner">Configuration</span>
              <CuiSelect aria-labelledby="setup-owner" size="sm" :model-value="owner || null"
                :options="candidate.portable ? [{ value: 'portable', label: 'Use .roost.json' }, { value: 'local', label: 'Set up locally' }] : [{ value: 'local', label: 'Set up locally' }]"
                placeholder="Choose ownership" @update:model-value="choice($event) && selectOwner(choice($event) as 'local' | 'portable')" />
            </div>
            <template v-if="owner === 'local'">
              <label class="setup-row"><span>Display name</span><CuiInput v-model="name" size="sm" aria-label="Display name" /></label>
              <div class="setup-row"><span id="setup-provider">PHP provider</span>
                <CuiSelect aria-labelledby="setup-provider" size="sm" :model-value="provider"
                  :options="candidate.providers.map((value) => ({ value, label: providerNames[value] }))"
                  @update:model-value="choice($event) && selectProvider(choice($event) as 'herd' | 'system')" />
              </div>
            </template>
            <template v-else-if="owner === 'portable' && candidate.portable">
              <div class="setup-row"><span>Display name</span><strong>{{ candidate.portable.name }}</strong></div>
              <div class="setup-row"><span>PHP provider</span><span>{{ providerNames[candidate.portable.php.provider] }} · File owned</span></div>
            </template>
          </template>
        </template>

        <template v-else-if="step === 1">
          <p v-if="!discovery && !reading">Discovery bootstraps Laravel and can run code from this project. Run it only if you trust this folder.</p>
          <div v-if="discovery" class="setup-results">
            <CuiAlert v-if="discovery.problem" color="warning" live="polite" title="Discovery incomplete">{{ problem(discovery.problem) }}</CuiAlert>
            <dl>
              <dt>PHP runtime</dt><dd>{{ php }}</dd>
              <dt>Laravel</dt><dd>{{ discovery.laravel_version ?? 'Unavailable' }}</dd>
              <dt>Default connection</dt><dd>{{ discovery.connections?.default ?? 'Unavailable' }}</dd>
              <dt>Driver</dt><dd>{{ defaultDriver ?? 'Unavailable' }}</dd>
              <dt>Configured default queue</dt><dd>{{ discovery.default_queue ?? 'Unavailable' }}</dd>
              <dt>Horizon</dt><dd>{{ { detected: 'Detected · Worker startup requires confirmation', not_detected: 'Not detected', unknown: 'Unknown' }[discovery.horizon] }}</dd>
            </dl>
            <p v-if="discovery.horizon === 'detected'" class="setup-muted">Keep using Horizon for queues. Roost can manage the scheduler and watch project files.</p>
            <p v-else-if="['sync', 'null'].includes(defaultDriver ?? '')" class="setup-muted">This driver does not need a persistent worker.</p>
            <p v-else-if="defaultDriver && !discovery.recommended_connection" class="setup-muted">Roost has no worker recommendation for this driver. You can enter settings manually.</p>
            <details>
              <summary>Discovery details</summary>
              <p v-if="discovery.runtime" class="setup-path">{{ discovery.runtime.path }}</p>
              <ul v-if="discovery.connections?.connections.length" aria-label="Available connections">
                <li v-for="connection in discovery.connections.connections" :key="connection.name">{{ connection.name }} · {{ connection.driver ?? 'Unknown driver' }}</li>
              </ul>
              <p>Queue suggestions (incomplete): {{ discovery.suggestions?.suggestions.map(({ name: queue }) => queue).join(', ') || 'None available' }}.</p>
            </details>
          </div>
        </template>

        <template v-else-if="step === 2">
          <p v-if="discovery?.horizon === 'detected' && owner === 'local'" class="setup-muted">To keep queues with Horizon, leave the worker profile off. You can configure the scheduler below.</p>
          <SetupSummary v-if="owner === 'portable' && candidate?.portable" :manifest="candidate.portable" portable />
          <template v-else>
            <CuiCheckbox v-model="workerEnabled" label="Create a worker profile" @update:model-value="editWorker()" />
            <div v-if="workerEnabled" class="setup-worker">
              <div v-if="connectionOptions.length" class="setup-row">
                <span id="setup-connection">Connection</span>
                <CuiSelect aria-labelledby="setup-connection" size="sm" :model-value="manualEntry ? -1 : worker.connection"
                  :options="[...connectionOptions, { value: -1, label: 'Enter a connection name' }]"
                  @update:model-value="selectConnection(choice($event))" />
              </div>
              <label v-if="manualEntry" class="setup-row"><span>Connection name</span>
                <CuiInput :model-value="worker.connection" aria-label="Connection name" size="sm" @update:model-value="updateConnection(String($event ?? ''))" />
              </label>
              <div class="setup-row"><span id="setup-queue-mode">Queue selection</span>
                <div>
                  <CuiSelect aria-labelledby="setup-queue-mode" size="sm" :model-value="explicitQueues ? 'explicit' : 'default'"
                    :options="[{ value: 'default', label: 'Connection default' }, { value: 'explicit', label: 'Ordered queue names' }]"
                    @update:model-value="explicitQueues = $event === 'explicit'; editWorker()" />
                  <p v-if="!explicitQueues && discoveredQueueApplies" class="setup-muted">Laravel currently uses <code>{{ discoveredQueueApplies }}</code>.</p>
                </div>
              </div>
              <label v-if="explicitQueues" class="setup-row"><span>Ordered queues</span>
                <div><CuiInput v-model="queues" size="sm" aria-label="Ordered queue names" placeholder="high, default" @update:model-value="editWorker()" />
                  <p class="setup-muted">Separate names with commas. First name has highest priority.</p>
                  <p v-if="discovery?.suggestions?.suggestions.length" class="setup-muted">Suggestions (incomplete): {{ discovery.suggestions.suggestions.map(({ name: queue }) => queue).join(', ') }}.</p>
                </div>
              </label>
              <label class="setup-row"><span>Instances</span>
                <CuiInput :model-value="String(worker.instances)" aria-label="Instances" type="number" :min="1" :max="16" size="sm"
                  @update:model-value="worker.instances = $event === '' || $event == null ? NaN : Number($event); editWorker()" />
              </label>
              <details :open="advanced" @toggle="advanced = ($event.currentTarget as HTMLDetailsElement).open">
                <summary>Advanced worker settings</summary>
                <div class="setup-advanced">
                  <label class="setup-row"><span>Profile name</span><CuiInput v-model="worker.name" aria-label="Profile name" size="sm" @update:model-value="editWorker()" /></label>
                  <label v-for="{ field, label } in advancedNumbers" :key="field" class="setup-row"><span>{{ label }}</span>
                    <CuiInput :model-value="String(worker[field])" :aria-label="label" type="number" size="sm"
                      @update:model-value="worker[field] = $event === '' || $event == null ? NaN : Number($event); editWorker()" />
                  </label>
                  <div class="setup-row"><span id="setup-crash-restart">Crash restart</span>
                    <CuiSelect aria-labelledby="setup-crash-restart" size="sm" :model-value="worker.crash_restart"
                      :options="[{ value: 'on_failure', label: 'On failure' }, { value: 'always', label: 'Always' }, { value: 'never', label: 'Never' }]"
                      @update:model-value="worker.crash_restart = choice($event) as typeof worker.crash_restart; editWorker()" />
                  </div>
                  <div class="setup-row"><span id="setup-code-restart">Code restart</span>
                    <CuiSelect aria-labelledby="setup-code-restart" size="sm" :model-value="worker.code_restart"
                      :options="[{ value: 'on_change', label: 'On change' }, { value: 'never', label: 'Never' }]"
                      @update:model-value="worker.code_restart = choice($event) as typeof worker.code_restart; editWorker()" />
                  </div>
                </div>
              </details>
            </div>
            <div class="setup-options">
              <CuiCheckbox v-model="scheduler" label="Configure scheduler" />
              <CuiCheckbox v-model="watching" label="Watch project files" description="File changes can restart workers that opt in to code-change restarts." />
            </div>
          </template>
        </template>

        <template v-else-if="step === 3 && review && reviewCurrent">
          <SetupSummary :manifest="review.effective" :path="selectedPath" :portable="owner === 'portable'" />
          <p class="setup-muted">Finish saves this setup with workers and scheduler stopped.</p>
          <ul v-if="review.warnings.length" class="setup-muted">
            <li v-for="warning in review.warnings" :key="warning">{{ warnings[warning] }}</li>
          </ul>
        </template>

        <template v-else-if="step === 4 && receipt">
          <p><strong>{{ receipt.result.project.name }}</strong> · Finish did not start any services.</p>
          <div class="setup-options setup-launch-options" role="group" aria-label="Services to start">
            <CuiCheckbox v-for="(label, service) in serviceNames" :key="service" v-model="selection[service]"
              :label="label" :description="displayEligibility(service)"
              :disabled="working || !!pending || cap(service) !== 'ready'" />
          </div>
          <p v-if="discoveryPhpFailed" class="setup-muted">PHP was unavailable during discovery. Roost checks the saved PHP runtime again when you start services.</p>
          <CuiAlert v-if="horizonRequired && selection.workers" color="warning" title="Horizon is configured">
            Queue workers can compete with Horizon in {{ receipt.result.project.name }}.
            <CuiCheckbox v-model="allowHorizon" label="I intend to run both Horizon and these queue workers" :disabled="working || !!pending" />
          </CuiAlert>
          <ul v-if="outcomes.length" class="setup-outcomes" aria-label="Start outcomes" aria-live="polite">
            <li v-for="outcome in outcomes" :key="outcome.service">
              <strong>{{ serviceNames[outcome.service] }}</strong> · {{ outcome.failed ? 'Start failed. ' : '' }}{{ outcome.text }}
            </li>
          </ul>
          <details>
            <summary>Saved settings</summary>
            <p class="setup-path">{{ receipt.result.project.path }}</p>
            <p class="setup-muted">{{ receipt.result.workers.length }} worker {{ receipt.result.workers.length === 1 ? 'profile' : 'profiles' }} ·
              Scheduler {{ receipt.result.scheduler?.enabled ? 'enabled' : 'off' }} · Watching {{ receipt.result.project.watch_enabled ? 'enabled' : 'off' }} · Autostart off.</p>
          </details>
          <CuiButton v-if="!pending" size="sm" variant="ghost" :disabled="!canContact || working" @click="observeServices(false)">Check service status</CuiButton>
        </template>

        <p v-if="recoveryChecked && pending?.kind === 'finish'" role="status">
          {{ recoveryProject ? 'A registration exists for this folder. Open it to inspect the current settings.' :
            'No registration is visible yet. The original request may still complete.' }}
        </p>
        <p v-else-if="recoveryChecked && pending?.kind === 'start'" role="status">Service status refreshed. Open the project to reconcile the current observations.</p>
        </div>
      </CuiModalBody>
      <CuiModalFooter class="setup-footer">
        <div v-if="pending" class="setup-actions">
          <p v-if="recoveryChecked" class="setup-muted setup-receipt-note">Check the receipt before leaving. Later changes can make it unavailable through this wizard.</p>
          <CuiButton size="sm" :disabled="working || !canContact" @click="checkCurrent">{{ pending.kind === 'finish' ? 'Check registration' : 'Check service status' }}</CuiButton>
          <CuiButton v-if="recoveryChecked" size="sm" :disabled="working" @click="leaveUncertain">{{ recoveryProject || pending.kind === 'start' ? 'Open project' : 'Return to Dashboard' }}</CuiButton>
          <CuiButton size="sm" variant="solid" :disabled="working || !canContact" @click="checkReceipt">Check receipt</CuiButton>
        </div>
        <div v-else class="setup-actions">
          <CuiButton v-if="step < 4" size="sm" variant="ghost" :disabled="busy" @click="close">Cancel</CuiButton>
          <CuiButton v-if="step > 0 && step < 4" size="sm" :disabled="busy" @click="go(step - 1)">Back</CuiButton>
          <div class="setup-spacer" />
          <CuiButton v-if="step === 0" size="sm" variant="solid" :disabled="!validProject || !canContact || working" @click="go(1)">Continue</CuiButton>
          <template v-else-if="step === 1">
            <CuiButton size="sm" :disabled="!canContact" @click="go(2)">{{ discovery && !discovery.problem ? 'Continue to setup' : reading ? 'Skip discovery' : 'Continue manually' }}</CuiButton>
            <CuiButton v-if="!discovery || discovery.problem" size="sm" variant="solid" :disabled="working || !canContact"
              @click="discover">{{ discovery?.problem || message ? 'Retry discovery' : 'Run discovery' }}</CuiButton>
          </template>
          <CuiButton v-else-if="step === 2" size="sm" variant="solid"
            :disabled="(!verifyFolder && !validSetup) || !canContact || working"
            @click="reviewAgain">{{ verifyFolder ? 'Check folder' : 'Review setup' }}</CuiButton>
          <CuiButton v-else-if="step === 3" size="sm" variant="solid" :disabled="!canContact || working"
            @click="reviewCurrent ? finish() : reviewAgain()">{{ reviewCurrent ? (busy ? 'Saving…' : 'Finish') : verifyFolder ? 'Check folder' : 'Review again' }}</CuiButton>
          <template v-else-if="receipt">
            <CuiButton size="sm" :variant="canStart ? 'outline' : 'solid'" :disabled="busy" @click="openProject(receipt.result.project.id)">Open project</CuiButton>
            <CuiButton v-if="services && (services.workers === 'ready' || services.scheduler === 'ready')" size="sm" variant="solid"
              :disabled="!canStart || working || !canContact" @click="start">Start services</CuiButton>
          </template>
        </div>
      </CuiModalFooter>
    </div>
  </CuiModal>
</template>

<style scoped>
.setup-wizard { display: flex; flex-direction: column; min-height: 0; max-height: min(580px, calc(100dvh - 2rem)); }
.setup-stepper { padding: 0 1rem .65rem; border-bottom: 1px solid var(--cui-border); flex: none; }
.setup-heading { width: fit-content; font-size: 1rem; font-weight: 650; margin: 0; }
.setup-warnings { display: grid; gap: .5rem; }
.setup-heading:focus-visible, .setup-warnings:focus-visible { outline: 2px solid var(--cui-primary-focus-ring); outline-offset: 2px; }
.setup-body { min-height: 0; }
.setup-content { display: grid; align-content: start; gap: .55rem; }
.setup-footer { position: static; flex: none; border-top: 1px solid var(--cui-border); background: var(--cui-surface-base); }
.setup-row { display: grid; grid-template-columns: 8.5rem minmax(0, 19rem); align-items: start; gap: .5rem; }
.setup-row > span:first-child { padding-top: .25rem; font-weight: 600; }
.setup-actions { display: flex; gap: .5rem; align-items: center; width: 100%; flex-wrap: wrap; }
.setup-spacer { flex: 1; }
.setup-receipt-note { flex-basis: 100%; }
.setup-path { margin-top: .2rem; overflow-wrap: anywhere; }
.setup-muted { color: var(--cui-text-secondary); font-size: var(--roost-small); }
.setup-options { display: grid; gap: .45rem; border-top: 1px solid var(--cui-border); padding-top: .55rem; }
.setup-launch-options { grid-template-columns: repeat(2, minmax(0, 1fr)); }
.setup-worker, .setup-results, .setup-advanced { display: grid; gap: .55rem; }
.setup-advanced { padding-block: .5rem; }
.setup-results dl { display: grid; grid-template-columns: minmax(9rem, 1fr) 2fr; gap: .25rem .75rem; }
.setup-results dt { font-weight: 600; }
.setup-results dd { overflow-wrap: anywhere; margin: 0; }
.setup-wizard details > summary { cursor: pointer; color: var(--cui-primary); }
.setup-outcomes { list-style: none; margin: 0; padding: 0; display: grid; gap: .35rem; }
</style>
