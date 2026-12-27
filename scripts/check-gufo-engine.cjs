// Compare an explicitly selected local installation with the reviewed Windows contract.
const { execFileSync } = require('node:child_process')
const fs = require('node:fs')
const path = require('node:path')
const baseline = require('./fixtures/engine-help/gufo-providers.json')

function options(help) {
  const result = new Map()
  let current
  for (const line of help.split(/\r?\n/)) {
    const match = /^ {0,8}((?:-[a-z],\s*)?--[a-z][a-z0-9-]*)(.*)$/i.exec(line)
    if (match) {
      current = match[1].match(/--[a-z][a-z0-9-]*/i)[0]
      result.set(current, line.trim().replace(/\s+/g, ' '))
    } else if (current && /^\s+\S/.test(line)) {
      result.set(current, result.get(current) + ' ' + line.trim().replace(/\s+/g, ' '))
    } else {
      current = undefined
    }
  }
  return result
}

function compare(executable) {
  const run = (...args) => execFileSync(executable, args, { encoding: 'utf8', windowsHide: true, timeout: 10000, maxBuffer: 1024 * 1024 })
  const previous = options(fs.readFileSync(path.join(__dirname, 'fixtures/engine-help', baseline.textFixture), 'utf8'))
  const current = options(run('serve', 'llm', '--help'))
  if (!previous.size || !current.size) throw new Error('Missing Gufo LLM option declarations')
  const diagnostic = JSON.parse(run('diagnose', '--section', 'extensions', '--json'))
  const help = run('serve', '--help').split(/Commands:\r?\n/)[1]?.split(/\r?\nOptions:/)[0] || ''
  const commands = [...help.matchAll(/^[ \t]+([a-z][a-z0-9-]*)[ \t]+/gm)].map(m => m[1]).sort()
  const providers = diagnostic.providers.filter(p => p.available).map(p => p.id).sort()
  const added = (all, before) => all.filter(name => !before.includes(name)).sort()
  return {
    added: added([...current.keys()], [...previous.keys()]), removed: added([...previous.keys()], [...current.keys()]),
    changed: [...current.keys()].filter(key => previous.has(key) && current.get(key) !== previous.get(key)).sort(),
    providersAdded: added(providers, baseline.providers), providersRemoved: added(baseline.providers, providers),
    commandsAdded: added(commands, baseline.commands), commandsRemoved: added(baseline.commands, commands),
    apiChange: diagnostic.extensionApiVersion === baseline.extensionApiVersion ? [] : [baseline.extensionApiVersion, diagnostic.extensionApiVersion],
  }
}

try {
  if (process.argv.length !== 3) throw new Error('Usage: npm run check:gufo-engine -- <path to gufo executable>')
  const diff = compare(fs.realpathSync(process.argv[2]))
  console.log(JSON.stringify({ baseline: baseline.commit, ...diff }, null, 2))
  if (Object.values(diff).some(items => items.length)) process.exitCode = 1
} catch (error) { console.error(error.message); process.exitCode = 1 }
