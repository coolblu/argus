use std::{net::SocketAddr, sync::Arc};
use tokio::net::{TcpStream, lookup_host};
use tokio_rustls::{
    TlsConnector,
    client::TlsStream,
    rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs, pki_types::ServerName},
};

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

pub(super) async fn tls(host: &'static str) -> Option<Channel> {
    let address = lookup_host((host, 443))
        .await
        .ok()?
        .find(|addr| endpoint(*addr))?;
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
