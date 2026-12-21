import { createHash, createHmac, randomBytes } from 'node:crypto';

export function repoId(repo: string) {
  return createHash('sha256').update(repo).digest('hex');
}

// Each managed server starts with a fresh random token. Never send it to a stale port.
export function serviceProof(token: string, repo: string, challenge: string) {
  return createHmac('sha256', token).update(`diff-tool:ssh:1:${repo}:${challenge}`).digest('hex');
}

export function challengeFor(token: string, repo: string) {
  const challenge = randomBytes(32).toString('hex');
  return { challenge, expected: serviceProof(token, repo, challenge) };
}
