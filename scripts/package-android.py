#!/usr/bin/env python3
"""Package a selected native library and verified content as a development APK.

No Gradle cache or Java application is needed: Android's NativeActivity loads
one Rust cdylib. Signing identity persists in the explicitly selected project.
This is not an AAB or Play Store publishing workflow.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import shutil
import tempfile
import zipfile
from xml.sax.saxutils import quoteattr

sys.path.insert(0, str(Path(__file__).resolve().parent / 'mobile'))
from android_sdk import choose  # noqa: E402


# Configuration changes the activity handles itself, so none of them recreates it. A wallpaper
# or theme change can still recreate it; the Gradle template manifest holds the same list.
CONFIG_CHANGES = ('orientation|keyboardHidden|screenSize|smallestScreenSize|screenLayout|density|uiMode|keyboard|navigation|'
                  'touchscreen|fontScale|locale|layoutDirection|colorMode|mcc|mnc|fontWeightAdjustment|grammaticalGender')


def run(*args):
    subprocess.run([str(v) for v in args], check=True, timeout=180)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('resources', 'library', 'output', 'keystore'):
        parser.add_argument('--' + name, required=True, type=Path)
    parser.add_argument('--orientation', choices=('portrait', 'landscape'))
    parser.add_argument('--icon', type=Path, help='legacy launcher icon PNG')
    args = parser.parse_args()
    if args.output.exists():
        raise ValueError('APK output must be new')
    sdk = Path(os.environ['ANDROID_HOME'])
    java = Path(os.environ['JAVA_HOME']) / 'bin'
    # build-tools >= 35.0.0 and platform >= android-35, highest installed (ENGINE_ANDROID_* override);
    # the manifest below still targets SDK 35 and supports SDK 26 whichever pair builds it.
    choice = choose(sdk)
    if choice['missing']:
        raise ValueError('Missing Android build prerequisite: ' + '; '.join(choice['missing']))
    chosen = f"build-tools {choice['build_tools']}, platform {choice['platform']}"
    tools = sdk / 'build-tools' / choice['build_tools']
    platform = sdk / 'platforms' / choice['platform'] / 'android.jar'
    for path in [tools / 'aapt', tools / 'zipalign', tools / 'apksigner', platform, java / 'keytool', args.library]:
        if not path.is_file():
            raise ValueError(f'Missing Android build prerequisite: {path} ({chosen})')
    config = json.loads((args.resources / 'desktop.json').read_text())
    with tempfile.TemporaryDirectory(prefix='engine-apk-', dir=args.output.parent) as temp:
        work = Path(temp)
        res = work / 'res/values'
        res.mkdir(parents=True)
        (res / 'styles.xml').write_text('''<resources><style name="EngineTheme" parent="android:style/Theme.Material.NoActionBar">
<item name="android:windowOptOutEdgeToEdgeEnforcement">true</item>
<item name="android:windowLayoutInDisplayCutoutMode">never</item>
<item name="android:windowActionModeOverlay">true</item>
</style></resources>''')
        icon = ''
        if args.icon:
            mipmap = work / 'res/mipmap-xxxhdpi'
            mipmap.mkdir()
            shutil.copyfile(args.icon, mipmap / 'ic_launcher.png')
            icon = ' android:icon="@mipmap/ic_launcher"'
        orientation = f' android:screenOrientation="{args.orientation}"' if args.orientation else ''
        (work / 'AndroidManifest.xml').write_text(f'''<manifest xmlns:android="http://schemas.android.com/apk/res/android" package={quoteattr(config['app_id'])} android:versionCode="1" android:versionName={quoteattr(config['app_version'])}>
<uses-sdk android:minSdkVersion="26" android:targetSdkVersion="35"/>
<uses-feature android:name="android.hardware.vulkan.version" android:version="4198400" android:required="true"/>
<application android:label={quoteattr(config['app_name'])} android:hasCode="false" android:debuggable="true" android:allowBackup="false" android:extractNativeLibs="true" android:theme="@style/EngineTheme"{icon}>
<activity android:name="android.app.NativeActivity" android:exported="true" android:configChanges="{CONFIG_CHANGES}"{orientation} android:resizeableActivity="true">
<meta-data android:name="android.app.lib_name" android:value="engine_android"/>
<intent-filter><action android:name="android.intent.action.MAIN"/><category android:name="android.intent.category.LAUNCHER"/></intent-filter>
</activity></application></manifest>''')
        unsigned = work / 'unsigned.apk'
        run(tools / 'aapt', 'package', '-f', '-M', work / 'AndroidManifest.xml', '-S', work / 'res', '-I', platform, '-A', args.resources, '-F', unsigned)
        with zipfile.ZipFile(unsigned, 'a', compression=zipfile.ZIP_DEFLATED) as apk:
            apk.write(args.library, 'lib/arm64-v8a/libengine_android.so')
        aligned = work / 'aligned.apk'
        run(tools / 'zipalign', '-P', '16', '-f', '4', unsigned, aligned)
        if not args.keystore.exists():
            args.keystore.parent.mkdir(parents=True, exist_ok=True)
            run(java / 'keytool', '-genkeypair', '-keystore', args.keystore, '-storepass', 'android', '-keypass', 'android', '-alias', 'androiddebugkey', '-keyalg', 'RSA', '-keysize', '2048', '-validity', '3650', '-dname', 'CN=Engine Development,O=Development,C=US')
            args.keystore.chmod(0o600)
        run(tools / 'apksigner', 'sign', '--ks', args.keystore, '--ks-pass', 'pass:android', '--key-pass', 'pass:android', '--out', args.output, aligned)
        run(tools / 'apksigner', 'verify', '--verbose', args.output)
        run(tools / 'zipalign', '-c', '-P', '16', '4', args.output)


if __name__ == '__main__':
    main()
