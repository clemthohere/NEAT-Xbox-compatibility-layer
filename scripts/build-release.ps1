<#
.SYNOPSIS
Builds and packages the portable Windows x64 release (neat.exe, neat-launcher.exe and the native program in native\).
.DESCRIPTION
Both programs are built from the current checkout with a fresh build ID (commit + time) that is
compiled into them (apps/larp/build.rs, launcher/src-tauri/build.rs, HUSTLER_BUILD_ID for native). Before and
after zipping, the script checks that all of them carry that ID, so an executable left over from an
earlier build or another target folder can never be packaged (v0.4.14 shipped a stale
whiskey.exe that way). It also refuses a checkout with uncommitted changes and versions that
disagree between the launcher manifests and CHANGELOG.md.
.PARAMETER TargetDir
Cargo output directory. Defaults to CARGO_TARGET_DIR, then the checkout's target directory.
The launcher is built into <TargetDir>\launcher, the native program into <TargetDir>\native.
.PARAMETER SkipBuild
Packages existing builds. All must carry a build ID of the current commit, from the same run
of this script.
.PARAMETER AllowDirty
Packages a checkout with uncommitted changes to tracked files (test builds only).
.EXAMPLE
.\scripts\build-release.ps1 -TargetDir F:\DevCaches\whiskey-fat
#>
[CmdletBinding()]
param(
    [string]$TargetDir = $env:CARGO_TARGET_DIR,
    [switch]$SkipBuild,
    [switch]$AllowDirty,
    [switch]$Help
)

$ErrorActionPreference = 'Stop'
if ($Help) {
    Get-Help $PSCommandPath -Detailed
    return
}

function Find-Dxc {
    if ($env:DXC) {
        $command = Get-Command -Name $env:DXC -CommandType Application -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if (-not $command) { throw "DXC points to '$env:DXC', which could not be found." }
        return $command.Source
    }

    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    foreach ($root in @($kits, 'C:\VulkanSDK')) {
        $relativeDxc = if ($root -eq $kits) { 'x64\dxc.exe' } else { 'Bin\dxc.exe' }
        $versions = Get-ChildItem -LiteralPath $root -Directory -ErrorAction SilentlyContinue |
            Where-Object Name -Match '^\d+\.\d+(\.\d+){0,2}$' |
            Sort-Object { [version]$_.Name } -Descending
        foreach ($version in $versions) {
            $candidate = Join-Path $version.FullName $relativeDxc
            if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
        }
    }

    $command = Get-Command -Name dxc.exe -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if ($command) { return $command.Source }
    throw 'DXC could not be found. Install the Windows or Vulkan SDK, or set DXC to dxc.exe.'
}

# The build IDs (`WHISKEY-BUILD-ID:<commit12>-<yyyyMMddHHmmss>;`) found in an executable's bytes.
function Get-BuildIds([byte[]]$Bytes) {
    $text = [Text.Encoding]::GetEncoding(28591).GetString($Bytes)
    @([regex]::Matches($text, 'WHISKEY-BUILD-ID:([0-9a-f]{12}-\d{14});') | ForEach-Object { $_.Groups[1].Value } |
        Select-Object -Unique)
}

# Throws unless the executable carries exactly the expected build ID.
function Assert-BuildId([string]$Name, [byte[]]$Bytes, [string]$Expected) {
    $ids = @(Get-BuildIds $Bytes)
    if ($ids.Count -ne 1 -or $ids[0] -ne $Expected) {
        $found = if ($ids.Count) { $ids -join ', ' } else { 'none (a build made outside this script)' }
        throw "$Name has build ID $found, expected $Expected. Refusing to package a stale or foreign build."
    }
}

# The native program has no marker before its ID: it says it in its log. A library made outside this script says "dev".
function Assert-NativeBuildId([string]$Name, [byte[]]$Bytes, [string]$Expected) {
    if (-not [Text.Encoding]::GetEncoding(28591).GetString($Bytes).Contains($Expected)) {
        throw "$Name does not carry build ID $Expected. Refusing to package a stale or foreign build."
    }
}

