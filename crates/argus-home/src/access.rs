use axum::{
    extract::connect_info::Connected,
    http::{HeaderMap, Method},
    serve::IncomingStream,
};
use serde::Deserialize;
use std::{
    io,
    net::{IpAddr, SocketAddr},
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{
    net::{TcpListener, UnixListener},
    process::Command,
    sync::Mutex,
    time::timeout,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    address: Option<SocketAddr>,
    hostname: Option<String>,
    owner: u64,
    #[serde(default)]
    members: Vec<u64>,
    #[serde(default)]
    allow_all_serve_users: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Identity {
    node: Node,
    user_profile: Profile,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Node {
    user: u64,
    addresses: Vec<String>,
    tags: Option<Vec<String>>,
    #[serde(default)]
    expired: bool,
}

#[derive(Deserialize)]
struct Profile {
    #[serde(rename = "ID")]
    id: u64,
}

fn tail(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(v) if v.octets()[0] == 100 && (64..128).contains(&v.octets()[1]))
        || matches!(ip, IpAddr::V6(v) if v.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0])
}

#[derive(Clone, Copy)]
pub(super) enum Peer {
    Local(SocketAddr),
    Proxy { privileged: bool },
}

impl Connected<IncomingStream<'_, TcpListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
        Self::Local(*stream.remote_addr())
    }
}

impl Connected<IncomingStream<'_, UnixListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, UnixListener>) -> Self {
        Self::Proxy {
            privileged: stream.io().peer_cred().is_ok_and(|cred| cred.uid() == 0),
        }
    }
}

