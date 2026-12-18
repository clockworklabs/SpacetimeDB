# Legacy TypeScript codegen fixtures

`typescript_2_19.toml` and `typescript_2_19_submodules.toml` are the unmodified output of the released
2.19.0 CLI (`generate --lang typescript`) for `modules/module-test` and `modules/module-test-ts`, taken from the
`v2.19.0` tag. Each file is a TOML map of `"<relative path>" = '''<file contents>'''` with keys sorted.
`codegen.rs` checks that bindings from a released CLI keep working with the current SDK.

Do not edit them by hand. To regenerate them, export the release tag, build the module(s), and convert the
output (use the released CLI binary, not a local build):

```sh
git archive v2.19.0 | tar -x -C "$SRC"
(cd "$SRC" && pnpm install --frozen-lockfile --ignore-scripts --filter sdk-test-module... \
  && cd crates/bindings-typescript && pnpm build)
spacetime version install 2.19.0
CLI=~/.local/share/spacetime/bin/2.19.0/spacetimedb-cli
$CLI generate --lang typescript --module-path "$SRC/modules/module-test" --out-dir "$OUT/main"
$CLI generate --lang typescript --module-path "$SRC/modules/module-test-ts" --out-dir "$OUT/sub"
```

Then write each output directory as one TOML file (every file as `"<path>" = '''` + newline + contents + `'''`,
keys sorted byte-wise): `main` becomes `typescript_2_19.toml` and `sub` becomes `typescript_2_19_submodules.toml`.
