import { createCleanUI } from '@itguy614/clean-ui'
import { invoke } from '@tauri-apps/api/core'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, reactive } from 'vue'
import PortableConfiguration from './PortableConfiguration.vue'
import type { ProjectRow } from './dashboard'
import type { PortablePreview, PortableStatus } from './portableConfig'
import { type ProjectDetail, useProjectOperations } from './projectOperations'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
const ipc = vi.mocked(invoke)
let dispose: (() => void) | undefined
beforeEach(() => ipc.mockReset())
afterEach(() => dispose?.())

const capabilities = ['config.get', 'config.validate', 'config.apply', 'config.detach', 'config.export', 'mutation.receipt']
const saved: PortableStatus = {
  source: { state: 'changed', hash: 'new_hash' },
  effective: {
    project: { id: 'app', revision: 3, name: 'Dispatch', provider: 'herd', config_owner: 'file',
      php_override: '/local/php', watch_enabled: false, watch_rules: { include: [], exclude: [] } },
    workers: [{ id: 'worker', revision: 2, desired_instances: 1, name: 'Reports', connection: 'database',
      queues: ['default'], enabled: true, notifications: true, sleep_seconds: 3, tries: 1, timeout_seconds: 60,
      graceful_stop_seconds: 15, crash_restart: 'on_failure', code_restart: 'never' }],
    scheduler: null, configuration_hash: 'saved_hash',
    attachment: { source_hash: 'old_hash', workers: [{ id: 'worker', key: 'reports', retired: false }], scheduler_retired: false },
  },
}
const reviewed: PortablePreview = {
  ...saved,
  review: { daemon_id: 'daemon', revision: 3, source_hash: 'new_hash', configuration_hash: 'review_hash' },
  blockers: [], workers: [{ id: 'worker', key: 'reports', name: 'Reports', effect: 'retire' }],
  manifest: { name: 'Dispatch', php: { provider: 'system' }, workers: [], scheduler: null, watch: { enabled: false, include: [], exclude: [] } },
}

function mount(methods = capabilities) {
  const root = document.createElement('div')
  document.body.append(root)
  const project: ProjectRow = { id: 'app', name: 'Dispatch', path: '/Projects/dispatch', desired_state: 'stopped',
    observed: { state: 'available', summary: {
      workers: { running: 0, desired: 0, unresolved: 0 }, scheduler: { running: 0, desired: 0, unresolved: 0 },
    } } }
  const detail: ProjectDetail = reactive({ revision: 3, config_owner: 'file', workers: [],
    profiles: [...saved.effective.workers], worker_phase: 'stopped', watch_enabled: false, watch: null, autostart: false, provider: 'herd',
    capabilities: methods, connections: null, scheduler: { configured: false, enabled: false, process: null, desired_state: 'stopped' },
  })
  const activity = reactive({ active: true, fresh: true })
  const attachment = vi.fn()
  const operations = useProjectOperations(vi.fn(), vi.fn())
  const app = createApp({ setup: () => () => h(PortableConfiguration, {
    project, detail, ...activity, locked: operations.locked.value, operations, onAttachmentKnown: attachment,
  }) })
  app.use(createCleanUI()).mount(root)
  dispose = () => { app.unmount(); root.remove() }
  return { root, detail, activity, operations, attachment }
}

function button(label: string) {
  return [...document.querySelectorAll<HTMLButtonElement>('button')].find((node) =>
    node.textContent?.trim() === label || node.getAttribute('aria-label') === label)
}
async function click(label: string) {
  await vi.waitFor(() => expect(button(label)?.disabled).toBe(false))
  button(label)!.click()
}

it('reviews effective versus file settings and restores focus on cancellation', async () => {
  ipc.mockResolvedValueOnce(saved).mockResolvedValueOnce(reviewed)
  mount()
  await click('Review file changes…')
  const dialog = () => document.querySelector('[role=dialog]')
  await vi.waitFor(() => expect(dialog()?.textContent).toContain('Retired · History kept'))
  expect(dialog()?.textContent).toContain('Laravel Herd')
  expect(dialog()?.textContent).toContain('System PHP')
  expect(dialog()?.textContent).toContain('/local/php')
  await click('Cancel')
  await vi.waitFor(() => expect(dialog()).toBeNull())
  expect(document.activeElement).toBe(button('Review file changes…'))
  expect(ipc.mock.calls.map(([method]) => method)).toEqual(['read_portable_config', 'review_portable_config'])
})

it('submits the exact reviewed fence and recovers a lost reply by UUID without applying twice', async () => {
  ipc.mockResolvedValueOnce(saved).mockResolvedValueOnce(reviewed).mockRejectedValueOnce({ kind: 'uncertain' })
  const { operations } = mount()
  await click('Review file changes…')
  await click('Apply to Dispatch')
  await vi.waitFor(() => expect(operations.replay.value).toBeDefined())
  const [, request] = ipc.mock.calls[2]
  expect(request).toEqual({ action: { kind: 'apply_portable', id: 'app', review: reviewed.review }, key: expect.any(String) })
  ipc.mockResolvedValueOnce({ project_id: 'app', operation_id: operations.replay.value!.key, portable_outcome: 'applied' }).mockResolvedValueOnce(saved)
  await operations.reconcile()
  expect(ipc).toHaveBeenCalledWith('reconcile_project_action', { key: (request as { key: string }).key, discard: false })
  expect(ipc.mock.calls.filter(([method]) => method === 'project_action')).toHaveLength(1)
  expect(operations.notice.value?.text).toBe('Portable settings applied.')
})

