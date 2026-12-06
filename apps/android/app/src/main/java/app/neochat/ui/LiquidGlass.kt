package app.neochat.ui

import android.app.ActivityManager
import android.content.Context
import android.graphics.Canvas
import android.graphics.ColorMatrix
import android.graphics.ColorMatrixColorFilter
import android.graphics.Paint
import android.graphics.Path
import android.graphics.Rect
import android.graphics.RenderEffect
import android.graphics.RenderNode
import android.graphics.RuntimeShader
import android.graphics.Shader
import android.os.Build
import android.view.View
import android.widget.FrameLayout
import androidx.annotation.RequiresApi

/**
 * Content that glass surfaces look through. A surface that [watch]es it repaints whenever anything
 * inside changes, e.g. while a list scrolls under it. Whatever changes, and however many plates
 * watch it, each of them is redrawn once per frame and none that is hidden at all.
 */
class BackdropSource(ctx: Context, val backdropBackground: View? = null) : FrameLayout(ctx) {
    private val watchers = ArrayList<View>()
    private val due = ArrayList<View>()
    private var scheduled = false
    private val flush = Runnable {
        scheduled = false
        for (v in due) v.invalidate()
        due.clear()
    }

    fun watch(v: View) {
        if (v !in watchers) watchers += v
    }

    override fun onDescendantInvalidated(child: View, target: View) {
        super.onDescendantInvalidated(child, target)
        for (v in watchers) if (v.visibility == View.VISIBLE && v.alpha > 0f && v !in due) due += v
        if (due.isNotEmpty() && !scheduled) {
            scheduled = true
            postOnAnimation(flush)
        }
    }
}

/**
 * What lies behind a glass surface, blurred and painted inside the surface's shape. From Android 12
 * the content of [source] is recorded into a render node with a blur effect; from 13 a small shader
 * also bends it along the rim, the way thick glass does. Older systems, weak devices and any failure
 * return false, and the caller paints its denser fill instead.
 *
 * The surface must not lie inside [source]: while the source is being recorded, nested requests get
 * no blur, and the surface would otherwise frost its own picture.
 */
class BackdropBlur(private val source: BackdropSource, private val blurDp: Float = 5.5f) {
    private val here = IntArray(2)
    private val there = IntArray(2)
    private var layer: Any? = null
    private var off = Build.VERSION.SDK_INT < 31 ||
        source.context.getSystemService(ActivityManager::class.java)?.isLowRamDevice == true

    fun draw(c: Canvas, host: View, bounds: Rect, path: Path, radius: Float, opacity: Float = 1f): Boolean {
        if (off || recording || !c.isHardwareAccelerated || source.width == 0 || source.height == 0 ||
            bounds.isEmpty || opacity <= 0f) return false
        if (Build.VERSION.SDK_INT >= 31) {
            try {
                val l = layer as? Layer ?: Layer(host.context, blurDp).also { layer = it }
                host.getLocationOnScreen(here)
                source.getLocationOnScreen(there)
                recording = true
                try {
                    l.draw(c, source, here[0] - there[0] + bounds.left,
                        here[1] - there[1] + bounds.top, bounds, path, radius, opacity.coerceAtMost(1f), Theme.p.dark)
                } finally {
                    recording = false
                }
                return true
            } catch (e: Throwable) {
                off = true
            }
        }
        return false
    }

    private companion object {
        /** Set while a source is recorded, so a glass surface inside it asks for nothing. */
        var recording = false
    }
}

/**
 * Blur the history beneath the conversation header and fade the blur out down the strip.
 */
class TopFade(ctx: Context, source: BackdropSource) : View(ctx), Themed {
    private val blur = BackdropBlur(source, 18f)
    private val mask = Paint()
    private val shape = Path()
    private val box = Rect()

    init {
        isClickable = false
        source.watch(this)
    }

    override fun applyTheme() = invalidate()

    override fun onDraw(c: Canvas) {
        val w = width.toFloat()
        val h = height.toFloat()
        if (w <= 0f || h <= 0f) return
        box.set(0, 0, width, height)
        shape.rewind()
        shape.addRect(0f, 0f, w, h, Path.Direction.CW)
        // The blurred history, faded out toward the bottom of the strip.
        c.saveLayer(0f, 0f, w, h, null)
        blur.draw(c, this, box, shape, 0f)
        mask.shader = android.graphics.LinearGradient(0f, 0f, 0f, h, 0xFFFFFFFF.toInt(), 0x00FFFFFF, Shader.TileMode.CLAMP)
        mask.xfermode = android.graphics.PorterDuffXfermode(android.graphics.PorterDuff.Mode.DST_IN)
        c.drawRect(0f, 0f, w, h, mask)
        mask.xfermode = null
        c.restore()
    }
}

@RequiresApi(31)
private class Layer(ctx: Context, blurDp: Float) {
    private val node = RenderNode("glass-backdrop")
    private val blur = ctx.dpf(blurDp)
    /** Room around the surface, so that the blur and the bend at the rim have something to read. */
    private val margin = ctx.dp(maxOf(32f, blurDp * 3f))
    private val depth = ctx.dpf(18)
    private val dispersion = ctx.dpf(2.6f)
    private var shapeW = 0
    private var shapeH = 0
    private var shapeR = -1f
    private var shapeDark: Boolean? = null

