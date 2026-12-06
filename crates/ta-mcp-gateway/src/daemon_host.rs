//! Which daemon hosts the whiteboard client may send a session token to.
//!
//! The client learns the daemon's host from files under the project's
//! `.ta/` (`daemon.json`, `daemon.pid`, `daemon.toml`), and anything an agent
//! can run in the project can write those. The daemon's identity check
//! (`GET /api/whiteboard/identity`) is a claim by whoever answers, so it
//! cannot decide where a token goes. This module decides before any request
//! leaves the process:
//!
//! * A **loopback** daemon (127.0.0.0/8, `::1`, or a name that resolves ONLY
//!   to loopback addresses, such as `localhost`) is always allowed.
//! * Anything else is refused, unless the USER listed that exact `host:port`
//!   in their own per-user file, `<user state dir>/whiteboard-remote-hosts`
//!   (default `~/.config/ta/human/whiteboard-remote-hosts`, or under
//!   `$TA_USER_STATE_DIR`). One `host:port` per line, `#` starts a comment,
//!   IPv6 in brackets (`[2001:db8::5]:7700`). That file is never read from a
//!   project, and a per-user directory that sits inside the project tree is
//!   ignored, so a project can not grant itself the opt-in. There is
//!   deliberately no environment variable: a project's MCP configuration can
//!   set the environment of the gateway process.
//! * A name is resolved here, every address is checked, and the connection is
//!   pinned to exactly the addresses that were checked (see
//!   [`VettedEndpoint::pin`]), so a second DNS answer between the check and the
//!   connect can not redirect the token.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::daemon_pid::{DaemonEndpoint, EndpointSource};

/// File name inside the per-user state directory.
pub const ALLOW_FILE_NAME: &str = "whiteboard-remote-hosts";

/// A hostname lookup. Injectable so tests need no DNS.
pub type Resolver<'a> = &'a dyn Fn(&str, u16) -> std::io::Result<Vec<IpAddr>>;

/// Upper bound for one hostname lookup. A flat limit on purpose: `getaddrinfo`
/// reports no progress that an idle timeout could watch, and the lookup runs
/// on the caller's thread (the whiteboard tools run inside the agent's tool
/// call), so it must not hang it. It matches the 2s routine daemon call
/// timeout plus a margin for a cold resolver cache.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(3);

/// The user's own list of non-loopback daemons that may receive a token.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AllowList {
    /// Normalised `(host, port)` pairs.
    entries: Vec<(String, u16)>,
    /// Where the user-level file is (or would be), for error messages.
    origin: Option<PathBuf>,
    /// Why part of the list was ignored; appended to refusals.
    notes: Vec<String>,
}

impl AllowList {
    /// No opt-ins: loopback only.
    pub fn none() -> Self {
        Self::default()
    }

    /// The current user's list, from `<user state dir>/whiteboard-remote-hosts`.
    /// `project_root` is used only to ignore a file that sits inside it.
    pub fn load_user(project_root: &Path) -> Self {
        Self::from_user_dir(project_root, ta_credentials::human::user_state_dir())
    }

    /// [`Self::load_user`] with the per-user directory (or why it is unknown)
    /// supplied, so tests need not touch the process environment.
    pub fn from_user_dir(
        project_root: &Path,
        user_dir: Result<PathBuf, ta_credentials::human::UserStateDirError>,
    ) -> Self {
        match user_dir {
            Ok(dir) => Self::load_from(&dir.join(ALLOW_FILE_NAME), project_root),
            Err(e) => Self {
                notes: vec![format!(
                    "the per-user TA state directory could not be located, so no opt-in list \
                     was read: {e}"
                )],
                ..Self::default()
            },
        }
    }

