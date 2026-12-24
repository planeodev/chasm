//! The real network of the computer Chasm runs on.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::Notify;

use crate::network::{Interface, Source};

/// This computer's network. Only macOS is supported.
pub struct System;

#[cfg(target_os = "macos")]
impl Source for System {
    fn host_name(&self) -> String {
        macos::host_name()
    }

    fn look(&self) -> io::Result<Vec<Interface>> {
        macos::look()
    }

    fn watch(&self, changed: Arc<Notify>) -> Pin<Box<dyn Future<Output = String> + Send>> {
        Box::pin(async move {
            match macos::watch(&changed).await {
                Ok(never) => match never {},
                Err(e) => format!("can't follow network changes: {e}"),
            }
        })
    }
}

#[cfg(not(target_os = "macos"))]
impl Source for System {
    fn supported(&self) -> bool {
        false
    }

    fn host_name(&self) -> String {
        String::new()
    }

    fn look(&self) -> io::Result<Vec<Interface>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn watch(&self, _: Arc<Notify>) -> Pin<Box<dyn Future<Output = String> + Send>> {
        Box::pin(async { "not supported".into() })
    }
}

/// Reads what the system's tools print, on any system, so that every check
/// covers it.
#[cfg(any(target_os = "macos", test))]
mod output {
    use std::net::Ipv4Addr;

    /// The IDs and apps of connected VPNs, from `scutil --nc list`.
    pub fn connected_vpns(list: &str) -> Vec<(&str, &str)> {
        let connected = list.lines().filter(|l| l.contains("(Connected)"));
        connected
            .filter_map(|line| {
                let id = line
                    .split_whitespace()
                    .find(|w| w.len() == 36 && w.contains('-'))?;
                let app = line.split("VPN (").nth(1)?.split(')').next()?;
                Some((id, app))
            })
            .collect()
    }

    /// From `scutil --nc status`.
    pub fn vpn_interface(status: &str) -> Option<&str> {
        let mut lines = status.lines();
        lines.find_map(|l| l.trim().strip_prefix("InterfaceName : "))
    }

    /// From `route -n get`. A link without a router names none.
    pub fn gateway(route: &str) -> Option<Ipv4Addr> {
        let mut lines = route.lines();
        lines.find_map(|l| l.trim().strip_prefix("gateway: ")?.parse().ok())
    }

    /// The hardware address from `arp -n`, whose digits have no leading
    /// zeros. None while it is being looked up.
    pub fn router(arp: &str) -> Option<String> {
        let found = arp.split(" at ").nth(1)?.split_whitespace().next()?;
        let bytes = found
            .split(':')
            .map(|b| u8::from_str_radix(b, 16).ok())
            .collect::<Option<Vec<_>>>()?;
        let hex: Vec<_> = bytes.iter().map(|b| format!("{b:02x}")).collect();
        (hex.len() == 6).then(|| hex.join(":"))
    }

    pub fn subnet(ip: Ipv4Addr, mask: Ipv4Addr) -> String {
        format!("{}/{}", ip & mask, mask.to_bits().leading_ones())
    }

    /// Never offered: this computer only, one link only, or a range that
    /// network tools use for themselves.
    pub fn reachable(ip: Ipv4Addr) -> bool {
        let [a, b, ..] = ip.octets();
        !ip.is_loopback()
            && !ip.is_link_local()
            && !ip.is_unspecified()
            && !(a == 198 && matches!(b, 18 | 19))
    }

    /// Whether a message of the routing socket, as in route(4), can mean
    /// that an address or a router changed. Looking at the network makes
    /// messages of its own, which must not count.
    pub fn is_change(message: &[u8]) -> bool {
        // From <net/route.h>.
        const ADD: u8 = 1;
        const DELETE: u8 = 2;
        const CHANGE: u8 = 3;
        const NEW_ADDRESS: u8 = 0xc;
        const DELETE_ADDRESS: u8 = 0xd;
        const GATEWAY: i32 = 0x2;
        const HOST: i32 = 0x4;
        match message.get(3) {
            Some(&(NEW_ADDRESS | DELETE_ADDRESS)) => true,
            Some(&(ADD | DELETE | CHANGE)) => message
                .get(8..12)
                .and_then(|f| f.try_into().ok())
                .is_some_and(|f| i32::from_ne_bytes(f) & (GATEWAY | HOST) == GATEWAY),
            _ => false,
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::collections::HashMap;
    use std::convert::Infallible;
    use std::io::{self, Read};
    use std::net::{Ipv4Addr, UdpSocket};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    use chasm_core::spawn;
    use tokio::io::unix::AsyncFd;
    use tokio::sync::Notify;

    use super::output;
    use crate::network::{Interface, Kind, Network};

    /// These answer in milliseconds. One that hangs is killed.
    const LIMIT: Duration = Duration::from_secs(5);

    /// What a command printed, whatever its exit code: the tools fail when
    /// there is nothing to show.
    fn run(program: &str, args: &[&str]) -> io::Result<String> {
        let mut child = spawn::spawn(
            Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
        )?;
        let mut stdout = child.stdout.take().expect("piped");
        let deadline = Instant::now() + LIMIT;
        thread::scope(|s| {
            let reading = s.spawn(move || {
                let mut text = Vec::new();
                stdout.read_to_end(&mut text).map(|_| text)
            });
            let ended = loop {
                match child.try_wait() {
                    Ok(Some(_)) => break Ok(()),
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(3));
                    }
                    Ok(None) => break Err(io::Error::other(format!("{program} hangs"))),
                    Err(e) => break Err(e),
                }
            };
            if ended.is_err() {
                let _ = child.kill();
                let _ = child.wait();
            }
            let text = reading.join().expect("reading doesn't panic");
            ended.and(text)
        })
        .map(|text| String::from_utf8_lossy(&text).into_owned())
    }

