import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const repositoryRoot = fileURLToPath(new URL('../..', import.meta.url));
const appRoot = join(repositoryRoot, 'ui', 'app');

export function readFrontendSource() {
  const modules = readdirSync(appRoot, { withFileTypes: true })
    .filter(entry => entry.isFile() && entry.name.endsWith('.js'))
    .map(entry => join(appRoot, entry.name))
    .sort();
  return [
    readFileSync(join(repositoryRoot, 'ui', 'app.js'), 'utf8'),
    ...modules.map(path => readFileSync(path, 'utf8'))
  ].join('\n\n');
}
