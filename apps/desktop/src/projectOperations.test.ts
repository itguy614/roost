import { invoke } from '@tauri-apps/api/core'
import { beforeEach, expect, it, vi } from 'vitest'
import { useProjectOperations } from './projectOperations'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
const ipc = vi.mocked(invoke)
const project = { id: 'project', name: 'Dispatch', path: '/tmp/Dispatch' }

beforeEach(() => ipc.mockReset())

it('accepts registration only after a native choice and selects the returned UUID', async () => {
  ipc.mockResolvedValueOnce(null)
    .mockResolvedValueOnce('/tmp/TestApp')
    .mockResolvedValueOnce({ project_id: 'registered', operation_id: 'op' })
  const refresh = vi.fn()
  const select = vi.fn()
  const ops = useProjectOperations(refresh, select)
  await ops.add()
  expect(ipc).toHaveBeenCalledTimes(1)
  expect(select).not.toHaveBeenCalled()
  await ops.add()
  expect(ipc).toHaveBeenLastCalledWith('project_action', {
    action: { kind: 'add', path: '/tmp/TestApp' }, key: expect.stringMatching(/^[a-f\d-]{36}$/),
  })
  expect(select).toHaveBeenCalledWith('registered')
  expect(refresh).toHaveBeenCalledOnce()
})

it('looks up the original mutation key without resubmitting after a lost reply', async () => {
  ipc.mockResolvedValueOnce('prepared-runtime')
    .mockRejectedValueOnce({ kind: 'uncertain' })
    .mockResolvedValueOnce({ project_id: 'project', operation_id: 'op' })
  const ops = useProjectOperations(vi.fn(), vi.fn())
  await ops.launch('restart_workers', project, 'Worker restart', true)
  expect(ops.replay.value).toBeDefined()
  expect(ops.locked.value).toBe(true)
  expect(ipc).toHaveBeenNthCalledWith(1, 'resolve_project_php', { id: 'project', provider: 'system' })
  expect(ipc.mock.calls[1][1]).toMatchObject({
    action: { kind: 'restart_workers', id: 'project', ticket: 'prepared-runtime', allow_horizon: false },
  })
  ops.act({ kind: 'stop_workers', id: 'project' }, 'Worker stop', project)
  expect(ipc).toHaveBeenCalledTimes(2)
  const original = ipc.mock.calls[1][1] as { key: string }
  await ops.reconcile()
  expect(ipc.mock.calls[2]).toEqual(['reconcile_project_action', { key: original.key, discard: false }])
  expect(ops.notice.value?.title).toContain('/tmp/Dispatch')
  expect(ops.notice.value?.text).toContain('Accepted by the daemon')
  expect(ops.replay.value).toBeUndefined()
})

it('creates the scheduler before preparing PHP and submitting a separate start', async () => {
  const receipt = { project_id: project.id, operation_id: 'op' }
  const ops = useProjectOperations(vi.fn(), vi.fn())
  ipc.mockResolvedValueOnce(receipt).mockImplementationOnce(async () => {
    expect(ops.locked.value).toBe(true)
    expect(ops.notice.value).toBeUndefined()
    return 'prepared-runtime'
  }).mockResolvedValueOnce(receipt)
  await ops.launch('start_scheduler', project, 'Start scheduler', false, undefined, true)
  expect(ipc.mock.calls).toEqual([
    ['project_action', { action: { kind: 'configure_scheduler', id: project.id }, key: expect.any(String) }],
    ['resolve_project_php', { id: project.id, provider: null }],
    ['project_action', { action: { kind: 'start_scheduler', id: project.id, ticket: 'prepared-runtime' }, key: expect.any(String) }],
  ])
  expect((ipc.mock.calls[0][1] as { key: string }).key).not.toBe((ipc.mock.calls[2][1] as { key: string }).key)
  expect(ops.notice.value?.title).toContain('Start scheduler')
})

