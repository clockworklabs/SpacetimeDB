use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use std::{fmt, io};

use anyhow::Context;
use serde::Deserialize;
use spacetimedb_lib::{ConnectionId, Identity};
use spacetimedb_paths::cli::{ConfigDir, PrivKeyPath, PubKeyPath};
use spacetimedb_paths::server::{ConfigToml, MetadataTomlPath};

/// Parse a TOML file at the given path, returning `None` if the file does not exist.
///
/// **WARNING**: Comments and formatting in the file will be lost.
pub fn parse_config<T: serde::de::DeserializeOwned>(path: &Path) -> anyhow::Result<Option<T>> {
    match std::fs::read_to_string(path) {
        Ok(contents) => {
            let config =
                toml::from_str(&contents).with_context(|| format!("invalid TOML syntax in {}", path.display()))?;
            Ok(Some(config))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct MetadataFile {
    pub version: semver::Version,
    pub edition: String,

    #[serde(skip_serializing_if = "Option::is_none")]
    /// Unused and always `None` in SpacetimeDB-standalone,
    /// but used by SpacetimeDB-cloud.
    pub client_connection_id: Option<ConnectionId>,
}

impl MetadataFile {
    pub fn new(edition: &str) -> Self {
        let mut current_version: semver::Version = env!("CARGO_PKG_VERSION").parse().unwrap();
        // set the patch version of newly-created metadata files to 0 -- v1.0.0
        // set `cmp.patch = Some(file_version.patch)` when checking version
        // compatibility, meaning it won't be forwards-compatible with a
        // database claiming to be created on v1.0.1, even though that should
        // work. This can be changed once we release v1.1.0, since we don't
        // care about its DBs being backwards-compatible with v1.0.0 anyway.
        if let semver::Version { major: 1, minor: 0, .. } = current_version {
            current_version.patch = 0;
        }
        Self {
            version: current_version,
            edition: edition.to_owned(),
            client_connection_id: None,
        }
    }

    pub fn read(path: &MetadataTomlPath) -> anyhow::Result<Option<Self>> {
        parse_config(path.as_ref())
    }

    pub fn write(&self, path: &MetadataTomlPath) -> io::Result<()> {
        path.write(self.to_string())
    }

    fn check_compatibility(previous: &Self, current: &Self, metafile: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(
            previous.edition == current.edition,
            "metadata.toml at {} indicates that this database is from a different \
            edition of SpacetimeDB (running {:?}, but this database is {:?})",
            metafile.display(),
            current.edition,
            previous.edition,
        );

        // This is mostly redundant with the caret comparison below, but
        // pre-releases make it annoying.
        if previous.version == current.version {
            return Ok(());
        }

        // Special-case: SpacetimeDB 2.x can run 1.x databases.
        if previous.version.major == 1 && current.version.major == 2 {
            return Ok(());
        }

        // Pre-releases of a major version (e.g. 3.0.0-rc1) are distinct from everything else:
        // they may only run against exactly the same version (handled above).
        if !current.version.pre.is_empty() && current.version.minor == 0 && current.version.patch == 0 {
            anyhow::bail!(
                "metadata.toml indicates that this database is from {:?}, which is not compatible with the running major pre-release {:?}.",
                previous.version,
                current.version,
            );
        }

        // Compatible if the major version matches and the running minor is not older.
        // Patch versions and (non-major) pre-release suffixes are ignored, so patch
        // downgrades and running minor/patch pre-releases are allowed.
        // (`semver::Comparator::matches` can't be used here: it rejects every
        // pre-release unless the comparator names the same major.minor.patch.)
        if previous.version.major == current.version.major && previous.version.minor <= current.version.minor {
            return Ok(());
        }

        let relation = if previous.version > current.version {
            "a newer, incompatible"
        } else if previous.version < current.version {
            "an older, incompatible"
        } else {
            "an incompatible"
        };
        anyhow::bail!(
            "metadata.toml indicates that you are running {relation} database. Your running version is {:?}, but the database on disk is from {:?}.",
            current.version,
            previous.version,
        );
    }

    /// Check if this meta file is compatible with the default meta
    /// file of a just-started database, and if so return the metadata
    /// to write back to the file.
    ///
    /// `self` is the metadata file read from a database, and current is
    /// the default metadata file that the active database version would
    /// right to a new database.
    pub fn check_compatibility_and_update(mut self, current: Self, metafile: &Path) -> anyhow::Result<Self> {
        Self::check_compatibility(&self, &current, metafile)?;
        // bump the version in the file only if it's being run in a newer database.
        self.version = std::cmp::max(self.version, current.version);
        Ok(self)
    }
}

impl fmt::Display for MetadataFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "# THIS FILE IS GENERATED BY SPACETIMEDB, DO NOT MODIFY!")?;
        writeln!(f)?;
        f.write_str(&toml::to_string(self).unwrap())
    }
}

