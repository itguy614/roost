import { createCleanUI } from '@itguy614/clean-ui'
import { invoke } from '@tauri-apps/api/core'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, ref } from 'vue'
import type { ProjectDetail } from '../projectOperations'
import { useLiveLogs, type DisplayLog } from './liveLogs'
import { estimateLogRowHeight } from './virtualLogWindow'
import ProjectDiagnostics from './ProjectDiagnostics.vue'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
vi.mock('./liveLogs', async (importOriginal) => {
  const actual = await importOriginal<typeof import('./liveLogs')>()
  return { ...actual, useLiveLogs: vi.fn() }
})
const ipc = vi.mocked(invoke)
const liveLogs = vi.mocked(useLiveLogs)
let cleanup = () => {}
beforeEach(() => {
  liveLogs.mockReturnValue({
    rows: ref([]), notices: ref([]), evicted: ref(false), receivedAt: ref(undefined), fault: ref(false),
    paused: ref(false), busy: ref(false), health: ref('live'), refresh: vi.fn(), togglePause: vi.fn(),
  } as unknown as ReturnType<typeof useLiveLogs>)
})
afterEach(() => { cleanup(); ipc.mockReset() })

function mount(capabilities: string[], connection?: 'disconnected' | 'ready',
  notificationCrash?: { reportId: string; source: 'workers' | 'scheduler'; requestId: number },
  onCrashReportStatus?: (requestId: number, status: string) => void) {
  const host = document.createElement('div')
  document.body.append(host)
  const detail: ProjectDetail = {
    capabilities, profiles: [], workers: [], worker_phase: 'stopped', provider: 'system', revision: 1,
    config_owner: 'local', scheduler: null, autostart: false, watch: null, watch_enabled: false, connections: null,
  }
  const context = createApp({ render: () => h(ProjectDiagnostics, {
    detail, project: 'test-project', active: true, connection, notificationCrash,
    onCrashReportStatus,
  }) })
  context.use(createCleanUI()).mount(host)
  cleanup = () => { context.unmount(); host.remove() }
  return host
}

it.each([
  { response: { kind: 'crash', report: { id: 'dddddddd-dddd-4ddd-8ddd-dddddddddddd', profile_id: 'profile', slot: 0,
      reason: 'Worker exited', exit: { at: 100, code: 1, signal: null, forced: false } },
    output_state: 'unavailable', output: { rows: [], truncated: false } },
    expected: 'available' },
  { response: 'not_found', expected: 'unavailable' },
])('reads only the exact notification crash report and reports $expected state', async ({ response, expected }) => {
  if (response === 'not_found') ipc.mockRejectedValueOnce('not_found')
  else ipc.mockResolvedValueOnce(response as never)
  const status = vi.fn()
  mount(['worker.crash.get'], 'ready', { reportId: 'dddddddd-dddd-4ddd-8ddd-dddddddddddd', source: 'workers', requestId: 7 }, status)
  await vi.waitFor(() => expect(ipc).toHaveBeenCalledWith('project_diagnostics', expect.objectContaining({
    project: 'test-project', source: 'workers', read: { kind: 'crash', crash_id: 'dddddddd-dddd-4ddd-8ddd-dddddddddddd' },
  })))
  await vi.waitFor(() => expect(status).toHaveBeenCalledWith(7, expected))
})

it('keeps transcript retention continuity visible while the daemon connection is unavailable', () => {
  liveLogs.mockReturnValue({
    rows: ref([]), notices: ref([{ kind: 'retention', through: '42' }]), evicted: ref(false), receivedAt: ref(1_000),
    fault: ref(false), paused: ref(false), busy: ref(false), health: ref('fallback'), refresh: vi.fn(), togglePause: vi.fn(),
  } as unknown as ReturnType<typeof useLiveLogs>)
  const host = mount(['log.read'], 'disconnected')
  const alert = host.querySelector('.diagnostic-notice')
  expect(alert?.textContent).toContain('Live output is unavailable')
  expect(alert?.textContent).toContain('Earlier output may be missing because journal entries expired')
})

