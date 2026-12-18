import { createCleanUI } from '@itguy614/clean-ui'
import { invoke } from '@tauri-apps/api/core'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createApp, nextTick, reactive } from 'vue'
import ProjectControls from './ProjectControls.vue'
import type { ProjectRow } from './dashboard'
import { type ProjectDetail, type Slot, type WorkerProfile, useProjectOperations } from './projectOperations'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
const ipc = vi.mocked(invoke)
beforeEach(() => ipc.mockReset())

const project: ProjectRow = {
  id: 'dispatch', name: 'Dispatch', path: '/tmp/Dispatch',
  desired_state: 'running', observed: { state: 'unavailable' },
}
const profile: WorkerProfile = {
  id: 'profile', name: 'Default', connection: 'database', queues: [], desired_instances: 1, enabled: true,
  revision: 1, sleep_seconds: 3, tries: 1, timeout_seconds: 60, graceful_stop_seconds: 15,
  crash_restart: 'on_failure', code_restart: 'never', notifications: false,
}
const capabilities = [
  'provider.resolvePhp', 'project.start', 'project.stop', 'project.restart',
  'scheduler.start', 'scheduler.stop', 'scheduler.restart', 'project.remove',
]

let unmount: (() => void) | undefined

function mount(workers: Slot[] | null, process: Slot | null, desired: 'stopped' | 'running' = 'running', overrides: Partial<ProjectDetail> = {},
  notificationCrash?: { reportId: string; source: 'workers' | 'scheduler'; requestId: number }) {
  const root = document.createElement('div')
  document.body.append(root)
  const detail: ProjectDetail = reactive({
    watch_enabled: false, connections: null, revision: 1, provider: 'system',
    autostart: false, config_owner: 'local', profiles: [profile], workers, worker_phase: null,
    scheduler: { configured: true, enabled: true, desired_state: desired, process },
    watch: null, capabilities, ...overrides,
  })
  const operations = useProjectOperations(vi.fn(), vi.fn())
  const props = reactive({ project: { ...project, desired_state: desired }, detail, locked: false, operations, notificationCrash })
  const app = createApp(ProjectControls, props)
  app.use(createCleanUI()).mount(root)
  unmount = () => { app.unmount(); root.remove() }
  return {
    root,
    detail,
    props,
    text: root.textContent,
    button: (name: string) => [...root.querySelectorAll('button')].find((item) => item.textContent?.trim() === name),
    tab: async (label: string) => {
      const tab = [...root.querySelectorAll<HTMLElement>('[role=tab]')].find((item) => item.textContent?.trim() === label)
      tab?.click()
      await nextTick()
    },
    menuItem: async (label: string, action: string) => {
      const trigger = [...root.querySelectorAll('button')].find((item) => item.getAttribute('aria-label') === label)!
      trigger.click()
      await nextTick()
      const menu = document.getElementById(trigger.getAttribute('aria-controls') ?? '')
      return [...(menu?.querySelectorAll<HTMLElement>('[role=menuitem]') ?? [])]
        .find((item) => item.textContent?.trim() === action)
    },
    toggle: (name: string) => [...root.querySelectorAll<HTMLElement>('[role=switch]')].find((item) =>
      (document.getElementById(item.getAttribute('aria-labelledby') ?? '')?.textContent ?? item.textContent)?.trim() === name)!,
  }
}
afterEach(() => unmount?.())

it.each([null, []])('allows Stop based on running intent even without worker slots or a scheduler process (%j)', (slots) => {
  const view = mount(slots, null)
  expect(view.button('Stop workers')?.disabled).toBe(false)
  expect(view.button('Stop scheduler')?.disabled).toBe(false)
  expect(view.button('Start workers')).toBeUndefined()
  expect(view.button('Start scheduler')).toBeUndefined()
  expect(view.button('Remove project')?.disabled).toBe(true)
  expect(view.text).toContain('Unavailable')
  expect(view.text).toContain('No observed process')
})

it('shows scheduler and watcher observations in Overview and keeps Settings focused on switches', async () => {
  const view = mount([], { id: 'slot', profile_id: 'profile', state: 'running', recovery_blocked: false }, 'running', {
    watch: { state: 'watching', pending: true, shared: [{ group_id: 'group', path: 'shared', state: 'watching' }] },
    watch_enabled: true,
  })
  await nextTick()
  expect([...view.root.querySelectorAll('[role=tab]')].map((tab) => tab.textContent?.trim())).toEqual(['Overview', 'Workers', 'Diagnostics', 'Settings'])
  const overview = view.root.querySelector('[aria-label="Scheduler status"]')?.closest('[role=tabpanel]')
  expect(overview?.textContent).toMatch(/Running\s*· Running requested/)
  expect(overview?.querySelector('[aria-label="Watch status"]')?.textContent).toContain('Change batch pending')
  expect(overview?.textContent).toContain('shared · watching')

  await view.tab('Settings')
  const settings = view.toggle('Daemon autostart').closest('[role=tabpanel]')
  expect(settings).not.toBe(overview)
  expect(settings?.querySelector('[aria-label="Scheduler status"], [aria-label="Watch status"]')).toBeNull()
  expect(settings?.textContent).not.toContain('Change batch pending')
  expect(settings?.textContent).not.toContain('Running requested')
  expect(settings?.textContent).toContain('Scheduler configuration')
})

