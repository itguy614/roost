<script setup lang="ts">
import {
  CuiButton, CuiEmptyState, CuiTable, CuiTableBody, CuiTableCell, CuiTableHead, CuiTableRow,
} from '@itguy614/clean-ui'
import { computed, nextTick, ref, watch } from 'vue'
import { dateText, formatMeasurement, gaugeLabel, generationLabel, profileLabel, restartLabel } from './metricDisplay'
import type { Episode } from './metricTypes'

const props = defineProps<{
  entries: Episode[]; profiles: { id: string; name: string }[] | null; hasMore: boolean; busy: boolean; active: boolean; automaticSnapshot: boolean
}>()
const emit = defineEmits<{ loadMore: [] }>()
const activeId = ref<string>()
const heading = ref<HTMLElement>()
const rows = new Map<string, HTMLElement>()
const priorSelection = ref<Episode>()
const currentSelection = computed(() => props.entries.find((entry) => entry.id === activeId.value))
const selected = computed(() => currentSelection.value ?? priorSelection.value)
const closedReasons: Record<string, string> = {
  daemon_restarted: 'Daemon restarted',
  rule_changed: 'Threshold changed',
  recovered: 'Threshold cleared',
  generation_ended: 'Generation ended',
  process_ended: 'Process ended',
}
const worker = (entry: Episode) => profileLabel('worker', entry.identity.profile_id, props.profiles)
const metric = (entry: Episode) => entry.rule.metric === 'cpu_percent' ? 'CPU' : 'RSS'
watch(() => props.entries, () => {
  if (currentSelection.value) priorSelection.value = currentSelection.value
  else if (!props.automaticSnapshot) {
    activeId.value = undefined
    priorSelection.value = undefined
  }
})

async function inspect(id: string) {
  activeId.value = id
  priorSelection.value = currentSelection.value
  await nextTick()
  heading.value?.focus()
}
async function close() {
  const id = activeId.value
  const listHeading = heading.value?.closest('.metrics-panel')?.querySelector<HTMLElement>('.metrics-header h2')
  activeId.value = undefined
  priorSelection.value = undefined
  await nextTick()
  if (id) (rows.get(id) ?? listHeading)?.focus()
}
</script>

<template>
  <section v-if="selected" class="episode-inspection" aria-labelledby="alert-detail-title">
    <CuiButton size="sm" variant="ghost" @click="close">Back to alerts</CuiButton>
    <h3 id="alert-detail-title" ref="heading" tabindex="-1">{{ metric(selected) }} episode · {{ worker(selected) }}</h3>
    <p class="subtitle">{{ generationLabel(selected.identity) }} · Opened {{ dateText(selected.opened_at) }}</p>
    <p v-if="!currentSelection" class="subtitle" role="status">This episode is outside the latest page. Showing its last read details.</p>
    <dl>
      <dt>Episode</dt>
      <dd>{{ selected.state === 'active' ? 'Active' : 'Closed' }}
        <template v-if="selected.closed_at !== null"> · {{ dateText(selected.closed_at) }}</template>
        <template v-if="selected.closed_reason"> · {{ closedReasons[selected.closed_reason] ?? 'Episode ended' }}</template>
      </dd>
      <dt>Trigger</dt>
      <dd>{{ formatMeasurement(selected.breach_evidence.value, selected.breach_evidence.metric) }} · {{ dateText(selected.breach_observed_at) }}</dd>
      <dt>Thresholds</dt>
      <dd>{{ formatMeasurement(selected.rule.breach_at, selected.rule.metric) }} breach, {{ formatMeasurement(selected.rule.clear_at, selected.rule.metric) }} clear · Revision {{ selected.rule_revision }}</dd>
      <dt v-if="selected.state === 'active'">Latest evidence</dt>
      <dd v-if="selected.state === 'active'">
        {{ selected.evidence.state === 'fresh' ? formatMeasurement(selected.evidence.value, selected.rule.metric) : gaugeLabel(selected.evidence) }}
      </dd>
      <dt>Restart</dt>
      <dd>{{ restartLabel(selected.restart) }}<template v-if="selected.restart === 'attempt_charged'"> · Check Workers for observed process state.</template></dd>
    </dl>
  </section>
  <template v-else>
    <CuiTable v-if="entries.length" size="sm" aria-label="Resource alert episodes">
      <CuiTableHead><CuiTableRow>
        <CuiTableCell header scope="col">Opened (local time)</CuiTableCell>
        <CuiTableCell header scope="col">Worker / Trigger</CuiTableCell>
        <CuiTableCell header scope="col">Episode</CuiTableCell>
        <CuiTableCell header scope="col">Restart</CuiTableCell>
      </CuiTableRow></CuiTableHead>
      <CuiTableBody>
        <CuiTableRow v-for="entry in entries" :key="entry.id">
          <CuiTableCell>
            <button :ref="(el) => el ? rows.set(entry.id, el as HTMLElement) : rows.delete(entry.id)" type="button"
              class="episode-link" :aria-label="`${worker(entry)} ${metric(entry)} episode, ${dateText(entry.opened_at)}`"
              @click="inspect(entry.id)">{{ dateText(entry.opened_at) }}</button>
          </CuiTableCell>
          <CuiTableCell>{{ worker(entry) }} · {{ generationLabel(entry.identity) }}
            <div class="subtitle">{{ metric(entry) }} {{ formatMeasurement(entry.breach_evidence.value, entry.breach_evidence.metric) }}</div>
          </CuiTableCell>
          <CuiTableCell :class="{ 'active-episode': entry.state === 'active' }">{{ entry.state === 'active' ? 'Active' : 'Closed' }}</CuiTableCell>
          <CuiTableCell>{{ restartLabel(entry.restart) }}</CuiTableCell>
        </CuiTableRow>
      </CuiTableBody>
    </CuiTable>
    <CuiEmptyState v-else size="sm" title="No retained resource alerts" />
    <div v-if="hasMore" class="episode-inspection">
      <CuiButton size="sm" :disabled="busy || !active" @click="emit('loadMore')">Older alerts</CuiButton>
    </div>
  </template>
</template>

<style scoped>
.episode-inspection { padding: .5rem .65rem; }
.episode-inspection h3 { font-weight: 650; margin-block: .3rem; overflow-wrap: anywhere; }
.episode-inspection dl { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: .35rem .65rem; margin-top: .5rem; }
dt { font-weight: 600; }
dd { margin: 0; overflow-wrap: anywhere; }
.episode-link { color: var(--cui-primary); text-align: start; cursor: pointer; }
.active-episode { color: var(--cui-warning); }
</style>
