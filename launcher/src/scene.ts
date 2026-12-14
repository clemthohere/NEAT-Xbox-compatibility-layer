/* ============================================================================
 * Backdrop scenes: the launcher's key art, drawn in code (no image files, no
 * third-party art). Every colour comes from the theme tokens, so each palette,
 * light ones included, gets its own version.
 *
 *   contours  slow topographic lines (the default)
 *   pines     a conifer forest at night: five ridges of trees, mist, a moon,
 *             fireflies; the ridges shift a little with the pointer
 *   off       the plain page colour
 *
 * Motion stops while the game runs, while the window is hidden and when the
 * system asks for reduced motion, so the launcher costs nothing next to the
 * game.
 * ============================================================================ */

export type SceneId = 'pines' | 'contours' | 'off'

export const SCENES: { id: SceneId; label: string }[] = [
  { id: 'contours', label: 'Contours' },
  { id: 'pines', label: 'Pines' },
  { id: 'off', label: 'Off' },
]

const SCENE_KEY = 'get27.scene'
const W = 1600
const H = 1000

let host: HTMLElement | null = null
let current: SceneId = 'contours'
let pointerFrame = 0

/** Seeded random numbers, so the forest is the same on every start. */
function rng(seed: number): () => number {
  let s = seed >>> 0
  return () => {
    s = (s + 0x6d2b79f5) >>> 0
    let t = s
    t = Math.imul(t ^ (t >>> 15), t | 1)
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61)
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
}

const f1 = (n: number): string => n.toFixed(1)

/** One conifer: a zig-zag outline of tiers narrowing to the tip. */
function pine(x: number, base: number, h: number, w: number, r: () => number): string {
  const tiers = 5 + Math.floor(r() * 3)
  const left: string[] = []
  const right: string[] = []
  const trunk = Math.max(1.2, w * 0.08)
  left.push(`${f1(x - trunk)},${f1(base + 4)}`)
  for (let i = 0; i < tiers; i++) {
    const t = i / tiers
    const y = base - h * 0.08 - h * 0.86 * t
    const outer = w * (1 - t) * (0.86 + r() * 0.28)
    const inner = outer * 0.42
    const step = (h * 0.86) / tiers
    left.push(`${f1(x - outer)},${f1(y)}`, `${f1(x - inner)},${f1(y - step * 0.42)}`)
    right.unshift(`${f1(x + inner)},${f1(y - step * 0.42)}`, `${f1(x + outer * (0.9 + r() * 0.2))},${f1(y)}`)
  }
  return `M${left.join('L')}L${f1(x)},${f1(base - h)}L${right.join('L')}L${f1(x + trunk)},${f1(base + 4)}Z`
}

interface Ridge {
  base: number
  wave: number
  count: number
  hMin: number
  hMax: number
  /** Leave the middle open so the moon and the title have air. */
  clearing: number
}

function ridgePath(ridge: Ridge, seed: number): string {
  const r = rng(seed)
  const phase = r() * Math.PI * 2
  const ground = (x: number): number =>
    ridge.base + Math.sin(x / 260 + phase) * ridge.wave + Math.sin(x / 97 + phase * 2) * ridge.wave * 0.35
  let d = `M0,${H}`
  for (let x = 0; x <= W; x += 40) d += `L${x},${f1(ground(x))}`
  d += `L${W},${H}Z`
  for (let i = 0; i < ridge.count; i++) {
    const x = (i + r() * 0.9) * (W / ridge.count)
    const mid = Math.abs(x - W * 0.46) / (W * 0.5)
    const scale = ridge.clearing > 0 ? Math.min(1, 1 - ridge.clearing + mid * 1.25) : 1
    if (scale <= 0.12) continue
    const h = (ridge.hMin + r() * (ridge.hMax - ridge.hMin)) * scale
    d += pine(x, ground(x), h, h * (0.2 + r() * 0.07), r)
  }
  return d
}

