//! USB bus and port paths for matching devices to switched sockets.

pub fn normalize_location(location: &str) -> Option<String> {
    fn component(value: &str) -> Option<String> {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let number = value.parse::<u8>().ok()?;
        (number > 0).then(|| number.to_string())
    }

    let (bus, chain) = location
        .split_once('-')
        .map_or((location, None), |(bus, chain)| (bus, Some(chain)));
    let mut result = component(bus)?;
    if let Some(chain) = chain {
        if chain.is_empty() {
            return None;
        }
        let parts = chain
            .split('.')
            .map(component)
            .collect::<Option<Vec<_>>>()?;
        result.push('-');
        result.push_str(&parts.join("."));
    }
    Some(result)
}

pub fn device_location_parent(location: &str) -> Option<(String, u8)> {
    let normalized = normalize_location(location)?;
    let (bus, chain) = normalized.split_once('-')?;
    let mut parts = chain.split('.').collect::<Vec<_>>();
    let number = parts.pop()?.parse::<u8>().ok()?;
    if number == 0 {
        return None;
    }
    let parent = if parts.is_empty() {
        bus.to_owned()
    } else {
        format!("{bus}-{}", parts.join("."))
    };
    Some((parent, number))
}

pub fn format_location(info: &nusb::DeviceInfo) -> String {
    let chain = info
        .port_chain()
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(".");
    if chain.is_empty() {
        info.bus_id().to_owned()
    } else {
        format!("{}-{chain}", info.bus_id())
    }
}

pub fn display_safe(value: &str) -> String {
    value
        .chars()
        .filter(|character| !character.is_control())
        .take(128)
        .collect()
}