it('renders untrusted output literally and keeps repeated rows', async () => {
  const text = '<strong>untrusted</strong>'
  const row = { instance_id: 'instance', generation: 2, at: 100, stream: 'stderr', text }
  ipc.mockResolvedValueOnce({ kind: 'logs', output: { rows: [row, row], truncated: true } })
  const host = mount(['log.tail'])
  await vi.waitFor(() => expect(host.querySelectorAll('pre')).toHaveLength(2))
  expect([...host.querySelectorAll('pre')].map(({ textContent }) => textContent)).toEqual([text, text])
  expect(host.querySelector('pre strong')).toBeNull()
  expect(host.textContent).toContain('Showing a limited excerpt')
})

it('states that reads are unavailable when the daemon lacks the capability', () => {
  const host = mount([])
  expect(host.textContent).toContain('This daemon does not provide this diagnostic read.')
  expect(ipc).not.toHaveBeenCalled()
})

it('keeps the live transcript keyboard-focusable and named for assistive technology', () => {
  const host = mount(['log.read'])
  const pane = host.querySelector<HTMLElement>('.diagnostic-pane')!
  expect(pane.tabIndex).toBe(0)
  expect(pane.getAttribute('aria-label')).toBe('Output transcript')
  pane.focus()
  expect(document.activeElement).toBe(pane)
})

it('offers a reversible complete transcript independently from Pause', async () => {
  const togglePause = vi.fn()
  liveLogs.mockReturnValue({
    rows: ref(Array.from({ length: 128 }, (_, index) => ({
      key: `boot/${index}`, at: index, timeLabel: '12:00:00', stream: 'stdout', text: `output ${index}`, weight: 9,
      profile_id: 'profile', instance_id: 'instance', generation: 1, slot: 0, gap: false,
    }))),
    notices: ref([]), evicted: ref(false), receivedAt: ref(1_000), fault: ref(false), paused: ref(false), busy: ref(false),
    health: ref('live'), refresh: vi.fn(), togglePause,
  } as unknown as ReturnType<typeof useLiveLogs>)
  const host = mount(['log.read'])
  const allRows = [...host.querySelectorAll<HTMLButtonElement>('button')].find((button) => button.textContent?.trim() === 'Show all retained rows')!

  expect(allRows.getAttribute('aria-pressed')).toBe('false')
  allRows.focus()
  allRows.click()
  await nextTick()
  expect(document.activeElement).toBe(allRows)
  expect([...host.querySelectorAll('button')].find((button) => button.textContent?.trim() === 'Use compact transcript')?.getAttribute('aria-pressed')).toBe('true')
  select(host, 'Pause')
  expect(togglePause).toHaveBeenCalledOnce()
  expect([...host.querySelectorAll('button')].find((button) => button.textContent?.trim() === 'Use compact transcript')?.getAttribute('aria-pressed')).toBe('true')
  select(host, 'Use compact transcript')
  await nextTick()
  expect([...host.querySelectorAll('button')].find((button) => button.textContent?.trim() === 'Show all retained rows')?.getAttribute('aria-pressed')).toBe('false')
})

