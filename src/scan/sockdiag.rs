//! Dump all AF_UNIX sockets with their bound name and peer inode, via `NETLINK_SOCK_DIAG`.
//!
//! This is what `ss -xp` uses internally. It needs no privileges.

use std::io;

use netlink_packet_core::{
    NLM_F_DUMP, NLM_F_REQUEST, NetlinkHeader, NetlinkMessage, NetlinkPayload,
};
use netlink_packet_sock_diag::{
    SockDiagMessage,
    unix::{
        ShowFlags, StateFlags, UnixRequest,
        nlas::{Nla, UnixDiagName},
    },
};
use netlink_sys::{Socket, SocketAddr, protocols::NETLINK_SOCK_DIAG};

/// One Unix socket as reported by the kernel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnixSock {
    pub inode: u64,
    /// Bound name. Abstract names are prefixed with `@`, like `ss` does.
    pub name: Option<String>,
    /// Inode of the connected peer socket.
    pub peer: Option<u64>,
}

/// Dump every listening and connected Unix socket in this network namespace.
pub fn dump() -> io::Result<Vec<UnixSock>> {
    let mut socket = Socket::new(NETLINK_SOCK_DIAG)?;
    socket.bind_auto()?;
    socket.connect(&SocketAddr::new(0, 0))?;

    let mut header = NetlinkHeader::default();
    header.flags = NLM_F_REQUEST | NLM_F_DUMP;
    let mut packet = NetlinkMessage::new(
        header,
        SockDiagMessage::UnixRequest(UnixRequest {
            state_flags: StateFlags::ESTABLISHED | StateFlags::LISTEN,
            inode: 0,
            show_flags: ShowFlags::NAME | ShowFlags::PEER,
            cookie: [0xff; 8],
        })
        .into(),
    );
    packet.finalize();
    let mut buf = vec![0; packet.buffer_len()];
    packet.serialize(&mut buf);
    socket.send(&buf, 0)?;

    let mut socks = Vec::with_capacity(2048);
    loop {
        let (datagram, _) = socket.recv_from_full()?;
        if datagram.is_empty() {
            break;
        }
        if parse_datagram(&datagram, &mut socks)? {
            break;
        }
    }
    Ok(socks)
}

/// Parse one netlink datagram (which may hold several messages) and append the sockets found.
/// Returns `Ok(true)` once the end-of-dump message has been seen.
///
/// A message that fails to decode is skipped rather than failing the whole scan.
pub fn parse_datagram(datagram: &[u8], out: &mut Vec<UnixSock>) -> io::Result<bool> {
    let mut offset = 0;
    while offset + 4 <= datagram.len() {
        let len = u32::from_ne_bytes(datagram[offset..offset + 4].try_into().unwrap()) as usize;
        if len < 16 || offset + len > datagram.len() {
            break;
        }
        let bytes = &datagram[offset..offset + len];
        offset += (len + 3) & !3;

        let Ok(msg) = NetlinkMessage::<SockDiagMessage>::deserialize(bytes) else {
            continue;
        };
        match msg.payload {
            NetlinkPayload::Done(_) => return Ok(true),
            NetlinkPayload::Error(e) => {
                return Err(match e.code {
                    Some(code) => io::Error::from_raw_os_error(-code.get()),
                    None => io::Error::other("netlink error without code"),
                });
            }
            NetlinkPayload::InnerMessage(SockDiagMessage::UnixResponse(resp)) => {
                let mut sock = UnixSock {
                    inode: u64::from(resp.header.inode),
                    name: None,
                    peer: None,
                };
                for nla in &resp.nlas {
                    match nla {
                        Nla::Name(name) => sock.name = Some(name_to_string(name)),
                        Nla::Peer(peer) => sock.peer = Some(u64::from(*peer)),
                        _ => {}
                    }
                }
                out.push(sock);
            }
            _ => {}
        }
    }
    Ok(false)
}

