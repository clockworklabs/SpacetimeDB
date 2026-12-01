# syntax=docker/dockerfile:1.7

# release: Spacetime 2.16.3 from its GitHub release and npm.
# checkout: compile this checkout instead, for local testing only.
ARG SPACETIME_DEPS=release

FROM docker:29.6.2-cli@sha256:feb2d49bd65f274b3e4b4620beabe2f4691e5287e496da9fbc9830ed5f780676 AS docker-cli
FROM mcr.microsoft.com/playwright:v1.62.1-noble@sha256:c091b21d9fae78c76e85cd4356431e9b018402f172a214fc7d7a5e9a7e29d8ac AS source
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
RUN apt-get update && apt-get install -y --no-install-recommends lsof=4.95.0-1build3 util-linux \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /workspace
# Git metadata is mounted only for trusted source export/verification. It is never
# copied into an image layer. Release builds require a clean normal Git checkout.
RUN --mount=type=bind,target=/checkout \
    git -c safe.directory=/checkout -C /checkout archive HEAD | tar -x -C /workspace
WORKDIR /workspace/tools/stack-bench
RUN corepack enable && pnpm -C /workspace --filter spacetimedb install --frozen-lockfile --ignore-scripts \
    && pnpm install --frozen-lockfile --ignore-scripts && pnpm run build \
    && node dist/src/references/reference-fixtures.js \
    && node dist/commands/check-calibration.js \
    && rm -rf /workspace/node_modules /workspace/crates/bindings-typescript/node_modules
# Normalize checkout text as Git does on Windows; explicit .gitattributes still apply.
RUN --mount=type=bind,target=/checkout \
    GIT_OPTIONAL_LOCKS=0 GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=safe.directory GIT_CONFIG_VALUE_0=/checkout \
    GIT_CONFIG_KEY_1=core.autocrlf GIT_CONFIG_VALUE_1=input \
    node --input-type=module -e 'import {writeFileSync} from "node:fs"; import {releaseSourceIdentity} from "./dist/src/releases/release-source.js"; writeFileSync("/workspace/stack-bench-source.json",JSON.stringify(releaseSourceIdentity("/checkout")));'

FROM rust:1.93-slim-bookworm@sha256:8f8609d448e821fbc0e44241bc5ca4ce49663cc6306ff1a17f655a0e2a7cd084 AS binary-build
RUN apt-get update -qq && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev build-essential clang cmake perl git curl python3 \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /workspace
COPY --from=source /workspace/ ./
# The existing source-archive path in cli/build.rs avoids retaining Git metadata.
# Their build scripts embed the commit but do not rerun when only the commit changes,
# so the cached target must not keep their outputs.
RUN --mount=type=cache,id=stack-bench-rust-target,target=/target \
    --mount=type=cache,id=stack-bench-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=stack-bench-cargo-git,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=stack-bench-rustup,target=/usr/local/rustup,sharing=locked \
    export SPACETIMEDB_NIX_BUILD_GIT_COMMIT="$(python3 -c 'import json; print(json.load(open("stack-bench-source.json"))["revision"])')" \
    && CARGO_TARGET_DIR=/target cargo clean --release -p spacetimedb-cli -p spacetimedb-codegen \
    && CARGO_TARGET_DIR=/target cargo build --release --locked \
      -p spacetimedb-cli --bin spacetimedb-cli \
      -p spacetimedb-standalone --bin spacetimedb-standalone \
    && mkdir -p /binaries \
    && cp /target/release/spacetimedb-cli /target/release/spacetimedb-standalone /binaries/

FROM source AS sdk-build
WORKDIR /workspace
RUN pnpm --filter spacetimedb install --frozen-lockfile --ignore-scripts \
    && pnpm --filter spacetimedb run build \
    && test -f crates/bindings-typescript/dist/server/index.d.ts \
    && test -f crates/bindings-typescript/dist/server/index.mjs \
    && cp --remove-destination licenses/BSL.txt crates/bindings-typescript/LICENSE.txt \
    && cd crates/bindings-typescript && pnpm pack --out /workspace/spacetimedb.tgz

FROM source AS spacetime-checkout
RUN --mount=type=bind,target=/checkout \
    GIT_OPTIONAL_LOCKS=0 GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=safe.directory GIT_CONFIG_VALUE_0=/checkout \
    GIT_CONFIG_KEY_1=core.autocrlf GIT_CONFIG_VALUE_1=input \
    node --input-type=module -e 'import {writeFileSync} from "node:fs"; import {binarySourceIdentity} from "./dist/src/releases/release-source.js"; writeFileSync("/workspace/stack-bench-binary-source.json",JSON.stringify(binarySourceIdentity("/checkout")));'
COPY --from=binary-build /binaries/ ./container/bin/
COPY --from=sdk-build /workspace/spacetimedb.tgz /workspace/spacetimedb.tgz
RUN node dist/container/binary-provenance.js record-checkout \
      --root /workspace/tools/stack-bench --source-file /workspace/stack-bench-binary-source.json

FROM source AS spacetime-release
ADD --checksum=sha256:e2731e956a339d01a75500b164e7922fa3dd02a7315aecd35ed22d61a13fb338 \
    https://github.com/clockworklabs/SpacetimeDB/releases/download/v2.16.3/spacetime-x86_64-unknown-linux-gnu.tar.gz \
    /tmp/spacetime.tar.gz