it.each([{ kind: 'rejected', reason: 'conflict' }, { kind: 'uncertain' }])(
  'leaves start unapplied after scheduler setup is $kind', async (error) => {
    const receipt = { project_id: project.id, operation_id: 'op' }
    ipc.mockRejectedValueOnce(error).mockResolvedValueOnce(receipt)
    const ops = useProjectOperations(vi.fn(), vi.fn())
    await ops.launch('start_scheduler', project, 'Start scheduler', false, undefined, true)
    expect(ipc).toHaveBeenCalledTimes(1)
    expect(ops.replay.value?.action.kind).toBe(error.kind === 'uncertain' ? 'configure_scheduler' : undefined)
    if (error.kind === 'uncertain') {
      await ops.reconcile()
      expect(ipc.mock.calls.map(([command]) => command)).toEqual(['project_action', 'reconcile_project_action'])
    }
  },
)

it('requires explicit Horizon confirmation and uses a new idempotency key for changed arguments', async () => {
  ipc.mockResolvedValueOnce('prepared-runtime')
    .mockRejectedValueOnce({ kind: 'rejected', reason: 'horizon' })
    .mockResolvedValueOnce({ project_id: 'project', operation_id: 'op' })
  const ops = useProjectOperations(vi.fn(), vi.fn())
  await ops.launch('start_workers', project, 'Worker start', false)
  expect(ipc).toHaveBeenCalledTimes(2)
  expect(ops.confirmation.value?.message).toContain('Horizon')
  ops.confirm()
  expect(ipc.mock.calls[2][1]).toMatchObject({ action: { allow_horizon: true } })
  expect((ipc.mock.calls[2][1] as { key: string }).key).not.toBe((ipc.mock.calls[1][1] as { key: string }).key)
  await vi.waitFor(() => expect(ops.notice.value?.text).toContain('Accepted by the daemon'))
})


it('allows leaving a disconnected receipt lookup without submitting a replacement', async () => {
  ipc.mockRejectedValueOnce({ kind: 'uncertain' })
    .mockRejectedValueOnce({ kind: 'connection', fault: 'offline' })
    .mockResolvedValueOnce(null)
  const ops = useProjectOperations(vi.fn(), vi.fn())
  ops.act({ kind: 'stop_workers', id: project.id }, 'Stop workers', project)
  await vi.waitFor(() => expect(ops.replay.value).toBeDefined())
  const key = ops.replay.value?.key
  await ops.reconcile()
  expect(ops.replay.value?.key).toBe(key)
  await ops.reconcile(true)
  expect(ops.locked.value).toBe(false)
  expect(ipc.mock.calls.map(([command]) => command)).toEqual([
    'project_action', 'reconcile_project_action', 'reconcile_project_action',
  ])
  expect(ipc).toHaveBeenLastCalledWith('reconcile_project_action', { key, discard: true })
})

it('returns to current state after an exact receipt lookup finds no committed record', async () => {
  ipc.mockRejectedValueOnce({ kind: 'uncertain' }).mockResolvedValueOnce(null)
  const refresh = vi.fn()
  const ops = useProjectOperations(refresh, vi.fn())
  ops.act({ kind: 'stop_scheduler', id: project.id }, 'Stop scheduler', project)
  await vi.waitFor(() => expect(ops.replay.value).toBeDefined())

  await ops.reconcile()
  expect(ops.locked.value).toBe(false)
  expect(ops.notice.value?.title).toContain('/tmp/Dispatch')
  expect(ops.notice.value?.text).toContain('No committed receipt was found')
  expect(refresh).toHaveBeenCalledTimes(2)
  expect(ipc.mock.calls.map(([command]) => command)).toEqual(['project_action', 'reconcile_project_action'])
})

it('starts an independent desktop session without resubmitting an unresolved operation', async () => {
  ipc.mockRejectedValueOnce({ kind: 'uncertain' })
  const original = useProjectOperations(vi.fn(), vi.fn())
  original.act({ kind: 'stop_workers', id: project.id }, 'Stop workers', project)
  await vi.waitFor(() => expect(original.locked.value).toBe(true))

  const reopened = useProjectOperations(vi.fn(), vi.fn())
  await reopened.reconcile()
  expect(reopened.locked.value).toBe(false)
  expect(reopened.replay.value).toBeUndefined()
  expect(ipc).toHaveBeenCalledOnce()
})