#[derive(Default)]
pub struct ConfigFile {
    pub certificate_authority: Option<CertificateAuthority>,
    pub logs: LogConfig,
    pub module_http: ModuleHttpConfig,
    pub wasm: WasmConfig,
    pub v8: V8Config,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
struct ConfigFileToml {
    #[serde(default)]
    certificate_authority: Option<CertificateAuthority>,
    #[serde(default)]
    logs: LogConfig,
    #[serde(default)]
    module_http: ModuleHttpConfig,
    #[serde(default)]
    wasm: WasmConfigToml,
    #[serde(default)]
    v8: V8ConfigToml,
    #[serde(default)]
    v8_heap_policy: V8HeapPolicyConfig,
}

impl<'de> serde::Deserialize<'de> for ConfigFile {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let config = ConfigFileToml::deserialize(deserializer)?;
        Ok(Self {
            certificate_authority: config.certificate_authority,
            logs: config.logs,
            module_http: config.module_http,
            wasm: WasmConfig {
                procedure_instance_pool_size: config.wasm.procedure_instance_pool_size,
            },
            v8: V8Config {
                procedure_instance_pool_size: config.v8.procedure_instance_pool_size,
                heap_policy: config.v8_heap_policy,
            },
        })
    }
}

impl ConfigFile {
    pub fn read(path: &ConfigToml) -> anyhow::Result<Option<Self>> {
        parse_config(path.as_ref())
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct CertificateAuthority {
    pub jwt_priv_key_path: PrivKeyPath,
    pub jwt_pub_key_path: PubKeyPath,
}

impl CertificateAuthority {
    pub fn in_cli_config_dir(dir: &ConfigDir) -> Self {
        Self {
            jwt_priv_key_path: dir.jwt_priv_key(),
            jwt_pub_key_path: dir.jwt_pub_key(),
        }
    }

    pub fn get_or_create_keys(&self) -> anyhow::Result<crate::auth::JwtKeys> {
        crate::auth::get_or_create_keys(self)
    }
}

#[serde_with::serde_as]
#[derive(Clone, serde::Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub struct LogConfig {
    #[serde_as(as = "Option<serde_with::DisplayFromStr>")]
    pub level: Option<tracing_core::LevelFilter>,
    #[serde(default)]
    pub directives: Vec<String>,
}

/// Controls outbound HTTP requests initiated by database modules.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct ModuleHttpConfig {
    /// Whether modules may issue outbound HTTP requests.
    pub enabled: bool,
    /// Private or special-purpose destinations that modules may reach
    /// (`[[module-http.allow-private]]`), which are refused otherwise.
    pub allow_private: Vec<AllowPrivateConfig>,
}

impl Default for ModuleHttpConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_private: Vec::new(),
        }
    }
}

impl ModuleHttpConfig {
    /// Returns the private or special-purpose destinations that the module of
    /// `database` is permitted to reach.
    pub fn allowed_private_targets(&self, database: &Identity) -> Arc<[PrivateTarget]> {
        self.allow_private
            .iter()
            .filter(|entry| entry.database.is_none_or(|allowed_db| allowed_db == *database))
            .flat_map(|entry| entry.targets.iter().copied())
            .collect()
    }
}

/// One `[[module-http.allow-private]]` entry scoping private outbound HTTP
/// targets to a single database (or all databases on this host).
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct AllowPrivateConfig {
    /// The database's identity, in hex. Omit to apply to every database on this host.
    #[serde(default, deserialize_with = "de_opt_identity")]
    pub database: Option<Identity>,
    /// Endpoints (`127.0.0.1:9000`, `[::1]:9000`) and networks (`10.0.5.0/24`).
    /// An endpoint applies to IP-literal URLs with that exact address and port;
    /// a host name that resolves to a private address requires a network entry.
    pub targets: Vec<PrivateTarget>,
}

fn de_opt_identity<'de, D>(deserializer: D) -> Result<Option<Identity>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    raw.map(|s| {
        Identity::from_hex(&s)
            .map_err(|err| serde::de::Error::custom(format!("invalid database identity {s:?}: {err}")))
    })
    .transpose()
}

/// A validated private or special-purpose destination permitted by `[[module-http.allow-private]]`:
/// an exact endpoint (`127.0.0.1:9000`, `[::1]:9000`) or a CIDR network (`10.0.5.0/24`).
///
/// Always constructed through fallible validation so Rust callers cannot bypass
/// hard-denied range or CIDR prefix checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrivateTarget(PrivateTargetInner);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrivateTargetInner {
    Endpoint(SocketAddr),
    Network { addr: IpAddr, prefix: u8 },
}

impl PrivateTarget {
    /// Constructs a validated exact `ip:port` endpoint target.
    pub fn endpoint(endpoint: SocketAddr) -> Result<Self, String> {
        if endpoint.port() == 0 {
            return Err(format!("endpoint target {endpoint:?} must specify a non-zero port"));
        }
        if is_disallowed_target_ip(endpoint.ip()) {
            return Err(format!(
                "endpoint target {endpoint:?} is in link-local, cloud metadata, unspecified, multicast, reserved, or IPv4-embedding IPv6 space, which cannot be allow-listed"
            ));
        }
        let prefix = if endpoint.ip().is_ipv4() { 32 } else { 128 };
        if !cidr_within_allowable_private_range(endpoint.ip(), prefix) {
            return Err(format!(
                "endpoint target {endpoint:?} must be within a private or loopback range (public addresses do not need allow-private)"
            ));
        }
        Ok(Self(PrivateTargetInner::Endpoint(endpoint)))
    }

