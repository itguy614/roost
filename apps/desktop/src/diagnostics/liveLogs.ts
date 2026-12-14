import { computed, onScopeDispose, ref, shallowRef, watch } from 'vue'
import { acknowledgeLog, recoverDiagnosticFeed, useLiveLogFeed, type LogBatch, type LogInterest, type LogNotice, type LogRecord } from './feeds'

const rowLimit = 128
const byteLimit = 64 * 1024
const paintIntervalMs = 200
const localTimeFormatter = new Intl.DateTimeFormat(undefined, { timeStyle: 'medium' })

function utf8ByteLength(text: string) {
  let bytes = 0
  for (let index = 0; index < text.length; index++) {
    const code = text.charCodeAt(index)
    if (code <= 0x7f) bytes++
    else if (code <= 0x7ff) bytes += 2
    else if (code >= 0xd800 && code <= 0xdbff && index + 1 < text.length) {
      const next = text.charCodeAt(index + 1)
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4
        index++
      } else bytes += 3
    } else bytes += 3
  }
  return bytes
}
let owner = 0
let refreshSerial = 0
type Scope = Pick<LogInterest, 'project' | 'source'>
export interface DisplayLog extends LogRecordBase { key: string; text: string; timeLabel: string; weight: number; gap: boolean }
type LogRecordBase = Pick<LogRecord, 'at' | 'stream' | 'profile_id' | 'instance_id' | 'generation' | 'slot'>

export function gapText(row: Extract<LogRecord, { kind: 'capture_gap' }> | Extract<LogBatch['items'][number], { kind: 'capture_gap' }>) {
  if (row.reason === 'ingress_limit') return `${row.omitted} summaries omitted at capture.`
  return row.reason === 'exit_drain_interrupted' ? 'Output capture ended before final drainage.' : 'The output pipe could not be read to completion.'
}

export function readingPosition(scrollTop: number, scrollHeight: number, clientHeight: number, lostAnchor: boolean) {
  const followsBottom = scrollHeight - scrollTop - clientHeight <= 4
  return { followsBottom, lostAnchor: lostAnchor && !(followsBottom || scrollTop > 0) }
}

function parseSequence(value: string) {
  if (!/^(0|[1-9]\d*)$/.test(value)) throw new Error('Live log sequence was not decimal')
  return BigInt(value)
}

export class LogExcerpt {
  private rows: DisplayLog[] = []
  private bytes = 0
  private lineage?: string
  private checkpoint = 0n
  notices: LogNotice[] = []
  evicted = false

  get items() { return this.rows.slice() }

  apply(batch: LogBatch) {
    // Validate the entire dictionary and page before changing lineage, rows,
    // notices, or the application-owned checkpoint. A bad trailing reference
    // must never leave a prefix of the batch applied and eligible for ACK.
    const checkpoint = parseSequence(batch.checkpoint)
    let previousSequence = -1n
    const prepared = batch.items.map((item) => {
      const sequence = parseSequence(item.sequence)
      if (sequence <= previousSequence) throw new Error('Live log records were not ordered')
      previousSequence = sequence
      if (!Number.isInteger(item.identity) || item.identity < 0 || item.identity >= batch.identities.length) {
        throw new Error('Live log batch referenced missing worker attribution')
      }
      const attribution = batch.identities[item.identity]
      if (!attribution || !attribution.profile_id || !attribution.instance_id || !Number.isInteger(attribution.slot)
        || !Number.isInteger(attribution.generation)) {
        throw new Error('Live log batch contained invalid worker attribution')
      }
      return {
        item,
        sequence,
        attribution,
        text: item.kind === 'output' ? item.text : gapText(item),
      }
    })
    let changed = this.lineage !== batch.lineage
    if (changed) {
      const hadLineage = this.lineage !== undefined
      this.rows = []
      this.bytes = 0
      this.checkpoint = 0n
      this.evicted = false
      this.notices = hadLineage ? [{ kind: 'lineage' }] : []
      this.lineage = batch.lineage
    }
    if (checkpoint < this.checkpoint) return false
    for (const notice of batch.notices) {
      const current = this.notices.find((entry) => entry.kind === notice.kind)
      if (current && (current.kind === 'lineage' || ('through' in notice && current.through === notice.through))) continue
      this.notices = [...this.notices.filter((entry) => entry.kind !== notice.kind), notice]
      changed = true
    }
    for (const { item, sequence, attribution, text } of prepared) {
      if (sequence <= this.checkpoint) continue
      const weight = utf8ByteLength(text)
      changed = true
      this.rows.push({
        key: `${batch.lineage}/${item.sequence}`, at: item.at,
        timeLabel: localTimeFormatter.format(new Date(item.at * 1000)),
        stream: item.stream, text, weight,
        profile_id: attribution.profile_id, instance_id: attribution.instance_id, generation: attribution.generation,
        slot: attribution.slot, gap: item.kind === 'capture_gap',
      })
      this.bytes += weight
    }
    this.checkpoint = checkpoint
    let evict = 0
    while (this.rows.length - evict > rowLimit || this.bytes > byteLimit) {
      this.bytes -= this.rows[evict++].weight
    }
    if (evict) {
      this.rows.splice(0, evict)
      this.evicted = true
    }
    return changed
  }
}

