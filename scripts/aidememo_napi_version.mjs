#!/usr/bin/env node

import fs from 'node:fs';
import path from 'node:path';

const napiDir = process.argv[2];
const nextVersion = process.argv[3] || '';

if (!napiDir) {
  console.error('usage: aidememo_napi_version.mjs <crates/aidememo-napi> [semver]');
  process.exit(1);
}

const rootPath = path.join(napiDir, 'package.json');
const npmDir = path.join(napiDir, 'npm');

function readJson(file) {
  return JSON.parse(fs.readFileSync(file, 'utf8'));
}

function writeJson(file, value) {
  fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
}

function assert(condition, message) {
  if (!condition) {
    throw new Error(message);
  }
}

const root = readJson(rootPath);

if (nextVersion) {
  root.version = nextVersion;
  delete root.optionalDependencies;
  writeJson(rootPath, root);
}

const currentRoot = readJson(rootPath);
assert(
  currentRoot.name === 'aidememo-napi',
  `expected package name aidememo-napi, got ${currentRoot.name}`,
);
assert(
  !currentRoot.optionalDependencies ||
    Object.keys(currentRoot.optionalDependencies).length === 0,
  'single bundled aidememo-napi package must not declare optionalDependencies',
);
assert(
  !fs.existsSync(npmDir),
  `legacy platform package directory still exists: ${npmDir}`,
);
assert(
  Array.isArray(currentRoot.files) &&
    currentRoot.files.includes('README.md') &&
    currentRoot.files.includes('index.js') &&
    currentRoot.files.includes('index.d.ts') &&
    currentRoot.files.includes('aidememo-napi.*.node'),
  'aidememo-napi package files must include JS, types, README, and aidememo-napi.*.node',
);
assert(
  currentRoot.publishConfig?.access === 'public',
  'aidememo-napi must set publishConfig.access=public',
);

console.log(
  `OK: aidememo-napi version pinned at ${currentRoot.version} (single bundled package)`,
);
