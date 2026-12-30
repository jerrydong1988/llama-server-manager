const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const root = path.resolve(__dirname, '..')
const read = name => fs.readFileSync(path.join(root, name), 'utf8')
const cargo = read('src-tauri/Cargo.toml')
const { lockedCrates } = require('./lib/locked-crates.cjs')
// Inspect every copy, even when the host running this gate is Windows.
const singleInstance = 'tauri-plugin-single-instance-2.4.2'
assert.ok(cargo.includes(`path = "vendor/${singleInstance}"`))
const zbus = lockedCrates('zbus')
assert.ok(zbus.length, 'The Linux single-instance plugin must retain its D-Bus transport')
for (const entry of zbus) {
  const version = /^(\d+)\.(\d+)\.(\d+)$/.exec(entry.version)
  assert.ok(version && Number(version[1]) === 6 && Number(version[2]) >= 10,
    'RUSTSEC-2026-0740 requires zbus 6.10 or later in the reviewed 6.x series')
}

// Recheck the upstream replacements on all targets, including the dev dependencies.
for (const [name, series] of Object.entries({
  glib: '0.22', 'glib-macros': '0.22', gtk: '0.19', 'gtk3-macros': '0.19',
  urlpattern: '0.6', tao: '0.38',
})) {
  const copies = lockedCrates(name)
  assert.ok(copies.length, `Missing reviewed dependency ${name}`)
  for (const { version, source } of copies) {
    assert.equal(source, 'registry+https://github.com/rust-lang/crates.io-index')
    assert.ok(version.startsWith(`${series}.`), `Review ${name} ${version} before changing the supported series`)
  }
}
for (const name of ['chrono', 'proc-macro-error', 'proc-macro-error2', 'unic-char-range', 'unic-char-property', 'unic-common', 'unic-ucd-version', 'unic-ucd-ident']) {
  assert.equal(lockedCrates(name).length, 0, `${name} must not return to the dependency graph`)
}
console.log('Reviewed dependency checks passed.')