export function useLiveLogs(scope: () => Scope | undefined, active: () => boolean) {
  const id = ++owner
  const paused = ref(false)
  const manual = ref<number>()
  const rows = shallowRef<DisplayLog[]>([])
  const notices = shallowRef<LogNotice[]>([])
  const evicted = ref(false)
  const receivedAt = ref<number>()
  const fault = ref(false)
  let excerpt = new LogExcerpt()
  let displayDirty = false
  let observedAt: number | undefined
  let paint: ReturnType<typeof setTimeout> | undefined
  let pendingAck: AbortController | undefined
  const interest = () => {
    const target = scope()
    return active() && target && (!paused.value || manual.value !== undefined)
      ? { ...target, owner: id, refresh: manual.value } : undefined
  }
  const feed = useLiveLogFeed(interest)
  const busy = computed(() => manual.value !== undefined)
  const health = computed(() => feed.value?.health)

  function update() {
    clearTimeout(paint)
    paint = undefined
    if (!displayDirty) return
    displayDirty = false
    rows.value = excerpt.items
    notices.value = excerpt.notices
    evicted.value = excerpt.evicted
    receivedAt.value = observedAt
  }

  watch(() => JSON.stringify(scope()), () => {
    clearTimeout(paint)
    paint = undefined
    manual.value = undefined
    excerpt = new LogExcerpt()
    rows.value = []
    notices.value = []
    displayDirty = false
    observedAt = undefined
    receivedAt.value = undefined
    fault.value = false
    evicted.value = false
  }, { flush: 'sync' })

  function receive(change: NonNullable<typeof feed.value>, batch: LogBatch) {
    const { generation } = change
    try {
      displayDirty = excerpt.apply(batch) || displayDirty
    } catch {
      fault.value = true
      return
    }
    pendingAck?.abort()
    const controller = new AbortController()
    pendingAck = controller
    observedAt = Date.now()
    if (!displayDirty) receivedAt.value = observedAt
    else if (manual.value !== undefined) update()
    else paint ??= setTimeout(() => {
      paint = undefined
      if (active() && !paused.value) update()
    }, paintIntervalMs)
    void acknowledgeLog(generation, batch.id, controller.signal).then((ok) => {
      if (controller.signal.aborted || feed.value?.batch?.id !== batch.id) return
      if (ok) {
        fault.value = false
        if (manual.value === change.refresh) manual.value = undefined
      } else {
        // Keep the accepted model and original id. Deliberate Refresh or
        // a new coordinator notification can recover the same acknowledgement.
        fault.value = true
      }
    })
  }

  watch(feed, (change) => {
    if (change?.batch) receive(change, change.batch)
    else {
      pendingAck?.abort()
      if (change?.health === 'unavailable' && manual.value !== undefined) {
        fault.value = true
        manual.value = undefined
      }
    }
  }, { flush: 'sync' })

  watch(active, (visible) => {
    if (!visible) {
      clearTimeout(paint)
      paint = undefined
      manual.value = undefined
    } else if (!paused.value) update()
  }, { flush: 'sync' })

  function togglePause() {
    if (paint !== undefined) update()
    paused.value = !paused.value
    manual.value = undefined
    fault.value = false
  }

  function refresh() {
    recoverDiagnosticFeed()
    if (feed.value?.batch && fault.value) receive(feed.value, feed.value.batch)
    else if (manual.value === undefined) {
      // Replace the live activation with one bounded read, then resume it.
      manual.value = ++refreshSerial
    }
  }

  onScopeDispose(() => {
    clearTimeout(paint)
    pendingAck?.abort()
  })
  return { rows, notices, evicted, receivedAt, fault, health, paused, busy, refresh, togglePause }
}
