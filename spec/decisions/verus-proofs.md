# Rules that must survive any number of steps are proved with Verus

**Areas:** [Engineering](../engineering.md#proofs)

## Facts

- A [state machine](../../docs/development/state-machines.md) can take any number of steps in any order. A mistake may need a lost answer at one particular step to show.
- A property test tries random orders. One version of the exposure rules passed thousands of them, and still believed that a tracker had its group's exposure after it had its own back. A proof rejected it.
- Verus proves each function from what it requires and what it guarantees, so a loop needs no bound. It checks the exposure rules in about two seconds. Kani goes through the steps and needs more than a minute for the same rules.
- Verus does not support all of Rust, and does not know what every library function does.

## Decision

- **A rule is proved with Verus if breaking it would lose or mix up something for good, and no single function shows that it holds.** The first is that a tracker's own exposure survives a group's, in `crates/odyssey-tracker-exposure`.
- **A proof assumes nothing.** The verifier rejects unproved assumptions. Only code that turns an error into text is left out.

## Accepted

- **Proved code lives in a crate of its own, without the dependencies of its caller.** It is written in the Rust that Verus supports.
- **The rules are written down next to the code,** and a change to what the code guarantees changes them too.
- **The caller is not proved.** Tests cover that it does the I/O and keeps to what the functions require.

## Rejected

- *Kani for these rules:* it fits bounded inputs ([kani-proofs](kani-proofs.md)), and takes too long here to run on every change.
- *A proof for every state machine:* where the rules only repeat what each function does, named tests and property tests say the same with less to maintain.