    /// Constructs a validated private CIDR `ip/prefix` network target.
    pub fn network(addr: IpAddr, prefix: u8) -> Result<Self, String> {
        let max = if addr.is_ipv4() { 32 } else { 128 };
        if prefix == 0 || prefix > max {
            return Err(format!(
                "invalid CIDR prefix length in \"{addr}/{prefix}\" (must be 1..={max})"
            ));
        }
        if cidr_overlaps_disallowed(addr, prefix) {
            return Err(format!(
                "network target \"{addr}/{prefix}\" overlaps link-local, cloud metadata (including fd00:ec2::254), unspecified, multicast, reserved, or IPv4-embedding IPv6 space, which cannot be allow-listed"
            ));
        }
        if !cidr_within_allowable_private_range(addr, prefix) {
            return Err(format!(
                "network target \"{addr}/{prefix}\" must lie within a private or loopback CIDR range (for example 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, ::1/128, or a ULA subnet excluding fd00:ec2::254)"
            ));
        }
        Ok(Self(PrivateTargetInner::Network {
            addr: mask_network(addr, prefix),
            prefix,
        }))
    }
}

impl std::str::FromStr for PrivateTarget {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || format!("{s:?} is neither `ip:port` nor `ip/prefix`");
        match s.split_once('/') {
            Some((addr, prefix)) => {
                let addr: IpAddr = addr.parse().map_err(|_| invalid())?;
                let prefix: u8 = prefix.parse().map_err(|_| invalid())?;
                Self::network(addr, prefix)
            }
            None => {
                let endpoint: SocketAddr = s.parse().map_err(|_| invalid())?;
                Self::endpoint(endpoint)
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for PrivateTarget {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

impl PrivateTarget {
    /// Returns whether this target allows `ip` and, when known, `port`.
    ///
    /// Hard-denied destinations (link-local, cloud metadata including `fd00:ec2::254`,
    /// unspecified, multicast, reserved, and IPv4-embedding IPv6 ranges) are always
    /// refused before evaluating this rule.
    ///
    /// An endpoint requires a known matching port, so it never matches a host
    /// name resolved through DNS (where the resolver does not see the port).
    /// A network matches any port within its CIDR range.
    pub fn allows(&self, ip: IpAddr, port: Option<u16>) -> bool {
        if is_disallowed_target_ip(ip) {
            return false;
        }
        match self.0 {
            PrivateTargetInner::Endpoint(endpoint) => endpoint.ip() == ip && port == Some(endpoint.port()),
            PrivateTargetInner::Network { addr, prefix } => in_network(ip, addr, prefix),
        }
    }
}

fn ipv4_mask(prefix: u8) -> u32 {
    debug_assert!(prefix <= 32);
    u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0)
}

fn ipv6_mask(prefix: u8) -> u128 {
    debug_assert!(prefix <= 128);
    u128::MAX.checked_shl(128 - u32::from(prefix)).unwrap_or(0)
}

fn mask_network(addr: IpAddr, prefix: u8) -> IpAddr {
    match addr {
        IpAddr::V4(ip) => IpAddr::V4(Ipv4Addr::from(u32::from(ip) & ipv4_mask(prefix))),
        IpAddr::V6(ip) => IpAddr::V6(Ipv6Addr::from(u128::from(ip) & ipv6_mask(prefix))),
    }
}

fn in_network(ip: IpAddr, network: IpAddr, prefix: u8) -> bool {
    match (ip, network) {
        (IpAddr::V4(ip), IpAddr::V4(network)) => {
            let mask = ipv4_mask(prefix);
            u32::from(ip) & mask == u32::from(network) & mask
        }
        (IpAddr::V6(ip), IpAddr::V6(network)) => {
            let mask = ipv6_mask(prefix);
            u128::from(ip) & mask == u128::from(network) & mask
        }
        _ => false,
    }
}

fn cidrs_overlap(a: IpAddr, a_prefix: u8, b: IpAddr, b_prefix: u8) -> bool {
    in_network(a, b, a_prefix.min(b_prefix))
}

fn cidr_is_subset(inner: IpAddr, inner_prefix: u8, outer: IpAddr, outer_prefix: u8) -> bool {
    inner_prefix >= outer_prefix && in_network(inner, outer, outer_prefix)
}

const DISALLOWED_V4_CIDRS: &[(Ipv4Addr, u8)] = &[
    (Ipv4Addr::new(0, 0, 0, 0), 8), // "this host" (RFC 6890), reaches localhost on Linux/macOS
    (Ipv4Addr::new(100, 100, 100, 200), 32), // Alibaba Cloud ECS instance metadata
    (Ipv4Addr::new(169, 254, 0, 0), 16), // link-local / cloud metadata (169.254.169.254)
    (Ipv4Addr::new(224, 0, 0, 0), 4), // multicast
    (Ipv4Addr::new(240, 0, 0, 0), 4), // reserved + limited broadcast (255.255.255.255/32)
];

const DISALLOWED_V6_CIDRS: &[(Ipv6Addr, u8)] = &[
    (Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 0), 96), // ::/128 unspecified + IPv4-compatible ::/96
    (Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0, 0), 96), // IPv4-mapped ::ffff:0:0/96
    (Ipv6Addr::new(0x0064, 0xff9b, 0, 0, 0, 0, 0, 0), 96), // NAT64 well-known 64:ff9b::/96
    (Ipv6Addr::new(0x0064, 0xff9b, 1, 0, 0, 0, 0, 0), 48), // NAT64 local-use 64:ff9b:1::/48
    (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 32), // Teredo 2001::/32
    (Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16), // 6to4 2002::/16
    (Ipv6Addr::new(0xfd00, 0x00c1, 0, 0, 0, 0, 0xa9fe, 0xa9fe), 128), // Oracle Cloud OCI IPv6 IMDS fd00:c1::a9fe:a9fe/128
    (Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254), 128),      // AWS EC2 IPv6 IMDS fd00:ec2::254/128
    (Ipv6Addr::new(0xfd20, 0x00ce, 0, 0, 0, 0, 0, 0x0254), 128), // GCP Compute Engine IPv6 metadata fd20:ce::254/128
    (Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 10),            // link-local fe80::/10
    (Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0), 8),             // multicast ff00::/8
];

