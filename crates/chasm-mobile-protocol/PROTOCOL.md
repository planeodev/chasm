# Chasm mobile protocol

How a phone app talks to Chasm on a computer. Any app may implement it. The
computer shows the app's name and version but never decides anything by them.

**No compatibility promise yet.** The contract version can change in any
release, without support for the one before it. An app then gets an
`incompatible` refusal until it is updated.

`fixtures/opening` and `fixtures/messages` hold an example of every message.
`fixtures/vectors.json` holds [test vectors](#test-vectors) for the encryption.

## Keys

Both sides have a permanent X25519 key pair:

- The computer's public key is in the pairing link. Accept no other key at any
  address.
- The phone makes its key pair before it first connects and keeps the private
  key in secure storage. The computer knows the phone by its public key.

A computer accepts many phones, each with its own key.

## Pairing link

The QR code holds this link, on one line:

```text
chasm://pair?k=<key>&c=<code>&a=<address>,<address>
```

| Field | Content |
| --- | --- |
| `k` | The computer's public key, 64 hex digits |
| `c` | The pairing code, to be sent back as it is |
| `a` | Where to reach the computer: one or more `IP:port`, with IPv6 as `[IP]:port` |

Nothing is percent-encoded. Skip fields and addresses you can't read. The
scheme is `chasm` for the released app and `chasm-<channel>` for others, such
as development builds.

A code pairs one phone, once, and expires. It is bound to the phone's key when
the computer accepts it. If the reply is lost, connect again with the same key
and code.

A link can come from anywhere. Ask before pairing from one that wasn't scanned
in your app: a hostile link would connect the phone to someone else's
computer.

## Connection

Connect over TCP to any of the addresses. Every connection goes through the
same steps:

1. The Noise handshake.
2. The phone sends [hello](#hello).
3. The computer answers with [welcome or refused](#reply).
4. Both send [messages](#messages) until one of them closes the connection.

A phone may connect to several addresses at once and close all but the first
that completes step 1. Say hello on that one only.

The computer closes a connection that takes too long to say hello, and limits
how many one address can have open before that.

## Encryption

The handshake is `Noise_IK_25519_ChaChaPoly_SHA256`, from the [Noise Protocol
Framework](https://noiseprotocol.org/noise.html), revision 34:

- The phone is the initiator and knows the computer's key in advance.
- The prologue is the 12 ASCII bytes `chasm mobile`.
- Both handshake payloads are empty. The first Noise message is 96 bytes and
  the second 48.

Neither the pattern nor the prologue contains the contract version, and
neither ever changes.

After the handshake each direction has its own key, and a nonce that starts at
0 and grows by 1 with every frame. There is no associated data and no rekeying.
As Noise defines for ChaChaPoly, the 96-bit nonce is 4 zero bytes followed by
the number as 8 little-endian bytes.

## Framing

Every Noise message, the handshake's too, is sent as a frame: its length as a
2-byte big-endian number, then its bytes. The length doesn't count itself.

After the handshake, a frame's plaintext is one byte followed by part of a
message:

| First byte | Meaning |
| --- | --- |
| `0` | The last or only part |
| `1` | More follows in the next frame. This part can't be empty |

Each part holds at most 65,518 bytes, which with the first byte and the 16-byte
tag fill the largest Noise message. Join the parts before reading the message.
Frames of different messages are never mixed.

| Limit | Size |
| --- | --- |
| Hello | 4 KiB (4,096 bytes) |
| Any other message | 16 MiB (16,777,216 bytes) |

A side that receives a frame or message breaking these rules closes the
connection.

## Opening exchange

Messages are JSON in UTF-8. The opening exchange never changes shape, whatever
the contract version, so that two sides that don't match can say so. Only
optional fields and new refusal reasons may be added. Ignore fields you don't
know.

### Hello

The phone's first message. It has no `type`.

```json
{"min": 1, "max": 1, "app": "Chasm", "app_version": "1.2.0", "device": "Ada's iPhone", "code": "3f0c5a7e9b1d2c4f6a8e0b3d5c7f9a1e"}
```

| Field | Content |
| --- | --- |
| `min`, `max` | The lowest and highest contract version the app speaks |
| `app`, `app_version` | Your app's own name and version |
| `device` | The phone's name, for the computer's device list |
| `code` | The pairing code. Leave it out once a welcome has arrived |

### Reply

```json
{"type": "welcome", "version": 1, "app_version": "0.2.0", "host": "Ada's Mac", "now_ms": 1766620800000, "endpoints": ["192.168.1.42:41000"], "actions": []}
```

| Field | Content |
| --- | --- |
| `version` | The contract version both sides use from here on |
| `app_version` | The version of Chasm on the computer |
| `host` | The computer's name |
| `now_ms` | The computer's clock, in Unix milliseconds |
| `endpoints` | Where to reach the computer from now on. Replaces the saved addresses unless you can read none of them |
| `actions` | The names of the actions the computer accepts. None exist yet |

```json
{"type": "refused", "reason": "incompatible", "min": 2, "max": 2, "app_version": "0.3.0"}
```

`min` and `max` are the versions the computer speaks. If yours are lower, your
app needs the update; if they are higher, Chasm does. The computer closes the
connection after a refusal.

| `reason` | Meaning | What to do |
| --- | --- | --- |
| `revoked` | Someone removed this phone on the computer | Tell the user. Only a new code helps |
| `incompatible` | No shared contract version. A pairing code is still usable | Say which side to update. Keep the pairing |
| `paused` | Mobile access is paused | Try again every 5 seconds or so |
| `not_paired` | The computer doesn't know this phone, and it sent no code | Ask the user to scan a code |
| `bad_code` | The code is wrong, expired or used by another phone | Ask the user to scan a new one |
| `failed` | The computer couldn't do its part, such as saving the phone. A pairing code is still usable | Let the user try again |
| anything else | Added later | Tell the user, and let them try again |

## Messages

These follow the contract version, which is 1. Each is a JSON object whose
`type` names its kind.

| From | Message | Meaning |
| --- | --- | --- |
| Phone | `{"type": "ping", "n": 7}` | Asks for a pong with the same `n` |
| Computer | `{"type": "pong", "n": 7}` | The answer, sent at once |

- **The phone ignores what it doesn't know**, both fields and whole messages.
  They can be added without a new version.
- **The computer ignores nothing.** It rejects a message with an unknown kind,
  field or value. Send only actions named in the welcome.

The phone must never repeat an action by itself. If the connection ends before
the answer, the action may have run.

## Heartbeats

The computer sends nothing on its own to show that it is there. The phone
sends a ping every 5 seconds while it can run, with a new `n` each time. The
computer closes a connection on which nothing arrives for 16 seconds.

The rest is advice from testing on iPhones:

- Give up on a connection after three pings in a row during which nothing
  arrives.
- After a short absence or a change of network, send a ping and connect again
  if its own pong doesn't arrive within 2 seconds. Other data doesn't count: it
  may have been waiting since before the phone slept.
- After more than 10 seconds in the background, replace the connection that
  was open when the app left.
- Try every address a second time after 2 seconds, beside the attempts still
  waiting. VPNs can swallow the first connection after a wake.

## Test vectors

`fixtures/vectors.json` holds one whole conversation with fixed keys. All bytes
are in hex, and every frame includes its length.

| Field | Content |
| --- | --- |
| `pattern`, `label` | The Noise pattern and prologue |
| `host`, `phone` | Each side's permanent key pair and the private half of its ephemeral key |
| `phone_handshake`, `host_handshake` | The two handshake frames |
| `phone_sends`, `host_sends` | What each side sends after it, in order: the message and its frame |

The `host` is the computer. Fixed ephemeral keys are for testing only. Real
ones must be new and random for every connection.
