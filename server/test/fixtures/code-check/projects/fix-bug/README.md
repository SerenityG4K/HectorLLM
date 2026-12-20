# petites-stats

Statistiques descriptives sur des listes de nombres, sans dépendance.

```js
const { mean, median, percentile, range } = require('./src')

median([3, 1, 2]) // 2
percentile([15, 20, 35, 40, 50], 90) // 46
```

Tests : `node test.js` (ou `npm test`).
