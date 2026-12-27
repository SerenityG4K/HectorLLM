'use strict'

/**
 * Un programme gardé en marche pendant une dictée : son modèle reste chargé, un extrait se
 * transcrit en une fraction de seconde.
 *
 * parakeet-cli transcrit l'un après l'autre les fichiers de sa ligne de commande et ne lit chacun
 * qu'à son tour. Avant chaque extrait, on lui en donne un faux, un tube nommé (`gate`) : il attend
 * dessus, modèle chargé, jusqu'à ce qu'on le ferme, une fois l'extrait écrit sur le disque. Il
 * annonce le fichier suivant sur la sortie d'erreur : l'extrait est alors fini.
 *
 * Si Hector s'arrête net, les tubes disparaissent avec lui et le programme se termine de lui-même.
 */

const fsp = require('node:fs/promises')
const net = require('node:net')
const path = require('node:path')
const crypto = require('node:crypto')
const { spawn } = require('node:child_process')

/** Extraits par processus : une ligne de commande de Windows a 32 767 caractères au plus. */
const JOBS = 200

class WarmProgram {
  /** `args` : ligne de commande sans les fichiers ; `cwd` : dossier qui contient `tmp/`. */
  constructor({ command, args, cwd, onSpawn, onClose }) {
    this.id = `${process.pid}-${crypto.randomBytes(6).toString('hex')}`
    this.cwd = cwd
    this.next = 0
    this.gates = new Map()
    this.stderr = Buffer.alloc(0)
    this.waiting = null
    this.closed = false
    /** Extrait en cours sur le disque : effacé aussi si Hector se ferme maintenant. */
    this.onDisk = []
    const files = []
    for (let i = 0; i < JOBS; i++) files.push(this.gate(i), this.wav(i))
    this.open(0)
    try {
      this.child = spawn(command, [...args, ...files, this.gate(JOBS)], { cwd, windowsHide: true, stdio: ['ignore', 'ignore', 'pipe'] })
    } catch (err) {
      this.gates.get(0).close()
      throw err
    }
    onSpawn?.(this.child, this.onDisk)
    this.child.stderr.on('data', (chunk) => {
      this.stderr = Buffer.concat([this.stderr, chunk])
      this.waiting?.check()
    })
    this.done = new Promise((resolve) => {
      const end = () => {
        if (this.closed) return
        this.closed = true
        for (const g of this.gates.values()) g.close()
        this.gates.clear()
        this.waiting?.fail(new Error('Le programme s’est arrêté.'))
        onClose?.(this)
        resolve()
      }
      this.child.on('error', end)
      this.child.on('close', end)
    })
  }

  gate(i) { return `\\\\.\\pipe\\hector-voix-${this.id}-${i}` }
  wav(i) { return `tmp/${this.id}-${i}.wav` }
  get usable() { return !this.closed && this.next < JOBS }

  /** Prépare un tube avant que le programme n'y arrive : absent, il passerait au fichier suivant. */
  open(i) {
    let arrived
    const reached = new Promise((resolve) => { arrived = resolve })
    const sockets = []
    const server = net.createServer((socket) => {
      socket.on('error', () => {})
      sockets.push(socket)
      arrived()
    })
    server.on('error', () => this.stop())
    server.listen(this.gate(i))
    this.gates.set(i, { reached, close: () => { arrived(); server.close(); for (const s of sockets) s.destroy() } })
  }

  /** Transcrit un extrait ; rend ce que le programme a écrit pour lui sur la sortie d'erreur. */
  async run(wav, timeoutMs) {
    if (!this.usable) throw new Error('Le programme s’est arrêté.')
    const i = this.next++
    const file = path.join(this.cwd, this.wav(i))
    const timer = setTimeout(() => this.stop(), timeoutMs)
    try {
      await this.gates.get(i).reached
      if (this.closed) throw new Error('Le programme s’est arrêté.')
      this.onDisk[0] = file
      await fsp.writeFile(file, wav)
      this.open(i + 1)
      const written = this.until(this.wav(i), this.gate(i + 1))
      this.gates.get(i).close()
      this.gates.delete(i)
      return await written
    } finally {
      clearTimeout(timer)
      await fsp.rm(file, { force: true, maxRetries: 10, retryDelay: 50 }).catch(() => {})
    }
  }

  /** Attend que le programme annonce le fichier `to`, et rend ce qu'il a écrit depuis `from`. */
  until(from, to) {
    return new Promise((resolve, reject) => {
      const line = (name) => Buffer.from(`Processing file: ${name}`)
      this.waiting = {
        check: () => {
          const end = this.stderr.indexOf(line(to))
          if (end < 0) return
          const start = this.stderr.indexOf(line(from))
          const text = this.stderr.subarray(Math.max(0, start), end)
          this.stderr = this.stderr.subarray(end)
          this.waiting = null
          resolve(text)
        },
        fail: (err) => { this.waiting = null; reject(err) },
      }
      this.waiting.check()
    })
  }

  /** Arrête le programme ; tenu quand il est vraiment terminé (son modèle n'est plus ouvert). */
  stop() {
    try { this.child.kill('SIGKILL') } catch { /* déjà terminé */ }
    return this.done
  }
}

module.exports = { WarmProgram, JOBS }
