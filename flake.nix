{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    # crane is a framework for building Rust projects in Nix,
    # which we prefer over alternatives because it better handles multi-crate workspaces.
    crane.url = "github:ipetkov/crane";
    flake-utils.url = "github:numtide/flake-utils";
    # rust-overlay provides more and more recent builds of the rust toolchain
    # than are available in nixpkgs.
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs = {
        nixpkgs.follows = "nixpkgs";
      };
    };
  };

  outputs = { self, nixpkgs, crane, flake-utils, rust-overlay, ... }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [
            (import rust-overlay)
          ];
        };

        inherit (pkgs) lib;

        # Block both roots because the compromised eMudhra intermediate CAs
        # can chain to either emSign's root or Comodo's AAA root.
        # Only the dev shell's CA bundle blocks them: an overlay of nixpkgs' `cacert` would change
        # the store path of every package that depends on it, which the binary cache then lacks,
        # so that Nix would build them all from source.
        filteredCacert = pkgs.cacert.override {
          blacklist = [ "emSign ECC Root CA - G3" "Comodo AAA Services root" ];
        };

        # Inject git commit in an env var around the build so that we can embed it in the binary
        # without calling into `git` during our build.
        # Note that `self.rev` is not set for builds with a dirty worktree, in which case we instead use `self.dirtyRev`.
        gitCommit = if (self ? rev) then self.rev else self.dirtyRev;

        # We fetch a precompiled v8 binary.
        # The rusty_v8 build.rs normally tries to download v8 artifacts during compilation,
        # but the Nix build sandbox doesn't give it network access.
        # Instead, download the archive in a Nix-friendly way with a recorded sha.
        librusty_v8 = pkgs.callPackage ./librusty_v8.nix {};

        # The Rust toolchain that we actually build with.
        rustStable = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;

        # An additional Rust toolchain we put in our devShell for rust-analyzer.
        rustNightly = pkgs.rust-bin.selectLatestNightlyWith (toolchain: toolchain.rust-analyzer);

        version = (craneLib.crateNameFromCargoToml { inherit src; }).version;

        craneLib = (crane.mkLib pkgs).overrideToolchain rustStable;

        # The whole tracked tree. The workspace tests need it, because they read fixtures, snapshots
        # and module sources from all over the repo at runtime.
        src = lib.cleanSource ./.;

        # Only the files that compiling the workspace reads: Rust and Cargo sources, plus the
        # non-Rust files that build scripts and `include_str!`s pull in. Building and linting
        # from this means edits to docs, SDKs or TypeScript don't invalidate those derivations.
        # If a build fails with "couldn't read" a file, add that file here.
        rustSrc = lib.fileset.toSource {
          root = ./.;
          fileset = lib.fileset.unions [
            # Also catches .cargo/config.toml, clippy.toml, .rustfmt.toml and rust-toolchain.toml.
            (lib.fileset.fileFilter (f: f.hasExt "rs" || f.hasExt "toml" || f.name == "Cargo.lock") ./.)
            # Embedded by crates/cli/build.rs.
            ./templates
            ./skills
            ./crates/bindings-typescript/package.json
            # Pulled in with `include_str!`.
            ./crates/bindings/README.md
            ./crates/cli/tools/sublime/SpacetimeDBSQL.sublime-syntax
            ./crates/core/src/host/v8/builtins
            ./crates/schema/src/reserved_identifiers.txt
            ./tools/ci/commands/llm-benchmark-summary/src/logo.svg
          ];
        };

        # Arguments we'll pass to all of our derivations.
        commonArgs = {
          src = rustSrc;
          strictDeps = true;
          # nativeBuildInputs are tools that are required to run during the build.
          # Usually this is stuff like programming language interpreters for build scripts.
          # In cross-compilation, these will be packages for the host machine's architecture.
          nativeBuildInputs = [
            pkgs.perl
            pkgs.python3
            pkgs.cmake
            pkgs.pkg-config
          ];
          # buildInputs are libraries that wind up in the target build.
          # In cross-compilation, these will be packages for the target machine's architecture.
          buildInputs = [
            pkgs.openssl
          ];
          # Add MacOS specific dependencies to either nativeBuildInputs or buildInputs with the following snippet:
          # ++ lib.optionals pkgs.stdenv.isDarwin [
          #   pkgs.whateverPackage
          # ];

          # Include our precompiled V8.
          RUSTY_V8_ARCHIVE = librusty_v8;
          # A fixed stand-in, so that the build scripts that read this don't shell out to `git`.
          # Only the packages get the real commit: putting it here would make every derivation,
          # the dependency build included, rebuild from scratch on every commit.
          SPACETIMEDB_NIX_BUILD_GIT_COMMIT = "nix-check";

          # Workaround for https://github.com/clockworklabs/SpacetimeDB/issues/3882
          # (fixed for CI in https://github.com/clockworklabs/SpacetimeDB/pull/3921).
          # The v8 crate's build.rs writes `librusty_v8.a` to
          # `$CARGO_TARGET_DIR/<profile>/gn_out/obj/`, which is outside the
          # directories cargo and crane treat as authoritative artifacts.
          # Mixed cargo invocations on the same target dir — including crane's
          # buildDepsOnly -> buildPackage handoff — can leave that file missing
          # while cargo still believes v8 is up to date, producing
          # "could not find native static library `rusty_v8`" at link time.
          # If the v8 build directory exists (so v8 has been built before) but
          # the static lib is gone, clean and rebuild just the v8 crate.
          preBuild = ''
            for profile in release debug; do
              target_dir="''${CARGO_TARGET_DIR:-target}"
              lib="$target_dir/$profile/gn_out/obj/librusty_v8.a"
              if compgen -G "$target_dir/$profile/build/v8-*" > /dev/null \
                 && [ ! -f "$lib" ]; then
                echo "librusty_v8.a missing at $lib; cleaning and rebuilding v8."
                cargo clean -p v8 || true
                if [ "$profile" = release ]; then
                  cargo build --release -p v8
                else
                  cargo build -p v8
                fi
              fi
            done
          '';
        };

        # Build a separate derivation containing our dependencies,
        # which can be cached and shared between `-cli` and `-standalone`.
        cargoArtifacts = craneLib.buildDepsOnly commonArgs;

        individualCrateArgs = commonArgs // {
          inherit cargoArtifacts version;
          SPACETIMEDB_NIX_BUILD_GIT_COMMIT = gitCommit;
          # We disable tests since we'll run them all in the checks target
          doCheck = false;
        };

        makeSpacetimePackage = name: craneLib.buildPackage (individualCrateArgs // {
          pname = name;
          cargoExtraArgs = "-p ${name}";
        });

        spacetimedb-cli = makeSpacetimePackage "spacetimedb-cli";

        spacetimedb-standalone = makeSpacetimePackage "spacetimedb-standalone";

        # I've chosen not to package spacetimedb-update, since it won't work on Nix systems anyways.

        # Combine -standalone and -cli into a single derivation, with -cli named as spacetime.
        # It would be nice to use `symlinkJoin` here, but our re-exec machinery to have -cli call into -standalone
        # misbehaves when the two binaries are neighboring symlinks to real files in different directories.
        # So we just copy them.
        spacetime = pkgs.runCommand "spacetime-${version}" {} ''
          mkdir -p $out/bin

          cp ${spacetimedb-cli}/bin/spacetimedb-cli $out/bin/spacetime
          cp ${spacetimedb-standalone}/bin/spacetimedb-standalone $out/bin/spacetimedb-standalone
        '';
      in
        {
          checks = {
            inherit spacetimedb-cli spacetimedb-standalone;

            workspace-clippy = craneLib.cargoClippy (commonArgs // {
              inherit cargoArtifacts;
              cargoClippyExtraArgs = "--all-targets -- --deny warnings";
            });

            workspace-fmt = craneLib.cargoFmt {
              src = rustSrc;
            };

            workspace-test = craneLib.cargoTest (commonArgs // {
              inherit src cargoArtifacts;
              partitions = 1;
              partitionType = "count";
              # I (pgoldman 2025-10-17) have not figured out a sensible packaging of Unreal or of the .NET WASI SDK.
              # The SDK reauth tests attempt to create files in the home directory, which the nix sandbox disallows.
              cargoTestExtraArgs = "--workspace -- --skip unreal --skip csharp --skip reauth";
            });

            # TODO: Also run smoketests.
          };

          packages = {
            inherit spacetimedb-cli spacetimedb-standalone spacetime;
            default = spacetime;
          };

          devShells.default = craneLib.devShell {
            checks = self.checks.${system};

            inputsFrom = [ spacetimedb-standalone spacetimedb-cli ];

            # Required to make jemalloc_tikv_sys build in local development, otherwise you get:
            #   /nix/store/0zv32kh0zb4s1v4ld6mc99vmzydj9nm9-glibc-2.40-66-dev/include/features.h:422:4: warning: #warning _FORTIFY_SOURCE requires compiling with optimization (-O) [-Wcpp]
            #    422 | #  warning _FORTIFY_SOURCE requires compiling with optimization (-O)
            #        |    ^~~~~~~
            #  In file included from /nix/store/0zv32kh0zb4s1v4ld6mc99vmzydj9nm9-glibc-2.40-66-dev/include/bits/libc-header-start.h:33,
            #                   from /nix/store/0zv32kh0zb4s1v4ld6mc99vmzydj9nm9-glibc-2.40-66-dev/include/math.h:27,
            #                   from include/jemalloc/internal/jemalloc_internal_decls.h:4,
            #                   from include/jemalloc/internal/jemalloc_preamble.h:5,
            #                   from src/pac.c:1:
            CFLAGS = "-O";
            # Make development tools and Nix downloads use the filtered CA bundle.
            SSL_CERT_FILE = "${filteredCacert}/etc/ssl/certs/ca-bundle.crt";
            NIX_SSL_CERT_FILE = "${filteredCacert}/etc/ssl/certs/ca-bundle.crt";

            packages = [
              rustStable
              rustNightly
              pkgs.cargo-insta
              # Pinned to match WASM_BINDGEN_VERSION in
              # crates/bindings-typescript/scripts/generate-test-utils-wasm.mjs.
              pkgs.wasm-bindgen-cli_0_2_104
            ];
          };
        }
    );
}
