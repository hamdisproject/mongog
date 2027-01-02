/**
 * Puts the built Windows program into an unsigned MSIX package for the
 * Microsoft Store, which signs it. Runs on Windows after `tauri build`.
 */
import { execFileSync } from 'node:child_process';
import { copyFileSync, cpSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { storeIdentity, storeManifest, storeVersion, TEST_IDENTITY } from './msix-manifest.mjs';
import { packageMetadata, parseArguments, rootDirectory } from './release-utils.mjs';
import { windowsKitTool } from './windows-kit.mjs';

const output = path.resolve(String(parseArguments(process.argv.slice(2)).get('output') ?? 'store-package'));
const identity = storeIdentity(process.env);
const test = identity === TEST_IDENTITY;
const release = path.join(rootDirectory, 'src-tauri/target/release');
const layout = path.join(release, 'msix');
const content = path.join(layout, 'content');

rmSync(layout, { recursive: true, force: true });
mkdirSync(content, { recursive: true });
mkdirSync(output, { recursive: true });
copyFileSync(path.join(release, 'mongog.exe'), path.join(content, 'mongog.exe'));
cpSync(path.join(rootDirectory, 'assets/store'), path.join(content, 'Assets'), { recursive: true });
const manifest = path.join(content, 'AppxManifest.xml');
writeFileSync(manifest, storeManifest(identity, storeVersion(packageMetadata.version, test)));

const run = (tool, ...args) => execFileSync(windowsKitTool(tool), args, { stdio: 'inherit' });
// The index lets Windows find the icons made for each size.
const config = path.join(layout, 'priconfig.xml');
run('makepri.exe', 'createconfig', '/cf', config, '/dq', 'en-US', '/o');
run('makepri.exe', 'new', '/pr', content, '/cf', config, '/mn', manifest, '/of', path.join(content, 'resources.pri'), '/o');
const name = `MongoG-${packageMetadata.version}${test ? '-TEST' : ''}-Store-win-x64.msix`;
run('makeappx.exe', 'pack', '/d', content, '/p', path.join(output, name), '/o');
console.log(`Wrote ${name} for ${identity.name}.`);
