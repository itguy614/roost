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
