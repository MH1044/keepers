// Grid positions: a Shift selection and the frames a key acts on.

/** Every position from a to b, both included, in ascending order. */
export function range(a: number, b: number): number[] {
  const low = Math.min(a, b)
  const high = Math.max(a, b)
  const positions: number[] = []
  for (let p = low; p <= high; p++) positions.push(p)
  return positions
}

/** The selection when there is one, else the cursor alone. */
export function targets(selection: number[], cursor: number): number[] {
  return selection.length > 0 ? [...selection] : [cursor]
}