fn name_to_string(name: &UnixDiagName) -> String {
    match name {
        UnixDiagName::Pathname(p) => p.to_string_lossy().into_owned(),
        UnixDiagName::Abstract(bytes) => {
            let trimmed = bytes.split(|&b| b == 0).next().unwrap_or(bytes);
            format!("@{}", String::from_utf8_lossy(trimmed))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use netlink_packet_core::DoneMessage;
    use netlink_packet_sock_diag::unix::{UnixResponse, UnixResponseHeader};
    use std::ffi::OsString;

    fn response(inode: u32, nlas: Vec<Nla>) -> Vec<u8> {
        let mut msg = NetlinkMessage::new(
            NetlinkHeader::default(),
            SockDiagMessage::UnixResponse(Box::new(UnixResponse {
                header: UnixResponseHeader {
                    kind: 1,
                    state: 1,
                    inode,
                    cookie: [0; 8],
                },
                nlas: nlas.into(),
            }))
            .into(),
        );
        msg.finalize();
        let mut buf = vec![0; msg.buffer_len()];
        msg.serialize(&mut buf);
        buf
    }

    fn done() -> Vec<u8> {
        let mut msg = NetlinkMessage::<SockDiagMessage>::new(
            NetlinkHeader::default(),
            NetlinkPayload::Done(DoneMessage::default()),
        );
        msg.finalize();
        let mut buf = vec![0; msg.buffer_len()];
        msg.serialize(&mut buf);
        buf
    }

    #[test]
    fn parses_named_abstract_and_unnamed() {
        let mut datagram = response(
            100,
            vec![
                Nla::Name(UnixDiagName::Pathname(OsString::from(
                    "/run/user/1000/wayland-0",
                ))),
                Nla::Peer(200),
            ],
        );
        datagram.extend(response(
            101,
            vec![
                Nla::Name(UnixDiagName::Abstract(b"/tmp/.X11-unix/X0".to_vec())),
                Nla::Peer(201),
            ],
        ));
        datagram.extend(response(200, vec![Nla::Peer(100)]));
        datagram.extend(response(300, vec![]));

        let mut out = Vec::new();
        assert!(!parse_datagram(&datagram, &mut out).unwrap());
        assert_eq!(
            out,
            vec![
                UnixSock {
                    inode: 100,
                    name: Some("/run/user/1000/wayland-0".into()),
                    peer: Some(200)
                },
                UnixSock {
                    inode: 101,
                    name: Some("@/tmp/.X11-unix/X0".into()),
                    peer: Some(201)
                },
                UnixSock {
                    inode: 200,
                    name: None,
                    peer: Some(100)
                },
                UnixSock {
                    inode: 300,
                    name: None,
                    peer: None
                },
            ]
        );
    }

    #[test]
    fn stops_at_done() {
        let mut datagram = response(1, vec![]);
        datagram.extend(done());
        datagram.extend(response(2, vec![]));
        let mut out = Vec::new();
        assert!(parse_datagram(&datagram, &mut out).unwrap());
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn ignores_truncated_tail() {
        let mut datagram = response(1, vec![]);
        datagram.extend_from_slice(&[0xff, 0, 0, 0, 1, 2]);
        let mut out = Vec::new();
        assert!(!parse_datagram(&datagram, &mut out).unwrap());
        assert_eq!(out.len(), 1);
    }

    /// Talks to the real kernel; cheap and unprivileged, so it runs by default.
    #[test]
    fn live_dump_finds_own_socketpair() {
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        use std::os::fd::AsRawFd;
        let link = std::fs::read_link(format!("/proc/self/fd/{}", a.as_raw_fd())).unwrap();
        let inode = crate::scan::procs::parse_socket_link(&link.to_string_lossy()).unwrap();
        let socks = dump().unwrap();
        let mine = socks.iter().find(|s| s.inode == inode).expect("own socket");
        assert!(mine.peer.is_some());
    }
}
