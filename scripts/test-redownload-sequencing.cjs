const fs = require('fs')
const path = require('path')
const ts = require('typescript')

const source = fs.readFileSync(
  path.join(__dirname, '..', 'src', 'store', 'downloadSlice.ts'),
  'utf8',
)

// Find the action itself; unrelated queue actions may move into another slice.
const file = ts.createSourceFile('downloadSlice.ts', source, ts.ScriptTarget.Latest)
function findRedownload(node) {
  if (ts.isPropertyAssignment(node) && node.name.getText(file) === 'redownloadFile') return node
  return ts.forEachChild(node, findRedownload)
}
const action = findRedownload(file)
if (!action) throw new Error('Unable to locate redownloadFile implementation')

const implementation = action.getText(file)
const awaitIndex = implementation.indexOf("await invoke('reset_download_for_redownload'")
const deleteIndex = implementation.indexOf('delete tasks[taskId]')
const queueIndex = implementation.indexOf('await get().addToDownloadQueue')

if (!implementation.startsWith('redownloadFile: async')) {
  throw new Error('redownloadFile must be asynchronous')
}
if (awaitIndex < 0) {
  throw new Error('redownloadFile must await backend cleanup')
}
if (!implementation.includes('repoId: task.repoId')) {
  throw new Error('redownloadFile must pass repoId to backend cleanup')
}
if (queueIndex < awaitIndex) {
  throw new Error('the confirmed requeue must happen after cleanup succeeds')
}
if (deleteIndex >= 0 && deleteIndex < queueIndex) {
  throw new Error('the existing task must not be removed before the backend accepts the requeue')
}

console.log('redownload sequencing regression passed')
