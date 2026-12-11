import { computed, nextTick, onScopeDispose, ref, watch, watchPostEffect, type Ref } from 'vue'
import type { DisplayLog } from './liveLogs'

const overscanPixels = 480
const averageGlyphWidth = 7.2
const lineHeight = 18
const rowGap = 7.2

export interface VirtualLogRow {
  row: DisplayLog
  index: number
}

export interface LogWindow {
  rows: VirtualLogRow[]
  top: number
  bottom: number
  total: number
}

export interface ReadingAnchor {
  key: string
  offset: number
  scrollTop: number
}

export class LogHeightEstimateCache {
  private readonly entries = new Map<string, { width: number; typography: string; height: number }>()

  constructor(private readonly estimate: typeof estimateLogRowHeight = estimateLogRowHeight) {}

  height(row: DisplayLog, width: number, typography: string, lineHeight: number, glyphWidth: number) {
    const cached = this.entries.get(row.key)
    if (cached?.width === width && cached.typography === typography) return cached.height
    const height = this.estimate(row, width, lineHeight, glyphWidth)
    this.entries.set(row.key, { width, typography, height })
    return height
  }

  retain(rows: DisplayLog[]) {
    const retained = new Set(rows.map((row) => row.key))
    for (const key of this.entries.keys()) if (!retained.has(key)) this.entries.delete(key)
  }

  invalidate(key: string) {
    this.entries.delete(key)
  }

  clear() {
    this.entries.clear()
  }
}

export function estimateLogRowHeight(row: DisplayLog, width: number, actualLineHeight = lineHeight, glyphWidth = averageGlyphWidth) {
  const textWidth = Math.max(80, width - 250)
  const charactersPerLine = Math.max(12, Math.floor(textWidth / glyphWidth))
  const lines = row.text.split('\n').reduce((sum, line) => sum + Math.max(1, Math.ceil(line.length / charactersPerLine)), 0)
  // Attribution occupies one wrapped line above the preformatted output.
  return actualLineHeight * (lines + 1) + rowGap
}

function lowerBound(values: number[], target: number) {
  let low = 0
  let high = values.length
  while (low < high) {
    const middle = (low + high) >>> 1
    if (values[middle]! <= target) low = middle + 1
    else high = middle
  }
  return low
}

export function calculateLogWindow(rows: DisplayLog[], heights: number[], scrollTop: number, viewportHeight: number, showAll = false): LogWindow {
  const prefix = [0]
  for (const height of heights) prefix.push(prefix[prefix.length - 1]! + height)
  const total = prefix[prefix.length - 1]!
  if (showAll || rows.length === 0 || viewportHeight <= 0) {
    return { rows: rows.map((row, index) => ({ row, index })), top: 0, bottom: 0, total }
  }
  const from = Math.max(0, scrollTop - overscanPixels)
  const through = Math.max(from, scrollTop + viewportHeight + overscanPixels)
  const start = Math.min(rows.length, lowerBound(prefix, from) - 1)
  const end = Math.min(rows.length, Math.max(start + 1, lowerBound(prefix, through)))
  return {
    rows: rows.slice(start, end).map((row, offset) => ({ row, index: start + offset })),
    top: prefix[start]!,
    bottom: Math.max(0, total - prefix[end]!),
    total,
  }
}

