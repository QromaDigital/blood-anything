import { createHash } from 'node:crypto'
import { readSync, writeFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'

const readInput = () => {
  const fill = (buffer) => {
    for (let filled = 0; filled < buffer.length;) {
      let size
      try {
        size = readSync(0, buffer, filled, buffer.length - filled)
      }
      catch (error) {
        if (error.code === 'EAGAIN') continue
        if (error.code !== 'EOF') throw error
        size = 0
      }
      if (size === 0) throw new Error('the input of the bench driver was cut short')
      filled += size
    }
    return buffer
  }
  const line = []
  for (const byte = Buffer.alloc(1); fill(byte)[0] !== 10;) line.push(byte[0])
  const settings = JSON.parse(Buffer.from(line).toString('utf8'))
  const lines = fill(Buffer.alloc(settings.size)).toString('utf8').split('\n')
  return { ...settings, cases: lines.filter(l => l.trim()).map(l => JSON.parse(l)) }
}
// Consume the input before any port initialization runs.
const { result_key: resultKey, config, native: nativePath, out_path: outPath, min_ms: minMs, cases } = readInput()
const writeTimings = (timings) => {
  const report = JSON.stringify(timings)
  const seal = createHash('sha256').update(resultKey + report + resultKey).digest('hex')
  writeFileSync(outPath, `${seal}\n${report}`)
}
