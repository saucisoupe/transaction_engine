# Business approach

Each decision below states what the engine does, and why.

## 1. Guiding principles

- A rejected transaction changes nothing.
  - Why: it's easier to reject incorrect behavior directly, without modifying any state. The invalid operation is still logged.
- When the statement is ambiguous, reject with an explicit error rather than guess.
  - Why: it's safer to refuse anything ambiguous; corrupting the state costs a lot. One exception: extra columns in the input are ignored, since they don't change the meaning of a row.

## 2. Deposits and withdrawals

- Amounts must be strictly positive, with at most 4 decimal places.
  - Why: a negative deposit would be a withdrawal, and it's simpler to keep these operations separate from a business point of view. More than 4 decimals would need rounding, so such amounts are rejected rather than silently truncated.
- A transaction ID can be used only once, across all clients.
  - Why: the ID uniquely identifies a transaction. It's the only identifier it has, and later operations (disputes) refer to it.
- A rejected transaction does not consume its ID.
  - Why: we assume IDs don't follow chronological order, so there is no issue with a later operation using it, and storing it as "invalid" would waste space.

## 3. Disputes

- Only deposits can be disputed.
  - Why: the specification is not clear about disputing withdrawals, so the feature is not available.
- The dispute must name the client that owns the transaction.
  - Why: if it's inconsistent, we would have to choose which one is correct, which is arbitrary. In doubt, reject.
- A transaction can be disputed only once; `Resolved` and `ChargedBack` are final.
  - Why: it makes no sense to dispute the same transaction several times.

## 4. Locked accounts

- A chargeback locks the account.
  - Why: a chargeback means a deposit was fraudulent or reversed, so the account can no longer be trusted until someone reviews it.
- A locked account rejects every transaction, including deposits and the resolve or chargeback of other open disputes.
  - Why: conservative approach, the specification is not clear about it.

## 5. Clients

- A client exists only after a successful deposit; clients seen only on rejected rows are not in the output.
  - Why: we assume such an operation is a mistake, and don't modify the state for it.

## 6. Invalid input

- An invalid row is reported on stderr and skipped; processing continues.
  - Why: one bad operation can trigger a cascade of failures later (for example, an invalid deposit making a later withdrawal impossible), so we need to be able to investigate what happened. Errors have to go somewhere: here it's stderr, but normally it would be logs or traces.
- A missing amount on a deposit or withdrawal is an error, and so is an amount on a dispute, resolve or chargeback.
  - Why: if a row is ill-formed, we assume something went wrong. Conservative approach: we reject.
- If the header can't be read or lacks a required column, the whole file is refused.
  - Why: no row can be interpreted without the header, so reporting the same error on every row would be useless.
- A storage failure stops the program (exit code 1).
  - Why: a failed store may have written only part of a transaction, so its state can no longer be trusted. The in-memory stores can't fail, so this only matters with a real backend.

## 7. Known limits and open questions

- What do we do with locked accounts? What should be allowed on them, and how are they unlocked?
- Should withdrawals be disputable?
- Should a transaction be disputable several times? Here it can't be.
- Disputing a deposit whose money was already withdrawn can make `available` negative. Should that dispute be refused, or allowed as debt?
