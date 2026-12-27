const fs = require('node:fs')
const path = require('node:path')

const lock = fs.readFileSync(path.join(__dirname, '../../src-tauri/Cargo.lock'), 'utf8')
const packages = lock.split('[[package]]').slice(1).map(entry => ({
  name: /^name = "([^"]+)"$/m.exec(entry)?.[1],
  version: /^version = "([^"]+)"$/m.exec(entry)?.[1],
  source: /^source = "([^"]+)"$/m.exec(entry)?.[1],
}))

function lockedCrates(name) {
  return packages.filter(pkg => pkg.name === name)
}

module.exports = { lockedCrates }
