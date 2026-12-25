import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, '..');
const cargoHome = process.env.CARGO_HOME || path.join(rootDir, '.cargo-home');
const tauriBin = path.join(
  rootDir,
  'node_modules',
  '.bin',
  process.platform === 'win32' ? 'tauri.cmd' : 'tauri'
);

function hasLinkExe() {
  const probe = spawnSync('where.exe', ['link.exe'], { stdio: 'ignore' });
  return probe.status === 0;
}

function findVcvars64() {
  const candidates = [
    'C:\\Program Files (x86)\\Microsoft Visual Studio\\2022\\BuildTools\\VC\\Auxiliary\\Build\\vcvars64.bat',
    'C:\\Program Files\\Microsoft Visual Studio\\2022\\Community\\VC\\Auxiliary\\Build\\vcvars64.bat',
    'C:\\Program Files\\Microsoft Visual Studio\\2022\\Professional\\VC\\Auxiliary\\Build\\vcvars64.bat',
    'C:\\Program Files\\Microsoft Visual Studio\\2022\\Enterprise\\VC\\Auxiliary\\Build\\vcvars64.bat',
  ];
  return candidates.find((p) => fs.existsSync(p)) ?? null;
}

function loadMsvcEnv(baseEnv) {
  const vcvars = findVcvars64();
  if (!vcvars) return baseEnv;
  const res = spawnSync('cmd.exe', ['/d', '/s', '/c', `call "${vcvars}" >nul && set`], {
    encoding: 'utf8',
    env: baseEnv,
  });
  if (res.status !== 0 || !res.stdout) return baseEnv;
  const merged = { ...baseEnv };
  for (const line of res.stdout.split(/\r?\n/)) {
    const idx = line.indexOf('=');
    if (idx > 0) {
      const k = line.slice(0, idx);
      const v = line.slice(idx + 1);
      if (k.toUpperCase() === 'PATH') {
        delete merged.Path;
        delete merged.PATH;
        merged.PATH = v;
      } else {
        merged[k] = v;
      }
    }
  }
  return merged;
}

const args = process.argv.slice(2);
let env = {
  ...process.env,
  CARGO_HOME: cargoHome,
};

if (process.platform === 'win32' && !hasLinkExe()) {
  env = loadMsvcEnv(env);
}

const child =
  process.platform === 'win32'
    ? spawn('cmd.exe', ['/d', '/c', tauriBin, ...args], {
        cwd: rootDir,
        stdio: 'inherit',
        env,
      })
    : spawn(tauriBin, args, {
        cwd: rootDir,
        stdio: 'inherit',
        env,
      });

child.on('exit', (code) => {
  process.exit(code ?? 0);
});
