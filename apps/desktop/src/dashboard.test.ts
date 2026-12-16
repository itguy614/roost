import { createCleanUI } from '@itguy614/clean-ui'
import { setImmediate as flushPromises } from 'node:timers/promises'
import { invoke } from '@tauri-apps/api/core'
import { emit, listen, type Event } from '@tauri-apps/api/event'
import { createPinia, setActivePinia } from 'pinia'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp } from 'vue'
import App from './App.vue'
import { useDashboard, type Dashboard } from './dashboard'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/event', () => ({ emit: vi.fn(), listen: vi.fn() }))

const empty: Dashboard = {
  daemon: { pid: 12, protocol_version: 1, uptime_seconds: 4 },
  projects: [],
  page: 0,
  total: 0,
  pages: 1,
  directory: [],
  selected: null,
}

const populated: Dashboard = {
  ...empty,
  total: 1,
  directory: [{ id: 'project', name: 'Fulfillment' }],
  projects: [{
    id: 'project',
    name: 'Fulfillment',
    path: '/tmp/Fulfillment',
    desired_state: 'running',
    observed: {
      state: 'available',
      summary: {
        workers: { desired: 2, running: 1, unresolved: 1 },
        scheduler: { desired: 1, running: 1, unresolved: 0 },
      },
    },
  }],
}

function deferredSnapshot() {
  let resolve!: (snapshot: Dashboard) => void
  const promise = new Promise<Dashboard>((done) => { resolve = done })
  return { promise, resolve }
}

function mountShell() {
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp(App).use(createPinia()).use(createCleanUI())
  app.mount(root)
  return {
    root,
    find<T extends HTMLElement = HTMLElement>(selector: string): T {
      const element = root.querySelector<T>(selector)
      if (!element) throw new Error(`Missing ${selector}`)
      return element
    },
    unmount() {
      app.unmount()
      root.remove()
    },
  }
}

const ipc = vi.mocked(invoke)
const nativeListen = vi.mocked(listen)
const nativeEmit = vi.mocked(emit)

function mockDesktopIpc(dashboardResponses: unknown[]) {
  let index = 0
  ipc.mockImplementation(async (command) => {
    if (command === 'notification_route_frontend_ready') return null
    if (command === 'dashboard_snapshot') {
      const response = dashboardResponses[Math.min(index, dashboardResponses.length - 1)]
      index += 1
      return response
    }
    return null
  })
}

function dashboardCalls() {
  return ipc.mock.calls.filter(([command]) => command === 'dashboard_snapshot')
}

beforeEach(() => {
  vi.resetAllMocks()
  nativeEmit.mockResolvedValue(undefined)
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] })
  setActivePinia(createPinia())
})

afterEach(() => {
  vi.useRealTimers()
})

