import { createCleanUI } from '@itguy614/clean-ui'
import { invoke } from '@tauri-apps/api/core'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createApp, effectScope, h, nextTick, ref } from 'vue'
import ProjectOnboarding from './ProjectOnboarding.vue'
import { type Candidate, type Discovery, useOnboarding } from './setup'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
const ipc = vi.mocked(invoke)
let cleanup: (() => void) | undefined
beforeEach(() => ipc.mockReset())
afterEach(() => cleanup?.())

const root = { path: '/tmp/Monorepo/App With Spaces', identity: 'pinned-root' }
const candidate: Candidate = {
  root, name: 'App With Spaces', preferred_provider: 'herd', providers: ['herd', 'system'],
  existing_project: null, blockers: [], source: { state: 'missing' }, portable: null,
}
const discovery: Discovery = {
  runtime: { provider: 'herd', path: '/php' }, php_version: '8.4.28', laravel_version: '13.43.0',
  connections: { default: 'jobs', connections: [{ name: 'jobs', driver: 'database' }] },
  default_queue: 'mail', recommended_connection: 'jobs', suggestions: null,
  horizon: 'not_detected', problem: null,
}
const manifest = { name: 'App With Spaces', php: { provider: 'herd' }, workers: [],
  scheduler: null, watch: { enabled: false, include: [], exclude: [] } } as const
const reviewed = { fence: { daemon_id: 'daemon', setup_hash: 'hash' }, draft: { marker: 'exact-reviewed-draft' } }
const preview = { effective: manifest, warnings: [], reviewed }
const finish = { operation_id: 'operation', result: { project: { id: 'project', name: manifest.name, path: root.path, provider: 'herd' },
  workers: [], scheduler: null } }
const services = { fence: { project_id: 'project', daemon_id: 'daemon', project_revision: 1, workers: [], scheduler: null },
  workers: 'ready', scheduler: 'ready' }

function flow() {
  const scope = effectScope()
  cleanup = () => scope.stop()
  return scope.run(() => useOnboarding(vi.fn()))!
}
async function select(setup: ReturnType<typeof flow>, result: Candidate = candidate) {
  ipc.mockResolvedValueOnce(root.path).mockResolvedValueOnce(result)
  await setup.selectFolder()
}
async function review(setup: ReturnType<typeof flow>) {
  setup.go(2)
  ipc.mockResolvedValueOnce(preview)
  await setup.prepareReview()
}
async function complete(setup: ReturnType<typeof flow>, discovered?: Discovery) {
  await select(setup)
  if (discovered) {
    setup.go(1)
    ipc.mockResolvedValueOnce(discovered)
    await setup.discover()
  }
  await review(setup)
  ipc.mockResolvedValueOnce(finish).mockResolvedValueOnce(services)
  await setup.finish()
}

it('cancels the picker without inspecting and rejects a canonical duplicate without mutation', async () => {
  const setup = flow()
  ipc.mockResolvedValueOnce(null)
  await setup.selectFolder()
  expect(ipc).toHaveBeenCalledExactlyOnceWith('choose_project_directory')
  await select(setup, { ...candidate, existing_project: 'existing', blockers: ['duplicate_root'] })
  expect(setup.validProject.value).toBe(false)
  await setup.prepareReview()
  expect(ipc).toHaveBeenCalledTimes(3)
})

it('only discovers after explicit consent and saves dynamic connection-default queue semantics', async () => {
  const setup = flow()
  await select(setup)
  setup.go(1)
  expect(ipc).toHaveBeenCalledTimes(2)
  ipc.mockResolvedValueOnce(discovery)
  await setup.discover()
  expect(ipc).toHaveBeenLastCalledWith('discover_project_setup', {
    params: { root, provider: 'herd', allow_bootstrap: true },
  })
  expect(setup.discovery.value?.default_queue).toBe('mail')
  expect(setup.workerEnabled.value).toBe(true)
  await review(setup)
  expect(ipc).toHaveBeenLastCalledWith('review_project_setup', { params: {
    root, source: { state: 'missing' },
    settings: { owner: 'local', name: manifest.name, provider: 'herd', scheduler: false, watching: false,
      worker: expect.objectContaining({ connection: 'jobs', queues: [], instances: 1, crash_restart: 'on_failure' }) },
  } })
  setup.go(2)
  setup.explicitQueues.value = true
  setup.queues.value = 'urgent, mail'
  expect(setup.reviewCurrent.value).toBe(false)
  await review(setup)
  expect(ipc).toHaveBeenLastCalledWith('review_project_setup', { params: expect.objectContaining({
    settings: expect.objectContaining({ worker: expect.objectContaining({ queues: ['urgent', 'mail'] }) }),
  }) })
})

