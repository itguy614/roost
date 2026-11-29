import { createCleanUI } from '@itguy614/clean-ui'
import { invoke } from '@tauri-apps/api/core'
import { createApp, h, nextTick, shallowRef } from 'vue'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import WorkerProfiles from './WorkerProfiles.vue'
import type { ProjectRow } from './dashboard'
import { type ProjectDetail, type WorkerProfile, useProjectOperations } from './projectOperations'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
const ipc = vi.mocked(invoke)
const fixtureProfile: WorkerProfile = {
  id: 'queue', revision: 4, name: 'Jobs', connection: 'database', queues: ['critical', 'default'],
  desired_instances: 2, sleep_seconds: 3, tries: 1, timeout_seconds: 60, graceful_stop_seconds: 15,
  crash_restart: 'on_failure', code_restart: 'never', notifications: false, enabled: true,
}
const baseProject: ProjectRow = {
  id: 'app', name: 'Dispatch', path: '/tmp/Dispatch', desired_state: 'running', observed: { state: 'unavailable' },
}
const baseDetail: ProjectDetail = {
  revision: 1, provider: 'herd', autostart: false, config_owner: 'local', worker_phase: 'active',
  watch_enabled: false, connections: null, profiles: [fixtureProfile],
  workers: [{ id: 'slot', profile_id: 'queue', state: 'running', recovery_blocked: false }],
  scheduler: { configured: true, enabled: true, desired_state: 'running',
    process: { id: 'scheduler', profile_id: 'schedule', state: 'running', recovery_blocked: false } },
  watch: null, capabilities: ['worker.profile.update', 'worker.profile.scale', 'worker.project.status'],
}

let destroy = () => {}
beforeEach(() => {
  ipc.mockReset()
  vi.useFakeTimers({ toFake: ['Date'] })
})
afterEach(() => { destroy(); vi.useRealTimers() })

function mount(detail: Partial<ProjectDetail> = {}, project: Partial<ProjectRow> = {}) {
  const container = document.createElement('div')
  const snapshot = shallowRef({ ...baseDetail, ...detail })
  const operations = useProjectOperations(vi.fn(), vi.fn())
  const app = createApp({ render: () => h(WorkerProfiles, {
    project: { ...baseProject, ...project }, detail: snapshot.value, locked: operations.locked.value, operations,
  }) }).use(createCleanUI())
  document.body.append(container)
  app.mount(container)
  destroy = () => { app.unmount(); container.remove() }
  const button = (label: string, root: ParentNode = container) =>
    [...root.querySelectorAll('button')].find((node) => node.textContent?.trim() === label)
  const dialog = () => document.querySelector<HTMLElement>('[role=dialog]')!
  async function click(element: HTMLElement) {
    vi.setSystemTime(Date.now() + 1)
    element.click()
    await nextTick()
  }
  async function enter(input: HTMLInputElement, text: string) {
    vi.setSystemTime(Date.now() + 1)
    input.value = text
    input.dispatchEvent(new Event('input', { bubbles: true }))
    await nextTick()
  }
  async function menuItem(label: string) {
    const trigger = container.querySelector<HTMLElement>('[aria-label="Actions for Jobs"]')!
    if (trigger.getAttribute('aria-expanded') !== 'true') await click(trigger)
    const menu = document.getElementById(trigger.getAttribute('aria-controls') ?? '')
    return [...(menu?.querySelectorAll<HTMLElement>('[role=menuitem]') ?? [])]
      .find((item) => item.textContent?.trim() === `${label} profile…`)
  }
  return { container, snapshot, operations, button, dialog, click, enter, menuItem }
}

it('keeps saved capacity and observed workers separate and submits scale only deliberately', async () => {
  ipc.mockResolvedValue({ project_id: 'app', operation_id: 'op' })
  const ui = mount()
  const cells = ui.container.querySelector<HTMLTableRowElement>('tbody tr')!.cells
  expect(cells[1].textContent?.trim()).toBe('2')
  expect(cells[2].textContent?.trim()).toBe('1 running')
  expect((await ui.menuItem('Edit'))?.getAttribute('aria-disabled')).toBe('true')
  await ui.click((await ui.menuItem('Scale'))!)
  const apply = () => ui.button('Apply scale', ui.dialog())!
  expect(apply().disabled).toBe(true)
  await ui.enter(ui.dialog().querySelector('input')!, '0')
  expect(ui.dialog().textContent).toContain('Zero drains this profile')
  expect(ipc).not.toHaveBeenCalled()
  await ui.click(apply())
  expect(ipc).toHaveBeenCalledTimes(1)
  expect(ipc).toHaveBeenCalledWith('project_action', {
    key: expect.any(String), action: { kind: 'scale_profile', id: 'app', profile_id: 'queue', revision: 4, instances: 0 },
  })
  expect(ui.operations.notice.value?.text).toContain('Check observed workers')
})