    pub fn host_name() -> String {
        run("/usr/sbin/scutil", &["--get", "ComputerName"]).unwrap_or_default()
    }

    /// VPN apps by the interface each uses. macOS names all tunnels alike.
    fn tunnels() -> io::Result<HashMap<String, String>> {
        let list = run("/usr/sbin/scutil", &["--nc", "list"])?;
        let mut apps = HashMap::new();
        for (id, app) in output::connected_vpns(&list) {
            let status = run("/usr/sbin/scutil", &["--nc", "status", id])?;
            if let Some(name) = output::vpn_interface(&status) {
                apps.insert(name.to_owned(), app.to_owned());
            }
        }
        Ok(apps)
    }

    fn network(name: &str, ip: Ipv4Addr, mask: Ipv4Addr) -> io::Result<Option<Network>> {
        let args = ["-n", "get", "-ifscope", name, "default"];
        let Some(gateway) = output::gateway(&run("/sbin/route", &args)?) else {
            return Ok(None);
        };
        let arp = || run("/usr/sbin/arp", &["-n", "-i", name, &gateway.to_string()]);
        let mut router = output::router(&arp()?);
        if router.is_none() {
            // Any packet makes the system look the router up.
            if let Ok(s) = spawn::between(|| UdpSocket::bind((ip, 0))) {
                let _ = s.send_to(&[0], (gateway, 9));
            }
            thread::sleep(Duration::from_millis(100));
            router = output::router(&arp()?);
        }
        Ok(router.map(|router| Network {
            router,
            subnet: output::subnet(ip, mask),
        }))
    }

    pub fn look() -> io::Result<Vec<Interface>> {
        let mut found = Vec::new();
        let mut apps = None;
        for i in if_addrs::get_if_addrs()? {
            let if_addrs::IfAddr::V4(v4) = i.addr else {
                continue;
            };
            if !output::reachable(v4.ip) {
                continue;
            }
            let is = |prefixes: &[&str]| prefixes.iter().any(|p| i.name.starts_with(p));
            let kind = if is(&["utun", "ipsec", "ppp", "tun", "tap", "wg"]) {
                let apps = match &mut apps {
                    Some(apps) => apps,
                    None => apps.insert(tunnels()?),
                };
                Kind::Tunnel(apps.get(&i.name).cloned())
            } else if is(&["en"]) {
                Kind::Lan(network(&i.name, v4.ip, v4.netmask)?)
            } else {
                Kind::Virtual
            };
            found.push(Interface {
                name: i.name,
                ip: v4.ip,
                kind,
            });
        }
        Ok(found)
    }

    fn routing_socket() -> io::Result<OwnedFd> {
        let check = |result: i32| match result {
            -1 => Err(io::Error::last_os_error()),
            n => Ok(n),
        };
        spawn::between(|| {
            // SAFETY: socket takes no pointers, and the descriptor it
            // returns is owned by nothing else. fcntl only sets its flags.
            unsafe {
                let raw = check(libc::socket(libc::PF_ROUTE, libc::SOCK_RAW, 0))?;
                let fd = OwnedFd::from_raw_fd(raw);
                check(libc::fcntl(raw, libc::F_SETFD, libc::FD_CLOEXEC))?;
                check(libc::fcntl(raw, libc::F_SETFL, libc::O_NONBLOCK))?;
                Ok(fd)
            }
        })
    }

