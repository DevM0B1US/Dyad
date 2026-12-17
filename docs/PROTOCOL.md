# Dyad wire protocol v1

Transport is TCP over `adb reverse tcp:27183 tcp:27183`.
The phone connects to `127.0.0.1:27183` and the host listens on its own `127.0.0.1:27183`.

All integers are little-endian.

## Handshake

Sent by host to client. 18 bytes.

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | Magic `DYAD` |
| 4 | 1 | Protocol version, `1` |
| 5 | 4 | Width in pixels |
| 9 | 4 | Height in pixels |
| 13 | 4 | FPS |
| 17 | 1 | Codec, `1` for H.264 Annex-B with AUD per access unit |

## Frame packet

13 byte header followed by `len` payload bytes.

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | Payload length |
| 4 | 1 | Flags, bit 0 means keyframe with IDR |
| 5 | 8 | Presentation timestamp in microseconds |
| 13 | `len` | One H.264 Annex-B access unit starting with an AUD NAL (type 9) |

Each access unit is one decoder input buffer: AUD, then SPS and PPS on keyframes, then slices.
Resolution stays fixed for a connection (1920x1080 at 60 fps in v1).
Reconnect means a new TCP connection, a new handshake, and a fresh keyframe.