    /// Load `path` as a user-level list. A missing file is an empty list. A
    /// file inside `project_root` is ignored (a project must not grant itself
    /// the opt-in).
    pub fn load_from(path: &Path, project_root: &Path) -> Self {
        let mut out = Self {
            origin: Some(path.to_path_buf()),
            ..Self::default()
        };
        if is_inside(path, project_root) {
            out.notes.push(format!(
                "{} is inside the project {}, so it is ignored: only a file outside the project \
                 can opt in",
                path.display(),
                project_root.display()
            ));
            return out;
        }
        match std::fs::read_to_string(path) {
            Ok(text) => out.parse_into(&text, path),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => out.notes.push(format!(
                "{} could not be read ({e}), so it opts in nothing",
                path.display()
            )),
        }
        out
    }

    fn parse_into(&mut self, text: &str, path: &Path) {
        for (i, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let parsed = crate::daemon_pid::split_host_port(line)
                .and_then(|(h, p)| classify_host(&h).ok().map(|h| (h.key(), p)));
            match parsed {
                Some((host, port)) if port != 0 => self.entries.push((host, port)),
                _ => {
                    tracing::warn!(file = %path.display(), line = i + 1, "ignoring unusable whiteboard-remote-hosts entry");
                    self.notes.push(format!(
                        "{}:{} is not a `host:port` entry (got {line:?}) and was ignored",
                        path.display(),
                        i + 1
                    ));
                }
            }
        }
    }

    fn contains(&self, host: &Host, port: u16) -> bool {
        let key = host.key();
        self.entries.iter().any(|(h, p)| *p == port && *h == key)
    }

    fn file_hint(&self) -> String {
        match &self.origin {
            Some(p) => p.display().to_string(),
            None => format!("<per-user TA state dir>/{ALLOW_FILE_NAME}"),
        }
    }
}

fn is_inside(path: &Path, root: &Path) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    // The file may not exist yet: canonicalise its parent instead.
    let file = match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => canon(parent).join(name),
        _ => path.to_path_buf(),
    };
    file.starts_with(canon(root))
}

/// A syntactically valid, normalised host.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Host {
    Ip(IpAddr),
    /// Lower-case, no trailing dot, letters/digits/`-`/`_` labels only.
    Name(String),
}

impl Host {
    fn key(&self) -> String {
        match self {
            Host::Ip(ip) => ip.to_string(),
            Host::Name(n) => n.clone(),
        }
    }
}

/// Parse a host from a project file or the opt-in list. Rejects everything
/// that could change meaning once spliced into `http://HOST:PORT/` (`@`, `/`,
/// `?`, `#`, spaces, `%`, ...) and numeric spellings that an address parser and
/// a URL parser could read differently (`127.1`, `0x7f.1`, `2130706433`).
fn classify_host(raw: &str) -> Result<Host, String> {
    let t = raw.trim();
    let t = match t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        Some(inner) => inner,
        None => t,
    };
    if t.is_empty() {
        return Err("it is empty".into());
    }
    if let Ok(ip) = t.parse::<IpAddr>() {
        return Ok(Host::Ip(ip));
    }
    let name = t.strip_suffix('.').unwrap_or(t).to_ascii_lowercase();
    if name.is_empty() || name.len() > 253 {
        return Err("it is not a valid host name".into());
    }
    for label in name.split('.') {
        let ok = !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !ok {
            return Err(format!(
                "{raw:?} is not a plain host name or IP address (only letters, digits, `-`, `_` \
                 and `.` are accepted)"
            ));
        }
    }
    let last = name.rsplit('.').next().unwrap_or("");
    if last.bytes().all(|b| b.is_ascii_digit()) || last.starts_with("0x") {
        return Err(format!(
            "{raw:?} is a numeric spelling of an address that parsers disagree on; write an \
             IPv4 address as four dotted numbers (127.0.0.1)"
        ));
    }
    Ok(Host::Name(name))
}

/// Loopback in the sense of this module: 127.0.0.0/8, `::1`, and the
/// IPv4-mapped forms of those.
pub fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

fn is_unusable_target(ip: IpAddr) -> bool {
    ip.is_unspecified() || ip.is_multicast()
}