# Runs a native command in a folder with extra environment variables, restoring them after.
function Invoke-Build([string]$Dir, [hashtable]$Env, [scriptblock]$Command) {
    $previous = @{}
    foreach ($name in $Env.Keys) {
        $previous[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
        [Environment]::SetEnvironmentVariable($name, $Env[$name], 'Process')
    }
    Push-Location -LiteralPath $Dir
    # cargo and pnpm report progress on stderr; with output redirected, Windows PowerShell
    # turns each line into an error record, so failure is judged by the exit code alone.
    $ErrorActionPreference = 'Continue'
    try {
        & $Command
        if ($LASTEXITCODE -ne 0) { throw "Build step in '$Dir' failed with exit code $LASTEXITCODE." }
    } finally {
        Pop-Location
        foreach ($name in $previous.Keys) {
            # PowerShell 7 can cast a missing value to an empty string. Cargo
            # rejects empty numeric profile settings when building the launcher.
            if ($null -eq $previous[$name]) {
                Remove-Item -LiteralPath "Env:$name" -ErrorAction SilentlyContinue
            } else {
                [Environment]::SetEnvironmentVariable($name, $previous[$name], 'Process')
            }
        }
    }
}

$repo = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..')).FullName
if (-not $TargetDir) { $TargetDir = Join-Path $repo 'target' }
$TargetDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($TargetDir)
$launcherTargetDir = Join-Path $TargetDir 'launcher'
$nativeTargetDir = Join-Path $TargetDir 'native'
$targetTriple = 'x86_64-pc-windows-msvc'
$launcherDir = Join-Path $repo 'launcher'

# The commit being released, and a clean checkout so the build matches it.
$commit = (& git -C $repo rev-parse HEAD).Trim()
if ($LASTEXITCODE -ne 0 -or $commit -notmatch '^[0-9a-f]{40}$') { throw 'Could not read the checkout commit.' }
$dirty = & git -C $repo status --porcelain --untracked-files=no
if ($dirty -and -not $AllowDirty) {
    throw "The checkout has uncommitted changes:`n$($dirty -join "`n")`nCommit them or pass -AllowDirty."
}

# One version everywhere: the launcher reads its own to offer updates.
$version = ([regex]::Match((Get-Content -Raw (Join-Path $launcherDir 'src-tauri\Cargo.toml')),
    '(?m)^version\s*=\s*"([^"]+)"')).Groups[1].Value
$versions = [ordered]@{
    'launcher/src-tauri/Cargo.toml' = $version
    'launcher/src-tauri/tauri.conf.json' = (Get-Content -Raw (Join-Path $launcherDir 'src-tauri\tauri.conf.json') | ConvertFrom-Json).version
    'launcher/package.json' = (Get-Content -Raw (Join-Path $launcherDir 'package.json') | ConvertFrom-Json).version
    'CHANGELOG.md' = ([regex]::Match((Get-Content -Raw (Join-Path $repo 'CHANGELOG.md')), '(?m)^## (\d+\.\d+\.\d+)')).Groups[1].Value
}
if (-not $version -or @($versions.Values | Select-Object -Unique).Count -ne 1) {
    throw "Versions disagree: $(($versions.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join ', ')."
}

$exe = Join-Path $TargetDir "$targetTriple\release\neat.exe"
$launcherExe = Join-Path $launcherTargetDir 'release\neat-launcher.exe'
$nativeDir = Join-Path $repo 'native'
$nativeOutput = Join-Path $nativeTargetDir "$targetTriple\release"
$nativePrograms = @('hustler.exe', 'hustler_game.dll', 'pack-builder.exe')

if ($SkipBuild) {
    foreach ($path in @($exe, $launcherExe) + @($nativePrograms | ForEach-Object { Join-Path $nativeOutput $_ })) {
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
            throw "Release executable missing at '$path'. Run the script without -SkipBuild first."
        }
    }
    $ids = @(Get-BuildIds ([IO.File]::ReadAllBytes($exe)))
    if ($ids.Count -ne 1 -or -not $ids[0].StartsWith($commit.Substring(0, 12) + '-')) {
        throw "'$exe' was not built by this script from commit $($commit.Substring(0, 12)). Run without -SkipBuild."
    }
    $buildId = $ids[0]
} else {
    $buildId = $commit.Substring(0, 12) + '-' + (Get-Date).ToUniversalTime().ToString('yyyyMMddHHmmss')
    $dxc = Find-Dxc
    & $dxc -help | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "DXC failed to start at '$dxc'." }

    # pnpm builds the launcher's web UI: check for it (or corepack/npx) before the long fat-LTO
    # build rather than failing after it (#128).
    $pnpm = @(if (Get-Command pnpm -ErrorAction SilentlyContinue) {
        'pnpm'
    } elseif (Get-Command corepack -ErrorAction SilentlyContinue) {
        'corepack', 'pnpm'
    } elseif (Get-Command npx -ErrorAction SilentlyContinue) {
        'npx', '--yes', 'pnpm'
    } else {
        throw "pnpm not found on PATH, and neither corepack nor npx is available. Install pnpm or Node.js before building a release."
    })
    $pnpmArgs = @($pnpm | Select-Object -Skip 1)
    # (judged by the exit code alone, as Invoke-Build does: corepack's pnpm writes a download
    # notice to stderr on first use)
    $preference = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $pnpm[0] @pnpmArgs --version | Out-Null
    } finally {
        $ErrorActionPreference = $preference
    }
    if ($LASTEXITCODE -ne 0) { throw "pnpm failed to start ('$($pnpm -join ' ') --version')." }

    # Keep developer profile paths out of panic locations in both release programs.
    # Cargo's encoded list preserves paths containing spaces.
    $stripHome = "--remap-path-prefix=$HOME=build"
    $appFlags = @('-C','target-cpu=x86-64-v3',$stripHome) -join [char]31

    # neat.exe: fat LTO and one codegen unit, as the published builds are.
    Invoke-Build $repo @{
        DXC = $dxc
        RUSTFLAGS = $null
        CARGO_ENCODED_RUSTFLAGS = $appFlags
        CARGO_PROFILE_RELEASE_DEBUG = '0'
        CARGO_TARGET_DIR = $TargetDir
        CARGO_PROFILE_RELEASE_LTO = 'fat'
        CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '1'
        WHISKEY_BUILD_ID = $buildId
    } { cargo build --release --locked -p larp --target $targetTriple }

    # The native program and what prepares it on the player's PC. (Its hand-written shaders are compiled here: no player needs a compiler.)
    Invoke-Build $nativeDir @{
        DXC = $dxc
        RUSTFLAGS = $null
        CARGO_ENCODED_RUSTFLAGS = $appFlags
        CARGO_PROFILE_RELEASE_DEBUG = '0'
        CARGO_TARGET_DIR = $nativeTargetDir
        CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '1'
        HUSTLER_BUILD_ID = $buildId
    } { cargo build --release --locked -p hustler-game -p pack-builder --target $targetTriple }
    Invoke-Build $nativeDir @{ DXC = $dxc; LARP_SHADER_REPLACE = $null } {
        & (Join-Path $nativeOutput 'pack-builder.exe') --compile-replacements
    }

    # Only use this fork's origin. A local checkout without a feed stays offline.
    $updateRepo = $env:WHISKEY_UPDATE_REPO
    if (-not $updateRepo) { $updateRepo = $env:GITHUB_REPOSITORY }
    if (-not $updateRepo -and ((& git -C $repo remote) -contains 'origin')) {
        $origin = & git -C $repo remote get-url origin
        if ($origin -match '^(?:https://github\.com/|git@github\.com:|ssh://git@github\.com/)([\w.-]+/[\w.-]+?)(?:\.git)?/?$') {
            $updateRepo = $Matches[1]
        }
    }
    if (-not $updateRepo) { $updateRepo = "clemthohere/NEAT-Xbox-compatibility-layer" }
    Write-Host "NEAT release feed is $updateRepo"

    # neat-launcher.exe: the web UI, then the Tauri program that embeds it.
    Invoke-Build $launcherDir @{} { & $pnpm[0] @pnpmArgs install --frozen-lockfile }
    Invoke-Build $launcherDir @{} { & $pnpm[0] @pnpmArgs build }
    Invoke-Build (Join-Path $launcherDir 'src-tauri') @{
        RUSTFLAGS = $null
        CARGO_ENCODED_RUSTFLAGS = $stripHome
        CARGO_PROFILE_RELEASE_DEBUG = '0'
        CARGO_TARGET_DIR = $launcherTargetDir
        WHISKEY_UPDATE_REPO = $updateRepo
        WHISKEY_BUILD_ID = $buildId
    } { cargo build --release --locked }
}