describe('shared dashboard reads', () => {
  it('retries after disconnection and retains the latest good snapshot', async () => {
    ipc.mockResolvedValueOnce(populated)
      .mockRejectedValueOnce('disconnected')
      .mockRejectedValueOnce('timeout')
      .mockResolvedValueOnce(empty)
    const store = useDashboard()
    store.setActive(true)
    await flushPromises()
    expect(store.snapshot).toEqual(populated)
    await vi.advanceTimersByTimeAsync(5_000)
    expect(store.fault).toBe('disconnected')
    expect(store.snapshot).toEqual(populated)
    await vi.advanceTimersByTimeAsync(2_000)
    expect(store.fault).toBe('timeout')
    await vi.advanceTimersByTimeAsync(3_999)
    expect(ipc).toHaveBeenCalledTimes(3)
    await vi.advanceTimersByTimeAsync(1)
    expect(store.fault).toBeNull()
    expect(store.snapshot).toEqual(empty)
    store.setActive(false)
    await vi.advanceTimersByTimeAsync(60_000)
    expect(ipc).toHaveBeenCalledTimes(4)
  })

  it('reopens with a fresh read while an old request remains outstanding', async () => {
    const before = deferredSnapshot()
    const after = deferredSnapshot()
    ipc.mockReturnValueOnce(before.promise).mockReturnValueOnce(after.promise)
    const store = useDashboard()
    store.setActive(true)
    store.refresh()
    store.selectPage(1)
    store.setActive(false)
    store.setActive(true)
    expect(dashboardCalls()).toHaveLength(2)
    expect(ipc).toHaveBeenLastCalledWith('dashboard_snapshot', { page: 1, selectedId: null })
    after.resolve({ ...empty, page: 1 })
    await flushPromises()
    expect(store.snapshot?.page).toBe(1)
    before.resolve(populated)
    await flushPromises()
    expect(store.snapshot?.page).toBe(1)
    store.setActive(false)
  })

  it('recovers through the spare slot and keeps refreshing while the first invoke remains unsettled', async () => {
    const stalled = deferredSnapshot()
    const recovery = deferredSnapshot()
    const periodic = { ...empty, total: 2 }
    ipc.mockReturnValueOnce(stalled.promise).mockReturnValueOnce(recovery.promise)
      .mockResolvedValueOnce(empty).mockResolvedValueOnce(periodic)
    const store = useDashboard()
    store.setActive(true)
    await flushPromises()

    await vi.advanceTimersByTimeAsync(5_000)
    expect(store.busy).toBe(false)
    expect(store.fault).toBe('timeout')
    expect(store.verifying).toBe(false)

    await vi.advanceTimersByTimeAsync(2_000)
    expect(ipc).toHaveBeenCalledTimes(2)
    expect(store.busy).toBe(true)
    recovery.resolve(populated)
    await flushPromises()
    expect(store.snapshot).toEqual(populated)
    expect(store.fault).toBeNull()

    await vi.advanceTimersByTimeAsync(5_000)
    await flushPromises()
    expect(dashboardCalls()).toHaveLength(3)
    expect(store.snapshot).toEqual(empty)
    await vi.advanceTimersByTimeAsync(5_000)
    await flushPromises()
    expect(ipc).toHaveBeenCalledTimes(4)
    expect(store.snapshot).toEqual(periodic)

    stalled.resolve(empty)
    await flushPromises()
    expect(store.snapshot).toEqual(periodic)
    store.setActive(false)
  })

  it('caps unsettled snapshot requests and retries when a pending request finally settles', async () => {
    const first = deferredSnapshot()
    const second = deferredSnapshot()
    const recovery = deferredSnapshot()
    ipc.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise).mockReturnValueOnce(recovery.promise)
    const store = useDashboard()
    store.setActive(true)
    await flushPromises()

    await vi.advanceTimersByTimeAsync(5_000)
    await vi.advanceTimersByTimeAsync(2_000)
    expect(ipc).toHaveBeenCalledTimes(2)

    await vi.advanceTimersByTimeAsync(5_000)
    await vi.advanceTimersByTimeAsync(4_000)
    expect(ipc).toHaveBeenCalledTimes(2)
    expect(store.fault).toBe('timeout')

    store.setActive(false)
    first.resolve(populated)
    await flushPromises()
    await vi.advanceTimersByTimeAsync(10_000)
    expect(ipc).toHaveBeenCalledTimes(2)

    store.setActive(true)
    await vi.advanceTimersByTimeAsync(0)
    expect(ipc).toHaveBeenCalledTimes(3)
    recovery.resolve(populated)
    await flushPromises()
    second.resolve(empty)
    await flushPromises()
    expect(store.snapshot).toEqual(populated)
    store.setActive(false)
  })

  it('does not let a displaced late response clear a newer fault', async () => {
    const stalled = deferredSnapshot()
    ipc.mockReturnValueOnce(stalled.promise).mockRejectedValueOnce('disconnected')
    const store = useDashboard()
    store.setActive(true)
    store.selectPage(1)

    await vi.advanceTimersByTimeAsync(5_000)
    expect(ipc).toHaveBeenCalledTimes(2)
    expect(ipc).toHaveBeenLastCalledWith('dashboard_snapshot', { page: 1, selectedId: null })
    expect(store.fault).toBe('disconnected')

    stalled.resolve(populated)
    await flushPromises()
    expect(store.fault).toBe('disconnected')
    expect(store.snapshot).toBeNull()
    store.setActive(false)
  })
})

