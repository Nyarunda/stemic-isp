// A small QR code generator (byte mode, error correction level M, versions 1 to 10: up to 213 bytes).
// Written for the two-step sign-in page so no package is needed. The text never leaves the browser.

// Per version 1..10: [ecc codewords per block, blocks in group 1, data codewords per group 1 block,
// blocks in group 2, data codewords per group 2 block].
const BLOCKS_M: number[][] = [
  [10, 1, 16, 0, 0], [16, 1, 28, 0, 0], [26, 1, 44, 0, 0], [18, 2, 32, 0, 0], [24, 2, 43, 0, 0],
  [16, 4, 27, 0, 0], [18, 4, 31, 0, 0], [22, 2, 38, 2, 39], [22, 3, 36, 2, 37], [26, 4, 43, 1, 44],
]
const ALIGN: number[][] = [[], [6, 18], [6, 22], [6, 26], [6, 30], [6, 34], [6, 22, 38], [6, 24, 42], [6, 26, 46], [6, 28, 50]]

const dataBytes = (v: number): number => {
  const b = BLOCKS_M[v - 1]
  return b[1] * b[2] + b[3] * b[4]
}

// Arithmetic in GF(256) with the QR polynomial 0x11D.
const EXP = new Array<number>(512)
const LOG = new Array<number>(256)
{
  let x = 1
  for (let i = 0; i < 255; i++) {
    EXP[i] = x
    LOG[x] = i
    x <<= 1
    if (x & 0x100) x ^= 0x11d
  }
  for (let i = 255; i < 512; i++) EXP[i] = EXP[i - 255]
}
const mul = (a: number, b: number): number => (a === 0 || b === 0 ? 0 : EXP[LOG[a] + LOG[b]])

function reedSolomon(data: number[], eccLen: number): number[] {
  let gen = [1]
  for (let i = 0; i < eccLen; i++) {
    const next = new Array<number>(gen.length + 1).fill(0)
    for (let j = 0; j < gen.length; j++) {
      next[j] ^= gen[j]
      next[j + 1] ^= mul(gen[j], EXP[i])
    }
    gen = next
  }
  const result = new Array<number>(eccLen).fill(0)
  for (const byte of data) {
    const factor = byte ^ result[0]
    result.shift()
    result.push(0)
    for (let i = 0; i < eccLen; i++) result[i] ^= mul(gen[i + 1], factor)
  }
  return result
}

function encodeData(bytes: number[], version: number): number[] {
  const bits: number[] = []
  const push = (value: number, length: number) => { for (let i = length - 1; i >= 0; i--) bits.push((value >>> i) & 1) }
  push(0b0100, 4)
  push(bytes.length, version >= 10 ? 16 : 8)
  for (const b of bytes) push(b, 8)
  const capacity = dataBytes(version) * 8
  push(0, Math.min(4, capacity - bits.length))
  while (bits.length % 8 !== 0) bits.push(0)
  const out: number[] = []
  for (let i = 0; i < bits.length; i += 8) {
    let byte = 0
    for (let j = 0; j < 8; j++) byte = (byte << 1) | bits[i + j]
    out.push(byte)
  }
  for (let pad = 0xec; out.length < dataBytes(version); pad ^= 0xec ^ 0x11) out.push(pad)
  return out
}

function interleave(data: number[], version: number): number[] {
  const [eccLen, g1, d1, g2, d2] = BLOCKS_M[version - 1]
  const blocks: number[][] = []
  let at = 0
  for (let i = 0; i < g1 + g2; i++) {
    const size = i < g1 ? d1 : d2
    blocks.push(data.slice(at, at + size))
    at += size
  }
  const ecc = blocks.map((b) => reedSolomon(b, eccLen))
  const out: number[] = []
  const longest = Math.max(d1, d2)
  for (let i = 0; i < longest; i++) for (const b of blocks) if (i < b.length) out.push(b[i])
  for (let i = 0; i < eccLen; i++) for (const e of ecc) out.push(e[i])
  return out
}

type Grid = boolean[][]

function build(version: number, codewords: number[]): { modules: Grid; fixed: boolean[][] } {
  const size = 17 + 4 * version
  const modules: Grid = Array.from({ length: size }, () => new Array<boolean>(size).fill(false))
  const fixed: boolean[][] = Array.from({ length: size }, () => new Array<boolean>(size).fill(false))
  const set = (x: number, y: number, dark: boolean) => {
    if (x < 0 || y < 0 || x >= size || y >= size) return
    modules[y][x] = dark
    fixed[y][x] = true
  }
  for (let i = 0; i < size; i++) { set(6, i, i % 2 === 0); set(i, 6, i % 2 === 0) }
  for (const [cx, cy] of [[3, 3], [size - 4, 3], [3, size - 4]]) {
    for (let dy = -4; dy <= 4; dy++) {
      for (let dx = -4; dx <= 4; dx++) {
        const d = Math.max(Math.abs(dx), Math.abs(dy))
        set(cx + dx, cy + dy, d !== 2 && d !== 4)
      }
    }
  }
  const centers = ALIGN[version - 1]
  const last = centers.length - 1
  centers.forEach((cy, i) => centers.forEach((cx, j) => {
    if ((i === 0 && j === 0) || (i === 0 && j === last) || (i === last && j === 0)) return
    for (let dy = -2; dy <= 2; dy++) for (let dx = -2; dx <= 2; dx++) set(cx + dx, cy + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1)
  }))
  // Reserve the format areas now; they are filled once the mask is known.
  // Only mark them: the timing modules that cross these areas keep their colour.
  const reserve = (x: number, y: number) => { if (x >= 0 && y >= 0 && x < size && y < size) fixed[y][x] = true }
  for (let i = 0; i < 9; i++) { reserve(8, i); reserve(i, 8) }
  for (let i = 0; i < 8; i++) { reserve(size - 1 - i, 8); reserve(8, size - 1 - i) }
  if (version >= 7) {
    let rem = version
    for (let i = 0; i < 12; i++) rem = (rem << 1) ^ ((rem >>> 11) * 0x1f25)
    const bits = (version << 12) | rem
    for (let i = 0; i < 18; i++) {
      const dark = ((bits >>> i) & 1) === 1
      const a = size - 11 + (i % 3)
      const b = Math.floor(i / 3)
      set(a, b, dark)
      set(b, a, dark)
    }
  }
  // Data, zigzag from the bottom right, skipping the timing column.
  let i = 0
  for (let right = size - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5
    for (let vert = 0; vert < size; vert++) {
      for (let j = 0; j < 2; j++) {
        const x = right - j
        const y = ((right + 1) & 2) === 0 ? size - 1 - vert : vert
        if (!fixed[y][x] && i < codewords.length * 8) {
          modules[y][x] = ((codewords[i >>> 3] >>> (7 - (i & 7))) & 1) === 1
          i++
        }
      }
    }
  }
  return { modules, fixed }
}

