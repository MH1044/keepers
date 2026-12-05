// The selection helpers of docs/modules/06-culling-ui.md: an inclusive, ascending range of grid
// positions, and the frames a key acts on (the selection, else the cursor).
import { describe, expect, it } from 'vitest'
import { range, targets } from './selection'

describe('range', () => {
  it('is inclusive and ascending', () => {
    expect(range(4, 7)).toEqual([4, 5, 6, 7])
  })

  it('is ascending whichever end comes first', () => {
    expect(range(7, 4)).toEqual([4, 5, 6, 7])
  })

  it('holds one position when both ends are equal', () => {
    expect(range(3, 3)).toEqual([3])
    expect(range(0, 0)).toEqual([0])
  })
})

describe('targets', () => {
  it('is the cursor when nothing is selected', () => {
    expect(targets([], 5)).toEqual([5])
  })

  it('is the selection when there is one, wherever the cursor is', () => {
    expect(targets([2, 3, 4], 9)).toEqual([2, 3, 4])
    expect(targets([6], 1)).toEqual([6])
  })
})