const ALLOWABLE_V4_PRIVATE_CIDRS: &[(Ipv4Addr, u8)] = &[
    (Ipv4Addr::new(10, 0, 0, 0), 8),      // RFC 1918
    (Ipv4Addr::new(100, 64, 0, 0), 10),   // RFC 6598 shared / CGNAT
    (Ipv4Addr::new(127, 0, 0, 0), 8),     // loopback
    (Ipv4Addr::new(172, 16, 0, 0), 12),   // RFC 1918
    (Ipv4Addr::new(192, 0, 2, 0), 24),    // TEST-NET-1
    (Ipv4Addr::new(192, 168, 0, 0), 16),  // RFC 1918
    (Ipv4Addr::new(198, 18, 0, 0), 15),   // benchmarking
    (Ipv4Addr::new(198, 51, 100, 0), 24), // TEST-NET-2
    (Ipv4Addr::new(203, 0, 113, 0), 24),  // TEST-NET-3
];

const ALLOWABLE_V6_PRIVATE_CIDRS: &[(Ipv6Addr, u8)] = &[
    (Ipv6Addr::LOCALHOST, 128),                            // loopback ::1/128
    (Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7),       // ULA fc00::/7
    (Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 0), 32), // documentation
];

/// Disallows link-local, built-in cloud metadata addresses (IPv4 `169.254.169.254`, Alibaba Cloud
/// ECS `100.100.100.200`, and AWS EC2 IPv6 `fd00:ec2::254`), unspecified, multicast, reserved, and
/// IPv4-embedding IPv6 addresses (`::ffff:0:0/96`, NAT64, etc.).
pub(crate) fn is_disallowed_target_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(_) => DISALLOWED_V4_CIDRS
            .iter()
            .any(|&(net, prefix)| in_network(ip, IpAddr::V4(net), prefix)),
        IpAddr::V6(v6) => {
            // `::1/128` falls inside `::/96` mathematically, so exempt loopback `::1` explicitly.
            if v6 == Ipv6Addr::LOCALHOST {
                return false;
            }
            DISALLOWED_V6_CIDRS
                .iter()
                .any(|&(net, prefix)| in_network(ip, IpAddr::V6(net), prefix))
        }
    }
}

fn cidr_overlaps_disallowed(addr: IpAddr, prefix: u8) -> bool {
    match addr {
        IpAddr::V4(_) => DISALLOWED_V4_CIDRS
            .iter()
            .any(|&(net, net_prefix)| cidrs_overlap(addr, prefix, IpAddr::V4(net), net_prefix)),
        IpAddr::V6(v6) => {
            if v6 == Ipv6Addr::LOCALHOST && prefix == 128 {
                return false;
            }
            DISALLOWED_V6_CIDRS
                .iter()
                .any(|&(net, net_prefix)| cidrs_overlap(addr, prefix, IpAddr::V6(net), net_prefix))
        }
    }
}

fn cidr_within_allowable_private_range(addr: IpAddr, prefix: u8) -> bool {
    match addr {
        IpAddr::V4(_) => ALLOWABLE_V4_PRIVATE_CIDRS
            .iter()
            .any(|&(net, net_prefix)| cidr_is_subset(addr, prefix, IpAddr::V4(net), net_prefix)),
        IpAddr::V6(_) => ALLOWABLE_V6_PRIVATE_CIDRS
            .iter()
            .any(|&(net, net_prefix)| cidr_is_subset(addr, prefix, IpAddr::V6(net), net_prefix)),
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WasmConfig {
    pub procedure_instance_pool_size: NonZeroUsize,
}

impl Default for WasmConfig {
    fn default() -> Self {
        Self {
            procedure_instance_pool_size: default_wasm_procedure_instance_pool_size(),
        }
    }
}

#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
struct WasmConfigToml {
    #[serde(
        default = "default_wasm_procedure_instance_pool_size",
        deserialize_with = "de_nz_usize"
    )]
    pub procedure_instance_pool_size: NonZeroUsize,
}