it.each(['sync', 'null', 'custom'])('offers no inferred worker for a %s driver', async (driver) => {
  const setup = flow()
  await select(setup)
  setup.go(1)
  ipc.mockResolvedValueOnce({ ...discovery, recommended_connection: null, connections: {
    default: 'custom', connections: [{ name: 'custom', driver }],
  } })
  await setup.discover()
  expect(setup.workerEnabled.value).toBe(false)
  await review(setup)
  expect(ipc).toHaveBeenLastCalledWith('review_project_setup', { params: expect.objectContaining({
    settings: expect.objectContaining({ worker: null, scheduler: false, watching: false }),
  }) })
})

it('keeps Horizon queues external by default and preserves a deliberate manual worker and scheduler', async () => {
  const setup = flow()
  await select(setup)
  setup.go(1)
  // Older daemons can return a recommendation alongside detected Horizon.
  ipc.mockResolvedValueOnce({ ...discovery, horizon: 'detected' })
  await setup.discover()
  expect(setup.discovery.value?.connections?.default).toBe('jobs')
  expect(setup.workerEnabled.value).toBe(false)
  expect(setup.worker.connection).toBe('')
  setup.scheduler.value = true
  await review(setup)
  expect(ipc).toHaveBeenLastCalledWith('review_project_setup', { params: expect.objectContaining({
    settings: expect.objectContaining({ worker: null, scheduler: true }),
  }) })
  setup.editWorker()
  setup.workerEnabled.value = true
  setup.worker.connection = 'deliberate'
  await review(setup)
  expect(ipc).toHaveBeenLastCalledWith('review_project_setup', { params: expect.objectContaining({
    settings: expect.objectContaining({ worker: expect.objectContaining({ connection: 'deliberate' }), scheduler: true }),
  }) })
})

it('ignores discovery that finishes after leaving and changing provider, then allows manual review on busy', async () => {
  const setup = flow()
  await select(setup)
  setup.go(1)
  let release!: (result: Discovery) => void
  ipc.mockImplementationOnce(() => new Promise((resolve) => { release = resolve }))
  const abandoned = setup.discover()
  setup.go(0)
  setup.selectProvider('system')
  setup.go(1)
  ipc.mockRejectedValueOnce({ kind: 'rejected', reason: 'discovery_busy' })
  await setup.discover()
  release(discovery)
  await abandoned
  expect(setup.discovery.value).toBeUndefined()
  expect(setup.message.value).toContain('discovery is busy')
  await review(setup)
  expect(ipc).toHaveBeenLastCalledWith('review_project_setup', { params: expect.objectContaining({
    settings: expect.objectContaining({ provider: 'system', worker: null }),
  }) })
})

it.each(['source change', 'provider change', 'same-folder reinspection'] as const)(
  'clears automatic recommendations and keeps deliberate edits after %s',
  async (change) => {
    const setup = flow()
    await select(setup)
    const invalidate = async () => {
      setup.go(0)
      if (change === 'provider change') {
        setup.selectProvider(setup.provider.value === 'herd' ? 'system' : 'herd')
      } else {
        const source = change === 'source change'
          ? { state: 'unattached' as const, hash: setup.candidate.value?.source.state === 'missing' ? 'first' : 'second' }
          : candidate.source
        ipc.mockResolvedValueOnce({ ...candidate, source })
        await setup.selectFolder(true)
        if (change === 'source change') setup.selectOwner('local')
      }
    }
    setup.go(1)
    ipc.mockResolvedValueOnce(discovery)
    await setup.discover()
    expect(setup.worker.connection).toBe('jobs')
    expect(setup.workerEnabled.value).toBe(true)

    await invalidate()
    expect(setup.discovery.value).toBeUndefined()
    expect(setup.worker.connection).toBe('')
    expect(setup.workerEnabled.value).toBe(false)

    setup.editWorker()
    setup.workerEnabled.value = true
    setup.worker.connection = 'manual'
    setup.worker.instances = 2
    await invalidate()
    expect(setup.workerEnabled.value).toBe(true)
    expect(setup.worker).toMatchObject({ connection: 'manual', instances: 2 })
  },
)