describe('desktop shell', () => {
  it('shows recovery blocked, gives navigation focus, and suspends when hidden', async () => {
    let setVisible!: (event: Event<boolean>) => void
    const stops: (() => void)[] = []
    nativeListen.mockImplementation(async (name, handler) => {
      if (name === 'roost://window-visible') setVisible = handler as (event: Event<boolean>) => void
      const stop = vi.fn()
      stops.push(stop)
      return stop
    })
    mockDesktopIpc([populated])
    const app = mountShell()
    await flushPromises()
    expect(nativeEmit).toHaveBeenCalledWith('roost://navigation-ready')
    expect(app.find('table').textContent).toContain('Recovery blocked')
    await vi.advanceTimersByTimeAsync(1)
    app.find('.project-link').click()
    await flushPromises()
    expect(app.find('h1').textContent).toBe('Fulfillment')
    expect(document.activeElement).toBe(app.find('h1'))
    expect(app.find('nav button[aria-current]').textContent).toBe('Fulfillment')

    setVisible({ event: 'roost://window-visible', id: 1, payload: false })
    await vi.advanceTimersByTimeAsync(60_000)
    expect(dashboardCalls()).toHaveLength(2)
    setVisible({ event: 'roost://window-visible', id: 1, payload: true })
    await flushPromises()
    expect(dashboardCalls()).toHaveLength(3)
    app.unmount()
    expect(stops).toHaveLength(3)
    expect(stops.every((stop) => vi.mocked(stop).mock.calls.length === 1)).toBe(true)
  })

  it('applies only the newest validated native project navigation', async () => {
    let navigate!: (event: Event<unknown>) => void
    nativeListen.mockImplementation(async (name, handler) => {
      if (name === 'roost://navigate-project') navigate = handler as (event: Event<unknown>) => void
      return () => {}
    })
    mockDesktopIpc([populated])
    const app = mountShell()
    await flushPromises()

    const event = (payload: unknown) => ({ event: 'roost://navigate-project', id: 1, payload }) as Event<unknown>
    navigate(event({ project_id: '11111111-1111-4111-8111-111111111111', revision: 2 }))
    await flushPromises()
    expect(dashboardCalls().at(-1)).toEqual(['dashboard_snapshot', { page: 0, selectedId: '11111111-1111-4111-8111-111111111111' }])
    expect(nativeEmit).toHaveBeenCalledWith('roost://navigation-applied', { revision: 2 })
    navigate(event({ project_id: '22222222-2222-4222-8222-222222222222', revision: 1 }))
    navigate(event({ project_id: 'not-a-project-id', revision: 3 }))
    navigate(event({ project_id: '22222222-2222-4222-8222-222222222222', revision: Number.MAX_SAFE_INTEGER + 1 }))
    await flushPromises()
    expect(dashboardCalls()).toHaveLength(2)
    expect(dashboardCalls().at(-1)).toEqual(['dashboard_snapshot', { page: 0, selectedId: '11111111-1111-4111-8111-111111111111' }])
    app.unmount()
  })

  it('announces native navigation readiness only after its listener is registered', async () => {
    let readyListener!: (stop: () => void) => void
    nativeListen.mockImplementation(async (name) => {
      if (name === 'roost://navigate-project') {
        return await new Promise<() => void>((resolve) => { readyListener = resolve })
      }
      return () => {}
    })
    ipc.mockResolvedValue(populated)
    const app = mountShell()
    await flushPromises()
    expect(nativeEmit).not.toHaveBeenCalledWith('roost://navigation-ready')

    readyListener(() => {})
    await flushPromises()
    expect(nativeEmit).toHaveBeenCalledWith('roost://navigation-ready')
    app.unmount()
  })

  it('renders offline then empty after a real retry action, without invented counts', async () => {
    nativeListen.mockResolvedValue(() => {})
    mockDesktopIpc([Promise.reject('offline'), empty])
    const app = mountShell()
    expect(app.root.textContent).toContain('Checking daemon connection')
    await flushPromises()
    expect(app.find('.view-notice').textContent).toContain('Roost daemon is offline')
    expect(app.root.querySelector('table')).toBeNull()
    const retry = app.find('.view-notice button')
    expect(retry.hasAttribute('aria-disabled')).toBe(false)
    // Let the event time advance past Vue's capture and bubble listener attachment time.
    await vi.advanceTimersByTimeAsync(1)
    retry.click()
    expect(dashboardCalls()).toHaveLength(2)

    await flushPromises()
    expect(app.find('.cui-empty-state').textContent).toContain('No projects yet')
    app.unmount()
  })

  it('announces an unsettled dashboard read and restores the connected state after retry', async () => {
    nativeListen.mockResolvedValue(() => {})
    const stalled = deferredSnapshot()
    const recovery = deferredSnapshot()
    mockDesktopIpc([stalled.promise, recovery.promise])
    const app = mountShell()
    try {
      await vi.advanceTimersByTimeAsync(5_000)
      expect(app.find('.view-notice').textContent).toContain('Dashboard refresh timed out')
      expect(app.find('.view-notice').textContent).toContain('quit and relaunch Roost')
      expect(app.find('.view-notice').textContent).toContain('Supervised workers and schedulers will continue running')
      await vi.advanceTimersByTimeAsync(2_000)
      expect(dashboardCalls()).toHaveLength(2)

      recovery.resolve(populated)
      await flushPromises()
      expect(app.find('.sidebar-status').textContent).toContain('Daemon connected')

      stalled.resolve(empty)
      await flushPromises()
      expect(app.find('h1').textContent).toBe('Dashboard')
      expect(app.find('.sidebar-status').textContent).toContain('Daemon connected')
    } finally {
      app.unmount()
    }
  })

  it('marks cached observations stale and checks connectivity immediately after reopening', async () => {
    let setVisible!: (event: Event<boolean>) => void
    nativeListen.mockImplementation(async (name, handler) => {
      if (name === 'roost://window-visible') setVisible = handler as (event: Event<boolean>) => void
      return () => {}
    })
    const after = deferredSnapshot()
    mockDesktopIpc([populated, after.promise])
    const app = mountShell()
    await flushPromises()
    const updated = app.find('.freshness').textContent?.match(/at (.*)/)?.[1]?.trim()
    expect(updated).toBeTruthy()
    expect(app.find('.sidebar-status').textContent).toContain('Daemon connected')
    setVisible({ event: 'roost://window-visible', id: 1, payload: false })
    setVisible({ event: 'roost://window-visible', id: 1, payload: true })
    await flushPromises()
    expect(app.find('.sidebar-status').textContent).toContain('Checking connection')
    expect(app.find('.freshness').textContent).toContain(`Stale snapshot from ${updated}`)
    expect(app.find('table').textContent).toContain('Fulfillment')
    after.resolve(populated)
    await flushPromises()
    expect(app.find('.freshness').textContent).toContain('Last updated at')
    expect(app.find('.sidebar-status').textContent).toContain('Daemon connected')
    app.unmount()
  })

  it('keeps off-page projects navigable and describes count discrepancies without inventing a lifecycle state', async () => {
    const entry = { id: 'elsewhere', name: 'Off-page project' }
    const row = {
      ...populated.projects[0],
      observed: {
        state: 'available',
        summary: {
          workers: { desired: 2, running: 1, unresolved: 0 },
          scheduler: { desired: 0, running: 1, unresolved: 0 },
        },
      },
    } satisfies Dashboard['projects'][number]
    const first = { ...populated, pages: 2, total: 9, directory: [...populated.directory, entry], projects: [row] }
    const selected = { ...row, ...entry }
    nativeListen.mockResolvedValue(() => {})
    mockDesktopIpc([first, { ...first, selected }, first, { ...first, page: 1, projects: [selected] }])
    const app = mountShell()
    await flushPromises()
    expect(app.find('th[scope="col"]').textContent).toBe('Project')
    expect(app.find('caption').textContent).toContain('Registered projects')
    const table = app.find('table').textContent
    expect(table).toContain('Running requested')
    expect(table).toContain('Below desired')
    expect(table).toContain('Above desired')
    expect(table).not.toContain('Recovery blocked')
    const nav = app.find('nav[aria-label="Roost sidebar"]')
    const choose = () => [...nav.querySelectorAll('button')].find((button) => button.textContent === entry.name)
    expect(choose()).toBeDefined()
    await vi.advanceTimersByTimeAsync(1)
    choose()?.click()
    await flushPromises()
    expect(dashboardCalls().at(-1)).toEqual(['dashboard_snapshot', { page: 0, selectedId: 'elsewhere' }])
    expect(app.find('h1').textContent).toBe(entry.name)
    expect(app.find('.project-detail').textContent).toContain('Above desired')
    await vi.advanceTimersByTimeAsync(1)
    nav.querySelector('button')?.click()
    await flushPromises()
    await vi.advanceTimersByTimeAsync(1)
    app.find('button[aria-label="Next page"]').click()
    await flushPromises()
    expect(dashboardCalls().at(-1)).toEqual(['dashboard_snapshot', { page: 1, selectedId: null }])
    expect(nav.textContent).toContain('Fulfillment')
    app.unmount()
  })

})


