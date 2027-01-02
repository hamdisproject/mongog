import { existsSync, readdirSync } from 'node:fs';
import path from 'node:path';

/** Finds a tool of the newest installed Windows SDK. */
export function windowsKitTool(name) {
  const root = path.join(process.env['ProgramFiles(x86)'] ?? 'C:\\Program Files (x86)', 'Windows Kits/10/bin');
  const tools = readdirSync(root)
    .filter((entry) => entry.startsWith('10.'))
    .sort((left, right) => right.localeCompare(left, undefined, { numeric: true }))
    .map((version) => path.join(root, version, 'x64', name))
    .filter((tool) => existsSync(tool));
  if (!tools[0]) throw new Error(`The Windows SDK has no ${name}.`);
  return tools[0];
}
