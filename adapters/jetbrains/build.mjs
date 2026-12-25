#!/usr/bin/env node
// Builds the JetBrains plugin: build/hindsight.jar. Needs a JDK, 17 or newer.
//
// It compiles against the oldest IDE version the plugin supports (`since-build` in
// resources/META-INF/plugin.xml), using the few API jars it needs from JetBrains' own
// repository instead of a whole IDE. They're checked against the hashes below and kept in
// build/api.

import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cpSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { delimiter, dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const VERSION = '233.11799.241';
const REPOSITORY = 'https://www.jetbrains.com/intellij-repository/releases/com/jetbrains/intellij/platform';
const JARS = {
  core: '8eb5932def958a6dca3e880fdad29de464f061c4e862ca35c2eacbbc56d43268',
  editor: '95fe5121cf9521ad3b6de5571b185375195e51662f0e6a0fa3e23bfff2908de2',
  extensions: 'bc99b3dd1355e50369c29e5a9808d5987591f771fb73bfb344fe605336025259',
  ide: '57467229898de776d636d4ae6798eaaa63f0bd21700aefa89d085a6cdeb660e9',
  util: '2bab9faf33f65563ff0367bd5601a4313eee21a2f8ef1e9bae868186d890df9c',
  'util-base': '733c1e5d987fcb3f06039b8b70730eff8205ed4894dc7ad40fa38ef66e3b9d92',
  'util-rt': 'dd0fae47a99b177b6616ee27e06eca7f222fe2bc570da7cf149dbaaf8925077f'
};

const here = dirname(fileURLToPath(import.meta.url));
const build = join(here, 'build');
const api = join(build, 'api');
const classes = join(build, 'classes');

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

async function fetchJar([name, hash]) {
  const path = join(api, `${name}-${VERSION}.jar`);
  try {
    if (sha256(readFileSync(path)) === hash) return path;
  } catch {
    // Not downloaded yet.
  }
  const url = `${REPOSITORY}/${name}/${VERSION}/${name}-${VERSION}.jar`;
  const r = await fetch(url);
  if (!r.ok) throw new Error(`${url}: ${r.status}`);
  const bytes = Buffer.from(await r.arrayBuffer());
  if (sha256(bytes) !== hash) throw new Error(`${url} isn't the file this was written against`);
  writeFileSync(path, bytes);
  return path;
}

/** The JDK: JAVA_HOME, or the one `java` is from (Oracle's installer on Windows puts `java` on
 *  PATH, but not `jar`). */
function jdk() {
  if (process.env.JAVA_HOME) return process.env.JAVA_HOME;
  const r = spawnSync('java', ['-XshowSettings:properties', '-version'], { encoding: 'utf8' });
  const home = /^\s*java\.home = (.+)$/m.exec(r.stderr ?? '')?.[1]?.trim();
  if (!home) throw new Error('java not found: install a JDK, 17 or newer');
  return home;
}

const bin = join(jdk(), 'bin');

function run(tool, args) {
  const r = spawnSync(join(bin, tool), args, { cwd: here, stdio: 'inherit' });
  if (r.error?.code === 'ENOENT') throw new Error(`no ${tool} in ${bin}: install a JDK, 17 or newer`);
  if (r.status !== 0) throw new Error(`${tool} failed`);
}

mkdirSync(api, { recursive: true });
const jars = await Promise.all(Object.entries(JARS).map(fetchJar));
rmSync(classes, { recursive: true, force: true });
cpSync(join(here, 'resources'), classes, { recursive: true });
const src = join('src', 'com', 'hackclub', 'hindsight');
const sources = readdirSync(join(here, src)).map((f) => join(src, f));
run('javac', ['--release', '17', '-encoding', 'UTF-8', '-proc:none', '-cp', jars.join(delimiter), '-d', classes, ...sources]);
run('jar', ['--create', '--file', join(build, 'hindsight.jar'), '-C', classes, '.']);
console.log(`Built ${join(build, 'hindsight.jar')}`);