it('names the original project in the removal dialog and cancels without sending a mutation', async () => {
  nativeListen.mockResolvedValue(() => {})
  const project = { ...populated.projects[0], desired_state: 'stopped' as const, observed: { state: 'available' as const,
    summary: { workers: { desired: 0, running: 0, unresolved: 0 }, scheduler: { desired: 0, running: 0, unresolved: 0 } },
  } }
    mockDesktopIpc([{ ...populated, projects: [project], selected: project, detail: {
    revision: 1, provider: 'system', autostart: false, watch_enabled: false, config_owner: 'local',
    profiles: [], workers: [], worker_phase: null, scheduler: null, watch: null, connections: null, capabilities: ['project.remove'],
  } }])
  const app = mountShell()
  try {
    await flushPromises()
    await vi.advanceTimersByTimeAsync(1)
    app.find('.project-link').click()
    await flushPromises()
    await vi.advanceTimersByTimeAsync(1)
    const settings = [...app.root.querySelectorAll<HTMLElement>('[role=tab]')].find((tab) => tab.textContent?.trim() === 'Settings')!
    settings.click()
    await flushPromises()
    await vi.advanceTimersByTimeAsync(1)
    const remove = [...app.root.querySelectorAll('button')].find((button) => button.textContent?.trim() === 'Remove project')!
    remove.focus()
    remove.click()
    await flushPromises()
    const dialog = document.querySelector<HTMLElement>('[role=dialog]')!
    expect(dialog).not.toBeNull()
    expect(dialog.textContent).toContain('/tmp/Fulfillment')
    expect(document.getElementById(dialog.getAttribute('aria-labelledby')!)?.textContent).toContain('Remove project')
    const cancel = [...dialog.querySelectorAll('button')].find((button) => button.textContent?.trim() === 'Cancel')!
    await vi.advanceTimersByTimeAsync(1)
    cancel.click()
    await flushPromises()
    expect(ipc.mock.calls.filter(([command]) => command === 'dashboard_snapshot').map(([command]) => command))
      .toEqual(['dashboard_snapshot', 'dashboard_snapshot'])
  } finally {
    app.unmount()
  }
})

