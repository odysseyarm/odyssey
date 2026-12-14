# Wire layouts and release rules are proved with Kani

**Areas:** [Engineering](../engineering.md#proofs)

## Facts

- The proof harnesses check fixed-size wire layouts and small integer identities. Their inputs are bounded, so a model checker can check every input.
- A property test samples its inputs. A layout bug that needs one particular byte pattern can pass any number of runs.
- Bounded model checking handles floating-point arithmetic and long loops poorly, which is most of the tracking math.

## Decision

- **Layouts and release rules whose whole input space is bounded are proved with Kani.**
- **Property tests complement proofs for floating-point and tracking math.** They do not replace proofs of bounded wire layouts and integer rules.

## Accepted

- **The proof checks need Kani's toolchain in CI.**
- **Each harness is kept within bounds the checker can finish.**

## Rejected

- *Property tests in place of the proofs:* they sample inputs where every case can be checked.