it('keeps a surviving Show All reading anchor when new output arrives after earlier eviction', async () => {
  const rows = ref<DisplayLog[]>(Array.from({ length: 12 }, (_, index) => ({
    key: `boot/${index + 1}`, at: index, timeLabel: '12:00:00', stream: 'stdout', text: `output ${index}`, weight: 9,
    profile_id: 'profile', instance_id: 'instance', generation: 1, slot: 0, gap: false,
  })))
  const paused = ref(true)
  const evicted = ref(true)
  liveLogs.mockReturnValue({
    rows, notices: ref([]), evicted, receivedAt: ref(1_000), fault: ref(false), paused, busy: ref(false),
    health: ref('live'), refresh: vi.fn(), togglePause: vi.fn(),
  } as unknown as ReturnType<typeof useLiveLogs>)
  const host = mount(['log.read'])
  const pane = host.querySelector<HTMLElement>('.diagnostic-pane')!
  Object.defineProperties(pane, {
    clientWidth: { configurable: true, value: 620 },
    clientHeight: { configurable: true, value: 100 },
    scrollHeight: { configurable: true, value: 600 },
  })
  pane.getBoundingClientRect = () => ({ top: 0, bottom: 100, left: 0, right: 620, width: 620, height: 100, x: 0, y: 0, toJSON() {} })

  const list = host.querySelector<HTMLElement>('.diagnostic-lines')!
  const listOffset = list.offsetTop + Number.parseFloat(getComputedStyle(list).paddingTop || '0')
  // Use the composable's wrapped-row estimate as the deterministic DOM geometry.
  const assignRowGeometry = () => {
    for (const element of host.querySelectorAll<HTMLElement>('[data-log-key]')) {
      const index = rows.value.findIndex((row) => row.key === element.dataset.logKey)
      const before = rows.value.slice(0, index).reduce((sum, row) => sum + estimateLogRowHeight(row, 800), 0)
      const height = estimateLogRowHeight(rows.value[index]!, 800)
      element.getBoundingClientRect = () => {
        const top = listOffset + before - pane.scrollTop
        return { top, bottom: top + height, left: 0, right: 620, width: 620, height, x: 0, y: top, toJSON() {} }
      }
    }
  }
  assignRowGeometry()
  pane.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: 1 }))
  pane.scrollTop = 190
  pane.dispatchEvent(new Event('scroll'))

  select(host, 'Show all retained rows')
  await nextTick()
  assignRowGeometry()
  const before = host.querySelector<HTMLElement>('[data-log-key="boot/5"]')!.getBoundingClientRect().top
  expect(host.querySelectorAll('[data-log-key]')).toHaveLength(12)

  rows.value = [...rows.value, { ...rows.value.at(-1)!, key: 'boot/13', at: 13, text: 'incoming output' }]
  await nextTick()
  assignRowGeometry()
  const after = host.querySelector<HTMLElement>('[data-log-key="boot/5"]')!.getBoundingClientRect().top
  expect(after).toBeCloseTo(before)
  expect(host.textContent).not.toContain('The row you were reading left the excerpt')
  expect(host.querySelectorAll('[data-log-key]')).toHaveLength(13)
  expect(paused.value).toBe(true)
})

