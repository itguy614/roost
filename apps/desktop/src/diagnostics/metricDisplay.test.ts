import { expect, it } from 'vitest'
import { createTimeLabels, dateText, timeText } from './metricDisplay'

const epoch = (iso: string) => Date.parse(iso) / 1_000

it('uses the Mac time zone and locale by default', () => {
  const at = epoch('2026-12-03T20:45:12Z')
  const { locale, timeZone } = new Intl.DateTimeFormat().resolvedOptions()
  const explicit = createTimeLabels(locale, timeZone)
  expect(dateText(at)).toBe(explicit.dateText(at))
  expect(timeText(at, true)).toBe(explicit.timeText(at, true))
  expect(dateText(null)).toBe('—')
})

it('labels repeated local times with different offsets across daylight-saving fallback', () => {
  const labels = createTimeLabels('en-US', 'America/New_York')
  const before = epoch('2026-11-01T05:30:00Z')
  const after = epoch('2026-11-01T06:30:00Z')
  for (const label of [labels.dateText, labels.timeText]) {
    expect(label(before)).toMatch(/1:30.*GMT-4/)
    expect(label(after)).toMatch(/1:30.*GMT-5/)
  }
})

it('honors fractional offsets and optional chart seconds', () => {
  const labels = createTimeLabels('en-GB', 'Asia/Kathmandu')
  const at = epoch('2026-12-03T10:00:12Z')
  expect(labels.timeText(at)).toMatch(/15:45\s+GMT\+5:45/)
  expect(labels.timeText(at, true)).toMatch(/15:45:12\s+GMT\+5:45/)
})
