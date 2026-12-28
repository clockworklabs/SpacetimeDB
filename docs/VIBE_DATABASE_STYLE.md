# Vibe Database Style

A directory with a `.vibe` marker is in the Vibe review tier. Nothing in it is critical to the operation of the database: the database, the SDKs and the CLI build and run without this code.

Changes here may be vibe coded, which means an AI may write them in full. A person still approves every PR, but with a cursory review: they check that the change does what it says and stays inside Vibe directories, and they do not read every line. An `AGENTS.md` inside a Vibe directory still applies.

Code that the database, the SDKs or the CLI depend on does not belong here. If Vibe code becomes something they need, ask for the marker to be removed so that it gets Core review.

This document was written by an AI and given a cursory review, in keeping with the tier.
