import { describe, expect, it, vi } from 'vitest'
import { effectScope, nextTick, ref } from 'vue'
import type { DisplayLog } from './liveLogs'
import { calculateLogWindow, estimateLogRowHeight, LogHeightEstimateCache, useVirtualLogWindow } from './virtualLogWindow'

function row(index: number, text = `line ${index}`): DisplayLog {
  return {
    key: `boot/${index}`, at: index, timeLabel: '12:00:00', stream: 'stdout', text,
    weight: text.length, profile_id: 'profile', instance_id: 'instance', generation: 1, slot: 0, gap: false,
  }
}

describe('bounded log presentation window', () => {
  it('keeps variable-height wrapped rows in the viewport and bounds mounted rows with pixel overscan', () => {
    const rows = Array.from({ length: 128 }, (_, index) => row(index, index === 44 ? 'exception '.repeat(2_000) : 'output '.repeat(45)))
    const heights = rows.map((item) => estimateLogRowHeight(item, 620))
    const result = calculateLogWindow(rows, heights, heights.slice(0, 44).reduce((sum, height) => sum + height, 0) + 100, 360)

    expect(result.rows.length).toBeLessThan(rows.length)
    expect(result.rows.length).toBeLessThan(32)
    expect(result.rows[0]!.index).toBeGreaterThan(0)
    expect(result.rows.at(-1)!.index).toBeLessThan(rows.length - 1)
    expect(result.rows.some(({ index }) => index === 44)).toBe(true)
    expect(result.top + result.rows.reduce((sum, item) => sum + heights[item.index]!, 0) + result.bottom).toBeCloseTo(result.total)
    expect(result.rows.map(({ index }) => index)).toEqual([...result.rows.map(({ index }) => index)].sort((a, b) => a - b))
  })

  it('renders every retained row without spacers when complete transcript mode is selected', () => {
    const rows = Array.from({ length: 128 }, (_, index) => row(index))
    const heights = rows.map((item) => estimateLogRowHeight(item, 620))
    const result = calculateLogWindow(rows, heights, 0, 300, true)

    expect(result.rows).toHaveLength(128)
    expect(result.top).toBe(0)
    expect(result.bottom).toBe(0)
    expect(result.rows[127]).toMatchObject({ index: 127, row: { key: 'boot/127' } })
  })

  it('handles empty transcripts and exceptionally tall wrapped rows', () => {
    expect(calculateLogWindow([], [], 0, 300)).toMatchObject({ rows: [], top: 0, bottom: 0, total: 0 })
    const short = row(1, 'x'.repeat(100))
    const long = row(2, 'x'.repeat(20_000))
    expect(estimateLogRowHeight(long, 400)).toBeGreaterThan(estimateLogRowHeight(short, 400) * 100)
  })

  it('invalidates width-dependent estimates without changing row identity', () => {
    const item = row(1, 'word '.repeat(100))
    expect(estimateLogRowHeight(item, 360)).toBeGreaterThan(estimateLogRowHeight(item, 1_000))
    expect(item.key).toBe('boot/1')
  })

  it('reuses estimates and invalidates them only for relevant row, width, typography or retention changes', () => {
    const measure = vi.fn(estimateLogRowHeight)
    const cache = new LogHeightEstimateCache(measure)
    const first = row(1, 'word '.repeat(100))
    const second = row(2)

    const initial = cache.height(first, 620, 'mono-12', 18, 7.2)
    expect(cache.height(first, 620, 'mono-12', 18, 7.2)).toBe(initial)
    expect(measure).toHaveBeenCalledOnce()

    cache.height(first, 620, 'mono-13', 19.5, 7.8)
    cache.height(first, 500, 'mono-13', 19.5, 7.8)
    expect(measure).toHaveBeenCalledTimes(3)

    cache.retain([second])
    cache.height(first, 500, 'mono-13', 19.5, 7.8)
    expect(measure).toHaveBeenCalledTimes(4)

    cache.invalidate(first.key)
    cache.height(first, 500, 'mono-13', 19.5, 7.8)
    expect(measure).toHaveBeenCalledTimes(5)
  })

  it('bounds observer state to rendered rows, invalidates width, and releases on view exit', async () => {
    const originalObserver = globalThis.ResizeObserver
    const cancelledFrames: number[] = []
    const requestFrame = vi.spyOn(globalThis, 'requestAnimationFrame').mockImplementation(() => 73)
    const cancelFrame = vi.spyOn(globalThis, 'cancelAnimationFrame').mockImplementation((frame) => { cancelledFrames.push(frame) })
    class TestResizeObserver {
      static instances: TestResizeObserver[] = []
      observed = new Set<Element>()
      disconnected = false
      constructor(private readonly callback: ResizeObserverCallback) { TestResizeObserver.instances.push(this) }
      observe(target: Element) { this.observed.add(target) }
      unobserve(target: Element) { this.observed.delete(target) }
      disconnect() { this.disconnected = true; this.observed.clear() }
      emit(target: Element, width: number, height: number) {
        this.callback([{ target, contentRect: { width, height } } as ResizeObserverEntry], this as unknown as ResizeObserver)
      }
    }
    globalThis.ResizeObserver = TestResizeObserver as unknown as typeof ResizeObserver
    const host = document.createElement('div')
    const paneElement = document.createElement('div')
    const listElement = document.createElement('ul')
    host.append(paneElement)
    paneElement.append(listElement)
    document.body.append(host)
    Object.defineProperties(paneElement, {
      clientWidth: { configurable: true, value: 620 },
      clientHeight: { configurable: true, value: 300 },
    })
    const pane = ref<HTMLElement | undefined>(paneElement)
    const list = ref<HTMLElement | undefined>(listElement)
    const rows = ref(Array.from({ length: 128 }, (_, index) => row(index, 'exception detail '.repeat(30))))
    const enabled = ref(true)
    const showAll = ref(false)
    const followsBottom = ref(false)
    const scope = effectScope()
    const state = scope.run(() => useVirtualLogWindow(() => rows.value, pane, list, () => enabled.value, showAll, () => followsBottom.value))!

    try {
      await nextTick()
      const observer = TestResizeObserver.instances.at(-1)!
      expect(observer.observed.has(paneElement)).toBe(true)
      observer.emit(paneElement, 620, 300)
      await nextTick()
      expect(state.window.value.rows.length).toBeLessThan(32)
      Object.defineProperty(paneElement, 'scrollHeight', {
        configurable: true,
        get() { throw new Error('virtual bottom-follow must not force a scrollHeight layout read') },
      })
      state.scrollToBottom()
      expect(paneElement.scrollTop).toBeCloseTo(state.window.value.total - paneElement.clientHeight)

      const first = rows.value[0]!
      const rowElement = document.createElement('li')
      rowElement.dataset.logKey = first.key
      listElement.append(rowElement)
      state.observeRow(first.key, rowElement)
      const priorTotal = state.window.value.total
      observer.emit(rowElement, 620, 180)
      expect(state.window.value.total).toBeGreaterThan(priorTotal + 100)

      observer.emit(paneElement, 360, 300)
      expect(state.window.value.total).not.toBe(priorTotal)
      enabled.value = false
      await nextTick()
      expect(observer.observed.size).toBe(0)
      expect(observer.disconnected).toBe(true)
      enabled.value = true
      await nextTick()
      const activeObserver = TestResizeObserver.instances.at(-1)!
      expect(activeObserver).not.toBe(observer)
      expect(activeObserver.observed.has(paneElement)).toBe(true)
      expect(activeObserver.observed.has(rowElement)).toBe(true)

      followsBottom.value = true
      activeObserver.emit(rowElement, 360, 183)
      expect(requestFrame).toHaveBeenCalled()
      enabled.value = false
      await nextTick()
      expect(activeObserver.disconnected).toBe(true)
      expect(cancelFrame).toHaveBeenCalledWith(73)
      expect(cancelledFrames).toContain(73)
      enabled.value = true
      await nextTick()
      const resumedObserver = TestResizeObserver.instances.at(-1)!
      expect(resumedObserver).not.toBe(activeObserver)
      expect(resumedObserver.observed.has(paneElement)).toBe(true)

      const beforeEviction = state.window.value.total
      rows.value = rows.value.slice(32)
      await nextTick()
      expect(resumedObserver.observed.has(rowElement)).toBe(false)
      expect(state.window.value.total).toBeLessThan(beforeEviction)
    } finally {
      scope.stop()
      host.remove()
      globalThis.ResizeObserver = originalObserver
      vi.restoreAllMocks()
    }
  })
})
