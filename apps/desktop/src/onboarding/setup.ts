import { invoke } from '@tauri-apps/api/core'
import { computed, onScopeDispose, reactive, ref, shallowRef } from 'vue'
import type { FileWorker, Manifest, PortableStatus, Source } from '../portableConfig'
import { operationKey, type PhpConfiguration } from '../projectOperations'

export const steps = ['Project', 'Discovery', 'Setup', 'Review', 'Completion'].map((label) => ({ label }))
export const serviceNames = { workers: 'Queue workers', scheduler: 'Scheduler' } as const
type Service = keyof typeof serviceNames
const serviceOrder: Service[] = ['workers', 'scheduler']
type Provider = PhpConfiguration['provider']
export const providerNames: Record<Provider, string> = { herd: 'Laravel Herd', system: 'System PHP' }
type Owner = 'local' | 'portable'
type Root = { path: string; identity: string }
export interface Candidate {
  root: Root
  name: string
  preferred_provider: Provider
  providers: Provider[]
  existing_project: string | null
  blockers: string[]
  source: Source
  portable: Manifest | null
}
export interface Discovery {
  runtime: { path: string; provider: Provider } | null
  php_version: string | null
  laravel_version: string | null
  connections: { default: string | null; connections: { name: string; driver: string | null }[] } | null
  default_queue: string | null
  recommended_connection: string | null
  suggestions: { suggestions: { name: string }[]; complete: boolean } | null
  horizon: 'detected' | 'not_detected' | 'unknown'
  problem: string | null
}
type SourceObservation = { state: 'missing' | 'invalid' } | { state: 'valid'; hash: string }
type Settings =
  | { owner: 'portable' }
  | { owner: 'local'; name: string; provider: Provider; worker: FileWorker | null; scheduler: boolean; watching: boolean }
interface Draft { root: Root; source: SourceObservation; settings: Settings }
interface Reviewed { draft: Draft; fence: { daemon_id: string; setup_hash: string } }
interface Preview { effective: Manifest; reviewed: Reviewed; warnings: string[] }
type Effective = PortableStatus['effective'] & {
  project: { path: string; autostart: boolean; desired_state: 'running' | 'stopped' }
}
type FinishReceipt = { operation_id: string; result: Effective }
type Eligibility = 'ready' | 'not_configured' | 'already_requested' | 'cleanup_pending' | 'unsupported'
interface Services {
  fence: { project_id: string; daemon_id: string; project_revision: number; workers: [string, number][]; scheduler: [string, number] | null }
  workers: Eligibility
  scheduler: Eligibility
}
interface Outcome { service: Service; text: string; failed: boolean }
type Fault = { kind: 'rejected'; reason: string } | { kind: 'connection'; fault: string } | { kind: 'uncertain' }
type Pending = { kind: 'finish'; key: string } | { kind: 'start'; key: string; service: Service }