it('edits a single profile with workers stopped and the scheduler still running', async () => {
  ipc.mockResolvedValue({ project_id: 'app', operation_id: 'op' })
  const ui = mount({ worker_phase: 'stopped', workers: [] }, { desired_state: 'stopped' })
  expect((await ui.menuItem('Edit'))?.getAttribute('aria-disabled')).not.toBe('true')
  await ui.click((await ui.menuItem('Edit'))!)
  await ui.enter(ui.dialog().querySelector('input')!, 'New jobs')
  expect(ui.dialog().textContent).not.toContain('Instances (0–16)')
  await ui.click(ui.button('Save Changes', ui.dialog())!)
  expect(ipc).toHaveBeenCalledWith('project_action', {
    key: expect.any(String), action: {
      kind: 'update_profile', id: 'app', profile_id: 'queue', revision: 4,
      settings: expect.objectContaining({ name: 'New jobs', queues: ['critical', 'default'], notifications: false }),
    },
  })
})

it.each([false, true])('can edit active workers with restart set to %s', async (restart) => {
  ipc.mockResolvedValue({ project_id: 'app', operation_id: 'op' })
  const ui = mount({
    capabilities: [...baseDetail.capabilities, 'worker.profile.edit'],
    workers: [{ id: 'slot', profile_id: 'queue', desired_state: 'running', state: 'running', recovery_blocked: false }],
  })
  await ui.click((await ui.menuItem('Edit'))!)
  expect(ui.dialog().textContent).toContain('keeps current processes running')
  await ui.enter(ui.dialog().querySelector('input')!, 'New jobs')
  await ui.click(ui.button(restart ? 'Save and Restart Workers' : 'Save Changes', ui.dialog())!)
  expect(ipc).toHaveBeenCalledExactlyOnceWith('project_action', {
    key: expect.any(String),
    action: { kind: 'edit_profile', id: 'app', profile_id: 'queue', revision: 4, restart,
      settings: expect.objectContaining({ name: 'New jobs' }) },
  })
})

it('right-clicks an individual worker and confirms its exact generation', async () => {
  ipc.mockResolvedValue({ project_id: 'app', operation_id: 'op' })
  const ui = mount({
    capabilities: [...baseDetail.capabilities, 'process.restart'],
    workers: [
      { id: 'first', profile_id: 'queue', slot: 0, generation: 1, desired_state: 'running', state: 'running', recovery_blocked: false },
      { id: 'second', profile_id: 'queue', slot: 1, generation: 3, desired_state: 'running', state: 'running', recovery_blocked: false },
    ],
  })
  ui.container.querySelector('details')!.open = true
  const worker = ui.container.querySelector('[data-worker-instance="second"]')!
  worker.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }))
  await nextTick()
  await ui.click(document.querySelector<HTMLElement>('[role=menuitem]')!)
  expect(ipc).not.toHaveBeenCalled()
  expect(ui.operations.confirmation.value?.target).toContain('Jobs · Worker 2')
  ui.operations.confirm()
  expect(ipc).toHaveBeenCalledExactlyOnceWith('project_action', {
    key: expect.any(String), action: { kind: 'restart_worker', id: 'app', instance_id: 'second', generation: 3 },
  })
})

it('right-clicks a profile row and confirms a scoped restart without settings', async () => {
  ipc.mockResolvedValue({ project_id: 'app', operation_id: 'op' })
  const sibling = { ...fixtureProfile, id: 'sibling', name: 'Sibling', revision: 9 }
  const ui = mount({
    capabilities: [...baseDetail.capabilities, 'worker.profile.restart'],
    profiles: [fixtureProfile, sibling],
    workers: [{ id: 'worker', profile_id: sibling.id, slot: 0, generation: 1,
      desired_state: 'running', state: 'running', recovery_blocked: false }],
  })
  const row = ui.container.querySelector('[data-worker-profile="sibling"]')!
  row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }))
  await nextTick()
  const menu = document.querySelector<HTMLElement>('[role=menuitem]')!
  expect(menu.textContent).toContain('Restart profile')
  await ui.click(menu)
  expect(ipc).not.toHaveBeenCalled()
  expect(ui.operations.confirmation.value?.target).toContain('Sibling')
  ui.operations.confirm()
  expect(ipc).toHaveBeenCalledExactlyOnceWith('project_action', {
    key: expect.any(String), action: { kind: 'restart_profile', id: 'app', profile_id: 'sibling', revision: 9 },
  })
})

it('shows the Roost profile menu with upgrade guidance on older daemons', async () => {
  const ui = mount()
  const cell = ui.container.querySelector('[data-worker-profile="queue"] th')!
  const event = new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 })
  cell.dispatchEvent(event)
  await nextTick()
  expect(event.defaultPrevented).toBe(true)
  const menu = document.querySelector<HTMLElement>('[role=menuitem]')!
  expect(menu.textContent).toContain('Restart Roost’s daemon with the updated build.')
  expect(menu.getAttribute('aria-disabled')).toBe('true')
  await ui.click(menu)
  expect(ui.operations.confirmation.value).toBeUndefined()
  expect(ipc).not.toHaveBeenCalled()
})

