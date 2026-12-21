//! Multi-tenant runtime capability sandbox (`Sandbox`).
//!
//! Enforces runtime boundaries on live effect execution (`LiveHost` and `tasks.rs` network
//! operations) independent of static effect signatures:
//! - Effect-category denial (`io`, `net`, `fs`, `clock`, `random`, `env`, `process`, `ffi`)
//! - Filesystem root confinement (`fs_root`, blocking `..` and symlink escapes)
//! - Network egress allowlist (`net_allow`: host, `*.domain`, IP, or CIDR, optional `:port`)
//! - SSRF private/loopback/link-local/metadata IP blocking (`net_deny_private`, checked after
//!   DNS resolution and unwrapping IPv4-mapped IPv6 addresses)
//! - Inbound listener denial (`deny_listen`)
//! - Environment variable allowlist (`env_allow`)
//! - Wall-clock execution timeout (`timeout_ms`)
//! - Write protection of one project's `.rift` directory, source files, and package files
//!   (`protect_project`), which `rift_run` always sets
//!
//! A child process and a C function act outside the runtime, so none of these limits holds
//! for them. A run with a limit on files, the network, or the environment therefore refuses
//! `process` and `ffi`, unless `allow_effects` names them.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Component, Path, PathBuf};

use crate::check::Effects;
use crate::json::{self, Json};

/// One allowed network destination rule: exact host, wildcard subdomain (`*.example.com`),
/// exact IP address, or CIDR prefix, with an optional required port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetRule {
    Host {
        host: String,
        port: Option<u16>,
    },
    WildcardDomain {
        /// Lowercase suffix with leading dot, e.g. `.example.com`.
        suffix: String,
        port: Option<u16>,
    },
    Ip {
        ip: IpAddr,
        port: Option<u16>,
    },
    CidrV4 {
        network: u32,
        mask: u32,
        port: Option<u16>,
    },
    CidrV6 {
        network: u128,
        mask: u128,
        port: Option<u16>,
    },
}