const RIDGES: Ridge[] = [
  { base: 610, wave: 22, count: 150, hMin: 26, hMax: 62, clearing: 0 },
  { base: 660, wave: 26, count: 104, hMin: 46, hMax: 104, clearing: 0 },
  { base: 730, wave: 30, count: 64, hMin: 90, hMax: 180, clearing: 0.2 },
  { base: 820, wave: 34, count: 30, hMin: 170, hMax: 320, clearing: 0.55 },
  { base: 930, wave: 26, count: 12, hMin: 360, hMax: 640, clearing: 0.95 },
]

let pinesCache = ''

function pinesSvg(): string {
  if (pinesCache) return pinesCache
  const r = rng(27)
  const stars = Array.from({ length: 90 }, (_, i) => {
    const x = r() * W
    const y = r() * 520
    const size = r() < 0.12 ? 1.6 : 0.6 + r() * 0.7
    const twinkle = i % 7 === 0 ? ' class="twinkle" style="animation-delay:-' + f1(r() * 6) + 's"' : ''
    return `<circle cx="${f1(x)}" cy="${f1(y)}" r="${f1(size)}" opacity="${(0.25 + r() * 0.6).toFixed(2)}"${twinkle}/>`
  }).join('')
  const ridges = RIDGES.map(
    (ridge, i) => `
      <g class="ridge ridge-${i}" style="--depth:${i}">
        <path d="${ridgePath(ridge, 101 + i * 37)}"/>
      </g>
      ${i < RIDGES.length - 1 ? `<rect class="mist mist-${i}" x="-200" y="${ridge.base - 70}" width="${W + 400}" height="190" fill="url(#scene-mist)"/>` : ''}`,
  ).join('')
  const flies = Array.from({ length: 22 }, () => {
    const x = 60 + r() * (W - 120)
    const y = 700 + r() * 250
    return `<circle class="firefly" cx="${f1(x)}" cy="${f1(y)}" r="${f1(1.6 + r() * 1.8)}" style="animation-delay:-${f1(r() * 9)}s;animation-duration:${f1(6 + r() * 6)}s"/>`
  }).join('')

  pinesCache = `
    <svg class="scene-svg" viewBox="0 0 ${W} ${H}" preserveAspectRatio="xMidYMax slice" aria-hidden="true">
      <defs>
        <linearGradient id="scene-sky" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" class="sky-top"/>
          <stop offset="0.55" class="sky-mid"/>
          <stop offset="0.72" class="sky-low"/>
        </linearGradient>
        <radialGradient id="scene-glow" cx="0.5" cy="0.5" r="0.5">
          <stop offset="0" class="glow-in"/>
          <stop offset="1" class="glow-out"/>
        </radialGradient>
        <radialGradient id="scene-moon" cx="0.42" cy="0.38" r="0.62">
          <stop offset="0" class="moon-in"/>
          <stop offset="1" class="moon-out"/>
        </radialGradient>
        <linearGradient id="scene-aurora" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" class="aurora-edge"/>
          <stop offset="0.55" class="aurora-core"/>
          <stop offset="1" class="aurora-edge"/>
        </linearGradient>
        <filter id="scene-soft" x="-20%" y="-40%" width="140%" height="180%">
          <feGaussianBlur stdDeviation="22"/>
        </filter>
        <linearGradient id="scene-mist" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" class="mist-edge"/>
          <stop offset="0.5" class="mist-core"/>
          <stop offset="1" class="mist-edge"/>
        </linearGradient>
      </defs>
      <rect width="${W}" height="${H}" fill="url(#scene-sky)"/>
      <g class="stars">${stars}</g>
      <g class="aurora" filter="url(#scene-soft)">
        <path d="M-80,250 C220,120 420,330 700,190 S1180,40 1420,170 L1440,330 C1180,210 960,380 700,330 S240,300 -60,420 Z" fill="url(#scene-aurora)"/>
        <path class="aurora-2" d="M300,120 C520,40 760,170 980,90 S1350,10 1700,120 L1700,220 C1380,130 1120,250 940,200 S540,150 300,230 Z" fill="url(#scene-aurora)"/>
      </g>
      <g class="moon-group">
        <circle cx="760" cy="330" r="340" fill="url(#scene-glow)"/>
        <circle cx="760" cy="330" r="150" fill="url(#scene-glow)"/>
        <circle cx="760" cy="330" r="58" fill="url(#scene-moon)"/>
      </g>
      ${ridges}
      <g class="fireflies">${flies}</g>
    </svg>`
  return pinesCache
}

