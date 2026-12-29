"""Prepare native Chasm layouts on fresh Planeo lab worktrees. Never send prompts."""

from pathlib import Path
import json, os, subprocess, sys, shutil


def run(*args, cwd=None, env=None):
    return subprocess.check_output(
        ["chasm", *args], cwd=cwd, env=env, text=True, timeout=45
    )


def items(cmd, cwd=None):
    return [
        json.loads(v)
        for v in run(*cmd, "list", "--json", cwd=cwd).splitlines()
        if v.strip()
    ]


def main(root):
    for cli in ["claude", "codex", "chasm"]:
        if not shutil.which(cli):
            raise SystemExit("Missing " + cli)
    data = json.loads((root / "catalog.json").read_text())
    assert data["org"] and len(data["crews"]) == 2
    run("config", "check")
    run("ctl", "start")
    layout = {}
    for item in items(["agent"]):
        if item["project"] in {c["id"] for c in data["crews"]}:
            if (
                not Path(item["worktree"]).resolve().is_relative_to(root / "worktrees")
                or item["status"] != "new"
                or item["state"] != "idle"
            ):
                raise SystemExit(
                    "Conflicting non-lab or active sessions. Use a separate OS account."
                )
    for crew in data["crews"]:
        slug = crew["id"]
        project = root / "projects" / slug
        if not (project / "crew.json").is_file():
            raise ValueError("Unknown project")
        run("ctl", "project", "add", str(project), "--name", slug)
        known = {a["worktree"]: a for a in items(["agent"]) if a["project"] == slug}
        for role in crew["roster"]:
            wt = root / "worktrees" / slug / role
            assert (
                json.loads((wt / ".planeo/assignment.json").read_text())["role"] == role
            )
            name = data["roles"][role]["name"]
            if str(wt) in known:
                session = known[str(wt)]["session"]
            else:
                result = json.loads(
                    run(
                        "ctl",
                        "layout",
                        "place",
                        str(wt),
                        "--new-agent",
                        "--harness",
                        "codex" if role == "ui" else "claude",
                        "--name",
                        name,
                        "--activate",
                    )
                )["result"]
                if "Done" not in result:
                    raise RuntimeError(str(result)[:180])
                session = result["Done"]["created"]["Placed"]["resource"]["Agent"][
                    "session"
                ]
            mode = json.loads(run("ctl", "act", "set-mode", session, "default"))
            assert "Done" in mode["result"], str(mode)[:150]
            run("ctl", "act", "rename-session", session, name)
            draft = f"{crew['ticket']}  ·  {slug}  ·  {crew['repository']}\n{crew['goal']}\n{data['roles'][role]['mission']}\nReturn evidence and stop at human review. Confirm access and provider first."
            if str(wt) not in known:
                run("ctl", "act", "set-draft", "--base-rev", "0", session, draft)
            terms = items(["terminal"], wt)
            if not terms:
                cmd = "cat AGENTS.md; git status --short --branch; exec /bin/bash --noprofile --norc -i"
                run(
                    "terminal",
                    "create",
                    "--name",
                    name + " · " + crew["ticket"],
                    "--split",
                    "down",
                    "--command",
                    cmd,
                    "--json",
                    cwd=wt,
                    env={**os.environ, "CHASM_SESSION": session},
                )
            layout[slug + "/" + role] = session
        print("PASS", slug, len(crew["roster"]), "worktree layouts", flush=True)
    rows = items(["agent"])
    for key, session in layout.items():
        item = next(a for a in rows if a["session"] == session)
        assert item["worktree"] == str(root / "worktrees" / key)
        assert item["harness"].lower() == ("codex" if key.endswith("/ui") else "claude")
        assert item["state"] == "idle" and item["status"] == "new"
        term = items(["terminal"], root / "worktrees" / key)
        assert term and "Running" in term[0]["lifecycle"]
    assert len(set(layout.values())) == 38
    (root / "chasm-local.json").write_text(json.dumps(layout, indent=2))
    print(
        "PASS 38 distinct idle chats, named split terminals, 36 Claude and 2 Codex bindings. No prompts sent."
    )


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
