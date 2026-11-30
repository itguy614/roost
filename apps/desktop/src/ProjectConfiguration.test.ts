import { createCleanUI } from '@itguy614/clean-ui'
import { invoke } from '@tauri-apps/api/core'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, reactive, ref } from 'vue'
import ProjectConfiguration from './ProjectConfiguration.vue'
import type { ProjectRow } from './dashboard'
import { type ProjectDetail, useProjectOperations } from './projectOperations'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
const ipc = vi.mocked(invoke)
let cleanup: (() => void) | undefined
beforeEach(() => { ipc.mockReset() })
afterEach(() => cleanup?.())

function mount(overrides: Partial<ProjectDetail> = {}, portableAttachment = false) {
  const root = document.createElement('div')
  document.body.append(root)
  const project: ProjectRow = reactive({
    id: 'id', name: 'Dispatch', path: '/projects/dispatch', desired_state: 'stopped',
    observed: { state: 'available', summary: {
      workers: { running: 0, desired: 0, unresolved: 0 }, scheduler: { running: 0, desired: 0, unresolved: 0 },
    } },
  })
  const detail: ProjectDetail = reactive({
    provider: 'herd', php_override: null, revision: 1, config_owner: 'local', autostart: false,
    watch_enabled: false, connections: null, profiles: [], workers: [], worker_phase: 'stopped',
    scheduler: { configured: true, enabled: true, desired_state: 'stopped', process: null }, watch: null,
    capabilities: ['project.update', 'provider.checkPhp'], ...overrides,
  })
  const active = ref(true)
  const refresh = vi.fn()
  const operations = useProjectOperations(refresh, vi.fn())
  const app = createApp({ setup: () => () => h(ProjectConfiguration, { project, detail, active: active.value, portableAttachment, locked: operations.locked.value, operations }) })
  app.use(createCleanUI()).mount(root)
  cleanup = () => { app.unmount(); root.remove() }
  return {
    project, detail, active, root, refresh, operations,
    button: (label: string) => [...root.querySelectorAll('button')].find(
      (button) => button.textContent?.trim() === label || button.getAttribute('aria-label') === label,
    ),
    input: () => root.querySelector('input')!,
    rename: async (name: string) => {
      const input = root.querySelector('input')!
      input.value = name
      input.dispatchEvent(new Event('input', { bubbles: true }))
      await nextTick()
    },
  }
}

it('submits the changed name deliberately during worker supervision, then refreshes', async () => {
  ipc.mockResolvedValue({ project_id: 'id', operation_id: 'key' })
  const view = mount()
  view.project.desired_state = 'running'
  await nextTick()
  expect(view.button('Save Changes')).toBeUndefined()
  expect(view.root.textContent).toContain('Stop workers and the scheduler')
  expect(view.input().disabled).toBe(false)
  await view.rename('Dispatch Jobs')
  view.button('Save Changes')!.click()
  expect(ipc).toHaveBeenCalledExactlyOnceWith('project_action', {
    action: { kind: 'edit_project', id: 'id', revision: 1, name: 'Dispatch Jobs', php: null }, key: expect.any(String),
  })
  await vi.waitFor(() => expect(view.refresh).toHaveBeenCalledTimes(1))
  expect(view.button('Save Changes')?.disabled).toBe(true)
  view.project.name = 'Dispatch Jobs'
  view.detail.revision = 2
  await nextTick()
  expect(view.button('Save Changes')).toBeUndefined()
})

it('preserves a stale draft until the user explicitly reloads and restores focus', async () => {
  const view = mount()
  await view.rename('My draft')
  view.detail.revision = 2
  view.project.name = 'CLI edit'
  await nextTick()
  expect(view.input().value).toBe('My draft')
  expect(view.button('Save Changes')?.disabled).toBe(true)
  view.button('Discard draft and reload')!.click()
  await nextTick()
  expect(view.input().value).toBe('CLI edit')
  expect(document.activeElement).toBe(view.input())
  expect(ipc).not.toHaveBeenCalled()
})

