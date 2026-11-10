#!/usr/bin/env python3
"""The activity a script starts (MH-04a).

The shell template's launcher activity is `engine.host.EngineActivity`; the development APK
(`--package dev`) still runs `android.app.NativeActivity`. `component()` asks the device which
activity the launcher intent of the installed app resolves to, and falls back to NativeActivity
when the answer is unusable, so one script drives both packages.
"""
import subprocess

FALLBACK = 'android.app.NativeActivity'
CATEGORY = 'android.intent.category.LAUNCHER'


def parse(output, app):
    """`package/Class` from `cmd package resolve-activity --brief` output, or None.

    The last line is the component; a leading dot abbreviates the package (`pkg/.Main`). Output
    that names another package, or has no component ("No activity found"), is None."""
    lines = [line.strip() for line in output.splitlines() if line.strip()]
    if not lines or '/' not in lines[-1] or ' ' in lines[-1]:
        return None
    package, name = lines[-1].split('/', 1)
    if package != app or not name:
        return None
    return f'{package}/{package}{name}' if name.startswith('.') else f'{package}/{name}'


def component(adb, serial, app):
    """The `package/Class` that `am start -n` launches for `app` on device `serial`."""
    try:
        done = subprocess.run([str(adb), '-s', serial, 'shell', 'cmd', 'package', 'resolve-activity', '--brief', '-c', CATEGORY, app],
                              capture_output=True, text=True, timeout=30)
        output = done.stdout if done.returncode == 0 else ''
    except (OSError, subprocess.SubprocessError):
        output = ''
    return parse(output, app) or f'{app}/{FALLBACK}'
