'use strict'

// Catalogue des connecteurs proposés dans Réglages › Connecteurs › Ajouter : serveurs MCP
// distants officiels (adresses vérifiées sur la documentation des éditeurs en décembre 2026).
//
// auth :
//   - « oauth »        : connexion du compte dans le navigateur (enregistrement automatique
//                        du client, aucune configuration) ;
//   - « oauth-client » : OAuth, mais le service n'accepte que les applications qu'on y a
//                        déclarées : l'utilisateur crée un client chez l'éditeur (adresse de
//                        retour de HectorLLM) et colle son identifiant et son secret ;
//   - « token »        : clé ou jeton d'API dans un en-tête (`header`, `prefix`) ;
//   - « google »       : compte Google, avec l'accès Google configuré une fois pour tous les
//                        services Google (settings.connectorApps.google, voir oauth.js) ;
//   - « none »         : public, sans compte.
// Une entrée « oauth » qui accepte aussi une clé le dit dans `alternative`. `oauth` fixe la
// portée demandée (sinon le serveur propose toutes les siennes) et l'application partagée.

const ENTRIES = [
  // Connexion du compte (OAuth, sans configuration)
  { id: 'notion', name: 'Notion', url: 'https://mcp.notion.com/mcp', auth: 'oauth', category: 'Productivité', description: 'Pages, bases de données et recherche dans votre espace Notion.', docs: 'https://developers.notion.com/guides/mcp/get-started-with-mcp' },
  { id: 'linear', name: 'Linear', url: 'https://mcp.linear.app/mcp', auth: 'oauth', category: 'Développement', description: 'Tickets, projets et cycles Linear.', docs: 'https://linear.app/docs/mcp', alternative: { header: 'Authorization', prefix: 'Bearer ' } },
  { id: 'atlassian', name: 'Atlassian (Jira, Confluence)', url: 'https://mcp.atlassian.com/v2/mcp', auth: 'oauth', category: 'Productivité', description: 'Tickets Jira et pages Confluence.', docs: 'https://support.atlassian.com/atlassian-rovo-mcp-server/' },
  { id: 'sentry', name: 'Sentry', url: 'https://mcp.sentry.dev/mcp', auth: 'oauth', category: 'Développement', description: 'Erreurs, problèmes et traces de vos projets Sentry.', docs: 'https://mcp.sentry.dev' },
  { id: 'supabase', name: 'Supabase', url: 'https://mcp.supabase.com/mcp', auth: 'oauth', category: 'Développement', description: 'Projets Supabase, base Postgres et requêtes SQL.', docs: 'https://supabase.com/docs/guides/getting-started/mcp', alternative: { header: 'Authorization', prefix: 'Bearer ' } },
  { id: 'neon', name: 'Neon', url: 'https://mcp.neon.tech/mcp', auth: 'oauth', category: 'Développement', description: 'Bases Postgres serverless et leurs branches.', docs: 'https://neon.com/docs/ai/neon-mcp-server', alternative: { header: 'Authorization', prefix: 'Bearer ' } },
  { id: 'cloudflare', name: 'Cloudflare', url: 'https://mcp.cloudflare.com/mcp', auth: 'oauth', category: 'Développement', description: 'L’API Cloudflare : comptes, domaines, Workers.', docs: 'https://developers.cloudflare.com/agents/model-context-protocol/mcp-servers-for-cloudflare/', alternative: { header: 'Authorization', prefix: 'Bearer ' } },
  { id: 'netlify', name: 'Netlify', url: 'https://mcp.netlify.com/mcp', auth: 'oauth', category: 'Développement', description: 'Sites et déploiements Netlify.', docs: 'https://docs.netlify.com/build/build-with-ai/netlify-mcp-server/' },
  { id: 'stripe', name: 'Stripe', url: 'https://mcp.stripe.com', auth: 'oauth', category: 'Commerce', description: 'Paiements, facturation et documentation Stripe.', docs: 'https://docs.stripe.com/mcp' },
  { id: 'intercom', name: 'Intercom', url: 'https://mcp.intercom.com/mcp', auth: 'oauth', category: 'Relation client', description: 'Conversations et contacts Intercom.', docs: 'https://developers.intercom.com/docs/guides/mcp', alternative: { header: 'Authorization', prefix: 'Bearer ' } },
  { id: 'airtable', name: 'Airtable', url: 'https://mcp.airtable.com/mcp', auth: 'oauth', category: 'Productivité', description: 'Bases et enregistrements Airtable.', docs: 'https://support.airtable.com/docs/using-the-airtable-mcp-server' },
  { id: 'todoist', name: 'Todoist', url: 'https://ai.todoist.net/mcp', auth: 'oauth', category: 'Productivité', description: 'Tâches et projets Todoist.', docs: 'https://www.todoist.com/help/articles/connect-todoist-to-an-ai-assistant-xMSzFfHng' },
  { id: 'clickup', name: 'ClickUp', url: 'https://mcp.clickup.com/mcp', auth: 'oauth', category: 'Productivité', description: 'Tâches et documents ClickUp.', docs: 'https://developer.clickup.com/docs/connect-an-ai-assistant-to-clickups-mcp-server' },
  { id: 'monday', name: 'monday.com', url: 'https://mcp.monday.com/mcp', auth: 'oauth', category: 'Productivité', description: 'Tableaux et éléments monday.com (l’administrateur du compte peut devoir approuver).', docs: 'https://developer.monday.com/api-reference/docs/mcp-dynamic-client-registration', alternative: { header: 'Authorization', prefix: 'Bearer ' } },
  { id: 'zapier', name: 'Zapier', url: 'https://mcp.zapier.com/api/v1/connect', auth: 'oauth', category: 'Automatisation', description: 'Les actions de vos applications reliées à Zapier.', docs: 'https://docs.zapier.com/mcp/get-started/authentication' },
  { id: 'canva', name: 'Canva', url: 'https://mcp.canva.com/mcp', auth: 'oauth', category: 'Création', description: 'Créer et modifier des designs Canva.', docs: 'https://www.canva.dev/docs/mcp/' },
  { id: 'miro', name: 'Miro', url: 'https://mcp.miro.com', auth: 'oauth', category: 'Création', description: 'Tableaux blancs et diagrammes Miro.', docs: 'https://developers.miro.com/docs/miro-mcp' },
  { id: 'webflow', name: 'Webflow', url: 'https://mcp.webflow.com/mcp', auth: 'oauth', category: 'Création', description: 'Sites et contenus CMS Webflow.', docs: 'https://developers.webflow.com/mcp/reference/getting-started' },
  { id: 'wix', name: 'Wix', url: 'https://mcp.wix.com/mcp', auth: 'oauth', category: 'Création', description: 'Sites, API et documentation Wix.', docs: 'https://dev.wix.com/docs/sdk/articles/use-the-wix-mcp/about-the-wix-mcp' },

  // Public, sans compte
  { id: 'deepwiki', name: 'DeepWiki', url: 'https://mcp.deepwiki.com/mcp', auth: 'none', category: 'Documentation', description: 'Questions sur les dépôts GitHub publics.', docs: 'https://docs.devin.ai/work-with-devin/deepwiki-mcp' },
  { id: 'context7', name: 'Context7', url: 'https://mcp.context7.com/mcp', auth: 'none', category: 'Documentation', description: 'Documentation à jour des bibliothèques de code.', docs: 'https://context7.com/docs/resources/all-clients', alternative: { header: 'Authorization', prefix: 'Bearer ' } },
  { id: 'microsoft-learn', name: 'Microsoft Learn', url: 'https://learn.microsoft.com/api/mcp', auth: 'none', category: 'Documentation', description: 'Documentation et exemples de code Microsoft.', docs: 'https://learn.microsoft.com/en-us/training/support/mcp' },
  { id: 'cloudflare-docs', name: 'Documentation Cloudflare', url: 'https://docs.mcp.cloudflare.com/mcp', auth: 'none', category: 'Documentation', description: 'Recherche dans la documentation Cloudflare.', docs: 'https://developers.cloudflare.com/agents/model-context-protocol/mcp-servers-for-cloudflare/' },
  { id: 'huggingface', name: 'Hugging Face', url: 'https://huggingface.co/mcp', auth: 'none', category: 'IA', description: 'Modèles, jeux de données et Spaces (lecture seule sans compte).', docs: 'https://github.com/huggingface/hf-mcp-server', alternative: { header: 'Authorization', prefix: 'Bearer ' } },
  { id: 'exa', name: 'Exa', url: 'https://mcp.exa.ai/mcp', auth: 'none', category: 'Recherche', description: 'Recherche et lecture web (offre gratuite limitée, clé facultative).', docs: 'https://docs.exa.ai/reference/exa-mcp', alternative: { header: 'x-api-key', prefix: '' } },

  // Clé ou jeton d'API
  { id: 'github', name: 'GitHub', url: 'https://api.githubcopilot.com/mcp/', auth: 'token', header: 'Authorization', prefix: 'Bearer ', tokenLabel: 'Jeton d’accès personnel GitHub', category: 'Développement', description: 'Dépôts, tickets et demandes de fusion GitHub.', docs: 'https://github.com/github/github-mcp-server' },
  { id: 'google-maps', name: 'Google Maps', url: 'https://mapstools.googleapis.com/mcp', auth: 'token', header: 'X-Goog-Api-Key', prefix: '', tokenLabel: 'Clé d’API Google Maps', category: 'Services', description: 'Lieux et itinéraires Google Maps.', docs: 'https://developers.google.com/maps/ai/grounding-lite' },

  // OAuth avec un client déclaré chez l'éditeur
  { id: 'asana', name: 'Asana', url: 'https://mcp.asana.com/v2/mcp', auth: 'oauth-client', category: 'Productivité', description: 'Tâches et projets Asana (créez une application MCP dans la console développeur Asana).', docs: 'https://developers.asana.com/docs/integrating-with-asanas-mcp-server' },
  { id: 'hubspot', name: 'HubSpot', url: 'https://mcp.hubspot.com', auth: 'oauth-client', category: 'Relation client', description: 'CRM HubSpot (créez un « MCP connector » dans HubSpot).', docs: 'https://developers.hubspot.com/docs/apps/developer-platform/build-apps/create-a-custom-mcp-connector' },
  { id: 'box', name: 'Box', url: 'https://mcp.box.com', auth: 'oauth-client', category: 'Fichiers', description: 'Fichiers et Box AI (client créé par l’administrateur Box).', docs: 'https://developer.box.com/guides/box-mcp/remote/' },

  // Google (serveurs MCP officiels de Google Workspace : un accès Google pour tous)
  { id: 'gmail', name: 'Gmail', url: 'https://gmailmcp.googleapis.com/mcp/v1', auth: 'google', category: 'Google', description: 'Rechercher et lire vos messages, préparer des brouillons, ranger avec des libellés.', docs: 'https://developers.google.com/workspace/gmail/api/guides/configure-mcp-server',
    oauth: { app: 'google', scope: 'https://www.googleapis.com/auth/gmail.readonly https://www.googleapis.com/auth/gmail.compose https://www.googleapis.com/auth/gmail.modify' } },
  { id: 'google-drive', name: 'Google Drive', url: 'https://drivemcp.googleapis.com/mcp/v1', auth: 'google', category: 'Google', description: 'Chercher, lire et créer des fichiers dans votre Drive.', docs: 'https://developers.google.com/workspace/guides/configure-mcp-servers',
    oauth: { app: 'google', scope: 'https://www.googleapis.com/auth/drive' } },
  { id: 'google-calendar', name: 'Google Agenda', url: 'https://calendarmcp.googleapis.com/mcp/v1', auth: 'google', category: 'Google', description: 'Vos agendas et événements : consulter, créer, modifier.', docs: 'https://developers.google.com/workspace/guides/configure-mcp-servers',
    oauth: { app: 'google', scope: 'https://www.googleapis.com/auth/calendar' } },
]

let override = null

function entries() {
  return override || ENTRIES
}

function catalog() {
  return entries().map((e) => ({ ...e, ...(e.oauth ? { oauth: { ...e.oauth } } : {}) }))
}

function entry(id) {
  return entries().find((e) => e.id === id) || null
}

/** Remplace le catalogue (serveur de test des interfaces) ; null rétablit le vrai. */
function _setEntries(list) {
  override = Array.isArray(list) ? list : null
}

module.exports = { catalog, entry, _setEntries }
