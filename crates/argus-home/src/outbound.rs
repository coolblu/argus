use std::{net::SocketAddr, sync::Arc};
use tokio::net::{TcpStream, lookup_host};
use tokio_rustls::{
    TlsConnector,
    client::TlsStream,
    rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs, pki_types::ServerName},
};

pub(super) const USER_AGENT: &str = concat!("Argus-Home/", env!("CARGO_PKG_VERSION"), " (Linux)");

pub(super) fn endpoint(address: SocketAddr) -> bool {
    let SocketAddr::V4(addr) = address else {
        return false;
    };
    let ip = addr.ip();
    (addr.port() == 443 || addr.port() >= 1024)
        && !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_documentation()
        && !matches!(
            ip.octets(),
            [0 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [192, 0, 0, _]
                | [192, 88, 99, _]
                | [198, 18 | 19, ..]
        )
}

pub(super) type Channel = TlsStream<TcpStream>;

fn pick(addresses: impl Iterator<Item = SocketAddr>, choice: usize) -> Option<SocketAddr> {
    let usable = addresses.filter(|a| endpoint(*a)).collect::<Vec<_>>();
    usable.get(choice % usable.len().max(1)).copied()
}

pub(super) async fn tls(host: &'static str, choice: usize) -> Option<Channel> {
    let address = pick(lookup_host((host, 443)).await.ok()?, choice)?;
    let socket = TcpStream::connect(address).await.ok()?;
    let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .ok()?
        .with_root_certificates(RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ))
        .with_no_client_auth();
    let server = ServerName::try_from(host).ok()?;
    TlsConnector::from(Arc::new(config))
        .connect(server, socket)
        .await
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_choice_uses_another_public_address_when_there_is_one() {
        let at = |last: u8| SocketAddr::from(([1, 1, 1, last], 443));
        let private = SocketAddr::from(([10, 0, 0, 1], 443));
        let several = [private, at(1), at(2)];
        assert_eq!(pick(several.into_iter(), 0), Some(at(1)));
        assert_eq!(pick(several.into_iter(), 1), Some(at(2)));
        assert_eq!(pick([private, at(1)].into_iter(), 1), Some(at(1)));
        assert_eq!(pick([private].into_iter(), 1), None);
    }
}