Assert-BuildId 'neat.exe' ([IO.File]::ReadAllBytes($exe)) $buildId
Assert-BuildId 'neat-launcher.exe' ([IO.File]::ReadAllBytes($launcherExe)) $buildId
Assert-NativeBuildId 'hustler_game.dll' ([IO.File]::ReadAllBytes((Join-Path $nativeOutput 'hustler_game.dll'))) $buildId

# build.rs writes shader output below the checkout, independent of CARGO_TARGET_DIR.
$shaderSource = Join-Path $repo 'shaders\replace'
$shaderOutput = Join-Path $repo 'target\shader-replace'
$latestInclude = Get-ChildItem -LiteralPath (Join-Path $repo 'shaders') -File -Recurse |
    Where-Object Extension -In '.hlsli', '.h' |
    Sort-Object LastWriteTimeUtc -Descending |
    Select-Object -First 1
$sources = @(Get-ChildItem -LiteralPath $shaderSource -File |
    Where-Object Extension -In '.hlsl', '.views', '.interface', '.cbvs', '.srvs', '.tsrvs', '.tuavs')
if (-not ($sources | Where-Object Extension -EQ '.hlsl')) { throw 'No replacement shader sources found.' }

$shaderFiles = foreach ($source in $sources) {
    $name = if ($source.Extension -eq '.hlsl') {
        [IO.Path]::ChangeExtension($source.Name, '.dxil')
    } else {
        $source.Name
    }
    $path = Join-Path $shaderOutput $name
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing shader output '$path'." }
    $output = Get-Item -LiteralPath $path
    if ($source.Extension -eq '.hlsl') {
        if ($output.Length -lt 32 -or $output.LastWriteTimeUtc -lt $source.LastWriteTimeUtc -or
            ($latestInclude -and $output.LastWriteTimeUtc -lt $latestInclude.LastWriteTimeUtc)) {
            throw "Shader output '$path' is incomplete or stale. Rebuild before packaging."
        }
    } elseif ((Get-FileHash -LiteralPath $path).Hash -ne (Get-FileHash -LiteralPath $source.FullName).Hash) {
        throw "Shader metadata '$path' differs from its source. Rebuild before packaging."
    }
    $output
}

