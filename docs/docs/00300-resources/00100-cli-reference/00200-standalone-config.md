---
title: Standalone Configuration
slug: /cli-reference/standalone-config
---


A local database instance (as started by `spacetime start`) can be configured in `{data-dir}/config.toml`, where `{data-dir}` is the database's data directory. This directory is printed when you run `spacetime start`:

<pre class="shiki"><span>spacetimedb-standalone version: 1.0.0
spacetimedb-standalone path: /home/user/.local/share/spacetime/bin/1.0.0/spacetimedb-standalone
database running in data directory <b>/home/user/.local/share/spacetime/data</b></span></pre>

On Linux and macOS, this directory is by default `~/.local/share/spacetime/data`. On Windows, it's `%LOCALAPPDATA%\SpacetimeDB\data`.

## `config.toml`

- [`certificate-authority`](#certificate-authority)

- [`logs`](#logs)

- [`module-http`](#module-http)

- [`commitlog`](#commitlog)

- [`websocket`](#websocket)

### `certificate-authority`

```toml
[certificate-authority]
jwt-priv-key-path = "/path/to/id_ecdsas"
jwt-pub-key-path = "/path/to/id_ecdsas.pub"
```

The `certificate-authority` table lets you configure the public and private keys used by the database to sign tokens.

### `module-http`

```toml
[module-http]
enabled = false
```

The `module-http` table controls outbound HTTP requests initiated by database modules. Requests are enabled by default.
Setting `enabled` to `false` blocks outbound requests from procedures and module HTTP handlers. Inbound HTTP handlers remain unaffected.
Changing this setting requires restarting the server.

#### `module-http.allow-private`

```toml
[[module-http.allow-private]]
database = "c200..."
targets = ["127.0.0.1:9000", "10.0.5.0/24"]
```

By default, outbound module HTTP requests refuse private and special-purpose IP addresses. `[[module-http.allow-private]]` lets self-hosted operators opt in specific targets:

- `database`: Optional hex database identity. When omitted, the entry applies to every database published on this host.
- `targets`: Exact `ip:port` endpoints (for IP-literal URLs on that address and port) and private CIDR networks (also matched after DNS resolution). Unspecified (`0.0.0.0/8`, `::/128`), link-local / known cloud metadata (`169.254.0.0/16`, Alibaba `100.100.100.200/32`, `fe80::/10`, Oracle `fd00:c1::a9fe:a9fe/128`, AWS `fd00:ec2::254/128`, GCP `fd20:ce::254/128`), multicast, reserved, and IPv4-embedding IPv6 ranges (`::ffff:0:0/96`, NAT64, Teredo, 6to4) cannot be allow-listed.

Prefer exact `ip:port` endpoints over loopback CIDRs (`127.0.0.0/8`), which would expose other local services including SpacetimeDB's own HTTP and PostgreSQL ports. A CIDR network entry admits any hostname whose DNS record resolves into that range, including external domains; prefer exact endpoints when modules fetch user-supplied URLs. Redirects from public origins into allow-listed private destinations are refused.

### `logs`

```toml
[logs]
level = "error"
directives = [
    "spacetimedb=warn",
    "spacetimedb_standalone=info",
]
```

#### `logs.level`

Can be one of `"error"`, `"warn"`, `"info"`, `"debug"`, `"trace"`, or `"off"`, case-insensitive. Only log messages of the specified level or higher will be output; e.g. if set to `warn`, only `error` and `warn`-level messages will be logged.

#### `logs.directives`

A list of filtering directives controlling what messages get logged, which overwrite the global [`logs.level`](#logslevel). See [`tracing documentation`](https://docs.rs/tracing-subscriber/0.3/tracing_subscriber/filter/struct.EnvFilter.html#directives) for syntax. Note that this is primarily intended as a debugging tool, and log message fields and targets are not considered stable.

### `commitlog`

```toml
[commitlog]
log-format-version = 1
max-segment-size = 1073741824 # 1GiB
offset-index-interval-bytes = 4096
offset-index-require-segment-fsync = true
preallocate-segments = false
write-buffer-size = 131072 # 128KiB
```

The `commitlog` table configures local durability. These settings are advanced and may affect recovery behavior, disk usage, memory usage, and write throughput. Omitted fields use the server's built-in defaults.

#### `commitlog.log-format-version`

The maximum supported commitlog format version, also used for writing.

::::caution
This setting should not normally be changed from the commitlog crate's default. A reason to change it could be to make the server accept an older, incompatible commitlog.
::::

#### `commitlog.max-segment-size`

The maximum size in bytes to which commitlog segments should be allowed to grow.

#### `commitlog.offset-index-interval-bytes`

Number of bytes written to the commitlog after which an entry is added to the offset index.

#### `commitlog.offset-index-require-segment-fsync`

If `true`, require that the segment must be synced to disk before an index entry is added.

Setting this to `false` will update the index every `offset-index-interval-bytes`, even if the commitlog was not synced. This means that the index could contain non-existent entries in the event of a crash.

Setting this to `true` will update the index when the commitlog is synced, and `offset-index-interval-bytes` have been written. This means that the index could contain fewer index entries than strictly every `offset-index-interval-bytes`.

::::note
The commitlog operates correctly under both settings, but the choice can have performance implications.
::::

#### `commitlog.preallocate-segments`

If `true`, preallocate disk space for commitlog segments up to `commitlog.max-segment-size`. This has no effect unless commitlog fallocate support is enabled.

#### `commitlog.write-buffer-size`

Size in bytes of the memory buffer holding commit data before flushing to storage.

### `websocket`

```toml
[websocket]
ping-interval = "15s"
idle-timeout = "30s"
close-handshake-timeout = "250ms"
incoming-queue-length = 2048
```

#### `websocket.ping-interval`

Interval at which the server will send `Ping` frames to keep the connection alive.
Should be smaller than `websocket.idle-timeout` to be effective.

Values are strings of any format the [`humantime`] crate can parse.

#### `websocket.idle-timeout`

If the server hasn't received any data from the client (including `Pong` responses to previous `Ping`s it sent), it will consider the client unresponsive and close the connection.
Should be greater than `websocket.ping-interval` to be effective.

Values are strings of any format the [`humantime`] crate can parse.

#### `websocket.close-handshake-timeout`

Time the server waits for the client to respond to a graceful connection close. If the client doesn't respond within this timeout, the connection is dropped.

Values are strings of any format the [`humantime`] crate can parse.

#### `websocket.incoming-queue-length`

Maximum number of client messages the server will queue up in case it is not able to process them quickly enough. When the queue length exceeds this value, the server will start disconnecting clients.
Note that the limit is per client, not across all clients of a particular database.

[`humantime`]: https://crates.io/crates/humantime
