# Rehearse two projects without sending prompts

Use Chasm 0.1.13 on a disposable Linux desktop or separate macOS account with the chasm, claude and codex CLIs, Git and Python 3.10+. The fork baseline is older. This uses a separate released CLI, with no change to the app. Quit any prior Chasm in this test account before the first run. A daemon already running may hold different settings. Install using the upstream instructions. Linux browser preview needs the release's WebKitGTK 4.1 and GTK 3 Broadway dependencies.

```bash
cd experiments/planeo-crews
python3 -B start.py check
python3 -B start.py chasm
```

Wait for two pass lines and the browser server. In another terminal from the same directory try these commands.

```bash
python3 -B start.py show --crew demo-presentation --role ui
python3 -B start.py show --crew demo-website --role principal
```

Collapse demo-website in the sidebar to see both projects. The app places 19 new idle chats per project, each with its own branch, worktree, unsent draft and real split shell. Each UI verifier uses Codex, remaining chats use Claude Code. The synthetic preview accepts WEB-1 and SHOP-2. Confirm the terminal with git status -sb. Never send a draft in this lab. The settings select default permission mode, which does not enforce read-only access. If you see bypass permissions, stop and correct the daemon profile. Project browser storage may be shared among roles.

The new lab is at ~/planeo-crews-lab. The same start command reopens a completed layout. Use --root with a fresh path for a new lab only after retiring previous sessions. Existing project names in the same profile can conflict. Do not edit session files. Ctrl+C stops the loopback server. Quit the lab terminals and remove only the two lab projects in the UI before disposing of the test account. This experiment includes no cleanup of user data.
