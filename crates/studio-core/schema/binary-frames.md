# Binary preview frames

`command-api.schema.json` describes the JSON text messages of the engine's
WebSocket command API, including the frame subscription commands
(`SubscribeFrames`, `UnsubscribeFrames`) and their replies (`FramesSubscribed`,
`FramesUnsubscribed`). The encoded preview frames those subscriptions deliver
travel as **binary** WebSocket messages and are described here.

## Message layout

One binary WebSocket message carries exactly one encoded frame: a fixed
29-byte header followed immediately by the JPEG bytes. Every multi-byte
header field is little-endian.

| Offset | Size | Type   | Field                        |
| ------ | ---- | ------ | ---------------------------- |
| 0      | 1    | `u8`   | Format version, always `1`   |
| 1      | 8    | `u64`  | `stream`: frame stream id    |
| 9      | 8    | `i64`  | PTS numerator                |
| 17     | 4    | `u32`  | PTS denominator (non-zero)   |
| 21     | 4    | `u32`  | Width in pixels              |
| 25     | 4    | `u32`  | Height in pixels             |
| 29     | rest | bytes  | JPEG image data (non-empty)  |

The PTS fields are the numerator and denominator of a reduced rational time
in seconds, with a positive denominator. Width and height are the decoded JPEG
dimensions, after any `max_size` fit requested with `SubscribeFrames`.

A receiver rejects a binary message that is shorter than 29 bytes, has a
version other than `1`, has a zero denominator, or carries no JPEG bytes.

## Delivery

- Frames are sent as WebSocket binary messages, one message per presented
  frame; JSON text messages on the same connection are unaffected.
- A connection receives binary frames only for the streams it subscribed to;
  frames for other streams are never sent to it.
- Delivery is newest-wins: if frames are produced faster than a connection
  reads them, intermediate frames may be dropped and the latest encoded frame
  is delivered. Every delivered frame is self-contained (its header and JPEG
  are encoded together), so skipping frames never corrupts a message.
- `UnsubscribeFrames` stops the stream for that connection; a subscription also
  ends when the underlying playback stream ends.

## Limits and errors

`SubscribeFrames` accepts `max_size` (fit the frame within these bounds,
preserving aspect ratio and never upscaling) and `quality` (`1..=100`).

- A `quality` outside `1..=100` fails with JSON error code `1001`
  (`invalid_argument`).
- An `expect_revision` on `SubscribeFrames` or `UnsubscribeFrames` fails with
  `1000` (`invalid_request`), because frame subscriptions bump no revision.
- A host or forwarder failure starting or serving a frame subscription fails
  with `2300` (`frame_subscription_failed`).

Other malformed requests use the general command API errors in
`command-api.schema.json`; `2300` is not a catch-all for malformed
subscriptions.