fn dns(name: &str) -> bool {
    let Some(prefix) = name.strip_suffix(".ts.net") else {
        return false;
    };
    let Some((node, network)) = prefix.split_once('.') else {
        return false;
    };
    [node, network].iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

fn one<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Viewer {
    Owner,
    Member,
}

pub(super) struct Access {
    pub(super) address: Option<SocketAddr>,
    pub(super) origin: String,
    users: Vec<u64>,
    pub(super) allow_all_serve_users: bool,
    last: Mutex<Vec<(IpAddr, Instant, Viewer)>>,
}

impl Access {
    pub(super) fn load(root: &Path) -> io::Result<Self> {
        let path = root.join("service.json");
        if !path.symlink_metadata()?.is_file() {
            return Err(io::Error::other("expected a local service configuration"));
        }
        Self::configure(serde_json::from_slice(&std::fs::read(path)?)?)
    }

    fn configure(config: Config) -> io::Result<Self> {
        let Config {
            address,
            hostname,
            owner,
            members,
            allow_all_serve_users,
        } = config;
        if allow_all_serve_users && (owner == 0 || !members.is_empty()) {
            return Err(io::Error::other("invalid private Serve audience"));
        }
        if members.len() > 16
            || (!members.is_empty() && owner == 0)
            || members.contains(&0)
            || members.contains(&owner)
        {
            return Err(io::Error::other("invalid household members"));
        }
        let mut users = vec![owner];
        for id in members {
            if users.contains(&id) {
                return Err(io::Error::other("duplicate household member"));
            }
            users.push(id);
        }
        let origin = match (address, hostname, owner) {
            (Some(addr), None, 0) if addr.ip().is_loopback() && addr.port() >= 1024 => {
                format!("http://{addr}")
            }
            (None, Some(name), 1..) if dns(&name) => format!("https://{name}"),
            _ => return Err(io::Error::other("invalid service address or owner")),
        };
        Ok(Self {
            address,
            origin,
            users,
            allow_all_serve_users,
            last: Mutex::default(),
        })
    }

    fn account(&self, bytes: &[u8], address: IpAddr) -> Option<u64> {
        let Identity { node, user_profile } = serde_json::from_slice(bytes).ok()?;
        (user_profile.id != 0
            && (self.allow_all_serve_users || self.users.contains(&user_profile.id))
            && node.user == user_profile.id
            && !node.expired
            && node.tags.is_none_or(|t| t.is_empty())
            && tail(address)
            && node.addresses.contains(&format!(
                "{address}/{}",
                if address.is_ipv4() { 32 } else { 128 }
            )))
        .then_some(user_profile.id)
    }

    fn verified(&self, bytes: &[u8], address: IpAddr) -> Option<Viewer> {
        self.account(bytes, address).map(|user| {
            if self.users.first() == Some(&user) {
                Viewer::Owner
            } else {
                Viewer::Member
            }
        })
    }

    async fn whois(ip: IpAddr) -> Option<Vec<u8>> {
        if !tail(ip) {
            return None;
        }
        let mut command = Command::new("/usr/bin/tailscale");
        command
            .args(["whois", "--json", &ip.to_string()])
            .env_clear()
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        let result = timeout(Duration::from_secs(2), command.output())
            .await
            .ok()?
            .ok()?;
        if !result.status.success() {
            return None;
        }
        Some(result.stdout)
    }

    pub(super) async fn subscriber(&self, ip: IpAddr) -> Option<u64> {
        if self.laboratory() {
            return None;
        }
        self.account(&Self::whois(ip).await?, ip)
    }

    pub(super) fn laboratory(&self) -> bool {
        self.address.is_some()
    }

    pub(super) fn client(
        &self,
        peer: Peer,
        headers: &HeaderMap,
        method: &Method,
    ) -> Option<IpAddr> {
        let host = one(headers, "host")?;
        if headers.contains_key("origin") && one(headers, "origin")? != self.origin {
            return None;
        }
        if !matches!(*method, Method::GET | Method::HEAD)
            && (!headers.contains_key("origin") || one(headers, "x-argus")? != "1")
        {
            return None;
        }
        match (self.address, peer) {
            (Some(addr), Peer::Local(remote))
                if remote.ip().is_loopback() && host == addr.to_string() =>
            {
                Some(remote.ip())
            }
            (None, Peer::Proxy { privileged: true }) => {
                let public = one(headers, "x-forwarded-host")?;
                let name = public.strip_suffix(":443").unwrap_or(public);
                if host != "localhost"
                    || name != self.origin.strip_prefix("https://")?
                    || one(headers, "x-forwarded-proto")? != "https"
                    || headers.contains_key("tailscale-funnel-request")
                    || one(headers, "tailscale-user-login")?.trim().is_empty()
                {
                    return None;
                }
                let ip = one(headers, "x-forwarded-for")?.parse().ok()?;
                tail(ip).then_some(ip)
            }
            _ => None,
        }
    }

    pub(super) async fn viewer(
        &self,
        peer: Peer,
        headers: &HeaderMap,
        method: &Method,
        refresh: bool,
    ) -> Option<Viewer> {
        let ip = self.client(peer, headers, method)?;
        if self.laboratory() {
            return Some(Viewer::Owner);
        }
        let mut last = self.last.lock().await;
        last.retain(|(cached, when, _)| {
            when.elapsed() < Duration::from_secs(5) && !(refresh && *cached == ip)
        });
        if let Some((_, _, viewer)) = last.iter().find(|(cached, _, _)| *cached == ip) {
            return Some(*viewer);
        }
        let viewer = self.verified(&Self::whois(ip).await?, ip)?;
        if last.len() < 32 {
            last.push((ip, Instant::now(), viewer));
        }
        Some(viewer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn household_members_need_verified_direct_devices() -> Result<(), Box<dyn std::error::Error>> {
        let config = json!({"hostname":"argus.example.ts.net","owner":81,"members":[7,11]});
        let access = Access::configure(serde_json::from_value(config)?)?;
        let ip = "100.100.1.5".parse()?;
        for (user, expected) in [
            (81, Some(Viewer::Owner)),
            (7, Some(Viewer::Member)),
            (11, Some(Viewer::Member)),
            (32, None),
        ] {
            let bytes = serde_json::to_vec(
                &json!({"Node":{"Addresses":["100.100.1.5/32"],"User":user},"UserProfile":{"ID":user}}),
            )?;
            assert_eq!(access.verified(&bytes, ip), expected);
        }
        let crossed = serde_json::to_vec(
            &json!({"Node":{"Addresses":["100.100.1.5/32"],"User":7},"UserProfile":{"ID":11}}),
        )?;
        assert!(access.verified(&crossed, ip).is_none());
        for members in [vec![0], vec![81], vec![7, 7], (1..=17).collect()] {
            let config = json!({"hostname":"argus.example.ts.net","owner":81,"members":members});
            assert!(Access::configure(serde_json::from_value(config)?).is_err());
        }
        Ok(())
    }

    #[test]
    fn owner_only_on_direct_untagged_node() -> Result<(), Box<dyn std::error::Error>> {
        let access = Access::configure(serde_json::from_value(
            json!({"hostname":"argus.example.ts.net","owner":77}),
        )?)?;
        assert!(!access.allow_all_serve_users);
        let ip = "100.100.1.1".parse()?;
        let mut response =
            json!({"Node":{"Addresses":["100.100.1.1/32"],"User":77},"UserProfile":{"ID":77}});
        assert_eq!(
            access.verified(&serde_json::to_vec(&response)?, ip),
            Some(Viewer::Owner)
        );
        let other = Access::configure(serde_json::from_value(
            json!({"hostname":"argus.example.ts.net","owner":78}),
        )?)?;
        assert!(
            other
                .verified(&serde_json::to_vec(&response)?, ip)
                .is_none()
        );
        assert!(
            access
                .verified(&serde_json::to_vec(&response)?, "100.100.1.2".parse()?,)
                .is_none()
        );
        response["Node"]["Tags"] = json!(["tag:guest"]);
        assert!(
            access
                .verified(&serde_json::to_vec(&response)?, ip)
                .is_none()
        );
        response["Node"]["Tags"] = json!([]);
        response["Node"]["Expired"] = json!(true);
        assert!(
            access
                .verified(&serde_json::to_vec(&response)?, ip)
                .is_none()
        );
        assert!(access.verified(b"{}", ip).is_none());
        Ok(())
    }

    #[test]
    fn private_serve_can_admit_an_unlisted_person() -> Result<(), Box<dyn std::error::Error>> {
        let config =
            json!({"hostname":"argus.example.ts.net","owner":77,"allow_all_serve_users":true});
        let access = Access::configure(serde_json::from_value(config)?)?;
        let ip = "100.100.1.1".parse()?;
        let guest =
            json!({"Node":{"Addresses":["100.100.1.1/32"],"User":20},"UserProfile":{"ID":20}});
        assert_eq!(
            access.verified(&serde_json::to_vec(&guest)?, ip),
            Some(Viewer::Member)
        );
        assert!(
            access
                .verified(&serde_json::to_vec(&guest)?, "100.100.1.2".parse()?)
                .is_none()
        );
        for (field, value) in [
            ("Tags", json!(["tag:server"])),
            ("Expired", json!(true)),
            ("User", json!(7)),
            ("Addresses", json!(["100.100.1.1/24"])),
        ] {
            let mut invalid = guest.clone();
            invalid["Node"][field] = value;
            assert!(
                access
                    .verified(&serde_json::to_vec(&invalid)?, ip)
                    .is_none()
            );
        }
        let anonymous =
            json!({"Node":{"Addresses":["100.100.1.1/32"],"User":0},"UserProfile":{"ID":0}});
        assert!(
            access
                .verified(&serde_json::to_vec(&anonymous)?, ip)
                .is_none()
        );
        assert!(access.verified(b"{}", ip).is_none());
        Ok(())
    }

    #[test]
    fn serves_only_owner_devices_via_private_https() -> Result<(), Box<dyn std::error::Error>> {
        let gate = Access::configure(Config {
            hostname: Some("argus.example.ts.net".into()),
            address: None,
            owner: 77,
            members: vec![],
            allow_all_serve_users: false,
        })?;
        let trusted = Peer::Proxy { privileged: true };
        let mut h = HeaderMap::new();
        for (name, value) in [
            ("host", "localhost"),
            ("x-forwarded-host", "argus.example.ts.net"),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-for", "100.100.1.1"),
            ("tailscale-user-login", "owner@example.invalid"),
        ] {
            h.insert(name, value.parse()?);
        }
        let ip = "100.100.1.1".parse()?;
        assert_eq!(gate.client(trusted, &h, &Method::GET), Some(ip));
        assert!(
            gate.client(Peer::Proxy { privileged: false }, &h, &Method::GET)
                .is_none()
        );
        assert!(
            gate.client(Peer::Local("127.0.0.1:2456".parse()?), &h, &Method::GET)
                .is_none()
        );
        for name in h.keys() {
            let mut missing = h.clone();
            missing.remove(name);
            assert!(gate.client(trusted, &missing, &Method::GET).is_none());
        }
        for (name, value) in [
            ("tailscale-funnel-request", "?1"),
            ("x-forwarded-proto", "http"),
            ("x-forwarded-host", "other.example.ts.net"),
            ("x-forwarded-for", "127.0.0.1"),
            ("x-forwarded-for", "100.100.1.1, 100.100.2.2"),
            ("tailscale-user-login", ""),
        ] {
            let mut changed = h.clone();
            changed.insert(name, value.parse()?);
            assert!(gate.client(trusted, &changed, &Method::GET).is_none());
        }
        assert!(gate.client(trusted, &h, &Method::POST).is_none());
        h.insert("origin", "https://argus.example.ts.net".parse()?);
        assert!(gate.client(trusted, &h, &Method::POST).is_none());
        h.insert("x-argus", "1".parse()?);
        assert_eq!(gate.client(trusted, &h, &Method::POST), Some(ip));
        h.append("origin", "https://other.example.ts.net".parse()?);
        assert!(gate.client(trusted, &h, &Method::POST).is_none());
        h.remove("origin");
        h.insert("x-forwarded-for", "fd7a:115c:a1e0::7".parse()?);
        let ip6 = "fd7a:115c:a1e0::7".parse()?;
        assert_eq!(gate.client(trusted, &h, &Method::GET), Some(ip6));
        let response = json!({"Node":{"Addresses":["fd7a:115c:a1e0::7/128"],"User":77},"UserProfile":{"ID":77}});
        assert_eq!(
            gate.verified(&serde_json::to_vec(&response)?, ip6),
            Some(Viewer::Owner)
        );
        h.append("x-forwarded-for", "100.100.1.1".parse()?);
        assert!(gate.client(trusted, &h, &Method::GET).is_none());
        Ok(())
    }

    #[test]
    fn rejects_ambiguous_or_public_listeners() -> Result<(), Box<dyn std::error::Error>> {
        for config in [
            json!({"owner":0,"hostname":"argus.example.ts.net"}),
            json!({"owner":0,"address":"127.0.0.1:8800","allow_all_serve_users":true}),
            json!({"owner":77,"hostname":"argus.example.ts.net","members":[11],"allow_all_serve_users":true}),
            json!({"owner":77,"address":"127.0.0.1:8800"}),
            json!({"owner":0,"address":"0.0.0.0:8800"}),
            json!({"owner":77,"hostname":"argus.example.ts.net","address":"127.0.0.1:8800"}),
            json!({"owner":77,"hostname":"name.example.com"}),
            json!({"owner":77,"hostname":"argus/example.test.ts.net"}),
        ] {
            assert!(Access::configure(serde_json::from_value(config)?).is_err());
        }
        Ok(())
    }
}
