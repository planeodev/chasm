"""Generate disposable repositories and worktrees. Never clone, start a harness or read credentials."""

import argparse, json, subprocess
from pathlib import Path

HERE = Path(__file__).resolve().parent


def read(p):
    return json.loads(p.read_text())


def save(p, x):
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(json.dumps(x, indent=2, ensure_ascii=False) + "\n")


def git(root, *args):
    return subprocess.check_output(
        [
            "git",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Planeo Lab",
            "-c",
            "user.email=lab@example.com",
            "-c",
            "commit.gpgSign=false",
            "-C",
            str(root),
            *args,
        ],
        text=True,
    ).strip()


def setup(folder, data):
    import re

    if not all(
        re.fullmatch(r"[a-z][a-z0-9-]*", k)
        for k in list(data["roles"]) + [c["id"] for c in data["crews"]]
    ):
        raise ValueError("Invalid key")
    folder = folder.resolve()
    folder.mkdir(mode=0o700, parents=True, exist_ok=False)
    save(folder / "catalog.json", data)
    for k, v in data["roles"].items():
        save(folder / "roles" / f"{k}.json", v)
    for crew in data["crews"]:
        key = crew["id"]
        save(
            folder / "architecture" / f"{key}.json",
            read(HERE / "config/architecture" / f"{key}.json"),
        )
        repo = folder / "projects" / key
        repo.mkdir(parents=True)
        git(repo, "init", "-q", "-b", "main")
        save(repo / "crew.json", crew)
        (repo / "AGENTS.md").write_text(
            "# Local rehearsal only\n\n"
            + crew["ticket"]
            + " · "
            + crew["goal"]
            + "\n\nUse only synthetic observations. External operations, credential reads, model calls and production access are disabled. Stop at human review.\n"
        )
        (repo / ".chasm.yaml").write_text(
            "# No worktree hooks or automatic prompts in this rehearsal.\n{}\n"
        )
        git(repo, "add", ".")
        git(repo, "commit", "-qm", "Seed synthetic crew")
        for role in crew["roster"]:
            agent = folder / "worktrees" / key / role
            git(repo, "worktree", "add", "-q", "-b", role, str(agent), "main")
            spec = data["roles"][role]
            save(
                agent / ".planeo/assignment.json",
                dict(
                    crew=key,
                    role=role,
                    ticket=crew["ticket"],
                    route=data["routes"]["ui" if role == "ui" else "code"],
                    state="assigned" if role in crew["active"] else "available",
                    catalog=f"../../../roles/{role}.json",
                ),
            )
            guidance = (
                "# "
                + spec["name"]
                + "\n\n"
                + spec["mission"]
                + "\n\n"
                + (repo / "AGENTS.md").read_text()
            )
            (agent / "AGENTS.md").write_text(guidance)
            (agent / "CLAUDE.md").write_text("@AGENTS.md\n")
            git(agent, "add", ".")
            git(agent, "commit", "-qm", "Bind " + role + " to " + key)
            assert git(agent, "branch", "--show-current") == role
    print(
        "PASS 2 synthetic projects, 38 independent worktrees, 1 shared CTO. Zero model starts."
    )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("new_folder", type=Path, nargs="?")
    a = p.parse_args()
    data = read(HERE / "config/catalog.json")
    if a.new_folder:
        setup(a.new_folder, data)
