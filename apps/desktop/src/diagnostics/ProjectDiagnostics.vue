<script setup lang="ts">
import {
  CuiAlert, CuiButton, CuiButtonGroup, CuiEmptyState, CuiSelect,
  CuiTable, CuiTableBody, CuiTableCell, CuiTableHead, CuiTableRow,
} from '@itguy614/clean-ui'
import { computed, defineAsyncComponent, nextTick, ref, shallowRef, watch, type ComponentPublicInstance } from 'vue'
import type { ProjectDetail } from '../projectOperations'
import { type CrashReport, type DiagnosticConnection, type Source, useDiagnosticRead } from './reads'
import { readingPosition, useLiveLogs } from './liveLogs'
import { metricMethods, type MetricRead } from './metricTypes'
import { shouldApplyLostAnchorFallback, useVirtualLogWindow } from './virtualLogWindow'

const ProjectMetrics = defineAsyncComponent(() => import('./ProjectMetrics.vue'))
const localTimeFormatter = new Intl.DateTimeFormat(undefined, { timeStyle: 'medium' })

const props = defineProps<{ project: string; detail: ProjectDetail; active: boolean; connection?: DiagnosticConnection;
  notificationCrash?: { reportId: string; source: 'workers' | 'scheduler'; requestId: number } }>()
const emit = defineEmits<{ crashReportStatus: [requestId: number, status: 'available' | 'unavailable' | 'unsupported' | 'offline'] }>()
const view = ref<'logs' | 'crashes' | 'metrics' | 'alerts'>(props.notificationCrash ? 'crashes' : 'logs')
const metricRead = shallowRef<MetricRead>({ kind: 'process_current' })
const metricsView = computed(() => view.value === 'metrics' || view.value === 'alerts')
const source = ref<Source>(props.notificationCrash?.source ?? 'workers')
const stream = ref('all')
const crashId = ref<string | undefined>(props.notificationCrash?.reportId)
const returnTo = ref<string>()
const heading = ref<HTMLElement>()
const pane = ref<HTMLElement>()
const liveList = ref<HTMLElement>()
const followsBottom = ref(true)
const showAllRows = ref(false)
let scrollIntentUntil = 0
let scrollRevision = 0
const crashButtons = new Map<string, HTMLElement>()
const rowRefCallbacks = new Map<string, (element: Element | ComponentPublicInstance | null) => void>()
const scope = computed(() => ({
  project: props.project,
  source: metricsView.value ? 'workers' as const : source.value,
  read: view.value === 'alerts' ? { kind: 'alerts' as const } : view.value === 'metrics' ? metricRead.value : view.value === 'logs' ? { kind: 'logs' as const } : crashId.value
    ? { kind: 'crash' as const, crash_id: crashId.value }
    : { kind: 'crashes' as const },
}))
const methods = {
  logs: { workers: 'log.tail', scheduler: 'scheduler.logs' },
  crashes: { workers: 'worker.crashes', scheduler: 'scheduler.crashes' },
  crash: { workers: 'worker.crash.get', scheduler: 'scheduler.crash.get' },
} as const
const has = (method: string) => props.detail.capabilities.includes(method)
const sourceOptions = computed(() => (['workers', 'scheduler'] as const)
  .filter((option) => has(methods[view.value === 'logs' ? 'logs' : 'crashes'][option]))
  .map((value) => ({ value, label: value === 'workers' ? 'Workers' : 'Scheduler' })))
const journal = computed(() => view.value === 'logs' && has('log.read'))
const live = useLiveLogs(() => ({ project: props.project, source: source.value }),
  () => journal.value && props.active && props.connection !== 'disconnected' && props.connection !== 'incompatible')