    /** [x] and [y] are where the surface starts in the coordinates of [source]. */
    fun draw(c: Canvas, source: BackdropSource, x: Int, y: Int, bounds: Rect, path: Path, radius: Float, opacity: Float, dark: Boolean) {
        val w = bounds.width() + 2 * margin
        val h = bounds.height() + 2 * margin
        node.setPosition(0, 0, w, h)
        node.setAlpha(opacity)
        if (w != shapeW || h != shapeH || radius != shapeR || dark != shapeDark) {
            shapeW = w
            shapeH = h
            shapeR = radius
            shapeDark = dark
            node.setRenderEffect(effect(bounds.width(), bounds.height(), radius, dark))
        }
        val rec = node.beginRecording(w, h)
        try {
            rec.translate((margin - x).toFloat(), (margin - y).toFloat())
            // Paint the screen's own gradient backdrop first so empty areas between messages or rows
            // stay opaque and colourful under refraction instead of bleeding transparent black.
            source.backdropBackground?.draw(rec)
            source.draw(rec)
        } finally {
            node.endRecording()
        }
        val checkpoint = c.save()
        try {
            c.clipPath(path)
            c.translate((bounds.left - margin).toFloat(), (bounds.top - margin).toFloat())
            c.drawRenderNode(node)
        } finally {
            c.restoreToCount(checkpoint)
        }
    }

    private fun effect(w: Int, h: Int, radius: Float, dark: Boolean): RenderEffect {
        val blurred = RenderEffect.createBlurEffect(blur, blur, Shader.TileMode.MIRROR)
        // A flat blur strip has no glass lip; only refract the curved controls.
        if (radius > 0f && Build.VERSION.SDK_INT >= 33) lens(w, h, radius, dark, blurred)?.let { return it }
        val boost = ColorMatrix().apply { setSaturation(1.35f) }
        return RenderEffect.createColorFilterEffect(ColorMatrixColorFilter(boost), blurred)
    }

    @RequiresApi(33)
    private fun lens(w: Int, h: Int, radius: Float, dark: Boolean, blurred: RenderEffect): RenderEffect? = try {
        val shader = RuntimeShader(LENS)
        shader.setFloatUniform("size", w.toFloat(), h.toFloat())
        shader.setFloatUniform("inset", margin.toFloat(), margin.toFloat())
        shader.setFloatUniform("radius", radius.coerceAtMost(minOf(w, h) / 2f))
        shader.setFloatUniform("depth", minOf(depth, minOf(w, h) * 0.48f))
        shader.setFloatUniform("dispersion", dispersion)
        shader.setFloatUniform("dark", if (dark) 1f else 0f)
        RenderEffect.createChainEffect(RenderEffect.createRuntimeShaderEffect(shader, "content"), blurred)
    } catch (e: Throwable) {
        null
    }

    private companion object {
        /**
         * Optical liquid-glass lens: gentle dome magnification through the middle, curved bevel
         * refraction with prismatic R/G/B dispersion along the rim, colour vibrancy lift, and
         * dual-sided Fresnel specular reflections so the surface reads as physical glass.
         */
        const val LENS = """
            uniform shader content;
            uniform float2 size;
            uniform float2 inset;
            uniform float radius;
            uniform float depth;
            uniform float dispersion;
            uniform float dark;

            float roundBox(float2 p, float2 hs, float r) {
                float2 q = abs(p) - hs + r;
                return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
            }

            half4 main(float2 xy) {
                float2 hs = size * 0.5;
                float2 p = xy - inset - hs;
                float d = roundBox(p, hs, radius);
                float edge = clamp(1.0 + d / max(depth, 0.001), 0.0, 1.0);
                float curve = edge * edge * (2.0 - edge);
                float lip = edge * edge * edge;

                float2 sampleAt = xy - p * (0.032 * (1.0 - curve));
                float2 n = float2(0.0, -1.0);
                if (edge > 0.001) {
                    n = float2(
                        roundBox(p + float2(1.0, 0.0), hs, radius) - roundBox(p - float2(1.0, 0.0), hs, radius),
                        roundBox(p + float2(0.0, 1.0), hs, radius) - roundBox(p - float2(0.0, 1.0), hs, radius));
                    n = n / max(length(n), 0.001);
                    sampleAt = sampleAt - n * (curve * depth * 0.85 + lip * depth * 0.60);
                }

                half4 c = content.eval(sampleAt);
                if (lip > 0.002) {
                    float2 split = n * (lip * dispersion);
                    c.r = content.eval(sampleAt - split).r;
                    c.b = content.eval(sampleAt + split).b;
                }

                // Lift colour vibrancy so glass glows with the scene behind it instead of turning grey.
                half l = dot(c.rgb, half3(0.2126, 0.7152, 0.0722));
                c.rgb = half3(l) + (c.rgb - half3(l)) * half(1.38);
                if (dark > 0.5) {
                    c.rgb = c.rgb * half(1.10) + half3(0.035) * c.a;
                } else {
                    c.rgb = c.rgb + (half3(c.a) - c.rgb) * half(0.14);
                }

                // Dual-sided Fresnel bevel catchlights (top-left incident + bottom-right internal bounce).
                if (edge > 0.001) {
                    float2 lightDir = float2(-0.55, -0.835);
                    float ndl = max(dot(n, lightDir), 0.0);
                    float ndb = max(dot(n, -lightDir), 0.0);
                    float topSpec = ndl * ndl * lip;
                    float botSpec = ndb * ndb * ndb * lip * 0.60;
                    float fresnel = lip * (dark > 0.5 ? 0.16 : 0.20) + topSpec * (dark > 0.5 ? 0.34 : 0.42) + botSpec * (dark > 0.5 ? 0.22 : 0.26);
                    c.rgb = c.rgb + half3(half(fresnel)) * c.a;
                }

                c.rgb = clamp(c.rgb, half3(0.0), half3(c.a));
                return c;
            }
        """
    }
}
