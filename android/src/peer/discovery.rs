//! Advertise only during a user-opened pairing window. Discovery records are
//! hints, never trust anchors. The authenticated channel verifies every device.
use super::*;
use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
const KIND: &str = "_rustmusic._tcp.local.";
pub fn start(node: Arc<Node>) {
    let _ = thread::Builder::new()
        .name("peer-mdns".into())
        .spawn(move || {
            if run(&node).is_err() {
                node.notice("自动发现不可用，可输入对方的局域网地址配对")
            }
        });
}
fn run(node: &Node) -> Result<()> {
    let (name, port, until) = {
        let s = node.state.lock().unwrap();
        (s.cfg.name.clone(), s.port, s.window)
    };
    let mdns = ServiceDaemon::new().map_err(|_| OFF)?;
    let _ = mdns.disable_interface(IfKind::IPv6);
    let result = (|| {
        let host = format!(
            "rm-{}.local.",
            random_label().split_whitespace().last().unwrap()
        );
        let info = ServiceInfo::new(KIND, &name, &host, "", port, None)
            .map_err(|_| BAD)?
            .enable_addr_auto();
        let full = info.get_fullname().to_owned();
        mdns.register(info).map_err(|_| OFF)?;
        let rx = mdns.browse(KIND).map_err(|_| OFF)?;
        loop {
            {
                let s = node.state.lock().unwrap();
                if !s.pairing() || s.window != until {
                    break;
                }
            }
            if let Ok(ServiceEvent::ServiceResolved(peer)) =
                rx.recv_timeout(Duration::from_millis(250))
            {
                let label = peer.fullname.trim_end_matches(KIND).trim_end_matches('.');
                for ip in peer.get_addresses_v4() {
                    node.found(SocketAddrV4::new(ip, peer.get_port()), label)
                }
            }
        }
        let _ = mdns.stop_browse(KIND);
        let _ = mdns.unregister(&full);
        Ok(())
    })();
    let _ = mdns.shutdown();
    result
}