it('preserves the reading row while toggling compact and complete presentation when paused', async () => {
  const rows = ref<DisplayLog[]>(Array.from({ length: 40 }, (_, index) => ({
    key: `boot/${index + 1}`, at: index, timeLabel: '12:00:00', stream: 'stdout', text: `output ${index}`, weight: 9,
    profile_id: 'profile', instance_id: 'instance', generation: 1, slot: 0, gap: false,
  })))
  const paused = ref(true)
  liveLogs.mockReturnValue({
    rows, notices: ref([]), evicted: ref(false), receivedAt: ref(1_000), fault: ref(false), paused, busy: ref(false),
    health: ref('live'), refresh: vi.fn(), togglePause: vi.fn(),
  } as unknown as ReturnType<typeof useLiveLogs>)
  const host = mount(['log.read'])
  const pane = host.querySelector<HTMLElement>('.diagnostic-pane')!
  Object.defineProperties(pane, {
    clientWidth: { configurable: true, value: 620 },
    clientHeight: { configurable: true, value: 100 },
    scrollHeight: { configurable: true, value: 2_000 },
  })
  pane.getBoundingClientRect = () => ({ top: 0, bottom: 100, left: 0, right: 620, width: 620, height: 100, x: 0, y: 0, toJSON() {} })
  const list = host.querySelector<HTMLElement>('.diagnostic-lines')!
  const listOffset = list.offsetTop + Number.parseFloat(getComputedStyle(list).paddingTop || '0')
  const assignRowGeometry = () => {
    for (const element of host.querySelectorAll<HTMLElement>('[data-log-key]')) {
      const index = rows.value.findIndex((row) => row.key === element.dataset.logKey)
      const before = rows.value.slice(0, index).reduce((sum, row) => sum + estimateLogRowHeight(row, 800), 0)
      const height = estimateLogRowHeight(rows.value[index]!, 800)
      element.getBoundingClientRect = () => {
        const top = listOffset + before - pane.scrollTop
        return { top, bottom: top + height, left: 0, right: 620, width: 620, height, x: 0, y: top, toJSON() {} }
      }
    }
  }
  assignRowGeometry()
  pane.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: 1 }))
  const anchorIndex = 13
  pane.scrollTop = listOffset + rows.value.slice(0, anchorIndex).reduce((sum, row) => sum + estimateLogRowHeight(row, 800), 0) - 20
  pane.dispatchEvent(new Event('scroll'))
  const anchor = 'boot/14'
  const originalOffset = host.querySelector<HTMLElement>(`[data-log-key="${anchor}"]`)!.getBoundingClientRect().top

  select(host, 'Show all retained rows')
  await nextTick()
  assignRowGeometry()
  expect(host.querySelectorAll('[data-log-key]')).toHaveLength(40)
  expect(host.querySelector<HTMLElement>(`[data-log-key="${anchor}"]`)!.getBoundingClientRect().top).toBeCloseTo(originalOffset)

  select(host, 'Use compact transcript')
  await nextTick()
  assignRowGeometry()
  expect(host.querySelector('[data-log-key="boot/14"]')).toBeTruthy()
  expect(host.querySelector<HTMLElement>(`[data-log-key="${anchor}"]`)!.getBoundingClientRect().top).toBeCloseTo(originalOffset)
  expect(paused.value).toBe(true)
})

it.each([
  { outputState: 'captured', truncated: false, populated: false, notice: 'No lines in captured output' },
  { outputState: 'unavailable', truncated: false, populated: false, notice: 'No output was retained for this report.' },
  { outputState: 'captured', truncated: true, populated: false, notice: 'Showing a limited excerpt of the snapshot.' },
  { outputState: 'captured', truncated: false, populated: true, notice: 'Captured worker trace' },
])('renders crash output separately for $outputState, truncated=$truncated, populated=$populated', async ({ outputState, truncated, populated, notice }) => {
  const report = {
    id: 'report', profile_id: 'profile', slot: 0, reason: 'Worker exited',
    exit: { at: 100, code: 1, signal: null, forced: false },
  }
  const rows = populated
    ? [{ instance_id: 'instance', at: 100, generation: 1, stream: 'stderr', text: 'Captured worker trace' }]
    : []
  ipc.mockResolvedValueOnce({ kind: 'crashes', reports: [report] })
    .mockResolvedValueOnce({ kind: 'crash', report, output_state: outputState, output: { rows, truncated } })
  const host = mount(['worker.crashes', 'worker.crash.get'])
  ;[...host.querySelectorAll('button')].find((button) => button.textContent?.trim() === 'Crashes')!.click()
  await vi.waitFor(() => expect(host.querySelector('.diagnostic-report-link')).toBeTruthy())
  host.querySelector<HTMLButtonElement>('.diagnostic-report-link')!.click()
  await vi.waitFor(() => expect(host.textContent).toContain(notice))
  expect(host.textContent?.includes('No lines in captured output')).toBe(outputState === 'captured' && !truncated && !populated)
  expect(host.querySelectorAll('pre')).toHaveLength(rows.length)
})

function select(host: HTMLElement, name: string) {
  const button = [...host.querySelectorAll('button')].find((element) => element.textContent?.trim() === name)
  if (!button) throw Error(`Missing button: ${name}`)
  button.click()
}

