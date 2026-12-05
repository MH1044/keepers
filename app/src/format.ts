// Display formatting only: numbers the core returned, written the way a photographer reads them.

// At most one decimal, without a trailing ".0": 85 → "85", 2.8 → "2.8".
function short(n: number): string {
  return String(Number(n.toFixed(1)))
}

function formatShutter(seconds: number): string {
  if (seconds > 0 && seconds < 1) {
    const denominator = 1 / seconds
    const whole = Math.round(denominator)
    // 1/250 is stored as 0.004; a speed such as 0.4 s has no whole denominator and stays decimal.
    if (whole >= 1 && Math.abs(denominator - whole) < 0.01 * whole) return `1/${whole} s`
  }
  return `${short(seconds)} s`
}

/** "1/250 s · f/2.8 · ISO 800 · 85 mm"; a missing value is left out with its separator. */
export function formatExif(e: {
  shutter_s: number | null
  aperture: number | null
  iso: number | null
  focal_mm: number | null
}): string {
  const parts: string[] = []
  if (e.shutter_s != null) parts.push(formatShutter(e.shutter_s))
  if (e.aperture != null) parts.push(`f/${short(e.aperture)}`)
  if (e.iso != null) parts.push(`ISO ${Math.round(e.iso)}`)
  if (e.focal_mm != null) parts.push(`${short(e.focal_mm)} mm`)
  return parts.join(' · ')
}

/** 4_100_000 → "4.1 MB". */
export function formatMegabytes(bytes: number): string {
  return (bytes / 1e6).toFixed(1) + ' MB'
}

const COUNT = new Intl.NumberFormat('en-US')

/** 2412 → "2,412". */
export function formatCount(n: number): string {
  return COUNT.format(n)
}
