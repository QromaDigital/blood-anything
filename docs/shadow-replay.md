# Replay one dependency call without making it twice

If you call a model twice with the same prompt, it can give two different answers. A difference at the end tells you very little. Record the original call once. Make the port produce the request before it can read that call's reply.

## Try it offline

Build from the repository root. These commands require a source build and Python 3 for the example. No API key is needed.

```sh
cargo build --locked
cargo run --locked --example shadow_capture > demo.jsonl
ra=./target/debug/blood-anything
adapter='python3 -I docs/examples/shadow-replay/adapter.py'
"$ra" app shadow-replay --inputs demo.jsonl --expected 2 --build "$adapter"
"$ra" app shadow-replay --inputs demo.jsonl --expected 2 --build "$adapter drift"
```

The [producer](../examples/shadow_capture.rs) sends the same input twice and records two different synthetic answers. The [adapter](examples/shadow-replay/adapter.py) should match both. The final command deliberately exits unsuccessfully. It lowercases the prompt after normalization. Case 1 fails at step 2, byte 0, with zero replies sent. A cache keyed only by prompt would lose the distinction between the two answers.

## Sample a service

1. Choose a small, approved set of requests. Start with synthetic inputs. Only capture data you can safely replay, including responses and intermediate values. Filter before recording. Skip cases where removing sensitive data would change the behavior under test.
2. Create one `blood_anything::shadow_replay::Capture` per selected request. Call `check` after meaningful steps. Wrap the original dependency in `call` or use `record_reply` after awaiting the original result. Include status and errors in your encoding. Record any clock, random or external values that affect the result.
3. Return the original response to the customer regardless of the comparison. Use `submit` with a bounded `sync_channel`. Serialization costs time on the producer. Queue insertion never waits for space. Count dropped samples, validation errors and writer failures separately. The example treats drops as fatal for testing only.
4. Have a separate worker drain the queue into a single writer. Pipe complete lines to replay on stdin or save them in a restricted, short-lived file. Pass the independently counted number of intended cases with `--expected` to catch a missing tail. Track request identities separately to detect duplicates. A passing run only covers its recorded steps.
5. Replace dependency calls in the port with adapter messages. Stub all writes. Run a trusted adapter in a disposable environment without credentials or access to the capture files. The default sandbox restricts network access on supported systems. It does not hide every readable file. Use `--externally-isolated` only inside your own equivalent isolation, including on Windows. That flag skips the built-in sandbox.

This is opt-in instrumentation. The CLI does not intercept outbound calls or route customer traffic. Use [app shadow](whole-apps.md#shadow-live-traffic) for live HTTP comparisons of safe reads. For concurrent calls, establish a stable order before capture or isolate the independent flows. This protocol compares an ordered sequence, without reproducing scheduling or proving the absence of other side effects.

## Adapter protocol

Send UTF-8 JSON objects, one per line, including a final newline. Flush after each frame. The limit is 1 MiB per line including the newline and 1,024 events per trace. Each trace needs at least one call. Encode binary data consistently on both sides. See the [complete traces](examples/shadow-replay/sample.jsonl).

| Direction | First case |
| --- | --- |
| Runner to adapter | `{"input":" Hello "}` |
| Adapter to runner | `{"check":"normalize","value":"Hello"}` |
| Adapter to runner | `{"call":"model","request":"Hello"}` |
| Runner to adapter | `{"reply":"  Good morning!"}` |
| Adapter to runner | `{"output":"Good morning!"}` |

Each case starts a fresh process. The adapter must exit successfully with no extra stdout. The runner stops at the first mismatch or per-case timeout (`--timeout` in seconds). Case and event numbers start at one. Step zero denotes a process failure. Byte offsets start at zero. Reports omit the recorded values. The raw traces still contain them.

## Check a client port

```sh
"$ra" app client-check retry > plan.json
# Run each client against the plan using a fake dependency and clock.
"$ra" app client-check retry --original original.json --candidate candidate.json
```

The first command emits inputs only. Write a separate JSON array for each implementation, preserving each row's `case` and `input` and adding `observed`. For the first retry case this is `{"status":200,"attempts_ms":[0,2000,2200]}`. Keep each file within 1 MiB. Both sides must satisfy the policy, even if they agree with each other. The checker cannot tell if an adapter fabricated its measurements. Keep the adapter and raw test logs for review.

| Suite | What to put in observed |
| --- | --- |
| sse | Feed the two byte slices at each split and finish the stream. Record `events` as ordered pairs of event type and data. Include empty events and discard unfinished events. |
| retry | Record final `status` and `attempts_ms` on a virtual clock. Honor Retry-After, exponential backoff without jitter, the attempt cap and deadline. |
| cancel | Record `attempts`, `stop_ms`, `reason` (cancel or timeout), `live_tasks` and `commits`. Cancellation wins ties. Advance past the late response to detect stray writes. |
| schema | Record the exact `forwarded` document, including unknown keys and nulls. Return `{"error":"invalid_id"}` for missing or non-string IDs. |
| credentials | Record synthetic `markers` per hop, `next_client` and `logged_markers`. Strip credentials across origins, reject HTTPS downgrade and keep logs clean. Never use real tokens. |
| memory | Measure consumed `bytes`, maximum live buffer `peak_bytes` and retained chunk count `outstanding`. Consume 4 KiB chunks within 256 KiB and release them all. This measures buffering, not total process memory. |
| transport | Record `status`, `id` from X-ID and `body`, or `{"error":"incomplete"}` for truncation. |

Run `"$ra" app client-check transport --local` to exercise the built-in HTTP client against three local loopback responses on the current OS. For your own client, drive its HTTP stack with those wire bytes. Collect Linux, macOS and Windows separately for each implementation. Concatenate their arrays in case order, 1 through 9. A single host cannot establish cross-platform parity. The fixtures cover HTTP framing and header handling only.
