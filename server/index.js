'use strict'

// Point d'entrée du serveur local.
// Lançable de façon autonome (`node server/index.js`) OU démarré par Electron
// en production (utilityProcess.fork). Le port et le dossier de données sont
// configurables via les variables d'environnement PORT et HECTOR_DATA_DIR.

const { createApp } = require('./app')
const { getDb } = require('./utils/database')

const PORT = Number(process.env.PORT || 3001)
const HOST = '127.0.0.1'

// Ouvre la base au démarrage pour faire remonter toute erreur d'I/O ou d'ABI
// immédiatement plutôt qu'à la première requête.
getDb()
// Anciens serveurs MCP de l'onglet « Outils du chat » : enregistrés comme connecteurs.
try { require('./utils/connectors/store').migrateOnStartup() } catch (err) { console.warn('[connecteurs] migration impossible :', err.message) }

const app = createApp()

const server = app.listen(PORT, HOST, () => {
  console.log(`[hector-server] à l'écoute sur http://${HOST}:${PORT}`)
  // Le navigateur intégré refuse d'ouvrir l'API d'Hector elle-même (port d'écoute réel).
  try { require('./utils/code/browser/url-policy').registerServerPort(server.address()?.port || PORT) } catch { /* navigateur facultatif */ }
  // Tâches planifiées du chat : vérification toutes les 30 s, échéances manquées rattrapées.
  try { require('./utils/schedules').start() } catch (err) { console.warn('[hector-server] tâches planifiées indisponibles :', err.message) }
  // Liste des applications pour les mentions « @ » (PowerShell, quelques secondes) : préparée
  // en arrière-plan, sans retarder le démarrage.
  require('./utils/idleMemory').active()
  setTimeout(() => { try { require('./utils/mentions').warmApps() } catch { /* facultatif */ } }, 15000).unref()
})

// Arrêt propre lorsque Electron termine le processus enfant.
function shutdown() {
  // Flux SSE de la fenêtre d'Hector fermé (sinon il retient server.close) ; Edge sans fenêtre
  // et serveurs de dev sont arrêtés à la sortie du processus (crochets 'exit').
  try { require.cache[require.resolve('./utils/code/browser')] && require('./utils/code/browser').host.close() } catch { /* navigateur jamais chargé */ }
  // Flux SSE du terminal intégré fermés ; ses shells sont tués à la sortie du processus.
  try { require.cache[require.resolve('./utils/code/terminal')] && require('./utils/code/terminal').closeStreams() } catch { /* terminal jamais chargé */ }
  server.close(() => process.exit(0))
  // Filet de sécurité si des connexions SSE traînent.
  setTimeout(() => process.exit(0), 2000).unref()
}
process.on('SIGTERM', shutdown)
process.on('SIGINT', shutdown)