it.each(['accepted', 'uncertain'] as const)('reviews the full group scope and handles %s feedback', async (result) => {
  nativeListen.mockResolvedValue(() => {})
  const directory = { entries: [{ id: 'fleet', name: 'Fleet' }], capabilities: ['group.start', 'group.stop'] }
  let accept!: (value: unknown) => void
  let reject!: (reason: unknown) => void
  const reply = new Promise((resolve, fail) => { accept = resolve; reject = fail })
  const member = (id: string, name: string) => ({
    project: { id, name, path: `/tmp/${name}` },
    workers: 'stopped', scheduler: null, observed: { state: 'unavailable' },
  })
  ipc.mockImplementation(async (command, args) => {
    if (command === 'group_action') return reply
    if (args && 'groupId' in args) return { ...empty, groups: directory, group: {
      group: { id: 'fleet', name: 'Fleet', revision: 7, root_path: null, shared_paths: [] },
      members: [member('a', 'Dispatch'), { ...member('b', 'Workshop'), scheduler: 'running' }], page: 0, pages: 1,
    } }
    return { ...empty, groups: directory }
  })
  const app = mountShell()
  const button = (el: ParentNode, label: string) => [...el.querySelectorAll('button')].find((item) => item.textContent?.trim() === label)!
  try {
    await flushPromises()
    await vi.advanceTimersByTimeAsync(1)
    button(app.root, 'Fleet').click()
    await flushPromises()
    await vi.advanceTimersByTimeAsync(1)
    expect(button(app.root, 'Stop group').disabled).toBe(false)
    const horizon = app.find('details [role=checkbox]')
    horizon.click()
    button(app.root, 'Start group').click()
    await flushPromises()
    const dialog = document.querySelector<HTMLElement>('[role=dialog]')!
    expect(dialog.textContent).toContain('Fleet')
    expect(dialog.textContent).toContain('/tmp/Dispatch, /tmp/Workshop')
    expect(dialog.textContent).toContain('Allow running alongside Horizon for /tmp/Dispatch.')
    expect(ipc.mock.calls.filter(([command]) => command === 'group_action')).toHaveLength(0)
    await vi.advanceTimersByTimeAsync(1)
    button(dialog, 'Start group').click()
    await flushPromises()
    expect(ipc.mock.calls.find(([command]) => command === 'group_action')?.[1]).toMatchObject({ action: {
      operation: 'start', id: 'fleet', revision: 7, members: ['a', 'b'], horizon: ['a'],
    } })
    const toast = () => document.querySelector('.operation-toast')
    expect(toast()?.textContent).toContain('Preparing PHP')
    expect(app.root.querySelector('.cui-alert')).toBeNull()
    await vi.advanceTimersByTimeAsync(6_000)
    expect(toast()).toBeNull()

    if (result === 'accepted') {
      accept({ group_id: 'fleet', operation_id: 'op', outcomes: [{ id: 'a', status: 'accepted', workers: true }] })
      await flushPromises()
      expect(toast()?.textContent).toContain('Request submitted')
      expect(toast()?.textContent).toContain('Dispatch · Accepted for workers')
      expect(app.root.querySelector('.cui-alert')).toBeNull()
      await vi.advanceTimersByTimeAsync(12_000)
      expect(toast()).toBeNull()
    } else {
      reject({ kind: 'uncertain' })
      await flushPromises()
      expect(toast()).toBeNull()
      expect(button(app.root, 'Check receipt').disabled).toBe(false)
      await vi.advanceTimersByTimeAsync(12_000)
      expect(app.root.querySelector('.cui-alert')?.textContent).toContain('reply was lost or inconclusive')
      expect(button(app.root, 'Check receipt').disabled).toBe(false)
    }
  } finally { app.unmount() }
})