impl NetRule {
    /// Parses a rule string such as `api.example.com`, `*.example.com:443`, `1.1.1.1:443`,
    /// `[::1]:8080`, `203.0.113.0/24`, `203.0.113.0/24:443`, or `2001:db8::/32`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        if s.is_empty() {
            return Err("network allowlist rule cannot be empty".into());
        }
        let (target, port) = split_host_and_optional_port(s)?;

        if let Some((addr_str, prefix_str)) = target.split_once('/') {
            let prefix: u32 = prefix_str
                .parse()
                .map_err(|_| format!("invalid CIDR prefix in `{raw}`"))?;
            let ip: IpAddr = addr_str
                .parse()
                .map_err(|_| format!("invalid CIDR IP address in `{raw}`"))?;
            return match ip {
                IpAddr::V4(v4) => {
                    if prefix > 32 {
                        return Err(format!(
                            "IPv4 CIDR prefix `{prefix}` out of range in `{raw}`"
                        ));
                    }
                    let mask = if prefix == 0 {
                        0u32
                    } else {
                        !0u32 << (32 - prefix)
                    };
                    Ok(NetRule::CidrV4 {
                        network: u32::from(v4) & mask,
                        mask,
                        port,
                    })
                }
                IpAddr::V6(v6) => {
                    if prefix > 128 {
                        return Err(format!(
                            "IPv6 CIDR prefix `{prefix}` out of range in `{raw}`"
                        ));
                    }
                    let mask = if prefix == 0 {
                        0u128
                    } else {
                        !0u128 << (128 - prefix)
                    };
                    Ok(NetRule::CidrV6 {
                        network: u128::from(v6) & mask,
                        mask,
                        port,
                    })
                }
            };
        }

        if let Ok(ip) = target.parse::<IpAddr>() {
            return Ok(NetRule::Ip { ip, port });
        }

        let lower = target.to_ascii_lowercase();
        let lower = lower.trim_end_matches('.');
        if let Some(rest) = lower.strip_prefix("*.") {
            if rest.is_empty() || rest.contains('*') || rest.contains(char::is_whitespace) {
                return Err(format!("invalid wildcard domain `{raw}`"));
            }
            return Ok(NetRule::WildcardDomain {
                suffix: format!(".{rest}"),
                port,
            });
        }
        if lower.is_empty() || lower.contains('*') || lower.contains(char::is_whitespace) {
            return Err(format!("invalid host rule `{raw}`"));
        }
        Ok(NetRule::Host {
            host: lower.to_string(),
            port,
        })
    }

    fn port_matches(rule_port: Option<u16>, actual_port: u16) -> bool {
        rule_port.is_none_or(|p| p == actual_port)
    }

    /// Returns true if a hostname/SNI and port satisfy this rule.
    pub fn matches_host(&self, host: &str, actual_port: u16) -> bool {
        let lower = host.trim().to_ascii_lowercase();
        let lower = lower.trim_end_matches('.');
        match self {
            NetRule::Host { host: h, port } => {
                Self::port_matches(*port, actual_port) && lower == *h
            }
            NetRule::WildcardDomain { suffix, port } => {
                Self::port_matches(*port, actual_port)
                    && lower.len() > suffix.len()
                    && lower.ends_with(suffix.as_str())
            }
            NetRule::Ip { .. } | NetRule::CidrV4 { .. } | NetRule::CidrV6 { .. } => {
                if let Ok(ip) = lower.parse::<IpAddr>() {
                    self.matches_addr(SocketAddr::new(ip, actual_port))
                } else {
                    false
                }
            }
        }
    }

    /// Returns true if a resolved socket address satisfies this rule.
    pub fn matches_addr(&self, addr: SocketAddr) -> bool {
        match self {
            NetRule::CidrV6 {
                network,
                mask,
                port,
            } => {
                // Match IPv6 CIDRs against the original IPv6 representation before IPv4-mapped
                // normalization so rules such as `[::ffff:127.0.0.0/104]:443` match as written.
                Self::port_matches(*port, addr.port())
                    && matches!(addr.ip(), IpAddr::V6(v6) if (u128::from(v6) & *mask) == *network)
            }
            NetRule::Ip { ip: rule_ip, port } => {
                let ip = normalize_ip(addr.ip());
                Self::port_matches(*port, addr.port()) && normalize_ip(*rule_ip) == ip
            }
            NetRule::CidrV4 {
                network,
                mask,
                port,
            } => {
                let ip = normalize_ip(addr.ip());
                Self::port_matches(*port, addr.port())
                    && matches!(ip, IpAddr::V4(v4) if (u32::from(v4) & *mask) == *network)
            }
            NetRule::Host { .. } | NetRule::WildcardDomain { .. } => false,
        }
    }

    pub fn is_ip_or_cidr(&self) -> bool {
        matches!(
            self,
            NetRule::Ip { .. } | NetRule::CidrV4 { .. } | NetRule::CidrV6 { .. }
        )
    }

    pub fn format(&self) -> String {
        let with_port = |base: String, port: Option<u16>, bracket: bool| match port {
            Some(p) if bracket => format!("[{base}]:{p}"),
            Some(p) => format!("{base}:{p}"),
            None => base,
        };
        match self {
            NetRule::Host { host, port } => with_port(host.clone(), *port, false),
            NetRule::WildcardDomain { suffix, port } => {
                with_port(format!("*{suffix}"), *port, false)
            }
            NetRule::Ip { ip, port } => with_port(ip.to_string(), *port, ip.is_ipv6()),
            NetRule::CidrV4 {
                network,
                mask,
                port,
            } => {
                let prefix = mask.count_ones();
                with_port(
                    format!("{}/{prefix}", Ipv4Addr::from(*network)),
                    *port,
                    false,
                )
            }
            NetRule::CidrV6 {
                network,
                mask,
                port,
            } => {
                let prefix = mask.count_ones();
                with_port(
                    format!("{}/{prefix}", Ipv6Addr::from(*network)),
                    *port,
                    true,
                )
            }
        }
    }
}

fn split_host_and_optional_port(s: &str) -> Result<(&str, Option<u16>), String> {
    if let Some(rest) = s.strip_prefix('[') {
        let Some((inside, tail)) = rest.split_once(']') else {
            return Err(format!("unclosed `[` in network rule `{s}`"));
        };
        if tail.is_empty() {
            return Ok((inside, None));
        }
        let Some(port_str) = tail.strip_prefix(':') else {
            return Err(format!("invalid port suffix in network rule `{s}`"));
        };
        let port: u16 = port_str
            .parse()
            .map_err(|_| format!("invalid port `{port_str}` in network rule `{s}`"))?;
        return Ok((inside, Some(port)));
    }
    // Bare IPv6 or IPv6 CIDR (contains more than one `:`).
    if s.matches(':').count() > 1 {
        return Ok((s, None));
    }
    if let Some((host, port_str)) = s.rsplit_once(':') {
        let port: u16 = port_str
            .parse()
            .map_err(|_| format!("invalid port `{port_str}` in network rule `{s}`"))?;
        return Ok((host, Some(port)));
    }
    Ok((s, None))
}

/// Unwraps IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`) to `IpAddr::V4` so IPv4 rules and
/// private-IP checks apply consistently regardless of representation.
fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        IpAddr::V4(v4) => IpAddr::V4(v4),
    }
}

/// Returns `true` if `ip` is loopback, RFC1918 private, link-local / cloud metadata
/// (`169.254.0.0/16`, `fe80::/10`), ULA (`fc00::/7`), CGNAT (`100.64.0.0/10`), NAT64
/// wrapping a private IPv4 (`64:ff9b::/96`), multicast, broadcast, or otherwise non-public.
pub fn is_private_or_reserved_ip(ip: IpAddr) -> bool {
    match normalize_ip(ip) {
        IpAddr::V4(v4) => is_private_or_reserved_v4(v4),
        IpAddr::V6(v6) => is_private_or_reserved_v6(v6),
    }
}

