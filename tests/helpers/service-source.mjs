import { readFileSync } from 'node:fs';

const repositoryRoot = new URL('../../', import.meta.url);
const serviceFiles = [
  'src-tauri/src/service.rs',
  'src-tauri/src/service/auth.rs',
  'src-tauri/src/service/billing.rs',
  'src-tauri/src/service/catalog.rs',
  'src-tauri/src/service/desktop.rs',
  'src-tauri/src/service/profile_cache.rs',
  'src-tauri/src/service/settings_store.rs',
  'src-tauri/src/service/tunnel.rs',
  'src-tauri/src/settings.rs'
];

/**
 * Read the current Tauri service as one logical source for cross-domain
 * contract tests. Each production concern remains in its own Rust module.
 */
export function readServiceSource() {
  return serviceFiles
    .map(path => `// source: ${path}\n${readFileSync(new URL(path, repositoryRoot), 'utf8')}`)
    .join('\n');
}