const visibleLiveRows = computed(() => live.rows.value.filter((row) => stream.value === 'all' || row.stream === stream.value))
const scrollScopeKey = () => `${props.project}\0${view.value}\0${source.value}\0${stream.value}`
const { window: liveWindow, observeRow, onScroll: onVirtualScroll, captureAnchor, restoreAnchor, refreshOffset,
  scrollToBottom: scrollToVirtualBottom, invalidateCorrections } = useVirtualLogWindow(
  () => visibleLiveRows.value, pane, liveList, () => journal.value && props.active, showAllRows, () => followsBottom.value,
  () => scrollRevision, scrollScopeKey,
)
function rowRef(key: string): (element: Element | ComponentPublicInstance | null) => void {
  let callback = rowRefCallbacks.get(key)
  if (!callback) {
    callback = (element: Element | ComponentPublicInstance | null) => observeRow(key, element instanceof Element ? element : null)
    rowRefCallbacks.set(key, callback)
  }
  return callback
}
watch(visibleLiveRows, (current) => {
  const keys = new Set(current.map((row) => row.key))
  for (const key of rowRefCallbacks.keys()) if (!keys.has(key)) rowRefCallbacks.delete(key)
})
const lostAnchor = ref(false)
watch([lostAnchor, live.evicted], async () => {
  await nextTick()
  refreshOffset()
})
const liveWarning = computed(() => {
  if (props.connection === 'incompatible') return 'This daemon uses an incompatible IPC version.'
  if (live.fault.value || live.health.value === 'unavailable' || props.connection === 'disconnected') return 'Live output is unavailable. Refresh or resume to check retained output.'
  return ''
})
const continuityNotice = computed(() => live.notices.value.map((notice) => {
  if (notice.kind === 'lineage') return 'The daemon restarted. This is a new output transcript.'
  if (notice.kind === 'retention') return 'Earlier output may be missing because journal entries expired.'
  return 'The recent excerpt omits earlier retained output.'
}).join(' '))

function scrollToBottom(element: HTMLElement) {
  // Use the cached variable-height window instead of forcing a synchronous layout read.
  if (pane.value === element) scrollToVirtualBottom()
}

function onPaneScroll() {
  const element = pane.value
  if (!element) return
  onVirtualScroll()
  if (performance.now() > scrollIntentUntil) return
  const position = readingPosition(element.scrollTop, element.scrollHeight, element.clientHeight, lostAnchor.value)
  followsBottom.value = position.followsBottom
  lostAnchor.value = position.lostAnchor
}

function onPaneScrollIntent(event: WheelEvent | KeyboardEvent | PointerEvent) {
  if (event instanceof KeyboardEvent && !['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End', ' '].includes(event.key)) return
  scrollRevision += 1
  invalidateCorrections()
  scrollIntentUntil = performance.now() + (event instanceof PointerEvent ? 60_000 : 1_000)
}

function onPanePointerMove(event: PointerEvent) {
  if (event.buttons !== 0) onPaneScrollIntent(event)
}

watch(visibleLiveRows, async (next, previous) => {
  const element = pane.value
  if (!journal.value || !element) return
  if (followsBottom.value) {
    const revision = scrollRevision
    await nextTick()
    if (pane.value === element && journal.value && followsBottom.value && scrollRevision === revision) scrollToBottom(element)
    return
  }
  const anchor = captureAnchor()
  const scopeAtUpdate = scrollScopeKey()
  // Once eviction has displaced the inspected row, keep the oldest retained
  // row in view without repeating geometry scans for every later batch.
  if (lostAnchor.value && element.scrollTop <= 0) return
  await nextTick()
  if (pane.value !== element || visibleLiveRows.value !== next || !journal.value || !props.active || scrollScopeKey() !== scopeAtUpdate) return
  if (anchor && previous.some((row) => row.key === anchor.key) && next.some((row) => row.key === anchor.key)) restoreAnchor(anchor)
  else if (shouldApplyLostAnchorFallback(
    anchor,
    scrollRevision,
    scrollScopeKey(),
    previous.some((row) => row.key === anchor?.key),
    next.some((row) => row.key === anchor?.key),
    live.evicted.value,
  )) {
    element.scrollTop = 0
    onVirtualScroll()
    lostAnchor.value = true
    followsBottom.value = false
  }
})
const supported = computed(() => {
  const kind = scope.value.read.kind
  return journal.value || has(kind === 'logs' || kind === 'crashes' || kind === 'crash' ? methods[kind][source.value] : metricMethods[kind])
})
const { snapshot, receivedAt, fault, busy, paused, stale, automaticSnapshot, feedNotice, catchingUp, gap, boundary, capacity, availability, olderAlerts, refresh, loadMore, recover, togglePause } =
  useDiagnosticRead(() => scope.value, () => props.active && !journal.value, () => supported.value, () => props.connection ?? 'ready')
