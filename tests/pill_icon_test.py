"""Test the production pill transport and artwork reducer without an Android window."""
from pathlib import Path
import unittest
import subprocess
import tempfile

from kotlin_fixture import run_kotlin_fixture


class PillIconTests(unittest.TestCase):
    def test_inline_argb_and_legacy_bitmap(self):
        root = Path(__file__).resolve().parents[1]
        tile = root / 'shared/notifications/io/github/yawasau/speedbackup/notifications/PillTile.java'
        with tempfile.TemporaryDirectory() as tmp:
            # Expose only an inline writer. Sending a Parcelable or an fd must fail compilation.
            bundle = Path(tmp) / 'Bundle.java'
            bundle.write_text("""
package android.os;
public final class Bundle {
    public final java.util.Map<String,Object> values = new java.util.HashMap<>();
    public void putIntArray(String key, int[] pixels) { values.put(key, pixels); }
    public int[] getIntArray(String key) { return (int[]) values.get(key); }
    public Object getParcelable(String key) { return values.get(key); }
}
""", encoding="utf8")
            bitmap = Path(tmp) / 'Bitmap.java'
            bitmap.write_text("""
package android.graphics;
public final class Bitmap {
    public enum Config { ARGB_8888 }
    private final int width, height;
    public final int[] pixels;
    public Bitmap(int w, int h) { width = w; height = h; pixels = new int[w * h]; }
    public int getWidth() { return width; }
    public int getHeight() { return height; }
    public void getPixels(int[] out, int offset, int stride, int x, int y, int w, int h) {
        if (offset != 0 || stride != width || x != 0 || y != 0 || w != width || h != height)
            throw new AssertionError("expected the whole tile");
        System.arraycopy(pixels, 0, out, 0, pixels.length);
    }
    public static Bitmap createBitmap(int[] pixels, int w, int h, Config config) {
        if (config != Config.ARGB_8888) throw new AssertionError("wrong pixel format");
        Bitmap out = new Bitmap(w, h);
        System.arraycopy(pixels, 0, out.pixels, 0, pixels.length);
        return out;
    }
}
""", encoding="utf8")
            probe = Path(tmp) / 'TileProbe.java'
            probe.write_text("""
import android.graphics.Bitmap;
import android.os.Bundle;
import io.github.yawasau.speedbackup.notifications.PillTile;
import java.util.Arrays;
class TileProbe {
    public static void main(String[] args) {
        Bundle frame = new Bundle();
        assert PillTile.read(frame) == null;
        for (Bitmap bad : new Bitmap[] {null, new Bitmap(95,96), new Bitmap(96,97), new Bitmap(48,192)}) {
            assert !PillTile.put(frame, bad);
            assert frame.values.isEmpty();
            frame.values.put("pillIcon", bad);
            assert PillTile.read(frame) == null;
            frame.values.clear();
        }
        Bitmap tile = new Bitmap(96,96);
        for (int i = 0; i < tile.pixels.length; ++i) tile.pixels[i] = i * 0x10203041;
        assert PillTile.put(frame, tile);
        assert frame.values.size() == 1;
        int[] wire = frame.getIntArray("pillArgb");
        assert wire.length == 9216 && Arrays.equals(wire, tile.pixels);
        Bitmap legacy = new Bitmap(96,96);
        frame.values.put("pillIcon", legacy);
        Bitmap decoded = PillTile.read(frame);
        assert decoded.getWidth() == 96 && decoded.getHeight() == 96;
        assert Arrays.equals(decoded.pixels, tile.pixels);
        for (int n : new int[] {0, 9215, 9217}) {
            frame.putIntArray("pillArgb", new int[n]);
            assert PillTile.read(frame) == null;
        }
        frame.values.remove("pillArgb");
        assert PillTile.read(frame) == legacy;
        frame.values.put("pillIcon", "invalid");
        assert PillTile.read(frame) == null;
        frame.values.put("pillArgb", "invalid");
        assert PillTile.read(frame) == null;
    }
}
""", encoding="utf8")
            subprocess.run(["javac", "-encoding", "UTF-8", "-d", tmp, bundle, bitmap, tile, probe], check=True)
            subprocess.run(["java", "-ea", "-cp", tmp, "TileProbe"], check=True)

    def test_delta_scope(self):
        src = (Path(__file__).resolve().parents[1] /
               'webview/app/src/main/java/TaskOverlayService.kt').read_text('utf8')
        reducer = src[src.index('internal class PillArtwork'):src.index('// Runs in :guardian')]
        run_kotlin_fixture("""
class Bitmap(val width:Int=96,val height:Int=96)
class Frame(val fields:MutableMap<String,Any>){
    fun optString(k:String)=fields[k] as? String ?: ""
    fun optInt(k:String,d:Int)=fields[k] as? Int ?: d
    fun optLong(k:String,d:Long)=fields[k] as? Long ?: d
    fun has(k:String)=k in fields
}
""" + reducer.replace("org.json.JSONObject", "Frame") + """
fun main(){
    val a=PillArtwork()
    val tile=Bitmap()
    val d=Frame(mutableMapOf("kind" to "app","pkg" to "a.b","iconUser" to 0,"iconRevision" to 2L))
    a.update(d,tile)
    repeat(200){a.update(d,null);check(a.bitmap===tile)}
    d.fields["iconUser"]=10
    a.update(d,null);check(a.bitmap==null)
    a.update(d,Bitmap(512,512));check(a.bitmap==null)
    a.update(d,tile)
    d.fields["pkg"]="a.c"
    a.update(d,null);check(a.bitmap==null)
    d.fields["kind"]="restore_app"
    d.fields["icon"]="raw"
    a.update(d,tile);d.fields.remove("icon")
    a.update(d,null);check(a.bitmap===tile && a.icon=="raw")
    d.fields["iconRevision"]=3L
    a.update(d,null);check(a.revision==3L && a.bitmap==null && a.icon=="")
    a.update(d,tile);d.fields["kind"]="tail"
    a.update(d,null);check(a.bitmap==null)
}
""")

    def test_retry_schedule(self):
        root = Path(__file__).resolve().parents[1]
        retry = root / 'shared/notifications/io/github/yawasau/speedbackup/notifications/IconRetry.java'
        with tempfile.TemporaryDirectory() as tmp:
            probe = Path(tmp) / 'RetryProbe.java'
            probe.write_text("""
import io.github.yawasau.speedbackup.notifications.IconRetry;
class RetryProbe {
    public static void main(String[] args) {
        IconRetry retry = new IconRetry();
        for (long t : new long[] {0, 1000, 3000, 7000, 11000}) {
            if (retry.begin(t-1) || !retry.begin(t) || retry.begin(t)) throw new AssertionError(t);
        }
        retry.success();
        if (!retry.resolved() || retry.begin(60000)) throw new AssertionError();
        retry.reset();
        if (retry.resolved() || !retry.begin(11001) || !retry.begin(12001)) throw new AssertionError();
    }
}
""", encoding="utf8")
            subprocess.run(["javac", "-encoding", "UTF-8", "-d", tmp, retry, probe], check=True)
            subprocess.run(["java", "-cp", tmp, "RetryProbe"], check=True)

    def test_no_unused_glass_override(self):
        root = Path(__file__).resolve().parents[1]
        self.assertNotIn("top.yukonga.miuix.kmp.blur", (root / "webview/AndroidManifest.xml").read_text("utf8"))
        for path in ("webview/app/build.gradle.kts", "third_party/licenses/resolved.json"):
            self.assertNotRegex((root / path).read_text("utf8"), r"miuix-(glass|blur)")
