# mini-facture

Factures texte (Node.js, sans dépendance). Les montants sont des entiers en centimes, pour
éviter les erreurs d'arrondi des nombres flottants.

## API

- `toCents(euros)` (src/money.js) : convertit un montant en euros en centimes entiers.
- `sumCents(values)` (src/money.js) : additionne des montants en centimes.
- `applyVat(cents, rate = 0.2)` (src/money.js) : ajoute la TVA, arrondie au centime.
- `renderInvoice(items, { vatRate })` (src/invoice.js) : facture texte, une ligne par
  article (`{ label, unitCents, qty }`) puis le total TTC.

## Tests

`node test.js`
