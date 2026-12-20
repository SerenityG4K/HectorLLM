# Publie une version d'HectorLLM sur GitHub (GitHub Releases), d'où l'application installée
# se met à jour (Réglages › Mises à jour ; server\utils\update.js) :
#
#   powershell -ExecutionPolicy Bypass -File client\scripts\release.ps1 [-NotesFile notes.md] [-Draft]
#
# 1. vérifie que la version est la même partout (client\Cargo.toml, package.json,
#    server\package.json) et qu'elle n'est pas déjà publiée ;
# 2. construit le paquet et son archive (package.ps1 -Zip) ;
# 3. crée l'étiquette v<version> et la version GitHub avec l'archive et son empreinte
#    (gh, compte connecté par « gh auth login »).
#
# Pour une nouvelle version : changer la version aux trois endroits, valider, puis relancer.

param([string]$NotesFile, [switch]$Draft)

$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')

$cargo = (Select-String -Path (Join-Path $root 'client\Cargo.toml') -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$npm = (Get-Content -Raw (Join-Path $root 'package.json') | ConvertFrom-Json).version
$srv = (Get-Content -Raw (Join-Path $root 'server\package.json') | ConvertFrom-Json).version
if ($cargo -ne $npm -or $cargo -ne $srv) {
    throw "Versions différentes : client\Cargo.toml $cargo, package.json $npm, server\package.json $srv."
}
$version = $cargo
$tag = "v$version"

Push-Location $root
try {
    # PowerShell 5.1 change la sortie d'erreur redirigée d'un programme en erreur : la
    # vérification se fait sans arrêt sur erreur, d'après le code de sortie.
    $ErrorActionPreference = 'Continue'
    gh release view $tag 2>&1 | Out-Null
    $published = $LASTEXITCODE -eq 0
    $ErrorActionPreference = 'Stop'
    if ($published) { throw "La version $tag est déjà publiée." }
    $dirty = git status --porcelain
    if ($dirty) { throw 'Des modifications ne sont pas validées : validez-les avant de publier.' }

    & (Join-Path $PSScriptRoot 'package.ps1') -Zip
    $zip = Join-Path $root "release\HectorLLM-$version-windows-x64.zip"
    if (-not (Test-Path $zip) -or -not (Test-Path "$zip.sha256")) { throw 'Archive ou empreinte introuvable.' }

    git tag -a $tag -m "HectorLLM $version"
    if ($LASTEXITCODE -ne 0) { throw "Étiquette $tag impossible." }
    git push origin $tag
    if ($LASTEXITCODE -ne 0) { throw "Envoi de l'étiquette $tag impossible." }

    $ghArgs = @('release', 'create', $tag, $zip, "$zip.sha256", '--title', "HectorLLM $version", '--verify-tag')
    if ($NotesFile) { $ghArgs += @('--notes-file', $NotesFile) } else { $ghArgs += '--generate-notes' }
    if ($Draft) { $ghArgs += '--draft' }
    gh @ghArgs
    if ($LASTEXITCODE -ne 0) { throw 'La création de la version GitHub a échoué.' }
    Write-Host "Publiée : $tag"
} finally { Pop-Location }