it('records an explicit portable ownership decision and requires a new choice when its source changes', async () => {
  const setup = flow()
  const portable = { ...manifest, workers: [], php: { provider: 'system' as const }, watch: { enabled: true, include: [], exclude: [] } }
  const file = { ...candidate, source: { state: 'unattached' as const, hash: 'first' }, portable }
  await select(setup, file)
  expect(setup.validProject.value).toBe(false)
  setup.selectOwner('portable')
  expect(setup.effectiveProvider.value).toBe('system')
  setup.go(1)
  ipc.mockResolvedValueOnce({ ...discovery, horizon: 'detected' })
  await setup.discover()
  await review(setup)
  expect(ipc).toHaveBeenLastCalledWith('review_project_setup', { params: {
    root, source: { state: 'valid', hash: 'first' }, settings: { owner: 'portable' },
  } })
  ipc.mockRejectedValueOnce({ kind: 'rejected', reason: 'source_changed' })
  await setup.finish()
  expect(setup.verifyFolder.value).toBe(true)
  expect(setup.reviewCurrent.value).toBe(false)
  setup.go(0)
  ipc.mockResolvedValueOnce({ ...file, source: { state: 'unattached', hash: 'second' } })
  await setup.selectFolder(true)
  expect(setup.owner.value).toBe('')
  expect(setup.validProject.value).toBe(false)
})

it('retains the exact Finish UUID and fence and uses read-only lookup after a lost reply', async () => {
  const setup = flow()
  await select(setup)
  await review(setup)
  ipc.mockRejectedValueOnce({ kind: 'uncertain' })
  await setup.finish()
  const first = setup.pending.value!.key
  expect(ipc).toHaveBeenLastCalledWith('finish_project_setup', { params: { reviewed, idempotency_key: first } })
  await setup.finish()
  ipc.mockResolvedValueOnce(null)
  await setup.checkReceipt()
  expect(ipc).toHaveBeenLastCalledWith('reconcile_project_setup', { key: first })
  expect(setup.pending.value?.key).toBe(first)
  expect(setup.message.value).toContain('may still complete')
  ipc.mockResolvedValueOnce({ ...candidate, existing_project: 'possible' })
  await setup.checkCurrent()
  expect(setup.recoveryProject.value).toBe('possible')
  expect(setup.receipt.value).toBeUndefined()
  ipc.mockResolvedValueOnce(finish).mockResolvedValueOnce(services)
  await setup.checkReceipt()
  expect(setup.step.value).toBe(4)
  expect(setup.pending.value).toBeUndefined()
  expect(ipc.mock.calls.filter(([method]) => method === 'finish_project_setup')).toHaveLength(1)
  expect(ipc.mock.calls.some(([method]) => method === 'start_project_setup_service')).toBe(false)
})

it('requires independent Horizon authorization and reports a worker rejection alongside scheduler acceptance', async () => {
  const setup = flow()
  await complete(setup, { ...discovery, horizon: 'detected' })
  expect(setup.canStart.value).toBe(false)
  setup.allowHorizon.value = true
  ipc.mockRejectedValueOnce({ kind: 'rejected', reason: 'php_unavailable' })
    .mockResolvedValueOnce({ operation_id: 'scheduler-start' })
    .mockResolvedValueOnce({ ...services, scheduler: 'already_requested' })
  await setup.start()
  const starts = ipc.mock.calls.filter(([method]) => method === 'start_project_setup_service').map(([, params]) => params)
  expect(starts).toEqual([
    { params: { fence: services.fence, service: 'workers', allow_horizon: true, key: expect.any(String) } },
    { params: { fence: services.fence, service: 'scheduler', allow_horizon: false, key: expect.any(String) } },
  ])
  expect(setup.outcomes.value.map(({ failed }) => failed)).toEqual([true, false])
  expect(setup.allowHorizon.value).toBe(false)
})