export function useVirtualLogWindow(
  rows: () => DisplayLog[],
  pane: Ref<HTMLElement | undefined>,
  list: Ref<HTMLElement | undefined>,
  enabled: () => boolean,
  showAll: Ref<boolean>,
  followsBottom: () => boolean,
) {
  const viewportWidth = ref(0)
  const viewportHeight = ref(0)
  const scrollTop = ref(0)
  const listOffset = ref(0)
  const listPaddingBottom = ref(0)
  const revision = ref(0)
  const typography = ref({ signature: '', lineHeight, glyphWidth: averageGlyphWidth })
  const measured = new Map<string, { width: number; height: number }>()
  const estimates = new LogHeightEstimateCache()
  const elements = new Map<string, HTMLElement>()
  let observer: ResizeObserver | undefined
  let observedPane: HTMLElement | undefined
  let animationFrame = 0

  const heights = computed(() => {
    void revision.value
    return rows().map((row) => {
      const cached = measured.get(row.key)
      if (cached?.width === viewportWidth.value) return cached.height
      return estimates.height(row, viewportWidth.value || 800, typography.value.signature,
        typography.value.lineHeight, typography.value.glyphWidth)
    })
  })
  const window = computed(() => calculateLogWindow(rows(), heights.value,
    Math.max(0, scrollTop.value - listOffset.value), viewportHeight.value, showAll.value))

  function refreshOffset() {
    const element = list.value
    if (!element) {
      listOffset.value = 0
      listPaddingBottom.value = 0
      return
    }
    const style = getComputedStyle(element)
    listOffset.value = element.offsetTop + Number.parseFloat(style.paddingTop || '0')
    listPaddingBottom.value = Number.parseFloat(style.paddingBottom || '0')
  }

  function scrollToBottom() {
    const element = pane.value
    if (!element) return
    element.scrollTop = Math.max(0,
      listOffset.value + window.value.total + listPaddingBottom.value - element.clientHeight)
    scrollTop.value = element.scrollTop
  }

  function captureAnchor(): ReadingAnchor | undefined {
    const container = pane.value
    if (!container || showAll.value || container.clientHeight <= 0) return undefined
    const top = container.getBoundingClientRect().top
    for (const element of elements.values()) {
      const rect = element.getBoundingClientRect()
      if (rect.bottom > top && rect.top < top + container.clientHeight) {
        const key = element.dataset.logKey
        if (key) return { key, offset: rect.top - top, scrollTop: container.scrollTop }
      }
    }
    return undefined
  }

  function restoreAnchor(anchor: ReadingAnchor | undefined) {
    const container = pane.value
    if (!anchor || !container || showAll.value) return
    const index = rows().findIndex((row) => row.key === anchor.key)
    if (index < 0) return
    let before = 0
    for (let cursor = 0; cursor < index; cursor++) before += heights.value[cursor]!
    container.scrollTop = Math.max(0, listOffset.value + before - anchor.offset)
    scrollTop.value = container.scrollTop
    const expectedScrollTop = container.scrollTop
    cancelAnimationFrame(animationFrame)
    animationFrame = requestAnimationFrame(() => {
      void nextTick().then(() => {
        if (pane.value !== container || Math.abs(container.scrollTop - expectedScrollTop) > 1) return
        const element = elements.get(anchor.key)
        if (!element) return
        const actualOffset = element.getBoundingClientRect().top - container.getBoundingClientRect().top
        const delta = actualOffset - anchor.offset
        if (Math.abs(delta) > 1) container.scrollTop += delta
        scrollTop.value = container.scrollTop
      })
    })
  }

  function correctMeasurements(entries: ResizeObserverEntry[]) {
    if (!enabled()) return
    const sample = elements.values().next().value as HTMLElement | undefined
    if (sample) {
      const style = getComputedStyle(sample)
      const fontSize = Number.parseFloat(style.fontSize) || 12
      const computedLineHeight = Number.parseFloat(style.lineHeight)
      const nextTypography = {
        signature: `${style.font}|${style.lineHeight}|${style.letterSpacing}`,
        lineHeight: Number.isFinite(computedLineHeight) ? computedLineHeight : fontSize * 1.5,
        glyphWidth: fontSize * 0.6 + (Number.parseFloat(style.letterSpacing) || 0),
      }
      if (typography.value.signature && typography.value.signature !== nextTypography.signature) {
        measured.clear()
        estimates.clear()
        revision.value++
      }
      typography.value = nextTypography
    }
    const bottom = followsBottom()
    const anchor = bottom ? undefined : captureAnchor()
    let changed = false
    for (const entry of entries) {
      const element = entry.target as HTMLElement
      const key = element.dataset.logKey
      if (!key || !rows().some((row) => row.key === key)) continue
      const nextHeight = entry.contentRect.height + rowGap
      const prior = measured.get(key)
      if (prior?.width === viewportWidth.value && Math.abs(prior.height - nextHeight) < 0.5) continue
      measured.set(key, { width: viewportWidth.value, height: nextHeight })
      estimates.invalidate(key)
      changed = true
    }
    if (!changed) return
    revision.value++
    if (anchor) restoreAnchor(anchor)
    if (!bottom) return
    cancelAnimationFrame(animationFrame)
    animationFrame = requestAnimationFrame(() => {
      if (followsBottom()) scrollToBottom()
    })
  }

  function observeRow(key: string, element: Element | null) {
    const prior = elements.get(key)
    if (prior && prior !== element) observer?.unobserve(prior)
    if (!element) {
      elements.delete(key)
      return
    }
    const row = element as HTMLElement
    row.dataset.logKey = key
    elements.set(key, row)
    if (enabled()) observer?.observe(row)
  }

  function onScroll() {
    const element = pane.value
    if (element) scrollTop.value = element.scrollTop
  }

  watchPostEffect(() => {
    const active = enabled()
    const currentPane = pane.value
    const currentList = list.value
    if (!active) {
      observer?.disconnect()
      observer = undefined
      elements.clear()
      observedPane = undefined
      cancelAnimationFrame(animationFrame)
      animationFrame = 0
      return
    }
    if (typeof ResizeObserver === 'undefined') return
    observer ??= new ResizeObserver((entries) => {
      const paneEntry = entries.find((entry) => entry.target === observedPane)
      if (paneEntry) {
        const bottom = followsBottom()
        const anchor = bottom ? undefined : captureAnchor()
        const nextWidth = Math.round(paneEntry.contentRect.width)
        const nextHeight = Math.round(paneEntry.contentRect.height)
        if (nextWidth !== viewportWidth.value) {
          viewportWidth.value = nextWidth
          measured.clear()
          estimates.clear()
          revision.value++
          if (anchor) restoreAnchor(anchor)
        }
        viewportHeight.value = nextHeight
        if (bottom) {
          cancelAnimationFrame(animationFrame)
          animationFrame = requestAnimationFrame(() => {
            if (followsBottom()) scrollToBottom()
          })
        }
      }
      correctMeasurements(entries.filter((entry) => entry.target !== observedPane))
    })
    if (currentPane && currentPane !== observedPane) {
      if (observedPane) observer.unobserve(observedPane)
      observedPane = currentPane
      observer.observe(currentPane)
      viewportWidth.value = Math.round(currentPane.clientWidth)
      viewportHeight.value = Math.round(currentPane.clientHeight)
      scrollTop.value = currentPane.scrollTop
    }
    if (currentList) refreshOffset()
    for (const row of currentPane?.querySelectorAll<HTMLElement>('[data-log-key]') ?? []) {
      const key = row.dataset.logKey
      if (key) elements.set(key, row)
    }
    for (const element of elements.values()) observer.observe(element)
  })

  watch(rows, (current) => {
    const retained = new Set(current.map((row) => row.key))
    for (const key of measured.keys()) if (!retained.has(key)) measured.delete(key)
    estimates.retain(current)
    for (const [key, element] of elements) {
      if (!retained.has(key)) {
        observer?.unobserve(element)
        elements.delete(key)
      }
    }
    revision.value++
  })

  watch(showAll, () => {
    const element = pane.value
    if (!element) return
    scrollTop.value = element.scrollTop
    revision.value++
  })

  onScopeDispose(() => {
    observer?.disconnect()
    elements.clear()
    measured.clear()
    estimates.clear()
    cancelAnimationFrame(animationFrame)
  })

  return { window, observeRow, onScroll, captureAnchor, restoreAnchor, refreshOffset, scrollToBottom, scrollTop, revision }
}