const output = computed(() => snapshot.value?.kind === 'logs' || snapshot.value?.kind === 'crash' ? snapshot.value.output : undefined)
const rows = computed(() => output.value?.rows.filter((row) => view.value !== 'logs' || stream.value === 'all' || stream.value === row.stream) ?? [])
const reports = computed(() => snapshot.value?.kind === 'crashes' ? snapshot.value.reports : undefined)
const report = computed(() => snapshot.value?.kind === 'crash' ? snapshot.value : undefined)
const crashRouteReadPending = ref(false)
watch([report, fault, busy, availability, () => props.notificationCrash], ([currentReport, currentFault, isBusy, currentAvailability, request]) => {
  if (!request) return
  if (currentReport?.report.id === request.reportId) {
    crashRouteReadPending.value = false
    emit('crashReportStatus', request.requestId, 'available')
  } else if (!isBusy && crashRouteReadPending.value && currentFault === 'not_found') {
    crashRouteReadPending.value = false
    emit('crashReportStatus', request.requestId, 'unavailable')
  } else if (!isBusy && currentAvailability === 'unsupported') {
    crashRouteReadPending.value = false
    emit('crashReportStatus', request.requestId, 'unsupported')
  } else if (!isBusy && currentAvailability !== 'ready') {
    crashRouteReadPending.value = false
    emit('crashReportStatus', request.requestId, 'offline')
  } else if (!isBusy && crashRouteReadPending.value && currentFault && currentFault !== 'not_found') {
    crashRouteReadPending.value = false
    emit('crashReportStatus', request.requestId, 'offline')
  }
}, { immediate: true })
const faultText = computed(() => ({
  not_found: crashId.value ? 'This report is unavailable. It may have expired.' : 'The project is unavailable.',
  unsupported: 'This daemon does not provide this diagnostic read.',
  incompatible: 'This daemon uses an incompatible IPC version.',
  timeout: 'The daemon did not respond in time.',
  disconnected: 'Connection to the daemon was lost.',
  offline: 'The daemon is offline.',
  access_denied: 'Roost could not access the daemon socket.',
  busy: 'Another diagnostic read is in progress.',
  invalid_response: 'The daemon returned an unexpected response.',
  history_lineage_changed: 'The metrics database changed. Reload this range to start a fresh scan.',
  history_expired: 'Retention removed records during this scan. Reload the range or continue from retained history.',
}[fault.value ?? ''] ?? 'Diagnostics could not be read.'))

function time(seconds: number, date = false) {
  const value = new Date(seconds * 1000)
  return date ? value.toLocaleString() : localTimeFormatter.format(value)
}
function nameOf(id: string) {
  return source.value === 'scheduler' ? 'Scheduler' : props.detail.profiles?.find((profile) => profile.id === id)?.name ?? id
}
function instance(id: string) {
  const profile = props.detail.workers?.find((slot) => slot.id === id)?.profile_id
  if (source.value === 'scheduler') return 'Scheduler'
  return profile ? nameOf(profile) : id
}
function exitLabel(value: CrashReport['exit']) {
  if (value.signal !== null) return `Signal ${value.signal}${value.forced ? ' · Forced' : ''}`
  return value.code === null ? 'Unknown exit status' : `Exit code ${value.code}`
}
function openReport(id: string) {
  returnTo.value = id
  crashId.value = id
  void nextTick(() => heading.value?.focus())
}
function back() {
  crashId.value = undefined
}
watch(reports, async (items) => {
  if (!items || !returnTo.value || crashId.value) return
  const id = returnTo.value
  returnTo.value = undefined
  await nextTick()
  const target = crashButtons.get(id) ?? heading.value
  target?.focus()
}, { flush: 'post' })
watch(view, (next) => {
  if (next === 'metrics') {
    metricRead.value = { kind: !has(metricMethods.process_current) && has(metricMethods.queue_current) ? 'queue_current' : 'process_current' }
  }
}, { flush: 'sync' })
watch([view, source], () => {
  lostAnchor.value = false
  followsBottom.value = true
  showAllRows.value = false
  rowRefCallbacks.clear()
  crashId.value = undefined
  returnTo.value = undefined
  if (pane.value) pane.value.scrollTop = 0
}, { flush: 'sync' })
watch(stream, () => {
  lostAnchor.value = false
  followsBottom.value = true
  if (pane.value) pane.value.scrollTop = 0
  onVirtualScroll()
}, { flush: 'sync' })
watch(sourceOptions, (options) => {
  if (!options.some((option) => option.value === source.value) && options[0]) source.value = options[0].value
}, { immediate: true })
watch(() => props.notificationCrash, (request) => {
  if (!request) return
  crashRouteReadPending.value = true
  view.value = 'crashes'
  source.value = request.source
  crashId.value = request.reportId
  returnTo.value = undefined
  void nextTick(() => heading.value?.focus())
}, { immediate: true })
</script>

