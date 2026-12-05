// Acceptance 13: the EXIF line of the loupe, and the size and count formats of the strings in
// docs/modules/06-culling-ui.md. Expected texts come from the specification.
import { describe, expect, it } from 'vitest'
import { formatCount, formatExif, formatMegabytes } from './format'

describe('formatExif', () => {
  it('writes shutter, aperture, ISO and focal length', () => {
    expect(formatExif({ shutter_s: 0.004, aperture: 2.8, iso: 800, focal_mm: 85.0 })).toBe(
      '1/250 s · f/2.8 · ISO 800 · 85 mm',
    )
  })

  it('writes a shutter of whole seconds as seconds', () => {
    expect(formatExif({ shutter_s: 2.0, aperture: null, iso: null, focal_mm: null })).toBe('2 s')
  })

  it('leaves out a missing value with its separator', () => {
    expect(formatExif({ shutter_s: null, aperture: 2.8, iso: 800, focal_mm: 85.0 })).toBe(
      'f/2.8 · ISO 800 · 85 mm',
    )
    expect(formatExif({ shutter_s: 0.004, aperture: null, iso: 800, focal_mm: 85.0 })).toBe(
      '1/250 s · ISO 800 · 85 mm',
    )
    expect(formatExif({ shutter_s: 0.004, aperture: 2.8, iso: null, focal_mm: 85.0 })).toBe(
      '1/250 s · f/2.8 · 85 mm',
    )
    expect(formatExif({ shutter_s: 0.004, aperture: 2.8, iso: 800, focal_mm: null })).toBe(
      '1/250 s · f/2.8 · ISO 800',
    )
    expect(formatExif({ shutter_s: 2.0, aperture: null, iso: 800, focal_mm: null })).toBe(
      '2 s · ISO 800',
    )
  })

  it('is empty when every value is missing', () => {
    expect(formatExif({ shutter_s: null, aperture: null, iso: null, focal_mm: null })).toBe('')
  })
})

describe('formatMegabytes', () => {
  it('is (bytes / 1e6).toFixed(1) + " MB"', () => {
    expect(formatMegabytes(4_100_000)).toBe('4.1 MB')
    expect(formatMegabytes(351_686_194)).toBe('351.7 MB')
    expect(formatMegabytes(229_738)).toBe('0.2 MB')
    expect(formatMegabytes(1_000_000)).toBe('1.0 MB')
    expect(formatMegabytes(0)).toBe('0.0 MB')
  })
})

describe('formatCount', () => {
  it('groups thousands with commas (en-US)', () => {
    expect(formatCount(2412)).toBe('2,412')
    expect(formatCount(40)).toBe('40')
    expect(formatCount(0)).toBe('0')
    expect(formatCount(1_234_567)).toBe('1,234,567')
  })
})