# The raw versions of the sun's and the lamps' shadow programs (README "Shadows through Ray
# Reconstruction"), in the folder raw beside the others. They may include a program of the folder above.
$rawName = '^[0-9a-f]{16}\.compute\.dxil$'
$rawOutput = Join-Path $shaderOutput 'raw'
$latestProgram = $sources | Where-Object Extension -EQ '.hlsl' | Sort-Object LastWriteTimeUtc -Descending |
    Select-Object -First 1
$rawFiles = @(foreach ($source in @(Get-ChildItem -LiteralPath (Join-Path $shaderSource 'raw') -File |
        Where-Object Extension -EQ '.hlsl')) {
    $path = Join-Path $rawOutput ([IO.Path]::ChangeExtension($source.Name, '.dxil'))
    if ((Split-Path -Leaf $path) -notmatch $rawName) { throw "'$($source.FullName)' is not named <hash>.compute.hlsl." }
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing shader output '$path'." }
    $output = Get-Item -LiteralPath $path
    if ($output.Length -lt 32 -or $output.LastWriteTimeUtc -lt $source.LastWriteTimeUtc -or
        ($latestInclude -and $output.LastWriteTimeUtc -lt $latestInclude.LastWriteTimeUtc) -or
        $output.LastWriteTimeUtc -lt $latestProgram.LastWriteTimeUtc) {
        throw "Shader output '$path' is incomplete or stale. Rebuild before packaging."
    }
    $output
})
if (-not $rawFiles) { throw 'No raw shadow programs found.' }

# Ship the compiler workaround for affected Blackwell drivers alongside
# the normal shader. Never flatten the override onto the standard image.
$shadowName = '191ecaed66eea3b1.compute.dxil'
$shadowOd = Get-Item -LiteralPath (Join-Path $shaderOutput "nvidia-od\$shadowName") -ErrorAction Stop
if ($shadowOd.Length -lt 32 -or $shadowOd.LastWriteTimeUtc -lt (Get-Item (Join-Path $shaderSource '191ecaed66eea3b1.compute.hlsl')).LastWriteTimeUtc -or
    ($latestInclude -and $shadowOd.LastWriteTimeUtc -lt $latestInclude.LastWriteTimeUtc) -or
    (Get-FileHash -LiteralPath $shadowOd.FullName).Hash -eq (Get-FileHash -LiteralPath (Join-Path $shaderOutput $shadowName)).Hash) {
    throw "Blackwell shadow shader is incomplete, stale or identical to the optimized shader."
}

