// Which project you're in, named the way the daemon names it: the git repo's folder, else
// the workspace folder. Pure logic, no `vscode` import.

import * as fs from 'node:fs';
import * as path from 'node:path';

import type { ProjectDay, Slices } from './ring';

/** The first 4 KB of a file: a pointer is one short line, and someone may have named a huge
 *  file `.git`. */
function readStart(file: string): string {
  const fd = fs.openSync(file, 'r');
  try {
    const buf = Buffer.alloc(4096);
    return buf.toString('utf8', 0, fs.readSync(fd, buf, 0, buf.length, 0));
  } finally {
    fs.closeSync(fd);
  }
}

/**
 * The repository's own git folder, when `checkout` is a linked worktree: its `.git` file
 * points at `<common>/worktrees/<name>`, whose `commondir` file says where `<common>` is.
 * `undefined` for an ordinary checkout, and for a submodule, whose git folder has no
 * `commondir`: it's a repository of its own.
 */
function linkedCommonDir(checkout: string): string | undefined {
  try {
    // An ordinary checkout's `.git` is a folder, which can't be read like this.
    const target = /^gitdir:(.*)$/m.exec(readStart(path.join(checkout, '.git')))?.[1].trim();
    if (!target) {
      return undefined;
    }
    // Both can be relative: to the checkout, and to the folder `commondir` is in.
    const gitdir = path.resolve(checkout, target);
    const common = path.resolve(gitdir, fs.readFileSync(path.join(gitdir, 'commondir'), 'utf8').trim());
    return fs.statSync(common).isDirectory() ? common : undefined;
  } catch {
    return undefined;
  }
}

/** The name of the repository `checkout` belongs to (`main_repo` in the daemon's git.rs): its
 *  folder's, or for a linked worktree that of the repository it was made from. */
function mainRepoName(checkout: string): string {
  const common = linkedCommonDir(checkout);
  if (common === undefined) {
    return path.basename(checkout);
  }
  const name = path.basename(common);
  if (name.toLowerCase() === '.git') {
    return path.basename(path.dirname(common));
  }
  // A bare repository, usually `<name>.git`.
  return name.endsWith('.git') ? name.slice(0, -'.git'.length) : name;
}

/** The name of the repository `dir` is in: of the nearest ancestor holding `.git`. */
export function repoName(dir: string, exists: (p: string) => boolean = fs.existsSync): string | undefined {
  let d = path.resolve(dir);
  for (let i = 0; i < 40; i++) {
    if (exists(path.join(d, '.git'))) {
      return mainRepoName(d);
    }
    const up = path.dirname(d);
    if (up === d) {
      return undefined;
    }
    d = up;
  }
  return undefined;
}

/**
 * The project for the file you're in (`file`, a local path) inside `folder` (the workspace
 * folder's local path, if local, and its name).
 */
export function currentProject(
  file: string | undefined,
  folder: { path?: string; name: string } | undefined,
  exists: (p: string) => boolean = fs.existsSync,
): string | undefined {
  return (
    (file ? repoName(path.dirname(file), exists) : undefined) ??
    (folder?.path ? repoName(folder.path, exists) : undefined) ??
    folder?.name
  );
}

/** That project's slices of today, all zero when it has none yet. */
export function projectDay(projects: ProjectDay[], name: string | undefined): Slices {
  const p = projects.find((x) => x.name === name);
  return { hand: p?.hand ?? 0, watch: p?.watch ?? 0, test: p?.test ?? 0, away: p?.away ?? 0 };
}
