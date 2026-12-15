/* ============================================================================
 * Backdrop scenes: NEAT's procedural optical key art, drawn in code (no image
 * files, no third-party art). Every colour comes from the 14 theme tokens, so
 * light and dark palettes alike get a native version.
 *
 *   rays       optical ray fan refracting across a glass arc into a clean
 *              focal convergence (the default)
 *   wavefront  sparse stochastic samples on the left resolving across a
 *              diagonal wavefront into noise-free optical contours
 *   off        the plain page colour
 *
 * Motion stops while the game runs, while the window is hidden, and when the
 * system asks for reduced motion, so the launcher costs nothing next to play.
 * ============================================================================ */

export type SceneId = 'rays' | 'wavefront' | 'off'

export const SCENES: { id: SceneId; label: string }[] = [
  { id: 'rays', label: 'Rays' },
  { id: 'wavefront', label: 'Wavefront' },
  { id: 'off', label: 'Off' },
]

const SCENE_KEY = 'neat.scene'
const LEGACY_SCENE_KEY = 'get27.scene'
const W = 1600
const H = 1000

let host: HTMLElement | null = null
let current: SceneId = 'rays'
let pointerFrame = 0

/** Seeded PRNG so procedural geometry stays identical on every launch. */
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

let raysCache = ''

function raysSvg(): string {
  if (raysCache) return raysCache

  // Incident raw rays from an off-canvas sun/emitter at upper right toward a
  // curved optical lens element, refracting cleanly into a calm focal point.
  const srcX = 1660
  const srcY = -80
  const focusX = 1140
  const focusY = 365
  const lensCx = 1360
  const lensCy = 260
  const lensR = 390

  const incident: string[] = []
  const refracted: string[] = []
  const causticArcs: string[] = []

  const rayCount = 22
  for (let i = 0; i < rayCount; i++) {
    const t = i / (rayCount - 1)
    // Sample points along the curved lens interface (upper-right arc).
    const angle = 2.08 + t * 1.18
    const hitX = lensCx + Math.cos(angle) * lensR
    const hitY = lensCy + Math.sin(angle) * lensR
    const isMajor = i % 4 === 2
    const cls = isMajor ? 'ray-line is-major' : 'ray-line'

    // Incoming raw trace segment (emitter -> lens element)
    const inDx = hitX - srcX
    const inDy = hitY - srcY
    const startX = srcX + inDx * 0.12
    const startY = srcY + inDy * 0.12
    incident.push(`<line x1="${f1(startX)}" y1="${f1(startY)}" x2="${f1(hitX)}" y2="${f1(hitY)}" class="${cls}"/>`)

    // Refracted reconstructed ray passing through focus and extending softly
    const outDx = focusX - hitX
    const outDy = focusY - hitY
    const endX = hitX + outDx * 3.1
    const endY = hitY + outDy * 3.1
    refracted.push(
      `<line x1="${f1(hitX)}" y1="${f1(hitY)}" x2="${f1(endX)}" y2="${f1(endY)}" class="${isMajor ? 'ray-refracted is-major' : 'ray-refracted'}"/>`,
    )
  }

  // Concentric calibration rings centered on the focal point
  const ringRadii = [44, 110, 200, 320, 470, 650]
  for (let i = 0; i < ringRadii.length; i++) {
    const rad = ringRadii[i]
    causticArcs.push(
      `<circle cx="${focusX}" cy="${focusY}" r="${rad}" class="${i === 1 || i === 3 ? 'optic-ring is-major' : 'optic-ring'}"/>`,
    )
  }

  // Subtle calibration tick marks along the refractive lens arc
  const ticks: string[] = []
  for (let i = 0; i <= 36; i++) {
    const t = i / 36
    const a = 1.92 + t * 1.48
    const inner = lensR - (i % 6 === 0 ? 12 : 5)
    const outer = lensR + 4
    const x1 = lensCx + Math.cos(a) * inner
    const y1 = lensCy + Math.sin(a) * inner
    const x2 = lensCx + Math.cos(a) * outer
    const y2 = lensCy + Math.sin(a) * outer
    ticks.push(`<line x1="${f1(x1)}" y1="${f1(y1)}" x2="${f1(x2)}" y2="${f1(y2)}" class="${i % 6 === 0 ? 'optic-tick is-major' : 'optic-tick'}"/>`)
  }

  const arcStartA = 1.9
  const arcEndA = 3.42
  const ax1 = lensCx + Math.cos(arcStartA) * lensR
  const ay1 = lensCy + Math.sin(arcStartA) * lensR
  const ax2 = lensCx + Math.cos(arcEndA) * lensR
  const ay2 = lensCy + Math.sin(arcEndA) * lensR

  raysCache = `
    <svg class="scene-svg" viewBox="0 0 ${W} ${H}" preserveAspectRatio="xMidYMid slice" aria-hidden="true">
      <defs>
        <radialGradient id="neat-focal-glow" cx="0.5" cy="0.5" r="0.5">
          <stop offset="0" class="optic-glow-core"/>
          <stop offset="0.45" class="optic-glow-mid"/>
          <stop offset="1" class="optic-glow-edge"/>
        </radialGradient>
        <linearGradient id="neat-beam-fade" x1="1" y1="0" x2="0" y2="1">
          <stop offset="0" class="optic-beam-in"/>
          <stop offset="0.55" class="optic-beam-mid"/>
          <stop offset="1" class="optic-beam-out"/>
        </linearGradient>
      </defs>
      <g class="optic-layer optic-depth-1" style="--depth:1">
        <circle cx="${focusX}" cy="${focusY}" r="520" fill="url(#neat-focal-glow)" class="optic-bloom"/>
        <g class="optic-rings">${causticArcs.join('')}</g>
      </g>
      <g class="optic-layer optic-depth-2" style="--depth:2">
        <g class="optic-incident">${incident.join('')}</g>
        <g class="optic-refracted" stroke="url(#neat-beam-fade)">${refracted.join('')}</g>
      </g>
      <g class="optic-layer optic-depth-3" style="--depth:3">
        <path d="M${f1(ax1)},${f1(ay1)} A${lensR},${lensR} 0 0,1 ${f1(ax2)},${f1(ay2)}" class="optic-lens-arc"/>
        <g class="optic-ticks">${ticks.join('')}</g>
        <circle cx="${focusX}" cy="${focusY}" r="3.5" class="optic-focus-core"/>
        <circle cx="${focusX}" cy="${focusY}" r="12" class="optic-focus-halo"/>
      </g>
    </svg>`
  return raysCache
}