# The native program's own replacements: every source compiled since it changed, its declarations beside it, nothing left from an earlier build.
$nativeSource = Join-Path $nativeDir 'shaders\replace'
$nativeShaders = Join-Path $nativeOutput 'shader-replace'
$nativeInclude = Get-ChildItem -LiteralPath (Join-Path $nativeDir 'shaders') -File -Recurse |
    Where-Object Extension -In '.hlsli', '.h' |
    Sort-Object LastWriteTimeUtc -Descending |
    Select-Object -First 1
$nativeFiles = [ordered]@{}
foreach ($name in $nativePrograms) { $nativeFiles["native/$name"] = Join-Path $nativeOutput $name }
foreach ($folder in @('', 'raw/', 'meshes/')) {
    foreach ($source in Get-ChildItem -LiteralPath (Join-Path $nativeSource $folder) -File |
            Where-Object Extension -In '.hlsl', '.views', '.interface', '.cbvs', '.srvs', '.tsrvs', '.tuavs', '.like') {
        $name = if ($source.Extension -eq '.hlsl') { [IO.Path]::ChangeExtension($source.Name, '.dxil') } else { $source.Name }
        $path = Join-Path $nativeShaders "$folder$name"
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing shader output '$path'." }
        $output = Get-Item -LiteralPath $path
        if ($source.Extension -eq '.hlsl') {
            if ($output.Length -lt 32 -or $output.LastWriteTimeUtc -lt $source.LastWriteTimeUtc -or
                ($nativeInclude -and $output.LastWriteTimeUtc -lt $nativeInclude.LastWriteTimeUtc)) {
                throw "Shader output '$path' is incomplete or stale. Rebuild before packaging."
            }
        } elseif ((Get-FileHash -LiteralPath $path).Hash -ne (Get-FileHash -LiteralPath $source.FullName).Hash) {
            throw "Shader metadata '$path' differs from its source. Rebuild before packaging."
        }
        $nativeFiles["native/shader-replace/$folder$name"] = $path
        # What can be compiled with two halves to a word is there once more (compile_replacements in native/tools/pack-builder).
        if ($source.Extension -eq '.hlsl' -and
            ($folder -eq 'meshes/' -or [IO.File]::ReadAllText($source.FullName).Contains('PACKED_HALVES'))) {
            $path = Join-Path $nativeShaders "${folder}packed/$name"
            if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing shader output '$path'." }
            $packed = Get-Item -LiteralPath $path
            if ($packed.Length -lt 32 -or $packed.LastWriteTimeUtc -lt $source.LastWriteTimeUtc -or
                ($nativeInclude -and $packed.LastWriteTimeUtc -lt $nativeInclude.LastWriteTimeUtc)) {
                throw "Shader output '$path' is incomplete or stale. Rebuild before packaging."
            }
            $nativeFiles["native/shader-replace/${folder}packed/$name"] = $path
        }
    }
}
foreach ($folder in @('raw', 'meshes', 'packed')) {
    if (-not ($nativeFiles.Keys -match "/$folder/")) { throw "No $folder shaders for the native program found." }
}
$nativeFolders = @($nativeFiles.Keys | ForEach-Object { $_.Substring(0, $_.LastIndexOf('/')) } | Sort-Object -Unique)

$package = 'neat-win64'
$zipName = "$package.zip"
$dist = Join-Path $repo 'dist'
$release = Join-Path $dist $package
$stage = Join-Path $dist ('.release-' + [guid]::NewGuid().ToString('N') + '.part')
$payload = Join-Path $stage $package
$backup = Join-Path $stage 'previous'

