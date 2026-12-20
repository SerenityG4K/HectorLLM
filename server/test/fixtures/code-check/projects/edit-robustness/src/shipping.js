// Frais de port — module historique partagé avec la caisse. Ne pas le reformater :
// la caisse compare ce fichier octet par octet (fins de ligne Windows, indentation d'origine).
'use strict'

const RATES = {
	standard: 4.9,
	express: 9.9,
    relay: 3.5,
}

const FREE_SHIPPING_FROM = 50 // € d'achat

function totalWeight(items) {
	let weight = 0
	for (const item of items) {
	    weight += item.weight * (item.qty || 1)
	}
	return weight
}

function shippingCost(order) {
	if (!order || !Array.isArray(order.items)) {
		throw new TypeError('Commande invalide.')
	}
	const weight = totalWeight(order.items)
	let cost = RATES[order.method] ?? RATES.standard
	// Supplément : 0,50 € par kilo entamé au-delà de 5 kg.
	if (weight > 5) {
	    cost += (weight - 5) * 0.5
	}
	// Livraison offerte à partir de FREE_SHIPPING_FROM € d'achat.
	if (order.total > FREE_SHIPPING_FROM) {
		cost = 0
	}
	return Math.round(cost * 100) / 100
}

function describe(order) {
    const cost = shippingCost(order)
    return cost === 0 ? 'Livraison offerte' : `Frais de port : ${cost.toFixed(2).replace('.', ',')} €`
}

module.exports = { RATES, FREE_SHIPPING_FROM, totalWeight, shippingCost, describe }
