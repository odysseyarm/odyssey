//! How a screen is measured, and the networks a phone can reach this computer on.

use std::net::Ipv4Addr;

/// What takes the pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Method {
    Phone,
    DepthCamera,
}

/// This computer's address on a private network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Network {
    pub name: String,
    pub ip: Ipv4Addr,
}

/// Parts of the names of networks that exist only inside this computer.
const VIRTUAL: [&str; 9] = [
    "vethernet",
    "docker",
    "veth",
    "virbr",
    "br-",
    "vmware",
    "vmnet",
    "virtualbox",
    "vboxnet",
];

/// The private networks this computer is on. Those that only virtual machines use are left out,
/// unless there is nothing else.
pub(crate) fn networks() -> Vec<Network> {
    let interfaces = match if_addrs::get_if_addrs() {
        Ok(interfaces) => interfaces,
        Err(error) => {
            tracing::warn!("could not list the networks: {error}");
            return Vec::new();
        }
    };
    let networks = interfaces
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            std::net::IpAddr::V4(ip) if ip.is_private() => Some(Network {
                name: interface.name,
                ip,
            }),
            _ => None,
        })
        .collect();
    without_virtual(networks)
}

fn without_virtual(networks: Vec<Network>) -> Vec<Network> {
    let is_virtual = |network: &Network| {
        let name = network.name.to_lowercase();
        VIRTUAL.iter().any(|part| name.contains(part))
    };
    if networks.iter().all(is_virtual) {
        return networks;
    }
    networks.into_iter().filter(|n| !is_virtual(n)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(name: &str, last: u8) -> Network {
        Network {
            name: name.into(),
            ip: Ipv4Addr::new(192, 168, 1, last),
        }
    }

    #[test]
    fn virtual_networks_show_only_when_there_is_nothing_else() {
        let wifi = network("Wi-Fi", 20);
        let wsl = network("vEthernet (WSL (Hyper-V firewall))", 1);
        let docker = network("docker0", 2);
        assert_eq!(
            without_virtual(vec![wsl.clone(), wifi.clone(), docker]),
            [wifi]
        );
        assert_eq!(without_virtual(vec![wsl.clone()]), [wsl]);
        assert_eq!(without_virtual(Vec::new()), []);
    }
}
