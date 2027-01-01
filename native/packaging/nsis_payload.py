"""Generate closed NSIS install/uninstall lists from a bundle.py staged tree."""

from pathlib import Path
import sys


def escape(text: str) -> str:
    if any(char in text for char in '\r\n"'):
        raise RuntimeError("A staged path cannot be represented safely in NSIS")
    return text.replace("$", "$$")


def quote(path: Path) -> str:
    return f'"{escape(str(path))}"'


def target(path: Path, root: Path) -> str:
    relative = escape(str(path.relative_to(root)))
    return f'"$INSTDIR\\{relative}"'


def parent_target(path: Path, root: Path) -> str:
    parent = path.relative_to(root).parent
    if parent == Path("."):
        return '"$INSTDIR"'
    return f'"$INSTDIR\\{escape(str(parent))}"'


def reparse_check(path: Path, root: Path, prefix: str = "") -> str:
    return (
        f"  StrCpy $PathToCheck {target(path, root)}\n"
        f"  Call {prefix}RejectNoReparsePoint\n"
    )


def main() -> None:
    if len(sys.argv) != 4:
        raise RuntimeError("Usage: nsis_payload.py STAGED_DIR INSTALL_INCLUDE UNINSTALL_INCLUDE")

    root = Path(sys.argv[1])
    if not root.is_dir() or root.is_symlink() or root.is_junction():
        raise RuntimeError("Invalid staging root")
    root = root.resolve()

    paths = list(root.rglob("*"))
    if any(path.is_symlink() or path.is_junction() for path in paths):
        raise RuntimeError("Staging links are not allowed")
    if any(not path.is_file() and not path.is_dir() for path in paths):
        raise RuntimeError("Unsupported staging entry")

    files = sorted(
        (path for path in paths if path.is_file()),
        key=lambda path: str(path.relative_to(root)).lower(),
    )
    if root / "goymusic-native.exe" not in files:
        raise RuntimeError("Missing native executable")
    if any(
        path.parent == root and path.name.lower() == "goymusic-native-uninstall.exe"
        for path in files
    ):
        raise RuntimeError("Reserved payload name")

    directories = sorted(
        (path for path in paths if path.is_dir()),
        key=lambda path: (len(path.relative_to(root).parts), str(path).lower()),
    )
    install_path = Path(sys.argv[2])
    uninstall_path = Path(sys.argv[3])
    with (
        install_path.open("w", encoding="utf-8", newline="\n") as install,
        uninstall_path.open("w", encoding="utf-8", newline="\n") as uninstall,
    ):
        # Check shallow directories first, before any operation can traverse them.
        for directory in directories:
            install.write(reparse_check(directory, root))
            uninstall.write(reparse_check(directory, root, "un."))

        for file in files:
            install.write(reparse_check(file, root))
            install.write(f"  SetOutPath {parent_target(file, root)}\n")
            install.write(f"  File {quote(file)}\n")
            uninstall.write(f"  Delete {target(file, root)}\n")

        # Nonrecursive and deepest-first: directories containing foreign files stay.
        for directory in reversed(directories):
            uninstall.write(f"  RMDir {target(directory, root)}\n")


if __name__ == "__main__":
    main()