it('waits for draining workers before allowing stopped-project profile changes', async () => {
  const ui = mount({ worker_phase: 'stopped', workers: [
    { id: 'retired', profile_id: 'queue', state: 'stopping', recovery_blocked: false },
  ] }, { desired_state: 'stopped' })
  expect(ui.container.textContent).toContain('Wait for cleanup before scaling')
  expect((await ui.menuItem('Scale'))?.getAttribute('aria-disabled')).toBe('true')
  expect((await ui.menuItem('Edit'))?.getAttribute('aria-disabled')).toBe('true')

  ui.snapshot.value = { ...ui.snapshot.value, workers: [] }
  await nextTick()
  expect((await ui.menuItem('Scale'))?.getAttribute('aria-disabled')).not.toBe('true')
  expect((await ui.menuItem('Edit'))?.getAttribute('aria-disabled')).not.toBe('true')
})

it('requires reopening a draft after the daemon reports a newer revision', async () => {
  const ui = mount({ worker_phase: 'dormant', workers: [] })
  await ui.click((await ui.menuItem('Scale'))!)
  expect(ui.dialog().textContent).toContain('next Start')
  await ui.enter(ui.dialog().querySelector('input')!, '3')
  expect(ui.button('Apply scale', ui.dialog())?.disabled).toBe(false)
  ui.snapshot.value = { ...ui.snapshot.value, profiles: [{ ...fixtureProfile, revision: 5 }] }
  await nextTick()
  expect(ui.dialog().textContent).toContain('This profile changed')
  expect(ui.button('Apply scale', ui.dialog())?.disabled).toBe(true)
  expect(ipc).not.toHaveBeenCalled()
})

it.each([
  ['stopped', 'active', 'next Start', 'add or drain only the slots'],
  ['active', 'stopped', 'add or drain only the slots', 'next Start'],
] as const)('requires reviewing scale again after workers transition from %s to %s', async (from, to, before, after) => {
  const ui = mount({ worker_phase: from, workers: [] })
  await ui.click((await ui.menuItem('Scale'))!)
  await ui.enter(ui.dialog().querySelector('input')!, '3')
  const apply = () => ui.button('Apply scale', ui.dialog())!
  expect(ui.dialog().textContent).toContain(before)
  expect(apply().disabled).toBe(false)

  ui.snapshot.value = { ...ui.snapshot.value, worker_phase: to }
  await nextTick()
  expect(ui.dialog().textContent).toContain(after)
  expect(ui.dialog().textContent).toContain('The effect of scaling changed')
  expect(apply().disabled).toBe(true)
  await ui.click(apply())
  expect(ipc).not.toHaveBeenCalled()

  ui.snapshot.value = { ...ui.snapshot.value, worker_phase: from }
  await nextTick()
  expect(apply().disabled).toBe(true)
  await ui.click(ui.button('Cancel', ui.dialog())!)
  await ui.click((await ui.menuItem('Scale'))!)
  await ui.enter(ui.dialog().querySelector('input')!, '3')
  expect(apply().disabled).toBe(false)
})

it('distinguishes a missing daemon capability from unavailable worker observations', async () => {
  const ui = mount({ worker_phase: null, capabilities: ['worker.profile.scale'] })
  expect(ui.container.textContent).toContain('Update Roost’s daemon')
  expect((await ui.menuItem('Scale'))?.getAttribute('aria-disabled')).toBe('true')

  ui.snapshot.value = { ...ui.snapshot.value, workers: null, capabilities: baseDetail.capabilities }
  await nextTick()
  expect(ui.container.textContent).toContain('observations are temporarily unavailable')
  expect(ui.container.textContent).not.toContain('Update Roost’s daemon')
  expect((await ui.menuItem('Scale'))?.getAttribute('aria-disabled')).toBe('true')
})

it('shows draining and blocks unsafe recovery scaling while keeping portable profiles read-only', async () => {
  const ui = mount({ config_owner: 'file', profiles: [{ ...fixtureProfile, desired_instances: 0 }],
    workers: [{ id: 'retired', profile_id: 'queue', state: 'stopping', recovery_blocked: false }] })
  expect(ui.container.textContent).toContain('Scaled to zero')
  expect(ui.container.textContent).toContain('1 draining')
  expect(ui.container.textContent).toContain('read-only')
  expect(await ui.menuItem('Edit')).toBeUndefined()
  expect(await ui.menuItem('Scale')).toBeUndefined()

  ui.snapshot.value = { ...ui.snapshot.value, config_owner: 'local', worker_phase: 'recovery_failed', workers: [] }
  await nextTick()
  expect(ui.container.textContent).toContain('explicitly start workers')
  expect((await ui.menuItem('Scale'))?.getAttribute('aria-disabled')).toBe('true')
  expect(ipc).not.toHaveBeenCalled()

  ui.snapshot.value = { ...ui.snapshot.value, worker_phase: 'active', workers: [
    { id: 'blocked', profile_id: 'queue', state: 'failed', recovery_blocked: true },
  ], profiles: [{ ...fixtureProfile, enabled: false }] }
  await nextTick()
  expect(ui.container.textContent).toContain('Recovery blocked')
  expect(ui.container.textContent).toContain('Disabled')
  expect((await ui.menuItem('Scale'))?.getAttribute('aria-disabled')).toBe('true')
})