    fn read(fd: &OwnedFd, buffer: &mut [u8]) -> io::Result<usize> {
        // SAFETY: the pointer and length are those of a live buffer.
        let n = unsafe { libc::read(fd.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
        usize::try_from(n).map_err(|_| io::Error::last_os_error())
    }

    /// Follows the kernel's announcements of addresses and routes.
    pub async fn watch(changed: &Notify) -> io::Result<Infallible> {
        // SAFETY: an OwnedFd always gives the same descriptor, and keeps it
        // open for as long as the AsyncFd owns it.
        let socket = unsafe { AsyncFd::register(routing_socket()?)? };
        let mut buffer = [0; 2048];
        loop {
            let read = socket
                .async_io(tokio::io::Interest::READABLE, |fd| read(fd, &mut buffer))
                .await;
            match read {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                // Each read is one message.
                Ok(n) if output::is_change(&buffer[..n]) => changed.notify_one(),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                // Some messages were lost.
                Err(e) if e.raw_os_error() == Some(libc::ENOBUFS) => changed.notify_one(),
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::output::*;

    #[test]
    fn vpns_are_known_by_their_app() {
        let list = r#"Available network connection services in the current set (*=enabled):
* (Disconnected)   83474367-4E7E-4EFD-840B-AEAE05A828ED VPN (com.wireguard.macos) "away"     [VPN:com.wireguard.macos]
* (Disconnected)   E5718770-C16F-4160-B944-5E62D32F5A72 PPP --> Modem "Modem"               [PPP:Modem]
* (Connected)      0F249CFD-C09A-4B4D-90E1-CFA8BF1BF963 VPN (com.twingate.macos) "Twingate" [VPN:com.twingate.macos]
* (Connected)      4050A618-D882-434E-BF3D-F67CAFE58676 VPN (com.wireguard.macos) "Home"    [VPN:com.wireguard.macos]
"#;
        assert_eq!(
            connected_vpns(list),
            [
                ("0F249CFD-C09A-4B4D-90E1-CFA8BF1BF963", "com.twingate.macos"),
                (
                    "4050A618-D882-434E-BF3D-F67CAFE58676",
                    "com.wireguard.macos"
                ),
            ]
        );
        let status = "Connected\nExtended Status <dictionary> {\n  IPv4 : <dictionary> {\n    \
                      InterfaceName : utun4\n    Router : 10.0.0.2\n";
        assert_eq!(vpn_interface(status), Some("utun4"));
        assert_eq!(vpn_interface("Connecting\n"), None);
    }

    #[test]
    fn a_router_is_known_by_its_hardware_address() {
        let route = "   route to: default\n    gateway: 192.168.1.1\n  interface: en0\n";
        assert_eq!(gateway(route), Some(Ipv4Addr::new(192, 168, 1, 1)));
        assert_eq!(
            gateway("   route to: default\n  interface: bridge100\n"),
            None
        );
        assert_eq!(gateway("    gateway: link#12\n"), None);
        assert_eq!(
            router("? (192.168.1.1) at 2c:fd:a1:d:d3:0 on en0 ifscope [ethernet]\n").as_deref(),
            Some("2c:fd:a1:0d:d3:00")
        );
        assert_eq!(
            router("? (192.168.1.1) at (incomplete) on en0 [ethernet]"),
            None
        );
        assert_eq!(router("192.168.1.1 (192.168.1.1) -- no entry"), None);
        assert_eq!(
            subnet(Ipv4Addr::new(10, 1, 7, 9), Ipv4Addr::new(255, 255, 252, 0)),
            "10.1.4.0/22"
        );
    }

    #[test]
    fn internal_addresses_are_never_offered() {
        for (ip, offered) in [
            ([127, 0, 0, 1], false),
            ([169, 254, 3, 4], false),
            ([198, 18, 0, 1], false),
            ([198, 19, 0, 1], false),
            ([198, 20, 0, 1], true),
            ([100, 96, 0, 2], true),
        ] {
            assert_eq!(reachable(ip.into()), offered, "{ip:?}");
        }
    }

    #[test]
    fn looking_at_the_network_is_no_change() {
        let message = |kind: u8, flags: i32| {
            let mut m = vec![92, 0, 5, kind, 0, 0, 0, 0];
            m.extend(flags.to_ne_bytes());
            m
        };
        const UP: i32 = 1;
        const GATEWAY: i32 = 2;
        const HOST: i32 = 4;
        assert!(is_change(&message(0xc, 0)), "new address");
        assert!(is_change(&message(0xd, 0)), "lost address");
        assert!(is_change(&message(1, UP | GATEWAY)), "new router");
        assert!(!is_change(&message(4, UP | GATEWAY)), "a lookup");
        assert!(!is_change(&message(7, UP)), "a failed lookup");
        assert!(!is_change(&message(1, UP | HOST)), "a neighbor");
        assert!(!is_change(&message(1, UP | GATEWAY | HOST)), "one host");
        assert!(!is_change(&[]));
    }
}
