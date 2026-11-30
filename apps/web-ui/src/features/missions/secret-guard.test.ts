import { describe, expect, it } from 'vitest';
import { hasSecretShape, isSensitiveInputKey, isVaultRef } from './PlaybookRunner';

interface GuardVectors {
  sensitive_keys: { positive: string[]; negative: string[] };
  secret_values: { positive: string[]; negative: string[] };
  authorization_intake: { positive: string[]; negative: string[] };
  vault_references: { valid: string[]; invalid: string[] };
}

async function loadVectors(): Promise<GuardVectors> {
  const { readFileSync } = await import('node:fs');
  return JSON.parse(readFileSync('../../docs/testing/playbook-secret-guard-vectors.json', 'utf8')) as GuardVectors;
}

describe('shared playbook secret guard vectors', () => {
  it('matches the documented sensitive-key tokenization vectors', async () => {
    const vectors = await loadVectors();
    for (const key of vectors.sensitive_keys.positive) expect(isSensitiveInputKey(key), key).toBe(true);
    for (const key of vectors.sensitive_keys.negative) expect(isSensitiveInputKey(key), key).toBe(false);
  });

  it('matches the documented built-in secret-shape vectors', async () => {
    const vectors = await loadVectors();
    for (const value of vectors.secret_values.positive) expect(hasSecretShape(value), value).toBe(true);
    for (const value of vectors.secret_values.negative) expect(hasSecretShape(value), value).toBe(false);
  });

  it('matches the strict documented authorization intake vectors', async () => {
    const vectors = await loadVectors();
    for (const value of vectors.authorization_intake.positive) expect(hasSecretShape(value), value).toBe(true);
    for (const value of vectors.authorization_intake.negative) expect(hasSecretShape(value), value).toBe(false);
  });

  it('matches the documented vault-reference grammar vectors', async () => {
    const vectors = await loadVectors();
    for (const reference of vectors.vault_references.valid) expect(isVaultRef(reference), reference).toBe(true);
    for (const reference of vectors.vault_references.invalid) expect(isVaultRef(reference), reference).toBe(false);
  });
});
