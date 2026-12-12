// Check the two Ed25519 signatures in a Tauri prehashed minisign file using
// Node's built-in crypto. Never run a downloaded package or trust its comment
// before verifying the global signature over the signature and comment.
import { createHash, createPublicKey, verify } from 'node:crypto';
import { createReadStream, readFileSync } from 'node:fs';
import { join } from 'node:path';

function decode(value, size) {
  const bytes = Buffer.from(value, 'base64');
  if (bytes.toString('base64') !== value || (size && bytes.length !== size)) throw new Error();
  return bytes;
}

try {
  const [, , root, version, ...names] = process.argv;
  const publicText = decode(process.env.OPENSUI_UPDATER_PUBLIC_KEY).toString('utf8');
  const key = decode(publicText.split(/\r?\n/)[1], 42);
  const publicKey = createPublicKey({
    key: { kty: 'OKP', crv: 'Ed25519', x: key.subarray(10).toString('base64url') }, format: 'jwk',
  });
  if (names.length === 0 || !key.subarray(0, 2).equals(Buffer.from('Ed'))) throw new Error();
  for (const name of names) {
    const path = join(root, name);
    const signature = decode(readFileSync(path + '.sig', 'utf8').trim()).toString('utf8');
    const lines = signature.trimEnd().split(/\r?\n/);
    const data = decode(lines[1], 74);
    if (lines.length !== 4 || !lines[0].startsWith('untrusted comment: ')
        || !lines[2].startsWith('trusted comment: ') || !data.subarray(0, 2).equals(Buffer.from('ED'))
        || !data.subarray(2, 10).equals(key.subarray(2, 10))) throw new Error();
    const comment = lines[2].slice('trusted comment: '.length);
    const sig = data.subarray(10);
    const signed = Buffer.concat([sig, Buffer.from(comment)]);
    if (!verify(null, signed, publicKey, decode(lines[3], 64))
        || !/^timestamp:\d+\t/.test(comment)
        || comment.replace(/^timestamp:\d+\t/, '') !== `file:${name}\tversion:${version}`) throw new Error();
    const hash = createHash('blake2b512');
    for await (const chunk of createReadStream(path)) hash.update(chunk);
    if (!verify(null, hash.digest(), publicKey, sig)) throw new Error();
  }
} catch {
  console.error('The Tauri updater signatures could not be verified.');
  process.exitCode = 1;
}
