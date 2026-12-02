<script setup lang="ts">
import {
  CuiButton, CuiEmptyState, CuiSelect, CuiTable, CuiTableBody, CuiTableCell, CuiTableHead, CuiTableRow,
} from '@itguy614/clean-ui'
import { computed, defineAsyncComponent, ref, watch } from 'vue'
import { historyPoint, orderPoints, windowBounds } from './historySeries'
import { dateText, formatMeasurement, generationLabel, identityKey, profileLabel, type Measurement } from './metricDisplay'
import type { HistorySnapshot, ProcessHistory, QueueHistory, Range } from './metricTypes'

const HistoryPlot = defineAsyncComponent(() => import('./HistoryPlot.vue'))
const props = defineProps<{
  snapshot: HistorySnapshot; range: Range; profiles: { id: string; name: string }[] | null;
  capacity: boolean; busy: boolean; active: boolean; expiredFloor?: number; gap?: number;
  initialSelection?: { key: string; label: string };
}>()
const emit = defineEmits<{ loadMore: []; recover: [] }>()
const selection = ref(props.initialSelection?.key ?? '')
const processMetric = ref<'cpu_percent' | 'rss_bytes'>('cpu_percent')
const inspectData = ref(false)
const tablePage = ref(0)
const tablePageSize = 32
const process = computed(() => props.snapshot.kind === 'process_history')
const measurement = computed<Measurement>(() => process.value ? processMetric.value : 'pending')
const all = computed(() => props.snapshot.result.items)
const rowKey = (row: ProcessHistory | QueueHistory) =>
  'profile_id' in row ? identityKey(row) : JSON.stringify([row.connection, row.queue])

const loadedSeries = computed(() => Array.from(new Map(all.value.map((row) => [
  rowKey(row), 'profile_id' in row
    ? `${profileLabel(row.kind, row.profile_id, props.profiles)} · ${generationLabel(row)} · ${row.instance_id.slice(0, 8)}`
    : `${row.connection} / ${row.queue ?? 'Unresolved default'}`,
])).entries(), ([value, label]) => ({ value, label })))
const seriesOptions = computed(() => {
  const requested = props.initialSelection
  if (process.value && requested && !loadedSeries.value.some((option) => option.value === requested.key)) {
    return [{ value: requested.key, label: `${requested.label} · Outside loaded rows` }, ...loadedSeries.value]
  }
  return loadedSeries.value
})
watch(seriesOptions, (options) => {
  if (!options.some((option) => option.value === selection.value)) selection.value = options[0]?.value ?? ''
}, { immediate: true })

const extent = computed(() => {
  if (!all.value.length) return undefined
  const times = all.value.map(windowBounds)
  return { from: Math.min(...times.map(([from]) => from)), to: Math.max(...times.map(([, to]) => to)) }
})
const plotRange = computed(() => {
  const { from, to } = extent.value ?? props.range
  return { from, to: to === from ? from + 1 : to }
})
const points = computed(() => orderPoints(all.value
  .filter((row) => rowKey(row) === selection.value)
  .map((row) => historyPoint(row, measurement.value))))
const haveValues = computed(() => points.value.some((point) => point.value !== null))
const incomplete = computed(() => props.snapshot.result.has_more || props.expiredFloor !== undefined)
const tableRows = computed(() => points.value.slice(tablePage.value * tablePageSize, (tablePage.value + 1) * tablePageSize))
const unitLabel = computed(() => ({ cpu_percent: 'CPU', rss_bytes: 'RSS', pending: 'Pending jobs', seconds: 'Uptime' })[measurement.value])

watch([selection, measurement], () => { tablePage.value = 0 })
watch(points, (rows) => { tablePage.value = Math.min(tablePage.value, Math.max(0, Math.ceil(rows.length / tablePageSize) - 1)) })
</script>

