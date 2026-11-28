# 0009: The journal store

Status: provisional. Amended by [decision 0014 (the journal at every checkpoint)](0014-the-journal-at-every-checkpoint.md).

Date: 2026-09-20, amended 2026-09-23 with the buffer, the flush and the sinks below.

## Context

[Decision 0005 (the factory domain model)](0005-the-factory-domain-model.md) makes the event journal the record: entity tables are projections of it, and a run's journal is hash-chained. It does not say where the journal is written or how a reader other than the writer reaches it. The smallest working engine needs both before its first run.

## Decision

A run's journal is one file of JSON Lines, one event per line, under a state directory: `runs/<run id>.jsonl`. The state directory is a path the engine is given, mounted into the sandbox, so the journal outlives the sandbox. An index file per work item lists its run identifiers in order. The same directory also holds the pre-push review round counts under `review-rounds/<worktree hash>.json`: a small local budget, not journal events, never flushed to a sink.

The writer validates every event against the schema before appending it and refuses an invalid one loudly. Each event carries the hash of the event before it, with wall-clock time excluded, and the run-complete event carries the head hash.

Readers compute projections on read. There is no second store and no database until a reader's need is measured. The meta-loop's analytical queries are the expected first such need, and an analytical engine over the same files is the expected answer.

The journal store is the shared place other readers reach. The first journal store is an orphan branch on the forge; a local file is a working copy. The journal reaches its store before the work item changes state, so a reader never sees a state without the events that led to it.

[Decision 0014 (the journal at every checkpoint)](0014-the-journal-at-every-checkpoint.md) adds the rest. Events on an agent's own machine go to a local buffer first, and a flush sends the buffer on push and on a timer, so a hook never waits on the network. The forge-native sink is an orphan branch on the code host (a branch that shares no history with the code) and is the default. An object store with an S3-compatible interface (the interface Amazon's object store made common) is an optional second sink, and both receive every write when both are configured. Raw harness transcripts travel the same path, keyed by run identifier.

## Consequences

- The engine runs with one setting for the state directory, and the default sandbox mounts a volume there.
- A journal can be copied, diffed and replayed with ordinary tools.
- Projections are cheap to change, because nothing is precomputed.
- The choice of an analytical store is deferred to measured need and gets its own record.
