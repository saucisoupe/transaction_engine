# Business approach

Each decision below states what the engine does. Fill in **Why** and, where useful, **Alternative** (what else was possible and what it would cost).

## 1. Guiding principles

- A rejected transaction changes nothing.
  - Why: it's easier to reject incorrect behavior directly without doing any modifications in our state, we can log the invalid operation somewhere tho.
- When the statement is ambiguous, reject with an explicit error rather than guess.
  - Why: it's safer to ignore anything ambiguous, corruping the state costs a lot.

## 2. Deposits and withdrawals

- Amounts must be strictly positive.
  - Why: A negative deposit would be a withdrawal, it's simpler to separate these operations from business PoV.
- A transaction ID can be used only once, across all clients.
  - Why: the id uniquely designs a transaction, that's the only identifier it has, operations can be done on it.
- A rejected transaction does not consume its ID.
  - Why: we assume that ids don't respect chronology, there is no issue with an operation using it later, it would be a waste of space to insert it in state as "invalid".

## 3. Disputes

- Only deposits can be disputed.
  - Why: the specifications are not clear about deposits being disputed, the feature is not available.
  - Alternative (disputing withdrawals):
- The dispute must name the client that owns the transaction.
  - Why: if it's inconsistent, then we have to chose which one is correct, that's arbitrary, in doubt, reject.
- A transaction can be disputed only once; `Resolved` and `ChargedBack` are final.
  - Why: it makes no sense to dispute something multiple time.
  - Alternative (re-dispute after a resolve):

## 4. Locked accounts

- A chargeback locks the account.
- A locked account rejects every transaction, including deposits and the resolve or chargeback of other open disputes.
  - Why: conservative approach, spec is not clear about it yet.
  
## 5. Clients

- A client exists only after a successful deposit; clients seen only on rejected rows are not in the output.
  - Why: we assume that this operation is a mistake and don't bother modifying state.


## 6. Invalid input

- An invalid row is reported on stderr and skipped; processing continues.
  - Why: one bad operation can trigger a cascade of failures after (invalid deposit causing impossibility to withdraw after per example) we want to be able to investigate what happened so errors need to be somewhere, here it's stderr but normally it should be in logs/traces
- A missing amount on a deposit or withdrawal is an error; an extra amount on a dispute, resolve or chargeback is ignored.
  - Why: we assume something wrong happened if the frame is illformed, conservative approach -> we reject.
- A storage failure stops the program (exit code 1).
  - Why: we are working with in-memory store, it means that there is likely an issue with heap allocation, we can't continue to work in these conditions and there is no recovery.

## 8. Known limits and open questions

- What do we do with frozen accounts ? What should we allow on them ? how are they unfrozen ?

- Should withdrawals be disputed ?

- Should we be able to dispute multiple time? here we can't