const failures: Record<string, string> = {
  unsupported: 'Update the Roost daemon to use guided setup.',
  incompatible: 'Connect to a compatible Roost daemon before continuing.',
  offline: 'The daemon is offline. Start it and try again.',
  disconnected: 'Connection to the daemon was lost. Reconnect and try again.',
  access_denied: 'Roost cannot access the daemon socket. Check the state directory and its permissions.',
  timeout: 'The daemon did not respond in time. Try again when it is available.',
  busy: 'Another desktop operation is still in progress. Try again in a moment.',
  discovery_busy: 'Laravel discovery is busy. Retry or continue with manual settings.',
  discovery_timed_out: 'Laravel discovery timed out. Retry or enter settings manually.',
  discovery_cleanup_unconfirmed: 'Roost could not confirm discovery cleanup. Continue manually or check daemon status before retrying.',
  discovery_output_limit: 'Laravel discovery exceeded its output limit. Continue with manual settings.',
  invalid_project_root: 'Choose the Laravel application folder that contains artisan.',
  root_changed: 'The Laravel folder changed. Check the folder again before continuing.',
  shared_watch_root: 'This folder overlaps a group’s shared watch directory. Change that mapping first.',
  duplicate_root: 'This Laravel folder is already registered. Check the current registration.',
  source_changed: 'The portable file changed. Check the folder again and review the ownership choice.',
  review_changed: 'The setup review is no longer current. Review the settings again before saving.',
  validation: 'Roost could not validate these settings. Check the project name, connection, queue names and worker limits.',
  herd_unavailable: 'Laravel Herd is unavailable. Choose System PHP in Project or continue manually.',
  herd_resolution_failed: 'Herd could not resolve this project’s PHP. Check Herd or continue manually.',
  system_unavailable: 'System PHP is unavailable to the daemon. Check its PATH or continue manually.',
  laravel_bootstrap_missing: 'Laravel’s bootstrap files are unavailable. Check the app’s dependencies or continue manually.',
  laravel_discovery_unavailable: 'Laravel configuration could not be read. Check the app or continue manually.',
  php_unavailable: 'Saved PHP could not be resolved. Check PHP in project Settings.',
  php_resolution_timeout: 'Saved PHP took too long to resolve. Check PHP in project Settings.',
  php_output_limit: 'The PHP provider exceeded its output limit. Check PHP in project Settings.',
  php_invalid_runtime: 'The saved PHP executable could not be used. Check PHP in project Settings.',
  horizon: 'Horizon is listed in this project. Review the worker launch authorization.',
  configuration_changed: 'Project configuration changed. Check current service status before starting.',
  service_unavailable: 'This service is no longer eligible to start. Check current service status.',
  conflict: 'Roost rejected the request because current settings or process ownership changed.',
  not_found: 'The project is no longer registered.',
}
export const eligibilityText: Record<Eligibility, string> = {
  ready: 'Ready to request start',
  not_configured: 'No enabled configuration',
  already_requested: 'Running intent already set',
  cleanup_pending: 'Waiting for cleanup or recovery',
  unsupported: 'Service status unavailable on this daemon',
}
export function problem(code: string) {
  return failures[code] ?? 'Roost could not complete this request. Check the daemon and try again.'
}
function errorCode(error: unknown) {
  const fault = error as Fault | null
  return fault?.kind === 'rejected' ? fault.reason : fault?.kind === 'connection' ? fault.fault : 'uncertain'
}
function observation(source: Source): SourceObservation {
  return source.state === 'missing' || source.state === 'invalid' ? { state: source.state } : { state: 'valid', hash: source.hash }
}
function sameSource(a: Source, b: Source) {
  return JSON.stringify(observation(a)) === JSON.stringify(observation(b))
}

