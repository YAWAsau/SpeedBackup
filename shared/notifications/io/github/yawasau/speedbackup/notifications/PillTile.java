package io.github.yawasau.speedbackup.notifications;

import android.graphics.Bitmap;
import android.os.Bundle;

/** Small inline ARGB delta. A Bitmap parcel may attach an ashmem fd which
 * the guardian cannot receive from the root process on some ROMs. */
public final class PillTile {
    private PillTile() {}
    public static final int SIDE = 96;
    private static final int LENGTH = SIDE * SIDE;
    private static final String KEY = "pillArgb";

    public static boolean put(Bundle frame, Bitmap tile) {
        if (tile == null || tile.getWidth() != SIDE || tile.getHeight() != SIDE) return false;
        int[] pixels = new int[LENGTH];
        tile.getPixels(pixels, 0, SIDE, 0, 0, SIDE, SIDE);
        frame.putIntArray(KEY, pixels);
        return true;
    }

    public static Bitmap read(Bundle frame) {
        try {
            int[] pixels = frame.getIntArray(KEY);
            if (pixels != null) {
                if (pixels.length != LENGTH) return null;
                return Bitmap.createBitmap(pixels, SIDE, SIDE, Bitmap.Config.ARGB_8888);
            }
            // Compatible with an older live stream during an APK update.
            Object legacy = frame.getParcelable("pillIcon");
            if (legacy instanceof Bitmap) {
                Bitmap tile = (Bitmap) legacy;
                if (tile.getWidth() == SIDE && tile.getHeight() == SIDE) return tile;
            }
        } catch (RuntimeException ignored) {
            // Artwork must never reject the progress payload.
        }
        return null;
    }
}
