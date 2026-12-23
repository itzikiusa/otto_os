//! ActiveMQ (Classic and Artemis) over STOMP: every SEND asks for a receipt, and
//! only the receipt counts as delivered.

use async_trait::async_trait;
use otto_core::{Error, Result};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::dial::{Dialed, Endpoint, CONFIRM_TIMEOUT, CONNECT_TIMEOUT};
use crate::reason;
use crate::resolve::Outgoing;
use crate::stomp::{send_frame, Answer, Client};
use crate::types::{Delivery, Outcome};

pub struct ActiveSender {
    client: Option<Client>,
    artemis: bool,
    _dialed: Dialed,
}

/// Connect and sign in. Nothing has been sent when this fails.
pub async fn open(dialed: Dialed, endpoint: &Endpoint, host: &str) -> Result<ActiveSender> {
    match timeout(CONNECT_TIMEOUT, sign_in(&dialed, endpoint, host)).await {
        Ok(Ok(client)) => Ok(ActiveSender {
            client: Some(client),
            artemis: endpoint.fields.flavour.as_deref() == Some("artemis"),
            _dialed: dialed,
        }),
        Ok(Err(Error::Upstream(e))) => Err(Error::Upstream(dialed.explain(e).await)),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(Error::Upstream(
            dialed
                .explain(
                    "no answer in time: check that this is the broker's STOMP port and whether it \
                     expects TLS"
                        .into(),
                )
                .await,
        )),
    }
}

async fn sign_in(dialed: &Dialed, endpoint: &Endpoint, host: &str) -> Result<Client> {
    let broke = |e: std::io::Error| Error::Upstream(format!("can't connect: {e}"));
    let tcp = TcpStream::connect(dialed.addr).await.map_err(broke)?;
    tcp.set_nodelay(true).map_err(broke)?;
    let mut client = match &dialed.tls {
        Some((connector, name)) => {
            let name = rustls_pki_types::ServerName::try_from(name.clone())
                .map_err(|_| Error::Invalid(format!("'{name}' is not a name TLS can check")))?;
            Client::new(connector.connect(name, tcp).await.map_err(broke)?)
        }
        None => Client::new(tcp),
    };
    let f = &endpoint.fields;
    let vhost = if f.vhost.is_empty() { host } else { &f.vhost };
    client
        .connect(vhost, &f.username, &endpoint.password)
        .await?;
    Ok(client)
}

#[async_trait]
impl crate::Sender for ActiveSender {
    async fn deliver(&mut self, m: &Outgoing) -> Delivery {
        let Some(client) = self.client.as_mut() else {
            return Delivery::with(Outcome::NotSent, "the connection to the broker is gone");
        };
        let receipt = format!("otto-{}", m.index);
        let now = chrono::Utc::now().timestamp_millis();
        let frame = match send_frame(m, self.artemis, &receipt, now) {
            Ok(frame) => frame,
            Err(e) => return Delivery::with(Outcome::NotSent, reason(&e)),
        };
        let answer = timeout(CONFIRM_TIMEOUT, client.send(&frame, &receipt)).await;
        if !matches!(answer, Ok(Answer::Receipt)) {
            // An ERROR ends the session, and a late receipt must not be taken
            // for the next message's.
            self.client = None;
        }
        match answer {
            Ok(Answer::Receipt) => Delivery {
                receipt: Some(receipt),
                ..Delivery::new(Outcome::Confirmed)
            },
            Ok(Answer::Refused(why)) => {
                Delivery::with(Outcome::Rejected, format!("ActiveMQ refused it: {why}"))
            }
            Ok(Answer::Lost(why)) => Delivery::with(
                Outcome::Unknown,
                format!("{why}: the message may or may not have arrived. Look at the queue before sending it again"),
            ),
            Err(_) => Delivery::with(
                Outcome::Unknown,
                "ActiveMQ sent no receipt in time: the message may or may not have arrived. Look \
                 at the queue before sending it again",
            ),
        }
    }

    async fn close(self: Box<Self>) {
        if let Some(client) = self.client {
            client.disconnect().await;
        }
    }
}
