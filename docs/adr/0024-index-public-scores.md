# Use a Convex index for the Global Doomerboard

## Status

Accepted. This replaces the ranking storage decision in
[ADR 0010](0010-materialize-scores-with-one-namespaced-aggregate.md).

## Context

The Global query needs a bounded list of positive scores. It does not need
a count, an arbitrary offset or a lookup of a specific person's rank.
The Aggregate component made uploads for different Profiles update shared
tree nodes. Convex Insights showed retries on these writes.

## Decision

Use an index on Board Key, Token Score and TouchGrass ID in `publicUsages`.
Convex maintains the index with the public score in the same transaction.
The Global query reads the highest scores first. When a cutoff divides a tie,
a second index range selects the smallest IDs for that score. The ranking
rules, visibility checks, UTC rollover and public response stay the same.

## Consequences

The database builds the index from the existing public rows during deployment.
No job needs to copy the scores. Each read examines at most two bounded ranges.
The old component no longer receives updates. For recovery, keep the native
index and the optional per-computer token counts in the schema. Correct the
affected function in a forward deployment. An earlier component tree cannot
serve as a current ranking after new uploads.
