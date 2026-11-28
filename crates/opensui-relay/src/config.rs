use std::net::SocketAddr;

use clap::Parser;

use crate::server::RelayServerConfig;

#[derive(Clone, Debug, Parser)]
#[command(
    name = "opensui-relay",
    about = "Zero-knowledge self-hostable OpenSUI Connect relay"
)]
pub struct RelayCli {
    /// WebSocket/HTTP listen address.
    #[arg(long, env = "OPENSUI_RELAY_LISTEN", default_value = "127.0.0.1:9444")]
    pub listen_addr: SocketAddr,

    /// Relay epoch used for rotating opaque mailbox derivation.
    #[arg(
        long,
        env = "OPENSUI_RELAY_EPOCH",
        default_value = "opensui-relay-epoch-v1"
    )]
    pub relay_epoch: String,
}

impl From<RelayCli> for RelayServerConfig {
    fn from(value: RelayCli) -> Self {
        Self {
            listen_addr: value.listen_addr,
            relay_epoch: value.relay_epoch,
        }
    }
}
