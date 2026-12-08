# Signs the official presets of presets\src (one folder each: preset.txt, and optionally
# icon.png, README.txt) into <catalog>\<id>.tesa, then rewrites <catalog>\index.json.
# Only the presets whose version (preset.txt) is higher than the one already in <catalog> are
# signed again, with their library: the others keep their .tesa as it is, byte for byte. A
# change to a preset or its library is published by raising its version.
# A game library of libs\ (libs\<name>\mod\manifest.txt, its games = the preset's id) goes into
# its preset as library\: the manifest and data files, the DLL built here, and dev\ (what mods
# need to use it). Then commit site\ and push: the Pages workflow publishes it.
#
#   .\scripts\publish-catalog.ps1 -Key D:\keys\tessera-official.key [-Out <folder>] [-Only cs2,...] [-All]
#
# -Out: where the .tesa files and index.json go (site\ by default, the site of this repository).
# -Only: these presets, whatever their version (the others are not touched).
# -All: every preset again.
# The key is the private key made by `tessera preset keygen`; it must stay out of the
# repository, and its public key must be in presets\official-keys.txt (and tessera rebuilt).
param([Parameter(Mandatory)] [string]$Key, [string]$Out = "", [string[]]$Only = @(), [switch]$All)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$keyPath = (Resolve-Path $Key).Path
if ($keyPath.StartsWith($root.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)) {  # "\": tessera-cles is not inside tessera
    throw "la clé privée est dans le dépôt ($keyPath) : déplacez-la ailleurs, elle ne doit jamais être commitée"
}
$tessera = Join-Path $root 'target\release\tessera.exe'
if (-not (Test-Path $tessera)) { throw "$tessera introuvable : cargo build --release -p tessera" }

function Field($manifest, $key) {
    $line = Get-Content $manifest | Where-Object { $_ -match "^\s*$key\s*=" } | Select-Object -First 1
    if ($line) { return ($line -split '=', 2)[1].Trim() } else { return "" }
}
# The version of a .tesa already published (0 when there is none or it cannot be read).
function Published($file) {
    if (-not (Test-Path $file)) { return 0 }
    $line = & $tessera preset verify $file | Where-Object { $_ -match '^version\s+\d+' } | Select-Object -First 1
    if ($line -match '^version\s+(\d+)') { return [int]$Matches[1] } else { return 0 }
}

$catalog = if ($Out) { New-Item -ItemType Directory -Force $Out | Out-Null; (Resolve-Path $Out).Path } else { Join-Path $root 'site' }
$all_sources = @(Get-ChildItem (Join-Path $root 'presets\src') -Directory)
foreach ($name in $Only) {
    if (-not ($all_sources | Where-Object { $_.Name -eq $name })) { throw "-Only $name : pas de presets\src\$name" }
}
# The presets to sign: a higher version than the one published, or named, or all.
$sources = @()
foreach ($src in $all_sources) {
    $version = [int](Field (Join-Path $src.FullName 'preset.txt') 'version')
    $was = Published (Join-Path $catalog "$($src.Name).tesa")
    if ($All -or $Only -contains $src.Name -or ($Only.Count -eq 0 -and $version -gt $was)) {
        $sources += $src
        Write-Host "$($src.Name) : version $version à signer (publiée : $(if ($was) { $was } else { 'aucune' }))"
    } elseif ($Only.Count -eq 0 -and $version -lt $was) {
        throw "$($src.Name) : presets\src est en version $version, plus ancienne que la $was publiée"
    } else {
        Write-Host "$($src.Name) : version $was gardée telle quelle"
    }
}
if (-not $sources) { Write-Host "rien à signer : montez la version (preset.txt) du réglage changé, ou -Only <id>" }

# The libraries of those presets, built (the others are not touched).
$libs = @(Get-ChildItem (Join-Path $root 'libs') -Directory -ErrorAction SilentlyContinue | Where-Object { Test-Path (Join-Path $_.FullName 'mod\manifest.txt') } | Where-Object {
    $games = (Field (Join-Path $_.FullName 'mod\manifest.txt') 'games') -split ',' | ForEach-Object { $_.Trim() }
    @($sources | Where-Object { $games -contains $_.Name }).Count -gt 0
})
foreach ($lib in $libs) {
    $crate = (Select-String -Path (Join-Path $lib.FullName 'Cargo.toml') -Pattern '^name\s*=\s*"(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
    cargo build --release -p $crate --manifest-path (Join-Path $root 'Cargo.toml')
    if ($LASTEXITCODE) { throw "échec de la compilation de $crate" }
}
$stageRoot = Join-Path ([IO.Path]::GetTempPath()) ("tessera-publish-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
try {
    foreach ($src in $sources) {
        $stage = Join-Path $stageRoot $src.Name
        New-Item -ItemType Directory -Force $stageRoot | Out-Null
        Copy-Item $src.FullName $stage -Recurse
        foreach ($lib in $libs) {
            $manifest = Join-Path $lib.FullName 'mod\manifest.txt'
            $games = (Field $manifest 'games') -split ',' | ForEach-Object { $_.Trim() }
            if ($games -notcontains $src.Name) { continue }
            $entry = Field $manifest 'entry'
            $dest = Join-Path $stage 'library'
            New-Item -ItemType Directory -Force $dest | Out-Null
            Get-ChildItem (Join-Path $lib.FullName 'mod') -File | Where-Object { $_.Extension -ne '.dll' } | Copy-Item -Destination $dest
            Copy-Item (Join-Path $root "target\release\$entry") $dest
            if (Test-Path (Join-Path $lib.FullName 'dev')) {
                Copy-Item (Join-Path $lib.FullName 'dev') (Join-Path $dest 'dev') -Recurse
                # The mods' side of the library, also on the site (linked from index.html).
                $site = Join-Path $catalog "dev\$(Field $manifest 'id')"
                New-Item -ItemType Directory -Force $site | Out-Null
                Get-ChildItem (Join-Path $lib.FullName 'dev') -File | Copy-Item -Destination $site
            }
            Write-Host "$($src.Name) : avec la librairie $(Field $manifest 'id') $(Field $manifest 'version')"
        }
        $out = Join-Path $catalog "$($src.Name).tesa"
        & $tessera preset sign $stage --key $keyPath -o $out
        if ($LASTEXITCODE) { throw "échec de la signature de $($src.Name)" }
    }
} finally {
    Remove-Item -Recurse -Force $stageRoot -ErrorAction SilentlyContinue
}
# Refuses any .tesa that this build does not take as official.
& $tessera preset index $catalog
if ($LASTEXITCODE) { throw "index.json non écrit" }