it('recovers a partial group receipt by exact key and leaves failed members untouched', async () => {
  ipc.mockRejectedValueOnce({ kind: 'uncertain' })
    .mockResolvedValueOnce({ group_id: 'fleet', operation_id: 'op', outcomes: [
      { id: 'a', status: 'accepted', workers: true, scheduler: false },
      { id: 'b', status: 'failed', reason: 'horizon' },
      { id: 'c', status: 'unchanged' },
    ] })
  const refresh = vi.fn()
  const ops = useProjectOperations(refresh, vi.fn())
  const action = { kind: 'group_lifecycle', id: 'fleet', revision: 3, operation: 'start', members: ['a', 'b', 'c'], horizon: [] } as const
  ops.group({ ...action, members: [...action.members], horizon: [] }, 'Start group', 'Fleet', 'Start Dispatch, Workshop, Intake?', undefined, { a: 'Dispatch', b: 'Workshop', c: 'Intake' })
  expect(ipc).not.toHaveBeenCalled()
  ops.confirm()
  await vi.waitFor(() => expect(ops.replay.value?.target).toBe('Fleet'))
  const key = ops.replay.value?.key
  await ops.reconcile()
  expect(ipc.mock.calls.map(([command]) => command)).toEqual(['group_action', 'reconcile_group_action'])
  expect(ipc).toHaveBeenLastCalledWith('reconcile_group_action', { key, discard: false })
  expect(ops.notice.value?.outcomes).toEqual([
    { name: 'Dispatch', text: 'Accepted for workers' },
    { name: 'Workshop', text: 'Failed. Horizon requires explicit permission for this project.' },
    { name: 'Intake', text: 'Unchanged' },
  ])
  expect(refresh).toHaveBeenCalledTimes(2)
})

it('reports a daemon without guarded group support without falling back to a legacy request', async () => {
  ipc.mockRejectedValueOnce({ kind: 'rejected', reason: 'group_compatibility' })
  const refresh = vi.fn()
  const ops = useProjectOperations(refresh, vi.fn())
  ops.group({ kind: 'group_lifecycle', id: 'fleet', revision: 3, operation: 'stop', members: ['a'], horizon: [] },
    'Stop group', 'Fleet', 'Stop Dispatch?')
  ops.confirm()
  await vi.waitFor(() => expect(ops.notice.value?.text).toContain('does not accept guarded group operations'))
  expect(ipc).toHaveBeenCalledOnce()
  expect(ops.replay.value).toBeUndefined()
  expect(refresh).toHaveBeenCalledOnce()
})

it('shows preparation outcomes and marks the group launch as unsubmitted', async () => {
  ipc.mockRejectedValueOnce({ kind: 'group_preparation', reason: 'preparation_disconnected', outcomes: [
    { id: 'a', reason: 'prepared' }, { id: 'b', reason: 'preparation_disconnected' }, { id: 'c', reason: 'not_attempted' },
  ] })
  const refresh = vi.fn()
  const ops = useProjectOperations(refresh, vi.fn())
  ops.group({ kind: 'group_lifecycle', id: 'fleet', revision: 3, operation: 'start', members: ['a', 'b', 'c'], horizon: [] },
    'Start group', 'Fleet', undefined, undefined, { a: 'Alpha', b: 'Beta', c: 'Gamma' })
  await vi.waitFor(() => expect(ops.notice.value?.text).toContain('No launch was submitted'))
  expect(ops.notice.value?.outcomes).toEqual([
    { name: 'Alpha', text: 'PHP prepared.' },
    { name: 'Beta', text: 'The daemon disconnected during preparation.' },
    { name: 'Gamma', text: 'Preparation was not attempted.' },
  ])
  expect(ipc).toHaveBeenCalledOnce()
  expect(ops.replay.value).toBeUndefined()
  expect(refresh).toHaveBeenCalledOnce()
})