fn is_private_or_reserved_v4(v4: Ipv4Addr) -> bool {
    let [a, b, c, _] = v4.octets();
    a == 0 // 0.0.0.0/8 unspecified / "this network"
        || a == 10 // 10.0.0.0/8 RFC1918
        || (a == 100 && (64..=127).contains(&b)) // 100.64.0.0/10 CGNAT (RFC6598)
        || a == 127 // 127.0.0.0/8 loopback
        || (a == 169 && b == 254) // 169.254.0.0/16 link-local & cloud IMDS (169.254.169.254)
        || (a == 172 && (16..=31).contains(&b)) // 172.16.0.0/12 RFC1918
        || (a == 192 && b == 0 && c == 0) // 192.0.0.0/24 IETF protocol assignments
        || (a == 192 && b == 0 && c == 2) // 192.0.2.0/24 TEST-NET-1
        || (a == 192 && b == 168) // 192.168.0.0/16 RFC1918
        || (a == 198 && (b == 18 || b == 19)) // 198.18.0.0/15 benchmarking
        || (a == 198 && b == 51 && c == 100) // 198.51.100.0/24 TEST-NET-2
        || (a == 203 && b == 0 && c == 113) // 203.0.113.0/24 TEST-NET-3
        || a >= 224 // 224.0.0.0/4 multicast + 240.0.0.0/4 reserved & broadcast
}

