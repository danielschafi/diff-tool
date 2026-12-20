// Run without arguments to list eligible issues. See GitHub issue #3.
import { execFileSync } from 'node:child_process'
import { pathToFileURL } from 'node:url'

const repo = 'danielschafi/diff-tool'
const prefix = 'gpui-task/'
const api = (path, body) => JSON.parse(execFileSync('gh', [
  'api', `repos/${repo}/${path}`,
  ...(body ? ['--method', 'POST', '--input', '-'] : []),
], { encoding: 'utf8', input: body && JSON.stringify(body), maxBuffer: 16_000_000, timeout: 30000 }))

export function ready(issues, refs) {
  const done = new Set(issues.filter(i => i.state === 'closed' && i.state_reason === 'completed').map(i => i.number))
  return issues.filter(i => {
    const labels = i.labels.map(l => l.name)
    if (i.state !== 'open' || !labels.includes('gpui-agent') || labels.some(l => ['gpui-human', 'gpui-gate', 'gpui-hold'].includes(l))) return false
    if (refs.some(r => r.ref === `refs/heads/${prefix}${i.number}`)) return false
    const requirements = /^\*\*Requires:\*\* (None|#\d+(?:, #\d+)*)\r?$/m.exec(i.body)?.[1]
    return requirements === 'None' || (requirements && requirements.split(', ').every(id => done.has(Number(id.slice(1)))))
  }).sort((a, b) => a.number - b.number)
}

export function claim(candidates, name, sha, request = api) {
  if (!/^[a-zA-Z0-9_-]{1,48}$/.test(name)) throw Error('Use a short unique agent name: letters, numbers, _ or -')
  for (const issue of candidates) {
    const branch = prefix + issue.number
    try {
      request('git/refs', { ref: `refs/heads/${branch}`, sha })
    } catch (err) {
      // A timeout could mean GitHub created our branch. Never claim another in that case.
      if (String(err.stderr).includes('422') && /reference already exists/i.test(String(err.stdout) + String(err.stderr))) continue
      throw err
    }
    console.log(`Reserved #${issue.number} for ${name}: ${branch} at ${sha}\n${issue.html_url}\n${issue.title}\n${issue.body}`)
    try {
      request(`issues/${issue.number}/comments`, { body: `Claimed by **${name}** on \`${branch}\` from ${sha}.` })
    } catch (err) {
      throw Error(`Branch reserved. Comment manually on #${issue.number}; do not claim again.`, { cause: err })
    }
    return issue.number
  }
  console.log('No unclaimed, unblocked agent tickets.')
}

if (process.argv[1] === '-' || (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href)) {
  const args = process.argv.slice(2)
  if (args.length && (args.length !== 2 || args[0] !== '--claim')) throw Error('Usage: node scripts/gpui/claim-next.mjs [--claim UNIQUE_NAME]')
  const issues = api('issues?labels=gpui-port&state=all&per_page=100')
  if (issues.length >= 100) throw Error('Queue needs pagination; ask the integrator to update the tool.')
  const candidates = ready(issues, api(`git/matching-refs/heads/${prefix}`))
  if (!args.length) {
    console.log(candidates.map(i => `#${i.number} ${i.title}`).join('\n') || 'No tickets ready.')
  } else {
    const pr = api('pulls/2')
    if (pr.state !== 'open' || pr.head.repo.full_name !== repo || pr.head.ref !== 'gpui/a1-browser-baseline') throw Error('Integration PR changed. Consult #3.')
    claim(candidates, args[1], pr.head.sha)
  }
}
