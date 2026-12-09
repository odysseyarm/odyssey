use odyssey_protocol::control::device::TransportMode;
use odyssey_protocol::v1::UnitMsg;

pub(super) fn queued_transport(
    msg: &UnitMsg,
    report_transport: TransportMode,
    usb_active: bool,
) -> Option<TransportMode> {
    if msg.is_report() {
        Some(report_transport)
    } else {
        usb_active.then_some(TransportMode::Usb)
    }
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::BatteryReport;
    use odyssey_protocol::v1::{Request, Response};

    use super::*;

    #[test]
    fn usb_response_follows_request_transport_not_report_transport() {
        let reply = UnitMsg::Response {
            id: 1,
            key: Request::CancelPairing.key(),
            result: Ok(Response::Ok),
        };
        assert_eq!(
            queued_transport(&reply, TransportMode::Ble, true),
            Some(TransportMode::Usb)
        );
        assert_eq!(queued_transport(&reply, TransportMode::Ble, false), None);
    }

    #[test]
    fn reports_still_follow_automatic_transport_changes() {
        let report = UnitMsg::BatteryReport(BatteryReport {
            percent: 50,
            charging: false,
        });
        assert_eq!(
            queued_transport(&report, TransportMode::Ble, false),
            Some(TransportMode::Ble)
        );
        assert_eq!(
            queued_transport(&report, TransportMode::Usb, true),
            Some(TransportMode::Usb)
        );
    }
}