fn is_private_or_reserved_v6(v6: Ipv6Addr) -> bool {
    if let Some(v4) = v6.to_ipv4_mapped() {
        return is_private_or_reserved_v4(v4);
    }
    let segs = v6.segments();
    // Deprecated IPv4-compatible `::a.b.c.d` (except `::` and `::1`, both blocked below anyway).
    if segs[0..6] == [0, 0, 0, 0, 0, 0] {
        return true;
    }
    // Well-known NAT64 prefix `64:ff9b::/96` or local NAT64 `64:ff9b:1::/48`.
    if segs[0] == 0x0064 && segs[1] == 0xff9b {
        if segs[2] == 0x0001 {
            return true;
        }
        if segs[2..6] == [0, 0, 0, 0] {
            let embedded = Ipv4Addr::new(
                (segs[6] >> 8) as u8,
                (segs[6] & 0xff) as u8,
                (segs[7] >> 8) as u8,
                (segs[7] & 0xff) as u8,
            );
            return is_private_or_reserved_v4(embedded);
        }
    }
    v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_multicast()
        || (segs[0] & 0xfe00) == 0xfc00 // fc00::/7 Unique Local Address (ULA)
        || (segs[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
        || (segs[0] & 0xffc0) == 0xfec0 // fec0::/10 deprecated site-local
        || (segs[0] == 0x2001 && segs[1] == 0x0db8) // 2001:db8::/32 documentation
        || (segs[0] == 0x0100 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0) // 100::/64 discard
}

/// Runtime capability sandbox configuration enforced on live runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sandbox {
    /// Denied effect categories (`io`, `net`, `fs`, `clock`, `random`, `env`, `process`, `ffi`).
    pub deny_effects: Effects,
    /// `process` and `ffi`, when they may run beside limits that do not hold for them.
    pub allow_effects: Effects,
    /// Canonicalized root directory confining all `fs`, TLS PEM, Unix socket, and `process_run_in` paths.
    pub fs_root: Option<PathBuf>,
    /// Allowed outbound network destinations (`None` = unrestricted unless `net` denied or `net_deny_private`).
    pub net_allow: Option<Vec<NetRule>>,
    /// Block outbound connections/sends to private, loopback, link-local, or cloud metadata IPs.
    pub net_deny_private: bool,
    /// Block `net_listen`, `udp_bind`, and `unix_listen`.
    pub deny_listen: bool,
    /// Allowed environment variable names for `env_get` (`None` = unrestricted unless `env` denied).
    pub env_allow: Option<Vec<String>>,
    /// Hard wall-clock timeout in milliseconds (`None` = unlimited).
    pub timeout_ms: Option<u64>,
    /// Canonical root of a project whose `.rift` directory, `.rift` source files,
    /// `rift.json`, and `rift.lock` the program must not write, create, or remove.
    pub protect_project: Option<PathBuf>,
}

/// The effects whose code runs outside the runtime.
const UNCONFINED: [&str; 2] = ["process", "ffi"];

impl Sandbox {
    /// Returns `true` if no sandbox restriction is configured.
    pub fn is_empty(&self) -> bool {
        self.deny_effects.0 == 0
            && self.fs_root.is_none()
            && self.net_allow.is_none()
            && !self.net_deny_private
            && !self.deny_listen
            && self.env_allow.is_none()
            && self.timeout_ms.is_none()
            && self.protect_project.is_none()
    }

    /// The first configured limit that a child process or a C function would not be held
    /// to, by the name of its setting.
    pub fn limit_on_runtime(&self) -> Option<&'static str> {
        let denies = |name| Effects::from_name(name).is_some_and(|e| self.deny_effects.contains(e));
        if self.fs_root.is_some() {
            Some("fs_root")
        } else if self.net_allow.is_some() {
            Some("net_allow")
        } else if self.net_deny_private {
            Some("net_deny_private")
        } else if self.deny_listen {
            Some("deny_listen")
        } else if self.env_allow.is_some() {
            Some("env_allow")
        } else if self.protect_project.is_some() {
            Some("protect_project")
        } else if ["fs", "net", "env"].into_iter().any(denies) {
            Some("deny_effects")
        } else {
            None
        }
    }

    /// Refuses `process` or `ffi` (`category`) beside a limit it would not be held to.
    fn check_unconfined(&self, category: &str, effect_fn: &str) -> Result<(), String> {
        match self.limit_on_runtime() {
            Some(limit) if !self.allows(category) => {
                let who = match self.protect_project {
                    Some(_) => format!(
                        "in `rift_run` the project's owner allows it with `allow_run_{category}` in .rift/policy.json"
                    ),
                    None => format!("`allow_effects` (`--allow-effect {category}`) allows it"),
                };
                Err(format!(
                    "sandbox denied `{category}` effect (`{effect_fn}`): `{limit}` does not hold for it; {who}"
                ))
            }
            _ => Ok(()),
        }
    }

    /// Allows `process` or `ffi` beside limits that do not hold for it.
    pub fn allow_effect_name(&mut self, name: &str) -> Result<(), String> {
        let name = name.trim();
        match Effects::from_name(name) {
            Some(eff) if UNCONFINED.contains(&name) => {
                self.allow_effects = Effects(self.allow_effects.0 | eff.0);
                Ok(())
            }
            _ => Err(format!(
                "cannot allow effect `{name}` (expected process or ffi)"
            )),
        }
    }

    /// Whether `allow_effects` names `name`.
    pub fn allows(&self, name: &str) -> bool {
        Effects::from_name(name).is_some_and(|e| self.allow_effects.contains(e))
    }

    /// Protects the files of the project at `root` (see `protect_project`).
    pub fn set_protect_project(&mut self, root: &Path) -> Result<(), String> {
        let canon = std::fs::canonicalize(root)
            .map_err(|e| format!("cannot protect project `{}`: {e}", root.display()))?;
        self.protect_project = Some(canon);
        Ok(())
    }

    /// Sets and canonicalizes `fs_root` (failing closed if the directory does not exist).
    pub fn set_fs_root(&mut self, dir: &Path) -> Result<(), String> {
        let canon = std::fs::canonicalize(dir)
            .map_err(|e| format!("invalid sandbox `fs_root` `{}`: {e}", dir.display()))?;
        if !canon.is_dir() {
            return Err(format!(
                "sandbox `fs_root` `{}` is not a directory",
                dir.display()
            ));
        }
        if canon.to_str().is_none() {
            return Err(format!(
                "sandbox `fs_root` `{}` canonicalized to a non-UTF-8 path",
                dir.display()
            ));
        }
        self.fs_root = Some(canon);
        Ok(())
    }

    /// Denies an effect category by name (`io`, `net`, `fs`, `clock`, `random`, `env`, `process`, `ffi`).
    pub fn deny_effect_name(&mut self, name: &str) -> Result<(), String> {
        let eff = Effects::from_name(name.trim()).ok_or_else(|| {
            format!(
                "unknown effect `{name}` (expected io, net, fs, clock, random, env, process, or ffi)"
            )
        })?;
        self.deny_effects = Effects(self.deny_effects.0 | eff.0);
        Ok(())
    }

    /// Checks whether a named prelude effect call is blocked by `deny_effects`.
    pub fn check_effect_allowed(&self, effect_fn: &str) -> Result<(), String> {
        let Some(cat) = effect_category(effect_fn) else {
            return Ok(());
        };
        if self.deny_effects.contains(cat) {
            let cname = cat.names().first().copied().unwrap_or("unknown");
            return Err(format!("sandbox denied `{cname}` effect (`{effect_fn}`)"));
        }
        match UNCONFINED
            .into_iter()
            .find(|name| Effects::from_name(name) == Some(cat))
        {
            Some(name) => self.check_unconfined(name, effect_fn),
            None => Ok(()),
        }
    }

    /// Checks whether an `extern "C"` FFI call is allowed.
    pub fn check_ffi_allowed(&self, effect_name: &str) -> Result<(), String> {
        if let Some(ffi) = Effects::from_name("ffi")
            && self.deny_effects.contains(ffi)
        {
            return Err(format!("sandbox denied `ffi` effect (`{effect_name}`)"));
        }
        self.check_unconfined("ffi", effect_name)
    }

    /// Checks whether `env_get(name)` is permitted. Returns `Err` if `env` is denied,
    /// `Ok(false)` if `env_allow` hides this variable, and `Ok(true)` if readable.
    pub fn check_env_get(&self, var_name: &str) -> Result<bool, String> {
        self.check_effect_allowed("env_get")?;
        let Some(allowed) = &self.env_allow else {
            return Ok(true);
        };
        #[cfg(windows)]
        let matched = allowed.iter().any(|k| k.eq_ignore_ascii_case(var_name));
        #[cfg(not(windows))]
        let matched = allowed.iter().any(|k| k == var_name);
        Ok(matched)
    }

    /// Resolves and validates a filesystem path against `deny_effects` (`fs`) and `fs_root`.
    /// Relative paths resolve under `fs_root`; `..` and symlinks escaping `fs_root` are rejected.
    pub fn resolve_fs_path(&self, effect_fn: &str, raw: &str) -> Result<PathBuf, String> {
        self.check_effect_allowed(effect_fn)?;
        if WRITES_FILES.contains(&effect_fn) {
            return self.writable_path(effect_fn, raw, false);
        }
        self.confine_path(effect_fn, raw, false)
    }

    /// Like `resolve_fs_path`, for `file_remove` (checks parent directory confinement without
    /// following a final symlink component so removing a link inside the sandbox is checked safely).
    pub fn resolve_fs_remove_path(&self, raw: &str) -> Result<PathBuf, String> {
        self.check_effect_allowed("file_remove")?;
        self.writable_path("file_remove", raw, true)
    }

    /// Confines a Unix domain socket path under `fs_root` (if configured) and checks `net`.
    pub fn resolve_unix_socket_path(
        &self,
        effect_fn: &str,
        raw: &str,
        is_listen: bool,
    ) -> Result<PathBuf, String> {
        self.check_effect_allowed(effect_fn)?;
        if is_listen && self.deny_listen {
            return Err(format!(
                "sandbox denied listening on unix socket `{raw}` (`{effect_fn}`)"
            ));
        }
        if self.net_allow.is_some() && !is_listen {
            return Err(format!(
                "sandbox denied unix socket `{raw}` while `net_allow` egress allowlist is active"
            ));
        }
        if self.net_deny_private && !is_listen {
            return Err(format!(
                "sandbox denied unix socket `{raw}` (`{effect_fn}`: `net_deny_private`)"
            ));
        }
        if is_listen {
            return self.writable_path(effect_fn, raw, false);
        }
        self.confine_path(effect_fn, raw, false)
    }

    /// `confine_path` for an effect that creates, changes, or removes the file: also
    /// refuses the files of `protect_project`. The path it returns has no symbolic link
    /// before its last name, so what was checked is what the effect opens.
    fn writable_path(
        &self,
        effect_fn: &str,
        raw: &str,
        allow_final_symlink: bool,
    ) -> Result<PathBuf, String> {
        let confined = self.confine_path(effect_fn, raw, allow_final_symlink)?;
        let Some(project) = &self.protect_project else {
            return Ok(confined);
        };
        let resolved = if self.fs_root.is_some() {
            confined
        } else {
            let base = std::env::current_dir()
                .map_err(|e| format!("sandbox cannot resolve path `{raw}` (`{effect_fn}`): {e}"))?;
            resolve_links(&base.join(&confined), raw, effect_fn, allow_final_symlink)?
        };
        if is_project_file(project, &resolved) {
            return Err(format!(
                "sandbox denied `{effect_fn}` on `{raw}`: a program cannot change the project's `.rift` directory, `.rift` files, `rift.json`, or `rift.lock`; use `rift_edit`"
            ));
        }
        Ok(resolved)
    }

    /// Confines a path inside `self.fs_root` (when set).
    pub fn confine_path(
        &self,
        effect_fn: &str,
        raw: &str,
        allow_final_symlink: bool,
    ) -> Result<PathBuf, String> {
        if raw.contains('\0') {
            return Err(format!("sandbox denied path with NUL byte (`{effect_fn}`)"));
        }
        let Some(root) = &self.fs_root else {
            return Ok(PathBuf::from(raw));
        };
        let input = Path::new(raw);
        let joined = if input.is_absolute() {
            input.to_path_buf()
        } else {
            root.join(input)
        };

        // First normalize lexically so `a/b/../c` works while catching escapes early.
        let normalized = lexical_normalize(&joined);
        if !normalized.starts_with(root) {
            return Err(format!(
                "sandbox denied path `{raw}` outside fs_root `{}` (`{effect_fn}`)",
                root.display()
            ));
        }

        let resolved = resolve_links(&joined, raw, effect_fn, allow_final_symlink)?;
        if !resolved.starts_with(root) {
            return Err(format!(
                "sandbox denied path `{raw}` resolving outside fs_root `{}` (`{effect_fn}`)",
                root.display()
            ));
        }
        Ok(resolved)
    }
    /// Checks whether binding/listening on `address` is allowed before DNS resolution.
    pub fn check_listen_allowed(&self, effect_fn: &str, address: &str) -> Result<(), String> {
        self.check_effect_allowed(effect_fn)?;
        if self.deny_listen {
            return Err(format!(
                "sandbox denied listening on `{address}` (`{effect_fn}`)"
            ));
        }
        Ok(())
    }

    /// Checks an outbound destination BEFORE DNS resolution (checks `net` effect denial and,
    /// when `net_allow` has only hostname rules, rejects non-matching hostnames early without
    /// leaking DNS lookups).
    pub fn check_outbound_target(
        &self,
        effect_fn: &str,
        address: &str,
        tls_server_name: Option<&str>,
    ) -> Result<(), String> {
        self.check_effect_allowed(effect_fn)?;
        let Some(rules) = &self.net_allow else {
            return Ok(());
        };
        if rules.is_empty() {
            return Err(format!(
                "sandbox denied outbound `{address}` (`{effect_fn}`: empty `net_allow`)"
            ));
        }
        let (host, port) = split_address_host_port(address).ok_or_else(|| {
            format!("sandbox cannot parse outbound address `{address}` (`{effect_fn}`)")
        })?;
        if let Some(sni) = tls_server_name {
            let sni_ok = rules.iter().any(|r| r.matches_host(sni, port));
            if !sni_ok && !rules.iter().any(NetRule::is_ip_or_cidr) {
                return Err(format!(
                    "sandbox denied TLS server `{sni}:{port}` (`{effect_fn}`: not in `net_allow`)"
                ));
            }
        }
        // If `host` is a domain name and no IP/CIDR rule could match its resolved IP,
        // reject non-matching domains BEFORE making a DNS lookup.
        let host_matches = rules.iter().any(|r| r.matches_host(host, port));
        if !host_matches && !rules.iter().any(NetRule::is_ip_or_cidr) {
            return Err(format!(
                "sandbox denied outbound `{address}` (`{effect_fn}`: not in `net_allow`)"
            ));
        }
        Ok(())
    }

    /// Filters and validates resolved `SocketAddr`s AFTER DNS resolution against
    /// `net_deny_private` (SSRF protection) and `net_allow` (host/IP/CIDR rules).
    /// Returns only the vetted addresses or an `Err` if none are permitted.
    pub fn filter_outbound_addrs(
        &self,
        effect_fn: &str,
        address: &str,
        tls_server_name: Option<&str>,
        addrs: Vec<SocketAddr>,
    ) -> Result<Vec<SocketAddr>, String> {
        self.check_effect_allowed(effect_fn)?;
        let (host, port) = split_address_host_port(address).unwrap_or((address, 0));
        let host_allowed_by_name = self.net_allow.as_ref().is_some_and(|rules| {
            let target_ok = rules.iter().any(|r| r.matches_host(host, port));
            let sni_ok =
                tls_server_name.is_none_or(|sni| rules.iter().any(|r| r.matches_host(sni, port)));
            target_ok && sni_ok
        });

        let mut kept = Vec::with_capacity(addrs.len());
        let mut private_blocked = false;
        let mut allowlist_blocked = false;
        for addr in addrs {
            if self.net_deny_private && is_private_or_reserved_ip(addr.ip()) {
                private_blocked = true;
                continue;
            }
            if let Some(rules) = &self.net_allow {
                let addr_ok = host_allowed_by_name || rules.iter().any(|r| r.matches_addr(addr));
                if !addr_ok {
                    allowlist_blocked = true;
                    continue;
                }
            }
            kept.push(addr);
        }
        if kept.is_empty() {
            if private_blocked {
                return Err(format!(
                    "sandbox denied private/reserved IP for `{address}` (`{effect_fn}`: `net_deny_private`)"
                ));
            }
            if allowlist_blocked {
                return Err(format!(
                    "sandbox denied outbound `{address}` (`{effect_fn}`: not in `net_allow`)"
                ));
            }
            return Err(format!(
                "sandbox denied outbound `{address}` (`{effect_fn}`)"
            ));
        }
        Ok(kept)
    }

    /// Serializes this sandbox to JSON (used for MCP child-process `run-snapshot` requests).
    pub fn to_json(&self) -> Json {
        let mut fields = Vec::new();
        if self.deny_effects.0 != 0 {
            fields.push((
                "deny_effects".into(),
                Json::Array(
                    self.deny_effects
                        .names()
                        .into_iter()
                        .map(|n| Json::Str(n.into()))
                        .collect(),
                ),
            ));
        }
        if self.allow_effects.0 != 0 {
            fields.push((
                "allow_effects".into(),
                Json::Array(
                    self.allow_effects
                        .names()
                        .into_iter()
                        .map(|n| Json::Str(n.into()))
                        .collect(),
                ),
            ));
        }
        if let Some(root) = &self.protect_project {
            fields.push((
                "protect_project".into(),
                Json::Str(root.display().to_string()),
            ));
        }
        if let Some(root) = &self.fs_root {
            fields.push(("fs_root".into(), Json::Str(root.display().to_string())));
        }
        if let Some(rules) = &self.net_allow {
            fields.push((
                "net_allow".into(),
                Json::Array(rules.iter().map(|r| Json::Str(r.format())).collect()),
            ));
        }
        if self.net_deny_private {
            fields.push(("net_deny_private".into(), Json::Bool(true)));
        }
        if self.deny_listen {
            fields.push(("deny_listen".into(), Json::Bool(true)));
        }
        if let Some(vars) = &self.env_allow {
            fields.push((
                "env_allow".into(),
                Json::Array(vars.iter().cloned().map(Json::Str).collect()),
            ));
        }
        if let Some(ms) = self.timeout_ms {
            fields.push(("timeout_ms".into(), Json::Num(ms.to_string())));
        }
        Json::Object(fields)
    }

    /// Parses a `Sandbox` JSON object, failing closed on unknown keys or invalid values.
    /// Relative `fs_root` paths are resolved relative to `base_dir`.
    pub fn from_json(val: &Json, base_dir: Option<&Path>) -> Result<Self, String> {
        let Json::Object(fields) = val else {
            return Err("sandbox configuration must be a JSON object".into());
        };
        let mut sb = Sandbox::default();
        for (k, v) in fields {
            match k.as_str() {
                "deny_effects" => {
                    let Json::Array(items) = v else {
                        return Err(
                            "sandbox `deny_effects` must be an array of effect names".into()
                        );
                    };
                    for item in items {
                        let Json::Str(name) = item else {
                            return Err("sandbox `deny_effects` entries must be strings".into());
                        };
                        sb.deny_effect_name(name)?;
                    }
                }
                "allow_effects" => {
                    let Json::Array(items) = v else {
                        return Err(
                            "sandbox `allow_effects` must be an array of effect names".into()
                        );
                    };
                    for item in items {
                        let Json::Str(name) = item else {
                            return Err("sandbox `allow_effects` entries must be strings".into());
                        };
                        sb.allow_effect_name(name)?;
                    }
                }
                "protect_project" => match v {
                    Json::Str(p) => {
                        let base = base_dir.unwrap_or(Path::new(""));
                        sb.set_protect_project(&base.join(p))?;
                    }
                    _ => {
                        return Err(
                            "sandbox `protect_project` must be a directory path string".into()
                        );
                    }
                },
                "fs_root" => match v {
                    Json::Null => sb.fs_root = None,
                    Json::Str(p) => {
                        let path = Path::new(p);
                        let full = if path.is_relative()
                            && let Some(base) = base_dir
                        {
                            base.join(path)
                        } else {
                            path.to_path_buf()
                        };
                        sb.set_fs_root(&full)?;
                    }
                    _ => return Err("sandbox `fs_root` must be a directory path string".into()),
                },
                "net_allow" => match v {
                    Json::Null => sb.net_allow = None,
                    Json::Array(items) => {
                        let mut rules = Vec::with_capacity(items.len());
                        for item in items {
                            let Json::Str(rule) = item else {
                                return Err("sandbox `net_allow` entries must be strings".into());
                            };
                            rules.push(NetRule::parse(rule)?);
                        }
                        sb.net_allow = Some(rules);
                    }
                    _ => return Err("sandbox `net_allow` must be an array of rule strings".into()),
                },
                "net_deny_private" => match v {
                    Json::Bool(b) => sb.net_deny_private = *b,
                    _ => return Err("sandbox `net_deny_private` must be true or false".into()),
                },
                "deny_listen" => match v {
                    Json::Bool(b) => sb.deny_listen = *b,
                    _ => return Err("sandbox `deny_listen` must be true or false".into()),
                },
                "env_allow" => match v {
                    Json::Null => sb.env_allow = None,
                    Json::Array(items) => {
                        let mut vars = Vec::with_capacity(items.len());
                        for item in items {
                            let Json::Str(name) = item else {
                                return Err("sandbox `env_allow` entries must be strings".into());
                            };
                            vars.push(name.clone());
                        }
                        sb.env_allow = Some(vars);
                    }
                    _ => {
                        return Err("sandbox `env_allow` must be an array of variable names".into());
                    }
                },
                "timeout_ms" => match v {
                    Json::Null => sb.timeout_ms = None,
                    Json::Num(s) => {
                        let ms: u64 = s.parse().map_err(|_| {
                            "sandbox `timeout_ms` must be a positive integer".to_string()
                        })?;
                        if ms == 0 {
                            return Err("sandbox `timeout_ms` must be at least 1".into());
                        }
                        sb.timeout_ms = Some(ms);
                    }
                    _ => return Err("sandbox `timeout_ms` must be a positive integer".into()),
                },
                other => return Err(format!("unknown sandbox key `{other}`")),
            }
        }
        Ok(sb)
    }

    /// Parses a JSON string into a `Sandbox`.
    pub fn parse_json_str(text: &str, base_dir: Option<&Path>) -> Result<Self, String> {
        let val = json::parse(text).map_err(|e| format!("invalid sandbox JSON: {e}"))?;
        Self::from_json(&val, base_dir)
    }
}