it('disables blocked and stale reviews and makes the blockers actionable', async () => {
  ipc.mockImplementation((method) => Promise.resolve(method === 'review_portable_config'
    ? { ...reviewed, blockers: ['workers_running_intent'] } : saved))
  const { detail } = mount()
  await click('Review file changes…')
  await vi.waitFor(() => expect(document.querySelector('[role=dialog]')?.textContent).toContain('Stop workers in Overview'))
  expect(button('Apply to Dispatch')?.disabled).toBe(true)
  detail.revision = 4
  await nextTick()
  expect(document.querySelector('[role=dialog]')?.textContent).toContain('Saved settings changed')
  expect(ipc.mock.calls.every(([method]) => method !== 'project_action')).toBe(true)
})

it('discards a late preview after closing Settings and refetches only on a new visible observation', async () => {
  let release!: (result: PortablePreview) => void
  ipc.mockResolvedValueOnce(saved).mockReturnValueOnce(new Promise((resolve) => { release = resolve })).mockResolvedValue(saved)
  const { activity } = mount()
  await click('Review file changes…')
  activity.active = false
  await nextTick()
  release(reviewed)
  await vi.waitFor(() => expect(document.querySelector('[role=dialog]')).toBeNull())
  expect(ipc).toHaveBeenCalledTimes(2)
  activity.active = true
  await vi.waitFor(() => expect(ipc).toHaveBeenCalledTimes(3))
})

it('retains ownership when the source is missing and confirms detach with the saved configuration hash', async () => {
  ipc.mockResolvedValueOnce({ ...saved, source: { state: 'missing' } })
  const { root, attachment, operations } = mount()
  await vi.waitFor(() => expect(root.textContent).toContain('Last applied settings remain active.'))
  expect(attachment).toHaveBeenLastCalledWith(true)
  await click('More actions')
  const item = [...document.querySelectorAll<HTMLElement>('[role=menuitem]')].find((el) => el.textContent?.includes('Detach portable file'))
  expect(item).toBeDefined()
  item!.click()
  expect(operations.confirmation.value?.action).toEqual({ kind: 'detach_portable', id: 'app', configuration_hash: 'saved_hash' })
  expect(ipc).toHaveBeenCalledTimes(1)
})

it('explains the missing daemon capability with no configuration IPC', () => {
  const { root } = mount([])
  expect(root.textContent).toContain('Update the daemon')
  expect(ipc).not.toHaveBeenCalled()
})

it('shows invalid file guidance without enabling apply and does not treat export cancellation as success', async () => {
  ipc.mockResolvedValueOnce({ ...saved, source: { state: 'invalid', reason: 'invalid_or_duplicate_key', field: 'workers[0].key' } })
  const { root, operations } = mount()
  await vi.waitFor(() => expect(root.textContent).toContain('Use a unique, valid key'))
  expect(root.textContent).toContain('workers[0].key')
  expect(root.textContent).toContain('Last applied settings remain active.')
  expect(button('Review file changes…')).toBeUndefined()
  await click('More actions')
  ipc.mockResolvedValueOnce(false)
  const item = [...document.querySelectorAll<HTMLElement>('[role=menuitem]')].find((el) => el.textContent?.includes('Export portable settings'))
  expect(item).toBeDefined()
  item!.click()
  await vi.waitFor(() => expect(ipc).toHaveBeenLastCalledWith('export_portable_config', { id: 'app' }))
  expect(operations.notice.value).toBeUndefined()
  expect(ipc.mock.calls.map(([method]) => method)).toEqual(['read_portable_config', 'export_portable_config'])
})

it('refreshes the file status after acknowledgement without a project revision change', async () => {
  const noChanges = { ...reviewed, workers: [], manifest: { ...reviewed.manifest!, php: { provider: 'herd' as const } } }
  ipc.mockResolvedValueOnce(saved).mockResolvedValueOnce(noChanges)
    .mockResolvedValueOnce({ project_id: 'app', operation_id: 'key', portable_outcome: 'source_acknowledged' })
    .mockResolvedValueOnce({ ...saved, source: { state: 'unchanged', hash: 'new_hash' } })
  const { root, detail } = mount()
  await click('Review file changes…')
  await click('Apply to Dispatch')
  await vi.waitFor(() => expect(root.textContent).toContain('File matches applied settings'))
  expect(detail.revision).toBe(3)
  expect(ipc.mock.calls.map(([method]) => method)).toEqual([
    'read_portable_config', 'review_portable_config', 'project_action', 'read_portable_config',
  ])
})

it('invalidates an open review when a profile revision changes without a project revision change', async () => {
  ipc.mockResolvedValueOnce(saved).mockResolvedValueOnce(reviewed)
  const { detail } = mount()
  await click('Review file changes…')
  await vi.waitFor(() => expect(button('Apply to Dispatch')?.disabled).toBe(false))
  detail.profiles = [{ ...saved.effective.workers[0], revision: 3 }]
  await nextTick()
  expect(detail.revision).toBe(3)
  expect(button('Apply to Dispatch')?.disabled).toBe(true)
  expect(document.querySelector('[role=dialog]')?.textContent).toContain('Saved settings changed')
})
