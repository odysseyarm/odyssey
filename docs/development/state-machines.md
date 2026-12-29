# State machines without I/O

Some code has to handle timers, retries, lost messages and messages in any order, all at once. Put the rules of such code into a plain struct, and let a small async task do the I/O. This is how `quinn-proto` and `quinn` split QUIC, and how `str0m` works. The rules can then be tested without devices, a network or real waiting.

## When it is worth it

Split code when at least two of these are true:

- Several timers or retries can run at the same time.
- Messages, cancellations and disconnects can arrive in any order, and the order matters.
- Testing a rule takes a fake device, a running task or a sleep.

Leave the rest as `async` code: a request that waits for its answer with a timeout, a loop that only forwards, or steps that run one after the other. As state machines, these get longer and harder to read.

## The rules

The struct has no `async`, no channels, no tasks and no sockets, and never asks for the time:

- What happened comes in through methods, with `now` as an argument if the time matters. Name them after what happened, such as `found`, `secured` or `handle_packet`.
- What to do comes out as return values. If one input can cause several outputs, queue them and hand them out one at a time.
- One method returns when the struct wants to be called next.

A struct with one timer and one result per input needs only `expire(now)` and `deadline()`. When there are several outputs, use quinn's names: `handle_timeout(now)`, `poll_transmit()`, `poll_event()` and `poll_timeout()`.

## The driver

The task around it owns the sockets, channels and the clock, and decides nothing. After each input, it takes out everything there is to do, and then waits for the next input or for the returned time.

Leave to the driver what `async` already does well. For example, it stops a connection attempt by dropping its future.

## Tests

Test the struct with a time that the test counts up, and play the driver:

- Write a named test for each rule, including lost and repeated messages, and the moment just before and at each deadline.
- Write a property test with [`proptest`](https://proptest-rs.github.io/proptest/) for what must always hold, whatever happens in whatever order. For example, no accessory ever has two connections, and every request gets exactly one answer. Check it after every step.
- Break the struct on purpose once, to see that the tests notice.

When a property test fails, the code or the rule in the test is wrong. Fix it, and keep the case as a named test with the shortest steps that show it. Git ignores the `proptest-regressions` folders, because their seeds mean something else after the next change to the test.

Then test the driver once with real I/O.

If breaking a rule would lose or mix up something for good, and no single method shows that it holds, prove it with Verus as well ([verus-proofs](../../spec/decisions/verus-proofs.md)). `odyssey-tracker-exposure` is an example: `proofs.rs` plays the driver with a tracker that loses answers.

## Examples

| Struct | Driver | What it decides |
|---|---|---|
| `link::phones::Phones` in `odyssey-phone-capture` | `link::Link` | Which phones may connect, and what they said |
| `pairing::Pairing` in `dongle-link` | `pairing` in `dongle-fw` | Which tracker is being paired, and how it ends |
| `radio::Schedule` in `dongle-link` | `radio::Radio` | Who uses the dongle's radio next |
| `ExposureControl` in `odyssey-tracker-exposure` | `screen_groups` in `odyssey-hub-server` | Which exposure a tracker gets, and which one is its own |
| `simulator::model::Model` in `odyssey-sim` | `simulator::runtime` | What the simulated devices do |