const MASKS: ((x: number, y: number) => boolean)[] = [
  (x, y) => (x + y) % 2 === 0,
  (_x, y) => y % 2 === 0,
  (x) => x % 3 === 0,
  (x, y) => (x + y) % 3 === 0,
  (x, y) => (Math.floor(x / 3) + Math.floor(y / 2)) % 2 === 0,
  (x, y) => ((x * y) % 2) + ((x * y) % 3) === 0,
  (x, y) => (((x * y) % 2) + ((x * y) % 3)) % 2 === 0,
  (x, y) => (((x + y) % 2) + ((x * y) % 3)) % 2 === 0,
]

function withMask(base: Grid, fixed: boolean[][], mask: number): Grid {
  const size = base.length
  const grid = base.map((row) => row.slice())
  for (let y = 0; y < size; y++) for (let x = 0; x < size; x++) if (!fixed[y][x] && MASKS[mask](x, y)) grid[y][x] = !grid[y][x]
  // Format bits: error correction level M (00) and the mask, protected by a BCH code.
  const data = mask
  let rem = data
  for (let i = 0; i < 10; i++) rem = (rem << 1) ^ ((rem >>> 9) * 0x537)
  const bits = ((data << 10) | rem) ^ 0x5412
  const bit = (n: number) => ((bits >>> n) & 1) === 1
  for (let i = 0; i <= 5; i++) grid[i][8] = bit(i)
  grid[7][8] = bit(6)
  grid[8][8] = bit(7)
  grid[8][7] = bit(8)
  for (let i = 9; i < 15; i++) grid[8][14 - i] = bit(i)
  for (let i = 0; i < 8; i++) grid[8][size - 1 - i] = bit(i)
  for (let i = 8; i < 15; i++) grid[size - 15 + i][8] = bit(i)
  grid[size - 8][8] = true
  return grid
}

function penalty(grid: Grid): number {
  const size = grid.length
  let score = 0
  const line = (get: (i: number) => boolean) => {
    let run = 1
    for (let i = 1; i < size; i++) {
      if (get(i) === get(i - 1)) {
        run++
        if (run === 5) score += 3
        else if (run > 5) score += 1
      } else run = 1
    }
    const s = Array.from({ length: size }, (_, i) => (get(i) ? '1' : '0')).join('')
    for (const p of ['10111010000', '00001011101']) {
      let at = s.indexOf(p)
      while (at !== -1) { score += 40; at = s.indexOf(p, at + 1) }
    }
  }
  for (let y = 0; y < size; y++) line((x) => grid[y][x])
  for (let x = 0; x < size; x++) line((y) => grid[y][x])
  for (let y = 0; y < size - 1; y++) for (let x = 0; x < size - 1; x++) {
    const c = grid[y][x]
    if (c === grid[y][x + 1] && c === grid[y + 1][x] && c === grid[y + 1][x + 1]) score += 3
  }
  let dark = 0
  for (const row of grid) for (const c of row) if (c) dark++
  score += (Math.ceil(Math.abs(dark * 20 - size * size * 10) / (size * size)) - 1) * 10
  return score
}

/** The QR modules for `text` (true is dark), or null when it is too long for this generator. */
export function qrMatrix(text: string): boolean[][] | null {
  const bytes = Array.from(new TextEncoder().encode(text))
  let version = 1
  while (version <= 10 && bytes.length + (version >= 10 ? 3 : 2) > dataBytes(version)) version++
  if (version > 10) return null
  const { modules, fixed } = build(version, interleave(encodeData(bytes, version), version))
  let best: Grid | null = null
  let bestScore = Infinity
  for (let mask = 0; mask < 8; mask++) {
    const candidate = withMask(modules, fixed, mask)
    const score = penalty(candidate)
    if (score < bestScore) { best = candidate; bestScore = score }
  }
  return best
}

/** An SVG path that draws the dark modules, with a four-module quiet zone; use viewBox `0 0 size size`. */
export function qrPath(grid: boolean[][]): { path: string; size: number } {
  const quiet = 4
  let path = ''
  grid.forEach((row, y) => row.forEach((dark, x) => { if (dark) path += `M${x + quiet} ${y + quiet}h1v1h-1z` }))
  return { path, size: grid.length + quiet * 2 }
}