/// A daemon endpoint that may be connected to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VettedEndpoint {
    host: Host,
    pub port: u16,
    /// Every address that was checked. Empty for an IP literal.
    addrs: Vec<IpAddr>,
    /// True when the host is not loopback and is allowed only by the user's list.
    pub remote_opt_in: bool,
    pub source: EndpointSource,
}

impl VettedEndpoint {
    /// Host text as it appears in the URL (lower-case; IPv6 without brackets).
    pub fn host(&self) -> String {
        self.host.key()
    }

    pub fn base_url(&self) -> String {
        match &self.host {
            Host::Ip(IpAddr::V6(v6)) => format!("http://[{v6}]:{}", self.port),
            other => format!("http://{}:{}", other.key(), self.port),
        }
    }

    /// For a named host: the name and the exact addresses the client must
    /// connect to (the ones that were checked). `None` for an IP literal,
    /// which needs no lookup at connect time.
    pub fn pin(&self) -> Option<(String, Vec<SocketAddr>)> {
        match &self.host {
            Host::Ip(_) => None,
            Host::Name(n) => Some((
                n.clone(),
                self.addrs
                    .iter()
                    .map(|ip| SocketAddr::new(*ip, self.port))
                    .collect(),
            )),
        }
    }
}

fn source_label(src: &EndpointSource) -> String {
    match src {
        EndpointSource::DaemonJson(p)
        | EndpointSource::PidFile(p)
        | EndpointSource::DaemonToml(p) => p.display().to_string(),
        EndpointSource::Default => "the project's derived default".to_string(),
    }
}

/// Resolve the project's daemon endpoint (see
/// [`crate::daemon_pid::resolve_daemon_endpoint`]) and vet it: the one entry
/// point a client that sends a credential must use.
pub fn resolve_vetted_endpoint(
    project_root: &Path,
    allow: &AllowList,
    resolve: Resolver<'_>,
) -> Result<VettedEndpoint, String> {
    let ep = crate::daemon_pid::resolve_daemon_endpoint(project_root)?;
    vet_endpoint(&ep, project_root, allow, resolve)
}

/// Decide whether `ep` may receive a session token. See the module docs.
pub fn vet_endpoint(
    ep: &DaemonEndpoint,
    project_root: &Path,
    allow: &AllowList,
    resolve: Resolver<'_>,
) -> Result<VettedEndpoint, String> {
    let refuse = |why: String| -> String {
        let mut msg = format!(
            "whiteboard: refusing to send a session token to {}:{} (taken from {}): {why}. \
             The token is only sent to a daemon on this machine (127.0.0.0/8, ::1 or a name \
             that resolves only to those). If this is a shared daemon you trust, add the line \
             `{}:{}` to your own per-user file {} (a file under the project's .ta/ can not \
             enable this). The connection is plain HTTP, so only do that on a network you \
             trust. If the address is stale or wrong, run `ta daemon restart` in {}.",
            ep.host,
            ep.port,
            source_label(&ep.source),
            ep.host,
            ep.port,
            allow.file_hint(),
            project_root.display()
        );
        for n in &allow.notes {
            msg.push_str(" Note: ");
            msg.push_str(n);
            msg.push('.');
        }
        msg
    };

    let host = classify_host(&ep.host).map_err(|e| refuse(format!("the host is invalid: {e}")))?;
    let opted = allow.contains(&host, ep.port);

    let (addrs, remote_opt_in) = match &host {
        Host::Ip(ip) => {
            if is_unusable_target(*ip) {
                return Err(refuse(format!(
                    "{ip} is a wildcard or multicast address, not a daemon address (use 127.0.0.1)"
                )));
            }
            if is_loopback_ip(*ip) {
                (Vec::new(), false)
            } else if opted {
                (Vec::new(), true)
            } else {
                return Err(refuse(format!("{ip} is not a loopback address")));
            }
        }
        Host::Name(name) => {
            let addrs = resolve(name, ep.port).map_err(|e| {
                refuse(format!(
                    "the name {name} could not be resolved ({e}), so it can not be shown to be \
                     loopback"
                ))
            })?;
            if addrs.is_empty() {
                return Err(refuse(format!("the name {name} resolved to no addresses")));
            }
            if let Some(bad) = addrs.iter().find(|a| is_unusable_target(**a)) {
                return Err(refuse(format!(
                    "the name {name} resolves to {bad}, a wildcard or multicast address"
                )));
            }
            let remote: Vec<String> = addrs
                .iter()
                .filter(|a| !is_loopback_ip(**a))
                .map(|a| a.to_string())
                .collect();
            if remote.is_empty() {
                (addrs, false)
            } else if opted {
                (addrs, true)
            } else {
                return Err(refuse(format!(
                    "the name {name} resolves to non-loopback address(es) {}",
                    remote.join(", ")
                )));
            }
        }
    };
    Ok(VettedEndpoint {
        host,
        port: ep.port,
        addrs,
        remote_opt_in,
        source: ep.source.clone(),
    })
}