# A downloaded file is root-only by default; the agent's sandbox user must read the SDK.
ADD --chmod=0644 --checksum=sha256:fc2c23efa37234cd2e054e0457286293fce0300db1c1714cbac451ffd0d84230 \
    https://registry.npmjs.org/spacetimedb/-/spacetimedb-2.16.3.tgz /workspace/spacetimedb.tgz
RUN mkdir -p container/bin \
    && tar -xzf /tmp/spacetime.tar.gz -C container/bin spacetimedb-cli spacetimedb-standalone \
    && rm /tmp/spacetime.tar.gz \
    && node dist/container/binary-provenance.js record-release \
      --root /workspace/tools/stack-bench --version 2.16.3

FROM spacetime-${SPACETIME_DEPS} AS stack-bench-build
RUN mkdir /workspace/spacetime-sdk \
    && tar -xzf /workspace/spacetimedb.tgz --strip-components=1 -C /workspace/spacetime-sdk \
    && pnpm prune --prod --ignore-scripts

# pnpm run build:linux-cli exports the same binaries the image installs.
FROM scratch AS binary-export
COPY --from=stack-bench-build /workspace/tools/stack-bench/container/bin/ /bin/
COPY --from=stack-bench-build /workspace/tools/stack-bench/container/spacetimedb-binaries.json /spacetimedb-binaries.json

FROM mcr.microsoft.com/playwright:v1.62.1-noble@sha256:c091b21d9fae78c76e85cd4356431e9b018402f172a214fc7d7a5e9a7e29d8ac

ENV NODE_ENV=production \
    PLAYWRIGHT_BROWSERS_PATH=/ms-playwright

COPY --from=docker-cli /usr/local/bin/docker /usr/local/bin/docker
COPY --from=docker-cli /usr/local/libexec/docker/cli-plugins /usr/local/libexec/docker/cli-plugins
ADD --checksum=sha256:4629c757b7618056f8ddd7e2625ae9fdd94c0372a65049520bc7d9df9efc7f71 \
    https://github.com/sigstore/cosign/releases/download/v3.1.3/cosign-linux-amd64 \
    /usr/local/bin/cosign

RUN apt-get update \
    && apt-get install -y --no-install-recommends lsof=4.95.0-1build3 nftables util-linux \
    && chmod 0555 /usr/local/bin/cosign \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /opt/stack-bench
LABEL org.opencontainers.image.title="StackBench controller"

COPY --from=stack-bench-build /workspace/tools/stack-bench/ ./
COPY --from=stack-bench-build /workspace/stack-bench-source.json ./source-identity.json
RUN chmod 0555 /opt/stack-bench/dist/container/browser-pipe.js
COPY --from=source /workspace/skills/ /skills/
COPY --from=stack-bench-build /workspace/spacetime-sdk/ /opt/stack-bench-embedded-deps/bindings-typescript/
COPY --from=stack-bench-build /workspace/spacetimedb.tgz /opt/stack-bench-embedded-deps/spacetimedb.tgz

RUN node dist/container/binary-provenance.js verify --root /opt/stack-bench \
    && test "$(node -p "require('playwright/package.json').version")" = "1.62.1" \
    && rm -rf tests dist/tests \
    && node --input-type=module -e 'import {AGENT_ADAPTER_REGISTRY,agentAdapterIdentity} from "./dist/src/agents/agent-adapters.js"; for (const id of AGENT_ADAPTER_REGISTRY.ids) agentAdapterIdentity(AGENT_ADAPTER_REGISTRY.get(id));' \
    && node --input-type=module -e 'import {resolveGuidanceProfile} from "./dist/src/campaigns/condition-compiler.js"; resolveGuidanceProfile("neutral-dev",["mongodb","postgres","spacetime"]);' \
    && install -m 0555 container/bin/spacetimedb-cli \
      /opt/stack-bench-embedded-deps/spacetimedb-cli \
    && install -m 0555 container/bin/spacetimedb-standalone \
      /opt/stack-bench-embedded-deps/spacetimedb-standalone \
    && tar -tzf /opt/stack-bench-embedded-deps/spacetimedb.tgz | grep -Fxq package/dist/server/index.d.ts \
    && tar -tzf /opt/stack-bench-embedded-deps/spacetimedb.tgz | grep -Fxq package/dist/server/index.mjs \
    && cd /opt/stack-bench \
    && node dist/appliance/dependency-volume.js manifest \
      --source /opt/stack-bench-embedded-deps \
      --out /opt/stack-bench/dependency-manifest.json \
    && node dist/appliance/dependency-volume.js verify \
      --target /opt/stack-bench-embedded-deps \
      --manifest /opt/stack-bench/dependency-manifest.json \
    && rm -rf results .loop-test

# Direct launches use the image's pinned dependencies; Compose can override them.
ENV SPACETIME_BIN=/opt/stack-bench-embedded-deps/spacetimedb-cli \
    STDB_PACKAGE=/opt/stack-bench-embedded-deps/bindings-typescript

ENTRYPOINT ["node", "/opt/stack-bench/dist/appliance/controller.js"]
CMD ["--help"]
