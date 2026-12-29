"""Start the Chasm rehearsal from an isolated desktop account. Do not use production credentials."""

from pathlib import Path
import argparse, os, shutil, subprocess, sys, time
from build import HERE, read, setup
import chasm


def select(root, slug, role, browser=True, window=True):
    key = slug + "/" + role
    session = read(root / "chasm-local.json")[key]
    work = root / "worktrees" / key
    if window:
        subprocess.run(["chasm", "open", str(work)], check=True, timeout=45, cwd=root)
    chasm.run("ctl", "layout", "select", str(work), cwd=root)
    if browser:
        print(
            chasm.run(
                "browser",
                "open",
                "http://127.0.0.1:25711/" + key,
                "--agent",
                session,
                cwd=root,
            )
        )
    print("Selected", key, "·", work)


def main():
    arg = argparse.ArgumentParser(description=__doc__)
    arg.add_argument("command", choices=["prepare", "chasm", "show", "check"])
    arg.add_argument("--root", type=Path, default=Path.home() / "planeo-crews-lab")
    arg.add_argument(
        "--crew", default="demo-website", choices=["demo-website", "demo-presentation"]
    )
    arg.add_argument("--role", default="ui")
    arg.add_argument(
        "--no-window", action="store_true", help="Use the existing lab window"
    )
    args = arg.parse_args()
    root = args.root.expanduser().resolve()
    data = read(HERE / "config/catalog.json")
    if args.role not in next(
        c["roster"] for c in data["crews"] if c["id"] == args.crew
    ):
        arg.error("Use a crew role key from config/catalog.json")
    if args.command == "check":
        for name in ("git", "chasm", "claude", "codex"):
            print(name, shutil.which(name) or "MISSING")
        if shutil.which("chasm"):
            print(chasm.run("--version").strip())
        return
    if sys.flags.optimize:
        sys.exit(
            "Run without Python optimization so the verification checks are active"
        )
    if not root.exists() and args.command != "show":
        setup(root, data)
    if not (root / "catalog.json").is_file() or read(root / "catalog.json") != data:
        sys.exit("Choose a fresh lab path or the lab made by this version")
    if args.command == "prepare":
        return
    os.chdir(root)
    os.environ["CHASM_CONFIG"] = os.environ.get("LAB_CHASM_CONFIG") or str(
        HERE / "config/chasm.yaml"
    )
    if not (root / "chasm-local.json").exists():
        if args.command == "show":
            sys.exit("Run start.py chasm first")
        chasm.main(root)
    if args.command == "show":
        select(root, args.crew, args.role, window=not args.no_window)
        return
    server = subprocess.Popen(
        [sys.executable, "-B", str(HERE / "preview.py")], cwd=HERE
    )
    try:
        time.sleep(0.65)
        if server.poll() is not None:
            sys.exit("Cannot start local browser fixture. If already running, use show")
        for c in data["crews"]:
            if c["id"] != args.crew:
                select(root, c["id"], "ui", window=not args.no_window)
        select(root, args.crew, args.role, window=not args.no_window)
        print(
            "Keep this terminal open for the local previews. Ctrl+C stops only the preview server.",
            flush=True,
        )
        server.wait()
    except KeyboardInterrupt:
        pass
    finally:
        if server.poll() is None:
            server.terminate()
        server.wait()


if __name__ == "__main__":
    main()