/// Resolve `host` with the system resolver, bounded by [`RESOLVE_TIMEOUT`].
pub fn system_resolve(host: &str, port: u16) -> std::io::Result<Vec<IpAddr>> {
    use std::net::ToSocketAddrs;
    let (tx, rx) = std::sync::mpsc::channel();
    let name = host.to_string();
    std::thread::spawn(move || {
        let r = (name.as_str(), port)
            .to_socket_addrs()
            .map(|it| it.map(|a| a.ip()).collect::<Vec<_>>());
        let _ = tx.send(r);
    });
    match rx.recv_timeout(RESOLVE_TIMEOUT) {
        Ok(r) => r,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!(
                "the lookup did not finish within {}s",
                RESOLVE_TIMEOUT.as_secs()
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(host: &str, port: u16) -> DaemonEndpoint {
        DaemonEndpoint {
            host: host.to_string(),
            port,
            source: EndpointSource::Default,
        }
    }

    /// A resolver with a fixed table; unknown names do not resolve.
    fn table(entries: &[(&str, &[&str])]) -> impl Fn(&str, u16) -> std::io::Result<Vec<IpAddr>> {
        let map: Vec<(String, Vec<IpAddr>)> = entries
            .iter()
            .map(|(n, a)| {
                (
                    n.to_string(),
                    a.iter().map(|x| x.parse().unwrap()).collect(),
                )
            })
            .collect();
        move |h, _| {
            map.iter()
                .find(|(n, _)| n == h)
                .map(|(_, a)| a.clone())
                .ok_or_else(|| std::io::Error::other("no such host"))
        }
    }

    fn vet(host: &str, allow: &AllowList) -> Result<VettedEndpoint, String> {
        let r = table(&[
            ("localhost", &["127.0.0.1", "::1"]),
            ("public.example", &["93.184.216.34"]),
            ("mixed.example", &["127.0.0.1", "192.0.2.1"]),
            ("127.0.0.1.evil.example", &["203.0.113.9"]),
            ("daemon.lan", &["192.0.2.7"]),
            ("wild.example", &["0.0.0.0"]),
        ]);
        vet_endpoint(&ep(host, 7700), Path::new("/proj"), allow, &r)
    }

    #[test]
    fn loopback_literals_and_localhost_are_accepted() {
        let none = AllowList::none();
        for h in [
            "127.0.0.1",
            "127.8.9.10",
            "::1",
            "[::1]",
            "::ffff:127.0.0.1",
            "localhost",
            "LOCALHOST",
            "localhost.",
        ] {
            let v = vet(h, &none).unwrap_or_else(|e| panic!("{h}: {e}"));
            assert!(!v.remote_opt_in, "{h}");
        }
        assert_eq!(
            vet("127.0.0.1", &none).unwrap().base_url(),
            "http://127.0.0.1:7700"
        );
        assert_eq!(vet("::1", &none).unwrap().base_url(), "http://[::1]:7700");
        let (name, addrs) = vet("localhost", &none).unwrap().pin().unwrap();
        assert_eq!(name, "localhost");
        assert_eq!(addrs.len(), 2, "every checked address is pinned");
    }

    #[test]
    fn non_loopback_hosts_are_refused_with_an_actionable_error() {
        let none = AllowList::none();
        for h in [
            "192.0.2.1",
            "public.example",
            "mixed.example",
            "0.0.0.0",
            "::",
            "127.0.0.1.evil.example",
            "wild.example",
            "unresolvable.example",
            "2001:db8::1",
            "::ffff:192.0.2.1",
        ] {
            let err = vet(h, &none).unwrap_err();
            assert!(
                err.contains("refusing to send a session token"),
                "{h}: {err}"
            );
            assert!(err.contains("whiteboard-remote-hosts"), "{h}: {err}");
            assert!(err.contains(&format!("{h}:7700")), "{h}: {err}");
        }
    }

    #[test]
    fn hosts_that_change_meaning_in_a_url_are_refused() {
        let none = AllowList::none();
        for h in [
            "127.0.0.1@evil.example",
            "evil.example/x",
            "evil.example?x",
            "127.0.0.1#@evil.example",
            "a b",
            "fe80::1%eth0",
            "127.1",
            "2130706433",
            "0x7f.0.0.1",
            "",
        ] {
            let err = vet(h, &none).unwrap_err();
            assert!(
                err.contains("refusing to send a session token"),
                "{h:?}: {err}"
            );
        }
    }

    #[test]
    fn user_level_opt_in_allows_exactly_the_listed_host_and_port() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(ALLOW_FILE_NAME);
        std::fs::write(
            &file,
            "# shared daemons\ndaemon.lan:7700  # team box\n[2001:db8::5]:7700\n192.0.2.1:7700\nnot a host\n",
        )
        .unwrap();
        let project = tempfile::tempdir().unwrap();
        let allow = AllowList::load_from(&file, project.path());

        let v = vet("daemon.lan", &allow).unwrap();
        assert!(v.remote_opt_in);
        assert_eq!(v.pin().unwrap().1, vec!["192.0.2.7:7700".parse().unwrap()]);
        assert!(vet("192.0.2.1", &allow).unwrap().remote_opt_in);
        assert!(vet("2001:db8::5", &allow).unwrap().remote_opt_in);

        // Exact match only: other port, other host, a sibling name.
        let r = table(&[("daemon.lan", &["192.0.2.7"])]);
        assert!(vet_endpoint(&ep("daemon.lan", 7701), project.path(), &allow, &r).is_err());
        assert!(vet("192.0.2.2", &allow).is_err());
        assert!(vet("public.example", &allow).is_err());

        // The unusable line is reported, not silently dropped.
        let err = vet("192.0.2.2", &allow).unwrap_err();
        assert!(err.contains("not a `host:port` entry"), "{err}");
    }

    #[test]
    fn opting_in_a_wildcard_address_does_not_make_it_connectable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(ALLOW_FILE_NAME);
        std::fs::write(&file, "0.0.0.0:7700\nwild.example:7700\n").unwrap();
        let allow = AllowList::load_from(&file, Path::new("/proj"));
        assert!(vet("0.0.0.0", &allow).is_err());
        assert!(vet("wild.example", &allow).is_err());
    }

    #[test]
    fn a_list_inside_the_project_tree_is_ignored() {
        let project = tempfile::tempdir().unwrap();
        let file = project.path().join(".ta").join(ALLOW_FILE_NAME);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "192.0.2.1:7700\n").unwrap();
        let allow = AllowList::load_from(&file, project.path());
        let err = vet("192.0.2.1", &allow).unwrap_err();
        assert!(err.contains("is inside the project"), "{err}");
    }
}
