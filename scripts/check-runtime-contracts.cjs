// Flat IPC records only. Reject unfamiliar Rust/serde syntax rather than silently
// accepting a type that cannot be checked by this small release guard.
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const ts = require('typescript')
const read = file => fs.readFileSync(path.join(__dirname, '..', file), 'utf8')
const file = ts.createSourceFile('types.ts', read('src/store/types.ts'), ts.ScriptTarget.Latest, true)

function wireType(type) {
  const option = /^Option<(.+)>$/.exec(type)
  if (option) return wireType(option[1]) + ' | null'
  const vec = /^Vec<(.+)>$/.exec(type)
  if (vec) return wireType(vec[1]) + '[]'
  if (/^(?:[iu](?:8|16|32|64|size)|f32|f64)$/.test(type)) return 'number'
  if (type === 'String') return 'string'
  if (type === 'bool') return 'boolean'
  assert.match(type, /^(MsFileEntry|PersistedQueueEntry)$/)
  return type
}

function verify(name, module) {
  const rust = read('src-tauri/src/' + module + '.rs').replaceAll('\r', '')
  const start = rust.indexOf('struct ' + name + ' {')
  assert.ok(start >= 0, name)
  const attributes = rust.slice(rust.lastIndexOf('#[derive', start), start)
  const camel = attributes.includes('rename_all = "camelCase"')
  assert.doesNotMatch(attributes.replace('#[serde(rename_all = "camelCase")]', ''), /#\[serde/)
  const fields = rust.slice(rust.indexOf('{', start) + 1, rust.indexOf('\n}', start))
  const expected = {}
  for (const raw of fields.split('\n')) {
    const line = raw.replace(/\/\/.*$/, '').trim()
    if (!line || /^#\[serde\(default(?: = "[^"]+")?\)\]$/.test(line)) continue
    const field = /^pub (\w+): (.+),$/.exec(line)
    assert.ok(field, name + ' unsupported field ' + line)
    const key = camel ? field[1].replace(/_(\w)/g, (_, c) => c.toUpperCase()) : field[1]
    expected[key] = wireType(field[2])
  }
  const declaration = file.statements.find(node => ts.isInterfaceDeclaration(node) && node.name.text === name)
  assert.ok(declaration && !declaration.heritageClauses, name)
  // Optional TS properties are allowed for older payloads, but a present null
  // and an absent property are different on the wire.
  const actual = Object.fromEntries(declaration.members.map(member => [member.name.text, member.type.getText(file)]))
  assert.deepEqual(actual, expected, name + ' IPC contract drift')
}
verify('SystemMetrics', 'models')
verify('MsFileEntry', 'models')
verify('PersistedQueueEntry', 'models')
verify('DownloadManagerSnapshot', 'commands/download')
verify('UsageHealth', 'commands/usage_health')
console.log('Runtime contracts passed: monitoring, file, download queue, snapshot and writer health.')