it('lets an explicit start retry previously unavailable PHP and retains typed failures', async () => {
  const setup = flow()
  await complete(setup, { ...discovery, runtime: null, php_version: null, connections: null,
    recommended_connection: null, problem: 'herd_unavailable' })
  expect(setup.receipt.value).toBeDefined()
  expect(setup.discoveryPhpFailed.value).toBe(true)
  expect(setup.selection).toEqual({ workers: true, scheduler: true })
  setup.selection.workers = false
  expect(setup.canStart.value).toBe(true)
  ipc.mockRejectedValueOnce({ kind: 'rejected', reason: 'php_unavailable' }).mockResolvedValueOnce(services)
  await setup.start()
  expect(setup.outcomes.value).toEqual([{ service: 'scheduler', text: 'Saved PHP could not be resolved. Check PHP in project Settings.', failed: true }])

  ipc.mockResolvedValueOnce({ operation_id: 'scheduler-start' })
    .mockResolvedValueOnce({ ...services, scheduler: 'already_requested' })
  await setup.start()
  expect(setup.outcomes.value[0]).toMatchObject({ service: 'scheduler', failed: false })
  expect(ipc.mock.calls.filter(([method]) => method === 'start_project_setup_service').map(([, args]) => args)).toEqual([
    { params: { fence: services.fence, service: 'scheduler', allow_horizon: false, key: expect.any(String) } },
    { params: { fence: services.fence, service: 'scheduler', allow_horizon: false, key: expect.any(String) } },
  ])
})

it('pauses the second service after an uncertain launch and only looks up the first receipt', async () => {
  const setup = flow()
  await complete(setup)
  ipc.mockRejectedValueOnce({ kind: 'uncertain' })
  await setup.start()
  const key = setup.pending.value!.key
  expect(setup.pending.value).toMatchObject({ kind: 'start', service: 'workers' })
  await setup.start()
  ipc.mockResolvedValueOnce({ project_id: 'project', operation_id: key })
    .mockResolvedValueOnce({ ...services, workers: 'already_requested' })
  await setup.checkReceipt()
  expect(ipc).toHaveBeenCalledWith('reconcile_project_action', { key, discard: false })
  expect(ipc.mock.calls.filter(([method]) => method === 'start_project_setup_service')).toHaveLength(1)
  expect(setup.outcomes.value[0].service).toBe('workers')
})

function mount(supported = true, onUnresolved = vi.fn()) {
  const root = document.createElement('div')
  document.body.append(root)
  const origin = document.createElement('button')
  document.body.append(origin)
  origin.focus()
  const show = ref(true)
  const app = createApp({ setup: () => () => show.value ? h(ProjectOnboarding, {
    origin, supported, active: true, connected: true, onUnresolved, onClose: () => { show.value = false },
  }) : null })
  app.use(createCleanUI()).mount(root)
  cleanup = () => { app.unmount(); root.remove(); origin.remove() }
  return origin
}
const dialog = () => document.querySelector('[role=dialog]')
function button(label: string) {
  return [...document.querySelectorAll<HTMLButtonElement>('[role=dialog] button')].find((node) => node.textContent?.trim() === label)
}
async function click(label: string) {
  await vi.waitFor(() => expect(button(label)?.disabled, label).toBe(false))
  // Deliver the click on a new event turn after Vue attaches the step's listeners.
  await new Promise((resolve) => setTimeout(resolve, 0))
  button(label)!.click()
  await nextTick()
}

it('renders named and non-clickable steps, preserves native picker cancel and restores Add project focus', async () => {
  const origin = mount()
  await vi.waitFor(() => expect(dialog()?.getAttribute('aria-labelledby')).toBe('roost-setup-title'))
  expect(button('Discovery')).toBeUndefined()
  expect(button('Completion')).toBeUndefined()
  expect(button('Continue')?.disabled).toBe(true)
  ipc.mockResolvedValueOnce(null)
  await click('Choose folder…')
  expect(ipc).toHaveBeenCalledExactlyOnceWith('choose_project_directory')
  await click('Cancel')
  await vi.waitFor(() => expect(dialog()).toBeNull())
  expect(document.activeElement).toBe(origin)
})

