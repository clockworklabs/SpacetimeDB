# Vibe Database Style

A directory with a `.vibe` marker is in the Vibe review tier. Nothing in it runs in the database server, so a change here cannot take a hosted database down. With one exception, nothing in it runs inside a customer's module either. The docs, the CLI, the client SDKs and the benchmark tools are Vibe.

The exception is the TypeScript package, `crates/bindings-typescript`, which is Vibe as a whole. It holds the TypeScript client SDK and the library that TypeScript modules are built on. That library is bundled into a module when it is built, so a change to it reaches a customer only when they upgrade the package and publish again.

Changes here may be vibe coded, which means an AI may write them in full. The automated AI reviewer reviews every PR here, and its approval is enough to merge one that touches only Vibe directories. No human review is required, so the author takes on the reviewer's responsibility: they check that the change does what it says and stays inside Vibe directories, and they act on the AI review's notes. An `AGENTS.md` inside a Vibe directory still applies.

The CLI and the SDKs here are public APIs. A breaking change to one that has been released ships only in a major version, and the AI reviewer does not approve it, so it needs a person even in a Vibe directory.

Code that the database server or the Rust, C# and C++ module libraries depend on does not belong here. If Vibe code becomes something they need, ask for the marker to be removed so that it gets Core review.

This document was written by an AI and given a cursory review, in keeping with the tier.