/// The effects on paths that create or change what the path names. `file_remove` and
/// `unix_listen` have checks of their own.
const WRITES_FILES: [&str; 5] = [
    "file_write",
    "file_append",
    "file_write_bytes",
    "file_append_bytes",
    "dir_create",
];

/// `joined`, an absolute path, with `.` and `..` taken out by name and then every symbolic
/// link of its longest existing part resolved. With `allow_final_symlink` the last name is
/// kept as it is, for an effect that acts on a link itself. A link to nothing is refused.
fn resolve_links(
    joined: &Path,
    raw: &str,
    effect_fn: &str,
    allow_final_symlink: bool,
) -> Result<PathBuf, String> {
    let normalized = lexical_normalize(joined);
    let (check_target, trailing_leaf) = if allow_final_symlink {
        match normalized.file_name() {
            Some(leaf) => (
                normalized.parent().unwrap_or(&normalized).to_path_buf(),
                Some(leaf.to_os_string()),
            ),
            None => (normalized.clone(), None),
        }
    } else {
        (normalized.clone(), None)
    };

    let mut existing = check_target.as_path();
    let mut missing_tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match std::fs::symlink_metadata(existing) {
            Ok(meta) => {
                // Reject dangling symlinks rather than ascending past them.
                if meta.file_type().is_symlink() && !existing.exists() {
                    return Err(format!(
                        "sandbox denied dangling symlink `{raw}` (`{effect_fn}`)"
                    ));
                }
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = existing.file_name() else {
                    break;
                };
                missing_tail.push(name.to_os_string());
                let Some(parent) = existing.parent() else {
                    break;
                };
                existing = parent;
            }
            Err(err) => {
                return Err(format!(
                    "sandbox cannot resolve path `{raw}` (`{effect_fn}`): {err}"
                ));
            }
        }
    }
    let canon = std::fs::canonicalize(existing)
        .map_err(|e| format!("sandbox cannot resolve path `{raw}` (`{effect_fn}`): {e}"))?;
    let mut resolved = canon;
    for part in missing_tail.into_iter().rev() {
        resolved.push(part);
    }
    if let Some(leaf) = trailing_leaf {
        resolved.push(leaf);
    }
    if resolved.to_str().is_none() {
        return Err(format!(
            "sandbox denied non-UTF-8 canonical path for `{raw}` (`{effect_fn}`)"
        ));
    }
    Ok(resolved)
}

