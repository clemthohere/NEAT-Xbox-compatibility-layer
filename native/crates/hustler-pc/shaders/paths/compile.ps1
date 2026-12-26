# Compiles the path traced light's programs for both sizes of picture, into usual\ and large\. With dxil.dll beside dxc.exe they come out signed;
# unsigned ones are taken by no driver, so without it this says so and writes nothing.
#   -Only shade,look   only those.
param([string]$Dxc = '', [string[]]$Only = @(), [int]$Threads = 8)
$ErrorActionPreference = 'Stop'
if (!$Dxc) {
    $Dxc = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\dxc.exe" -ErrorAction SilentlyContinue |
        Sort-Object FullName | Select-Object -Last 1 -ExpandProperty FullName
}
if (!$Dxc) { throw 'dxc.exe was not found: install the Windows SDK, or give its path with -Dxc.' }
if (!(Test-Path (Join-Path (Split-Path $Dxc) 'dxil.dll'))) { throw "no dxil.dll beside $Dxc" }

# file, entry, what is written, options (with -DSORTED: a ray generation program)
$all = @'
path cellsFind cellsFind
path skin skin
path fog fog
stages tally tally
stages tallyMore tallyMore
stages cellsAim cellsAim
stages cellsSettle cellsSettle
stages hints hints
stages starts starts
stages aim aim
stages shoot shoot
stages shade shade -DLIGHT_ONES
stages shadeHeavy shadeHeavy -DHEAVY
stages shadeSorted shadeSorted -DLIGHT_ONES -DSORTED
stages shadeSorted heavySorted -DHEAVY -DSORTED
stages leafSun leafSun
stages goOn goOn -DGOING
stages settle settle
stages choose choose
stages look look
stages mix mix
stages evenFind evenFind
stages even even
trace settings settings
trace ready ready
trace grid grid
trace notes notes
trace sunStarts sunStarts
trace sunTrace sunTrace
trace sunCompose sunCompose
gather begin begin
gather gbufferFull gbufferFullA
gather gbufferFull gbufferFullB -DGATHER_B
gather paint paintA -DPAINT
gather paint paintB -DPAINT -DGATHER_B
scene records records
sun sunRecords sunRecords
sun sunInputs sunInputs
night nightInputs nightInputs
materials materials materials
materials series series
lamps lampsBegin lampsBegin
lamps lampsMask lampsMask
lamps lampsCopy lampsCopy
lamps sky sky
lamps skyFine skyFine
lamps clouds clouds
instead putLight putLight -DLIGHT
instead putWaves putWaves -DWAVES
instead putGleam putGleam -DGLEAM -DTABLES
instead putGleam putGleamB -DGLEAM -DBLUR
instead wideCone wideCone -DCONE
instead noProbes noProbes -DPROBES
instead noTiles noTiles -DTILES
instead lampsSame lampsSame -DSAME
instead lampsNone lampsNone -DLAMPS -DTABLES
instead lampsKnown lampsKnown -DLAMPS -DTABLES
instead lampsTaken lampsTaken -DLAMPS -DTABLES
instead fogLight fogLight -DFOG
instead airKnown airKnown -DFOG
matter matter matter
pane glassInputs glassInputs
pane glassPut glassPut -DPUT
pane waterBegin waterBegin -DWATER
pane waterInputs waterInputs -DWATER
pane waterPut waterPut -DPUT -DWATER
glass glassFind glassFind
glass glassTally glassTally
glass glassTrace glassTrace
glass waterFind waterFind -DWATER
glass waterTally waterTally -DWATER
glass waterTrace waterTrace -DWATER
glass waterMix waterMix -DWATER
'@ -split "`r?`n" | Where-Object { $_ } | ForEach-Object { , ($_ -split ' ') }

$Only = @($Only | ForEach-Object { $_ -split ',' } | Where-Object { $_ })
if ($Only.Count) { $all = @($all | Where-Object { $Only -contains $_[2] }) }
$jobs = foreach ($size in 'usual', 'large') {
    New-Item -ItemType Directory -Force (Join-Path $PSScriptRoot $size) | Out-Null
    foreach ($job in $all) { @{ size = $size; job = $job } }
}

$running = @()
foreach ($each in $jobs) {
    while (@($running | Where-Object { !$_.process.HasExited }).Count -ge $Threads) { Start-Sleep -Milliseconds 40 }
    $source, $entry, $name, $options = $each.job
    if ($each.size -eq 'large') { $options = @($options) + '-DBIG' }
    $start = New-Object Diagnostics.ProcessStartInfo $Dxc
    # (The other programs of the file have no place in a library, which the compiler says of each.)
    $target = if ($options -contains '-DSORTED') { "-T lib_6_9 -exports $entry -Wno-misplaced-attributes" } else { "-T cs_6_6 -E $entry" }
    $start.Arguments = "$target -O3 -Ges -WX -HV 2021 $($options -join ' ') -Fo `"$PSScriptRoot\$($each.size)\$name.dxil`" `"$PSScriptRoot\$source.hlsl`""
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardError = $true
    $process = [Diagnostics.Process]::Start($start)
    $running += @{ process = $process; said = $process.StandardError.ReadToEndAsync(); name = "$($each.size)\$name" }
}
$bad = 0
foreach ($one in $running) {
    $one.process.WaitForExit()
    if ($one.process.ExitCode) {
        $bad++
        Write-Output "FAILED $($one.name)"
        if ($bad -le 6) { $one.said.Result -split "`n" | Select-Object -First 8 | Write-Output }
    }
}
Write-Output "$(@($jobs).Count - $bad) of $(@($jobs).Count) programs"
exit $bad