let contoursCache = ''

function contoursSvg(): string {
  if (contoursCache) return contoursCache
  const r = rng(2027)
  const centers = [
    { x: 1180, y: 300, rings: 22 },
    { x: 260, y: 880, rings: 18 },
    { x: 1500, y: 980, rings: 12 },
  ]
  const paths = centers
    .map((c, ci) => {
      const waves = Array.from({ length: 4 }, (_, k) => ({ k: k + 2, a: 0.04 + r() * 0.07, p: r() * Math.PI * 2 }))
      const rings = Array.from({ length: c.rings }, (_, i) => {
        const base = 30 + i * 34
        let d = ''
        for (let s = 0; s <= 96; s++) {
          const t = (s / 96) * Math.PI * 2
          let rad = base
          for (const w of waves) rad += base * w.a * Math.sin(w.k * t + w.p + i * 0.09)
          d += `${s === 0 ? 'M' : 'L'}${f1(c.x + Math.cos(t) * rad)},${f1(c.y + Math.sin(t) * rad * 0.82)}`
        }
        return `<path d="${d}Z" class="${i % 5 === 4 ? 'major' : ''}"/>`
      }).join('')
      return `<g class="contour-set contour-${ci}">${rings}</g>`
    })
    .join('')
  contoursCache = `
    <svg class="scene-svg" viewBox="0 0 ${W} ${H}" preserveAspectRatio="xMidYMid slice" aria-hidden="true">
      <defs>
        <radialGradient id="scene-glow" cx="0.5" cy="0.5" r="0.5">
          <stop offset="0" class="glow-in"/>
          <stop offset="1" class="glow-out"/>
        </radialGradient>
      </defs>
      <circle cx="1180" cy="300" r="520" fill="url(#scene-glow)"/>
      <g class="contours">${paths}</g>
    </svg>`
  return contoursCache
}

export function readScene(): SceneId {
  try {
    const value = localStorage.getItem(SCENE_KEY)
    return SCENES.some(s => s.id === value) ? (value as SceneId) : 'contours'
  } catch {
    return 'contours'
  }
}

export function setScene(id: SceneId): void {
  try {
    localStorage.setItem(SCENE_KEY, id)
  } catch {
    // storage unavailable: the choice lasts for this session only
  }
  current = id
  draw()
}

function draw(): void {
  if (!host) return
  host.dataset.scene = current
  host.innerHTML = current === 'pines' ? pinesSvg() : current === 'contours' ? contoursSvg() : ''
}

/** Moves the ridges a few pixels with the pointer, at most once a frame. */
function onPointer(event: PointerEvent): void {
  if (!host || pointerFrame || host.classList.contains('is-still')) return
  const x = event.clientX / window.innerWidth - 0.5
  const y = event.clientY / window.innerHeight - 0.5
  pointerFrame = requestAnimationFrame(() => {
    pointerFrame = 0
    host?.style.setProperty('--px', x.toFixed(3))
    host?.style.setProperty('--py', y.toFixed(3))
  })
}

export function mountScene(target: HTMLElement): void {
  host = target
  current = readScene()
  draw()
  window.addEventListener('pointermove', onPointer, { passive: true })
  document.addEventListener('visibilitychange', () => host?.classList.toggle('is-hidden', document.hidden))
}

/** Stops every animation (the game is running, or the scene sits behind a page). */
export function setSceneStill(still: boolean): void {
  host?.classList.toggle('is-still', still)
}