impl Default for WasmConfigToml {
    fn default() -> Self {
        Self {
            procedure_instance_pool_size: default_wasm_procedure_instance_pool_size(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct V8Config {
    pub procedure_instance_pool_size: NonZeroUsize,
    pub heap_policy: V8HeapPolicyConfig,
}

impl Default for V8Config {
    fn default() -> Self {
        Self {
            procedure_instance_pool_size: default_v8_procedure_instance_pool_size(),
            heap_policy: V8HeapPolicyConfig::default(),
        }
    }
}

impl V8Config {
    pub fn normalized(mut self) -> Self {
        self.heap_policy = self.heap_policy.normalized();
        self
    }
}

#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
struct V8ConfigToml {
    #[serde(
        default = "default_v8_procedure_instance_pool_size",
        deserialize_with = "de_nz_usize"
    )]
    pub procedure_instance_pool_size: NonZeroUsize,
}

impl Default for V8ConfigToml {
    fn default() -> Self {
        Self {
            procedure_instance_pool_size: default_v8_procedure_instance_pool_size(),
        }
    }
}

#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct V8HeapPolicyConfig {
    #[serde(default = "def_req_interval", deserialize_with = "de_nz_u64")]
    pub heap_check_request_interval: Option<u64>,
    #[serde(default = "def_time_interval", deserialize_with = "de_nz_duration")]
    pub heap_check_time_interval: Option<Duration>,
    #[serde(default = "def_gc_trigger", deserialize_with = "de_fraction")]
    pub heap_gc_trigger_fraction: f64,
    #[serde(default = "def_retire", deserialize_with = "de_fraction")]
    pub heap_retire_fraction: f64,
    #[serde(
        default = "def_heap_limit",
        rename = "heap-limit-mb",
        deserialize_with = "de_limit_mb"
    )]
    pub heap_limit_bytes: usize,
}

impl Default for V8HeapPolicyConfig {
    fn default() -> Self {
        Self {
            heap_check_request_interval: def_req_interval(),
            heap_check_time_interval: def_time_interval(),
            heap_gc_trigger_fraction: def_gc_trigger(),
            heap_retire_fraction: def_retire(),
            heap_limit_bytes: def_heap_limit(),
        }
    }
}

impl V8HeapPolicyConfig {
    pub fn normalized(mut self) -> Self {
        if self.heap_retire_fraction < self.heap_gc_trigger_fraction {
            log::warn!(
                "v8-heap-policy.heap-retire-fraction ({}) is below \
                 v8-heap-policy.heap-gc-trigger-fraction ({}); using the GC trigger fraction for both",
                self.heap_retire_fraction,
                self.heap_gc_trigger_fraction,
            );
            self.heap_retire_fraction = self.heap_gc_trigger_fraction;
        }

        self
    }
}

/// Default number of requests between V8 heap checks.
fn def_req_interval() -> Option<u64> {
    Some(4_096)
}

/// Default wall-clock interval between V8 heap checks.
fn def_time_interval() -> Option<Duration> {
    Some(Duration::from_secs(5))
}

/// Default heap fill fraction that triggers a GC.
fn def_gc_trigger() -> f64 {
    0.67
}

/// Default heap fill fraction that retires the worker after a GC.
fn def_retire() -> f64 {
    0.75
}

/// Default heap limit, in bytes
fn def_heap_limit() -> usize {
    // 1 GiB
    1024 * 1024 * 1024
}

fn default_v8_procedure_instance_pool_size() -> NonZeroUsize {
    std::thread::available_parallelism().unwrap_or_else(|_| NonZeroUsize::new(1).unwrap())
}

fn default_wasm_procedure_instance_pool_size() -> NonZeroUsize {
    std::thread::available_parallelism().unwrap_or_else(|_| NonZeroUsize::new(1).unwrap())
}

fn de_nz_usize<'de, D>(deserializer: D) -> Result<NonZeroUsize, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = usize::deserialize(deserializer)?;
    NonZeroUsize::new(value).ok_or_else(|| serde::de::Error::custom("value must be greater than 0"))
}

fn de_nz_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = u64::deserialize(deserializer)?;
    Ok((value != 0).then_some(value))
}

fn de_nz_duration<'de, D>(deserializer: D) -> Result<Option<Duration>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum DurationValue {
        String(String),
        Seconds(u64),
    }

    let duration = match DurationValue::deserialize(deserializer)? {
        DurationValue::String(value) => humantime::parse_duration(&value).map_err(serde::de::Error::custom)?,
        DurationValue::Seconds(value) => Duration::from_secs(value),
    };

    Ok((!duration.is_zero()).then_some(duration))
}

