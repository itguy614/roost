import { createCleanUI } from '@itguy614/clean-ui'
import { invoke } from '@tauri-apps/api/core'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createApp, nextTick } from 'vue'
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

function mount(workers: Slot[] | null, process: Slot | null, desired: 'stopped' | 'running' = 'running', overrides: Partial<ProjectDetail> = {}) {
  const root = document.createElement('div')
  document.body.append(root)
  const detail: ProjectDetail = {
    watch_enabled: false, connections: null, revision: 1, provider: 'system',
    autostart: false, config_owner: 'local', profiles: [profile], workers, worker_phase: null,
    scheduler: { configured: true, enabled: true, desired_state: desired, process },
    watch: null, capabilities, ...overrides,
  }
  const operations = useProjectOperations(vi.fn(), vi.fn())
  const app = createApp(ProjectControls, { project: { ...project, desired_state: desired }, detail, locked: false, operations })
  app.use(createCleanUI()).mount(root)
  unmount = () => { app.unmount(); root.remove() }
  return {
    root,
    text: root.textContent,
    button: (name: string) => [...root.querySelectorAll('button')].find((item) => item.textContent?.trim() === name),
    settings: async () => {
      const tab = [...root.querySelectorAll<HTMLElement>('[role=tab]')].find((item) => item.textContent?.trim() === 'Settings')
      tab?.click()
      await nextTick()
    },
    toggle: (name: string) => [...root.querySelectorAll<HTMLElement>('[role=switch]')].find((item) =>
      (document.getElementById(item.getAttribute('aria-labelledby') ?? '')?.textContent ?? item.textContent)?.trim() === name)!,
  }
}
afterEach(() => unmount?.())

it.each([null, []])('allows Stop based on running intent even without worker slots or a scheduler process (%j)', (slots) => {
  const view = mount(slots, null)
  expect(view.button('Stop workers')?.disabled).toBe(false)
  expect(view.toggle('Run scheduler').getAttribute('aria-checked')).toBe('true')
  expect(view.toggle('Run scheduler').getAttribute('aria-disabled')).not.toBe('true')
  expect(view.button('Start workers')).toBeUndefined()
  expect(view.button('Start scheduler')).toBeUndefined()
  expect(view.button('Remove project')?.disabled).toBe(true)
  expect(view.text).toMatch(/Worker observations are unavailable|No observed worker slots/)
  expect(view.text).toContain('No observed process')
})

it('shows scheduler and watcher observations in Overview and keeps Settings focused on switches', async () => {
  const view = mount([], { id: 'slot', profile_id: 'profile', state: 'running', recovery_blocked: false }, 'running', {
    watch: { state: 'watching', pending: true, shared: [{ group_id: 'group', path: 'shared', state: 'watching' }] },
    watch_enabled: true,
  })
  await nextTick()
  expect([...view.root.querySelectorAll('[role=tab]')].map((tab) => tab.textContent?.trim())).toEqual(['Overview', 'Workers', 'Settings'])
  const overview = view.root.querySelector('[aria-label="Scheduler status"]')?.closest('[role=tabpanel]')
  expect(overview?.textContent).toMatch(/Running requested\s*· running/)
  expect(overview?.querySelector('[aria-label="Watch status"]')?.textContent).toContain('Change batch pending')
  expect(overview?.textContent).toContain('shared · watching')

  await view.settings()
  const settings = view.toggle('Run scheduler').closest('[role=tabpanel]')
  expect(settings).not.toBe(overview)
  expect(settings?.querySelector('[aria-label="Scheduler status"], [aria-label="Watch status"]')).toBeNull()
  expect(settings?.textContent).not.toContain('Change batch pending')
  expect(settings?.textContent).not.toContain('Running requested')
  expect(view.toggle('Run scheduler').getAttribute('aria-checked')).toBe('true')
})

it.each(['starting', 'stopping', 'backoff', 'failed'] as const)('keeps Stop available during %s and gates restart independently', (state) => {
  const slot = { id: 'slot', profile_id: 'profile', state, recovery_blocked: false }
  const view = mount([slot], slot)
  expect(view.button('Stop workers')?.disabled).toBe(false)
  expect(view.toggle('Run scheduler').getAttribute('aria-disabled')).not.toBe('true')
  expect(view.button('Restart workers')?.disabled).toBe(state === 'starting' || state === 'stopping')
  expect(view.button('Restart scheduler')?.disabled).toBe(state === 'starting' || state === 'stopping')
  expect(view.text).toContain(state)
})

it('shows an unresolved recovery block and disables launches without removing Stop', () => {
  const blocked: Slot = { id: 'slot', profile_id: 'profile', state: 'failed', recovery_blocked: true }
  const view = mount([blocked], blocked)
  expect(view.button('Restart workers')?.disabled).toBe(true)
  expect(view.button('Restart scheduler')?.disabled).toBe(true)
  expect(view.button('Stop workers')?.disabled).toBe(false)
  expect(view.toggle('Run scheduler').getAttribute('aria-disabled')).not.toBe('true')
  expect(view.text).toMatch(/Worker launch is blocked/)
  expect(view.text).toMatch(/Scheduler launch is blocked/)
})

it('turns off saved scheduler intent even when there is no observed process', async () => {
  ipc.mockResolvedValue({ project_id: 'dispatch', operation_id: 'op' })
  const view = mount([], null)
  await view.settings()
  view.toggle('Run scheduler').click()
  expect(ipc).toHaveBeenCalledWith('project_action', {
    action: { kind: 'stop_scheduler', id: 'dispatch' }, key: expect.any(String),
  })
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
  await view.settings()
  const toggle = view.toggle(label)
  expect(toggle.getAttribute('aria-checked')).toBe('false')
  toggle.click()
  expect(ipc).toHaveBeenCalledWith('project_action', {
    action: { ...action, id: 'dispatch', revision: 7 }, key: expect.any(String),
  })
})
