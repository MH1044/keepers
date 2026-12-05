// Acceptance 10: the one dark theme is defined once, as CSS custom properties in theme.css, so
// no other .tsx or .css file under app/src may hold a colour literal. This file is .ts on purpose:
// it holds the patterns it looks for and must not scan itself.
import { describe, expect, it } from 'vitest'

// Every .tsx and .css file under app/src, as text, keyed by its path relative to this file.
const SOURCES = import.meta.glob('./**/*.{tsx,css}', {
  query: '?raw',
  import: 'default',
  eager: true,
})

const THEME = './theme.css'

// `#` followed by 3 to 8 hex digits, `rgb(`, `rgba(`, `hsl(` and `hsla(`.
const COLOUR_LITERALS = [/#[0-9a-fA-F]{3,8}\b/g, /\brgba?\(/g, /\bhsla?\(/g]

describe('theme', () => {
  it('reads the window sources', () => {
    const files = Object.keys(SOURCES)
    expect(files).toContain(THEME)
    expect(files).toContain('./App.tsx')
    expect(files).toContain('./views/Grid.tsx')
    expect(files.length).toBeGreaterThanOrEqual(8)
  })

  it('has no colour literal outside theme.css', () => {
    const found: string[] = []
    for (const [file, text] of Object.entries(SOURCES)) {
      if (file === THEME) continue
      for (const pattern of COLOUR_LITERALS) {
        for (const match of String(text).matchAll(pattern)) {
          found.push(`${file}: ${match[0]}`)
        }
      }
    }
    expect(found, 'colour literals belong in theme.css as custom properties').toEqual([])
  })
})
