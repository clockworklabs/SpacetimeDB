# Architecture

<p align="center">
    <img src="../../images/server-architecture.svg" alt="SpacetimeDB server architecture" width="100%">
</p>

This diagram shows what runs inside SpacetimeDB Standalone. The yellow areas run on the shared Tokio runtime: the HTTP, WebSocket, and Postgres servers, ControlDB, and each database's background workers. The purple area is each database's own thread, pinned to a core, where the ModuleHost runs reducers, SQL, and view updates one at a time against the in-memory datastore. The green arrows follow a reducer call through commit, after which the changes go to the commitlog on disk and to subscriptions, which push updates back to clients. The diagram is a plain SVG at `images/server-architecture.svg`, so you can edit it directly.