$rootFiles = @('neat.exe', 'neat-launcher.exe', 'LICENSE', 'README.md', 'CHANGELOG.md')
$subfolders = @{
    'scripts' = '^get-runtimes\.ps1$'
    'licenses' = '^((D3D12MA-(LICENSE|NOTICES)|VI-Ultrawide-CREDITS|RenoDX-LICENSE|opus-COPYING|libdeflate-COPYING)\.txt|LAYER\.md)$'
    'shader-replace' = '^[0-9a-f]{16}\.(compute|pixel|vertex|mesh)\.(dxil|views|interface|cbvs|srvs|tsrvs|tuavs)$'
}
$copies = [ordered]@{
    'licenses/opus-COPYING.txt' = 'third-party/opus-1.5.2/COPYING'
    'licenses/libdeflate-COPYING.txt' = 'third-party/libdeflate-1.27/COPYING'
    'LICENSE' = 'LICENSE'
    'README.md' = 'README.md'
    'CHANGELOG.md' = 'CHANGELOG.md'
    'scripts/get-runtimes.ps1' = 'scripts\get-runtimes.ps1'
    'licenses/D3D12MA-LICENSE.txt' = 'crates\larp-gpu\d3d12ma\LICENSE.txt'
    'licenses/D3D12MA-NOTICES.txt' = 'crates\larp-gpu\d3d12ma\NOTICES.txt'
    'licenses/VI-Ultrawide-CREDITS.txt' = 'crates\larp-ultrawide\CREDITS.txt'
    'licenses/RenoDX-LICENSE.txt' = 'native\shaders\hdr\renodx\LICENSE'
    'licenses/LAYER.md' = 'docs\LAYER.md'
}

