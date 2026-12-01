# lgwks_std 5.2.0

Cut 2026-12-01. A pooled `Client` can POST and read the answer as a stream, so a model completion streams (#1174). New public item, so this is a minor.

## What a consumer notices

- `Client::post_stream_with(url, content_type, body, options)` sends a POST and returns a `StreamResponse`. Read it with `into_sse` to get each server-sent event as it lands.
- The per-call options work as in `Client::post_with`. A call that changes an agent-level setting runs on a one-shot agent.
- A body read to its end returns the connection to the pool. A body dropped half-read closes it.
- Nothing else changes. A call to `post_with` or `get_stream` is as before.

## lgwks_std 5.2.0 (minor)

- `Client::post_stream_with`, held by `post_stream_reads_each_sse_event_as_it_lands`.
- The `http::pool` module example read a private field and did not compile. Its example moved to `post_stream_with`.
