# Version compatibility and upgrades

What each Chasm process does when it meets one from another build. An
upgrade replaces processes at different times:

- **chasm-app** restarts itself when a newer chasmd refuses it, and otherwise
  runs the old build until the user restarts it.
- **chasmd** can restart at any time; a newer client replaces an older one.
- **chasm-shim**, one per agent run or terminal, is never replaced: it runs
  the build that started it until its run ends. After an upgrade an older
  shim routinely talks to a newer chasmd and app.
- **chasm**, the CLI, is one process per command.

Wire rules are in the rustdoc of `chasm-protocol` (app and CLI to chasmd) and
`chasm-shim-protocol` (chasmd and app to a shim). Those for phones are in the
rustdoc and `PROTOCOL.md` of `chasm-mobile-protocol`.

| Version | Where | Role |
| --- | --- | --- |
| Build ID | `chasm_build::BUILD_ID` | Diagnostic only; never refuses or replaces anything. |
| Build sequence | `chasm_build::BUILD_SEQ` | Orders builds: a newer client may replace an older chasmd, never the reverse. |
| chasmd protocol | `chasm_protocol::PROTOCOL` | Bumped for any change the previous version can't read. |
| Shim protocol | `chasm_shim_protocol::PROTOCOL` | Kept at 1; new messages are negotiated per connection with `Features` bits. |
| Mobile contract | `chasm_mobile_protocol::message::VERSION` | A phone and computer connect only if they share it. The opening exchange never changes, so a mismatch can say which side to update. |
| Database schema | `PRAGMA user_version` | Migrations only go forward. |
| Mobile settings | `version` in `mobile.json` | A build that finds a newer version keeps mobile access off and leaves the file alone. |

## App or CLI and chasmd

chasmd speaks one protocol and refuses a `Hello` whose range lacks it with
`Refused { Protocol { .. } }`. The client then:

