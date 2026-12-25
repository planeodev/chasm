# Planeo fork notice

This is the Planeo fork of [raine/chasm](https://github.com/raine/chasm) (MIT, © 2026 Raine Virta). All credit for Chasm goes to its author; the upstream `LICENSE` is unchanged.

## Branch model
- `main`: a clean mirror of upstream `raine/chasm` `main`. Never edited here.
- `planeo/main`: upstream plus our changes. Our work branches from it and merges into it by pull request.
- Fixes that are not Planeo-specific go upstream first, from this fork.

## What we change (MIT keeps the notice; we also list changes here)
None yet. Planned, subject to an approved design (`planeodev/planeo-infra` `docs/design/planeo-crew-cockpit.md`):
- Planeo theme and project icons (config only).
- A side rail of crew and agent overlays (PRs, memory, bugs, CVEs, tasks), fed from `chasmd`'s `index` and `live` topics and from Planeo's feeds.
- Voice and video entry points (mic, camera) bound to an agent.

## Naming
We do not present this build as the upstream product. Its Planeo name is a decision for the owner; until then it is "the Planeo build of Chasm".
