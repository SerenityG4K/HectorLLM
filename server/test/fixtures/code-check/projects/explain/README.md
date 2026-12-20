# api-inscription

API HTTP minimale d'inscription (Node.js, sans dépendance).

- `POST /api/signup` `{ name, email, password }` → 201 `{ id, email, name }`
- `GET /api/health` → 200 `{ ok: true, uptime }`

Démarrer : `node src/server.js` (port 3000 par défaut, ou variable `PORT`).
