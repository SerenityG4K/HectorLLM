'use strict'

// GET /api/health : sonde de disponibilité.
module.exports = async function health() {
  return { status: 200, payload: { ok: true, uptime: Math.round(process.uptime()) } }
}
