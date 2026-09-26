"""Tests for the one-command Windows installer."""

import sys
import types
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from collector import install


def test_main_installs_editable_package_and_registers_scripts_dir(monkeypatch, tmp_path):
    calls = []
    scripts = tmp_path / "Python311" / "Scripts"

    monkeypatch.setattr(install.sys, "platform", "win32")
    monkeypatch.setattr(install, "PROJECT_ROOT", tmp_path)
    monkeypatch.setattr(install, "_install_editable", lambda root: calls.append(("pip", root)))
    monkeypatch.setattr(install, "_user_scripts_dir", lambda: scripts)
    monkeypatch.setattr(
        install, "_add_windows_user_path", lambda path: calls.append(("path", path)) or True
    )

    assert install.main() == 0
    assert calls == [("pip", tmp_path), ("path", scripts)]


def test_posix_setup_targets_the_default_shell_and_profile(monkeypatch, tmp_path):
    monkeypatch.setenv("SHELL", "/bin/zsh")

    configs = install._posix_config_files(tmp_path)

    assert configs == [
        (tmp_path / ".profile", False),
        (tmp_path / ".zshrc", False),
        (tmp_path / ".zprofile", False),
    ]


def test_windows_path_uses_native_registry_view(monkeypatch, tmp_path):
    calls = []

    class Key:
        def __enter__(self):
            return self

        def __exit__(self, *args):
            return False

    fake_registry = types.SimpleNamespace(
        HKEY_CURRENT_USER=1,
        KEY_READ=2,
        KEY_SET_VALUE=4,
        KEY_WOW64_64KEY=8,
        REG_EXPAND_SZ=2,
        CreateKeyEx=lambda *args: calls.append(args) or Key(),
        QueryValueEx=lambda *args: (_ for _ in ()).throw(FileNotFoundError()),
        SetValueEx=lambda *args: None,
    )
    monkeypatch.setitem(sys.modules, "winreg", fake_registry)
    monkeypatch.setattr(
        install.ctypes, "windll",
        types.SimpleNamespace(user32=types.SimpleNamespace(SendMessageTimeoutW=lambda *args: 1)),
        raising=False,
    )

    assert install._add_windows_user_path(tmp_path / "Scripts") is True
    assert calls[0][3] & fake_registry.KEY_WOW64_64KEY
