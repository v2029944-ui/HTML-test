'use strict';

const fs = require('node:fs');
const crypto = require('node:crypto');

const published = {
  tag: 'tauri-v1.13.18',
  commit: '7b1ab1d83a78fb492cb8bd14796047c5fb365cf0',
  releaseId: 475362399,
  exeId: 855865397,
  sigId: 855865425,
  exeSha256: '64eaf38537ad6ad703d9a06e7c61e94805a0aca6bcbf51146489bb963a50cab7',
  sigSha256: '19ea9b48801ccaaccfb4a2f91c5b083291fc7466345933352ef91234206fa672',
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
      throw Error('Published 1.13.18 EXE or SIG digest differs');
    }
    verifyUpdateSignature(exe, sig.toString('utf8'), publicKey);
    process.stdout.write(JSON.stringify({...published, updaterSignatureVerified: true}) + '\n');
  } catch (error) {
    process.stderr.write(error.message + '\n');
    process.exitCode = 1;
  }
}
module.exports = { verifyUpdateSignature };
