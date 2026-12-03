# Transaction engine

A transaction engine in Rust. It reads a CSV file of transactions, applies them to client accounts, and writes the final state of each account as CSV.

```
cargo run --release -- example.csv     # run on the sample input
cargo test --workspace                 # run the tests
```

## Documentation

| Document | What it covers |
|---|---|
| [IMPLEMENTATION.md](IMPLEMENTATION.md) | What the program does and how it is built: usage, input and output formats, architecture, engine rules, errors, tests, performance |
| [business_approach.md](business_approach.md) | Why each business rule was chosen, especially where the statement is ambiguous (disputes, locked accounts, invalid input) |
| [approach.md](approach.md) | Why the technical choices were made: architecture, libraries, limits, how it would change for a networked service, testing strategy |

## Use of AI

I got really surprised during the session because it seems like the engine is part of Claude training data and it already had opinions about the business questions, I was expecting to have to detail the business approach.

The exchanges (some prompts were in french but translated later) are in [session-transcript.md](session-transcript.md).
