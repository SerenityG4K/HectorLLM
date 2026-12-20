'use strict'
const { text, number, integer, list, object } = require('./schema')
const enabled = (s) => s.tools?.widgets === true
const title = text('Short user-facing title.', 200, { minLength: 1 })
const short = text('Text.', 2000)
const url = text('HTTP(S) URL of a source or product.', 2048)
const step = object({ title, text: short, timer_seconds: integer('Optional timer in seconds.', 1, 86400) }, ['title', 'text'])
const product = object({ name: title, description: short, price: text('Price with currency, if known.', 100), url, image: url }, ['name', 'description'])
const place = object({ name: title, latitude: number('Latitude.', -90, 90), longitude: number('Longitude.', -180, 180), address: short, description: short, url, photo: url, photoAttributions: list(object({ name: title, url }, ['name']), 10) }, ['name', 'latitude', 'longitude'])
const point = object({ x: number('X value.', -1e12, 1e12), y: number('Y value.', -1e12, 1e12), label: title }, ['x', 'y'])

const specifications = [
  ['chart_display_v0', 'Graphique', 'chart', { title, kind: { enum: ['line', 'bar', 'scatter'] }, series: list(object({ name: title, points: list(point, 200, { minItems: 1 }) }), 6, { minItems: 1 }), x_label: title, y_label: title }, ['title', 'kind', 'series']],
  ['quiz_display_v0', 'Quiz et flashcards', 'quiz', { title, questions: list(object({ question: title, choices: list(title, 5, { minItems: 2 }), correct_index: integer('Zero-based index of the correct choice.', 0, 4), explanation: short }), 30, { minItems: 1 }) }],
  ['recipe_display_v0', 'Recette', 'recipe', { title, servings: integer('Initial servings.', 1, 100), ingredients: list(object({ name: title, quantity: number('Quantity for the initial servings.', 0, 100000), unit: text('Unit.', 50) }), 50, { minItems: 1 }), steps: list(step, 30, { minItems: 1 }) }],
  ['translation_display_v0', 'Traduction', 'translation', { title, source_language: title, target_language: title, source_text: text('Original text.', 20000), translated_text: text('Translated text.', 20000) }],
  ['step_card_display_v0', 'Étapes', 'steps', { title, steps: list(step, 30, { minItems: 1 }) }],
  ['options_card_display_v0', 'Approches possibles', 'options', { title, context: short, options: list(object({ title, description: short, actions: list(short, 8, { minItems: 1 }) }), 6, { minItems: 2 }) }],
  ['comparison_card_display_v0', 'Comparatif', 'comparison', { title, products: list(product, 3, { minItems: 2 }), criteria: list(object({ label: title, values: list(short, 3, { minItems: 2 }) }), 15, { minItems: 1 }) }],
  ['featured_card_display_v0', 'Recommandation', 'featured', { title, product, reason: short }],
  ['product_carousel_display_v0', 'Sélection de produits', 'products', { title, products: list(product, 20, { minItems: 1 }) }],
  ['link_preview_display_v0', 'Liens', 'links', { title, links: list(object({ title, url, description: short, image: url }, ['title', 'url', 'description']), 10, { minItems: 1 }) }],
  ['places_map_display_v0', 'Carte', 'map', { title, places: list(place, 50, { minItems: 1 }), route: list(object({ latitude: number('Latitude.', -90, 90), longitude: number('Longitude.', -180, 180) }), 1000, { minItems: 2 }) }, ['title', 'places']],
  ['places_list_display_v0', 'Lieux', 'places', { title, places: list(place, 30, { minItems: 1 }) }],
  ['itinerary_display_v0', 'Itinéraire', 'itinerary', { title, days: list(object({ label: title, items: list(object({ time: text('Time.', 50), title, description: short, location: short }, ['title', 'description']), 20, { minItems: 1 }) }), 30, { minItems: 1 }) }],
  ['message_compose_v1', 'Brouillons', 'messages', { title, variants: list(object({ label: title, subject: title, body: text('Complete draft text. Nothing is sent.', 20000) }, ['label', 'body']), 6, { minItems: 1 }) }],
  ['ask_user_input_v0', 'Votre choix', 'ask', { question: title, options: list(title, 5, { minItems: 2, uniqueItems: true }) }],
]

const DESIGN = `HectorLLM widget design rules:
Use a compact responsive layout, French labels when the user speaks French, and accessible labels for every control.
Colors: background #fbfaf7, text #463f3a, secondary #6f665f, border #ddd9d0, accent #e0afa0.
Use system fonts, subtle 12px corners, clear focus states, and readable contrast. Avoid excessive animation.
Return a self-contained HTML or SVG fragment. Inline CSS and JavaScript are allowed ONLY inside the isolated widget.
No network, imports, external assets, forms submitting data, cookies, parent access, navigation or downloads.
Do not request secrets. Do not make claims about real actions from inside the widget. Use actual tools for actions.
Height must be 180–800px. Keep controls usable at 320px width. Prefer a native display tool when one matches the content.`

const tools = specifications.map(([name, label, type, properties, required]) => ({
  name, label, group: 'widgets', description: `Display an interactive ${type} widget in the chat. Supply structured data; no HTML.`,
  properties, required: required || Object.keys(properties), enabled, cache: false, halts: type === 'ask',
  execute: (args) => {
    if (type === 'quiz' && args.questions.some((q) => q.correct_index >= q.choices.length)) throw new Error('Une réponse correcte dépasse le nombre de choix.')
    if (type === 'comparison' && args.criteria.some((c) => c.values.length !== args.products.length)) throw new Error('Chaque critère doit avoir une valeur par produit.')
    return { widget: { type, ...args } }
  },
}))
tools.push(
  { name: 'read_me', label: 'Guide des widgets', group: 'widgets', description: 'Read design and isolation rules before calling visualize:show_widget.', properties: {}, enabled,
    execute: (_args, ctx) => { ctx.state.designRead = true; return { content: DESIGN } } },
  { name: 'visualize_show_widget', externalName: 'visualize:show_widget', label: 'Widget interactif', group: 'widgets',
    description: 'Render isolated interactive HTML or SVG. You MUST call read_me first in this turn. Wire name: visualize_show_widget.',
    properties: { title, html: text('Self-contained HTML/SVG fragment.', 100000, { minLength: 1 }), height: integer('Height in pixels.', 180, 800, { default: 400 }) }, required: ['title', 'html'], enabled, cache: false,
    execute: (args, ctx) => { if (!ctx.state.designRead) throw new Error('Appelez read_me avant visualize_show_widget.'); return { widget: { type: 'html', ...args } } } },
)
module.exports = { tools, DESIGN }
