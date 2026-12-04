<script setup lang="ts">
import {
  CuiButton, CuiButtonGroup, CuiEmptyState, CuiInput, CuiSelect,
  CuiTable, CuiTableBody, CuiTableCell, CuiTableHead, CuiTableRow,
} from '@itguy614/clean-ui'
import { computed, defineAsyncComponent, ref, watch } from 'vue'
import type { ProjectDetail } from '../projectOperations'
import AlertEpisodes from './AlertEpisodes.vue'
import { dateText, formatMeasurement, gaugeLabel, generationLabel, identityKey, profileLabel } from './metricDisplay'
import { isHistory, metricMethods, type Generation, type MetricRead, type Range, type Resolution } from './metricTypes'
import type { Snapshot } from './reads'

const MetricHistory = defineAsyncComponent(() => import('./MetricHistory.vue'))
const props = defineProps<{
  mode: 'metrics' | 'alerts'; read: MetricRead; snapshot?: Snapshot; detail: ProjectDetail
  busy: boolean; active: boolean; supported: boolean; receivedAt?: number
  capacity: boolean; olderAlerts: boolean; automaticSnapshot: boolean; gap?: number; expiredFloor?: number
}>()
const emit = defineEmits<{ select: [read: MetricRead]; refresh: []; loadMore: []; recover: [] }>()

const queue = computed(() => props.read.kind === 'queue_current' || props.read.kind === 'queue_history')
const historyRead = computed(() => props.read.kind === 'queue_history' || props.read.kind === 'process_history' ? props.read : undefined)
const history = computed(() => isHistory(props.snapshot) && props.snapshot.kind === props.read.kind ? props.snapshot : undefined)
const processes = computed(() => props.snapshot?.kind === 'process_current' ? props.snapshot.result.processes : undefined)
const queues = computed(() => props.snapshot?.kind === 'queue_current' ? props.snapshot.result : undefined)
const alerts = computed(() => props.snapshot?.kind === 'alerts' ? props.snapshot.result : undefined)
const alertHeading = ref<HTMLElement>()
watch(() => props.snapshot, (next, before) => {
  if (!props.automaticSnapshot && next?.kind === 'alerts' && before?.kind === 'alerts' && next !== before &&
    next.result.alerts[0]?.id !== before.result.alerts[0]?.id) alertHeading.value?.focus()
}, { flush: 'post' })

const processProfile = ref('')
const connection = ref('')
const queueName = ref('')
const filterError = ref(false)
const rawWindows = [{ value: '300', label: 'Last 5 min' }, { value: '900', label: 'Last 15 min' },
  { value: '3600', label: 'Last hour' }, { value: '21600', label: 'Last 6 hours' }, { value: '86400', label: 'Last 24 hours' }]
const bucketWindows = [{ value: '3600', label: 'Last hour' }, { value: '21600', label: 'Last 6 hours' },
  { value: '86400', label: 'Last 24 hours' }, { value: '604800', label: 'Last 7 days' }]
const length = ref('900')
const resolution = computed(() => historyRead.value?.range.resolution ?? 'raw')
const windows = computed(() => resolution.value === 'raw' ? rawWindows : bucketWindows)

const available = (kind: MetricRead['kind']) => props.detail.capabilities.includes(metricMethods[kind])
const timeRange = (duration: number, nextResolution: Resolution, end?: number): Range => {
  const now = Math.floor(Date.now() / 1000)
  const to = end ?? (nextResolution === '5m' ? Math.floor(now / 300) * 300 : now + 1)
  return { from: Math.max(0, to - duration), to, resolution: nextResolution }
}
const profileOptions = computed(() => {
  const names = new Map<string, string>(props.detail.profiles?.map((profile) => [profile.id, profile.name]))
  for (const row of processes.value ?? []) {
    names.set(row.identity.profile_id, profileLabel(row.identity.kind, row.identity.profile_id, props.detail.profiles))
  }
  if (history.value?.kind === 'process_history') {
    for (const row of history.value.result.items) names.set(row.profile_id, profileLabel(row.kind, row.profile_id, props.detail.profiles))
  }
  if (processProfile.value && !names.has(processProfile.value)) names.set(processProfile.value, processProfile.value)
  return Array.from(names, ([value, label]) => ({ value, label }))
})
const currentTitle = computed(() => props.mode === 'alerts' ? 'Resource alerts' : queue.value
  ? historyRead.value ? 'Queue history' : 'Queue readings'
  : historyRead.value ? 'Process history' : 'Process readings')
