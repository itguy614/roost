import { createCleanUI } from '@itguy614/clean-ui'
import { invoke } from '@tauri-apps/api/core'
import { afterEach, expect, it, vi } from 'vitest'
import { createApp, h } from 'vue'
import type { ProjectDetail } from '../projectOperations'
import ProjectDiagnostics from './ProjectDiagnostics.vue'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
const ipc = vi.mocked(invoke)
let cleanup = () => {}
afterEach(() => { cleanup(); ipc.mockReset() })

function mount(capabilities: string[]) {
  const host = document.createElement('div')
  document.body.append(host)
  const detail: ProjectDetail = {
    capabilities, profiles: [], workers: [], worker_phase: 'stopped', provider: 'system', revision: 1,
    config_owner: 'local', scheduler: null, autostart: false, watch: null, watch_enabled: false, connections: null,
  }
  const context = createApp({ render: () => h(ProjectDiagnostics, { detail, project: 'test-project', active: true }) })
  context.use(createCleanUI()).mount(host)
  cleanup = () => { context.unmount(); host.remove() }
  return host
}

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