<template>
  <section class="diagnostics" aria-label="Project diagnostics">
    <div class="diagnostic-toolbar">
      <CuiButtonGroup label="Diagnostics view">
        <CuiButton size="sm" :pressed="view === 'logs'" @click="view = 'logs'">Logs</CuiButton>
        <CuiButton size="sm" :pressed="view === 'crashes'" @click="view = 'crashes'">Crashes</CuiButton>
        <CuiButton size="sm" :pressed="view === 'metrics'" @click="view = 'metrics'">Metrics</CuiButton>
        <CuiButton size="sm" :pressed="view === 'alerts'" @click="view = 'alerts'">Alerts</CuiButton>
      </CuiButtonGroup>
      <CuiSelect v-if="!metricsView && sourceOptions.length" size="sm" :model-value="source" aria-label="Process source" :options="sourceOptions"
        @update:model-value="($event === 'workers' || $event === 'scheduler') && (source = $event)" />
      <CuiSelect v-if="view === 'logs' && supported" size="sm" :model-value="stream" aria-label="Output stream"
        :options="[{ value: 'all', label: 'All streams' }, { value: 'stdout', label: 'Stdout' }, { value: 'stderr', label: 'Stderr' }]"
        @update:model-value="typeof $event === 'string' && (stream = $event)" />
      <div v-if="!metricsView" class="diagnostic-actions">
        <CuiButton v-if="view === 'logs' && supported" size="sm" @click="journal ? live.togglePause() : togglePause()">{{ (journal ? live.paused.value : paused) ? 'Resume' : 'Pause' }}</CuiButton>
        <CuiButton v-if="journal" size="sm" :aria-pressed="showAllRows" @click="showAllRows = !showAllRows">{{ showAllRows ? 'Use compact transcript' : 'Show all retained rows' }}</CuiButton>
        <CuiButton v-if="supported" size="sm" :disabled="(!journal && busy) || !active" @click="journal ? live.refresh() : refresh()">Refresh</CuiButton>
      </div>
    </div>

    <template v-if="metricsView">
      <CuiAlert v-if="availability !== 'ready' || fault || stale || feedNotice || catchingUp" size="sm" color="warning" live="polite" entrance="none">
        <template v-if="availability !== 'ready' || fault || stale">{{ availability === 'disconnected' ? 'Daemon connection unavailable or still being verified.'
          : availability === 'incompatible' ? 'This daemon uses an incompatible IPC version.'
          : availability === 'unsupported' ? 'This daemon does not provide this diagnostic read.'
          : fault ? faultText : 'Refresh to verify this snapshot.' }}
        <span v-if="stale"> Showing the last successful snapshot.</span></template>
        <div v-if="catchingUp">Checking for missed live updates.</div>
        <div v-if="feedNotice?.kind === 'retention'">
          Some live updates expired through record {{ feedNotice.pruned_through }}.
          <template v-if="feedNotice.earliest_at"> The earliest retained event is from {{ time(feedNotice.earliest_at, true) }}.</template>
        </div>
        <div v-else-if="feedNotice?.kind === 'lineage'">The live feed database changed. Current readings are checked separately.</div>
      </CuiAlert>
      <ProjectMetrics :mode="view === 'alerts' ? 'alerts' : 'metrics'" :read="metricRead" :snapshot="snapshot"
        :detail="detail" :busy="busy" :active="active && availability === 'ready'" :supported="supported" :received-at="receivedAt" :capacity="capacity"
        :older-alerts="olderAlerts" :automatic-snapshot="automaticSnapshot"
        :gap="gap" :expired-floor="boundary?.retention_floor" @select="metricRead = $event" @refresh="refresh"
        @load-more="loadMore" @recover="recover" />
    </template>
    <div v-else class="diagnostic-panel">
      <header class="diagnostic-header">
        <h2 ref="heading" tabindex="-1">{{ view === 'logs' ? (journal ? 'Output' : 'Recent output') : crashId ? 'Crash report' : 'Crash reports' }}</h2>
        <span v-if="journal" class="subtitle">
          {{ props.connection === 'incompatible' ? 'Incompatible' : props.connection === 'disconnected' ? 'Disconnected' : live.paused.value ? 'Paused' : live.health.value === 'live' ? 'Live' :
            live.health.value === 'fallback' ? 'Retained output' : live.health.value === 'unavailable' ? 'Disconnected' : 'Checking output' }}
          <template v-if="live.receivedAt.value"> · {{ time(live.receivedAt.value / 1000) }}</template>
        </span>
        <span v-else-if="receivedAt && view === 'logs'" class="subtitle">
          Last read {{ time(receivedAt / 1000) }} · {{ stale ? 'Stale snapshot' : paused ? 'Paused snapshot' : 'Snapshot' }}
        </span>
      </header>
      <div v-if="journal && (liveWarning || continuityNotice)" class="diagnostic-notice">
        <CuiAlert size="sm" color="warning" live="polite" entrance="none">
          <p v-if="liveWarning">{{ liveWarning }}</p>
          <p v-if="continuityNotice" class="diagnostic-continuity">{{ continuityNotice }}</p>
        </CuiAlert>
      </div>
      <div v-if="!journal && (!supported || fault)" class="diagnostic-notice">
        <CuiAlert size="sm" color="warning" live="polite" entrance="none">
          {{ !supported ? 'This daemon does not provide this diagnostic read.' : faultText }}
          <span v-if="stale"> Showing the last successful snapshot.</span>
        </CuiAlert>
      </div>
      <div ref="pane" class="diagnostic-pane" tabindex="0" :aria-label="view === 'logs' ? (journal ? 'Output transcript' : 'Output snapshot') : 'Crash reports'"
        @scroll.passive="onPaneScroll" @wheel.passive="onPaneScrollIntent" @keydown="onPaneScrollIntent" @pointerdown="onPaneScrollIntent"
        @pointermove.passive="onPanePointerMove" @pointerup="scrollIntentUntil = 0">
        <CuiButton v-if="crashId" variant="ghost" size="sm" @click="back">Back to crash reports</CuiButton>
        <p v-if="busy && !snapshot" class="subtitle diagnostic-pad" role="status">Reading diagnostics…</p>
        <template v-if="report">
          <dl class="crash-facts">
            <dt>Reason</dt><dd>{{ report.report.reason }}</dd>
            <dt>Observed</dt><dd>{{ time(report.report.exit.at, true) }}</dd>
            <dt>Process</dt><dd>{{ nameOf(report.report.profile_id) }} · Slot {{ report.report.slot }}</dd>
            <dt>Exit</dt><dd>{{ exitLabel(report.report.exit) }}</dd>
          </dl>
          <p v-if="report.output_state === 'unavailable'" class="subtitle diagnostic-pad">No output was retained for this report.</p>
        </template>
        <template v-if="journal">
          <p v-if="lostAnchor" class="subtitle diagnostic-pad" role="status">The row you were reading left the excerpt. Showing the oldest available row.</p>
          <p v-else-if="live.evicted.value" class="subtitle diagnostic-pad">Older rows have left this excerpt.</p>
          <ul v-if="visibleLiveRows.length" ref="liveList" class="diagnostic-lines" aria-label="Retained output entries" :aria-setsize="visibleLiveRows.length">
            <li v-if="liveWindow.top > 0" class="diagnostic-spacer" role="presentation" aria-hidden="true" :style="{ height: `${liveWindow.top}px` }" />
            <li v-for="item in liveWindow.rows" :key="item.row.key" :ref="rowRef(item.row.key)" :data-log-key="item.row.key"
              :aria-posinset="item.index + 1" :aria-setsize="visibleLiveRows.length">
              <time>{{ item.row.timeLabel }}</time>
              <span :class="{ stderr: item.row.stream === 'stderr' }">{{ item.row.stream }}</span>
              <div class="diagnostic-line">
                <span class="subtitle">{{ nameOf(item.row.profile_id) }} · Slot {{ item.row.slot + 1 }} · Generation {{ item.row.generation }}</span>
                <pre :class="{ subtitle: item.row.gap }">{{ item.row.text }}</pre>
              </div>
            </li>
            <li v-if="liveWindow.bottom > 0" class="diagnostic-spacer" role="presentation" aria-hidden="true" :style="{ height: `${liveWindow.bottom}px` }" />
          </ul>
          <CuiEmptyState v-else-if="live.receivedAt.value !== undefined" size="sm" :title="live.rows.value.length ? 'No output for this stream' : 'No recent output'" />
        </template>
        <template v-else-if="output">
          <p v-if="output.truncated" class="subtitle diagnostic-pad" role="status">Showing a limited excerpt of the snapshot.</p>
          <ul v-if="rows.length" class="diagnostic-lines">
            <li v-for="(row, index) in rows" :key="index">
              <time>{{ time(row.at) }}</time>
              <span :class="{ stderr: row.stream === 'stderr' }">{{ row.stream }}</span>
              <div class="diagnostic-line"><span class="subtitle">{{ instance(row.instance_id) }} · Generation {{ row.generation }}</span><pre>{{ row.text }}</pre></div>
            </li>
          </ul>
          <CuiEmptyState v-else-if="view === 'logs'" size="sm" :title="output.rows.length ? 'No output for this stream' : 'No recent output'" />
          <CuiEmptyState v-else-if="report?.output_state === 'captured' && !output.truncated" size="sm" title="No lines in captured output" />
        </template>
        <CuiTable v-if="reports?.length" size="sm" aria-label="Recent crash reports">
          <CuiTableHead><CuiTableRow>
            <CuiTableCell header scope="col">Observed</CuiTableCell><CuiTableCell header scope="col">Process</CuiTableCell>
            <CuiTableCell header scope="col">Exit</CuiTableCell>
          </CuiTableRow></CuiTableHead>
          <CuiTableBody>
            <CuiTableRow v-for="item in reports" :key="item.id">
              <CuiTableCell>
                <button v-if="has(methods.crash[source])" :ref="(el) => el ? crashButtons.set(item.id, el as HTMLElement) : crashButtons.delete(item.id)"
                  type="button" class="diagnostic-report-link" @click="openReport(item.id)">{{ time(item.exit.at, true) }}</button>
                <template v-else>{{ time(item.exit.at, true) }}</template>
              </CuiTableCell>
              <CuiTableCell>{{ nameOf(item.profile_id) }} · Slot {{ item.slot }}</CuiTableCell>
              <CuiTableCell>{{ exitLabel(item.exit) }}</CuiTableCell>
            </CuiTableRow>
          </CuiTableBody>
        </CuiTable>
        <CuiEmptyState v-else-if="reports" size="sm" title="No stored crash reports" />
      </div>
    </div>
  </section>
