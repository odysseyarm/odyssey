use odyssey_protocol::Port;

/// The camera with a number that a client sent, if there is one: 0 is the near-field one, 1 the
/// wide-field one.
pub fn camera_from_wire(value: u32) -> Option<Port> {
    match value {
        0 => Some(Port::Nf),
        1 => Some(Port::Wf),
        _ => None,
    }
}
