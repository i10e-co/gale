// Parses every Gale program in the repository and fails on any ERROR or
// MISSING node. The compiler accepts all of these files, so this grammar
// must accept them too.
import { execFileSync } from 'node:child_process';
import { readdirSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const dirs = [
  'docs/examples', 'tests/syntax/accept', 'tests/run', 'tests/standalone', 'std', 'runtime',
  'tools/glc/src', 'tools/glc/tests', 'tools/lsp/src', 'tools/lsp/tests',
];
const files = dirs.flatMap((d) =>
  readdirSync(join(root, d)).filter((f) => f.endsWith('.gl')).map((f) => join(root, d, f)),
);

let failed = 0;
for (const file of files) {
  let out;
  try {
    out = execFileSync('tree-sitter', ['parse', file], { encoding: 'utf8', stdio: 'pipe', maxBuffer: 8 << 20 });
  } catch (e) {
    if (!e.stdout || !/\((ERROR|MISSING)/.test(e.stdout)) throw e;
    out = e.stdout;
  }
  const bad = out.split('\n').filter((l) => /\((ERROR|MISSING)/.test(l));
  if (bad.length > 0) {
    failed++;
    console.log(`FAIL ${file}\n${bad.slice(0, 5).join('\n')}`);
  }
}
console.log(`${files.length - failed}/${files.length} files parse with no errors`);
process.exit(failed > 0 ? 1 : 0);