const displayQueue = (name: string | null) => name ?? 'Unresolved default'
const selectedProcess = ref<{ key: string; label: string }>()
const loadedProcessOptions = ref<Array<{ value: string; label: string }>>([])
watch(processes, (rows) => {
  if (!rows) return
  loadedProcessOptions.value = Array.from(new Map(rows.map(({ identity }) =>
    [identity.profile_id, profileLabel(identity.kind, identity.profile_id, props.detail.profiles)])).entries(),
  ([value, label]) => ({ value, label }))
})
const historyProfileOptions = computed(() => {
  const options = new Map(loadedProcessOptions.value.map(({ value, label }) => [value, label]))
  for (const { value, label } of profileOptions.value) options.set(value, label)
  return [{ value: 'all', label: 'All profiles' }, ...Array.from(options, ([value, label]) => ({ value, label }))]
})

function selectDomain(next: 'process' | 'queue') {
  const current = next === 'queue' ? 'queue_current' : 'process_current'
  const historical = next === 'queue' ? 'queue_history' : 'process_history'
  if (available(current) || !available(historical)) emit('select', { kind: current })
  else openHistory(undefined, next === 'queue')
}
function openHistory(range = timeRange(Number(length.value), resolution.value), forQueue = queue.value) {
  if (forQueue) {
    // When moving ranges, keep the applied filters until the user submits the form.
    const filter = props.read.kind === 'queue_history' ? props.read : { connection: null, queue: null }
    emit('select', { kind: 'queue_history', connection: filter.connection, queue: filter.queue, range })
  } else emit('select', { kind: 'process_history', profile_id: processProfile.value || null, range })
}
function setResolution(next: Resolution) {
  if (next === resolution.value) return
  const options = next === 'raw' ? rawWindows : bucketWindows
  if (!options.some((option) => option.value === length.value)) length.value = options[0]!.value
  openHistory(timeRange(Number(length.value), next))
}
function setWindow(value: unknown) {
  if (typeof value !== 'string' || !windows.value.some((option) => option.value === value)) return
  length.value = value
  openHistory()
}
function selectProfile(value: unknown) {
  if (typeof value !== 'string' || props.read.kind !== 'process_history') return
  processProfile.value = value === 'all' ? '' : value
  selectedProcess.value = undefined
  openHistory(props.read.range)
}
function submitQueueFilters() {
  if (props.read.kind !== 'queue_history') return
  const name = (value: string) => value.trim() || null
  const actual = { connection: name(connection.value), queue: name(queueName.value) }
  filterError.value = [actual.connection, actual.queue].some((value) => value !== null &&
    (!/^[A-Za-z0-9{][A-Za-z0-9_\-.:{}]{0,95}$/.test(value) || /^(ghp_|github_pat_|sk-|xox|akia|asia|eyj)/i.test(value)))
  if (filterError.value) return
  emit('select', { kind: 'queue_history', ...actual, range: props.read.range })
}
function openRowHistory(identity: Generation) {
  processProfile.value = identity.profile_id
  selectedProcess.value = { key: identityKey(identity), label: generationLabel(identity) }
  openHistory()
}
function moveWindow(older: boolean) {
  if (!historyRead.value) return
  const previous = historyRead.value.range
  if (older && previous.from === 0) return
  const range = timeRange(Number(length.value), previous.resolution, older ? previous.from : undefined)
  if (range.from === previous.from && range.to === previous.to) emit('refresh')
  else openHistory(range)
}
</script>

<template>
  <section class="metrics-panel" :aria-label="currentTitle">
    <header class="metrics-header">
      <div>
        <h2 ref="alertHeading" :tabindex="mode === 'alerts' ? -1 : undefined">{{ currentTitle }}</h2>
        <div v-if="mode === 'alerts' && olderAlerts" class="subtitle" role="status">Showing older retained episodes</div>
        <span v-if="receivedAt" class="subtitle">Last read {{ dateText(Math.floor(receivedAt / 1000)) }}</span>
      </div>
      <div class="metrics-toolbar">
        <CuiButton v-if="mode === 'metrics' && historyRead && expiredFloor !== undefined" size="sm" variant="solid"
          aria-describedby="metrics-retention-details" :disabled="busy || !active" @click="emit('recover')">Continue from retained history</CuiButton>
        <CuiButton v-if="supported" size="sm" :disabled="busy || !active" @click="emit('refresh')">
          {{ mode === 'alerts' && olderAlerts ? 'Latest alerts' : historyRead && mode === 'metrics' ? 'Reload range' : 'Refresh' }}
        </CuiButton>
      </div>
    </header>
    <template v-if="mode === 'metrics'">
      <p v-if="historyRead && expiredFloor !== undefined" id="metrics-retention-details" class="metrics-note subtitle">
        Retention floor {{ dateText(expiredFloor) }}.
        <span v-if="history">Continuing replaces the currently loaded rows.</span>
      </p>
      <div class="metrics-toolbar metrics-controls">
        <CuiButtonGroup label="Metric source">
          <CuiButton size="sm" :pressed="!queue" @click="selectDomain('process')">Processes</CuiButton>
          <CuiButton size="sm" :pressed="queue" @click="selectDomain('queue')">Queues</CuiButton>
        </CuiButtonGroup>
        <CuiButtonGroup label="Metric time">
          <CuiButton size="sm" :pressed="!historyRead" @click="emit('select', { kind: queue ? 'queue_current' : 'process_current' })">Current</CuiButton>
          <CuiButton size="sm" :pressed="!!historyRead" @click="!historyRead && openHistory()">History</CuiButton>
        </CuiButtonGroup>
      </div>
      <div v-if="historyRead" class="metrics-toolbar metrics-controls">
        <CuiSelect v-if="!queue" id="metrics-history-profile" size="sm" aria-label="History profile" :model-value="processProfile || 'all'"
          :options="historyProfileOptions" @update:model-value="selectProfile" />
        <CuiSelect size="sm" aria-label="Requested time range" :model-value="length" :options="windows" @update:model-value="setWindow" />
        <CuiButtonGroup label="History resolution">
          <CuiButton size="sm" :pressed="resolution === 'raw'" @click="setResolution('raw')">Raw</CuiButton>
          <CuiButton size="sm" :pressed="resolution === '5m'" @click="setResolution('5m')">5 min</CuiButton>
        </CuiButtonGroup>
        <CuiButton size="sm" :disabled="historyRead.range.from === 0" @click="moveWindow(true)">Older range</CuiButton>
        <CuiButton size="sm" @click="moveWindow(false)">Latest range</CuiButton>
      </div>
      <form v-if="historyRead?.kind === 'queue_history'" class="metrics-toolbar metrics-controls" @submit.prevent="submitQueueFilters">
        <CuiInput v-model="connection" size="sm" aria-label="History queue connection" placeholder="Any connection" />
        <CuiInput v-model="queueName" size="sm" aria-label="History queue name" placeholder="Any queue" />
        <CuiButton size="sm" type="submit">Apply filter</CuiButton>
        <span v-if="filterError" role="alert" class="metric-warning">Enter symbolic connection and queue names.</span>
        <p v-if="historyRead.connection || historyRead.queue" class="subtitle">
          Filtered to {{ historyRead.connection ?? 'any connection' }} / {{ historyRead.queue ?? 'any queue' }}
        </p>
      </form>
      <MetricHistory v-if="history && historyRead" :snapshot="history" :range="historyRead.range" :profiles="detail.profiles"
        :capacity="capacity" :busy="busy" :active="active" :expired-floor="expiredFloor" :gap="gap" :initial-selection="selectedProcess"
        @load-more="emit('loadMore')" />
      <template v-if="!historyRead && processes">
        <CuiTable v-if="processes.length" size="sm" aria-label="Current process metrics">
          <CuiTableHead><CuiTableRow>
            <CuiTableCell header scope="col">Process</CuiTableCell>
            <CuiTableCell header scope="col">CPU</CuiTableCell>
            <CuiTableCell header scope="col">RSS / Peak</CuiTableCell>
            <CuiTableCell header scope="col">Uptime</CuiTableCell>
          </CuiTableRow></CuiTableHead>
          <CuiTableBody>
            <CuiTableRow v-for="row in processes" :key="identityKey(row.identity)">
              <CuiTableCell>
                <button v-if="available('process_history')" type="button" class="metric-link"
                  :aria-label="`History for ${profileLabel(row.identity.kind, row.identity.profile_id, detail.profiles)} ${generationLabel(row.identity)}`"
                  @click="openRowHistory(row.identity)">
                  {{ profileLabel(row.identity.kind, row.identity.profile_id, detail.profiles) }}
                </button>
                <span v-else>{{ profileLabel(row.identity.kind, row.identity.profile_id, detail.profiles) }}</span>
                <div class="subtitle">{{ generationLabel(row.identity) }}<br v-if="row.observed_at !== null">
                  <span v-if="row.observed_at !== null">{{ dateText(row.observed_at) }}</span>
                </div>
              </CuiTableCell>
              <CuiTableCell>{{ row.cpu_percent.state === 'fresh' ? formatMeasurement(row.cpu_percent.value, 'cpu_percent') : gaugeLabel(row.cpu_percent) }}</CuiTableCell>
              <CuiTableCell>{{ row.rss_bytes.state === 'fresh' ? formatMeasurement(row.rss_bytes.value, 'rss_bytes') : gaugeLabel(row.rss_bytes) }}
                <div class="subtitle">Peak {{ row.peak_rss_bytes.state === 'fresh' ? formatMeasurement(row.peak_rss_bytes.value, 'rss_bytes') : gaugeLabel(row.peak_rss_bytes) }}</div>
              </CuiTableCell>
              <CuiTableCell>{{ row.uptime_seconds.state === 'fresh' ? formatMeasurement(row.uptime_seconds.value, 'seconds') : gaugeLabel(row.uptime_seconds) }}</CuiTableCell>
            </CuiTableRow>
          </CuiTableBody>
        </CuiTable>
        <CuiEmptyState v-else size="sm" title="No running process observations" />
      </template>
      <template v-if="!historyRead && queues">
        <p v-if="queues.polling.state === 'degraded'" class="metrics-note metric-warning" role="status">
          Polling paused for unconfirmed cleanup. {{ queues.polling.cleanup === 'retrying' ? 'Cleanup retrying.' : 'Cleanup blocked.' }}
        </p>
        <CuiEmptyState v-if="!queues.enabled" size="sm" title="Queue polling is off"
          description="Previously retained observations remain available in History." />
        <CuiTable v-else-if="queues.queues.length" size="sm" aria-label="Pending ready jobs">
          <CuiTableHead><CuiTableRow>
            <CuiTableCell header scope="col">Connection / Queue</CuiTableCell>
            <CuiTableCell header scope="col">Pending</CuiTableCell>
            <CuiTableCell header scope="col">Observation</CuiTableCell>
          </CuiTableRow></CuiTableHead>
          <CuiTableBody>
            <CuiTableRow v-for="row in queues.queues" :key="JSON.stringify([row.connection, row.requested_queue])">
              <CuiTableCell>{{ row.connection }} / {{ displayQueue(row.queue) }}
                <span v-if="row.requested_queue === null && row.queue !== null" class="subtitle">(default)</span>
              </CuiTableCell>
              <CuiTableCell>{{ row.pending.state === 'fresh' ? formatMeasurement(row.pending.value, 'pending') : '—' }}</CuiTableCell>
              <CuiTableCell>{{ gaugeLabel(row.pending) }}<span v-if="row.pending.observed_at !== null"> · {{ dateText(row.pending.observed_at) }}</span>
                <div v-if="row.pending.last_known" class="subtitle">
                  Last known {{ formatMeasurement(row.pending.last_known.value, 'pending') }} · {{ dateText(row.pending.last_known.observed_at) }}
                </div>
              </CuiTableCell>
            </CuiTableRow>
          </CuiTableBody>
        </CuiTable>
        <CuiEmptyState v-else size="sm" title="No eligible queue readings" />
      </template>
    </template>
    <AlertEpisodes v-else-if="alerts" :entries="alerts.alerts" :profiles="detail.profiles" :has-more="!!alerts.next_cursor"
      :busy="busy" :active="active" :automatic-snapshot="automaticSnapshot" @load-more="emit('loadMore')" />
    <p v-if="busy && !snapshot" class="subtitle metrics-note" role="status">Reading diagnostics…</p>
  </section>
</template>

<style>
.metrics-panel { border: 1px solid var(--cui-border); border-radius: var(--cui-radius-md); min-width: 0; overflow: hidden; }
.metrics-header, .metrics-toolbar { display: flex; flex-wrap: wrap; align-items: center; gap: .4rem; min-width: 0; }
.metrics-header, .metrics-controls { padding: .4rem .65rem; border-bottom: 1px solid var(--cui-border); }
.metrics-header { justify-content: space-between; background: var(--cui-surface-light-bg); }
.metrics-note { padding: .45rem .65rem; }
.metrics-panel td { vertical-align: top; overflow-wrap: anywhere; font-variant-numeric: tabular-nums; }
.metric-link { color: var(--cui-primary); text-align: start; cursor: pointer; }
.metric-warning { color: var(--cui-warning); }
</style>
