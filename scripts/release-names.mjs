#!/usr/bin/env node
// Renames a release's files from the bundler's names to ones people can pick from on the
// release page:
//
//   node scripts/release-names.mjs <tag> <dir>
//
//   Hindsight_0.1.0_x64-setup.exe        Hindsight-0.1.0-Windows-Setup.exe
//   Hindsight_0.1.0_aarch64.dmg          Hindsight-0.1.0-macOS-Apple-Silicon.dmg
//   Hindsight_0.1.0_aarch64.app.tar.gz   Hindsight-0.1.0-macOS-Apple-Silicon-update.tar.gz
//   Hindsight_0.1.0_amd64.AppImage       Hindsight-0.1.0-Linux-x64.AppImage
//
// and so on. Each .sig moves with its file, for update-manifest.mjs, which looks for these
// names. A file it has no name for stops the release rather than going up under the old one.

import { existsSync, readdirSync, renameSync } from "node:fs";
import { join } from "node:path";

const [tag, dir] = process.argv.slice(2);
if (!tag || !dir) {
    console.error("usage: node scripts/release-names.mjs <tag> <dir>");
    process.exit(2);
}

/** The new name, after `Hindsight-<version>-`, by the end of the bundler's name. */
const NAMES = [
    [/_x64-setup\.exe$/, "Windows-Setup.exe"],
    [/_arm64-setup\.exe$/, "Windows-ARM64-Setup.exe"],
    [/_aarch64\.dmg$/, "macOS-Apple-Silicon.dmg"],
    [/_x64\.dmg$/, "macOS-Intel.dmg"],
    [/_aarch64\.app\.tar\.gz$/, "macOS-Apple-Silicon-update.tar.gz"],
    [/_x64\.app\.tar\.gz$/, "macOS-Intel-update.tar.gz"],
    [/_amd64\.AppImage$/, "Linux-x64.AppImage"],
    [/_aarch64\.AppImage$/, "Linux-ARM64.AppImage"],
];

const version = tag.replace(/^v/, "");
let failed = false;
for (const file of readdirSync(dir).sort()) {
    if (file.endsWith(".sig")) continue;
    const name = NAMES.find(([end]) => end.test(file))?.[1];
    if (!name) {
        console.error(`no release name for ${file}`);
        failed = true;
        continue;
    }
    const to = `Hindsight-${version}-${name}`;
    if (existsSync(join(dir, to))) {
        console.error(`${file} and another file both become ${to}`);
        failed = true;
        continue;
    }
    for (const ext of ["", ".sig"]) {
        if (existsSync(join(dir, file + ext)))
            renameSync(join(dir, file + ext), join(dir, to + ext));
    }
    console.log(`${file.padEnd(38)} ${to}`);
}
if (failed) process.exit(1);