fn de_fraction<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum FractionValue {
        Integer(u64),
        Float(f64),
    }

    let value = match FractionValue::deserialize(deserializer)? {
        FractionValue::Integer(value) => value as f64,
        FractionValue::Float(value) => value,
    };

    if value.is_finite() && (0.0..=1.0).contains(&value) {
        Ok(value)
    } else {
        Err(serde::de::Error::custom(format!(
            "expected a fraction between 0.0 and 1.0, got {value}"
        )))
    }
}

fn de_limit_mb<'de, D>(deserializer: D) -> Result<usize, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = u64::deserialize(deserializer)?;
    if value == 0 {
        return Ok(def_heap_limit());
    }

    let bytes = value
        .checked_mul(1024 * 1024)
        .ok_or_else(|| serde::de::Error::custom("heap-limit-mb is too large"))?;

    usize::try_from(bytes).map_err(|_| serde::de::Error::custom("heap-limit-mb does not fit in usize"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn mkver(major: u64, minor: u64, patch: u64) -> semver::Version {
        semver::Version::new(major, minor, patch)
    }

    fn mkver_pre(major: u64, minor: u64, patch: u64, pre: &str) -> semver::Version {
        semver::Version {
            major,
            minor,
            patch,
            pre: semver::Prerelease::new(pre).unwrap(),
            build: semver::BuildMetadata::EMPTY,
        }
    }

    fn mkmeta(major: u64, minor: u64, patch: u64) -> MetadataFile {
        MetadataFile {
            version: mkver(major, minor, patch),
            edition: "standalone".to_owned(),
            client_connection_id: None,
        }
    }

    fn mkmeta_pre(major: u64, minor: u64, patch: u64, pre: &str) -> MetadataFile {
        MetadataFile {
            version: mkver_pre(major, minor, patch, pre),
            edition: "standalone".to_owned(),
            client_connection_id: None,
        }
    }

    #[test]
    fn parse_config_reports_the_invalid_file_path() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("config.toml");
        std::fs::write(&path, "[module]\nname = \"my-project\n").unwrap();

        let err = match parse_config::<ConfigFile>(&path) {
            Ok(_) => panic!("expected invalid TOML to fail"),
            Err(err) => format!("{err:#}"),
        };
        assert!(err.contains("invalid TOML syntax"));
        assert!(err.contains("config.toml"));
        assert!(err.contains("line 2"));
    }

    #[test]
    fn check_metadata_compatibility_checking() {
        assert_eq!(
            mkmeta(1, 0, 0)
                .check_compatibility_and_update(mkmeta(1, 0, 1), Path::new("metadata.toml"))
                .unwrap()
                .version,
            mkver(1, 0, 1)
        );
        assert_eq!(
            mkmeta(1, 0, 1)
                .check_compatibility_and_update(mkmeta(1, 0, 0), Path::new("metadata.toml"))
                .unwrap()
                .version,
            mkver(1, 0, 1)
        );

        mkmeta(1, 1, 0)
            .check_compatibility_and_update(mkmeta(1, 0, 5), Path::new("metadata.toml"))
            .unwrap_err();
        mkmeta(2, 0, 0)
            .check_compatibility_and_update(mkmeta(1, 3, 5), Path::new("metadata.toml"))
            .unwrap_err();
        assert_eq!(
            mkmeta(1, 12, 0)
                .check_compatibility_and_update(mkmeta(2, 0, 0), Path::new("metadata.toml"))
                .unwrap()
                .version,
            mkver(2, 0, 0)
        );
        mkmeta(2, 0, 0)
            .check_compatibility_and_update(mkmeta(3, 0, 0), Path::new("metadata.toml"))
            .unwrap_err();
    }

    #[test]
    fn check_metadata_compatibility_prerelease() {
        mkmeta(1, 9, 0)
            .check_compatibility_and_update(mkmeta_pre(2, 0, 0, "rc1"), Path::new("metadata.toml"))
            .unwrap();

        mkmeta_pre(2, 0, 0, "rc1")
            .check_compatibility_and_update(mkmeta_pre(2, 0, 0, "rc1"), Path::new("metadata.toml"))
            .unwrap();

        mkmeta_pre(2, 0, 0, "rc1")
            .check_compatibility_and_update(mkmeta(2, 0, 1), Path::new("metadata.toml"))
            .unwrap();

        mkmeta_pre(2, 0, 0, "rc1")
            .check_compatibility_and_update(mkmeta(2, 0, 0), Path::new("metadata.toml"))
            .unwrap();

        // Pre-release suffixes and patch downgrades are fine within a major.minor.
        mkmeta(2, 16, 2)
            .check_compatibility_and_update(mkmeta_pre(2, 16, 0, "rc1"), Path::new("metadata.toml"))
            .unwrap();
        mkmeta(2, 1, 0)
            .check_compatibility_and_update(mkmeta_pre(2, 1, 0, "rc1"), Path::new("metadata.toml"))
            .unwrap();
        mkmeta(2, 0, 0)
            .check_compatibility_and_update(mkmeta_pre(2, 1, 0, "rc1"), Path::new("metadata.toml"))
            .unwrap();

        // Now check some failures..

        // Major pre-releases are distinct: only the identical version is allowed.
        mkmeta_pre(2, 0, 0, "rc1")
            .check_compatibility_and_update(mkmeta_pre(2, 0, 0, "rc2"), Path::new("metadata.toml"))
            .unwrap_err();

        mkmeta_pre(2, 0, 0, "rc2")
            .check_compatibility_and_update(mkmeta_pre(2, 0, 0, "rc1"), Path::new("metadata.toml"))
            .unwrap_err();
        mkmeta(3, 0, 0)
            .check_compatibility_and_update(mkmeta_pre(3, 0, 0, "rc1"), Path::new("metadata.toml"))
            .unwrap_err();
        mkmeta_pre(3, 0, 0, "rc1")
            .check_compatibility_and_update(mkmeta_pre(3, 0, 0, "rc2"), Path::new("metadata.toml"))
            .unwrap_err();

        mkmeta_pre(2, 1, 0, "rc1")
            .check_compatibility_and_update(mkmeta_pre(2, 0, 5, "rc1"), Path::new("metadata.toml"))
            .unwrap_err();

        mkmeta(3, 0, 0)
            .check_compatibility_and_update(mkmeta_pre(2, 9, 0, "rc1"), Path::new("metadata.toml"))
            .unwrap_err();
    }

    #[test]
    fn v8_heap_policy_defaults_when_omitted() {
        let config: ConfigFile = toml::from_str("").unwrap();

        assert!(config.module_http.enabled);
        assert_eq!(
            config.wasm.procedure_instance_pool_size,
            default_wasm_procedure_instance_pool_size()
        );
        assert_eq!(
            config.v8.procedure_instance_pool_size,
            default_v8_procedure_instance_pool_size()
        );
        assert_eq!(config.v8.heap_policy.heap_check_request_interval, Some(4_096));
        assert_eq!(
            config.v8.heap_policy.heap_check_time_interval,
            Some(Duration::from_secs(5))
        );
        assert_eq!(config.v8.heap_policy.heap_gc_trigger_fraction, 0.67);
        assert_eq!(config.v8.heap_policy.heap_retire_fraction, 0.75);
        assert_eq!(config.v8.heap_policy.heap_limit_bytes, 1024 * 1024 * 1024);
    }

    #[test]
    fn v8_heap_policy_parses_from_toml() {
        let toml = r#"
            [wasm]
            procedure-instance-pool-size = 4

            [v8]
            procedure-instance-pool-size = 3

            [v8-heap-policy]
            heap-check-request-interval = 0
            heap-check-time-interval = "45s"
            heap-gc-trigger-fraction = 0.6
            heap-retire-fraction = 0.8
            heap-limit-mb = 256
        "#;

        let config: ConfigFile = toml::from_str(toml).unwrap();

        assert_eq!(config.wasm.procedure_instance_pool_size.get(), 4);
        assert_eq!(config.v8.procedure_instance_pool_size.get(), 3);
        assert_eq!(config.v8.heap_policy.heap_check_request_interval, None);
        assert_eq!(
            config.v8.heap_policy.heap_check_time_interval,
            Some(Duration::from_secs(45))
        );
        assert_eq!(config.v8.heap_policy.heap_gc_trigger_fraction, 0.6);
        assert_eq!(config.v8.heap_policy.heap_retire_fraction, 0.8);
        assert_eq!(config.v8.heap_policy.heap_limit_bytes, 256 * 1024 * 1024);
    }

    #[test]
    fn module_http_allow_private_parses_and_scopes_by_database() {
        let db_a = Identity::from_be_byte_array([0xaa; 32]);
        let db_b = Identity::from_be_byte_array([0xbb; 32]);
        let toml = format!(
            r#"
                [module-http]
                enabled = true

                [[module-http.allow-private]]
                database = "{}"
                targets = ["127.0.0.1:9000", "10.0.5.7/24"]

                [[module-http.allow-private]]
                targets = ["[::1]:8080", "fd00::1/64"]
            "#,
            db_a.to_hex()
        );

        let config: ConfigFile = toml::from_str(&toml).unwrap();
        assert_eq!(config.module_http.allow_private.len(), 2);
        assert_eq!(config.module_http.allow_private[0].database, Some(db_a));
        assert_eq!(config.module_http.allow_private[1].database, None);

        let a_targets = config.module_http.allowed_private_targets(&db_a);
        assert_eq!(a_targets.len(), 4);
        assert!(a_targets
            .iter()
            .any(|t| t.allows(IpAddr::V4(Ipv4Addr::LOCALHOST), Some(9000))));
        assert!(a_targets
            .iter()
            .any(|t| t.allows(IpAddr::V4(Ipv4Addr::new(10, 0, 5, 99)), None)));
        assert!(a_targets
            .iter()
            .any(|t| t.allows(IpAddr::V6(Ipv6Addr::LOCALHOST), Some(8080))));

        let b_targets = config.module_http.allowed_private_targets(&db_b);
        assert_eq!(b_targets.len(), 2);
        assert!(!b_targets
            .iter()
            .any(|t| t.allows(IpAddr::V4(Ipv4Addr::LOCALHOST), Some(9000))));
        assert!(b_targets
            .iter()
            .any(|t| t.allows(IpAddr::V6(Ipv6Addr::LOCALHOST), Some(8080))));
        assert!(b_targets
            .iter()
            .any(|t| t.allows(IpAddr::V6(Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 42)), None)));
    }

    #[test]
    fn module_http_allow_private_rejects_invalid_database_and_targets() {
        let bad_db = r#"
            [[module-http.allow-private]]
            database = "not-an-identity"
            targets = ["127.0.0.1:9000"]
        "#;
        assert!(toml::from_str::<ConfigFile>(bad_db).is_err());

        for bad_target in [
            "127.0.0.1",
            "127.0.0.1:0",
            "example.com:80",
            "10.0.0.0/33",
            "::1/129",
            "0.0.0.0/0",
            "0.0.0.0/1",
            "0.0.0.0/8",
            "0.0.0.0:80",
            "64.0.0.0/2",
            "128.0.0.0/1",
            "192.0.0.0/2",
            "224.0.0.0/4",
            "240.0.0.0/4",
            "255.255.255.255:80",
            "::/0",
            "::/1",
            "::/96",
            "::/128",
            "[::]:80",
            "8000::/1",
            "100.100.100.200:80",
            "100.100.100.200/32",
            "100.100.100.0/24",
            "100.64.0.0/10",
            "169.0.0.0/8",
            "169.254.0.0/16",
            "169.254.169.254/32",
            "169.254.169.254:80",
            "fe80::/10",
            "[fe80::1]:8080",
            "ff00::/8",
            "::ffff:127.0.0.1/128",
            "[::ffff:127.0.0.1]:9000",
            "64:ff9b::/96",
            "[64:ff9b::a9fe:a9fe]:80",
            "64:ff9b:1::/48",
            "2001::/32",
            "2002::/16",
            "fd00:c1::a9fe:a9fe/128",
            "[fd00:c1::a9fe:a9fe]:80",
            "fd00:c1::/32",
            "fd00:ec2::254/128",
            "[fd00:ec2::254]:80",
            "fd00:ec2::/32",
            "fd20:ce::254/128",
            "[fd20:ce::254]:80",
            "fd20::/20",
            "fd00::/8",
            "fc00::/7",
            "8.8.8.0/24",
            "93.184.216.34:443",
            "[2606:2800:220:1:248:1893:25c8:1946]:443",
        ] {
            assert!(
                bad_target.parse::<PrivateTarget>().is_err(),
                "expected {bad_target:?} to be rejected"
            );
        }

        // Fallible Rust constructors enforce the same invariants as TOML deserialization.
        assert!(PrivateTarget::network(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 0)), 0).is_err());
        assert!(PrivateTarget::network(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 0)), 33).is_err());
        assert!(PrivateTarget::network(
            IpAddr::V6(Ipv6Addr::new(0xfd00, 0x00c1, 0, 0, 0, 0, 0xa9fe, 0xa9fe)),
            128
        )
        .is_err());
        assert!(PrivateTarget::network(IpAddr::V6(Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254)), 128).is_err());
        assert!(PrivateTarget::network(IpAddr::V6(Ipv6Addr::new(0xfd20, 0x00ce, 0, 0, 0, 0, 0, 0x0254)), 128).is_err());
        assert!(PrivateTarget::network(IpAddr::V6(Ipv6Addr::new(0xfd20, 0, 0, 0, 0, 0, 0, 0)), 20).is_err());
        assert!(PrivateTarget::network(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 0)), 10).is_err());
        assert!(PrivateTarget::endpoint(SocketAddr::from(([100, 100, 100, 200], 80))).is_err());
        assert!(PrivateTarget::endpoint(SocketAddr::from(([169, 254, 169, 254], 80))).is_err());
        assert!(PrivateTarget::endpoint(SocketAddr::from(([127, 0, 0, 1], 0))).is_err());

        // Misspelled `database` selector must fail parsing instead of silently becoming host-wide.
        let typo_toml = r#"
            [[module-http.allow-private]]
            database-id = "0000000000000000000000000000000000000000000000000000000000000001"
            targets = ["127.0.0.1:9000"]
        "#;
        assert!(
            toml::from_str::<ConfigFile>(typo_toml).is_err(),
            "misspelled `database-id` field must not silently default `database` to host-wide"
        );

        // Valid loopback, RFC 1918, non-IMDS CGNAT, and non-IMDS ULA networks remain accepted.
        for good_target in [
            "127.0.0.1:9000",
            "[::1]:9000",
            "127.0.0.1/32",
            "127.0.0.0/8",
            "::1/128",
            "10.0.0.0/8",
            "100.64.1.0/24",
            "172.16.0.0/12",
            "192.168.0.0/16",
            "fd12:3456::/32",
        ] {
            assert!(
                good_target.parse::<PrivateTarget>().is_ok(),
                "expected {good_target:?} to be accepted"
            );
        }
    }
}