/// Whether `resolved`, from `resolve_links`, names a file that `protect_project` covers for
/// the project at `project`, or a place where one would be.
fn is_project_file(project: &Path, resolved: &Path) -> bool {
    let Some(dir) = resolved.ancestors().find(|dir| same_dir(dir, project)) else {
        return false;
    };
    let Ok(below) = resolved.strip_prefix(dir) else {
        return false;
    };
    let names: Vec<String> = (below.components())
        .map(|c| fold_name(c.as_os_str()))
        .collect();
    names.iter().any(|name| name == ".rift")
        || names.last().is_some_and(|last| {
            last.ends_with(".rift") || last == "rift.json" || last == "rift.lock"
        })
}

/// A file name as a file system that ignores case compares it, for the letters of the
/// protected names: `\u{17f}` is the one other character that folds to one of them.
fn fold_name(name: &std::ffi::OsStr) -> String {
    name.to_string_lossy()
        .to_lowercase()
        .replace('\u{17f}', "s")
}

/// Whether two paths are one directory. On Unix this compares the directories and not
/// their names, which can differ in case or go through another mount of one volume.
fn same_dir(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(a), Ok(b)) = (std::fs::metadata(a), std::fs::metadata(b)) {
            return a.dev() == b.dev() && a.ino() == b.ino();
        }
    }
    a == b
}