it('closes the provider menu when lifecycle changes restrict PHP edits', async () => {
  const view = mount()
  const trigger = view.root.querySelector<HTMLButtonElement>('.cui-select__trigger')!
  trigger.click()
  await nextTick()
  expect(view.root.querySelector('.cui-select--open')).not.toBeNull()
  view.project.desired_state = 'running'
  await nextTick()
  expect(view.root.querySelector('.cui-select--open')).toBeNull()
  expect(view.root.querySelector(".cui-select--disabled")).not.toBeNull()
  expect(view.input().disabled).toBe(false)
})

it('explains an older daemon cannot edit project settings', () => {
  const view = mount({ capabilities: [] })
  expect(view.input().disabled).toBe(true)
  expect(view.root.textContent).toContain('Update the daemon')
})

it('keeps file-owned name and provider read-only but permits an attached local executable override', async () => {
  ipc.mockResolvedValue({ project_id: 'id', operation_id: 'key' })
  const view = mount({ config_owner: 'file', php_override: '/old/php' }, true)
  expect(view.root.textContent).toContain('Dispatch · File-owned')
  expect(view.root.querySelector('.cui-select__trigger')).toBeNull()
  const path = view.root.querySelector<HTMLInputElement>('input[placeholder]')!
  path.value = '/new/php'
  path.dispatchEvent(new Event('input', { bubbles: true }))
  await nextTick()
  view.button('Save Changes')!.click()
  expect(ipc).toHaveBeenCalledExactlyOnceWith('project_action', {
    action: { kind: 'edit_project', id: 'id', revision: 1, name: null, php: { provider: 'herd', php_override: '/new/php' } },
    key: expect.any(String),
  })
})

it('retains a draft after an actionable PHP check error', async () => {
  ipc.mockRejectedValue('herd_unavailable')
  const view = mount()
  expect(view.root.querySelector('#php-check-scope')?.textContent).toContain('PHP configuration bypassed')
  await view.rename('My draft')
  view.button('Check PHP')!.click()
  await vi.waitFor(() => expect(view.root.textContent).toContain('Open or reinstall Herd'))
  expect(view.input().value).toBe('My draft')
  expect(ipc).toHaveBeenCalledExactlyOnceWith('check_project_php', {
    params: { id: 'id', expected_revision: 1, php: null, include_info: false },
  })
})

it('explicitly opens PHP Info, shows only the returned text, and discards results on navigation', async () => {
  const result = { project_revision: 1, runtime: { path: '/usr/bin/php', source: 'system' }, version: '8.4.1', info: 'memory_limit => 128M' }
  ipc.mockResolvedValueOnce(result)
  const view = mount()
  view.button('PHP Info')!.click()
  await vi.waitFor(() => expect(document.querySelector('.php-info-output')?.textContent).toContain(result.info))
  let resolve!: (value: unknown) => void
  ipc.mockReturnValueOnce(new Promise((done) => { resolve = done }))
  view.active.value = false
  await nextTick()
  view.active.value = true
  await nextTick()
  view.button('Check PHP')!.click()
  view.active.value = false
  await nextTick()
  resolve(result)
  await nextTick()
  expect(view.root.textContent).not.toContain('PHP 8.4.1')
  expect(ipc).toHaveBeenCalledTimes(2)
})

it('returns focus to the runtime section when closing PHP Info during a check', async () => {
  let resolve!: (value: unknown) => void
  ipc.mockReturnValueOnce(new Promise((done) => { resolve = done }))
  const view = mount()
  const origin = view.button('PHP Info')!
  origin.focus()
  origin.click()
  await vi.waitFor(() => expect(document.querySelector('[role=dialog]')).not.toBeNull())
  const close = [...document.querySelectorAll<HTMLButtonElement>('[role=dialog] button')]
    .find((button) => button.textContent?.trim() === 'Close')!
  close.click()
  await vi.waitFor(() => expect(document.activeElement?.textContent).toBe('PHP runtime'))
  resolve({ project_revision: 1, runtime: { path: '/usr/bin/php', source: 'system' }, version: '8.4.1' })
  await nextTick()
  expect(view.root.textContent).not.toContain('PHP 8.4.1')
})
