'use strict';

const fs = require('node:fs');
const crypto = require('node:crypto');

const published = {
  tag: 'tauri-v1.13.17',
  commit: 'f5894a3ca453379717d44a10d5d23de0b3b02964',
  releaseId: 473879592,
  exeId: 850885809,
  sigId: 850885835,
  exeSha256: 'db8ad2ca84a80896d77b221b4c5021f2b96586431028f7deadc457aa0eb1228b',
  sigSha256: 'dbdc78423892192f0b94f9a2714a098dc6b1b61bc294bbbbe6a66ec1e2867526',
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
      throw Error('Published 1.13.17 EXE or SIG digest differs');
    }
    verifyUpdateSignature(exe, sig.toString('utf8'), publicKey);
    process.stdout.write(JSON.stringify({...published, updaterSignatureVerified: true}) + '\n');
  } catch (error) {
    process.stderr.write(error.message + '\n');
    process.exitCode = 1;
  }
}
module.exports = { verifyUpdateSignature };
