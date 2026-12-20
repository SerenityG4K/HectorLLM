# Intégration shell du terminal intégré d'Hector Code — PowerShell 5.1 et 7
# (docs/contrat-terminal.md §2.5).
#
# Adapté de l'intégration shell de VS Code (src/vs/workbench/contrib/terminal/common/scripts/
# shellIntegration.ps1), Copyright (c) Microsoft Corporation, licence MIT :
#   Permission is hereby granted, free of charge, to any person obtaining a copy of this
#   software and associated documentation files (the "Software"), to deal in the Software
#   without restriction, including without limitation the rights to use, copy, modify, merge,
#   publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons
#   to whom the Software is furnished to do so, subject to the following conditions: the above
#   copyright notice and this permission notice shall be included in all copies or substantial
#   portions of the Software. THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND.
# Adapté : marqueurs OSC 133 (A/B/C/D) et OSC 7 au lieu des propriétés 633 de VS Code (seul
# 633;E, la ligne de commande, est gardé) ; marqueurs de début d'invite écrits avant l'invite
# d'origine ; code de sortie tiré de $? et de $LASTEXITCODE.
#
# Lancé par « -NoExit -EncodedCommand » APRÈS le chargement du profil de l'utilisateur : la
# fonction prompt existante (la sienne ou celle par défaut) est enveloppée, jamais remplacée ;
# PSConsoleHostReadLine (PSReadLine) aussi, s'il existe. Aucune sortie à l'écran.
#
# Marqueurs émis :
#   ESC ] 133;D[;<code>] BEL   fin de la commande précédente (rien au premier affichage ;
#                              sans code quand aucune commande n'a été lancée)
#   ESC ] 7;file://<hôte>/<chemin> BEL   dossier courant (système de fichiers seulement)
#   ESC ] 133;A BEL            début de l'invite
#   ESC ] 133;B BEL            fin de l'invite (début de la saisie)
#   ESC ] 633;E;<ligne> BEL    ligne de commande validée (PSReadLine), échappée \xHH
#   ESC ] 133;C BEL            la commande démarre (PSReadLine)

# Portée globale, mode strict éventuel du profil gardé : variables lues sans erreur si absentes.
if (Test-Path Variable:Global:__HectorTerminal) { return }

$Global:__HectorTerminal = @{
	OriginalPrompt   = $function:prompt
	OriginalReadLine = $null
	LastHistoryId    = -1
	LastExit         = Get-Variable -Name LASTEXITCODE -Scope Global -ValueOnly -ErrorAction Ignore
	LastError        = $(if ($Global:Error.Count -gt 0) { $Global:Error[0] } else { $null })
}

# Caractères de contrôle, « \ » et « ; » codés en \xHH (la ligne tient dans un seul OSC).
function Global:__Hector-Escape([string]$Value) {
	[regex]::Replace($Value, '[\x00-\x1f\\;]', { param($m) '\x{0:x2}' -f [int][char]$m.Value })
}

# Chemin d'une adresse file:// : « / » partout, caractères réservés codés.
function Global:__Hector-UriPath([string]$Path) {
	$p = $Path -replace '\\', '/'
	if ($p -notmatch '^/') { $p = '/' + $p }
	[regex]::Replace($p, '[%#?\x00-\x20]', { param($m) '%{0:X2}' -f [int][char]$m.Value })
}

function Global:prompt {
	# $? d'abord : toute instruction le modifie ; puis sans mode strict ($LASTEXITCODE peut
	# ne pas exister).
	$HectorOk = $Global:?
	Set-StrictMode -Off
	$HectorLastExit = $Global:LASTEXITCODE
	$HectorLast = Get-History -Count 1
	$E = [char]0x1b
	$B = [char]0x07
	$Marks = ''
	if ($Global:__HectorTerminal.LastHistoryId -ne -1) {
		if ($null -eq $HectorLast -or $HectorLast.Id -eq $Global:__HectorTerminal.LastHistoryId) {
			# Ligne vide, Ctrl+C à l'invite : pas de commande, donc pas de code.
			$Marks += "$E]133;D$B"
		} else {
			# Échec : code de la commande native si $LASTEXITCODE vient de changer ; 1 si une
			# erreur PowerShell vient d'être enregistrée ; sinon le même code natif qu'avant.
			$Code = 0
			if (-not $HectorOk) {
				$Native = $HectorLastExit -is [int] -and $HectorLastExit -ne 0
				$NewError = -not [object]::ReferenceEquals($Global:Error[0], $Global:__HectorTerminal.LastError)
				$Code = 1
				if ($Native -and ($HectorLastExit -ne $Global:__HectorTerminal.LastExit -or -not $NewError)) { $Code = $HectorLastExit }
			}
			$Marks += "$E]133;D;$Code$B"
		}
	}
	if ($PWD.Provider.Name -eq 'FileSystem') {
		$Marks += "$E]7;file://$($env:COMPUTERNAME)$(__Hector-UriPath $PWD.ProviderPath)$B"
	}
	$Marks += "$E]133;A$B"
	# Écrits avant l'invite d'origine (qui peut elle-même écrire avec Write-Host).
	[Console]::Write($Marks)
	# $? rendu à l'invite d'origine (une invite peut colorer un échec).
	if (-not $HectorOk) { Write-Error 'failure' -ErrorAction Ignore }
	$HectorText = -join @($Global:__HectorTerminal.OriginalPrompt.Invoke())
	$Global:__HectorTerminal.LastHistoryId = if ($null -ne $HectorLast) { $HectorLast.Id } else { 0 }
	# L'invite d'origine a pu lancer une commande native : $LASTEXITCODE de l'utilisateur rétabli.
	if ($Global:LASTEXITCODE -ne $HectorLastExit) { $Global:LASTEXITCODE = $HectorLastExit }
	$Global:__HectorTerminal.LastExit = $HectorLastExit
	$Global:__HectorTerminal.LastError = $Global:Error[0]
	"$HectorText$E]133;B$B"
}

if (Test-Path Function:\PSConsoleHostReadLine) {
	$Global:__HectorTerminal.OriginalReadLine = $function:PSConsoleHostReadLine
	function Global:PSConsoleHostReadLine {
		Set-StrictMode -Off
		$HectorLine = -join @($Global:__HectorTerminal.OriginalReadLine.Invoke())
		# Ligne vide : aucune commande ne démarre (l'invite suivante émettra un D sans code).
		if ($HectorLine.Trim().Length -gt 0) {
			$E = [char]0x1b
			$B = [char]0x07
			[Console]::Write("$E]633;E;$(__Hector-Escape $HectorLine)$B$E]133;C$B")
		}
		$HectorLine
	}
}
