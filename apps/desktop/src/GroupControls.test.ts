import { createCleanUI } from '@itguy614/clean-ui'
import { createApp, h, nextTick, shallowRef } from 'vue'
import { afterEach, expect, it, vi } from 'vitest'
import GroupControls from './GroupControls.vue'
import type { GroupMember, GroupPanel } from './groupTypes'
import { useProjectOperations } from './projectOperations'

const group = { id: 'fleet', revision: 7, name: 'Fleet', root_path: '/tmp/monorepo' }
const directory = { entries: [group], capabilities: ['group.start', 'group.restart', 'group.stop'] }
const unmount: (() => void)[] = []

function member(id: string, overrides: Partial<GroupMember> = {}): GroupMember {
  return { project: { id, name: id }, workers: 'stopped', scheduler: null,
    observed: { state: 'unavailable' }, launchable: { workers: false, scheduler: false }, ...overrides }
}

function mount(members: GroupMember[], pages = 1) {
  const root = document.createElement('div')
  document.body.append(root)
  const operations = useProjectOperations(vi.fn(), vi.fn())
  const panel = shallowRef<GroupPanel>({ group, members, page: 0, pages })
  const app = createApp({ render: () => h(GroupControls, {
    directory, panel: panel.value, projects: [], locked: false, operations,
  }) }).use(createCleanUI())
  app.mount(root)
  unmount.push(() => { app.unmount(); root.remove() })
  const button = (label: string) => [...root.querySelectorAll('button')].find((node) => node.textContent?.trim() === label)
  return { root, panel, button, operations }
}

afterEach(() => unmount.splice(0).forEach((destroy) => destroy()))

it('offers Stop for the full group on either page even when stopped intent hides off-page recovery work', async () => {
  const members = Array.from({ length: 9 }, (_, n) => member(`project-${n + 1}`))
  members[8].observed = null
  const app = mount(members, 2)
  expect(app.root.textContent).toContain('Edit shared-watch settings through the Roost CLI.')
  expect(app.root.textContent).toContain('No shared directories configured.')
  expect(app.root.textContent).not.toContain('Recovery blocked')
  app.button('Stop group')!.click()
  expect(app.operations.confirmation.value?.action).toMatchObject({
    kind: 'group_lifecycle', operation: 'stop', revision: 7,
    members: members.map(({ project }) => project.id),
  })
  expect(app.operations.confirmation.value?.message).toContain('project-9')
  app.operations.cancel()

  const clean = { desired: 0, running: 0, unresolved: 0 }
  app.panel.value = { ...app.panel.value, page: 1, members: members.map((item, index) => ({
    ...item,
    observed: index === 8 ? {
      state: 'available', summary: { workers: { ...clean, unresolved: 1 }, scheduler: clean },
    } : null,
  })) }
  await nextTick()
  expect(app.root.textContent).toContain('Recovery blocked')
  expect(app.button('Stop group')?.disabled).toBe(false)
  expect(app.button('Start group')).toBeUndefined()
})

it('offers Start only for stopped enabled services and distinguishes unavailable configuration', async () => {
  const active = member('running', { workers: 'running', launchable: { workers: true, scheduler: false } })
  const app = mount([active, member('unconfigured'), member('disabled', { scheduler: 'stopped' })])
  expect(app.button('Start group')).toBeUndefined()
  expect(app.button('Restart group')?.disabled).toBe(false)
  expect(app.button('Stop group')?.disabled).toBe(false)

  const ready = member('stopped', { scheduler: 'stopped', launchable: { workers: false, scheduler: true } })
  app.panel.value = { ...app.panel.value, members: [active, ready] }
  await nextTick()
  expect(app.button('Start group')?.disabled).toBe(false)

  app.panel.value = { ...app.panel.value, members: [member('empty')] }
  await nextTick()
  expect(app.button('Start group')).toBeUndefined()
  expect(app.button('Restart group')).toBeUndefined()
  expect(app.root.textContent).toContain('No workers or schedulers are enabled')

  app.panel.value = { ...app.panel.value, members: [member('legacy', { launchable: null })] }
  await nextTick()
  expect(app.button('Start group')?.disabled).toBe(false)
  expect(app.root.textContent).toContain('This daemon does not report enabled services')
})
