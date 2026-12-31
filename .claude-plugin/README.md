# SpacetimeDB for Claude Code

`marketplace.json` here lists the plugin in `claude-plugin/plugins/spacetimedb`, which holds the
skills and registers the SpacetimeDB MCP server:

```bash
claude plugin marketplace add clockworklabs/SpacetimeDB --sparse .claude-plugin claude-plugin
claude plugin install spacetimedb@spacetimedb-plugins
```

The sparse flag checks out just the catalog and the plugin instead of the whole monorepo.

From a local checkout, use `./` as the source, without `--sparse`, which only works with git
sources. Confirm with `claude plugin details spacetimedb`, which lists the skills and 1 MCP server.
That server runs `spacetime mcp`, which bridges stdio to the HTTP endpoint of the server your CLI
resolves (a project's `spacetime.json` first, otherwise your default).

## Maintaining

The plugin ships a copy of the repository's `skills/`. A symlink would point outside the plugin
folder, so the sparse checkout installs it with no skills and `claude plugin validate --strict`
rejects it. `cargo ci lint` fails when either plugin's copy drifts. Resync both with
`node codex-plugin/scripts/check-skills-sync.ts --fix`.

The plugin folder is self-contained, the same layout as the Codex plugin. `plugin.json` carries
the metadata and directory listing fields, `.mcp.json` registers the MCP server, and skills are
discovered from `skills/`, so adding one needs no manifest edit beyond resyncing the copy.

Keep the catalog entry to `name`, `source`, and `category`. An entry's `mcpServers` is ignored once
a `plugin.json` exists, and the listing fields (`icon`, `documentationUrl`, `supportUrl`,
`privacyPolicyUrl`, `termsOfServiceUrl`) are reported as unknown fields on an entry, which fails a
`--strict` run.

Raise `version` in `plugin.json` on every release, to the same value as the Codex plugin
(`cargo ci lint` fails when they differ). Without a bump, `claude plugin update` tells users they
are already current and they keep the old copy.

Validate both before pushing:

```bash
claude plugin validate . --strict
claude plugin validate ./claude-plugin/plugins/spacetimedb --strict --profile directory
```

The second one runs the checks the plugin directory refuses a submission for. The first only
checks the catalog, and it passes even when the plugin itself would be rejected.
