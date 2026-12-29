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

import android.content.ContentResolver;
import android.content.ContentUris;
import android.content.Context;
import android.content.Intent;
import android.content.res.AssetFileDescriptor;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsContract;
import android.provider.MediaStore;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.webkit.MimeTypeMap;
import androidx.core.content.FileProvider;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.UUID;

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

    public static void openStreamUrl(Context ctx, String url, String mime) {
        Uri uri = Uri.parse(url);
        String resolvedMime = (mime == null || mime.isEmpty()) ? "*/*" : mime;
        try {
            Intent intent = new Intent(Intent.ACTION_VIEW);
            intent.setDataAndType(uri, resolvedMime);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            Intent chooser = Intent.createChooser(intent, "Stream with");
            chooser.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            ctx.startActivity(chooser);
        } catch (Exception e) {
            Intent fallback = new Intent(Intent.ACTION_VIEW, uri);
            fallback.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            ctx.startActivity(fallback);
        }
    }

    private static String checkReadableFile(String path) {
        if (path == null || path.isEmpty()) {
            return null;
        }
        try {
            File candidate = new File(path);
            if (candidate.isFile() && candidate.canRead()) {
                return candidate.getAbsolutePath();
            }
        } catch (Exception ignored) {
        }
        return null;
    }

    private static String queryDataColumn(ContentResolver resolver, Uri uri, String selection, String[] args) {
        Cursor cursor = null;
        try {
            cursor = resolver.query(
                uri,
                new String[] { MediaStore.MediaColumns.DATA },
                selection,
                args,
                null
            );
            if (cursor != null && cursor.moveToFirst()) {
                int idx = cursor.getColumnIndex(MediaStore.MediaColumns.DATA);
                if (idx >= 0 && !cursor.isNull(idx)) {
                    return checkReadableFile(cursor.getString(idx));
                }
            }
        } catch (Exception ignored) {
        } finally {
            if (cursor != null) {
                try { cursor.close(); } catch (Exception ignored) {}
            }
        }
        return null;
    }

    private static String tryResolveDirectPath(Context ctx, Uri uri) {
        try {
            String scheme = uri.getScheme();
            if ("file".equalsIgnoreCase(scheme)) {
                return checkReadableFile(uri.getPath());
            }
            if (!"content".equalsIgnoreCase(scheme)) {
                return null;
            }
            String auth = uri.getAuthority();
            ContentResolver resolver = ctx.getContentResolver();

            if ("com.android.externalstorage.documents".equals(auth)) {
                String docId = DocumentsContract.getDocumentId(uri);
                if (docId != null) {
                    int colon = docId.indexOf(':');
                    if (colon > 0) {
                        String vol = docId.substring(0, colon);
                        String rel = docId.substring(colon + 1);
                        if ("primary".equalsIgnoreCase(vol)) {
                            String hit = checkReadableFile(new File(Environment.getExternalStorageDirectory(), rel).getAbsolutePath());
                            if (hit != null) return hit;
                        } else {
                            String hit = checkReadableFile("/storage/" + vol + "/" + rel);
                            if (hit != null) return hit;
                        }
                    }
                }
            } else if ("com.android.providers.downloads.documents".equals(auth)) {
                String docId = DocumentsContract.getDocumentId(uri);
                if (docId != null) {
                    if (docId.startsWith("raw:")) {
                        String hit = checkReadableFile(docId.substring("raw:".length()));
                        if (hit != null) return hit;
                    } else if (docId.startsWith("msf:") || docId.startsWith("msd:")) {
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                            String idPart = docId.substring(4);
                            String hit = queryDataColumn(
                                resolver,
                                MediaStore.Downloads.EXTERNAL_CONTENT_URI,
                                MediaStore.MediaColumns._ID + "=?",
                                new String[] { idPart }
                            );
                            if (hit != null) return hit;
                        }
                    } else {
                        try {
                            long numericId = Long.parseLong(docId);
                            String[] prefixes = new String[] {
                                "content://downloads/public_downloads",
                                "content://downloads/my_downloads"
                            };
                            for (String prefix : prefixes) {
                                Uri dlUri = ContentUris.withAppendedId(Uri.parse(prefix), numericId);
                                String hit = queryDataColumn(resolver, dlUri, null, null);
                                if (hit != null) return hit;
                            }
                        } catch (NumberFormatException ignored) {
                        }
                    }
                }
            } else if ("com.android.providers.media.documents".equals(auth)) {
                String docId = DocumentsContract.getDocumentId(uri);
                if (docId != null) {
                    int colon = docId.indexOf(':');
                    if (colon > 0) {
                        String kind = docId.substring(0, colon);
                        String idPart = docId.substring(colon + 1);
                        Uri mediaUri = null;
                        if ("image".equals(kind)) {
                            mediaUri = MediaStore.Images.Media.EXTERNAL_CONTENT_URI;
                        } else if ("video".equals(kind)) {
                            mediaUri = MediaStore.Video.Media.EXTERNAL_CONTENT_URI;
                        } else if ("audio".equals(kind)) {
                            mediaUri = MediaStore.Audio.Media.EXTERNAL_CONTENT_URI;
                        } else if ("document".equals(kind)) {
                            mediaUri = MediaStore.Files.getContentUri("external");
                        }
                        if (mediaUri != null) {
                            String hit = queryDataColumn(
                                resolver,
                                mediaUri,
                                MediaStore.MediaColumns._ID + "=?",
                                new String[] { idPart }
                            );
                            if (hit != null) return hit;
                        }
                    }
                }
            } else if ("media".equals(auth)) {
                String hit = queryDataColumn(resolver, uri, null, null);
                if (hit != null) return hit;
            }
        } catch (Exception ignored) {
        }
        return null;
    }

    private static String sanitizeName(String raw, String fallbackExt) {
        String base = (raw == null) ? "" : raw.trim();
        base = base.replaceAll("[\\\\\\\\/:*?\\\"<>|\\\\p{Cntrl}]", "_").trim();
        while (base.endsWith(".") || base.endsWith(" ")) {
            base = base.substring(0, base.length() - 1);
        }
        if (base.isEmpty() || ".".equals(base) || "..".equals(base)) {
            base = "file_" + UUID.randomUUID().toString().substring(0, 8);
        }
        int dot = base.lastIndexOf('.');
        boolean hasExt = dot > 0 && dot < base.length() - 1 && (base.length() - dot - 1) <= 8;
        if (!hasExt && fallbackExt != null && !fallbackExt.isEmpty()) {
            base = base + "." + fallbackExt;
        }
        if (base.length() > 140) {
            int d = base.lastIndexOf('.');
            String ext = (d > 0 && (base.length() - d) <= 10) ? base.substring(d) : "";
            int keep = Math.max(16, 135 - ext.length());
            base = base.substring(0, Math.min(base.length(), keep)) + ext;
        }
        return base;
    }

    /**
     * Zero-copy metadata lookup for Android content:// URIs during file selection.
     * Returns either:
     *   - "PATH:<abs_path>" if readable directly on disk
     *   - "URI:<safe_name>\\n<size_bytes>\\n<mime>" without copying any bytes
     *   - "ERR:<reason>" on failure
     */
    public static String inspectContentUri(Context ctx, String uriStr) {
        try {
            Uri uri = Uri.parse(uriStr);
            String direct = tryResolveDirectPath(ctx, uri);
            if (direct != null) {
                return "PATH:" + direct;
            }

            ContentResolver resolver = ctx.getContentResolver();
            String displayName = null;
            long size = -1L;
            Cursor cursor = null;
            try {
                cursor = resolver.query(
                    uri,
                    new String[] { OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE },
                    null,
                    null,
                    null
                );
                if (cursor != null && cursor.moveToFirst()) {
                    int nameIdx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                    if (nameIdx >= 0 && !cursor.isNull(nameIdx)) {
                        displayName = cursor.getString(nameIdx);
                    }
                    int sizeIdx = cursor.getColumnIndex(OpenableColumns.SIZE);
                    if (sizeIdx >= 0 && !cursor.isNull(sizeIdx)) {
                        size = cursor.getLong(sizeIdx);
                    }
                }
            } catch (Exception ignored) {
            } finally {
                if (cursor != null) {
                    try { cursor.close(); } catch (Exception ignored) {}
                }
            }

            if (size <= 0L) {
                AssetFileDescriptor afd = null;
                try {
                    afd = resolver.openAssetFileDescriptor(uri, "r");
                    if (afd != null) {
                        long len = afd.getLength();
                        if (len >= 0L) {
                            size = len;
                        }
                    }
                } catch (Exception ignored) {
                } finally {
                    if (afd != null) {
                        try { afd.close(); } catch (Exception ignored) {}
                    }
                }
            }

            if (displayName == null || displayName.trim().isEmpty()) {
                String last = uri.getLastPathSegment();
                displayName = (last != null) ? last : "shared_file";
            }

            String mime = resolver.getType(uri);
            String ext = (mime != null)
                ? MimeTypeMap.getSingleton().getExtensionFromMimeType(mime)
                : null;
            String safeName = sanitizeName(displayName, ext);
            String cleanMime = (mime != null) ? mime.replace('\\n', ' ').replace('\\r', ' ').trim() : "";
            return "URI:" + safeName + "\\n" + Math.max(0L, size) + "\\n" + cleanMime;
        } catch (Exception e) {
            String msg = e.getMessage();
            return "ERR:" + e.getClass().getSimpleName() + (msg != null ? ": " + msg : "");
        }
    }

    /**
     * Opens a content:// URI as a detached Linux file descriptor for zero-copy streaming in Rust.
     * Ownership transfers to caller on return value >= 0. Returns -1 if unavailable.
     */
    public static int openContentUriFd(Context ctx, String uriStr) {
        try {
            Uri uri = Uri.parse(uriStr);
            ParcelFileDescriptor pfd = ctx.getContentResolver().openFileDescriptor(uri, "r");
            if (pfd == null) {
                return -1;
            }
            return pfd.detachFd();
        } catch (Exception ignored) {
            return -1;
        }
    }

    public static String resolveOrStageContentUri(Context ctx, String uriStr, String destDirStr) {
        try {
            Uri uri = Uri.parse(uriStr);
            String direct = tryResolveDirectPath(ctx, uri);
            if (direct != null) {
                return direct;
            }

            ContentResolver resolver = ctx.getContentResolver();
            String displayName = null;
            Cursor cursor = null;
            try {
                cursor = resolver.query(
                    uri,
                    new String[] { OpenableColumns.DISPLAY_NAME },
                    null,
                    null,
                    null
                );
                if (cursor != null && cursor.moveToFirst()) {
                    int idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                    if (idx >= 0 && !cursor.isNull(idx)) {
                        displayName = cursor.getString(idx);
                    }
                }
            } catch (Exception ignored) {
            } finally {
                if (cursor != null) {
                    try { cursor.close(); } catch (Exception ignored) {}
                }
            }

            if (displayName == null || displayName.trim().isEmpty()) {
                String last = uri.getLastPathSegment();
                displayName = (last != null) ? last : "shared_file";
            }

            String mime = resolver.getType(uri);
            String ext = (mime != null)
                ? MimeTypeMap.getSingleton().getExtensionFromMimeType(mime)
                : null;
            String safeName = sanitizeName(displayName, ext);

            File destDir = new File(destDirStr);
            if (!destDir.exists() && !destDir.mkdirs()) {
                return "ERR:Could not create staging directory";
            }
            File destFile = new File(destDir, safeName);

            InputStream in = resolver.openInputStream(uri);
            if (in == null) {
                return "ERR:ContentResolver returned empty stream for selected file";
            }
            OutputStream out = null;
            try {
                out = new FileOutputStream(destFile);
                byte[] buf = new byte[4 * 1024 * 1024];
                int n;
                while ((n = in.read(buf)) != -1) {
                    out.write(buf, 0, n);
                }
                out.flush();
            } catch (IOException ioe) {
                if (destFile.exists()) {
                    destFile.delete();
                }
                throw ioe;
            } finally {
                try { in.close(); } catch (Exception ignored) {}
                if (out != null) {
                    try { out.close(); } catch (Exception ignored) {}
                }
            }
            return destFile.getAbsolutePath();
        } catch (Exception e) {
            String msg = e.getMessage();
            return "ERR:" + e.getClass().getSimpleName() + (msg != null ? ": " + msg : "");
        }
    }
}
""",
    encoding="utf-8",
)
print("Patched Tauri Android manifest, FileProvider XML, and BeamshareNative.java")