let wavefrontCache = ''

function wavefrontSvg(): string {
  if (wavefrontCache) return wavefrontCache

  const r = rng(2027)
  // Diagonal reconstruction boundary: raw stochastic samples on upper-left,
  // smooth reconstructed optical curves on lower-right.
  const dots: string[] = []
  for (let i = 0; i < 240; i++) {
    const x = r() * W
    const y = r() * H
    // Diagonal split: x * 0.55 + y < 860 is the raw-sample region
    const dist = 880 - (x * 0.52 + y)
    if (dist < -40) continue
    const edgeFade = Math.max(0.08, Math.min(0.65, dist / 420))
    const rad = r() < 0.14 ? 1.7 : 0.9 + r() * 0.6
    dots.push(`<circle cx="${f1(x)}" cy="${f1(y)}" r="${f1(rad)}" opacity="${edgeFade.toFixed(2)}"/>`)
  }

  // Smooth reconstructed curves on the right side
  const curves: string[] = []
  const centers = [
    { x: 1220, y: 310, rings: 18 },
    { x: 1460, y: 840, rings: 12 },
  ]
  centers.forEach((c, ci) => {
    const waves = Array.from({ length: 3 }, (_, k) => ({ k: k + 2, a: 0.03 + r() * 0.05, p: r() * Math.PI * 2 }))
    const rings = Array.from({ length: c.rings }, (_, i) => {
      const base = 36 + i * 36
      let d = ''
      for (let s = 0; s <= 96; s++) {
        const t = (s / 96) * Math.PI * 2
        let rad = base
        for (const w of waves) rad += base * w.a * Math.sin(w.k * t + w.p + i * 0.08)
        d += `${s === 0 ? 'M' : 'L'}${f1(c.x + Math.cos(t) * rad)},${f1(c.y + Math.sin(t) * rad * 0.84)}`
      }
      return `<path d="${d}Z" class="${i % 5 === 4 ? 'major' : ''}"/>`
    }).join('')
    curves.push(`<g class="contour-set contour-${ci}">${rings}</g>`)
  })

  wavefrontCache = `
    <svg class="scene-svg" viewBox="0 0 ${W} ${H}" preserveAspectRatio="xMidYMid slice" aria-hidden="true">
      <defs>
        <radialGradient id="neat-wf-glow" cx="0.5" cy="0.5" r="0.5">
          <stop offset="0" class="optic-glow-core"/>
          <stop offset="1" class="optic-glow-edge"/>
        </radialGradient>
        <clipPath id="neat-wf-clean">
          <polygon points="1600,0 1600,1000 0,1000 0,880 1600,48"/>
        </clipPath>
      </defs>
      <circle cx="1220" cy="310" r="500" fill="url(#neat-wf-glow)" class="optic-bloom"/>
      <g class="wavefront-samples">${dots.join('')}</g>
      <g class="contours" clip-path="url(#neat-wf-clean)">${curves.join('')}</g>
      <line x1="0" y1="880" x2="1600" y2="48" class="wavefront-sweep"/>
    </svg>`
  return wavefrontCache
}

export function readScene(): SceneId {
  try {
    const value = localStorage.getItem(SCENE_KEY)
    if (value && SCENES.some(s => s.id === value)) return value as SceneId
    const legacy = localStorage.getItem(LEGACY_SCENE_KEY)
    if (legacy === 'off') return 'off'
    return 'rays'
  } catch {
    return 'rays'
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
  host.innerHTML = current === 'rays' ? raysSvg() : current === 'wavefront' ? wavefrontSvg() : ''
}

/** Shifts optical layers subtly with the pointer, at most once a frame. */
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
