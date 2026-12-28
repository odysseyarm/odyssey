"""Shorter connection intervals for BSWorld's controller, which does not have them.

It runs the request as an ordinary connection update. That can carry 2.5 ms as well, so the link
really gets this interval. Missing are the packets of the real procedure, the feature bits that
the two controllers exchange, and how Nordic's controller divides the radio's time.
"""

from __future__ import annotations

import struct

import pytest
from bscontroller import hci
from bscontroller.hci.controller import Controller
from bscontroller.hci.events import LeControllerEvents
from bscontroller.linklayer import parameters
from bscontroller.linklayer.api import ConnectionSnapshot

_HOST_SUPPORT_BIT = 73
# The request counts intervals in steps of 125 us, a connection update in steps of 1.25 ms.
_STEPS = 10
_SHORTEST_ORDINARY = parameters.LL_CONN_INTERVAL_MIN


def add_short_intervals(
    monkeypatch: pytest.MonkeyPatch, *, older: str | None = None
) -> None:
    """Every controller but `older` gets them. BSWorld calls the first one of a test `hci0`."""
    # The controllers whose hosts allow them.
    allowed: set[str] = set()
    run_command = Controller.on_hci_command_packet
    report_update = LeControllerEvents.on_connection_updated

    def on_command(self: Controller, command: hci.HCI_Command) -> None:
        if self.name == older:
            run_command(self, command)
        elif command.op_code == hci.HCI_LE_SET_HOST_FEATURE_V2_COMMAND:
            assert command.parameters == bytes([_HOST_SUPPORT_BIT, 0, 1])
            allowed.add(self.name)
            done = hci.HCI_StatusReturnParameters(hci.HCI_ErrorCode.SUCCESS)
            self.send_hci_packet(
                hci.HCI_Command_Complete_Event(1, command.op_code, done)
            )
        elif command.op_code == hci.HCI_LE_CONNECTION_RATE_REQUEST_COMMAND:
            request(self, command)
        else:
            run_command(self, command)

    def request(controller: Controller, command: hci.HCI_Command) -> None:
        if len(allowed) < 2:
            controller._send_hci_command_status(
                hci.HCI_ErrorCode.UNSUPPORTED_REMOTE_FEATURE_ERROR, command.op_code
            )
            return
        # Subrating stays off, so its three fields don't matter here.
        handle, shortest, longest, _, _, latency, _, timeout, min_event, max_event = (
            struct.unpack("<10H", command.parameters)
        )
        procedures = controller.le_procedures
        procedures._run_ll_request(
            command,
            procedures.ll.prepare_parameters(
                handle,
                shortest // _STEPS,
                longest // _STEPS,
                latency,
                timeout,
                valid_ce_lengths=1 <= min_event <= max_event,
            ),
        )

    def on_update(
        self: LeControllerEvents,
        connection: ConnectionSnapshot,
        status: int,
    ) -> None:
        new = connection.parameters
        if new.interval >= _SHORTEST_ORDINARY:
            report_update(self, connection, status)
            return
        self._emit_hci_packet(
            hci.HCI_LE_Connection_Rate_Change_Event(
                status=status,
                connection_handle=connection.handle,
                connection_interval=new.interval * _STEPS,
                subrate_factor=1,
                peripheral_latency=new.latency,
                continuation_number=0,
                supervision_timeout=new.timeout,
            )
        )

    monkeypatch.setattr(parameters, "LL_CONN_INTERVAL_MIN", 1)
    monkeypatch.setattr(Controller, "on_hci_command_packet", on_command)
    monkeypatch.setattr(LeControllerEvents, "on_connection_updated", on_update)