it('shows fresh zero, stale last known and unsupported independently in queue current', async () => {
  ipc.mockResolvedValueOnce({ kind: 'queue_current', result: {
    enabled: true, polling: { state: 'ready' }, queues: [
      { connection: 'database', queue: 'empty', requested_queue: 'empty',
        pending: { state: 'fresh', value: 0, observed_at: 100, last_known: null } },
      { connection: 'redis', queue: 'primary', requested_queue: null,
        pending: { state: 'stale', value: null, observed_at: null, reason: 'timeout', last_known: { value: 12, observed_at: 50 } } },
      { connection: 'sync', queue: 'other', requested_queue: 'other',
        pending: { state: 'unsupported', value: null, observed_at: null, reason: 'driver_unsupported', last_known: null } },
    ],
  } })
  const host = mount(['metrics.queue.current'])
  select(host, 'Metrics')
  await vi.waitFor(() => expect(host.querySelectorAll('tbody tr')).toHaveLength(3))
  const rows = Array.from(host.querySelectorAll('tbody tr'), (row) => Array.from(row.querySelectorAll('td'), (cell) => cell.textContent?.trim()))
  expect(rows[0]?.[1]).toBe('0')
  expect(rows[1]?.[1]).toBe('—')
  expect(rows[1]?.[2]).toContain('Last known 12')
  expect(rows[2]?.[1]).toBe('—')
  expect(rows[2]?.[2]).toContain('Unsupported adapter')
})

it('identifies the selected episode and restores focus independently of its restart charge', async () => {
  const identity = { kind: 'worker', profile_id: 'reports', slot: 1, instance_id: 'first', generation: 2 }
  const episode = (id: string, opened_at: number) => ({
    id, identity, opened_at, breach_observed_at: opened_at, state: 'active', restart: 'attempt_charged', rule_revision: 1,
    rule: { metric: 'cpu_percent', breach_at: 100, clear_at: 50, restart: true },
    breach_evidence: { metric: 'cpu_percent', value: 132 },
    evidence: { state: 'unknown', value: null }, closed_at: null, closed_reason: null,
  })
  ipc.mockResolvedValueOnce({ kind: 'alerts', result: { alerts: [episode('one', 130), episode('two', 120)], next_cursor: null } })
  const host = mount(['metrics.alerts.list'])
  select(host, 'Alerts')
  await vi.waitFor(() => expect(host.querySelectorAll('.episode-link')).toHaveLength(2))
  host.querySelectorAll<HTMLButtonElement>('.episode-link')[1]!.click()
  await vi.waitFor(() => expect(document.activeElement?.id).toBe('alert-detail-title'))
  expect(host.querySelector('.episode-inspection')?.textContent).toContain('Generation 2')
  expect(host.querySelector('.episode-inspection')?.textContent).toContain('Attempt charged')
  expect(host.querySelector('.episode-inspection')?.textContent).toContain('Check Workers for observed process state.')
  select(host, 'Back to alerts')
  await vi.waitFor(() => expect(document.activeElement).toBe(host.querySelectorAll('.episode-link')[1]))
})

it('removes both chart and data table when history lineage changes', async () => {
  ipc.mockImplementation((_method, args) => {
    const request = args as { read: { kind: string; range: { from: number } }; cursor?: string }
    if (request.read.kind === 'process_current') return Promise.resolve({ kind: 'process_current', result: { processes: [] } })
    if (request.cursor) return Promise.reject('history_lineage_changed')
    const { from } = request.read.range
    return Promise.resolve({ kind: 'process_history', result: {
      resolution: 'raw', retention_floor: from, next_cursor: 'opaque', has_more: true,
      items: [{ sequence: '1', kind: 'worker', profile_id: 'p1', slot: 1, instance_id: 'i1', generation: 1, observed_at: from,
        cpu_percent: { state: 'fresh', value: 145 }, rss_bytes: { state: 'unknown', value: null } }],
    } })
  })
  const host = mount(['metrics.process.current', 'metrics.process.history'])
  select(host, 'Metrics')
  await vi.waitFor(() => expect(host.textContent).toContain('No running process observations'))
  select(host, 'History')
  await vi.waitFor(() => expect(host.querySelector('.history-plot')).toBeTruthy())
  expect(host.textContent).toContain('Requested range')
  expect(host.textContent).toContain('Loaded extent')
  expect(host.textContent).toContain('Incomplete scan')
  select(host, 'View data')
  await vi.waitFor(() => expect(host.querySelector('#metrics-history-data')).toBeTruthy())
  select(host, 'Load more history')
  await vi.waitFor(() => expect(host.textContent).toContain('The metrics database changed'))
  expect(host.querySelector('.history-plot')).toBeNull()
  expect(host.querySelector('#metrics-history-data')).toBeNull()
  expect(host.textContent).not.toContain('Load more history')
})