fn split_address_host_port(address: &str) -> Option<(&str, u16)> {
    let s = address.trim();
    if let Some(rest) = s.strip_prefix('[') {
        let (host, tail) = rest.split_once("]:")?;
        let port = tail.parse::<u16>().ok()?;
        return Some((host, port));
    }
    let (host, port_str) = s.rsplit_once(':')?;
    let port = port_str.parse::<u16>().ok()?;
    Some((host, port))
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Maps every live prelude effect function name to its static effect category.
pub fn effect_category(name: &str) -> Option<Effects> {
    let cat = match name {
        "print" | "print_raw" | "eprint" | "read_line" | "read_stdin_within"
        | "set_exit_status" | "term_size" | "term_raw_enter" | "term_raw_exit" => "io",
        "now_ms" | "sleep_ms" | "select after" => "clock",
        "random_below" | "random_bytes" => "random",
        "program_args" | "env_get" => "env",
        "file_read" | "file_write" | "file_append" | "file_read_bytes" | "file_write_bytes"
        | "file_append_bytes" | "file_exists" | "file_remove" | "dir_list" | "dir_create" => "fs",
        "process_run" | "process_run_in" => "process",
        "c_alloc" | "c_free" | "c_read_u64" | "c_write_u64" | "c_read_bytes" | "c_write_bytes"
        | "c_read_text" => "ffi",
        _ if crate::net::is_net(name) => "net",
        _ => return None,
    };
    Effects::from_name(cat)
}