# A release folder where someone installed runtimes or copied personal data is in use.
if (Test-Path -LiteralPath $release) {
    $existing = Get-Item -LiteralPath $release -Force
    if (-not $existing.PSIsContainer -or $existing.FullName -ne $release -or
        ($existing.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a normal release folder at '$release'."
    }
    foreach ($item in Get-ChildItem -LiteralPath $release -Force) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Move '$($item.FullName)' out of the release folder before rebuilding."
        }
        if ($item.PSIsContainer -and $item.Name -eq 'native') {
            foreach ($file in Get-ChildItem -LiteralPath $item.FullName -Force -Recurse) {
                $entry = 'native' + $file.FullName.Substring($item.FullName.Length).Replace('\', '/')
                if (($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                    ($file.PSIsContainer -and $entry -notmatch '^native/shader-replace(/|$)') -or
                    (-not $file.PSIsContainer -and $entry -notmatch '^native/shader-replace/' -and -not $nativeFiles.Contains($entry))) {
                    throw "Move '$($file.FullName)' out of the release folder before rebuilding."
                }
            }
        } elseif ($item.PSIsContainer -and $subfolders.ContainsKey($item.Name)) {
            foreach ($file in Get-ChildItem -LiteralPath $item.FullName -Force) {
                if ($item.Name -eq 'shader-replace' -and $file.PSIsContainer -and $file.Name -eq 'nvidia-od' -and
                    -not ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                    foreach ($od in Get-ChildItem -LiteralPath $file.FullName -Force) {
                        if ($od.PSIsContainer -or ($od.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                            $od.Name -ne $shadowName) {
                            throw "Move '$($od.FullName)' out of the release folder before rebuilding."
                        }
                    }
                    continue
                }
                if ($item.Name -eq 'shader-replace' -and $file.PSIsContainer -and $file.Name -eq 'raw' -and
                    -not ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                    foreach ($raw in Get-ChildItem -LiteralPath $file.FullName -Force) {
                        if ($raw.PSIsContainer -or ($raw.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                            $raw.Name -notmatch $rawName) {
                            throw "Move '$($raw.FullName)' out of the release folder before rebuilding."
                        }
                    }
                    continue
                }
                if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                    $file.Name -notmatch $subfolders[$item.Name]) {
                    throw "Move '$($file.FullName)' out of the release folder before rebuilding."
                }
            }
        } elseif ($item.PSIsContainer -or $item.Name -notin $rootFiles) {
            throw "Move '$($item.FullName)' out of the release folder before rebuilding."
        }
    }
}

try {
    New-Item -ItemType Directory -Path $payload -Force | Out-Null
    foreach ($folder in $subfolders.Keys) {
        New-Item -ItemType Directory -Path (Join-Path $payload $folder) | Out-Null
    }
    Copy-Item -LiteralPath $exe -Destination (Join-Path $payload 'neat.exe')
    Copy-Item -LiteralPath $launcherExe -Destination (Join-Path $payload 'neat-launcher.exe')
    foreach ($name in $copies.Keys) {
        Copy-Item -LiteralPath (Join-Path $repo $copies[$name]) -Destination (Join-Path $payload $name)
    }
    $odDir = New-Item -ItemType Directory -Path (Join-Path $payload 'shader-replace/nvidia-od')
    Copy-Item -LiteralPath $shadowOd.FullName -Destination $odDir.FullName
    foreach ($shader in $shaderFiles) {
        Copy-Item -LiteralPath $shader.FullName -Destination (Join-Path $payload 'shader-replace')
    }
    $rawDir = New-Item -ItemType Directory -Path (Join-Path $payload 'shader-replace/raw')
    foreach ($shader in $rawFiles) {
        Copy-Item -LiteralPath $shader.FullName -Destination $rawDir.FullName
    }

    foreach ($folder in $nativeFolders) { New-Item -ItemType Directory -Path (Join-Path $payload $folder) -Force | Out-Null }
    foreach ($name in $nativeFiles.Keys) {
        Copy-Item -LiteralPath $nativeFiles[$name] -Destination (Join-Path $payload $name)
    }

    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = Join-Path $stage $zipName
    $entryNames = @('neat.exe', 'neat-launcher.exe') + @($copies.Keys) +
        @($shaderFiles | ForEach-Object { "shader-replace/$($_.Name)" }) + @("shader-replace/nvidia-od/$shadowName") +
        @($rawFiles | ForEach-Object { "shader-replace/raw/$($_.Name)" }) + @($nativeFiles.Keys)
    $archive = [IO.Compression.ZipFile]::Open($zip, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($entryName in $entryNames) {
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                $archive, (Join-Path $payload $entryName), $entryName, [IO.Compression.CompressionLevel]::Optimal)
        }
    } finally {
        $archive.Dispose()
    }

    # Check what was zipped, not only what was built: every file present, both programs this build.
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        $entries = @{}
        foreach ($entry in $archive.Entries) { $entries[$entry.FullName] = $entry }
        $missing = @($entryNames | Where-Object { -not $entries.ContainsKey($_) })
        if ($missing) { throw "The zip is missing: $($missing -join ', ')." }
        foreach ($name in @('neat.exe', 'neat-launcher.exe')) {
            $memory = New-Object IO.MemoryStream
            $stream = $entries[$name].Open()
            try { $stream.CopyTo($memory) } finally { $stream.Dispose() }
            Assert-BuildId "zipped $name" $memory.ToArray() $buildId
        }
        $memory = New-Object IO.MemoryStream
        $stream = $entries['native/hustler_game.dll'].Open()
        try { $stream.CopyTo($memory) } finally { $stream.Dispose() }
        Assert-NativeBuildId 'zipped hustler_game.dll' $memory.ToArray() $buildId
    } finally {
        $archive.Dispose()
    }

    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLowerInvariant()
    $sums = Join-Path $stage 'SHA256SUMS.txt'
    Set-Content -LiteralPath $sums -Value "$hash  $zipName" -Encoding ascii

    if (Test-Path -LiteralPath $release) { [IO.Directory]::Move($release, $backup) }
    try {
        [IO.Directory]::Move($payload, $release)
    } catch {
        if (Test-Path -LiteralPath $backup) { [IO.Directory]::Move($backup, $release) }
        throw
    }
    Move-Item -LiteralPath $zip -Destination (Join-Path $dist $zipName) -Force
    Move-Item -LiteralPath $sums -Destination (Join-Path $dist 'SHA256SUMS.txt') -Force
} finally {
    $preserveBackup = (Test-Path -LiteralPath $backup) -and -not (Test-Path -LiteralPath $release)
    if ($preserveBackup) {
        Write-Warning "The previous release folder is still at '$backup'."
    } elseif (Test-Path -LiteralPath $stage -PathType Container) {
        $resolvedStage = (Resolve-Path -LiteralPath $stage).ProviderPath
        if ($resolvedStage -eq $stage -and $resolvedStage.StartsWith("$dist\", [StringComparison]::OrdinalIgnoreCase)) {
            Remove-Item -LiteralPath $resolvedStage -Recurse -Force
        }
    }
}

Write-Host "Wrote $(Join-Path $dist $zipName) and SHA256SUMS.txt: v$version, build $buildId ($(@($shaderFiles).Count + @($rawFiles).Count + 1) shader files)."
