#!/usr/bin/env node
/**
 * Single-source version coordinator for GitHub Releases.
 * Usage:
 *   node scripts/bump-version.mjs 0.8.0
 *   node scripts/bump-version.mjs 0.8.0-beta.1 --catalog 2026.12.2
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);
const nextVersion = args[0];

if (!nextVersion || !/^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/.test(nextVersion)) {
  console.error("Usage: node scripts/bump-version.mjs <semver> [--catalog YYYY.MM.N]");
  process.exit(1);
}

const catalogFlagIdx = args.indexOf("--catalog");
const nextCatalog = catalogFlagIdx >= 0 ? args[catalogFlagIdx + 1] : null;

const versionPath = path.join(root, "version.json");
const meta = JSON.parse(fs.readFileSync(versionPath, "utf8"));
meta.appVersion = nextVersion;
meta.releaseChannel = nextVersion.includes("-alpha")
  ? "alpha"
  : nextVersion.includes("-beta")
    ? "beta"
    : nextVersion.includes("-rc")
      ? "rc"
      : "stable";
if (nextCatalog) {
  meta.pricingCatalogVersion = nextCatalog;
}
fs.writeFileSync(versionPath, JSON.stringify(meta, null, 2) + "\n", "utf8");

// Sync frontend/package.json
const pkgPath = path.join(root, "frontend", "package.json");
if (fs.existsSync(pkgPath)) {
  const pkg = JSON.parse(fs.readFileSync(pkgPath, "utf8"));
  pkg.version = nextVersion;
  fs.writeFileSync(pkgPath, JSON.stringify(pkg, null, 2) + "\n", "utf8");
}

// Sync Cargo.toml workspace version when Rust workspace is initialized
const cargoPath = path.join(root, "Cargo.toml");
if (fs.existsSync(cargoPath)) {
  const raw = fs.readFileSync(cargoPath, "utf8");
  const updated = raw.replace(
    /(\[workspace\.package\][\s\S]*?^version\s*=\s*")[^"]+(")/m,
    `$1${nextVersion}$2`,
  );
  fs.writeFileSync(cargoPath, updated, "utf8");
}

// Sync src-tauri/tauri.conf.json when Tauri shell is initialized
const tauriPath = path.join(root, "src-tauri", "tauri.conf.json");
if (fs.existsSync(tauriPath)) {
  const tauri = JSON.parse(fs.readFileSync(tauriPath, "utf8"));
  tauri.version = nextVersion;
  fs.writeFileSync(tauriPath, JSON.stringify(tauri, null, 2) + "\n", "utf8");
}

console.log(`Synced version -> v${nextVersion} (channel=${meta.releaseChannel}, catalog=${meta.pricingCatalogVersion})`);
console.log(`Next release steps:`);
console.log(`  git add version.json frontend/package.json Cargo.toml src-tauri/tauri.conf.json`);
console.log(`  git commit -m "chore(release): bump version to v${nextVersion}"`);
console.log(`  git tag -a v${nextVersion} -m "Release v${nextVersion}"`);
console.log(`  git push origin HEAD --tags`);
