import os


def get_electron_data_dir() -> str | None:
    path = os.environ.get("GOYMUSIC_ELECTRON_PROFILE")
    if not path:
        appdata = os.environ.get("APPDATA")
        if not appdata:
            return None
        path = os.path.join(appdata, "GoyMusic")
    return path if os.path.isdir(path) else None
