use std::{
    io,
    net::{SocketAddr, TcpStream},
    os::windows::io::AsRawSocket,
    time::{Duration, Instant},
};

use socket2::{Domain, Protocol, Socket, Type};
use ureq::{
    config::Config,
    unversioned::{
        resolver::DefaultResolver,
        transport::{ConnectionDetails, Connector, RustlsConnector},
    },
    Agent, Error, Timeout,
};
use windows_sys::Win32::{
    NetworkManagement::IpHelper::ConvertInterfaceIndexToLuid,
    Networking::WinSock::{
        setsockopt, WSAGetLastError, IPPROTO_IP, IPPROTO_IPV6, IPV6_UNICAST_IF, IP_UNICAST_IF,
        SOCKET, SOCKET_ERROR,
    },
};

use super::transport::DirectTcp;

pub(super) fn interface(raw: &str) -> Option<u32> {
    let index = raw.trim().parse::<u32>().ok()?;
    if !(1..(1 << 24)).contains(&index) {
        return None;
    }
    let mut luid = std::mem::MaybeUninit::uninit();
    let result = unsafe { ConvertInterfaceIndexToLuid(index, luid.as_mut_ptr()) };
    (result == 0).then_some(index)
}

pub(super) fn agent(config: Config, index: u32) -> Agent {
    let connector = Direct(index).chain(RustlsConnector::default());
    Agent::with_parts(config, connector, DefaultResolver::default())
}

// Сохраняем первый адрес системы и даем обеим версиям IP шанс до истечения таймаута.
fn addresses(addrs: &[SocketAddr]) -> impl Iterator<Item = SocketAddr> + '_ {
    let mut v4 = addrs.iter().copied().filter(SocketAddr::is_ipv4);
    let mut v6 = addrs.iter().copied().filter(SocketAddr::is_ipv6);
    let mut prefer_v4 = addrs.first().is_some_and(SocketAddr::is_ipv4);
    std::iter::from_fn(move || {
        let next = if prefer_v4 {
            v4.next().or_else(|| v6.next())
        } else {
            v6.next().or_else(|| v4.next())
        };
        prefer_v4 = !prefer_v4;
        next
    })
}

#[derive(Debug)]
struct Direct(u32);

impl Connector for Direct {
    type Out = DirectTcp;

    fn connect(
        &self,
        details: &ConnectionDetails,
        _: Option<()>,
    ) -> Result<Option<Self::Out>, Error> {
        let start = Instant::now();
        let budget = details.timeout.after;
        let mut last = Error::HostNotFound;
        for (i, addr) in addresses(&details.addrs).enumerate() {
            let remaining = budget.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Err(Error::Timeout(details.timeout.reason));
            }
            // Оставляем время для других адресов, например IPv4 при недоступном IPv6.
            let timeout = (!budget.is_not_happening()).then(|| {
                if i + 1 == details.addrs.len() {
                    remaining
                } else {
                    (remaining / 2)
                        .max(Duration::from_millis(10))
                        .min(remaining)
                }
            });
            match connect_one(addr, self.0, timeout) {
                Ok(stream) => {
                    if details.config.no_delay() {
                        stream.set_nodelay(true)?;
                    }
                    return DirectTcp::new(stream, details).map(Some);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    if start.elapsed() >= *budget {
                        return Err(Error::Timeout(details.timeout.reason));
                    }
                    last = Error::Timeout(Timeout::Connect);
                }
                Err(e) => last = e.into(),
            }
        }
        Err(last)
    }
}

fn needs_selection(ip: std::net::IpAddr) -> bool {
    !ip.to_canonical().is_loopback()
}

fn connect_one(addr: SocketAddr, index: u32, timeout: Option<Duration>) -> io::Result<TcpStream> {
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    if needs_selection(addr.ip()) {
        select_interface(&socket, addr.is_ipv4(), index)?;
    }
    match timeout {
        Some(limit) => socket.connect_timeout(&addr.into(), limit)?,
        None => socket.connect(&addr.into())?,
    }
    Ok(socket.into())
}

fn select_interface(socket: &Socket, ipv4: bool, index: u32) -> io::Result<()> {
    // Winsock принимает индекс IPv4 в сетевом порядке байтов, IPv6 в порядке хоста.
    let (level, option, bytes) = if ipv4 {
        (IPPROTO_IP, IP_UNICAST_IF, index.to_be_bytes())
    } else {
        (IPPROTO_IPV6, IPV6_UNICAST_IF, index.to_ne_bytes())
    };
    let status = unsafe {
        setsockopt(
            socket.as_raw_socket() as SOCKET,
            level,
            option,
            bytes.as_ptr(),
            bytes.len() as i32,
        )
    };
    if status == SOCKET_ERROR {
        Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Networking::WinSock::getsockopt;

    fn read_unicast_if(socket: &Socket, ipv4: bool) -> io::Result<[u8; 4]> {
        let (level, optname) = if ipv4 {
            (IPPROTO_IP, IP_UNICAST_IF)
        } else {
            (IPPROTO_IPV6, IPV6_UNICAST_IF)
        };
        let mut buf = [0u8; 4];
        let mut len = buf.len() as i32;

        let rc = unsafe {
            getsockopt(
                socket.as_raw_socket() as SOCKET,
                level,
                optname,
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        if rc == SOCKET_ERROR {
            return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
        }

        assert_eq!(len, 4);
        Ok(buf)
    }

    #[test]
    fn selects_loopback_interface_byte_order_without_sending() {
        let index = interface("1").unwrap();

        let v4 = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).unwrap();
        select_interface(&v4, true, index).unwrap();
        let raw_v4 = read_unicast_if(&v4, true).unwrap();
        // getsockopt возвращает индекс в порядке хоста и для IPv4.
        assert_eq!(raw_v4, index.to_ne_bytes());

        let v6 = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP)).unwrap();
        select_interface(&v6, false, index).unwrap();
        let raw_v6 = read_unicast_if(&v6, false).unwrap();
        assert_eq!(raw_v6, index.to_ne_bytes());
    }

    #[test]
    fn address_order_keeps_initial_preference_and_reaches_both_families_early() {
        let [a, b, c, x, y] = [
            "[2001:db8::1]:80",
            "[2001:db8::2]:80",
            "[2001:db8::3]:80",
            "192.0.2.1:80",
            "192.0.2.2:80",
        ]
        .map(|s| s.parse().unwrap());
        assert!(addresses(&[a, b, c, x, y]).eq([a, x, b, y, c]));
        assert!(addresses(&[x, y, a, b, c]).eq([x, a, y, b, c]));
        assert!(addresses(&[a, b, c]).eq([a, b, c]));
        assert!(addresses(&[x, y]).eq([x, y]));
        assert!(addresses(&[]).next().is_none());
    }

    #[test]
    fn loopback_is_exempt_even_with_mapped_address() {
        for host in ["127.0.0.2", "::1", "::ffff:127.0.0.1"] {
            assert!(!needs_selection(host.parse().unwrap()));
        }
        for host in ["192.0.2.1", "2001:db8::1", "::ffff:192.0.2.1"] {
            assert!(needs_selection(host.parse().unwrap()));
        }
    }
}
