import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { FrameDetail } from '../types'
import { Loupe } from './Loupe'
import { StatusBar } from './StatusBar'

const api = vi.hoisted(() => ({
  frameDetail: vi.fn(),
  imageUrl: vi.fn(
    (kind: string, shoot: string, frame: string) => `test://${kind}/${shoot}/${frame}`,
  ),
}))

vi.mock('../api', () => api)

const SHOOT = 'c88d5fcfffcfe2db1c417d29b322542d'
const FRAME = '902d29d026115894c09245d116d771ca'

const DETAIL: FrameDetail = {
  index: 3,
  frame_id: FRAME,
  path: 'IMG_0004.JPG',
  exif: {
    make: null,
    model: null,
    lens: null,
    capture_time: null,
    focal_mm: 85,
    shutter_s: 0.004,
    aperture: 2.8,
    iso: 800,
  },
  orientation: 6,
  preview_width: 1024,
  preview_height: 1536,
  decision: { flag: 'none', stars: 0, label: null, source: 'auto' },
  auto: { flag: 'none', reasons: [{ code: 'below_keep_target', text: 'below the keep target' }] },
  components: null,
  composite: null,
  group: null,
  scene: null,
  faces: [],
}

afterEach(() => {
  cleanup()
  vi.clearAllMocks()
})

describe('Loupe', () => {
  it('says the preview could not be read when its image fails, and keeps the thumbnail', async () => {
    api.frameDetail.mockResolvedValue(DETAIL)
    const { container } = render(
      <Loupe
        shootId={SHOOT}
        item={{ index: 3, frameId: FRAME, label: null, group: null, faces: 0 }}
        decision={null}
        zoom="fit"
        face={null}
        revision={0}
        onKey={() => {}}
      />,
    )
    expect(api.frameDetail).toHaveBeenCalledWith(SHOOT, 3)
    const preview = await waitFor(() => {
      const img = container.querySelector('img.frame-preview')
      expect(img).not.toBeNull()
      return img as HTMLImageElement
    })
    expect(preview.getAttribute('src')).toBe(`test://preview/${SHOOT}/${FRAME}`)
    expect(screen.queryByText('The preview of this frame could not be read.')).toBeNull()

    fireEvent.error(preview)

    expect(await screen.findByText('The preview of this frame could not be read.')).toBeDefined()
    expect(container.querySelector('img.frame-preview')).toBeNull()
    const thumb = container.querySelector('img.frame-thumb')
    expect(thumb?.getAttribute('src')).toBe(`test://thumb/${SHOOT}/${FRAME}`)
    // The rest of the loupe still shows what the core returned.
    expect(screen.getByText('1/250 s · f/2.8 · ISO 800 · 85 mm')).toBeDefined()
    expect(screen.getByText('below the keep target')).toBeDefined()
  })
})

describe('StatusBar problems', () => {
  function bar(problems: number) {
    return render(
      <StatusBar
        page={{ frames: 40, picks: 0, rejects: 0 }}
        job={null}
        problems={problems}
        onCancel={() => {}}
        onShowProblems={() => {}}
      />,
    )
  }

  it('reads "1 file could not be read" for one file', () => {
    bar(1)
    expect(screen.getByRole('button', { name: '1 file could not be read' })).toBeDefined()
  })

  it('reads "3 files could not be read" for three, and opens the list', () => {
    const onShowProblems = vi.fn()
    render(
      <StatusBar
        page={{ frames: 40, picks: 0, rejects: 0 }}
        job={null}
        problems={3}
        onCancel={() => {}}
        onShowProblems={onShowProblems}
      />,
    )
    fireEvent.click(screen.getByRole('button', { name: '3 files could not be read' }))
    expect(onShowProblems).toHaveBeenCalledTimes(1)
  })

  it('says nothing about files when every file was read', () => {
    bar(0)
    expect(screen.queryByText(/could not be read/)).toBeNull()
  })
})
