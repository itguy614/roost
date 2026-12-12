import { describe, expect, it, vi } from 'vitest'
import { effectScope, nextTick, ref } from 'vue'
import type { DisplayLog } from './liveLogs'
import {
  calculateLogWindow, estimateLogRowHeight, LogHeightEstimateCache, shouldApplyLostAnchorFallback, useVirtualLogWindow,
} from './virtualLogWindow'

function row(index: number, text = `line ${index}`): DisplayLog {
  return {
    key: `boot/${index}`, at: index, timeLabel: '12:00:00', stream: 'stdout', text,
    weight: text.length, profile_id: 'profile', instance_id: 'instance', generation: 1, slot: 0, gap: false,
  }
}

describe('bounded log presentation window', () => {
  it('rejects a deferred lost-anchor fallback after operator intent or scope changes', async () => {
    const anchor = {
      key: 'boot/12', offset: -8, scrollTop: 240, intentRevision: 4, scopeKey: 'project/workers/all',
    }
    await nextTick()

    expect(shouldApplyLostAnchorFallback(anchor, 4, 'project/workers/all', true, false, true)).toBe(true)
    expect(shouldApplyLostAnchorFallback(anchor, 5, 'project/workers/all', true, false, true)).toBe(false)
    expect(shouldApplyLostAnchorFallback(anchor, 4, 'project/scheduler/all', true, false, true)).toBe(false)
    expect(shouldApplyLostAnchorFallback(anchor, 4, 'project/workers/all', true, true, true)).toBe(false)
    expect(shouldApplyLostAnchorFallback(anchor, 4, 'project/workers/all', true, false, false)).toBe(false)
  })

  it('allows the eviction fallback only when the captured row was removed after eviction', () => {
    const anchor = {
      key: 'boot/12', offset: -8, scrollTop: 240, intentRevision: 4, scopeKey: 'project/workers/all',
    }
    expect(shouldApplyLostAnchorFallback(anchor, 4, 'project/workers/all', false, false, true)).toBe(false)
    expect(shouldApplyLostAnchorFallback(anchor, 4, 'project/workers/all', true, false, false)).toBe(false)
    expect(shouldApplyLostAnchorFallback(anchor, 4, 'project/workers/all', true, true, true)).toBe(false)
    expect(shouldApplyLostAnchorFallback(anchor, 4, 'project/workers/all', true, false, true)).toBe(true)
  })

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

  it('restores a Show All row anchor and cancels deferred corrections on user or scope changes', async () => {
    const originalObserver = globalThis.ResizeObserver
    const frames = new Map<number, FrameRequestCallback>()
    let nextFrame = 1
    const requestFrame = vi.spyOn(globalThis, 'requestAnimationFrame').mockImplementation((callback) => {
      const id = nextFrame++
      frames.set(id, callback)
      return id
    })
    vi.spyOn(globalThis, 'cancelAnimationFrame').mockImplementation((id) => { frames.delete(id) })
    class TestResizeObserver {
      static instances: TestResizeObserver[] = []
      constructor(private readonly callback: ResizeObserverCallback) { TestResizeObserver.instances.push(this) }
      observe() {}
      unobserve() {}
      disconnect() {}
      emit(target: Element, width: number, height: number) {
        this.callback([{ target, contentRect: { width, height } } as ResizeObserverEntry], this as unknown as ResizeObserver)
      }
    }
    globalThis.ResizeObserver = TestResizeObserver as unknown as typeof ResizeObserver

    const paneElement = document.createElement('div')
    const listElement = document.createElement('ul')
    paneElement.append(listElement)
    document.body.append(paneElement)
    Object.defineProperties(paneElement, {
      clientWidth: { configurable: true, value: 620 },
      clientHeight: { configurable: true, value: 100 },
    })
    paneElement.getBoundingClientRect = () => ({ top: 0, bottom: 100, left: 0, right: 620, width: 620, height: 100, x: 0, y: 0, toJSON() {} })
    const heights = [50, 60, 70]
    const rows = ref([row(1), row(2), row(3)])
    const pane = ref<HTMLElement | undefined>(paneElement)
    const list = ref<HTMLElement | undefined>(listElement)
    const enabled = ref(true)
    const showAll = ref(true)
    const followsBottom = ref(false)
    const intent = ref(1)
    const scopeKey = ref('project/workers')
    const scope = effectScope()
    const state = scope.run(() => useVirtualLogWindow(() => rows.value, pane, list, () => enabled.value,
      showAll, () => followsBottom.value, () => intent.value, () => scopeKey.value))!

    try {
      await nextTick()
      const observer = TestResizeObserver.instances.at(-1)!
      observer.emit(paneElement, 620, 100)
      for (const [index, item] of rows.value.entries()) {
        const element = document.createElement('li')
        element.dataset.logKey = item.key
        element.getBoundingClientRect = () => {
          const top = heights.slice(0, index).reduce((sum, height) => sum + height, 0) - paneElement.scrollTop
          return { top, bottom: top + heights[index]!, left: 0, right: 620, width: 620, height: heights[index]!, x: 0, y: top, toJSON() {} }
        }
        listElement.append(element)
        state.observeRow(item.key, element)
      }
      paneElement.scrollTop = 55
      const anchor = state.captureAnchor()
      expect(anchor?.key).toBe('boot/2')
      expect(anchor?.offset).toBe(-5)

      heights[0] = 80
      expect(state.restoreAnchor(anchor)).toBe(true)
      expect(paneElement.scrollTop).toBe(85)
      const rowAfterCorrection = listElement.querySelector<HTMLElement>('[data-log-key="boot/2"]')!
      expect(rowAfterCorrection.getBoundingClientRect().top).toBeCloseTo(anchor!.offset)
      const [frameId, callback] = [...frames.entries()].at(-1)!
      expect(requestFrame).toHaveBeenCalled()

      // A late geometry correction must not pull the operator back after a new scroll.
      paneElement.scrollTop = 300
      intent.value++
      state.invalidateCorrections()
      callback(0)
      expect(paneElement.scrollTop).toBe(300)
      expect(frames.has(frameId)).toBe(false)

      paneElement.scrollTop = 80
      const newAnchor = state.captureAnchor()
      expect(newAnchor).toBeDefined()
      state.restoreAnchor(newAnchor)
      const [, scopeCallback] = [...frames.entries()].at(-1)!
      scopeKey.value = 'project/scheduler'
      paneElement.scrollTop = 250
      scopeCallback(0)
      expect(paneElement.scrollTop).toBe(250)

      showAll.value = false
      await nextTick()
      expect(state.window.value.rows.length).toBeGreaterThan(0)
    } finally {
      scope.stop()
      paneElement.remove()
      globalThis.ResizeObserver = originalObserver
      vi.restoreAllMocks()
    }
  })
})
