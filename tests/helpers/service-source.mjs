import { readdirSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const testDirectory = dirname(fileURLToPath(import.meta.url));
const repositoryRoot = join(testDirectory, '..', '..');
const serviceDirectory = join(repositoryRoot, 'src-tauri', 'src', 'service');
const serviceFacade = join(repositoryRoot, 'src-tauri', 'src', 'service.rs');

export function readServiceSource() {
  const modules = readdirSync(serviceDirectory, { withFileTypes: true })
    .filter(entry => entry.isFile() && entry.name.endsWith('.rs'))
    .map(entry => join(serviceDirectory, entry.name))
    .sort();
  const combined = [
    readFileSync(serviceFacade, 'utf8'),
    ...modules.map(path => readFileSync(path, 'utf8'))
  ].join('\n\n');

  // Contract tests care about Rust handler signatures, not the crate-private
  // visibility used to keep the extracted modules behind the service facade.
  return combined
    .replace(/\bpub\(crate\) async fn\b/g, 'pub async fn')
    .replace(/\bpub\(crate\) fn\b/g, 'pub fn');
}