it.each([0, 2])('offers retention recovery after %i loaded pages', async (loadedPages) => {
  let reads = 0
  ipc.mockImplementation((_method, args) => {
    const { read, cursor } = args as { read: { kind: string; range: { from: number } }; cursor?: string }
    if (read.kind === 'process_current') return Promise.resolve({ kind: 'process_current', result: { processes: [] } })
    const { from } = read.range
    reads += 1
    if (reads > loadedPages && cursor !== 'retained') {
      return Promise.reject({ history_expired: { recovery_cursor: 'retained', retention_floor: from + 10 } })
    }
    return Promise.resolve({ kind: 'process_history', result: {
      resolution: 'raw', retention_floor: from, next_cursor: `cursor-${reads}`, has_more: cursor !== 'retained',
      items: [{ sequence: String(reads), kind: 'worker', profile_id: 'p1', slot: 1, instance_id: 'i1', generation: 1,
        observed_at: from + reads, cpu_percent: { state: 'fresh', value: 145 }, rss_bytes: { state: 'unknown', value: null } }],
    } })
  })
  const host = mount(['metrics.process.current', 'metrics.process.history'])
  select(host, 'Metrics')
  await vi.waitFor(() => expect(host.textContent).toContain('No running process observations'))
  select(host, 'History')
  for (let index = 0; index < loadedPages; index++) {
    await vi.waitFor(() => expect(host.textContent).toContain(`· ${index + 1} rows`))
    select(host, 'Load more history')
  }
  await vi.waitFor(() => expect(host.textContent).toContain('Continue from retained history'))
  expect(host.textContent?.includes('Continuing replaces the currently loaded rows.')).toBe(loadedPages > 0)
  select(host, 'Continue from retained history')
  await vi.waitFor(() => expect(host.textContent).toContain('Retention gap'))
  expect(host.textContent).toContain('· 1 rows')
  expect(host.textContent).not.toContain('Continue from retained history')
  expect(ipc.mock.calls.at(-1)?.[1]).toMatchObject({ cursor: 'retained' })
})

it('labels the older replacement page and returns to latest without reusing its cursor', async () => {
  const first = { kind: 'alerts', result: { alerts: [], next_cursor: 'older' } }
  ipc.mockResolvedValueOnce(first).mockResolvedValueOnce({ kind: 'alerts', result: { alerts: [], next_cursor: null } })
    .mockResolvedValueOnce(first)
  const host = mount(['metrics.alerts.list'])
  select(host, 'Alerts')
  await vi.waitFor(() => expect(host.textContent).toContain('Older alerts'))
  select(host, 'Older alerts')
  await vi.waitFor(() => expect(host.textContent).toContain('Showing older retained episodes'))
  expect(host.textContent).not.toContain('Older alerts')
  expect(ipc.mock.calls[1]?.[1]).toMatchObject({ cursor: 'older' })
  select(host, 'Latest alerts')
  await vi.waitFor(() => expect(host.textContent).not.toContain('Showing older retained episodes'))
  expect(host.textContent).toContain('Older alerts')
  expect(ipc.mock.calls[2]?.[1]).not.toHaveProperty('cursor')
})
