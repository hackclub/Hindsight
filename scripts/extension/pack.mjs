// Packs the browser extension into a zip, for the scripts that make a store's package:
// ../chrome-store/zip.mjs and ../firefox/zip.mjs. They differ only in the manifest.

import { mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { crc32, deflateRawSync } from 'node:zlib';

const root = join(dirname(fileURLToPath(import.meta.url)), '../..');
const from = join(root, 'adapters/browser');

/** The manifest as it is in the repo. */
export const manifest = () => JSON.parse(readFileSync(join(from, 'manifest.json'), 'utf8'));

/** Writes the extension with this manifest to `out`, or into `target/<folder>`. */
export function pack(manifest, folder, out) {
  const files = [['manifest.json', Buffer.from(`${JSON.stringify(manifest, null, 2)}\n`)]];
  for (const dir of ['byte', 'fonts', 'icons', 'src']) {
    for (const name of readdirSync(join(from, dir)).sort()) {
      files.push([`${dir}/${name}`, readFileSync(join(from, dir, name))]);
    }
  }
  const path = resolve(out ?? join(root, `target/${folder}/hindsight-${manifest.version}.zip`));
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, zip(files));
  console.log(`${path}: ${files.map(([name]) => name).join(', ')}`);
}

const DATE = 0x0021; // 1 January 1980, so the same files always make the same zip

function zip(files) {
  const parts = [];
  const index = [];
  let offset = 0;
  for (const [name, contents] of files) {
    const packed = deflateRawSync(contents);
    const path = Buffer.from(name);
    // What both headers say about a file, from "version needed" to "extra length".
    const about = Buffer.alloc(26);
    about.writeUInt16LE(20, 0);
    about.writeUInt16LE(8, 4);
    about.writeUInt16LE(DATE, 8);
    about.writeUInt32LE(crc32(contents), 10);
    about.writeUInt32LE(packed.length, 14);
    about.writeUInt32LE(contents.length, 18);
    about.writeUInt16LE(path.length, 22);

    const local = Buffer.concat([Buffer.from('PK\x03\x04'), about, path, packed]);
    const end = Buffer.alloc(14);
    end.writeUInt32LE(offset, 10);
    index.push(Buffer.concat([Buffer.from('PK\x01\x02'), Buffer.from([20, 0]), about, end, path]));
    parts.push(local);
    offset += local.length;
  }
  const central = Buffer.concat(index);
  const tail = Buffer.alloc(18);
  tail.writeUInt16LE(files.length, 4);
  tail.writeUInt16LE(files.length, 6);
  tail.writeUInt32LE(central.length, 8);
  tail.writeUInt32LE(offset, 12);
  return Buffer.concat([...parts, central, Buffer.from('PK\x05\x06'), tail]);
}
