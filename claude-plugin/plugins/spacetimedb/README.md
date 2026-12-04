# SpacetimeDB Claude Code Plugin

A Claude Code plugin for building on SpacetimeDB: the core data model, the `spacetime` CLI
workflow, and per-language skills for modules and clients in Rust, C#, TypeScript, C++, Unity, and
Unreal. It also registers an MCP server, so the agent can list your databases, read schemas, run
SQL, and call reducers with your CLI login.

Use this when an app needs a real-time backend: tables and reducers, subscriptions, typed client
bindings, multiplayer state, or a running database the agent should inspect and operate.

## Install

```bash
claude plugin marketplace add clockworklabs/SpacetimeDB --sparse .claude-plugin claude-plugin
claude plugin install spacetimedb@spacetimedb-plugins
```

The sparse flag fetches just the catalog and the plugin instead of the whole repository.

From a local checkout, run `claude plugin marketplace add ./` from the repository root (`--sparse`
only works with git sources), then the install command. Confirm with `claude plugin details
spacetimedb`. Update with `claude plugin update spacetimedb@spacetimedb-plugins`.

## Example asks

```text
Set up a new SpacetimeDB module in Rust.
Make the player table public and explain what that changes.
Wire a React client to my database with typed bindings.
List my SpacetimeDB databases and show the schema for chat.
Run SELECT * FROM message on my database.
My client sees no rows. Is the table private?
```

## The skills

Eleven skills, each loaded on demand when its `description` matches the task:

| Skill | Loads when |
| --- | --- |
| `concepts` | learning SpacetimeDB or making an architectural decision |
| `cli` | running the `spacetime` CLI |
| `mcp` | inspecting or operating a live database through the MCP tools |
| `rust-server` | writing tables and reducers in Rust |
| `csharp-server` | writing tables and reducers in C# |
| `typescript-server` | writing tables and reducers in TypeScript |
| `cpp-server` | writing tables and reducers in C++ |
| `typescript-client` | building a TypeScript or React client |
| `csharp-client` | building a C# or .NET client |
| `unity` | building a Unity client |
| `unreal` | building an Unreal Engine client |

Two rules trip up agents most, and the `concepts` skill states them directly: tables are private
by default (clients cannot even see them), and clients change data only by calling reducers, never
by writing tables directly. The per-language skills cover the exact syntax, the common mistakes,
and the CLI workflow.

## Live database tools (MCP)

The plugin registers one MCP server, and it needs no configuration:

```json
{ "spacetimedb": { "command": "spacetime", "args": ["mcp"] } }
```

Two pieces of the repository back this. The host serves MCP over HTTP at `/v1/mcp`, reusing the
same auth and internals as the rest of the API. The `spacetime mcp` subcommand is a stdio to HTTP
bridge to that route, because agents launch MCP servers over stdio.

`spacetime mcp` with no arguments serves the host-wide `/v1/mcp` endpoint of the server your CLI
resolves (the one a project's `spacetime.json` names, otherwise your default), and the agent names
a database per call: `list_databases` shows the ones you own, then `get_schema`, `sql`, and `call`
each take a `database` argument. Everything runs with your `spacetime login` identity.

To pin a single database instead, set `SPACETIMEDB_DB_NAME` in the environment you start Claude
Code from. The tools then drop the `database` argument.

The server runs the `spacetime` CLI on your computer, so it loads in Claude Code and in Cowork
sessions that run on your computer. claude.ai chat skips it, and the skills still work on their
own there.

> Heads up: `spacetime mcp` is marked UNSTABLE, so its tools and flags may change between CLI
> releases. Run `spacetime mcp --help` to check your CLI has it. If the command is missing, the MCP
> server simply fails to start and the skills keep working on their own.

## Privacy & data

This plugin collects no data and sends no telemetry. The skills are plain text that the agent
reads, and they run nothing on your machine. The MCP server is the only part that uses the
network. It runs the `spacetime` CLI you already have, and connects to the SpacetimeDB server your
CLI resolves (the one a project's `spacetime.json` names, otherwise your default, which is
Maincloud unless you changed it), using the login you already have.

That means a `spacetime.json` in the folder you work in, or any folder above it, decides where
your saved CLI token goes. Only start the agent in projects you trust, the same as running any
`spacetime` command there. The installed `spacetime` launcher also checks GitHub (with an S3
mirror as fallback) for a newer CLI release once a day, as every `spacetime` command does.

## License

Apache-2.0. See `LICENSE`.
