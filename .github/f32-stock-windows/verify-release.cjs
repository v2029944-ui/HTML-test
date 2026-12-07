'use strict';

const fs = require('node:fs');
const crypto = require('node:crypto');

const published = {
  tag: 'tauri-v1.13.16',
  commit: '518ed99481f275974fde6cccb2927d5ddc6a88fa',
  releaseId: 470541520,
  exeId: 837660173,
  sigId: 837660172,
  exeSha256: '4329d80a0e4ab8fc5b2514e2f760545538da7ba409aa384ae76464569ada844d',
  sigSha256: '4b2ba254897c6826b79b43ae83f35379935d0405ce8046ff3c74d11fe3de8fff',
};

const sha256 = bytes => crypto.createHash('sha256').update(bytes).digest('hex');

function minisignPayload(text, size) {
  const input = text.trim();
  const raw = Buffer.from(input, 'base64');
  if (size === 42 && raw.length === 42 && raw.subarray(0, 2).toString() === 'Ed') return raw;
  const decoded = input.startsWith('untrusted comment:') ? input : raw.toString('utf8');
  const [comment, data] = decoded.trim().split(/\r?\n/);
  const payload = Buffer.from(data || '', 'base64');
  if (!comment.startsWith('untrusted comment:') || payload.length !== size) {
    throw Error('Invalid Minisign envelope');
  }
  return payload;
}

function verifyUpdateSignature(bytes, signature, publicKey) {
  const key = minisignPayload(publicKey, 42);
  const sig = minisignPayload(signature, 74);
  const algorithm = sig.subarray(0, 2).toString();
  if (key.subarray(0, 2).toString() !== 'Ed' || !['ED', 'Ed'].includes(algorithm) ||
      !key.subarray(2, 10).equals(sig.subarray(2, 10))) {
    throw Error('Unexpected update signer or algorithm');
  }
  // Keep the payload check identical to the existing signed release workflow.
  const payload = algorithm === 'ED' ? crypto.createHash('blake2b512').update(bytes).digest() : bytes;
  const der = Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), key.subarray(10)]);
  if (!crypto.verify(null, payload, {key: der, format: 'der', type: 'spki'}, sig.subarray(10))) {
    throw Error('Invalid installer updater signature');
  }
}

if (require.main === module) {
  try {
    const [exePath, sigPath] = process.argv.slice(2);
    const publicKey = process.env.ANALIZ_UPDATER_PUBLIC_KEY;
    if (!publicKey?.trim()) throw Error('Trusted ANALIZ_UPDATER_PUBLIC_KEY is required');
    const exe = fs.readFileSync(exePath);
    const sig = fs.readFileSync(sigPath);
    if (sha256(exe) !== published.exeSha256 || sha256(sig) !== published.sigSha256) {
      throw Error('Published 1.13.16 EXE or SIG digest differs');
    }
    verifyUpdateSignature(exe, sig.toString('utf8'), publicKey);
    process.stdout.write(JSON.stringify({...published, updaterSignatureVerified: true}) + '\n');
  } catch (error) {
    process.stderr.write(error.message + '\n');
    process.exitCode = 1;
  }
}
module.exports = { verifyUpdateSignature };
