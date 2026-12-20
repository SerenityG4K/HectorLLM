'use strict'

// Émetteur de lignes pour les tests de l'outil Monitor (test/code-monitor.test.js).
//
//   node monitor-emitter.js lines <n> <pauseAfter> <pauseMs> <exitCode> [pidFile]
//       écrit « line 1 » … « line n » ; après la ligne n° pauseAfter, attend pauseMs ;
//       sort ensuite avec exitCode (PID écrit d'abord dans pidFile s'il est donné)
//   node monitor-emitter.js forever <intervalMs> <pidFile>
//       écrit son PID, puis « tick i » toutes les intervalMs (0 : silencieux), sans fin
//   node monitor-emitter.js long <chars>
//       une seule ligne de <chars> caractères, puis sortie 0
//   node monitor-emitter.js both
//       une ligne sur stdout, une sur stderr, puis sortie 0

const fs = require('node:fs')

const [mode, ...args] = process.argv.slice(2)
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

function writePid(file) {
  if (file) fs.writeFileSync(file, String(process.pid))
}

async function main() {
  switch (mode) {
    case 'lines': {
      const [n, pauseAfter, pauseMs, exitCode] = args.slice(0, 4).map(Number)
      writePid(args[4])
      for (let i = 1; i <= n; i++) {
        process.stdout.write(`line ${i}\n`)
        if (i === pauseAfter && pauseMs > 0) await sleep(pauseMs)
      }
      process.exitCode = exitCode
      return
    }
    case 'forever': {
      const interval = Number(args[0])
      writePid(args[1])
      let i = 0
      if (interval > 0) setInterval(() => process.stdout.write(`tick ${++i}\n`), interval)
      else setInterval(() => {}, 1000)
      return
    }
    case 'long':
      process.stdout.write(`${'x'.repeat(Number(args[0]))}\n`)
      return
    case 'both':
      process.stdout.write('out line\n')
      process.stderr.write('err line\n')
      return
    default:
      process.stderr.write(`unknown mode: ${mode}\n`)
      process.exitCode = 2
  }
}

main()