it('keeps the successfully opened Diagnostics tab selected when App consumes the crash request', async () => {
  const view = mount([], null, 'running', {}, { reportId: 'report-a', source: 'workers', requestId: 1 })
  await vi.waitFor(() => expect([...view.root.querySelectorAll<HTMLElement>('[role=tab]')]
    .find((tab) => tab.textContent?.trim() === 'Diagnostics')?.getAttribute('aria-selected')).toBe('true'))

  view.props.notificationCrash = undefined
  await nextTick()
  expect([...view.root.querySelectorAll<HTMLElement>('[role=tab]')]
    .find((tab) => tab.textContent?.trim() === 'Diagnostics')?.getAttribute('aria-selected')).toBe('true')
})

it.each(['starting', 'stopping', 'backoff', 'failed'] as const)('keeps Stop available during %s and gates restart independently', async (state) => {
  const slot = { id: 'slot', profile_id: 'profile', state, recovery_blocked: false }
  const view = mount([slot], slot)
  expect(view.button('Stop workers')?.disabled).toBe(false)
  expect(view.button('Stop scheduler')?.disabled).toBe(false)
  expect((await view.menuItem('Worker actions', 'Restart workers'))?.getAttribute('aria-disabled') === 'true').toBe(state === 'starting' || state === 'stopping')
  expect((await view.menuItem('Scheduler actions', 'Restart scheduler'))?.getAttribute('aria-disabled') === 'true').toBe(state === 'starting' || state === 'stopping')
  expect(view.text).toMatch(/Starting|Stopping|Waiting to retry|Failed/)
})

it('shows an unresolved recovery block and disables launches without removing Stop', async () => {
  const blocked: Slot = { id: 'slot', profile_id: 'profile', state: 'failed', recovery_blocked: true }
  const view = mount([blocked], blocked)
  expect((await view.menuItem('Worker actions', 'Restart workers'))?.getAttribute('aria-disabled') === 'true').toBe(true)
  expect((await view.menuItem('Scheduler actions', 'Restart scheduler'))?.getAttribute('aria-disabled') === 'true').toBe(true)
  expect(view.button('Stop workers')?.disabled).toBe(false)
  expect(view.button('Stop scheduler')?.disabled).toBe(false)
  expect(view.text).toMatch(/Worker launch is blocked/)
  expect(view.text).toMatch(/Scheduler launch is blocked/)
})

it('turns off saved scheduler intent even when there is no observed process', async () => {
  ipc.mockResolvedValue({ project_id: 'dispatch', operation_id: 'op' })
  const view = mount([], null)
  view.button('Stop scheduler')!.click()
  expect(ipc).toHaveBeenCalledWith('project_action', {
    action: { kind: 'stop_scheduler', id: 'dispatch' }, key: expect.any(String),
  })
})

it('opens worker creation and queue discovery together without starting a mutation', async () => {
  ipc.mockResolvedValue({ connections: { default: 'database', connections: [], observed_at: 1 }, suggestions: null })
  const view = mount([], null, 'stopped', { capabilities: [...capabilities, 'worker.profile.create', 'queue.discover'] })
  await nextTick()
  await view.tab('Workers')
  expect(document.querySelector('[aria-label="New worker profile"]')).toBeNull()
  view.button('New profile…')!.click()
  await nextTick()
  const dialog = document.querySelector('[role=dialog]')!
  expect(dialog.textContent).toContain('Connection name')
  const discover = [...dialog.querySelectorAll('button')].find((button) => button.textContent?.trim() === 'Discover queue connections')!
  discover.click()
  expect(ipc).toHaveBeenCalledExactlyOnceWith('discover_project_queues', { id: 'dispatch', provider: null })
})

it('blocks submission of an open profile draft when configuration becomes file-owned', async () => {
  const view = mount([], null, 'stopped', { capabilities: [...capabilities, 'worker.profile.create'] })
  await view.tab('Workers')
  view.button('New profile…')!.click()
  await nextTick()
  const dialog = document.querySelector('[role=dialog]')!
  for (const [label, value] of [['Profile name', 'Mail'], ['Connection name', 'database']] as const) {
    const input = [...dialog.querySelectorAll('label')].find((element) => element.textContent?.trim() === label)!.querySelector('input')!
    input.value = value
    input.dispatchEvent(new Event('input', { bubbles: true }))
  }
  await nextTick()
  const submit = dialog.querySelector<HTMLButtonElement>('button[type=submit]')!
  expect(submit.disabled).toBe(false)
  view.detail.config_owner = 'file'
  await nextTick()
  expect(submit.disabled).toBe(true)
  dialog.querySelector('form')!.dispatchEvent(new Event('submit', { cancelable: true }))
  expect(ipc).not.toHaveBeenCalled()
})

it.each([
  ['Watch project files', { kind: 'watch', enabled: true }],
  ['Daemon autostart', { kind: 'set_autostart', enabled: true }],
] as const)('sends the saved project revision when changing %s', async (label, action) => {
  ipc.mockResolvedValue({ project_id: 'dispatch', operation_id: 'op' })
  const view = mount([], null, 'stopped', {
    revision: 7, watch: { state: 'disabled', pending: false },
    capabilities: [...capabilities, 'watch.enable', 'project.setAutostart'],
  })
  await view.tab('Settings')
  const toggle = view.toggle(label)
  expect(toggle.getAttribute('aria-checked')).toBe('false')
  toggle.click()
  expect(ipc).toHaveBeenCalledWith('project_action', {
    action: { ...action, id: 'dispatch', revision: 7 }, key: expect.any(String),
  })
})
