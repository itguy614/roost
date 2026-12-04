import { createCleanUI } from '@itguy614/clean-ui'
import { createApp, h, nextTick, ref } from 'vue'
import { expect, it } from 'vitest'
import AlertEpisodes from './AlertEpisodes.vue'
import type { Episode } from './metricTypes'

const episode = (id: string, state: Episode['state']): Episode => ({
  id, state, identity: { kind: 'worker', profile_id: id, slot: 0, instance_id: id, generation: 1 },
  opened_at: 100, breach_observed_at: 100, rule_revision: 1,
  rule: { metric: 'cpu_percent', breach_at: 100, clear_at: 50, restart: false },
  breach_evidence: { metric: 'cpu_percent', value: 132 },
  evidence: { state: 'unknown', value: null },
  closed_at: state === 'closed' ? 105 : null, closed_reason: state === 'closed' ? 'recovered' : null,
  restart: 'off',
})

it('keeps the inspected episode and focused heading when live updates change the latest page', async () => {
  const rows = ref([episode('selected', 'active')])
  const root = document.createElement('div')
  root.innerHTML = '<section class="metrics-panel"><header class="metrics-header"><h2 tabindex="-1">Resource alerts</h2></header><div></div></section>'
  document.body.append(root)
  const panel = root.querySelector('.metrics-panel > div')!
  const app = createApp(() => h(AlertEpisodes, {
    entries: rows.value, profiles: null, active: true, busy: false, hasMore: true, automaticSnapshot: true,
  }))
  app.use(createCleanUI()).mount(panel)
  try {
    root.querySelector<HTMLButtonElement>('.episode-link')!.click()
    await nextTick()
    const title = root.querySelector('#alert-detail-title')
    expect(document.activeElement).toBe(title)
    rows.value = [episode('new', 'active'), episode('selected', 'closed')]
    await nextTick()
    expect(root.querySelector('.episode-inspection')?.textContent).toContain('Threshold cleared')
    expect(document.activeElement).toBe(title)
    rows.value = [episode('new', 'active')]
    await nextTick()
    expect(root.querySelector('.episode-inspection')?.textContent).toContain('outside the latest page')
    expect(document.activeElement).toBe(title)
    ;[...root.querySelectorAll('button')].find((button) => button.textContent?.trim() === 'Back to alerts')!.click()
    await nextTick()
    expect(document.activeElement).toBe(root.querySelector('h2'))
  } finally {
    app.unmount()
    root.remove()
  }
})
