export type Values = Record<string, string>
export type Tab = 'Play' | 'Setup' | 'Settings' | 'Runtimes' | 'Console'
export type ProcessKind = 'play' | 'shaders' | 'pipelines' | 'profile'
export type SettingsTab = 'graphics' | 'quality' | 'upscaling' | 'keybinds' | 'game' | 'advanced'
export type SprintMode = 'click' | 'hold' | 'tap' | 'holda'
export type PromptStyle = 'auto' | 'keys' | 'xbox' | 'playstation'
export type AutoCenterMode = 'auto' | 'off' | 'on'
export type LogFilter = 'all' | 'game' | 'shaders' | 'errors'
export type PresetId = 'ember' | 'obsidian' | 'paper' | 'zinc' | 'chalk' | 'ink'
export type BackendPresetId = 'ember' | 'obsidian' | 'paper' | 'zinc' | 'chalk'

export interface Paths {
  gameDir: string
  larpExe: string
  dataDir: string
  cacheDir: string
  bindings: string
  shaderReplace: string
}

export interface LaunchOptions {
  console: string
  resolution: string
  skipIntro: boolean
  closeOnLaunch: boolean
  streamBudget: number | null
  cardBudget: number | null
  ultimateEdition: boolean
  viceCityPack: boolean
  dlssPreset: string
  dlssInt8: string
  rt: string
  giUltraRange: string
  mipBias: string
  prepareMode: string
  texturePolicy: string
  quadPrewarm: string
  subrenderWorkers: number
  lazyPipelines: boolean
  perfOverlay: boolean
  ultrawide: boolean
  allowTearing: boolean
  vsync: boolean
  asyncCompute: boolean
  weatherFix: boolean
  rainFix: boolean
  districtLogos: boolean
  dsTriggers: boolean
  dsTriggerStrength: string
  dsLightbar: string
  dsHaptics: boolean
  dstorageCacheGb: number | null
  cacheMaxGb: number | null
  disableD3dImplicitCache: boolean
  useMfgUnlocker: boolean
  mfgUnlocker: string
}

export interface Theme {
  preset: string
  colors: Values
}

export interface Config {
  paths: Paths
  launch: LaunchOptions
  theme: Theme
}

export interface Definition {
  key: string
  label: string
  description: string
  choices: string[]
  defaultDetail: string | null
  advanced: boolean
  launchOnly: boolean
}

export interface Bootstrap {
  appVersion: string
  updatesEnabled: boolean
  config: Config
  configPath: string
  defaultLaunch: LaunchOptions
  defaultSettings: Values
  definitions: Definition[]
  notice: string | null
}

export interface UpdateInfo {
  currentVersion: string
  latestVersion: string
  updateAvailable: boolean
  releaseName: string
  releaseUrl: string
  notes: string
  assetUrl: string | null
  assetSize: number | null
  checksumsUrl: string | null
  source?: string
}

export interface UpdateProgress {
  stage: string
  message: string
  bytes: number
  total: number | null
}

export interface Hardware {
  gpu: string | null
  vramBytes: number | null
  logicalCores: number
  os: string
}

export interface ProcessStatus {
  kind: ProcessKind
  active: boolean
  message: string
  done: number | null
  total: number | null
  workers: number | null
  workersMax: number | null
  workersNote: string | null
  failed: boolean
}

export interface LogLine {
  source: string
  text: string
}

export interface StoredLogLine extends LogLine {
  category: 'game' | 'shaders'
  timestamp: string
}

export interface Package {
  id: string
  title: string
  detail: string
  folder: string
  status: 'Verified' | 'Installed' | 'Missing'
  missing: string[]
  mismatched: string[]
}

export interface RuntimeProgress {
  id: string
  message: string
  bytes: number
  total: number | null
}

export interface CacheStorageStats {
  shadersBytes: number
  shadersFiles: number
  pipelinesBytes: number
  pipelinesFiles: number
  blobsBytes: number
  blobsFiles: number
  dstorageBytes: number
  dstorageFiles: number
  imagesBytes: number
  imagesFiles: number
  totalBytes: number
  driveFreeBytes: number | null
  d3dsCacheBytes: number
  nvDxcacheBytes: number
}

export interface ClearCacheResult {
  removedFiles: number
  reclaimedBytes: number
  stats: CacheStorageStats
}

export interface PathCheckState {
  state: 'ok' | 'missing' | 'optional' | 'error'
  detail: string
}

export interface ShaderStats {
  phase: 'shaders' | 'pipelines'
  translated: number | null
  total: number | null
  cached: number | null
  pipelines: number | null
  pipelineTotal: number | null
}

export interface LiveTelemetry {
  startedAt: number | null
  fps: number | null
  frameMs: number | null
}

export interface Bindings {
  sensitivity: number
  nativeAim: boolean
  aimSensitivity: number
  invertY: boolean
  menuMouse: boolean
  prompts: PromptStyle
  keyboardDriving: boolean
  vehicleAutoCenter: AutoCenterMode
  nativeActions: boolean
  wheelWeaponSwitch: boolean
  sprintMode: SprintMode
  keys: Record<string, string[]>
}

export interface BindingsPayload {
  path: string
  exists: boolean
  bindings: Bindings
}

export interface SetupCheck {
  id: string
  title: string
  status: 'ok' | 'warn' | 'bad' | 'info'
  detail: string
  fix?: string | null
  admin: boolean
  reboot: boolean
}

export interface SaveSource {
  dataDir: string
  label: string
  slots: number
  newest: number
}
