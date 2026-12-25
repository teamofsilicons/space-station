// Builds dist/: the browser client as ESM, CommonJS and one file for a <script> tag, and the
// server entry as ESM and CommonJS. Prints what the browser downloads.

import { build } from 'esbuild';
import { copyFile, readFile, rm } from 'node:fs/promises';
import { brotliCompressSync, gzipSync } from 'node:zlib';

process.chdir(import.meta.dirname);
await rm('dist', { recursive: true, force: true });
const base = { absWorkingDir: import.meta.dirname, bundle: true, legalComments: 'none' };
const browser = { ...base, target: 'es2022' };
await Promise.all([
  build({ ...browser, entryPoints: ['src/index.js'], format: 'esm', outfile: 'dist/index.js' }),
  build({ ...browser, entryPoints: ['src/index.js'], format: 'cjs', outfile: 'dist/index.cjs' }),
  build({ ...browser, entryPoints: ['src/script.js'], format: 'iife', minify: true, outfile: 'dist/space-station.js' }),
  build({ ...base, target: 'node18', entryPoints: ['src/server.js'], format: 'esm', outfile: 'dist/server.js' }),
  build({ ...base, target: 'node18', entryPoints: ['src/server.js'], format: 'cjs', outfile: 'dist/server.cjs' }),
]);
for (const name of ['index', 'server']) for (const ext of ['ts', 'cts']) await copyFile(`${name}.d.ts`, `dist/${name}.d.${ext}`);

const script = await readFile('dist/space-station.js');
console.log(`dist/space-station.js: ${script.length} bytes, ${gzipSync(script, { level: 9 }).length} gzip, ${brotliCompressSync(script).length} brotli`);
