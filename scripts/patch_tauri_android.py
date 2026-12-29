"""Patches the generated Tauri 2 Android project after `npx tauri android init --ci`."""
import os
import pathlib

ROOT = pathlib.Path("src-tauri/gen/android/app/src/main")
MANIFEST = ROOT / "AndroidManifest.xml"
XML_DIR = ROOT / "res" / "xml"
JAVA_DIR = ROOT / "java" / "app" / "beamshare"

# 1. Patch AndroidManifest.xml (permissions, cleartext HTTP on LAN, FileProvider)
txt = MANIFEST.read_text(encoding="utf-8")
perms = [
    '    <uses-permission android:name="android.permission.CHANGE_WIFI_MULTICAST_STATE" />',
    '    <uses-permission android:name="android.permission.READ_EXTERNAL_STORAGE" android:maxSdkVersion="32" />',
    '    <uses-permission android:name="android.permission.MANAGE_EXTERNAL_STORAGE" />',
]
missing = [p for p in perms if p.strip() not in txt]
if missing and "<application" in txt:
    txt = txt.replace("<application", "\n".join(missing) + "\n\n    <application", 1)

if "android:usesCleartextTraffic=" not in txt and "<application" in txt:
    txt = txt.replace("<application", '<application android:usesCleartextTraffic="true"', 1)

provider_block = """
        <provider
            android:name="androidx.core.content.FileProvider"
            android:authorities="${applicationId}.fileprovider"
            android:exported="false"
            android:grantUriPermissions="true">
            <meta-data
                android:name="android.support.FILE_PROVIDER_PATHS"
                android:resource="@xml/beamshare_file_paths" />
        </provider>
"""
if "androidx.core.content.FileProvider" not in txt and "</application>" in txt:
    txt = txt.replace("</application>", provider_block + "    </application>", 1)

MANIFEST.write_text(txt, encoding="utf-8")

# 2. Write FileProvider path definitions
XML_DIR.mkdir(parents=True, exist_ok=True)
(XML_DIR / "beamshare_file_paths.xml").write_text(
    """<?xml version="1.0" encoding="utf-8"?>
<paths xmlns:android="http://schemas.android.com/apk/res/android">
    <cache-path name="cache" path="." />
    <files-path name="files" path="." />
    <external-cache-path name="ext_cache" path="." />
    <external-files-path name="ext_files" path="." />
    <external-path name="external" path="." />
</paths>
""",
    encoding="utf-8",
)

# 3. Write BeamshareNative.java helper for All Files Access, FileProvider media opening, and external URLs
JAVA_DIR.mkdir(parents=True, exist_ok=True)
(JAVA_DIR / "BeamshareNative.java").write_text(
    """package app.beamshare;

import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.provider.Settings;
import androidx.core.content.FileProvider;
import java.io.File;

public class BeamshareNative {
    public static boolean hasAllFilesAccess() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            return Environment.isExternalStorageManager();
        }
        return true;
    }

    public static void openAllFilesAccess(Context ctx) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            try {
                Intent i = new Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION);
                i.setData(Uri.parse("package:" + ctx.getPackageName()));
                i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                ctx.startActivity(i);
            } catch (Exception e) {
                Intent i = new Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION);
                i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                ctx.startActivity(i);
            }
        }
    }

    public static void openLocalFile(Context ctx, String path, String mime) throws Exception {
        File file = new File(path);
        Uri uri = FileProvider.getUriForFile(ctx, ctx.getPackageName() + ".fileprovider", file);
        Intent intent = new Intent(Intent.ACTION_VIEW);
        intent.setDataAndType(uri, (mime == null || mime.isEmpty()) ? "*/*" : mime);
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK);
        Intent chooser = Intent.createChooser(intent, "Open with");
        chooser.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        ctx.startActivity(chooser);
    }

    public static void openUrl(Context ctx, String url) {
        Intent intent = new Intent(Intent.ACTION_VIEW, Uri.parse(url));
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        ctx.startActivity(intent);
    }
}
""",
    encoding="utf-8",
)
print("Patched Tauri Android manifest, FileProvider XML, and BeamshareNative.java")
