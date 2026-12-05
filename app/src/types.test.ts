// Acceptance 9 (window part): app/src/fixtures/types.json holds one sample object of each result
// type of the specification's "Result types" list, and each sample has exactly the keys TYPE_KEYS
// gives for its type. The host tests check the same samples against the JSON the commands
// return, so together they tie the TypeScript declarations to the Rust results.
import { describe, expect, it } from 'vitest'
import samplesJson from './fixtures/types.json'
import { TYPE_KEYS } from './types'

const SAMPLES = samplesJson as unknown as Record<string, Record<string, unknown>>

// The result types of docs/modules/06-culling-ui.md, "Result types".
const RESULT_TYPES = [
  'ApiError',
  'AppInfo',
  'ModelStatus',
  'ShootOpened',
  'RecentShoot',
  'ShootStatus',
  'FileProblem',
  'CullSummary',
  'FramesPage',
  'FrameRow',
  'FrameDecision',
  'Reason',
  'FrameDetail',
  'Exif',
  'Components',
  'FaceBox',
  'GroupDetail',
  'ChangedFrame',
  'CullSettings',
  'CullUpdate',
  'Settings',
  'JobStarted',
  'ProgressEvent',
  'JobDone',
]

// Objects nested in a sample, and the type each one is a sample of.
const NESTED: [string, (string | number)[], string][] = [
  ['AppInfo', ['models', 0], 'ModelStatus'],
  ['ShootStatus', ['errors', 0], 'FileProblem'],
  ['ShootStatus', ['summary'], 'CullSummary'],
  ['ShootStatus', ['settings'], 'CullSettings'],
  ['FramesPage', ['rows', 0], 'FrameRow'],
  ['FrameRow', ['decision'], 'FrameDecision'],
  ['FrameRow', ['reason'], 'Reason'],
  ['FrameDetail', ['exif'], 'Exif'],
  ['FrameDetail', ['decision'], 'FrameDecision'],
  ['FrameDetail', ['auto', 'reasons', 0], 'Reason'],
  ['FrameDetail', ['components'], 'Components'],
  ['FrameDetail', ['faces', 0], 'FaceBox'],
  ['GroupDetail', ['rows', 0], 'FrameRow'],
  ['ChangedFrame', ['decision'], 'FrameDecision'],
  ['CullUpdate', ['settings'], 'CullSettings'],
  ['CullUpdate', ['summary'], 'CullSummary'],
  ['Settings', ['cull_defaults'], 'CullSettings'],
  ['JobDone', ['error'], 'ApiError'],
]

function sorted(keys: readonly string[]): string[] {
  return [...keys].sort()
}

function at(value: unknown, path: (string | number)[]): unknown {
  return path.reduce<unknown>(
    (v, key) =>
      v !== null && typeof v === 'object'
        ? (v as Record<string | number, unknown>)[key]
        : undefined,
    value,
  )
}

describe('result type samples', () => {
  it('cover exactly the result types of the specification', () => {
    expect(sorted(Object.keys(SAMPLES))).toEqual(sorted(RESULT_TYPES))
  })

  it('cover exactly the types of TYPE_KEYS, and TYPE_KEYS every sample', () => {
    expect(sorted(Object.keys(TYPE_KEYS))).toEqual(sorted(Object.keys(SAMPLES)))
  })

  for (const name of RESULT_TYPES) {
    it(`${name}: the sample has exactly the keys of TYPE_KEYS`, () => {
      expect(TYPE_KEYS[name], `TYPE_KEYS has ${name}`).toBeDefined()
      expect(SAMPLES[name], `types.json has ${name}`).toBeDefined()
      expect(sorted(Object.keys(SAMPLES[name]))).toEqual(sorted(TYPE_KEYS[name]))
    })
  }

  for (const [outer, path, inner] of NESTED) {
    it(`${outer}.${path.join('.')} is a sample of ${inner}`, () => {
      const nested = at(SAMPLES[outer], path)
      expect(nested !== null && typeof nested === 'object').toBe(true)
      expect(sorted(Object.keys(nested as object))).toEqual(sorted(TYPE_KEYS[inner]))
    })
  }
})
