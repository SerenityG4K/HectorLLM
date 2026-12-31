# Prépare une version distribuable de HectorLLM (remplace electron-builder) :
#
#   release\HectorLLM\
#     HectorLLM.exe        client natif (Rust + egui)
#     node.exe             Node.js utilisé pour installer le serveur (même ABI que better-sqlite3)
#     server\              serveur local, dépendances de production seulement
#
# Usage (depuis la racine du dépôt) :  powershell -ExecutionPolicy Bypass -File client\scripts\package.ps1
# Options : -Zip pour produire aussi release\HectorLLM-<version>-windows-x64.zip et son
# empreinte (.sha256), les deux fichiers qu'une version publiée sur GitHub doit porter
# (mises à jour : server\utils\update.js).
# Compilation dans client\target\package : l'application en cours (client\target\release)
# n'est jamais touchée.

param([switch]$Zip)

$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
$client = Join-Path $root 'client'
$out = Join-Path $root 'release\HectorLLM'
# Ce dossier est refait à neuf : pas pendant que l'application y tourne.
if (Get-Process HectorLLM -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith("$out\", [StringComparison]::OrdinalIgnoreCase) }) { throw "HectorLLM tourne depuis $out : fermez-le d'abord." }

Write-Host '1/4  Compilation du client (release)…'
# L'exécutable est public : les chemins de cette machine (et le nom de son utilisateur), que le
# compilateur met dans les messages d'erreur, sont remplacés. Le dernier préfixe l'emporte.
# `crt-static` : le runtime Visual C++ est dans l'exécutable, au lieu d'être demandé au PC.
$env:CARGO_ENCODED_RUSTFLAGS = @("--remap-path-prefix=$env:USERPROFILE=~", "--remap-path-prefix=$root=HectorLLM", '-C', 'target-feature=+crt-static') -join [char]0x1f
$env:HECTOR_PACKAGE = '1'
Push-Location $client
try {
    cargo build --release -p hectorllm --target-dir target\package
    if ($LASTEXITCODE -ne 0) { throw 'La compilation du client a échoué.' }
} finally {
    Pop-Location
    Remove-Item Env:CARGO_ENCODED_RUSTFLAGS, Env:HECTOR_PACKAGE
}
$exeText = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes((Join-Path $client 'target\package\release\HectorLLM.exe')))
if ($exeText.IndexOf($env:USERPROFILE, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "L'exécutable contient le chemin du dossier personnel ($env:USERPROFILE)." }

Write-Host '2/4  Préparation du dossier…'
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force $out | Out-Null
Copy-Item (Join-Path $client 'target\package\release\HectorLLM.exe') $out

Write-Host '3/4  Serveur (dépendances de production)…'
$serverOut = Join-Path $out 'server'
New-Item -ItemType Directory -Force $serverOut | Out-Null
Get-ChildItem (Join-Path $root 'server') -Force |
    Where-Object { $_.Name -notin @('node_modules', 'test') } |
    ForEach-Object { Copy-Item -Recurse -Force $_.FullName $serverOut }
Push-Location $serverOut
try {
    # Installation isolée (hors workspace npm) : seulement ce dont le serveur a besoin.
    npm install --omit=dev --no-audit --no-fund --workspaces=false
    if ($LASTEXITCODE -ne 0) { throw "L'installation des dépendances du serveur a échoué." }
} finally { Pop-Location }

Write-Host '4/4  Node.js…'
$node = (Get-Command node -ErrorAction Stop).Source
Copy-Item $node (Join-Path $out 'node.exe')
$nodeVersion = & $node --version
Set-Content -Encoding utf8 (Join-Path $out 'LISEZMOI.txt') @"
HectorLLM — version native

Lancez HectorLLM.exe. Le client démarre le serveur local (node.exe + dossier server)
et s'arrête avec lui. Vos données restent dans %USERPROFILE%\.hectorllm
(ou dans HECTOR_DATA_DIR si cette variable est définie).

Node.js embarqué : $nodeVersion
"@

if ($Zip) {
    $version = (Select-String -Path (Join-Path $client 'Cargo.toml') -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
    $name = "HectorLLM-$version-windows-x64.zip"
    $zipPath = Join-Path $root "release\$name"
    if (Test-Path $zipPath) { Remove-Item -Force $zipPath }
    Compress-Archive -Path $out -DestinationPath $zipPath
    # Empreinte au format de sha256sum : « <empreinte>  <nom> ».
    $hash = (Get-FileHash -Algorithm SHA256 $zipPath).Hash.ToLowerInvariant()
    [System.IO.File]::WriteAllText("$zipPath.sha256", "$hash  $name`n")
    Write-Host "Archive : $zipPath"
    Write-Host "Empreinte : $hash"
}
Write-Host "Prêt : $out"
