// Which project you're in, named the way the daemon names it: the git repo's folder, else
// the workspace folder. Pure logic, no `vscode` import.

import * as fs from 'node:fs';
import * as path from 'node:path';

import type { ProjectDay, Slices } from './ring';

/** The folder name of the nearest ancestor of `dir` holding `.git`. */
export function repoName(dir: string, exists: (p: string) => boolean = fs.existsSync): string | undefined {
  let d = path.resolve(dir);
  for (let i = 0; i < 40; i++) {
    if (exists(path.join(d, '.git'))) {
      return path.basename(d);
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