| Client | Build vs chasmd | What happens |
| --- | --- | --- |
| App | Same or newer | Sends `ShutdownForUpgrade`; chasmd exits leaving every shim running, and the app starts its own chasmd. Once per retry, so a stale chasmd beside the app can't loop. |
| App | Older | [Restarts itself](#the-app-restarting-itself) as the build installed at its path. Never stops a newer chasmd. |
| `chasm ctl start`, `stop`, `restart` | Same or newer | As the app: chasmd is asked to exit, and `start` starts this build's. |
| `chasm ctl start`, `stop`, `restart` | Older | chasmd refuses with `OlderBuild` and keeps running. |
| `chasm ctl upgrade` | Newer, any protocol | Sends `ShutdownForUpgrade` (on the welcomed connection when the protocol matches), then starts this build's chasmd. Run by `chasm update` from the new installation. |
| `chasm ctl upgrade` | Same or older | Leaves chasmd running. |
| Any other command | Any | Fails with the refusal. |

chasmd accepts `ShutdownForUpgrade` only from a build sequence at least its
own, on a welcomed connection or right after refusing its `Hello`. Plain
`Shutdown` works between builds of the same protocol. `Hello`, `Refused` and
`ShutdownForUpgrade` never change shape, so any later client can ask any
earlier chasmd to make way. A chasmd that finds a newer database schema
refuses to start. Downgrades aren't supported.

### The app restarting itself

A refused app can do nothing, so `crate::relaunch` in chasm-app starts the
installed app in its place, in front only if the refused one was. It first
waits for the app at its path to report another build, since an install may
still be replacing it. `relaunch.json` in the channel's data directory records
the chasmd build it restarted for: each is tried once, and an app refused again
dims its window and leaves Restart Chasm (⌘R) to the user. A refusal by an
older chasmd, for another channel or for `UiLocked` never restarts the app.
Windows can't restart itself and asks the user to reopen Chasm.

chasmd takes no save from an app it refused, so what is typed waits in
`unsaved.json` beside it (`crate::kept`), readable only by the user: unsaved
drafts, actions chasmd hasn't acknowledged, answers to an agent's questions and
comments on changes. The new app sends the actions again under their IDs and
saves each draft against the revision it was edited from, so a draft changed
elsewhere meanwhile shows as a conflict. Entries leave the file as they are
taken up. An image being marked up, notes on a page, a name being typed or a
folder being added can't be kept, and hold the automatic restart until they
are done with. Answers to private agent forms are never written to disk.

When the protocol still matches, the old app keeps working and is never
restarted: its status bar offers "New version ready · Restart".

## chasmd or app and a shim

On start, chasmd recovers every run: it finds each live shim by its lock and
attaches with a new epoch. New runs use the `chasm-shim` beside the running
chasmd. `chasm ctl status` shows each run's shim `build_id=`.

- Both sides ignore unknown fields and send new ones only after negotiating
  their `Features` bit, so any pairing of shim protocol 1 builds works.
- A shim refuses a `Hello` from another channel, for another run, or of a
  protocol it doesn't speak (`chasm_shim_protocol::speaks`). chasmd shows a
  run whose shim it can't attach as blocked; the child keeps running and is
  never killed to make way.
- A shim protocol 2 must ship with a chasmd and app that still speak 1.

## Channels and the bundle

Binaries on different channels never talk; `chasm_core::channel` says how a
process picks its channel.

On Linux, see [desktop installation](linux-install.md). The installed
tree names its channel in `.chasm-channel`. The app, CLI and daemon save
their executable paths at startup because Linux follows a running
executable into the old tree during replacement.

Run `chasm ctl channel` to print the channel and both directories. Set XDG
variables for the whole login session. The desktop launcher and shell
need the same data home. On Linux, chasmd records its runtime directory in
the data directory's `chasmd.lock`. A client with a different runtime
environment reuses that directory when it passes the ownership, path and
channel checks and still contains a daemon or shim socket. The runtime
lock records the device and inode of the data lock so a stale path cannot
redirect a client to a different database. chasmd passes
`CHASM_CHANNEL_DATA_DIR` and `CHASM_CHANNEL_RUNTIME_DIR` to shims, terminals
and agents so their own XDG settings can differ.

| Platform | Persistent data | Runtime |
| --- | --- | --- |
| Linux | `$XDG_DATA_HOME/chasm/<channel>` | `$XDG_RUNTIME_DIR/chasm/<channel>` |
| macOS | `~/Library/Application Support/chasm/<channel>` | `/tmp/chasm-<uid>/<channel>` |

On Linux, unset, empty or relative `XDG_DATA_HOME` means
`~/.local/share`. Keep data outside the runtime tree. Chasm rejects unsafe
data paths instead of opening a different database. Use absolute UTF-8
paths without control characters, `..` or symlinks. A root-owned top-level
link such as `/home` is resolved for data. Existing directories must belong
to you or root. Group or world write access requires a sticky directory
such as `/tmp` with an existing protected child.

Linux falls back to `/tmp/chasm-<uid>/<channel>` when `XDG_RUNTIME_DIR`
is absent, relative, missing, unsafe or too long. The runtime root must
be an existing directory owned by your effective uid with mode `0700`.
All socket names, including chasmd's temporary socket, must fit in 107
bytes including the path. Chasm creates its own runtime directories with
mode `0700` and refuses existing ones with the wrong owner or mode.
The isolated Linux showcase leaves `XDG_RUNTIME_DIR` unset so its cleanup
tool can find fixtures in the private fallback directory.

Stop the app, chasmd and shims before clearing runtime files. Removing
the sockets and other runtime state or uninstalling the binaries leaves
`chasm.sqlite`, `history.sqlite`, logs and `sessions/<id>/runs/` in the
data directory. Linux does not move or remove data from earlier builds
under `~/Library/Application Support/chasm`.

### macOS bundle

- Replace an installed bundle in one rename (`scripts/assemble-bundle` uses
  `renamex_np(RENAME_SWAP)`). Never copy over a binary inside a signed
  bundle: macOS kills the next launch of an executable whose signed pages
  changed. Running processes keep the old files.
- The LaunchAgent restarts chasmd after a crash but leaves it stopped after a
  clean exit, including `ShutdownForUpgrade`. While it's loaded, clients
  start the replacement with `launchctl kickstart`, so it stays supervised.
- `just install`, `just signing-identity` and `just upgrade-test` document
  themselves (`--help`). `scripts/upgrade-test` upgrades from the commit
  before the latest change to `chasm_protocol::PROTOCOL` by default.