export function useOnboarding(refresh: () => void) {
  const step = ref(0)
  const candidate = shallowRef<Candidate>()
  const discovery = shallowRef<Discovery>()
  const review = shallowRef<Preview>()
  const receipt = shallowRef<FinishReceipt>()
  const services = shallowRef<Services>()
  const pending = shallowRef<Pending>()
  const status = ref('')
  const message = ref('')
  const recoveryChecked = ref(false)
  const recoveryProject = ref<string | null>(null)
  const verifyFolder = ref(false)
  const reviewInputs = ref('')
  const owner = ref<Owner | ''>('')
  const name = ref('')
  const provider = ref<Provider>('herd')
  const chosenPath = ref('')
  const workerEnabled = ref(false)
  const scheduler = ref(false)
  const watching = ref(false)
  const explicitQueues = ref(false)
  const queues = ref('')
  const advanced = ref(false)
  const worker = reactive<FileWorker>({
    key: 'default', name: 'Default', connection: '', queues: [], instances: 1,
    sleep_seconds: 3, tries: 1, timeout_seconds: 60, graceful_stop_seconds: 15,
    crash_restart: 'on_failure', code_restart: 'on_change', enabled: true,
  })
  const selection = reactive<Record<Service, boolean>>({ workers: false, scheduler: false })
  const outcomes = ref<Outcome[]>([])
  const horizonRequired = ref(false)
  const allowHorizon = ref(false)
  const busy = ref(false)
  const reading = ref(false)
  let readToken = 0
  let configuredWorker = false

  const effectiveProvider = computed(() => owner.value === 'portable' ? candidate.value?.portable?.php.provider : provider.value)
  const validProject = computed(() => candidate.value && !candidate.value.blockers.length && !verifyFolder.value &&
    (owner.value === 'portable' ? !!candidate.value.portable : owner.value === 'local' && !!name.value.trim()))
  const ordered = computed(() => queues.value.split(',').map((item) => item.trim()).filter(Boolean))
  const validSetup = computed(() => owner.value === 'portable' || !workerEnabled.value ||
    (!!worker.connection.trim() && !!worker.name.trim() && (!explicitQueues.value || ordered.value.length > 0) &&
      [worker.instances, worker.sleep_seconds, worker.tries, worker.timeout_seconds, worker.graceful_stop_seconds].every(Number.isInteger) &&
      worker.instances >= 1 && worker.instances <= 16 && worker.sleep_seconds >= 0 && worker.tries >= 0 &&
      worker.timeout_seconds >= 1 && worker.graceful_stop_seconds >= 1 && worker.graceful_stop_seconds <= 120))
  const draft = computed<Draft | undefined>(() => {
    if (!candidate.value || !validProject.value || !validSetup.value) return
    return {
      root: candidate.value.root, source: observation(candidate.value.source),
      settings: owner.value === 'portable' ? { owner: 'portable' } : {
        owner: 'local', name: name.value.trim(), provider: provider.value,
        worker: workerEnabled.value ? { ...worker, name: worker.name.trim(), connection: worker.connection.trim(),
          queues: explicitQueues.value ? ordered.value : [] } : null,
        scheduler: scheduler.value, watching: watching.value,
      },
    }
  })
  const reviewCurrent = computed(() => !!review.value && reviewInputs.value === JSON.stringify(draft.value))
  const launchUnavailable = computed(() => {
    const observed = discovery.value
    return !!observed?.problem && !observed.runtime &&
      ['herd_unavailable', 'herd_resolution_failed', 'system_unavailable'].includes(observed.problem) &&
      effectiveProvider.value === receipt.value?.result.project.provider
  })
  const canStart = computed(() => !launchUnavailable.value && !!services.value && !busy.value && !pending.value && !recoveryChecked.value &&
    serviceOrder.some((service) => selection[service] && services.value?.[service] === 'ready') &&
    (!selection.workers || !horizonRequired.value || allowHorizon.value))

  function ignoreReads() {
    readToken += 1
    reading.value = false
    if (!busy.value) status.value = ''
  }
  onScopeDispose(ignoreReads)

  function clearDiscovery(resetWorker = false) {
    ignoreReads()
    discovery.value = undefined
    if (resetWorker) {
      configuredWorker = false
      Object.assign(worker, { name: 'Default', connection: '', instances: 1, sleep_seconds: 3,
        tries: 1, timeout_seconds: 60, graceful_stop_seconds: 15, crash_restart: 'on_failure', code_restart: 'on_change' })
      explicitQueues.value = false
      queues.value = ''
      advanced.value = false
    }
    if (!configuredWorker) {
      worker.connection = ''
      workerEnabled.value = false
    }
    review.value = undefined
  }

  function go(next: number) {
    if (busy.value || pending.value) return
    ignoreReads()
    message.value = ''
    step.value = next
  }

  async function read(label: string, work: (token: number) => Promise<void>) {
    const token = ++readToken
    reading.value = true
    status.value = label
    message.value = ''
    try {
      await work(token)
    } catch (error) {
      if (token !== readToken) return
      const code = errorCode(error)
      message.value = problem(code)
      if (step.value < 4 && ['root_changed', 'source_changed', 'duplicate_root', 'shared_watch_root'].includes(code)) verifyFolder.value = true
    } finally {
      if (token === readToken) {
        reading.value = false
        status.value = ''
      }
    }
  }

  function setCandidate(value: Candidate) {
    const previous = candidate.value
    const sameRoot = previous?.root.identity === value.root.identity && previous.root.path === value.root.path
    const sameFile = sameRoot && sameSource(previous.source, value.source)
    const oldProvider = effectiveProvider.value
    candidate.value = value
    verifyFolder.value = false
    if (!sameRoot) {
      name.value = value.name
      provider.value = value.preferred_provider
      scheduler.value = false
      watching.value = false
      clearDiscovery(true)
    }
    if (!sameFile) owner.value = value.source.state === 'missing' ? 'local' : ''
    if (oldProvider !== effectiveProvider.value || !sameFile) {
      discovery.value = undefined
    }
    review.value = undefined
  }

  async function selectFolder(recheck = false) {
    if (busy.value || pending.value) return
    await read(recheck ? 'Checking the Laravel folder…' : 'Choose a Laravel folder…', async (token) => {
      const path = recheck ? chosenPath.value : await invoke<string | null>('choose_project_directory')
      if (token !== readToken || !path) return
      chosenPath.value = path
      verifyFolder.value = true
      status.value = 'Checking the Laravel folder…'
      const result = await invoke<Candidate>('inspect_project_setup', { params: { path } })
      if (token !== readToken) return
      setCandidate(result)
    })
  }

  function selectOwner(value: Owner) {
    if (owner.value === value) return
    const previous = effectiveProvider.value
    owner.value = value
    if (previous !== effectiveProvider.value) clearDiscovery()
    review.value = undefined
  }

  function selectProvider(value: Provider) {
    if (provider.value === value) return
    provider.value = value
    clearDiscovery()
  }

  function editWorker() { configuredWorker = true }

  async function discover() {
    if (step.value !== 1 || !candidate.value || !effectiveProvider.value || reading.value) return
    const params = { root: candidate.value.root, provider: effectiveProvider.value, allow_bootstrap: true }
    clearDiscovery()
    await read('Reading Laravel configuration…', async (token) => {
      const result = await invoke<Discovery>('discover_project_setup', { params })
      if (token !== readToken) return
      discovery.value = result
      if (!configuredWorker && result.recommended_connection) {
        worker.connection = result.recommended_connection
        workerEnabled.value = true
      }
    })
  }

  async function prepareReview() {
    if (!draft.value || reading.value || busy.value || pending.value) return
    const params = draft.value
    const inputs = JSON.stringify(params)
    review.value = undefined
    await read('Checking setup…', async (token) => {
      const result = await invoke<Preview>('review_project_setup', { params })
      if (token !== readToken || inputs !== JSON.stringify(draft.value)) return
      review.value = result
      reviewInputs.value = inputs
      step.value = 3
    })
  }

  function invalidateReview() {
    if (step.value >= 4 || pending.value || busy.value) return
    const hadReview = !!review.value || step.value === 3
    clearDiscovery()
    if (hadReview) message.value = 'Connection changed. Review the setup again before saving.'
  }

  async function observeServices(defaultSelection: boolean) {
    const id = receipt.value?.result.project.id
    if (!id) return
    services.value = undefined
    await read('Checking current service status…', async (token) => {
      const result = await invoke<Services>('project_setup_services', { params: { id } })
      if (token !== readToken) return
      services.value = result
      for (const service of serviceOrder) {
        selection[service] = !launchUnavailable.value && result[service] === 'ready' && (defaultSelection || selection[service])
      }
    })
  }

  async function complete(value: FinishReceipt) {
    pending.value = undefined
    receipt.value = value
    step.value = 4
    horizonRequired.value = discovery.value?.horizon === 'detected'
    refresh()
    await observeServices(true)
  }

  async function finish() {
    if (!reviewCurrent.value || !review.value || busy.value || pending.value || reading.value) return
    const params = { reviewed: review.value.reviewed, idempotency_key: operationKey() }
    message.value = ''
    busy.value = true
    try {
      const value = await invoke<FinishReceipt>('finish_project_setup', { params })
      await complete(value)
    } catch (error) {
      const code = errorCode(error)
      if (code === 'uncertain') {
        pending.value = { kind: 'finish', key: params.idempotency_key }
        refresh()
      } else {
        message.value = problem(code)
        if (['root_changed', 'source_changed', 'duplicate_root', 'shared_watch_root'].includes(code)) verifyFolder.value = true
        if (verifyFolder.value || code === 'review_changed') review.value = undefined
      }
    } finally {
      busy.value = false
    }
  }

  function recordOutcome(outcome: Outcome) {
    outcomes.value = [...outcomes.value.filter(({ service }) => service !== outcome.service), outcome]
      .sort((a, b) => serviceOrder.indexOf(a.service) - serviceOrder.indexOf(b.service))
  }

  async function start() {
    if (!canStart.value || !services.value || reading.value) return
    const { fence } = services.value
    const selected = serviceOrder.filter((service) => selection[service] && services.value?.[service] === 'ready')
    const authorized = allowHorizon.value
    allowHorizon.value = false
    busy.value = true
    message.value = ''
    try {
      for (const service of selected) {
        const key = operationKey()
        const params = { fence, service, key, allow_horizon: service === 'workers' && authorized }
        try {
          await invoke('start_project_setup_service', { params })
          recordOutcome({ service, text: 'Start accepted. Check Overview for observed state.', failed: false })
        } catch (error) {
          const code = errorCode(error)
          if (code === 'uncertain') {
            pending.value = { kind: 'start', key, service }
            break
          }
          if (code === 'horizon') horizonRequired.value = true
          recordOutcome({ service, text: problem(code), failed: true })
        }
      }
      refresh()
      if (!pending.value) await observeServices(false)
    } finally {
      busy.value = false
    }
  }

  async function checkReceipt() {
    const current = pending.value
    if (!current || busy.value || reading.value) return
    recoveryChecked.value = false
    await read('Looking up the original receipt…', async (token) => {
      if (current.kind === 'finish') {
        const value = await invoke<FinishReceipt | null>('reconcile_project_setup', { key: current.key })
        if (token !== readToken) return
        if (value) await complete(value)
      } else {
        const value = await invoke('reconcile_project_action', { key: current.key, discard: false })
        if (token !== readToken) return
        if (value) {
          recordOutcome({ service: current.service, text: 'Start receipt recovered. Check Overview for observed state.', failed: false })
          pending.value = undefined
          refresh()
          await observeServices(false)
        }
      }
      if (pending.value && token === readToken) message.value = 'No committed receipt was found. The request may still complete. Check current registration or service status before taking any further action.'
    })
  }

  async function checkCurrent() {
    const current = pending.value
    if (!current || busy.value || reading.value || !candidate.value) return
    recoveryChecked.value = false
    if (current.kind === 'start') {
      await observeServices(false)
      if (services.value && pending.value === current) recoveryChecked.value = true
      return
    }
    const path = candidate.value.root.path
    await read('Checking current registration…', async (token) => {
      const value = await invoke<Candidate>('inspect_project_setup', { params: { path } })
      if (token !== readToken) return
      recoveryProject.value = value.existing_project
      recoveryChecked.value = true
    })
  }

  return {
    step, candidate, chosenPath, owner, name, provider, effectiveProvider, worker, workerEnabled, scheduler, watching,
    explicitQueues, queues, advanced, discovery, review, reviewCurrent, receipt, services, selection, outcomes, pending,
    status, message, reading, busy, recoveryChecked, recoveryProject, verifyFolder, validProject, validSetup, canStart, launchUnavailable,
    horizonRequired, allowHorizon, selectFolder, selectOwner, selectProvider, go, discover, prepareReview, finish, start,
    checkReceipt, checkCurrent, observeServices, invalidateReview, ignoreReads, editWorker,
  }
}
