'use strict'

// Auto-vérification (essais Qwen4 du 17 déc. 2026, demande de l'utilisateur : « encourager le
// self testing »). Repère, sans modèle, comment le projet se teste à partir d'un fichier
// modifié : le moteur le suggère dans le résultat de la modification (un petit modèle suit
// mieux une suite écrite dans un résultat d'outil qu'une consigne du prompt).

const fs = require('node:fs')
const path = require('node:path')

// Fichiers dont la modification ne demande pas de test (texte, données, images).
const NO_CHECK_EXT = /\.(?:md|markdown|txt|rst|adoc|csv|tsv|log|png|jpe?g|gif|svg|webp|ico|pdf|lock)$/i
// Script « test » que npm écrit par défaut : il échoue toujours, ce n'est pas un test.
const NPM_PLACEHOLDER = /no test specified/i

function readJson(file) {
  try { return JSON.parse(fs.readFileSync(file, 'utf8')) } catch { return null }
}

function exists(file) {
  try { return fs.existsSync(file) } catch { return false }
}

function readText(file) {
  try { return fs.readFileSync(file, 'utf8') } catch { return '' }
}

/** Gestionnaire de paquets du dossier (fichier de verrouillage), npm par défaut. */
function packageRunner(dir) {
  if (exists(path.join(dir, 'pnpm-lock.yaml'))) return 'pnpm'
  if (exists(path.join(dir, 'yarn.lock'))) return 'yarn'
  if (exists(path.join(dir, 'bun.lockb')) || exists(path.join(dir, 'bun.lock'))) return 'bun run'
  return 'npm'
}

/** Moyen de test d'un dossier : { command, source } ou null. */
function checkIn(dir) {
  const pkg = readJson(path.join(dir, 'package.json'))
  const test = pkg?.scripts?.test
  if (typeof test === 'string' && test.trim() && !NPM_PLACEHOLDER.test(test)) {
    return { command: `${packageRunner(dir)} test`, source: 'the test script of package.json' }
  }
  if (exists(path.join(dir, 'Cargo.toml'))) return { command: 'cargo test', source: 'Cargo.toml' }
  if (exists(path.join(dir, 'go.mod'))) return { command: 'go test ./...', source: 'go.mod' }
  if (exists(path.join(dir, 'pytest.ini')) || /\[tool\.pytest/.test(readText(path.join(dir, 'pyproject.toml'))) || /\[tool:pytest\]/.test(readText(path.join(dir, 'setup.cfg')))) {
    return { command: 'python -m pytest', source: 'the pytest configuration' }
  }
  if (/^test\s*:/m.test(readText(path.join(dir, 'Makefile')))) return { command: 'make test', source: 'the test target of the Makefile' }
  for (const name of ['test.js', 'test.mjs', 'tests.js']) {
    if (exists(path.join(dir, name))) return { command: `node ${name}`, source: name }
  }
  for (const name of ['test.py', 'tests.py']) {
    if (exists(path.join(dir, name))) return { command: `python ${name}`, source: name }
  }
  return null
}

/**
 * Commande de test à suggérer après la modification de `file` : premier moyen trouvé en
 * remontant du dossier du fichier jusqu'à `root` compris. null : fichier sans test à lancer
 * (texte, données) ou aucun moyen repéré.
 * @returns {{ command: string, dir: string, source: string } | null}
 */
function testCommandFor(file, { root } = {}) {
  if (!file || NO_CHECK_EXT.test(file)) return null
  const top = root ? path.resolve(root) : null
  let dir = path.dirname(path.resolve(file))
  for (let i = 0; i < 12; i++) {
    const found = checkIn(dir)
    if (found) return { ...found, dir }
    if (!top || path.relative(top, dir) === '' || path.relative(top, dir).startsWith('..')) break
    const parent = path.dirname(dir)
    if (parent === dir) break
    dir = parent
  }
  return null
}

/** Le fichier demande-t-il une vérification quand il change (code, configuration) ? */
function needsCheck(file) {
  return !!file && !NO_CHECK_EXT.test(String(file))
}

module.exports = { testCommandFor, needsCheck }