it('reviews the right-clicked group using its freshly loaded revision and complete membership', async () => {
  nativeListen.mockResolvedValue(() => {})
  const groups = { entries: [{ id: 'fleet', name: 'Fleet' }], capabilities: ['group.restart'] }
  const members = Array.from({ length: 9 }, (_, index) => ({
    project: { id: `p-${index}`, name: `Project ${index}`, path: `/tmp/project-${index}` },
    workers: 'running', scheduler: null, observed: null, launchable: { workers: true, scheduler: false },
  }))
  ipc.mockImplementation(async (command, args) => {
    if (command === 'group_action') return { group_id: 'fleet', operation_id: 'receipt', outcomes: [] }
    const group = args && 'groupId' in args ? {
      group: { id: 'fleet', name: 'Fleet', revision: 11, root_path: null, shared_paths: [] }, members, page: 0, pages: 2,
    } : null
    return { ...empty, groups, group }
  })
  const app = mountShell()
  try {
    await flushPromises()
    app.find('[data-context-group="fleet"]').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }))
    await flushPromises()
    const restart = [...document.querySelectorAll<HTMLElement>('[role=menuitem]')].find((node) => node.textContent?.trim() === 'Restart group…')!
    await vi.advanceTimersByTimeAsync(1)
    restart.click()
    await flushPromises()
    const dialog = document.querySelector('[role=dialog]')!
    expect(dialog.textContent).toContain('/tmp/project-8')
    expect(ipc.mock.calls.filter(([command]) => command === 'group_action')).toHaveLength(0)
    await vi.advanceTimersByTimeAsync(1)
    const confirm = [...dialog.querySelectorAll('button')].find((node) => node.textContent?.trim() === 'Restart group')!
    confirm.click()
    expect(ipc).toHaveBeenCalledWith('group_action', {
      key: expect.any(String), action: { kind: 'group_lifecycle', id: 'fleet', operation: 'restart', revision: 11,
        members: members.map(({ project }) => project.id), horizon: [] },
    })
  } finally { app.unmount() }
})
