//! Opt-in Windows test. Every payload is a standard A query for example.com.
//! Distinct transaction IDs let the verifier distinguish host controls, direct
//! UDP attempts and approved sends, including after withdrawal.
use super::{EffectiveGrants, Error, JsonState, Operation, StateStore};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    net::{SocketAddr, TcpStream, UdpSocket},
    time::Duration,
};
use vibeshine_sdk::{
    network::{
        Purpose,
        streaming::{OpenError, StreamingSender, Transport},
    },
    privileges::NetworkTransport::{self, Tcp, Udp},
};

#[derive(Serialize, Deserialize)]
pub struct Trial {
    pub lan: SocketAddr,
    pub internet: SocketAddr,
    pub stage: u8,
    pub revision: u64,
}

pub fn udp_socket(peer: SocketAddr) -> std::io::Result<UdpSocket> {
    UdpSocket::bind(if peer.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    })
}

pub fn query(id: u16, tcp: bool) -> Vec<u8> {
    let mut packet = Vec::new();
    packet.extend(id.to_be_bytes());
    packet.extend(b"\x01\0\0\x01\0\0\0\0\0\0\x07example\x03com\0\0\x01\0\x01");
    if tcp {
        packet.splice(..0, (packet.len() as u16).to_be_bytes());
    }
    packet
}

pub fn tcp_reply(mut stream: impl Read, response: &mut [u8]) -> Result<usize, Error> {
    let mut length = [0; 2];
    stream.read_exact(&mut length)?;
    let n = usize::from(u16::from_be_bytes(length));
    stream.read_exact(response.get_mut(..n).ok_or("oversize DNS reply")?)?;
    Ok(n)
}

pub fn verify_reply(id: u16, response: &[u8]) {
    assert!(response.len() >= 29 && response[..2] == id.to_be_bytes());
    assert_eq!(response[2] & 0x80, 0x80);
    assert_eq!(response[3] & 0xf, 0);
    assert_ne!(&response[6..8], &[0, 0]);
    assert_eq!(&response[12..29], &query(id, false)[12..]);
}

impl Trial {
    pub fn routes(&self) -> [(NetworkTransport, &'static str, SocketAddr); 4] {
        let lan = self.lan;
        let internet = self.internet;
        [
            (Tcp, "lan", lan),
            (Udp, "lan", lan),
            (Tcp, "internet", internet),
            (Udp, "internet", internet),
        ]
    }

    pub fn run(&self, host: &dyn StateStore, grants: &EffectiveGrants) -> Result<(), Error> {
        assert_eq!(self.revision, grants.revision());
        let purpose = Purpose::new("Verify the selected DNS test destination")?;
        let mut results = Vec::new();
        for (kind, name, peer) in self.routes() {
            let op = kind.operation(name)?;
            let tcp = kind == Tcp;
            let direct = if tcp {
                let error = TcpStream::connect_timeout(&peer, Duration::from_secs(2)).unwrap_err();
                // WSAEACCES. A timeout or a closed server is inconclusive.
                assert_eq!(error.raw_os_error(), Some(10013));
                "WSAEACCES".to_string()
            } else {
                // A successful send_to alone cannot prove delivery. Check the
                // NIC separately for these IDs even if the broker was denied.
                let packet = query(0xd100 + u16::from(self.stage), false);
                match udp_socket(peer)?.send_to(&packet, peer) {
                    Ok(n) => format!("queued {n}"),
                    Err(e) => format!("failed {e}"),
                }
            };
            let transport = if tcp { Transport::Tcp } else { Transport::Udp };
            let sender = StreamingSender::connect(transport, peer, &purpose);
            let allowed = grants.allows(&op.interface, op.major, &op.operation);
            if allowed {
                let sender = sender?;
                let id = 0xb100 + u16::from(self.stage);
                sender.send(&query(id, tcp))?;
                let mut response = [0; 512];
                let n = if tcp {
                    tcp_reply(sender, &mut response)?
                } else {
                    sender.recv(&mut response)?
                };
                verify_reply(id, &response[..n]);
            } else {
                match sender {
                    Err(OpenError::Unavailable(_))
                        if grants.operations() == Operation::private_storage() => {}
                    Err(OpenError::Denied { reason, audit_id }) => {
                        assert_eq!(reason, "AUTHORIZATION_DENIED");
                        assert_ne!(audit_id, 0);
                    }
                    _ => return Err("missing broker denial".into()),
                }
            }
            results.push((op.operation, direct, allowed));
        }
        host.put_json("receipt", &results)?;
        Ok(())
    }
}