it('opens the Discovery step without executing code and focuses its heading using keyboard navigation', async () => {
  ipc.mockResolvedValueOnce(root.path).mockResolvedValueOnce(candidate)
  mount()
  await click('Choose folder…')
  await click('Continue')
  await vi.waitFor(() => expect(document.activeElement?.textContent?.trim()).toBe('Laravel discovery'))
  expect(dialog()?.textContent).toContain('can run code from this project')
  expect(ipc).toHaveBeenCalledTimes(2)
  await click('Continue manually')
  await vi.waitFor(() => expect(dialog()?.textContent).toContain('Services to configure'))
  expect(dialog()?.textContent).not.toContain('Advanced worker settings')
  await click('Cancel')
  expect(ipc).toHaveBeenCalledTimes(2)
})

it('explains incompatible daemons without probing or falling back to legacy registration', async () => {
  mount(false)
  await vi.waitFor(() => expect(dialog()?.textContent).toContain('Update the Roost daemon'))
  expect(button('Choose folder…')).toBeUndefined()
  expect(button('Continue')?.disabled).toBe(true)
  expect(ipc).not.toHaveBeenCalled()
})

it('explains scheduler-only startup and starts only the explicitly selected scheduler without Horizon approval', async () => {
  ipc.mockResolvedValueOnce(root.path).mockResolvedValueOnce(candidate)
    .mockResolvedValueOnce({ ...discovery, horizon: 'detected' })
    .mockResolvedValueOnce(preview).mockResolvedValueOnce(finish).mockResolvedValueOnce(services)
  mount()
  await click('Choose folder…')
  await click('Continue')
  await click('Run discovery')
  await vi.waitFor(() => expect(dialog()?.textContent).toContain('Keep using Horizon for queues.'))
  await click('Continue to setup')
  expect(dialog()?.textContent).toContain('leave the worker profile off')
  await click('Review setup')
  await click('Finish')
  await vi.waitFor(() => expect(dialog()?.textContent).toContain('Uncheck to start only the scheduler.'))
  expect(button('Start services')?.disabled).toBe(true)
  const workers = dialog()?.querySelector<HTMLElement>('[aria-label="Services to start"] [role="checkbox"]')
  expect(workers?.getAttribute('aria-checked')).toBe('true')
  workers!.focus()
  workers!.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true, cancelable: true }))
  ipc.mockResolvedValueOnce({ operation_id: 'scheduler-start' })
    .mockResolvedValueOnce({ ...services, scheduler: 'already_requested' })
  await click('Start services')
  await vi.waitFor(() => expect(dialog()?.textContent).toContain('Scheduler · Start accepted.'))
  expect(ipc.mock.calls.filter(([method]) => method === 'start_project_setup_service')).toEqual([
    ['start_project_setup_service', { params: { fence: services.fence, service: 'scheduler', allow_horizon: false, key: expect.any(String) } }],
  ])
})

it('explains the receipt tradeoff before leaving and emits an unresolved warning after checking registration', async () => {
  const unresolved = vi.fn()
  ipc.mockResolvedValueOnce(root.path).mockResolvedValueOnce(candidate)
    .mockResolvedValueOnce(preview).mockRejectedValueOnce({ kind: 'uncertain' }).mockResolvedValueOnce(candidate)
  mount(true, unresolved)
  await click('Choose folder…')
  await click('Continue')
  await click('Continue manually')
  await click('Review setup')
  await click('Finish')
  await vi.waitFor(() => expect(dialog()?.textContent).toContain('Setup unconfirmed'))
  expect(button('Return to Dashboard')).toBeUndefined()
  await click('Check registration')
  expect(ipc).toHaveBeenLastCalledWith('inspect_project_setup', { params: { path: root.path } })
  await vi.waitFor(() => expect(dialog()?.textContent).toContain('The original request may still complete.'))
  expect(dialog()?.textContent).toContain('Later changes can make it unavailable through this wizard.')
  await click('Return to Dashboard')
  expect(unresolved).toHaveBeenCalledExactlyOnceWith(root.path, 'Finish setup')
  expect(ipc.mock.calls.filter(([method]) => method === 'finish_project_setup')).toHaveLength(1)
})
