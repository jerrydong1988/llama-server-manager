const installCommand = 'cargo install cargo-audit --version 0.22.2 --locked'
const auditCommand = 'cargo audit --file src-tauri/Cargo.lock'

function rustsecWorkflow(workflow) {
  const quality = workflow.match(/^  quality:\r?\n([\s\S]*?)(?=^  [\w-]+:|$(?![\s\S]))/m)?.[1]
  if (!quality) throw new Error('RustSec quality job is missing')
  if (/^\s+(?:if|continue-on-error):/m.test(quality)) {
    throw new Error('RustSec quality gate must run unconditionally and fail closed')
  }
  const steps = quality.split(/^      - name: /m)
  const run = name => {
    const step = steps.filter(s => s.split(/\r?\n/)[0] === name)
    if (step.length !== 1) throw new Error(`Expected one RustSec step: ${name}`)
    const commands = [...step[0].matchAll(/^        run: (.+)\r?$/gm)]
    if (commands.length !== 1) throw new Error(`Expected one direct RustSec command: ${name}`)
    return commands[0][1].trim()
  }
  const install = run('Install pinned Rust audit tool')
  const audit = run('Audit Rust dependencies')
  if (install !== installCommand) throw new Error('RustSec tool version and locked installation must stay pinned')
  if (quality.indexOf(installCommand) >= quality.indexOf(auditCommand)) {
    throw new Error('Install the pinned RustSec auditor before running it')
  }
  if (audit !== auditCommand) {
    throw new Error('RustSec must audit the full Tauri lockfile without exceptions or shell fallbacks')
  }
  return { advisories: [] }
}

module.exports = { rustsecWorkflow }