<template>
  <div class="history-content">
    <div class="history-bounds">
      <p><b>Requested range</b> {{ dateText(range.from) }} to {{ dateText(range.to) }} UTC</p>
      <p v-if="extent"><b>Loaded extent</b> {{ dateText(extent.from) }} to {{ dateText(extent.to) }} UTC · {{ all.length }} rows</p>
      <p v-if="snapshot.result.retention_floor > range.from">
        <b>Retention boundary</b> {{ dateText(snapshot.result.retention_floor) }} UTC
      </p>
      <p v-if="expiredFloor !== undefined"><b>Retention during scan</b> Earliest retained time {{ dateText(expiredFloor) }} UTC.</p>
      <p v-if="gap !== undefined"><b>Retention gap</b> Some records were removed. The retention floor was {{ dateText(gap) }} UTC.</p>
      <p v-if="capacity && snapshot.result.has_more">
        <b>Incomplete scan.</b> The display limit is 512 rows. Choose a shorter range or narrower filter.
      </p>
      <p v-else-if="incomplete"><b>Incomplete scan.</b> The loaded extent contains only the pages read so far.</p>
    </div>
    <div v-if="seriesOptions.length" class="metrics-toolbar series-controls">
      <CuiSelect size="sm" :model-value="selection" :options="seriesOptions"
        :aria-label="process ? 'Process generation' : 'Queue series'" :placeholder="process ? 'Process generation' : 'Queue series'"
        @update:model-value="typeof $event === 'string' && (selection = $event)" />
      <CuiSelect v-if="process" size="sm" :model-value="processMetric" aria-label="History measurement"
        :options="[{ value: 'cpu_percent', label: 'CPU' }, { value: 'rss_bytes', label: 'RSS' }]"
        @update:model-value="($event === 'cpu_percent' || $event === 'rss_bytes') && (processMetric = $event)" />
    </div>
    <HistoryPlot v-if="haveValues" :points="points" :from="plotRange.from" :to="plotRange.to"
      :measurement="measurement" :label="`${unitLabel} for ${seriesOptions.find((item) => item.value === selection)?.label ?? 'selected series'}`" />
    <CuiEmptyState v-else size="sm"
      :title="all.length && !points.length ? 'Selected generation has no loaded samples'
        : points.length ? 'No available values for this series' : 'No samples in the loaded range'" />
    <div class="history-bounds">
      <p v-if="process && measurement === 'cpu_percent'">100% equals one logical core. Historical CPU collected before the timebase correction may be inaccurate.</p>
      <p v-if="!process && range.resolution === 'raw'">Queue history records periodic readings and transitions. Brief changes in depth may be missed.</p>
      <p v-if="haveValues">Breaks show unavailable readings or missing samples. {{ !process && range.resolution === 'raw' ? 'Amber dots identify recorded transitions with a value.' : '' }}</p>
    </div>
    <div class="metrics-toolbar history-actions">
      <CuiButton v-if="points.length" size="sm" :aria-expanded="inspectData" aria-controls="metrics-history-data"
        @click="inspectData = !inspectData">{{ inspectData ? 'Hide data' : 'View data' }}</CuiButton>
      <CuiButton v-if="expiredFloor !== undefined" size="sm" :disabled="busy || !active" @click="emit('recover')">Continue from retained history</CuiButton>
      <CuiButton v-else-if="snapshot.result.has_more && !capacity" size="sm" :disabled="busy || !active"
        @click="emit('loadMore')">Load more history</CuiButton>
    </div>
    <div v-if="inspectData && points.length" id="metrics-history-data">
      <CuiTable size="sm" :aria-label="`${unitLabel} history samples`">
        <CuiTableHead><CuiTableRow>
          <CuiTableCell header scope="col">Observed (UTC)</CuiTableCell>
          <CuiTableCell header scope="col">{{ unitLabel }}</CuiTableCell>
          <CuiTableCell header scope="col">Observation</CuiTableCell>
        </CuiTableRow></CuiTableHead>
        <CuiTableBody>
          <CuiTableRow v-for="point in tableRows" :key="point.sequence">
            <CuiTableCell>{{ dateText(point.at) }}<template v-if="point.end !== point.at"> – {{ dateText(point.end) }}</template></CuiTableCell>
            <CuiTableCell>{{ formatMeasurement(point.value, measurement) }}</CuiTableCell>
            <CuiTableCell>{{ point.state }}<div v-if="point.coverage" class="subtitle">{{ point.coverage }}</div></CuiTableCell>
          </CuiTableRow>
        </CuiTableBody>
      </CuiTable>
      <div v-if="points.length > tablePageSize" class="metrics-toolbar history-actions">
        <CuiButton size="sm" :disabled="!tablePage" @click="tablePage--">Previous rows</CuiButton>
        <span class="subtitle">{{ tablePage * tablePageSize + 1 }}–{{ Math.min((tablePage + 1) * tablePageSize, points.length) }} of {{ points.length }}</span>
        <CuiButton size="sm" :disabled="(tablePage + 1) * tablePageSize >= points.length" @click="tablePage++">Next rows</CuiButton>
      </div>
    </div>
  </div>
</template>

<style scoped>
.history-bounds, .series-controls, .history-actions { padding: .35rem .65rem; }
.history-bounds { color: var(--cui-text-secondary); font-size: var(--roost-small); }
.history-bounds b { color: var(--cui-text-body); font-weight: 600; }
.series-controls :deep([role="combobox"]) { max-width: min(28rem, 100%); }
</style>
