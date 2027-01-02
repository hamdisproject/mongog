/**
 * Installs the Store package next to the normal Windows app and checks that it
 * starts, copies the saved data once and can read the saved passwords' key.
 * Changes the data of the current user, so it only runs in CI.
 */
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { setTimeout as sleep } from 'node:timers/promises';
import { storeIdentity } from './msix-manifest.mjs';
import { parseArguments } from './release-utils.mjs';
import { windowsKitTool } from './windows-kit.mjs';

if (!process.env.CI || process.platform !== 'win32') throw new Error('This test only runs on Windows in CI.');
const options = parseArguments(process.argv.slice(2));
const directory = String(options.get('directory'));
const installed = String(options.get('executable'));
const temporary = process.env.RUNNER_TEMP;
const identity = storeIdentity(process.env);
const saved = path.join(process.env.APPDATA, 'MongoG', 'mongog.db');

const powershell = (script) => execFileSync(
  'powershell.exe',
  ['-NoProfile', '-Command', `$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'; ${script}`],
  { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] },
).trim();

function query(file, sql) {
  const database = new DatabaseSync(file);
  try {
    database.exec('PRAGMA busy_timeout = 5000');
    return database.prepare(sql).all();
  } finally {
    database.close();
  }
}

const WORKSPACE = "SELECT 1 FROM workspace_state WHERE id = 'default'";
const MARKER = "SELECT 1 FROM settings WHERE key = 'ci-marker'";

/** The interface saves its tabs when it has started. */
async function started(file) {
  for (let second = 0; second < 90; second += 1) {
    try {
      if (existsSync(file) && query(file, WORKSPACE).length > 0) return;
    } catch { /* The app is still creating it. */ }
    await sleep(1000);
  }
  throw new Error(`The app did not save its tabs in ${file}.`);
}

function stop() {
  spawnSync('taskkill.exe', ['/F', '/T', '/IM', 'mongog.exe'], { stdio: 'ignore' });
}

// Data of the normal app, stopped without cleaning up.
const app = spawn(installed, [], { stdio: 'ignore', env: { ...process.env, MONGOG_UPDATE_FEED_URL: 'http://127.0.0.1:9/update' } });
await started(saved);
stop();
if (app.exitCode === null && app.signalCode === null) await new Promise((resolve) => { app.once('exit', resolve); });
query(saved, "INSERT OR REPLACE INTO settings (key, value) VALUES ('ci-marker', '1')");
query(saved, 'DELETE FROM workspace_state');
execFileSync('cmdkey.exe', ['/generic:vault-key.com.mongog.desktop.vault.ci', '/user:ci', '/pass:ci'], { stdio: 'ignore' });

// The Store signs the real package. This copy is signed for this computer only.
const file = readdirSync(directory).find((name) => name.endsWith('.msix'));
if (!file) throw new Error(`There is no package in ${directory}.`);
const signed = path.join(temporary, 'signed.msix');
copyFileSync(path.join(directory, file), signed);
const thumbprint = powershell(`
  $certificate = New-SelfSignedCertificate -Type Custom -Subject '${identity.publisher.replaceAll("'", "''")}' -KeyUsage DigitalSignature \`
    -FriendlyName 'CI' -CertStoreLocation Cert:\\CurrentUser\\My -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}')
  Export-Certificate -Cert $certificate -FilePath '${temporary}\\ci.cer' | Out-Null
  Import-Certificate -FilePath '${temporary}\\ci.cer' -CertStoreLocation Cert:\\LocalMachine\\TrustedPeople | Out-Null
  $certificate.Thumbprint`);
execFileSync(windowsKitTool('signtool.exe'), ['sign', '/fd', 'SHA256', '/sha1', thumbprint, signed], { stdio: 'inherit' });
powershell(`Add-AppxPackage -Path '${signed}'`);
const family = powershell(`(Get-AppxPackage -Name '${identity.name}').PackageFamilyName`);
console.log(`Installed ${family}.`);

const local = path.join(process.env.LOCALAPPDATA, 'Packages', family, 'LocalState', 'mongog.db');
const start = () => powershell(`Start-Process 'shell:AppsFolder\\${family}!App'`);
start();
await started(local);
stop();
if (query(local, MARKER).length !== 1) throw new Error('The saved data was not copied.');
if (query(saved, WORKSPACE).length !== 0) throw new Error('The Store app changed the data of the normal app.');

// A second start keeps the data of the Store app.
query(local, "DELETE FROM settings WHERE key = 'ci-marker'");
query(local, 'DELETE FROM workspace_state');
start();
await started(local);
stop();
if (query(local, MARKER).length !== 0) throw new Error('The saved data was copied again.');

// The key of saved passwords is in the Credential Manager.
const list = path.join(temporary, 'credentials.txt');
rmSync(list, { force: true });
powershell(`Invoke-CommandInDesktopPackage -PackageFamilyName '${family}' -AppId App -Command cmd.exe -Args '/c cmdkey /list > "${list}"'`);
for (let second = 0; second < 20 && !(existsSync(list) && readFileSync(list, 'utf8').includes('.ci')); second += 1) await sleep(1000);
if (!existsSync(list) || !readFileSync(list, 'utf8').includes('vault-key.com.mongog.desktop.vault.ci')) {
  throw new Error('The Store app cannot see saved credentials.');
}
powershell(`Get-AppxPackage -Name '${identity.name}' | Remove-AppxPackage`);
console.log('The Store app started, copied the data once and can see the saved credentials.');
