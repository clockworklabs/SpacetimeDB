---
title: "spacetime dev"
slug: /databases/developing
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';
import { CppModuleVersionNotice } from "@site/src/components/CppModuleVersionNotice";

# `spacetime dev`

This guide covers how to create a new SpacetimeDB database module project.

## Prerequisites

First, [install the SpacetimeDB CLI](https://spacetimedb.com/install).

## Regenerate Bindings Manually

`spacetime dev` regenerates bindings during development. To regenerate them
separately, run `spacetime generate` from the project root using your
`spacetime.json` configuration, or run `npm run spacetime:generate` if your
TypeScript template provides that script in `package.json`.

Do not assume `npm run generate` exists in a scaffolded TypeScript project.
`spacetime init` removes template-maintenance scripts that invoke `gen-bindings`:
that Cargo tool exists only inside the SpacetimeDB repository, not in your app.

## Interactive Development with `spacetime dev`

The fastest way to get started developing a database module is with `spacetime dev`. This interactive command guides you through creating a new SpacetimeDB project with hot-reloading - whenever you save changes to your module code, SpacetimeDB automatically rebuilds and republishes your module.

:::caution
`spacetime dev` is currently an unstable command and may change in the future.
:::

### Getting Started

Run the command from your terminal:

```bash
spacetime dev
```

**First Time Setup**

If no SpacetimeDB project is found in the current directory, you'll be guided through creating a new one:

**Step 1: Project Name**
Enter a name for your project (e.g., `my-project`)

**Step 2: Project Path**
Choose where to create the project files (defaults to `./<project-name>`)

**Step 3: Select a Client Type**
Choose how you want to develop:

- **React** - React web app with TypeScript server (recommended for web apps)
- **Use Template** - Choose from built-in templates or clone from GitHub
- **None** - Server module only

**Existing Projects**

If you run `spacetime dev` in a directory with an existing SpacetimeDB project (containing a `spacetimedb/` directory), it will skip setup and enter development mode directly, connecting to your database and watching for file changes.

### Client Type Options

#### React

Creates a full-stack React web application with:

- TypeScript server module
- React frontend with SpacetimeDB client SDK
- Pre-configured hot-reloading for both client and server

#### Use Template
Choose from several built-in templates:

- `basic-ts` - Basic TypeScript client and server stubs
- `basic-cs` - Basic C# client and server stubs
- `basic-rs` - Basic Rust client and server stubs
- `basic-cpp` - Basic C++ server stubs
- `react-ts` - React web app with TypeScript server
- `chat-console-rs` - Complete Rust chat implementation
- `chat-console-cs` - Complete C# chat implementation
- `chat-react-ts` - Complete TypeScript chat implementation
- `fleet-cards-react-ts` - Turn-based card game with React and TypeScript server

You can also clone an existing project by entering a GitHub repository (`owner/repo`) or git URL.

#### None

Creates a server module only, without any client code. You'll choose your server language:

- **TypeScript** - Server module in TypeScript
- **Rust** - Server module in Rust
- **C#** - Server module in C#
- **C++** - Server module in C++

The server code will be created in a `spacetimedb/` subdirectory within your project.

### What Happens Next

After completing setup, `spacetime dev`:

- Starts a local SpacetimeDB server
- Creates a new database
- Builds and publishes your module to the database
- Watches your source files for changes
- Automatically rebuilds and republishes when you save changes
- **Runs your client development server** (if configured)

Your database will be available at `https://maincloud.spacetimedb.com`.

### Receiver dependencies

For [inter-database calls](./00650-inter-database-communication.md), the **sending database** needs module bindings for the **receiving database** whose reducers it calls. These are distinct from the client bindings used by clients. Rust, TypeScript, C#, and C++ modules support receiver bindings.

When the root database in `spacetime.json` declares `dependencies`, `dev` generates those receiver bindings **before** building the sending module, including on rebuilds. It watches receiving module source paths as well as published module sources, even when the receiving modules are outside the sending module directory. Child targets may provide receiving module source settings, but their own dependency arrays are not processed by `dev`.

`--skip-generate` skips both receiver and client binding generation and removes receiver-only watch paths; it does not supply missing bindings. `--skip-publish` does not skip generation. See the [receiver dependency reference](/cli-reference/spacetime-json#receiver-dependencies) for configuration and language support.

### Client Development Server

`spacetime dev` can automatically run your client's development server alongside the SpacetimeDB module. This is configured via the `spacetime.json` file in your project root:

```json
{
  "dev": {
    "run": "npm run dev"
  }
}
```

The client command can be:
- Auto-detected from your project (package.json, Cargo.toml, .csproj)
- Configured in `spacetime.json`
- Overridden via CLI flag: `spacetime dev --run "yarn dev"`
- Disabled with: `spacetime dev --server-only`

When you run `spacetime init` with a client template, a default client command is automatically configured in `spacetime.json` based on your project type.

### Project Structure

After initialization, your project will contain:

<Tabs groupId="server-language" queryString>
<TabItem value="typescript" label="TypeScript">

```text
my-project/
├── spacetimedb/            # Server module code
│   ├── package.json
│   ├── tsconfig.json
│   └── src/
│       └── index.ts
├── src/                    # Client code
│   └── module_bindings/    # Generated client bindings
├── package.json
├── tsconfig.json
├── spacetime.json          # SpacetimeDB configuration
└── README.md
```

</TabItem>
<TabItem value="csharp" label="C#">

```text
my-project/
├── spacetimedb/            # Server module code
│   ├── StdbModule.csproj
│   └── Lib.cs
├── module_bindings/        # Generated client bindings
├── client.csproj
├── Program.cs
├── spacetime.json          # SpacetimeDB configuration
└── README.md
```

</TabItem>
<TabItem value="rust" label="Rust">

```text
my-project/
├── spacetimedb/            # Server module code
│   ├── Cargo.toml
│   └── src/
│       └── lib.rs
├── src/                    # Client code
│   └── module_bindings/    # Generated client bindings
├── Cargo.toml
├── spacetime.json          # SpacetimeDB configuration
├── .gitignore
└── README.md
```

</TabItem>
<TabItem value="cpp" label="C++">

<CppModuleVersionNotice />

```text
my-project/
├── spacetimedb/            # Server module code (C++)
│   ├── CMakeLists.txt
│   └── src/
│       └── lib.cpp
└── README.md
```

</TabItem>
</Tabs>

## Alternative: Manual Project Creation

If you prefer more control over the development workflow, you can create a database module project manually and use the standard build and publish workflow.

### Create a New Project with `spacetime init`

<Tabs groupId="server-language" queryString>
<TabItem value="typescript" label="TypeScript">

```bash
spacetime init --lang typescript --project-path ./my-project my-project
cd my-project
```

This creates a new TypeScript project with:

- A `package.json` configured for SpacetimeDB
- A `src/index.ts` with a sample module
- Sample table and reducer definitions

</TabItem>
<TabItem value="csharp" label="C#">

```bash
spacetime init --lang csharp --project-path ./my-project my-project
cd my-project
```

This creates a new C# project with:

- A `StdbModule.csproj` configured for SpacetimeDB
- A `Lib.cs` with a sample module
- Sample table and reducer definitions

</TabItem>
<TabItem value="rust" label="Rust">

```bash
spacetime init --lang rust --project-path ./my-project my-project
cd my-project
```

This creates a new Rust project with:

- A `Cargo.toml` configured for SpacetimeDB
- A `src/lib.rs` with a sample module
- Sample table and reducer definitions

</TabItem>
<TabItem value="cpp" label="C++">

```bash
spacetime init --lang cpp --project-path ./my-project my-project
cd my-project
```

This creates a new C++ project with:

- A `CMakeLists.txt` configured for SpacetimeDB
- A `src/lib.cpp` with a sample module
- Sample table and reducer definitions

</TabItem>
</Tabs>

## Next Steps

After creating your database module:

- Learn about [Tables](../00300-tables.md), [Reducers](../00200-functions/00300-reducers/00300-reducers.md), and [Procedures](../00200-functions/00400-procedures.md)
- [Build and publish your module](./00300-spacetime-publish.md)