</template>

<style scoped>
.diagnostics { display: grid; gap: .6rem; min-width: 0; }
.diagnostic-toolbar, .diagnostic-header, .diagnostic-actions { display: flex; align-items: center; flex-wrap: wrap; gap: .5rem; }
.diagnostic-toolbar > :first-child { margin-inline-end: auto; }
.diagnostic-panel { border: 1px solid var(--cui-border); border-radius: var(--cui-radius-md); overflow: hidden; }
.diagnostic-header { justify-content: space-between; background: var(--cui-surface-light-bg); border-bottom: 1px solid var(--cui-border); padding: .45rem .7rem; }
.diagnostic-notice { padding: .4rem .7rem; }
.diagnostic-continuity { margin-top: .25rem; }
.diagnostic-pane { position: relative; height: clamp(10rem, calc(100dvh - 17rem), 72vh); overflow: auto; min-width: 0; }
.diagnostic-pad, .diagnostic-lines { padding: .5rem .7rem; }
.diagnostic-lines { margin-block: 0; }
.diagnostic-lines li { display: grid; grid-template-columns: max-content 3.4rem minmax(0, 1fr); align-items: start; gap: .5rem; margin-bottom: .45rem; font: var(--roost-small) / 1.5 var(--cui-font-mono); }
.diagnostic-lines .diagnostic-spacer { display: block; height: 0; padding: 0; margin: 0; border: 0; }
.diagnostic-lines time { color: var(--cui-text-secondary); }
.diagnostic-lines .stderr { color: var(--cui-error); }
.diagnostic-line, .crash-facts dd, td { overflow-wrap: anywhere; }
.diagnostic-line pre { white-space: pre-wrap; }
.crash-facts { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: .35rem .8rem; padding: .5rem .7rem; }
.crash-facts dd { text-align: start; font-weight: 400; }
.crash-facts dt { font-weight: 600; }
td { vertical-align: top; }
.diagnostic-report-link { color: var(--cui-primary); text-align: start; cursor: pointer; }
</style>
