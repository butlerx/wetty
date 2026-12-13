/**
 * Readies the per-platform addon packages in npm/ for publishing.
 *
 * Gives each the root package's version, checks it holds its addon, and lists
 * them all as the root package's optionalDependencies, so npm installs only
 * the one matching the machine. Run after the addons are copied into npm/.
 */
import { access, readdir, readFile, writeFile } from 'node:fs/promises';

const root = new URL('../', import.meta.url);

/** @param {URL} file */
async function readJson(file) {
  return /** @type {Record<string, unknown>} */ (JSON.parse(await readFile(file, 'utf8')));
}

/** @param {URL} file
 * @param {Record<string, unknown>} value
 */
async function writeJson(file, value) {
  await writeFile(file, `${JSON.stringify(value, null, 2)}\n`);
}

const rootFile = new URL('package.json', root);
const rootPackage = await readJson(rootFile);
const version = String(rootPackage.version);

/** @type {Record<string, string>} */
const optionalDependencies = {};
const platforms = (await readdir(new URL('npm/', root), { withFileTypes: true })).filter((entry) =>
  entry.isDirectory(),
);
for (const { name } of platforms) {
  const dir = new URL(`npm/${name}/`, root);
  await access(new URL('wetty_server.node', dir)).catch(() => {
    throw new Error(`npm/${name} has no wetty_server.node`);
  });
  const file = new URL('package.json', dir);
  const platformPackage = await readJson(file);
  platformPackage.version = version;
  await writeJson(file, platformPackage);
  optionalDependencies[String(platformPackage.name)] = version;
}
if (platforms.length === 0) throw new Error('npm/ holds no platform packages');

rootPackage.optionalDependencies = optionalDependencies;
await writeJson(rootFile, rootPackage);
console.log(`Prepared ${String(platforms.length)} platform packages at ${version}`);
