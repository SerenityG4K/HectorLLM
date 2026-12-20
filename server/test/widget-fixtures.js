'use strict'
// Explicit examples used by schema tests and the isolated UI preview.
const place = { name: 'Jardin du Luxembourg', latitude: 48.846, longitude: 2.337, address: 'Paris, France', url: 'https://www.openstreetmap.org/' }
const products = [{ name: 'Produit A', description: 'Exemple compact', price: '20 €', url: 'https://example.com/a' }, { name: 'Produit B', description: 'Exemple polyvalent', price: '30 €', url: 'https://example.com/b' }]
module.exports = {
  chart_display_v0: { title: 'Progression du projet', kind: 'line', x_label: 'Semaine', y_label: 'Tâches', series: [{ name: 'Terminées', points: [{ x: 1, y: 3 }, { x: 2, y: 8 }, { x: 3, y: 12 }] }] },
  quiz_display_v0: { title: 'Quiz de géographie', questions: [{ question: 'Quelle est la capitale de la France ?', choices: ['Lyon', 'Paris', 'Marseille'], correct_index: 1, explanation: 'Paris est la capitale française.' }, { question: 'Quel fleuve traverse Paris ?', choices: ['La Seine', 'La Loire'], correct_index: 0, explanation: 'La Seine traverse la capitale.' }] },
  recipe_display_v0: { title: 'Pâtes au citron', servings: 2, ingredients: [{ name: 'Pâtes', quantity: 200, unit: 'g' }, { name: 'Citron', quantity: 1, unit: '' }], steps: [{ title: 'Cuire', text: 'Faire cuire les pâtes.', timer_seconds: 2 }, { title: 'Assaisonner', text: 'Ajouter le citron et servir.' }] },
  translation_display_v0: { title: 'Traduction', source_language: 'Français', target_language: 'Anglais', source_text: 'Bonjour, comment allez-vous ?', translated_text: 'Hello, how are you?' },
  step_card_display_v0: { title: 'Préparer son projet', steps: [{ title: 'Créer', text: 'Choisir un nom.' }, { title: 'Commencer', text: 'Ajouter les premières notes.' }] },
  options_card_display_v0: { title: 'Organiser une pause', context: 'Quelques options selon votre disponibilité.', options: [{ title: 'Pause courte', description: 'Deux minutes au calme.', actions: ['Fermer les écrans', 'Prendre un verre d’eau'] }, { title: 'Sortie', description: 'Une promenade tranquille.', actions: ['Choisir un parcours court'] }] },
  comparison_card_display_v0: { title: 'Comparaison illustrative', products, criteria: [{ label: 'Format', values: ['Compact', 'Standard'] }, { label: 'Prix indicatif', values: ['20 €', '30 €'] }] },
  featured_card_display_v0: { title: 'Exemple de recommandation', product: products[0], reason: 'Adapté à un petit espace.' },
  product_carousel_display_v0: { title: 'Sélection illustrative', products },
  link_preview_display_v0: { title: 'Sources', links: [{ title: 'Documentation', url: 'https://example.com/', description: 'Exemple de lien vers une source.' }] },
  places_map_display_v0: { title: 'Promenade à Paris', places: [place, { ...place, name: 'Panthéon', latitude: 48.8462, longitude: 2.3464 }], route: [{ latitude: 48.846, longitude: 2.337 }, { latitude: 48.8462, longitude: 2.3464 }] },
  places_list_display_v0: { title: 'Lieu à visiter', places: [place] },
  itinerary_display_v0: { title: 'Deux jours à Paris', days: [{ label: 'Jour 1', items: [{ time: '10:00', title: 'Jardin', description: 'Promenade.', location: 'Paris' }] }, { label: 'Jour 2', items: [{ title: 'Musée', description: 'Visite culturelle.' }] }] },
  message_compose_v1: { title: 'Brouillons de message', variants: [{ label: 'Direct', subject: 'Rendez-vous', body: 'Bonjour,\nÊtes-vous disponible mardi ?\nMerci.' }, { label: 'Chaleureux', body: 'Bonjour !\nCe serait un plaisir de vous retrouver mardi.' }] },
  ask_user_input_v0: { question: 'Quel format préférez-vous ?', options: ['Réponse courte', 'Explication détaillée'] },
  visualize_show_widget: { title: 'Compteur interactif isolé', height: 200, html: '<h2>Explorons ensemble</h2><p>Un widget autonome dans votre chat.</p><button onclick="this.textContent=Number(this.textContent)+1">0</button>' },
}
