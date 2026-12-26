# Hindsight for JetBrains IDEs

A plugin for IntelliJ-based IDEs from 2023.3 on, Android Studio included. It tells the Hindsight daemon about each change to
an open file, and the daemon counts what you typed. The daemon does that as a language server (`hindsight-daemon lsp`), the
same one [Zed](../zed/README.md) runs, with the same rules and privacy. It offers no completions or inspections.

## Build

```sh
node adapters/jetbrains/build.mjs   # needs a JDK, 17 or newer
```

This makes `build/hindsight.jar`. There's no Gradle: the script downloads the few API jars it compiles against, checks
their hashes, and runs `javac`.

## Install

The installer carries the jar, and `hindsight-daemon connect --jetbrains-plugin <jar>` puts it in the plugins folder of every
JetBrains IDE you've run, with a `daemon-path` file naming the daemon. The IDE loads it at its next start. `disconnect` removes
it.

See [the docs](../../docs/content/tools/more-editors.mdx).
